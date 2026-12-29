//! Shared per-document state: one in-memory PDF session, its marks and undo
//! history, rendered GPU page cache and extracted text layers. Every tab, pane
//! and pop-out window that shows this PDF shares the same [`Document`] through
//! an `Rc<RefCell<Document>>`; views only keep their own camera/tool state.

use crate::engine::text::TextPage;
use crate::engine::{DocumentInfo, RenderKey, RenderedPage};
use crate::history::History;
use crate::model::{Annotation, AnnotationKind, MarkColor, new_mark_id};
use crate::storage::{BookRecord, limits};
use eframe::egui::{self, Context, TextureHandle, TextureOptions};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Instant;

pub const MAX_CACHED_TEXT_PAGES: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub enum SaveStatus {
    Idle,
    Saving,
    Saved,
    Error(String),
}

/// Shared mark history binding routed from the document into the app timeline.
type SharedHistory = Option<(Rc<RefCell<History>>, Weak<RefCell<Document>>)>;

/// Marks plus their unconfirmed AI status; undo must not confirm pending marks.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MarksSnapshot {
    pub annotations: Vec<Annotation>,
    pending_ai_marks: HashSet<String>,
}

pub struct CachedTexture {
    pub handle: TextureHandle,
    pub bytes: usize,
    pub last_used: u64,
}

pub(crate) struct RenderCandidate {
    pub scale: f32,
    pub priority: i64,
    pub on_screen: bool,
    pub target: Option<(RenderKey, f32)>,
}

pub struct Document {
    /// Unique id/generation used by the render engine for this open document.
    pub generation: u64,
    /// The tab that owns this PDF's saved reading position/view and library
    /// progress. Every open PDF has one; it is not necessarily the workspace's
    /// main/crowned tab.
    pub main_tab: Option<u64>,
    /// True when the PDF belongs to the Library and therefore follows Remember
    /// tabs and splits. Quick-opened external files stay untracked until added
    /// to the Library.
    pub in_library: bool,
    pub book_id: i64,
    pub path: String,
    pub title: String,
    pub info: Arc<DocumentInfo>,
    pub page_count: usize,

    /// Shared marks and undo/redo through the app's unified history.
    pub annotations: Vec<Annotation>,
    shared_history: SharedHistory,

    // Shared render and text caches.
    textures: HashMap<RenderKey, CachedTexture>,
    texture_clock: u64,
    texture_bytes: usize,
    cache_budget_bytes: usize,
    failed_pages: HashMap<RenderKey, String>,
    text_pages: HashMap<usize, Arc<TextPage>>,
    /// Insertion order of `text_pages` for evicting the oldest layers.
    text_order: VecDeque<usize>,
    text_requested: HashSet<usize>,
    text_failed: HashSet<usize>,

    /// Union of what all visible views of this document want this frame.
    pub desired_render: HashSet<RenderKey>,
    pub(crate) render_candidates: HashMap<RenderKey, RenderCandidate>,
    pub desired_text_pages: HashSet<usize>,

    // Persistence signals for the app.
    dirty_pages: Vec<usize>,
    /// Annotation ids spawned from unconfirmed AI mark proposals: visible in
    /// memory but excluded from SQLite until the user confirms them.
    pending_ai_marks: HashSet<String>,
    pub save_state: SaveStatus,
    save_saved_at: Option<Instant>,
}

impl Document {
    /// A restored PDF before first use. Engine generations start at one.
    /// No page geometry, marks, bytes or render jobs are held in this state.
    pub fn deferred(book: &BookRecord) -> Self {
        let mut doc = Self::new(
            0,
            book,
            DocumentInfo {
                pages: Vec::new(),
                outline: Vec::new(),
                has_outline: false,
            },
            Vec::new(),
        );
        doc.page_count = book.page_count.max(1);
        doc
    }

    pub fn is_deferred(&self) -> bool {
        self.generation == 0
    }

