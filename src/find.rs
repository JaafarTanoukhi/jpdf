//! Find-in-page / find-in-chat state, matching helpers and the floating find bar.
//!
//! One global find bar serves the focused tab (or every visible tab when no
//! tab is focused, mirroring zoom focus). PDF matches come from whole-document
//! text extraction fed by the engine's text jobs; AI chat matches cover user
//! bubbles and assistant final prose only.

use std::collections::HashMap;
use std::sync::Arc;

use eframe::egui::{
    self, Align2, CornerRadius, Frame, Key, Margin, Modifiers, Rect, RichText, Sense, Stroke, pos2,
    vec2,
};

use crate::ai_ui::ChatEntry;
use crate::document::Document;
use crate::engine::text::{count_search_matches, normalize_search_text};
use crate::icons::{Icon, paint_icon};
use crate::theme::{Palette, fonts};
use crate::widgets::{icon_button, popover_frame};
use crate::workspace::{PopoutId, TabId};

pub const FIND_BAR_WIDTH: f32 = 366.0;
const FIND_ICON: Icon = Icon::Search;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FindWindow {
    #[default]
    Main,
    Popout(PopoutId),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FindHintKind {
    #[default]
    Neutral,
    Page,
    Chat,
}

impl FindHintKind {
    fn placeholder(self) -> &'static str {
        match self {
            Self::Neutral => "Find",
            Self::Page => "Find in page",
            Self::Chat => "Find in chat",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindMatchRef {
    /// Target tab containing the match.
    pub tab: TabId,
    /// 0-based PDF page or AI transcript entry index.
    pub unit: usize,
    /// Occurrence index within that page or message.
    pub local: usize,
}

/// Compact match index: per-tab, per-unit counts instead of one struct per
/// occurrence. A single-character query over a long book no longer allocates
/// millions of match entries.
#[derive(Clone, Debug)]
pub struct FindMatchGroup {
    tab: TabId,
    counts: FindMatchCounts,
}

#[derive(Clone, Debug)]
enum FindMatchCounts {
    Pdf(Vec<usize>),
    Ai(Vec<(usize, usize)>),
}

#[derive(Clone, Debug, Default)]
pub struct FindMatchIndex {
    groups: Vec<FindMatchGroup>,
    total: usize,
}

impl FindMatchIndex {
    pub fn push_pdf(&mut self, tab: TabId, counts: Vec<usize>) {
        self.total += counts.iter().sum::<usize>();
        self.groups.push(FindMatchGroup {
            tab,
            counts: FindMatchCounts::Pdf(counts),
        });
    }

    pub fn push_ai(&mut self, tab: TabId, counts: Vec<(usize, usize)>) {
        self.total += counts.iter().map(|(_, count)| count).sum::<usize>();
        self.groups.push(FindMatchGroup {
            tab,
            counts: FindMatchCounts::Ai(counts),
        });
    }

    pub fn update_pdf_count(&mut self, tab: TabId, unit: usize, count: usize) -> bool {
        let Some(group) = self.groups.iter_mut().find(|group| group.tab == tab) else {
            return false;
        };
        let FindMatchCounts::Pdf(counts) = &mut group.counts else {
            return false;
        };
        let Some(slot) = counts.get_mut(unit) else {
            return false;
        };
        if *slot == count {
            return false;
        }
        self.total = self.total.saturating_sub(*slot).saturating_add(count);
        *slot = count;
        true
    }

    pub fn len(&self) -> usize {
        self.total
    }

    pub fn is_empty(&self) -> bool {
        self.total == 0
    }

    pub fn clear(&mut self) {
        self.groups.clear();
        self.total = 0;
    }

    pub fn get(&self, mut index: usize) -> Option<FindMatchRef> {
        if index >= self.total {
            return None;
        }
        for group in &self.groups {
            match &group.counts {
                FindMatchCounts::Pdf(counts) => {
                    for (unit, &count) in counts.iter().enumerate() {
                        if index < count {
                            return Some(FindMatchRef {
                                tab: group.tab,
                                unit,
                                local: index,
                            });
                        }
                        index -= count;
                    }
                }
                FindMatchCounts::Ai(counts) => {
                    for &(unit, count) in counts {
                        if index < count {
                            return Some(FindMatchRef {
                                tab: group.tab,
                                unit,
                                local: index,
                            });
                        }
                        index -= count;
                    }
                }
            }
        }
        None
    }

    pub fn position_of(&self, target: &FindMatchRef) -> Option<usize> {
        let mut offset = 0;
        for group in &self.groups {
            match &group.counts {
                FindMatchCounts::Pdf(counts) => {
                    if group.tab == target.tab
                        && target.unit < counts.len()
                        && target.local < counts[target.unit]
                    {
                        return Some(
                            offset + counts[..target.unit].iter().sum::<usize>() + target.local,
                        );
                    }
                    offset += counts.iter().sum::<usize>();
                }
                FindMatchCounts::Ai(counts) => {
                    if group.tab == target.tab {
                        for &(unit, count) in counts {
                            if unit == target.unit && target.local < count {
                                return Some(offset + target.local);
                            }
                            offset += count;
                        }
                    } else {
                        offset += counts.iter().map(|(_, count)| count).sum::<usize>();
                    }
                }
            }
        }
        None
    }

    #[cfg(test)]
    pub fn from_refs(refs: &[FindMatchRef]) -> Self {
        let mut index = FindMatchIndex::default();
        for found in refs {
            if let Some(group) = index.groups.iter_mut().find(|group| group.tab == found.tab) {
                match &mut group.counts {
                    FindMatchCounts::Pdf(counts) => {
                        if counts.len() <= found.unit {
                            counts.resize(found.unit + 1, 0);
                        }
                        counts[found.unit] = counts[found.unit].max(found.local + 1);
                    }
                    FindMatchCounts::Ai(counts) => {
                        if !counts.iter().any(|(unit, _)| *unit == found.unit) {
                            counts.push((found.unit, found.local + 1));
                        }
                    }
                }
            } else if found.unit == 0 {
                index.push_pdf(found.tab, vec![found.local + 1]);
            } else {
                index.push_pdf(found.tab, vec![0; found.unit + 1]);
                if let Some(group) = index.groups.last_mut()
                    && let FindMatchCounts::Pdf(counts) = &mut group.counts
                {
                    counts[found.unit] = found.local + 1;
                }
            }
            index.total = index.total.max(found.local + 1);
        }
        // Recompute totals from the groups so multi-unit fixtures are exact.
        index.total = index
            .groups
            .iter()
            .map(|group| match &group.counts {
                FindMatchCounts::Pdf(counts) => counts.iter().sum::<usize>(),
                FindMatchCounts::Ai(counts) => counts.iter().map(|(_, c)| c).sum::<usize>(),
            })
            .sum();
        index
    }
}

#[derive(Clone, Debug, Default)]
pub struct PdfPageFind {
    /// Lowercased whitespace-collapsed search text once extracted.
    pub text: Option<String>,
    pub failed: bool,
    pub match_count: usize,
}

impl PdfPageFind {
    pub fn is_missing(&self) -> bool {
        self.text.is_none() && !self.failed
    }
}

#[derive(Clone, Debug)]
pub struct PdfCorpus {
    pub generation: u64,
    pub pages: Vec<PdfPageFind>,
    pub scanned_cached: bool,
    first_missing: usize,
}

impl PdfCorpus {
    pub fn new(generation: u64, page_count: usize) -> Self {
        Self {
            generation,
            pages: vec![PdfPageFind::default(); page_count],
            scanned_cached: false,
            first_missing: 0,
        }
    }

    /// Store extracted page text and compute its match count for `query`.
    pub fn capture(&mut self, page: usize, text: String, query: &str) -> bool {
        let Some(slot) = self.pages.get_mut(page) else {
            return false;
        };
        if slot.text.is_some() {
            return false;
        }
        slot.match_count = count_search_matches(&text, query);
        slot.text = Some(text);
        slot.failed = false;
        self.advance_cursor();
        true
    }

    pub fn mark_failed(&mut self, page: usize) -> bool {
        let Some(slot) = self.pages.get_mut(page) else {
            return false;
        };
        if slot.text.is_some() || slot.failed {
            return false;
        }
        slot.failed = true;
        self.advance_cursor();
        true
    }

    pub fn recalc(&mut self, query: &str) {
        for page in &mut self.pages {
            page.match_count = page
                .text
                .as_deref()
                .map_or(0, |text| count_search_matches(text, query));
        }
    }

    pub fn has_pending(&self) -> bool {
        self.first_missing < self.pages.len()
    }

    fn advance_cursor(&mut self) {
        while self
            .pages
            .get(self.first_missing)
            .is_some_and(|slot| !slot.is_missing())
        {
            self.first_missing += 1;
        }
    }

    /// Keep a small window of text jobs alive across frames. Counting already
    /// queued pages toward the limit prevents idle frames growing the backlog.
    pub fn prepare_text_requests(
        &mut self,
        doc: &mut Document,
        query: &str,
        requests: &mut Vec<(u64, usize, i64)>,
    ) -> bool {
        const WINDOW: usize = 16;
        let mut pending = 0;
        let mut changed = false;
        for page in self.first_missing..self.pages.len() {
            if !self.pages[page].is_missing() {
                continue;
            }
            if let Some(text_page) = doc.text_page(page) {
                changed |= self.capture(page, text_page.search_text(), query);
            } else if doc.text_failed(page) {
                changed |= self.mark_failed(page);
            } else {
                doc.desired_text_pages.insert(page);
                if !doc.text_is_requested(page) {
                    doc.mark_text_requested(page);
                    requests.push((self.generation, page, 5000 + page as i64));
                }
                pending += 1;
                if pending == WINDOW {
                    break;
                }
            }
        }
        changed
    }
}

/// Cached visible chat message texts for one AI tab. Only user bubbles and
/// assistant final prose are included (no reasoning, tool rows or cards).
#[derive(Clone, Debug)]
pub struct AiTabCache {
    /// The exact entries snapshot the cached texts came from. Holding the Arc
    /// keeps its address unique, so a freed-and-reused allocation can't look
    /// like the same source.
    entries: Arc<Vec<ChatEntry>>,
    pub has_live: bool,
    /// `(entry index, normalized visible text)`.
    pub texts: Vec<(usize, String)>,
    pub query: String,
    /// `(entry index, match count)` for entries with at least one match.
    pub counts: Vec<(usize, usize)>,
}

impl AiTabCache {
    pub fn new(entries: Arc<Vec<ChatEntry>>, has_live: bool, texts: Vec<(usize, String)>) -> Self {
        Self {
            entries,
            has_live,
            texts,
            query: String::new(),
            counts: Vec::new(),
        }
    }

    pub fn same_source(&self, entries: &Arc<Vec<ChatEntry>>, has_live: bool) -> bool {
        Arc::ptr_eq(&self.entries, entries) && self.has_live == has_live
    }

    pub fn set_query(&mut self, query: &str) -> bool {
        if self.query == query {
            return false;
        }
        self.query.clear();
        self.query.push_str(query);
        self.counts.clear();
        if !query.is_empty() {
            for (entry, text) in &self.texts {
                let count = count_search_matches(text, query);
                if count > 0 {
                    self.counts.push((*entry, count));
                }
            }
        }
        true
    }
}

#[derive(Clone, Default)]
pub struct AiFindPaint {
    pub query: String,
    /// `(entry index, occurrence index within that entry)` of the current match.
    pub current: Option<(usize, usize)>,
    pub reveal_entry: Option<usize>,
}

#[derive(Default)]
pub struct FindState {
    pub open: bool,
    pub window: FindWindow,
    pub query: String,
    /// Raw query text `normalized_query` was computed from.
    pub raw_query: String,
    pub normalized_query: String,
    pub focus_frames: u8,
    pub input_focused: bool,
    pub current: usize,
    pub current_ref: Option<FindMatchRef>,
    pub matches: FindMatchIndex,
    pub targets: Vec<TabId>,
    pub target_hint: FindHintKind,
    pub corpora: HashMap<u64, PdfCorpus>,
    pub ai_cache: HashMap<TabId, AiTabCache>,
    pub reveal: Option<FindMatchRef>,
    pub ai_reveal: HashMap<TabId, usize>,
    pub searching: bool,
}

impl FindState {
    pub fn open_for(&mut self, window: FindWindow) {
        if self.open && self.window == window {
            self.focus_frames = 2;
            return;
        }
        self.open = true;
        self.window = window;
        self.focus_frames = 2;
        self.matches.clear();
        self.current = 0;
        self.current_ref = None;
        self.reveal = None;
        self.ai_reveal.clear();
        self.searching = !self.normalized_query.is_empty();
    }

    pub fn close(&mut self) {
        self.open = false;
        self.focus_frames = 0;
        self.input_focused = false;
        self.matches.clear();
        self.current = 0;
        self.current_ref = None;
        self.reveal = None;
        self.targets.clear();
        self.target_hint = FindHintKind::Neutral;
        self.corpora.clear();
        self.ai_cache.clear();
        self.ai_reveal.clear();
        self.searching = false;
        self.raw_query.clear();
        self.normalized_query.clear();
    }

    pub fn on_query_changed(&mut self) {
        self.raw_query.clear();
        self.normalized_query.clear();
        self.matches.clear();
        self.current = 0;
        self.current_ref = None;
        self.reveal = None;
        self.ai_reveal.clear();
        self.searching = true;
    }

    pub fn next_match(&mut self) {
        self.step_match(1);
    }

    pub fn prev_match(&mut self) {
        self.step_match(-1);
    }

    /// Keep the selected occurrence stable as workers finish out of order.
    /// Only earlier groups/pages shift its ordinal; avoid rescanning the book
    /// for every incoming page.
    pub fn update_pdf_count(&mut self, tab: TabId, page: usize, count: usize) -> bool {
        let old_total = self.matches.len();
        if !self.matches.update_pdf_count(tab, page, count) {
            return false;
        }
        let Some(current) = &self.current_ref else {
            self.fix_current();
            return true;
        };
        if current.tab == tab && current.unit == page && current.local >= count {
            self.fix_current();
            return true;
        }
        let earlier = if current.tab == tab {
            page < current.unit
        } else {
            self.matches
                .groups
                .iter()
                .take_while(|group| group.tab != current.tab)
                .any(|group| group.tab == tab)
        };
        if earlier {
            self.current = self.current + self.matches.len() - old_total;
        }
        true
    }

    fn step_match(&mut self, delta: isize) {
        if self.matches.is_empty() {
            return;
        }
        let len = self.matches.len() as isize;
        let next = (self.current as isize + delta).rem_euclid(len) as usize;
        self.current = next;
        self.current_ref = self.matches.get(next);
        self.reveal = self.current_ref.clone();
    }

    pub fn is_target(&self, tab: TabId) -> bool {
        self.open && self.targets.contains(&tab)
    }

    pub fn current_for_tab(&self, tab: TabId) -> Option<(usize, usize)> {
        self.current_ref
            .as_ref()
            .filter(|found| found.tab == tab)
            .map(|found| (found.unit, found.local))
    }

    pub fn ai_paint(&self, tab: TabId) -> Option<AiFindPaint> {
        if !self.is_target(tab) {
            return None;
        }
        Some(AiFindPaint {
            query: self.query.clone(),
            current: self.current_for_tab(tab),
            reveal_entry: self.ai_reveal.get(&tab).copied(),
        })
    }

    pub fn counter_text(&self) -> String {
        if self.normalized_query.is_empty() {
            return String::new();
        }
        if self.matches.is_empty() {
            if self.searching {
                "Searching".to_string()
            } else {
                "No results".to_string()
            }
        } else {
            format!("{}/{}", self.current + 1, self.matches.len())
        }
    }

    pub fn fix_current(&mut self) {
        if self.matches.is_empty() {
            self.current = 0;
            self.current_ref = None;
            self.reveal = None;
            return;
        }
        if let Some(current) = &self.current_ref
            && let Some(position) = self.matches.position_of(current)
        {
            self.current = position;
            return;
        }
        self.current = 0;
        self.current_ref = self.matches.get(0);
        self.reveal = self.current_ref.clone();
    }
}

/// Text entries shown in the AI transcript as visible chat messages: user
/// bubbles and the final assistant prose of each turn. Texts are returned in
/// render order and normalized for search.
pub fn ai_visible_texts(entries: &[ChatEntry], has_live: bool) -> Vec<(usize, String)> {
    let limit = if has_live {
        entries
            .iter()
            .rposition(|entry| matches!(entry, ChatEntry::User { .. }))
            .map(|index| index + 1)
            .unwrap_or(0)
    } else {
        entries.len()
    };
    let mut out = Vec::new();
    let mut index = 0;
    while index < limit {
        match &entries[index] {
            ChatEntry::User { text, .. } => {
                let normalized = normalize_search_text(text);
                if !normalized.is_empty() {
                    out.push((index, normalized));
                }
                index += 1;
            }
            ChatEntry::Assistant { .. } | ChatEntry::ToolCall { .. } | ChatEntry::Image { .. } => {
                let start = index;
                while index < limit
                    && matches!(
                        entries[index],
                        ChatEntry::Assistant { .. }
                            | ChatEntry::ToolCall { .. }
                            | ChatEntry::Image { .. }
                    )
                {
                    index += 1;
                }
                let last =
                    (start..index)
                        .rev()
                        .find_map(|entry_index| match &entries[entry_index] {
                            ChatEntry::Assistant { text, .. } if !text.trim().is_empty() => {
                                Some((entry_index, text))
                            }
                            _ => None,
                        });
                if let Some((last, text)) = last {
                    let visible = crate::ai_ui::markdown_visible_text(text);
                    let normalized = normalize_search_text(&visible);
                    if !normalized.is_empty() {
                        out.push((last, normalized));
                    }
                }
            }
            ChatEntry::Presentation(_)
            | ChatEntry::QuizSetup { .. }
            | ChatEntry::QuizAttempt { .. } => {
                index += 1;
            }
        }
    }
    out
}

fn normalized_with_byte_map(text: &str) -> (Vec<char>, Vec<(usize, usize)>) {
    let mut chars = Vec::new();
    let mut map = Vec::new();
    let mut last_space = true;
    for (index, ch) in text.char_indices() {
        let end = index + ch.len_utf8();
        if ch.is_whitespace() {
            if !last_space {
                chars.push(' ');
                map.push((index, end));
                last_space = true;
            }
        } else {
            for lower in ch.to_lowercase() {
                chars.push(lower);
                map.push((index, end));
            }
            last_space = false;
        }
    }
    while chars.last() == Some(&' ') {
        chars.pop();
        map.pop();
    }
    (chars, map)
}

/// Byte ranges of non-overlapping, case-insensitive, whitespace-collapsed
/// matches of `query` in `text`.
pub fn byte_matches(text: &str, query: &str) -> Vec<(usize, usize)> {
    let needle: Vec<char> = normalize_search_text(query).chars().collect();
    if needle.is_empty() {
        return Vec::new();
    }
    let (haystack, map) = normalized_with_byte_map(text);
    if needle.len() > haystack.len() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut index = 0;
    while index + needle.len() <= haystack.len() {
        if haystack[index..index + needle.len()] == needle[..] {
            let (start, _) = map[index];
            let (_, end) = map[index + needle.len() - 1];
            out.push((start, end));
            index += needle.len();
        } else {
            index += 1;
        }
    }
    out
}

/// Count matches for a raw query in raw (non-normalized) text.
pub fn count_matches(text: &str, query: &str) -> usize {
    byte_matches(text, query).len()
}

/// Floating browser-style find bar anchored at the top-right of `anchor`.
/// Returns the bar's screen rect so callers can block clicks through it.
pub fn find_bar_ui(
    ctx: &egui::Context,
    pal: &Palette,
    state: &mut FindState,
    anchor: Rect,
    top_inset: f32,
) -> Option<Rect> {
    if !state.open {
        return None;
    }
    let width = FIND_BAR_WIDTH.min((anchor.width() - 16.0).max(260.0));
    let x = (anchor.center().x - width * 0.5).clamp(
        anchor.min.x + 8.0,
        (anchor.max.x - width - 8.0).max(anchor.min.x + 8.0),
    );
    let pos = pos2(x, anchor.min.y + top_inset);
    let area = egui::Area::new(egui::Id::unique(("jpdf-find-bar", state.window)))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            popover_frame(pal).show(ui, |ui| {
                ui.set_width(width - 12.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
                    let counter_w = 58.0;
                    let input_w = (width - 12.0 - counter_w - 30.0 * 3.0 - 4.0 * 4.0 - 4.0)
                        .clamp(120.0, 186.0);
                    let edit_id = egui::Id::unique(("jpdf-find-input", state.window));
                    let focused = ui.memory(|memory| memory.has_focus(edit_id));
                    if focused {
                        if ui.input_mut(|input| input.consume_key(Modifiers::SHIFT, Key::Enter)) {
                            state.prev_match();
                        } else if ui
                            .input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter))
                        {
                            state.next_match();
                        }
                    }
                    let placeholder = state.target_hint.placeholder().to_string();
                    let _input_frame = Frame::NONE
                        .fill(pal.input_bg)
                        .stroke(Stroke::new(
                            1.0,
                            if focused {
                                pal.accent
                            } else {
                                pal.hairline_soft
                            },
                        ))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::symmetric(7, 4))
                        .show(ui, |ui| {
                            ui.set_width(input_w - 14.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing = vec2(5.0, 0.0);
                                let (icon_rect, _) =
                                    ui.allocate_exact_size(vec2(13.0, 16.0), Sense::hover());
                                paint_icon(
                                    ui.painter(),
                                    icon_rect,
                                    FIND_ICON,
                                    if focused { pal.accent_text } else { pal.muted },
                                    1.6,
                                );
                                let response = ui.add(
                                    egui::TextEdit::singleline(&mut state.query)
                                        .id(edit_id)
                                        .font(fonts::ui(13.0))
                                        .text_color(pal.ink)
                                        .hint_text(RichText::new(placeholder).color(pal.muted))
                                        .frame(Frame::NONE)
                                        .desired_width(input_w - 14.0 - 13.0 - 5.0)
                                        .margin(Margin::same(0)),
                                );
                                if state.focus_frames > 0 {
                                    response.request_focus();
                                    if state.focus_frames == 2 {
                                        let mut text_state =
                                            egui::text_edit::TextEditState::load(ui.ctx(), edit_id)
                                                .unwrap_or_default();
                                        text_state.cursor.set_char_range(Some(
                                            egui::text::CCursorRange::select_all_str(&state.query),
                                        ));
                                        text_state.store(ui.ctx(), edit_id);
                                    }
                                    state.focus_frames -= 1;
                                }
                                state.input_focused = response.has_focus();
                                if response.changed() {
                                    state.on_query_changed();
                                }
                            });
                        });
                    let (counter_rect, _) =
                        ui.allocate_exact_size(vec2(counter_w, 30.0), Sense::hover());
                    let counter = state.counter_text();
                    if !counter.is_empty() {
                        ui.painter().text(
                            counter_rect.center(),
                            Align2::CENTER_CENTER,
                            counter,
                            fonts::ui(11.5),
                            pal.muted,
                        );
                    }
                    let has_matches = !state.matches.is_empty();
                    if icon_button(
                        ui,
                        pal,
                        Icon::ChevronUp,
                        "Previous match (Shift+Enter)",
                        false,
                        has_matches,
                    )
                    .clicked()
                    {
                        state.prev_match();
                    }
                    if icon_button(
                        ui,
                        pal,
                        Icon::ChevronDown,
                        "Next match (Enter)",
                        false,
                        has_matches,
                    )
                    .clicked()
                    {
                        state.next_match();
                    }
                    if icon_button(ui, pal, Icon::X, "Close find (Esc)", false, true).clicked() {
                        state.close();
                    }
                });
            });
        });
    Some(area.response.rect)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_matches_are_case_insensitive_and_whitespace_collapsed() {
        let text = "Hello   WORLD\nsecond line";
        assert_eq!(byte_matches(text, "hello world"), vec![(0, 13)]);
        assert_eq!(byte_matches(text, "SECOND  line"), vec![(14, 25)]);
        assert_eq!(byte_matches(text, "world hello").len(), 0);
        assert_eq!(count_matches("aa aa", "aa"), 2);
    }

    #[test]
    fn find_bar_renders_counter_and_results_in_both_themes() {
        for dark in [false, true] {
            let ctx = egui::Context::default();
            crate::theme::install_fonts(&ctx);
            let pal = crate::theme::palette(dark);
            let mut state = FindState {
                open: true,
                normalized_query: "needle".to_string(),
                matches: FindMatchIndex::from_refs(&[
                    FindMatchRef {
                        tab: 1,
                        unit: 0,
                        local: 0,
                    },
                    FindMatchRef {
                        tab: 1,
                        unit: 1,
                        local: 0,
                    },
                ]),
                ..Default::default()
            };
            state.fix_current();
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 800.0))),
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw, |ui| {
                let anchor = Rect::from_min_size(pos2(0.0, 48.0), vec2(1200.0, 720.0));
                let rect = find_bar_ui(ui.ctx(), &pal, &mut state, anchor, 40.0).unwrap();
                assert!(rect.width() >= 300.0);
                assert!(rect.max.x <= anchor.max.x);
                assert!(
                    (rect.center().x - anchor.center().x).abs() < 1.5,
                    "rect={rect:?} anchor={anchor:?}"
                );
            });
            output.textures_delta.clear();
            assert!(!output.shapes.is_empty());
            assert_eq!(state.counter_text(), "1/2");
        }
    }

    #[test]
    fn ai_visible_texts_only_include_bubbles_and_final_prose() {
        let entries = vec![
            ChatEntry::User {
                text: "Alpha Beta".to_string(),
                images: Vec::new(),
                files: Vec::new(),
            },
            ChatEntry::Assistant {
                text: "Working thought".to_string(),
                reasoning: "secret needle".to_string(),
                duration_ms: None,
            },
            ChatEntry::ToolCall {
                call_id: "call-1".to_string(),
                name: "get_page_text".to_string(),
                arguments: "{\"page\":1}".to_string(),
                output_text: Some("needle".to_string()),
                output_images: 0,
                is_error: false,
            },
            ChatEntry::Assistant {
                text: "Final **Needle** answer".to_string(),
                reasoning: String::new(),
                duration_ms: Some(1200),
            },
        ];
        let texts = ai_visible_texts(&entries, false);
        assert_eq!(texts.len(), 2);
        assert_eq!(texts[0].0, 0);
        assert!(texts[0].1.contains("alpha beta"));
        assert_eq!(texts[1].0, 3);
        assert!(texts[1].1.contains("final needle answer"));
        assert!(!texts[1].1.contains("secret"));
        let live = ai_visible_texts(&entries, true);
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].0, 0);
    }

    #[test]
    fn compact_match_index_resolves_units_and_keeps_memory_bounded() {
        let counts = vec![500usize; 2_000];
        let mut index = FindMatchIndex::default();
        index.push_pdf(7, counts);
        assert_eq!(index.len(), 1_000_000);
        let first = index.get(500).unwrap();
        assert_eq!((first.tab, first.unit, first.local), (7, 1, 0));
        let last = index.get(999_999).unwrap();
        assert_eq!((last.tab, last.unit, last.local), (7, 1999, 499));
        assert!(index.get(1_000_000).is_none());
        assert_eq!(index.position_of(&last), Some(999_999));
        assert!(index.update_pdf_count(7, 1, 2));
        assert_eq!(index.len(), 999_502);
        assert_eq!(index.get(500).unwrap().local, 0);
        // Counts only, not one struct per occurrence.
        match &index.groups[0].counts {
            FindMatchCounts::Pdf(counts) => assert_eq!(counts.len(), 2_000),
            FindMatchCounts::Ai(_) => panic!("expected PDF counts"),
        }
    }

    #[test]
    fn corpus_cursor_handles_late_pages_and_failed_extraction() {
        let mut corpus = PdfCorpus::new(7, 4);
        assert!(corpus.capture(2, "x x".into(), "x"));
        assert!(corpus.mark_failed(1));
        assert_eq!(corpus.first_missing, 0);
        assert!(corpus.capture(0, "x".into(), "x"));
        assert_eq!(corpus.first_missing, 3);
        assert!(corpus.has_pending());
        assert!(corpus.mark_failed(3));
        assert!(!corpus.has_pending());
        assert!(!corpus.mark_failed(3));
        corpus.recalc("xx");
        assert!(!corpus.has_pending());
        assert_eq!(corpus.pages[2].match_count, 0);
    }

    #[test]
    fn out_of_order_pages_keep_the_selected_occurrence_and_next_step() {
        let mut state = FindState::default();
        state.matches.push_pdf(2, vec![0; 3]);
        state.matches.push_pdf(1, vec![0; 5]);
        state.matches.push_ai(3, vec![(7, 1)]);
        assert!(state.update_pdf_count(1, 3, 2));
        state.next_match();
        let selected = state.current_ref.clone();
        state.reveal = None;
        assert!(state.update_pdf_count(1, 0, 4));
        assert!(state.update_pdf_count(2, 2, 3));
        assert!(state.update_pdf_count(1, 4, 1));
        assert!(!state.update_pdf_count(1, 4, 1));
        assert_eq!(state.current, 8);
        assert_eq!(state.current_ref, selected);
        assert_eq!(state.matches.get(state.current), selected);
        assert!(state.reveal.is_none());
        state.next_match();
        assert_eq!(state.current_for_tab(1), Some((4, 0)));
        state.next_match();
        assert_eq!(state.current_for_tab(3), Some((7, 0)));
        assert!(state.update_pdf_count(1, 0, 1));
        assert_eq!(state.current, 7);
        state.next_match();
        assert_eq!(state.current_for_tab(2), Some((2, 0)));
    }

    #[test]
    fn stepping_wraps_and_reveals_current_match() {
        let mut state = FindState {
            open: true,
            normalized_query: "x".to_string(),
            matches: FindMatchIndex::from_refs(&[
                FindMatchRef {
                    tab: 1,
                    unit: 0,
                    local: 0,
                },
                FindMatchRef {
                    tab: 1,
                    unit: 0,
                    local: 1,
                },
            ]),
            ..Default::default()
        };
        state.fix_current();
        assert_eq!(state.current, 0);
        assert_eq!(state.counter_text(), "1/2");
        state.next_match();
        assert_eq!(state.current, 1);
        assert_eq!(state.reveal.as_ref().unwrap().local, 1);
        state.next_match();
        assert_eq!(state.current, 0);
        state.prev_match();
        assert_eq!(state.current, 1);
    }
}
