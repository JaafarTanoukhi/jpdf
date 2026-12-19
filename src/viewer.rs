//! The document viewer: page layout, scrolling, zooming, page bitmaps, the
//! selectable text layer and the markup tools (highlight, note, pen, eraser).
//!
//! Pages are painted by hand inside one egui stage so the hot path stays
//! predictable: only pages near the viewport are considered, bitmaps are
//! requested from the background workers by exact pixel size, and the previous
//! bitmap (or nearest cached one) is stretched as a preview while zooming.

use crate::engine::text::{PageRect, TextPage, TextSelection};
use crate::engine::{DocumentInfo, PageInfo, RenderKey, RenderedPage, render_target};
use crate::icons::{Icon, paint_icon};
use crate::model::{
    Annotation, AnnotationKind, LayoutMode, MarkColor, NormPoint, NormRect, Rotation, ZoomMode,
    clamp_scale, clamp_to_page, new_mark_id, rotate_point, rotate_rect, unrotate_point,
};
use crate::storage::{BookRecord, clamp_point, limits, round_norm};
use crate::theme::{Palette, fonts, popover_shadow, with_alpha};
use crate::widgets::{ButtonKind, button, icon_button, popover_frame, swatch_dot};
use eframe::egui::text::LayoutJob;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontId, Galley, Id, Key, Layout, Margin, Order,
    Pos2, Rect, Sense, Shape, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2, pos2,
    vec2,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const PAGE_GAP: f32 = 12.0;
pub const PAGE_PAD: f32 = 20.0;
pub const SCROLLBAR_GUTTER: f32 = 14.0;
const OVERSCAN_FRACTION: f32 = 0.75;
const ZOOM_DEBOUNCE: Duration = Duration::from_millis(140);
const FOCUS_DURATION: f32 = 2.4;
const TEXT_HIT_RADIUS_PT: f32 = 14.0;
/// Upper bound for cached text layers so long sessions stay bounded.
const MAX_CACHED_TEXT_PAGES: usize = 64;
const MAX_UNDO_STEPS: usize = 100;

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
}