    pub fn new(
        generation: u64,
        book: &BookRecord,
        info: DocumentInfo,
        annotations: Vec<Annotation>,
    ) -> Self {
        let page_count = info.page_count();
        Document {
            generation,
            main_tab: None,
            in_library: false,
            book_id: book.id,
            path: book.path.clone(),
            title: book.title.clone(),
            info: Arc::new(info),
            page_count,
            annotations,
            shared_history: None,
            textures: HashMap::new(),
            texture_clock: 0,
            texture_bytes: 0,
            cache_budget_bytes: 256 * 1024 * 1024,
            failed_pages: HashMap::new(),
            text_pages: HashMap::new(),
            text_order: VecDeque::new(),
            text_requested: HashSet::new(),
            text_failed: HashSet::new(),
            desired_render: HashSet::new(),
            render_candidates: HashMap::new(),
            desired_text_pages: HashSet::new(),
            dirty_pages: Vec::new(),
            pending_ai_marks: HashSet::new(),
            save_state: SaveStatus::Idle,
            save_saved_at: None,
        }
    }

    pub fn page_count(&self) -> usize {
        self.page_count
    }

    // ---------------------------------------------------------------------
    // Persistence and save state
    // ---------------------------------------------------------------------

    pub fn expire_saved_state(&mut self) {
        if matches!(self.save_state, SaveStatus::Saved)
            && self
                .save_saved_at
                .is_some_and(|t| t.elapsed() > std::time::Duration::from_millis(2200))
        {
            self.save_state = SaveStatus::Idle;
            self.save_saved_at = None;
        }
    }

    pub fn set_saved(&mut self) {
        self.save_state = SaveStatus::Saved;
        self.save_saved_at = Some(Instant::now());
    }

    pub fn set_save_error(&mut self, message: impl Into<String>) {
        self.save_state = SaveStatus::Error(message.into());
    }

