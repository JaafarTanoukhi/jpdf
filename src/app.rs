//! The desktop application shell: home sidebar, library, settings, viewer top
//! bar, tool rail, marks drawer, status bar, and the glue between the viewer,
//! the storage and the background render engine.
//!
//! Every colour, font, radius and measurement comes from `crate::theme` and
//! `crate::widgets`; see `docs/UI_DESIGN.md` before adding or changing UI.

use crate::covers::CoverLoader;
use crate::document::Document;
use crate::engine::{self, RenderManager, RenderResult};
use crate::icon;
use crate::icons::{Icon, paint_icon};
use crate::model::{Annotation, LayoutMode, MarkColor, Rotation, ZoomMode};
use crate::storage::{BookRecord, DefaultZoom, MarkGrouping, Settings, Storage, ThemePref};
use crate::theme::{self, Palette, fonts, metrics, popover_shadow, with_alpha};
use crate::update::{self, DownloadProgress, LatestRelease, UpdateState};
use crate::viewer::{EngineRequest, SaveStatus, Tool, Viewer, ViewerConfig};
use crate::widgets::{
    ButtonKind, button, button_width, icon_button, menu_divider, menu_item, paint_clamped,
    paint_truncated, popover_frame, rail_button, segmented, segmented_width, swatch_dot, switch,
    text_width, toolbar_button, toolbar_button_width,
};
use crate::workspace::{
    DropZone, PaneId, Popout, PopoutId, SplitAxis, TabId, Workspace, WorkspaceLayout,
};
use eframe::egui::text::LayoutJob;
use eframe::egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, Frame, Id, Key, KeyboardShortcut, Layout,
    Margin, Modifiers, Order, Pos2, Popup, PopupCloseBehavior, PopupKind, Rect, RectAlign, Response,
    RichText, ScrollArea, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, UiBuilder,
    Vec2, ViewportBuilder, ViewportCommand, ViewportId, pos2, vec2,
};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

/// Pages reachable from the home sidebar (shown when no document is open).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HomePage {
    Library,
    Settings,
}

/// Top-bar menus. Their children are egui popups anchored to the trigger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuId {
    Zoom,
}

/// Inline page-number editor in the centre of the top bar.
struct PageInput {
    text: String,
    /// Remaining frames to keep requesting keyboard focus (the click that
    /// opened the field releases on the following frame and would steal it).
    fresh: u8,
}

enum AppCmd {
    OpenDialog,
    OpenBook(PathBuf),
    Home,
    ShowWorkspace,
    RemoveBook(i64),
    ToggleFullscreen,
}

/// One open editor view: a shared document plus this tab's own camera/tool
/// state. All tabs over the same PDF hold clones of the same `Document`.
struct Tab {
    doc: Rc<RefCell<Document>>,
    viewer: Viewer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragOrigin {
    Pane(PaneId),
    Popout(PopoutId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragTarget {
    /// Insert into a main pane's tab strip at this index.
    Strip { pane: PaneId, index: usize },
    /// Dock into a main pane: move (Centre) or split along an edge.
    Zone { pane: PaneId, zone: DropZone },
    /// Insert into a pop-out window's tab strip at this index.
    PopoutStrip { popout: PopoutId, index: usize },
    /// Released outside the window: pop the tab out (or dock it back from a
    /// pop-out window).
    Outside,
}

#[derive(Clone, Debug)]
struct TabDrag {
    tab: TabId,
    origin: DragOrigin,
    /// Pointer offset from the dragged tab's left edge (for the ghost chip).
    grab_x: f32,
    pointer: Pos2,
    target: Option<DragTarget>,
}

#[derive(Default)]
struct PopoutUi {
    page_input: Option<PageInput>,
    open_menu: Option<MenuId>,
    fullscreen: bool,
    bookmark_drag: bool,
}

#[derive(Default)]
struct PopoutOutcome {
    close_requested: bool,
    actions: Vec<PopoutAction>,
    changed: bool,
}

enum PopoutAction {
    CloseTab(TabId),
    DockTab(TabId),
    DockAll,
}

const WORKSPACE_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ZoomAction {
    ZoomIn,
    ZoomOut,
    ActualSize,
    FitWidth,
    FitHeight,
}

#[derive(Default)]
struct TopbarResult {
    cmd: Option<AppCmd>,
    zoom: Option<ZoomAction>,
}

struct TopbarParams<'a> {
    viewer: &'a mut Viewer,
    page_input: &'a mut Option<PageInput>,
    open_menu: &'a mut Option<MenuId>,
    drawer_open: &'a mut bool,
    fullscreen: &'a mut bool,
    logo_dark: &'a TextureHandle,
    logo_light: &'a TextureHandle,
    /// Pop-out windows omit the wordmark and Marks drawer toggle.
    popout: bool,
    /// Unique per-window UI id salt (0 for the main window, popout id otherwise).
    id_salt: u64,
}

#[derive(Serialize, Deserialize)]
struct SavedTab {
    id: TabId,
    path: String,
    page: usize,
    zoom: ZoomMode,
    layout: LayoutMode,
    rotation: Rotation,
}

#[derive(Serialize, Deserialize)]
struct SavedWorkspace {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    workspace: Workspace,
    #[serde(default)]
    tabs: Vec<SavedTab>,
    #[serde(default)]
    next_tab_id: TabId,
    #[serde(default)]
    next_pane_id: PaneId,
    #[serde(default)]
    next_popout_id: PopoutId,
    #[serde(default)]
    show_library: bool,
}

/// Background update work reported to the UI thread (see `src/update.rs`).
enum UpdateEvent {
    Checked {
        release: Option<LatestRelease>,
        manual: bool,
    },
    CheckFailed {
        message: String,
        manual: bool,
    },
    DownloadProgress {
        done: u64,
        total: u64,
        speed: f64,
    },
    DownloadFinished {
        staging: PathBuf,
    },
    DownloadFailed {
        message: String,
    },
}

/// What the update modal is showing. Mirrors EtherDrop's update/release-notes
/// pages; `WhatsNew` and `UpToDate` acknowledge the installed version on close.
#[derive(Clone)]
enum UpdateDialog {
    UpdateAvailable {
        release: LatestRelease,
    },
    Downloading {
        version: String,
        done: u64,
        total: u64,
        speed: f64,
    },
    UpToDate {
        notes: String,
    },
    WhatsNew {
        title: &'static str,
        notes: String,
    },
    Error {
        message: String,
    },
}

impl UpdateDialog {
    fn closable(&self) -> bool {
        !matches!(self, UpdateDialog::Downloading { .. })
    }
}

/// Delay before the automatic release check (EtherDrop uses 500 ms).
const UPDATE_CHECK_DELAY: Duration = Duration::from_millis(500);
/// Delay before showing the bundled release notes on first launch of a version.
const STARTUP_NOTES_DELAY: Duration = Duration::from_millis(300);
/// Retry cadence while another update dialog is open (EtherDrop's 1 s timers).
const UPDATE_RETRY_DELAY: Duration = Duration::from_secs(1);

pub struct JpdfApp {
    storage: Storage,
    settings: Settings,
    applied_theme: Option<ThemePref>,
    engine: RenderManager,
    /// One shared in-memory document per open PDF, keyed by normalized path.
    documents: HashMap<String, Rc<RefCell<Document>>>,
    /// Every open tab (main panes and pop-out windows), keyed by stable id.
    tabs: HashMap<TabId, Tab>,
    workspace: Workspace,
    next_tab_id: TabId,
    next_pane_id: PaneId,
    next_popout_id: PopoutId,
    show_library: bool,
    workspace_dirty: bool,
    covers_paused: bool,
    window_title: String,
    tab_drag: Option<TabDrag>,
    /// The tab currently focused for zoom: zoom actions apply only to it.
    /// Clicking empty space / the document clears this; with no focused tab,
    /// zoom actions apply to every open tab.
    zoom_focus: Option<TabId>,
    popout_ui: HashMap<PopoutId, PopoutUi>,
    books: Vec<BookRecord>,
    missing_books: HashSet<i64>,
    covers: CoverLoader,
    /// Rendered first-page covers keyed by book id, with the bitmap aspect ratio.
    cover_textures: HashMap<i64, (TextureHandle, f32)>,
    covers_requested: HashSet<i64>,
    covers_failed: HashSet<i64>,
    home_page: HomePage,
    drawer_open: bool,
    fullscreen: bool,
    toast: Option<(String, Instant)>,
    initial_file: Option<PathBuf>,
    open_menu: Option<MenuId>,
    page_input: Option<PageInput>,
    bookmark_drag: bool,
    // Update checker and self-updater (Settings → Updates, launch check, dialogs).
    update_state: UpdateState,
    update_tx: Sender<UpdateEvent>,
    update_rx: Receiver<UpdateEvent>,
    update_busy: bool,
    update_dialog: Option<UpdateDialog>,
    pending_update_offer: Option<(Option<LatestRelease>, bool)>,
    startup_notes_at: Option<Instant>,
    startup_check_at: Option<Instant>,
    update_closing: bool,
    /// App icon bitmaps reused for the sidebar, top-bar and empty-state wordmark:
    /// dark variant (charcoal tile) for dark mode, inverted light variant (white
    /// tile) for light mode.
    logo_dark: TextureHandle,
    logo_light: TextureHandle,
    icon_dark: Arc<eframe::egui::IconData>,
    icon_light: Arc<eframe::egui::IconData>,
    /// Dark-state of the window/taskbar icon last sent to the viewport.
    window_icon_dark: Option<bool>,
}

impl JpdfApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial_file: Option<PathBuf>) -> Self {
        // Bundled Source Sans 3 (regular/semibold/bold) + Consolas for hints.
        theme::install_fonts(&cc.egui_ctx);
        let mut toast: Option<(String, Instant)> = None;
        let storage = match Storage::open_default() {
            Ok(storage) => storage,
            Err(error) => {
                toast = Some((
                    format!(
                        "Couldn't open the library database ({error}). Marks and settings won't be saved."
                    ),
                    Instant::now(),
                ));
                Storage::open_in_memory().expect("in-memory database")
            }
        };
        let settings = storage.settings();
        theme::apply(&cc.egui_ctx, settings.theme);
        let load_logo = |name: &str, variant: icon::Variant| {
            let (size, rgba) = icon::logo_texture_rgba(variant);
            let image = egui::ColorImage::from_rgba_unmultiplied([size, size], &rgba);
            cc.egui_ctx.load_texture(name, image, TextureOptions::LINEAR)
        };
        let logo_dark = load_logo("jpdf-logo-dark", icon::Variant::Dark);
        let logo_light = load_logo("jpdf-logo-light", icon::Variant::Light);
        let engine = RenderManager::new({
            let ctx = cc.egui_ctx.clone();
            move || ctx.request_repaint()
        });
        let covers = CoverLoader::new({
            let ctx = cc.egui_ctx.clone();
            move || ctx.request_repaint()
        });
        let update_state = update::load_update_state();
        let (update_tx, update_rx) = mpsc::channel();
        let now = Instant::now();
        // Like EtherDrop: release notes once per installed version (300 ms after
        // launch), then a quiet automatic release check (500 ms after launch).
        let startup_notes_at = if update_state.seen_version.as_deref() == Some(update::APP_VERSION) {
            None
        } else {
            Some(now + STARTUP_NOTES_DELAY)
        };
        let startup_check_at = Some(now + UPDATE_CHECK_DELAY);
        let first_timer = if startup_notes_at.is_some() {
            STARTUP_NOTES_DELAY
        } else {
            UPDATE_CHECK_DELAY
        };
        cc.egui_ctx.request_repaint_after(first_timer);
        let mut app = JpdfApp {
            storage,
            applied_theme: Some(settings.theme),
            settings,
            engine,
            documents: HashMap::new(),
            tabs: HashMap::new(),
            workspace: Workspace::new(),
            next_tab_id: 1,
            next_pane_id: 1,
            next_popout_id: 1,
            show_library: true,
            workspace_dirty: false,
            covers_paused: false,
            window_title: "jpdf".to_string(),
            tab_drag: None,
            zoom_focus: None,
            popout_ui: HashMap::new(),
            books: Vec::new(),
            missing_books: HashSet::new(),
            covers,
            cover_textures: HashMap::new(),
            covers_requested: HashSet::new(),
            covers_failed: HashSet::new(),
            home_page: HomePage::Library,
            drawer_open: false,
            fullscreen: false,
            toast,
            initial_file,
            open_menu: None,
            page_input: None,
            bookmark_drag: false,
            update_state,
            update_tx,
            update_rx,
            update_busy: false,
            update_dialog: None,
            pending_update_offer: None,
            startup_notes_at,
            startup_check_at,
            update_closing: false,
            logo_dark,
            logo_light,
            icon_dark: Arc::new(icon::app_icon_variant(icon::Variant::Dark)),
            icon_light: Arc::new(icon::app_icon_variant(icon::Variant::Light)),
            window_icon_dark: None,
        };
        app.refresh_books();
        app.restore_workspace();
        app.sync_covers();
        app
    }

    /// Logo texture matching the active theme (inverted tile in light mode).
    fn logo(&self, dark: bool) -> &TextureHandle {
        if dark { &self.logo_dark } else { &self.logo_light }
    }

    fn refresh_books(&mut self) {
        self.books = self.storage.books();
        self.missing_books = self
            .books
            .iter()
            .filter(|book| !Path::new(&book.path).exists())
            .map(|book| book.id)
            .collect();
        let ids: HashSet<i64> = self.books.iter().map(|book| book.id).collect();
        self.cover_textures.retain(|id, _| ids.contains(id));
        self.covers_requested.retain(|id| ids.contains(id));
        self.covers_failed.retain(|id| ids.contains(id));
        // Queue the first render of any new cover only while no viewer is
        // showing; background covers must not compete with page renders.
        if !self.covers_paused {
            for book in &self.books {
                if !self.missing_books.contains(&book.id)
                    && !self.covers_requested.contains(&book.id)
                    && self.covers_requested.insert(book.id)
                {
                    self.covers.request(book.id, &book.path);
                }
            }
        }
    }

    fn set_toast(&mut self, message: impl Into<String>) {
        self.toast = Some((message.into(), Instant::now()));
    }

    // ---------------------------------------------------------------------
    // Opening / closing documents
    // ---------------------------------------------------------------------

