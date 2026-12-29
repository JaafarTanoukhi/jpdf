//! The document viewer: page layout, scrolling, zooming, page bitmaps, the
//! selectable text layer and the markup tools (highlight, note, pen, eraser).
//!
//! Pages are painted by hand inside one egui stage so the hot path stays
//! predictable: only pages near the viewport are considered, bitmaps are
//! requested from the background workers by exact pixel size, and the previous
//! bitmap (or nearest cached one) is stretched as a preview while zooming.

use crate::ai::overlay::{OverlayKind, OverlayMark};
pub use crate::document::SaveStatus;
use crate::document::{Document, MarksSnapshot, RenderCandidate};
use crate::engine::text::{PageRect, TextPage, TextSelection};
use crate::engine::{DocumentInfo, PageInfo, RenderKey, render_target};
use crate::icons::{Icon, paint_icon};
use crate::model::{
    Annotation, AnnotationKind, LayoutMode, MarkColor, NormPoint, NormRect, Rotation,
    ScrollDirection, ZoomMode, clamp_scale, clamp_to_page, new_mark_id, rotate_point, rotate_rect,
    unrotate_point,
};
use crate::storage::{clamp_point, limits, round_norm};
use crate::theme::{Palette, fonts, popover_shadow, with_alpha};
use crate::widgets::{ButtonKind, button, icon_button, popover_frame, swatch_dot};
use eframe::egui::text::LayoutJob;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontId, Galley, Id, Key, Layout, Margin,
    Order, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, TextureHandle, Ui, Vec2, pos2, vec2,
};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const PAGE_GAP: f32 = 12.0;
pub const PAGE_PAD: f32 = 20.0;

/// Visible targets have already been sized to fit. Fill any remaining space
/// with the nearest overscan pages.
fn plan_page_renders(
    candidates: &[(RenderKey, f32, i64, u64)],
    budget_bytes: usize,
) -> HashSet<RenderKey> {
    let budget = (budget_bytes as u64).max(16 * 1024 * 1024);
    let mut ordered: Vec<_> = candidates.iter().collect();
    ordered.sort_by_key(|(_, _, priority, _)| *priority);
    let mut selected = HashSet::new();
    let mut planned = 0u64;
    for (key, _, _, bytes) in ordered {
        if selected.contains(key) {
            continue;
        }
        if planned.saturating_add(*bytes) <= budget {
            selected.insert(*key);
            planned = planned.saturating_add(*bytes);
        }
    }
    selected
}

fn render_bytes(key: RenderKey) -> u64 {
    u64::from(key.px_w) * u64::from(key.px_h) * 4
}

/// Each pane contributes exact targets. Replan the union before the app drains
/// any requests, so two panes never independently spend the entire budget.
fn plan_document_renders(doc: &mut Document) {
    let budget = doc.cache_budget_bytes();
    let mut visible: Vec<_> = doc
        .render_candidates
        .iter()
        .filter(|(_, candidate)| candidate.on_screen)
        .map(|(&key, _)| render_bytes(key))
        .collect();
    // Smaller pages keep their full resolution. Split the rest evenly among
    // large pages, including both sides of a page boundary at high zoom.
    visible.sort_unstable();
    let mut remaining = budget as u64;
    let mut limit = remaining;
    for (index, &bytes) in visible.iter().enumerate() {
        limit = remaining / (visible.len() - index) as u64;
        if bytes > limit {
            break;
        }
        remaining -= bytes;
    }

    let mut targets = Vec::with_capacity(doc.render_candidates.len());
    for (&key, candidate) in &mut doc.render_candidates {
        let (target, scale) = if candidate.on_screen && render_bytes(key) > limit {
            let info = &doc.info.pages[key.page];
            let pixels = (limit / 4).max(1) as f64;
            let width = f64::from(info.width);
            let height = f64::from(info.height);
            let scale = ((pixels / (width * height)).sqrt()).min(pixels / width.max(height)) as f32;
            // Round down: a nearest-step quantization could exceed the share.
            let scale = scale.next_down().min(candidate.scale);
            let target = RenderKey {
                page: key.page,
                px_w: ((info.width * scale) as u32).max(1),
                px_h: ((info.height * scale) as u32).max(1),
            };
            (target, scale)
        } else {
            (key, candidate.scale)
        };
        candidate.target = Some((target, scale));
        let priority = if candidate.on_screen {
            candidate.priority
        } else {
            i64::MAX / 2 + candidate.priority
        };
        targets.push((target, scale, priority, render_bytes(target)));
    }
    doc.desired_render = plan_page_renders(&targets, budget);
}

pub const SCROLLBAR_GUTTER: f32 = 14.0;
const OVERSCAN_FRACTION: f32 = 0.75;
const ZOOM_DEBOUNCE: Duration = Duration::from_millis(140);
const FOCUS_DURATION: f32 = 2.4;
const TEXT_HIT_RADIUS_PT: f32 = 14.0;
/// Drag distance before a left-button press on empty page space becomes a pan.
const PAN_DRAG_THRESHOLD: f32 = 3.0;
/// Trackpad points accumulated before a Pages-layout swipe turns one page.
const WHEEL_PAGE_POINTS: f32 = 120.0;

// Sticky note cards.
const NOTE_COLLAPSED_W: f32 = 190.0;
const NOTE_EXPANDED_W: f32 = 280.0;
const NOTE_PAD: f32 = 10.0;
const NOTE_HEADER_H: f32 = 24.0;
const NOTE_MAX_TEXT_H: f32 = 220.0;
const NOTE_BUTTON: f32 = 22.0;
const NOTE_FONT_SIZE: f32 = 12.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Select,
    Note,
    Marker,
    Ask,
}

impl Tool {
    pub fn label(self) -> &'static str {
        match self {
            Tool::Select => "Select",
            Tool::Note => "Note",
            Tool::Marker => "Marker",
            Tool::Ask => "Ask",
        }
    }

    pub fn tooltip(self) -> &'static str {
        match self {
            Tool::Select => "Select text (V) · Ctrl+C copies",
            Tool::Note => "Add a sticky note (N)",
            Tool::Marker => "Marker (P)",
            Tool::Ask => "Ask AI about a region (R)",
        }
    }

    /// Keyboard shortcut letter shown in tooltips and handled by the app.
    pub fn key(self) -> Key {
        match self {
            Tool::Select => Key::V,
            Tool::Note => Key::N,
            Tool::Marker => Key::P,
            Tool::Ask => Key::R,
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Tool::Select => Icon::Select,
            Tool::Note => Icon::StickyNote,
            Tool::Marker => Icon::PenLine,
            Tool::Ask => Icon::Scan,
        }
    }
}

/// Work the viewer wants the engine to do (drained by the app after painting).
pub enum EngineRequest {
    Render {
        key: RenderKey,
        scale: f32,
        priority: i64,
    },
    Text {
        page: usize,
        priority: i64,
    },
}

/// Per-view parameters when opening a new tab over an existing document.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct ViewerConfig {
    pub zoom: ZoomMode,
    pub layout: LayoutMode,
    pub rotation: Rotation,
    pub scroll_direction: ScrollDirection,
    pub initial_page: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Anchor {
    Proportional {
        rx: f32,
        ry: f32,
    },
    Page {
        page: usize,
        nx: f32,
        ny: f32,
        local: Vec2,
    },
}

/// Complete per-view state captured before/after an undoable view action.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewSnapshot {
    page: usize,
    layout: LayoutMode,
    zoom: ZoomMode,
    rotation: Rotation,
    scroll_direction: ScrollDirection,
    scroll: Vec2,
    pending_anchor: Option<Anchor>,
    pending_jump: Option<usize>,
    pending_outline_jump: Option<(usize, f32)>,
    pending_reveal: Option<(usize, f32, f32)>,
    last_scale: f32,
    focus_mark: Option<String>,
    note_pinned: Option<String>,
}

#[derive(Clone, Debug)]
struct PageGeom {
    /// 0-based page index.
    page: usize,
    /// Screen rectangle of the page sheet.
    rect: Rect,
    natural: PageInfo,
    rot: Rotation,
}

#[derive(Clone, Debug)]
struct PageLayout {
    scale: f32,
    pages: Vec<PageGeom>,
    max_scroll: Vec2,
    content_size: Vec2,
}

/// Inputs that determine a page layout; identical inputs reuse last frame's
/// layout (idle frames, hover/typing repaints) instead of rebuilding it.
#[derive(Clone, Copy, PartialEq)]
struct LayoutCacheKey {
    stage: Rect,
    zoom: ZoomMode,
    layout: LayoutMode,
    rotation: Rotation,
    scroll_direction: ScrollDirection,
    page: usize,
    scroll: Vec2,
}

impl PageLayout {
    fn geom(&self, page: usize) -> Option<&PageGeom> {
        // Pages are stored in ascending page order in every layout mode.
        let index = self.pages.partition_point(|g| g.page < page);
        self.pages.get(index).filter(|g| g.page == page)
    }

    fn visible<'a>(
        &'a self,
        stage: Rect,
        overscan: f32,
    ) -> impl Iterator<Item = &'a PageGeom> + 'a {
        let bounds = stage.expand2(vec2(stage.width() * overscan, stage.height() * overscan));
        self.pages.iter().filter(move |g| g.rect.intersects(bounds))
    }
}

struct SelectionState {
    page: usize,
    anchor: usize,
    focus: usize,
    dragging: bool,
    selection: Option<TextSelection>,
}

struct NoteDraft {
    id: Option<String>,
    page: usize,
    x: f32,
    y: f32,
    color: MarkColor,
    text: String,
    focus_frames: u8,
}

struct InkDraft {
    page: usize,
    points: Vec<NormPoint>,
}

#[derive(Clone, Copy)]
struct RegionDraft {
    /// 0-based page index.
    page: usize,
    anchor: NormPoint,
    current: NormPoint,
}

/// A viewer gesture that should open or target the AI tab (taken by the app
/// after painting).
#[derive(Clone, Debug)]
pub enum ViewerAiAction {
    AskSelection { page: usize, text: String },
    AskRegion { page: usize, rect: NormRect },
}

struct NoteDrag {
    id: String,
    press: Pos2,
    grab: Vec2,
    moved: bool,
    history_recorded: bool,
}

/// In-progress left-button pan on free page/desk space.
#[derive(Clone, Copy)]
struct PanDrag {
    press: Pos2,
    start_scroll: Vec2,
    moved: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum NoteAction {
    Minimize,
    Edit,
    Delete,
}

struct NoteCardGeom {
    id: String,
    expanded: bool,
    rect: Rect,
    hover_rect: Rect,
    body: Rect,
    galley: Arc<Galley>,
    full_text_h: f32,
    max_scroll: f32,
    buttons: [Option<(NoteAction, Rect)>; 3],
}

struct FocusState {
    id: String,
    started: Instant,
}

pub struct Viewer {
    /// Shared document object (one per open PDF, shared by all tabs/panes).
    pub doc: Rc<RefCell<Document>>,
    info: Arc<DocumentInfo>,
    page_count: usize,

    // View state (restored / persisted per tab).
    /// Current page, 1-based.
    pub page: usize,
    /// Last page reached by user navigation/scroll; written to workspace.json
    /// while transient AI navigation only changes `page`.
    pub workspace_page: usize,
    /// True after an AI transient jump until the user navigates or scrolls.
    transient_navigation: bool,
    pub layout: LayoutMode,
    pub zoom: ZoomMode,
    pub rotation: Rotation,
    pub scroll_direction: ScrollDirection,
    scroll: Vec2,
    pending_anchor: Option<Anchor>,
    pending_jump: Option<usize>,
    /// Pending outline/chapter destination: 0-based page and normalized
    /// y-from-top position on the natural page.
    pending_outline_jump: Option<(usize, f32)>,
    pending_reveal: Option<(usize, f32, f32)>,
    /// Pending presentation fit: page index and normalized highlight region.
    pending_presentation_fit: Option<(usize, Option<NormRect>)>,
    /// Pages-layout wheel/swipe accumulator (in wheel notches).
    page_wheel_accum: f32,
    zoom_settling_until: Option<Instant>,
    last_stage: Rect,
    last_layout: Option<PageLayout>,
    layout_cache_key: Option<LayoutCacheKey>,
    pub last_scale: f32,

    // Marks and tools.
    pub tool: Tool,
    pub note_color: MarkColor,
    pub pen_color: MarkColor,
    pub notice: Option<(String, Instant)>,
    focus: Option<FocusState>,

    // In-progress interactions.
    selection: Option<SelectionState>,
    region_draft: Option<RegionDraft>,
    ai_action: Option<ViewerAiAction>,
    note_draft: Option<NoteDraft>,
    ink: Option<InkDraft>,
    popover_rect: Option<Rect>,
    scrollbar_drag: bool,
    selected_mark: Option<String>,
    mark_edit_mode: bool,
    mark_bar_rect: Option<Rect>,
    note_pinned: Option<String>,
    note_hover_suppressed: Option<String>,
    note_scroll: HashMap<String, f32>,
    note_drag: Option<NoteDrag>,
    pan_drag: Option<PanDrag>,

    /// Snapshot for a right-click erase gesture in progress (per view).
    erase_history_pending: Option<MarksSnapshot>,

    // Engine I/O for this view.
    requests: Vec<EngineRequest>,

    // Persistence signals for the active library record.
    pub progress_dirty: bool,
    pub view_dirty: bool,

    /// Pages/text extraction the current frame still wants; older queued work
    /// is dropped so rapid page skipping can't build a render backlog.
    desired_pages: HashSet<RenderKey>,
    desired_text_pages: HashSet<usize>,

    // Find overlay (global query, applied to this tab by the app).
    find_query: String,
    find_current: Option<(usize, usize)>,
    find_reveal: Option<(usize, usize)>,
    find_cache: HashMap<usize, Vec<Vec<PageRect>>>,
}

impl Viewer {
    pub fn new(doc: Rc<RefCell<Document>>, config: ViewerConfig) -> Self {
        let ViewerConfig {
            zoom,
            layout,
            rotation,
            scroll_direction,
            initial_page,
        } = config;
        let info = doc.borrow().info.clone();
        let page_count = doc.borrow().page_count();
        let view_dirty = !doc.borrow().is_deferred();
        let page = initial_page.clamp(1, page_count.max(1));
        let scroll_layout = layout == LayoutMode::Scroll;
        // `last_scale` doubles as the base for relative zoom actions before
        // the first layout (hidden/restored tabs): seed it from a saved
        // custom zoom instead of assuming 1.0.
        let last_scale = match zoom {
            ZoomMode::Custom(scale) => scale,
            _ => 1.0,
        };
        Viewer {
            doc,
            info,
            page_count,
            page,
            workspace_page: page,
            transient_navigation: false,
            layout,
            zoom,
            rotation,
            scroll_direction,
            scroll: Vec2::ZERO,
            pending_anchor: None,
            pending_jump: if scroll_layout && page > 1 {
                Some(page)
            } else {
                None
            },
            pending_outline_jump: None,
            pending_reveal: None,
            pending_presentation_fit: None,
            page_wheel_accum: 0.0,
            zoom_settling_until: None,
            last_stage: Rect::NOTHING,
            last_layout: None,
            layout_cache_key: None,
            last_scale,
            tool: Tool::Select,
            note_color: MarkColor::Yellow,
            pen_color: MarkColor::Red,
            notice: None,
            focus: None,
            selection: None,
            region_draft: None,
            ai_action: None,
            note_draft: None,
            ink: None,
            popover_rect: None,
            scrollbar_drag: false,
            selected_mark: None,
            mark_edit_mode: false,
            mark_bar_rect: None,
            note_pinned: None,
            note_hover_suppressed: None,
            note_scroll: HashMap::new(),
            note_drag: None,
            pan_drag: None,
            erase_history_pending: None,
            requests: Vec::new(),
            progress_dirty: false,
            // Persist the applied initial view (matters when the user's default
            // zoom/layout differ from the schema defaults).
            view_dirty,
            desired_pages: HashSet::new(),
            desired_text_pages: HashSet::new(),
            find_query: String::new(),
            find_current: None,
            find_reveal: None,
            find_cache: HashMap::new(),
        }
    }

    /// Bind real page geometry after a restored PDF is first opened. Keep
    /// any tool, layout or rotation changes made while the tab was hidden.
    pub fn document_loaded(&mut self) {
        self.info = self.doc.borrow().info.clone();
        self.page_count = self.info.page_count();
        self.page = self.page.min(self.page_count);
        self.workspace_page = self.workspace_page.min(self.page_count);
        self.pending_jump = self.pending_jump.map(|page| page.min(self.page_count));
    }

    /// Duplicate this view into a new tab over the same shared document,
    /// keeping the page, layout, zoom, rotation, scroll position and tool.
    pub fn duplicate(&self) -> Self {
        let mut viewer = Viewer::new(
            self.doc.clone(),
            ViewerConfig {
                zoom: self.zoom,
                layout: self.layout,
                rotation: self.rotation,
                scroll_direction: self.scroll_direction,
                initial_page: self.page,
            },
        );
        viewer.scroll = self.scroll;
        viewer.workspace_page = self.workspace_page;
        viewer.transient_navigation = self.transient_navigation;
        viewer.pending_anchor = self.pending_anchor;
        viewer.pending_jump = self.pending_jump;
        viewer.pending_outline_jump = self.pending_outline_jump;
        viewer.pending_reveal = self.pending_reveal;
        viewer.last_scale = self.last_scale;
        viewer.tool = self.tool;
        viewer.note_color = self.note_color;
        viewer.pen_color = self.pen_color;
        viewer
    }

    /// Reading position used to pick the active outline entry: 1-based page
    /// and normalized natural y-from-top of the page point at the top of the
    /// viewport (falling back to the page top).
    pub fn outline_position(&self) -> (usize, f32) {
        let page = self.page.clamp(1, self.page_count.max(1));
        let Some(layout) = &self.last_layout else {
            return (page, 0.0);
        };
        let stage = self.last_stage;
        if !stage.is_positive() {
            return (page, 0.0);
        }
        if self.layout == LayoutMode::Scroll && self.scroll_direction == ScrollDirection::Vertical {
            let probe = pos2(stage.center().x, stage.min.y + 4.0);
            // Vertical Scroll pages are stacked in ascending y order.
            let index = layout.pages.partition_point(|g| g.rect.max.y < probe.y);
            if let Some(geom) = layout.pages.get(index)
                && geom.rect.contains(probe)
            {
                let natural = norm_from_screen_clamped(geom, probe);
                return (geom.page + 1, natural.y);
            }
            if index > 0
                && let Some(geom) = layout.pages.get(index - 1)
            {
                // Viewport top sits in the gap after the previous page: keep
                // its last entry active instead of jumping to the next page.
                return (geom.page + 1, 1.0);
            }
            return (page, 0.0);
        }
        let Some(geom) = layout.geom(page - 1) else {
            return (page, 0.0);
        };
        let probe = if geom.rot.swapped() {
            // Natural y runs along the displayed horizontal axis for 90°/270°.
            let raw_x = match geom.rot.degrees() {
                90 => stage.max.x - 4.0,
                270 => stage.min.x + 4.0,
                _ => geom.rect.center().x,
            };
            pos2(
                raw_x.clamp(geom.rect.min.x, geom.rect.max.x),
                geom.rect.center().y,
            )
        } else {
            pos2(
                geom.rect.center().x,
                (stage.min.y + 4.0).clamp(geom.rect.min.y, geom.rect.max.y),
            )
        };
        let natural = norm_from_screen_clamped(geom, probe);
        (page, natural.y)
    }

    pub fn page_count(&self) -> usize {
        self.page_count
    }

    pub fn title(&self) -> String {
        self.doc.borrow().title.clone()
    }

    /// Clear per-view references to marks removed by another view or undo.
    pub fn prune_stale_refs(&mut self) {
        let has_refs = self.selected_mark.is_some()
            || self.note_pinned.is_some()
            || self.note_hover_suppressed.is_some()
            || self.note_drag.is_some()
            || self
                .note_draft
                .as_ref()
                .and_then(|d| d.id.as_deref())
                .is_some()
            || self.focus.is_some()
            || !self.note_scroll.is_empty();
        if !has_refs {
            return;
        }
        let doc = self.doc.borrow();
        let exists = |id: &str| doc.annotations.iter().any(|annotation| annotation.id == id);
        if self.selected_mark.as_deref().is_some_and(|id| !exists(id)) {
            self.selected_mark = None;
            self.mark_edit_mode = false;
            self.mark_bar_rect = None;
        }
        if self.note_pinned.as_deref().is_some_and(|id| !exists(id)) {
            self.note_pinned = None;
        }
        if self
            .note_hover_suppressed
            .as_deref()
            .is_some_and(|id| !exists(id))
        {
            self.note_hover_suppressed = None;
        }
        if self
            .note_drag
            .as_ref()
            .is_some_and(|drag| !exists(&drag.id))
        {
            self.note_drag = None;
        }
        if self
            .note_draft
            .as_ref()
            .and_then(|draft| draft.id.as_deref())
            .is_some_and(|id| !exists(id))
        {
            self.note_draft = None;
            self.popover_rect = None;
        }
        if self.focus.as_ref().is_some_and(|focus| !exists(&focus.id)) {
            self.focus = None;
        }
        self.note_scroll.retain(|id, _| exists(id));
    }

    pub fn viewport_height(&self) -> f32 {
        self.last_stage.height()
    }

    pub fn viewport_width(&self) -> f32 {
        self.last_stage.width()
    }

    fn is_horizontal_scroll(&self) -> bool {
        self.layout == LayoutMode::Scroll && self.scroll_direction == ScrollDirection::Horizontal
    }

    pub fn focused_id(&self) -> Option<&str> {
        self.focus.as_ref().map(|f| f.id.as_str())
    }

    /// Scroll the document along its reading axis by `amount` screen pixels
    /// (wheel-like), clamped to the current layout. Used by PageUp / PageDown.
    pub fn scroll_by(&mut self, amount: f32) {
        self.transient_navigation = false;
        if let Some(layout) = &self.last_layout {
            if self.is_horizontal_scroll() {
                self.scroll.x = (self.scroll.x + amount).clamp(0.0, layout.max_scroll.x);
            } else {
                self.scroll.y = (self.scroll.y + amount).clamp(0.0, layout.max_scroll.y);
            }
        }
    }