    pub fn take_dirty_pages(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.dirty_pages)
    }

    pub fn mark_page_dirty(&mut self, page: usize) {
        if !self.dirty_pages.contains(&page) {
            self.dirty_pages.push(page);
        }
        self.save_state = SaveStatus::Saving;
        self.save_saved_at = None;
    }

    // ---------------------------------------------------------------------
    // Marks and undo/redo
    // ---------------------------------------------------------------------

    /// Route mark history into the app-wide unified undo/redo timeline.
    pub fn attach_history(&mut self, history: Rc<RefCell<History>>, weak: Weak<RefCell<Document>>) {
        self.shared_history = Some((history, weak));
    }

    pub fn snapshot(&self) -> MarksSnapshot {
        MarksSnapshot {
            annotations: self.annotations.clone(),
            pending_ai_marks: self.pending_ai_marks.clone(),
        }
    }

    pub fn push_undo(&mut self, previous: MarksSnapshot) {
        if let Some((history, weak)) = &self.shared_history {
            history
                .borrow_mut()
                .record_marks(weak.clone(), self.path.clone(), previous);
        }
    }

    pub fn record_history(&mut self) {
        let snapshot = self.snapshot();
        self.push_undo(snapshot);
    }

    /// Replace marks and pending status for an app-history undo/redo step,
    /// marking every affected page dirty. Returns the previous snapshot.
    pub fn replace_annotations_for_history(&mut self, snapshot: MarksSnapshot) -> MarksSnapshot {
        let previous_annotations = std::mem::replace(&mut self.annotations, snapshot.annotations);
        let previous_pending =
            std::mem::replace(&mut self.pending_ai_marks, snapshot.pending_ai_marks);
        self.after_history_change(&previous_annotations, &previous_pending);
        MarksSnapshot {
            annotations: previous_annotations,
            pending_ai_marks: previous_pending,
        }
    }

    fn after_history_change(&mut self, other: &[Annotation], other_pending: &HashSet<String>) {
        let mut pages: HashSet<usize> = self.annotations.iter().map(|a| a.page).collect();
        pages.extend(other.iter().map(|a| a.page));
        for page in pages {
            let old: Vec<&Annotation> = other.iter().filter(|a| a.page == page).collect();
            let new: Vec<&Annotation> =
                self.annotations.iter().filter(|a| a.page == page).collect();
            let old_pending: Vec<&Annotation> = old
                .iter()
                .copied()
                .filter(|a| other_pending.contains(&a.id))
                .collect();
            let new_pending: Vec<&Annotation> = new
                .iter()
                .copied()
                .filter(|a| self.pending_ai_marks.contains(&a.id))
                .collect();
            if old != new || old_pending != new_pending {
                self.mark_page_dirty(page);
            }
        }
    }

    /// Add a mark if the page isn't full; records one undo step.
    pub fn add_annotation(&mut self, annotation: Annotation) -> bool {
        let count = self
            .annotations
            .iter()
            .filter(|a| a.page == annotation.page)
            .count();
        if count >= limits::MAX_ANNOTATIONS_PER_PAGE {
            return false;
        }
        self.record_history();
        let page = annotation.page;
        self.annotations.push(annotation);
        self.mark_page_dirty(page);
        true
    }

    /// Add an unconfirmed AI mark: visible in memory like a real mark but
    /// excluded from SQLite persistence until confirmed.
    pub fn add_pending_ai_annotation(&mut self, annotation: Annotation) -> bool {
        let id = annotation.id.clone();
        if !self.add_annotation(annotation) {
            return false;
        }
        self.pending_ai_marks.insert(id);
        true
    }

    /// Let pending AI marks be written to SQLite on the next save.
    pub fn confirm_ai_annotations(&mut self, ids: &[String]) {
        for id in ids {
            if self.pending_ai_marks.remove(id)
                && let Some(annotation) = self.annotations.iter().find(|a| &a.id == id)
            {
                let page = annotation.page;
                self.mark_page_dirty(page);
            }
        }
    }

    /// Drop pending AI marks without recording undo history.
    pub fn remove_ai_annotations_now(&mut self, ids: &[String]) -> bool {
        let mut removed = false;
        for id in ids {
            self.pending_ai_marks.remove(id);
            if self.remove_annotation_now(id).is_some() {
                removed = true;
            }
        }
        removed
    }

    /// Drop AI marks as one undoable step (used by Discard).
    pub fn remove_ai_annotations(&mut self, ids: &[String]) -> bool {
        let exists = ids
            .iter()
            .any(|id| self.annotations.iter().any(|a| &a.id == id));
        if !exists {
            for id in ids {
                self.pending_ai_marks.remove(id);
            }
            return false;
        }
        self.record_history();
        self.remove_ai_annotations_now(ids);
        true
    }

    /// Marks on a page that should be written to SQLite (excludes unconfirmed
    /// AI marks).
    pub fn persisted_annotations_on_page(&self, page: usize) -> Vec<Annotation> {
        self.annotations
            .iter()
            .filter(|a| a.page == page && !self.pending_ai_marks.contains(&a.id))
            .cloned()
            .collect()
    }

    /// Remove a mark without touching undo history.
    pub fn remove_annotation_now(&mut self, id: &str) -> Option<Annotation> {
        let index = self.annotations.iter().position(|a| a.id == id)?;
        let removed = self.annotations.remove(index);
        self.mark_page_dirty(removed.page);
        Some(removed)
    }

    /// Remove a mark as a discrete undoable action.
    pub fn remove_annotation(&mut self, id: &str) {
        if !self.annotations.iter().any(|a| a.id == id) {
            return;
        }
        self.record_history();
        self.remove_annotation_now(id);
    }

    pub fn bookmarks(&self) -> Vec<usize> {
        let mut pages: Vec<usize> = self
            .annotations
            .iter()
            .filter(|a| matches!(a.kind, AnnotationKind::Bookmark {}))
            .map(|a| a.page)
            .collect();
        pages.sort_unstable();
        pages.dedup();
        pages
    }

    pub fn has_bookmark(&self, page: usize) -> bool {
        self.annotations
            .iter()
            .any(|a| a.page == page && matches!(a.kind, AnnotationKind::Bookmark {}))
    }

    /// Toggle/add/move bookmarks. Returns `false` when the page mark limit
    /// rejects the new bookmark.
    pub fn bookmark_page(&mut self, page: usize, multiple: bool, toggle: bool) -> bool {
        let page = page.clamp(1, self.page_count.max(1));
        let existing = self
            .annotations
            .iter()
            .find(|a| a.page == page && matches!(a.kind, AnnotationKind::Bookmark {}))
            .map(|a| a.id.clone());
        if let Some(id) = existing {
            if toggle {
                self.remove_annotation(&id);
            }
            return true;
        }
        let count_on_page = self.annotations.iter().filter(|a| a.page == page).count();
        if count_on_page >= limits::MAX_ANNOTATIONS_PER_PAGE {
            return false;
        }
        let previous: Vec<String> = if multiple {
            Vec::new()
        } else {
            self.annotations
                .iter()
                .filter(|a| matches!(a.kind, AnnotationKind::Bookmark {}))
                .map(|a| a.id.clone())
                .collect()
        };
        self.record_history();
        for id in &previous {
            self.remove_annotation_now(id);
        }
        self.annotations.push(Annotation {
            id: new_mark_id(),
            page,
            color: MarkColor::Red,
            kind: AnnotationKind::Bookmark {},
        });
        self.mark_page_dirty(page);
        true
    }

    pub fn sorted_annotations(&self) -> Vec<&Annotation> {
        let mut list: Vec<&Annotation> = self.annotations.iter().collect();
        list.sort_by(|a, b| {
            a.page
                .cmp(&b.page)
                .then(a.page_position().total_cmp(&b.page_position()))
        });
        list
    }

    // ---------------------------------------------------------------------
    // Render results and caches
    // ---------------------------------------------------------------------

    pub fn set_cache_budget(&mut self, budget_bytes: usize) {
        let budget = budget_bytes.max(16 * 1024 * 1024);
        if self.cache_budget_bytes == budget {
            return;
        }
        self.cache_budget_bytes = budget;
        self.evict_textures(budget);
    }

    pub fn cache_budget_bytes(&self) -> usize {
        self.cache_budget_bytes
    }

    pub fn on_page_rendered(
        &mut self,
        ctx: &Context,
        key: RenderKey,
        result: Result<RenderedPage, String>,
        budget_bytes: usize,
    ) {
        self.set_cache_budget(budget_bytes);
        match result {
            Ok(page) => {
                self.failed_pages.remove(&key);
                let stored_key = RenderKey {
                    page: key.page,
                    px_w: page.width,
                    px_h: page.height,
                };
                let image = egui::ColorImage::from_rgba_premultiplied(
                    [page.width as usize, page.height as usize],
                    &page.rgba,
                );
                let handle = ctx.load_texture(
                    format!(
                        "jpdf-page-{}-{}x{}",
                        stored_key.page, stored_key.px_w, stored_key.px_h
                    ),
                    image,
                    TextureOptions::LINEAR,
                );
                let bytes = page.rgba.len();
                self.texture_clock += 1;
                if let Some(old) = self.textures.insert(
                    stored_key,
                    CachedTexture {
                        handle,
                        bytes,
                        last_used: self.texture_clock,
                    },
                ) {
                    self.texture_bytes = self.texture_bytes.saturating_sub(old.bytes);
                }
                self.texture_bytes += bytes;
                self.evict_textures(budget_bytes);
            }
            Err(message) => {
                self.failed_pages.insert(key, message);
            }
        }
    }

    pub fn on_text_extracted(&mut self, page: usize, result: Result<TextPage, String>) {
        self.text_requested.remove(&page);
        match result {
            Ok(text_page) => {
                self.text_failed.remove(&page);
                if self.text_pages.insert(page, Arc::new(text_page)).is_none() {
                    self.text_order.push_back(page);
                }
                while self.text_order.len() > MAX_CACHED_TEXT_PAGES {
                    // A whole-document Find streams through this cache. Keep
                    // text used for visible selection/highlights resident.
                    let index = self
                        .text_order
                        .iter()
                        .take(MAX_CACHED_TEXT_PAGES)
                        .position(|page| !self.desired_text_pages.contains(page))
                        .unwrap_or(0);
                    if let Some(oldest) = self.text_order.remove(index) {
                        self.text_pages.remove(&oldest);
                    }
                }
            }
            Err(_) => {
                self.text_failed.insert(page);
            }
        }
    }

    pub fn cancel_text_requests(&mut self, pages: &[usize]) {
        for page in pages {
            self.text_requested.remove(page);
        }
    }

    fn evict_textures(&mut self, budget_bytes: usize) {
        let budget = budget_bytes.max(16 * 1024 * 1024);
        while self.texture_bytes > budget {
            // A recently painted preview must not evict an exact texture
            // required by another visible pane. Use LRU within each class.
            let Some((&oldest, _)) = self
                .textures
                .iter()
                .min_by_key(|(key, t)| (self.desired_render.contains(*key), t.last_used))
            else {
                break;
            };
            if let Some(removed) = self.textures.remove(&oldest) {
                self.texture_bytes = self.texture_bytes.saturating_sub(removed.bytes);
            }
        }
    }

    pub fn page_texture(&self, key: &RenderKey) -> Option<&TextureHandle> {
        self.textures.get(key).map(|t| &t.handle)
    }

    pub fn has_texture(&self, key: &RenderKey) -> bool {
        self.textures.contains_key(key)
    }

    pub fn has_failed_page(&self, key: &RenderKey) -> bool {
        self.failed_pages.contains_key(key)
    }

    pub fn failed_page_message(&self, key: &RenderKey) -> Option<&str> {
        self.failed_pages.get(key).map(String::as_str)
    }

    pub fn has_text_page(&self, page: usize) -> bool {
        self.text_pages.contains_key(&page)
    }

    pub fn text_page(&self, page: usize) -> Option<&Arc<TextPage>> {
        self.text_pages.get(&page)
    }

    pub fn text_is_requested(&self, page: usize) -> bool {
        self.text_requested.contains(&page)
    }

    pub fn mark_text_requested(&mut self, page: usize) {
        self.text_requested.insert(page);
    }

    pub fn text_failed(&self, page: usize) -> bool {
        self.text_failed.contains(&page)
    }

    pub fn touch_texture(&mut self, key: &RenderKey) {
        self.texture_clock += 1;
        let clock = self.texture_clock;
        if let Some(texture) = self.textures.get_mut(key) {
            texture.last_used = clock;
        }
    }

    pub fn best_preview(&self, page: usize, target_px: u64) -> Option<&TextureHandle> {
        let mut best: Option<(u64, u64, &CachedTexture)> = None;
        for (key, texture) in &self.textures {
            if key.page != page {
                continue;
            }
            let area = key.px_w as u64 * key.px_h as u64;
            let diff = area.abs_diff(target_px);
            let better = match best {
                None => true,
                Some((best_diff, best_area, _)) => {
                    diff < best_diff || (diff == best_diff && area > best_area)
                }
            };
            if better {
                best = Some((diff, area, texture));
            }
        }
        best.map(|(_, _, texture)| &texture.handle)
    }

    pub fn nearest_cached_key(&self, page: usize, target_px: u64) -> Option<RenderKey> {
        let mut best: Option<(u64, u64, RenderKey)> = None;
        for key in self.textures.keys() {
            if key.page != page {
                continue;
            }
            let area = key.px_w as u64 * key.px_h as u64;
            let diff = area.abs_diff(target_px);
            let better = match best {
                None => true,
                Some((best_diff, best_area, _)) => {
                    diff < best_diff || (diff == best_diff && area > best_area)
                }
            };
            if better {
                best = Some((diff, area, *key));
            }
        }
        best.map(|(_, _, key)| key)
    }

    pub fn texture_count(&self) -> usize {
        self.textures.len()
    }

    pub fn texture_bytes(&self) -> usize {
        self.texture_bytes
    }

    pub fn text_count(&self) -> usize {
        self.text_pages.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{DocumentInfo, PageInfo};
    use crate::model::{LayoutMode, NormRect, Rotation, ScrollDirection, ZoomMode};
    use crate::storage::BookRecord;

    fn test_document() -> Document {
        let book = BookRecord {
            id: 1,
            path: r"C:\Books\Math.pdf".to_string(),
            title: "Math".to_string(),
            page_count: 2,
            last_page: 1,
            zoom: ZoomMode::Width,
            layout: LayoutMode::Scroll,
            rotation: Rotation::ZERO,
            scroll_direction: ScrollDirection::Vertical,
            added_at: 0,
            last_opened_at: 0,
        };
        let info = DocumentInfo {
            pages: vec![
                PageInfo {
                    width: 612.0,
                    height: 792.0,
                };
                2
            ],
            outline: Vec::new(),
            has_outline: false,
        };
        Document::new(1, &book, info, Vec::new())
    }

    #[test]
    fn background_find_does_not_displace_visible_text() {
        let mut doc = test_document();
        doc.desired_text_pages.insert(0);
        for page in 0..MAX_CACHED_TEXT_PAGES * 2 {
            doc.on_text_extracted(page, Ok(TextPage::default()));
        }
        assert!(doc.has_text_page(0));
        assert!(doc.has_text_page(MAX_CACHED_TEXT_PAGES * 2 - 1));
        assert_eq!(doc.text_count(), MAX_CACHED_TEXT_PAGES);
    }

    #[test]
    fn pending_ai_marks_are_hidden_from_persistence_until_confirmed() {
        let mut doc = test_document();
        let highlight = Annotation {
            id: "ai-h".to_string(),
            page: 1,
            color: MarkColor::Yellow,
            kind: AnnotationKind::Highlight {
                rects: vec![NormRect::new(0.1, 0.2, 0.3, 0.05)],
                text: "Term".to_string(),
            },
        };
        let note = Annotation {
            id: "ai-n".to_string(),
            page: 1,
            color: MarkColor::Green,
            kind: AnnotationKind::Note {
                x: 0.68,
                y: 0.08,
                text: "Remember".to_string(),
            },
        };
        assert!(doc.add_pending_ai_annotation(highlight.clone()));
        assert!(doc.add_pending_ai_annotation(note.clone()));
        assert_eq!(doc.annotations.len(), 2);
        assert!(doc.persisted_annotations_on_page(1).is_empty());
        doc.confirm_ai_annotations(std::slice::from_ref(&highlight.id));
        let persisted = doc.persisted_annotations_on_page(1);
        assert_eq!(persisted, vec![highlight]);
        doc.confirm_ai_annotations(std::slice::from_ref(&note.id));
        assert_eq!(doc.persisted_annotations_on_page(1).len(), 2);
        let removed = doc.remove_ai_annotations(std::slice::from_ref(&note.id));
        assert!(removed);
        assert_eq!(doc.annotations.len(), 1);
        assert_eq!(doc.persisted_annotations_on_page(1).len(), 1);
    }

    #[test]
    fn undoing_discarded_pending_ai_mark_keeps_it_unconfirmed() {
        let doc = Rc::new(RefCell::new(test_document()));
        let history = Rc::new(RefCell::new(History::new(Default::default())));
        doc.borrow_mut()
            .attach_history(history.clone(), Rc::downgrade(&doc));
        let mark = Annotation {
            id: "ai-pending".to_string(),
            page: 1,
            color: MarkColor::Yellow,
            kind: AnnotationKind::Highlight {
                rects: vec![NormRect::new(0.1, 0.2, 0.3, 0.05)],
                text: "Term".to_string(),
            },
        };
        assert!(doc.borrow_mut().add_pending_ai_annotation(mark));
        assert!(
            doc.borrow_mut()
                .remove_ai_annotations(&["ai-pending".to_string()])
        );
        assert!(doc.borrow().persisted_annotations_on_page(1).is_empty());
        let Some(crate::history::HistoryEntry::Marks { before, .. }) =
            history.borrow_mut().pop_undo()
        else {
            panic!("expected mark history");
        };
        doc.borrow_mut().replace_annotations_for_history(before);
        assert_eq!(doc.borrow().annotations.len(), 1);
        assert!(doc.borrow().persisted_annotations_on_page(1).is_empty());
    }
}