    fn open_dialog(&mut self, ctx: &egui::Context) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("PDF documents", &["pdf"])
            .set_title("Open PDF")
            .pick_file()
        {
            self.open_path(ctx, &path);
        }
    }

    fn open_path(&mut self, ctx: &egui::Context, path: &Path) {
        match self.create_tab_for_path(path, None) {
            Ok(tab) => {
                self.insert_new_tab(tab);
                self.show_library = false;
                self.home_page = HomePage::Library;
                self.drawer_open = false;
                self.open_menu = None;
                self.page_input = None;
                self.workspace_dirty = true;
                self.refresh_books();
                ctx.request_repaint();
            }
            Err(message) => self.set_toast(message),
        }
    }

    /// Build the default view config for a freshly opened tab from settings
    /// and the book's remembered view.
    fn view_config_for(&self, record: &BookRecord, had_book: bool) -> ViewerConfig {
        let page_count = record.page_count.max(1);
        let initial_page = if self.settings.resume_last_position && had_book {
            record.last_page
        } else {
            1
        }
        .clamp(1, page_count);
        let remember = self.settings.remember_view && had_book;
        let (zoom, layout, rotation) = if remember {
            (record.zoom, record.layout, record.rotation)
        } else {
            (
                self.settings.default_zoom_mode(),
                self.settings.default_layout,
                Rotation::ZERO,
            )
        };
        ViewerConfig {
            zoom,
            layout,
            rotation,
            initial_page,
        }
    }

    /// Create a tab for `path`. Reuses the shared in-memory `Document` when
    /// the PDF is already open (no extra read, probe, engine generation or
    /// cache); otherwise loads it once and registers its engine generation.
    fn create_tab_for_path(
        &mut self,
        path: &Path,
        restore_view: Option<ViewerConfig>,
    ) -> Result<Tab, String> {
        let normalized = crate::storage::normalize_path(path);
        if let Some(doc) = self.documents.get(&normalized).cloned() {
            let (title, page_count) = {
                let doc_ref = doc.borrow();
                (doc_ref.title.clone(), doc_ref.page_count)
            };
            let had_book = self.storage.book_by_path(&normalized).is_some();
            let record = self
                .storage
                .touch_book(&normalized, &title, page_count)
                .map_err(|error| format!("Couldn't update the library database: {error}"))?;
            let config =
                restore_view.unwrap_or_else(|| self.view_config_for(&record, had_book));
            let viewer = Viewer::new(doc.clone(), config);
            return Ok(Tab { doc, viewer });
        }

        let raw =
            std::fs::read(path).map_err(|error| format!("Couldn't read {}: {error}", path.display()))?;
        if raw.is_empty() {
            return Err(format!("{} is empty.", path.display()));
        }
        let bytes = Arc::new(raw);
        let info = engine::probe(&bytes)?;
        let page_count = info.page_count();
        let title = crate::storage::title_from_path(&normalized);
        let had_book = self.storage.book_by_path(&normalized).is_some();
        let record = self
            .storage
            .touch_book(&normalized, &title, page_count)
            .map_err(|error| format!("Couldn't update the library database: {error}"))?;
        let config = restore_view.unwrap_or_else(|| self.view_config_for(&record, had_book));
        let annotations = self.storage.annotations_for_book(record.id);
        let generation = self.engine.open_document(bytes);
        let doc = Rc::new(RefCell::new(Document::new(
            generation,
            &record,
            info,
            annotations,
        )));
        self.documents.insert(normalized, doc.clone());
        let viewer = Viewer::new(doc.clone(), config);
        Ok(Tab { doc, viewer })
    }

    /// Insert a newly created tab into the active main pane (creating the root
    /// pane when the main workspace is empty).
    fn insert_new_tab(&mut self, tab: Tab) -> TabId {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.insert(id, tab);
        let placed = if self.workspace.is_empty() {
            false
        } else if let Some(active) = self.workspace.active_pane() {
            self.workspace.add_tab(active, id, None)
        } else {
            false
        };
        if !placed {
            let pane = self.next_pane_id;
            self.next_pane_id += 1;
            self.workspace.set_root_pane(pane, id);
        }
        self.zoom_focus = Some(id);
        self.workspace_dirty = true;
        id
    }

    /// Close a tab anywhere in the main workspace or a pop-out window. When
    /// the document's last tab closes, release its engine generation and
    /// shared in-memory document (textures/marks/text caches included).
    fn close_tab(&mut self, tab_id: TabId) {
        let Some(tab) = self.tabs.remove(&tab_id) else {
            return;
        };
        if self.zoom_focus == Some(tab_id) {
            self.zoom_focus = None;
        }
        self.workspace.remove_tab(tab_id);
        let doc = tab.doc.clone();
        drop(tab);
        // Registry + this local clone are the only remaining references when
        // no other tab/pop-out/viewer still shows this PDF.
        if Rc::strong_count(&doc) <= 2 {
            let generation = doc.borrow().generation;
            self.documents.retain(|_, d| !Rc::ptr_eq(d, &doc));
            self.engine.close_generation(generation);
        }
        self.workspace_dirty = true;
        self.open_menu = None;
        self.page_input = None;
        if self.workspace.is_empty() {
            self.show_library = true;
            self.home_page = HomePage::Library;
            self.drawer_open = false;
        }
        let live_popouts: HashSet<PopoutId> =
            self.workspace.popouts.iter().map(|p| p.id).collect();
        self.popout_ui.retain(|id, _| live_popouts.contains(id));
    }

    fn close_popout(&mut self, popout_id: PopoutId) {
        let Some(popout) = self.workspace.popout(popout_id).cloned() else {
            return;
        };
        for tab in popout.tabs {
            self.close_tab(tab);
        }
        self.workspace.remove_popout(popout_id);
        self.popout_ui.remove(&popout_id);
        self.workspace_dirty = true;
    }

    /// Dock every tab of a pop-out back into the main workspace.
    fn dock_popout(&mut self, popout_id: PopoutId) {
        let was_empty = self.workspace.is_empty();
        let candidate = self.next_pane_id;
        let moved = self.workspace.dock_popout(popout_id, candidate);
        if moved.is_empty() {
            return;
        }
        if was_empty {
            self.next_pane_id += 1;
        }
        self.popout_ui.remove(&popout_id);
        self.show_library = false;
        self.workspace_dirty = true;
        self.open_menu = None;
        self.page_input = None;
    }

    /// Move one tab out of a pop-out window into the active main pane.
    fn dock_popout_tab(&mut self, tab: TabId, index: Option<usize>) {
        let was_empty = self.workspace.is_empty();
        self.workspace.remove_tab(tab);
        if was_empty || self.workspace.is_empty() {
            let pane = self.next_pane_id;
            self.next_pane_id += 1;
            self.workspace.set_root_pane(pane, tab);
        } else if let Some(active) = self.workspace.active_pane() {
            self.workspace.add_tab(active, tab, index);
        } else {
            let pane = self.next_pane_id;
            self.next_pane_id += 1;
            self.workspace.set_root_pane(pane, tab);
        }
        // Drop the popout UI state if the pop-out window became empty.
        let live_popouts: HashSet<PopoutId> =
            self.workspace.popouts.iter().map(|p| p.id).collect();
        self.popout_ui.retain(|id, _| live_popouts.contains(id));
        self.show_library = false;
        self.workspace_dirty = true;
        self.open_menu = None;
        self.page_input = None;
    }

    /// Pop a tab out into its own OS window at `(x, y)` with the given size.
    fn popout_tab(
        &mut self,
        tab: TabId,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    ) {
        let popout_id = self.next_popout_id;
        if self
            .workspace
            .popout_tab(tab, popout_id, x, y, width, height)
        {
            self.next_popout_id += 1;
            self.zoom_focus = Some(tab);
            self.workspace_dirty = true;
            self.open_menu = None;
            self.page_input = None;
            if self.workspace.is_empty() {
                self.show_library = true;
                self.home_page = HomePage::Library;
                self.drawer_open = false;
            }
        }
    }

    /// Default pop-out placement: a small cascade off the main window.
    fn popout_tab_default(&mut self, ctx: &egui::Context, tab: TabId) {
        let outer = ctx.input(|i| i.viewport().outer_rect);
        let base = outer.map(|r| r.min).unwrap_or_else(|| pos2(80.0, 80.0));
        let step = (self.workspace.popouts.len() as f32 * 28.0) % 160.0;
        let width = outer.map(|r| r.width()).unwrap_or(1100.0).clamp(640.0, 1100.0);
        let height = outer
            .map(|r| r.height())
            .unwrap_or(760.0)
            .clamp(480.0, 820.0);
        self.popout_tab(tab, base.x + 48.0 + step, base.y + 48.0 + step, width, height);
    }

    /// Persist reading progress, dirty mark pages (shared per document) and
    /// per-tab view state (book memory + workspace restore).
    fn sync_data(&mut self) {
        let keys: Vec<String> = self.documents.keys().cloned().collect();
        for key in keys {
            let Some(doc_rc) = self.documents.get(&key).cloned() else {
                continue;
            };
            let (book_id, dirty) = {
                let mut doc = doc_rc.borrow_mut();
                (doc.book_id, doc.take_dirty_pages())
            };
            for page in dirty {
                let marks: Vec<Annotation> = {
                    let doc = doc_rc.borrow();
                    doc.annotations
                        .iter()
                        .filter(|a| a.page == page)
                        .cloned()
                        .collect()
                };
                match self.storage.replace_page_annotations(book_id, page, &marks) {
                    Ok(()) => doc_rc.borrow_mut().set_saved(),
                    Err(error) => {
                        doc_rc
                            .borrow_mut()
                            .set_save_error(format!("Your marks couldn't be saved: {error}"));
                    }
                }
            }
        }
        let tab_ids = self.all_tab_ids_in_order();
        let mut changed = false;
        for id in tab_ids {
            let Some(tab) = self.tabs.get_mut(&id) else {
                continue;
            };
            let book_id = tab.doc.borrow().book_id;
            if tab.viewer.take_progress_dirty() {
                let _ = self.storage.save_progress(book_id, tab.viewer.page);
                changed = true;
            }
            if tab.viewer.take_view_dirty() {
                let _ = self.storage.save_view(
                    book_id,
                    tab.viewer.zoom,
                    tab.viewer.layout,
                    tab.viewer.rotation,
                );
                changed = true;
            }
        }
        if changed {
            self.workspace_dirty = true;
        }
    }

    fn all_tab_ids_in_order(&self) -> Vec<TabId> {
        let mut ids = self.workspace.all_tabs();
        for popout in &self.workspace.popouts {
            ids.extend(popout.tabs.iter().copied());
        }
        ids
    }

    fn doc_rc_by_generation(&self, generation: u64) -> Option<Rc<RefCell<Document>>> {
        self.documents
            .values()
            .find(|doc| doc.borrow().generation == generation)
            .cloned()
    }

    /// Collect engine results for all open documents. Page bitmaps a view is
    /// no longer waiting for are dropped before GPU upload; finished textures
    /// land in the shared document cache so every tab/pane/window sees them.
    fn drain_engine_results(&mut self, ctx: &egui::Context, budget: usize) {
        for result in self.engine.drain() {
            match result {
                RenderResult::Page {
                    generation,
                    key,
                    result,
                } => {
                    let Some(doc) = self.doc_rc_by_generation(generation) else {
                        continue;
                    };
                    let wanted = doc.borrow().desired_render.contains(&key);
                    if wanted {
                        doc.borrow_mut()
                            .on_page_rendered(ctx, key, result, budget);
                    }
                }
                RenderResult::Text {
                    generation,
                    page,
                    result,
                } => {
                    let Some(doc) = self.doc_rc_by_generation(generation) else {
                        continue;
                    };
                    doc.borrow_mut().on_text_extracted(page, result);
                }
            }
        }
    }

    fn clear_desired_sets(&mut self) {
        for doc in self.documents.values() {
            let mut doc = doc.borrow_mut();
            doc.desired_render.clear();
            doc.desired_text_pages.clear();
        }
    }

    /// Push this frame's desired sets + requests to the engine across all open
    /// documents (each document is the union of every visible view showing it).
    fn dispatch_requests(&mut self) {
        let mut pages: HashSet<(u64, engine::RenderKey)> = HashSet::new();
        let mut texts: HashSet<(u64, usize)> = HashSet::new();
        for doc in self.documents.values() {
            let doc = doc.borrow();
            for key in &doc.desired_render {
                pages.insert((doc.generation, *key));
            }
            for page in &doc.desired_text_pages {
                texts.insert((doc.generation, *page));
            }
        }
        let dropped = self.engine.retain_desired_multi(&pages, &texts);
        for (generation, page) in dropped {
            if let Some(doc) = self.doc_rc_by_generation(generation) {
                doc.borrow_mut().cancel_text_requests(&[page]);
            }
        }
        let ids: Vec<TabId> = self.tabs.keys().copied().collect();
        for id in ids {
            let Some(tab) = self.tabs.get_mut(&id) else {
                continue;
            };
            let generation = tab.doc.borrow().generation;
            let requests = tab.viewer.take_requests();
            for request in requests {
                match request {
                    EngineRequest::Render {
                        key,
                        scale,
                        priority,
                    } => {
                        self.engine
                            .request_render_for(generation, key, scale, priority);
                    }
                    EngineRequest::Text { page, priority } => {
                        self.engine.request_text_for(generation, page, priority);
                    }
                }
            }
        }
    }

    // ---------------------------------------------------------------------
    // Workspace persistence, window title and cover-worker pacing
    // ---------------------------------------------------------------------

    fn workspace_file_path() -> PathBuf {
        crate::storage::data_dir().join("workspace.json")
    }

    fn restore_workspace(&mut self) {
        let Ok(raw) = std::fs::read_to_string(Self::workspace_file_path()) else {
            return;
        };
        let Ok(saved) = serde_json::from_str::<SavedWorkspace>(&raw) else {
            return;
        };
        if saved.version > WORKSPACE_VERSION {
            return;
        }
        let mut restored: HashMap<TabId, Tab> = HashMap::new();
        let mut failed = 0usize;
        for st in saved.tabs {
            if restored.contains_key(&st.id) {
                continue;
            }
            let config = ViewerConfig {
                zoom: st.zoom,
                layout: st.layout,
                rotation: st.rotation,
                initial_page: st.page,
            };
            match self.create_tab_for_path(Path::new(&st.path), Some(config)) {
                Ok(tab) => {
                    restored.insert(st.id, tab);
                }
                Err(_) => failed += 1,
            }
        }
        let mut workspace = saved.workspace;
        let valid: HashSet<TabId> = restored.keys().copied().collect();
        workspace.retain_tabs(&valid);
        let mut referenced = HashSet::new();
        for pane in workspace.panes.values() {
            referenced.extend(pane.tabs.iter().copied());
        }
        for popout in &workspace.popouts {
            referenced.extend(popout.tabs.iter().copied());
        }
        restored.retain(|id, _| referenced.contains(id));
        self.next_tab_id = saved
            .next_tab_id
            .max(restored.keys().copied().max().unwrap_or(0) + 1)
            .max(1);
        self.next_pane_id = saved
            .next_pane_id
            .max(workspace.panes.keys().copied().max().unwrap_or(0) + 1)
            .max(1);
        self.next_popout_id = saved
            .next_popout_id
            .max(workspace.popouts.iter().map(|p| p.id).max().unwrap_or(0) + 1)
            .max(1);
        self.tabs = restored;
        self.workspace = workspace;
        self.zoom_focus = None;
        self.show_library = saved.show_library || self.workspace.is_empty();
        self.workspace_dirty = false;
        if failed > 0 && self.toast.is_none() {
            let noun = if failed == 1 { "tab" } else { "tabs" };
            self.set_toast(format!("Couldn't reopen {failed} saved {noun}."));
        }
    }

    fn save_workspace(&self) {
        let mut tabs: Vec<SavedTab> = self
            .tabs
            .iter()
            .map(|(id, tab)| {
                let doc = tab.doc.borrow();
                SavedTab {
                    id: *id,
                    path: doc.path.clone(),
                    page: tab.viewer.page,
                    zoom: tab.viewer.zoom,
                    layout: tab.viewer.layout,
                    rotation: tab.viewer.rotation,
                }
            })
            .collect();
        tabs.sort_by_key(|tab| tab.id);
        let saved = SavedWorkspace {
            version: WORKSPACE_VERSION,
            workspace: self.workspace.clone(),
            tabs,
            next_tab_id: self.next_tab_id,
            next_pane_id: self.next_pane_id,
            next_popout_id: self.next_popout_id,
            show_library: self.show_library,
        };
        let Ok(json) = serde_json::to_string(&saved) else {
            return;
        };
        let dir = crate::storage::data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("workspace.json");
        let tmp = dir.join(format!("workspace.json.tmp-{}", std::process::id()));
        if std::fs::write(&tmp, json.as_bytes()).is_ok() {
            if std::fs::rename(&tmp, &path).is_err() {
                let _ = std::fs::write(&path, json.as_bytes());
                let _ = std::fs::remove_file(&tmp);
            }
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
    }

    /// Pause background cover rendering while any viewer is showing pages.
    fn sync_covers(&mut self) {
        let reading = (!self.show_library && !self.workspace.is_empty())
            || !self.workspace.popouts.is_empty();
        if reading != self.covers_paused {
            self.covers_paused = reading;
            self.covers.set_paused(reading);
            if !reading {
                self.refresh_books();
            }
        }
    }

    fn sync_window_title(&mut self, ctx: &egui::Context) {
        let desired = if !self.show_library && !self.workspace.is_empty() {
            self.workspace
                .active_tab()
                .and_then(|id| self.tabs.get(&id))
                .map(|tab| format!("{} — jpdf", tab.doc.borrow().title))
                .unwrap_or_else(|| "jpdf".to_string())
        } else {
            "jpdf".to_string()
        };
        if desired != self.window_title {
            self.window_title = desired.clone();
            ctx.send_viewport_cmd(ViewportCommand::Title(desired));
        }
    }

    // ---------------------------------------------------------------------
    // Per-frame housekeeping & shortcuts
    // ---------------------------------------------------------------------

    fn tick(&mut self, ctx: &egui::Context) {
        if self.applied_theme != Some(self.settings.theme) {
            theme::apply(ctx, self.settings.theme);
            self.applied_theme = Some(self.settings.theme);
        }
        if self.update_closing {
            return;
        }

        // Deliver updater work from the background threads.
        while let Ok(event) = self.update_rx.try_recv() {
            self.handle_update_event(ctx, event);
        }
        if self.update_closing {
            return;
        }
        // Launch timers: bundled release notes once per version, then the quiet
        // automatic release check. Both wait while another update dialog is open.
        let now = Instant::now();
        if let Some(at) = self.startup_notes_at {
            if now >= at {
                if self.update_dialog.is_none() {
                    self.startup_notes_at = None;
                    self.show_startup_notes();
                } else {
                    self.startup_notes_at = Some(now + UPDATE_RETRY_DELAY);
                    ctx.request_repaint_after(UPDATE_RETRY_DELAY);
                }
            } else {
                ctx.request_repaint_after(at - now);
            }
        }
        if let Some(at) = self.startup_check_at {
            if now >= at {
                if self.update_busy || self.update_dialog.is_some() {
                    self.startup_check_at = Some(now + UPDATE_RETRY_DELAY);
                    ctx.request_repaint_after(UPDATE_RETRY_DELAY);
                } else {
                    self.startup_check_at = None;
                    self.start_update_check(ctx, false);
                }
            } else {
                ctx.request_repaint_after(at - now);
            }
        }
        if self.pending_update_offer.is_some() {
            if self.update_dialog.is_none() {
                self.show_pending_update_offer();
            } else {
                ctx.request_repaint_after(UPDATE_RETRY_DELAY);
            }
        }

        if let Some((_, at)) = &self.toast {
            if at.elapsed() > Duration::from_millis(5200) {
                self.toast = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(250));
            }
        }

        // Upload finished cover bitmaps.
        let mut finished = Vec::new();
        while let Some(cover) = self.covers.try_recv() {
            finished.push(cover);
        }
        for cover in finished {
            if !self.books.iter().any(|book| book.id == cover.book_id) {
                continue;
            }
            let image = egui::ColorImage::from_rgba_premultiplied(
                [cover.width as usize, cover.height as usize],
                &cover.rgba,
            );
            let handle = ctx.load_texture(
                format!("jpdf-cover-{}", cover.book_id),
                image,
                TextureOptions::LINEAR,
            );
            let aspect = cover.width as f32 / cover.height.max(1) as f32;
            self.cover_textures.insert(cover.book_id, (handle, aspect));
        }

        // Files dropped onto the window open directly.
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter(|file| !file.path().as_os_str().is_empty())
                .map(|file| file.path().to_path_buf())
                .collect()
        });
        if let Some(path) = dropped.into_iter().next() {
            self.open_path(ctx, &path);
        }
        if let Some(path) = self.initial_file.take() {
            self.open_path(ctx, &path);
        }
    }

    // ---------------------------------------------------------------------
    // Update checks, release notes and the in-place self-updater
    // ---------------------------------------------------------------------

    fn show_startup_notes(&mut self) {
        if self.update_state.seen_version.as_deref() == Some(update::APP_VERSION) {
            return;
        }
        let title = if self.update_state.seen_version.is_some() {
            "jpdf updated"
        } else {
            "Welcome to jpdf"
        };
        self.update_dialog = Some(UpdateDialog::WhatsNew {
            title,
            notes: update::bundled_release_notes(),
        });
    }

    /// Run a release check on a background thread. Automatic checks stay quiet
    /// on failure; manual checks report errors and up-to-date release notes.
    fn start_update_check(&mut self, ctx: &egui::Context, manual: bool) {
        if self.update_busy {
            return;
        }
        self.update_busy = true;
        let tx = self.update_tx.clone();
        let wake = ctx.clone();
        std::thread::spawn(move || {
            let event = match update::latest_release() {
                Ok(release) => UpdateEvent::Checked { release, manual },
                Err(message) => UpdateEvent::CheckFailed { message, manual },
            };
            let _ = tx.send(event);
            wake.request_repaint();
        });
    }

    fn handle_update_event(&mut self, ctx: &egui::Context, event: UpdateEvent) {
        match event {
            UpdateEvent::Checked { release, manual } => {
                self.pending_update_offer = Some((release, manual));
                if self.update_dialog.is_none() {
                    self.show_pending_update_offer();
                } else {
                    ctx.request_repaint_after(UPDATE_RETRY_DELAY);
                }
            }
            UpdateEvent::CheckFailed { message, manual } => {
                self.update_busy = false;
                if manual {
                    self.update_dialog = Some(UpdateDialog::Error { message });
                }
                ctx.request_repaint();
            }
            UpdateEvent::DownloadProgress { done, total, speed } => {
                if let Some(UpdateDialog::Downloading {
                    done: current_done,
                    total: current_total,
                    speed: current_speed,
                    ..
                }) = self.update_dialog.as_mut()
                {
                    *current_done = done;
                    *current_total = total;
                    *current_speed = speed;
                }
            }
            UpdateEvent::DownloadFinished { staging } => self.finish_update_download(ctx, staging),
            UpdateEvent::DownloadFailed { message } => {
                self.update_busy = false;
                self.update_dialog = Some(UpdateDialog::Error { message });
                ctx.request_repaint();
            }
        }
    }

    /// Mirror EtherDrop's `_offer_update`: show an available update, the
    /// up-to-date release notes on a manual check, or stay quiet.
    fn show_pending_update_offer(&mut self) {
        let Some((release, manual)) = self.pending_update_offer.take() else {
            return;
        };
        if self.update_dialog.is_some() {
            self.pending_update_offer = Some((release, manual));
            return;
        }
        self.update_busy = false;
        let current = update::version_tuple(update::APP_VERSION).expect("app version is valid");
        let newer = release
            .as_ref()
            .and_then(|release| update::version_tuple(&release.version).ok())
            .is_some_and(|version| version > current);
        if newer {
            if let Some(release) = release {
                self.update_dialog = Some(UpdateDialog::UpdateAvailable { release });
            }
            return;
        }
        if manual {
            let notes = match &release {
                Some(release) if update::version_tuple(&release.version).ok() == Some(current) => {
                    release.notes.clone()
                }
                _ => update::bundled_release_notes(),
            };
            self.update_dialog = Some(UpdateDialog::UpToDate { notes });
        }
    }

    fn start_update_download(&mut self, ctx: &egui::Context, release: &LatestRelease) {
        let Some(asset) = release.asset.clone() else {
            self.update_busy = false;
            self.update_dialog = Some(UpdateDialog::Error {
                message: format!(
                    "The latest release does not contain {} yet.",
                    update::RELEASE_ASSET
                ),
            });
            return;
        };
        let version = release.version.clone();
        self.update_dialog = Some(UpdateDialog::Downloading {
            version,
            done: 0,
            total: asset.size,
            speed: 0.0,
        });
        self.update_busy = true;
        let tx = self.update_tx.clone();
        let wake = ctx.clone();
        std::thread::spawn(move || {
            let progress_tx = tx.clone();
            let progress_wake = wake.clone();
            let event = match std::env::current_exe() {
                Err(error) => UpdateEvent::DownloadFailed {
                    message: format!("Couldn't locate the running jpdf.exe: {error}"),
                },
                Ok(exe) => {
                    match update::download_update(&asset, &exe, move |progress: DownloadProgress| {
                        let _ = progress_tx.send(UpdateEvent::DownloadProgress {
                            done: progress.done,
                            total: progress.total,
                            speed: progress.speed,
                        });
                        progress_wake.request_repaint();
                    }) {
                        Ok(staging) => UpdateEvent::DownloadFinished { staging },
                        Err(message) => UpdateEvent::DownloadFailed { message },
                    }
                }
            };
            let _ = tx.send(event);
            wake.request_repaint();
        });
    }

    fn finish_update_download(&mut self, ctx: &egui::Context, staging: PathBuf) {
        let version = match &self.update_dialog {
            Some(UpdateDialog::Downloading { version, .. }) => version.clone(),
            _ => update::APP_VERSION.to_string(),
        };
        let launched = match std::env::current_exe() {
            Ok(exe) => update::launch_updater(&staging, &exe, &version),
            Err(error) => Err(format!("Couldn't locate the running jpdf.exe: {error}")),
        };
        match launched {
            Ok(()) => {
                // The hidden PowerShell script waits for this process to exit,
                // swaps jpdf.exe, cleans the staging folder and restarts jpdf.
                self.update_closing = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
                ctx.request_repaint();
            }
            Err(message) => {
                let _ = std::fs::remove_dir_all(&staging);
                self.update_busy = false;
                self.update_dialog = Some(UpdateDialog::Error { message });
                ctx.request_repaint();
            }
        }
    }

    /// Close a closable update dialog; dismissing release notes acknowledges
    /// the installed version (`seen_version` in `updates.json`), as in EtherDrop.
    fn close_update_dialog(&mut self) {
        let acknowledge = matches!(
            self.update_dialog,
            Some(UpdateDialog::UpToDate { .. }) | Some(UpdateDialog::WhatsNew { .. })
        );
        self.update_dialog = None;
        if acknowledge {
            self.update_state.seen_version = Some(update::APP_VERSION.to_string());
            let _ = update::save_update_state(&self.update_state);
        }
    }

    fn update_dialog_ui(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some(dialog) = self.update_dialog.clone() else {
            return;
        };
        let mut close_requested = false;
        let mut download_release: Option<LatestRelease> = None;
        let modal = egui::Modal::new(Id::unique("jpdf-update-modal"))
            .backdrop_color(pal.scrim)
            .frame(
                Frame::NONE
                    .fill(pal.surface)
                    .stroke(Stroke::new(1.0, pal.hairline))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::same(24))
                    .shadow(popover_shadow(pal)),
            )
            .show(ctx, |ui| {
                ui.set_width(560.0);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                match &dialog {
                    UpdateDialog::UpdateAvailable { release } => {
                        update_dialog_header(ui, pal, "Update available", &mut close_requested);
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!(
                                "jpdf {} · Installed v{}",
                                release.version,
                                update::APP_VERSION
                            ))
                            .font(fonts::ui(12.5))
                            .color(pal.muted),
                        );
                        ui.add_space(16.0);
                        update_notes_well(ui, pal, &release.notes);
                        ui.add_space(12.0);
                        ui.label(
                            RichText::new(
                                "jpdf will close briefly, install the update, and reopen.",
                            )
                            .font(fonts::ui(12.5))
                            .color(pal.muted),
                        );
                        ui.add_space(18.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if button(
                                ui,
                                pal,
                                "Download & restart",
                                None,
                                ButtonKind::Primary,
                                true,
                                0.0,
                            )
                            .clicked()
                            {
                                download_release = Some(release.clone());
                            }
                            ui.add_space(8.0);
                            if button(ui, pal, "Not now", None, ButtonKind::Ghost, true, 0.0)
                                .clicked()
                            {
                                close_requested = true;
                            }
                        });
                    }
                    UpdateDialog::Downloading {
                        done, total, speed, ..
                    } => {
                        ui.label(
                            RichText::new("Updating jpdf")
                                .font(fonts::ui_medium(22.0))
                                .color(pal.ink),
                        );
                        ui.add_space(20.0);
                        ui.label(
                            RichText::new(format!(
                                "{:.1} / {:.1} MB · {:.1} MB/s",
                                *done as f64 / 1_000_000.0,
                                *total as f64 / 1_000_000.0,
                                *speed / 1_000_000.0
                            ))
                            .font(fonts::ui_medium(13.0))
                            .color(pal.ink),
                        );
                        ui.add_space(10.0);
                        let fraction = if *total > 0 {
                            (*done as f32 / *total as f32).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        update_progress_bar(ui, pal, fraction);
                        ui.add_space(12.0);
                        ui.label(
                            RichText::new("jpdf will restart when the download finishes.")
                                .font(fonts::ui(12.5))
                                .color(pal.muted),
                        );
                    }
                    UpdateDialog::UpToDate { notes } => {
                        update_dialog_header(ui, pal, "You're up to date", &mut close_requested);
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!("What's new in jpdf {}", update::APP_VERSION))
                                .font(fonts::ui(12.5))
                                .color(pal.muted),
                        );
                        ui.add_space(16.0);
                        update_notes_well(ui, pal, notes);
                        ui.add_space(18.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if button(ui, pal, "Continue", None, ButtonKind::Primary, true, 0.0)
                                .clicked()
                            {
                                close_requested = true;
                            }
                        });
                    }
                    UpdateDialog::WhatsNew { title, notes } => {
                        update_dialog_header(ui, pal, title, &mut close_requested);
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!("What's new in jpdf {}", update::APP_VERSION))
                                .font(fonts::ui(12.5))
                                .color(pal.muted),
                        );
                        ui.add_space(16.0);
                        update_notes_well(ui, pal, notes);
                        ui.add_space(18.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if button(ui, pal, "Continue", None, ButtonKind::Primary, true, 0.0)
                                .clicked()
                            {
                                close_requested = true;
                            }
                        });
                    }
                    UpdateDialog::Error { message } => {
                        update_dialog_header(ui, pal, "Couldn't update jpdf", &mut close_requested);
                        ui.add_space(12.0);
                        ui.label(
                            RichText::new(message.as_str())
                                .font(fonts::ui(13.0))
                                .color(pal.text),
                        );
                        ui.add_space(18.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if button(ui, pal, "Done", None, ButtonKind::Primary, true, 0.0)
                                .clicked()
                            {
                                close_requested = true;
                            }
                        });
                    }
                }
            });
        let modal_should_close = modal.should_close();
        if let Some(release) = download_release {
            self.start_update_download(ctx, &release);
            return;
        }
        if dialog.closable() && (close_requested || modal_should_close) {
            self.close_update_dialog();
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        // Update dialogs own the keyboard while open; only Esc on closable
        // dialogs does anything (and closing release notes acknowledges it).
        if self.update_dialog.is_some() {
            if self.update_dialog.as_ref().is_some_and(UpdateDialog::closable)
                && ctx.input(|i| i.key_pressed(Key::Escape))
            {
                self.close_update_dialog();
            }
            return;
        }
        let wants_keyboard = ctx.egui_wants_keyboard_input();
        if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::O))) {
            self.open_dialog(ctx);
            return;
        }
        if !wants_keyboard && ctx.input(|i| i.key_pressed(Key::F11)) {
            let _ = self.handle_cmd(ctx, AppCmd::ToggleFullscreen);
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            if self.page_input.is_some() {
                self.page_input = None;
            } else if self.open_menu.is_some() {
                // The popup closes itself on Escape; keep our state in sync.
                self.open_menu = None;
            } else if !self.bookmark_drag {
                let workspace_visible = !self.show_library && !self.workspace.is_empty();
                if !workspace_visible {
                    if self.home_page == HomePage::Settings {
                        self.home_page = HomePage::Library;
                    }
                } else if let Some(tab_id) = self.workspace.active_tab()
                    && let Some(tab) = self.tabs.get_mut(&tab_id)
                {
                    if tab.viewer.has_note_popover() {
                        tab.viewer.close_note_popover();
                    } else if self.fullscreen {
                        self.fullscreen = false;
                        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
                    } else {
                        tab.viewer.clear_selection();
                    }
                }
            }
        }
        if wants_keyboard || self.open_menu.is_some() {
            return;
        }
        if self.show_library || self.workspace.is_empty() {
            return;
        }
        if let Some(action) = consume_zoom_shortcuts(ctx) {
            self.apply_zoom_action(action);
        }
        let Some(tab_id) = self.workspace.active_tab() else {
            return;
        };
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            viewer_shortcuts(ctx, &mut tab.viewer);
        }
    }

    fn apply_zoom_action(&mut self, action: ZoomAction) {
        apply_zoom_action_to_tabs(&mut self.tabs, self.zoom_focus, action);
    }

    fn apply_zoom_factor(&mut self, factor: f32) {
        apply_zoom_factor_to_tabs(&mut self.tabs, self.zoom_focus, factor);
    }

    fn handle_cmd(&mut self, ctx: &egui::Context, cmd: AppCmd) {
        match cmd {
            AppCmd::OpenDialog => self.open_dialog(ctx),
            AppCmd::OpenBook(path) => self.open_path(ctx, &path),
            AppCmd::Home => {
                // Keep tabs and pop-outs alive; just show the library shell.
                self.show_library = true;
                self.home_page = HomePage::Library;
                self.zoom_focus = None;
                self.drawer_open = false;
                self.open_menu = None;
                self.page_input = None;
                self.workspace_dirty = true;
                self.refresh_books();
            }
            AppCmd::ShowWorkspace => {
                if !self.workspace.is_empty() {
                    self.show_library = false;
                    self.open_menu = None;
                    self.page_input = None;
                    self.workspace_dirty = true;
                }
            }
            AppCmd::RemoveBook(id) => {
                if let Err(error) = self.storage.remove_book(id) {
                    self.set_toast(format!("Couldn't remove the book: {error}"));
                } else {
                    // Removing a book from the library also closes any tabs
                    // showing it (library removal only used to be reachable
                    // with no viewer open).
                    let tab_ids: Vec<TabId> = self
                        .tabs
                        .iter()
                        .filter(|(_, tab)| tab.doc.borrow().book_id == id)
                        .map(|(tab_id, _)| *tab_id)
                        .collect();
                    for tab_id in tab_ids {
                        self.close_tab(tab_id);
                    }
                }
                self.refresh_books();
            }
            AppCmd::ToggleFullscreen => {
                self.fullscreen = !self.fullscreen;
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(self.fullscreen));
            }
        }
    }

    // ---------------------------------------------------------------------
    // Viewer chrome: top bar, tool rail, marks drawer, status bar
    // ---------------------------------------------------------------------

    fn topbar_ui(ui: &mut Ui, pal: &Palette, params: TopbarParams<'_>) -> TopbarResult {
        let TopbarParams {
            viewer,
            page_input,
            open_menu,
            drawer_open,
            fullscreen,
            logo_dark,
            logo_light,
            popout,
            id_salt,
        } = params;
        let mut result = TopbarResult::default();
        let logo_texture = if pal.dark { logo_dark } else { logo_light };

        let bar = ui.max_rect();
        let cy = bar.center().y;
        let left_x = bar.min.x + 10.0;
        let base = Id::unique(("jpdf-topbar", id_salt));

        // ---- Wordmark: returns to the library (main window only) ----
        let mut divider_x: Option<f32> = None;
        let mut title_x = bar.min.x + 12.0;
        if !popout {
            let wm_icon = 20.0;
            let wm_text_w = text_width(ui, "jpdf", fonts::ui_bold(20.0));
            let wm_rect = Rect::from_min_size(
                pos2(left_x, cy - 16.0),
                vec2(6.0 + wm_icon + 7.0 + wm_text_w + 8.0, 32.0),
            );
            let wm = ui.interact(wm_rect, base.with("wordmark"), Sense::click());
            {
                let painter = ui.painter().with_clip_rect(ui.clip_rect());
                if wm.hovered() {
                    painter.rect_filled(wm_rect, CornerRadius::same(4), pal.hover);
                }
                paint_wordmark(
                    &painter,
                    logo_texture,
                    wm_rect.min.x + 6.0,
                    cy,
                    wm_icon,
                    20.0,
                    pal.ink,
                );
            }
            if wm.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            let wm = wm.on_hover_text("Back to library");
            if wm.clicked() {
                result.cmd = Some(AppCmd::Home);
            }
            let div_x = wm_rect.max.x + 6.0;
            divider_x = Some(div_x);
            title_x = div_x + 10.0;
        }

        // ---- Right cluster metrics (undo/redo + zoom + Marks when present) ----
        let zoom_w = 108.0_f32;
        let history_w = 30.0 + 2.0 + 30.0;
        let history_gap = 13.0;
        let (marks_count, title, path) = {
            let doc = viewer.doc.borrow();
            (
                doc.annotations.len(),
                doc.title.clone(),
                doc.path.clone(),
            )
        };
        let show_marks = marks_count > 0 && !popout;
        let marks_w = if show_marks {
            toolbar_button_width(ui, "Marks", Some(Icon::Bookmark), Some(marks_count))
        } else {
            0.0
        };
        let marks_gap = if show_marks { 17.0 } else { 0.0 };
        let right_total = history_w + history_gap + zoom_w + marks_gap + marks_w;
        let right_start = bar.max.x - 10.0 - right_total;

        // ---- Centre cluster metrics (previous + page label/field + next) ----
        let prev_w = 30.0_f32;
        let next_w = 30.0_f32;
        let inner_gap = 2.0_f32;
        let page_font = fonts::ui_medium(13.5);
        let of_font = fonts::ui(12.5);
        let page_text = viewer.page.to_string();
        let of_text = format!(" / {}", viewer.page_count());
        let page_w = text_width(ui, &page_text, page_font.clone());
        let of_w = text_width(ui, &of_text, of_font.clone());
        let label_w = (page_w + of_w + 16.0).max(64.0);
        let field_w = (page_w + 34.0).max(52.0);
        let center_body_w = if page_input.is_some() { field_w + 4.0 + of_w } else { label_w };
        let center_w = prev_w + inner_gap + center_body_w + inner_gap + next_w;
        let center_x0 = bar.center().x - center_w * 0.5;

        // ---- Divider + book title (truncated before the centre cluster) ----
        let title_max =
            ((center_x0 - 14.0) - title_x).clamp(0.0, if popout { 420.0 } else { 280.0 });
        {
            let painter = ui.painter().with_clip_rect(ui.clip_rect());
            if let Some(div_x) = divider_x {
                painter.line_segment(
                    [pos2(div_x, cy - 10.0), pos2(div_x, cy + 10.0)],
                    Stroke::new(1.0, pal.hairline),
                );
            }
            if title_max >= 48.0 {
                paint_truncated(
                    &painter,
                    pos2(title_x, cy - 9.0),
                    title_max,
                    &title,
                    fonts::ui_medium(14.0),
                    pal.ink,
                );
            }
        }
        if title_max >= 48.0 {
            let title_rect = Rect::from_min_size(pos2(title_x, cy - 14.0), vec2(title_max, 28.0));
            let title_resp = ui.interact(title_rect, base.with("title"), Sense::hover());
            let _ = title_resp.on_hover_text(format!("{}\n{}", title, path));
        }

        // ---- Centre paginator ----
        let prev_rect = Rect::from_min_size(pos2(center_x0, cy - 15.0), vec2(prev_w, 30.0));
        {
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(prev_rect)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            if icon_button(
                &mut child,
                pal,
                Icon::ChevronLeft,
                "Previous page (←)",
                false,
                viewer.page > 1,
            )
            .clicked()
            {
                viewer.previous_page();
            }
        }
        let body_x = center_x0 + prev_w + inner_gap;
        let body_rect = Rect::from_min_size(pos2(body_x, cy - 13.0), vec2(center_body_w, 26.0));
        let mut finish_input: Option<Option<usize>> = None;
        if let Some(input) = page_input.as_mut() {
            let field_rect = Rect::from_min_size(pos2(body_x, cy - 13.0), vec2(field_w, 26.0));
            {
                let painter = ui.painter().with_clip_rect(ui.clip_rect());
                painter.rect_filled(field_rect, CornerRadius::same(4), pal.input_bg);
                painter.rect_stroke(
                    field_rect.shrink(0.5),
                    CornerRadius::same(4),
                    Stroke::new(1.0, pal.accent),
                    StrokeKind::Inside,
                );
            }
            let inner = field_rect.shrink2(vec2(4.0, 3.0));
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(inner)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            let edit_id = base.with("page-input");
            let response = child.add(
                egui::TextEdit::singleline(&mut input.text)
                    .id(edit_id)
                    .font(page_font.clone())
                    .text_color(pal.ink)
                    .frame(Frame::NONE)
                    .align(Align2::CENTER_CENTER)
                    .desired_width(inner.width())
                    .margin(Margin::same(0)),
            );
            if input.fresh > 0 {
                response.request_focus();
                if input.fresh == 2 {
                    // Select the current page number so typing replaces it.
                    let mut state =
                        egui::text_edit::TextEditState::load(ui.ctx(), edit_id).unwrap_or_default();
                    state.cursor.set_char_range(Some(egui::text::CCursorRange::select_all_str(
                        &input.text,
                    )));
                    state.store(ui.ctx(), edit_id);
                }
                input.fresh -= 1;
            }
            let enter = response.has_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if enter || response.lost_focus() {
                let parsed = input
                    .text
                    .trim()
                    .parse::<usize>()
                    .ok()
                    .map(|page| page.clamp(1, viewer.page_count()));
                finish_input = Some(parsed);
            }
            let painter = ui.painter().with_clip_rect(ui.clip_rect());
            painter.text(
                pos2(field_rect.max.x + 4.0, cy),
                Align2::LEFT_CENTER,
                &of_text,
                of_font.clone(),
                pal.muted,
            );
        } else {
            let response = ui.interact(body_rect, base.with("page-label"), Sense::click());
            {
                let painter = ui.painter().with_clip_rect(ui.clip_rect());
                if response.hovered() {
                    painter.rect_filled(body_rect, CornerRadius::same(4), pal.hover);
                }
                // Center the page/total pair inside the label (and between the
                // chevrons), even when the minimum hit width is wider than the text.
                let content_w = page_w + of_w;
                let text_x = body_rect.center().x - content_w * 0.5;
                painter.text(
                    pos2(text_x, cy),
                    Align2::LEFT_CENTER,
                    &page_text,
                    page_font.clone(),
                    pal.ink,
                );
                painter.text(
                    pos2(text_x + page_w, cy),
                    Align2::LEFT_CENTER,
                    &of_text,
                    of_font.clone(),
                    pal.muted,
                );
            }
            if response.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if response
                .on_hover_text("Go to page: click to type a page number")
                .clicked()
            {
                *page_input = Some(PageInput {
                    text: viewer.page.to_string(),
                    fresh: 2,
                });
            }
        }
        if let Some(parsed) = finish_input {
            if let Some(page) = parsed {
                viewer.go_to_page(page);
            }
            *page_input = None;
        }
        let next_x = body_x + center_body_w + inner_gap;
        let next_rect = Rect::from_min_size(pos2(next_x, cy - 15.0), vec2(next_w, 30.0));
        {
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(next_rect)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            if icon_button(
                &mut child,
                pal,
                Icon::ChevronRight,
                "Next page (→)",
                false,
                viewer.page < viewer.page_count(),
            )
            .clicked()
            {
                viewer.next_page();
            }
        }

        // ---- Right cluster: undo/redo | zoom | Marks (once marks exist) ----
        let history_rect = Rect::from_min_size(pos2(right_start, cy - 15.0), vec2(history_w, 30.0));
        {
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(history_rect)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            if icon_button(
                &mut child,
                pal,
                Icon::Undo,
                "Undo (Ctrl+Z)",
                false,
                viewer.can_undo(),
            )
            .clicked()
            {
                viewer.undo();
            }
            child.add_space(2.0);
            if icon_button(
                &mut child,
                pal,
                Icon::Redo,
                "Redo (Ctrl+Y)",
                false,
                viewer.can_redo(),
            )
            .clicked()
            {
                viewer.redo();
            }
        }
        let zoom_rect = Rect::from_min_size(
            pos2(right_start + history_w + history_gap, cy - 15.0),
            vec2(zoom_w, 30.0),
        );
        let (zoom_hit, pct_resp) = zoom_cluster(ui, pal, zoom_rect, base.with("zoom"), viewer);
        match zoom_hit {
            Some(ZoomHit::Out) => result.zoom = Some(ZoomAction::ZoomOut),
            Some(ZoomHit::In) => result.zoom = Some(ZoomAction::ZoomIn),
            Some(ZoomHit::Menu) => {
                *open_menu = if *open_menu == Some(MenuId::Zoom) {
                    None
                } else {
                    Some(MenuId::Zoom)
                };
            }
            None => {}
        }
        {
            let painter = ui.painter().with_clip_rect(ui.clip_rect());
            let div_hist = history_rect.max.x + 6.0;
            painter.line_segment(
                [pos2(div_hist, cy - 10.0), pos2(div_hist, cy + 10.0)],
                Stroke::new(1.0, pal.hairline),
            );
        }
        if show_marks {
            {
                let painter = ui.painter().with_clip_rect(ui.clip_rect());
                let div2 = zoom_rect.max.x + 8.5;
                painter.line_segment(
                    [pos2(div2, cy - 10.0), pos2(div2, cy + 10.0)],
                    Stroke::new(1.0, pal.hairline),
                );
            }
            let marks_rect = Rect::from_min_size(pos2(zoom_rect.max.x + 17.0, cy - 15.0), vec2(marks_w, 30.0));
            let marks_tip = if *drawer_open {
                "Hide marks"
            } else {
                "Show highlights, notes and drawings"
            };
            if toolbar_button(
                ui,
                pal,
                marks_rect,
                base.with("marks"),
                Some(Icon::Bookmark),
                "Marks",
                Some(marks_count),
                *drawer_open,
                marks_tip,
            )
            .clicked()
            {
                *drawer_open = !*drawer_open;
            }
        }

        // ---- Zoom menu (with Full screen) ----
        if let Some(MenuId::Zoom) = *open_menu {
            let menu_w = 200.0;
            let mut open = true;
            let mut picked = false;
            Popup::from_response(&pct_resp)
                .open_bool(&mut open)
                .kind(PopupKind::Menu)
                .layout(Layout::top_down_justified(Align::Min))
                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                .align(RectAlign::BOTTOM_END)
                .gap(6.0)
                .width(menu_w)
                .frame(popover_frame(pal))
                .show(|ui| {
                    ui.set_width(menu_w - 12.0);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let at_100 =
                        matches!(viewer.zoom, ZoomMode::Custom(scale) if (scale - 1.0).abs() < 0.005);
                    if menu_item(
                        ui,
                        pal,
                        Some(Icon::FitWidth),
                        "Fit width",
                        None,
                        Some(viewer.zoom == ZoomMode::Width),
                    )
                    .clicked()
                    {
                        result.zoom = Some(ZoomAction::FitWidth);
                        picked = true;
                    }
                    if menu_item(
                        ui,
                        pal,
                        Some(Icon::FitHeight),
                        "Fit height",
                        None,
                        Some(viewer.zoom == ZoomMode::Height),
                    )
                    .clicked()
                    {
                        result.zoom = Some(ZoomAction::FitHeight);
                        picked = true;
                    }
                    if menu_item(ui, pal, Some(Icon::Square), "Actual size (100%)", None, Some(at_100))
                        .clicked()
                    {
                        result.zoom = Some(ZoomAction::ActualSize);
                        picked = true;
                    }
                    menu_divider(ui, pal);
                    if menu_item(ui, pal, Some(Icon::Plus), "Zoom in", None, None).clicked() {
                        result.zoom = Some(ZoomAction::ZoomIn);
                        picked = true;
                    }
                    if menu_item(ui, pal, Some(Icon::Minus), "Zoom out", None, None).clicked() {
                        result.zoom = Some(ZoomAction::ZoomOut);
                        picked = true;
                    }
                    menu_divider(ui, pal);
                    let (fs_icon, fs_label) = if *fullscreen {
                        (Icon::ExitFullscreen, "Exit full screen")
                    } else {
                        (Icon::Fullscreen, "Full screen")
                    };
                    if menu_item(ui, pal, Some(fs_icon), fs_label, Some("F11"), None).clicked() {
                        result.cmd = Some(AppCmd::ToggleFullscreen);
                        picked = true;
                    }
                });
            if picked {
                open = false;
            }
            *open_menu = if open { Some(MenuId::Zoom) } else { None };
        }

        result
    }

    fn rail_ui(
        ui: &mut Ui,
        pal: &Palette,
        viewer: &mut Viewer,
        multiple: bool,
        bookmark_drag: &mut bool,
    ) {
        let rail = ui.max_rect();
        let cx = rail.center().x;
        let base = Id::unique("jpdf-rail");
        let mut y = rail.min.y + 10.0;
        for tool in [Tool::Select, Tool::Note, Tool::Marker] {
            let rect = Rect::from_min_size(pos2(cx - 18.0, y), Vec2::splat(36.0));
            if rail_button(
                ui,
                pal,
                rect,
                base.with(("tool", tool.label())),
                tool.icon(),
                tool.tooltip(),
                viewer.tool == tool,
            )
            .clicked()
            {
                viewer.set_tool(tool);
            }
            y += 40.0;
        }
        y += 2.0;
        {
            let painter = ui.painter().with_clip_rect(ui.clip_rect());
            painter.hline(
                (cx - 12.0)..=(cx + 12.0),
                y.round() + 0.5,
                Stroke::new(1.0, pal.hairline_soft),
            );
        }
        y += 13.0;
        // Bookmark button: click toggles the current page, drag drops on a page.
        {
            let rect = Rect::from_min_size(pos2(cx - 18.0, y), Vec2::splat(36.0));
            let response = ui.interact(rect, base.with("bookmark"), Sense::click_and_drag());
            let active = viewer.has_bookmark(viewer.page);
            let dragging = *bookmark_drag;
            let hovered = response.hovered() || dragging;
            let painter = ui.painter().with_clip_rect(ui.clip_rect());
            let radius = CornerRadius::same(4);
            let fg = if active {
                painter.rect_filled(rect, radius, pal.accent_soft);
                let bar = Rect::from_min_size(
                    pos2(rect.min.x - 6.0, rect.center().y - 9.0),
                    vec2(2.0, 18.0),
                );
                painter.rect_filled(bar, CornerRadius::same(1), pal.accent);
                pal.accent_text
            } else if dragging {
                painter.rect_filled(rect, radius, pal.pressed);
                pal.ink
            } else if hovered {
                painter.rect_filled(rect, radius, pal.hover);
                pal.ink
            } else {
                pal.text
            };
            paint_icon(
                &painter,
                Rect::from_center_size(rect.center(), Vec2::splat(18.0)),
                Icon::Bookmark,
                fg,
                1.65,
            );
            if response.hovered() || dragging {
                ui.ctx().set_cursor_icon(if dragging {
                    CursorIcon::Grabbing
                } else {
                    CursorIcon::PointingHand
                });
            }
            let response = if !dragging {
                let tip = if active {
                    "Remove bookmark"
                } else {
                    "Bookmark this page"
                };
                response.on_hover_text(tip)
            } else {
                response
            };
            if response.clicked() {
                viewer.bookmark_page(viewer.page, multiple, true);
            }
            if response.drag_started() {
                *bookmark_drag = true;
            }
            if *bookmark_drag && !ui.input(|i| i.pointer.primary_down()) {
                if let Some(pos) = ui.input(|i| i.pointer.latest_pos()) {
                    viewer.bookmark_page_at(pos, multiple);
                }
                *bookmark_drag = false;
            }
            y += 40.0;
        }
        y += 2.0;
        {
            let painter = ui.painter().with_clip_rect(ui.clip_rect());
            painter.hline(
                (cx - 12.0)..=(cx + 12.0),
                y.round() + 0.5,
                Stroke::new(1.0, pal.hairline_soft),
            );
        }
        y += 13.0;
        // Colour dots for the active annotation tool only.
        let palette: Option<(&'static [MarkColor], MarkColor, &'static str)> = match viewer.tool {
            Tool::Note => Some((MarkColor::note_palette(), viewer.note_color, "note")),
            Tool::Marker => Some((MarkColor::pen_palette(), viewer.pen_color, "marker")),
            Tool::Select => None,
        };
        if let Some((colors, current, noun)) = palette {
            for color in colors {
                let rect = Rect::from_min_size(pos2(cx - 13.0, y), Vec2::splat(26.0));
                let mut child = ui.new_child(
                    UiBuilder::new()
                        .max_rect(rect)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                let tip = format!("{} {}", color.capitalize(), noun);
                if swatch_dot(&mut child, pal, *color, current == *color, &tip).clicked() {
                    match viewer.tool {
                        Tool::Note => viewer.note_color = *color,
                        Tool::Marker => viewer.pen_color = *color,
                        Tool::Select => {}
                    }
                }
                y += 28.0;
            }
        }
    }

    fn drawer_ui(
        ui: &mut Ui,
        pal: &Palette,
        viewer: &mut Viewer,
        settings: &mut Settings,
        storage: &Storage,
        drawer_open: &mut bool,
    ) -> Option<AppCmd> {
        // Header.
        let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::hover());
        {
            let painter = ui.painter().with_clip_rect(ui.clip_rect());
            painter.text(
                pos2(head.min.x + 16.0, head.min.y + 14.0),
                Align2::LEFT_TOP,
                "Marks",
                fonts::ui_medium(19.0),
                pal.ink,
            );
            painter.hline(head.x_range(), head.max.y - 0.5, Stroke::new(1.0, pal.hairline));
        }
        let close_rect = Rect::from_min_size(pos2(head.max.x - 10.0 - 30.0, head.min.y + 9.0), vec2(30.0, 30.0));
        {
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(close_rect)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            if icon_button(&mut child, pal, Icon::X, "Close marks", false, true).clicked() {
                *drawer_open = false;
            }
        }

        // Grouping toggle (updates the shared setting).
        let options = [
            (MarkGrouping::ByMark, "By mark"),
            (MarkGrouping::ByPage, "By page"),
        ];
        let (toggle_row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
        let seg_w = segmented_width(ui, &options);
        let seg_rect = Rect::from_min_size(
            pos2(toggle_row.min.x + 16.0, toggle_row.center().y - 13.0),
            vec2(seg_w, 26.0),
        );
        {
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(seg_rect)
                    .layout(Layout::left_to_right(Align::Min)),
            );
            if let Some(value) = segmented(&mut child, pal, &options, settings.group_marks_by) {
                settings.group_marks_by = value;
                let _ = storage.save_settings(settings);
            }
        }

        if viewer.doc.borrow().annotations.is_empty() {
            ui.add_space(26.0);
            ui.vertical_centered(|ui| {
                ui.set_max_width((ui.available_width() - 48.0).max(120.0));
                ui.add_space(4.0);
                let (icon_rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
                paint_icon(
                    &ui.painter().with_clip_rect(ui.clip_rect()),
                    Rect::from_center_size(icon_rect.center(), Vec2::splat(22.0)),
                    Icon::Bookmark,
                    pal.faint,
                    1.6,
                );
                ui.add_space(8.0);
                ui.label(
                    RichText::new("Nothing marked yet")
                        .font(fonts::ui_medium(13.0))
                        .color(pal.ink),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Select text to highlight it, or pick a tool on the left to add notes and drawings.")
                        .font(fonts::ui(12.5))
                        .color(pal.muted),
                );
            });
            return None;
        }

        struct Row {
            id: String,
            label: &'static str,
            snippet: String,
            icon: Icon,
        }
        let icon_for = |kind: &str| -> Icon {
            match kind {
                "bookmark" => Icon::Bookmark,
                "note" => Icon::StickyNote,
                "highlight" => Icon::Highlighter,
                _ => Icon::PenLine,
            }
        };
        let focused = viewer.focused_id().map(str::to_string);
        let grouped: Vec<(String, Vec<Row>)> = match settings.group_marks_by {
            MarkGrouping::ByMark => {
                const CATEGORIES: [(&str, &str); 4] = [
                    ("bookmark", "Bookmarks"),
                    ("note", "Notes"),
                    ("highlight", "Highlights"),
                    ("ink", "Drawings"),
                ];
                let sorted = viewer.sorted_annotations();
                CATEGORIES
                    .iter()
                    .filter_map(|(kind, title)| {
                        let rows: Vec<Row> = sorted
                            .iter()
                            .filter(|ann| ann.kind_name() == *kind)
                            .map(|ann| Row {
                                id: ann.id.clone(),
                                label: ann.label(),
                                snippet: ann.snippet(),
                                icon: icon_for(ann.kind_name()),
                            })
                            .collect();
                        (!rows.is_empty()).then(|| ((*title).to_string(), rows))
                    })
                    .collect()
            }
            MarkGrouping::ByPage => {
                let mut groups: Vec<(String, Vec<Row>)> = Vec::new();
                let mut current_page = 0usize;
                for ann in viewer.sorted_annotations() {
                    let row = Row {
                        id: ann.id.clone(),
                        label: ann.label(),
                        snippet: ann.snippet(),
                        icon: icon_for(ann.kind_name()),
                    };
                    if groups.is_empty() || current_page != ann.page {
                        current_page = ann.page;
                        groups.push((format!("Page {}", ann.page), vec![row]));
                    } else if let Some((_, rows)) = groups.last_mut() {
                        rows.push(row);
                    }
                }
                groups
            }
        };

        let mut action: Option<(String, bool)> = None; // (mark id, delete?)
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.add_space(6.0);
                for (title, rows) in &grouped {
                    let (header, _) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
                    {
                        let painter = ui.painter().with_clip_rect(ui.clip_rect());
                        let font = fonts::ui_medium(11.5);
                        let tw = text_width(ui, title, font.clone());
                        let x = header.min.x + 16.0;
                        painter.text(pos2(x, header.center().y), Align2::LEFT_CENTER, title, font, pal.muted);
                        painter.hline(
                            (x + tw + 8.0)..=(header.max.x - 16.0),
                            header.center().y.round() + 0.5,
                            Stroke::new(1.0, pal.hairline_soft),
                        );
                    }
                    for row in rows {
                        let row_w = ui.available_width();
                        let is_focused = focused.as_deref() == Some(row.id.as_str());
                        let text_w = (row_w - 16.0 - 76.0).max(90.0);
                        let mut job = LayoutJob::simple(row.snippet.clone(), fonts::ui(12.0), pal.muted, text_w);
                        job.wrap.max_rows = 2;
                        job.wrap.overflow_character = Some('…');
                        let galley = ui.painter().layout_job(job);
                        let height = 10.0 + 18.0 + 2.0 + galley.size().y + 10.0;
                        let (rect, response) = ui.allocate_exact_size(vec2(row_w, height), Sense::click());
                        let bg = rect.shrink2(vec2(8.0, 0.0));
                        // The delete button is always registered (so hovering it
                        // can't flip `response.hovered()` off and make it vanish),
                        // but it is only painted while the row is hovered/focused.
                        let del_rect = Rect::from_center_size(
                            pos2(bg.max.x - 17.0, rect.min.y + 21.0),
                            Vec2::splat(26.0),
                        );
                        let del = ui.interact(del_rect, ui.scope_id().with(("jpdf-mark-delete", &row.id)), Sense::click());
                        let del_hover = del.hovered();
                        let hovered = response.hovered() || del_hover;
                        {
                            let painter = ui.painter().with_clip_rect(ui.clip_rect());
                            if is_focused {
                                painter.rect_filled(bg, CornerRadius::same(4), pal.accent_soft);
                            } else if hovered {
                                painter.rect_filled(bg, CornerRadius::same(4), pal.hover);
                            }
                            // Type icon.
                            let label_color = if is_focused { pal.accent_text } else { pal.ink };
                            paint_icon(
                                &painter,
                                Rect::from_center_size(
                                    pos2(bg.min.x + 16.0, rect.min.y + 19.0),
                                    Vec2::splat(15.0),
                                ),
                                row.icon,
                                if is_focused {
                                    pal.accent_text
                                } else if hovered {
                                    pal.ink
                                } else {
                                    pal.muted
                                },
                                1.6,
                            );
                            // Type label + snippet.
                            paint_truncated(
                                &painter,
                                pos2(bg.min.x + 28.0, rect.min.y + 9.0),
                                text_w,
                                row.label,
                                fonts::ui_medium(12.5),
                                label_color,
                            );
                            painter.galley(pos2(bg.min.x + 28.0, rect.min.y + 28.0), galley, pal.muted);
                        }
                        // Delete is revealed on hover and kept visible on the focused row.
                        if hovered || is_focused {
                            let painter = ui.painter().with_clip_rect(ui.clip_rect());
                            if del_hover {
                                painter.rect_filled(
                                    del_rect,
                                    CornerRadius::same(4),
                                    if is_focused { pal.surface } else { pal.surface_alt },
                                );
                            }
                            paint_icon(
                                &painter,
                                Rect::from_center_size(del_rect.center(), Vec2::splat(14.0)),
                                Icon::Trash,
                                if del_hover { pal.danger } else { pal.muted },
                                1.6,
                            );
                        }
                        if hovered {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        let del = del.on_hover_text("Delete this mark");
                        if del.clicked() {
                            action = Some((row.id.clone(), true));
                        } else if response.clicked() {
                            action = Some((row.id.clone(), false));
                        }
                    }
                    ui.add_space(6.0);
                }
                ui.add_space(4.0);
            });

        if let Some((id, delete)) = action {
            if delete {
                viewer.remove_annotation(&id);
            } else {
                viewer.focus_annotation(&id);
            }
        }
        None
    }

    fn statusbar_ui(ui: &mut Ui, pal: &Palette, viewer: &mut Viewer) {
        let bar = ui.max_rect();
        let cy = bar.center().y;
        let base = Id::unique("jpdf-statusbar");

        // Left rotation, layout switch (Scroll / Pages), right rotation.
        let rotate_left_rect =
            Rect::from_min_size(pos2(bar.min.x + 10.0, cy - 15.0), vec2(30.0, 30.0));
        {
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(rotate_left_rect)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            if icon_button(&mut child, pal, Icon::RotateCcw, "Rotate left", false, true).clicked() {
                viewer.rotate_by(-90);
            }
        }

        let options = [(LayoutMode::Scroll, "Scroll"), (LayoutMode::Paged, "Pages")];
        let seg_w = segmented_width(ui, &options);
        let seg_rect = Rect::from_min_size(
            pos2(rotate_left_rect.max.x + 6.0, cy - 13.0),
            vec2(seg_w, 26.0),
        );
        {
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(seg_rect)
                    .layout(Layout::left_to_right(Align::Min)),
            );
            if let Some(mode) = segmented(&mut child, pal, &options, viewer.layout) {
                viewer.set_layout(mode);
            }
        }

        let rotate_right_rect = Rect::from_min_size(
            pos2(seg_rect.max.x + 6.0, cy - 15.0),
            vec2(30.0, 30.0),
        );
        {
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(rotate_right_rect)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            if icon_button(&mut child, pal, Icon::RotateCw, "Rotate right", false, true).clicked() {
                viewer.rotate_by(90);
            }
        }

        // Status message at the right.
        let (status, color) = status_line(viewer, pal);
        let status_font = fonts::ui(12.0);
        let full_status_w = if status.is_empty() {
            0.0
        } else {
            text_width(ui, &status, status_font.clone())
        };
        let status_w = full_status_w.min(320.0);

        // Reading ribbon between the right rotation control and the status.
        let ribbon_left = rotate_right_rect.max.x + 14.0;
        let ribbon_right = if status.is_empty() {
            bar.max.x - 12.0
        } else {
            bar.max.x - 24.0 - status_w
        };
        let ribbon_w = (ribbon_right - ribbon_left).max(0.0);
        if ribbon_w >= 80.0 {
            let ribbon_rect = Rect::from_min_size(pos2(ribbon_left, cy - 13.0), vec2(ribbon_w, 26.0));
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(ribbon_rect)
                    .layout(Layout::left_to_right(Align::Min)),
            );
            reading_ribbon(&mut child, pal, viewer, ribbon_w);
        }

        if !status.is_empty() {
            let x = bar.max.x - 12.0 - status_w;
            let painter = ui.painter().with_clip_rect(ui.clip_rect());
            paint_truncated(
                &painter,
                pos2(x, cy - 8.0),
                status_w,
                &status,
                status_font,
                color,
            );
            if full_status_w > status_w {
                let rect = Rect::from_min_size(pos2(x, cy - 10.0), vec2(status_w, 20.0));
                let response = ui.interact(rect, base.with("status"), Sense::hover());
                let _ = response.on_hover_text(&status);
            }
        }
    }

    // ---------------------------------------------------------------------
    // Home: sidebar + library / settings pages
    // ---------------------------------------------------------------------

    fn sidebar_ui(
        ui: &mut Ui,
        pal: &Palette,
        page: &mut HomePage,
        logo: &TextureHandle,
        has_workspace: bool,
    ) -> Option<AppCmd> {
        let mut cmd = None;
        let rect = ui.max_rect();
        let left = rect.min.x + 16.0;
        let width = rect.width() - 32.0;

        // Wordmark: app icon tile + "jpdf" in Source Sans 3 Bold.
        let top = rect.min.y + 20.0;
        {
            let painter = ui.painter().with_clip_rect(ui.clip_rect());
            paint_wordmark(&painter, logo, left, top + 12.0, 24.0, 22.0, pal.ink);
        }

        // Primary action: Open PDF… with its shortcut hint.
        let open_rect = Rect::from_min_size(pos2(left, top + 44.0), vec2(width, 34.0));
        if open_pdf_button(ui, pal, open_rect).clicked() {
            cmd = Some(AppCmd::OpenDialog);
        }

        // Navigation. When tabs are open (even while peeking at the library)
        // a Workspace row returns to them without closing anything.
        let mut y = open_rect.max.y + 22.0;
        let mut nav: Vec<(Option<HomePage>, Icon, &'static str)> = Vec::new();
        if has_workspace {
            nav.push((None, Icon::Columns, "Workspace"));
        }
        nav.push((Some(HomePage::Library), Icon::BookOpen, "Library"));
        nav.push((Some(HomePage::Settings), Icon::Gear, "Settings"));
        for (target, icon, label) in nav {
            let row = Rect::from_min_size(pos2(left, y), vec2(width, 34.0));
            let response = ui.interact(row, ui.scope_id().with(("jpdf-nav", label)), Sense::click());
            let active = target.is_some_and(|target| *page == target);
            let hovered = response.hovered();
            {
                let painter = ui.painter().with_clip_rect(ui.clip_rect());
                if active {
                    painter.rect_filled(row, CornerRadius::same(4), pal.accent_soft);
                    painter.rect_filled(
                        Rect::from_min_size(row.min + vec2(0.0, 7.0), vec2(2.0, 20.0)),
                        CornerRadius::same(1),
                        pal.accent,
                    );
                } else if hovered {
                    painter.rect_filled(row, CornerRadius::same(4), pal.hover);
                }
                let fg = if active {
                    pal.accent_text
                } else if hovered {
                    pal.ink
                } else {
                    pal.text
                };
                paint_icon(
                    &painter,
                    Rect::from_center_size(pos2(row.min.x + 22.0, row.center().y), Vec2::splat(16.0)),
                    icon,
                    fg,
                    1.6,
                );
                let font = if active {
                    fonts::ui_medium(13.0)
                } else {
                    fonts::ui(13.0)
                };
                painter.text(
                    pos2(row.min.x + 40.0, row.center().y),
                    Align2::LEFT_CENTER,
                    label,
                    font,
                    fg,
                );
            }
            if hovered {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if response.clicked() {
                match target {
                    Some(target) if !active => *page = target,
                    None => cmd = Some(AppCmd::ShowWorkspace),
                    _ => {}
                }
            }
            y += 36.0;
        }

        cmd
    }

    fn library_ui(&self, ui: &mut Ui, pal: &Palette) -> Option<AppCmd> {
        let mut cmd: Option<AppCmd> = None;
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let avail_w = ui.available_width();
                let margin = ((avail_w - 980.0) * 0.5).clamp(28.0, 160.0);
                let content_w = (avail_w - 2.0 * margin).max(200.0);

                // Screen title with a quiet count beside its baseline.
                let (header, _) = ui.allocate_exact_size(vec2(avail_w, 80.0), Sense::hover());
                let left = header.min.x + margin;
                {
                    let painter = ui.painter().with_clip_rect(ui.clip_rect());
                    let galley =
                        painter.layout_no_wrap("Library".to_string(), fonts::ui_medium(24.0), pal.ink);
                    let size = galley.size();
                    let title_pos = pos2(left, header.min.y + 24.0);
                    painter.galley(title_pos, galley, pal.ink);
                    let count = match self.books.len() {
                        0 => "No books yet".to_string(),
                        1 => "1 book".to_string(),
                        n => format!("{n} books"),
                    };
                    painter.text(
                        pos2(left + size.x + 12.0, title_pos.y + size.y - 3.0),
                        Align2::LEFT_BOTTOM,
                        count,
                        fonts::ui(12.0),
                        pal.muted,
                    );
                }

                if self.books.is_empty() {
                    let (rect, _) = ui.allocate_exact_size(vec2(avail_w, 300.0), Sense::hover());
                    let cx = rect.center().x;
                    let top = rect.min.y + 46.0;
                    let bw = button_width(ui, "Open PDF…", Some(Icon::FolderOpen), 0.0);
                    let btn_rect = Rect::from_center_size(pos2(cx, top + 132.0), vec2(bw, 30.0));
                    {
                        let painter = ui.painter().with_clip_rect(ui.clip_rect());
                        painter.image(
                            self.logo(pal.dark).id(),
                            Rect::from_center_size(pos2(cx, top + 22.0), Vec2::splat(44.0)),
                            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                        painter.text(
                            pos2(cx, top + 56.0),
                            Align2::CENTER_TOP,
                            "Your library is empty",
                            fonts::ui_medium(21.0),
                            pal.ink,
                        );
                        painter.text(
                            pos2(cx, top + 92.0),
                            Align2::CENTER_TOP,
                            "Open a PDF to start reading. Files stay on this computer.",
                            fonts::ui(13.0),
                            pal.muted,
                        );
                    }
                    let mut child = ui.new_child(
                        UiBuilder::new()
                            .max_rect(btn_rect)
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    if button(
                        &mut child,
                        pal,
                        "Open PDF…",
                        Some(Icon::FolderOpen),
                        ButtonKind::Primary,
                        true,
                        0.0,
                    )
                    .clicked()
                    {
                        cmd = Some(AppCmd::OpenDialog);
                    }
                    ui.add_space(36.0);
                    return;
                }

                // Cover grid: 3:4 paper cards, rendered covers drawn aspect-fit.
                // With only a few books the cards grow to a comfortable maximum.
                let gap_x = 28.0_f32;
                let gap_y = 28.0_f32;
                let min_card_w = 168.0_f32;
                let capacity = (((content_w + gap_x) / (min_card_w + gap_x)).floor() as usize).clamp(1, 5);
                let cols = capacity.min(self.books.len()).max(1);
                let card_w = ((content_w - gap_x * (cols - 1) as f32) / cols as f32).min(214.0);
                let grid_left = left;
                let cover_h = (card_w * 4.0 / 3.0).round();
                let text_h = 82.0_f32;
                let cell_h = cover_h + text_h;
                let rows = self.books.len().div_ceil(cols);
                let grid_h = rows as f32 * cell_h + rows.saturating_sub(1) as f32 * gap_y + 36.0;
                let (grid, _) = ui.allocate_exact_size(vec2(avail_w, grid_h), Sense::hover());
                let clip = ui.clip_rect();
                let painter = ui.painter().with_clip_rect(clip);

                for (index, book) in self.books.iter().enumerate() {
                    let col = index % cols;
                    let row = index / cols;
                    let cell = Rect::from_min_size(
                        pos2(
                            grid_left + col as f32 * (card_w + gap_x),
                            grid.min.y + row as f32 * (cell_h + gap_y),
                        ),
                        vec2(card_w, cell_h),
                    );
                    if !cell.intersects(clip) {
                        continue;
                    }
                    let cover = Rect::from_min_size(cell.min, vec2(card_w, cover_h));
                    let missing = self.missing_books.contains(&book.id);
                    let response = ui.interact(
                        cell,
                        ui.scope_id().with(("jpdf-book", book.id)),
                        if missing { Sense::hover() } else { Sense::click() },
                    );
                    // Registered unconditionally (when the file exists) so the
                    // revealed button can't cancel the card's hover state.
                    let del_rect =
                        Rect::from_center_size(pos2(cover.max.x - 17.0, cover.min.y + 17.0), Vec2::splat(26.0));
                    let del = if missing {
                        None
                    } else {
                        Some(ui.interact(
                            del_rect,
                            ui.scope_id().with(("jpdf-book-remove", book.id)),
                            Sense::click(),
                        ))
                    };
                    let del_hover = del.as_ref().is_some_and(|r| r.hovered());
                    let delete_clicked = del.as_ref().is_some_and(|r| r.clicked());
                    let hovered = !missing && (response.hovered() || del_hover);

                    // Tight desktop shadow (three steps); a held hover deepens it.
                    let strength = if hovered { 1.35 } else { 1.0 };
                    let base_alpha = pal.page_shadow.a() as f32 / 255.0;
                    for (expand, dy, mul) in [
                        (5.0_f32, 2.5_f32, 0.12_f32),
                        (2.6, 1.3, 0.24),
                        (1.0, 0.5, 0.46),
                    ] {
                        let alpha = (base_alpha * mul * strength).clamp(0.0, 0.7);
                        painter.rect_filled(
                            cover.expand(expand).translate(vec2(0.0, dy)),
                            CornerRadius::same(4),
                            with_alpha(pal.page_shadow, alpha),
                        );
                    }
                    painter.rect_filled(
                        cover,
                        CornerRadius::same(4),
                        if missing { pal.surface_alt } else { pal.paper },
                    );
                    if missing {
                        painter.text(
                            cover.center(),
                            Align2::CENTER_CENTER,
                            "File not found",
                            fonts::ui(12.5),
                            pal.danger,
                        );
                    } else if let Some((texture, aspect)) = self.cover_textures.get(&book.id) {
                        let card_aspect = cover.width() / cover.height();
                        let image = if *aspect > card_aspect {
                            Rect::from_center_size(cover.center(), vec2(cover.width(), cover.width() / aspect))
                        } else {
                            Rect::from_center_size(cover.center(), vec2(cover.height() * aspect, cover.height()))
                        };
                        painter.image(
                            texture.id(),
                            image,
                            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    } else {
                        // Typographic placeholder until the background render finishes.
                        let px = cover.min.x + 16.0;
                        let rule_y = cover.min.y + cover.height() * 0.24;
                        painter.rect_filled(
                            Rect::from_min_size(pos2(px, rule_y), vec2(22.0, 2.0)),
                            CornerRadius::same(1),
                            pal.accent,
                        );
                        paint_clamped(
                            &painter,
                            pos2(px, rule_y + 14.0),
                            cover.width() - 32.0,
                            5,
                            &book.title,
                            fonts::ui_medium(15.0),
                            pal.ink,
                        );
                    }
                    painter.rect_stroke(
                        cover.shrink(0.5),
                        CornerRadius::same(4),
                        Stroke::new(1.0, if hovered { pal.hairline } else { pal.page_border }),
                        StrokeKind::Inside,
                    );

                    // Title (semibold, up to two lines) and a concrete meta line.
                    let title_size = paint_clamped(
                        &painter,
                        pos2(cover.min.x, cover.max.y + 10.0),
                        card_w,
                        2,
                        &book.title,
                        fonts::ui_medium(14.0),
                        if missing { pal.muted } else { pal.ink },
                    );
                    let (meta, meta_color) = if missing {
                        ("File missing".to_string(), pal.danger)
                    } else if book.last_page > 1 {
                        (format!("Page {} of {}", book.last_page, book.page_count), pal.muted)
                    } else if book.page_count == 1 {
                        ("1 page".to_string(), pal.muted)
                    } else {
                        (format!("{} pages", book.page_count), pal.muted)
                    };
                    let meta_y = cover.max.y + 10.0 + title_size.y + 1.0;
                    paint_truncated(
                        &painter,
                        pos2(cover.min.x, meta_y),
                        card_w,
                        &meta,
                        fonts::ui(11.5),
                        meta_color,
                    );

                    // Reading progress sits under the meta line (no strip over the cover).
                    if !missing && book.last_page > 1 {
                        let progress =
                            (book.last_page as f32 / book.page_count.max(1) as f32).clamp(0.0, 1.0);
                        let bar_y = meta_y + 19.0;
                        let track = Rect::from_min_max(
                            pos2(cover.min.x, bar_y),
                            pos2(cover.max.x, bar_y + 3.0),
                        );
                        painter.rect_filled(track, CornerRadius::same(2), with_alpha(pal.accent, 0.20));
                        if progress > 0.0 {
                            let filled = Rect::from_min_max(
                                track.min,
                                pos2(track.min.x + track.width() * progress, track.max.y),
                            );
                            painter.rect_filled(filled, CornerRadius::same(2), pal.accent);
                        }
                    }

                    // Remove button appears on hover (top-right of the cover).
                    if hovered {
                        if del_hover {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        let painter = ui.painter().with_clip_rect(ui.clip_rect());
                        painter.circle_filled(del_rect.center(), 13.0, if del_hover { pal.danger_bg } else { pal.surface });
                        painter.circle_stroke(
                            del_rect.center(),
                            12.5,
                            Stroke::new(1.0, if del_hover { pal.danger_border } else { pal.hairline }),
                        );
                        paint_icon(
                            &painter,
                            Rect::from_center_size(del_rect.center(), Vec2::splat(14.0)),
                            Icon::Trash,
                            if del_hover { pal.danger } else { pal.muted },
                            1.6,
                        );
                    }
                    if let Some(del) = del {
                        let _ = del.on_hover_text("Remove from library (keeps the file)");
                    }
                    if delete_clicked {
                        cmd = Some(AppCmd::RemoveBook(book.id));
                    } else if response.clicked() && !missing {
                        cmd = Some(AppCmd::OpenBook(PathBuf::from(&book.path)));
                    }
                    if missing {
                        let _ = response.on_hover_text(format!("File not found: {}", book.path));
                    } else if hovered && !del_hover {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                }
                ui.add_space(32.0);
            });
        cmd
    }

    fn settings_ui(&mut self, ctx: &egui::Context, ui: &mut Ui, pal: &Palette) {
        let before = self.settings.clone();
        let db_display = self.storage.path().display().to_string();
        let mut reset = false;
        let mut check_updates = false;
        let update_busy = self.update_busy;
        let settings = &mut self.settings;

        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let avail_w = ui.available_width();
                let content_w = (avail_w - 56.0).clamp(280.0, 680.0);
                let left_pad = ((avail_w - content_w) * 0.5).max(28.0);
                ui.add_space(26.0);

                // Screen heading.
                let (heading, _) = ui.allocate_exact_size(vec2(avail_w, 48.0), Sense::hover());
                {
                    let painter = ui.painter().with_clip_rect(ui.clip_rect());
                    let galley = painter.layout_no_wrap("Settings".to_string(), fonts::ui_medium(24.0), pal.ink);
                    let size = galley.size();
                    let pos = pos2(heading.min.x + left_pad, heading.min.y);
                    painter.galley(pos, galley, pal.ink);
                    painter.text(
                        pos2(pos.x + size.x + 14.0, pos.y + size.y - 3.0),
                        Align2::LEFT_BOTTOM,
                        "Reading, appearance and memory",
                        fonts::ui(12.5),
                        pal.muted,
                    );
                }
                ui.add_space(16.0);

                ui.horizontal(|ui| {
                    ui.add_space(left_pad);
                    ui.vertical(|ui| {
                        ui.set_width(content_w);
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                        // ---- Reading ----
                        group_label(ui, pal, "Reading");
                        let resume = &mut settings.resume_last_position;
                        let remember = &mut settings.remember_view;
                        let default_zoom = &mut settings.default_zoom;
                        let default_layout = &mut settings.default_layout;
                        settings_panel(ui, pal, |ui| {
                            setting_row(
                                ui,
                                pal,
                                "Reopen where I left off",
                                "Jump to the last page you were reading.",
                                false,
                                56.0,
                                |ui| switch(ui, pal, resume, ""),
                            );
                            setting_row(
                                ui,
                                pal,
                                "Remember view for each book",
                                "Restore zoom, layout and rotation per book.",
                                false,
                                56.0,
                                |ui| switch(ui, pal, remember, ""),
                            );
                            let picked_zoom = setting_row(
                                ui,
                                pal,
                                "Default zoom",
                                "For new books, and when a book has no saved view.",
                                false,
                                236.0,
                                |ui| {
                                    segmented(
                                        ui,
                                        pal,
                                        &[
                                            (DefaultZoom::FitWidth, "Fit width"),
                                            (DefaultZoom::FitHeight, "Fit height"),
                                            (DefaultZoom::Actual, "100%"),
                                        ],
                                        *default_zoom,
                                    )
                                },
                            );
                            if let Some(value) = picked_zoom {
                                *default_zoom = value;
                            }
                            let picked_layout = setting_row(
                                ui,
                                pal,
                                "Default layout",
                                "Continuous scroll or one page at a time.",
                                true,
                                140.0,
                                |ui| {
                                    segmented(
                                        ui,
                                        pal,
                                        &[(LayoutMode::Scroll, "Scroll"), (LayoutMode::Paged, "Pages")],
                                        *default_layout,
                                    )
                                },
                            );
                            if let Some(value) = picked_layout {
                                *default_layout = value;
                            }
                        });

                        // ---- Marks ----
                        group_label(ui, pal, "Marks");
                        let grouping = &mut settings.group_marks_by;
                        let multiple_bookmarks = &mut settings.multiple_bookmarks;
                        settings_panel(ui, pal, |ui| {
                            let picked_grouping = setting_row(
                                ui,
                                pal,
                                "Group marks by",
                                "Default order for the Marks panel.",
                                false,
                                160.0,
                                |ui| {
                                    segmented(
                                        ui,
                                        pal,
                                        &[
                                            (MarkGrouping::ByMark, "By mark"),
                                            (MarkGrouping::ByPage, "By page"),
                                        ],
                                        *grouping,
                                    )
                                },
                            );
                            if let Some(value) = picked_grouping {
                                *grouping = value;
                            }
                            setting_row(
                                ui,
                                pal,
                                "Multiple bookmarks",
                                "Keep more than one bookmark per book.",
                                true,
                                56.0,
                                |ui| switch(ui, pal, multiple_bookmarks, ""),
                            );
                        });

                        // ---- Appearance ----
                        group_label(ui, pal, "Appearance");
                        let theme_pref = &mut settings.theme;
                        settings_panel(ui, pal, |ui| {
                            let picked = setting_row(
                                ui,
                                pal,
                                "Theme",
                                "Light reads like paper; dark dims the desk around the page.",
                                true,
                                190.0,
                                |ui| {
                                    segmented(
                                        ui,
                                        pal,
                                        &[
                                            (ThemePref::System, "System"),
                                            (ThemePref::Light, "Light"),
                                            (ThemePref::Dark, "Dark"),
                                        ],
                                        *theme_pref,
                                    )
                                },
                            );
                            if let Some(value) = picked {
                                *theme_pref = value;
                            }
                        });

                        // ---- Memory ----
                        group_label(ui, pal, "Memory");
                        let cache_mb = &mut settings.cache_budget_mb;
                        settings_panel(ui, pal, |ui| {
                            setting_row(
                                ui,
                                pal,
                                "Page cache",
                                "Memory kept for rendered pages (more speeds up revisits).",
                                true,
                                240.0,
                                |ui| {
                                    cache_slider(ui, pal, cache_mb);
                                },
                            );
                        });

                        // ---- Windows integration (installer registers jpdf as a handler) ----
                        #[cfg(target_os = "windows")]
                        {
                            group_label(ui, pal, "Windows");
                            settings_panel(ui, pal, |ui| {
                                let response = setting_row(
                                    ui,
                                    pal,
                                    "Default PDF app",
                                    "Open Windows Default apps to choose jpdf for PDF files.",
                                    true,
                                    168.0,
                                    |ui| {
                                        button(
                                            ui,
                                            pal,
                                            "Set as default…",
                                            Some(Icon::ArrowUpRight),
                                            ButtonKind::Secondary,
                                            true,
                                            0.0,
                                        )
                                    },
                                );
                                if response.clicked() {
                                    crate::shell::open_default_apps();
                                }
                            });
                        }

                        // ---- Updates ----
                        group_label(ui, pal, "Updates");
                        settings_panel(ui, pal, |ui| {
                            let caption = format!(
                                "Version {} · checks GitHub at launch and from here.",
                                update::APP_VERSION
                            );
                            let response = setting_row(
                                ui,
                                pal,
                                "Check for updates",
                                &caption,
                                true,
                                150.0,
                                |ui| {
                                    button(
                                        ui,
                                        pal,
                                        if update_busy {
                                            "Checking…"
                                        } else {
                                            "Check for updates"
                                        },
                                        None,
                                        ButtonKind::Secondary,
                                        !update_busy,
                                        0.0,
                                    )
                                },
                            );
                            if response.clicked() && !update_busy {
                                check_updates = true;
                            }
                        });

                        // ---- Footer ----
                        let (footer, _) = ui.allocate_exact_size(vec2(content_w, 34.0), Sense::hover());
                        let bw = button_width(ui, "Reset to defaults", Some(Icon::RotateCcw), 0.0);
                        let btn_rect =
                            Rect::from_min_size(pos2(footer.min.x, footer.center().y - 15.0), vec2(bw, 30.0));
                        {
                            let mut child = ui.new_child(
                                UiBuilder::new()
                                    .max_rect(btn_rect)
                                    .layout(Layout::left_to_right(Align::Center)),
                            );
                            if button(
                                &mut child,
                                pal,
                                "Reset to defaults",
                                Some(Icon::RotateCcw),
                                ButtonKind::Secondary,
                                true,
                                0.0,
                            )
                            .clicked()
                            {
                                reset = true;
                            }
                        }
                        let text = format!("Library file · {db_display}");
                        let font = fonts::ui(11.5);
                        let max_w = (content_w - bw - 18.0).max(40.0);
                        let full_w = text_width(ui, &text, font.clone());
                        let w = full_w.min(max_w);
                        let x = footer.max.x - w;
                        {
                            let painter = ui.painter().with_clip_rect(ui.clip_rect());
                            paint_truncated(&painter, pos2(x, footer.center().y - 8.0), w, &text, font, pal.muted);
                        }
                        let db_rect = Rect::from_min_size(pos2(x, footer.center().y - 10.0), vec2(w, 20.0));
                        let db_resp = ui.interact(db_rect, Id::unique("jpdf-db-path"), Sense::hover());
                        let _ = db_resp.on_hover_text(&db_display);
                        ui.add_space(26.0);
                    });
                });
            });

        if reset {
            self.settings = Settings::default();
        }
        self.settings = self.settings.clone().sanitized();
        if self.settings != before {
            if let Err(error) = self.storage.save_settings(&self.settings) {
                self.set_toast(format!("Couldn't save settings: {error}"));
            }
            if self.settings.theme != before.theme {
                theme::apply(ctx, self.settings.theme);
                self.applied_theme = Some(self.settings.theme);
            }
            ctx.request_repaint();
        }
        if check_updates {
            self.start_update_check(ctx, true);
        }
    }

    fn main_topbar_ui(&mut self, ui: &mut Ui, pal: &Palette) -> Option<AppCmd> {
        let JpdfApp {
            tabs,
            workspace,
            page_input,
            drawer_open,
            open_menu,
            fullscreen,
            logo_dark,
            logo_light,
            zoom_focus,
            ..
        } = self;
        let tab_id = workspace.active_tab()?;
        let result = {
            let tab = tabs.get_mut(&tab_id)?;
            JpdfApp::topbar_ui(
                ui,
                pal,
                TopbarParams {
                    viewer: &mut tab.viewer,
                    page_input,
                    open_menu,
                    drawer_open,
                    fullscreen,
                    logo_dark,
                    logo_light,
                    popout: false,
                    id_salt: 0,
                },
            )
        };
        if let Some(action) = result.zoom {
            apply_zoom_action_to_tabs(tabs, *zoom_focus, action);
        }
        result.cmd
    }

    fn main_rail_ui(&mut self, ui: &mut Ui, pal: &Palette) {
        let JpdfApp {
            tabs,
            workspace,
            settings,
            bookmark_drag,
            ..
        } = self;
        let Some(tab_id) = workspace.active_tab() else {
            return;
        };
        let Some(tab) = tabs.get_mut(&tab_id) else {
            return;
        };
        JpdfApp::rail_ui(
            ui,
            pal,
            &mut tab.viewer,
            settings.multiple_bookmarks,
            bookmark_drag,
        );
    }

    fn main_drawer_ui(&mut self, ui: &mut Ui, pal: &Palette) -> Option<AppCmd> {
        let JpdfApp {
            tabs,
            workspace,
            drawer_open,
            settings,
            storage,
            ..
        } = self;
        let tab_id = workspace.active_tab()?;
        let tab = tabs.get_mut(&tab_id)?;
        JpdfApp::drawer_ui(
            ui,
            pal,
            &mut tab.viewer,
            settings,
            storage,
            drawer_open,
        )
    }

    fn main_statusbar_ui(&mut self, ui: &mut Ui, pal: &Palette) {
        let JpdfApp {
            tabs, workspace, ..
        } = self;
        let Some(tab_id) = workspace.active_tab() else {
            return;
        };
        let Some(tab) = tabs.get_mut(&tab_id) else {
            return;
        };
        JpdfApp::statusbar_ui(ui, pal, &mut tab.viewer);
    }

    fn tab_entries(&self, ids: &[TabId]) -> Vec<(TabId, String)> {
        tab_entries_for(&self.tabs, ids)
    }

    fn after_tab_focus_change(&mut self) {
        self.open_menu = None;
        self.page_input = None;
    }

    fn finish_main_tab_drag(
        &mut self,
        ctx: &egui::Context,
        drag: TabDrag,
        layout: &WorkspaceLayout,
        pane_tabs: &[(PaneId, Vec<(TabId, Rect)>)],
    ) {
        let Some(target) = drag.target else {
            return;
        };
        match target {
            DragTarget::Outside => {
                let outer = ctx.input(|i| i.viewport().outer_rect);
                let base = outer.map(|r| r.min).unwrap_or_else(|| pos2(80.0, 80.0));
                let width = outer.map(|r| r.width()).unwrap_or(1100.0).clamp(640.0, 1100.0);
                let height = outer.map(|r| r.height()).unwrap_or(760.0).clamp(480.0, 820.0);
                let x = base.x + drag.pointer.x - drag.grab_x;
                let y = base.y + drag.pointer.y - 14.0;
                self.popout_tab(drag.tab, x, y, width, height);
                if self.workspace.is_empty() {
                    self.show_library = true;
                    self.home_page = HomePage::Library;
                    self.drawer_open = false;
                }
            }
            DragTarget::Strip { pane, index } => {
                // The insertion index was computed against the destination
                // list including the dragged tab when it already lives there.
                let from = self.workspace.pane_for_tab(drag.tab);
                let idx = if from == Some(pane) {
                    let from_idx = self
                        .workspace
                        .pane(pane)
                        .and_then(|p| p.tabs.iter().position(|&t| t == drag.tab));
                    match from_idx {
                        Some(from_idx) if from_idx < index => index.saturating_sub(1),
                        _ => index,
                    }
                } else {
                    index
                };
                if self.workspace.move_tab_to_pane(drag.tab, pane, Some(idx)) {
                    self.after_tab_focus_change();
                    self.workspace_dirty = true;
                }
            }
            DragTarget::Zone { pane, zone } => match zone {
                DropZone::Center => {
                    if self.workspace.move_tab_to_pane(drag.tab, pane, None) {
                        self.after_tab_focus_change();
                        self.workspace_dirty = true;
                    }
                }
                _ => {
                    let new_pane = self.next_pane_id;
                    if self
                        .workspace
                        .split_with_tab(drag.tab, pane, zone, new_pane)
                        .is_some()
                    {
                        self.next_pane_id += 1;
                        self.after_tab_focus_change();
                        self.workspace_dirty = true;
                    }
                }
            },
            DragTarget::PopoutStrip { .. } => {}
        }
        let _ = (pane_tabs, layout);
    }

    /// The main workspace stage: recursive pane layout, per-pane tab strips,
    /// viewer stages, draggable dividers and tab drag/drop previews.
    fn workspace_ui(&mut self, ui: &mut Ui, pal: &Palette, blocked: &[Rect]) -> Option<AppCmd> {
        let ctx = ui.ctx().clone();
        let rect = ui.max_rect();
        let layout = self.workspace.layout(rect, metrics::SPLIT_GAP);

        // Clicking inside a pane focuses it for the shell chrome/shortcuts.
        // Clicking the stage (page or empty desk) clears tab zoom focus so
        // zoom returns to applying to every open tab.
        if self.tab_drag.is_none() && ui.input(|i| i.pointer.any_pressed()) {
            if let Some(pos) = ui.input(|i| i.pointer.latest_pos()) {
                if !blocked.iter().any(|r| r.contains(pos)) && layout.divider_at(pos).is_none() {
                    if let Some(pane_layout) = layout.panes.iter().find(|pl| pl.rect.contains(pos)) {
                        let pane = pane_layout.pane;
                        if self.workspace.active_pane() != Some(pane) {
                            self.workspace.set_active_pane(pane);
                            self.workspace_dirty = true;
                        }
                        let strip_bottom = pane_layout.rect.min.y
                            + metrics::TABSTRIP_HEIGHT.min(pane_layout.rect.height());
                        if pos.y >= strip_bottom {
                            self.zoom_focus = self
                                .workspace
                                .pane(pane)
                                .and_then(|pane| pane.active);
                        }
                    }
                }
            }
        }
        let mut cmd: Option<AppCmd> = None;
        let mut pane_tab_rects: Vec<(PaneId, Vec<(TabId, Rect)>)> = Vec::new();
        let mut focused_stage_drawn = false;

        for pane_layout in &layout.panes {
            let pane_id = pane_layout.pane;
            let Some(pane) = self.workspace.pane(pane_id).cloned() else {
                continue;
            };
            let pane_rect = pane_layout.rect;
            if pane_rect.width() < 2.0 || pane_rect.height() < 2.0 {
                continue;
            }
            let strip_h = metrics::TABSTRIP_HEIGHT.min(pane_rect.height());
            let strip_rect = Rect::from_min_size(pane_rect.min, vec2(pane_rect.width(), strip_h));
            let stage_rect = Rect::from_min_max(
                pos2(pane_rect.min.x, strip_rect.max.y),
                pane_rect.max,
            );
            let accent_active = self
                .zoom_focus
                .is_some_and(|focus| pane.active == Some(focus));
            let entries = self.tab_entries(&pane.tabs);
            let out = tabstrip_paint(
                ui,
                pal,
                strip_rect,
                &entries,
                pane.active,
                accent_active,
                true,
                self.tab_drag.as_ref(),
                false,
                Id::unique(("jpdf-strip", pane_id)),
            );
            pane_tab_rects.push((pane_id, out.tab_rects.clone()));

            if out.empty_clicked {
                self.zoom_focus = None;
            }
            if out.open_dialog {
                cmd = Some(AppCmd::OpenDialog);
            }
            if let Some((tab, grab_x)) = out.drag_started
                && self.tab_drag.is_none()
            {
                let pointer = ui
                    .input(|i| i.pointer.latest_pos())
                    .unwrap_or_else(|| strip_rect.center());
                self.zoom_focus = Some(tab);
                self.tab_drag = Some(TabDrag {
                    tab,
                    origin: DragOrigin::Pane(pane_id),
                    grab_x,
                    pointer,
                    target: None,
                });
            }
            if let Some(tab) = out.activate {
                self.workspace.set_active_tab(pane_id, tab);
                self.zoom_focus = Some(tab);
                self.after_tab_focus_change();
                self.workspace_dirty = true;
            }
            if let Some(tab) = out.popout {
                self.popout_tab_default(&ctx, tab);
            }
            if let Some(tab) = out.close {
                self.close_tab(tab);
            }
            if self.workspace.pane(pane_id).is_none() {
                continue;
            }
            let Some(active_tab_id) = self
                .workspace
                .pane(pane_id)
                .and_then(|pane| pane.active)
            else {
                continue;
            };
            let allow_local_zoom = self.zoom_focus == Some(active_tab_id);
            if stage_rect.width() >= 1.0 && stage_rect.height() >= 1.0 {
                let mut zoom_handled = false;
                if let Some(tab) = self.tabs.get_mut(&active_tab_id) {
                    let mut child = ui.new_child(
                        UiBuilder::new()
                            .id_salt(("jpdf-stage", pane_id))
                            .max_rect(stage_rect)
                            .layout(Layout::top_down(Align::Min)),
                    );
                    child.set_clip_rect(stage_rect);
                    zoom_handled =
                        tab.viewer
                            .stage_ui(&mut child, pal, blocked, allow_local_zoom);
                }
                if allow_local_zoom && zoom_handled {
                    focused_stage_drawn = true;
                }
            }
        }

        // Ctrl+wheel / pinch with no focused tab (or a focused tab whose
        // stage didn't handle the gesture) zooms every targeted tab by the
        // same relative factor.
        let zoom_delta = ui.input(|i| i.zoom_delta());
        if (zoom_delta - 1.0).abs() > 0.0005 && !focused_stage_drawn {
            self.apply_zoom_factor(zoom_delta);
        }

        // Draggable dividers in the gaps between split panes.
        for divider in &layout.dividers {
            let id = Id::unique(("jpdf-divider", &divider.path));
            let response = ui.interact(divider.rect, id, Sense::drag());
            let active = response.hovered() || response.dragged();
            if active {
                ctx.set_cursor_icon(match divider.axis {
                    SplitAxis::Horizontal => CursorIcon::ResizeHorizontal,
                    SplitAxis::Vertical => CursorIcon::ResizeVertical,
                });
            }
            if response.dragged() {
                let delta = response.drag_delta();
                let along = match divider.axis {
                    SplitAxis::Horizontal => delta.x,
                    SplitAxis::Vertical => delta.y,
                };
                if along != 0.0
                    && self
                        .workspace
                        .set_ratio(&divider.path, divider.ratio + along / divider.span)
                {
                    self.workspace_dirty = true;
                }
            }
            let painter = ui.painter().with_clip_rect(rect);
            let thick = if active { 2.0 } else { 1.0 };
            let color = if active { pal.accent } else { pal.hairline };
            match divider.axis {
                SplitAxis::Horizontal => {
                    let line = Rect::from_center_size(
                        divider.rect.center(),
                        vec2(thick, divider.rect.height()),
                    );
                    painter.rect_filled(line, CornerRadius::ZERO, color);
                }
                SplitAxis::Vertical => {
                    let line = Rect::from_center_size(
                        divider.rect.center(),
                        vec2(divider.rect.width(), thick),
                    );
                    painter.rect_filled(line, CornerRadius::ZERO, color);
                }
            }
        }

        // Update the drag target/preview for a main-window tab drag.
        if let Some(drag) = self.tab_drag.as_mut() {
            if matches!(drag.origin, DragOrigin::Pane(_)) {
                let pointer_now = ui.input(|i| i.pointer.latest_pos());
                if let Some(pointer) = pointer_now {
                    drag.pointer = pointer;
                }
                let content = ctx.content_rect();
                let target = if pointer_now.is_none() || !content.contains(drag.pointer) {
                    Some(DragTarget::Outside)
                } else {
                    compute_main_drop_target(&layout, &pane_tab_rects, drag.pointer)
                };
                drag.target = target;
            }
        }
        if let Some(drag) = &self.tab_drag {
            if matches!(drag.origin, DragOrigin::Pane(_)) {
                if let Some(target) = drag.target {
                    paint_drop_preview(
                        ui,
                        pal,
                        rect,
                        &layout,
                        &pane_tab_rects,
                        target,
                    );
                }
            }
        }
        if !ui.input(|i| i.pointer.primary_down())
            && self
                .tab_drag
                .as_ref()
                .is_some_and(|d| matches!(d.origin, DragOrigin::Pane(_)))
        {
            let drag = self.tab_drag.take().expect("checked");
            self.finish_main_tab_drag(&ctx, drag, &layout, &pane_tab_rects);
        }
        if let Some(drag) = &self.tab_drag {
            if matches!(drag.origin, DragOrigin::Pane(_)) {
                if let Some(title) = self
                    .tabs
                    .get(&drag.tab)
                    .map(|tab| tab.doc.borrow().title.clone())
                {
                    paint_tab_ghost(&ctx, pal, &title, drag.pointer, drag.grab_x);
                }
            }
        }
        cmd
    }

    /// Render every pop-out window through egui immediate viewports. Each
    /// window has its own tab strip/top bar/rail/status bar and shares the same
    /// `Document` objects (textures, marks, undo, text cache) with the main
    /// workspace.
    fn show_popouts(&mut self, ctx: &egui::Context, pal: &Palette) {
        let mut ids: Vec<PopoutId> = self.workspace.popouts.iter().map(|p| p.id).collect();
        ids.sort_unstable();
        let icon = if pal.dark {
            self.icon_dark.clone()
        } else {
            self.icon_light.clone()
        };
        for id in ids {
            if self.workspace.popout(id).is_none() {
                continue;
            }
            let Some(mut popout) = self.workspace.remove_popout(id) else {
                continue;
            };
            let is_new_window = !self.popout_ui.contains_key(&id);
            let mut pui = self.popout_ui.remove(&id).unwrap_or_default();
            let title = popout
                .active
                .and_then(|tab| self.tabs.get(&tab))
                .map(|tab| tab.doc.borrow().title.clone())
                .unwrap_or_else(|| "jpdf".to_string());
            let builder = ViewportBuilder::default()
                .with_title(format!("{title} — jpdf"))
                .with_position(pos2(popout.x, popout.y))
                .with_inner_size(vec2(popout.width, popout.height))
                .with_min_inner_size(vec2(420.0, 280.0))
                .with_icon(icon.clone());
            let viewport_id = ViewportId::from_hash_of(("jpdf-popout-window", id));
            let mut outcome = PopoutOutcome::default();
            {
                let popout_ref = &mut popout;
                ctx.show_viewport_immediate(viewport_id, builder, |ui, _class| {
                    self.popout_window_ui(ui, pal, popout_ref, &mut pui, &mut outcome);
                });
            }
            if is_new_window {
                // New top-level windows need the big (taskbar) icon applied
                // explicitly; the viewport icon only covers ICON_SMALL.
                crate::shell::sync_window_icon(pal.dark);
            }
            self.popout_ui.insert(id, pui);
            if outcome.close_requested {
                self.workspace.add_popout(popout);
                self.close_popout(id);
            } else {
                if outcome
                    .actions
                    .iter()
                    .any(|a| matches!(a, PopoutAction::DockAll))
                {
                    self.workspace.add_popout(popout);
                    self.dock_popout(id);
                } else {
                    self.workspace.add_popout(popout);
                    for action in outcome.actions {
                        match action {
                            PopoutAction::CloseTab(tab) => self.close_tab(tab),
                            PopoutAction::DockTab(tab) => self.dock_popout_tab(tab, None),
                            PopoutAction::DockAll => {}
                        }
                    }
                }
                if outcome.changed {
                    self.workspace_dirty = true;
                }
                if self.workspace.popout(id).is_none() {
                    self.popout_ui.remove(&id);
                    ctx.send_viewport_cmd_to(viewport_id, ViewportCommand::Close);
                }
            }
        }
    }

    fn popout_window_ui(
        &mut self,
        ui: &mut Ui,
        pal: &Palette,
        popout: &mut Popout,
        pui: &mut PopoutUi,
        outcome: &mut PopoutOutcome,
    ) {
        let ctx = ui.ctx().clone();
        let screen_rect = ui.max_rect();
        let JpdfApp {
            tabs,
            settings,
            logo_dark,
            logo_light,
            tab_drag,
            zoom_focus,
            ..
        } = self;
        let multiple_bookmarks = settings.multiple_bookmarks;

        let info = ctx.input(|i| i.viewport().clone());
        if info.close_requested() {
            outcome.close_requested = true;
        }
        if let Some(inner) = info.inner_rect {
            let outer = info.outer_rect.unwrap_or(inner);
            popout.x = outer.min.x;
            popout.y = outer.min.y;
            popout.width = inner.width();
            popout.height = inner.height();
        }
        popout.tabs.retain(|tab| tabs.contains_key(tab));
        popout.normalize();
        if popout.tabs.is_empty() {
            outcome.close_requested = true;
            return;
        }

        // Tab strip for this window + in-window reorder / dock-back drag.
        egui::Panel::top(Id::unique(("jpdf-popout-tabs", popout.id)))
            .exact_size(metrics::TABSTRIP_HEIGHT)
            .frame(Frame::NONE.fill(pal.surface).inner_margin(Margin::same(0)))
            .show(ui, |ui| {
                let rect = ui.max_rect();
                let entries = tab_entries_for(tabs, &popout.tabs);
                let accent_active = zoom_focus.is_some_and(|focus| popout.active == Some(focus));
                let out = tabstrip_paint(
                    ui,
                    pal,
                    rect,
                    &entries,
                    popout.active,
                    accent_active,
                    false,
                    tab_drag.as_ref(),
                    true,
                    Id::unique(("jpdf-popout-strip", popout.id)),
                );
                let strip_tabs = out.tab_rects.clone();
                if out.empty_clicked {
                    *zoom_focus = None;
                }
                if let Some((tab, grab_x)) = out.drag_started
                    && tab_drag.is_none()
                {
                    let pointer = ui
                        .input(|i| i.pointer.latest_pos())
                        .unwrap_or_else(|| rect.center());
                    *zoom_focus = Some(tab);
                    *tab_drag = Some(TabDrag {
                        tab,
                        origin: DragOrigin::Popout(popout.id),
                        grab_x,
                        pointer,
                        target: None,
                    });
                }
                if let Some(tab) = out.activate {
                    *zoom_focus = Some(tab);
                    if popout.active != Some(tab) {
                        popout.active = Some(tab);
                        pui.page_input = None;
                        pui.open_menu = None;
                        outcome.changed = true;
                    }
                }
                if let Some(tab) = out.close {
                    outcome.actions.push(PopoutAction::CloseTab(tab));
                }
                if let Some(tab) = out.dock {
                    outcome.actions.push(PopoutAction::DockTab(tab));
                }
                if out.dock_all {
                    outcome.actions.push(PopoutAction::DockAll);
                }
                if let Some(drag) = tab_drag.as_mut() {
                    if drag.origin == DragOrigin::Popout(popout.id) {
                        let pointer_now = ui.input(|i| i.pointer.latest_pos());
                        if let Some(pointer) = pointer_now {
                            drag.pointer = pointer;
                        }
                        let target = if pointer_now.is_none()
                            || !screen_rect.contains(drag.pointer)
                        {
                            Some(DragTarget::Outside)
                        } else if drag.pointer.y <= rect.max.y
                            && drag.pointer.y >= rect.min.y
                            && drag.pointer.x >= rect.min.x
                            && drag.pointer.x <= rect.max.x
                        {
                            let index = strip_tabs
                                .iter()
                                .filter(|(_, r)| drag.pointer.x > r.center().x)
                                .count();
                            Some(DragTarget::PopoutStrip {
                                popout: popout.id,
                                index,
                            })
                        } else {
                            None
                        };
                        drag.target = target;
                    }
                }
                if let Some(drag) = tab_drag.as_ref() {
                    if drag.origin == DragOrigin::Popout(popout.id) {
                        if let Some(DragTarget::PopoutStrip { popout: pid, index }) = drag.target
                            && pid == popout.id
                        {
                            paint_strip_insertion(ui, pal, rect, &strip_tabs, index);
                        }
                    }
                }
                if !ui.input(|i| i.pointer.primary_down())
                    && tab_drag
                        .as_ref()
                        .is_some_and(|d| d.origin == DragOrigin::Popout(popout.id))
                {
                    let drag = tab_drag.take().expect("checked");
                    match drag.target {
                        Some(DragTarget::PopoutStrip {
                            popout: pid,
                            index,
                        }) if pid == popout.id => {
                            if let Some(from_idx) =
                                popout.tabs.iter().position(|&t| t == drag.tab)
                            {
                                let target_idx = if from_idx < index {
                                    index.saturating_sub(1)
                                } else {
                                    index
                                };
                                popout.tabs.remove(from_idx);
                                let insert = target_idx.min(popout.tabs.len());
                                popout.tabs.insert(insert, drag.tab);
                                popout.active = Some(drag.tab);
                                *zoom_focus = Some(drag.tab);
                                pui.page_input = None;
                                pui.open_menu = None;
                                outcome.changed = true;
                            }
                        }
                        Some(DragTarget::Outside) => {
                            outcome.actions.push(PopoutAction::DockTab(drag.tab));
                        }
                        _ => {}
                    }
                }
                if let Some(drag) = tab_drag.as_ref() {
                    if drag.origin == DragOrigin::Popout(popout.id) {
                        if let Some(title) =
                            tabs.get(&drag.tab).map(|tab| tab.doc.borrow().title.clone())
                        {
                            paint_tab_ghost(&ctx, pal, &title, drag.pointer, drag.grab_x);
                        }
                    }
                }
            });

        // Keyboard handling for the focused pop-out window.
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            if pui.page_input.is_some() {
                pui.page_input = None;
            } else if pui.open_menu.is_some() {
                pui.open_menu = None;
            } else if pui.fullscreen {
                pui.fullscreen = false;
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
            } else if let Some(tab) = popout.active.and_then(|id| tabs.get_mut(&id)) {
                if tab.viewer.has_note_popover() {
                    tab.viewer.close_note_popover();
                } else {
                    tab.viewer.clear_selection();
                }
            }
        }
        if !ctx.egui_wants_keyboard_input() && ui.input(|i| i.key_pressed(Key::F11)) {
            pui.fullscreen = !pui.fullscreen;
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(pui.fullscreen));
        }
        if pui.page_input.is_none()
            && pui.open_menu.is_none()
            && !ctx.egui_wants_keyboard_input()
        {
            if let Some(action) = consume_zoom_shortcuts(&ctx) {
                apply_zoom_action_to_tabs(tabs, *zoom_focus, action);
            }
            if let Some(tab) = popout.active.and_then(|id| tabs.get_mut(&id)) {
                viewer_shortcuts(&ctx, &mut tab.viewer);
            }
        }

        let mut toggle_fullscreen = false;
        let mut topbar_zoom: Option<ZoomAction> = None;
        let topbar = egui::Panel::top(Id::unique(("jpdf-popout-topbar", popout.id)))
            .exact_size(metrics::TOPBAR_HEIGHT)
            .frame(Frame::NONE.fill(pal.surface).inner_margin(Margin::same(0)))
            .show(ui, |ui| {
                let Some(tab_id) = popout.active else {
                    return;
                };
                let Some(tab) = tabs.get_mut(&tab_id) else {
                    return;
                };
                let mut no_drawer = false;
                let result = JpdfApp::topbar_ui(
                    ui,
                    pal,
                    TopbarParams {
                        viewer: &mut tab.viewer,
                        page_input: &mut pui.page_input,
                        open_menu: &mut pui.open_menu,
                        drawer_open: &mut no_drawer,
                        fullscreen: &mut pui.fullscreen,
                        logo_dark,
                        logo_light,
                        popout: true,
                        id_salt: popout.id,
                    },
                );
                if matches!(result.cmd, Some(AppCmd::ToggleFullscreen)) {
                    toggle_fullscreen = true;
                }
                if let Some(action) = result.zoom {
                    topbar_zoom = Some(action);
                }
            });
        if toggle_fullscreen {
            pui.fullscreen = !pui.fullscreen;
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(pui.fullscreen));
        }
        if let Some(action) = topbar_zoom {
            apply_zoom_action_to_tabs(tabs, *zoom_focus, action);
        }

        let bottom = egui::Panel::bottom(Id::unique(("jpdf-popout-status", popout.id)))
            .exact_size(metrics::STATUSBAR_HEIGHT)
            .frame(Frame::NONE.fill(pal.surface).inner_margin(Margin::same(0)))
            .show(ui, |ui| {
                if let Some(tab_id) = popout.active
                    && let Some(tab) = tabs.get_mut(&tab_id)
                {
                    JpdfApp::statusbar_ui(ui, pal, &mut tab.viewer);
                }
            });

        let rail = egui::Panel::left(Id::unique(("jpdf-popout-rail", popout.id)))
            .exact_size(metrics::RAIL_WIDTH)
            .frame(Frame::NONE.fill(pal.surface).inner_margin(Margin::same(0)))
            .show(ui, |ui| {
                if let Some(tab_id) = popout.active
                    && let Some(tab) = tabs.get_mut(&tab_id)
                {
                    JpdfApp::rail_ui(
                        ui,
                        pal,
                        &mut tab.viewer,
                        multiple_bookmarks,
                        &mut pui.bookmark_drag,
                    );
                }
            });

        {
            let painter = ui.painter().with_clip_rect(screen_rect);
            painter.hline(
                topbar.response.rect.x_range(),
                topbar.response.rect.max.y - 0.5,
                Stroke::new(1.0, pal.hairline),
            );
            painter.hline(
                bottom.response.rect.x_range(),
                bottom.response.rect.min.y + 0.5,
                Stroke::new(1.0, pal.hairline),
            );
            painter.vline(
                rail.response.rect.max.x - 0.5,
                rail.response.rect.y_range(),
                Stroke::new(1.0, pal.hairline),
            );
        }

        let mut focused_stage_drawn = false;
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(pal.desk).inner_margin(Margin::same(0)))
            .show(ui, |ui| {
                let stage_rect = ui.max_rect();
                if ui.input(|i| i.pointer.any_pressed())
                    && ui
                        .input(|i| i.pointer.latest_pos())
                        .is_some_and(|pos| stage_rect.contains(pos))
                {
                    *zoom_focus = popout.active;
                }
                if let Some(tab_id) = popout.active
                    && let Some(tab) = tabs.get_mut(&tab_id)
                {
                    let allow = *zoom_focus == Some(tab_id);
                    let handled = tab.viewer.stage_ui(ui, pal, &[], allow);
                    if allow && handled {
                        focused_stage_drawn = true;
                    }
                }
            });
        let zoom_delta = ctx.input(|i| i.zoom_delta());
        if (zoom_delta - 1.0).abs() > 0.0005 && !focused_stage_drawn {
            apply_zoom_factor_to_tabs(tabs, *zoom_focus, zoom_delta);
        }

        if pui.bookmark_drag {
            if let Some(pos) = ctx.pointer_latest_pos() {
                let painter = ctx.layer_painter(egui::LayerId::new(
                    Order::Foreground,
                    Id::unique(("jpdf-popout-bookmark-ghost", popout.id)),
                ));
                paint_icon(
                    &painter,
                    Rect::from_center_size(pos + vec2(8.0, 10.0), Vec2::splat(18.0)),
                    Icon::Bookmark,
                    pal.accent_text,
                    1.7,
                );
                ctx.set_cursor_icon(CursorIcon::Grabbing);
            }
        }
    }

    fn toast_ui(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some((message, _)) = &self.toast else {
            return;
        };
        let screen = ctx.content_rect();
        let reading = !self.show_library && !self.workspace.is_empty();
        let bottom = if reading {
            metrics::STATUSBAR_HEIGHT + 14.0
        } else {
            18.0
        };
        // Inverse chip: near-black on the light theme, paper on the dark theme.
        let fill = pal.ink;
        let fg = if pal.dark { pal.desk } else { pal.surface };
        egui::Area::new(Id::unique("jpdf-toast"))
            .order(Order::Foreground)
            .interactable(false)
            .pivot(Align2::CENTER_BOTTOM)
            .fixed_pos(pos2(screen.center().x, screen.max.y - bottom))
            .show(ctx, |ui| {
                Frame::NONE
                    .fill(fill)
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::symmetric(14, 9))
                    .shadow(popover_shadow(pal))
                    .show(ui, |ui| {
                        ui.set_max_width(screen.width() * 0.6);
                        ui.label(RichText::new(message).font(fonts::ui(12.5)).color(fg));
                    });
            });
    }
}