impl Tool {
    pub fn label(self) -> &'static str {
        match self {
            Tool::Select => "Select",
            Tool::Note => "Note",
            Tool::Marker => "Marker",
        }
    }

    pub fn tooltip(self) -> &'static str {
        match self {
            Tool::Select => "Select text (V) · Ctrl+C copies",
            Tool::Note => "Add a sticky note (N)",
            Tool::Marker => "Marker (P)",
        }
    }

    /// Keyboard shortcut letter shown in tooltips and handled by the app.
    pub fn key(self) -> Key {
        match self {
            Tool::Select => Key::V,
            Tool::Note => Key::N,
            Tool::Marker => Key::P,
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Tool::Select => Icon::Select,
            Tool::Note => Icon::StickyNote,
            Tool::Marker => Icon::PenLine,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum SaveStatus {
    Idle,
    Saving,
    Saved,
    Error(String),
}

/// Work the viewer wants the engine to do (drained by the app after painting).
pub enum EngineRequest {
    Render { key: RenderKey, scale: f32, priority: i64 },
    Text { page: usize, priority: i64 },
}

/// Parameters for opening a document in a new viewer session.
pub struct ViewerConfig {
    pub book: BookRecord,
    pub info: DocumentInfo,
    pub annotations: Vec<Annotation>,
    pub zoom: ZoomMode,
    pub layout: LayoutMode,
    pub rotation: Rotation,
    pub initial_page: usize,
}

#[derive(Clone, Copy, Debug)]
enum Anchor {
    Proportional { rx: f32, ry: f32 },
    Page { page: usize, nx: f32, ny: f32, local: Vec2 },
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

impl PageLayout {
    fn geom(&self, page: usize) -> Option<&PageGeom> {
        self.pages.iter().find(|g| g.page == page)
    }

    fn visible<'a>(&'a self, stage: Rect, overscan: f32) -> impl Iterator<Item = &'a PageGeom> + 'a {
        self.pages.iter().filter(move |g| {
            g.rect.max.y >= stage.min.y - overscan && g.rect.min.y <= stage.max.y + overscan
        })
    }
}

struct CachedTexture {
    handle: TextureHandle,
    bytes: usize,
    last_used: u64,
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

struct NoteDrag {
    id: String,
    press: Pos2,
    grab: Vec2,
    moved: bool,
    history_recorded: bool,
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
    pub book_id: i64,
    pub generation: u64,
    pub path: String,
    pub title: String,
    info: DocumentInfo,
    page_count: usize,

    // View state (restored / persisted through the library record).
    /// Current page, 1-based.
    pub page: usize,
    pub layout: LayoutMode,
    pub zoom: ZoomMode,
    pub rotation: Rotation,
    scroll: Vec2,
    pending_anchor: Option<Anchor>,
    pending_jump: Option<usize>,
    pending_reveal: Option<(usize, f32)>,
    zoom_settling_until: Option<Instant>,
    last_stage: Rect,
    last_layout: Option<PageLayout>,
    pub last_scale: f32,
    /// Render time of the most recent finished page bitmap (for diagnostics).
    pub last_render_ms: Option<f32>,

    // Marks and tools.
    pub annotations: Vec<Annotation>,
    pub tool: Tool,
    pub note_color: MarkColor,
    pub pen_color: MarkColor,
    pub save_state: SaveStatus,
    save_saved_at: Option<Instant>,
    pub notice: Option<(String, Instant)>,
    focus: Option<FocusState>,

    // In-progress interactions.
    selection: Option<SelectionState>,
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

    // Mark undo/redo (whole-annotation snapshots).
    undo_stack: Vec<Vec<Annotation>>,
    redo_stack: Vec<Vec<Annotation>>,
    erase_history_pending: Option<Vec<Annotation>>,

    // Caches and engine I/O.
    textures: HashMap<RenderKey, CachedTexture>,
    texture_clock: u64,
    texture_bytes: usize,
    failed_pages: HashMap<RenderKey, String>,
    text_pages: HashMap<usize, Arc<TextPage>>,
    /// Insertion order of 	ext_pages for evicting the oldest layers.
    text_order: VecDeque<usize>,
    text_requested: HashSet<usize>,
    text_failed: HashSet<usize>,
    requests: Vec<EngineRequest>,

    // Persistence signals for the app.
    dirty_pages: Vec<usize>,
    pub progress_dirty: bool,
    pub view_dirty: bool,

    /// Pages/text extraction the current frame still wants; older queued work
    /// is dropped so rapid page skipping can't build a render backlog.
    desired_pages: HashSet<RenderKey>,
    desired_text_pages: HashSet<usize>,
}

impl Viewer {
    pub fn new(generation: u64, config: ViewerConfig) -> Self {
        let ViewerConfig {
            book,
            info,
            annotations,
            zoom,
            layout,
            rotation,
            initial_page,
        } = config;
        let page_count = info.page_count();
        let page = initial_page.clamp(1, page_count.max(1));
        let scroll_layout = layout == LayoutMode::Scroll;
        Viewer {
            book_id: book.id,
            generation,
            path: book.path,
            title: book.title,
            info,
            page_count,
            page,
            layout,
            zoom,
            rotation,
            scroll: Vec2::ZERO,
            pending_anchor: None,
            pending_jump: if scroll_layout && page > 1 { Some(page) } else { None },
            pending_reveal: None,
            zoom_settling_until: None,
            last_stage: Rect::NOTHING,
            last_layout: None,
            last_scale: 1.0,
            last_render_ms: None,
            annotations,
            tool: Tool::Select,
            note_color: MarkColor::Yellow,
            pen_color: MarkColor::Red,
            save_state: SaveStatus::Idle,
            save_saved_at: None,
            notice: None,
            focus: None,
            selection: None,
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
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            erase_history_pending: None,
            textures: HashMap::new(),
            texture_clock: 0,
            texture_bytes: 0,
            failed_pages: HashMap::new(),
            text_pages: HashMap::new(),
            text_order: VecDeque::new(),
            text_requested: HashSet::new(),
            text_failed: HashSet::new(),
            requests: Vec::new(),
            dirty_pages: Vec::new(),
            progress_dirty: false,
            // Persist the applied initial view (matters when the user's default
            // zoom/layout differ from the schema defaults).
            view_dirty: true,
            desired_pages: HashSet::new(),
            desired_text_pages: HashSet::new(),
        }
    }

    pub fn page_count(&self) -> usize {
        self.page_count
    }

    pub fn viewport_height(&self) -> f32 {
        self.last_stage.height()
    }

    pub fn focused_id(&self) -> Option<&str> {
        self.focus.as_ref().map(|f| f.id.as_str())
    }

    /// Scroll the document by `dy` screen pixels (wheel-like), clamped to the
    /// current layout. Used by PageUp / PageDown / arrow shortcuts.
    pub fn scroll_by(&mut self, dy: f32) {
        if let Some(layout) = &self.last_layout {
            self.scroll.y = (self.scroll.y + dy).clamp(0.0, layout.max_scroll.y);
        }
    }

    // ---------------------------------------------------------------------
    // App-facing state
    // ---------------------------------------------------------------------

    pub fn take_requests(&mut self) -> Vec<EngineRequest> {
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
        for page in pages {
            self.text_requested.remove(page);
        }
    }

    pub fn take_dirty_pages(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.dirty_pages)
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

    // ---------------------------------------------------------------------
    // Undo / redo (marks only)
    // ---------------------------------------------------------------------

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    fn push_undo(&mut self, previous: Vec<Annotation>) {
        self.undo_stack.push(previous);
        if self.undo_stack.len() > MAX_UNDO_STEPS {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    fn record_history(&mut self) {
        let snapshot = self.annotations.clone();
        self.push_undo(snapshot);
    }

    fn after_history_change(&mut self, other: &[Annotation]) {
        let mut pages: HashSet<usize> = self.annotations.iter().map(|a| a.page).collect();
        pages.extend(other.iter().map(|a| a.page));
        for page in pages {
            self.mark_page_dirty(page);
        }
        let ids: HashSet<String> = self.annotations.iter().map(|a| a.id.clone()).collect();
        if self.selected_mark.as_ref().is_some_and(|id| !ids.contains(id)) {
            self.selected_mark = None;
        }
        if self.selected_mark.is_none() {
            self.mark_edit_mode = false;
            self.mark_bar_rect = None;
        }
        if self.note_pinned.as_ref().is_some_and(|id| !ids.contains(id)) {
            self.note_pinned = None;
        }
        if self
            .note_hover_suppressed
            .as_ref()
            .is_some_and(|id| !ids.contains(id))
        {
            self.note_hover_suppressed = None;
        }
        if self.note_drag.as_ref().is_some_and(|d| !ids.contains(&d.id)) {
            self.note_drag = None;
        }
        if self
            .note_draft
            .as_ref()
            .and_then(|d| d.id.as_ref())
            .is_some_and(|id| !ids.contains(id))
        {
            self.note_draft = None;
            self.popover_rect = None;
        }
        if self.focus.as_ref().is_some_and(|f| !ids.contains(&f.id)) {
            self.focus = None;
        }
        self.note_scroll.retain(|id, _| ids.contains(id));
        self.erase_history_pending = None;
    }

    pub fn undo(&mut self) {
        let Some(previous) = self.undo_stack.pop() else {
            return;
        };
        let current = std::mem::replace(&mut self.annotations, previous);
        self.after_history_change(&current);
        self.redo_stack.push(current);
    }

    pub fn redo(&mut self) {
        let Some(next) = self.redo_stack.pop() else {
            return;
        };
        let current = std::mem::replace(&mut self.annotations, next);
        self.after_history_change(&current);
        self.undo_stack.push(current);
        if self.undo_stack.len() > MAX_UNDO_STEPS {
            self.undo_stack.remove(0);
        }
    }

    // ---------------------------------------------------------------------
    // Bookmarks
    // ---------------------------------------------------------------------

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

    /// Click behaviour: toggle a bookmark on `page`. Drag-drop behaviour
    /// (`toggle == false`) only adds/moves a bookmark. With multiple bookmarks
    /// disabled, only one bookmark is kept per book.
    pub fn bookmark_page(&mut self, page: usize, multiple: bool, toggle: bool) {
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
            return;
        }
        let count_on_page = self.annotations.iter().filter(|a| a.page == page).count();
        if count_on_page >= limits::MAX_ANNOTATIONS_PER_PAGE {
            self.set_notice("This page has too many marks to save. Remove a few and try again.");
            return;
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
        self.save_state = SaveStatus::Saved;
        self.save_saved_at = Some(Instant::now());
    }

    pub fn set_save_error(&mut self, message: impl Into<String>) {
        self.save_state = SaveStatus::Error(message.into());
    }

    pub fn annotations_on_page(&self, page: usize) -> impl Iterator<Item = &Annotation> {
        self.annotations.iter().filter(move |a| a.page == page)
    }

    /// Marks sorted the way the sidebar lists them (page, then vertical position).
    pub fn sorted_annotations(&self) -> Vec<&Annotation> {
        let mut list: Vec<&Annotation> = self.annotations.iter().collect();
        list.sort_by(|a, b| {
            a.page
                .cmp(&b.page)
                .then(a.page_position().total_cmp(&b.page_position()))
        });
        list
    }

    pub fn focus_annotation(&mut self, id: &str) {
        let Some(annotation) = self.annotations.iter().find(|a| a.id == id) else {
            return;
        };
        let page = annotation.page;
        let natural_y = match &annotation.kind {
            AnnotationKind::Note { y, .. } => *y,
            AnnotationKind::Highlight { rects, .. } => rects
                .first()
                .map(|r| r.y + r.h * 0.5)
                .unwrap_or(0.0),
            AnnotationKind::Ink { points } => points.first().map(|p| p.y).unwrap_or(0.0),
            AnnotationKind::Bookmark {} => 0.0,
        };
        if matches!(annotation.kind, AnnotationKind::Note { .. }) {
            self.note_pinned = Some(id.to_string());
            self.note_hover_suppressed = None;
        }
        self.focus = Some(FocusState {
            id: id.to_string(),
            started: Instant::now(),
        });
        self.go_to_page(page);
        self.pending_reveal = Some((page, natural_y));
    }

    // ---------------------------------------------------------------------
    // View commands (toolbar / shortcuts)
    // ---------------------------------------------------------------------

    pub fn go_to_page(&mut self, page: usize) {
        let target = page.clamp(1, self.page_count.max(1));
        self.page = target;
        if self.layout == LayoutMode::Paged {
            self.scroll = Vec2::ZERO;
        } else {
            self.pending_jump = Some(target);
        }
        self.progress_dirty = true;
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
        Some(match anchor_from(Some(probe), self.last_stage, self.scroll, layout) {
            page @ Anchor::Page { .. } => page,
            Anchor::Proportional { .. } => self.proportional_anchor(),
        })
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
        self.pending_jump = if mode == LayoutMode::Scroll && self.page > 1 {
            Some(self.page)
        } else {
            None
        };
        self.zoom_settling_until = None;
        self.view_dirty = true;
    }

    pub fn set_tool(&mut self, tool: Tool) {
        if self.tool == tool {
            return;
        }
        // Clicking the active tool again returns to Select (except Select itself).
        self.tool = if self.tool == tool && tool != Tool::Select {
            Tool::Select
        } else {
            tool
        };
        if self.tool != Tool::Select {
            self.selection = None;
        }
        self.selected_mark = None;
        self.mark_edit_mode = false;
        self.mark_bar_rect = None;
        self.note_drag = None;
    }

    // ---------------------------------------------------------------------
    // Mark mutations
    // ---------------------------------------------------------------------

    fn mark_page_dirty(&mut self, page: usize) {
        if !self.dirty_pages.contains(&page) {
            self.dirty_pages.push(page);
        }
        self.save_state = SaveStatus::Saving;
        self.save_saved_at = None;
    }

    fn add_annotation(&mut self, annotation: Annotation) -> bool {
        let count = self
            .annotations
            .iter()
            .filter(|a| a.page == annotation.page)
            .count();
        if count >= limits::MAX_ANNOTATIONS_PER_PAGE {
            self.set_notice("This page has too many marks to save. Remove a few and try again.");
            return false;
        }
        self.record_history();
        let page = annotation.page;
        self.annotations.push(annotation);
        self.mark_page_dirty(page);
        true
    }

    /// Remove a mark and clean up any transient UI that pointed at it, without
    /// touching the undo history.
    fn remove_annotation_now(&mut self, id: &str) {
        let Some(index) = self.annotations.iter().position(|a| a.id == id) else {
            return;
        };
        let removed = self.annotations.remove(index);
        self.mark_page_dirty(removed.page);
        if self.focus.as_ref().is_some_and(|f| f.id == id) {
            self.focus = None;
        }
        if self.note_draft.as_ref().and_then(|d| d.id.as_deref()) == Some(id) {
            self.note_draft = None;
            self.popover_rect = None;
        }
        if self.selected_mark.as_deref() == Some(id) {
            self.selected_mark = None;
            self.mark_edit_mode = false;
            self.mark_bar_rect = None;
        }
        if self.note_pinned.as_deref() == Some(id) {
            self.note_pinned = None;
        }
        if self.note_hover_suppressed.as_deref() == Some(id) {
            self.note_hover_suppressed = None;
        }
        if self.note_drag.as_ref().is_some_and(|d| d.id == id) {
            self.note_drag = None;
        }
        self.note_scroll.remove(id);
    }

    pub fn remove_annotation(&mut self, id: &str) {
        if !self.annotations.iter().any(|a| a.id == id) {
            return;
        }
        self.record_history();
        self.remove_annotation_now(id);
    }

    /// Remove a mark as part of the right-click erase gesture; the whole
    /// gesture is one undo step.
    fn erase_annotation(&mut self, id: &str) {
        if !self.annotations.iter().any(|a| a.id == id) {
            return;
        }
        if let Some(snapshot) = self.erase_history_pending.take() {
            self.push_undo(snapshot);
        }
        self.remove_annotation_now(id);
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
    // Engine results
    // ---------------------------------------------------------------------

    pub fn on_page_rendered(
        &mut self,
        ctx: &egui::Context,
        key: RenderKey,
        result: Result<RenderedPage, String>,
        budget_bytes: usize,
    ) {
        match result {
            Ok(page) => {
                self.failed_pages.remove(&key);
                // Use the actual pixmap size (should match the requested key).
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
                    format!("jpdf-page-{}-{}x{}", stored_key.page, stored_key.px_w, stored_key.px_h),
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
                self.last_render_ms = Some(page.millis);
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
                // Bound the cache: reading through a long book with the text
                // tools active must not grow memory without limit. Evicted pages
                // are simply re-extracted (a few ms) if they are revisited.
                while self.text_order.len() > MAX_CACHED_TEXT_PAGES {
                    if let Some(oldest) = self.text_order.pop_front() {
                        self.text_pages.remove(&oldest);
                    }
                }
            }
            Err(_) => {
                self.text_failed.insert(page);
            }
        }
    }

    fn evict_textures(&mut self, budget_bytes: usize) {
        let budget = budget_bytes.max(16 * 1024 * 1024);
        while self.texture_bytes > budget && self.textures.len() > 1 {
            let Some((&oldest, _)) = self.textures.iter().min_by_key(|(_, t)| t.last_used) else {
                break;
            };
            if let Some(removed) = self.textures.remove(&oldest) {
                self.texture_bytes = self.texture_bytes.saturating_sub(removed.bytes);
            }
        }
    }

    fn best_preview(&self, page: usize, target_px: u64) -> Option<&CachedTexture> {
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
        best.map(|(_, _, texture)| texture)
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
            let rect = Rect::from_min_size(
                stage.min + vec2(ox + PAGE_PAD, oy + PAGE_PAD),
                vec2(pw, ph),
            );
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
            Anchor::Page { page, nx, ny, local } => {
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
        let ann = self.annotations.iter().find(|a| a.id == id)?;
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
        for ann in &self.annotations {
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
            let view_h = full_text_h.min(NOTE_MAX_TEXT_H).max(1.0);
            let exp_h = NOTE_PAD + NOTE_HEADER_H + 4.0 + view_h + NOTE_PAD;
            let exp_origin = note_card_origin(geom, *x, *y, exp_w, exp_h);
            let exp_rect = Rect::from_min_size(exp_origin, vec2(exp_w, exp_h));

            let hovered = pointer.is_some_and(|p| col_rect.contains(p) || exp_rect.contains(p));
            let suppressed = self.note_hover_suppressed.as_deref() == Some(ann.id.as_str());
            let expanded = self.note_pinned.as_deref() == Some(ann.id.as_str())
                || (!suppressed && hovered);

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

    pub fn stage_ui(&mut self, ui: &mut Ui, pal: &Palette, blocked: &[Rect]) {
        let ctx = ui.ctx().clone();
        let now = Instant::now();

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
        if matches!(self.save_state, SaveStatus::Saved)
            && self
                .save_saved_at
                .is_some_and(|t| t.elapsed() > Duration::from_millis(2200))
        {
            self.save_state = SaveStatus::Idle;
            self.save_saved_at = None;
        }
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

        let (response, raw_painter) = ui.allocate_painter(ui.available_size(), Sense::click_and_drag());
        let stage = response.rect;

        // When the stage changes size (window resize, sidebar toggle), keep the
        // page point that was at the viewport's top-left in place.
        if self.pending_anchor.is_none()
            && self.pending_jump.is_none()
            && self.last_stage.width() > 1.0
            && (stage.size() - self.last_stage.size()).length_sq() > 0.25
        {
            if let Some(old) = &self.last_layout {
                if let Some(geom) = old.geom(self.page.saturating_sub(1)) {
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
            }
        }

        let painter = raw_painter.with_clip_rect(stage);
        self.last_stage = stage;
        painter.rect_filled(stage, 0.0, pal.desk);
        if stage.width() < 40.0 || stage.height() < 40.0 {
            self.desired_pages.clear();
            self.desired_text_pages.clear();
            return;
        }
        let ppp = ctx.pixels_per_point();

        // ---- Lay out pages and resolve pending scroll/zoom anchors ----
        let mut layout = self.compute_layout(stage, self.scroll);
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
        if let Some(target_page) = self.pending_jump.take() {
            if self.layout == LayoutMode::Scroll {
                if let Some(geom) = layout.pages.get(target_page.saturating_sub(1)) {
                    let ns_y = (geom.rect.min.y - stage.min.y + self.scroll.y)
                        .clamp(0.0, layout.max_scroll.y);
                    if (ns_y - self.scroll.y).abs() > 0.01 {
                        self.scroll.y = ns_y;
                        layout = self.compute_layout(stage, self.scroll);
                    }
                }
            }
        }
        if let Some((page, natural_y)) = self.pending_reveal.take() {
            if page == self.page {
                if let Some(geom) = layout.geom(page.saturating_sub(1)) {
                    // Map the natural y position to the displayed (rotated) page.
                    let displayed_y = rotate_point(NormPoint { x: 0.5, y: natural_y }, geom.rot).y;
                    let content_y = geom.rect.min.y - stage.min.y + self.scroll.y;
                    let ns_y = (content_y - stage.height() * 0.3
                        + displayed_y.clamp(0.0, 1.0) * geom.rect.height())
                    .clamp(0.0, layout.max_scroll.y);
                    if (ns_y - self.scroll.y).abs() > 0.01 {
                        self.scroll.y = ns_y;
                        layout = self.compute_layout(stage, self.scroll);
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
        let v_zone = Rect::from_min_max(
            pos2(stage.max.x - SCROLLBAR_GUTTER, stage.min.y),
            stage.max,
        );
        let h_zone = Rect::from_min_max(
            pos2(stage.min.x, stage.max.y - SCROLLBAR_GUTTER),
            stage.max,
        );
        let in_scroll_zone =
            |p: Pos2| (has_v_scroll && v_zone.contains(p)) || (has_h_scroll && h_zone.contains(p));
        let interactive_pointer = pointer_in_stage.filter(|p| !in_scroll_zone(*p) && !popover_block);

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
        if scroll_delta.y != 0.0 && !popover_block {
            if let Some(pos) = pointer_in_stage.filter(|p| !in_scroll_zone(*p)) {
                if let Some(card) = cards
                    .iter()
                    .rev()
                    .find(|c| c.expanded && c.max_scroll > 0.0 && c.rect.contains(pos))
                {
                    let offset = self.note_scroll.entry(card.id.clone()).or_insert(0.0);
                    *offset = (*offset - scroll_delta.y).clamp(0.0, card.max_scroll);
                    note_scroll_used = true;
                }
            }
        }
        if pointer_in_stage.is_some()
            && !popover_block
            && !scroll_drag
            && self.ink.is_none()
            && self.note_drag.is_none()
            && !note_scroll_used
        {
            if middle_drag {
                let delta = ui.input(|i| i.pointer.delta());
                self.scroll -= delta;
                layout = self.compute_layout(stage, self.scroll);
            } else if scroll_delta != Vec2::ZERO {
                // egui reports how the content should move; `scroll` grows as
                // the content moves up, so apply the delta with the opposite sign.
                self.scroll -= scroll_delta;
                layout = self.compute_layout(stage, self.scroll);
            }
            let clamped = vec2(
                self.scroll.x.clamp(0.0, layout.max_scroll.x),
                self.scroll.y.clamp(0.0, layout.max_scroll.y),
            );
            if (clamped - self.scroll).length_sq() > 0.0001 {
                self.scroll = clamped;
                layout = self.compute_layout(stage, self.scroll);
            }
        }
        if (zoom_delta - 1.0).abs() > 0.0005 {
            let pointer_in_ink = self.ink.is_some();
            let allow = !pointer_in_ink
                && !popover_block
                && (pointer_in_stage.is_some()
                    || (!ctx.egui_wants_keyboard_input() && pointer.is_none_or(|p| !in_scroll_zone(p))));
            if allow {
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
        let overscan = stage.height() * OVERSCAN_FRACTION;
        let visible: Vec<PageGeom> = layout.visible(stage, overscan).cloned().collect();
        let zoom_settling = self.zoom_settling_until.is_some();
        let focus_point = stage.center();
        let mut requested_pages: Vec<(RenderKey, f32, i64)> = Vec::new();
        let mut text_requests: Vec<(usize, i64)> = Vec::new();
        let mut page_keys: Vec<(usize, RenderKey)> = Vec::with_capacity(visible.len());
        self.desired_pages.clear();
        self.desired_text_pages.clear();

        for geom in &visible {
            let (eff_scale, px_w, px_h) = render_target(&geom.natural, layout.scale * ppp);
            let key = RenderKey {
                page: geom.page,
                px_w,
                px_h,
            };
            let on_screen = geom.rect.intersects(stage);
            self.desired_pages.insert(key);
            if on_screen && self.tool == Tool::Select {
                self.desired_text_pages.insert(geom.page);
            }
            page_keys.push((geom.page, key));
            if !self.textures.contains_key(&key)
                && !self.failed_pages.contains_key(&key)
                && !zoom_settling
                && !requested_pages.iter().any(|(k, _, _)| *k == key)
            {
                let center = geom.rect.center();
                let offscreen = geom.rect.max.y < stage.min.y || geom.rect.min.y > stage.max.y;
                let priority =
                    ((center - focus_point).length() + if offscreen { 2500.0 } else { 0.0 }) as i64;
                requested_pages.push((key, eff_scale, priority));
            }
            let page = geom.page;
            if on_screen
                && self.tool == Tool::Select
                && !self.text_pages.contains_key(&page)
                && !self.text_requested.contains(&page)
                && !self.text_failed.contains(&page)
                && !text_requests.iter().any(|(p, _)| *p == page)
            {
                let dist = (geom.rect.center() - focus_point).length();
                // Text layers are only needed for selection; always let page
                // renders (including overscan prefetch) finish first.
                text_requests.push((page, (dist + 3000.0) as i64));
            }
        }
        for (key, scale, priority) in requested_pages {
            self.requests.push(EngineRequest::Render { key, scale, priority });
        }
        for (page, priority) in text_requests {
            self.text_requested.insert(page);
            self.requests.push(EngineRequest::Text { page, priority });
        }

        // Paint pages.
        for geom in &visible {
            paint_page_sheet(&painter, pal, geom);
            let key = page_keys
                .iter()
                .find(|(page, _)| *page == geom.page)
                .map(|(_, key)| *key);
            if let Some(key) = key {
                if let Some(texture) = self.textures.get(&key) {
                    draw_page_texture(&painter, geom.rect, &texture.handle, geom.rot);
                } else if let Some(preview) = self.best_preview(geom.page, key.px_w as u64 * key.px_h as u64) {
                    draw_page_texture(&painter, geom.rect, &preview.handle, geom.rot);
                } else if let Some(message) = self.failed_pages.get(&key) {
                    painter.text(
                        geom.rect.center(),
                        Align2::CENTER_CENTER,
                        message,
                        FontId::proportional(13.0),
                        pal.danger,
                    );
                }
            }
        }
        // Touch the textures we just painted (LRU bookkeeping).
        self.texture_clock += 1;
        let clock = self.texture_clock;
        for (page, key) in &page_keys {
            let target_px = key.px_w as u64 * key.px_h as u64;
            let exact = self.textures.contains_key(key);
            let used_key = if exact {
                Some(*key)
            } else {
                self.textures
                    .iter()
                    .filter(|(k, _)| k.page == *page)
                    .min_by_key(|(k, _)| {
                        (k.px_w as u64 * k.px_h as u64).abs_diff(target_px)
                    })
                    .map(|(k, _)| *k)
            };
            if let Some(used) = used_key {
                if let Some(texture) = self.textures.get_mut(&used) {
                    texture.last_used = clock;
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
        if primary_pressed {
            if let Some(pos) = interactive_pointer {
                let geom_here = layout
                    .pages
                    .iter()
                    .find(|g| g.rect.expand(2.0).contains(pos))
                    .cloned();
                let card_hit = cards
                    .iter()
                    .rev()
                    .find(|c| c.rect.contains(pos))
                    .map(|c| {
                        let action = c
                            .buttons
                            .iter()
                            .flatten()
                            .find(|(_, rect)| rect.contains(pos))
                            .map(|(action, _)| *action);
                        (c.id.clone(), c.rect.min, action)
                    });
                let page_mark_hit = geom_here
                    .as_ref()
                    .and_then(|geom| hit_page_mark(&self.annotations, geom, pos));

                if let Some((id, origin, action)) = card_hit {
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
                            if let Some(ann) =
                                self.annotations.iter().find(|a| a.id == id).cloned()
                            {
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
                    self.selected_mark = Some(id);
                    self.mark_edit_mode = false;
                    self.selection = None;
                } else {
                    self.selected_mark = None;
                    self.mark_edit_mode = false;
                    match self.tool {
                        Tool::Note => {
                            if let Some(geom) = &geom_here {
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
                        Tool::Marker => {
                            if let Some(geom) = &geom_here {
                                let pt = clamp_point(screen_to_natural_norm(geom, pos));
                                self.ink = Some(InkDraft {
                                    page: geom.page + 1,
                                    points: vec![pt],
                                });
                            }
                        }
                        Tool::Select => {
                            if let Some(geom) = &geom_here {
                                let started = if let Some(text_page) = self.text_pages.get(&geom.page) {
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
                                }
                            } else {
                                self.selection = None;
                            }
                        }
                    }
                }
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
                if let Some(pos) = pointer_raw {
                    if moved || (pos - press).length() > 3.0 {
                        if let Some((old_page, new_page, nx, ny)) =
                            self.note_drag_target(&id, &layout, pos, grab)
                        {
                            if !recorded {
                                self.record_history();
                                self.note_hover_suppressed = None;
                            }
                            if let Some(ann) = self.annotations.iter_mut().find(|a| a.id == id) {
                                ann.page = new_page;
                                if let AnnotationKind::Note { x, y, .. } = &mut ann.kind {
                                    *x = nx;
                                    *y = ny;
                                }
                            }
                            if old_page != new_page {
                                self.mark_page_dirty(old_page);
                            }
                            self.mark_page_dirty(new_page);
                            if let Some(drag) = self.note_drag.as_mut() {
                                drag.moved = true;
                                drag.history_recorded = true;
                            }
                        }
                    }
                }
            }
        } else if let Some(drag) = self.note_drag.take() {
            if !drag.moved {
                self.note_pinned = Some(drag.id);
                self.note_hover_suppressed = None;
            }
        }

        // Right-click hold acts as an eraser; the whole gesture is one undo step.
        if secondary_pressed && press_on_page {
            self.erase_history_pending = Some(self.annotations.clone());
            self.selected_mark = None;
            self.mark_edit_mode = false;
            self.mark_bar_rect = None;
            self.selection = None;
            self.note_drag = None;
        }
        if erase_active {
            if let Some(pos) = pointer_in_stage.filter(|p| !in_scroll_zone(*p) && !popover_block) {
                let target = cards
                    .iter()
                    .rev()
                    .find(|c| c.rect.contains(pos))
                    .map(|c| c.id.clone())
                    .or_else(|| {
                        layout
                            .pages
                            .iter()
                            .find(|g| g.rect.contains(pos))
                            .and_then(|geom| hit_page_mark(&self.annotations, geom, pos))
                    });
                if let Some(id) = target {
                    self.erase_annotation(&id);
                }
            }
        }
        if !secondary_down {
            self.erase_history_pending = None;
        }

        // Text selection drag / release.
        if let Some(sel) = &mut self.selection {
            if sel.dragging {
                if primary_down {
                    if let (Some(pos), Some(geom), Some(text_page)) = (
                        pointer_raw,
                        layout.geom(sel.page),
                        self.text_pages.get(&sel.page),
                    ) {
                        let natural = screen_to_natural_pt(geom, pos);
                        if let Some(idx) = text_page.nearest_glyph(natural.x, natural.y, 1.0e6) {
                            if idx != sel.focus {
                                sel.focus = idx;
                                sel.selection = text_page.selection(sel.anchor, idx);
                            }
                        }
                    }
                } else {
                    sel.dragging = false;
                    if sel.anchor == sel.focus {
                        self.selection = None;
                    }
                }
            }
        }

        // Ink drag / release.
        if let Some(ink) = &mut self.ink {
            if primary_down {
                if let (Some(pos), Some(geom)) = (pointer_raw, layout.geom(ink.page.saturating_sub(1)))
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
                if let Some(draft) = draft {
                    if draft.points.len() >= 2 {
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
        }

        // ---- Marks, selection and live strokes ----
        let cards = self.layout_note_cards(&painter, &layout, stage, pal, pointer_in_stage);
        let stage_pointer = pointer_in_stage.filter(|p| !in_scroll_zone(*p) && !popover_block);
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
                        .and_then(|geom| hit_page_mark(&self.annotations, geom, pos))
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
            let marks: Vec<&Annotation> = self.annotations.iter().filter(|a| a.page == page).collect();

            // Highlights.
            for ann in &marks {
                if let AnnotationKind::Highlight { rects, .. } = &ann.kind {
                    let focused = pulse.and_then(|(id, a)| (id == ann.id).then_some(a));
                    let erase_hover = erase_target.as_deref() == Some(ann.id.as_str());
                    let hovered = hover_target.as_deref() == Some(ann.id.as_str()) && !erase_hover;
                    let [r, g, b] = ann.color.rgb();
                    let fill = Color32::from_rgba_unmultiplied(r, g, b, if hovered { 126 } else { 97 });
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
            for ann in &marks {
                if let AnnotationKind::Ink { points } = &ann.kind {
                    let pts: Vec<Pos2> = points
                        .iter()
                        .map(|p| natural_to_screen(geom, *p))
                        .collect();
                    if pts.is_empty() {
                        continue;
                    }
                    let [r, g, b] = ann.color.rgb();
                    let base = Color32::from_rgb(r, g, b);
                    let focused = pulse.and_then(|(id, a)| (id == ann.id).then_some(a));
                    let erase_hover = erase_target.as_deref() == Some(ann.id.as_str());
                    let hovered = hover_target.as_deref() == Some(ann.id.as_str()) && !erase_hover;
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
                    painter.add(Shape::line(pts.clone(), Stroke::new(width, color)));
                    // Round caps.
                    for end in [pts.first(), pts.last()].into_iter().flatten() {
                        painter.circle_filled(*end, width * 0.5, color);
                    }
                }
            }
        }

        // Text selection overlay.
        if let Some(sel) = &self.selection {
            if let (Some(selection), Some(geom)) = (&sel.selection, layout.geom(sel.page)) {
                for rect in &selection.rects {
                    let screen = natural_rect_to_screen(geom, *rect, &self.info.pages[sel.page]);
                    painter.rect_filled(screen, CornerRadius::same(1), pal.selection);
                }
            }
        }

        // Live ink stroke.
        if let Some(ink) = &self.ink {
            if let Some(geom) = layout.geom(ink.page.saturating_sub(1)) {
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
        }

        // Sticky note cards.
        for card in &cards {
            let Some(ann) = self.annotations.iter().find(|a| a.id == card.id) else {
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
                &painter, ui, pal, ann, card, scroll, hovered, focused, erase_hover,
            );
        }

        // ---- Note popover, mark actions & selection bar ----
        self.note_popover(&ctx, pal, &layout);
        self.mark_actions_bar(&ctx, pal, &layout);
        self.selection_bar(&ctx, pal, &layout);

        // ---- Slim overlay scrollbars ----
        self.paint_scrollbars(ui, pal, stage, &layout, &painter);

        // ---- Current page tracking while scrolling ----
        // The page nearest the viewport's middle is "the page you are reading".
        if self.layout == LayoutMode::Scroll && self.ink.is_none() && self.selection.as_ref().is_none_or(|s| !s.dragging) {
            let probe = stage.center().y;
            if let Some(geom) = layout
                .pages
                .iter()
                .min_by(|a, b| (a.rect.center().y - probe).abs().total_cmp(&(b.rect.center().y - probe).abs()))
            {
                let current = geom.page + 1;
                if current != self.page {
                    self.page = current;
                    self.progress_dirty = true;
                }
            }
        }

        // ---- Cursor feedback ----
        if let Some(pos) = interactive_pointer {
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
    }

    fn paint_scrollbars(
        &mut self,
        ui: &mut Ui,
        pal: &Palette,
        stage: Rect,
        layout: &PageLayout,
        painter: &egui::Painter,
    ) {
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
    }

    // ---------------------------------------------------------------------
    // Note popover
    // ---------------------------------------------------------------------

    fn note_popover(&mut self, ctx: &egui::Context, pal: &Palette, layout: &PageLayout) {
        let Some(mut draft) = self.note_draft.take() else {
            self.popover_rect = None;
            return;
        };
        let pin = layout
            .geom(draft.page.saturating_sub(1))
            .map(|geom| natural_to_screen(geom, NormPoint { x: draft.x, y: draft.y }));
        let Some(pin) = pin else {
            // The page is no longer laid out (e.g. switched page in paged mode).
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
        x = x.clamp(screen.min.x + 8.0, (screen.max.x - est_w - 8.0).max(screen.min.x + 8.0));
        let mut y = pin.y + 12.0;
        if y + est_h > screen.max.y - 8.0 {
            y = pin.y - 12.0 - est_h;
        }
        y = y.clamp(screen.min.y + 8.0, (screen.max.y - est_h - 8.0).max(screen.min.y + 8.0));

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
                                egui::RichText::new(if draft.id.is_some() { "Edit note" } else { "New note" })
                                    .font(fonts::ui_medium(13.0))
                                    .color(pal.ink),
                            );
                            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                                if icon_button(ui, pal, Icon::X, "Close note", false, true).clicked() {
                                    action = Some(DraftAction::Close);
                                }
                            });
                        });

                        // Color swatches.
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            for color in MarkColor::note_palette() {
                                let tip = format!("{} note", color.capitalize());
                                if swatch_dot(ui, pal, *color, draft.color == *color, &tip).clicked() {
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
                            i.pointer.any_down() || i.pointer.any_pressed() || i.pointer.any_released()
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
                        if self.annotations.iter().any(|a| a.id == id) {
                            self.record_history();
                            if let Some(ann) = self.annotations.iter_mut().find(|a| a.id == id) {
                                ann.color = draft.color;
                                if let AnnotationKind::Note { text: body, .. } = &mut ann.kind {
                                    *body = text;
                                }
                            }
                            self.mark_page_dirty(draft.page);
                        }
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
                            self.note_pinned = Some(new_id);
                            self.note_hover_suppressed = None;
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
        let Some(ann) = self.annotations.iter().find(|a| a.id == id) else {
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
            let changed = self
                .annotations
                .iter()
                .any(|a| a.id == id && a.color != color);
            if changed {
                self.record_history();
                if let Some(ann) = self.annotations.iter_mut().find(|a| a.id == id) {
                    ann.color = color;
                }
                self.mark_page_dirty(page);
            }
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
        let half_w = 118.0;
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
                        if button(ui, pal, "Copy", Some(Icon::Copy), ButtonKind::Ghost, true, 0.0)
                            .clicked()
                        {
                            copy = true;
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
        }
    }
}

// -------------------------------------------------------------------------
// Geometry helpers (natural page coords <-> screen)
// -------------------------------------------------------------------------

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
    if let Some(pos) = pos.filter(|p| stage.contains(*p)) {
        if let Some(geom) = layout.pages.iter().find(|g| g.rect.contains(pos)) {
            let nx = ((pos.x - geom.rect.min.x) / geom.rect.width().max(1.0)).clamp(0.0, 1.0);
            let ny = ((pos.y - geom.rect.min.y) / geom.rect.height().max(1.0)).clamp(0.0, 1.0);
            return Anchor::Page {
                page: geom.page,
                nx,
                ny,
                local: pos - stage.min,
            };
        }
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

/// Draw a page texture, rotating the UV mapping for 90/180/270 degree views.
fn draw_page_texture(painter: &egui::Painter, rect: Rect, texture: &TextureHandle, rotation: Rotation) {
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
        let dot = pos2(card.rect.min.x + NOTE_PAD + 4.0, card.rect.min.y + NOTE_PAD + NOTE_HEADER_H * 0.5);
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
        if let AnnotationKind::Ink { points } = &ann.kind {
            let pts: Vec<Pos2> = points.iter().map(|p| natural_to_screen(geom, *p)).collect();
            if polyline_distance(&pts, pos) <= 8.0 {
                return Some(ann.id.clone());
            }
        }
    }
    // 2. Highlight rectangles.
    for ann in on_page() {
        if let AnnotationKind::Highlight { rects, .. } = &ann.kind {
            if rects
                .iter()
                .any(|rect| norm_rect_to_screen(geom, *rect).expand(1.0).contains(pos))
            {
                return Some(ann.id.clone());
            }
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
            assert!((back.x - pos.x).abs() < 0.01 && (back.y - pos.y).abs() < 0.01, "deg {deg}: {back:?} vs {pos:?}");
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
        };
        Viewer::new(
            1,
            ViewerConfig {
                book,
                info,
                annotations: Vec::new(),
                zoom: ZoomMode::Width,
                layout: LayoutMode::Scroll,
                rotation: Rotation::ZERO,
                initial_page: 1,
            },
        )
    }

    #[test]
    fn undo_and_redo_cover_marks_and_bookmarks() {
        let mut viewer = test_viewer(4);
        assert!(!viewer.can_undo());
        assert!(!viewer.can_redo());

        viewer.bookmark_page(2, false, true);
        assert_eq!(viewer.bookmarks(), vec![2]);
        viewer.bookmark_page(4, false, true);
        assert_eq!(viewer.bookmarks(), vec![4]);

        viewer.undo();
        assert_eq!(viewer.bookmarks(), vec![2]);
        assert!(viewer.can_redo());
        viewer.redo();
        assert_eq!(viewer.bookmarks(), vec![4]);

        viewer.bookmark_page(4, false, true);
        assert!(viewer.bookmarks().is_empty());
        viewer.undo();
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
        assert!(viewer.annotations.iter().any(|a| a.id == "n1"));
        viewer.undo();
        assert!(!viewer.annotations.iter().any(|a| a.id == "n1"));
        viewer.redo();
        assert!(viewer.annotations.iter().any(|a| a.id == "n1"));
    }

    #[test]
    fn sticky_note_drag_moves_to_another_page() {
        let mut viewer = test_viewer(3);
        viewer.annotations.push(Annotation {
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
        viewer.annotations.push(Annotation {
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
        let cards = viewer.layout_note_cards(&painter, &layout, stage, &pal, Some(origin + vec2(20.0, 20.0)));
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
        assert!(layout
            .pages
            .windows(2)
            .all(|pair| pair[1].rect.min.y > pair[0].rect.max.y - 0.01));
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
    fn texture_cache_stays_within_budget_and_keeps_recent_pages() {
        let ctx = egui::Context::default();
        let mut viewer = test_viewer(16);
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
            viewer.on_page_rendered(&ctx, key, Ok(texture()), budget);
            assert!(
                viewer.texture_bytes <= budget,
                "cache exceeded its budget after page {page}: {} > {budget}",
                viewer.texture_bytes
            );
        }
        assert_eq!(viewer.textures.len(), 4);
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
        assert!(viewer.textures.contains_key(&newest), "newest page must survive eviction");
        assert!(!viewer.textures.contains_key(&evicted), "oldest page should have been evicted");

        // Failed pages are remembered separately and never consume cache budget.
        let failed = RenderKey {
            page: 9,
            px_w: 900,
            px_h: 900,
        };
        let bytes_before = viewer.texture_bytes;
        viewer.on_page_rendered(&ctx, failed, Err("boom".into()), budget);
        assert_eq!(viewer.texture_bytes, bytes_before);
        assert!(viewer.failed_pages.contains_key(&failed));

        // Preview lookup picks the cached bitmap with the nearest pixel area.
        for px in [256_u32, 1024] {
            viewer.on_page_rendered(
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
            viewer.best_preview(10, 1024 * 1024).expect("exact preview").bytes,
            1024 * 1024 * 4
        );
        assert_eq!(
            viewer.best_preview(10, 256 * 256 + 10).expect("small preview").bytes,
            256 * 256 * 4
        );
        assert!(viewer.best_preview(11, 512 * 512).is_none());
    }

    #[test]
    fn text_layer_cache_is_bounded() {
        let mut viewer = test_viewer(300);
        for page in 0..200 {
            viewer.on_text_extracted(page, Ok(TextPage::default()));
        }
        assert_eq!(viewer.text_pages.len(), MAX_CACHED_TEXT_PAGES);
        assert_eq!(viewer.text_order.len(), MAX_CACHED_TEXT_PAGES);
        // The newest pages stay cached; the oldest were evicted.
        assert!(viewer.text_pages.contains_key(&(200 - 1)));
        assert!(viewer.text_pages.contains_key(&(200 - MAX_CACHED_TEXT_PAGES)));
        assert!(!viewer.text_pages.contains_key(&0));
        assert!(!viewer.text_pages.contains_key(&(200 - MAX_CACHED_TEXT_PAGES - 1)));

        // Extraction failures don't take up a cache slot and are remembered.
        let before = viewer.text_pages.len();
        viewer.on_text_extracted(250, Err("no text".into()));
        assert_eq!(viewer.text_pages.len(), before);
        assert!(viewer.text_failed.contains(&250));
    }
}