    // ---------------------------------------------------------------------
    // App-facing state
    // ---------------------------------------------------------------------

    pub fn take_requests(&mut self) -> Vec<EngineRequest> {
        // All panes have contributed by now. A later pane may have changed
        // the target size or displaced an overscan request from this pane.
        let doc = self.doc.borrow();
        self.requests.retain_mut(|request| {
            let EngineRequest::Render { key, scale, .. } = request else {
                return true;
            };
            let Some(target) = doc.render_candidates.get(key).and_then(|c| c.target) else {
                return false;
            };
            (*key, *scale) = target;
            doc.desired_render.contains(key) && !doc.has_texture(key) && !doc.has_failed_page(key)
        });
        std::mem::take(&mut self.requests)
    }

    pub fn desired_render_keys(&self) -> &HashSet<RenderKey> {
        &self.desired_pages
    }

    pub fn wants_render(&self, key: &RenderKey) -> bool {
        self.desired_pages.contains(key)
    }

    pub fn desired_text_pages(&self) -> &HashSet<usize> {
        &self.desired_text_pages
    }

    /// A queued text extraction was cancelled before it ran; allow the page to
    /// request it again when it becomes visible.
    pub fn cancel_text_requests(&mut self, pages: &[usize]) {
        self.doc.borrow_mut().cancel_text_requests(pages);
    }

    pub fn take_dirty_pages(&mut self) -> Vec<usize> {
        self.doc.borrow_mut().take_dirty_pages()
    }

    pub fn take_progress_dirty(&mut self) -> bool {
        std::mem::take(&mut self.progress_dirty)
    }

    pub fn take_view_dirty(&mut self) -> bool {
        std::mem::take(&mut self.view_dirty)
    }

    pub fn has_note_popover(&self) -> bool {
        self.note_draft.is_some()
    }

    pub fn close_note_popover(&mut self) {
        self.note_draft = None;
        self.popover_rect = None;
    }

    pub fn selected_text(&self) -> Option<&str> {
        if self.tool != Tool::Select {
            return None;
        }
        self.selection
            .as_ref()
            .and_then(|s| s.selection.as_ref())
            .map(|s| s.text.as_str())
            .filter(|t| !t.is_empty())
    }

    /// Current selection including its 1-based page, for the AI `get_selection` tool.
    pub fn selection_info(&self) -> Option<(usize, String)> {
        let selection = self.selection.as_ref()?;
        let selected = selection.selection.as_ref()?;
        if selected.text.trim().is_empty() {
            return None;
        }
        Some((selection.page + 1, selected.text.clone()))
    }

    pub fn take_ai_action(&mut self) -> Option<ViewerAiAction> {
        self.ai_action.take()
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
        self.selected_mark = None;
        self.mark_edit_mode = false;
        self.mark_bar_rect = None;
    }

    pub fn clear_transient_ui(&mut self) {
        self.clear_selection();
        self.note_draft = None;
        self.popover_rect = None;
    }

    /// Set the active find query and current match for this view. Passing an
    /// empty query or `None` clears highlights.
    pub fn set_find(&mut self, query: &str, current: Option<(usize, usize)>) {
        if self.find_query != query {
            self.find_query.clear();
            self.find_query.push_str(query);
            self.find_reveal = None;
            self.find_cache.clear();
        }
        self.find_current = current;
    }

    pub fn clear_find(&mut self) {
        if !self.find_query.is_empty() {
            self.find_query.clear();
            self.find_cache.clear();
        }
        self.find_current = None;
        self.find_reveal = None;
    }

    /// Reveal one match on a 0-based page (`local` is the occurrence index on
    /// that page). Jumps to the page when needed and scrolls to the match.
    pub fn reveal_find_match(&mut self, page0: usize, local: usize) {
        let target = (page0 + 1).clamp(1, self.page_count.max(1));
        if self.page != target {
            self.go_to_page(target);
        }
        self.find_reveal = Some((page0, local));
        self.view_dirty = true;
    }

    // ---------------------------------------------------------------------
    // View snapshots (app undo/redo history)
    // ---------------------------------------------------------------------

    pub fn view_snapshot(&self) -> ViewSnapshot {
        ViewSnapshot {
            page: self.page,
            layout: self.layout,
            zoom: self.zoom,
            rotation: self.rotation,
            scroll_direction: self.scroll_direction,
            scroll: self.scroll,
            pending_anchor: self.pending_anchor,
            pending_jump: self.pending_jump,
            pending_outline_jump: self.pending_outline_jump,
            pending_reveal: self.pending_reveal,
            last_scale: self.last_scale,
            focus_mark: self.focus.as_ref().map(|f| f.id.clone()),
            note_pinned: self.note_pinned.clone(),
        }
    }

    pub fn restore_view_snapshot(&mut self, snapshot: &ViewSnapshot) {
        self.page = snapshot.page.clamp(1, self.page_count.max(1));
        self.workspace_page = self.page;
        self.transient_navigation = false;
        self.layout = snapshot.layout;
        self.zoom = snapshot.zoom;
        self.rotation = snapshot.rotation;
        self.scroll_direction = snapshot.scroll_direction;
        self.scroll = snapshot.scroll;
        self.pending_anchor = snapshot.pending_anchor;
        self.pending_jump = snapshot.pending_jump;
        self.pending_outline_jump = snapshot.pending_outline_jump;
        self.pending_reveal = snapshot.pending_reveal;
        self.pending_presentation_fit = None;
        self.last_scale = snapshot.last_scale;
        self.zoom_settling_until = None;
        self.pan_drag = None;
        self.page_wheel_accum = 0.0;
        self.note_pinned = snapshot.note_pinned.clone();
        self.focus = snapshot.focus_mark.as_ref().and_then(|id| {
            self.doc
                .borrow()
                .annotations
                .iter()
                .any(|ann| ann.id == *id)
                .then(|| FocusState {
                    id: id.clone(),
                    started: Instant::now(),
                })
        });
        self.progress_dirty = true;
        self.view_dirty = true;
    }

    // ---------------------------------------------------------------------
    // Bookmarks (shared per document)
    // ---------------------------------------------------------------------

    pub fn bookmarks(&self) -> Vec<usize> {
        self.doc.borrow().bookmarks()
    }

    pub fn has_bookmark(&self, page: usize) -> bool {
        self.doc.borrow().has_bookmark(page)
    }

    /// Click behaviour: toggle a bookmark on `page`. Drag-drop behaviour
    /// (`toggle == false`) only adds/moves a bookmark. With multiple bookmarks
    /// disabled, only one bookmark is kept per book.
    pub fn bookmark_page(&mut self, page: usize, multiple: bool, toggle: bool) {
        let page = page.clamp(1, self.page_count.max(1));
        if !self.doc.borrow_mut().bookmark_page(page, multiple, toggle) {
            self.set_notice("This page has too many marks to save. Remove a few and try again.");
        }
        self.prune_stale_refs();
    }

    pub fn bookmark_page_at(&mut self, screen_pos: Pos2, multiple: bool) {
        let Some(layout) = &self.last_layout else {
            return;
        };
        if let Some(geom) = layout.pages.iter().find(|g| g.rect.contains(screen_pos)) {
            self.bookmark_page(geom.page + 1, multiple, false);
        }
    }

    pub fn page_at_screen(&self, screen_pos: Pos2) -> Option<usize> {
        let layout = self.last_layout.as_ref()?;
        layout
            .pages
            .iter()
            .find(|g| g.rect.contains(screen_pos))
            .map(|g| g.page + 1)
    }

    pub fn set_notice(&mut self, message: impl Into<String>) {
        self.notice = Some((message.into(), Instant::now()));
    }

    pub fn set_saved(&mut self) {
        self.doc.borrow_mut().set_saved();
    }

    pub fn set_save_error(&mut self, message: impl Into<String>) {
        self.doc.borrow_mut().set_save_error(message);
    }

    pub fn annotations_on_page(&self, page: usize) -> Vec<Annotation> {
        self.doc
            .borrow()
            .annotations
            .iter()
            .filter(|a| a.page == page)
            .cloned()
            .collect()
    }

    /// Marks sorted the way the sidebar lists them (page, then vertical position),
    /// borrowed from the shared document so per-frame callers don't clone marks.
    pub fn with_sorted_annotations<R>(&self, f: impl FnOnce(&[&Annotation]) -> R) -> R {
        let doc = self.doc.borrow();
        f(&doc.sorted_annotations())
    }

    pub fn focus_annotation(&mut self, id: &str) {
        let Some((page, natural_x, natural_y, is_note)) = ({
            let doc = self.doc.borrow();
            let Some(annotation) = doc.annotations.iter().find(|a| a.id == id) else {
                return;
            };
            let page = annotation.page;
            let (natural_x, natural_y) = match &annotation.kind {
                AnnotationKind::Note { x, y, .. } => (*x, *y),
                AnnotationKind::Highlight { rects, .. } => rects
                    .first()
                    .map(|r| (r.x + r.w * 0.5, r.y + r.h * 0.5))
                    .unwrap_or((0.5, 0.0)),
                AnnotationKind::Ink { points } => {
                    points.first().map(|p| (p.x, p.y)).unwrap_or((0.0, 0.0))
                }
                AnnotationKind::Bookmark {} => (0.5, 0.0),
            };
            Some((
                page,
                natural_x,
                natural_y,
                matches!(annotation.kind, AnnotationKind::Note { .. }),
            ))
        }) else {
            return;
        };
        if is_note {
            self.note_pinned = Some(id.to_string());
            self.note_hover_suppressed = None;
        }
        self.focus = Some(FocusState {
            id: id.to_string(),
            started: Instant::now(),
        });
        self.go_to_page(page);
        self.pending_reveal = Some((page, natural_x, natural_y));
    }

    // ---------------------------------------------------------------------
    // View commands (toolbar / shortcuts)
    // ---------------------------------------------------------------------

    pub fn go_to_page(&mut self, page: usize) {
        let target = page.clamp(1, self.page_count.max(1));
        self.page = target;
        self.workspace_page = target;
        self.transient_navigation = false;
        self.pending_outline_jump = None;
        if self.layout == LayoutMode::Paged {
            self.scroll = Vec2::ZERO;
        } else {
            self.pending_jump = Some(target);
        }
        self.progress_dirty = true;
    }

    /// Jump to a document-outline destination. When `top` is given (normalized
    /// from the top of the natural page), the view lands on that vertical
    /// position instead of the page start.
    pub fn go_to_destination(&mut self, page: usize, top: Option<f32>) {
        let target = page.clamp(1, self.page_count.max(1));
        self.page = target;
        self.workspace_page = target;
        self.transient_navigation = false;
        self.pending_jump = None;
        self.pending_outline_jump = None;
        self.pending_reveal = None;
        match top {
            Some(top) => {
                if self.layout == LayoutMode::Paged {
                    self.scroll = Vec2::ZERO;
                }
                self.pending_outline_jump = Some((target - 1, top.clamp(0.0, 1.0)));
            }
            None => {
                if self.layout == LayoutMode::Paged {
                    self.scroll = Vec2::ZERO;
                } else {
                    self.pending_jump = Some(target);
                }
            }
        }
        self.progress_dirty = true;
    }

    /// Navigate for a temporary AI demonstration without marking the reading
    /// position as changed or writing saved progress.
    pub fn go_to_page_transient(&mut self, page: usize) {
        let target = page.clamp(1, self.page_count.max(1));
        self.page = target;
        self.transient_navigation = true;
        self.pending_outline_jump = None;
        if self.layout == LayoutMode::Paged {
            self.scroll = Vec2::ZERO;
        } else {
            self.pending_jump = Some(target);
        }
    }

    /// Navigate an AI presentation view to a slide's page and fit its highlight
    /// region conservatively, with a 5% extra margin (or the whole page when the
    /// region spans most of it). Re-applied deterministically on each change.
    pub fn go_to_presentation_target(&mut self, page: usize, region: Option<NormRect>) {
        let target = page.clamp(1, self.page_count.max(1));
        self.page = target;
        self.workspace_page = target;
        self.transient_navigation = false;
        self.focus = None;
        self.pending_anchor = None;
        self.pending_jump = None;
        self.pending_outline_jump = None;
        self.pending_reveal = None;
        self.page_wheel_accum = 0.0;
        self.pending_presentation_fit = Some((target, region));
        self.view_dirty = true;
    }

    fn apply_presentation_fit(&mut self, stage: Rect, page: usize, region: Option<NormRect>) {
        let Some(page_index) = page.checked_sub(1).filter(|index| *index < self.page_count) else {
            return;
        };
        let natural = self.info.pages[page_index];
        let swaps = self.rotation.swapped();
        let (dw, dh) = natural.displayed(swaps);
        let region = region
            .map(|rect| {
                let rotated = rotate_rect(rect, self.rotation);
                // Conservative fit: add 5% breathing room around the region
                // (2.5% per side), clamped to the page.
                let pad_x = rotated.w * 0.025;
                let pad_y = rotated.h * 0.025;
                let x = (rotated.x - pad_x).max(0.0);
                let y = (rotated.y - pad_y).max(0.0);
                let right = (rotated.right() + pad_x).min(1.0);
                let bottom = (rotated.bottom() + pad_y).min(1.0);
                NormRect::new(x, y, right - x, bottom - y)
            })
            .unwrap_or(NormRect::new(0.0, 0.0, 1.0, 1.0));
        // A region spanning most of the page fits the whole page instead of
        // cropping just outside its bounds.
        let region = if region.w >= 0.92 && region.h >= 0.92 || region.w * region.h >= 0.78 {
            NormRect::new(0.0, 0.0, 1.0, 1.0)
        } else {
            region
        };
        let target_w = (region.w * dw).max(1.0);
        let target_h = (region.h * dh).max(1.0);
        let avail_w = (stage.width() - SCROLLBAR_GUTTER - 2.0 * PAGE_PAD).max(64.0);
        let avail_h = (stage.height() - 2.0 * PAGE_PAD).max(64.0);
        let fit = (avail_w / target_w).min(avail_h / target_h);
        let scale = clamp_scale(fit);
        self.zoom = ZoomMode::Custom(scale);
        self.last_scale = scale;
        self.zoom_settling_until = None;
        self.layout_cache_key = None;
        let trial = self.compute_layout(stage, Vec2::ZERO);
        if let Some(geom) = trial.geom(page_index) {
            let target = pos2(
                geom.rect.min.x + (region.x + region.w * 0.5) * geom.rect.width(),
                geom.rect.min.y + (region.y + region.h * 0.5) * geom.rect.height(),
            );
            let delta = target - stage.center();
            self.scroll = vec2(
                delta.x.clamp(0.0, trial.max_scroll.x),
                delta.y.clamp(0.0, trial.max_scroll.y),
            );
        }
        self.pending_anchor = None;
        self.pending_jump = None;
        self.pending_outline_jump = None;
        self.pending_reveal = None;
        self.view_dirty = true;
    }

    pub fn next_page(&mut self) {
        if self.page < self.page_count {
            self.go_to_page(self.page + 1);
        }
    }

    pub fn previous_page(&mut self) {
        if self.page > 1 {
            self.go_to_page(self.page - 1);
        }
    }

    fn cached_anchor_at(&self, pos: Pos2) -> Option<Anchor> {
        let layout = self.last_layout.as_ref()?;
        Some(anchor_from(Some(pos), self.last_stage, self.scroll, layout))
    }

    pub fn zoom_by(&mut self, factor: f32) {
        let base = self.last_scale.max(0.01);
        let next = clamp_scale(base * factor);
        if (next - base).abs() < 0.0005 && matches!(self.zoom, ZoomMode::Custom(_)) {
            return;
        }
        self.pending_anchor = self.cached_anchor_at(self.last_stage.center());
        self.zoom = ZoomMode::Custom(next);
        // Keep the relative base current even while this view is hidden, so
        // repeated all-tab zoom actions accumulate at the same relative step.
        self.last_scale = next;
        self.zoom_settling_until = None;
        self.view_dirty = true;
    }

    pub fn reset_zoom_100(&mut self) {
        let next = 1.0_f32;
        if (next - self.last_scale).abs() < 0.0005 && matches!(self.zoom, ZoomMode::Custom(_)) {
            return;
        }
        self.pending_anchor = self.cached_anchor_at(self.last_stage.center());
        self.zoom = ZoomMode::Custom(next);
        self.last_scale = next;
        self.zoom_settling_until = None;
        self.view_dirty = true;
    }

    fn proportional_anchor(&self) -> Anchor {
        let (rx, ry) = match &self.last_layout {
            Some(layout) => (
                if layout.max_scroll.x > 0.0 {
                    (self.scroll.x / layout.max_scroll.x).clamp(0.0, 1.0)
                } else {
                    0.5
                },
                if layout.max_scroll.y > 0.0 {
                    (self.scroll.y / layout.max_scroll.y).clamp(0.0, 1.0)
                } else {
                    0.5
                },
            ),
            None => (0.5, 0.5),
        };
        Anchor::Proportional { rx, ry }
    }

    /// Anchor at the page point currently sitting at the viewport's top-left
    /// (falls back to relative document position when that point is in a gap).
    fn reading_anchor(&self) -> Option<Anchor> {
        let layout = self.last_layout.as_ref()?;
        if self.last_stage.width() < 1.0 || self.last_stage.height() < 1.0 {
            return None;
        }
        let probe = self.last_stage.min + vec2(2.0, 2.0);
        Some(
            match anchor_from(Some(probe), self.last_stage, self.scroll, layout) {
                page @ Anchor::Page { .. } => page,
                Anchor::Proportional { .. } => self.proportional_anchor(),
            },
        )
    }

    pub fn set_zoom_mode(&mut self, mode: ZoomMode) {
        if self.zoom == mode {
            return;
        }
        // Fit modes keep the reading position at the viewport's top-left so
        // switching between them doesn't jump away from what is being read.
        self.pending_anchor = self
            .reading_anchor()
            .or(Some(Anchor::Proportional { rx: 0.5, ry: 0.5 }));
        self.zoom = mode;
        self.zoom_settling_until = None;
        self.view_dirty = true;
    }

    pub fn rotate_by(&mut self, delta: i32) {
        self.rotation = self.rotation.rotated(delta);
        // Keep the centre of the current page at the centre of the stage; in
        // continuous scroll mode anchoring on the whole document would jump to
        // a completely different page when the page geometry changes.
        let local = if self.last_stage.is_positive() {
            self.last_stage.center() - self.last_stage.min
        } else {
            Vec2::ZERO
        };
        self.pending_anchor = Some(Anchor::Page {
            page: self.page.saturating_sub(1),
            nx: 0.5,
            ny: 0.5,
            local,
        });
        self.pending_jump = None;
        self.pending_outline_jump = None;
        self.zoom_settling_until = None;
        self.view_dirty = true;
    }

    pub fn set_layout(&mut self, mode: LayoutMode) {
        if self.layout == mode {
            return;
        }
        self.layout = mode;
        self.scroll = Vec2::ZERO;
        self.pending_anchor = None;
        self.pending_outline_jump = None;
        self.pending_jump = if mode == LayoutMode::Scroll && self.page > 1 {
            Some(self.page)
        } else {
            None
        };
        self.page_wheel_accum = 0.0;
        self.pan_drag = None;
        self.zoom_settling_until = None;
        self.view_dirty = true;
    }

    pub fn set_scroll_direction(&mut self, direction: ScrollDirection) {
        if self.scroll_direction == direction {
            return;
        }
        self.scroll_direction = direction;
        if self.layout == LayoutMode::Scroll {
            self.scroll = Vec2::ZERO;
            self.pending_anchor = None;
            self.pending_outline_jump = None;
            self.pending_jump = Some(self.page);
        }
        self.pan_drag = None;
        self.zoom_settling_until = None;
        self.view_dirty = true;
    }

    pub fn set_tool(&mut self, tool: Tool) {
        // Clicking the active tool again returns to Select (except Select itself).
        self.tool = if self.tool == tool && tool != Tool::Select {
            Tool::Select
        } else {
            tool
        };
        if self.tool != Tool::Select {
            self.selection = None;
        }
        if self.tool != Tool::Ask {
            self.region_draft = None;
        }
        self.selected_mark = None;
        self.mark_edit_mode = false;
        self.mark_bar_rect = None;
        self.note_drag = None;
        self.pan_drag = None;
    }

    // ---------------------------------------------------------------------
    // Mark mutations (delegated to the shared document)
    // ---------------------------------------------------------------------

    fn add_annotation(&mut self, annotation: Annotation) -> bool {
        if self.doc.borrow_mut().add_annotation(annotation) {
            true
        } else {
            self.set_notice("This page has too many marks to save. Remove a few and try again.");
            false
        }
    }

    pub fn remove_annotation(&mut self, id: &str) {
        if !self.doc.borrow().annotations.iter().any(|a| a.id == id) {
            return;
        }
        self.doc.borrow_mut().remove_annotation(id);
        self.prune_stale_refs();
    }

    /// Remove a mark as part of the right-click erase gesture; the whole
    /// gesture is one undo step.
    fn erase_annotation(&mut self, id: &str) {
        let mut doc = self.doc.borrow_mut();
        if !doc.annotations.iter().any(|a| a.id == id) {
            return;
        }
        if let Some(snapshot) = self.erase_history_pending.take() {
            doc.push_undo(snapshot);
        }
        doc.remove_annotation_now(id);
        drop(doc);
        self.prune_stale_refs();
    }

    fn open_note(&mut self, annotation: &Annotation) {
        if let AnnotationKind::Note { x, y, text } = &annotation.kind {
            self.selected_mark = None;
            self.mark_edit_mode = false;
            self.mark_bar_rect = None;
            self.note_draft = Some(NoteDraft {
                id: Some(annotation.id.clone()),
                page: annotation.page,
                x: *x,
                y: *y,
                color: annotation.color,
                text: text.clone(),
                focus_frames: 3,
            });
        }
    }