impl eframe::App for JpdfApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.tick(&ctx);
        self.handle_shortcuts(&ctx);

        let pal = theme::active_palette(&ctx);
        // Keep the runtime window/taskbar icon in sync with the theme: the light
        // theme uses the inverted (white-tile) logo variant.
        if self.window_icon_dark != Some(pal.dark) {
            let icon = if pal.dark {
                self.icon_dark.clone()
            } else {
                self.icon_light.clone()
            };
            ctx.send_viewport_cmd(ViewportCommand::Icon(Some(icon)));
            crate::shell::sync_window_icon(pal.dark);
            self.window_icon_dark = Some(pal.dark);
        }
        let budget = self.settings.cache_budget_mb as usize * 1024 * 1024;

        // Collect finished engine work before clearing the desired sets for
        // this frame; uploads land in the shared per-document texture cache.
        self.drain_engine_results(&ctx, budget);
        self.clear_desired_sets();

        if self.drawer_open {
            let empty = self
                .workspace
                .active_tab()
                .and_then(|id| self.tabs.get(&id))
                .is_none_or(|tab| tab.doc.borrow().annotations.is_empty());
            if empty {
                self.drawer_open = false;
            }
        }

        let workspace_visible = !self.show_library && !self.workspace.is_empty();
        let mut cmd: Option<AppCmd> = None;
        if workspace_visible {
            let top = egui::Panel::top("jpdf-topbar")
                .exact_size(metrics::TOPBAR_HEIGHT)
                .frame(Frame::NONE.fill(pal.surface).inner_margin(Margin::same(0)))
                .show(ui, |ui| self.main_topbar_ui(ui, &pal));
            if let Some(c) = top.inner {
                cmd = Some(c);
            }

            let bottom = egui::Panel::bottom("jpdf-statusbar")
                .exact_size(metrics::STATUSBAR_HEIGHT)
                .frame(Frame::NONE.fill(pal.surface).inner_margin(Margin::same(0)))
                .show(ui, |ui| self.main_statusbar_ui(ui, &pal));

            let rail = egui::Panel::left("jpdf-rail")
                .exact_size(metrics::RAIL_WIDTH)
                .frame(Frame::NONE.fill(pal.surface).inner_margin(Margin::same(0)))
                .show(ui, |ui| self.main_rail_ui(ui, &pal));

            let mut drawer_rect: Option<Rect> = None;
            if self.drawer_open {
                let drawer = egui::Panel::right("jpdf-marks")
                    .exact_size(metrics::DRAWER_WIDTH)
                    .frame(Frame::NONE.fill(pal.surface).inner_margin(Margin::same(0)))
                    .show(ui, |ui| self.main_drawer_ui(ui, &pal));
                drawer_rect = Some(drawer.response.rect);
                if let Some(c) = drawer.inner {
                    cmd = Some(c);
                }
            }

            // Hairlines between the flat chrome planes (separation without shadows).
            {
                let painter = ui.painter();
                painter.hline(
                    top.response.rect.x_range(),
                    top.response.rect.max.y - 0.5,
                    Stroke::new(1.0, pal.hairline),
                );
                painter.hline(
                    bottom.response.rect.x_range(),
                    bottom.response.rect.min.y + 0.5,
                    Stroke::new(1.0, pal.hairline),
                );
                painter.vline(
                    rail.response.rect.max.x - 0.5,
                    rail.response.rect.y_range(),
                    Stroke::new(1.0, pal.hairline),
                );
                if let Some(rect) = drawer_rect {
                    painter.vline(rect.min.x + 0.5, rect.y_range(), Stroke::new(1.0, pal.hairline));
                }
            }

            // Overlays that sit above the stage must not let pointer events
            // fall through to the document.
            let mut blocked: Vec<Rect> = drawer_rect.into_iter().collect();
            if self.update_dialog.is_some() {
                blocked.push(ctx.content_rect());
            }
            let central = egui::CentralPanel::default()
                .frame(Frame::NONE.fill(pal.desk).inner_margin(Margin::same(0)))
                .show(ui, |ui| self.workspace_ui(ui, &pal, &blocked));
            if let Some(c) = central.inner {
                cmd = Some(c);
            }
        } else {
            let home_logo = if pal.dark { &self.logo_dark } else { &self.logo_light };
            let has_workspace = !self.workspace.is_empty();
            let side = egui::Panel::left("jpdf-sidebar")
                .exact_size(metrics::SIDEBAR_WIDTH)
                .frame(Frame::NONE.fill(pal.surface).inner_margin(Margin::same(0)))
                .show(ui, |ui| {
                    Self::sidebar_ui(ui, &pal, &mut self.home_page, home_logo, has_workspace)
                });
            if let Some(c) = side.inner {
                cmd = Some(c);
            }
            ui.painter().vline(
                side.response.rect.max.x - 0.5,
                side.response.rect.y_range(),
                Stroke::new(1.0, pal.hairline),
            );
            let central = egui::CentralPanel::default()
                .frame(Frame::NONE.fill(pal.desk).inner_margin(Margin::same(0)))
                .show(ui, |ui| match self.home_page {
                    HomePage::Library => self.library_ui(ui, &pal),
                    HomePage::Settings => {
                        self.settings_ui(&ctx, ui, &pal);
                        None
                    }
                });
            if let Some(c) = central.inner {
                cmd = Some(c);
            }
        }

        // Pop-out windows share the documents and engine generations with the
        // main workspace and stay alive even while the main window shows the
        // library.
        self.show_popouts(&ctx, &pal);

        if self.bookmark_drag {
            if let Some(pos) = ctx.pointer_latest_pos() {
                let painter = ctx.layer_painter(egui::LayerId::new(
                    Order::Foreground,
                    Id::unique("jpdf-bookmark-ghost"),
                ));
                paint_icon(
                    &painter,
                    Rect::from_center_size(pos + vec2(8.0, 10.0), Vec2::splat(18.0)),
                    Icon::Bookmark,
                    pal.accent_text,
                    1.7,
                );
                ctx.set_cursor_icon(CursorIcon::Grabbing);
            }
        }
        if let Some(cmd) = cmd {
            self.handle_cmd(&ctx, cmd);
        }
        self.toast_ui(&ctx, &pal);
        self.update_dialog_ui(&ctx, &pal);

        self.dispatch_requests();
        self.sync_data();
        self.sync_covers();
        self.sync_window_title(&ctx);
        if self.workspace_dirty {
            self.save_workspace();
            self.workspace_dirty = false;
        }
    }

    fn on_exit(&mut self) {
        self.sync_data();
        self.save_workspace();
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        visuals.panel_fill.to_normalized_gamma_f32()
    }
}

// -------------------------------------------------------------------------
// Workspace tabs/panes/pop-outs & viewer shortcuts
// -------------------------------------------------------------------------

/// Apply one zoom command to a single view.
fn apply_zoom_action_to_viewer(viewer: &mut Viewer, action: ZoomAction) {
    match action {
        ZoomAction::ZoomIn => viewer.zoom_by(1.2),
        ZoomAction::ZoomOut => viewer.zoom_by(1.0 / 1.2),
        ZoomAction::ActualSize => viewer.reset_zoom_100(),
        ZoomAction::FitWidth => viewer.set_zoom_mode(ZoomMode::Width),
        ZoomAction::FitHeight => viewer.set_zoom_mode(ZoomMode::Height),
    }
}

/// Zoom dispatch: with a focused tab only that tab zooms; with no focused
/// tab every open tab zooms by the same command (same relative step).
fn apply_zoom_action_to_tabs(
    tabs: &mut HashMap<TabId, Tab>,
    focused: Option<TabId>,
    action: ZoomAction,
) {
    if let Some(tab) = focused.and_then(|id| tabs.get_mut(&id)) {
        apply_zoom_action_to_viewer(&mut tab.viewer, action);
        return;
    }
    for tab in tabs.values_mut() {
        apply_zoom_action_to_viewer(&mut tab.viewer, action);
    }
}