    /// Turn the current text selection into a highlight in `color` and clear
    /// the selection. Used by the highlighter tool and the selection bar.
    fn highlight_selection(&mut self, color: MarkColor) {
        let Some(sel) = self.selection.take() else {
            return;
        };
        let Some(selection) = sel.selection else {
            return;
        };
        let natural = self.info.pages[sel.page];
        let rects: Vec<NormRect> = selection
            .rects
            .iter()
            .filter_map(|r| {
                clamp_to_page(NormRect::new(
                    r.x0 / natural.width,
                    r.y0 / natural.height,
                    (r.x1 - r.x0) / natural.width,
                    (r.y1 - r.y0) / natural.height,
                ))
            })
            .take(limits::MAX_RECTS_PER_HIGHLIGHT)
            .collect();
        if rects.is_empty() {
            return;
        }
        let text: String = selection
            .text
            .trim()
            .chars()
            .take(limits::MAX_HIGHLIGHT_TEXT)
            .collect();
        self.add_annotation(Annotation {
            id: new_mark_id(),
            page: sel.page + 1,
            color,
            kind: AnnotationKind::Highlight { rects, text },
        });
    }

    // ---------------------------------------------------------------------
    // Layout
    // ---------------------------------------------------------------------

    fn scale_for(&self, stage: Rect) -> f32 {
        let swaps = self.rotation.swapped();
        let (mut max_w, mut max_h) = (1.0_f32, 1.0_f32);
        for p in &self.info.pages {
            let (w, h) = p.displayed(swaps);
            max_w = max_w.max(w);
            max_h = max_h.max(h);
        }
        let avail_w = (stage.width() - SCROLLBAR_GUTTER - 2.0 * PAGE_PAD).max(64.0);
        let avail_h = (stage.height() - 2.0 * PAGE_PAD).max(64.0);
        clamp_scale(match self.zoom {
            ZoomMode::Width => avail_w / max_w,
            ZoomMode::Height => avail_h / max_h,
            ZoomMode::Custom(scale) => scale,
        })
    }

    fn compute_layout(&self, stage: Rect, scroll: Vec2) -> PageLayout {
        let scale = self.scale_for(stage);
        let swaps = self.rotation.swapped();
        let avail_w = (stage.width() - SCROLLBAR_GUTTER).max(64.0);
        let mut pages = Vec::new();

        if self.layout == LayoutMode::Paged {
            let idx = self.page.clamp(1, self.page_count.max(1)) - 1;
            let natural = self.info.pages[idx];
            let (dw, dh) = natural.displayed(swaps);
            let (pw, ph) = (dw * scale, dh * scale);
            let content_w = pw + 2.0 * PAGE_PAD;
            let content_h = ph + 2.0 * PAGE_PAD;
            let max_scroll = vec2(
                (content_w - avail_w).max(0.0),
                (content_h - stage.height()).max(0.0),
            );
            let ox = if content_w <= avail_w {
                ((avail_w - content_w) * 0.5).floor()
            } else {
                -scroll.x
            };
            let oy = if content_h <= stage.height() {
                ((stage.height() - content_h) * 0.5).floor()
            } else {
                -scroll.y
            };
            let rect =
                Rect::from_min_size(stage.min + vec2(ox + PAGE_PAD, oy + PAGE_PAD), vec2(pw, ph));
            pages.push(PageGeom {
                page: idx,
                rect,
                natural,
                rot: self.rotation,
            });
            PageLayout {
                scale,
                pages,
                max_scroll,
                content_size: vec2(content_w, content_h),
            }
        } else if self.scroll_direction == ScrollDirection::Horizontal {
            let count = self.page_count.max(1);
            let mut row_h = 0.0_f32;
            let mut content_w = 2.0 * PAGE_PAD;
            let mut sizes = Vec::with_capacity(count);
            for (i, p) in self.info.pages.iter().enumerate() {
                let (dw, dh) = p.displayed(swaps);
                let (pw, ph) = (dw * scale, dh * scale);
                row_h = row_h.max(ph);
                content_w += pw;
                if i + 1 < count {
                    content_w += PAGE_GAP;
                }
                sizes.push((pw, ph));
            }
            let content_h = row_h + 2.0 * PAGE_PAD;
            let max_scroll = vec2(
                (content_w - avail_w).max(0.0),
                (content_h - stage.height()).max(0.0),
            );
            let ox = if content_w <= avail_w {
                ((avail_w - content_w) * 0.5).floor()
            } else {
                -scroll.x
            };
            let oy = if content_h <= stage.height() {
                ((stage.height() - content_h) * 0.5).floor()
            } else {
                -scroll.y
            };
            let mut x = ox + PAGE_PAD;
            for (i, p) in self.info.pages.iter().enumerate() {
                let (pw, ph) = sizes[i];
                let y = oy + PAGE_PAD + ((row_h - ph) * 0.5).floor();
                pages.push(PageGeom {
                    page: i,
                    rect: Rect::from_min_size(stage.min + vec2(x, y), vec2(pw, ph)),
                    natural: *p,
                    rot: self.rotation,
                });
                x += pw + PAGE_GAP;
            }
            PageLayout {
                scale,
                pages,
                max_scroll,
                content_size: vec2(content_w, content_h),
            }
        } else {
            let count = self.page_count.max(1);
            let mut col_w = 0.0_f32;
            let mut content_h = 2.0 * PAGE_PAD;
            let mut sizes = Vec::with_capacity(count);
            for (i, p) in self.info.pages.iter().enumerate() {
                let (dw, dh) = p.displayed(swaps);
                let (pw, ph) = (dw * scale, dh * scale);
                col_w = col_w.max(pw);
                content_h += ph;
                if i + 1 < count {
                    content_h += PAGE_GAP;
                }
                sizes.push((pw, ph));
            }
            let content_w = col_w + 2.0 * PAGE_PAD;
            let max_scroll = vec2(
                (content_w - avail_w).max(0.0),
                (content_h - stage.height()).max(0.0),
            );
            let ox = if content_w <= avail_w {
                ((avail_w - content_w) * 0.5).floor()
            } else {
                -scroll.x
            };
            let mut y = -scroll.y + PAGE_PAD;
            for (i, p) in self.info.pages.iter().enumerate() {
                let (pw, ph) = sizes[i];
                let x = ox + PAGE_PAD + ((col_w - pw) * 0.5).floor();
                pages.push(PageGeom {
                    page: i,
                    rect: Rect::from_min_size(stage.min + vec2(x, y), vec2(pw, ph)),
                    natural: *p,
                    rot: self.rotation,
                });
                y += ph + PAGE_GAP;
            }
            PageLayout {
                scale,
                pages,
                max_scroll,
                content_size: vec2(content_w, content_h),
            }
        }
    }

    fn resolve_anchor(&mut self, anchor: Anchor, stage: Rect) -> PageLayout {
        let mut layout = self.compute_layout(stage, self.scroll);
        let clamped_scroll = vec2(
            self.scroll.x.clamp(0.0, layout.max_scroll.x),
            self.scroll.y.clamp(0.0, layout.max_scroll.y),
        );
        if (clamped_scroll - self.scroll).length_sq() > 0.0001 {
            self.scroll = clamped_scroll;
            layout = self.compute_layout(stage, self.scroll);
        }
        let next = match anchor {
            Anchor::Proportional { rx, ry } => {
                vec2(rx * layout.max_scroll.x, ry * layout.max_scroll.y)
            }
            Anchor::Page {
                page,
                nx,
                ny,
                local,
            } => {
                if let Some(geom) = layout.geom(page) {
                    // The layout was computed with the old scroll; shift the scroll
                    // so the anchored point of the page (normalized `nx, ny`) lands
                    // at `stage.min + local` at the page's new size.
                    self.scroll + (geom.rect.min - stage.min) - local
                        + vec2(nx * geom.rect.width(), ny * geom.rect.height())
                } else {
                    self.scroll
                }
            }
        };
        let next = vec2(
            next.x.clamp(0.0, layout.max_scroll.x),
            next.y.clamp(0.0, layout.max_scroll.y),
        );
        if (next - self.scroll).length_sq() > 0.0001 {
            self.scroll = next;
            layout = self.compute_layout(stage, self.scroll);
        }
        layout
    }

    /// Where a dragged sticky note would land under `pos`, clamped to the page
    /// under the pointer: `(old_page, new_page, new_x, new_y)`.
    fn note_drag_target(
        &self,
        id: &str,
        layout: &PageLayout,
        pos: Pos2,
        grab: Vec2,
    ) -> Option<(usize, usize, f32, f32)> {
        let geom = layout.pages.iter().find(|g| g.rect.contains(pos))?;
        let desired = pos - grab;
        let u = (desired.x - geom.rect.min.x) / geom.rect.width().max(1.0);
        let v = (desired.y - geom.rect.min.y) / geom.rect.height().max(1.0);
        let natural = unrotate_point(NormPoint { x: u, y: v }, geom.rot);
        let new_x = round_norm(natural.x);
        let new_y = round_norm(natural.y);
        let new_page = geom.page + 1;
        let doc = self.doc.borrow();
        let ann = doc.annotations.iter().find(|a| a.id == id)?;
        let AnnotationKind::Note { x, y, .. } = &ann.kind else {
            return None;
        };
        if ann.page == new_page && (*x - new_x).abs() < 0.0001 && (*y - new_y).abs() < 0.0001 {
            return None;
        }
        Some((ann.page, new_page, new_x, new_y))
    }

    /// Lay out the visible sticky-note cards for the current frame. The card is
    /// collapsed (~190 px, 3 clamped lines) unless hovered or pinned open
    /// (~280 px, full text with inner scrolling for long notes).
    fn layout_note_cards(
        &self,
        painter: &egui::Painter,
        layout: &PageLayout,
        stage: Rect,
        pal: &Palette,
        pointer: Option<Pos2>,
    ) -> Vec<NoteCardGeom> {
        let mut cards = Vec::new();
        let text_font = fonts::ui(NOTE_FONT_SIZE);
        let text_color = pal.pin_ink;
        let editing_id = self.note_draft.as_ref().and_then(|d| d.id.as_deref());
        let doc = self.doc.borrow();
        for ann in &doc.annotations {
            let AnnotationKind::Note { x, y, text } = &ann.kind else {
                continue;
            };
            if editing_id == Some(ann.id.as_str()) {
                continue;
            }
            let Some(geom) = ann.page.checked_sub(1).and_then(|page| layout.geom(page)) else {
                continue;
            };
            if !geom.rect.expand(NOTE_EXPANDED_W).intersects(stage) {
                continue;
            }

            // Collapsed: narrow card, clamped to three lines.
            let col_w = NOTE_COLLAPSED_W;
            let mut col_job = LayoutJob::simple(
                text.clone(),
                text_font.clone(),
                text_color,
                col_w - 2.0 * NOTE_PAD,
            );
            col_job.wrap.max_rows = 3;
            col_job.wrap.overflow_character = Some('…');
            let col_galley = painter.layout_job(col_job);
            let col_h = (col_galley.size().y + 2.0 * NOTE_PAD).max(40.0);
            let col_origin = note_card_origin(geom, *x, *y, col_w, col_h);
            let col_rect = Rect::from_min_size(col_origin, vec2(col_w, col_h));

            // Expanded: wider card with a header and the full text (capped
            // height, scrollable inside when the note is very long).
            let exp_w = NOTE_EXPANDED_W;
            let exp_job = LayoutJob::simple(
                text.clone(),
                text_font.clone(),
                text_color,
                exp_w - 2.0 * NOTE_PAD,
            );
            let exp_galley = painter.layout_job(exp_job);
            let full_text_h = exp_galley.size().y;
            let view_h = full_text_h.clamp(1.0, NOTE_MAX_TEXT_H);
            let exp_h = NOTE_PAD + NOTE_HEADER_H + 4.0 + view_h + NOTE_PAD;
            let exp_origin = note_card_origin(geom, *x, *y, exp_w, exp_h);
            let exp_rect = Rect::from_min_size(exp_origin, vec2(exp_w, exp_h));

            let hovered = pointer.is_some_and(|p| col_rect.contains(p) || exp_rect.contains(p));
            let suppressed = self.note_hover_suppressed.as_deref() == Some(ann.id.as_str());
            let expanded =
                self.note_pinned.as_deref() == Some(ann.id.as_str()) || (!suppressed && hovered);

            let (rect, galley, body_h, max_scroll) = if expanded {
                (
                    exp_rect,
                    exp_galley,
                    view_h,
                    (full_text_h - view_h).max(0.0),
                )
            } else {
                (
                    col_rect,
                    col_galley,
                    (col_rect.height() - 2.0 * NOTE_PAD).max(1.0),
                    0.0,
                )
            };

            let mut buttons: [Option<(NoteAction, Rect)>; 3] = [None, None, None];
            let body_top = if expanded {
                let by = rect.min.y + NOTE_PAD + (NOTE_HEADER_H - NOTE_BUTTON) * 0.5;
                let delete = Rect::from_min_size(
                    pos2(rect.max.x - NOTE_PAD - NOTE_BUTTON, by),
                    Vec2::splat(NOTE_BUTTON),
                );
                let edit = Rect::from_min_size(
                    pos2(delete.min.x - 2.0 - NOTE_BUTTON, by),
                    Vec2::splat(NOTE_BUTTON),
                );
                let minimize = Rect::from_min_size(
                    pos2(edit.min.x - 2.0 - NOTE_BUTTON, by),
                    Vec2::splat(NOTE_BUTTON),
                );
                buttons = [
                    Some((NoteAction::Minimize, minimize)),
                    Some((NoteAction::Edit, edit)),
                    Some((NoteAction::Delete, delete)),
                ];
                rect.min.y + NOTE_PAD + NOTE_HEADER_H + 4.0
            } else {
                rect.min.y + NOTE_PAD
            };
            let body = Rect::from_min_size(
                pos2(rect.min.x + NOTE_PAD, body_top),
                vec2((rect.width() - 2.0 * NOTE_PAD).max(1.0), body_h),
            );
            cards.push(NoteCardGeom {
                id: ann.id.clone(),
                expanded,
                rect,
                hover_rect: exp_rect,
                body,
                galley,
                full_text_h,
                max_scroll,
                buttons,
            });
        }
        cards
    }

    // ---------------------------------------------------------------------
    // Stage UI
    // ---------------------------------------------------------------------

    pub fn stage_ui(
        &mut self,
        ui: &mut Ui,
        pal: &Palette,
        blocked: &[Rect],
        allow_zoom: bool,
        overlays: &[OverlayMark],
    ) -> bool {
        // A pop-out can change tabs during painting, after the main window
        // has checked which documents are visible.
        if self.info.pages.is_empty() {
            ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
            return false;
        }
        let ctx = ui.ctx().clone();
        let doc_rc = self.doc.clone();
        let now = Instant::now();
        self.prune_stale_refs();

        // Expire timed state.
        if self
            .focus
            .as_ref()
            .is_some_and(|f| f.started.elapsed().as_secs_f32() > FOCUS_DURATION)
        {
            self.focus = None;
        }
        if self
            .notice
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() > Duration::from_millis(3500))
        {
            self.notice = None;
        }
        doc_rc.borrow_mut().expire_saved_state();
        if let Some(until) = self.zoom_settling_until {
            if now >= until {
                self.zoom_settling_until = None;
            } else {
                ctx.request_repaint_after(until - now);
            }
        }
        if self.focus.is_some() {
            ctx.request_repaint();
        }

        let (response, raw_painter) =
            ui.allocate_painter(ui.available_size(), Sense::click_and_drag());
        let stage = response.rect;

        // When the stage changes size (window resize, sidebar toggle), keep the
        // page point that was at the viewport's top-left in place.
        if self.pending_anchor.is_none()
            && self.pending_jump.is_none()
            && self.last_stage.width() > 1.0
            && (stage.size() - self.last_stage.size()).length_sq() > 0.25
            && let Some(old) = &self.last_layout
            && let Some(geom) = old.geom(self.page.saturating_sub(1))
        {
            // Only anchor when the old stage's top-left actually sat on
            // this page. If it was in the desk padding (e.g. paged mode
            // at rest), clamping to the page corner would scroll the
            // padding away on every window or drawer resize.
            if geom.rect.contains(self.last_stage.min) {
                let nx = ((self.last_stage.min.x - geom.rect.min.x) / geom.rect.width().max(1.0))
                    .clamp(0.0, 1.0);
                let ny = ((self.last_stage.min.y - geom.rect.min.y) / geom.rect.height().max(1.0))
                    .clamp(0.0, 1.0);
                self.pending_anchor = Some(Anchor::Page {
                    page: geom.page,
                    nx,
                    ny,
                    local: Vec2::ZERO,
                });
            }
        }

        let painter = raw_painter.with_clip_rect(stage);
        self.last_stage = stage;
        painter.rect_filled(stage, 0.0, pal.desk);
        if stage.width() < 40.0 || stage.height() < 40.0 {
            self.desired_pages.clear();
            self.desired_text_pages.clear();
            return false;
        }
        if let Some((page, region)) = self.pending_presentation_fit.take() {
            self.apply_presentation_fit(stage, page, region);
        }
        let ppp = ctx.pixels_per_point();

        // ---- Lay out pages and resolve pending scroll/zoom anchors ----
        let cached_layout_key = LayoutCacheKey {
            stage,
            zoom: self.zoom,
            layout: self.layout,
            rotation: self.rotation,
            scroll_direction: self.scroll_direction,
            page: if self.layout == LayoutMode::Paged {
                self.page
            } else {
                0
            },
            scroll: self.scroll,
        };
        let mut layout = if self.layout_cache_key.take() == Some(cached_layout_key) {
            self.last_layout
                .take()
                .unwrap_or_else(|| self.compute_layout(stage, self.scroll))
        } else {
            self.compute_layout(stage, self.scroll)
        };
        let clamped = vec2(
            self.scroll.x.clamp(0.0, layout.max_scroll.x),
            self.scroll.y.clamp(0.0, layout.max_scroll.y),
        );
        if (clamped - self.scroll).length_sq() > 0.0001 {
            self.scroll = clamped;
            layout = self.compute_layout(stage, self.scroll);
        }
        if let Some(anchor) = self.pending_anchor.take() {
            layout = self.resolve_anchor(anchor, stage);
        }
        let horizontal_scroll = self.is_horizontal_scroll();
        if let Some(target_page) = self.pending_jump.take()
            && self.layout == LayoutMode::Scroll
            && let Some(geom) = layout.pages.get(target_page.saturating_sub(1))
        {
            if horizontal_scroll {
                let ns_x =
                    (geom.rect.min.x - stage.min.x + self.scroll.x).clamp(0.0, layout.max_scroll.x);
                if (ns_x - self.scroll.x).abs() > 0.01 {
                    self.scroll.x = ns_x;
                    layout = self.compute_layout(stage, self.scroll);
                }
            } else {
                let ns_y =
                    (geom.rect.min.y - stage.min.y + self.scroll.y).clamp(0.0, layout.max_scroll.y);
                if (ns_y - self.scroll.y).abs() > 0.01 {
                    self.scroll.y = ns_y;
                    layout = self.compute_layout(stage, self.scroll);
                }
            }
        }
        if let Some((page0, y)) = self.pending_outline_jump.take()
            && let Some(geom) = layout.geom(page0).cloned()
        {
            // Map the natural page point (horizontal centre, y-from-top) to
            // the displayed page; on 90°/270° rotations the vertical offset
            // maps onto the horizontal axis instead.
            let shown = rotate_point(
                NormPoint {
                    x: 0.5,
                    y: y.clamp(0.0, 1.0),
                },
                geom.rot,
            );
            let swapped = geom.rot.swapped();
            let horizontal = self.layout == LayoutMode::Scroll
                && self.scroll_direction == ScrollDirection::Horizontal;
            let content_x = geom.rect.min.x - stage.min.x + self.scroll.x;
            let content_y = geom.rect.min.y - stage.min.y + self.scroll.y;
            let mut next = self.scroll;
            if horizontal {
                next.x = if swapped {
                    (content_x + shown.x.clamp(0.0, 1.0) * geom.rect.width())
                        .clamp(0.0, layout.max_scroll.x)
                } else {
                    content_x.clamp(0.0, layout.max_scroll.x)
                };
                if layout.max_scroll.y > 0.5 {
                    next.y = if swapped {
                        content_y.clamp(0.0, layout.max_scroll.y)
                    } else {
                        (content_y + shown.y.clamp(0.0, 1.0) * geom.rect.height())
                            .clamp(0.0, layout.max_scroll.y)
                    };
                }
            } else {
                next.y = if swapped {
                    content_y.clamp(0.0, layout.max_scroll.y)
                } else {
                    (content_y + shown.y.clamp(0.0, 1.0) * geom.rect.height())
                        .clamp(0.0, layout.max_scroll.y)
                };
                if swapped && layout.max_scroll.x > 0.5 {
                    next.x = (content_x + shown.x.clamp(0.0, 1.0) * geom.rect.width())
                        .clamp(0.0, layout.max_scroll.x);
                }
            }
            if (next - self.scroll).length_sq() > 0.01 {
                self.scroll = next;
                layout = self.compute_layout(stage, self.scroll);
            }
        }
        if let Some((page, natural_x, natural_y)) = self.pending_reveal.take()
            && page == self.page
            && let Some(geom) = layout.geom(page.saturating_sub(1)).cloned()
        {
            // Map the natural position to the displayed (rotated) page.
            let shown = rotate_point(
                NormPoint {
                    x: natural_x,
                    y: natural_y,
                },
                geom.rot,
            );
            if horizontal_scroll {
                let content_x = geom.rect.min.x - stage.min.x + self.scroll.x;
                let ns_x = (content_x - stage.width() * 0.3
                    + shown.x.clamp(0.0, 1.0) * geom.rect.width())
                .clamp(0.0, layout.max_scroll.x);
                if (ns_x - self.scroll.x).abs() > 0.01 {
                    self.scroll.x = ns_x;
                    layout = self.compute_layout(stage, self.scroll);
                }
                if layout.max_scroll.y > 0.5 {
                    let content_y = geom.rect.min.y - stage.min.y + self.scroll.y;
                    let ns_y = (content_y - stage.height() * 0.3
                        + shown.y.clamp(0.0, 1.0) * geom.rect.height())
                    .clamp(0.0, layout.max_scroll.y);
                    if (ns_y - self.scroll.y).abs() > 0.01 {
                        self.scroll.y = ns_y;
                        layout = self.compute_layout(stage, self.scroll);
                    }
                }
            } else {
                let content_y = geom.rect.min.y - stage.min.y + self.scroll.y;
                let ns_y = (content_y - stage.height() * 0.3
                    + shown.y.clamp(0.0, 1.0) * geom.rect.height())
                .clamp(0.0, layout.max_scroll.y);
                if (ns_y - self.scroll.y).abs() > 0.01 {
                    self.scroll.y = ns_y;
                    layout = self.compute_layout(stage, self.scroll);
                }
            }
        }