fn apply_zoom_factor_to_tabs(
    tabs: &mut HashMap<TabId, Tab>,
    focused: Option<TabId>,
    factor: f32,
) {
    if let Some(tab) = focused.and_then(|id| tabs.get_mut(&id)) {
        tab.viewer.zoom_by(factor);
        return;
    }
    for tab in tabs.values_mut() {
        tab.viewer.zoom_by(factor);
    }
}

/// Keyboard zoom shortcuts (`Ctrl+0`, `Ctrl+=`/`+`, `Ctrl+-`), consumed once
/// per frame and dispatched with the focused/all-tab rule.
fn consume_zoom_shortcuts(ctx: &egui::Context) -> Option<ZoomAction> {
    if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Num0))) {
        return Some(ZoomAction::ActualSize);
    }
    if ctx.input_mut(|i| {
        i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Equals))
            || i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Plus))
    }) {
        return Some(ZoomAction::ZoomIn);
    }
    if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Minus))) {
        return Some(ZoomAction::ZoomOut);
    }
    None
}

/// Shared viewer shortcuts (also used inside pop-out windows).
fn viewer_shortcuts(ctx: &egui::Context, viewer: &mut Viewer) {
    // egui-winit turns Ctrl+C into `Event::Copy` rather than a key event, so
    // take that event for the document selection when no text field has focus.
    let copy_event = ctx.input_mut(|i| {
        let mut found = false;
        i.events.retain(|event| {
            if matches!(event, egui::Event::Copy) {
                found = true;
                false
            } else {
                true
            }
        });
        found
    });
    let copy_shortcut =
        ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::C)));
    if copy_event || copy_shortcut {
        if let Some(text) = viewer.selected_text().map(str::to_string) {
            ctx.copy_text(text);
            viewer.set_notice("Text copied to clipboard.");
        }
    }
    // Undo / redo marks (shared per document).
    if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Z))) {
        viewer.undo();
    }
    if ctx.input_mut(|i| {
        i.consume_shortcut(&KeyboardShortcut::new(
            Modifiers {
                shift: true,
                ..Modifiers::COMMAND
            },
            Key::Z,
        )) || i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Y))
    }) {
        viewer.redo();
    }
    // Tools: V select, N note, P marker.
    for tool in [Tool::Select, Tool::Note, Tool::Marker] {
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, tool.key())) {
            viewer.set_tool(tool);
        }
    }
    match viewer.layout {
        LayoutMode::Paged => {
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowRight))
                || ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::PageDown))
            {
                viewer.next_page();
            }
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowLeft))
                || ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::PageUp))
            {
                viewer.previous_page();
            }
        }
        LayoutMode::Scroll => {
            let step = (viewer.viewport_height() * 0.85).max(60.0);
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::PageDown)) {
                viewer.scroll_by(step);
            }
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::PageUp)) {
                viewer.scroll_by(-step);
            }
        }
    }
    if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Home)) {
        viewer.go_to_page(1);
    }
    if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::End)) {
        let last = viewer.page_count();
        viewer.go_to_page(last);
    }
}

fn tab_entries_for(tabs: &HashMap<TabId, Tab>, ids: &[TabId]) -> Vec<(TabId, String)> {
    ids.iter()
        .filter_map(|id| {
            let tab = tabs.get(id)?;
            Some((*id, tab.doc.borrow().title.clone()))
        })
        .collect()
}

struct StripOutput {
    activate: Option<TabId>,
    close: Option<TabId>,
    open_dialog: bool,
    drag_started: Option<(TabId, f32)>,
    popout: Option<TabId>,
    dock: Option<TabId>,
    dock_all: bool,
    empty_clicked: bool,
    tab_rects: Vec<(TabId, Rect)>,
}

fn tab_widths(ui: &Ui, entries: &[(TabId, String)], available: f32) -> Vec<f32> {
    let count = entries.len();
    if count == 0 {
        return Vec::new();
    }
    let font = fonts::ui_medium(12.5);
    let available = available.max(24.0);
    let natural: Vec<f32> = entries
        .iter()
        .map(|(_, title)| {
            let text = text_width(ui, title, font.clone());
            (text + 10.0 + 6.0 + metrics::TAB_CLOSE_SIZE + 8.0)
                .clamp(metrics::TAB_MIN_WIDTH, metrics::TAB_MAX_WIDTH)
        })
        .collect();
    let total: f32 = natural.iter().sum();
    if total <= available {
        return natural;
    }
    let floor = metrics::TAB_MIN_WIDTH.min(available / count as f32);
    let extra_natural: f32 = natural.iter().map(|w| (w - floor).max(0.0)).sum();
    if extra_natural <= 0.01 {
        return vec![available / count as f32; count];
    }
    let room = (available - floor * count as f32).max(0.0);
    let scale = (room / extra_natural).clamp(0.0, 1.0);
    natural
        .iter()
        .map(|w| floor + (w - floor) * scale)
        .collect()
}