        if let Some((page0, local)) = self.find_reveal {
            let resolved = if page0 < self.page_count {
                let (page_w, page_h) = {
                    let natural = &self.info.pages[page0];
                    (natural.width.max(1.0), natural.height.max(1.0))
                };
                let doc = doc_rc.borrow();
                doc.text_page(page0).map(|text_page| {
                    let matches = cached_find_matches(
                        &mut self.find_cache,
                        page0,
                        &self.find_query,
                        text_page,
                    );
                    matches.get(local).and_then(|rects| {
                        let union = rects.iter().copied().reduce(PageRect::union)?;
                        Some((
                            (union.x0 + union.x1) * 0.5 / page_w,
                            (union.y0 + union.y1) * 0.5 / page_h,
                        ))
                    })
                })
            } else {
                Some(None)
            };
            if let Some(center) = resolved {
                // Either the page text is still being extracted (retry next
                // frame) or the match was located (scroll it into view).
                self.find_reveal = None;
                if let Some((natural_x, natural_y)) = center
                    && let Some(geom) = layout.geom(page0).cloned()
                {
                    let shown = rotate_point(
                        NormPoint {
                            x: natural_x,
                            y: natural_y,
                        },
                        geom.rot,
                    );
                    if horizontal_scroll {
                        let content_x = geom.rect.min.x - stage.min.x + self.scroll.x;
                        let ns_x = (content_x - stage.width() * 0.3
                            + shown.x.clamp(0.0, 1.0) * geom.rect.width())
                        .clamp(0.0, layout.max_scroll.x);
                        if (ns_x - self.scroll.x).abs() > 0.01 {
                            self.scroll.x = ns_x;
                            layout = self.compute_layout(stage, self.scroll);
                        }
                        if layout.max_scroll.y > 0.5 {
                            let content_y = geom.rect.min.y - stage.min.y + self.scroll.y;
                            let ns_y = (content_y - stage.height() * 0.3
                                + shown.y.clamp(0.0, 1.0) * geom.rect.height())
                            .clamp(0.0, layout.max_scroll.y);
                            if (ns_y - self.scroll.y).abs() > 0.01 {
                                self.scroll.y = ns_y;
                                layout = self.compute_layout(stage, self.scroll);
                            }
                        }
                    } else {
                        let content_y = geom.rect.min.y - stage.min.y + self.scroll.y;
                        let ns_y = (content_y - stage.height() * 0.3
                            + shown.y.clamp(0.0, 1.0) * geom.rect.height())
                        .clamp(0.0, layout.max_scroll.y);
                        if (ns_y - self.scroll.y).abs() > 0.01 {
                            self.scroll.y = ns_y;
                            layout = self.compute_layout(stage, self.scroll);
                        }
                    }
                }
            }
        }

        // ---- Inputs ----
        let pointer = ui.input(|i| i.pointer.latest_pos());
        let bar_block = self
            .mark_bar_rect
            .is_some_and(|r| pointer.is_some_and(|p| r.contains(p)));
        let popover_block = bar_block
            || self
                .popover_rect
                .is_some_and(|r| pointer.is_some_and(|p| r.contains(p)))
            || blocked
                .iter()
                .any(|r| pointer.is_some_and(|p| r.contains(p)));
        let pointer_in_stage = pointer.filter(|p| stage.contains(*p));
        let scroll_drag = self.scrollbar_drag;

        // Scrollbar zones (reserved strip on the right / bottom).
        let has_v_scroll = layout.max_scroll.y > 0.5;
        let has_h_scroll = layout.max_scroll.x > 0.5;
        let v_zone =
            Rect::from_min_max(pos2(stage.max.x - SCROLLBAR_GUTTER, stage.min.y), stage.max);
        let h_zone =
            Rect::from_min_max(pos2(stage.min.x, stage.max.y - SCROLLBAR_GUTTER), stage.max);
        let in_scroll_zone =
            |p: Pos2| (has_v_scroll && v_zone.contains(p)) || (has_h_scroll && h_zone.contains(p));
        let interactive_pointer =
            pointer_in_stage.filter(|p| !in_scroll_zone(*p) && !popover_block);

        // Sticky note cards for this frame (hover, inner scroll, and hit tests).
        let cards = self.layout_note_cards(&painter, &layout, stage, pal, pointer_in_stage);
        if let Some(suppressed) = self.note_hover_suppressed.clone() {
            let still_over = pointer_in_stage.is_some_and(|p| {
                cards
                    .iter()
                    .find(|c| c.id == suppressed)
                    .is_some_and(|c| c.hover_rect.contains(p))
            });
            if !still_over {
                self.note_hover_suppressed = None;
            }
        }

        // Wheel scrolling (not when a drag interaction owns the pointer).
        // An expanded note with overflow scrolls its own text first.
        let scroll_delta = ui.input(|i| i.smooth_scroll_delta);
        let zoom_delta = ui.input(|i| i.zoom_delta());
        let middle_drag = ui.input(|i| i.pointer.middle_down());
        let mut note_scroll_used = false;
        if scroll_delta.y != 0.0
            && !popover_block
            && let Some(pos) = pointer_in_stage.filter(|p| !in_scroll_zone(*p))
            && let Some(card) = cards
                .iter()
                .rev()
                .find(|c| c.expanded && c.max_scroll > 0.0 && c.rect.contains(pos))
        {
            let offset = self.note_scroll.entry(card.id.clone()).or_insert(0.0);
            *offset = (*offset - scroll_delta.y).clamp(0.0, card.max_scroll);
            note_scroll_used = true;
        }
        let primary_down_now = ui.input(|i| i.pointer.primary_down());
        let mut layout_dirty = false;

        // Left-button drag pans the document from free page/desk space. Text
        // selection, note/mark dragging and other tools claim the press first.
        if let Some(pan) = self.pan_drag {
            if primary_down_now {
                if let Some(pos) = pointer
                    && let Some(next_scroll) =
                        pan_scroll(pan.start_scroll, pan.press, pos, pan.moved)
                {
                    if let Some(active) = self.pan_drag.as_mut() {
                        active.moved = true;
                    }
                    self.scroll = next_scroll;
                    layout_dirty = true;
                }
            } else {
                self.pan_drag = None;
            }
        }
        if pointer_in_stage.is_some()
            && !popover_block
            && !scroll_drag
            && self.pan_drag.is_none()
            && self.ink.is_none()
            && self.note_drag.is_none()
            && !note_scroll_used
        {
            if middle_drag {
                let delta = ui.input(|i| i.pointer.delta());
                self.scroll -= delta;
                layout_dirty = true;
            } else if scroll_delta != Vec2::ZERO {
                // egui reports how the content should move; `scroll` grows as
                // the content moves up, so apply the delta with the opposite sign.
                let mapped = scroll_axis_delta(self.layout, self.scroll_direction, scroll_delta);
                if mapped != Vec2::ZERO {
                    self.scroll -= mapped;
                    layout_dirty = true;
                }
            }
        }

        // In Pages layout the wheel flips one page per notch (or per accumulated
        // trackpad swipe), clamped at the first and last page.
        if self.layout == LayoutMode::Paged
            && pointer_in_stage.is_some()
            && !popover_block
            && !scroll_drag
            && self.pan_drag.is_none()
            && self.ink.is_none()
            && self.note_drag.is_none()
            && !note_scroll_used
        {
            let mut notches = Vec::new();
            ui.input(|i| {
                for event in &i.events {
                    if let egui::Event::MouseWheel {
                        unit,
                        delta,
                        modifiers,
                        ..
                    } = event
                    {
                        let amount = wheel_page_notches(*unit, *delta, *modifiers);
                        if amount != 0.0 {
                            notches.push(amount);
                        }
                    }
                }
            });
            let mut steps = 0i32;
            for amount in notches {
                steps += accumulate_page_wheel(&mut self.page_wheel_accum, amount);
            }
            if steps != 0 {
                self.page_wheel_accum = 0.0;
                for _ in 0..steps.unsigned_abs() {
                    if steps > 0 {
                        self.next_page();
                    } else {
                        self.previous_page();
                    }
                }
                layout_dirty = true;
            }
        } else if self.layout != LayoutMode::Paged {
            self.page_wheel_accum = 0.0;
        }

        if layout_dirty {
            layout = self.compute_layout(stage, self.scroll);
            let clamped = vec2(
                self.scroll.x.clamp(0.0, layout.max_scroll.x),
                self.scroll.y.clamp(0.0, layout.max_scroll.y),
            );
            if (clamped - self.scroll).length_sq() > 0.0001 {
                self.scroll = clamped;
                layout = self.compute_layout(stage, self.scroll);
            }
        }
        let mut zoom_handled = false;
        if allow_zoom && (zoom_delta - 1.0).abs() > 0.0005 {
            let pointer_in_ink = self.ink.is_some();
            let allow = !pointer_in_ink
                && !popover_block
                && (pointer_in_stage.is_some()
                    || (!ctx.egui_wants_keyboard_input()
                        && pointer.is_none_or(|p| !in_scroll_zone(p))));
            if allow {
                zoom_handled = true;
                let anchor_pos = pointer_in_stage.unwrap_or_else(|| stage.center());
                let new_scale = clamp_scale(layout.scale * zoom_delta);
                if (new_scale - layout.scale).abs() > 0.0002 {
                    let anchor = anchor_from(Some(anchor_pos), stage, self.scroll, &layout);
                    self.zoom = ZoomMode::Custom(new_scale);
                    self.view_dirty = true;
                    self.zoom_settling_until = Some(Instant::now() + ZOOM_DEBOUNCE);
                    layout = self.resolve_anchor(anchor, stage);
                }
            }
        }

        // ---- Scheduling + page painting ----
        let visible: Vec<PageGeom> = layout.visible(stage, OVERSCAN_FRACTION).cloned().collect();
        let zoom_settling = self.zoom_settling_until.is_some();
        let find_active = !self.find_query.is_empty();
        let focus_point = stage.center();
        let mut page_keys: Vec<(usize, RenderKey)> = Vec::with_capacity(visible.len());
        self.desired_pages.clear();
        self.desired_text_pages.clear();

        {
            let mut doc = doc_rc.borrow_mut();
            // The app clears desired_render once per frame before painting.
            if doc.desired_render.is_empty() {
                doc.render_candidates.clear();
            }
            for geom in &visible {
                let (eff_scale, px_w, px_h) = render_target(&geom.natural, layout.scale * ppp);
                let key = RenderKey {
                    page: geom.page,
                    px_w,
                    px_h,
                };
                let on_screen = geom.rect.intersects(stage);
                if on_screen && (self.tool == Tool::Select || find_active) {
                    self.desired_text_pages.insert(geom.page);
                }
                page_keys.push((geom.page, key));
                let center = geom.rect.center();
                let priority =
                    ((center - focus_point).length() + if on_screen { 0.0 } else { 2500.0 }) as i64;
                doc.render_candidates
                    .entry(key)
                    .and_modify(|candidate| {
                        candidate.on_screen |= on_screen;
                        candidate.priority = candidate.priority.min(priority);
                    })
                    .or_insert(RenderCandidate {
                        scale: eff_scale,
                        priority,
                        on_screen,
                        target: None,
                    });
                self.desired_pages.insert(key);
                let page = geom.page;
                if on_screen
                    && (self.tool == Tool::Select || find_active)
                    && !doc.has_text_page(page)
                    && !doc.text_is_requested(page)
                    && !doc.text_failed(page)
                {
                    doc.mark_text_requested(page);
                    self.requests.push(EngineRequest::Text {
                        page,
                        priority: priority + 3000,
                    });
                }
            }
            plan_document_renders(&mut doc);
            if !zoom_settling {
                // Every view of this document contributes to the shared plan;
                // request any desired uncached target, including pages whose
                // target was rescaled by another visible pane.
                for (&key, candidate) in &doc.render_candidates {
                    let Some((target, _)) = candidate.target else {
                        continue;
                    };
                    if doc.desired_render.contains(&target)
                        && !doc.has_texture(&target)
                        && !doc.has_failed_page(&target)
                    {
                        self.requests.push(EngineRequest::Render {
                            key,
                            scale: candidate.scale,
                            priority: candidate.priority,
                        });
                    }
                }
            }
            doc.desired_text_pages
                .extend(self.desired_text_pages.iter().copied());
        }

        // Paint pages.
        {
            let doc = doc_rc.borrow();
            for geom in &visible {
                paint_page_sheet(&painter, pal, geom);
                let key = page_keys
                    .iter()
                    .find(|(page, _)| *page == geom.page)
                    .map(|(_, key)| *key);
                if let Some(key) = key {
                    if let Some(texture) = doc.page_texture(&key) {
                        draw_page_texture(&painter, geom.rect, texture, geom.rot);
                    } else if let Some(preview) =
                        doc.best_preview(geom.page, key.px_w as u64 * key.px_h as u64)
                    {
                        draw_page_texture(&painter, geom.rect, preview, geom.rot);
                    } else if let Some(message) = doc.failed_page_message(&key) {
                        painter.text(
                            geom.rect.center(),
                            Align2::CENTER_CENTER,
                            message,
                            FontId::proportional(13.0),
                            pal.danger,
                        );
                    }
                }
                if doc.has_bookmark(geom.page + 1) {
                    paint_page_bookmark_badge(&painter, pal, geom);
                }
            }
        }
        // Find highlights (all matches, current one stronger with an outline).
        if !self.find_query.is_empty() {
            let doc = doc_rc.borrow();
            // Geometry belongs to this immutable document and query. Keep only
            // the on-screen pages, even during a whole-book search.
            self.find_cache
                .retain(|page, _| self.desired_text_pages.contains(page));
            for geom in &visible {
                let page0 = geom.page;
                if !self.desired_text_pages.contains(&page0) {
                    continue;
                }
                let Some(text_page) = doc.text_page(page0) else {
                    continue;
                };
                let matches =
                    cached_find_matches(&mut self.find_cache, page0, &self.find_query, text_page);
                for (index, rects) in matches.iter().enumerate() {
                    let current = self.find_current == Some((page0, index));
                    for rect in rects {
                        let screen = natural_rect_to_screen(geom, *rect, &self.info.pages[page0]);
                        let alpha = if current {
                            if pal.dark { 0.46 } else { 0.35 }
                        } else if pal.dark {
                            0.24
                        } else {
                            0.17
                        };
                        painter.rect_filled(
                            screen,
                            CornerRadius::same(1),
                            with_alpha(pal.accent, alpha),
                        );
                        if current {
                            painter.rect_stroke(
                                screen,
                                CornerRadius::same(1),
                                Stroke::new(1.5, pal.accent),
                                StrokeKind::Inside,
                            );
                        }
                    }
                }
            }
        }
        // Touch the textures we just painted (LRU bookkeeping).
        {
            let mut doc = doc_rc.borrow_mut();
            for (page, key) in &page_keys {
                let target_px = key.px_w as u64 * key.px_h as u64;
                let used_key = if doc.has_texture(key) {
                    Some(*key)
                } else {
                    doc.nearest_cached_key(*page, target_px)
                };
                if let Some(used) = used_key {
                    doc.touch_texture(&used);
                }
            }
        }

        // ---- Pointer handling ----
        let primary_pressed = ui.input(|i| i.pointer.primary_pressed());
        let primary_down = ui.input(|i| i.pointer.primary_down());
        let secondary_pressed = ui.input(|i| i.pointer.secondary_pressed());
        let secondary_down = ui.input(|i| i.pointer.secondary_down());
        let press_origin = ui.input(|i| i.pointer.press_origin());
        let pointer_raw = pointer;

        let press_on_page = press_origin.is_some_and(|p| {
            stage.contains(p)
                && !in_scroll_zone(p)
                && !self.popover_rect.is_some_and(|r| r.contains(p))
                && !self.mark_bar_rect.is_some_and(|r| r.contains(p))
                && !blocked.iter().any(|r| r.contains(p))
        });
        let erase_active = secondary_down && press_on_page;

        // Primary press.
        if primary_pressed && let Some(pos) = interactive_pointer {
            let mut claimed = false;
            let geom_here = layout
                .pages
                .iter()
                .find(|g| g.rect.expand(2.0).contains(pos))
                .cloned();
            let card_hit = cards.iter().rev().find(|c| c.rect.contains(pos)).map(|c| {
                let action = c
                    .buttons
                    .iter()
                    .flatten()
                    .find(|(_, rect)| rect.contains(pos))
                    .map(|(action, _)| *action);
                (c.id.clone(), c.rect.min, action)
            });
            let page_mark_hit = geom_here.as_ref().and_then(|geom| {
                let doc = doc_rc.borrow();
                hit_page_mark(&doc.annotations, geom, pos)
            });

            if let Some((id, origin, action)) = card_hit {
                claimed = true;
                self.selected_mark = None;
                self.mark_edit_mode = false;
                self.mark_bar_rect = None;
                self.selection = None;
                match action {
                    Some(NoteAction::Minimize) => {
                        if self.note_pinned.as_deref() == Some(id.as_str()) {
                            self.note_pinned = None;
                        }
                        self.note_hover_suppressed = Some(id);
                        self.note_drag = None;
                    }
                    Some(NoteAction::Edit) => {
                        let annotation = doc_rc
                            .borrow()
                            .annotations
                            .iter()
                            .find(|a| a.id == id)
                            .cloned();
                        if let Some(ann) = annotation {
                            self.open_note(&ann);
                        }
                        self.note_drag = None;
                    }
                    Some(NoteAction::Delete) => {
                        self.remove_annotation(&id);
                        self.note_drag = None;
                    }
                    None => {
                        self.note_drag = Some(NoteDrag {
                            id,
                            press: pos,
                            grab: pos - origin,
                            moved: false,
                            history_recorded: false,
                        });
                    }
                }
            } else if let Some(id) = page_mark_hit {
                claimed = true;
                self.selected_mark = Some(id);
                self.mark_edit_mode = false;
                self.selection = None;
            } else {
                self.selected_mark = None;
                self.mark_edit_mode = false;
                match self.tool {
                    Tool::Note => {
                        if let Some(geom) = &geom_here {
                            claimed = true;
                            let pt = clamp_point(screen_to_natural_norm(geom, pos));
                            self.note_draft = Some(NoteDraft {
                                id: None,
                                page: geom.page + 1,
                                x: pt.x,
                                y: pt.y,
                                color: self.note_color,
                                text: String::new(),
                                focus_frames: 3,
                            });
                            self.tool = Tool::Select;
                        }
                    }
                    Tool::Ask => {
                        if let Some(geom) = &geom_here {
                            claimed = true;
                            let pt = clamp_point(screen_to_natural_norm(geom, pos));
                            self.selection = None;
                            self.region_draft = Some(RegionDraft {
                                page: geom.page,
                                anchor: pt,
                                current: pt,
                            });
                        }
                    }
                    Tool::Marker => {
                        if let Some(geom) = &geom_here {
                            claimed = true;
                            let pt = clamp_point(screen_to_natural_norm(geom, pos));
                            self.ink = Some(InkDraft {
                                page: geom.page + 1,
                                points: vec![pt],
                            });
                        }
                    }
                    Tool::Select => {
                        if let Some(geom) = &geom_here {
                            let text_page = doc_rc.borrow().text_page(geom.page).cloned();
                            let started = if let Some(text_page) = text_page {
                                let natural = screen_to_natural_pt(geom, pos);
                                if let Some(idx) = text_page.nearest_glyph(
                                    natural.x,
                                    natural.y,
                                    TEXT_HIT_RADIUS_PT,
                                ) {
                                    self.selection = Some(SelectionState {
                                        page: geom.page,
                                        anchor: idx,
                                        focus: idx,
                                        dragging: true,
                                        selection: text_page.selection(idx, idx),
                                    });
                                    true
                                } else {
                                    false
                                }
                            } else {
                                false
                            };
                            if !started {
                                self.selection = None;
                            } else {
                                claimed = true;
                            }
                        } else {
                            self.selection = None;
                        }
                    }
                }
            }
            if !claimed && self.tool == Tool::Select {
                self.pan_drag = Some(PanDrag {
                    press: pos,
                    start_scroll: self.scroll,
                    moved: false,
                });
            }
        }

        // Sticky note drag: follows the pointer (and changes page when it
        // crosses into another page); a click without movement pins it open.
        if primary_down {
            if let Some(drag) = self.note_drag.as_ref() {
                let id = drag.id.clone();
                let press = drag.press;
                let grab = drag.grab;
                let moved = drag.moved;
                let recorded = drag.history_recorded;
                if let Some(pos) = pointer_raw
                    && (moved || (pos - press).length() > 3.0)
                    && let Some((old_page, new_page, nx, ny)) =
                        self.note_drag_target(&id, &layout, pos, grab)
                {
                    let mut doc = doc_rc.borrow_mut();
                    if !recorded {
                        doc.record_history();
                        self.note_hover_suppressed = None;
                    }
                    if let Some(ann) = doc.annotations.iter_mut().find(|a| a.id == id) {
                        ann.page = new_page;
                        if let AnnotationKind::Note { x, y, .. } = &mut ann.kind {
                            *x = nx;
                            *y = ny;
                        }
                    }
                    if old_page != new_page {
                        doc.mark_page_dirty(old_page);
                    }
                    doc.mark_page_dirty(new_page);
                    drop(doc);
                    if let Some(drag) = self.note_drag.as_mut() {
                        drag.moved = true;
                        drag.history_recorded = true;
                    }
                }
            }
        } else if let Some(drag) = self.note_drag.take()
            && !drag.moved
        {
            self.note_pinned = Some(drag.id);
            self.note_hover_suppressed = None;
        }

        // Right-click hold acts as an eraser; the whole gesture is one undo step.
        if secondary_pressed && press_on_page {
            self.erase_history_pending = Some(doc_rc.borrow().snapshot());
            self.selected_mark = None;
            self.mark_edit_mode = false;
            self.mark_bar_rect = None;
            self.selection = None;
            self.note_drag = None;
            self.pan_drag = None;
        }
        if erase_active
            && let Some(pos) = pointer_in_stage.filter(|p| !in_scroll_zone(*p) && !popover_block)
        {
            let target = cards
                .iter()
                .rev()
                .find(|c| c.rect.contains(pos))
                .map(|c| c.id.clone())
                .or_else(|| {
                    let doc = doc_rc.borrow();
                    layout
                        .pages
                        .iter()
                        .find(|g| g.rect.contains(pos))
                        .and_then(|geom| hit_page_mark(&doc.annotations, geom, pos))
                });
            if let Some(id) = target {
                self.erase_annotation(&id);
            }
        }
        if !secondary_down {
            self.erase_history_pending = None;
        }

        // AI region drag / release.
        if let Some(draft) = self.region_draft {
            if primary_down {
                if let (Some(pos), Some(geom)) = (pointer_raw, layout.geom(draft.page)) {
                    let pt = clamp_point(screen_to_natural_norm(geom, pos));
                    if let Some(draft) = self.region_draft.as_mut() {
                        draft.current = pt;
                    }
                }
            } else {
                let finished = self.region_draft.take().unwrap();
                let x0 = finished.anchor.x.min(finished.current.x);
                let y0 = finished.anchor.y.min(finished.current.y);
                let w = (finished.current.x - finished.anchor.x).abs();
                let h = (finished.current.y - finished.anchor.y).abs();
                if let Some(rect) = clamp_to_page(NormRect::new(x0, y0, w, h))
                    && rect.w >= 0.01
                    && rect.h >= 0.01
                {
                    self.ai_action = Some(ViewerAiAction::AskRegion {
                        page: finished.page + 1,
                        rect,
                    });
                    self.tool = Tool::Select;
                }
            }
        }

        // Text selection drag / release.
        if let Some(sel) = &mut self.selection
            && sel.dragging
        {
            if primary_down {
                let text_page = doc_rc.borrow().text_page(sel.page).cloned();
                if let (Some(pos), Some(geom), Some(text_page)) =
                    (pointer_raw, layout.geom(sel.page), text_page)
                {
                    let natural = screen_to_natural_pt(geom, pos);
                    if let Some(idx) = text_page.nearest_glyph(natural.x, natural.y, 1.0e6)
                        && idx != sel.focus
                    {
                        sel.focus = idx;
                        sel.selection = text_page.selection(sel.anchor, idx);
                    }
                }
            } else {
                sel.dragging = false;
                if sel.anchor == sel.focus {
                    self.selection = None;
                }
            }
        }

        // Ink drag / release.
        if let Some(ink) = &mut self.ink {
            if primary_down {
                if let (Some(pos), Some(geom)) =
                    (pointer_raw, layout.geom(ink.page.saturating_sub(1)))
                {
                    let clamped_pos = pos2(
                        pos.x.clamp(geom.rect.min.x, geom.rect.max.x),
                        pos.y.clamp(geom.rect.min.y, geom.rect.max.y),
                    );
                    let nat = norm_from_screen_clamped(geom, clamped_pos);
                    if let Some(last) = ink.points.last() {
                        let dist = ((nat.x - last.x).powi(2) + (nat.y - last.y).powi(2)).sqrt();
                        if dist >= 0.002 && ink.points.len() < limits::LIVE_INK_POINTS {
                            ink.points.push(clamp_point(nat));
                        }
                    }
                }
            } else {
                let draft = self.ink.take();
                if let Some(draft) = draft
                    && draft.points.len() >= 2
                {
                    self.add_annotation(Annotation {
                        id: new_mark_id(),
                        page: draft.page,
                        color: self.pen_color,
                        kind: AnnotationKind::Ink {
                            points: draft.points,
                        },
                    });
                }
            }
        }

        // ---- Marks, selection and live strokes ----
        let cards = self.layout_note_cards(&painter, &layout, stage, pal, pointer_in_stage);
        let stage_pointer = pointer_in_stage.filter(|p| !in_scroll_zone(*p) && !popover_block);
        let hover_target = {
            let doc_ref = doc_rc.borrow();
            let annotations = &doc_ref.annotations;
            let mark_under = |pos: Pos2| -> Option<String> {
                cards
                    .iter()
                    .rev()
                    .find(|c| c.rect.contains(pos))
                    .map(|c| c.id.clone())
                    .or_else(|| {
                        layout
                            .pages
                            .iter()
                            .find(|g| g.rect.contains(pos))
                            .and_then(|geom| hit_page_mark(annotations, geom, pos))
                    })
            };
            let hover_target: Option<String> = stage_pointer.and_then(&mark_under);
            let erase_target: Option<String> = if erase_active {
                stage_pointer.and_then(&mark_under)
            } else {
                None
            };
            let pulse = self.focus.as_ref().map(|f| {
                let t = f.started.elapsed().as_secs_f32();
                let wave = 0.5 - 0.5 * (t * std::f32::consts::TAU / 0.9).cos();
                let alpha = if t > 1.8 {
                    ((FOCUS_DURATION - t) / (FOCUS_DURATION - 1.8)).clamp(0.0, 1.0)
                } else {
                    wave
                };
                (f.id.as_str(), alpha)
            });
            for geom in &visible {
                let page = geom.page + 1;

                // Highlights.
                for ann in annotations.iter().filter(|a| a.page == page) {
                    if let AnnotationKind::Highlight { rects, .. } = &ann.kind {
                        let focused = pulse.and_then(|(id, a)| (id == ann.id).then_some(a));
                        let erase_hover = erase_target.as_deref() == Some(ann.id.as_str());
                        let hovered =
                            hover_target.as_deref() == Some(ann.id.as_str()) && !erase_hover;
                        let [r, g, b] = ann.color.rgb();
                        let fill = Color32::from_rgba_unmultiplied(
                            r,
                            g,
                            b,
                            if hovered { 126 } else { 97 },
                        );
                        for rect in rects {
                            let screen = norm_rect_to_screen(geom, *rect);
                            if !screen.intersects(stage) {
                                continue;
                            }
                            painter.rect_filled(screen, CornerRadius::same(2), fill);
                            if let Some(a) = focused {
                                painter.rect_stroke(
                                    screen.expand(1.0),
                                    CornerRadius::same(3),
                                    Stroke::new(6.0, with_alpha(pal.amber, 0.18 + 0.25 * a)),
                                    StrokeKind::Middle,
                                );
                                painter.rect_stroke(
                                    screen.expand(1.0),
                                    CornerRadius::same(3),
                                    Stroke::new(2.0, with_alpha(pal.amber, 0.55 + 0.45 * a)),
                                    StrokeKind::Middle,
                                );
                            }
                            if erase_hover {
                                painter.rect_stroke(
                                    screen.expand(2.0),
                                    CornerRadius::same(4),
                                    Stroke::new(5.0, with_alpha(pal.danger_page, 0.24)),
                                    StrokeKind::Middle,
                                );
                                painter.rect_stroke(
                                    screen.expand(1.0),
                                    CornerRadius::same(3),
                                    Stroke::new(2.0, pal.danger_page),
                                    StrokeKind::Middle,
                                );
                            }
                        }
                    }
                }

                // Ink strokes.
                for ann in annotations.iter().filter(|a| a.page == page) {
                    if let AnnotationKind::Ink { points } = &ann.kind {
                        let pts: Vec<Pos2> =
                            points.iter().map(|p| natural_to_screen(geom, *p)).collect();
                        if pts.is_empty() {
                            continue;
                        }
                        let first = pts.first().copied();
                        let last = pts.last().copied();
                        let [r, g, b] = ann.color.rgb();
                        let base = Color32::from_rgb(r, g, b);
                        let focused = pulse.and_then(|(id, a)| (id == ann.id).then_some(a));
                        let erase_hover = erase_target.as_deref() == Some(ann.id.as_str());
                        let hovered =
                            hover_target.as_deref() == Some(ann.id.as_str()) && !erase_hover;
                        let color = if hovered { brighten(base, 0.18) } else { base };
                        let width = if hovered { 3.2 } else { 2.4 };
                        if let Some(a) = focused {
                            painter.add(Shape::line(
                                pts.clone(),
                                Stroke::new(10.0, with_alpha(pal.amber, 0.16 + 0.22 * a)),
                            ));
                        }
                        if erase_hover {
                            painter.add(Shape::line(
                                pts.clone(),
                                Stroke::new(11.0, with_alpha(pal.danger_page, 0.30)),
                            ));
                        }
                        painter.add(Shape::line(pts, Stroke::new(width, color)));
                        // Round caps.
                        for end in [first, last].into_iter().flatten() {
                            painter.circle_filled(end, width * 0.5, color);
                        }
                    }
                }
            }

            // AI presentation slide overlays (robot tab; never stored as marks).
            paint_ai_overlays(&painter, pal, &layout, stage, overlays);

            // In-progress Ask AI region rectangle.
            if let Some(draft) = self.region_draft
                && let Some(geom) = layout.geom(draft.page)
            {
                let a = natural_to_screen(geom, draft.anchor);
                let b = natural_to_screen(geom, draft.current);
                let rect = Rect::from_two_pos(a, b);
                painter.rect_filled(rect, CornerRadius::same(1), with_alpha(pal.accent, 0.10));
                painter.rect_stroke(
                    rect,
                    CornerRadius::same(1),
                    Stroke::new(1.5, pal.accent),
                    StrokeKind::Inside,
                );
            }

            // Text selection overlay.
            if let Some(sel) = &self.selection
                && let (Some(selection), Some(geom)) = (&sel.selection, layout.geom(sel.page))
            {
                for rect in &selection.rects {
                    let screen = natural_rect_to_screen(geom, *rect, &self.info.pages[sel.page]);
                    painter.rect_filled(screen, CornerRadius::same(1), pal.selection);
                }
            }

            // Live ink stroke.
            if let Some(ink) = &self.ink
                && let Some(geom) = layout.geom(ink.page.saturating_sub(1))
            {
                if ink.points.len() >= 2 {
                    let pts: Vec<Pos2> = ink
                        .points
                        .iter()
                        .map(|p| natural_to_screen(geom, *p))
                        .collect();
                    let [r, g, b] = self.pen_color.rgb();
                    let color = Color32::from_rgb(r, g, b);
                    painter.add(Shape::line(pts.clone(), Stroke::new(2.4, color)));
                    for end in [pts.first(), pts.last()].into_iter().flatten() {
                        painter.circle_filled(*end, 1.2, color);
                    }
                } else if let Some(first) = ink.points.first() {
                    let [r, g, b] = self.pen_color.rgb();
                    painter.circle_filled(
                        natural_to_screen(geom, *first),
                        1.2,
                        Color32::from_rgb(r, g, b),
                    );
                }
            }

            // Sticky note cards.
            for card in &cards {
                let Some(ann) = annotations.iter().find(|a| a.id == card.id) else {
                    continue;
                };
                let focused = pulse.and_then(|(id, a)| (id == card.id.as_str()).then_some(a));
                let erase_hover = erase_target.as_deref() == Some(card.id.as_str());
                let hovered = hover_target.as_deref() == Some(card.id.as_str()) && !erase_hover;
                let scroll = self
                    .note_scroll
                    .get(&card.id)
                    .copied()
                    .unwrap_or(0.0)
                    .clamp(0.0, card.max_scroll);
                paint_note_card(
                    &painter,
                    ui,
                    pal,
                    ann,
                    card,
                    scroll,
                    hovered,
                    focused,
                    erase_hover,
                );
            }
            hover_target
        };

        // ---- Note popover, mark actions & selection bar ----
        self.note_popover(&ctx, pal, &layout);
        self.mark_actions_bar(&ctx, pal, &layout);
        self.selection_bar(&ctx, pal, &layout);

        // ---- Slim overlay scrollbars ----
        let layout_cache_key = LayoutCacheKey {
            stage,
            zoom: self.zoom,
            layout: self.layout,
            rotation: self.rotation,
            scroll_direction: self.scroll_direction,
            page: if self.layout == LayoutMode::Paged {
                self.page
            } else {
                0
            },
            scroll: self.scroll,
        };
        let scrollbar_dragged = self.paint_scrollbars(ui, pal, stage, &layout, &painter);
        let user_scrolled = layout_dirty || scrollbar_dragged;

        // ---- Current page tracking while scrolling ----
        // The page nearest the viewport's middle is "the page you are reading".
        if self.layout == LayoutMode::Scroll
            && self.ink.is_none()
            && self.selection.as_ref().is_none_or(|s| !s.dragging)
        {
            let probe = stage.center();
            let horizontal = self.scroll_direction == ScrollDirection::Horizontal;
            if let Some(geom) = layout.pages.iter().min_by(|a, b| {
                let da = if horizontal {
                    (a.rect.center().x - probe.x).abs()
                } else {
                    (a.rect.center().y - probe.y).abs()
                };
                let db = if horizontal {
                    (b.rect.center().x - probe.x).abs()
                } else {
                    (b.rect.center().y - probe.y).abs()
                };
                da.total_cmp(&db)
            }) {
                let current = geom.page + 1;
                if current != self.page {
                    self.page = current;
                    if !self.transient_navigation || user_scrolled {
                        self.workspace_page = current;
                        self.progress_dirty = true;
                        self.transient_navigation = false;
                    }
                }
            }
        }

        // ---- Cursor feedback ----
        if self.note_drag.as_ref().is_some_and(|d| d.moved)
            || self.pan_drag.as_ref().is_some_and(|d| d.moved)
        {
            ctx.set_cursor_icon(CursorIcon::Grabbing);
        } else if let Some(pos) = interactive_pointer {
            let over_page = layout.pages.iter().any(|g| g.rect.contains(pos));
            if self.note_drag.as_ref().is_some_and(|d| d.moved) {
                ctx.set_cursor_icon(CursorIcon::Grabbing);
            } else if cards.iter().any(|c| c.rect.contains(pos)) || hover_target.is_some() {
                ctx.set_cursor_icon(CursorIcon::PointingHand);
            } else if erase_active {
                // Right-click erase uses the default cursor.
            } else {
                match self.tool {
                    Tool::Marker => ctx.set_cursor_icon(CursorIcon::Crosshair),
                    Tool::Ask => ctx.set_cursor_icon(CursorIcon::Crosshair),
                    Tool::Note => {
                        if over_page {
                            ctx.set_cursor_icon(CursorIcon::Copy);
                        }
                    }
                    Tool::Select => {
                        if over_page && self.ink.is_none() {
                            ctx.set_cursor_icon(CursorIcon::Text);
                        }
                    }
                }
            }
        }

        // ---- Remember layout for toolbar actions next frame ----
        self.last_scale = layout.scale;
        self.last_layout = Some(layout);
        self.layout_cache_key = Some(layout_cache_key);
        zoom_handled
    }

    fn paint_scrollbars(
        &mut self,
        ui: &mut Ui,
        pal: &Palette,
        stage: Rect,
        layout: &PageLayout,
        painter: &egui::Painter,
    ) -> bool {
        let mut dragging_now = false;

        if layout.max_scroll.y > 0.5 {
            let track = Rect::from_min_max(
                pos2(stage.max.x - SCROLLBAR_GUTTER + 4.0, stage.min.y + 4.0),
                pos2(stage.max.x - 4.0, stage.max.y - 4.0),
            );
            let view_ratio = (stage.height() / layout.content_size.y.max(1.0)).clamp(0.0, 1.0);
            let thumb_h = (track.height() * view_ratio).clamp(28.0, track.height());
            let t = if layout.max_scroll.y > 0.0 {
                (self.scroll.y / layout.max_scroll.y).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let thumb = Rect::from_min_size(
                pos2(track.min.x, track.min.y + (track.height() - thumb_h) * t),
                vec2(track.width(), thumb_h),
            );
            let response = ui.interact(
                Rect::from_min_max(pos2(stage.max.x - SCROLLBAR_GUTTER, stage.min.y), stage.max),
                ui.scope_id().with("jpdf-vscroll"),
                Sense::drag(),
            );
            if response.dragged() {
                dragging_now = true;
                let dy = response.drag_delta().y;
                let scrollable = (track.height() - thumb_h).max(1.0);
                self.scroll.y = (self.scroll.y + dy / scrollable * layout.max_scroll.y)
                    .clamp(0.0, layout.max_scroll.y);
            }
            let color = if response.hovered() || response.dragged() {
                pal.scrollbar_hover
            } else {
                pal.scrollbar
            };
            painter.rect_filled(thumb, CornerRadius::same(3), color);
        }

        if layout.max_scroll.x > 0.5 {
            let track = Rect::from_min_max(
                pos2(stage.min.x + 4.0, stage.max.y - SCROLLBAR_GUTTER + 4.0),
                pos2(stage.max.x - SCROLLBAR_GUTTER - 4.0, stage.max.y - 4.0),
            );
            let view_ratio = ((stage.width() - SCROLLBAR_GUTTER) / layout.content_size.x.max(1.0))
                .clamp(0.0, 1.0);
            let thumb_w = (track.width() * view_ratio).clamp(28.0, track.width());
            let t = if layout.max_scroll.x > 0.0 {
                (self.scroll.x / layout.max_scroll.x).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let thumb = Rect::from_min_size(
                pos2(track.min.x + (track.width() - thumb_w) * t, track.min.y),
                vec2(thumb_w, track.height()),
            );
            let response = ui.interact(
                Rect::from_min_max(
                    pos2(stage.min.x, stage.max.y - SCROLLBAR_GUTTER),
                    pos2(stage.max.x - SCROLLBAR_GUTTER, stage.max.y),
                ),
                ui.scope_id().with("jpdf-hscroll"),
                Sense::drag(),
            );
            if response.dragged() {
                dragging_now = true;
                let dx = response.drag_delta().x;
                let scrollable = (track.width() - thumb_w).max(1.0);
                self.scroll.x = (self.scroll.x + dx / scrollable * layout.max_scroll.x)
                    .clamp(0.0, layout.max_scroll.x);
            }
            let color = if response.hovered() || response.dragged() {
                pal.scrollbar_hover
            } else {
                pal.scrollbar
            };
            painter.rect_filled(thumb, CornerRadius::same(3), color);
        }

        self.scrollbar_drag = dragging_now;
        dragging_now
    }

    // ---------------------------------------------------------------------
    // Note popover
    // ---------------------------------------------------------------------

    fn note_popover(&mut self, ctx: &egui::Context, pal: &Palette, layout: &PageLayout) {
        let Some(mut draft) = self.note_draft.take() else {
            self.popover_rect = None;
            return;
        };
        let pin = layout.geom(draft.page.saturating_sub(1)).map(|geom| {
            natural_to_screen(
                geom,
                NormPoint {
                    x: draft.x,
                    y: draft.y,
                },
            )
        });
        let Some(pin) = pin else {
            // The page is no longer laid out (e.g. switched page in paged mode):
            // keep the draft until the page is visible again.
            self.note_draft = Some(draft);
            self.popover_rect = None;
            return;
        };
        let screen = ctx.content_rect();
        let est_w = 260.0;
        let est_h = 250.0;
        let mut x = pin.x + 14.0;
        if x + est_w > screen.max.x - 8.0 {
            x = pin.x - 14.0 - est_w;
        }
        x = x.clamp(
            screen.min.x + 8.0,
            (screen.max.x - est_w - 8.0).max(screen.min.x + 8.0),
        );
        let mut y = pin.y + 12.0;
        if y + est_h > screen.max.y - 8.0 {
            y = pin.y - 12.0 - est_h;
        }
        y = y.clamp(
            screen.min.y + 8.0,
            (screen.max.y - est_h - 8.0).max(screen.min.y + 8.0),
        );

        #[derive(Clone, Copy, PartialEq)]
        enum DraftAction {
            Close,
            Save,
            Delete,
        }
        let mut action: Option<DraftAction> = None;
        let mut request_close = false;

        let popover_rect = egui::Area::new(Id::unique("jpdf-note-popover"))
            .order(Order::Foreground)
            .fixed_pos(pos2(x, y))
            .show(ctx, |ui| {
                let frame_response = egui::Frame::NONE
                    .fill(pal.surface)
                    .stroke(Stroke::new(1.0, pal.hairline))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::same(12))
                    .shadow(popover_shadow(pal))
                    .show(ui, |ui| {
                        ui.set_width(236.0);
                        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);

                        // Header.
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(if draft.id.is_some() {
                                    "Edit note"
                                } else {
                                    "New note"
                                })
                                .font(fonts::ui_medium(13.0))
                                .color(pal.ink),
                            );
                            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                                if icon_button(ui, pal, Icon::X, "Close note", false, true)
                                    .clicked()
                                {
                                    action = Some(DraftAction::Close);
                                }
                            });
                        });