fn tabstrip_paint(
    ui: &mut Ui,
    pal: &Palette,
    strip_rect: Rect,
    entries: &[(TabId, String)],
    active: Option<TabId>,
    pane_active: bool,
    show_plus: bool,
    drag: Option<&TabDrag>,
    popout_host: bool,
    id: Id,
) -> StripOutput {
    let mut out = StripOutput {
        activate: None,
        close: None,
        open_dialog: false,
        drag_started: None,
        popout: None,
        dock: None,
        dock_all: false,
        empty_clicked: false,
        tab_rects: Vec::new(),
    };
    if strip_rect.width() <= 1.0 || strip_rect.height() <= 1.0 {
        return out;
    }
    let empty_resp = ui.interact(strip_rect, id.with("empty"), Sense::click());
    let painter = ui.painter().with_clip_rect(strip_rect);
    painter.rect_filled(strip_rect, 0.0, pal.surface);
    painter.hline(
        strip_rect.x_range(),
        strip_rect.max.y - 0.5,
        Stroke::new(1.0, pal.hairline),
    );

    let plus_space = if show_plus { 30.0 } else { 0.0 };
    let available = (strip_rect.width() - 12.0 - plus_space).max(24.0);
    let widths = tab_widths(ui, entries, available);
    let tab_h = (strip_rect.height() - 4.0).max(16.0);
    let tab_y = strip_rect.center().y - tab_h * 0.5;
    let close_size = metrics::TAB_CLOSE_SIZE;
    let mut x = strip_rect.min.x + 4.0;

    enum CtxAction {
        Popout,
        Dock,
        DockAll,
        Close,
    }

    for ((tab_id, title), width) in entries.iter().zip(widths.iter()) {
        let tab_rect = Rect::from_min_size(pos2(x, tab_y), vec2(*width, tab_h));
        x += *width + 2.0;
        let is_active = active == Some(*tab_id);

        let tab_resp = ui.interact(tab_rect, id.with(("tab", *tab_id)), Sense::click_and_drag());
        let close_rect = Rect::from_center_size(
            pos2(
                tab_rect.max.x - 6.0 - close_size * 0.5,
                tab_rect.center().y,
            ),
            Vec2::splat(close_size),
        );
        let close_resp = ui.interact(close_rect, id.with(("close", *tab_id)), Sense::click());
        let close_hovered = close_resp.hovered();
        let tab_hovered = tab_resp.hovered() || close_hovered || tab_resp.dragged();
        let show_close = is_active || tab_hovered;

        let mut ctx_action: Option<CtxAction> = None;
        Popup::context_menu(&tab_resp)
            .frame(popover_frame(pal))
            .layout(Layout::top_down_justified(Align::Min))
            .width(188.0)
            .show(|ui| {
                ui.set_width(176.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                if popout_host {
                    if menu_item(
                        ui,
                        pal,
                        Some(Icon::Columns),
                        "Dock to main window",
                        None,
                        None,
                    )
                    .clicked()
                    {
                        ctx_action = Some(CtxAction::Dock);
                        ui.close();
                    }
                    if entries.len() > 1
                        && menu_item(
                            ui,
                            pal,
                            Some(Icon::Columns),
                            "Dock all tabs to main window",
                            None,
                            None,
                        )
                        .clicked()
                    {
                        ctx_action = Some(CtxAction::DockAll);
                        ui.close();
                    }
                } else if menu_item(ui, pal, Some(Icon::Columns), "Pop out tab", None, None)
                    .clicked()
                {
                    ctx_action = Some(CtxAction::Popout);
                    ui.close();
                }
                menu_divider(ui, pal);
                if menu_item(ui, pal, Some(Icon::X), "Close tab", None, None).clicked() {
                    ctx_action = Some(CtxAction::Close);
                    ui.close();
                }
            });
        match ctx_action {
            Some(CtxAction::Popout) => out.popout = Some(*tab_id),
            Some(CtxAction::Dock) => out.dock = Some(*tab_id),
            Some(CtxAction::DockAll) => out.dock_all = true,
            Some(CtxAction::Close) => out.close = Some(*tab_id),
            None => {
                if close_resp.clicked() {
                    out.close = Some(*tab_id);
                } else if tab_resp.clicked() {
                    out.activate = Some(*tab_id);
                }
                if tab_resp.drag_started() {
                    let grab_x = tab_resp
                        .interact_pointer_pos()
                        .map(|p| p.x - tab_rect.min.x)
                        .unwrap_or(width * 0.5);
                    out.drag_started = Some((*tab_id, grab_x));
                }
            }
        }

        // Paint the tab surface/state.
        let radius = CornerRadius::same(4);
        let dragged = drag.is_some_and(|d| d.tab == *tab_id);
        if is_active {
            if pane_active {
                painter.rect_filled(tab_rect, radius, pal.accent_soft);
                painter.rect_stroke(
                    tab_rect.shrink(0.5),
                    radius,
                    Stroke::new(1.0, pal.accent_soft_border),
                    StrokeKind::Inside,
                );
                let bar = Rect::from_min_size(
                    pos2(tab_rect.min.x + 4.0, tab_rect.max.y - 2.0),
                    vec2((tab_rect.width() - 8.0).max(2.0), 2.0),
                );
                painter.rect_filled(bar, CornerRadius::same(1), pal.accent);
            } else {
                painter.rect_filled(tab_rect, radius, pal.surface_alt);
                painter.rect_stroke(
                    tab_rect.shrink(0.5),
                    radius,
                    Stroke::new(1.0, pal.hairline_soft),
                    StrokeKind::Inside,
                );
            }
        } else if dragged {
            painter.rect_filled(tab_rect, radius, pal.pressed);
        } else if tab_hovered {
            painter.rect_filled(tab_rect, radius, pal.hover);
        }

        let text_color = if is_active && pane_active {
            pal.accent_text
        } else if is_active || tab_hovered {
            pal.ink
        } else {
            pal.muted
        };
        let font = if is_active {
            fonts::ui_medium(12.5)
        } else {
            fonts::ui(12.5)
        };
        let text_left = tab_rect.min.x + 10.0;
        let text_max = (close_rect.min.x - 4.0 - text_left).max(0.0);
        let mut truncated = false;
        if text_max > 4.0 {
            let full_w = text_width(ui, title, font.clone());
            truncated = full_w > text_max;
            paint_truncated(
                &painter,
                pos2(text_left, tab_rect.center().y - 8.5),
                text_max,
                title,
                font,
                text_color,
            );
        }
        if show_close {
            if close_hovered {
                painter.rect_filled(close_rect, CornerRadius::same(3), pal.hover);
            }
            let icon_color = if close_hovered {
                pal.ink
            } else if is_active && pane_active {
                pal.accent_text
            } else {
                pal.muted
            };
            paint_icon(
                &painter,
                Rect::from_center_size(close_rect.center(), Vec2::splat(12.0)),
                Icon::X,
                icon_color,
                1.6,
            );
        }
        if tab_hovered || close_hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let close_resp = close_resp.on_hover_text("Close tab");
        let _ = close_resp;
        if truncated && !close_hovered {
            let _ = tab_resp.on_hover_text(title);
        }
        out.tab_rects.push((*tab_id, tab_rect));
    }

    if show_plus {
        let plus_rect = Rect::from_center_size(
            pos2((x + 1.0 + 13.0).min(strip_rect.max.x - 14.0), strip_rect.center().y),
            Vec2::splat(26.0),
        );
        let resp = ui.interact(plus_rect, id.with("plus"), Sense::click());
        if resp.hovered() {
            painter.rect_filled(plus_rect, CornerRadius::same(4), pal.hover);
        }
        paint_icon(
            &painter,
            Rect::from_center_size(plus_rect.center(), Vec2::splat(14.0)),
            Icon::Plus,
            if resp.hovered() { pal.ink } else { pal.text },
            1.7,
        );
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if resp
            .on_hover_text("Open PDF in a new tab (Ctrl+O)")
            .clicked()
        {
            out.open_dialog = true;
        }
    }
    let other_action = out.activate.is_some()
        || out.close.is_some()
        || out.open_dialog
        || out.drag_started.is_some()
        || out.popout.is_some()
        || out.dock.is_some()
        || out.dock_all;
    out.empty_clicked = empty_resp.clicked() && !other_action;
    out
}

fn paint_strip_insertion(
    ui: &Ui,
    pal: &Palette,
    strip_rect: Rect,
    tab_rects: &[(TabId, Rect)],
    index: usize,
) {
    let x = if index < tab_rects.len() {
        tab_rects[index].1.min.x - 1.0
    } else {
        tab_rects
            .last()
            .map(|(_, r)| r.max.x + 1.0)
            .unwrap_or(strip_rect.min.x + 8.0)
    };
    let line = Rect::from_center_size(
        pos2(x, strip_rect.center().y),
        vec2(2.0, (strip_rect.height() - 10.0).max(4.0)),
    );
    ui.painter()
        .with_clip_rect(strip_rect)
        .rect_filled(line, CornerRadius::same(1), pal.accent);
}

fn compute_main_drop_target(
    layout: &WorkspaceLayout,
    pane_tabs: &[(PaneId, Vec<(TabId, Rect)>)],
    pointer: Pos2,
) -> Option<DragTarget> {
    let pane_layout = layout.panes.iter().find(|pl| pl.rect.contains(pointer))?;
    let pane = pane_layout.pane;
    let strip_bottom = pane_layout.rect.min.y + metrics::TABSTRIP_HEIGHT;
    if pointer.y < strip_bottom {
        let rects: &[(TabId, Rect)] = pane_tabs
            .iter()
            .find(|(p, _)| *p == pane)
            .map(|(_, r)| r.as_slice())
            .unwrap_or(&[]);
        let index = rects
            .iter()
            .filter(|(_, r)| pointer.x > r.center().x)
            .count();
        Some(DragTarget::Strip { pane, index })
    } else {
        let stage_rect = Rect::from_min_max(
            pos2(pane_layout.rect.min.x, strip_bottom),
            pane_layout.rect.max,
        );
        if stage_rect.contains(pointer) {
            Some(DragTarget::Zone {
                pane,
                zone: crate::workspace::drop_zone(stage_rect, pointer),
            })
        } else {
            None
        }
    }
}

fn paint_drop_preview(
    ui: &Ui,
    pal: &Palette,
    clip: Rect,
    layout: &WorkspaceLayout,
    pane_tabs: &[(PaneId, Vec<(TabId, Rect)>)],
    target: DragTarget,
) {
    let painter = ui.painter().with_clip_rect(clip);
    match target {
        DragTarget::Strip { pane, index } => {
            let Some(pane_layout) = layout.panes.iter().find(|pl| pl.pane == pane) else {
                return;
            };
            let strip_rect = Rect::from_min_size(
                pane_layout.rect.min,
                vec2(
                    pane_layout.rect.width(),
                    metrics::TABSTRIP_HEIGHT.min(pane_layout.rect.height()),
                ),
            );
            let rects: &[(TabId, Rect)] = pane_tabs
                .iter()
                .find(|(p, _)| *p == pane)
                .map(|(_, r)| r.as_slice())
                .unwrap_or(&[]);
            let x = if index < rects.len() {
                rects[index].1.min.x - 1.0
            } else {
                rects
                    .last()
                    .map(|(_, r)| r.max.x + 1.0)
                    .unwrap_or(strip_rect.min.x + 8.0)
            };
            let line = Rect::from_center_size(
                pos2(x, strip_rect.center().y),
                vec2(2.0, (strip_rect.height() - 10.0).max(4.0)),
            );
            painter.rect_filled(line, CornerRadius::same(1), pal.accent);
        }
        DragTarget::Zone { pane, zone } => {
            let Some(pane_layout) = layout.panes.iter().find(|pl| pl.pane == pane) else {
                return;
            };
            let strip_h = metrics::TABSTRIP_HEIGHT.min(pane_layout.rect.height());
            let stage = Rect::from_min_max(
                pos2(pane_layout.rect.min.x, pane_layout.rect.min.y + strip_h),
                pane_layout.rect.max,
            );
            let preview = match zone {
                DropZone::Center => stage,
                DropZone::Left => {
                    Rect::from_min_max(stage.min, pos2(stage.center().x, stage.max.y))
                }
                DropZone::Right => {
                    Rect::from_min_max(pos2(stage.center().x, stage.min.y), stage.max)
                }
                DropZone::Top => {
                    Rect::from_min_max(stage.min, pos2(stage.max.x, stage.center().y))
                }
                DropZone::Bottom => {
                    Rect::from_min_max(pos2(stage.min.x, stage.center().y), stage.max)
                }
            }
            .shrink(2.0);
            let fill = if zone == DropZone::Center {
                with_alpha(pal.accent_soft, 0.38)
            } else {
                with_alpha(pal.accent_soft, 0.78)
            };
            painter.rect_filled(preview, CornerRadius::same(4), fill);
            painter.rect_stroke(
                preview,
                CornerRadius::same(4),
                Stroke::new(2.0, pal.accent),
                StrokeKind::Inside,
            );
        }
        _ => {}
    }
}

fn paint_tab_ghost(
    ctx: &egui::Context,
    pal: &Palette,
    title: &str,
    pointer: Pos2,
    grab_x: f32,
) {
    let painter = ctx.layer_painter(egui::LayerId::new(
        Order::Foreground,
        Id::unique("jpdf-tab-drag-ghost"),
    ));
    let font = fonts::ui_medium(12.5);
    let text_w = painter
        .layout_no_wrap(title.to_string(), font, pal.ink)
        .size()
        .x
        .min(180.0);
    let w = (text_w + 24.0).clamp(72.0, 204.0);
    let h = 28.0;
    let rect = Rect::from_min_size(
        pos2(pointer.x - grab_x, pointer.y - h * 0.5),
        vec2(w, h),
    );
    painter.rect_filled(rect, CornerRadius::same(4), pal.surface);
    painter.rect_stroke(
        rect.shrink(0.5),
        CornerRadius::same(4),
        Stroke::new(1.0, pal.hairline),
        StrokeKind::Inside,
    );
    paint_truncated(
        &painter,
        pos2(rect.min.x + 10.0, rect.center().y - 8.5),
        w - 20.0,
        title,
        fonts::ui_medium(12.5),
        pal.ink,
    );
}

// -------------------------------------------------------------------------
// Chrome widgets & helpers
// -------------------------------------------------------------------------

/// Wordmark lockup: the app icon tile followed by "jpdf" in Source Sans 3 Bold.
/// Returns the right edge of the painted wordmark.
fn paint_wordmark(
    painter: &egui::Painter,
    logo: &TextureHandle,
    left: f32,
    cy: f32,
    icon_size: f32,
    font_size: f32,
    color: Color32,
) -> f32 {
    let icon_rect = Rect::from_min_size(pos2(left, cy - icon_size * 0.5), Vec2::splat(icon_size));
    painter.image(
        logo.id(),
        icon_rect,
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
        Color32::WHITE,
    );
    let text_x = icon_rect.max.x + 7.0;
    let galley = painter.layout_no_wrap("jpdf".to_owned(), fonts::ui_bold(font_size), color);
    let size = galley.size();
    painter.galley(pos2(text_x, cy - size.y * 0.5), galley, color);
    text_x + size.x
}

/// Modal title row: semibold title on the left, 30 px close button on the right.
fn update_dialog_header(ui: &mut Ui, pal: &Palette, title: &str, close_requested: &mut bool) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(title)
                .font(fonts::ui_medium(22.0))
                .color(pal.ink),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if icon_button(ui, pal, Icon::X, "Close", false, true).clicked() {
                *close_requested = true;
            }
        });
    });
}