                        // Color swatches.
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            for color in MarkColor::note_palette() {
                                let tip = format!("{} note", color.capitalize());
                                if swatch_dot(ui, pal, *color, draft.color == *color, &tip)
                                    .clicked()
                                {
                                    draft.color = *color;
                                }
                            }
                        });

                        // Text area. While the click that placed the note is still
                        // being released, egui counts that click as "elsewhere" and
                        // clears focus again, so keep requesting focus until the
                        // pointer gesture is over.
                        let hint = egui::RichText::new("Write a note…").color(pal.faint);
                        let text_id = Id::unique("jpdf-note-textarea");
                        let pointer_busy = ui.input(|i| {
                            i.pointer.any_down()
                                || i.pointer.any_pressed()
                                || i.pointer.any_released()
                        });
                        let wants_focus = draft.focus_frames > 0;
                        if wants_focus {
                            ui.ctx().memory_mut(|memory| memory.request_focus(text_id));
                        }
                        let edit = egui::TextEdit::multiline(&mut draft.text)
                            .id(text_id)
                            .font(fonts::ui(13.0))
                            .text_color(pal.text)
                            .background_color(pal.input_bg)
                            .desired_rows(4)
                            .desired_width(f32::INFINITY)
                            .char_limit(limits::MAX_NOTE_CHARS)
                            .hint_text(hint)
                            .margin(Margin::same(8));
                        let edit_response = ui.add(edit);
                        if wants_focus {
                            edit_response.request_focus();
                            if !pointer_busy {
                                draft.focus_frames -= 1;
                            }
                        }

                        // Actions.
                        ui.horizontal(|ui| {
                            if draft.id.is_some()
                                && button(
                                    ui,
                                    pal,
                                    "Delete",
                                    Some(Icon::Trash),
                                    ButtonKind::Danger,
                                    true,
                                    0.0,
                                )
                                .clicked()
                            {
                                action = Some(DraftAction::Delete);
                            }
                            let can_save = !draft.text.trim().is_empty();
                            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                                if button(
                                    ui,
                                    pal,
                                    "Save",
                                    Some(Icon::Check),
                                    ButtonKind::Primary,
                                    can_save,
                                    0.0,
                                )
                                .clicked()
                                    && can_save
                                {
                                    action = Some(DraftAction::Save);
                                }
                            });
                        });
                    });
                frame_response.response.rect
            });
        let rect = popover_rect.inner;

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            request_close = true;
        }

        match action {
            Some(DraftAction::Close) => {
                self.note_draft = None;
                self.popover_rect = None;
            }
            Some(DraftAction::Delete) => {
                if let Some(id) = draft.id.clone() {
                    self.remove_annotation(&id);
                }
                self.note_draft = None;
                self.popover_rect = None;
            }
            Some(DraftAction::Save) => {
                let text: String = draft
                    .text
                    .trim()
                    .chars()
                    .take(limits::MAX_NOTE_CHARS)
                    .collect();
                if !text.is_empty() {
                    if let Some(id) = draft.id.clone() {
                        let mut doc = self.doc.borrow_mut();
                        if doc.annotations.iter().any(|a| a.id == id) {
                            doc.record_history();
                            if let Some(ann) = doc.annotations.iter_mut().find(|a| a.id == id) {
                                ann.color = draft.color;
                                if let AnnotationKind::Note { text: body, .. } = &mut ann.kind {
                                    *body = text;
                                }
                            }
                            doc.mark_page_dirty(draft.page);
                        }
                        drop(doc);
                        self.note_draft = None;
                        self.popover_rect = None;
                    } else {
                        let new_id = new_mark_id();
                        let added = self.add_annotation(Annotation {
                            id: new_id.clone(),
                            page: draft.page,
                            color: draft.color,
                            kind: AnnotationKind::Note {
                                x: draft.x,
                                y: draft.y,
                                text,
                            },
                        });
                        if added {
                            // A freshly created note starts minimized; suppress
                            // hover expansion until the pointer leaves it.
                            self.note_pinned = None;
                            self.note_hover_suppressed = Some(new_id);
                            self.note_draft = None;
                            self.popover_rect = None;
                        } else {
                            self.note_draft = Some(draft);
                            self.popover_rect = Some(rect);
                        }
                    }
                } else {
                    self.note_draft = Some(draft);
                    self.popover_rect = Some(rect);
                }
            }
            None => {
                if request_close {
                    self.note_draft = None;
                    self.popover_rect = None;
                } else {
                    self.note_draft = Some(draft);
                    self.popover_rect = Some(rect);
                }
            }
        }
    }

    /// Floating Edit / Delete bar for a selected highlight or marker stroke.
    /// Edit swaps the buttons for the mark's colour dots.
    fn mark_actions_bar(&mut self, ctx: &egui::Context, pal: &Palette, layout: &PageLayout) {
        if self.note_draft.is_some() {
            self.mark_bar_rect = None;
            return;
        }
        let Some(id) = self.selected_mark.clone() else {
            self.mark_bar_rect = None;
            return;
        };
        let Some(ann) = self
            .doc
            .borrow()
            .annotations
            .iter()
            .find(|a| a.id == id)
            .cloned()
        else {
            self.selected_mark = None;
            self.mark_bar_rect = None;
            return;
        };
        let is_highlight = match ann.kind {
            AnnotationKind::Highlight { .. } => true,
            AnnotationKind::Ink { .. } => false,
            _ => {
                self.selected_mark = None;
                self.mark_edit_mode = false;
                self.mark_bar_rect = None;
                return;
            }
        };
        let palette: &[MarkColor] = if is_highlight {
            MarkColor::highlight_palette()
        } else {
            MarkColor::pen_palette()
        };
        let current_color = ann.color;
        let page = ann.page;
        let Some(geom) = ann.page.checked_sub(1).and_then(|p| layout.geom(p)) else {
            self.mark_bar_rect = None;
            return;
        };
        let union: Option<Rect> = match &ann.kind {
            AnnotationKind::Highlight { rects, .. } => rects
                .iter()
                .map(|r| norm_rect_to_screen(geom, *r))
                .reduce(|a, b| a.union(b)),
            AnnotationKind::Ink { points } => {
                if points.is_empty() {
                    None
                } else {
                    let mut min = pos2(f32::INFINITY, f32::INFINITY);
                    let mut max = pos2(f32::NEG_INFINITY, f32::NEG_INFINITY);
                    for point in points {
                        let s = natural_to_screen(geom, *point);
                        min = pos2(min.x.min(s.x), min.y.min(s.y));
                        max = pos2(max.x.max(s.x), max.y.max(s.y));
                    }
                    Some(Rect::from_min_max(min, max).expand(8.0))
                }
            }
            _ => None,
        };
        let Some(union) = union else {
            self.mark_bar_rect = None;
            return;
        };

        let screen = ctx.content_rect();
        let half_w = 96.0;
        let min_cx = screen.min.x + half_w + 6.0;
        let max_cx = (screen.max.x - half_w - 6.0).max(min_cx);
        let cx = union.center().x.clamp(min_cx, max_cx);
        let (pivot, anchor) = if union.min.y - 56.0 >= screen.min.y + 4.0 {
            (Align2::CENTER_BOTTOM, pos2(cx, union.min.y - 8.0))
        } else {
            (Align2::CENTER_TOP, pos2(cx, union.max.y + 8.0))
        };

        let edit_mode = self.mark_edit_mode;
        let mut edit_clicked = false;
        let mut delete_clicked = false;
        let mut picked: Option<MarkColor> = None;
        let area = egui::Area::new(Id::unique("jpdf-mark-actions"))
            .order(Order::Foreground)
            .pivot(pivot)
            .fixed_pos(anchor)
            .show(ctx, |ui| {
                popover_frame(pal).show(ui, |ui| {
                    if edit_mode {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            let noun = if is_highlight { "highlight" } else { "marker" };
                            for color in palette {
                                let tip = format!("{} {}", color.capitalize(), noun);
                                if swatch_dot(ui, pal, *color, *color == current_color, &tip)
                                    .clicked()
                                {
                                    picked = Some(*color);
                                }
                            }
                        });
                    } else {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            if button(
                                ui,
                                pal,
                                "Edit",
                                Some(Icon::PenLine),
                                ButtonKind::Ghost,
                                true,
                                0.0,
                            )
                            .clicked()
                            {
                                edit_clicked = true;
                            }
                            if button(
                                ui,
                                pal,
                                "Delete",
                                Some(Icon::Trash),
                                ButtonKind::Danger,
                                true,
                                0.0,
                            )
                            .clicked()
                            {
                                delete_clicked = true;
                            }
                        });
                    }
                });
            });
        self.mark_bar_rect = Some(area.response.rect);

        if delete_clicked {
            self.remove_annotation(&id);
        } else if let Some(color) = picked {
            let mut doc = self.doc.borrow_mut();
            let changed = doc
                .annotations
                .iter()
                .any(|a| a.id == id && a.color != color);
            if changed {
                doc.record_history();
                if let Some(ann) = doc.annotations.iter_mut().find(|a| a.id == id) {
                    ann.color = color;
                }
                doc.mark_page_dirty(page);
            }
            drop(doc);
            self.mark_edit_mode = false;
        } else if edit_clicked {
            self.mark_edit_mode = true;
        }
    }

    /// Contextual bar above a finished text selection: highlight colours and
    /// Copy. Hidden while dragging, while a note is open, or for empty/whitespace
    /// selections.
    fn selection_bar(&mut self, ctx: &egui::Context, pal: &Palette, layout: &PageLayout) {
        if self.note_draft.is_some() {
            return;
        }
        let union = self
            .selection
            .as_ref()
            .filter(|sel| sel.anchor != sel.focus && !sel.dragging && self.tool == Tool::Select)
            .and_then(|sel| {
                let geom = layout.geom(sel.page)?;
                let selection = sel.selection.as_ref()?;
                if selection.text.trim().is_empty() {
                    return None;
                }
                let natural = &self.info.pages[sel.page];
                let mut union: Option<Rect> = None;
                for rect in &selection.rects {
                    let screen = natural_rect_to_screen(geom, *rect, natural);
                    union = Some(union.map_or(screen, |u: Rect| u.union(screen)));
                }
                union
            });
        let Some(union) = union else {
            self.popover_rect = None;
            return;
        };

        let screen = ctx.content_rect();
        // Half of the bar's width, used to keep it clear of the window edges.
        let half_w = 160.0;
        let min_cx = screen.min.x + half_w + 6.0;
        let max_cx = (screen.max.x - half_w - 6.0).max(min_cx);
        let cx = union.center().x.clamp(min_cx, max_cx);
        let (pivot, anchor) = if union.min.y - 56.0 >= screen.min.y + 4.0 {
            (Align2::CENTER_BOTTOM, pos2(cx, union.min.y - 8.0))
        } else {
            (Align2::CENTER_TOP, pos2(cx, union.max.y + 8.0))
        };

        let mut picked: Option<MarkColor> = None;
        let mut copy = false;
        let mut ask_ai = false;
        let area = egui::Area::new(Id::unique("jpdf-selection-bar"))
            .order(Order::Foreground)
            .pivot(pivot)
            .fixed_pos(anchor)
            .show(ctx, |ui| {
                popover_frame(pal).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        for color in MarkColor::highlight_palette() {
                            let tip = format!("Highlight {}", color.name());
                            if swatch_dot(ui, pal, *color, false, &tip).clicked() {
                                picked = Some(*color);
                            }
                        }
                        ui.add_space(2.0);
                        let (divider, _) = ui.allocate_exact_size(vec2(1.0, 18.0), Sense::hover());
                        ui.painter().rect_filled(divider, 0.0, pal.hairline);
                        ui.add_space(2.0);
                        if button(
                            ui,
                            pal,
                            "Copy",
                            Some(Icon::Copy),
                            ButtonKind::Ghost,
                            true,
                            0.0,
                        )
                        .clicked()
                        {
                            copy = true;
                        }
                        if button(
                            ui,
                            pal,
                            "Ask AI",
                            Some(Icon::Chat),
                            ButtonKind::Ghost,
                            true,
                            0.0,
                        )
                        .clicked()
                        {
                            ask_ai = true;
                        }
                    });
                });
            });
        self.popover_rect = Some(area.response.rect);

        if let Some(color) = picked {
            self.highlight_selection(color);
            self.popover_rect = None;
        } else if copy {
            if let Some(text) = self
                .selection
                .as_ref()
                .and_then(|s| s.selection.as_ref())
                .map(|s| s.text.clone())
            {
                ctx.copy_text(text);
                self.selection = None;
                self.set_notice("Text copied to clipboard.");
            }
            self.popover_rect = None;
        } else if ask_ai {
            if let Some(sel) = self.selection.as_ref()
                && let Some(text) = sel
                    .selection
                    .as_ref()
                    .map(|s| s.text.clone())
                    .filter(|text| !text.trim().is_empty())
            {
                self.ai_action = Some(ViewerAiAction::AskSelection {
                    page: sel.page + 1,
                    text,
                });
            }
            self.selection = None;
            self.popover_rect = None;
        }
    }
}

fn paint_ai_overlays(
    painter: &egui::Painter,
    pal: &Palette,
    layout: &PageLayout,
    stage: Rect,
    overlays: &[OverlayMark],
) {
    for mark in overlays {
        let Some(geom) = layout.geom(mark.page.saturating_sub(1)) else {
            continue;
        };
        match &mark.kind {
            OverlayKind::Rectangle { rect, label } => {
                let screen = norm_rect_to_screen(geom, *rect);
                if !screen.intersects(stage) {
                    continue;
                }
                painter.rect_filled(screen, CornerRadius::same(2), with_alpha(pal.accent, 0.08));
                painter.rect_stroke(
                    screen,
                    CornerRadius::same(2),
                    Stroke::new(2.0, pal.accent),
                    StrokeKind::Inside,
                );
                if let Some(label) = label.as_deref().map(str::trim).filter(|l| !l.is_empty()) {
                    let mut job =
                        crate::ai_ui::inline_markdown_job(label, pal, 11.5, 11.5, pal.ink);
                    job.wrap.max_width = 260.0;
                    let galley = painter.layout_job(job);
                    let size = galley.size();
                    let chip_size = vec2(size.x + 12.0, size.y + 8.0);
                    let mut origin = pos2(screen.min.x, screen.min.y - chip_size.y - 3.0);
                    if origin.y < stage.min.y + 2.0 {
                        origin.y = screen.min.y + 4.0;
                    }
                    let chip = Rect::from_min_size(origin, chip_size);
                    if chip.intersects(stage) {
                        painter.rect_filled(chip, CornerRadius::same(2), pal.surface);
                        painter.rect_stroke(
                            chip,
                            CornerRadius::same(2),
                            Stroke::new(1.0, pal.accent_soft_border),
                            StrokeKind::Inside,
                        );
                        painter.galley(chip.min + vec2(6.0, 4.0), galley, pal.ink);
                    }
                }
            }
            OverlayKind::Highlight { rects } => {
                for rect in rects {
                    let screen = norm_rect_to_screen(geom, *rect);
                    if !screen.intersects(stage) {
                        continue;
                    }
                    painter.rect_filled(
                        screen,
                        CornerRadius::same(2),
                        with_alpha(pal.accent, 0.20),
                    );
                }
            }
            OverlayKind::Note { point, text } => {
                let origin = natural_to_screen(geom, *point);
                let mut job = crate::ai_ui::inline_markdown_job(text, pal, 12.0, 12.0, pal.ink);
                job.wrap.max_width = 212.0;
                let galley = painter.layout_job(job);
                let content = galley.size();
                let size = vec2((content.x + 20.0).max(96.0), content.y + 20.0);
                let rect = Rect::from_min_size(origin, size);
                if !rect.intersects(stage) {
                    continue;
                }
                painter.rect_filled(rect, CornerRadius::same(4), pal.surface);
                painter.rect_stroke(
                    rect,
                    CornerRadius::same(4),
                    Stroke::new(1.0, pal.accent),
                    StrokeKind::Inside,
                );
                painter.galley(rect.min + vec2(10.0, 10.0), galley, pal.ink);
            }
        }
    }
}

// -------------------------------------------------------------------------
// Geometry helpers (natural page coords <-> screen)
// -------------------------------------------------------------------------

/// Map a smooth scroll delta onto the active reading axes. Horizontal Scroll
/// folds both wheel axes onto the horizontal axis; Pages handles the wheel as
/// page turns instead of panning.
fn scroll_axis_delta(layout: LayoutMode, direction: ScrollDirection, delta: Vec2) -> Vec2 {
    match layout {
        LayoutMode::Paged => Vec2::ZERO,
        LayoutMode::Scroll if direction == ScrollDirection::Horizontal => {
            vec2(delta.x + delta.y, 0.0)
        }
        LayoutMode::Scroll => delta,
    }
}

/// New scroll position for a left-button pan, or `None` while the pointer is
/// still inside the click threshold. Dragging content right/down moves it with
/// the pointer (scroll decreases); dragging left/up reveals later content.
fn pan_scroll(start_scroll: Vec2, press: Pos2, current: Pos2, already_moved: bool) -> Option<Vec2> {
    let delta = current - press;
    if !already_moved && delta.length() <= PAN_DRAG_THRESHOLD {
        return None;
    }
    Some(start_scroll - delta)
}

/// Accumulate signed page-turn notches for Pages layout. Returns whole page
/// steps (positive = next, negative = previous) and keeps the remainder.
fn accumulate_page_wheel(accum: &mut f32, amount: f32) -> i32 {
    if *accum != 0.0 && accum.signum() != amount.signum() {
        *accum = 0.0;
    }
    *accum += amount;
    let mut steps = 0i32;
    while *accum >= 1.0 {
        steps += 1;
        *accum -= 1.0;
    }
    while *accum <= -1.0 {
        steps -= 1;
        *accum += 1.0;
    }
    steps
}

/// Convert one raw wheel event into signed page-turn notches for Pages layout:
/// positive = next page, negative = previous page. Lines/pages count as whole
/// notches; smooth trackpad points accumulate to one notch.
fn wheel_page_notches(unit: egui::MouseWheelUnit, delta: Vec2, modifiers: egui::Modifiers) -> f32 {
    if modifiers.command || modifiers.ctrl {
        return 0.0;
    }
    let mut delta = delta;
    if modifiers.shift && !modifiers.alt {
        delta = vec2(delta.x + delta.y, 0.0);
    } else if modifiers.alt && !modifiers.shift {
        delta = vec2(0.0, delta.x + delta.y);
    }
    let axis = if delta.y.abs() >= delta.x.abs() {
        delta.y
    } else {
        delta.x
    };
    match unit {
        egui::MouseWheelUnit::Line | egui::MouseWheelUnit::Page => -axis,
        egui::MouseWheelUnit::Point => -axis / WHEEL_PAGE_POINTS,
    }
}

fn natural_to_screen(geom: &PageGeom, pt: NormPoint) -> Pos2 {
    let shown = rotate_point(pt, geom.rot);
    pos2(
        geom.rect.min.x + shown.x * geom.rect.width(),
        geom.rect.min.y + shown.y * geom.rect.height(),
    )
}

fn norm_rect_to_screen(geom: &PageGeom, rect: NormRect) -> Rect {
    let shown = rotate_rect(rect, geom.rot);
    Rect::from_min_size(
        pos2(
            geom.rect.min.x + shown.x * geom.rect.width(),
            geom.rect.min.y + shown.y * geom.rect.height(),
        ),
        vec2(shown.w * geom.rect.width(), shown.h * geom.rect.height()),
    )
}

fn cached_find_matches<'a>(
    cache: &'a mut HashMap<usize, Vec<Vec<PageRect>>>,
    page0: usize,
    query: &str,
    text_page: &TextPage,
) -> &'a [Vec<PageRect>] {
    cache
        .entry(page0)
        .or_insert_with(|| text_page.search_matches(query))
}

/// Screen rect of a selection/highlight rectangle given in natural page points.
fn natural_rect_to_screen(geom: &PageGeom, rect: PageRect, natural: &PageInfo) -> Rect {
    norm_rect_to_screen(
        geom,
        NormRect::new(
            rect.x0 / natural.width,
            rect.y0 / natural.height,
            (rect.x1 - rect.x0) / natural.width,
            (rect.y1 - rect.y0) / natural.height,
        ),
    )
}

fn norm_from_screen_clamped(geom: &PageGeom, pos: Pos2) -> NormPoint {
    let u = ((pos.x - geom.rect.min.x) / geom.rect.width().max(1.0)).clamp(0.0, 1.0);
    let v = ((pos.y - geom.rect.min.y) / geom.rect.height().max(1.0)).clamp(0.0, 1.0);
    unrotate_point(NormPoint { x: u, y: v }, geom.rot)
}

fn screen_to_natural_norm(geom: &PageGeom, pos: Pos2) -> NormPoint {
    norm_from_screen_clamped(geom, pos)
}

fn screen_to_natural_pt(geom: &PageGeom, pos: Pos2) -> NormPoint {
    let n = norm_from_screen_clamped(geom, pos);
    NormPoint {
        x: n.x * geom.natural.width,
        y: n.y * geom.natural.height,
    }
}

fn anchor_from(pos: Option<Pos2>, stage: Rect, scroll: Vec2, layout: &PageLayout) -> Anchor {
    if let Some(pos) = pos.filter(|p| stage.contains(*p))
        && let Some(geom) = layout.pages.iter().find(|g| g.rect.contains(pos))
    {
        let nx = ((pos.x - geom.rect.min.x) / geom.rect.width().max(1.0)).clamp(0.0, 1.0);
        let ny = ((pos.y - geom.rect.min.y) / geom.rect.height().max(1.0)).clamp(0.0, 1.0);
        return Anchor::Page {
            page: geom.page,
            nx,
            ny,
            local: pos - stage.min,
        };
    }
    Anchor::Proportional {
        rx: if layout.max_scroll.x > 0.0 {
            (scroll.x / layout.max_scroll.x).clamp(0.0, 1.0)
        } else {
            0.5
        },
        ry: if layout.max_scroll.y > 0.0 {
            (scroll.y / layout.max_scroll.y).clamp(0.0, 1.0)
        } else {
            0.5
        },
    }
}

// -------------------------------------------------------------------------
// Painting helpers
// -------------------------------------------------------------------------

fn paint_page_sheet(painter: &egui::Painter, pal: &Palette, geom: &PageGeom) {
    let rect = geom.rect;
    // Soft layered shadow. There is no blur on the painter, so stack several
    // translucent rounded rects: each step gets tighter and denser, which
    // reads as a smooth falloff instead of concentric bands.
    let base_alpha = pal.page_shadow.a() as f32 / 255.0;
    for (expand, dy, mul) in [
        (14.0_f32, 7.0_f32, 0.08_f32),
        (10.0, 5.0, 0.12),
        (7.0, 3.5, 0.18),
        (4.5, 2.2, 0.26),
        (2.6, 1.2, 0.40),
        (1.2, 0.5, 0.65),
    ] {
        let alpha = (base_alpha * mul).clamp(0.0, 0.6);
        painter.rect_filled(
            rect.expand(expand).translate(vec2(0.0, dy)),
            CornerRadius::same(4),
            with_alpha(pal.page_shadow, alpha),
        );
    }
    // The sheet itself: always white paper, with a 1 px hairline in both themes
    // so the edge stays crisp against the desk.
    painter.rect_filled(rect, CornerRadius::same(0), pal.paper);
    painter.rect_stroke(
        rect.expand(0.5),
        CornerRadius::same(0),
        Stroke::new(1.0, pal.page_border),
        StrokeKind::Outside,
    );
}

/// Accent bookmark badge pinned to a bookmarked page's top-right corner so the
/// bookmark is visible on the page itself (in addition to the reading-ribbon
/// tick). Drawn upright in screen space inside the displayed page rect.
fn paint_page_bookmark_badge(painter: &egui::Painter, pal: &Palette, geom: &PageGeom) {
    let size = 24.0;
    let margin = 10.0;
    let rect = Rect::from_min_size(
        pos2(geom.rect.max.x - margin - size, geom.rect.min.y + margin),
        Vec2::splat(size),
    );
    painter.rect_filled(rect, CornerRadius::same(4), pal.accent);
    paint_icon(
        painter,
        Rect::from_center_size(rect.center(), Vec2::splat(14.0)),
        Icon::Bookmark,
        pal.on_accent,
        1.7,
    );
}

/// Draw a page texture, rotating the UV mapping for 90/180/270 degree views.
fn draw_page_texture(
    painter: &egui::Painter,
    rect: Rect,
    texture: &TextureHandle,
    rotation: Rotation,
) {
    let mut mesh = egui::Mesh::with_texture(texture.id());
    let corners = [(0.0_f32, 0.0_f32), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
    let positions = [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
    ];
    for (i, (u, v)) in corners.iter().enumerate() {
        let (nu, nv) = match rotation.degrees() {
            90 => (*v, 1.0 - *u),
            180 => (1.0 - *u, 1.0 - *v),
            270 => (1.0 - *v, *u),
            _ => (*u, *v),
        };
        mesh.vertices.push(egui::epaint::Vertex {
            pos: positions[i],
            uv: pos2(nu, nv),
            color: Color32::WHITE,
        });
    }
    mesh.indices = vec![0, 1, 2, 0, 2, 3];
    painter.add(Shape::mesh(mesh));
}

fn note_card_origin(geom: &PageGeom, x: f32, y: f32, w: f32, h: f32) -> Pos2 {
    let shown = rotate_point(
        NormPoint {
            x: x.clamp(0.0, 1.0),
            y: y.clamp(0.0, 1.0),
        },
        geom.rot,
    );
    let px = geom.rect.min.x + shown.x * geom.rect.width();
    let py = geom.rect.min.y + shown.y * geom.rect.height();
    let min_x = geom.rect.min.x;
    let max_x = (geom.rect.max.x - w).max(min_x);
    let min_y = geom.rect.min.y;
    let max_y = (geom.rect.max.y - h).max(min_y);
    pos2(px.clamp(min_x, max_x), py.clamp(min_y, max_y))
}

fn mix_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let [ar, ag, ab, _] = a.to_srgba_unmultiplied();
    let [br, bg, bb, _] = b.to_srgba_unmultiplied();
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(mix(ar, br), mix(ag, bg), mix(ab, bb))
}

fn brighten(color: Color32, amount: f32) -> Color32 {
    mix_color(color, Color32::WHITE, amount)
}