/// Scrollable release-notes well inside the update modal (fixed 280 px tall).
fn update_notes_well(ui: &mut Ui, pal: &Palette, notes: &str) {
    Frame::NONE
        .fill(pal.input_bg)
        .stroke(Stroke::new(1.0, pal.hairline_soft))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ScrollArea::vertical()
                .id_salt("jpdf-update-notes")
                .max_height(280.0)
                .min_scrolled_height(280.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(notes)
                            .font(fonts::ui(12.5))
                            .color(pal.text),
                    );
                });
        });
}

/// Thin accent progress bar (download progress; no animation).
fn update_progress_bar(ui: &mut Ui, pal: &Palette, fraction: f32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 6.0), Sense::hover());
    let painter = ui.painter().with_clip_rect(ui.clip_rect());
    let radius = CornerRadius::same(3);
    painter.rect_filled(rect, radius, pal.hairline);
    let filled_width = rect.width() * fraction.clamp(0.0, 1.0);
    if filled_width > 0.5 {
        let filled = Rect::from_min_size(rect.min, vec2(filled_width, rect.height()));
        painter.rect_filled(filled, radius, pal.accent);
    }
}

#[derive(Clone, Copy)]
enum ZoomHit {
    Out,
    In,
    Menu,
}

/// `− 100% +` cluster: one inset control with three hit areas. Returns the
/// click plus the percentage button's response (the zoom menu anchors to it).
fn zoom_cluster(
    ui: &mut Ui,
    pal: &Palette,
    rect: Rect,
    id: Id,
    viewer: &Viewer,
) -> (Option<ZoomHit>, Response) {
    let painter = ui.painter().with_clip_rect(ui.clip_rect());
    let radius = CornerRadius::same(4);
    painter.rect_filled(rect, radius, pal.surface_alt);
    painter.rect_stroke(
        rect.shrink(0.5),
        radius,
        Stroke::new(1.0, pal.hairline_soft),
        StrokeKind::Inside,
    );
    let inner = rect.shrink(1.5);
    let out_rect = Rect::from_min_max(inner.min, pos2(inner.min.x + 28.0, inner.max.y));
    let in_rect = Rect::from_min_max(pos2(inner.max.x - 28.0, inner.min.y), inner.max);
    let pct_rect = Rect::from_min_max(pos2(out_rect.max.x, inner.min.y), pos2(in_rect.min.x, inner.max.y));
    let mut hit = None;

    for (area, id_part, icon, tip, kind) in [
        (out_rect, "out", Icon::Minus, "Zoom out", ZoomHit::Out),
        (in_rect, "in", Icon::Plus, "Zoom in", ZoomHit::In),
    ] {
        let response = ui.interact(area, id.with(id_part), Sense::click());
        let hovered = response.hovered();
        if hovered {
            painter.rect_filled(area, CornerRadius::same(3), pal.hover);
        }
        paint_icon(
            &painter,
            Rect::from_center_size(area.center(), Vec2::splat(15.0)),
            icon,
            if hovered { pal.ink } else { pal.text },
            1.7,
        );
        if hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if response.on_hover_text(tip).clicked() {
            hit = Some(kind);
        }
    }

    let pct_response = ui.interact(pct_rect, id.with("percent"), Sense::click());
    let hovered = pct_response.hovered();
    if hovered {
        painter.rect_filled(pct_rect, CornerRadius::same(3), pal.hover);
    }
    let percent = format!("{}%", (viewer.last_scale * 100.0).round().max(1.0) as i64);
    painter.text(
        pct_rect.center(),
        Align2::CENTER_CENTER,
        percent,
        fonts::ui_medium(12.5),
        pal.ink,
    );
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let pct_response = pct_response.on_hover_text("Zoom options");
    if pct_response.clicked() {
        hit = Some(ZoomHit::Menu);
    }
    (hit, pct_response)
}

/// Accent primary button in the home sidebar with its keyboard hint on the right.
fn open_pdf_button(ui: &mut Ui, pal: &Palette, rect: Rect) -> Response {
    let response = ui.interact(rect, ui.scope_id().with("jpdf-open-pdf"), Sense::click());
    let hovered = response.hovered();
    let radius = CornerRadius::same(4);
    let fg = pal.on_accent;
    {
        let painter = ui.painter().with_clip_rect(ui.clip_rect());
        painter.rect_filled(rect, radius, if hovered { pal.accent_hover } else { pal.accent });
        paint_icon(
            &painter,
            Rect::from_center_size(pos2(rect.min.x + 19.5, rect.center().y), Vec2::splat(15.0)),
            Icon::FolderOpen,
            fg,
            1.65,
        );
        painter.text(
            pos2(rect.min.x + 33.0, rect.center().y),
            Align2::LEFT_CENTER,
            "Open PDF…",
            fonts::ui_medium(13.0),
            fg,
        );
        painter.text(
            pos2(rect.max.x - 10.0, rect.center().y),
            Align2::RIGHT_CENTER,
            "Ctrl O",
            fonts::mono(10.0),
            with_alpha(fg, 0.72),
        );
    }
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    response.on_hover_text("Open a PDF from this computer (Ctrl+O)")
}

/// Paragraph-style group label on the settings page (sentence case, no caps).
fn group_label(ui: &mut Ui, pal: &Palette, label: &str) {
    ui.label(
        RichText::new(label)
            .font(fonts::ui_medium(12.0))
            .color(pal.muted),
    );
    ui.add_space(6.0);
}

/// Flat paper panel holding hairline-separated settings rows.
fn settings_panel(ui: &mut Ui, pal: &Palette, add_rows: impl FnOnce(&mut Ui)) {
    Frame::NONE
        .fill(pal.surface)
        .stroke(Stroke::new(1.0, pal.hairline))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::same(0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            add_rows(ui);
        });
    ui.add_space(20.0);
}

/// One settings row: title + caption on the left, a right-aligned control of
/// up to `control_w` pixels on the right. Returns whatever the control returns.
fn setting_row<R>(
    ui: &mut Ui,
    pal: &Palette,
    title: &str,
    caption: &str,
    last: bool,
    control_w: f32,
    add_control: impl FnOnce(&mut Ui) -> R,
) -> R {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 60.0), Sense::hover());
    let text_max = (width - 28.0 - control_w - 16.0).max(60.0);
    {
        let painter = ui.painter().with_clip_rect(ui.clip_rect());
        paint_truncated(
            &painter,
            pos2(rect.min.x + 14.0, rect.min.y + 13.0),
            text_max,
            title,
            fonts::ui_medium(13.5),
            pal.ink,
        );
        paint_truncated(
            &painter,
            pos2(rect.min.x + 14.0, rect.min.y + 33.0),
            text_max,
            caption,
            fonts::ui(12.0),
            pal.muted,
        );
        if !last {
            painter.hline(
                (rect.min.x + 14.0)..=(rect.max.x - 14.0),
                rect.max.y - 0.5,
                Stroke::new(1.0, pal.hairline_soft),
            );
        }
    }
    let control_rect = Rect::from_min_max(
        pos2(rect.max.x - 14.0 - control_w, rect.min.y),
        pos2(rect.max.x - 14.0, rect.max.y),
    );
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(control_rect)
            .layout(Layout::right_to_left(Align::Center)),
    );
    add_control(&mut child)
}

/// Logarithmic 64 MB .. 2048 MB slider with a value box.
/// Returns true when the value changed.
fn cache_slider(ui: &mut Ui, pal: &Palette, value_mb: &mut u32) -> bool {
    const LO: f32 = 64.0;
    const HI: f32 = 2048.0;
    const STEP: f32 = 16.0;
    let rail_w = 148.0_f32;
    let value_w = 68.0_f32;
    let gap = 10.0_f32;
    let height = 28.0_f32;
    let (rect, response) =
        ui.allocate_exact_size(vec2(rail_w + gap + value_w, height), Sense::click_and_drag());
    let value_rect = Rect::from_min_size(
        pos2(rect.max.x - value_w, rect.center().y - 13.0),
        vec2(value_w, 26.0),
    );
    let rail_rect = Rect::from_min_max(
        pos2(rect.min.x + 4.0, rect.center().y - 2.0),
        pos2(value_rect.min.x - gap - 4.0, rect.center().y + 2.0),
    );
    let to_t = |value: f32| ((value.ln() - LO.ln()) / (HI.ln() - LO.ln())).clamp(0.0, 1.0);
    let from_t = |t: f32| (LO.ln() + (HI.ln() - LO.ln()) * t).exp();
    let mut t = to_t(*value_mb as f32);
    if (response.dragged() || response.clicked())
        && let Some(pos) = response.interact_pointer_pos()
    {
        t = ((pos.x - rail_rect.min.x) / rail_rect.width()).clamp(0.0, 1.0);
    }
    let snapped = ((from_t(t) / STEP).round() * STEP).clamp(LO, HI) as u32;
    let changed = snapped != *value_mb;
    if changed {
        *value_mb = snapped;
        t = to_t(snapped as f32);
    }
    let active = response.hovered() || response.dragged();
    {
        let painter = ui.painter().with_clip_rect(ui.clip_rect());
        // Track + filled part.
        painter.rect_filled(rail_rect, CornerRadius::same(2), pal.hairline);
        let fill_right = rail_rect.min.x + rail_rect.width() * t;
        if t > 0.01 {
            painter.rect_filled(
                Rect::from_min_max(rail_rect.min, pos2(fill_right, rail_rect.max.y)),
                CornerRadius::same(2),
                pal.accent,
            );
        }
        // Handle.
        let handle = pos2(fill_right, rail_rect.center().y);
        if active {
            painter.circle_filled(handle, 11.0, with_alpha(pal.accent, 0.18));
        }
        painter.circle_filled(handle, 7.0, pal.surface);
        painter.circle_stroke(handle, 6.3, Stroke::new(1.7, pal.accent));
        // Value box.
        painter.rect_filled(value_rect, CornerRadius::same(4), pal.input_bg);
        painter.rect_stroke(
            value_rect.shrink(0.5),
            CornerRadius::same(4),
            Stroke::new(1.0, if active { pal.hairline } else { pal.hairline_soft }),
            StrokeKind::Inside,
        );
        painter.text(
            value_rect.center(),
            Align2::CENTER_CENTER,
            format!("{} MB", *value_mb),
            fonts::ui_medium(12.0),
            pal.ink,
        );
    }
    if active {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    changed
}

/// Status-bar text: errors > saving state > notice > selection hint > quiet.
fn status_line(viewer: &Viewer, pal: &Palette) -> (String, Color32) {
    {
        let doc = viewer.doc.borrow();
        match &doc.save_state {
            SaveStatus::Error(message) => return (message.clone(), pal.danger),
            SaveStatus::Saving => return ("Saving marks…".to_string(), pal.muted),
            SaveStatus::Saved => return ("Marks saved".to_string(), pal.muted),
            SaveStatus::Idle => {}
        }
    }
    if let Some((notice, _)) = &viewer.notice {
        return (notice.clone(), pal.text);
    }
    if viewer.selected_text().is_some() {
        return ("Text selected · Ctrl+C copies".to_string(), pal.muted);
    }
    (String::new(), pal.muted)
}

/// Reading ribbon: a thin page-position track with a draggable knob showing
/// the reading percentage, plus bookmark ticks that jump straight to a page.
fn reading_ribbon(ui: &mut Ui, pal: &Palette, viewer: &mut Viewer, width: f32) {
    let (rect, response) = ui.allocate_exact_size(vec2(width, 26.0), Sense::click_and_drag());
    let count = viewer.page_count().max(1);
    let enabled = count > 1;
    let track = Rect::from_min_max(
        pos2(rect.min.x + 14.0, rect.center().y - 2.0),
        pos2(rect.max.x - 14.0, rect.center().y + 2.0),
    );
    let bookmarks = viewer.bookmarks();
    let bookmark_t = |page: usize| -> f32 {
        if count > 1 {
            (page.saturating_sub(1) as f32 / (count - 1) as f32).clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    let bookmark_at = |pos: Pos2| -> Option<usize> {
        if !enabled {
            return None;
        }
        bookmarks.iter().copied().find(|page| {
            let x = track.min.x + track.width() * bookmark_t(*page);
            (pos.x - x).abs() <= 7.0
        })
    };
    let mut jumped: Option<usize> = None;
    for &page in &bookmarks {
        let x = track.min.x + track.width() * bookmark_t(page);
        let hit = Rect::from_center_size(pos2(x, rect.center().y), vec2(16.0, rect.height()));
        let resp = ui.interact(
            hit,
            Id::unique("jpdf-ribbon-bookmark").with(page),
            Sense::click(),
        );
        if resp.clicked() {
            jumped = Some(page);
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let _ = resp.on_hover_text(format!("Page {page}"));
    }
    if let Some(page) = jumped {
        viewer.go_to_page(page);
    }
    let holding = response.is_pointer_button_down_on() || response.dragged() || response.clicked();
    if enabled
        && jumped.is_none()
        && holding
        && let Some(pos) = response.interact_pointer_pos()
        && bookmark_at(pos).is_none()
    {
        let t = ((pos.x - track.min.x) / track.width().max(1.0)).clamp(0.0, 1.0);
        let page = ((t * (count - 1) as f32).round() as usize + 1).clamp(1, count);
        if page != viewer.page {
            viewer.go_to_page(page);
        }
    }
    let progress = if enabled {
        (viewer.page.saturating_sub(1) as f32 / (count - 1) as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let active = enabled && (response.hovered() || response.dragged() || response.is_pointer_button_down_on());
    let x = track.min.x + track.width() * progress;
    {
        let painter = ui.painter().with_clip_rect(ui.clip_rect());
        painter.rect_filled(track, CornerRadius::same(2), pal.hairline);
        if progress > 0.0 {
            painter.rect_filled(
                Rect::from_min_max(track.min, pos2(x, track.max.y)),
                CornerRadius::same(2),
                pal.accent,
            );
        }
        if active {
            painter.circle_filled(pos2(x, track.center().y), 15.0, with_alpha(pal.accent, 0.16));
        }
        for &page in &bookmarks {
            let bx = track.min.x + track.width() * bookmark_t(page);
            let center = pos2(bx, track.center().y);
            painter.circle_filled(center, 8.0, pal.surface);
            paint_icon(
                &painter,
                Rect::from_center_size(center, Vec2::splat(12.0)),
                Icon::Bookmark,
                pal.ink,
                1.5,
            );
        }
        let knob = pos2(x, track.center().y);
        painter.circle_filled(knob, 12.0, pal.surface);
        painter.circle_stroke(
            knob,
            11.0,
            Stroke::new(1.8, if enabled { pal.accent } else { pal.faint }),
        );
        let percent = if count <= 1 {
            100.0
        } else {
            progress * 100.0
        };
        let label = format!("{}%", percent.round() as u32);
        let color = if enabled { pal.accent_text } else { pal.faint };
        painter.text(
            knob,
            Align2::CENTER_CENTER,
            label,
            fonts::ui_medium(8.5),
            color,
        );
    }
    if enabled {
        if response.hovered() || response.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let _ = response.on_hover_text(format!("Page {} of {} · drag to jump", viewer.page, count));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{DocumentInfo, PageInfo};

    fn make_tab(zoom: ZoomMode, last_scale: f32) -> Tab {
        let book = BookRecord {
            id: 1,
            path: String::new(),
            title: "Test".to_string(),
            page_count: 1,
            last_page: 1,
            zoom: ZoomMode::Width,
            layout: LayoutMode::Scroll,
            rotation: Rotation::ZERO,
            added_at: 0,
            last_opened_at: 0,
        };
        let info = DocumentInfo {
            pages: vec![PageInfo {
                width: 612.0,
                height: 792.0,
            }],
        };
        let doc = Rc::new(RefCell::new(Document::new(1, &book, info, Vec::new())));
        let mut viewer = Viewer::new(
            doc.clone(),
            ViewerConfig {
                zoom,
                layout: LayoutMode::Scroll,
                rotation: Rotation::ZERO,
                initial_page: 1,
            },
        );
        viewer.last_scale = last_scale;
        Tab { doc, viewer }
    }

    fn custom_scale(tab: &Tab) -> Option<f32> {
        match tab.viewer.zoom {
            ZoomMode::Custom(scale) => Some(scale),
            _ => None,
        }
    }

    #[test]
    fn zoom_action_targets_focused_tab_only_or_every_tab_when_unfocused() {
        let mut tabs = HashMap::new();
        tabs.insert(1, make_tab(ZoomMode::Width, 1.0));
        tabs.insert(2, make_tab(ZoomMode::Width, 1.0));

        apply_zoom_action_to_tabs(&mut tabs, Some(1), ZoomAction::FitHeight);
        assert_eq!(tabs[&1].viewer.zoom, ZoomMode::Height);
        assert_eq!(tabs[&2].viewer.zoom, ZoomMode::Width);

        apply_zoom_action_to_tabs(&mut tabs, Some(1), ZoomAction::ActualSize);
        assert_eq!(custom_scale(&tabs[&1]), Some(1.0));
        assert_eq!(tabs[&2].viewer.zoom, ZoomMode::Width);

        apply_zoom_action_to_tabs(&mut tabs, None, ZoomAction::FitWidth);
        assert_eq!(tabs[&1].viewer.zoom, ZoomMode::Width);
        assert_eq!(tabs[&2].viewer.zoom, ZoomMode::Width);
    }

    #[test]
    fn zoom_factor_applies_same_relative_step_to_all_when_unfocused() {
        let mut tabs = HashMap::new();
        tabs.insert(1, make_tab(ZoomMode::Custom(2.0), 2.0));
        tabs.insert(2, make_tab(ZoomMode::Custom(1.0), 1.0));

        apply_zoom_factor_to_tabs(&mut tabs, Some(1), 1.2);
        assert!((custom_scale(&tabs[&1]).unwrap() - 2.4).abs() < 1e-4);
        assert!((custom_scale(&tabs[&2]).unwrap() - 1.0).abs() < 1e-4);

        // Stage layout refreshes `last_scale` after zooming a visible view.
        tabs.get_mut(&1).unwrap().viewer.last_scale = 2.4;
        apply_zoom_factor_to_tabs(&mut tabs, None, 1.2);
        assert!((custom_scale(&tabs[&1]).unwrap() - 2.88).abs() < 1e-4);
        assert!((custom_scale(&tabs[&2]).unwrap() - 1.2).abs() < 1e-4);

        // Clear focus -> zoom out applies to all, each from its own scale.
        apply_zoom_action_to_tabs(&mut tabs, None, ZoomAction::ActualSize);
        for tab in tabs.values_mut() {
            tab.viewer.last_scale = 1.0;
        }
        apply_zoom_factor_to_tabs(&mut tabs, None, 0.5);
        assert!((custom_scale(&tabs[&1]).unwrap() - 0.5).abs() < 1e-4);
        assert!((custom_scale(&tabs[&2]).unwrap() - 0.5).abs() < 1e-4);
    }
}