#[allow(clippy::too_many_arguments)]
fn paint_note_card(
    painter: &egui::Painter,
    ui: &mut Ui,
    pal: &Palette,
    ann: &Annotation,
    card: &NoteCardGeom,
    scroll: f32,
    hovered: bool,
    focused: Option<f32>,
    erase_hover: bool,
) {
    let [r, g, b] = ann.color.rgb();
    let note = Color32::from_rgb(r, g, b);
    let fill = mix_color(pal.paper, note, if hovered { 0.32 } else { 0.22 });
    let border = if hovered {
        with_alpha(pal.pin_ink, 0.42)
    } else {
        with_alpha(pal.pin_ink, 0.24)
    };
    let radius = CornerRadius::same(4);
    painter.rect_filled(card.rect, radius, fill);
    painter.rect_stroke(
        card.rect.shrink(0.5),
        radius,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    let edge = Rect::from_min_size(
        card.rect.min + vec2(0.0, 4.0),
        vec2(3.0, (card.rect.height() - 8.0).max(0.0)),
    );
    painter.rect_filled(edge, CornerRadius::same(2), note);
    if let Some(a) = focused {
        painter.rect_stroke(
            card.rect.expand(2.0),
            radius,
            Stroke::new(5.0, with_alpha(pal.amber, 0.20 + 0.35 * a)),
            StrokeKind::Middle,
        );
        painter.rect_stroke(
            card.rect.expand(2.0),
            radius,
            Stroke::new(2.0, with_alpha(pal.amber, 0.60 + 0.40 * a)),
            StrokeKind::Middle,
        );
    }
    if erase_hover {
        painter.rect_stroke(
            card.rect.expand(3.0),
            radius,
            Stroke::new(5.0, with_alpha(pal.danger_page, 0.28)),
            StrokeKind::Middle,
        );
        painter.rect_stroke(
            card.rect.expand(2.0),
            radius,
            Stroke::new(2.0, pal.danger_page),
            StrokeKind::Middle,
        );
    }

    // Header: colour swatch + minimize / edit / delete buttons (expanded only).
    if card.expanded {
        let dot = pos2(
            card.rect.min.x + NOTE_PAD + 4.0,
            card.rect.min.y + NOTE_PAD + NOTE_HEADER_H * 0.5,
        );
        painter.circle_filled(dot, 4.0, note);
        painter.circle_stroke(dot, 4.0, Stroke::new(1.0, with_alpha(pal.pin_ink, 0.30)));
        for (action, rect) in card.buttons.iter().flatten() {
            let response = ui.interact(
                *rect,
                ui.make_persistent_id(("jpdf-note-btn", card.id.as_str(), *action)),
                Sense::hover(),
            );
            let hovered_btn = response.hovered();
            let (icon, tip, danger) = match action {
                NoteAction::Minimize => (Icon::Minus, "Minimize note", false),
                NoteAction::Edit => (Icon::PenLine, "Edit note", false),
                NoteAction::Delete => (Icon::Trash, "Delete note", true),
            };
            if hovered_btn {
                painter.rect_filled(*rect, CornerRadius::same(4), with_alpha(pal.pin_ink, 0.12));
            }
            let color = if hovered_btn && danger {
                pal.danger_page
            } else {
                pal.pin_ink
            };
            paint_icon(
                painter,
                Rect::from_center_size(rect.center(), Vec2::splat(13.0)),
                icon,
                color,
                1.6,
            );
            let _ = response.on_hover_text(tip);
        }
    }

    // Text (expanded notes clip and scroll inside the body).
    let y = card.body.min.y - if card.expanded { scroll } else { 0.0 };
    if card.expanded {
        let clipped = painter.with_clip_rect(card.body.intersect(painter.clip_rect()));
        clipped.galley(pos2(card.body.min.x, y), card.galley.clone(), pal.pin_ink);
    } else {
        painter.galley(pos2(card.body.min.x, y), card.galley.clone(), pal.pin_ink);
    }

    if card.expanded && card.max_scroll > 0.0 {
        let track = Rect::from_min_max(
            pos2(card.rect.max.x - 6.0, card.body.min.y),
            pos2(card.rect.max.x - 4.0, card.body.max.y),
        );
        painter.rect_filled(track, CornerRadius::same(1), with_alpha(pal.pin_ink, 0.12));
        let ratio = (card.body.height() / card.full_text_h.max(1.0)).clamp(0.0, 1.0);
        let thumb_h = (track.height() * ratio).clamp(18.0, track.height());
        let t = (scroll / card.max_scroll).clamp(0.0, 1.0);
        let thumb = Rect::from_min_size(
            pos2(track.min.x, track.min.y + (track.height() - thumb_h) * t),
            vec2(track.width(), thumb_h),
        );
        painter.rect_filled(thumb, CornerRadius::same(1), with_alpha(pal.pin_ink, 0.45));
    }
}

// -------------------------------------------------------------------------
// Hit testing
// -------------------------------------------------------------------------

/// Topmost highlight or marker stroke under `pos` on a page (notes are cards
/// and are hit-tested separately).
fn hit_page_mark(annotations: &[Annotation], geom: &PageGeom, pos: Pos2) -> Option<String> {
    let page = geom.page + 1;
    let on_page = || annotations.iter().rev().filter(move |a| a.page == page);

    // 1. Ink strokes within 8 px.
    for ann in on_page() {
        if let AnnotationKind::Ink { points } = &ann.kind
            && polyline_distance_natural(points, geom, pos) <= 8.0
        {
            return Some(ann.id.clone());
        }
    }
    // 2. Highlight rectangles.
    for ann in on_page() {
        if let AnnotationKind::Highlight { rects, .. } = &ann.kind
            && rects
                .iter()
                .any(|rect| norm_rect_to_screen(geom, *rect).expand(1.0).contains(pos))
        {
            return Some(ann.id.clone());
        }
    }
    None
}

fn point_segment_distance(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let len_sq = ab.length_sq();
    if len_sq <= f32::EPSILON {
        return (p - a).length();
    }
    let t = ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    (p - (a + ab * t)).length()
}

fn polyline_distance_natural(points: &[NormPoint], geom: &PageGeom, p: Pos2) -> f32 {
    match points.len() {
        0 => f32::INFINITY,
        1 => (p - natural_to_screen(geom, points[0])).length(),
        _ => {
            let mut prev = natural_to_screen(geom, points[0]);
            let mut best = f32::INFINITY;
            for point in &points[1..] {
                let cur = natural_to_screen(geom, *point);
                best = best.min(point_segment_distance(p, prev, cur));
                prev = cur;
            }
            best
        }
    }
}

#[cfg(test)]
fn polyline_distance(points: &[Pos2], p: Pos2) -> f32 {
    match points.len() {
        0 => f32::INFINITY,
        1 => (p - points[0]).length(),
        _ => points
            .windows(2)
            .map(|w| point_segment_distance(p, w[0], w[1]))
            .fold(f32::INFINITY, f32::min),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::MAX_CACHED_TEXT_PAGES;
    use crate::engine::RenderedPage;
    use crate::engine::text::TextPage;
    use crate::history::{History, HistoryEntry, UndoCategories};
    use crate::storage::BookRecord;

    fn geom(rot: Rotation) -> PageGeom {
        PageGeom {
            page: 0,
            rect: Rect::from_min_size(pos2(100.0, 50.0), vec2(400.0, 600.0)),
            natural: PageInfo {
                width: 612.0,
                height: 792.0,
            },
            rot,
        }
    }

    #[test]
    fn screen_natural_round_trip_all_rotations() {
        for deg in [0, 90, 180, 270] {
            let g = geom(Rotation::from_degrees(deg));
            let pos = pos2(173.5, 421.25);
            let natural = screen_to_natural_pt(&g, pos);
            let normalized = NormPoint {
                x: natural.x / g.natural.width,
                y: natural.y / g.natural.height,
            };
            let back = natural_to_screen(&g, normalized);
            assert!(
                (back.x - pos.x).abs() < 0.01 && (back.y - pos.y).abs() < 0.01,
                "deg {deg}: {back:?} vs {pos:?}"
            );
        }
    }

    #[test]
    fn texture_uvs_are_a_rotation_of_the_natural_page() {
        // For a 90 degree view the natural top-left corner must land on the
        // displayed top-right corner.
        let rotation = Rotation::from_degrees(90);
        let (u, v) = (1.0_f32, 0.0_f32); // displayed top-right
        let (nu, nv) = match rotation.degrees() {
            90 => (v, 1.0 - u),
            180 => (1.0 - u, 1.0 - v),
            270 => (1.0 - v, u),
            _ => (u, v),
        };
        assert_eq!((nu, nv), (0.0, 0.0));
    }

    #[test]
    fn point_segment_distance_basics() {
        let d = point_segment_distance(pos2(5.0, 3.0), pos2(0.0, 0.0), pos2(10.0, 0.0));
        assert!((d - 3.0).abs() < 1e-5);
        let d = point_segment_distance(pos2(-4.0, 0.0), pos2(0.0, 0.0), pos2(10.0, 0.0));
        assert!((d - 4.0).abs() < 1e-5);
        let d = point_segment_distance(pos2(0.0, 0.0), pos2(2.0, 2.0), pos2(2.0, 2.0));
        assert!((d - 8.0_f32.sqrt()).abs() < 1e-5);
    }

    #[test]
    fn polyline_hit_detection() {
        let pts = vec![pos2(0.0, 0.0), pos2(10.0, 0.0), pos2(10.0, 10.0)];
        assert!(polyline_distance(&pts, pos2(9.0, 7.0)) <= 1.01);
        // Closest point is on the vertical segment (distance 5), not the first segment (6).
        assert!((polyline_distance(&pts, pos2(5.0, 6.0)) - 5.0).abs() < 1e-4);
        assert_eq!(polyline_distance(&[], pos2(0.0, 0.0)), f32::INFINITY);
    }

    // ---------------------------------------------------------------------
    // Performance / cache regression guards (run optimized in `cargo test`)
    // ---------------------------------------------------------------------

    fn test_viewer(page_count: usize) -> Viewer {
        let book = BookRecord {
            id: 1,
            path: String::new(),
            title: "Perf".to_string(),
            page_count,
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
                page_count
            ],
            outline: Vec::new(),
            has_outline: false,
        };
        let doc = Rc::new(RefCell::new(Document::new(1, &book, info, Vec::new())));
        Viewer::new(
            doc,
            ViewerConfig {
                zoom: ZoomMode::Width,
                layout: LayoutMode::Scroll,
                rotation: Rotation::ZERO,
                scroll_direction: ScrollDirection::Vertical,
                initial_page: 1,
            },
        )
    }

    fn attach_history(doc: &Rc<RefCell<Document>>) -> Rc<RefCell<History>> {
        let history = Rc::new(RefCell::new(History::new(UndoCategories::default())));
        doc.borrow_mut()
            .attach_history(history.clone(), Rc::downgrade(doc));
        history
    }

    fn undo_marks(history: &Rc<RefCell<History>>) {
        let mut history = history.borrow_mut();
        let Some(HistoryEntry::Marks {
            doc, path, before, ..
        }) = history.pop_undo()
        else {
            return;
        };
        let Some(doc) = doc.upgrade() else {
            return;
        };
        let current = doc
            .borrow_mut()
            .replace_annotations_for_history(before.clone());
        history.push_redo(HistoryEntry::Marks {
            doc: Rc::downgrade(&doc),
            path,
            before,
            after: Some(current),
        });
    }

    fn redo_marks(history: &Rc<RefCell<History>>) {
        let mut history = history.borrow_mut();
        let Some(HistoryEntry::Marks {
            doc,
            path,
            after: Some(after),
            ..
        }) = history.pop_redo()
        else {
            return;
        };
        let Some(doc) = doc.upgrade() else {
            return;
        };
        let current = doc.borrow_mut().replace_annotations_for_history(after);
        history.push_undo_from_redo(HistoryEntry::Marks {
            doc: Rc::downgrade(&doc),
            path,
            before: current,
            after: None,
        });
    }

    #[test]
    fn undo_and_redo_cover_marks_and_bookmarks() {
        let mut viewer = test_viewer(4);
        let history = attach_history(&viewer.doc);
        assert!(!history.borrow().can_undo());
        assert!(!history.borrow().can_redo());

        viewer.bookmark_page(2, false, true);
        assert_eq!(viewer.bookmarks(), vec![2]);
        viewer.bookmark_page(4, false, true);
        assert_eq!(viewer.bookmarks(), vec![4]);

        undo_marks(&history);
        assert_eq!(viewer.bookmarks(), vec![2]);
        assert!(history.borrow().can_redo());
        redo_marks(&history);
        assert_eq!(viewer.bookmarks(), vec![4]);

        viewer.bookmark_page(4, false, true);
        assert!(viewer.bookmarks().is_empty());
        undo_marks(&history);
        assert_eq!(viewer.bookmarks(), vec![4]);

        viewer.bookmark_page(1, true, true);
        assert_eq!(viewer.bookmarks(), vec![1, 4]);

        // Notes and ink strokes go through the same history.
        let added = viewer.add_annotation(Annotation {
            id: "n1".into(),
            page: 1,
            color: MarkColor::Yellow,
            kind: AnnotationKind::Note {
                x: 0.2,
                y: 0.3,
                text: "Remember".into(),
            },
        });
        assert!(added);
        assert!(viewer.doc.borrow().annotations.iter().any(|a| a.id == "n1"));
        undo_marks(&history);
        assert!(!viewer.doc.borrow().annotations.iter().any(|a| a.id == "n1"));
        redo_marks(&history);
        assert!(viewer.doc.borrow().annotations.iter().any(|a| a.id == "n1"));
    }

    #[test]
    fn tabs_over_the_same_document_share_marks_undo_and_text() {
        let mut a = test_viewer(3);
        let history = attach_history(&a.doc);
        let doc = a.doc.clone();
        let b = Viewer::new(
            doc.clone(),
            ViewerConfig {
                zoom: ZoomMode::Height,
                layout: LayoutMode::Paged,
                rotation: Rotation::ZERO,
                scroll_direction: ScrollDirection::Vertical,
                initial_page: 2,
            },
        );
        assert!(Rc::ptr_eq(&a.doc, &b.doc));
        assert!(a.add_annotation(Annotation {
            id: "shared".into(),
            page: 1,
            color: MarkColor::Yellow,
            kind: AnnotationKind::Note {
                x: 0.2,
                y: 0.3,
                text: "Shared mark".into(),
            },
        }));
        assert!(
            b.doc
                .borrow()
                .annotations
                .iter()
                .any(|ann| ann.id == "shared")
        );
        // Undo from the other tab removes the mark in both views and can be
        // redone from the first.
        undo_marks(&history);
        assert!(
            !a.doc
                .borrow()
                .annotations
                .iter()
                .any(|ann| ann.id == "shared")
        );
        redo_marks(&history);
        assert!(
            b.doc
                .borrow()
                .annotations
                .iter()
                .any(|ann| ann.id == "shared")
        );
        // Text layers are cached once in the document and visible to both.
        doc.borrow_mut()
            .on_text_extracted(0, Ok(TextPage::default()));
        assert!(a.doc.borrow().text_page(0).is_some());
        assert!(b.doc.borrow().text_page(0).is_some());
    }

    #[test]
    fn sticky_note_drag_moves_to_another_page() {
        let viewer = test_viewer(3);
        viewer.doc.borrow_mut().annotations.push(Annotation {
            id: "n1".into(),
            page: 1,
            color: MarkColor::Yellow,
            kind: AnnotationKind::Note {
                x: 0.2,
                y: 0.3,
                text: "Move me".into(),
            },
        });
        let stage = Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 760.0));
        let layout = viewer.compute_layout(stage, Vec2::ZERO);
        let page2 = layout.geom(1).expect("page 2");
        let (old_page, new_page, nx, ny) = viewer
            .note_drag_target("n1", &layout, page2.rect.center(), Vec2::ZERO)
            .expect("a drop target on page 2");
        assert_eq!(old_page, 1);
        assert_eq!(new_page, 2);
        assert!((nx - 0.5).abs() < 0.01 && (ny - 0.5).abs() < 0.01);
    }

    #[test]
    fn sticky_notes_expand_on_hover_and_pin() {
        let ctx = egui::Context::default();
        let painter = ctx.layer_painter(egui::LayerId::new(
            Order::Background,
            Id::unique("jpdf-note-card-test"),
        ));
        let stage = Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 760.0));
        let pal = crate::theme::palette(false);
        let mut viewer = test_viewer(1);
        viewer.doc.borrow_mut().annotations.push(Annotation {
            id: "n1".into(),
            page: 1,
            color: MarkColor::Yellow,
            kind: AnnotationKind::Note {
                x: 0.1,
                y: 0.1,
                text: "A longer sticky note that wraps across several lines in the card.".into(),
            },
        });
        let layout = viewer.compute_layout(stage, Vec2::ZERO);
        let geom = layout.geom(0).expect("page 1");
        let origin = note_card_origin(geom, 0.1, 0.1, NOTE_COLLAPSED_W, 60.0);
        let cards = viewer.layout_note_cards(
            &painter,
            &layout,
            stage,
            &pal,
            Some(origin + vec2(20.0, 20.0)),
        );
        assert_eq!(cards.len(), 1);
        assert!(cards[0].expanded, "hover should expand the note");
        assert!((cards[0].rect.width() - NOTE_EXPANDED_W).abs() < 0.1);
        assert_eq!(cards[0].buttons.iter().flatten().count(), 3);

        let cards = viewer.layout_note_cards(&painter, &layout, stage, &pal, None);
        assert!(!cards[0].expanded, "unhovered unpinned note stays small");
        assert!((cards[0].rect.width() - NOTE_COLLAPSED_W).abs() < 0.1);

        viewer.note_pinned = Some("n1".into());
        let cards = viewer.layout_note_cards(&painter, &layout, stage, &pal, None);
        assert!(cards[0].expanded, "pinned note stays open");
    }

    #[test]
    fn horizontal_scroll_lays_pages_side_by_side_and_centers_vertically() {
        let mut viewer = test_viewer(5);
        viewer.zoom = ZoomMode::Height;
        viewer.scroll_direction = ScrollDirection::Horizontal;
        let stage = Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 760.0));
        let layout = viewer.compute_layout(stage, Vec2::ZERO);
        assert_eq!(layout.pages.len(), 5);
        assert!(
            layout
                .pages
                .windows(2)
                .all(|pair| { (pair[1].rect.min.x - pair[0].rect.max.x - PAGE_GAP).abs() < 0.01 })
        );
        assert!(
            layout
                .pages
                .iter()
                .all(|geom| (geom.rect.center().y - stage.center().y).abs() < 0.01)
        );
        assert!(layout.max_scroll.x > 0.0);
        assert_eq!(layout.max_scroll.y, 0.0);

        let visible_start: Vec<usize> = layout
            .visible(stage, OVERSCAN_FRACTION)
            .map(|geom| geom.page)
            .collect();
        assert!(visible_start.contains(&0));
        assert!(!visible_start.contains(&4));

        let end = viewer.compute_layout(stage, vec2(layout.max_scroll.x, 0.0));
        let visible_end: Vec<usize> = end
            .visible(stage, OVERSCAN_FRACTION)
            .map(|geom| geom.page)
            .collect();
        assert!(visible_end.contains(&4));
        assert!(!visible_end.contains(&0));
    }

    #[test]
    fn transient_navigation_leaves_workspace_page_and_progress_untouched() {
        let mut viewer = test_viewer(5);
        assert_eq!(viewer.workspace_page, 1);
        viewer.go_to_page(4);
        assert_eq!(viewer.page, 4);
        assert_eq!(viewer.workspace_page, 4);
        assert!(viewer.take_progress_dirty());
        viewer.go_to_page_transient(2);
        assert_eq!(viewer.page, 2);
        assert_eq!(viewer.workspace_page, 4);
        assert!(!viewer.take_progress_dirty());
        viewer.go_to_page(3);
        assert_eq!(viewer.workspace_page, 3);
        assert!(viewer.take_progress_dirty());
    }

    #[test]
    fn presentation_navigation_lands_on_page_without_focus_reveal_offset() {
        let mut viewer = test_viewer(5);
        viewer.zoom = ZoomMode::Height;
        viewer.go_to_presentation_target(3, Some(crate::model::NormRect::new(0.2, 0.2, 0.4, 0.2)));
        assert_eq!(viewer.page, 3);
        assert_eq!(viewer.workspace_page, 3);
        assert_eq!(viewer.pending_jump, None);
        assert!(viewer.pending_reveal.is_none());
        assert_eq!(
            viewer.pending_presentation_fit,
            Some((3, Some(crate::model::NormRect::new(0.2, 0.2, 0.4, 0.2))))
        );
        assert!(viewer.take_view_dirty());
    }

    #[test]
    fn presentation_fit_zooms_to_the_region_and_centers_it() {
        let mut viewer = test_viewer(5);
        let stage = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 800.0));
        let region = crate::model::NormRect::new(0.2, 0.1, 0.5, 0.2);
        viewer.apply_presentation_fit(stage, 3, Some(region));
        let ZoomMode::Custom(scale) = viewer.zoom else {
            panic!("presentation fit should set a custom zoom");
        };
        // 5% padded region is 0.525 x 0.21 of the 612x792 page; width limits.
        let expected_scale: f32 = (946.0_f32 / (0.525 * 612.0)).min(760.0 / (0.21 * 792.0));
        assert!(
            (scale - expected_scale).abs() < 0.02,
            "{scale} vs {expected_scale}"
        );
        let layout = viewer.compute_layout(stage, viewer.scroll);
        let geom = layout.geom(2).expect("page 3 geometry");
        let target = pos2(
            geom.rect.min.x + (region.x + region.w * 0.5) * geom.rect.width(),
            geom.rect.min.y + (region.y + region.h * 0.5) * geom.rect.height(),
        );
        let delta = target - stage.center();
        assert!(delta.length() < 3.0, "target not centered: {delta:?}");
    }

    #[test]
    fn presentation_fit_uses_the_whole_page_for_a_page_spanning_region() {
        let mut viewer = test_viewer(5);
        let stage = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 800.0));
        viewer.apply_presentation_fit(
            stage,
            3,
            Some(crate::model::NormRect::new(0.02, 0.02, 0.94, 0.94)),
        );
        let ZoomMode::Custom(scale) = viewer.zoom else {
            panic!("presentation fit should set a custom zoom");
        };
        let whole_page: f32 = (946.0_f32 / 612.0).min(760.0 / 792.0);
        assert!(
            (scale - whole_page).abs() < 0.02,
            "{scale} vs whole page {whole_page}"
        );
    }

    #[test]
    fn first_find_lookup_has_highlight_geometry_for_reveal_and_paint() {
        let bytes = concat!(
            "%PDF-1.4\n",
            "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
            "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
            "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] ",
            "/Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>\nendobj\n",
            "4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n",
            "5 0 obj\n<< /Length 40 >>\nstream\nBT /F1 18 Tf 20 350 Td (Hello PDF) Tj ET\n",
            "endstream\nendobj\nxref\n0 6\n0000000000 65535 f \n0000000009 00000 n \n",
            "0000000058 00000 n \n0000000115 00000 n \n0000000241 00000 n \n",
            "0000000311 00000 n \ntrailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n401\n%%EOF\n",
        );
        let pdf = hayro::hayro_syntax::Pdf::new(Arc::new(bytes.as_bytes().to_vec())).unwrap();
        let text = crate::engine::text::extract_text(&pdf, 0).unwrap();
        let mut viewer = test_viewer(1);
        viewer.set_find("hello", Some((0, 0)));
        for _ in 0..2 {
            let matches = cached_find_matches(&mut viewer.find_cache, 0, &viewer.find_query, &text);
            assert_eq!(matches.len(), 1);
            assert!(!matches[0].is_empty());
        }
        viewer.set_find("missing", None);
        assert!(
            cached_find_matches(&mut viewer.find_cache, 0, &viewer.find_query, &text).is_empty()
        );
    }

    #[test]
    fn reveal_find_match_jumps_to_the_page_and_queues_reveal() {
        let mut viewer = test_viewer(5);
        viewer.reveal_find_match(2, 1);
        assert_eq!(viewer.page, 3);
        assert_eq!(viewer.workspace_page, 3);
        assert_eq!(viewer.pending_jump, Some(3));
        assert_eq!(viewer.find_reveal, Some((2, 1)));
        viewer.set_find("needle", Some((2, 1)));
        assert_eq!(viewer.find_query, "needle");
        assert_eq!(viewer.find_current, Some((2, 1)));
        viewer.set_find("other", Some((2, 0)));
        assert!(viewer.find_reveal.is_none());
        assert!(viewer.find_cache.is_empty());
        viewer.clear_find();
        assert!(viewer.find_query.is_empty());
        assert!(viewer.find_current.is_none());
    }

    #[test]
    fn changing_scroll_direction_keeps_the_current_page_and_marks_view_dirty() {
        let mut viewer = test_viewer(5);
        viewer.go_to_page(4);
        assert_eq!(viewer.pending_jump, Some(4));
        let _ = viewer.take_view_dirty();
        viewer.set_scroll_direction(ScrollDirection::Horizontal);
        assert_eq!(viewer.scroll_direction, ScrollDirection::Horizontal);
        assert_eq!(viewer.pending_jump, Some(4));
        assert_eq!(viewer.scroll, Vec2::ZERO);
        assert!(viewer.take_view_dirty());
        viewer.set_scroll_direction(ScrollDirection::Horizontal);
        assert!(!viewer.take_view_dirty());
    }

    #[test]
    fn outline_destinations_queue_page_and_optional_position_jumps() {
        let mut viewer = test_viewer(5);
        viewer.go_to_destination(3, Some(0.25));
        assert_eq!(viewer.page, 3);
        assert_eq!(viewer.workspace_page, 3);
        assert_eq!(viewer.pending_jump, None);
        assert_eq!(viewer.pending_outline_jump, Some((2, 0.25)));
        assert!(viewer.progress_dirty);

        // A page-top destination uses the regular page jump and clears any
        // pending outline position.
        viewer.go_to_destination(2, None);
        assert_eq!(viewer.page, 2);
        assert_eq!(viewer.pending_jump, Some(2));
        assert_eq!(viewer.pending_outline_jump, None);

        // Paged layout starts from the page top and still queues the position.
        viewer.set_layout(LayoutMode::Paged);
        viewer.go_to_destination(4, Some(0.6));
        assert_eq!(viewer.page, 4);
        assert_eq!(viewer.scroll, Vec2::ZERO);
        assert_eq!(viewer.pending_jump, None);
        assert_eq!(viewer.pending_outline_jump, Some((3, 0.6)));

        // A regular page jump cancels a pending outline position.
        viewer.go_to_page(1);
        assert_eq!(viewer.pending_outline_jump, None);

        // A chapter jump supersedes a queued mark reveal on the same page.
        viewer.pending_reveal = Some((0, 0.5, 0.5));
        viewer.go_to_destination(1, Some(0.2));
        assert_eq!(viewer.pending_reveal, None);
    }

    #[test]
    fn duplicating_a_view_shares_the_document_and_copies_view_state() {
        let mut viewer = test_viewer(5);
        viewer.go_to_destination(3, Some(0.4));
        viewer.scroll = vec2(12.0, 34.0);
        viewer.zoom = ZoomMode::Custom(1.5);
        viewer.last_scale = 1.5;
        viewer.set_tool(Tool::Note);
        viewer.note_color = MarkColor::Blue;
        let copy = viewer.duplicate();
        assert!(Rc::ptr_eq(&viewer.doc, &copy.doc));
        assert_eq!(copy.page, 3);
        assert_eq!(copy.workspace_page, 3);
        assert_eq!(copy.zoom, ZoomMode::Custom(1.5));
        assert_eq!(copy.last_scale, 1.5);
        assert_eq!(copy.scroll, vec2(12.0, 34.0));
        assert_eq!(copy.pending_outline_jump, Some((2, 0.4)));
        assert_eq!(copy.tool, Tool::Note);
        assert_eq!(copy.note_color, MarkColor::Blue);
        // The copy has its own camera state and leaves the source untouched.
        let mut moved = copy;
        moved.scroll = vec2(500.0, 0.0);
        assert_eq!(viewer.scroll, vec2(12.0, 34.0));
    }

    #[test]
    fn duplicating_a_transient_view_keeps_the_saved_workspace_page() {
        let mut viewer = test_viewer(5);
        viewer.go_to_page(4);
        viewer.go_to_page_transient(2);
        assert_eq!(viewer.page, 2);
        assert_eq!(viewer.workspace_page, 4);
        let copy = viewer.duplicate();
        assert_eq!(copy.page, 2);
        assert_eq!(copy.workspace_page, 4);
        assert!(copy.transient_navigation);
    }

    #[test]
    fn outline_position_tracks_vertical_scroll_and_page_gaps() {
        let mut viewer = test_viewer(5);
        let stage = Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 760.0));
        let layout = viewer.compute_layout(stage, Vec2::ZERO);
        let page0_bottom = layout.geom(0).expect("page 1").rect.max.y;
        let page1_top = layout.geom(1).expect("page 2").rect.min.y;
        assert!(page1_top > page0_bottom);
        viewer.last_stage = stage;

        // Viewport top inside page 2 reports page 2 and the natural y offset.
        let scroll = page1_top;
        viewer.scroll = vec2(0.0, scroll);
        viewer.last_layout = Some(viewer.compute_layout(stage, viewer.scroll));
        let (page, y) = viewer.outline_position();
        assert_eq!(page, 2);
        assert!(y < 0.05, "expected near page top, got {y}");

        // Viewport top in the gap after page 1 stays on page 1's last entry.
        let scroll = (page0_bottom + (page1_top - page0_bottom) * 0.5 - 4.0).max(0.0);
        viewer.scroll = vec2(0.0, scroll);
        viewer.last_layout = Some(viewer.compute_layout(stage, viewer.scroll));
        let layout = viewer.last_layout.as_ref().expect("layout");
        let probe_y = stage.min.y + 4.0;
        assert!(
            layout
                .geom(0)
                .is_some_and(|g| g.rect.max.y < probe_y && probe_y < g.rect.max.y + 12.0)
        );
        assert_eq!(viewer.outline_position(), (1, 1.0));
    }

    #[test]
    fn wheel_and_pan_mapping_is_direction_aware() {
        let plain = egui::Modifiers::default();
        assert_eq!(
            wheel_page_notches(egui::MouseWheelUnit::Line, vec2(0.0, -1.0), plain),
            1.0
        );
        assert_eq!(
            wheel_page_notches(egui::MouseWheelUnit::Line, vec2(0.0, 1.0), plain),
            -1.0
        );
        assert_eq!(
            wheel_page_notches(egui::MouseWheelUnit::Line, vec2(-1.0, 0.0), plain),
            1.0
        );
        assert_eq!(
            wheel_page_notches(
                egui::MouseWheelUnit::Line,
                vec2(0.0, -1.0),
                egui::Modifiers::SHIFT
            ),
            1.0
        );
        assert_eq!(
            wheel_page_notches(
                egui::MouseWheelUnit::Line,
                vec2(0.0, -1.0),
                egui::Modifiers::COMMAND
            ),
            0.0
        );
        let half = wheel_page_notches(
            egui::MouseWheelUnit::Point,
            vec2(0.0, -WHEEL_PAGE_POINTS / 2.0),
            plain,
        );
        assert!((half - 0.5).abs() < 1e-4);
        let mut accum = 0.0;
        assert_eq!(accumulate_page_wheel(&mut accum, half), 0);
        assert_eq!(accumulate_page_wheel(&mut accum, half), 1);
        assert!(accum.abs() < 1e-4);
        assert_eq!(accumulate_page_wheel(&mut accum, -1.0), -1);

        assert_eq!(
            scroll_axis_delta(
                LayoutMode::Scroll,
                ScrollDirection::Horizontal,
                vec2(4.0, -9.0)
            ),
            vec2(-5.0, 0.0)
        );
        assert_eq!(
            scroll_axis_delta(
                LayoutMode::Scroll,
                ScrollDirection::Vertical,
                vec2(4.0, -9.0)
            ),
            vec2(4.0, -9.0)
        );
        assert_eq!(
            scroll_axis_delta(
                LayoutMode::Paged,
                ScrollDirection::Horizontal,
                vec2(4.0, -9.0)
            ),
            Vec2::ZERO
        );

        assert!(pan_scroll(Vec2::ZERO, pos2(10.0, 10.0), pos2(12.0, 12.0), false).is_none());
        assert_eq!(
            pan_scroll(vec2(0.0, 50.0), pos2(10.0, 10.0), pos2(10.0, 0.0), false),
            Some(vec2(0.0, 60.0))
        );
        assert_eq!(
            pan_scroll(vec2(50.0, 0.0), pos2(10.0, 10.0), pos2(20.0, 10.0), false),
            Some(vec2(40.0, 0.0))
        );
    }

    #[test]
    fn layout_of_a_large_book_stays_fast() {
        const PAGES: usize = 2000;
        const ITERATIONS: usize = 200;
        // The viewer re-lays out visible pages on every frame; 2000 pages must
        // stay well below a millisecond so scrolling never becomes layout-bound.
        const MAX_MS_PER_LAYOUT: f64 = 1.5;

        let viewer = test_viewer(PAGES);
        let stage = Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 760.0));

        let layout = viewer.compute_layout(stage, Vec2::ZERO);
        assert_eq!(layout.pages.len(), PAGES);
        // Pages are stacked in reading order without overlaps.
        assert!(
            layout
                .pages
                .windows(2)
                .all(|pair| pair[1].rect.min.y > pair[0].rect.max.y - 0.01)
        );
        // Fit width scales the widest page to the stage width (minus gutter & padding).
        let expected_scale = (1200.0 - SCROLLBAR_GUTTER - 2.0 * PAGE_PAD) / 612.0;
        assert!(
            (layout.scale - expected_scale).abs() < 0.01,
            "scale {} vs {expected_scale}",
            layout.scale
        );

        let started = Instant::now();
        let mut scroll = 0.0_f32;
        for _ in 0..ITERATIONS {
            scroll = (scroll + 37.0) % 200_000.0;
            let layout = viewer.compute_layout(stage, vec2(0.0, scroll));
            std::hint::black_box(&layout);
        }
        let per_layout_ms = started.elapsed().as_secs_f64() * 1000.0 / ITERATIONS as f64;
        assert!(
            per_layout_ms <= MAX_MS_PER_LAYOUT,
            "laying out {PAGES} pages took {per_layout_ms:.3} ms per frame (budget {MAX_MS_PER_LAYOUT} ms) — layout regression?"
        );
    }

    #[test]
    fn render_plan_never_thrashes_oversized_pages() {
        let bytes = 40 * 1024 * 1024;
        let first = RenderKey {
            page: 0,
            px_w: 3162,
            px_h: 3162,
        };
        let second = RenderKey {
            page: 1,
            px_w: 3162,
            px_h: 3162,
        };
        let candidates = vec![(second, 1.0, 20, bytes), (first, 1.0, 10, bytes)];
        let chosen = plan_page_renders(&candidates, 64 * 1024 * 1024);
        assert_eq!(chosen.len(), 1);
        assert!(chosen.contains(&first));
        // Moving focus swaps the chosen page instead of asking for both forever.
        let candidates = vec![(first, 1.0, 20, bytes), (second, 1.0, 10, bytes)];
        let chosen = plan_page_renders(&candidates, 64 * 1024 * 1024);
        assert_eq!(chosen, HashSet::from([second]));
        // Normal pages share the budget.
        let small = 4 * 1024 * 1024;
        let keys: Vec<_> = (0..6)
            .map(|page| {
                (
                    RenderKey {
                        page,
                        px_w: 1024,
                        px_h: 1024,
                    },
                    1.0,
                    page as i64,
                    small,
                )
            })
            .collect();
        assert_eq!(plan_page_renders(&keys, 16 * 1024 * 1024).len(), 4);
    }

    #[test]
    fn render_plan_keeps_every_visible_page_inside_shared_budget() {
        let viewer = test_viewer(3);
        let mut doc = viewer.doc.borrow_mut();
        let budget = 16 * 1024 * 1024;
        doc.set_cache_budget(budget);
        doc.render_candidates.clear();
        for (page, (px_w, px_h)) in [(0, (2000, 2500)), (1, (2000, 2500)), (2, (2000, 2500))] {
            // The raw key is too large for the budget; the planner reduces
            // each visible page so all three fit together.
            let key = RenderKey { page, px_w, px_h };
            doc.render_candidates.insert(
                key,
                RenderCandidate {
                    scale: 2.0,
                    priority: page as i64,
                    on_screen: true,
                    target: None,
                },
            );
        }
        plan_document_renders(&mut doc);
        assert_eq!(doc.desired_render.len(), 3);
        let mut total = 0u64;
        for candidate in doc.render_candidates.values() {
            let (target, _) = candidate.target.expect("visible target planned");
            assert!(render_bytes(target) <= (budget / 3) as u64);
            assert!(doc.desired_render.contains(&target));
            total += render_bytes(target);
        }
        assert!(total <= budget as u64);
        assert_eq!(doc.desired_render.len(), 3);
    }

    #[test]
    fn texture_cache_stays_within_budget_and_keeps_recent_pages() {
        let ctx = egui::Context::default();
        let viewer = test_viewer(16);
        let doc_rc = viewer.doc.clone();
        let mut doc = doc_rc.borrow_mut();
        // The cache enforces a 16 MB floor (the UI slider minimum is 64 MB), so
        // use 4 MB textures (1024x1024 RGBA): exactly four fit into the budget.
        let budget = 16 * 1024 * 1024;
        let texture = || RenderedPage {
            width: 1024,
            height: 1024,
            rgba: vec![255_u8; 1024 * 1024 * 4],
            millis: 1.0,
        };
        for page in 0..8 {
            let key = RenderKey {
                page,
                px_w: 1024,
                px_h: 1024,
            };
            doc.on_page_rendered(&ctx, key, Ok(texture()), budget);
            assert!(
                doc.texture_bytes() <= budget,
                "cache exceeded its budget after page {page}: {} > {budget}",
                doc.texture_bytes()
            );
        }
        assert_eq!(doc.texture_count(), 4);
        let newest = RenderKey {
            page: 7,
            px_w: 1024,
            px_h: 1024,
        };
        let evicted = RenderKey {
            page: 0,
            px_w: 1024,
            px_h: 1024,
        };
        assert!(
            doc.has_texture(&newest),
            "newest page must survive eviction"
        );
        assert!(
            !doc.has_texture(&evicted),
            "oldest page should have been evicted"
        );

        // Failed pages are remembered separately and never consume cache budget.
        let failed = RenderKey {
            page: 9,
            px_w: 900,
            px_h: 900,
        };
        let bytes_before = doc.texture_bytes();
        doc.on_page_rendered(&ctx, failed, Err("boom".into()), budget);
        assert_eq!(doc.texture_bytes(), bytes_before);
        assert!(doc.has_failed_page(&failed));

        // Preview lookup picks the cached bitmap with the nearest pixel area.
        for px in [256_u32, 1024] {
            doc.on_page_rendered(
                &ctx,
                RenderKey {
                    page: 10,
                    px_w: px,
                    px_h: px,
                },
                Ok(RenderedPage {
                    width: px,
                    height: px,
                    rgba: vec![255; (px * px * 4) as usize],
                    millis: 0.5,
                }),
                budget,
            );
        }
        assert_eq!(
            doc.nearest_cached_key(10, 1024 * 1024),
            Some(RenderKey {
                page: 10,
                px_w: 1024,
                px_h: 1024,
            })
        );
        assert_eq!(
            doc.nearest_cached_key(10, 256 * 256 + 10),
            Some(RenderKey {
                page: 10,
                px_w: 256,
                px_h: 256,
            })
        );
        assert!(doc.best_preview(11, 512 * 512).is_none());
    }

    #[test]
    fn text_layer_cache_is_bounded() {
        let viewer = test_viewer(300);
        let mut doc = viewer.doc.borrow_mut();
        for page in 0..200 {
            doc.on_text_extracted(page, Ok(TextPage::default()));
        }
        assert_eq!(doc.text_count(), MAX_CACHED_TEXT_PAGES);
        // The newest pages stay cached; the oldest were evicted.
        assert!(doc.has_text_page(200 - 1));
        assert!(doc.has_text_page(200 - MAX_CACHED_TEXT_PAGES));
        assert!(!doc.has_text_page(0));
        assert!(!doc.has_text_page(200 - MAX_CACHED_TEXT_PAGES - 1));

        // Extraction failures don't take up a cache slot and are remembered.
        let before = doc.text_count();
        doc.on_text_extracted(250, Err("no text".into()));
        assert_eq!(doc.text_count(), before);
        assert!(doc.text_failed(250));
    }
}
