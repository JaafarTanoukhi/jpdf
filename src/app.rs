//! The desktop application shell: home sidebar, library, settings, viewer top
//! bar, tool rail, marks drawer, status bar, and the glue between the viewer,
//! the storage and the background render engine.
//!
//! Every colour, font, radius and measurement comes from `crate::theme` and
//! `crate::widgets`; see `docs/UI_DESIGN.md` before adding or changing UI.

use crate::ai::agent::{self, AgentBackend, AgentEvent, AgentJob, UserInput};
use crate::ai::chatgpt;
use crate::ai::go_provider::{self, GoUsage};
use crate::ai::marks::{AiMarkProposal, AiMarkProposalItem, AiMarkStatus};
use crate::ai::models::{ModelInfo, ModelSelection, ProviderId};
use crate::ai::overlay::OverlayMark;
use crate::ai::pdf_worker::{PdfAttachmentError, PdfAttachmentText, PdfJob, PdfWorker};
use crate::ai::responses::{self, FileAttachment, ImageAttachment};
use crate::ai::store::{CredentialStore, ProfileStatus};
use crate::ai::tools::{self, ToolReply};
use crate::ai::util;
use crate::ai::workflow::{
    self, PendingWorkflow, PresentationDeck, PresentationProgress, PresentationSlide, QuizAttempt,
    QuizAttemptStatus, QuizQuestion, QuizSetup, QuizVerdict, WorkflowKind,
};
use crate::ai_ui::{self, ChatEntry, LiveTurn};
use crate::ai_workflow_ui::{self, PresentationCardAction, QuizCardAction, QuizInputDraft};
use crate::covers::CoverLoader;
use crate::document::Document;
use crate::engine::{self, RenderManager, RenderResult};
use crate::history::{
    History, HistoryEntry, HistoryHandle, SelectionSnapshot, UndoCategories, UndoCategory,
    ViewChange,
};
use crate::http::CancelToken;
use crate::icon;
use crate::icons::{Icon, paint_icon};
use crate::library::{self, LibraryEntry};
use crate::model::{
    Annotation, AnnotationKind, LayoutMode, MarkColor, NormRect, Rotation, ScrollDirection,
    ZoomMode, new_mark_id,
};
use crate::shell;
use crate::storage::{
    AiConversationRecord, AiConversationSearchResult, BookRecord, DefaultZoom, ImportPreference,
    MarkGrouping, Settings, Storage, ThemePref,
};
use crate::theme::{self, Palette, fonts, metrics, popover_shadow, with_alpha};
use crate::update::{self, DownloadProgress, LatestRelease, UpdateState};
use crate::viewer::{
    EngineRequest, SaveStatus, Tool, ViewSnapshot, Viewer, ViewerAiAction, ViewerConfig,
};
use crate::widgets::{
    ButtonKind, button, button_width, check_item, compact_action_button, compact_icon_button,
    icon_button, menu_divider, menu_item, menu_item_disabled, paint_centered_clamped,
    paint_centered_truncated, paint_clamped, paint_truncated, popover_frame, rail_button,
    scroll_layout_switch, scroll_layout_switch_width, segmented, segmented_width, swatch_dot,
    switch, text_width, toolbar_button, toolbar_button_width,
};
use crate::workspace::{
    DropZone, LayoutNode, Pane, PaneId, Popout, PopoutId, SplitAxis, TabId, Workspace,
    WorkspaceLayout,
};
use eframe::egui::text::LayoutJob;
use eframe::egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, Frame, Id, Key, KeyboardShortcut, Layout,
    Margin, Modifiers, Order, Popup, PopupCloseBehavior, PopupKind, Pos2, Rect, RectAlign,
    Response, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui,
    UiBuilder, Vec2, ViewportBuilder, ViewportCommand, ViewportId, pos2, vec2,
};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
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
    OpenTabPicker,
    OpenBook(PathBuf),
    Home,
    ToggleFullscreen,
}

/// One breadcrumb/navigation segment in the folder-backed Library.
#[derive(Clone, Debug)]
struct LibrarySegment {
    name: String,
    path: PathBuf,
    /// True when this segment is a folder shortcut target or inside one.
    shortcut_root: bool,
}

/// Library presentation: the real folder browser or every book in one grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum LibraryView {
    #[default]
    Folders,
    AllBooks,
}

/// One book in the All books view with the folder path that contains it.
#[derive(Clone, Debug)]
struct LibraryBookItem {
    entry: LibraryEntry,
    nav: Vec<LibrarySegment>,
    key: String,
}

/// Inline rename editor on a folder card (Windows-style: Enter or click
/// outside commits, Esc cancels).
#[derive(Clone, Debug)]
struct InlineFolderEdit {
    path: PathBuf,
    name: String,
    shortcut: bool,
    focus: bool,
}

#[derive(Clone, Debug)]
struct InlineRename {
    path: PathBuf,
    name: String,
    shortcut: bool,
}

/// One PDF preview target under a folder, with its normalized lookup key
/// computed once when the folder is scanned.
#[derive(Clone, Debug)]
struct FolderPreview {
    key: String,
    path: PathBuf,
}

/// Shared folder-browser state used by both the Library page and the tab
/// open-panel popup.
#[derive(Default)]
struct LibraryBrowserState {
    nav: Vec<LibrarySegment>,
    entries: Vec<LibraryEntry>,
    view: LibraryView,
    all_books: Vec<LibraryBookItem>,
    folder_previews: HashMap<PathBuf, Vec<FolderPreview>>,
    /// Cached reading progress/records keyed by normalized path, loaded once
    /// per scan instead of querying SQLite for every visible card.
    records: HashMap<String, BookRecord>,
    records_loaded: bool,
    drag: Option<LibraryDrag>,
    /// Set after drag-hovering a breadcrumb; cleared only once the pointer
    /// leaves the breadcrumb row (or the drag ends), preventing reflow cascades.
    drag_nav_latched: bool,
    inline_edit: Option<InlineFolderEdit>,
    /// Selected item paths in the current view (entry paths, not targets).
    selected: HashSet<PathBuf>,
    /// Anchor for Shift+click range selection in the current view order.
    selection_anchor: Option<PathBuf>,
    /// Windows-style selection rectangle drag on empty grid space.
    marquee: Option<LibraryMarquee>,
    /// Hide the grid briefly after a manual or external-change refresh so the
    /// refreshed items reappear with an old-school flash.
    refresh_flash_until: Option<Instant>,
}

/// Active background selection rectangle.
struct LibraryMarquee {
    start: Pos2,
    current: Pos2,
    /// Selection kept while Ctrl/Shift-dragging a new rectangle.
    base: HashSet<PathBuf>,
    moved: bool,
}

/// Result of clicking or drag-hovering an ancestor breadcrumb.
#[derive(Clone, Copy, Debug, PartialEq)]
struct BreadcrumbHit {
    index: usize,
    drag_hover: bool,
}

/// A card (PDF or reorderable folder) being dragged inside the Library grid.
#[derive(Clone, Debug)]
struct LibraryDragItem {
    path: PathBuf,
    name: String,
    is_dir: bool,
}

#[derive(Clone, Debug)]
struct LibraryDrag {
    items: Vec<LibraryDragItem>,
    label: String,
    pointer: Pos2,
}

/// Painted geometry metadata of one visible card, shared by drop targets and
/// marquee hit testing.
#[derive(Clone, Debug)]
struct LibraryCardGeom {
    path: PathBuf,
    cell: Rect,
    is_dir: bool,
    folder_target: PathBuf,
    managed: bool,
    missing: bool,
}

/// A selected item summary used by shared context menus and Delete.
#[derive(Clone, Debug)]
struct LibrarySelectionItem {
    path: PathBuf,
    name: String,
    target: PathBuf,
    is_dir: bool,
    shortcut: bool,
    missing: bool,
    managed: bool,
    book_key: String,
    nav: Option<Vec<LibrarySegment>>,
}

impl LibrarySelectionItem {
    /// True when this item lives inside a folder shortcut target (its
    /// containing folder breadcrumb belongs to a shortcut target).
    fn in_shortcut_target(&self) -> bool {
        self.nav
            .as_ref()
            .is_some_and(|nav| nav.iter().any(|segment| segment.shortcut_root))
    }
}

/// One item in a multi-delete confirmation.
#[derive(Clone, Debug)]
struct LibraryDeleteItem {
    path: PathBuf,
    name: String,
    shortcut: bool,
}

/// State of the Mac-style open panel shown by the tab strip "+" button.
struct TabPickerState {
    browser: LibraryBrowserState,
}

/// Intents collected while rendering the shared Library browser (used by the
/// main Library page and the tab open-panel popup).
#[derive(Default)]
struct LibraryUiActions {
    open_book: Option<PathBuf>,
    go_root: bool,
    switch_view: Option<LibraryView>,
    enter_folder: Option<LibrarySegment>,
    navigate: Option<Vec<LibrarySegment>>,
    refresh: bool,
    import_pdf: bool,
    import_folder: bool,
    new_folder: bool,
    show_in_explorer: Option<PathBuf>,
    dialog: Option<LibraryDialog>,
    move_entries: Option<(Vec<PathBuf>, PathBuf)>,
    group_items: Option<Vec<PathBuf>>,
    reorder_folders: Option<(PathBuf, Vec<String>)>,
    rename_inline: Option<InlineRename>,
    toast: Option<String>,
}

/// Small task dialogs for the folder-backed Library.
enum LibraryDialog {
    AddToLibrary {
        path: PathBuf,
    },
    ImportChoice {
        source: PathBuf,
        is_dir: bool,
        open_after: bool,
        replace_workspace: bool,
        dest_dir: PathBuf,
    },
    ConfirmDeleteFolder {
        path: PathBuf,
        name: String,
        shortcut: bool,
    },
    ConfirmDeleteBook {
        path: PathBuf,
        name: String,
        shortcut: bool,
    },
    ConfirmDeleteSelection {
        items: Vec<LibraryDeleteItem>,
    },
    ConfirmResetProgress {
        path: String,
        name: String,
    },
    ConfirmResetProgressSelection {
        books: Vec<(String, String)>,
    },
    ChangeLibraryFolder {
        old_root: PathBuf,
        new_root: PathBuf,
        move_content: bool,
    },
}

/// Marker for the temporary, non-closable AI presentation tab.
#[derive(Clone, Debug)]
struct RobotTab {
    deck_id: String,
    conversation_id: String,
}

/// One open editor view: a shared document plus this tab's own camera/tool
/// state. All tabs over the same PDF hold clones of the same `Document`.
struct Tab {
    doc: Rc<RefCell<Document>>,
    viewer: Viewer,
    /// Present only for the AI-owned presentation tab (robot face, no X).
    robot: Option<RobotTab>,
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
    scroll_menu_open: bool,
}

#[derive(Default)]
struct PopoutOutcome {
    close_requested: bool,
    actions: Vec<PopoutAction>,
    changed: bool,
    open_ai: Option<(String, String)>,
}

enum PopoutAction {
    CloseTab(TabId),
    DockTab(TabId),
    DockAll,
}

const WORKSPACE_VERSION: u32 = 2;

#[derive(Clone, Debug)]
struct AiProfileSummary {
    id: String,
    display_label: String,
    status: ProfileStatus,
    sharing: bool,
}

#[derive(Default)]
struct AiUiState {
    secrets_loaded: bool,
    profiles: Vec<AiProfileSummary>,
    active_profile: Option<String>,
    go_key_set: bool,
    chatgpt_notice_seen: bool,
    models: Vec<ModelInfo>,
    models_loading: bool,
    models_loaded: bool,
    models_generation: u64,
    models_error: Option<String>,
    chatgpt_models_error: Option<String>,
    go_models_error: Option<String>,
    go_usage: Option<GoUsage>,
    go_usage_loading: bool,
    go_usage_error: Option<String>,
    sign_in_pending: Option<CancelToken>,
    sign_in_error: Option<String>,
    go_key_input: String,
    go_key_busy: bool,
    go_key_error: Option<String>,
    disconnect_busy: bool,
    settings_model_open: bool,
    settings_effort_open: bool,
    chatgpt_models_open: bool,
    go_models_open: bool,
    /// Settings is showing the dedicated AI providers subpage.
    providers_open: bool,
    /// Settings is showing the AI custom instructions subpage.
    instructions_open: bool,
}

impl AiUiState {
    fn active_summary(&self) -> Option<&AiProfileSummary> {
        let id = self.active_profile.as_deref()?;
        self.profiles.iter().find(|profile| profile.id == id)
    }

    fn chatgpt_ready(&self) -> bool {
        self.active_summary().is_some_and(|profile| profile.sharing)
    }

    fn any_provider_connected(&self) -> bool {
        self.active_summary()
            .is_some_and(|profile| profile.status == ProfileStatus::Connected || profile.sharing)
            || self.go_key_set
    }
}

#[derive(Clone, Debug)]
enum ComposerFileState {
    /// A PDF attachment is being extracted on the background PDF worker.
    Reading,
    Ready(FileAttachment),
}

#[derive(Clone, Debug)]
struct ComposerFile {
    id: u64,
    name: String,
    state: ComposerFileState,
}

#[derive(Clone, Debug, Default)]
struct ConversationsPopoverState {
    query: String,
    highlighted: Option<String>,
    focus_search: bool,
    cached_book: String,
    cached_query: String,
    results: Option<Rc<Vec<AiConversationSearchResult>>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AiScrollCommand {
    PageUp,
    PageDown,
    LineUp,
    LineDown,
    Top,
    Bottom,
}

const AI_ZOOM_MIN_PERCENT: i32 = 60;
const AI_ZOOM_MAX_PERCENT: i32 = 250;
const AI_ZOOM_STEP_PERCENT: i32 = 10;

fn ai_zoom_percent(zoom: f32) -> i32 {
    if zoom.is_finite() {
        ((zoom * 100.0).round() as i32).clamp(AI_ZOOM_MIN_PERCENT, AI_ZOOM_MAX_PERCENT)
    } else {
        100
    }
}

fn ai_zoom_from_percent(percent: i32) -> f32 {
    percent.clamp(AI_ZOOM_MIN_PERCENT, AI_ZOOM_MAX_PERCENT) as f32 / 100.0
}

fn ai_zoom_clamp(zoom: f32) -> f32 {
    ai_zoom_from_percent(ai_zoom_percent(zoom))
}

fn ai_zoom_action(current: f32, action: ZoomAction) -> f32 {
    let percent = ai_zoom_percent(current);
    let next = match action {
        ZoomAction::ZoomIn => percent + AI_ZOOM_STEP_PERCENT,
        ZoomAction::ZoomOut => percent - AI_ZOOM_STEP_PERCENT,
        ZoomAction::ActualSize => 100,
        ZoomAction::FitWidth | ZoomAction::FitHeight => percent,
    };
    ai_zoom_from_percent(next)
}

fn ai_zoom_factor(current: f32, factor: f32) -> f32 {
    if !factor.is_finite() || factor <= 0.0 {
        return ai_zoom_clamp(current);
    }
    ai_zoom_clamp(ai_zoom_clamp(current) * factor)
}

fn ai_reasoning_section_ui(
    ui: &mut Ui,
    pal: &Palette,
    zoom: f32,
    reasoning: &str,
    id_salt: (&'static str, u64, usize),
) {
    egui::CollapsingHeader::new(
        RichText::new("Reasoning")
            .font(fonts::ui_medium(12.0 * zoom))
            .color(pal.muted),
    )
    .id_salt(id_salt)
    .default_open(false)
    .show(ui, |ui| {
        ui.with_layout(Layout::top_down(Align::Min), |ui| {
            let reasoning = crate::ai::responses::strip_dsml_markup(reasoning);
            let reasoning_pal = Palette {
                text: pal.muted,
                ink: pal.muted,
                accent_text: pal.muted,
                ..*pal
            };
            ui.scope(|ui| {
                ui.set_width(ui.available_width());
                ai_ui::markdown_ui_scaled(ui, &reasoning_pal, &reasoning, zoom * 0.92);
            });
        });
    });
    ui.add_space(4.0);
}

#[allow(clippy::too_many_arguments)]
fn ai_tool_call_row_ui(
    ui: &mut Ui,
    pal: &Palette,
    zoom: f32,
    row_salt: (&'static str, u64, usize),
    name: &str,
    arguments: &str,
    summary: Option<&str>,
    output_images: usize,
    failed: bool,
) {
    let status = if summary.is_some() {
        if failed { "Failed" } else { "Done" }
    } else {
        "Running…"
    };
    let header = format!("{} · {}", ai_ui::humanize_tool_name(name), status);
    let header_color = if failed { pal.danger } else { pal.text };
    ui.push_id(("jpdf-ai-tool-row", row_salt), |ui| {
        egui::CollapsingHeader::new(
            RichText::new(header)
                .font(fonts::ui_medium(12.5 * zoom))
                .color(header_color),
        )
        .id_salt(("jpdf-ai-tool-header", row_salt))
        .default_open(false)
        .show(ui, |ui| {
            if !arguments.trim().is_empty() {
                ui.add(egui::Label::new(
                    RichText::new("Arguments")
                        .font(fonts::ui_medium(11.5 * zoom))
                        .color(pal.muted),
                ));
                Frame::NONE
                    .fill(pal.input_bg)
                    .stroke(Stroke::new(1.0, pal.hairline_soft))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        let mut job = egui::text::LayoutJob::simple(
                            ai_ui::format_json_pretty(arguments),
                            fonts::mono(11.5 * zoom),
                            pal.text,
                            ui.available_width(),
                        );
                        job.wrap.break_anywhere = true;
                        ui.add(egui::Label::new(job).selectable(true).wrap());
                    });
                ui.add_space(4.0);
            }
            if let Some(summary) = summary {
                ui.label(
                    RichText::new("Result")
                        .font(fonts::ui_medium(11.5 * zoom))
                        .color(pal.muted),
                );
                ui.scope(|ui| {
                    let summary_pal = Palette {
                        text: if failed { pal.danger } else { pal.text },
                        ink: if failed { pal.danger } else { pal.ink },
                        accent_text: if failed { pal.danger } else { pal.accent_text },
                        ..*pal
                    };
                    ui.set_width(ui.available_width());
                    ai_ui::markdown_ui_scaled(ui, &summary_pal, summary, zoom * 0.92);
                });
                if output_images > 0 {
                    ui.label(
                        RichText::new(format!(
                            "{output_images} image{} returned to the model",
                            if output_images == 1 { "" } else { "s" }
                        ))
                        .font(fonts::ui(11.5 * zoom))
                        .color(pal.muted),
                    );
                }
            } else {
                ui.label(
                    RichText::new("Waiting for the tool result…")
                        .font(fonts::ui(12.0 * zoom))
                        .color(pal.muted),
                );
            }
        });
    });
    ui.add_space(4.0);
}

#[allow(clippy::too_many_arguments)]
fn ai_work_entry_ui(
    ui: &mut Ui,
    pal: &Palette,
    zoom: f32,
    tab_id: u64,
    index: usize,
    entry: &ChatEntry,
    tool_feedback: &HashMap<String, (String, bool)>,
    include_text: bool,
) {
    match entry {
        ChatEntry::Assistant {
            text, reasoning, ..
        } => {
            if !reasoning.trim().is_empty() {
                ai_reasoning_section_ui(
                    ui,
                    pal,
                    zoom,
                    reasoning,
                    ("jpdf-ai-reasoning", tab_id, index),
                );
            }
            if include_text && !text.trim().is_empty() {
                ai_ui::markdown_ui_scaled(ui, pal, text, zoom);
                ui.add_space(4.0);
            }
        }
        ChatEntry::ToolCall {
            call_id,
            name,
            arguments,
            output_text,
            output_images,
            is_error,
        } => {
            let feedback = tool_feedback.get(call_id);
            let failed = *is_error || feedback.is_some_and(|(_, error)| *error);
            let summary = output_text
                .clone()
                .or_else(|| feedback.map(|(summary, _)| summary.clone()));
            ai_tool_call_row_ui(
                ui,
                pal,
                zoom,
                ("jpdf-ai-tool", tab_id, index),
                name,
                arguments,
                summary.as_deref(),
                *output_images,
                failed,
            );
        }
        ChatEntry::User { .. }
        | ChatEntry::Presentation(_)
        | ChatEntry::QuizSetup { .. }
        | ChatEntry::QuizAttempt { .. } => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn ai_mark_proposal_row_ui(
    ui: &mut Ui,
    pal: &Palette,
    zoom: f32,
    group: &AiMarkProposal,
    spawned: bool,
) -> Option<(String, AiMarkProposalButton)> {
    let mut clicked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
        match group.status {
            AiMarkStatus::Confirmed => {
                ui.label(
                    RichText::new("Confirmed")
                        .font(fonts::ui_medium(12.5 * zoom))
                        .color(pal.accent_text),
                );
            }
            AiMarkStatus::Discarded => {
                ui.label(
                    RichText::new("Discarded")
                        .font(fonts::ui_medium(12.5 * zoom))
                        .color(pal.muted),
                );
            }
            AiMarkStatus::Pending => {
                if spawned {
                    if button(
                        ui,
                        pal,
                        "Confirm AI Marks",
                        None,
                        ButtonKind::Primary,
                        true,
                        0.0,
                    )
                    .clicked()
                    {
                        clicked = Some((group.id.clone(), AiMarkProposalButton::Confirm));
                    }
                    if button(ui, pal, "Discard", None, ButtonKind::Secondary, true, 0.0).clicked()
                    {
                        clicked = Some((group.id.clone(), AiMarkProposalButton::Discard));
                    }
                } else if button(
                    ui,
                    pal,
                    "View changes",
                    None,
                    ButtonKind::Secondary,
                    true,
                    0.0,
                )
                .clicked()
                {
                    clicked = Some((group.id.clone(), AiMarkProposalButton::View));
                }
            }
        }
    });
    if clicked.is_some() {
        ui.add_space(4.0);
    }
    clicked
}

#[allow(clippy::too_many_arguments)]
fn ai_assistant_turn_ui(
    ui: &mut Ui,
    pal: &Palette,
    zoom: f32,
    tab_id: u64,
    content_w: f32,
    entries: &[ChatEntry],
    start: usize,
    end: usize,
    tool_feedback: &HashMap<String, (String, bool)>,
    mark_proposals: &[AiMarkProposal],
    mark_spawned: &HashSet<String>,
    mark_actions: &mut Vec<(String, AiMarkProposalButton)>,
) {
    if start >= end {
        return;
    }
    let final_index = match entries.get(end - 1) {
        Some(ChatEntry::Assistant { text, .. }) if !text.trim().is_empty() => Some(end - 1),
        _ => None,
    };
    let duration_ms = entries[start..end]
        .iter()
        .rev()
        .find_map(|entry| match entry {
            ChatEntry::Assistant { duration_ms, .. } => *duration_ms,
            _ => None,
        });
    let has_work = entries[start..end]
        .iter()
        .enumerate()
        .any(|(offset, entry)| {
            let index = start + offset;
            match entry {
                ChatEntry::Assistant {
                    text, reasoning, ..
                } => {
                    !reasoning.trim().is_empty()
                        || (Some(index) != final_index && !text.trim().is_empty())
                }
                ChatEntry::ToolCall { .. } => true,
                ChatEntry::User { .. }
                | ChatEntry::Presentation(_)
                | ChatEntry::QuizSetup { .. }
                | ChatEntry::QuizAttempt { .. } => false,
            }
        });
    if duration_ms.is_some() || has_work {
        let label = match duration_ms {
            Some(duration_ms) => {
                format!("Worked for {}", ai_ui::format_elapsed_ms(duration_ms))
            }
            None => "Worked".to_string(),
        };
        ui.push_id(("jpdf-ai-worked", tab_id, start), |ui| {
            egui::CollapsingHeader::new(
                RichText::new(label)
                    .font(fonts::ui_medium(12.5 * zoom))
                    .color(pal.muted),
            )
            .id_salt(("jpdf-ai-worked-header", tab_id, start))
            .default_open(false)
            .show(ui, |ui| {
                for (index, entry) in entries.iter().enumerate().take(end).skip(start) {
                    ai_work_entry_ui(
                        ui,
                        pal,
                        zoom,
                        tab_id,
                        index,
                        entry,
                        tool_feedback,
                        Some(index) != final_index,
                    );
                }
            });
        });
        ui.add_space(4.0);
    }
    if let Some(index) = final_index
        && let ChatEntry::Assistant { text, .. } = &entries[index]
    {
        ui.scope(|ui| {
            ui.set_width(content_w);
            ai_ui::markdown_ui_scaled(ui, pal, text, zoom);
        });
    }
    let mut call_ids: HashSet<&str> = HashSet::new();
    for entry in &entries[start..end] {
        if let ChatEntry::ToolCall { call_id, .. } = entry {
            call_ids.insert(call_id.as_str());
        }
    }
    if !call_ids.is_empty() {
        let mut rendered: HashSet<&str> = HashSet::new();
        let mut spaced = false;
        for group in mark_proposals {
            if group
                .call_ids
                .iter()
                .any(|call_id| call_ids.contains(call_id.as_str()))
                && rendered.insert(group.id.as_str())
            {
                if !spaced {
                    ui.add_space(4.0);
                    spaced = true;
                }
                if let Some(action) =
                    ai_mark_proposal_row_ui(ui, pal, zoom, group, mark_spawned.contains(&group.id))
                {
                    mark_actions.push(action);
                }
            }
        }
    }
    ui.add_space(8.0);
}

#[allow(clippy::too_many_arguments)]
fn ai_live_turn_ui(
    ui: &mut Ui,
    pal: &Palette,
    zoom: f32,
    tab_id: u64,
    entries: &[ChatEntry],
    start: usize,
    live: &LiveTurn,
    tool_feedback: &HashMap<String, (String, bool)>,
) {
    ui.ctx().request_repaint_after(Duration::from_millis(250));
    let elapsed_ms = live.started_at.elapsed().as_millis().min(u64::MAX as u128) as u64;
    let label = format!("Working for {}", ai_ui::format_elapsed_ms(elapsed_ms));
    ui.push_id(("jpdf-ai-working", tab_id), |ui| {
        egui::CollapsingHeader::new(
            RichText::new(label)
                .font(fonts::ui_medium(12.5 * zoom))
                .color(pal.muted),
        )
        .id_salt(("jpdf-ai-working-header", tab_id))
        .default_open(false)
        .show(ui, |ui| {
            for (index, entry) in entries.iter().enumerate().skip(start) {
                ai_work_entry_ui(ui, pal, zoom, tab_id, index, entry, tool_feedback, true);
            }
            if !live.reasoning.trim().is_empty() {
                ai_reasoning_section_ui(
                    ui,
                    pal,
                    zoom,
                    &live.reasoning,
                    ("jpdf-ai-live-reasoning", tab_id, 0),
                );
            }
            let live_text = crate::ai::responses::strip_dsml_markup(&live.text);
            if !live_text.trim().is_empty() {
                ai_ui::markdown_ui_scaled(ui, pal, &live_text, zoom);
                ui.add_space(4.0);
            }
            for (tool_index, tool) in live.tools.iter().enumerate() {
                let feedback = tool_feedback.get(&tool.call_id);
                ai_tool_call_row_ui(
                    ui,
                    pal,
                    zoom,
                    ("jpdf-ai-live-tool", tab_id, tool_index),
                    &tool.name,
                    &tool.arguments,
                    feedback.map(|(summary, _)| summary.as_str()),
                    0,
                    feedback.is_some_and(|(_, error)| *error),
                );
            }
        });
    });
    ui.add_space(8.0);
}

/// A selected `@presentation` / `@quiz` token in the AI composer. Byte range
/// inside `AiTab.composer_text`; tracking survives edits outside the range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ComposerMention {
    kind: WorkflowKind,
    start: usize,
    end: usize,
}

#[derive(Clone, Debug)]
struct MentionQuery {
    /// Byte offset of the `@` starting the query.
    start: usize,
    /// Byte offset of the caret ending the query.
    end: usize,
    query: String,
}

fn char_to_byte(text: &str, char_index: usize) -> Option<usize> {
    if char_index == 0 {
        return Some(0);
    }
    text.char_indices()
        .nth(char_index)
        .map(|(byte, _)| byte)
        .or_else(|| (text.chars().count() == char_index).then_some(text.len()))
}

fn mention_boundary_ok(text: &str, mention: ComposerMention) -> bool {
    text.get(mention.start..mention.end) == Some(mention.kind.token())
        && (mention.start == 0
            || text[..mention.start]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace))
        && (mention.end == text.len()
            || text[mention.end..]
                .chars()
                .next()
                .is_some_and(char::is_whitespace))
}

fn mention_query_at(
    text: &str,
    caret_char: usize,
    mention: Option<ComposerMention>,
) -> Option<MentionQuery> {
    let caret_byte = char_to_byte(text, caret_char)?;
    if let Some(mention) = mention
        && caret_byte > mention.start
        && caret_byte <= mention.end
    {
        return None;
    }
    let prefix = &text[..caret_byte];
    let at = prefix.rfind('@')?;
    if let Some(mention) = mention
        && at >= mention.start
        && at < mention.end
    {
        return None;
    }
    if at > 0
        && !text[..at]
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace)
    {
        return None;
    }
    let query = &text[at + 1..caret_byte];
    if query.len() > 24 || !query.chars().all(|ch| ch.is_ascii_alphabetic()) {
        return None;
    }
    Some(MentionQuery {
        start: at,
        end: caret_byte,
        query: query.to_ascii_lowercase(),
    })
}

fn mention_candidates(query: &str) -> Vec<WorkflowKind> {
    [WorkflowKind::Presentation, WorkflowKind::Quiz]
        .into_iter()
        .filter(|kind| kind.token()[1..].starts_with(query))
        .collect()
}

fn sync_composer_mention(tab: &mut AiTab, old_text: &str) {
    let new_text = &tab.composer_text;
    let Some(mention) = tab.mention else {
        return;
    };
    if old_text == new_text {
        if !mention_boundary_ok(new_text, mention) {
            tab.mention = None;
        }
        return;
    }
    let token = mention.kind.token();
    if old_text.get(mention.start..mention.end) != Some(token) {
        tab.mention = None;
        return;
    }
    let old_bytes = old_text.as_bytes();
    let new_bytes = new_text.as_bytes();
    let max_prefix = old_bytes.len().min(new_bytes.len());
    let mut prefix = 0;
    while prefix < max_prefix && old_bytes[prefix] == new_bytes[prefix] {
        prefix += 1;
    }
    while prefix > 0 && (!old_text.is_char_boundary(prefix) || !new_text.is_char_boundary(prefix)) {
        prefix -= 1;
    }
    let old_rest = &old_bytes[prefix..];
    let new_rest = &new_bytes[prefix..];
    let max_suffix = old_rest.len().min(new_rest.len());
    let mut suffix = 0;
    while suffix < max_suffix
        && old_rest[old_rest.len() - 1 - suffix] == new_rest[new_rest.len() - 1 - suffix]
    {
        suffix += 1;
    }
    while suffix > 0
        && (!old_text.is_char_boundary(old_text.len() - suffix)
            || !new_text.is_char_boundary(new_text.len() - suffix))
    {
        suffix -= 1;
    }
    let old_edit_start = prefix;
    let old_edit_end = old_text.len() - suffix;
    let delta = new_text.len() as isize - old_text.len() as isize;
    let moved = if old_edit_end <= mention.start {
        Some((
            (mention.start as isize + delta) as usize,
            (mention.end as isize + delta) as usize,
        ))
    } else if old_edit_start >= mention.end {
        Some((mention.start, mention.end))
    } else {
        None
    };
    let Some((start, end)) = moved else {
        tab.mention = None;
        return;
    };
    let next = ComposerMention {
        kind: mention.kind,
        start,
        end,
    };
    if mention_boundary_ok(new_text, next) {
        tab.mention = Some(next);
    } else {
        tab.mention = None;
    }
}

/// Replace `start..end` in the composer with a selected workflow token and
/// place the caret after it.
fn apply_composer_mention(
    ctx: &egui::Context,
    tab_id: TabId,
    tab: &mut AiTab,
    kind: WorkflowKind,
    start: usize,
    end: usize,
) -> bool {
    if start > end
        || end > tab.composer_text.len()
        || !tab.composer_text.is_char_boundary(start)
        || !tab.composer_text.is_char_boundary(end)
    {
        return false;
    }
    let replacement = format!("{} ", kind.token());
    let caret_chars = tab.composer_text[..start].chars().count() + replacement.chars().count();
    tab.composer_text.replace_range(start..end, &replacement);
    let mention_end = start + kind.token().len();
    tab.mention = Some(ComposerMention {
        kind,
        start,
        end: mention_end,
    });
    tab.mention_index = 0;
    tab.mention_suppressed = false;
    let composer_id = Id::unique(("jpdf-ai-composer", tab_id));
    let mut state = egui::text_edit::TextEditState::load(ctx, composer_id).unwrap_or_default();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(
            egui::text::CCursor::new(caret_chars),
        )));
    state.store(ctx, composer_id);
    true
}

#[derive(Clone, Debug)]
struct PresentationDraft {
    id: String,
    title: String,
    document_path: String,
    document_title: String,
    slides: Vec<PresentationSlide>,
}

/// Per-turn workflow state for the turn currently running in an AI tab.
#[derive(Clone, Debug)]
enum WorkflowTurnCtx {
    Presentation {
        draft: Option<PresentationDraft>,
    },
    QuizAuthor {
        created_quiz_id: Option<String>,
        attempt_id: Option<String>,
    },
    QuizNext {
        attempt_id: String,
        previous_question_count: usize,
    },
    QuizGrade {
        attempt_id: String,
        question_id: String,
        graded: bool,
    },
    QuizPrefetch {
        attempt_id: String,
        question_number: usize,
    },
}

enum HiddenTurnOutcome {
    Completed,
    Failed(String),
    Cancelled,
}

struct ActivePresentation {
    deck: Arc<PresentationDeck>,
    conversation_id: String,
    tab_id: TabId,
    previous_focus: PreviousFocus,
}

#[derive(Clone, Debug)]
struct PreviousFocus {
    pane: Option<PaneId>,
    tab: Option<TabId>,
    zoom_focus: Option<TabId>,
}

struct PendingPresentationBatch {
    tab_id: TabId,
    reply: Sender<ToolReply>,
    receiver: Receiver<Vec<Result<PresentationSlide, String>>>,
}

struct PendingQuizQuestion {
    tab_id: TabId,
    attempt_id: String,
    question_id: String,
    draft: workflow::QuizQuestionDraft,
    reply: Sender<ToolReply>,
    receivers: Vec<Receiver<Result<ImageAttachment, String>>>,
    images: Vec<ImageAttachment>,
    error: Option<String>,
    prefetch: bool,
}

struct PendingAiHighlight {
    conversation_id: String,
    turn_id: u64,
    call_id: String,
    document_path: String,
    page: usize,
    text: String,
    color: MarkColor,
    reply: Sender<ToolReply>,
    receiver: Receiver<Result<Vec<NormRect>, String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AiMarkProposalButton {
    View,
    Confirm,
    Discard,
}

struct AiTab {
    conversation_id: String,
    created_at: i64,
    saved: bool,
    zoom: f32,
    scroll_command: Option<AiScrollCommand>,
    scroll_max: f32,
    book_path: String,
    book_title: String,
    title: String,
    provider: ProviderId,
    model: String,
    /// Provider-reported reasoning effort; empty means Auto.
    effort: String,
    session_id: String,
    /// Shared between duplicate tabs of the same conversation; replaced as a
    /// whole when the turn updates the history.
    history: Arc<Vec<serde_json::Value>>,
    entries: Arc<Vec<ChatEntry>>,
    composer_text: String,
    composer_images: Vec<ImageAttachment>,
    composer_files: Vec<ComposerFile>,
    composer_focused: bool,
    focus_composer_frames: u8,
    pending_region: Option<(usize, NormRect)>,
    live: Option<LiveTurn>,
    active_turn_id: Option<u64>,
    cancel: Option<CancelToken>,
    error: Option<String>,
    error_usage_limit: bool,
    tool_feedback: HashMap<String, (String, bool)>,
    model_menu_open: bool,
    effort_menu_open: bool,
    history_menu_open: bool,
    conv_popover: ConversationsPopoverState,
    scroll_to_bottom: bool,
    /// Selected workflow mention in the composer (highlighted token).
    mention: Option<ComposerMention>,
    mention_index: usize,
    mention_suppressed: bool,
    /// Workflow context for the turn currently running in this tab.
    workflow_turn: Option<WorkflowTurnCtx>,
    /// True while a hidden workflow turn (quiz grading/question) runs.
    active_turn_hidden: bool,
}

impl AiTab {
    fn from_record(record: &AiConversationRecord, history: Vec<serde_json::Value>) -> Self {
        let history = Arc::new(history);
        let entries = Arc::new(ai_ui::parse_history(&history));
        Self {
            conversation_id: record.id.clone(),
            created_at: record.created_at,
            saved: true,
            zoom: 1.0,
            scroll_command: None,
            scroll_max: 0.0,
            book_path: record.book_path.clone(),
            book_title: record.book_title.clone(),
            title: record.title.clone(),
            provider: ProviderId::parse(&record.provider).unwrap_or(ProviderId::ChatGpt),
            model: record.model.clone(),
            effort: record.effort.clone(),
            session_id: record.session_id.clone(),
            history,
            entries,
            composer_text: String::new(),
            composer_images: Vec::new(),
            composer_files: Vec::new(),
            composer_focused: false,
            focus_composer_frames: 0,
            pending_region: None,
            live: None,
            active_turn_id: None,
            cancel: None,
            error: None,
            error_usage_limit: false,
            tool_feedback: HashMap::new(),
            model_menu_open: false,
            effort_menu_open: false,
            history_menu_open: false,
            conv_popover: ConversationsPopoverState::default(),
            scroll_to_bottom: true,
            mention: None,
            mention_index: 0,
            mention_suppressed: false,
            workflow_turn: None,
            active_turn_hidden: false,
        }
    }

    fn running(&self) -> bool {
        self.cancel.is_some()
    }

    /// True while the only running turn is a silent quiz next-question prefetch.
    fn quiz_prefetching(&self) -> bool {
        self.running()
            && self.active_turn_hidden
            && matches!(
                self.workflow_turn,
                Some(WorkflowTurnCtx::QuizPrefetch { .. })
            )
    }

    /// Running state that should block/indicate busy UI; silent quiz prefetches
    /// stay invisible.
    fn user_running(&self) -> bool {
        self.running() && !self.quiz_prefetching()
    }

    /// Another tab showing the same conversation (own composer/scroll/zoom).
    fn duplicate(&self) -> Self {
        Self {
            conversation_id: self.conversation_id.clone(),
            created_at: self.created_at,
            saved: self.saved,
            zoom: self.zoom,
            scroll_command: None,
            scroll_max: 0.0,
            book_path: self.book_path.clone(),
            book_title: self.book_title.clone(),
            title: self.title.clone(),
            provider: self.provider,
            model: self.model.clone(),
            effort: self.effort.clone(),
            session_id: self.session_id.clone(),
            entries: Arc::clone(&self.entries),
            history: Arc::clone(&self.history),
            composer_text: String::new(),
            composer_images: Vec::new(),
            composer_files: Vec::new(),
            composer_focused: false,
            focus_composer_frames: 2,
            pending_region: None,
            live: None,
            active_turn_id: None,
            cancel: None,
            error: None,
            error_usage_limit: false,
            tool_feedback: HashMap::new(),
            model_menu_open: false,
            effort_menu_open: false,
            history_menu_open: false,
            conv_popover: ConversationsPopoverState::default(),
            scroll_to_bottom: true,
            mention: None,
            mention_index: 0,
            mention_suppressed: false,
            workflow_turn: None,
            active_turn_hidden: false,
        }
    }
}

/// Full-window image viewer opened by clicking an AI image thumbnail.
#[derive(Clone)]
struct AiImageLightbox {
    tab_id: TabId,
    popout: Option<PopoutId>,
    image: ImageAttachment,
}

struct PendingCrop {
    tab_id: TabId,
    conversation_id: String,
    page: usize,
    rect: NormRect,
    receiver: Receiver<ToolReply>,
}

struct PendingAttachment {
    tab_id: TabId,
    attachment_id: u64,
    name: String,
    receiver: Receiver<Result<PdfAttachmentText, PdfAttachmentError>>,
}

enum AiUiEvent {
    ModelsLoaded {
        generation: u64,
        chatgpt: Result<Vec<ModelInfo>, String>,
        go: Result<Vec<ModelInfo>, String>,
        chatgpt_connected: bool,
        go_connected: bool,
        go_usage: Option<Result<GoUsage, String>>,
    },
    SignInFinished {
        label: String,
        sharing: bool,
        error: Option<String>,
        cancelled: bool,
    },
    DisconnectFinished {
        profile_id: String,
        warning: Option<String>,
        error: Option<String>,
    },
    GoKeyChecked {
        key: String,
        result: Result<(Vec<ModelInfo>, GoUsage), String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ZoomAction {
    ZoomIn,
    ZoomOut,
    ActualSize,
    FitWidth,
    FitHeight,
}

/// One per-tab view command. With a focused tab only that tab is affected; with
/// no focused tab every open tab applies it (same mode/rotation/percentage).
#[derive(Clone, Copy, Debug, PartialEq)]
enum ViewerAction {
    Zoom(ZoomAction),
    Rotate(i32),
    Layout(LayoutMode),
    ScrollDirection(ScrollDirection),
    NextPage,
    PreviousPage,
    GoToPage(usize),
    GoToProgress(f32),
    ScrollStep(i32),
    Tool(Tool),
    NoteColor(MarkColor),
    PenColor(MarkColor),
}

#[derive(Default)]
struct TopbarResult {
    cmd: Option<AppCmd>,
    action: Option<ViewerAction>,
    unfocus: bool,
    undo: bool,
    redo: bool,
}

#[derive(Default)]
struct AiTopbarResult {
    cmd: Option<AppCmd>,
    zoom: Option<ZoomAction>,
    unfocus: bool,
    undo: bool,
    redo: bool,
}

struct AiTopbarParams<'a> {
    title: &'a str,
    book_title: &'a str,
    zoom: f32,
    open_menu: &'a mut Option<MenuId>,
    fullscreen: &'a mut bool,
    logo_dark: &'a TextureHandle,
    logo_light: &'a TextureHandle,
    can_undo: bool,
    can_redo: bool,
    id_salt: u64,
}

#[derive(Default)]
struct RailResult {
    action: Option<ViewerAction>,
    unfocus: bool,
    open_ai: bool,
}

#[derive(Default)]
struct StatusbarResult {
    action: Option<ViewerAction>,
    unfocus: bool,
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
    /// App-wide history availability (undo/redo buttons).
    can_undo: bool,
    can_redo: bool,
    /// Unique per-window UI id salt (0 for the main window, popout id otherwise).
    id_salt: u64,
}

#[derive(Clone, Serialize, Deserialize)]
struct SavedTab {
    id: TabId,
    path: String,
    page: usize,
    zoom: ZoomMode,
    layout: LayoutMode,
    rotation: Rotation,
    scroll_direction: ScrollDirection,
}

/// One PDF's remembered workspace: every tab showing that PDF (with its own
/// page/view) plus the splits and pop-out windows those tabs lived in.
#[derive(Clone, Serialize, Deserialize)]
struct SavedBookLayout {
    tabs: Vec<SavedTab>,
    workspace: Workspace,
    main_tab: Option<TabId>,
}

#[derive(Clone, Serialize, Deserialize)]
struct SavedAiTab {
    id: TabId,
    conversation_id: String,
    zoom: f32,
}

#[derive(Serialize, Deserialize)]
struct SavedWorkspace {
    version: u32,
    workspace: Workspace,
    tabs: Vec<SavedTab>,
    main_tab: Option<TabId>,
    ai_tabs: Vec<SavedAiTab>,
    next_tab_id: TabId,
    next_pane_id: PaneId,
    next_popout_id: PopoutId,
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
/// Coalesce bursts of workspace changes before writing workspace.json/book layouts.
const WORKSPACE_SAVE_DELAY: Duration = Duration::from_millis(350);
/// How long a manual or external-change Library refresh hides the items before
/// showing the refreshed grid again.
const LIBRARY_REFRESH_FLASH: Duration = Duration::from_millis(100);

pub struct JpdfApp {
    storage: Storage,
    settings: Settings,
    applied_theme: Option<ThemePref>,
    engine: RenderManager,
    /// One shared in-memory document per open PDF, keyed by normalized path.
    documents: HashMap<String, Rc<RefCell<Document>>>,
    /// Every open PDF tab (main panes and pop-out windows), keyed by stable id.
    tabs: HashMap<TabId, Tab>,
    /// Open AI conversation tabs, keyed by the same workspace tab ids.
    ai_tabs: HashMap<TabId, AiTab>,
    ai_store: CredentialStore,
    ai_state: AiUiState,
    /// Persisted AI mark proposals per conversation, in creation order.
    ai_mark_proposals: HashMap<String, Vec<AiMarkProposal>>,
    ai_mark_proposals_loaded: HashSet<String>,
    /// The proposal group currently receiving marks for (conversation, turn).
    ai_mark_active_groups: HashMap<(String, u64), String>,
    /// Proposal groups whose marks are currently spawned in the live Document.
    ai_mark_spawned: HashSet<String>,
    ai_pending_highlights: Vec<PendingAiHighlight>,
    ai_image_textures: ai_ui::ImageTextureCache,
    ai_image_lightbox: Option<AiImageLightbox>,
    ai_pending_crops: Vec<PendingCrop>,
    ai_pending_attachments: Vec<PendingAttachment>,
    ai_next_attachment_id: u64,
    ai_next_turn_id: u64,
    ai_presentation_progress: HashMap<String, PresentationProgress>,
    ai_quiz_setups: HashMap<String, QuizSetup>,
    ai_quiz_attempts: HashMap<String, QuizAttempt>,
    /// Pre-generated next question per active attempt, kept out of the saved
    /// attempt until the current question resolves.
    ai_quiz_prefetched: HashMap<String, QuizQuestion>,
    ai_quiz_prefetching: HashSet<String>,
    ai_quiz_prefetch_errors: HashMap<String, String>,
    /// Tabs whose Send was approved while a silent quiz prefetch was running;
    /// the prefetch is cancelled and the message is sent once the tab is free.
    ai_deferred_sends: HashSet<TabId>,
    /// Finished attempts whose full review card is expanded.
    ai_quiz_review_open: HashSet<String>,
    ai_quiz_inputs: HashMap<String, QuizInputDraft>,
    ai_pending_workflows: HashMap<String, WorkflowKind>,
    ai_workflows_loaded: HashSet<String>,
    ai_active_presentation: Option<ActivePresentation>,
    ai_pending_slide_batches: Vec<PendingPresentationBatch>,
    ai_pending_quiz_questions: Vec<PendingQuizQuestion>,
    ai_tx: Sender<AgentEvent>,
    ai_rx: Receiver<AgentEvent>,
    ai_bg_tx: Sender<AiUiEvent>,
    ai_bg_rx: Receiver<AiUiEvent>,
    ai_pdf: PdfWorker,
    ai_rename_dialog: Option<(String, String)>,
    ai_delete_dialog: Option<AiConversationRecord>,
    ai_disconnect_dialog: Option<String>,
    ai_notice_modal: bool,
    workspace: Workspace,
    /// The single crowned, non-closable tab of the open workspace (at most one
    /// across main panes and pop-outs).
    main_tab: Option<TabId>,
    /// Remembered tab/split layout per normalized PDF path.
    book_layouts: HashMap<String, SavedBookLayout>,
    next_tab_id: TabId,
    next_pane_id: PaneId,
    next_popout_id: PopoutId,
    show_library: bool,
    workspace_dirty: bool,
    /// Deadline for the trailing workspace/book-layout save once dirty.
    workspace_save_at: Option<Instant>,
    covers_paused: bool,
    window_title: String,
    tab_drag: Option<TabDrag>,
    /// The tab currently focused for zoom: zoom actions apply only to it.
    /// Clicking empty space / the document clears this; with no focused tab,
    /// zoom actions apply to every open tab.
    zoom_focus: Option<TabId>,
    /// Unified app undo/redo timeline (marks, scoped view actions, selection).
    history: HistoryHandle,
    /// Whether the Settings "Undo/Redo applies on" popover is open.
    settings_undo_open: bool,
    /// Whether the status-bar Scroll direction dropdown is open (main window).
    scroll_menu_open: bool,
    popout_ui: HashMap<PopoutId, PopoutUi>,
    /// Folder-backed Library browser state (main Library page).
    library: LibraryBrowserState,
    library_dialog: Option<LibraryDialog>,
    library_scan_at: Option<Instant>,
    tab_picker: Option<TabPickerState>,
    last_tab_picker_nav: Option<Vec<LibrarySegment>>,
    covers: CoverLoader,
    /// Rendered first-page covers keyed by normalized PDF path, with aspect ratio.
    cover_textures: HashMap<String, (TextureHandle, f32)>,
    covers_requested: HashSet<String>,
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
            cc.egui_ctx
                .load_texture(name, image, TextureOptions::LINEAR)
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
        let ai_store = CredentialStore::default_store();
        let (ai_tx, ai_rx) = mpsc::channel();
        let (ai_bg_tx, ai_bg_rx) = mpsc::channel();
        let ai_pdf = PdfWorker::new({
            let ctx = cc.egui_ctx.clone();
            move || ctx.request_repaint()
        });
        let now = Instant::now();
        // Like EtherDrop: release notes once per installed version (300 ms after
        // launch), then a quiet automatic release check (500 ms after launch).
        let startup_notes_at = if update_state.seen_version.as_deref() == Some(update::APP_VERSION)
        {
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
            history: Rc::new(RefCell::new(History::new(settings.undo_categories))),
            settings,
            engine,
            documents: HashMap::new(),
            tabs: HashMap::new(),
            ai_tabs: HashMap::new(),
            ai_store,
            ai_state: AiUiState::default(),
            ai_mark_proposals: HashMap::new(),
            ai_mark_proposals_loaded: HashSet::new(),
            ai_mark_active_groups: HashMap::new(),
            ai_mark_spawned: HashSet::new(),
            ai_pending_highlights: Vec::new(),
            ai_image_textures: ai_ui::ImageTextureCache::default(),
            ai_image_lightbox: None,
            ai_pending_crops: Vec::new(),
            ai_pending_attachments: Vec::new(),
            ai_next_attachment_id: 1,
            ai_next_turn_id: 1,
            ai_presentation_progress: HashMap::new(),
            ai_quiz_setups: HashMap::new(),
            ai_quiz_attempts: HashMap::new(),
            ai_quiz_prefetched: HashMap::new(),
            ai_quiz_prefetching: HashSet::new(),
            ai_quiz_prefetch_errors: HashMap::new(),
            ai_deferred_sends: HashSet::new(),
            ai_quiz_review_open: HashSet::new(),
            ai_quiz_inputs: HashMap::new(),
            ai_pending_workflows: HashMap::new(),
            ai_workflows_loaded: HashSet::new(),
            ai_active_presentation: None,
            ai_pending_slide_batches: Vec::new(),
            ai_pending_quiz_questions: Vec::new(),
            ai_tx,
            ai_rx,
            ai_bg_tx,
            ai_bg_rx,
            ai_pdf,
            ai_rename_dialog: None,
            ai_delete_dialog: None,
            ai_disconnect_dialog: None,
            ai_notice_modal: false,
            workspace: Workspace::new(),
            main_tab: None,
            book_layouts: HashMap::new(),
            next_tab_id: 1,
            next_pane_id: 1,
            next_popout_id: 1,
            show_library: true,
            workspace_dirty: false,
            workspace_save_at: None,
            covers_paused: false,
            window_title: "jpdf".to_string(),
            tab_drag: None,
            zoom_focus: None,
            settings_undo_open: false,
            scroll_menu_open: false,
            popout_ui: HashMap::new(),
            library: LibraryBrowserState::default(),
            library_dialog: None,
            library_scan_at: None,
            tab_picker: None,
            last_tab_picker_nav: None,
            covers,
            cover_textures: HashMap::new(),
            covers_requested: HashSet::new(),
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
        app.init_library();
        if app.settings.remember_tabs {
            app.load_book_layouts();
            if app.settings.reopen_last_session {
                app.restore_workspace();
            } else {
                // Default launch: always start in the Library.
                app.show_library = true;
            }
        } else {
            // Disabled: start at the library and discard remembered layouts.
            app.show_library = true;
            let _ = app.storage.clear_book_layouts();
            let _ = std::fs::remove_file(Self::workspace_file_path());
        }
        app.sync_covers();
        app
    }

    /// Logo texture matching the active theme (inverted tile in light mode).
    fn logo(&self, dark: bool) -> &TextureHandle {
        if dark {
            &self.logo_dark
        } else {
            &self.logo_light
        }
    }

    /// Prepare the real Library folder: create it and scan the root folder.
    fn init_library(&mut self) {
        let configured = library::resolve_library_folder(&self.settings.library_folder);
        library::set_custom_root(Some(configured.clone()));
        library::write_library_root_marker(&configured);
        let root = match library::ensure_root() {
            Ok(root) => root,
            Err(error) => {
                self.set_toast(error);
                library::library_root()
            }
        };
        if self.settings.recents_enabled {
            let _ = library::ensure_recents();
        }
        self.library.nav = vec![library_root_segment(root.clone())];
        self.refresh_library();
    }

    /// Apply a confirmed Settings → Library folder change, optionally moving
    /// all files and rewriting stored paths so progress, marks and layouts
    /// follow the moved books.
    fn apply_library_folder_change(
        &mut self,
        old_root: &Path,
        new_root: &Path,
        move_content: bool,
    ) {
        let old_norm = crate::storage::normalize_path(old_root);
        let new_norm = crate::storage::normalize_path(new_root);
        if old_norm.eq_ignore_ascii_case(&new_norm) {
            return;
        }
        let new_path = PathBuf::from(&new_norm);
        let mut records_error: Option<String> = None;
        if move_content {
            if let Err(error) = library::move_library_contents(Path::new(&old_norm), &new_path) {
                self.set_toast(error);
                return;
            }
            if let Err(error) = self
                .storage
                .move_library_paths(Path::new(&old_norm), Path::new(&new_norm))
            {
                records_error = Some(format!(
                    "Library files moved, but book records couldn't be updated: {error}"
                ));
            }
            let document_keys: Vec<String> = self.documents.keys().cloned().collect();
            for key in document_keys {
                if let Some(updated) = replace_library_path_prefix(&key, &old_norm, &new_norm)
                    && let Some(doc) = self.documents.remove(&key)
                {
                    {
                        let mut doc_ref = doc.borrow_mut();
                        doc_ref.path = updated.clone();
                        doc_ref.title = crate::storage::title_from_path(&updated);
                    }
                    self.documents.insert(updated, doc);
                }
            }
            let layout_keys: Vec<String> = self.book_layouts.keys().cloned().collect();
            for key in layout_keys {
                if let Some(updated) = replace_library_path_prefix(&key, &old_norm, &new_norm)
                    && let Some(layout) = self.book_layouts.remove(&key)
                {
                    self.book_layouts.insert(updated, layout);
                }
            }
            for tab in self.ai_tabs.values_mut() {
                if let Some(updated) =
                    replace_library_path_prefix(&tab.book_path, &old_norm, &new_norm)
                {
                    tab.book_path = updated;
                }
            }
            let mut moved_conversations: Vec<String> = Vec::new();
            for (conversation_id, groups) in self.ai_mark_proposals.iter_mut() {
                let mut changed = false;
                for item in groups.iter_mut().flat_map(|group| group.marks.iter_mut()) {
                    if let Some(updated) =
                        replace_library_path_prefix(&item.document_path, &old_norm, &new_norm)
                    {
                        item.document_path = updated;
                        changed = true;
                    }
                }
                if changed {
                    moved_conversations.push(conversation_id.clone());
                }
            }
            for conversation_id in moved_conversations {
                self.ai_save_mark_proposals(&conversation_id);
            }
        } else {
            for doc in self.documents.values() {
                let mut doc = doc.borrow_mut();
                if replace_library_path_prefix(&doc.path, &old_norm, &new_norm).is_some() {
                    doc.in_library = false;
                }
            }
        }
        self.settings.library_folder = new_norm;
        if let Err(error) = self.storage.save_settings(&self.settings) {
            records_error.get_or_insert(format!("Couldn't save settings: {error}"));
        }
        self.activate_library_root(new_path);
        self.set_toast(records_error.unwrap_or_else(|| {
            if move_content {
                "Library folder changed and content moved.".to_string()
            } else {
                "Library folder changed.".to_string()
            }
        }));
    }

    /// Switch the live Library root and rebuild the library/cover views for it.
    fn activate_library_root(&mut self, new_path: PathBuf) {
        library::set_custom_root(Some(new_path.clone()));
        library::write_library_root_marker(&new_path);
        if let Err(error) = library::ensure_root() {
            self.set_toast(error);
        }
        if self.settings.recents_enabled {
            let _ = library::ensure_recents();
        }
        self.cover_textures.clear();
        self.covers_requested.clear();
        self.tab_picker = None;
        self.last_tab_picker_nav = None;
        self.library.nav = vec![library_root_segment(new_path)];
        self.library.drag = None;
        self.library.inline_edit = None;
        clear_library_selection(&mut self.library);
        self.invalidate_library_previews();
        self.refresh_library();
        self.workspace_dirty = true;
    }

    fn library_current_dir(&self) -> &Path {
        self.library
            .nav
            .last()
            .map(|segment| segment.path.as_path())
            .unwrap_or_else(|| Path::new(""))
    }

    fn library_in_recents(&self) -> bool {
        library::is_recents_dir(self.library_current_dir())
    }

    fn scan_library_dir(&self, nav: &[LibrarySegment]) -> Vec<LibraryEntry> {
        library_scanned_entries(nav, self.settings.recents_enabled)
    }

    fn refresh_library(&mut self) {
        refresh_library_browser(&mut self.library, self.settings.recents_enabled);
    }

    fn invalidate_library_previews(&mut self) {
        self.library.folder_previews.clear();
        if let Some(picker) = self.tab_picker.as_mut() {
            picker.browser.folder_previews.clear();
        }
    }

    fn refresh_all_library_browsers(&mut self) {
        let recents_enabled = self.settings.recents_enabled;
        refresh_library_browser(&mut self.library, recents_enabled);
        if let Some(picker) = self.tab_picker.as_mut() {
            refresh_library_browser(&mut picker.browser, recents_enabled);
        }
    }

    fn apply_folder_order(&mut self, dir: &Path, names: &[String]) {
        match library::write_folder_order(dir, names) {
            Ok(()) => {
                self.invalidate_library_previews();
                self.refresh_all_library_browsers();
            }
            Err(error) => self.set_toast(error),
        }
    }

    fn manual_refresh_library(&mut self) {
        self.invalidate_library_previews();
        self.refresh_all_library_browsers();
        let until = Instant::now() + LIBRARY_REFRESH_FLASH;
        self.library.refresh_flash_until = Some(until);
        if let Some(picker) = self.tab_picker.as_mut() {
            picker.browser.refresh_flash_until = Some(until);
        }
    }

    fn reset_book_progress(&mut self, key: &str) {
        if let Err(error) = self.storage.reset_progress(key) {
            self.set_toast(format!("Couldn't reset progress: {error}"));
            return;
        }
        if let Some(layout) = self.book_layouts.get_mut(key) {
            for tab in &mut layout.tabs {
                tab.page = 1;
            }
            if let Ok(json) = serde_json::to_string(layout) {
                let _ = self.storage.save_book_layout(key, &json);
            }
        }
        let tab_ids: Vec<TabId> = self
            .tabs
            .iter()
            .filter(|(_, tab)| tab.doc.borrow().path == key)
            .map(|(id, _)| *id)
            .collect();
        for id in tab_ids {
            if let Some(tab) = self.tabs.get_mut(&id) {
                tab.viewer.go_to_page(1);
            }
        }
        self.workspace_dirty = true;
        self.refresh_all_library_browsers();
        self.set_toast("Reading progress reset.");
    }

    fn begin_import(
        &mut self,
        ctx: &egui::Context,
        source: PathBuf,
        is_dir: bool,
        open_after: bool,
        replace_workspace: bool,
        dest_dir: PathBuf,
    ) {
        match self.settings.import_preference {
            ImportPreference::Ask => {
                self.library_dialog = Some(LibraryDialog::ImportChoice {
                    source,
                    is_dir,
                    open_after,
                    replace_workspace,
                    dest_dir,
                });
            }
            ImportPreference::Shortcut => {
                self.import_and_open(
                    ctx,
                    &source,
                    is_dir,
                    false,
                    open_after,
                    replace_workspace,
                    &dest_dir,
                );
            }
            ImportPreference::Copy => {
                self.import_and_open(
                    ctx,
                    &source,
                    is_dir,
                    true,
                    open_after,
                    replace_workspace,
                    &dest_dir,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn import_and_open(
        &mut self,
        ctx: &egui::Context,
        source: &Path,
        is_dir: bool,
        copy: bool,
        open_after: bool,
        replace_workspace: bool,
        dest_dir: &Path,
    ) {
        if let Some(imported) = self.perform_import(source, is_dir, copy, dest_dir)
            && open_after
        {
            if replace_workspace {
                self.open_imported_as_library_book(ctx, source, &imported);
            } else {
                self.open_imported_for_tab(ctx, &imported);
            }
        }
    }

    fn open_imported_for_tab(&mut self, ctx: &egui::Context, imported: &Path) {
        self.tab_picker = None;
        let target = if library::is_pdf(imported) {
            imported.to_path_buf()
        } else {
            library::resolve_shortcut(imported).unwrap_or_else(|| imported.to_path_buf())
        };
        self.open_path_inner(ctx, &target, false);
    }

    /// Open an imported PDF exactly as if its Library card was double-clicked,
    /// rebinding an already-open external document to the copied Library file
    /// (progress, view and marks stay attached to the book record).
    fn open_imported_as_library_book(
        &mut self,
        ctx: &egui::Context,
        source: &Path,
        imported: &Path,
    ) {
        self.tab_picker = None;
        let target = if library::is_pdf(imported) {
            imported.to_path_buf()
        } else {
            library::resolve_shortcut(imported).unwrap_or_else(|| imported.to_path_buf())
        };
        let target_key = crate::storage::normalize_path(&target);
        let source_key = crate::storage::normalize_path(source);
        if source_key != target_key {
            let title = crate::storage::title_from_path(&target_key);
            let open_doc = self.documents.remove(&source_key);
            let page_count = open_doc
                .as_ref()
                .map(|doc| doc.borrow().page_count)
                .or_else(|| {
                    self.storage
                        .book_by_path(&source_key)
                        .map(|record| record.page_count)
                });
            if let Some(page_count) = page_count {
                match self
                    .storage
                    .rekey_book(&source_key, &target_key, &title, page_count)
                {
                    Ok(record) => {
                        if let Some(doc_rc) = open_doc {
                            let info = doc_rc.borrow().info.clone();
                            let mut doc = doc_rc.borrow_mut();
                            doc.path = target_key.clone();
                            doc.title = title;
                            doc.book_id = record.id;
                            doc.in_library = true;
                            doc.info = info;
                            drop(doc);
                            self.documents.insert(target_key.clone(), doc_rc);
                        }
                        self.move_book_path_references(&source_key, &target_key);
                    }
                    Err(error) => {
                        if let Some(doc_rc) = open_doc {
                            self.documents.insert(source_key.clone(), doc_rc);
                        }
                        self.set_toast(format!(
                            "Couldn't attach the Library copy to the open book: {error}"
                        ));
                        return;
                    }
                }
            }
        } else if let Some(doc) = self.documents.get(&target_key) {
            doc.borrow_mut().in_library = true;
        }
        // With Remember tabs off a Library click would add a new tab; for the
        // book that is already open, keep its live tab so the reading position
        // and view survive Add to Library.
        let already_open = self
            .tabs
            .values()
            .any(|tab| tab.doc.borrow().path == target_key);
        if !self.settings.remember_tabs && already_open {
            self.crown_document_tab(&target_key);
            self.after_open_book();
            ctx.request_repaint();
            return;
        }
        self.open_book_from_library(ctx, &target);
    }

    /// Move in-memory layout/conversation references after a book record was
    /// rekeyed from one path to another.
    fn move_book_path_references(&mut self, source_key: &str, target_key: &str) {
        if let Some(layout) = self.book_layouts.remove(source_key) {
            self.book_layouts.insert(target_key.to_string(), layout);
        }
        for tab in self.ai_tabs.values_mut() {
            if tab.book_path.eq_ignore_ascii_case(source_key) {
                tab.book_path = target_key.to_string();
            }
        }
        let mut updated_conversations: Vec<String> = Vec::new();
        for (conversation_id, groups) in self.ai_mark_proposals.iter_mut() {
            let mut changed = false;
            for item in groups.iter_mut().flat_map(|group| group.marks.iter_mut()) {
                if item.document_path.eq_ignore_ascii_case(source_key) {
                    item.document_path = target_key.to_string();
                    changed = true;
                }
            }
            if changed {
                updated_conversations.push(conversation_id.clone());
            }
        }
        for conversation_id in updated_conversations {
            self.ai_save_mark_proposals(&conversation_id);
        }
    }

    /// Add a PDF/folder to `dest_dir` as a shortcut or copy.
    fn perform_import(
        &mut self,
        source: &Path,
        is_dir: bool,
        copy: bool,
        dest_dir: &Path,
    ) -> Option<PathBuf> {
        if library::is_recents_dir(dest_dir) {
            self.set_toast("Recents only contains shortcuts to recently opened PDFs.");
            return None;
        }
        let result = match (is_dir, copy) {
            (false, false) => library::create_pdf_shortcut_into(source, dest_dir),
            (false, true) => library::copy_pdf_into(source, dest_dir),
            (true, false) => library::create_folder_shortcut_into(source, dest_dir),
            (true, true) => library::copy_folder_into(source, dest_dir),
        };
        match result {
            Ok(path) => {
                self.invalidate_library_previews();
                self.refresh_all_library_browsers();
                self.mark_imported_open_doc(&path);
                self.set_toast(if copy {
                    "Copied into Library."
                } else {
                    "Shortcut added to Library."
                });
                Some(path)
            }
            Err(error) => {
                self.set_toast(error);
                None
            }
        }
    }

    /// Mark any open document for the imported book as Library-tracked so it
    /// starts following Remember tabs and splits.
    fn mark_imported_open_doc(&mut self, imported: &Path) {
        let target = if library::is_pdf(imported) {
            imported.to_path_buf()
        } else {
            library::resolve_shortcut(imported).unwrap_or_else(|| imported.to_path_buf())
        };
        let key = crate::storage::normalize_path(&target);
        let mut changed = false;
        for doc in self.documents.values() {
            let mut doc = doc.borrow_mut();
            if doc.path.eq_ignore_ascii_case(&key) && !doc.in_library {
                doc.in_library = true;
                changed = true;
            }
        }
        if changed {
            self.snapshot_open_books();
            self.workspace_dirty = true;
        }
    }

    fn create_new_folder_inline(&mut self, dest_dir: &Path, picker: bool) {
        if library::is_recents_dir(dest_dir) {
            self.set_toast("Recents only contains shortcuts to recently opened PDFs.");
            return;
        }
        match library::create_unique_folder(dest_dir, "New folder") {
            Ok(folder) => {
                let name = folder
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| "New folder".to_string());
                self.invalidate_library_previews();
                self.refresh_all_library_browsers();
                let edit = InlineFolderEdit {
                    path: folder,
                    name,
                    shortcut: false,
                    focus: true,
                };
                if picker {
                    if let Some(picker) = self.tab_picker.as_mut() {
                        picker.browser.inline_edit = Some(edit);
                    }
                } else {
                    self.library.inline_edit = Some(edit);
                }
            }
            Err(error) => self.set_toast(error),
        }
    }

    fn rename_library_folder_entry(
        &mut self,
        path: &Path,
        name: &str,
        shortcut: bool,
    ) -> Result<PathBuf, String> {
        if library::is_recents_dir(path) {
            return Err("The Recents folder name is fixed.".to_string());
        }
        let new_name = valid_folder_name(name)?;
        let file_name = if shortcut {
            format!("{new_name}.lnk")
        } else {
            new_name.to_string()
        };
        if path.file_name().and_then(|n| n.to_str()) == Some(file_name.as_str()) {
            return Ok(path.to_path_buf());
        }
        let old_file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string());
        let parent = path
            .parent()
            .ok_or_else(|| "The folder has no parent.".to_string())?;
        let dest = parent.join(&file_name);
        if dest.exists() {
            let same_entry = std::fs::canonicalize(path)
                .ok()
                .zip(std::fs::canonicalize(&dest).ok())
                .is_some_and(|(old, new)| {
                    old.to_string_lossy()
                        .eq_ignore_ascii_case(&new.to_string_lossy())
                });
            if !same_entry {
                return Err("A file or folder with that name already exists.".to_string());
            }
            let temp = parent.join(format!(
                ".jpdf-rename-{}-{}",
                std::process::id(),
                util::now_unix_millis()
            ));
            std::fs::rename(path, &temp)
                .map_err(|error| format!("Couldn't rename folder: {error}"))?;
            if let Err(error) = std::fs::rename(&temp, &dest) {
                let _ = std::fs::rename(&temp, path);
                return Err(format!("Couldn't rename folder: {error}"));
            }
        } else {
            std::fs::rename(path, &dest)
                .map_err(|error| format!("Couldn't rename folder: {error}"))?;
        }
        if let Some(old_file_name) = old_file_name {
            library::rename_in_folder_order(parent, &old_file_name, &file_name);
        }
        self.invalidate_library_previews();
        self.refresh_all_library_browsers();
        Ok(dest)
    }

    fn delete_library_path(&mut self, path: &Path) {
        self.delete_library_paths(&[path.to_path_buf()]);
    }

    fn delete_library_paths(&mut self, paths: &[PathBuf]) {
        let current_dir = self.library_current_dir().to_path_buf();
        let mut removed = 0usize;
        let mut first_error: Option<String> = None;
        for path in paths {
            if path == &current_dir {
                continue;
            }
            if library::is_recents_dir(path) {
                self.set_toast("Recents is managed automatically.");
                return;
            }
            match library::delete_entry(path) {
                Ok(()) => {
                    if let (Some(parent), Some(file_name)) = (
                        path.parent(),
                        path.file_name()
                            .map(|name| name.to_string_lossy().to_string()),
                    ) {
                        library::remove_from_folder_order(parent, &file_name);
                    }
                    removed += 1;
                }
                Err(error) => {
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                }
            }
        }
        if removed > 0 {
            self.invalidate_library_previews();
            self.refresh_all_library_browsers();
        }
        if let Some(error) = first_error {
            self.set_toast(error);
        } else if removed == 1 {
            self.set_toast("Removed from Library.");
        } else if removed > 1 {
            self.set_toast(format!("Removed {removed} items from Library."));
        }
    }

    fn move_library_entries(&mut self, srcs: &[PathBuf], dest_dir: &Path) {
        if library::is_recents_dir(dest_dir) {
            self.set_toast("Recents only contains shortcuts to recently opened PDFs.");
            return;
        }
        let mut moved_count = 0usize;
        let mut first_error: Option<String> = None;
        for src in srcs {
            let moved = !library::is_same_parent(src, dest_dir);
            match library::move_entry_into(src, dest_dir) {
                Ok(_) => {
                    if moved {
                        if let (Some(parent), Some(file_name)) = (src.parent(), src.file_name()) {
                            library::remove_from_folder_order(parent, &file_name.to_string_lossy());
                        }
                        moved_count += 1;
                    }
                }
                Err(error) => {
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                }
            }
        }
        if moved_count > 0 {
            self.invalidate_library_previews();
            self.refresh_all_library_browsers();
        }
        if let Some(error) = first_error {
            self.set_toast(error);
        } else if moved_count == 1 {
            self.set_toast("Moved.");
        } else if moved_count > 1 {
            self.set_toast(format!("Moved {moved_count} items."));
        }
    }

    fn group_library_items_in(&mut self, parent: &Path, items: &[PathBuf]) -> Option<PathBuf> {
        match library::group_entries_into_new_folder(parent, items) {
            Ok(folder) => {
                self.invalidate_library_previews();
                self.refresh_all_library_browsers();
                Some(folder)
            }
            Err(error) => {
                self.set_toast(error);
                None
            }
        }
    }

    fn set_toast(&mut self, message: impl Into<String>) {
        self.toast = Some((message.into(), Instant::now()));
    }

    /// Close an open coalescing zoom/ribbon gesture when any non-zoom input
    /// (click, plain scroll, key press) starts. No idle timer is needed.
    fn close_pending_history(&self, ctx: &egui::Context) {
        let close = ctx.input(|i| {
            let zooming = (i.zoom_delta() - 1.0).abs() > 0.0005;
            let wheel_zoom = i.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::MouseWheel { modifiers, .. }
                        if modifiers.command || modifiers.ctrl
                )
            });
            let pointer_press = i.pointer.any_pressed() || i.pointer.any_released();
            let non_zoom_scroll = !zooming && !wheel_zoom && i.smooth_scroll_delta != Vec2::ZERO;
            let key_press = i
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::Key { pressed: true, .. }));
            pointer_press || non_zoom_scroll || key_press
        });
        if close {
            self.history.borrow_mut().close_pending();
        }
    }

    // ---------------------------------------------------------------------
    // Opening / closing documents
    // ---------------------------------------------------------------------

    fn open_dialog(&mut self, ctx: &egui::Context) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("PDF documents", &["pdf"])
            .set_title("Quick open")
            .pick_file()
        {
            self.open_path(ctx, &path);
        }
    }

    /// Quick open / drop / double-click. A PDF already in the Library opens
    /// exactly like double-clicking it there. External PDFs replace the
    /// workspace with a single crowned tab, ignore Remember tabs and splits,
    /// land in Recents, and prompt to add them to the Library.
    fn open_path(&mut self, ctx: &egui::Context, path: &Path) {
        let normalized = crate::storage::normalize_path(path);
        if library::book_in_library(Path::new(&normalized)) {
            self.open_book_from_library(ctx, path);
            return;
        }
        match self.create_tab_for_path(path, None, false) {
            Ok(tab) => {
                self.snapshot_open_books();
                self.close_all_tabs(ctx);
                self.insert_new_tab(tab);
                self.after_open_book();
                self.add_recent(path);
                self.library_dialog = Some(LibraryDialog::AddToLibrary {
                    path: PathBuf::from(normalized),
                });
                ctx.request_repaint();
            }
            Err(message) => self.set_toast(message),
        }
    }

    fn open_path_inner(&mut self, ctx: &egui::Context, path: &Path, record_recent: bool) {
        // With a fresh workspace and a remembered per-book layout, restore
        // that layout instead of opening a single tab.
        if self.settings.remember_tabs && self.tabs.is_empty() {
            let normalized = crate::storage::normalize_path(path);
            if let Some(layout) = self.book_layouts.get(&normalized).cloned() {
                let (opened, failed) = self.install_book_layout(layout);
                if opened > 0 {
                    self.after_open_book();
                    self.report_failed_tabs(failed);
                    if record_recent {
                        self.add_recent(path);
                    }
                    ctx.request_repaint();
                    return;
                }
            }
        }
        match self.create_tab_for_path(path, None, true) {
            Ok(tab) => {
                self.insert_new_tab(tab);
                self.after_open_book();
                if record_recent {
                    self.add_recent(path);
                }
                ctx.request_repaint();
            }
            Err(message) => self.set_toast(message),
        }
    }

    fn add_recent(&mut self, path: &Path) {
        if !self.settings.recents_enabled {
            return;
        }
        let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        if library::is_recents_dir(&abs) || abs.parent().is_some_and(library::is_recents_dir) {
            return;
        }
        if library::add_recent_shortcut(&abs).is_ok() {
            self.refresh_library();
        }
    }

    fn open_tab_picker(&mut self) {
        let nav = match &self.last_tab_picker_nav {
            Some(nav) if nav.last().is_some_and(|segment| segment.path.is_dir()) => nav.clone(),
            _ => self.initial_tab_picker_nav(),
        };
        let mut browser = LibraryBrowserState {
            nav,
            ..LibraryBrowserState::default()
        };
        refresh_library_browser(&mut browser, self.settings.recents_enabled);
        self.tab_picker = Some(TabPickerState { browser });
    }

    /// First tab-picker location: the Library folder holding the active book,
    /// or the Library root when it isn't in the Library.
    fn initial_tab_picker_nav(&self) -> Vec<LibrarySegment> {
        let root = library::library_root();
        let root_nav = vec![library_root_segment(root.clone())];
        let Some(target) = self
            .workspace
            .active_tab()
            .and_then(|id| self.tabs.get(&id))
            .map(|tab| tab.doc.borrow().path.clone())
        else {
            return root_nav;
        };
        fn search(
            entries: &[LibraryEntry],
            current: &[LibrarySegment],
            target: &str,
            depth: usize,
        ) -> Option<Vec<LibrarySegment>> {
            if depth > 8 {
                return None;
            }
            for entry in entries {
                if entry.is_dir {
                    if entry.shortcut {
                        continue;
                    }
                    let mut next = current.to_vec();
                    next.push(LibrarySegment {
                        name: entry.name.clone(),
                        path: entry.path.clone(),
                        shortcut_root: false,
                    });
                    let children = library::scan_dir(&entry.path);
                    if let Some(found) = search(&children, &next, target, depth + 1) {
                        return Some(found);
                    }
                } else if !entry.missing && entry.key == target {
                    return Some(current.to_vec());
                }
            }
            None
        }
        let root_entries = self.scan_library_dir(&root_nav);
        search(&root_entries, &root_nav, &target, 0).unwrap_or(root_nav)
    }

    /// Refresh from external file writes while the Library page or the tab
    /// picker popup is visible. Returns true if entries changed.
    fn poll_library_external(&mut self) -> bool {
        let mut changed = false;
        let flash_until = Instant::now() + LIBRARY_REFRESH_FLASH;
        if self.show_library && self.home_page == HomePage::Library && self.library_dialog.is_none()
        {
            let before = self.library.entries.clone();
            refresh_library_browser(&mut self.library, self.settings.recents_enabled);
            changed = before != self.library.entries;
            if changed {
                self.library.refresh_flash_until = Some(flash_until);
            }
        }
        if self.tab_picker.is_some() && self.library_dialog.is_none() {
            let recents_enabled = self.settings.recents_enabled;
            if let Some(picker) = self.tab_picker.as_mut() {
                let before = picker.browser.entries.clone();
                let before_all = picker.browser.all_books.len();
                refresh_library_browser(&mut picker.browser, recents_enabled);
                let picker_changed = before != picker.browser.entries
                    || before_all != picker.browser.all_books.len();
                if picker_changed {
                    picker.browser.refresh_flash_until = Some(flash_until);
                }
                changed = changed || picker_changed;
            }
        }
        changed
    }

    /// Opening a book from the library switches the workspace to that book's
    /// remembered tabs/splits/pop-outs (or one fresh main tab when none are
    /// remembered). The setting off opens a single fresh tab.
    fn open_book_from_library(&mut self, ctx: &egui::Context, path: &Path) {
        if !self.settings.remember_tabs {
            self.open_path_inner(ctx, path, false);
            return;
        }
        let normalized = crate::storage::normalize_path(path);
        let already_open = self
            .tabs
            .values()
            .any(|tab| tab.doc.borrow().path == normalized);
        if already_open {
            // Keep this book's live tabs and drop tabs belonging to others.
            for tab in self.tabs.values() {
                let mut doc = tab.doc.borrow_mut();
                if doc.path == normalized {
                    doc.in_library = true;
                }
            }
            self.snapshot_open_books();
            let popouts_before: Vec<PopoutId> =
                self.workspace.popouts.iter().map(|p| p.id).collect();
            let others: Vec<TabId> = self
                .tabs
                .iter()
                .filter(|(_, tab)| tab.doc.borrow().path != normalized)
                .map(|(id, _)| *id)
                .collect();
            for id in others {
                self.close_tab(id);
            }
            // If this book's tabs all live in pop-outs, bring one back to main.
            let pane = self.next_pane_id;
            if self.workspace.ensure_main_tab(pane) {
                self.next_pane_id += 1;
            }
            for id in popouts_before {
                if self.workspace.popout(id).is_none() {
                    self.close_popout_window(ctx, id);
                }
            }
            self.crown_document_tab(&normalized);
            self.show_library = self.workspace.is_empty();
            self.after_open_book();
            ctx.request_repaint();
            return;
        }
        if let Some(layout) = self.book_layouts.get(&normalized).cloned() {
            self.snapshot_open_books();
            self.close_all_tabs(ctx);
            let (opened, failed) = self.install_book_layout(layout);
            if opened > 0 {
                self.after_open_book();
                self.report_failed_tabs(failed);
                ctx.request_repaint();
                return;
            }
        }
        // No remembered layout (or all its tabs failed): open one fresh main
        // tab, replacing the current workspace.
        match self.create_tab_for_path(path, None, true) {
            Ok(tab) => {
                self.snapshot_open_books();
                self.close_all_tabs(ctx);
                self.insert_new_tab(tab);
                self.after_open_book();
                ctx.request_repaint();
            }
            Err(message) => {
                self.set_toast(message);
                ctx.request_repaint();
            }
        }
    }

    fn after_open_book(&mut self) {
        self.show_library = false;
        self.home_page = HomePage::Library;
        self.drawer_open = false;
        self.open_menu = None;
        self.page_input = None;
        self.workspace_dirty = true;
        self.refresh_library();
    }

    fn report_failed_tabs(&mut self, failed: usize) {
        if failed > 0 && self.toast.is_none() {
            let noun = if failed == 1 { "tab" } else { "tabs" };
            self.set_toast(format!("Couldn't reopen {failed} saved {noun}."));
        }
    }

    /// Close every open tab (main panes and pop-outs) and close stale pop-out
    /// OS windows. Used when switching the workspace to another book.
    fn close_all_tabs(&mut self, ctx: &egui::Context) {
        let popouts: Vec<PopoutId> = self.workspace.popouts.iter().map(|p| p.id).collect();
        let ids = self.all_tab_ids_in_order();
        for id in ids {
            self.close_tab(id);
        }
        for id in popouts {
            self.close_popout_window(ctx, id);
        }
        self.popout_ui.clear();
        self.zoom_focus = None;
        self.tab_drag = None;
    }

    fn close_popout_window(&mut self, ctx: &egui::Context, id: PopoutId) {
        if self.ai_image_lightbox_in_popout(id) {
            self.ai_image_lightbox = None;
        }
        self.popout_ui.remove(&id);
        ctx.send_viewport_cmd_to(
            ViewportId::from_hash_of(("jpdf-popout-window", id)),
            ViewportCommand::Close,
        );
    }

    /// Recreate a book's remembered tabs and workspace tree, remapping local
    /// ids to fresh live ids. Returns `(opened tabs, failed tabs)`.
    fn install_book_layout(&mut self, layout: SavedBookLayout) -> (usize, usize) {
        let mut tab_map: HashMap<TabId, TabId> = HashMap::new();
        let mut created: HashMap<TabId, Tab> = HashMap::new();
        let mut failed = 0usize;
        for st in &layout.tabs {
            let config = ViewerConfig {
                zoom: st.zoom,
                layout: st.layout,
                rotation: st.rotation,
                scroll_direction: st.scroll_direction,
                initial_page: st.page.max(1),
            };
            match self.create_tab_for_path(Path::new(&st.path), Some(config), true) {
                Ok(tab) => {
                    let id = self.next_tab_id;
                    self.next_tab_id += 1;
                    created.insert(id, tab);
                    tab_map.insert(st.id, id);
                }
                Err(_) => failed += 1,
            }
        }
        if tab_map.is_empty() {
            return (0, failed);
        }
        let opened = tab_map.len();
        let main_local = layout
            .main_tab
            .filter(|id| tab_map.contains_key(id))
            .or_else(|| {
                layout
                    .tabs
                    .iter()
                    .map(|tab| tab.id)
                    .filter(|id| tab_map.contains_key(id))
                    .min()
            });
        let mut workspace = remap_workspace(
            &layout.workspace,
            &tab_map,
            &mut self.next_pane_id,
            &mut self.next_popout_id,
        );
        // Corrupt snapshots may not place every tab; append any orphaned tabs
        // to the active pane so nothing is lost.
        let mut referenced: HashSet<TabId> = HashSet::new();
        for pane in workspace.panes.values() {
            referenced.extend(pane.tabs.iter().copied());
        }
        for popout in &workspace.popouts {
            referenced.extend(popout.tabs.iter().copied());
        }
        let mut orphans: Vec<TabId> = tab_map
            .values()
            .copied()
            .filter(|id| !referenced.contains(id))
            .collect();
        orphans.sort_unstable();
        for id in orphans {
            if workspace.is_empty() {
                let pane = self.next_pane_id;
                self.next_pane_id += 1;
                workspace.set_root_pane(pane, id);
            } else if let Some(active) = workspace.active_pane() {
                workspace.add_tab(active, id, None);
            } else {
                let pane = self.next_pane_id;
                self.next_pane_id += 1;
                workspace.set_root_pane(pane, id);
            }
        }
        let pane = self.next_pane_id;
        if workspace.ensure_main_tab(pane) {
            self.next_pane_id += 1;
        }

        self.tabs = created;
        self.workspace = workspace;
        // The restored main tab is the workspace's single crowned tab; each
        // document still keeps its own progress-writing tab.
        self.main_tab = main_local
            .and_then(|local| tab_map.get(&local).copied())
            .filter(|live| self.tabs.contains_key(live));
        if let Some(local) = main_local
            && let Some(live) = tab_map.get(&local).copied()
        {
            self.set_doc_main_tab(live);
        }
        let mut pairs: Vec<(TabId, TabId)> = tab_map.into_iter().collect();
        pairs.sort_unstable();
        for (_, live) in pairs {
            let Some(tab) = self.tabs.get(&live) else {
                continue;
            };
            let needs_main = {
                let doc = tab.doc.borrow();
                doc.main_tab
                    .is_none_or(|main| !self.tabs.contains_key(&main))
            };
            if needs_main && let Some(tab) = self.tabs.get(&live) {
                tab.doc.borrow_mut().main_tab = Some(live);
            }
        }
        if self.main_tab.is_none_or(|id| !self.tabs.contains_key(&id)) {
            let mut live: Vec<TabId> = self.tabs.keys().copied().collect();
            live.sort_unstable();
            self.main_tab = live.first().copied();
        }
        self.zoom_focus = None;
        self.show_library = false;
        self.home_page = HomePage::Library;
        self.drawer_open = false;
        self.open_menu = None;
        self.page_input = None;
        self.tab_drag = None;
        self.workspace_dirty = true;
        self.refresh_library();
        (opened, failed)
    }

    fn set_doc_main_tab(&self, live: TabId) {
        if let Some(tab) = self.tabs.get(&live) {
            tab.doc.borrow_mut().main_tab = Some(live);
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
        let (zoom, layout, rotation, scroll_direction) = if remember {
            (
                record.zoom,
                record.layout,
                record.rotation,
                record.scroll_direction,
            )
        } else {
            (
                self.settings.default_zoom_mode(),
                self.settings.default_layout,
                Rotation::ZERO,
                self.settings.default_scroll_direction,
            )
        };
        ViewerConfig {
            zoom,
            layout,
            rotation,
            scroll_direction,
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
        in_library: bool,
    ) -> Result<Tab, String> {
        let normalized = crate::storage::normalize_path(path);
        if let Some(doc) = self.documents.get(&normalized).cloned() {
            doc.borrow_mut().in_library = in_library;
            let (title, page_count) = {
                let doc_ref = doc.borrow();
                (doc_ref.title.clone(), doc_ref.page_count)
            };
            let had_book = self.storage.book_by_path(&normalized).is_some();
            let record = self
                .storage
                .touch_book(&normalized, &title, page_count)
                .map_err(|error| format!("Couldn't update the library database: {error}"))?;
            let config = restore_view.unwrap_or_else(|| self.view_config_for(&record, had_book));
            let viewer = Viewer::new(doc.clone(), config);
            return Ok(Tab {
                doc,
                viewer,
                robot: None,
            });
        }

        let raw = std::fs::read(path)
            .map_err(|error| format!("Couldn't read {}: {error}", path.display()))?;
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
        doc.borrow_mut().in_library = in_library;
        doc.borrow_mut()
            .attach_history(self.history.clone(), Rc::downgrade(&doc));
        self.documents.insert(normalized, doc.clone());
        let viewer = Viewer::new(doc.clone(), config);
        Ok(Tab {
            doc,
            viewer,
            robot: None,
        })
    }

    /// Insert a newly created tab into the active main pane (creating the root
    /// pane when the main workspace is empty).
    fn insert_new_tab(&mut self, tab: Tab) -> TabId {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.insert(id, tab);
        let needs_writer = self.tabs.get(&id).is_none_or(|tab| {
            tab.doc
                .borrow()
                .main_tab
                .is_none_or(|main| !self.tabs.contains_key(&main))
        });
        if needs_writer && let Some(tab) = self.tabs.get(&id) {
            tab.doc.borrow_mut().main_tab = Some(id);
        }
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
        self.ensure_main_tab();
        self.zoom_focus = Some(id);
        self.workspace_dirty = true;
        id
    }

    /// Close a tab anywhere in the main workspace or a pop-out window. When
    /// the document's last tab closes, release its engine generation and
    /// shared in-memory document (textures/marks/text caches included).
    fn close_tab(&mut self, tab_id: TabId) {
        if let Some(tab) = self.ai_tabs.remove(&tab_id) {
            if self
                .ai_image_lightbox
                .as_ref()
                .is_some_and(|lightbox| lightbox.tab_id == tab_id)
            {
                self.ai_image_lightbox = None;
            }
            if self.zoom_focus == Some(tab_id) {
                self.zoom_focus = None;
            }
            if let Some(cancel) = &tab.cancel {
                cancel.cancel();
            }
            if let Some(ctx) = tab.workflow_turn.clone()
                && matches!(
                    ctx,
                    WorkflowTurnCtx::QuizNext { .. }
                        | WorkflowTurnCtx::QuizGrade { .. }
                        | WorkflowTurnCtx::QuizPrefetch { .. }
                )
            {
                self.ai_finish_hidden_turn(ctx, HiddenTurnOutcome::Cancelled);
            }
            if let Some(WorkflowTurnCtx::QuizAuthor {
                attempt_id: Some(attempt_id),
                ..
            }) = tab.workflow_turn.as_ref()
            {
                self.ai_discard_quiz_attempt(&tab.conversation_id, attempt_id);
            }
            self.ai_pending_crops.retain(|crop| crop.tab_id != tab_id);
            if !self
                .ai_tabs
                .values()
                .any(|other| other.conversation_id == tab.conversation_id)
            {
                self.ai_unspawn_pending_marks(&tab.conversation_id);
            }
            self.workspace.remove_tab(tab_id);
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
            return;
        }
        let Some(tab) = self.tabs.remove(&tab_id) else {
            return;
        };
        let robot = tab.robot.is_some();
        if self.zoom_focus == Some(tab_id) {
            self.zoom_focus = None;
        }
        if robot
            && self
                .ai_active_presentation
                .as_ref()
                .is_some_and(|active| active.tab_id == tab_id)
        {
            self.ai_active_presentation = None;
        }
        self.workspace.remove_tab(tab_id);
        let doc = tab.doc.clone();
        drop(tab);
        // If this tab wrote the PDF's saved progress/view, hand that role to
        // another live tab of the same PDF when one remains.
        if !robot && doc.borrow().main_tab == Some(tab_id) {
            let mut remaining: Vec<TabId> = self
                .tabs
                .iter()
                .filter(|(_, other)| Rc::ptr_eq(&other.doc, &doc) && other.robot.is_none())
                .map(|(id, _)| *id)
                .collect();
            remaining.sort_unstable();
            doc.borrow_mut().main_tab = remaining.first().copied();
        }
        if self.main_tab == Some(tab_id) {
            self.main_tab = None;
        }
        // Registry + this local clone are the only remaining references when
        // no other tab/pop-out/viewer still shows this PDF.
        if Rc::strong_count(&doc) <= 2 {
            let generation = doc.borrow().generation;
            let closed_path = doc.borrow().path.clone();
            self.documents.retain(|_, d| !Rc::ptr_eq(d, &doc));
            self.engine.close_generation(generation);
            self.ai_unspawn_doc_groups(&closed_path);
        }
        self.workspace_dirty = true;
        self.open_menu = None;
        self.page_input = None;
        if self.workspace.is_empty() {
            self.show_library = true;
            self.home_page = HomePage::Library;
            self.drawer_open = false;
        }
        let live_popouts: HashSet<PopoutId> = self.workspace.popouts.iter().map(|p| p.id).collect();
        self.popout_ui.retain(|id, _| live_popouts.contains(id));
        self.ensure_main_tab();
    }

    /// The workspace's single crowned main tab: never closable, and closing a
    /// pop-out that holds it docks it back. At most one across all windows.
    fn is_main_tab_id(&self, tab_id: TabId) -> bool {
        self.main_tab == Some(tab_id)
            && self
                .tabs
                .get(&tab_id)
                .is_some_and(|tab| tab.robot.is_none())
    }

    fn is_robot_tab(&self, tab_id: TabId) -> bool {
        self.tabs
            .get(&tab_id)
            .is_some_and(|tab| tab.robot.is_some())
    }

    /// The tab that owns the saved reading position/view for its PDF.
    fn is_doc_main_tab_id(&self, tab_id: TabId) -> bool {
        self.tabs
            .get(&tab_id)
            .is_some_and(|tab| tab.robot.is_none() && tab.doc.borrow().main_tab == Some(tab_id))
    }

    fn ensure_main_tab(&mut self) {
        if self
            .main_tab
            .is_some_and(|id| self.tabs.get(&id).is_some_and(|tab| tab.robot.is_none()))
        {
            return;
        }
        let eligible = |id: &TabId| self.tabs.get(id).is_some_and(|tab| tab.robot.is_none());
        self.main_tab = self
            .workspace
            .active_tab()
            .filter(eligible)
            .or_else(|| self.workspace.all_tabs().into_iter().find(eligible))
            .or_else(|| {
                self.workspace
                    .popouts
                    .iter()
                    .flat_map(|popout| popout.tabs.iter().copied())
                    .find(eligible)
            })
            .or_else(|| {
                let mut ids: Vec<TabId> = self
                    .tabs
                    .iter()
                    .filter(|(_, tab)| tab.robot.is_none())
                    .map(|(id, _)| *id)
                    .collect();
                ids.sort_unstable();
                ids.first().copied()
            });
    }

    /// Make the given PDF document's progress-writing tab the single crowned
    /// main tab.
    fn crown_document_tab(&mut self, normalized_path: &str) {
        let mut crown = None;
        let mut fallback = None;
        for (id, tab) in &self.tabs {
            if tab.robot.is_some() {
                continue;
            }
            let doc = tab.doc.borrow();
            if doc.path == normalized_path {
                if doc.main_tab == Some(*id) {
                    crown = Some(*id);
                }
                fallback = Some(fallback.map_or(*id, |current: TabId| current.min(*id)));
            }
        }
        let chosen = crown.or_else(|| {
            let id = fallback?;
            if let Some(tab) = self.tabs.get(&id) {
                tab.doc.borrow_mut().main_tab = Some(id);
            }
            Some(id)
        });
        if let Some(id) = chosen {
            self.main_tab = Some(id);
        } else {
            self.ensure_main_tab();
        }
    }

    fn close_popout(&mut self, popout_id: PopoutId) {
        if self.ai_image_lightbox_in_popout(popout_id) {
            self.ai_image_lightbox = None;
        }
        let Some(popout) = self.workspace.popout(popout_id).cloned() else {
            return;
        };
        let main_tabs: Vec<TabId> = popout
            .tabs
            .iter()
            .copied()
            .filter(|tab| self.is_main_tab_id(*tab))
            .collect();
        for tab in popout.tabs {
            if !self.is_main_tab_id(tab) {
                self.close_tab(tab);
            }
        }
        // A main tab is never closed: closing its pop-out docks it back.
        for tab in main_tabs {
            self.dock_popout_tab(tab, None);
        }
        self.workspace.remove_popout(popout_id);
        self.popout_ui.remove(&popout_id);
        self.workspace_dirty = true;
    }

    /// Dock every tab of a pop-out back into the main workspace.
    fn dock_popout(&mut self, popout_id: PopoutId) {
        if self.ai_image_lightbox_in_popout(popout_id) {
            self.ai_image_lightbox = None;
        }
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
        let live_popouts: HashSet<PopoutId> = self.workspace.popouts.iter().map(|p| p.id).collect();
        self.popout_ui.retain(|id, _| live_popouts.contains(id));
        self.show_library = false;
        self.workspace_dirty = true;
        self.open_menu = None;
        self.page_input = None;
    }

    /// Pop a tab out into its own OS window at `(x, y)` with the given size.
    fn popout_tab(&mut self, tab: TabId, x: f32, y: f32, width: f32, height: f32) {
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
        let width = outer
            .map(|r| r.width())
            .unwrap_or(1100.0)
            .clamp(640.0, 1100.0);
        let height = outer
            .map(|r| r.height())
            .unwrap_or(760.0)
            .clamp(480.0, 820.0);
        self.popout_tab(
            tab,
            base.x + 48.0 + step,
            base.y + 48.0 + step,
            width,
            height,
        );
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
                let marks: Vec<Annotation> = doc_rc.borrow().persisted_annotations_on_page(page);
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
        // Book reading progress/library progress and remembered view come from
        // each document's owning tab; side tabs keep their own state in
        // workspace.json but never overwrite book records.
        let tab_ids = self.all_tab_ids_in_order();
        let mut changed = false;
        for id in tab_ids {
            let is_main = self.is_doc_main_tab_id(id);
            let Some(tab) = self.tabs.get_mut(&id) else {
                continue;
            };
            if tab.robot.is_some() {
                let _ = tab.viewer.take_progress_dirty();
                let _ = tab.viewer.take_view_dirty();
                continue;
            }
            let book_id = tab.doc.borrow().book_id;
            let progress_dirty = tab.viewer.take_progress_dirty();
            let view_dirty = tab.viewer.take_view_dirty();
            if progress_dirty || view_dirty {
                changed = true;
            }
            if is_main {
                if progress_dirty {
                    let _ = self
                        .storage
                        .save_progress(book_id, tab.viewer.workspace_page);
                }
                if view_dirty {
                    let _ = self.storage.save_view(
                        book_id,
                        tab.viewer.zoom,
                        tab.viewer.layout,
                        tab.viewer.rotation,
                        tab.viewer.scroll_direction,
                    );
                }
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
    /// At most `MAX_PAGE_UPLOADS_PER_FRAME` page textures are uploaded in one
    /// frame so a burst of finished renders can't stall the UI thread.
    fn drain_engine_results(&mut self, ctx: &egui::Context, budget: usize) {
        const MAX_PAGE_UPLOADS_PER_FRAME: usize = 4;
        for result in self.engine.drain_limited(MAX_PAGE_UPLOADS_PER_FRAME) {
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
                        doc.borrow_mut().on_page_rendered(ctx, key, result, budget);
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
        if self.engine.has_ready_results() {
            ctx.request_repaint();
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

    fn load_book_layouts(&mut self) {
        self.book_layouts.clear();
        for (path, json) in self.storage.book_layouts() {
            if let Ok(layout) = serde_json::from_str::<SavedBookLayout>(&json)
                && !layout.tabs.is_empty()
            {
                self.book_layouts.insert(path, layout);
            }
        }
    }

    /// Snapshot one open PDF's tabs plus the splits/pop-outs those tabs live
    /// in (pruning other PDFs' tabs), ready to restore later.
    fn snapshot_book_layout(&self, path: &str) -> Option<SavedBookLayout> {
        let mut valid: HashSet<TabId> = HashSet::new();
        let mut tabs: Vec<SavedTab> = Vec::new();
        let mut main_tab = None;
        for (id, tab) in &self.tabs {
            if tab.robot.is_some() {
                continue;
            }
            let doc = tab.doc.borrow();
            if doc.path != path {
                continue;
            }
            valid.insert(*id);
            if doc.main_tab == Some(*id) {
                main_tab = Some(*id);
            }
            tabs.push(SavedTab {
                id: *id,
                path: doc.path.clone(),
                page: tab.viewer.workspace_page,
                zoom: tab.viewer.zoom,
                layout: tab.viewer.layout,
                rotation: tab.viewer.rotation,
                scroll_direction: tab.viewer.scroll_direction,
            });
        }
        if tabs.is_empty() {
            return None;
        }
        tabs.sort_by_key(|tab| tab.id);
        let main_tab = main_tab.or_else(|| tabs.first().map(|tab| tab.id));
        let mut workspace = self.workspace.clone();
        workspace.retain_tabs(&valid);
        Some(SavedBookLayout {
            tabs,
            workspace,
            main_tab,
        })
    }

    /// Update and persist the remembered layout of every open Library PDF.
    /// Quick-opened external files stay untracked until added to the Library.
    fn snapshot_open_books(&mut self) {
        if !self.settings.remember_tabs {
            return;
        }
        let mut paths: Vec<String> = self
            .tabs
            .values()
            .filter(|tab| tab.doc.borrow().in_library)
            .map(|tab| tab.doc.borrow().path.clone())
            .collect();
        paths.sort();
        paths.dedup();
        for path in paths {
            let Some(layout) = self.snapshot_book_layout(&path) else {
                continue;
            };
            if let Ok(json) = serde_json::to_string(&layout) {
                let _ = self.storage.save_book_layout(&path, &json);
            }
            self.book_layouts.insert(path, layout);
        }
    }

    fn restore_workspace(&mut self) {
        let Ok(raw) = std::fs::read_to_string(Self::workspace_file_path()) else {
            return;
        };
        let Ok(saved) = serde_json::from_str::<SavedWorkspace>(&raw) else {
            return;
        };
        if saved.version != WORKSPACE_VERSION {
            return;
        }
        let saved_main_tab = saved.main_tab;
        let mut restored: HashMap<TabId, Tab> = HashMap::new();
        let mut membership: HashMap<String, bool> = HashMap::new();
        let mut failed = 0usize;
        for st in saved.tabs {
            if restored.contains_key(&st.id) {
                continue;
            }
            let config = ViewerConfig {
                zoom: st.zoom,
                layout: st.layout,
                rotation: st.rotation,
                scroll_direction: st.scroll_direction,
                initial_page: st.page,
            };
            let in_library = *membership
                .entry(st.path.clone())
                .or_insert_with(|| library::book_in_library(Path::new(&st.path)));
            match self.create_tab_for_path(Path::new(&st.path), Some(config), in_library) {
                Ok(tab) => {
                    restored.insert(st.id, tab);
                }
                Err(_) => failed += 1,
            }
        }
        let mut restored_ai: HashMap<TabId, AiTab> = HashMap::new();
        for saved_ai in saved.ai_tabs {
            if restored.contains_key(&saved_ai.id) || restored_ai.contains_key(&saved_ai.id) {
                continue;
            }
            let Some(record) = self.storage.ai_conversation(&saved_ai.conversation_id) else {
                failed += 1;
                continue;
            };
            if let Some(existing) = restored_ai
                .values()
                .find(|tab| tab.conversation_id == record.id)
            {
                let mut tab = existing.duplicate();
                tab.focus_composer_frames = 0;
                tab.zoom = ai_zoom_clamp(saved_ai.zoom);
                restored_ai.insert(saved_ai.id, tab);
                continue;
            }
            let history = self.storage.load_ai_conversation_state(&record.id);
            self.ai_load_workflow_states(&record.id);
            self.ai_load_mark_proposals(&record.id);
            let mut tab = AiTab::from_record(&record, history);
            tab.zoom = ai_zoom_clamp(saved_ai.zoom);
            restored_ai.insert(saved_ai.id, tab);
        }
        let mut workspace = saved.workspace;
        let valid: HashSet<TabId> = restored
            .keys()
            .copied()
            .chain(restored_ai.keys().copied())
            .collect();
        workspace.retain_tabs(&valid);
        let mut referenced = HashSet::new();
        for pane in workspace.panes.values() {
            referenced.extend(pane.tabs.iter().copied());
        }
        for popout in &workspace.popouts {
            referenced.extend(popout.tabs.iter().copied());
        }
        restored.retain(|id, _| referenced.contains(id));
        restored_ai.retain(|id, _| referenced.contains(id));
        // The main tab of each PDF is its first-created (lowest id) tab.
        let mut restored_ids: Vec<TabId> = restored.keys().copied().collect();
        restored_ids.sort_unstable();
        for id in restored_ids {
            if let Some(tab) = restored.get(&id) {
                let mut doc = tab.doc.borrow_mut();
                if doc.main_tab.is_none() {
                    doc.main_tab = Some(id);
                }
            }
        }
        let max_restored = restored
            .keys()
            .chain(restored_ai.keys())
            .copied()
            .max()
            .unwrap_or(0);
        self.next_tab_id = saved.next_tab_id.max(max_restored + 1).max(1);
        self.next_pane_id = saved
            .next_pane_id
            .max(workspace.panes.keys().copied().max().unwrap_or(0) + 1)
            .max(1);
        self.next_popout_id = saved
            .next_popout_id
            .max(workspace.popouts.iter().map(|p| p.id).max().unwrap_or(0) + 1)
            .max(1);
        let pane = self.next_pane_id;
        if workspace.ensure_main_tab(pane) {
            self.next_pane_id += 1;
        }
        self.tabs = restored;
        self.ai_tabs = restored_ai;
        self.workspace = workspace;
        self.main_tab = saved_main_tab
            .filter(|id| self.tabs.contains_key(id))
            .or_else(|| {
                self.workspace
                    .active_tab()
                    .filter(|id| self.tabs.contains_key(id))
            })
            .or_else(|| {
                let mut ids: Vec<TabId> = self.tabs.keys().copied().collect();
                ids.sort_unstable();
                ids.first().copied()
            });
        self.zoom_focus = None;
        self.show_library = saved.show_library || self.workspace.is_empty();
        self.workspace_dirty = false;
        if failed > 0 && self.toast.is_none() {
            let noun = if failed == 1 { "tab" } else { "tabs" };
            self.set_toast(format!("Couldn't reopen {failed} saved {noun}."));
        }
    }

    fn save_workspace(&mut self) {
        if !self.settings.remember_tabs {
            // Disabled: remember nothing and discard remembered layouts.
            let empty = SavedWorkspace {
                version: WORKSPACE_VERSION,
                workspace: Workspace::new(),
                tabs: Vec::new(),
                main_tab: None,
                ai_tabs: Vec::new(),
                next_tab_id: 1,
                next_pane_id: 1,
                next_popout_id: 1,
                show_library: true,
            };
            self.write_workspace_file(&empty);
            return;
        }
        self.snapshot_open_books();
        let mut tabs: Vec<SavedTab> = self
            .tabs
            .iter()
            .filter(|(_, tab)| tab.robot.is_none())
            .map(|(id, tab)| {
                let doc = tab.doc.borrow();
                SavedTab {
                    id: *id,
                    path: doc.path.clone(),
                    page: tab.viewer.workspace_page,
                    zoom: tab.viewer.zoom,
                    layout: tab.viewer.layout,
                    rotation: tab.viewer.rotation,
                    scroll_direction: tab.viewer.scroll_direction,
                }
            })
            .collect();
        tabs.sort_by_key(|tab| tab.id);
        let mut workspace = self.workspace.clone();
        let saved_ids: HashSet<TabId> = tabs
            .iter()
            .map(|tab| tab.id)
            .chain(self.ai_tabs.keys().copied())
            .collect();
        workspace.retain_tabs(&saved_ids);
        let saved = SavedWorkspace {
            version: WORKSPACE_VERSION,
            workspace,
            tabs,
            main_tab: self
                .main_tab
                .filter(|id| self.tabs.get(id).is_some_and(|tab| tab.robot.is_none())),
            ai_tabs: self
                .ai_tabs
                .iter()
                .map(|(id, tab)| SavedAiTab {
                    id: *id,
                    conversation_id: tab.conversation_id.clone(),
                    zoom: tab.zoom,
                })
                .collect(),
            next_tab_id: self.next_tab_id,
            next_pane_id: self.next_pane_id,
            next_popout_id: self.next_popout_id,
            show_library: self.show_library,
        };
        self.write_workspace_file(&saved);
    }

    fn write_workspace_file(&self, saved: &SavedWorkspace) {
        let Ok(json) = serde_json::to_string(saved) else {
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
        let reading = (((!self.show_library && !self.workspace.is_empty())
            || !self.workspace.popouts.is_empty())
            && self.tab_picker.is_none())
            || self.library_dialog.is_some();
        if reading != self.covers_paused {
            self.covers_paused = reading;
            self.covers.set_paused(reading);
            if !reading {
                self.refresh_library();
            }
        }
        if !reading {
            let mut requests: Vec<(String, String)> = Vec::new();
            collect_cover_requests(
                &self.library.entries,
                &self.library.folder_previews,
                &self.library.all_books,
                &self.covers_requested,
                &mut requests,
            );
            if let Some(picker) = &self.tab_picker {
                collect_cover_requests(
                    &picker.browser.entries,
                    &picker.browser.folder_previews,
                    &picker.browser.all_books,
                    &self.covers_requested,
                    &mut requests,
                );
            }
            for (key, path) in requests {
                if self.covers_requested.insert(key.clone()) {
                    self.covers.request(&key, &path);
                }
            }
        }
    }

    fn sync_window_title(&mut self, ctx: &egui::Context) {
        let desired = if !self.show_library && !self.workspace.is_empty() {
            self.workspace
                .active_tab()
                .and_then(|id| {
                    if let Some(tab) = self.ai_tabs.get(&id) {
                        Some(format!("{} — jpdf", tab.title))
                    } else {
                        self.tabs
                            .get(&id)
                            .map(|tab| format!("{} — jpdf", tab.doc.borrow().title))
                    }
                })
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
        while let Ok(event) = self.ai_bg_rx.try_recv() {
            self.ai_handle_ui_event(ctx, event);
        }
        while let Ok(event) = self.ai_rx.try_recv() {
            self.ai_handle_agent_event(ctx, event);
        }
        self.ai_poll_pending_crops();
        self.ai_poll_pending_attachments();
        self.ai_poll_mark_jobs();
        self.ai_poll_workflow_jobs();
        self.ai_flush_deferred_sends(ctx);
        self.ai_quiz_tick(ctx);
        self.ai_image_textures.poll(ctx);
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
            let image = egui::ColorImage::from_rgba_premultiplied(
                [cover.width as usize, cover.height as usize],
                &cover.rgba,
            );
            let handle = ctx.load_texture(
                format!("jpdf-cover-{}", cover.key),
                image,
                TextureOptions::LINEAR,
            );
            let aspect = cover.width as f32 / cover.height.max(1) as f32;
            self.cover_textures.insert(cover.key, (handle, aspect));
        }

        let delay = if self.tab_picker.is_some()
            || (self.library.view == LibraryView::AllBooks && self.show_library)
        {
            Duration::from_millis(1400)
        } else {
            Duration::from_millis(800)
        };
        let library_visible = (self.show_library
            && self.home_page == HomePage::Library
            && self.library_dialog.is_none())
            || (self.tab_picker.is_some() && self.library_dialog.is_none());
        if library_visible {
            if self.library_scan_at.is_none_or(|at| now >= at) {
                self.library_scan_at = Some(now + delay);
                if self.poll_library_external() {
                    ctx.request_repaint();
                }
            }
            ctx.request_repaint_after(delay);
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
        if !dropped.is_empty() {
            let active_ai = self
                .workspace
                .active_tab()
                .filter(|id| self.ai_tabs.contains_key(id));
            if let Some(tab_id) = active_ai {
                self.ai_attach_files_to_tab(tab_id, &dropped);
            } else if let Some(path) = dropped.into_iter().next() {
                self.open_path(ctx, &path);
            }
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
                    match update::download_update(
                        &asset,
                        &exe,
                        move |progress: DownloadProgress| {
                            let _ = progress_tx.send(UpdateEvent::DownloadProgress {
                                done: progress.done,
                                total: progress.total,
                                speed: progress.speed,
                            });
                            progress_wake.request_repaint();
                        },
                    ) {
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
            if self
                .update_dialog
                .as_ref()
                .is_some_and(UpdateDialog::closable)
                && ctx.input(|i| i.key_pressed(Key::Escape))
            {
                self.close_update_dialog();
            }
            return;
        }
        if self.ai_modal_open() {
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                if self.ai_notice_modal {
                    self.ai_dismiss_notice();
                } else if self.ai_rename_dialog.is_some() {
                    self.ai_rename_dialog = None;
                } else if self.ai_delete_dialog.is_some() {
                    self.ai_delete_dialog = None;
                } else if self.ai_disconnect_dialog.is_some() {
                    self.ai_disconnect_dialog = None;
                }
            }
            return;
        }
        if self.ai_image_lightbox_in_main() {
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.ai_image_lightbox = None;
            }
            return;
        }
        if self.library_dialog.is_some() || self.tab_picker.is_some() {
            return;
        }
        let wants_keyboard = ctx.egui_wants_keyboard_input();
        if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::O)))
        {
            self.open_dialog(ctx);
            return;
        }
        if !wants_keyboard && ctx.input(|i| i.key_pressed(Key::F11)) {
            self.handle_cmd(ctx, AppCmd::ToggleFullscreen);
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
        let focused_ai = self.focused_ai_chrome_tab_id();
        if let Some(action) = consume_zoom_shortcuts(ctx) {
            if let Some(ai_id) = focused_ai {
                self.apply_ai_zoom_action(ai_id, action);
            } else {
                self.apply_zoom_action(action);
            }
        }
        let Some(active_tab) = self.workspace.active_tab() else {
            return;
        };
        if !wants_keyboard && ctx.input(|i| i.key_pressed(Key::A)) {
            if let Some(tab) = self.ai_tabs.get_mut(&active_tab) {
                tab.focus_composer_frames = 2;
                tab.scroll_to_bottom = true;
                return;
            }
            if let Some(doc) = tab_doc(&self.tabs, active_tab) {
                let (path, title) = {
                    let doc = doc.borrow();
                    (doc.path.clone(), doc.title.clone())
                };
                self.ai_open_for_book(ctx, &path, &title, true);
                return;
            }
        }
        if let Some(ai_id) = focused_ai {
            if let Some(cmd) = Self::consume_ai_scroll_shortcuts(ctx)
                && let Some(tab) = self.ai_tabs.get_mut(&ai_id)
            {
                tab.scroll_command = Some(cmd);
            }
            return;
        }
        let tab_id = if self.tabs.contains_key(&active_tab) {
            active_tab
        } else if let Some(id) = main_chrome_tab(
            &self.workspace,
            &self.tabs,
            &self.ai_tabs,
            active_tab,
            self.zoom_focus,
        ) {
            id
        } else {
            return;
        };
        let shortcuts = if let Some(tab) = self.tabs.get_mut(&tab_id) {
            viewer_shortcuts(ctx, &mut tab.viewer)
        } else {
            ViewerShortcutResult::default()
        };
        if shortcuts.undo {
            self.undo_history_action();
        }
        if shortcuts.redo {
            self.redo_history_action();
        }
        if !shortcuts.actions.is_empty() {
            let focus = self.main_pdf_command_focus();
            let nav_doc = tab_doc(&self.tabs, tab_id);
            let visible = self.workspace.visible_tabs();
            let history = self.history.clone();
            for action in shortcuts.actions {
                apply_viewer_action_to_tabs_scoped(
                    &mut self.tabs,
                    focus,
                    action,
                    nav_doc.as_ref(),
                    Some(&visible),
                    Some(&history),
                );
            }
        }
    }

    /// PDF-command focus for the main window, mapping a focused AI tab to the
    /// PDF tab displayed by the chrome.
    fn main_pdf_command_focus(&self) -> Option<TabId> {
        let active = self.workspace.active_tab()?;
        let chrome = main_chrome_tab(
            &self.workspace,
            &self.tabs,
            &self.ai_tabs,
            active,
            self.zoom_focus,
        )?;
        main_pdf_focus(&self.workspace, &self.tabs, self.zoom_focus, chrome)
    }

    fn apply_zoom_action(&mut self, action: ZoomAction) {
        let focus = self.main_pdf_command_focus();
        let visible = self.workspace.visible_tabs();
        let history = self.history.clone();
        apply_zoom_action_to_tabs_recorded(&mut self.tabs, focus, action, &visible, &history);
    }

    fn apply_zoom_factor(&mut self, factor: f32) {
        let focus = self.main_pdf_command_focus();
        let visible = self.workspace.visible_tabs();
        let history = self.history.clone();
        apply_zoom_factor_to_tabs_scoped(
            &mut self.tabs,
            focus,
            Some(&visible),
            factor,
            Some(&history),
        );
    }

    fn undo_history_action(&mut self) {
        let history = self.history.clone();
        let changed = undo_history(
            &history,
            &mut self.tabs,
            &mut self.workspace,
            &mut self.zoom_focus,
            None,
        );
        if changed {
            self.workspace_dirty = true;
            self.open_menu = None;
        }
    }

    fn redo_history_action(&mut self) {
        let history = self.history.clone();
        let changed = redo_history(
            &history,
            &mut self.tabs,
            &mut self.workspace,
            &mut self.zoom_focus,
            None,
        );
        if changed {
            self.workspace_dirty = true;
            self.open_menu = None;
        }
    }

    fn handle_cmd(&mut self, ctx: &egui::Context, cmd: AppCmd) {
        match cmd {
            AppCmd::OpenDialog => self.open_dialog(ctx),
            AppCmd::OpenTabPicker => self.open_tab_picker(),
            AppCmd::OpenBook(path) => self.open_book_from_library(ctx, &path),
            AppCmd::Home => {
                // Keep tabs and pop-outs alive; just show the library shell.
                self.show_library = true;
                self.home_page = HomePage::Library;
                self.zoom_focus = None;
                self.drawer_open = false;
                self.open_menu = None;
                self.page_input = None;
                self.workspace_dirty = true;
                self.refresh_library();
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

    /// Top bar for a focused AI tab: conversation title, app-wide undo/redo,
    /// AI transcript zoom (no Fit width/height, no page navigator or Marks) and
    /// the full-screen button. Same 48 px geometry as the PDF top bar.
    fn ai_topbar_ui(ui: &mut Ui, pal: &Palette, params: AiTopbarParams<'_>) -> AiTopbarResult {
        let AiTopbarParams {
            title,
            book_title,
            zoom,
            open_menu,
            fullscreen,
            logo_dark,
            logo_light,
            can_undo,
            can_redo,
            id_salt,
        } = params;
        let mut result = AiTopbarResult::default();
        let logo_texture = if pal.dark { logo_dark } else { logo_light };
        let bar = ui.max_rect();
        let cy = bar.center().y;
        let left_x = bar.min.x + 10.0;
        let base = Id::unique(("jpdf-ai-topbar", id_salt));
        let empty_resp = ui.interact(bar, base.with("empty"), Sense::click());

        // ---- Wordmark: returns to the library ----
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
        if wm.on_hover_text("Back to library").clicked() {
            result.cmd = Some(AppCmd::Home);
        }
        let divider_x = wm_rect.max.x + 6.0;
        let title_x = divider_x + 10.0;

        // ---- Right cluster: undo/redo + zoom + full screen ----
        let zoom_w = 108.0_f32;
        let history_w = 30.0 + 2.0 + 30.0;
        let history_gap = 13.0;
        let fullscreen_w = 30.0;
        let fullscreen_gap = 4.0;
        let right_total = history_w + history_gap + zoom_w + fullscreen_gap + fullscreen_w;
        let right_start = bar.max.x - 10.0 - right_total;

        let title_max = (right_start - 16.0 - title_x).clamp(0.0, 420.0);
        {
            let painter = ui.painter().with_clip_rect(ui.clip_rect());
            painter.line_segment(
                [pos2(divider_x, cy - 10.0), pos2(divider_x, cy + 10.0)],
                Stroke::new(1.0, pal.hairline),
            );
            if title_max >= 48.0 {
                paint_truncated(
                    &painter,
                    pos2(title_x, cy - 9.0),
                    title_max,
                    title,
                    fonts::ui_medium(14.0),
                    pal.ink,
                );
            }
        }
        if title_max >= 48.0 {
            let title_rect = Rect::from_min_size(pos2(title_x, cy - 14.0), vec2(title_max, 28.0));
            let title_resp = ui.interact(title_rect, base.with("title"), Sense::hover());
            let _ = title_resp.on_hover_text(format!("{title}\n{book_title}"));
        }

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
                can_undo,
            )
            .clicked()
            {
                result.undo = true;
            }
            child.add_space(2.0);
            if icon_button(
                &mut child,
                pal,
                Icon::Redo,
                "Redo (Ctrl+Y)",
                false,
                can_redo,
            )
            .clicked()
            {
                result.redo = true;
            }
        }
        let zoom_rect = Rect::from_min_size(
            pos2(right_start + history_w + history_gap, cy - 15.0),
            vec2(zoom_w, 30.0),
        );
        let (zoom_hit, pct_resp) = zoom_cluster(ui, pal, zoom_rect, base.with("zoom"), zoom);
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
        let fullscreen_rect = Rect::from_min_size(
            pos2(zoom_rect.max.x + fullscreen_gap, cy - 15.0),
            vec2(fullscreen_w, 30.0),
        );
        {
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(fullscreen_rect)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            let (fs_icon, fs_tip) = if *fullscreen {
                (Icon::ExitFullscreen, "Exit full screen (F11)")
            } else {
                (Icon::Fullscreen, "Full screen (F11)")
            };
            if icon_button(&mut child, pal, fs_icon, fs_tip, false, true).clicked() {
                result.cmd = Some(AppCmd::ToggleFullscreen);
            }
        }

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
                    let at_100 = ai_zoom_percent(zoom) == 100;
                    if menu_item(
                        ui,
                        pal,
                        Some(Icon::Square),
                        "Actual size (100%)",
                        None,
                        Some(at_100),
                    )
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
                });
            if picked {
                open = false;
            }
            *open_menu = if open { Some(MenuId::Zoom) } else { None };
        }

        result.unfocus = empty_resp.clicked();
        result
    }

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
            can_undo,
            can_redo,
            id_salt,
        } = params;
        let mut result = TopbarResult::default();
        let logo_texture = if pal.dark { logo_dark } else { logo_light };

        let bar = ui.max_rect();
        let cy = bar.center().y;
        let left_x = bar.min.x + 10.0;
        let base = Id::unique(("jpdf-topbar", id_salt));
        let empty_resp = ui.interact(bar, base.with("empty"), Sense::click());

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

        // ---- Right cluster metrics (undo/redo + zoom + full screen + Marks) ----
        let zoom_w = 108.0_f32;
        let history_w = 30.0 + 2.0 + 30.0;
        let history_gap = 13.0;
        let fullscreen_w = 30.0;
        let fullscreen_gap = 4.0;
        let (marks_count, title, path) = {
            let doc = viewer.doc.borrow();
            (doc.annotations.len(), doc.title.clone(), doc.path.clone())
        };
        let show_marks = marks_count > 0 && !popout;
        let marks_w = if show_marks {
            toolbar_button_width(ui, "Marks", Some(Icon::Bookmark), Some(marks_count))
        } else {
            0.0
        };
        let marks_gap = if show_marks { 17.0 } else { 0.0 };
        let right_total =
            history_w + history_gap + zoom_w + fullscreen_gap + fullscreen_w + marks_gap + marks_w;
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
        let center_body_w = if page_input.is_some() {
            field_w + 4.0 + of_w
        } else {
            label_w
        };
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
                result.action = Some(ViewerAction::PreviousPage);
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
                    state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::select_all_str(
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
                result.action = Some(ViewerAction::GoToPage(page));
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
                result.action = Some(ViewerAction::NextPage);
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
                can_undo,
            )
            .clicked()
            {
                result.undo = true;
            }
            child.add_space(2.0);
            if icon_button(
                &mut child,
                pal,
                Icon::Redo,
                "Redo (Ctrl+Y)",
                false,
                can_redo,
            )
            .clicked()
            {
                result.redo = true;
            }
        }
        let zoom_rect = Rect::from_min_size(
            pos2(right_start + history_w + history_gap, cy - 15.0),
            vec2(zoom_w, 30.0),
        );
        let (zoom_hit, pct_resp) =
            zoom_cluster(ui, pal, zoom_rect, base.with("zoom"), viewer.last_scale);
        match zoom_hit {
            Some(ZoomHit::Out) => result.action = Some(ViewerAction::Zoom(ZoomAction::ZoomOut)),
            Some(ZoomHit::In) => result.action = Some(ViewerAction::Zoom(ZoomAction::ZoomIn)),
            Some(ZoomHit::Menu) => {
                *open_menu = if *open_menu == Some(MenuId::Zoom) {
                    None
                } else {
                    Some(MenuId::Zoom)
                };
            }
            None => {}
        }
        let fullscreen_rect = Rect::from_min_size(
            pos2(zoom_rect.max.x + fullscreen_gap, cy - 15.0),
            vec2(fullscreen_w, 30.0),
        );
        {
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(fullscreen_rect)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            let (fs_icon, fs_tip) = if *fullscreen {
                (Icon::ExitFullscreen, "Exit full screen (F11)")
            } else {
                (Icon::Fullscreen, "Full screen (F11)")
            };
            if icon_button(&mut child, pal, fs_icon, fs_tip, false, true).clicked() {
                result.cmd = Some(AppCmd::ToggleFullscreen);
            }
        }
        if show_marks {
            {
                let painter = ui.painter().with_clip_rect(ui.clip_rect());
                let div2 = fullscreen_rect.max.x + 8.5;
                painter.line_segment(
                    [pos2(div2, cy - 10.0), pos2(div2, cy + 10.0)],
                    Stroke::new(1.0, pal.hairline),
                );
            }
            let marks_rect = Rect::from_min_size(
                pos2(fullscreen_rect.max.x + 17.0, cy - 15.0),
                vec2(marks_w, 30.0),
            );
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

        // ---- Zoom menu ----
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
                        result.action = Some(ViewerAction::Zoom(ZoomAction::FitWidth));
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
                        result.action = Some(ViewerAction::Zoom(ZoomAction::FitHeight));
                        picked = true;
                    }
                    if menu_item(ui, pal, Some(Icon::Square), "Actual size (100%)", None, Some(at_100))
                        .clicked()
                    {
                        result.action = Some(ViewerAction::Zoom(ZoomAction::ActualSize));
                        picked = true;
                    }
                    menu_divider(ui, pal);
                    if menu_item(ui, pal, Some(Icon::Plus), "Zoom in", None, None).clicked() {
                        result.action = Some(ViewerAction::Zoom(ZoomAction::ZoomIn));
                        picked = true;
                    }
                    if menu_item(ui, pal, Some(Icon::Minus), "Zoom out", None, None).clicked() {
                        result.action = Some(ViewerAction::Zoom(ZoomAction::ZoomOut));
                        picked = true;
                    }
                });
            if picked {
                open = false;
            }
            *open_menu = if open { Some(MenuId::Zoom) } else { None };
        }

        result.unfocus = empty_resp.clicked();
        result
    }

    fn rail_ui(
        ui: &mut Ui,
        pal: &Palette,
        viewer: &mut Viewer,
        multiple: bool,
        bookmark_drag: &mut bool,
        ai_available: bool,
    ) -> RailResult {
        let mut result = RailResult::default();
        let rail = ui.max_rect();
        let cx = rail.center().x;
        let base = Id::unique("jpdf-rail");
        let empty_resp = ui.interact(rail, base.with("empty"), Sense::click());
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
                result.action = Some(ViewerAction::Tool(tool));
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
        if ai_available {
            // AI chat entry, then Ask AI region tool.
            {
                let rect = Rect::from_min_size(pos2(cx - 18.0, y), Vec2::splat(36.0));
                if rail_button(
                    ui,
                    pal,
                    rect,
                    base.with("ai-chat"),
                    Icon::Chat,
                    "AI chat (A)",
                    false,
                )
                .clicked()
                {
                    result.open_ai = true;
                }
                y += 40.0;
            }
            {
                let rect = Rect::from_min_size(pos2(cx - 18.0, y), Vec2::splat(36.0));
                if rail_button(
                    ui,
                    pal,
                    rect,
                    base.with(("tool", Tool::Ask.label())),
                    Tool::Ask.icon(),
                    Tool::Ask.tooltip(),
                    viewer.tool == Tool::Ask,
                )
                .clicked()
                {
                    result.action = Some(ViewerAction::Tool(Tool::Ask));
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
        }
        // Colour dots for the active annotation tool only.
        let palette: Option<(&'static [MarkColor], MarkColor, &'static str)> = match viewer.tool {
            Tool::Note => Some((MarkColor::note_palette(), viewer.note_color, "note")),
            Tool::Marker => Some((MarkColor::pen_palette(), viewer.pen_color, "marker")),
            Tool::Select | Tool::Ask => None,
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
                        Tool::Note => result.action = Some(ViewerAction::NoteColor(*color)),
                        Tool::Marker => result.action = Some(ViewerAction::PenColor(*color)),
                        Tool::Select | Tool::Ask => {}
                    }
                }
                y += 28.0;
            }
        }
        result.unfocus = empty_resp.clicked();
        result
    }

    fn drawer_ui(
        ui: &mut Ui,
        pal: &Palette,
        viewer: &mut Viewer,
        settings: &mut Settings,
        storage: &Storage,
        drawer_open: &mut bool,
    ) -> Option<String> {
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
            painter.hline(
                head.x_range(),
                head.max.y - 0.5,
                Stroke::new(1.0, pal.hairline),
            );
        }
        let close_rect = Rect::from_min_size(
            pos2(head.max.x - 10.0 - 30.0, head.min.y + 9.0),
            vec2(30.0, 30.0),
        );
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
        let (toggle_row, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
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
                    let (header, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
                    {
                        let painter = ui.painter().with_clip_rect(ui.clip_rect());
                        let font = fonts::ui_medium(11.5);
                        let tw = text_width(ui, title, font.clone());
                        let x = header.min.x + 16.0;
                        painter.text(
                            pos2(x, header.center().y),
                            Align2::LEFT_CENTER,
                            title,
                            font,
                            pal.muted,
                        );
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
                        let mut job = LayoutJob::simple(
                            row.snippet.clone(),
                            fonts::ui(12.0),
                            pal.muted,
                            text_w,
                        );
                        job.wrap.max_rows = 2;
                        job.wrap.overflow_character = Some('…');
                        let galley = ui.painter().layout_job(job);
                        let height = 10.0 + 18.0 + 2.0 + galley.size().y + 10.0;
                        let (rect, response) =
                            ui.allocate_exact_size(vec2(row_w, height), Sense::click());
                        let bg = rect.shrink2(vec2(8.0, 0.0));
                        // The delete button is always registered (so hovering it
                        // can't flip `response.hovered()` off and make it vanish),
                        // but it is only painted while the row is hovered/focused.
                        let del_rect = Rect::from_center_size(
                            pos2(bg.max.x - 17.0, rect.min.y + 21.0),
                            Vec2::splat(26.0),
                        );
                        let del = ui.interact(
                            del_rect,
                            ui.scope_id().with(("jpdf-mark-delete", &row.id)),
                            Sense::click(),
                        );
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
                            painter.galley(
                                pos2(bg.min.x + 28.0, rect.min.y + 28.0),
                                galley,
                                pal.muted,
                            );
                        }
                        // Delete is revealed on hover and kept visible on the focused row.
                        if hovered || is_focused {
                            let painter = ui.painter().with_clip_rect(ui.clip_rect());
                            if del_hover {
                                painter.rect_filled(
                                    del_rect,
                                    CornerRadius::same(4),
                                    if is_focused {
                                        pal.surface
                                    } else {
                                        pal.surface_alt
                                    },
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
                return Some(id);
            }
        }
        None
    }

    fn statusbar_ui(
        ui: &mut Ui,
        pal: &Palette,
        viewer: &Viewer,
        scroll_menu_open: &mut bool,
    ) -> StatusbarResult {
        let mut result = StatusbarResult::default();
        let bar = ui.max_rect();
        let cy = bar.center().y;
        let base = Id::unique("jpdf-statusbar");
        let empty_resp = ui.interact(bar, base.with("empty"), Sense::click());

        // Left rotation, layout switch (two-part Scroll + Pages), right rotation.
        let rotate_left_rect =
            Rect::from_min_size(pos2(bar.min.x + 10.0, cy - 15.0), vec2(30.0, 30.0));
        {
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(rotate_left_rect)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            if icon_button(&mut child, pal, Icon::RotateCcw, "Rotate left", false, true).clicked() {
                result.action = Some(ViewerAction::Rotate(-90));
            }
        }

        let switch_w = scroll_layout_switch_width(ui);
        let seg_rect = Rect::from_min_size(
            pos2(rotate_left_rect.max.x + 6.0, cy - 13.0),
            vec2(switch_w, 26.0),
        );
        {
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(seg_rect)
                    .layout(Layout::left_to_right(Align::Min)),
            );
            let picked = scroll_layout_switch(
                &mut child,
                pal,
                viewer.layout,
                viewer.scroll_direction,
                scroll_menu_open,
            );
            if let Some(mode) = picked.layout {
                result.action = Some(ViewerAction::Layout(mode));
            }
            if let Some(direction) = picked.direction {
                result.action = Some(ViewerAction::ScrollDirection(direction));
            }
        }

        let rotate_right_rect =
            Rect::from_min_size(pos2(seg_rect.max.x + 6.0, cy - 15.0), vec2(30.0, 30.0));
        {
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(rotate_right_rect)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            if icon_button(&mut child, pal, Icon::RotateCw, "Rotate right", false, true).clicked() {
                result.action = Some(ViewerAction::Rotate(90));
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
            let ribbon_rect =
                Rect::from_min_size(pos2(ribbon_left, cy - 13.0), vec2(ribbon_w, 26.0));
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(ribbon_rect)
                    .layout(Layout::left_to_right(Align::Min)),
            );
            if let Some(action) = reading_ribbon(&mut child, pal, viewer, ribbon_w) {
                result.action = Some(action);
            }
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
        result.unfocus = empty_resp.clicked();
        result
    }

    // ---------------------------------------------------------------------
    // Home: sidebar + library / settings pages
    // ---------------------------------------------------------------------

    fn sidebar_ui(
        ui: &mut Ui,
        pal: &Palette,
        page: &mut HomePage,
        logo: &TextureHandle,
    ) -> (Option<AppCmd>, bool) {
        let mut cmd = None;
        let mut nav_clicked = false;
        let rect = ui.max_rect();
        let left = rect.min.x + 16.0;
        let width = rect.width() - 32.0;

        // Wordmark: app icon tile + "jpdf" in Source Sans 3 Bold.
        let top = rect.min.y + 20.0;
        {
            let painter = ui.painter().with_clip_rect(ui.clip_rect());
            paint_wordmark(&painter, logo, left, top + 12.0, 24.0, 22.0, pal.ink);
        }

        // Primary action: Quick open.
        let open_rect = Rect::from_min_size(pos2(left, top + 44.0), vec2(width, 34.0));
        if open_pdf_button(ui, pal, open_rect).clicked() {
            cmd = Some(AppCmd::OpenDialog);
        }

        // Navigation.
        let mut y = open_rect.max.y + 22.0;
        for (target, icon, label) in [
            (HomePage::Library, Icon::BookOpen, "Library"),
            (HomePage::Settings, Icon::Gear, "Settings"),
        ] {
            let row = Rect::from_min_size(pos2(left, y), vec2(width, 34.0));
            let response =
                ui.interact(row, ui.scope_id().with(("jpdf-nav", label)), Sense::click());
            let active = *page == target;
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
                    Rect::from_center_size(
                        pos2(row.min.x + 22.0, row.center().y),
                        Vec2::splat(16.0),
                    ),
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
                nav_clicked = true;
                if !active {
                    *page = target;
                }
            }
            y += 36.0;
        }

        (cmd, nav_clicked)
    }

    fn library_ui(&mut self, ui: &mut Ui, pal: &Palette) -> Option<AppCmd> {
        let logo = self.logo(pal.dark).clone();
        let allow_shortcuts = self.library_dialog.is_none() && self.update_dialog.is_none();
        let allow_shortcut_folder_changes = self.settings.allow_shortcut_folder_changes;
        let actions = library_browser_ui(
            ui,
            pal,
            &mut self.library,
            &self.storage,
            &self.cover_textures,
            &logo,
            allow_shortcuts,
            allow_shortcut_folder_changes,
        );
        let LibraryUiActions {
            open_book,
            go_root,
            switch_view,
            enter_folder,
            navigate,
            refresh,
            import_pdf,
            import_folder,
            new_folder,
            show_in_explorer,
            dialog,
            move_entries,
            group_items,
            reorder_folders,
            rename_inline,
            toast,
        } = actions;
        if let Some(message) = toast {
            self.set_toast(message);
        }
        let mut cmd = None;
        if go_root {
            self.library.view = LibraryView::Folders;
            self.library.nav.truncate(1);
            self.library.drag = None;
            clear_library_selection(&mut self.library);
            self.refresh_library();
        }
        if let Some(view) = switch_view
            && self.library.view != view
        {
            self.library.view = view;
            self.library.drag = None;
            clear_library_selection(&mut self.library);
            self.refresh_library();
        }
        if let Some(nav) = navigate {
            self.library.view = LibraryView::Folders;
            self.library.nav = nav;
            self.library.drag_nav_latched = false;
            clear_library_selection(&mut self.library);
            // Keep an in-progress PDF drag alive when hovering a breadcrumb.
            self.refresh_library();
        }
        if let Some(segment) = enter_folder {
            self.library.nav.push(segment);
            self.library.drag = None;
            clear_library_selection(&mut self.library);
            self.refresh_library();
        }
        if refresh {
            self.manual_refresh_library();
        }
        if let Some(path) = show_in_explorer {
            shell::show_in_explorer(&path);
        }
        if let Some(dialog) = dialog {
            self.library_dialog = Some(dialog);
        }
        if let Some(rename) = rename_inline
            && let Err(error) =
                self.rename_library_folder_entry(&rename.path, &rename.name, rename.shortcut)
        {
            self.set_toast(error);
            self.library.inline_edit = Some(InlineFolderEdit {
                path: rename.path,
                name: rename.name,
                shortcut: rename.shortcut,
                focus: true,
            });
        }
        if let Some((srcs, dest)) = move_entries {
            self.move_library_entries(&srcs, &dest);
        }
        if let Some((dir, names)) = reorder_folders {
            self.apply_folder_order(&dir, &names);
        }
        if let Some(items) = group_items {
            let parent = self.library_current_dir().to_path_buf();
            if let Some(folder) = self.group_library_items_in(&parent, &items) {
                let name = folder
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| "New folder".to_string());
                self.library.inline_edit = Some(InlineFolderEdit {
                    path: folder,
                    name,
                    shortcut: false,
                    focus: true,
                });
            }
        }
        if new_folder {
            let dest_dir = self.library_current_dir().to_path_buf();
            self.create_new_folder_inline(&dest_dir, false);
        }
        if let Some(path) = open_book {
            cmd = Some(AppCmd::OpenBook(path));
        }
        if import_pdf {
            let dest_dir = self.library_current_dir().to_path_buf();
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("PDF documents", &["pdf"])
                .set_title("Import file")
                .pick_file()
            {
                self.begin_import(ui.ctx(), path, false, false, false, dest_dir);
            }
        }
        if import_folder {
            let dest_dir = self.library_current_dir().to_path_buf();
            if let Some(path) = rfd::FileDialog::new()
                .set_title("Import folder")
                .pick_folder()
            {
                self.begin_import(ui.ctx(), path, true, false, false, dest_dir);
            }
        }
        cmd
    }

    fn tab_picker_ui(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some(mut picker) = self.tab_picker.take() else {
            return;
        };
        let dialog_on_top = self.library_dialog.is_some();
        let screen = ctx.content_rect();
        let content_w = (screen.width() - 96.0).clamp(480.0, 1040.0);
        let content_h = (screen.height() - 96.0).clamp(320.0, 720.0);
        let recents_enabled = self.settings.recents_enabled;
        let allow_shortcut_folder_changes = self.settings.allow_shortcut_folder_changes;
        let logo = self.logo(pal.dark).clone();
        let storage = &self.storage;
        let cover_textures = &self.cover_textures;
        let mut actions: Option<LibraryUiActions> = None;
        let mut quick_open = false;
        let mut cancel = false;

        let modal = egui::Modal::new(Id::unique("jpdf-tab-picker"))
            .backdrop_color(pal.scrim)
            .frame(
                Frame::NONE
                    .fill(pal.surface)
                    .stroke(Stroke::new(1.0, pal.hairline))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::same(20))
                    .shadow(popover_shadow(pal)),
            )
            .show(ctx, |ui| {
                ui.set_width(content_w);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.label(
                    RichText::new("Open PDF in new tab")
                        .font(fonts::ui_medium(20.0))
                        .color(pal.ink),
                );
                ui.add_space(10.0);
                let browser_h = (content_h - 28.0 - 10.0 - 34.0 - 12.0).max(160.0);
                ui.allocate_ui_with_layout(
                    vec2(content_w, browser_h),
                    Layout::top_down(Align::Min),
                    |ui| {
                        actions = Some(library_browser_ui(
                            ui,
                            pal,
                            &mut picker.browser,
                            storage,
                            cover_textures,
                            &logo,
                            !dialog_on_top,
                            allow_shortcut_folder_changes,
                        ));
                    },
                );
                ui.add_space(12.0);
                let (footer, _) = ui.allocate_exact_size(vec2(content_w, 34.0), Sense::hover());
                let quick_w = button_width(ui, "Quick open", Some(Icon::FolderOpen), 0.0);
                let cancel_w = button_width(ui, "Cancel", None, 0.0);
                let quick_rect = Rect::from_min_size(
                    pos2(footer.min.x, footer.min.y + 2.0),
                    vec2(quick_w, 30.0),
                );
                let cancel_rect = Rect::from_min_size(
                    pos2(footer.max.x - cancel_w, footer.min.y + 2.0),
                    vec2(cancel_w, 30.0),
                );
                {
                    let mut child = ui.new_child(
                        UiBuilder::new()
                            .max_rect(quick_rect)
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    if button(
                        &mut child,
                        pal,
                        "Quick open",
                        Some(Icon::FolderOpen),
                        ButtonKind::Secondary,
                        true,
                        0.0,
                    )
                    .clicked()
                    {
                        quick_open = true;
                    }
                }
                {
                    let mut child = ui.new_child(
                        UiBuilder::new()
                            .max_rect(cancel_rect)
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    if button(
                        &mut child,
                        pal,
                        "Cancel",
                        None,
                        ButtonKind::Ghost,
                        true,
                        0.0,
                    )
                    .clicked()
                    {
                        cancel = true;
                    }
                }
                if ui.input(|input| input.key_pressed(Key::Escape)) {
                    cancel = true;
                }
            });

        let should_close = modal.should_close();
        if dialog_on_top {
            self.tab_picker = Some(picker);
            return;
        }
        if cancel || should_close {
            self.last_tab_picker_nav = Some(picker.browser.nav.clone());
            self.tab_picker = None;
            return;
        }
        let mut actions = actions.unwrap_or_default();
        if let Some(message) = actions.toast.take() {
            self.set_toast(message);
        }
        let mut nav_changed = false;
        if actions.go_root {
            picker.browser.view = LibraryView::Folders;
            picker.browser.nav.truncate(1);
            picker.browser.drag = None;
            clear_library_selection(&mut picker.browser);
            nav_changed = true;
        }
        if let Some(view) = actions.switch_view
            && picker.browser.view != view
        {
            picker.browser.view = view;
            picker.browser.drag = None;
            clear_library_selection(&mut picker.browser);
            nav_changed = true;
        }
        if let Some(nav) = actions.navigate.take() {
            picker.browser.view = LibraryView::Folders;
            picker.browser.nav = nav;
            picker.browser.drag_nav_latched = false;
            clear_library_selection(&mut picker.browser);
            // Keep an in-progress PDF drag alive when hovering a breadcrumb.
            nav_changed = true;
        }
        if let Some(segment) = actions.enter_folder.take() {
            picker.browser.nav.push(segment);
            picker.browser.drag = None;
            clear_library_selection(&mut picker.browser);
            nav_changed = true;
        }
        if actions.refresh {
            picker.browser.folder_previews.clear();
            picker.browser.refresh_flash_until = Some(Instant::now() + LIBRARY_REFRESH_FLASH);
            nav_changed = true;
        }
        if nav_changed {
            refresh_library_browser(&mut picker.browser, recents_enabled);
        }
        self.last_tab_picker_nav = Some(picker.browser.nav.clone());
        if let Some(path) = actions.open_book.take() {
            self.tab_picker = None;
            self.open_path_inner(ctx, &path, false);
            return;
        }
        if quick_open {
            self.tab_picker = None;
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("PDF documents", &["pdf"])
                .set_title("Quick open")
                .pick_file()
            {
                self.open_path(ctx, &path);
            }
            return;
        }
        let current_dir = picker
            .browser
            .nav
            .last()
            .map(|segment| segment.path.clone())
            .unwrap_or_else(library::library_root);
        self.tab_picker = Some(picker);
        if let Some(path) = actions.show_in_explorer {
            shell::show_in_explorer(&path);
        }
        if let Some(dialog) = actions.dialog {
            self.library_dialog = Some(dialog);
        }
        if let Some(rename) = actions.rename_inline {
            match self.rename_library_folder_entry(&rename.path, &rename.name, rename.shortcut) {
                Ok(_) => {}
                Err(error) => {
                    self.set_toast(error);
                    if let Some(picker) = self.tab_picker.as_mut() {
                        picker.browser.inline_edit = Some(InlineFolderEdit {
                            path: rename.path,
                            name: rename.name,
                            shortcut: rename.shortcut,
                            focus: true,
                        });
                    }
                }
            }
        }
        if let Some((srcs, dest)) = actions.move_entries {
            self.move_library_entries(&srcs, &dest);
        }
        if let Some((dir, names)) = actions.reorder_folders {
            self.apply_folder_order(&dir, &names);
        }
        if let Some(items) = actions.group_items {
            let parent = self
                .tab_picker
                .as_ref()
                .and_then(|picker| picker.browser.nav.last())
                .map(|segment| segment.path.clone())
                .unwrap_or_else(|| current_dir.clone());
            if let Some(folder) = self.group_library_items_in(&parent, &items) {
                let name = folder
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| "New folder".to_string());
                if let Some(picker) = self.tab_picker.as_mut() {
                    picker.browser.inline_edit = Some(InlineFolderEdit {
                        path: folder,
                        name,
                        shortcut: false,
                        focus: true,
                    });
                }
            }
        }
        if actions.new_folder {
            self.create_new_folder_inline(&current_dir, true);
        }
        if actions.import_pdf
            && let Some(path) = rfd::FileDialog::new()
                .add_filter("PDF documents", &["pdf"])
                .set_title("Import file")
                .pick_file()
        {
            self.begin_import(ctx, path, false, true, false, current_dir.clone());
        }
        if actions.import_folder
            && let Some(path) = rfd::FileDialog::new()
                .set_title("Import folder")
                .pick_folder()
        {
            self.begin_import(ctx, path, true, false, false, current_dir.clone());
        }
    }

    fn library_dialog_ui(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some(mut dialog) = self.library_dialog.take() else {
            return;
        };
        let mut import_shortcut = false;
        let mut import_copy = false;
        let mut add_to_library = false;
        let mut confirm_delete = false;
        let mut confirm_change_library = false;
        let mut cancel = false;

        let modal = egui::Modal::new(Id::unique("jpdf-library-dialog"))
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
                ui.set_width(430.0);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                match &mut dialog {
                    LibraryDialog::AddToLibrary { path } => {
                        let name = path
                            .file_name()
                            .map(|name| name.to_string_lossy().to_string())
                            .unwrap_or_else(|| path.to_string_lossy().to_string());
                        ui.label(
                            RichText::new("Add to Library")
                                .font(fonts::ui_medium(20.0))
                                .color(pal.ink),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!("Save \"{name}\" in the Library folder?"))
                                .font(fonts::ui(12.5))
                                .color(pal.muted),
                        );
                        ui.add_space(20.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if button(ui, pal, "Yes", None, ButtonKind::Primary, true, 0.0)
                                .clicked()
                            {
                                add_to_library = true;
                            }
                            ui.add_space(8.0);
                            if button(ui, pal, "No", None, ButtonKind::Ghost, true, 0.0).clicked()
                            {
                                cancel = true;
                            }
                        });
                    }
                    LibraryDialog::ImportChoice {
                        source,
                        is_dir,
                        dest_dir,
                        ..
                    } => {
                        let dest_name = dest_dir
                            .file_name()
                            .map(|name| name.to_string_lossy().to_string())
                            .unwrap_or_else(|| "Library".to_string());
                        let item_name = source
                            .file_name()
                            .map(|name| name.to_string_lossy().to_string())
                            .unwrap_or_else(|| source.to_string_lossy().to_string());
                        let title = if *is_dir { "Add folder" } else { "Add PDF" };
                        ui.label(
                            RichText::new(title)
                                .font(fonts::ui_medium(20.0))
                                .color(pal.ink),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(item_name)
                                .font(fonts::ui_medium(13.5))
                                .color(pal.ink),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!(
                                "Add a shortcut to the original or copy it into {dest_name}?"
                            ))
                            .font(fonts::ui(12.5))
                            .color(pal.muted),
                        );
                        ui.add_space(20.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if button(ui, pal, "Copy", None, ButtonKind::Primary, true, 0.0).clicked()
                            {
                                import_copy = true;
                            }
                            ui.add_space(8.0);
                            if button(
                                ui,
                                pal,
                                "Add shortcut",
                                None,
                                ButtonKind::Secondary,
                                true,
                                0.0,
                            )
                            .clicked()
                            {
                                import_shortcut = true;
                            }
                            ui.add_space(8.0);
                            if button(ui, pal, "Cancel", None, ButtonKind::Ghost, true, 0.0)
                                .clicked()
                            {
                                cancel = true;
                            }
                        });
                    }
                    LibraryDialog::ChangeLibraryFolder {
                        old_root,
                        new_root,
                        move_content,
                    } => {
                        ui.label(
                            RichText::new("Change Library folder?")
                                .font(fonts::ui_medium(20.0))
                                .color(pal.ink),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!(
                                "Move the Library from \"{}\" to \"{}\"?",
                                old_root.display(),
                                new_root.display()
                            ))
                            .font(fonts::ui(12.5))
                            .color(pal.muted),
                        );
                        ui.add_space(12.0);
                        if check_item(
                            ui,
                            pal,
                            "Move current content to the new path",
                            *move_content,
                        )
                        .clicked()
                        {
                            *move_content = !*move_content;
                        }
                        ui.add_space(12.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if button(ui, pal, "Yes", None, ButtonKind::Primary, true, 0.0)
                                .clicked()
                            {
                                confirm_change_library = true;
                            }
                            ui.add_space(8.0);
                            if button(ui, pal, "No", None, ButtonKind::Ghost, true, 0.0).clicked()
                            {
                                cancel = true;
                            }
                        });
                    }
                    LibraryDialog::ConfirmDeleteFolder {
                        path,
                        name,
                        shortcut,
                    } => {
                        let title = if *shortcut {
                            "Remove shortcut?"
                        } else {
                            "Delete folder?"
                        };
                        ui.label(
                            RichText::new(title)
                                .font(fonts::ui_medium(20.0))
                                .color(pal.ink),
                        );
                        ui.add_space(6.0);
                        let caption = if *shortcut {
                            "Remove this folder shortcut from the Library folder? The original folder stays on this PC."
                                .to_string()
                        } else {
                            format!(
                                "This removes “{name}” and everything inside it from the Library folder."
                            )
                        };
                        ui.label(
                            RichText::new(caption)
                                .font(fonts::ui(12.5))
                                .color(pal.muted),
                        );
                        ui.add_space(8.0);
                        let path_text = path.display().to_string();
                        ui.add(
                            egui::Label::new(
                                RichText::new(path_text)
                                    .font(fonts::ui(11.5))
                                    .color(pal.muted),
                            )
                            .truncate(),
                        );
                        ui.add_space(20.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if button(ui, pal, "Delete", None, ButtonKind::Danger, true, 0.0)
                                .clicked()
                            {
                                confirm_delete = true;
                            }
                            ui.add_space(8.0);
                            if button(ui, pal, "Cancel", None, ButtonKind::Ghost, true, 0.0)
                                .clicked()
                            {
                                cancel = true;
                            }
                        });
                    }
                    LibraryDialog::ConfirmDeleteBook {
                        path,
                        name,
                        shortcut,
                    } => {
                        ui.label(
                            RichText::new("Delete book?")
                                .font(fonts::ui_medium(20.0))
                                .color(pal.ink),
                        );
                        ui.add_space(6.0);
                        let caption = if *shortcut {
                            format!(
                                "Remove “{name}” shortcut from the Library folder? The original PDF stays on this PC."
                            )
                        } else {
                            format!("Delete “{name}” from the Library folder?")
                        };
                        ui.label(
                            RichText::new(caption)
                                .font(fonts::ui(12.5))
                                .color(pal.muted),
                        );
                        ui.add_space(8.0);
                        let path_text = path.display().to_string();
                        ui.add(
                            egui::Label::new(
                                RichText::new(path_text)
                                    .font(fonts::ui(11.5))
                                    .color(pal.muted),
                            )
                            .truncate(),
                        );
                        ui.add_space(20.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if button(ui, pal, "Delete", None, ButtonKind::Danger, true, 0.0)
                                .clicked()
                            {
                                confirm_delete = true;
                            }
                            ui.add_space(8.0);
                            if button(ui, pal, "Cancel", None, ButtonKind::Ghost, true, 0.0)
                                .clicked()
                            {
                                cancel = true;
                            }
                        });
                    }
                    LibraryDialog::ConfirmDeleteSelection { items } => {
                        let count = items.len();
                        let all_shortcuts = items.iter().all(|item| item.shortcut);
                        let title = if all_shortcuts {
                            format!("Remove {count} shortcuts?")
                        } else {
                            format!("Delete {count} items?")
                        };
                        ui.label(
                            RichText::new(title)
                                .font(fonts::ui_medium(20.0))
                                .color(pal.ink),
                        );
                        ui.add_space(6.0);
                        let caption = if all_shortcuts {
                            format!(
                                "Remove {count} shortcuts from the Library folder? The originals stay on this PC."
                            )
                        } else {
                            format!(
                                "This removes {count} items from the Library folder. Folders are deleted with everything inside them."
                            )
                        };
                        ui.label(
                            RichText::new(caption)
                                .font(fonts::ui(12.5))
                                .color(pal.muted),
                        );
                        ui.add_space(8.0);
                        let names = items
                            .iter()
                            .map(|item| format!("“{}”", item.name))
                            .collect::<Vec<_>>()
                            .join(", ");
                        ui.add(
                            egui::Label::new(
                                RichText::new(names)
                                    .font(fonts::ui(11.5))
                                    .color(pal.muted),
                            )
                            .truncate(),
                        );
                        ui.add_space(20.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if button(ui, pal, "Delete", None, ButtonKind::Danger, true, 0.0)
                                .clicked()
                            {
                                confirm_delete = true;
                            }
                            ui.add_space(8.0);
                            if button(ui, pal, "Cancel", None, ButtonKind::Ghost, true, 0.0)
                                .clicked()
                            {
                                cancel = true;
                            }
                        });
                    }
                    LibraryDialog::ConfirmResetProgress { name, .. } => {
                        ui.label(
                            RichText::new("Reset reading progress?")
                                .font(fonts::ui_medium(20.0))
                                .color(pal.ink),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!(
                                "Return “{name}” to page 1 next time it opens. Highlights, notes and bookmarks stay saved."
                            ))
                            .font(fonts::ui(12.5))
                            .color(pal.muted),
                        );
                        ui.add_space(20.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if button(ui, pal, "Reset", None, ButtonKind::Primary, true, 0.0)
                                .clicked()
                            {
                                confirm_delete = true;
                            }
                            ui.add_space(8.0);
                            if button(ui, pal, "Cancel", None, ButtonKind::Ghost, true, 0.0)
                                .clicked()
                            {
                                cancel = true;
                            }
                        });
                    }
                    LibraryDialog::ConfirmResetProgressSelection { books } => {
                        let count = books.len();
                        ui.label(
                            RichText::new("Reset reading progress?")
                                .font(fonts::ui_medium(20.0))
                                .color(pal.ink),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!(
                                "Return {count} books to page 1 next time they open. Highlights, notes and bookmarks stay saved."
                            ))
                            .font(fonts::ui(12.5))
                            .color(pal.muted),
                        );
                        ui.add_space(8.0);
                        let names = books
                            .iter()
                            .map(|(_, name)| format!("“{name}”"))
                            .collect::<Vec<_>>()
                            .join(", ");
                        ui.add(
                            egui::Label::new(
                                RichText::new(names)
                                    .font(fonts::ui(11.5))
                                    .color(pal.muted),
                            )
                            .truncate(),
                        );
                        ui.add_space(20.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if button(ui, pal, "Reset", None, ButtonKind::Primary, true, 0.0)
                                .clicked()
                            {
                                confirm_delete = true;
                            }
                            ui.add_space(8.0);
                            if button(ui, pal, "Cancel", None, ButtonKind::Ghost, true, 0.0)
                                .clicked()
                            {
                                cancel = true;
                            }
                        });
                    }
                }
            });

        let should_close = modal.should_close();
        if cancel || should_close {
            return;
        }
        match dialog {
            LibraryDialog::AddToLibrary { path } => {
                if add_to_library {
                    self.begin_import(ctx, path, false, true, true, library::library_root());
                } else {
                    self.library_dialog = Some(LibraryDialog::AddToLibrary { path });
                }
            }
            LibraryDialog::ImportChoice {
                source,
                is_dir,
                open_after,
                replace_workspace,
                dest_dir,
            } => {
                if import_shortcut {
                    self.import_and_open(
                        ctx,
                        &source,
                        is_dir,
                        false,
                        open_after,
                        replace_workspace,
                        &dest_dir,
                    );
                } else if import_copy {
                    self.import_and_open(
                        ctx,
                        &source,
                        is_dir,
                        true,
                        open_after,
                        replace_workspace,
                        &dest_dir,
                    );
                } else {
                    self.library_dialog = Some(LibraryDialog::ImportChoice {
                        source,
                        is_dir,
                        open_after,
                        replace_workspace,
                        dest_dir,
                    });
                }
            }
            LibraryDialog::ConfirmDeleteFolder {
                path,
                name,
                shortcut,
            } => {
                if confirm_delete {
                    self.delete_library_path(&path);
                } else {
                    self.library_dialog = Some(LibraryDialog::ConfirmDeleteFolder {
                        path,
                        name,
                        shortcut,
                    });
                }
            }
            LibraryDialog::ConfirmDeleteBook {
                path,
                name,
                shortcut,
            } => {
                if confirm_delete {
                    self.delete_library_path(&path);
                } else {
                    self.library_dialog = Some(LibraryDialog::ConfirmDeleteBook {
                        path,
                        name,
                        shortcut,
                    });
                }
            }
            LibraryDialog::ConfirmDeleteSelection { items } => {
                if confirm_delete {
                    let paths: Vec<PathBuf> = items.iter().map(|item| item.path.clone()).collect();
                    self.delete_library_paths(&paths);
                } else {
                    self.library_dialog = Some(LibraryDialog::ConfirmDeleteSelection { items });
                }
            }
            LibraryDialog::ConfirmResetProgress { path, name } => {
                if confirm_delete {
                    self.reset_book_progress(&path);
                } else {
                    self.library_dialog = Some(LibraryDialog::ConfirmResetProgress { path, name });
                }
            }
            LibraryDialog::ConfirmResetProgressSelection { books } => {
                if confirm_delete {
                    for (key, _) in &books {
                        self.reset_book_progress(key);
                    }
                    if books.len() > 1 {
                        self.set_toast(format!(
                            "Reading progress reset for {} books.",
                            books.len()
                        ));
                    }
                } else {
                    self.library_dialog =
                        Some(LibraryDialog::ConfirmResetProgressSelection { books });
                }
            }
            LibraryDialog::ChangeLibraryFolder {
                old_root,
                new_root,
                move_content,
            } => {
                if confirm_change_library {
                    self.apply_library_folder_change(&old_root, &new_root, move_content);
                } else {
                    self.library_dialog = Some(LibraryDialog::ChangeLibraryFolder {
                        old_root,
                        new_root,
                        move_content,
                    });
                }
            }
        }
    }

    fn settings_ui(&mut self, ctx: &egui::Context, ui: &mut Ui, pal: &Palette) {
        self.ai_ensure_loaded(ctx);
        if self.ai_state.providers_open {
            self.ai_providers_settings_ui(ctx, ui, pal);
            return;
        }
        if self.ai_state.instructions_open {
            self.ai_settings_instructions_ui(ctx, ui, pal);
            return;
        }
        let before = self.settings.clone();
        let history = self.history.clone();
        let db_display = self.storage.path().display().to_string();
        let library_folder_display = library::library_root().display().to_string();
        let mut reset = false;
        let mut check_updates = false;
        let mut change_library_folder = false;
        let mut ai_actions: Vec<AiSettingsAction> = Vec::new();
        let update_busy = self.update_busy;
        let undo_open = &mut self.settings_undo_open;
        let ai_state = &mut self.ai_state;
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

                        // ---- AI ----
                        JpdfApp::ai_settings_group_ui(
                            ui,
                            pal,
                            ai_state,
                            settings,
                            &mut ai_actions,
                        );

                        // ---- Reading ----
                        group_label(ui, pal, "Reading");
                        let resume = &mut settings.resume_last_position;
                        let remember = &mut settings.remember_view;
                        let remember_tabs = &mut settings.remember_tabs;
                        let reopen_last_session = &mut settings.reopen_last_session;
                        let undo_categories = &mut settings.undo_categories;
                        let default_zoom = &mut settings.default_zoom;
                        let default_layout = &mut settings.default_layout;
                        let default_scroll_direction = &mut settings.default_scroll_direction;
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
                                "Restore zoom, layout, rotation and scroll direction per book.",
                                false,
                                56.0,
                                |ui| switch(ui, pal, remember, ""),
                            );
                            setting_row(
                                ui,
                                pal,
                                "Remember tabs and splits for each book",
                                "Reopen each book with its tabs, splits and pop-outs.",
                                false,
                                56.0,
                                |ui| switch(ui, pal, remember_tabs, ""),
                            );
                            setting_row(
                                ui,
                                pal,
                                "Reopen last session on launch",
                                "Restore open tabs, splits and pop-outs at launch. Off starts in the Library.",
                                false,
                                56.0,
                                |ui| switch(ui, pal, reopen_last_session, ""),
                            );
                            setting_row(
                                ui,
                                pal,
                                "Undo/Redo applies on",
                                "Choose which actions undo and redo restore.",
                                false,
                                220.0,
                                |ui| undo_categories_picker(ui, pal, undo_categories, undo_open),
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
                                false,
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
                            let picked_direction = setting_row(
                                ui,
                                pal,
                                "Default scroll direction",
                                "Direction for Scroll layout in new books.",
                                true,
                                190.0,
                                |ui| {
                                    segmented(
                                        ui,
                                        pal,
                                        &[
                                            (ScrollDirection::Vertical, "Vertical"),
                                            (ScrollDirection::Horizontal, "Horizontal"),
                                        ],
                                        *default_scroll_direction,
                                    )
                                },
                            );
                            if let Some(value) = picked_direction {
                                *default_scroll_direction = value;
                            }
                        });

                        // ---- Library ----
                        group_label(ui, pal, "Library");
                        let import_pref = &mut settings.import_preference;
                        let recents = &mut settings.recents_enabled;
                        let shortcut_changes = &mut settings.allow_shortcut_folder_changes;
                        let library_folder_caption = library_folder_display.clone();
                        settings_panel(ui, pal, |ui| {
                            let picked_import = setting_row(
                                ui,
                                pal,
                                "When importing",
                                "Ask every time, add a shortcut, or copy into the Library folder.",
                                false,
                                280.0,
                                |ui| {
                                    segmented(
                                        ui,
                                        pal,
                                        &[
                                            (ImportPreference::Ask, "Ask every time"),
                                            (ImportPreference::Shortcut, "Shortcut"),
                                            (ImportPreference::Copy, "Copy"),
                                        ],
                                        *import_pref,
                                    )
                                },
                            );
                            if let Some(value) = picked_import {
                                *import_pref = value;
                            }
                            setting_row(
                                ui,
                                pal,
                                "Recents folder",
                                "Collect shortcuts to PDFs opened from outside the Library.",
                                true,
                                56.0,
                                |ui| switch(ui, pal, recents, ""),
                            );
                            setting_row(
                                ui,
                                pal,
                                "Allow changes inside folder shortcuts",
                                "Delete, move, rename or import files inside folder shortcut folders.",
                                true,
                                56.0,
                                |ui| switch(ui, pal, shortcut_changes, ""),
                            );
                            let response = setting_row(
                                ui,
                                pal,
                                "Library folder",
                                &library_folder_caption,
                                true,
                                110.0,
                                |ui| {
                                    button(
                                        ui,
                                        pal,
                                        "Change",
                                        Some(Icon::FolderOpen),
                                        ButtonKind::Secondary,
                                        true,
                                        0.0,
                                    )
                                },
                            );
                            if response.clicked() {
                                change_library_folder = true;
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
                                        "Set as default",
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
                                            "Checking"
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
        self.ai_handle_settings_actions(ctx, ai_actions);
        if self.settings != before {
            if let Err(error) = self.storage.save_settings(&self.settings) {
                self.set_toast(format!("Couldn't save settings: {error}"));
            }
            if self.settings.theme != before.theme {
                theme::apply(ctx, self.settings.theme);
                self.applied_theme = Some(self.settings.theme);
            }
            if self.settings.undo_categories != before.undo_categories {
                history
                    .borrow_mut()
                    .set_categories(self.settings.undo_categories);
            }
            if self.settings.remember_tabs != before.remember_tabs {
                if !self.settings.remember_tabs {
                    self.book_layouts.clear();
                    let _ = self.storage.clear_book_layouts();
                    let _ = std::fs::remove_file(Self::workspace_file_path());
                }
                self.workspace_dirty = true;
            }
            if self.settings.recents_enabled != before.recents_enabled {
                if self.settings.recents_enabled {
                    let _ = library::ensure_recents();
                } else if self.library_in_recents() {
                    self.library.nav.truncate(1);
                }
                self.tab_picker = None;
                self.invalidate_library_previews();
                self.refresh_library();
            }
            if self.settings.library_folder != before.library_folder {
                let old_root = library::library_root();
                let new_root = library::resolve_library_folder(&self.settings.library_folder);
                if !old_root
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&new_root.to_string_lossy())
                {
                    let old_norm = crate::storage::normalize_path(&old_root);
                    for doc in self.documents.values() {
                        let mut doc = doc.borrow_mut();
                        if replace_library_path_prefix(&doc.path, &old_norm, &old_norm).is_some() {
                            doc.in_library = false;
                        }
                    }
                    self.activate_library_root(new_root);
                }
            }
            ctx.request_repaint();
        }
        if check_updates {
            self.start_update_check(ctx, true);
        }
        if change_library_folder {
            let current = library::library_root();
            if let Some(picked) = rfd::FileDialog::new()
                .set_title("Choose Library folder")
                .set_directory(&current)
                .pick_folder()
            {
                let old_norm = crate::storage::normalize_path(&current);
                let new_norm = crate::storage::normalize_path(&picked);
                if !old_norm.eq_ignore_ascii_case(&new_norm) {
                    self.library_dialog = Some(LibraryDialog::ChangeLibraryFolder {
                        old_root: PathBuf::from(old_norm),
                        new_root: PathBuf::from(new_norm),
                        move_content: true,
                    });
                }
            }
        }
    }

    /// The AI tab currently driving the main window chrome: the active tab of
    /// the active pane when it is an AI conversation.
    fn focused_ai_chrome_tab_id(&self) -> Option<TabId> {
        self.workspace
            .active_tab()
            .filter(|id| self.ai_tabs.contains_key(id))
    }

    fn apply_ai_zoom_action(&mut self, tab_id: TabId, action: ZoomAction) {
        let mut changed = false;
        if let Some(tab) = self.ai_tabs.get_mut(&tab_id) {
            let next = ai_zoom_action(tab.zoom, action);
            if (next - tab.zoom).abs() > 0.0005 {
                tab.zoom = next;
                changed = true;
            }
        }
        if changed {
            self.workspace_dirty = true;
        }
    }

    fn consume_ai_scroll_shortcuts(ctx: &egui::Context) -> Option<AiScrollCommand> {
        ctx.input_mut(|i| {
            if i.consume_key(Modifiers::NONE, Key::PageUp) {
                Some(AiScrollCommand::PageUp)
            } else if i.consume_key(Modifiers::NONE, Key::PageDown) {
                Some(AiScrollCommand::PageDown)
            } else if i.consume_key(Modifiers::NONE, Key::Home) {
                Some(AiScrollCommand::Top)
            } else if i.consume_key(Modifiers::NONE, Key::End) {
                Some(AiScrollCommand::Bottom)
            } else if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                Some(AiScrollCommand::LineUp)
            } else if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                Some(AiScrollCommand::LineDown)
            } else {
                None
            }
        })
    }

    fn main_topbar_ui(&mut self, ui: &mut Ui, pal: &Palette) -> Option<AppCmd> {
        if let Some(ai_id) = self.focused_ai_chrome_tab_id() {
            let (title, book_title, zoom) = {
                let tab = self.ai_tabs.get(&ai_id)?;
                (tab.title.clone(), tab.book_title.clone(), tab.zoom)
            };
            let (can_undo, can_redo) = {
                let hist = self.history.borrow();
                (hist.can_undo(), hist.can_redo())
            };
            let result = JpdfApp::ai_topbar_ui(
                ui,
                pal,
                AiTopbarParams {
                    title: &title,
                    book_title: &book_title,
                    zoom,
                    open_menu: &mut self.open_menu,
                    fullscreen: &mut self.fullscreen,
                    logo_dark: &self.logo_dark,
                    logo_light: &self.logo_light,
                    can_undo,
                    can_redo,
                    id_salt: 0,
                },
            );
            if result.unfocus {
                let before = SelectionSnapshot::capture(&self.workspace, self.zoom_focus, None);
                self.zoom_focus = None;
                let after = SelectionSnapshot::capture(&self.workspace, self.zoom_focus, None);
                self.history.borrow_mut().record_selection(before, after);
            }
            if let Some(action) = result.zoom {
                self.apply_ai_zoom_action(ai_id, action);
            }
            if result.undo {
                let handle = self.history.clone();
                if undo_history(
                    &handle,
                    &mut self.tabs,
                    &mut self.workspace,
                    &mut self.zoom_focus,
                    None,
                ) {
                    self.workspace_dirty = true;
                    self.open_menu = None;
                }
            } else if result.redo {
                let handle = self.history.clone();
                if redo_history(
                    &handle,
                    &mut self.tabs,
                    &mut self.workspace,
                    &mut self.zoom_focus,
                    None,
                ) {
                    self.workspace_dirty = true;
                    self.open_menu = None;
                }
            }
            return result.cmd;
        }
        let JpdfApp {
            tabs,
            ai_tabs,
            workspace,
            workspace_dirty,
            page_input,
            drawer_open,
            open_menu,
            fullscreen,
            logo_dark,
            logo_light,
            zoom_focus,
            history,
            ..
        } = self;
        let tab_id = workspace.active_tab()?;
        let display_id = main_chrome_tab(workspace, tabs, ai_tabs, tab_id, *zoom_focus)?;
        let nav_doc = tab_doc(tabs, display_id);
        let (can_undo, can_redo) = {
            let hist = history.borrow();
            (hist.can_undo(), hist.can_redo())
        };
        let result = {
            let tab = tabs.get_mut(&display_id)?;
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
                    can_undo,
                    can_redo,
                    id_salt: 0,
                },
            )
        };
        let focus = main_pdf_focus(workspace, tabs, *zoom_focus, display_id);
        if result.unfocus {
            let before = SelectionSnapshot::capture(workspace, *zoom_focus, None);
            *zoom_focus = None;
            let after = SelectionSnapshot::capture(workspace, *zoom_focus, None);
            history.borrow_mut().record_selection(before, after);
        }
        if let Some(action) = result.action {
            let visible = workspace.visible_tabs();
            apply_viewer_action_to_tabs_scoped(
                tabs,
                focus,
                action,
                nav_doc.as_ref(),
                Some(&visible),
                Some(history),
            );
        }
        let history_handle = history.clone();
        if result.undo {
            if undo_history(&history_handle, tabs, workspace, zoom_focus, None) {
                *workspace_dirty = true;
                *open_menu = None;
            }
        } else if result.redo && redo_history(&history_handle, tabs, workspace, zoom_focus, None) {
            *workspace_dirty = true;
            *open_menu = None;
        }
        result.cmd
    }

    fn main_rail_ui(&mut self, ui: &mut Ui, pal: &Palette) {
        let ctx = ui.ctx().clone();
        let mut open_ai_book: Option<(String, String)> = None;
        let mut focus_ai_tab: Option<TabId> = None;
        let ai_available = self.ai_state.any_provider_connected();
        {
            let JpdfApp {
                tabs,
                ai_tabs,
                workspace,
                settings,
                bookmark_drag,
                zoom_focus,
                history,
                ..
            } = self;
            let Some(active_tab) = workspace.active_tab() else {
                return;
            };
            let tab_id = if tabs.contains_key(&active_tab) {
                active_tab
            } else {
                let Some(tab_id) =
                    main_chrome_tab(workspace, tabs, ai_tabs, active_tab, *zoom_focus)
                else {
                    return;
                };
                tab_id
            };
            let nav_doc = tab_doc(tabs, tab_id);
            let result = {
                let Some(tab) = tabs.get_mut(&tab_id) else {
                    return;
                };
                JpdfApp::rail_ui(
                    ui,
                    pal,
                    &mut tab.viewer,
                    settings.multiple_bookmarks,
                    bookmark_drag,
                    ai_available,
                )
            };
            if result.unfocus {
                let before = SelectionSnapshot::capture(workspace, *zoom_focus, None);
                *zoom_focus = None;
                let after = SelectionSnapshot::capture(workspace, *zoom_focus, None);
                history.borrow_mut().record_selection(before, after);
            }
            if let Some(action) = result.action {
                let focus = main_pdf_focus(workspace, tabs, *zoom_focus, tab_id);
                let visible = workspace.visible_tabs();
                apply_viewer_action_to_tabs_scoped(
                    tabs,
                    focus,
                    action,
                    nav_doc.as_ref(),
                    Some(&visible),
                    Some(history),
                );
            }
            if result.open_ai {
                if ai_tabs.contains_key(&active_tab) {
                    focus_ai_tab = Some(active_tab);
                } else if let Some(doc) = nav_doc {
                    let doc = doc.borrow();
                    open_ai_book = Some((doc.path.clone(), doc.title.clone()));
                }
            }
        }
        if let Some(tab_id) = focus_ai_tab
            && let Some(tab) = self.ai_tabs.get_mut(&tab_id)
        {
            tab.focus_composer_frames = 2;
            tab.scroll_to_bottom = true;
        }
        if let Some((path, title)) = open_ai_book {
            self.ai_open_for_book(&ctx, &path, &title, true);
        }
    }

    fn main_drawer_ui(&mut self, ui: &mut Ui, pal: &Palette) -> Option<AppCmd> {
        let JpdfApp {
            tabs,
            ai_tabs,
            workspace,
            drawer_open,
            settings,
            storage,
            zoom_focus,
            history,
            ..
        } = self;
        let active_tab = workspace.active_tab()?;
        let tab_id = if tabs.contains_key(&active_tab) {
            active_tab
        } else {
            main_chrome_tab(workspace, tabs, ai_tabs, active_tab, *zoom_focus)?
        };
        let (doc, selected) = {
            let tab = tabs.get_mut(&tab_id)?;
            let selected =
                JpdfApp::drawer_ui(ui, pal, &mut tab.viewer, settings, storage, drawer_open);
            (tab.doc.clone(), selected)
        };
        if let Some(id) = selected {
            let focus = main_pdf_focus(workspace, tabs, *zoom_focus, tab_id);
            apply_focus_annotation_to_tabs(tabs, &doc, focus, &id, Some(history));
        }
        None
    }

    fn ai_statusbar_ui(ui: &mut Ui, pal: &Palette, book_title: &str) -> bool {
        let rect = ui.max_rect();
        let cy = rect.center().y;
        let empty = ui.interact(rect, Id::unique("jpdf-ai-statusbar-empty"), Sense::click());
        let painter = ui.painter().with_clip_rect(ui.clip_rect());
        paint_icon(
            &painter,
            Rect::from_center_size(pos2(rect.min.x + 20.0, cy), Vec2::splat(14.0)),
            Icon::Chat,
            pal.muted,
            1.55,
        );
        painter.text(
            pos2(rect.min.x + 34.0, cy),
            Align2::LEFT_CENTER,
            "AI chat",
            fonts::ui_medium(12.0),
            pal.text,
        );
        let font = fonts::ui(11.5);
        let max_w = (rect.width() - 34.0 - 14.0 - 100.0).max(0.0);
        if max_w >= 24.0 {
            let w = text_width(ui, book_title, font.clone()).min(max_w);
            paint_truncated(
                &painter,
                pos2(rect.max.x - 14.0 - w, cy - 8.0),
                w,
                book_title,
                font,
                pal.muted,
            );
        }
        empty.clicked()
    }

    fn main_statusbar_ui(&mut self, ui: &mut Ui, pal: &Palette) {
        if let Some(ai_id) = self.focused_ai_chrome_tab_id() {
            let book_title = self
                .ai_tabs
                .get(&ai_id)
                .map(|tab| tab.book_title.clone())
                .unwrap_or_default();
            if JpdfApp::ai_statusbar_ui(ui, pal, &book_title) {
                let before = SelectionSnapshot::capture(&self.workspace, self.zoom_focus, None);
                self.zoom_focus = None;
                let after = SelectionSnapshot::capture(&self.workspace, self.zoom_focus, None);
                self.history.borrow_mut().record_selection(before, after);
            }
            return;
        }
        let JpdfApp {
            tabs,
            ai_tabs,
            workspace,
            zoom_focus,
            history,
            scroll_menu_open,
            ..
        } = self;
        let Some(tab_id) = workspace.active_tab() else {
            return;
        };
        let Some(display_id) = main_chrome_tab(workspace, tabs, ai_tabs, tab_id, *zoom_focus)
        else {
            return;
        };
        let nav_doc = tab_doc(tabs, display_id);
        let result = {
            let Some(tab) = tabs.get(&display_id) else {
                return;
            };
            JpdfApp::statusbar_ui(ui, pal, &tab.viewer, scroll_menu_open)
        };
        let focus = main_pdf_focus(workspace, tabs, *zoom_focus, display_id);
        if result.unfocus {
            let before = SelectionSnapshot::capture(workspace, *zoom_focus, None);
            *zoom_focus = None;
            let after = SelectionSnapshot::capture(workspace, *zoom_focus, None);
            history.borrow_mut().record_selection(before, after);
        }
        if let Some(action) = result.action {
            let visible = workspace.visible_tabs();
            apply_viewer_action_to_tabs_scoped(
                tabs,
                focus,
                action,
                nav_doc.as_ref(),
                Some(&visible),
                Some(history),
            );
        }
    }

    /// Minimal top bar for an AI-only main workspace (no PDF tab to supply the
    /// PDF chrome): only the wordmark back to the library.
    fn ai_only_topbar_ui(&mut self, ui: &mut Ui, pal: &Palette) -> Option<AppCmd> {
        let logo = if pal.dark {
            &self.logo_dark
        } else {
            &self.logo_light
        };
        let rect = ui.max_rect();
        let cy = rect.center().y;
        let left_x = rect.min.x + 14.0;
        let wm_icon = 20.0;
        let wm_text_w = text_width(ui, "jpdf", fonts::ui_bold(20.0));
        let wm_rect = Rect::from_min_size(
            pos2(left_x, cy - 16.0),
            vec2(6.0 + wm_icon + 7.0 + wm_text_w + 8.0, 32.0),
        );
        let wm = ui.interact(wm_rect, Id::unique("jpdf-ai-only-wordmark"), Sense::click());
        {
            let painter = ui.painter().with_clip_rect(rect);
            if wm.hovered() {
                painter.rect_filled(wm_rect, CornerRadius::same(4), pal.hover);
            }
            paint_wordmark(
                &painter,
                logo,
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
        if wm.on_hover_text("Back to library").clicked() {
            return Some(AppCmd::Home);
        }
        None
    }

    fn tab_entries(&self, ids: &[TabId]) -> Vec<TabEntry> {
        tab_entries_for(&self.tabs, &self.ai_tabs, ids, self.main_tab)
    }

    fn tab_title(&self, id: TabId) -> Option<String> {
        if let Some(tab) = self.ai_tabs.get(&id) {
            return Some(tab.title.clone());
        }
        self.tabs.get(&id).map(|tab| tab.doc.borrow().title.clone())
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
                let remaining_user_tabs = self
                    .workspace
                    .all_tabs()
                    .into_iter()
                    .filter(|tab| !self.is_robot_tab(*tab))
                    .count();
                if remaining_user_tabs <= 1 {
                    self.set_toast("Keep at least one tab in the main window.".to_string());
                    return;
                }
                let outer = ctx.input(|i| i.viewport().outer_rect);
                let base = outer.map(|r| r.min).unwrap_or_else(|| pos2(80.0, 80.0));
                let width = outer
                    .map(|r| r.width())
                    .unwrap_or(1100.0)
                    .clamp(640.0, 1100.0);
                let height = outer
                    .map(|r| r.height())
                    .unwrap_or(760.0)
                    .clamp(480.0, 820.0);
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
        let zoom_input = if self.ai_image_lightbox_in_main() {
            1.0
        } else {
            ui.input(|i| i.zoom_delta())
        };
        let robot_overlays = self.ai_active_presentation_overlays();
        let history = self.history.clone();
        let selection_before = SelectionSnapshot::capture(&self.workspace, self.zoom_focus, None);
        let mut selection_interaction = false;
        let mut structural_change = false;
        let mut clicked_strip_pane: Option<PaneId> = None;

        // Clicking inside a pane focuses it for the shell chrome/shortcuts.
        // Clicking the stage focuses that pane's active tab for per-view commands.
        if self.tab_drag.is_none()
            && ui.input(|i| i.pointer.any_pressed())
            && let Some(pos) = ui.input(|i| i.pointer.latest_pos())
            && !blocked.iter().any(|r| r.contains(pos))
            && layout.divider_at(pos).is_none()
            && let Some(pane_layout) = layout.panes.iter().find(|pl| pl.rect.contains(pos))
        {
            let before_click = (self.workspace.active_pane(), self.zoom_focus);
            let pane = pane_layout.pane;
            if self.workspace.active_pane() != Some(pane) {
                self.workspace.set_active_pane(pane);
                self.workspace_dirty = true;
            }
            let strip_bottom =
                pane_layout.rect.min.y + metrics::TABSTRIP_HEIGHT.min(pane_layout.rect.height());
            let changed = (self.workspace.active_pane(), self.zoom_focus) != before_click;
            if pos.y >= strip_bottom {
                self.zoom_focus = self.workspace.pane(pane).and_then(|pane| pane.active);
                if (self.workspace.active_pane(), self.zoom_focus) != before_click {
                    selection_interaction = true;
                }
            } else if changed && self.zoom_focus == before_click.1 {
                // Wait for the tab-strip click itself (activate/empty)
                // so one click records one combined selection entry.
                clicked_strip_pane = Some(pane);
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
            let stage_rect =
                Rect::from_min_max(pos2(pane_rect.min.x, strip_rect.max.y), pane_rect.max);
            let accent_active = self
                .zoom_focus
                .is_some_and(|focus| pane.active == Some(focus));
            let entries = self.tab_entries(&pane.tabs);
            let pane_active_is_ai = pane.active.is_some_and(|id| self.ai_tabs.contains_key(&id));
            let out = tabstrip_paint(
                ui,
                pal,
                strip_rect,
                &entries,
                pane.active,
                accent_active,
                true,
                pane_active_is_ai,
                self.tab_drag.as_ref(),
                false,
                Id::unique(("jpdf-strip", pane_id)),
            );
            pane_tab_rects.push((pane_id, out.tab_rects.clone()));

            if out.empty_clicked {
                let before = self.zoom_focus;
                self.zoom_focus = self
                    .workspace
                    .pane(pane_id)
                    .and_then(|pane| pane.active)
                    .or(self.zoom_focus);
                if self.zoom_focus != before || clicked_strip_pane == Some(pane_id) {
                    selection_interaction = true;
                }
            }
            if out.open_dialog {
                self.workspace.set_active_pane(pane_id);
                self.tab_drag = None;
                structural_change = true;
                let active_ai = self
                    .workspace
                    .pane(pane_id)
                    .and_then(|pane| pane.active)
                    .filter(|id| self.ai_tabs.contains_key(id));
                match strip_plus_action(active_ai.is_some()) {
                    StripPlusAction::NewAiChat => {
                        if let Some(tab_id) = active_ai {
                            self.ai_new_chat_tab_in_pane(tab_id);
                        }
                    }
                    StripPlusAction::OpenPdfPicker => cmd = Some(AppCmd::OpenTabPicker),
                }
            }
            if let Some((tab, grab_x)) = out.drag_started
                && self.tab_drag.is_none()
            {
                let pointer = ui
                    .input(|i| i.pointer.latest_pos())
                    .unwrap_or_else(|| strip_rect.center());
                self.zoom_focus = Some(tab);
                structural_change = true;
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
                selection_interaction = true;
                clicked_strip_pane = None;
            }
            if let Some(tab) = out.popout {
                structural_change = true;
                self.popout_tab_default(&ctx, tab);
            }
            if let Some(tab) = out.close {
                structural_change = true;
                if !self.is_main_tab_id(tab) {
                    self.close_tab(tab);
                }
            }
            if self.workspace.pane(pane_id).is_none() {
                continue;
            }
            let Some(active_tab_id) = self.workspace.pane(pane_id).and_then(|pane| pane.active)
            else {
                continue;
            };
            let allow_local_zoom = self.zoom_focus == Some(active_tab_id);
            if selection_interaction && !structural_change {
                let after = SelectionSnapshot::capture(&self.workspace, self.zoom_focus, None);
                history
                    .borrow_mut()
                    .record_selection(selection_before.clone(), after);
                selection_interaction = false;
            }
            if stage_rect.width() >= 1.0 && stage_rect.height() >= 1.0 {
                let mut zoom_handled = false;
                if self.ai_tabs.contains_key(&active_tab_id) {
                    let mut child = ui.new_child(
                        UiBuilder::new()
                            .id_salt(("jpdf-ai-stage", pane_id))
                            .max_rect(stage_rect)
                            .layout(Layout::top_down(Align::Min)),
                    );
                    child.set_clip_rect(stage_rect);
                    self.ai_stage_ui(&mut child, pal, active_tab_id, None);
                } else if let Some(tab) = self.tabs.get_mut(&active_tab_id) {
                    let before_zoom = tab.viewer.zoom;
                    let before_view = (allow_local_zoom && (zoom_input - 1.0).abs() > 0.0005)
                        .then(|| tab.viewer.view_snapshot());
                    let mut child = ui.new_child(
                        UiBuilder::new()
                            .id_salt(("jpdf-stage", pane_id))
                            .max_rect(stage_rect)
                            .layout(Layout::top_down(Align::Min)),
                    );
                    child.set_clip_rect(stage_rect);
                    let overlays: &[OverlayMark] = if tab.robot.is_some() {
                        robot_overlays.as_slice()
                    } else {
                        &[]
                    };
                    zoom_handled =
                        tab.viewer
                            .stage_ui(&mut child, pal, blocked, allow_local_zoom, overlays);
                    if allow_local_zoom
                        && let Some(before_view) = before_view
                        && tab.viewer.zoom != before_zoom
                    {
                        let after_view = tab.viewer.view_snapshot();
                        history.borrow_mut().record_view(
                            UndoCategory::Zoom,
                            vec![ViewChange {
                                tab: active_tab_id,
                                before: before_view,
                                after: after_view,
                            }],
                            true,
                        );
                    }
                }
                if allow_local_zoom && zoom_handled {
                    focused_stage_drawn = true;
                }
            }
        }

        // Ctrl+wheel / pinch with no focused tab (or a focused tab whose
        // stage didn't handle the gesture) zooms every targeted tab by the
        // same relative factor.
        if (zoom_input - 1.0).abs() > 0.0005 && !focused_stage_drawn {
            if let Some(ai_id) = self.focused_ai_chrome_tab_id() {
                let mut changed = false;
                if let Some(tab) = self.ai_tabs.get_mut(&ai_id) {
                    let next = ai_zoom_factor(tab.zoom, zoom_input);
                    if (next - tab.zoom).abs() > 0.0005 {
                        tab.zoom = next;
                        changed = true;
                    }
                }
                if changed {
                    self.workspace_dirty = true;
                }
            } else {
                self.apply_zoom_factor(zoom_input);
            }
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
        if let Some(drag) = self.tab_drag.as_mut()
            && matches!(drag.origin, DragOrigin::Pane(_))
        {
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
        if let Some(drag) = &self.tab_drag
            && matches!(drag.origin, DragOrigin::Pane(_))
            && let Some(target) = drag.target
        {
            paint_drop_preview(ui, pal, rect, &layout, &pane_tab_rects, target);
        }
        if !ui.input(|i| i.pointer.primary_down())
            && self
                .tab_drag
                .as_ref()
                .is_some_and(|d| matches!(d.origin, DragOrigin::Pane(_)))
        {
            let drag = self.tab_drag.take().expect("checked");
            structural_change = true;
            self.finish_main_tab_drag(&ctx, drag, &layout, &pane_tab_rects);
        }
        if let Some(drag) = &self.tab_drag
            && matches!(drag.origin, DragOrigin::Pane(_))
            && let Some(title) = self.tab_title(drag.tab)
        {
            paint_tab_ghost(&ctx, pal, &title, drag.pointer, drag.grab_x);
        }
        if selection_interaction && !structural_change {
            let after = SelectionSnapshot::capture(&self.workspace, self.zoom_focus, None);
            history
                .borrow_mut()
                .record_selection(selection_before, after);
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
                .and_then(|tab| self.tab_title(tab))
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
                let active_is_ai = popout_ref
                    .active
                    .is_some_and(|tab| self.ai_tabs.contains_key(&tab));
                ctx.show_viewport_immediate(viewport_id, builder, |ui, _class| {
                    if active_is_ai {
                        self.ai_popout_window_ui(ui, pal, popout_ref, &mut pui, &mut outcome);
                    } else {
                        self.popout_window_ui(ui, pal, popout_ref, &mut pui, &mut outcome);
                    }
                });
            }
            if let Some((path, title)) = outcome.open_ai.take() {
                self.ai_open_for_book(ctx, &path, &title, true);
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
                            PopoutAction::CloseTab(tab) => {
                                if !self.is_main_tab_id(tab) {
                                    self.close_tab(tab);
                                }
                            }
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
        self.close_pending_history(&ctx);
        let screen_rect = ui.max_rect();
        let ai_available = self.ai_state.any_provider_connected();
        let JpdfApp {
            tabs,
            ai_tabs,
            workspace,
            main_tab,
            settings,
            logo_dark,
            logo_light,
            tab_drag,
            zoom_focus,
            history,
            ..
        } = self;
        let history = history.clone();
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
        popout
            .tabs
            .retain(|tab| tabs.contains_key(tab) || ai_tabs.contains_key(tab));
        popout.normalize();
        if popout.tabs.is_empty() {
            outcome.close_requested = true;
            return;
        }
        let selection_before =
            SelectionSnapshot::capture(workspace, *zoom_focus, Some((popout.id, popout.active)));
        let mut selection_interaction = false;
        let mut structural_change = false;

        // Tab strip for this window + in-window reorder / dock-back drag.
        egui::Panel::top(Id::unique(("jpdf-popout-tabs", popout.id)))
            .exact_size(metrics::TABSTRIP_HEIGHT)
            .frame(Frame::NONE.fill(pal.surface).inner_margin(Margin::same(0)))
            .show(ui, |ui| {
                let rect = ui.max_rect();
                let entries = tab_entries_for(tabs, ai_tabs, &popout.tabs, *main_tab);
                let accent_active = zoom_focus.is_some_and(|focus| popout.active == Some(focus));
                let out = tabstrip_paint(
                    ui,
                    pal,
                    rect,
                    &entries,
                    popout.active,
                    accent_active,
                    false,
                    false,
                    tab_drag.as_ref(),
                    true,
                    Id::unique(("jpdf-popout-strip", popout.id)),
                );
                let strip_tabs = out.tab_rects.clone();
                if out.empty_clicked {
                    let before = *zoom_focus;
                    *zoom_focus = popout.active.or(*zoom_focus);
                    if *zoom_focus != before {
                        selection_interaction = true;
                    }
                }
                if let Some((tab, grab_x)) = out.drag_started
                    && tab_drag.is_none()
                {
                    let pointer = ui
                        .input(|i| i.pointer.latest_pos())
                        .unwrap_or_else(|| rect.center());
                    *zoom_focus = Some(tab);
                    structural_change = true;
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
                    selection_interaction = true;
                }
                if let Some(tab) = out.close {
                    structural_change = true;
                    outcome.actions.push(PopoutAction::CloseTab(tab));
                }
                if let Some(tab) = out.dock {
                    structural_change = true;
                    outcome.actions.push(PopoutAction::DockTab(tab));
                }
                if out.dock_all {
                    structural_change = true;
                    outcome.actions.push(PopoutAction::DockAll);
                }
                if let Some(drag) = tab_drag.as_mut()
                    && drag.origin == DragOrigin::Popout(popout.id)
                {
                    let pointer_now = ui.input(|i| i.pointer.latest_pos());
                    if let Some(pointer) = pointer_now {
                        drag.pointer = pointer;
                    }
                    let target = if pointer_now.is_none() || !screen_rect.contains(drag.pointer) {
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
                if let Some(drag) = tab_drag.as_ref()
                    && drag.origin == DragOrigin::Popout(popout.id)
                    && let Some(DragTarget::PopoutStrip { popout: pid, index }) = drag.target
                    && pid == popout.id
                {
                    paint_strip_insertion(ui, pal, rect, &strip_tabs, index);
                }
                if !ui.input(|i| i.pointer.primary_down())
                    && tab_drag
                        .as_ref()
                        .is_some_and(|d| d.origin == DragOrigin::Popout(popout.id))
                {
                    let drag = tab_drag.take().expect("checked");
                    match drag.target {
                        Some(DragTarget::PopoutStrip { popout: pid, index })
                            if pid == popout.id =>
                        {
                            if let Some(from_idx) = popout.tabs.iter().position(|&t| t == drag.tab)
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
                                structural_change = true;
                                outcome.changed = true;
                            }
                        }
                        Some(DragTarget::Outside) => {
                            structural_change = true;
                            outcome.actions.push(PopoutAction::DockTab(drag.tab));
                        }
                        _ => {}
                    }
                }
                if let Some(drag) = tab_drag.as_ref()
                    && drag.origin == DragOrigin::Popout(popout.id)
                {
                    let title = tabs
                        .get(&drag.tab)
                        .map(|tab| tab.doc.borrow().title.clone())
                        .or_else(|| ai_tabs.get(&drag.tab).map(|tab| tab.title.clone()));
                    if let Some(title) = title {
                        paint_tab_ghost(&ctx, pal, &title, drag.pointer, drag.grab_x);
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
        if pui.page_input.is_none() && pui.open_menu.is_none() && !ctx.egui_wants_keyboard_input() {
            if let Some(action) = consume_zoom_shortcuts(&ctx) {
                let focus = popout_action_focus(popout, *zoom_focus);
                let visible = popout_visible_tabs(popout);
                apply_zoom_action_to_tabs_recorded(tabs, focus, action, &visible, &history);
            }
            let active_id = popout.active;
            let shortcuts = if let Some(tab) = active_id.and_then(|id| tabs.get_mut(&id)) {
                viewer_shortcuts(&ctx, &mut tab.viewer)
            } else {
                ViewerShortcutResult::default()
            };
            if shortcuts.undo
                && undo_history(&history, tabs, workspace, zoom_focus, Some(&mut *popout))
            {
                outcome.changed = true;
                pui.page_input = None;
                pui.open_menu = None;
            }
            if shortcuts.redo
                && redo_history(&history, tabs, workspace, zoom_focus, Some(&mut *popout))
            {
                outcome.changed = true;
                pui.page_input = None;
                pui.open_menu = None;
            }
            if !shortcuts.actions.is_empty() {
                let focus = popout_action_focus(popout, *zoom_focus);
                let nav_doc = active_id.and_then(|id| tab_doc(tabs, id));
                let visible = popout_visible_tabs(popout);
                for action in shortcuts.actions {
                    apply_viewer_action_to_tabs_scoped(
                        tabs,
                        focus,
                        action,
                        nav_doc.as_ref(),
                        Some(&visible),
                        Some(&history),
                    );
                }
            }
        }

        let mut toggle_fullscreen = false;
        let mut topbar_action: Option<ViewerAction> = None;
        let mut topbar_unfocus = false;
        let mut topbar_undo = false;
        let mut topbar_redo = false;
        let topbar_active = popout.active;
        let topbar_display = topbar_active.map(|id| display_tab_id(tabs, id, *zoom_focus));
        let topbar_nav_doc = topbar_active.and_then(|id| tab_doc(tabs, id));
        let (can_undo, can_redo) = {
            let hist = history.borrow();
            (hist.can_undo(), hist.can_redo())
        };
        let topbar = egui::Panel::top(Id::unique(("jpdf-popout-topbar", popout.id)))
            .exact_size(metrics::TOPBAR_HEIGHT)
            .frame(Frame::NONE.fill(pal.surface).inner_margin(Margin::same(0)))
            .show(ui, |ui| {
                let Some(tab_id) = topbar_display else {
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
                        can_undo,
                        can_redo,
                        id_salt: popout.id,
                    },
                );
                if matches!(result.cmd, Some(AppCmd::ToggleFullscreen)) {
                    toggle_fullscreen = true;
                }
                if let Some(action) = result.action {
                    topbar_action = Some(action);
                }
                if result.unfocus {
                    topbar_unfocus = true;
                }
                topbar_undo = result.undo;
                topbar_redo = result.redo;
            });
        if toggle_fullscreen {
            pui.fullscreen = !pui.fullscreen;
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(pui.fullscreen));
        }
        if topbar_unfocus {
            let before = *zoom_focus;
            *zoom_focus = None;
            if *zoom_focus != before {
                selection_interaction = true;
            }
        }
        if let Some(action) = topbar_action {
            let focus = popout_action_focus(popout, *zoom_focus);
            let visible = popout_visible_tabs(popout);
            apply_viewer_action_to_tabs_scoped(
                tabs,
                focus,
                action,
                topbar_nav_doc.as_ref(),
                Some(&visible),
                Some(&history),
            );
        }
        let changed = (topbar_undo
            && undo_history(&history, tabs, workspace, zoom_focus, Some(&mut *popout)))
            || (topbar_redo
                && redo_history(&history, tabs, workspace, zoom_focus, Some(&mut *popout)));
        if changed {
            outcome.changed = true;
            pui.page_input = None;
            pui.open_menu = None;
        }

        let mut status_action: Option<ViewerAction> = None;
        let mut status_unfocus = false;
        let status_active = popout.active;
        let status_display = status_active.map(|id| display_tab_id(tabs, id, *zoom_focus));
        let status_nav_doc = status_active.and_then(|id| tab_doc(tabs, id));
        let status_scroll_menu_open = &mut pui.scroll_menu_open;
        let bottom = egui::Panel::bottom(Id::unique(("jpdf-popout-status", popout.id)))
            .exact_size(metrics::STATUSBAR_HEIGHT)
            .frame(Frame::NONE.fill(pal.surface).inner_margin(Margin::same(0)))
            .show(ui, |ui| {
                if let Some(tab_id) = status_display
                    && let Some(tab) = tabs.get(&tab_id)
                {
                    let result =
                        JpdfApp::statusbar_ui(ui, pal, &tab.viewer, status_scroll_menu_open);
                    status_action = result.action;
                    status_unfocus = result.unfocus;
                }
            });
        if status_unfocus {
            let before = *zoom_focus;
            *zoom_focus = None;
            if *zoom_focus != before {
                selection_interaction = true;
            }
        }
        if let Some(action) = status_action {
            let focus = popout_action_focus(popout, *zoom_focus);
            let visible = popout_visible_tabs(popout);
            apply_viewer_action_to_tabs_scoped(
                tabs,
                focus,
                action,
                status_nav_doc.as_ref(),
                Some(&visible),
                Some(&history),
            );
        }

        let mut rail_result: Option<RailResult> = None;
        let rail = egui::Panel::left(Id::unique(("jpdf-popout-rail", popout.id)))
            .exact_size(metrics::RAIL_WIDTH)
            .frame(Frame::NONE.fill(pal.surface).inner_margin(Margin::same(0)))
            .show(ui, |ui| {
                if let Some(tab_id) = popout.active
                    && let Some(tab) = tabs.get_mut(&tab_id)
                {
                    rail_result = Some(JpdfApp::rail_ui(
                        ui,
                        pal,
                        &mut tab.viewer,
                        multiple_bookmarks,
                        &mut pui.bookmark_drag,
                        ai_available,
                    ));
                }
            });
        if let Some(result) = rail_result {
            if result.unfocus {
                let before = *zoom_focus;
                *zoom_focus = None;
                if *zoom_focus != before {
                    selection_interaction = true;
                }
            }
            if result.open_ai
                && let Some(doc) = popout.active.and_then(|id| tab_doc(tabs, id))
            {
                let doc = doc.borrow();
                outcome.open_ai = Some((doc.path.clone(), doc.title.clone()));
            }
            if let Some(action) = result.action {
                let focus = popout_action_focus(popout, *zoom_focus);
                let nav_doc = popout.active.and_then(|id| tab_doc(tabs, id));
                let visible = popout_visible_tabs(popout);
                apply_viewer_action_to_tabs_scoped(
                    tabs,
                    focus,
                    action,
                    nav_doc.as_ref(),
                    Some(&visible),
                    Some(&history),
                );
            }
        }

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
        let zoom_input = ctx.input(|i| i.zoom_delta());
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(pal.desk).inner_margin(Margin::same(0)))
            .show(ui, |ui| {
                let stage_rect = ui.max_rect();
                if ui.input(|i| i.pointer.any_pressed())
                    && ui
                        .input(|i| i.pointer.latest_pos())
                        .is_some_and(|pos| stage_rect.contains(pos))
                {
                    let before = *zoom_focus;
                    *zoom_focus = popout.active;
                    if *zoom_focus != before {
                        selection_interaction = true;
                    }
                }
                if let Some(tab_id) = popout.active
                    && let Some(tab) = tabs.get_mut(&tab_id)
                {
                    if selection_interaction && !structural_change {
                        let after = SelectionSnapshot::capture(
                            workspace,
                            *zoom_focus,
                            Some((popout.id, popout.active)),
                        );
                        history
                            .borrow_mut()
                            .record_selection(selection_before.clone(), after);
                        selection_interaction = false;
                    }
                    let allow = *zoom_focus == Some(tab_id);
                    let before_zoom = tab.viewer.zoom;
                    let before_view = (allow && (zoom_input - 1.0).abs() > 0.0005)
                        .then(|| tab.viewer.view_snapshot());
                    let handled = tab.viewer.stage_ui(ui, pal, &[], allow, &[]);
                    if allow
                        && let Some(before_view) = before_view
                        && tab.viewer.zoom != before_zoom
                    {
                        let after_view = tab.viewer.view_snapshot();
                        history.borrow_mut().record_view(
                            UndoCategory::Zoom,
                            vec![ViewChange {
                                tab: tab_id,
                                before: before_view,
                                after: after_view,
                            }],
                            true,
                        );
                    }
                    if allow && handled {
                        focused_stage_drawn = true;
                    }
                } else if selection_interaction && !structural_change {
                    let after = SelectionSnapshot::capture(
                        workspace,
                        *zoom_focus,
                        Some((popout.id, popout.active)),
                    );
                    history
                        .borrow_mut()
                        .record_selection(selection_before.clone(), after);
                    selection_interaction = false;
                }
            });
        if (zoom_input - 1.0).abs() > 0.0005 && !focused_stage_drawn {
            let focus = popout_action_focus(popout, *zoom_focus);
            let visible = popout_visible_tabs(popout);
            apply_zoom_factor_to_tabs_scoped(
                tabs,
                focus,
                Some(&visible),
                zoom_input,
                Some(&history),
            );
        }

        if pui.bookmark_drag
            && let Some(pos) = ctx.pointer_latest_pos()
        {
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

impl JpdfApp {
    fn ai_popout_window_ui(
        &mut self,
        ui: &mut Ui,
        pal: &Palette,
        popout: &mut Popout,
        _pui: &mut PopoutUi,
        outcome: &mut PopoutOutcome,
    ) {
        let ctx = ui.ctx().clone();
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
        popout
            .tabs
            .retain(|tab| self.tabs.contains_key(tab) || self.ai_tabs.contains_key(tab));
        popout.normalize();
        if popout.tabs.is_empty() {
            outcome.close_requested = true;
            return;
        }
        let selection_before = SelectionSnapshot::capture(
            &self.workspace,
            self.zoom_focus,
            Some((popout.id, popout.active)),
        );
        let mut selection_interaction = false;
        let mut activate = None;
        let mut close = None;
        let mut empty_clicked = false;
        egui::Panel::top(Id::unique(("jpdf-ai-popout-tabs", popout.id)))
            .exact_size(metrics::TABSTRIP_HEIGHT)
            .frame(Frame::NONE.fill(pal.surface).inner_margin(Margin::same(0)))
            .show(ui, |ui| {
                let rect = ui.max_rect();
                let entries = self.tab_entries(&popout.tabs);
                let accent_active = self
                    .zoom_focus
                    .is_some_and(|focus| popout.active == Some(focus));
                let out = tabstrip_paint(
                    ui,
                    pal,
                    rect,
                    &entries,
                    popout.active,
                    accent_active,
                    false,
                    false,
                    None,
                    true,
                    Id::unique(("jpdf-ai-popout-strip", popout.id)),
                );
                activate = out.activate;
                close = out.close;
                empty_clicked = out.empty_clicked;
            });
        if empty_clicked {
            let before = self.zoom_focus;
            self.zoom_focus = popout.active.or(self.zoom_focus);
            if self.zoom_focus != before {
                selection_interaction = true;
            }
        }
        if let Some(tab) = activate {
            popout.active = Some(tab);
            self.zoom_focus = Some(tab);
            outcome.changed = true;
            selection_interaction = true;
        }
        if selection_interaction {
            let after = SelectionSnapshot::capture(
                &self.workspace,
                self.zoom_focus,
                Some((popout.id, popout.active)),
            );
            self.history
                .borrow_mut()
                .record_selection(selection_before, after);
        }
        if let Some(tab) = close
            && !self.is_main_tab_id(tab)
        {
            self.close_tab(tab);
            outcome.changed = true;
            popout
                .tabs
                .retain(|tab| self.tabs.contains_key(tab) || self.ai_tabs.contains_key(tab));
            popout.normalize();
            if popout.tabs.is_empty() {
                outcome.close_requested = true;
                return;
            }
        }
        let Some(active) = popout.active else {
            outcome.close_requested = true;
            return;
        };
        if !self.ai_tabs.contains_key(&active) {
            return;
        }
        let lightbox_open = self.ai_image_lightbox_in_popout(popout.id);
        let dropped: Vec<PathBuf> = if lightbox_open {
            Vec::new()
        } else {
            ctx.input(|i| {
                i.raw
                    .dropped_files
                    .iter()
                    .filter(|file| !file.path().as_os_str().is_empty())
                    .map(|file| file.path().to_path_buf())
                    .collect()
            })
        };
        if !dropped.is_empty() {
            self.ai_attach_files_to_tab(active, &dropped);
        }
        if !lightbox_open
            && let Some(cmd) = JpdfApp::consume_ai_scroll_shortcuts(&ctx)
            && let Some(tab) = self.ai_tabs.get_mut(&active)
        {
            tab.scroll_command = Some(cmd);
        }
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(pal.desk).inner_margin(Margin::same(0)))
            .show(ui, |ui| {
                let zoom_input = if lightbox_open {
                    1.0
                } else {
                    ui.input(|i| i.zoom_delta())
                };
                if (zoom_input - 1.0).abs() > 0.0005 {
                    let mut changed = false;
                    if let Some(tab) = self.ai_tabs.get_mut(&active) {
                        let next = ai_zoom_factor(tab.zoom, zoom_input);
                        if (next - tab.zoom).abs() > 0.0005 {
                            tab.zoom = next;
                            changed = true;
                        }
                    }
                    if changed {
                        self.workspace_dirty = true;
                    }
                }
                self.ai_stage_ui(ui, pal, active, Some(popout.id));
            });
        if self.ai_image_lightbox_in_popout(popout.id) {
            self.ai_image_lightbox_ui(&ctx, pal);
        }
    }

    // ---------------------------------------------------------------------
    // AI state, providers and conversations
    // ---------------------------------------------------------------------

    fn ai_refresh_state_from_store(&mut self) {
        match self.ai_store.load() {
            Ok(secrets) => {
                self.ai_state.secrets_loaded = true;
                self.ai_state.profiles = secrets
                    .profiles
                    .iter()
                    .map(|profile| AiProfileSummary {
                        id: profile.id.clone(),
                        display_label: profile.display_label(),
                        status: profile.status,
                        sharing: profile.sharing_enabled(),
                    })
                    .collect();
                self.ai_state.active_profile = secrets.active_profile.clone();
                self.ai_state.go_key_set = secrets
                    .go_api_key
                    .as_deref()
                    .is_some_and(|key| !key.trim().is_empty());
                self.ai_state.chatgpt_notice_seen = secrets.chatgpt_plan_notice_seen;
            }
            Err(error) => {
                self.ai_state.secrets_loaded = true;
                self.ai_state.profiles.clear();
                self.ai_state.active_profile = None;
                self.ai_state.go_key_set = false;
                self.ai_state.models_error = Some(error);
            }
        }
    }

    fn ai_ensure_loaded(&mut self, ctx: &egui::Context) {
        if !self.ai_state.secrets_loaded {
            self.ai_refresh_state_from_store();
        }
        if !self.ai_state.models_loaded && !self.ai_state.models_loading {
            self.ai_refresh_models(ctx);
        }
    }

    fn ai_refresh_models(&mut self, ctx: &egui::Context) {
        self.ai_state.models_generation = self.ai_state.models_generation.wrapping_add(1);
        let generation = self.ai_state.models_generation;
        self.ai_state.models_loading = true;
        self.ai_state.models_loaded = false;
        self.ai_state.models_error = None;
        self.ai_state.chatgpt_models_error = None;
        self.ai_state.go_models_error = None;
        self.ai_state.go_usage_loading = true;
        self.ai_state.go_usage_error = None;
        let store = self.ai_store.clone();
        let tx = self.ai_bg_tx.clone();
        let wake = ctx.clone();
        let _ = std::thread::Builder::new()
            .name("jpdf-ai-models".to_string())
            .spawn(move || {
                let secrets = match store.load() {
                    Ok(secrets) => secrets,
                    Err(error) => {
                        let _ = tx.send(AiUiEvent::ModelsLoaded {
                            generation,
                            chatgpt: Err(error.clone()),
                            go: Err(error),
                            chatgpt_connected: false,
                            go_connected: false,
                            go_usage: None,
                        });
                        wake.request_repaint();
                        return;
                    }
                };
                let mut chatgpt_connected = false;
                let mut chatgpt = Ok(Vec::new());
                if let Some(profile) = secrets.active_profile()
                    && profile.sharing_enabled()
                {
                    chatgpt_connected = true;
                    chatgpt = (|| -> Result<Vec<ModelInfo>, String> {
                        let endpoints = chatgpt::ChatGptEndpoints::production()?;
                        let token = chatgpt::access_token(&store)?;
                        chatgpt::list_models(&endpoints, &token)
                    })();
                }
                let mut go_connected = false;
                let mut go = Ok(Vec::new());
                let mut go_usage = None;
                if let Some(key) = secrets
                    .go_api_key
                    .as_deref()
                    .filter(|key| !key.trim().is_empty())
                {
                    go_connected = true;
                    go = go_provider::list_models(key);
                    go_usage = Some(go_provider::usage(key));
                }
                let _ = tx.send(AiUiEvent::ModelsLoaded {
                    generation,
                    chatgpt,
                    go,
                    chatgpt_connected,
                    go_connected,
                    go_usage,
                });
                wake.request_repaint();
            });
    }

    fn ai_provider_ready(&self, provider: ProviderId) -> bool {
        match provider {
            ProviderId::ChatGpt => self
                .ai_state
                .active_summary()
                .is_some_and(|profile| profile.sharing),
            ProviderId::OpenCodeGo => self.ai_state.go_key_set,
        }
    }

    fn ai_model_info(&self, provider: ProviderId, model: &str) -> Option<&ModelInfo> {
        self.ai_state
            .models
            .iter()
            .find(|info| info.provider == provider && info.id == model)
    }

    fn ai_default_selection(&self) -> ModelSelection {
        let settings_provider = ProviderId::parse(&self.settings.ai_default_provider);
        if let Some(provider) = settings_provider
            && self.ai_provider_ready(provider)
        {
            let configured = &self.settings.ai_default_model;
            if !configured.is_empty()
                && ai_model_enabled(&self.settings, provider, configured)
                && (self.ai_state.models.is_empty()
                    || self
                        .ai_state
                        .models
                        .iter()
                        .any(|info| info.provider == provider && info.id == *configured))
            {
                return ModelSelection {
                    provider,
                    model: configured.clone(),
                };
            }
            if let Some(info) = self.ai_state.models.iter().find(|info| {
                info.provider == provider
                    && ai_model_enabled(&self.settings, info.provider, &info.id)
            }) {
                return info.selection();
            }
        }
        if let Some(info) = self.ai_state.models.iter().find(|info| {
            self.ai_provider_ready(info.provider)
                && ai_model_enabled(&self.settings, info.provider, &info.id)
        }) {
            return info.selection();
        }
        ModelSelection {
            provider: settings_provider.unwrap_or(ProviderId::ChatGpt),
            model: self.settings.ai_default_model.clone(),
        }
    }

    fn ai_pick_models_for_empty_tabs(&mut self) {
        let default = self.ai_default_selection();
        let chatgpt_ready = self.ai_provider_ready(ProviderId::ChatGpt);
        let go_ready = self.ai_provider_ready(ProviderId::OpenCodeGo);
        let provider_ready = |provider: ProviderId| match provider {
            ProviderId::ChatGpt => chatgpt_ready,
            ProviderId::OpenCodeGo => go_ready,
        };
        let fallback = self
            .ai_state
            .models
            .iter()
            .find(|info| {
                provider_ready(info.provider)
                    && ai_model_enabled(&self.settings, info.provider, &info.id)
            })
            .map(ModelInfo::selection);
        let mut updates = Vec::new();
        let settings = &self.settings;
        let models = &self.ai_state.models;
        for (tab_id, tab) in self.ai_tabs.iter_mut() {
            if !tab.model.is_empty() {
                continue;
            }
            let choice =
                if provider_ready(default.provider)
                    && !default.model.is_empty()
                    && ai_model_enabled(&self.settings, default.provider, &default.model)
                    && (self.ai_state.models.is_empty()
                        || self.ai_state.models.iter().any(|info| {
                            info.provider == default.provider && info.id == default.model
                        }))
                {
                    Some(default.clone())
                } else {
                    fallback.clone()
                };
            if let Some(choice) = choice {
                let effort = ai_resolve_effort_for_model(
                    settings,
                    models,
                    choice.provider,
                    &choice.model,
                    &tab.effort,
                );
                tab.provider = choice.provider;
                tab.model = choice.model.clone();
                tab.effort = effort.clone();
                updates.push((*tab_id, tab.conversation_id.clone(), choice, effort));
            }
        }
        for (_, conversation_id, choice, effort) in updates {
            let now = util::now_unix_secs();
            let _ = self.storage.set_ai_conversation_model(
                &conversation_id,
                choice.provider.as_str(),
                &choice.model,
                now,
            );
            let _ = self
                .storage
                .set_ai_conversation_effort(&conversation_id, &effort, now);
        }
    }

    fn ai_handle_ui_event(&mut self, ctx: &egui::Context, event: AiUiEvent) {
        match event {
            AiUiEvent::ModelsLoaded {
                generation,
                chatgpt,
                go,
                chatgpt_connected,
                go_connected,
                go_usage,
            } => {
                if generation != self.ai_state.models_generation {
                    return;
                }
                self.ai_state.models_loading = false;
                self.ai_state.models_loaded = true;
                let mut models = Vec::new();
                let mut errors = Vec::new();
                let mut chatgpt_error = None;
                let mut go_error = None;
                match chatgpt {
                    Ok(list) => models.extend(list),
                    Err(error) => {
                        if chatgpt_connected {
                            errors.push(format!("ChatGPT models: {error}"));
                            chatgpt_error = Some(error);
                        }
                    }
                }
                match go {
                    Ok(list) => models.extend(list),
                    Err(error) => {
                        if go_connected {
                            errors.push(format!("OpenCode Go models: {error}"));
                            go_error = Some(error);
                        }
                    }
                }
                self.ai_state.models = models;
                self.ai_state.chatgpt_models_error = chatgpt_error;
                self.ai_state.go_models_error = go_error;
                self.ai_state.models_error = if errors.is_empty() {
                    None
                } else {
                    Some(errors.join(" "))
                };
                self.ai_state.go_usage_loading = false;
                if go_connected {
                    match go_usage {
                        Some(Ok(usage)) => {
                            self.ai_state.go_usage = Some(usage);
                            self.ai_state.go_usage_error = None;
                        }
                        Some(Err(error)) => {
                            self.ai_state.go_usage_error = Some(error);
                        }
                        None => {}
                    }
                } else {
                    self.ai_state.go_usage = None;
                    self.ai_state.go_usage_error = None;
                }
                self.ai_pick_models_for_empty_tabs();
            }
            AiUiEvent::SignInFinished {
                label,
                sharing,
                error,
                cancelled,
            } => {
                self.ai_state.sign_in_pending = None;
                if cancelled {
                    self.ai_state.sign_in_error = None;
                } else if let Some(error) = error {
                    self.ai_state.sign_in_error = Some(error);
                } else {
                    self.ai_state.sign_in_error = None;
                    let notice_seen = self.ai_state.chatgpt_notice_seen;
                    self.ai_refresh_state_from_store();
                    if sharing && !notice_seen {
                        self.ai_notice_modal = true;
                    }
                    self.ai_state.models_loaded = false;
                    self.ai_refresh_models(ctx);
                    if !label.is_empty() {
                        self.set_toast(format!("Connected {label}"));
                    }
                }
            }
            AiUiEvent::DisconnectFinished {
                profile_id,
                warning,
                error,
            } => {
                self.ai_state.disconnect_busy = false;
                self.ai_disconnect_dialog = None;
                if let Some(error) = error {
                    self.set_toast(error);
                } else if let Some(warning) = warning {
                    self.set_toast(warning);
                }
                let _ = profile_id;
                self.ai_refresh_state_from_store();
                self.ai_state.models_loaded = false;
                self.ai_refresh_models(ctx);
            }
            AiUiEvent::GoKeyChecked { key, result } => {
                self.ai_state.go_key_busy = false;
                match result {
                    Ok(_) => {
                        let saved = self.ai_store.update(|secrets| {
                            secrets.go_api_key = Some(key.clone());
                            Ok(())
                        });
                        if let Err(error) = saved {
                            self.ai_state.go_key_error = Some(error);
                        } else {
                            self.ai_state.go_key_error = None;
                            self.ai_state.go_key_input.clear();
                            self.ai_refresh_state_from_store();
                            self.ai_state.models_loaded = false;
                            self.ai_refresh_models(ctx);
                        }
                    }
                    Err(error) => {
                        self.ai_state.go_key_error = Some(error);
                    }
                }
            }
        }
    }

    fn ai_start_chatgpt_sign_in(
        &mut self,
        ctx: &egui::Context,
        profile_id: Option<String>,
        new_profile: bool,
        reconsent: bool,
    ) {
        if self.ai_state.sign_in_pending.is_some() {
            return;
        }
        let cancel = CancelToken::new();
        self.ai_state.sign_in_pending = Some(cancel.clone());
        self.ai_state.sign_in_error = None;
        let store = self.ai_store.clone();
        let tx = self.ai_bg_tx.clone();
        let wake = ctx.clone();
        let _ = std::thread::Builder::new()
            .name("jpdf-ai-signin".to_string())
            .spawn(move || {
                let options = chatgpt::SignInOptions {
                    profile_id,
                    new_profile,
                    reconsent,
                };
                let event = match chatgpt::sign_in(&store, options, &cancel) {
                    Ok(profile) => AiUiEvent::SignInFinished {
                        label: profile.display_label(),
                        sharing: profile.sharing_enabled(),
                        error: None,
                        cancelled: false,
                    },
                    Err(error) => {
                        let cancelled = error.to_ascii_lowercase().contains("cancelled");
                        AiUiEvent::SignInFinished {
                            label: String::new(),
                            sharing: false,
                            error: if cancelled { None } else { Some(error) },
                            cancelled,
                        }
                    }
                };
                let _ = tx.send(event);
                wake.request_repaint();
            });
    }

    fn ai_disconnect_chatgpt(&mut self, ctx: &egui::Context, profile_id: Option<String>) {
        if self.ai_state.disconnect_busy {
            return;
        }
        self.ai_state.disconnect_busy = true;
        self.ai_disconnect_dialog = None;
        let store = self.ai_store.clone();
        let tx = self.ai_bg_tx.clone();
        let wake = ctx.clone();
        let id = profile_id.or_else(|| self.ai_state.active_profile.clone());
        let _ = std::thread::Builder::new()
            .name("jpdf-ai-disconnect".to_string())
            .spawn(move || {
                let profile_id = id.clone().unwrap_or_default();
                let event = match chatgpt::disconnect(&store, id.as_deref()) {
                    Ok(warning) => AiUiEvent::DisconnectFinished {
                        profile_id,
                        warning,
                        error: None,
                    },
                    Err(error) => AiUiEvent::DisconnectFinished {
                        profile_id,
                        warning: None,
                        error: Some(error),
                    },
                };
                let _ = tx.send(event);
                wake.request_repaint();
            });
    }

    fn ai_disconnect_go(&mut self, ctx: &egui::Context) {
        self.ai_state.go_key_error = None;
        let cleared = self.ai_store.update(|secrets| {
            secrets.go_api_key = None;
            Ok(())
        });
        if let Err(error) = cleared {
            self.ai_state.go_key_error = Some(error);
            return;
        }
        self.ai_state.go_key_input.clear();
        self.ai_refresh_state_from_store();
        self.ai_state.models_loaded = false;
        self.ai_refresh_models(ctx);
    }

    fn ai_connect_go(&mut self, ctx: &egui::Context, key: String) {
        let key = key.trim().to_string();
        if key.is_empty() {
            self.ai_state.go_key_error = Some("Enter an OpenCode Go API key.".to_string());
            return;
        }
        if self.ai_state.go_key_busy {
            return;
        }
        self.ai_state.go_key_busy = true;
        self.ai_state.go_key_error = None;
        let tx = self.ai_bg_tx.clone();
        let wake = ctx.clone();
        let _ = std::thread::Builder::new()
            .name("jpdf-ai-go-key".to_string())
            .spawn(move || {
                let result = (|| -> Result<(Vec<ModelInfo>, GoUsage), String> {
                    let models = go_provider::list_models(&key)?;
                    let usage = go_provider::usage(&key)?;
                    Ok((models, usage))
                })();
                let _ = tx.send(AiUiEvent::GoKeyChecked { key, result });
                wake.request_repaint();
            });
    }

    fn ai_create_draft_tab(&mut self, book_path: &str, book_title: &str) -> Option<AiTab> {
        let id = format!("conv-{}", util::random_uuid_v4().ok()?);
        let session_id = responses::generate_session_id().unwrap_or_else(|_| format!("ses_{}", id));
        let selection = self.ai_default_selection();
        let effort = ai_default_effort_for(
            &self.settings,
            &self.ai_state.models,
            selection.provider,
            &selection.model,
        );
        let now = util::now_unix_secs();
        let record = AiConversationRecord {
            id,
            book_path: book_path.to_string(),
            book_title: book_title.to_string(),
            title: "New chat".to_string(),
            provider: selection.provider.as_str().to_string(),
            model: selection.model,
            effort,
            session_id,
            created_at: now,
            updated_at: now,
        };
        let mut tab = AiTab::from_record(&record, Vec::new());
        tab.saved = false;
        Some(tab)
    }

    /// Insert an AI tab into its own side-by-side pane: reuse an existing pane
    /// that holds only AI tabs, otherwise split the active pane to the right.
    fn ai_insert_tab_in_own_pane(&mut self, tab: AiTab) -> TabId {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.ai_tabs.insert(id, tab);
        if self.workspace.is_empty() {
            let pane = self.next_pane_id;
            self.next_pane_id += 1;
            self.workspace.set_root_pane(pane, id);
        } else {
            let ai_pane = self
                .workspace
                .panes
                .iter()
                .find(|(_, pane)| {
                    !pane.tabs.is_empty()
                        && pane
                            .tabs
                            .iter()
                            .all(|tab_id| self.ai_tabs.contains_key(tab_id))
                })
                .map(|(pane_id, _)| *pane_id);
            if let Some(pane) = ai_pane {
                self.workspace.add_tab(pane, id, None);
            } else {
                let target = self
                    .workspace
                    .active_pane()
                    .or_else(|| self.workspace.panes.keys().next().copied());
                let mut placed = false;
                if let Some(target) = target {
                    let new_pane = self.next_pane_id;
                    if self
                        .workspace
                        .split_pane(target, DropZone::Right, new_pane)
                        .is_some()
                    {
                        self.next_pane_id += 1;
                        placed = self.workspace.add_tab(new_pane, id, None);
                    }
                    if !placed {
                        placed = self.workspace.add_tab(target, id, None);
                    }
                }
                if !placed {
                    let pane = self.next_pane_id;
                    self.next_pane_id += 1;
                    self.workspace.set_root_pane(pane, id);
                }
            }
        }
        self.zoom_focus = Some(id);
        self.show_library = false;
        self.home_page = HomePage::Library;
        self.workspace_dirty = true;
        id
    }

    /// Move an existing AI tab out of a pane shared with PDF tabs into its own
    /// pane on the right.
    fn ai_ensure_tab_in_own_pane(&mut self, tab_id: TabId) {
        let Some(crate::workspace::TabLocation::Pane(pane)) = self.workspace.locate_tab(tab_id)
        else {
            return;
        };
        let shared_with_pdf = self
            .workspace
            .pane(pane)
            .is_some_and(|pane| pane.tabs.iter().any(|id| self.tabs.contains_key(id)));
        if !shared_with_pdf {
            return;
        }
        let new_pane = self.next_pane_id;
        if self
            .workspace
            .split_with_tab(tab_id, pane, DropZone::Right, new_pane)
            .is_some()
        {
            self.next_pane_id += 1;
            self.workspace_dirty = true;
        }
    }

    fn ai_activate_tab(&mut self, tab_id: TabId) {
        match self.workspace.locate_tab(tab_id) {
            Some(crate::workspace::TabLocation::Pane(pane)) => {
                self.workspace.set_active_pane(pane);
                self.workspace.set_active_tab(pane, tab_id);
            }
            Some(crate::workspace::TabLocation::Popout(popout_id)) => {
                if let Some(popout) = self
                    .workspace
                    .popouts
                    .iter_mut()
                    .find(|popout| popout.id == popout_id)
                {
                    popout.active = Some(tab_id);
                }
            }
            None => return,
        }
        self.zoom_focus = Some(tab_id);
        self.show_library = false;
        self.home_page = HomePage::Library;
        self.after_tab_focus_change();
        self.workspace_dirty = true;
    }

    /// Open a fresh AI chat for a book. Existing conversations stay available
    /// through the Clock popover; only the tab-strip `+` duplicates a tab onto
    /// an existing conversation.
    fn ai_open_for_book(
        &mut self,
        ctx: &egui::Context,
        book_path: &str,
        book_title: &str,
        focus_composer: bool,
    ) -> Option<TabId> {
        self.ai_ensure_loaded(ctx);
        let tab = self.ai_create_draft_tab(book_path, book_title)?;
        let id = self.ai_insert_tab_in_own_pane(tab);
        if let Some(tab) = self.ai_tabs.get_mut(&id) {
            if focus_composer {
                tab.focus_composer_frames = 2;
            }
            tab.scroll_to_bottom = true;
        }
        Some(id)
    }

    fn ai_open_conversation_in_tab(
        &mut self,
        ctx: &egui::Context,
        target_tab: Option<TabId>,
        conversation_id: &str,
    ) {
        self.ai_ensure_loaded(ctx);
        if let Some(existing) = self
            .ai_tabs
            .iter()
            .find(|(_, tab)| tab.conversation_id == conversation_id)
            .map(|(id, _)| *id)
        {
            self.ai_ensure_tab_in_own_pane(existing);
            if Some(existing) != target_tab {
                self.ai_activate_tab(existing);
                return;
            }
            self.ai_activate_tab(existing);
            if let Some(tab) = self.ai_tabs.get_mut(&existing) {
                tab.focus_composer_frames = 2;
            }
            return;
        }
        let Some(record) = self.storage.ai_conversation(conversation_id) else {
            self.set_toast("That conversation could not be found.".to_string());
            return;
        };
        self.ai_load_workflow_states(conversation_id);
        self.ai_load_mark_proposals(conversation_id);
        let history = self.storage.load_ai_conversation_state(conversation_id);
        let tab = AiTab::from_record(&record, history);
        if let Some(tab_id) = target_tab {
            let Some(existing) = self.ai_tabs.get(&tab_id) else {
                return;
            };
            if existing.running() {
                self.set_toast("Finish or stop the current response first.".to_string());
                return;
            }
            let old_conversation = existing.conversation_id.clone();
            self.ai_tabs.insert(tab_id, tab);
            if old_conversation != conversation_id
                && !self
                    .ai_tabs
                    .values()
                    .any(|other| other.conversation_id == old_conversation)
            {
                self.ai_unspawn_pending_marks(&old_conversation);
            }
            self.zoom_focus = Some(tab_id);
            self.workspace_dirty = true;
            if let Some(tab) = self.ai_tabs.get_mut(&tab_id) {
                tab.focus_composer_frames = 2;
            }
        } else {
            let id = self.ai_insert_tab_in_own_pane(tab);
            if let Some(tab) = self.ai_tabs.get_mut(&id) {
                tab.focus_composer_frames = 2;
            }
        }
    }

    /// Start a fresh draft conversation in an existing AI tab, like switching
    /// conversations from the Clock popover. Keeps the tab, pane and split.
    fn ai_new_chat_in_tab(&mut self, ctx: &egui::Context, tab_id: TabId) {
        self.ai_ensure_loaded(ctx);
        let Some(existing) = self.ai_tabs.get(&tab_id) else {
            return;
        };
        if existing.running() {
            self.set_toast("Finish or stop the current response first.".to_string());
            return;
        }
        let book_path = existing.book_path.clone();
        let book_title = existing.book_title.clone();
        let old_conversation = existing.conversation_id.clone();
        let Some(mut tab) = self.ai_create_draft_tab(&book_path, &book_title) else {
            return;
        };
        tab.focus_composer_frames = 2;
        tab.scroll_to_bottom = true;
        self.ai_tabs.insert(tab_id, tab);
        if !self
            .ai_tabs
            .values()
            .any(|other| other.conversation_id == old_conversation)
        {
            self.ai_unspawn_pending_marks(&old_conversation);
        }
        self.zoom_focus = Some(tab_id);
        self.workspace_dirty = true;
    }

    /// Tab-strip `+` on an AI tab: open a fresh draft conversation in a new AI
    /// tab right after the source tab in the same pane.
    fn ai_new_chat_tab_in_pane(&mut self, source_id: TabId) -> Option<TabId> {
        let (book_path, book_title) = {
            let source = self.ai_tabs.get(&source_id)?;
            (source.book_path.clone(), source.book_title.clone())
        };
        let mut tab = self.ai_create_draft_tab(&book_path, &book_title)?;
        tab.focus_composer_frames = 2;
        tab.scroll_to_bottom = true;
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.ai_tabs.insert(id, tab);
        let placed = if let Some(pane) = self.workspace.pane_for_tab(source_id) {
            let index = self
                .workspace
                .pane(pane)
                .and_then(|pane| pane.tabs.iter().position(|t| *t == source_id))
                .map(|index| index + 1);
            self.workspace.add_tab(pane, id, index)
        } else {
            false
        };
        if !placed {
            let tab = self.ai_tabs.remove(&id)?;
            return Some(self.ai_insert_tab_in_own_pane(tab));
        }
        self.zoom_focus = Some(id);
        self.show_library = false;
        self.home_page = HomePage::Library;
        self.workspace_dirty = true;
        Some(id)
    }

    fn ai_rename_conversation(&mut self, id: &str, title: &str) {
        let title = title.trim();
        if title.is_empty() {
            return;
        }
        let title: String = title.chars().take(100).collect();
        let now = util::now_unix_secs();
        if let Err(error) = self.storage.rename_ai_conversation(id, &title, now) {
            self.set_toast(format!("Couldn't rename the conversation: {error}"));
            return;
        }
        for tab in self.ai_tabs.values_mut() {
            if tab.conversation_id == id {
                tab.title = title.clone();
            }
            tab.conv_popover.results = None;
        }
        self.workspace_dirty = true;
    }

    fn ai_delete_conversation(&mut self, id: &str) {
        if let Err(error) = self.storage.delete_ai_conversation(id) {
            self.set_toast(format!("Couldn't delete the conversation: {error}"));
            return;
        }
        self.ai_drop_conversation_workflows(id);
        self.ai_abandon_mark_proposals(id);
        self.ai_mark_proposals.remove(id);
        self.ai_mark_proposals_loaded.remove(id);
        let tab_ids: Vec<TabId> = self
            .ai_tabs
            .iter()
            .filter(|(_, tab)| tab.conversation_id == id)
            .map(|(tab_id, _)| *tab_id)
            .collect();
        for tab_id in tab_ids {
            self.close_tab(tab_id);
        }
        for tab in self.ai_tabs.values_mut() {
            tab.conv_popover.results = None;
        }
        if self
            .ai_rename_dialog
            .as_ref()
            .is_some_and(|(dialog_id, _)| dialog_id == id)
        {
            self.ai_rename_dialog = None;
        }
        if self
            .ai_delete_dialog
            .as_ref()
            .is_some_and(|record| record.id == id)
        {
            self.ai_delete_dialog = None;
        }
        self.workspace_dirty = true;
    }

    fn ai_set_tab_model(&mut self, _ctx: &egui::Context, tab_id: TabId, selection: ModelSelection) {
        let Some(tab) = self.ai_tabs.get(&tab_id) else {
            return;
        };
        if tab.user_running() {
            return;
        }
        let conversation_id = tab.conversation_id.clone();
        let saved = tab.saved;
        if self
            .ai_tabs
            .values()
            .any(|tab| tab.conversation_id == conversation_id && tab.user_running())
        {
            return;
        }
        let effort = ai_resolve_effort_for_model(
            &self.settings,
            &self.ai_state.models,
            selection.provider,
            &selection.model,
            &tab.effort,
        );
        for tab in self
            .ai_tabs
            .values_mut()
            .filter(|tab| tab.conversation_id == conversation_id)
        {
            tab.provider = selection.provider;
            tab.model = selection.model.clone();
            tab.effort = effort.clone();
            tab.error = None;
            tab.error_usage_limit = false;
        }
        if saved || self.storage.ai_conversation(&conversation_id).is_some() {
            let now = util::now_unix_secs();
            let _ = self.storage.set_ai_conversation_model(
                &conversation_id,
                selection.provider.as_str(),
                &selection.model,
                now,
            );
            let _ = self
                .storage
                .set_ai_conversation_effort(&conversation_id, &effort, now);
        }
        self.ai_cancel_quiz_prefetches_for_conversation(&conversation_id);
    }

    fn ai_set_tab_effort(&mut self, tab_id: TabId, effort: String) {
        let Some(tab) = self.ai_tabs.get(&tab_id) else {
            return;
        };
        if tab.user_running() {
            return;
        }
        let provider = tab.provider;
        let model = tab.model.clone();
        let valid = effort.is_empty()
            || ai_model_efforts(&self.ai_state.models, provider, &model)
                .is_some_and(|efforts| efforts.iter().any(|value| value == &effort));
        if !valid {
            return;
        }
        let conversation_id = tab.conversation_id.clone();
        let saved = tab.saved;
        if self
            .ai_tabs
            .values()
            .any(|tab| tab.conversation_id == conversation_id && tab.user_running())
        {
            return;
        }
        for tab in self
            .ai_tabs
            .values_mut()
            .filter(|tab| tab.conversation_id == conversation_id)
        {
            tab.effort = effort.clone();
        }
        if saved || self.storage.ai_conversation(&conversation_id).is_some() {
            let _ = self.storage.set_ai_conversation_effort(
                &conversation_id,
                &effort,
                util::now_unix_secs(),
            );
        }
        self.ai_cancel_quiz_prefetches_for_conversation(&conversation_id);
    }

    fn ai_persist_conversation(&self, conversation_id: &str) {
        let tab = self
            .ai_tabs
            .values()
            .find(|tab| tab.conversation_id == conversation_id);
        if let Some(tab) = tab
            && !tab.saved
        {
            return;
        }
        let history = match tab {
            Some(tab) => (*tab.history).clone(),
            None => self.storage.load_ai_conversation_state(conversation_id),
        };
        let _ = self.storage.save_ai_conversation_state(
            conversation_id,
            &history,
            util::now_unix_secs(),
        );
        self.ai_save_mark_proposals(conversation_id);
    }

    // ---------------------------------------------------------------------
    // AI mark proposals (Confirm AI Marks / Discard / View changes)
    // ---------------------------------------------------------------------

    fn ai_load_mark_proposals(&mut self, conversation_id: &str) {
        if !self
            .ai_mark_proposals_loaded
            .insert(conversation_id.to_string())
        {
            return;
        }
        let groups = self.storage.load_ai_mark_proposals(conversation_id);
        self.ai_mark_proposals
            .insert(conversation_id.to_string(), groups);
    }

    fn ai_save_mark_proposals(&self, conversation_id: &str) {
        if self.storage.ai_conversation(conversation_id).is_none() {
            return;
        }
        let groups = self
            .ai_mark_proposals
            .get(conversation_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let _ = self.storage.save_ai_mark_proposals(conversation_id, groups);
    }

    fn ai_set_mark_status(&mut self, conversation_id: &str, group_id: &str, status: AiMarkStatus) {
        if let Some(groups) = self.ai_mark_proposals.get_mut(conversation_id)
            && let Some(group) = groups.iter_mut().find(|group| group.id == group_id)
        {
            group.status = status;
        }
    }

    /// Register one AI-created highlight/note in the current turn's proposal
    /// group and spawn it immediately as a pending (unsaved) real mark.
    fn ai_record_mark_proposal(
        &mut self,
        conversation_id: &str,
        turn_id: u64,
        call_id: &str,
        document_path: &str,
        mark: Annotation,
    ) -> Result<(), String> {
        let Some(doc_rc) = self.documents.get(document_path).cloned() else {
            return Err("This book isn't open in a viewer right now.".to_string());
        };
        {
            let mut doc = doc_rc.borrow_mut();
            if !doc.annotations.iter().any(|a| a.id == mark.id)
                && !doc.add_pending_ai_annotation(mark.clone())
            {
                return Err(format!(
                    "Page {} has reached the maximum number of marks.",
                    mark.page
                ));
            }
        }
        let item = AiMarkProposalItem {
            document_path: document_path.to_string(),
            mark,
        };
        let key = (conversation_id.to_string(), turn_id);
        let existing_id = self.ai_mark_active_groups.get(&key).cloned();
        let groups = self
            .ai_mark_proposals
            .entry(conversation_id.to_string())
            .or_default();
        let mut group_id = None;
        if let Some(id) = existing_id
            && let Some(group) = groups
                .iter_mut()
                .find(|group| group.id == id && group.status == AiMarkStatus::Pending)
        {
            if !group.call_ids.iter().any(|existing| existing == call_id) {
                group.call_ids.push(call_id.to_string());
            }
            group.marks.push(item.clone());
            group_id = Some(group.id.clone());
        }
        let group_id = match group_id {
            Some(id) => id,
            None => {
                let id = format!(
                    "marks-{}",
                    util::random_uuid_v4().unwrap_or_else(|_| format!("{}", util::now_unix_secs()))
                );
                groups.push(AiMarkProposal {
                    id: id.clone(),
                    call_ids: vec![call_id.to_string()],
                    status: AiMarkStatus::Pending,
                    marks: vec![item],
                });
                self.ai_mark_active_groups.insert(key, id.clone());
                id
            }
        };
        self.ai_mark_spawned.insert(group_id);
        self.ai_save_mark_proposals(conversation_id);
        Ok(())
    }

    fn ai_spawn_mark_group(&mut self, group: &AiMarkProposal) -> Result<(), String> {
        let mut by_doc: Vec<(Rc<RefCell<Document>>, Vec<&Annotation>)> = Vec::new();
        for item in &group.marks {
            let Some(doc_rc) = self.documents.get(&item.document_path).cloned() else {
                return Err("Open the book to view these changes.".to_string());
            };
            if let Some((_, marks)) = by_doc.iter_mut().find(|(doc, _)| Rc::ptr_eq(doc, &doc_rc)) {
                marks.push(&item.mark);
            } else {
                by_doc.push((doc_rc, vec![&item.mark]));
            }
        }
        let mut added: Vec<(Rc<RefCell<Document>>, Vec<String>)> = Vec::new();
        for (doc_rc, marks) in by_doc {
            let mut doc = doc_rc.borrow_mut();
            let mut doc_added = Vec::new();
            for mark in marks {
                if doc.annotations.iter().any(|a| a.id == mark.id) {
                    continue;
                }
                if !doc.add_pending_ai_annotation(mark.clone()) {
                    for id in &doc_added {
                        doc.remove_ai_annotations_now(std::slice::from_ref(id));
                    }
                    let page = mark.page;
                    drop(doc);
                    for (prev_rc, ids) in &added {
                        prev_rc.borrow_mut().remove_ai_annotations_now(ids);
                    }
                    return Err(format!(
                        "Page {page} has reached the maximum number of marks."
                    ));
                }
                doc_added.push(mark.id.clone());
            }
            drop(doc);
            added.push((doc_rc, doc_added));
        }
        Ok(())
    }

    fn ai_unspawn_mark_group(&mut self, group_id: &str) {
        if !self.ai_mark_spawned.remove(group_id) {
            return;
        }
        let Some(group) = self
            .ai_mark_proposals
            .values()
            .flatten()
            .find(|group| group.id == group_id)
            .cloned()
        else {
            return;
        };
        for item in &group.marks {
            if let Some(doc_rc) = self.documents.get(&item.document_path) {
                doc_rc
                    .borrow_mut()
                    .remove_ai_annotations_now(std::slice::from_ref(&item.mark.id));
            }
        }
    }

    /// Unspawn every pending proposal of a conversation (when another turn
    /// starts, so the old row falls back to View changes).
    fn ai_unspawn_pending_marks(&mut self, conversation_id: &str) {
        let group_ids: Vec<String> = self
            .ai_mark_proposals
            .get(conversation_id)
            .into_iter()
            .flatten()
            .filter(|group| group.status == AiMarkStatus::Pending)
            .map(|group| group.id.clone())
            .collect();
        for group_id in group_ids {
            self.ai_unspawn_mark_group(&group_id);
        }
    }

    fn ai_abandon_mark_proposals(&mut self, conversation_id: &str) {
        let groups = self
            .ai_mark_proposals
            .get(conversation_id)
            .cloned()
            .unwrap_or_default();
        for group in groups {
            self.ai_unspawn_mark_group(&group.id);
        }
        self.ai_mark_active_groups
            .retain(|(conversation, _), _| conversation != conversation_id);
    }

    /// A closed document loses its in-memory pending marks, so mark any
    /// spawned proposals for that book as unspawned (View changes).
    fn ai_unspawn_doc_groups(&mut self, document_path: &str) {
        let group_ids: Vec<String> = self
            .ai_mark_proposals
            .values()
            .flatten()
            .filter(|group| {
                group.status == AiMarkStatus::Pending
                    && group
                        .marks
                        .iter()
                        .any(|item| item.document_path.eq_ignore_ascii_case(document_path))
            })
            .map(|group| group.id.clone())
            .collect();
        for group_id in group_ids {
            self.ai_mark_spawned.remove(&group_id);
        }
    }

    fn ai_confirm_mark_proposal(&mut self, conversation_id: &str, group: &AiMarkProposal) {
        let mut by_doc: Vec<(String, Vec<&Annotation>)> = Vec::new();
        for item in &group.marks {
            if let Some((_, marks)) = by_doc
                .iter_mut()
                .find(|(path, _)| path.eq_ignore_ascii_case(&item.document_path))
            {
                marks.push(&item.mark);
            } else {
                by_doc.push((item.document_path.clone(), vec![&item.mark]));
            }
        }
        for (path, _) in &by_doc {
            if !self.documents.contains_key(path) && self.storage.book_by_path(path).is_none() {
                self.set_toast("Open the book to confirm these marks.".to_string());
                return;
            }
        }
        for (path, marks) in by_doc {
            if let Some(doc_rc) = self.documents.get(&path).cloned() {
                let mut doc = doc_rc.borrow_mut();
                for mark in marks {
                    if !doc.annotations.iter().any(|a| a.id == mark.id)
                        && !doc.add_annotation(mark.clone())
                    {
                        let page = mark.page;
                        drop(doc);
                        self.set_toast(format!(
                            "Page {page} has reached the maximum number of marks."
                        ));
                        return;
                    }
                }
                let ids = group.mark_ids_for_document(&path);
                doc.confirm_ai_annotations(&ids);
            } else if let Some(book) = self.storage.book_by_path(&path) {
                let mut all = self.storage.annotations_for_book(book.id);
                let mut changed_pages = HashSet::new();
                for mark in marks {
                    if !all.iter().any(|existing| existing.id == mark.id) {
                        all.push(mark.clone());
                        changed_pages.insert(mark.page);
                    }
                }
                for page in changed_pages {
                    let page_marks: Vec<Annotation> = all
                        .iter()
                        .filter(|mark| mark.page == page)
                        .cloned()
                        .collect();
                    if let Err(error) =
                        self.storage
                            .replace_page_annotations(book.id, page, &page_marks)
                    {
                        self.set_toast(format!("Couldn't save the AI marks: {error}"));
                        return;
                    }
                }
            }
        }
        self.ai_mark_spawned.remove(&group.id);
        self.ai_set_mark_status(conversation_id, &group.id, AiMarkStatus::Confirmed);
        self.ai_save_mark_proposals(conversation_id);
    }

    fn ai_discard_mark_proposal(&mut self, conversation_id: &str, group: &AiMarkProposal) {
        let mut by_doc: Vec<(String, Vec<String>)> = Vec::new();
        for item in &group.marks {
            if let Some((_, ids)) = by_doc
                .iter_mut()
                .find(|(path, _)| path.eq_ignore_ascii_case(&item.document_path))
            {
                ids.push(item.mark.id.clone());
            } else {
                by_doc.push((item.document_path.clone(), vec![item.mark.id.clone()]));
            }
        }
        for (path, ids) in by_doc {
            if let Some(doc_rc) = self.documents.get(&path).cloned() {
                doc_rc.borrow_mut().remove_ai_annotations(&ids);
            } else if let Some(book) = self.storage.book_by_path(&path) {
                let all = self.storage.annotations_for_book(book.id);
                let mut pages = HashSet::new();
                for mark in &all {
                    if ids.contains(&mark.id) {
                        pages.insert(mark.page);
                    }
                }
                for page in pages {
                    let remaining: Vec<Annotation> = all
                        .iter()
                        .filter(|mark| mark.page == page && !ids.contains(&mark.id))
                        .cloned()
                        .collect();
                    let _ = self
                        .storage
                        .replace_page_annotations(book.id, page, &remaining);
                }
            }
        }
        self.ai_mark_spawned.remove(&group.id);
        self.ai_set_mark_status(conversation_id, &group.id, AiMarkStatus::Discarded);
        self.ai_save_mark_proposals(conversation_id);
    }

    fn ai_handle_mark_proposal_action(&mut self, group_id: &str, action: AiMarkProposalButton) {
        let Some((conversation_id, group)) =
            self.ai_mark_proposals
                .iter()
                .find_map(|(conversation_id, groups)| {
                    groups
                        .iter()
                        .find(|group| group.id == group_id)
                        .map(|group| (conversation_id.clone(), group.clone()))
                })
        else {
            return;
        };
        if group.status != AiMarkStatus::Pending {
            return;
        }
        match action {
            AiMarkProposalButton::View => {
                if let Err(message) = self.ai_spawn_mark_group(&group) {
                    self.set_toast(message);
                    return;
                }
                self.ai_mark_spawned.insert(group.id.clone());
            }
            AiMarkProposalButton::Confirm => {
                self.ai_confirm_mark_proposal(&conversation_id, &group);
            }
            AiMarkProposalButton::Discard => {
                self.ai_discard_mark_proposal(&conversation_id, &group);
            }
        }
    }

    /// Create the SQLite conversation record for a draft once its first reply
    /// arrives. Subsequent replies reuse the existing record.
    fn ai_ensure_conversation_saved(&mut self, conversation_id: &str) -> bool {
        if self.storage.ai_conversation(conversation_id).is_some() {
            for tab in self
                .ai_tabs
                .values_mut()
                .filter(|tab| tab.conversation_id == conversation_id)
            {
                tab.saved = true;
            }
            return true;
        }
        let Some(tab) = self
            .ai_tabs
            .values()
            .find(|tab| tab.conversation_id == conversation_id)
        else {
            return false;
        };
        let record = AiConversationRecord {
            id: conversation_id.to_string(),
            book_path: tab.book_path.clone(),
            book_title: tab.book_title.clone(),
            title: tab.title.clone(),
            provider: tab.provider.as_str().to_string(),
            model: tab.model.clone(),
            effort: ai_effective_effort(
                &self.ai_state.models,
                tab.provider,
                &tab.model,
                &tab.effort,
            ),
            session_id: tab.session_id.clone(),
            created_at: tab.created_at,
            updated_at: util::now_unix_secs(),
        };
        if let Err(error) = self.storage.insert_ai_conversation(&record) {
            self.set_toast(format!("Couldn't save the conversation: {error}"));
            return false;
        }
        for tab in self
            .ai_tabs
            .values_mut()
            .filter(|tab| tab.conversation_id == conversation_id)
        {
            tab.saved = true;
        }
        self.ai_save_mark_proposals(conversation_id);
        true
    }

    fn ai_current_page_for_path(&self, path: &str) -> Option<usize> {
        let mut fallback = None;
        for (id, tab) in &self.tabs {
            if tab.robot.is_some() {
                continue;
            }
            let doc = tab.doc.borrow();
            if doc.path == path {
                if doc.main_tab == Some(*id) {
                    return Some(tab.viewer.page);
                }
                fallback.get_or_insert(tab.viewer.page);
            }
        }
        fallback
    }
}

impl JpdfApp {
    // ---------------------------------------------------------------------
    // AI turns, tool execution and viewer requests
    // ---------------------------------------------------------------------

    fn ai_arg_str<'a>(args: &'a serde_json::Value, key: &str) -> Option<&'a str> {
        args.get(key).and_then(serde_json::Value::as_str)
    }

    fn ai_arg_usize(args: &serde_json::Value, key: &str) -> Option<usize> {
        let value = args.get(key)?;
        value
            .as_u64()
            .map(|v| v as usize)
            .or_else(|| value.as_str().and_then(|v| v.trim().parse::<usize>().ok()))
    }

    fn ai_arg_f32(args: &serde_json::Value, key: &str) -> Option<f32> {
        let value = args.get(key)?;
        value
            .as_f64()
            .map(|v| v as f32)
            .or_else(|| value.as_str().and_then(|v| v.trim().parse::<f32>().ok()))
            .filter(|v| v.is_finite())
    }

    fn ai_send_message(&mut self, ctx: &egui::Context, tab_id: TabId) {
        let Some(snapshot) = self.ai_tabs.get(&tab_id) else {
            return;
        };
        if snapshot.pending_region.is_some() {
            return;
        }
        let conversation_id = snapshot.conversation_id.clone();
        let any_running = self
            .ai_tabs
            .values()
            .any(|tab| tab.conversation_id == conversation_id && tab.running());
        if any_running {
            let only_prefetch = self
                .ai_tabs
                .values()
                .filter(|tab| tab.conversation_id == conversation_id && tab.running())
                .all(AiTab::quiz_prefetching);
            if only_prefetch {
                self.ai_deferred_sends.insert(tab_id);
                self.ai_cancel_quiz_prefetches_for_conversation(&conversation_id);
                return;
            }
            if snapshot.running() {
                return;
            }
            self.set_toast("Finish or stop the current response first.".to_string());
            return;
        }
        let provider = snapshot.provider;
        let model = snapshot.model.clone();
        let effort = ai_effective_effort(&self.ai_state.models, provider, &model, &snapshot.effort);
        let supports_images = self
            .ai_model_info(provider, &model)
            .map(|info| info.supports_images)
            .unwrap_or(true);
        let provider_ready = self.ai_provider_ready(provider);
        let pending_mode = self.ai_pending_workflows.get(&conversation_id).copied();
        let turn_id = self.ai_next_turn_id;
        let job_info = {
            let Some(tab) = self.ai_tabs.get_mut(&tab_id) else {
                return;
            };
            if !provider_ready {
                tab.error = Some("Connect a provider in Settings → AI.".to_string());
                tab.error_usage_limit = false;
                return;
            }
            if tab.model.is_empty() {
                tab.error = Some("Choose a model in the composer or Settings → AI.".to_string());
                tab.error_usage_limit = false;
                return;
            }
            let text = tab.composer_text.trim().to_string();
            if text.is_empty() && tab.composer_images.is_empty() && tab.composer_files.is_empty() {
                return;
            }
            if tab
                .composer_files
                .iter()
                .any(|file| matches!(file.state, ComposerFileState::Reading))
            {
                return;
            }
            if !tab.composer_images.is_empty() && !supports_images {
                tab.error = Some(
                    "The selected model doesn't accept images. Choose a vision-capable model or remove the image."
                        .to_string(),
                );
                tab.error_usage_limit = false;
                return;
            }
            let images = std::mem::take(&mut tab.composer_images);
            let files: Vec<FileAttachment> = tab
                .composer_files
                .drain(..)
                .filter_map(|file| match file.state {
                    ComposerFileState::Ready(attachment) => Some(attachment),
                    ComposerFileState::Reading => None,
                })
                .collect();
            let explicit_mode = tab
                .mention
                .filter(|mention| mention_boundary_ok(&tab.composer_text, *mention))
                .map(|mention| mention.kind);
            let workflow_mode = explicit_mode.or(pending_mode);
            tab.composer_text.clear();
            tab.mention = None;
            tab.mention_index = 0;
            tab.mention_suppressed = false;
            tab.error = None;
            tab.error_usage_limit = false;
            tab.tool_feedback.clear();
            let cancel = CancelToken::new();
            tab.active_turn_id = Some(turn_id);
            tab.cancel = Some(cancel.clone());
            tab.live = Some(LiveTurn::new(turn_id));
            tab.active_turn_hidden = false;
            tab.workflow_turn = workflow_mode.map(|mode| match mode {
                WorkflowKind::Presentation => WorkflowTurnCtx::Presentation { draft: None },
                WorkflowKind::Quiz => WorkflowTurnCtx::QuizAuthor {
                    created_quiz_id: None,
                    attempt_id: None,
                },
            });
            tab.scroll_to_bottom = true;
            let suggest_title = !tab.saved;
            (
                tab.conversation_id.clone(),
                tab.book_path.clone(),
                tab.book_title.clone(),
                tab.session_id.clone(),
                (*tab.history).clone(),
                suggest_title,
                cancel,
                text,
                images,
                files,
                explicit_mode,
                workflow_mode,
            )
        };
        self.ai_next_turn_id += 1;
        let (
            conversation_id,
            _book_path,
            book_title,
            session_id,
            history,
            suggest_title,
            cancel,
            text,
            images,
            files,
            explicit_mode,
            workflow_mode,
        ) = job_info;
        self.ai_unspawn_pending_marks(&conversation_id);
        if explicit_mode.is_some() {
            self.ai_set_pending_workflow(&conversation_id, None);
        }
        let mut instructions = tools::system_prompt(&book_title, supports_images);
        instructions.push_str(&tools::general_custom_instructions_prompt(
            &self.settings.ai_custom_instructions,
        ));
        let mut extra_tools: Vec<tools::ToolSpec> = Vec::new();
        let mut max_tool_rounds = tools::MAX_TOOL_STEPS;
        match workflow_mode {
            Some(WorkflowKind::Presentation) => {
                instructions.push_str(tools::presentation_mode_prompt());
                instructions.push_str(&tools::presentation_custom_instructions_prompt(
                    &self.settings.ai_presentation_instructions,
                ));
                extra_tools = tools::presentation_tool_specs();
                max_tool_rounds = tools::MAX_PRESENTATION_TOOL_STEPS;
            }
            Some(WorkflowKind::Quiz) => {
                instructions.push_str(tools::quiz_author_prompt());
                instructions.push_str(&tools::quiz_custom_instructions_prompt(
                    &self.settings.ai_quiz_instructions,
                ));
                extra_tools = tools::quiz_author_tool_specs();
            }
            None => {}
        }
        if suggest_title {
            instructions.push_str("\n\n");
            instructions.push_str(tools::title_instruction());
        }
        let wake_ctx = ctx.clone();
        let job = AgentJob {
            turn_id,
            conversation_id,
            backend: AgentBackend {
                provider,
                model,
                reasoning_effort: effort,
                store: self.ai_store.clone(),
                chatgpt_endpoints: None,
                go_url_override: None,
            },
            session_id,
            instructions,
            supports_images,
            suggest_title,
            extra_tools,
            max_tool_rounds,
            read_only_pdf_tools: workflow_mode.is_some(),
            history,
            user_input: Some(UserInput {
                text,
                images,
                files,
            }),
            cancel,
            events: self.ai_tx.clone(),
            wake: Arc::new(move || wake_ctx.request_repaint()),
        };
        let _ = std::thread::Builder::new()
            .name("jpdf-ai-agent".to_string())
            .spawn(move || agent::run(job));
    }

    fn ai_attach_files_to_tab(&mut self, tab_id: TabId, paths: &[PathBuf]) {
        if !self.ai_tabs.contains_key(&tab_id) {
            return;
        }
        let mut next_id = self.ai_next_attachment_id;
        let Some(tab) = self.ai_tabs.get_mut(&tab_id) else {
            return;
        };
        let mut new_images: Vec<ImageAttachment> = Vec::new();
        let mut new_files: Vec<ComposerFile> = Vec::new();
        let mut jobs: Vec<(u64, String, PathBuf)> = Vec::new();
        let mut errors: Vec<String> = Vec::new();
        let mut file_count = tab.composer_files.len();
        let mut total_chars: usize = tab
            .composer_files
            .iter()
            .filter_map(|file| match &file.state {
                ComposerFileState::Ready(attachment) => Some(attachment.text.chars().count()),
                ComposerFileState::Reading => None,
            })
            .sum();
        for path in paths {
            let name = attachment_file_name(path);
            let extension = path
                .extension()
                .and_then(|ext| ext.to_str())
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            let media_type = match extension.as_str() {
                "png" => Some("image/png"),
                "jpg" | "jpeg" => Some("image/jpeg"),
                "webp" => Some("image/webp"),
                "gif" => Some("image/gif"),
                _ => None,
            };
            if let Some(media_type) = media_type {
                match std::fs::metadata(path) {
                    Ok(metadata) if metadata.len() > MAX_ATTACHMENT_IMAGE_BYTES as u64 => {
                        errors.push(format!(
                            "\"{name}\" is larger than 20 MB and couldn't be attached."
                        ));
                    }
                    Ok(_) => match std::fs::read(path) {
                        Ok(bytes) if bytes.len() <= MAX_ATTACHMENT_IMAGE_BYTES => {
                            new_images.push(ImageAttachment::new(
                                name,
                                media_type,
                                util::base64_encode(&bytes),
                            ));
                        }
                        Ok(_) => errors.push(format!(
                            "\"{name}\" is larger than 20 MB and couldn't be attached."
                        )),
                        Err(_) => errors.push(format!("\"{name}\" couldn't be read.")),
                    },
                    Err(_) => errors.push(format!("\"{name}\" couldn't be read.")),
                }
                continue;
            }
            if extension == "pdf" {
                if file_count >= MAX_ATTACHMENT_FILES {
                    let message = attachment_file_count_error();
                    if !errors.contains(&message) {
                        errors.push(message);
                    }
                    continue;
                }
                if !path.is_file() {
                    errors.push(format!("\"{name}\" couldn't be read."));
                    continue;
                }
                let id = next_id;
                next_id += 1;
                file_count += 1;
                new_files.push(ComposerFile {
                    id,
                    name: name.clone(),
                    state: ComposerFileState::Reading,
                });
                jobs.push((id, name, path.clone()));
                continue;
            }
            let allowlisted = ATTACHMENT_TEXT_EXTENSIONS.contains(&extension.as_str());
            let attachment = match read_text_attachment(path, &name, allowlisted) {
                Ok(attachment) => attachment,
                Err(message) => {
                    errors.push(message);
                    continue;
                }
            };
            let char_count = attachment.text.chars().count();
            if file_count >= MAX_ATTACHMENT_FILES {
                let message = attachment_file_count_error();
                if !errors.contains(&message) {
                    errors.push(message);
                }
                continue;
            }
            if total_chars + char_count > MAX_ATTACHMENT_TOTAL_CHARS {
                let message = attachment_total_chars_error();
                if !errors.contains(&message) {
                    errors.push(message);
                }
                continue;
            }
            file_count += 1;
            total_chars += char_count;
            let id = next_id;
            next_id += 1;
            new_files.push(ComposerFile {
                id,
                name: name.clone(),
                state: ComposerFileState::Ready(attachment),
            });
        }
        let added = !new_images.is_empty() || !new_files.is_empty();
        tab.composer_images.extend(new_images);
        tab.composer_files.extend(new_files);
        if added {
            tab.focus_composer_frames = 2;
        }
        if !errors.is_empty() {
            tab.error = Some(errors.join("\n"));
            tab.error_usage_limit = false;
        } else if added {
            tab.error = None;
            tab.error_usage_limit = false;
        }
        self.ai_next_attachment_id = next_id;
        for (attachment_id, name, path) in jobs {
            let (tx, rx) = mpsc::channel();
            self.ai_pdf.request(PdfJob::ExtractAttachment {
                path: path.to_string_lossy().into_owned(),
                reply: tx,
            });
            self.ai_pending_attachments.push(PendingAttachment {
                tab_id,
                attachment_id,
                name,
                receiver: rx,
            });
        }
    }

    fn ai_pick_attachment_files(&mut self, tab_id: TabId) {
        if !self.ai_tabs.contains_key(&tab_id) {
            return;
        }
        let mut all: Vec<&str> = Vec::new();
        all.extend_from_slice(ATTACHMENT_IMAGE_EXTENSIONS);
        all.push("pdf");
        all.extend_from_slice(ATTACHMENT_TEXT_EXTENSIONS);
        let mut documents: Vec<&str> = vec!["pdf"];
        documents.extend_from_slice(ATTACHMENT_TEXT_EXTENSIONS);
        let picked = rfd::FileDialog::new()
            .set_title("Attach files")
            .add_filter("All supported files", &all)
            .add_filter("Images", ATTACHMENT_IMAGE_EXTENSIONS)
            .add_filter("Documents and text", &documents)
            .pick_files();
        if let Some(paths) = picked {
            self.ai_attach_files_to_tab(tab_id, &paths);
        }
    }

    fn ai_poll_pending_attachments(&mut self) {
        let mut finished: Vec<(
            PendingAttachment,
            Result<PdfAttachmentText, PdfAttachmentError>,
        )> = Vec::new();
        let mut index = 0;
        while index < self.ai_pending_attachments.len() {
            match self.ai_pending_attachments[index].receiver.try_recv() {
                Ok(result) => {
                    let pending = self.ai_pending_attachments.remove(index);
                    finished.push((pending, result));
                }
                Err(mpsc::TryRecvError::Empty) => index += 1,
                Err(mpsc::TryRecvError::Disconnected) => {
                    let pending = self.ai_pending_attachments.remove(index);
                    finished.push((pending, Err(PdfAttachmentError::Read)));
                }
            }
        }
        for (pending, result) in finished {
            let Some(tab) = self.ai_tabs.get_mut(&pending.tab_id) else {
                continue;
            };
            let Some(position) = tab
                .composer_files
                .iter()
                .position(|file| file.id == pending.attachment_id)
            else {
                continue;
            };
            match result {
                Ok(extracted) => {
                    let other_chars: usize = tab
                        .composer_files
                        .iter()
                        .enumerate()
                        .filter(|(index, _)| *index != position)
                        .filter_map(|(_, file)| match &file.state {
                            ComposerFileState::Ready(attachment) => {
                                Some(attachment.text.chars().count())
                            }
                            ComposerFileState::Reading => None,
                        })
                        .sum();
                    if other_chars + extracted.text.chars().count() > MAX_ATTACHMENT_TOTAL_CHARS {
                        tab.composer_files.remove(position);
                        tab.error = Some(attachment_total_chars_error());
                        tab.error_usage_limit = false;
                    } else {
                        let detail = pdf_attachment_detail(&extracted);
                        tab.composer_files[position].state =
                            ComposerFileState::Ready(FileAttachment {
                                name: sanitize_attachment_name(&pending.name),
                                kind: "PDF".to_string(),
                                detail,
                                text: extracted.text,
                            });
                    }
                }
                Err(kind) => {
                    tab.composer_files.remove(position);
                    tab.error = Some(pdf_attachment_error_message(&pending.name, kind));
                    tab.error_usage_limit = false;
                }
            }
        }
    }

    fn ai_stop_turn(&mut self, tab_id: TabId) {
        if let Some(tab) = self.ai_tabs.get_mut(&tab_id)
            && let Some(cancel) = &tab.cancel
        {
            cancel.cancel();
        }
    }

    fn ai_handle_agent_event(&mut self, ctx: &egui::Context, event: AgentEvent) {
        match event {
            AgentEvent::HistoryUpdated {
                conversation_id,
                turn_id,
                history,
            } => {
                let hidden_turn = self.ai_tabs.values().any(|tab| {
                    tab.conversation_id == conversation_id
                        && tab.active_turn_id == Some(turn_id)
                        && tab.active_turn_hidden
                });
                let mut updated = false;
                let history = Arc::new(history);
                let entries = Arc::new(ai_ui::parse_history(&history));
                for tab in self
                    .ai_tabs
                    .values_mut()
                    .filter(|tab| tab.conversation_id == conversation_id)
                {
                    if tab.active_turn_id.is_some() && tab.active_turn_id != Some(turn_id) {
                        continue;
                    }
                    tab.history = Arc::clone(&history);
                    tab.entries = Arc::clone(&entries);
                    if tab.active_turn_id == Some(turn_id)
                        && let Some(live) = tab.live.as_mut()
                    {
                        live.text.clear();
                        live.reasoning.clear();
                        live.tools.clear();
                    }
                    if !hidden_turn {
                        tab.scroll_to_bottom = true;
                    }
                    updated = true;
                }
                if !updated {
                    return;
                }
                self.ai_persist_conversation(&conversation_id);
            }
            AgentEvent::TextDelta {
                conversation_id,
                turn_id,
                delta,
            } => {
                for tab in self.ai_tabs.values_mut().filter(|tab| {
                    tab.conversation_id == conversation_id && tab.active_turn_id == Some(turn_id)
                }) {
                    if let Some(live) = tab.live.as_mut() {
                        live.text.push_str(&delta);
                        tab.scroll_to_bottom = true;
                    }
                }
            }
            AgentEvent::ReasoningDelta {
                conversation_id,
                turn_id,
                delta,
            } => {
                for tab in self.ai_tabs.values_mut().filter(|tab| {
                    tab.conversation_id == conversation_id && tab.active_turn_id == Some(turn_id)
                }) {
                    if let Some(live) = tab.live.as_mut() {
                        live.reasoning.push_str(&delta);
                    }
                }
            }
            AgentEvent::ToolStarted {
                conversation_id,
                turn_id,
                call_id,
                name,
            } => {
                for tab in self.ai_tabs.values_mut().filter(|tab| {
                    tab.conversation_id == conversation_id && tab.active_turn_id == Some(turn_id)
                }) {
                    if let Some(live) = tab.live.as_mut()
                        && !live.tools.iter().any(|tool| tool.call_id == call_id)
                    {
                        live.tools.push(ai_ui::LiveTool {
                            call_id: call_id.clone(),
                            name: name.clone(),
                            arguments: String::new(),
                        });
                    }
                }
            }
            AgentEvent::ToolArgsDelta {
                conversation_id,
                turn_id,
                call_id,
                delta,
            } => {
                for tab in self.ai_tabs.values_mut().filter(|tab| {
                    tab.conversation_id == conversation_id && tab.active_turn_id == Some(turn_id)
                }) {
                    if let Some(live) = tab.live.as_mut() {
                        if let Some(tool) =
                            live.tools.iter_mut().find(|tool| tool.call_id == call_id)
                        {
                            tool.arguments.push_str(&delta);
                        } else {
                            live.tools.push(ai_ui::LiveTool {
                                call_id: call_id.clone(),
                                name: String::new(),
                                arguments: delta.clone(),
                            });
                        }
                    }
                }
            }
            AgentEvent::ToolRequest {
                conversation_id,
                turn_id,
                call_id,
                name,
                arguments,
                reply,
            } => {
                let Some(tab_id) = self
                    .ai_tabs
                    .iter()
                    .find(|(_, tab)| {
                        tab.conversation_id == conversation_id
                            && tab.active_turn_id == Some(turn_id)
                    })
                    .map(|(id, _)| *id)
                else {
                    let _ = reply.send(ToolReply::error("The AI conversation is no longer open."));
                    return;
                };
                self.ai_handle_tool_request(ctx, tab_id, turn_id, call_id, name, arguments, reply);
            }
            AgentEvent::ToolFinished {
                conversation_id,
                call_id,
                summary,
                is_error,
                ..
            } => {
                for tab in self
                    .ai_tabs
                    .values_mut()
                    .filter(|tab| tab.conversation_id == conversation_id)
                {
                    tab.tool_feedback
                        .insert(call_id.clone(), (summary.clone(), is_error));
                }
            }
            AgentEvent::TitleSuggested {
                conversation_id,
                turn_id: _,
                title,
            } => {
                let Some(title) = tools::sanitize_generated_title(&title) else {
                    return;
                };
                let mut updated = false;
                for tab in self
                    .ai_tabs
                    .values_mut()
                    .filter(|tab| tab.conversation_id == conversation_id)
                {
                    tab.title = title.clone();
                    updated = true;
                }
                if !updated {
                    return;
                }
                if self.storage.ai_conversation(&conversation_id).is_some() {
                    let _ = self.storage.rename_ai_conversation(
                        &conversation_id,
                        &title,
                        util::now_unix_secs(),
                    );
                }
                self.workspace_dirty = true;
            }
            AgentEvent::Completed {
                conversation_id,
                turn_id,
            } => {
                let sending = self
                    .ai_tabs
                    .values()
                    .find(|tab| {
                        tab.conversation_id == conversation_id
                            && tab.active_turn_id == Some(turn_id)
                    })
                    .map(|tab| {
                        (
                            tab.active_turn_hidden,
                            tab.live.as_ref().map(|live| {
                                live.started_at.elapsed().as_millis().min(u64::MAX as u128) as u64
                            }),
                        )
                    });
                let hidden_turn = sending.as_ref().is_some_and(|(hidden, _)| *hidden);
                let duration_ms = sending
                    .as_ref()
                    .and_then(|(hidden, duration)| (!hidden).then_some(*duration).flatten());
                let updated_history = if let Some(duration_ms) = duration_ms {
                    self.ai_tabs
                        .values()
                        .find(|tab| tab.conversation_id == conversation_id)
                        .map(|tab| {
                            let already_timed = tab.history.last().and_then(|item| {
                                item.get("type").and_then(serde_json::Value::as_str)
                            }) == Some(responses::TURN_TIMING_ITEM_TYPE);
                            if already_timed {
                                Arc::clone(&tab.history)
                            } else {
                                let mut next = (*tab.history).clone();
                                next.push(responses::turn_timing_item(duration_ms));
                                Arc::new(next)
                            }
                        })
                } else {
                    None
                };
                let updated_entries = updated_history
                    .as_ref()
                    .map(|history| Arc::new(ai_ui::parse_history(history)));
                let mut any_tab = false;
                let mut workflow_ctx = None;
                for tab in self
                    .ai_tabs
                    .values_mut()
                    .filter(|tab| tab.conversation_id == conversation_id)
                {
                    any_tab = true;
                    let had_live = tab.active_turn_id == Some(turn_id);
                    if let (Some(history), Some(entries)) = (&updated_history, &updated_entries) {
                        tab.history = Arc::clone(history);
                        tab.entries = Arc::clone(entries);
                    }
                    if had_live {
                        let was_hidden = tab.active_turn_hidden;
                        tab.cancel = None;
                        tab.active_turn_id = None;
                        tab.live = None;
                        tab.active_turn_hidden = false;
                        workflow_ctx = tab.workflow_turn.take();
                        if !was_hidden {
                            tab.focus_composer_frames = 1;
                        }
                    }
                    if !hidden_turn {
                        tab.scroll_to_bottom = true;
                    }
                }
                if any_tab && self.ai_ensure_conversation_saved(&conversation_id) {
                    self.ai_persist_conversation(&conversation_id);
                    self.workspace_dirty = true;
                }
                if let Some(ctx) = workflow_ctx {
                    if hidden_turn {
                        self.ai_finish_hidden_turn(ctx, HiddenTurnOutcome::Completed);
                    } else {
                        self.ai_finalize_normal_workflow_turn(&conversation_id, ctx);
                    }
                }
                self.ai_release_pdf_cache_if_idle();
            }
            AgentEvent::Failed {
                conversation_id,
                turn_id,
                message,
                kind,
                ..
            } => {
                let _ = ctx;
                let mut workflow_ctx = None;
                let mut hidden_failure = None;
                for tab in self.ai_tabs.values_mut().filter(|tab| {
                    tab.conversation_id == conversation_id && tab.active_turn_id == Some(turn_id)
                }) {
                    let was_hidden = tab.active_turn_hidden;
                    tab.cancel = None;
                    tab.active_turn_id = None;
                    tab.live = None;
                    tab.active_turn_hidden = false;
                    workflow_ctx = tab.workflow_turn.take();
                    if was_hidden {
                        hidden_failure = Some(message.clone());
                    } else {
                        tab.error = Some(message.clone());
                        tab.error_usage_limit = kind == responses::ProviderErrorKind::UsageLimit;
                        tab.scroll_to_bottom = true;
                        tab.focus_composer_frames = 1;
                    }
                }
                if let Some(ctx) = workflow_ctx {
                    if let Some(message) = hidden_failure {
                        self.ai_finish_hidden_turn(ctx, HiddenTurnOutcome::Failed(message));
                    } else {
                        self.ai_abort_normal_workflow_turn(&conversation_id, ctx);
                    }
                }
                self.ai_release_pdf_cache_if_idle();
            }
            AgentEvent::Cancelled {
                conversation_id,
                turn_id,
            } => {
                let mut workflow_ctx = None;
                let mut was_hidden = false;
                for tab in self.ai_tabs.values_mut().filter(|tab| {
                    tab.conversation_id == conversation_id && tab.active_turn_id == Some(turn_id)
                }) {
                    was_hidden = tab.active_turn_hidden;
                    tab.cancel = None;
                    tab.active_turn_id = None;
                    tab.live = None;
                    tab.active_turn_hidden = false;
                    workflow_ctx = tab.workflow_turn.take();
                    if !was_hidden {
                        tab.focus_composer_frames = 1;
                    }
                }
                if let Some(ctx) = workflow_ctx {
                    if was_hidden {
                        self.ai_finish_hidden_turn(ctx, HiddenTurnOutcome::Cancelled);
                    } else {
                        self.ai_abort_normal_workflow_turn(&conversation_id, ctx);
                    }
                }
                self.ai_release_pdf_cache_if_idle();
            }
        }
    }

    /// Drop the AI PDF worker's parsed document once no turn is running.
    fn ai_release_pdf_cache_if_idle(&self) {
        if !self.ai_tabs.values().any(AiTab::running) {
            self.ai_pdf.request(PdfJob::ClearCache);
        }
    }

    fn ai_resolve_document(
        &self,
        book_path: &str,
        book_title: &str,
        args: &serde_json::Value,
    ) -> Result<(String, String, Option<usize>, bool), String> {
        let requested = Self::ai_arg_str(args, "document")
            .map(str::trim)
            .filter(|name| !name.is_empty());
        if let Some(name) = requested {
            let lower = name.to_ascii_lowercase();
            let mut exact = None;
            let mut partial = None;
            for doc_rc in self.documents.values() {
                let doc = doc_rc.borrow();
                if doc.title.eq_ignore_ascii_case(name) {
                    exact = Some((
                        doc.path.clone(),
                        doc.title.clone(),
                        Some(doc.page_count()),
                        true,
                    ));
                    break;
                }
                if doc.title.to_ascii_lowercase().contains(&lower) && partial.is_none() {
                    partial = Some((
                        doc.path.clone(),
                        doc.title.clone(),
                        Some(doc.page_count()),
                        true,
                    ));
                }
            }
            if let Some(found) = exact.or(partial) {
                return Ok(found);
            }
            if book_title.eq_ignore_ascii_case(name) || book_path.eq_ignore_ascii_case(name) {
                let pages = self
                    .documents
                    .get(book_path)
                    .map(|doc| doc.borrow().page_count())
                    .or_else(|| {
                        self.storage
                            .book_by_path(book_path)
                            .map(|book| book.page_count)
                    });
                return Ok((
                    book_path.to_string(),
                    book_title.to_string(),
                    pages,
                    self.documents.contains_key(book_path),
                ));
            }
            let titles: Vec<String> = self
                .documents
                .values()
                .map(|doc| doc.borrow().title.clone())
                .collect();
            return Err(format!(
                "No open PDF matches \"{name}\". Open PDFs: {}.",
                if titles.is_empty() {
                    "none".to_string()
                } else {
                    titles.join(", ")
                }
            ));
        }
        let pages = self
            .documents
            .get(book_path)
            .map(|doc| doc.borrow().page_count())
            .or_else(|| {
                self.storage
                    .book_by_path(book_path)
                    .map(|book| book.page_count)
            });
        Ok((
            book_path.to_string(),
            book_title.to_string(),
            pages,
            self.documents.contains_key(book_path),
        ))
    }

    // ---------------------------------------------------------------------
    // @presentation / @quiz workflow state, turns and navigation
    // ---------------------------------------------------------------------

    fn ai_load_workflow_states(&mut self, conversation_id: &str) {
        if !self.ai_workflows_loaded.insert(conversation_id.to_string()) {
            return;
        }
        for (workflow_id, kind, state) in self.storage.ai_workflow_states(conversation_id) {
            match kind.as_str() {
                "presentation" => {
                    if let Ok(progress) = serde_json::from_str::<PresentationProgress>(&state) {
                        self.ai_presentation_progress.insert(workflow_id, progress);
                    }
                }
                "quiz_setup" => {
                    if let Ok(setup) = serde_json::from_str::<QuizSetup>(&state) {
                        self.ai_quiz_setups.insert(workflow_id, setup);
                    }
                }
                "quiz_attempt" => {
                    if let Ok(mut attempt) = serde_json::from_str::<QuizAttempt>(&state) {
                        attempt.sanitize_loaded();
                        self.ai_quiz_attempts.insert(workflow_id, attempt);
                    }
                }
                "pending" => {
                    if let Ok(pending) = serde_json::from_str::<PendingWorkflow>(&state) {
                        self.ai_pending_workflows
                            .insert(conversation_id.to_string(), pending.mode);
                    }
                }
                _ => {}
            }
        }
    }

    fn ai_set_pending_workflow(&mut self, conversation_id: &str, mode: Option<WorkflowKind>) {
        match mode {
            Some(mode) => {
                self.ai_pending_workflows
                    .insert(conversation_id.to_string(), mode);
                let state = serde_json::to_string(&PendingWorkflow { mode }).unwrap_or_default();
                let _ = self.storage.save_ai_workflow_state(
                    conversation_id,
                    "pending",
                    "pending",
                    &state,
                );
            }
            None => {
                self.ai_pending_workflows.remove(conversation_id);
                let _ = self
                    .storage
                    .delete_ai_workflow_state(conversation_id, "pending");
            }
        }
    }

    fn ai_save_presentation_progress(
        &mut self,
        conversation_id: &str,
        deck_id: &str,
        progress: &PresentationProgress,
    ) {
        self.ai_presentation_progress
            .insert(deck_id.to_string(), progress.clone());
        if let Ok(state) = serde_json::to_string(progress) {
            let _ = self.storage.save_ai_workflow_state(
                conversation_id,
                deck_id,
                "presentation",
                &state,
            );
        }
    }

    fn ai_save_quiz_setup(&self, setup: &QuizSetup) {
        if let Ok(state) = serde_json::to_string(setup) {
            let _ = self.storage.save_ai_workflow_state(
                &setup.conversation_id,
                &setup.id,
                "quiz_setup",
                &state,
            );
        }
    }

    fn ai_save_quiz_attempt(&self, attempt: &QuizAttempt) {
        if let Ok(state) = serde_json::to_string(attempt) {
            let _ = self.storage.save_ai_workflow_state(
                &attempt.conversation_id,
                &attempt.id,
                "quiz_attempt",
                &state,
            );
        }
    }

    fn ai_drop_conversation_workflows(&mut self, conversation_id: &str) {
        self.ai_workflows_loaded.remove(conversation_id);
        self.ai_pending_workflows.remove(conversation_id);
        let deck_ids: Vec<String> = self
            .ai_tabs
            .values()
            .filter(|tab| tab.conversation_id == conversation_id)
            .flat_map(|tab| {
                tab.entries.iter().filter_map(|entry| match entry {
                    ChatEntry::Presentation(deck) => Some(deck.id.clone()),
                    _ => None,
                })
            })
            .collect();
        for deck_id in deck_ids {
            self.ai_presentation_progress.remove(&deck_id);
        }
        let stale_presentations: Vec<String> = self
            .ai_quiz_setups
            .iter()
            .filter(|(_, setup)| setup.conversation_id == conversation_id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in stale_presentations {
            self.ai_quiz_setups.remove(&id);
        }
        let stale_attempts: Vec<String> = self
            .ai_quiz_attempts
            .iter()
            .filter(|(_, attempt)| attempt.conversation_id == conversation_id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in &stale_attempts {
            self.ai_quiz_attempts.remove(id);
            self.ai_quiz_inputs.remove(id);
            self.ai_quiz_prefetched.remove(id);
            self.ai_quiz_prefetching.remove(id);
            self.ai_quiz_prefetch_errors.remove(id);
            self.ai_quiz_review_open.remove(id);
        }
        if self
            .ai_active_presentation
            .as_ref()
            .is_some_and(|active| active.conversation_id == conversation_id)
        {
            self.ai_close_active_presentation(false);
        }
        let _ = self
            .storage
            .delete_ai_workflow_states_for_conversation(conversation_id);
    }

    /// Append local-only history items (workflow cards/markers) to every tab
    /// showing the conversation, re-parse once, and persist when saved.
    fn ai_append_local_history(
        &mut self,
        conversation_id: &str,
        items: &[serde_json::Value],
    ) -> bool {
        let Some(base) = self
            .ai_tabs
            .values()
            .find(|tab| tab.conversation_id == conversation_id)
        else {
            return false;
        };
        let mut history = (*base.history).clone();
        history.extend(items.iter().cloned());
        let history = Arc::new(history);
        let entries = Arc::new(ai_ui::parse_history(&history));
        let saved = base.saved;
        let mut updated = false;
        for tab in self
            .ai_tabs
            .values_mut()
            .filter(|tab| tab.conversation_id == conversation_id)
        {
            if tab.running() {
                continue;
            }
            tab.history = Arc::clone(&history);
            tab.entries = Arc::clone(&entries);
            tab.scroll_to_bottom = true;
            updated = true;
        }
        if !updated {
            return false;
        }
        if saved {
            self.ai_persist_conversation(conversation_id);
        }
        true
    }

    /// Resolve a PDF that is open in the workspace (never a library-only book).
    fn ai_resolve_workspace_document(
        &self,
        requested: Option<&str>,
        default_path: &str,
        default_title: &str,
    ) -> Result<(String, String, usize), String> {
        let mut docs: Vec<(String, String, usize)> = Vec::new();
        for tab in self.tabs.values() {
            if tab.robot.is_some() {
                continue;
            }
            let doc = tab.doc.borrow();
            if !docs.iter().any(|(path, _, _)| *path == doc.path) {
                docs.push((doc.path.clone(), doc.title.clone(), doc.page_count()));
            }
        }
        docs.sort_by(|a, b| {
            a.1.to_ascii_lowercase()
                .cmp(&b.1.to_ascii_lowercase())
                .then_with(|| a.0.cmp(&b.0))
        });
        let available = || {
            if docs.is_empty() {
                "none".to_string()
            } else {
                docs.iter()
                    .map(|(_, title, _)| title.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        };
        let find = |name: &str| -> Option<&(String, String, usize)> {
            let lower = name.to_ascii_lowercase();
            docs.iter()
                .find(|(path, title, _)| {
                    title.eq_ignore_ascii_case(name) || path.eq_ignore_ascii_case(name)
                })
                .or_else(|| {
                    docs.iter()
                        .find(|(_, title, _)| title.to_ascii_lowercase().contains(&lower))
                })
        };
        if let Some(name) = requested.map(str::trim).filter(|name| !name.is_empty()) {
            if let Some((path, title, pages)) = find(name) {
                return Ok((path.clone(), title.clone(), *pages));
            }
            if let Some((path, title, pages)) = docs.iter().find(|(path, title, _)| {
                path == default_path || title.eq_ignore_ascii_case(default_title)
            }) && (title.eq_ignore_ascii_case(name) || path.eq_ignore_ascii_case(name))
            {
                return Ok((path.clone(), title.clone(), *pages));
            }
            return Err(format!(
                "No open workspace PDF matches \"{name}\". Present one of the open PDFs: {}.",
                available()
            ));
        }
        if let Some((path, title, pages)) = docs.iter().find(|(path, title, _)| {
            path == default_path || title.eq_ignore_ascii_case(default_title)
        }) {
            return Ok((path.clone(), title.clone(), *pages));
        }
        Err(format!(
            "This conversation's book isn't open in the workspace. Present one of the open PDFs: {}.",
            available()
        ))
    }

    fn ai_document_for_presentation(
        &self,
        deck: &PresentationDeck,
    ) -> Option<Rc<RefCell<Document>>> {
        if let Some(doc) = self.documents.get(&deck.document_path) {
            return Some(doc.clone());
        }
        for tab in self.tabs.values() {
            if tab.robot.is_some() {
                continue;
            }
            let doc = tab.doc.borrow();
            if doc.title.eq_ignore_ascii_case(&deck.document_title) {
                return Some(tab.doc.clone());
            }
        }
        None
    }

    fn ai_capture_previous_focus(&self) -> PreviousFocus {
        PreviousFocus {
            pane: self.workspace.active_pane(),
            tab: self.workspace.active_tab(),
            zoom_focus: self.zoom_focus,
        }
    }

    fn ai_presentation_target_pane(&self, document_path: &str) -> Option<PaneId> {
        let active = self.workspace.active_pane();
        let pane_has = |pane: PaneId, same_doc: bool| -> bool {
            self.workspace.pane(pane).is_some_and(|pane| {
                pane.tabs.iter().any(|id| {
                    self.tabs.get(id).is_some_and(|tab| {
                        tab.robot.is_none() && (!same_doc || tab.doc.borrow().path == document_path)
                    })
                })
            })
        };
        if let Some(pane) = active
            && pane_has(pane, true)
        {
            return Some(pane);
        }
        let mut panes: Vec<PaneId> = self.workspace.panes.keys().copied().collect();
        panes.sort_unstable();
        if let Some(pane) = panes.iter().copied().find(|pane| pane_has(*pane, true)) {
            return Some(pane);
        }
        if let Some(pane) = active
            && pane_has(pane, false)
        {
            return Some(pane);
        }
        if let Some(pane) = panes.iter().copied().find(|pane| pane_has(*pane, false)) {
            return Some(pane);
        }
        active.or_else(|| panes.first().copied())
    }

    fn ai_restore_previous_focus(&mut self, previous: PreviousFocus) {
        self.show_library = false;
        self.home_page = HomePage::Library;
        let mut restored = false;
        if let Some(tab) = previous.tab
            && self.tabs.contains_key(&tab)
            && !self.is_robot_tab(tab)
            && let Some(pane) = self.workspace.pane_for_tab(tab)
        {
            self.workspace.set_active_pane(pane);
            self.workspace.set_active_tab(pane, tab);
            restored = true;
        }
        if !restored
            && let Some(pane) = previous.pane
            && let Some(active) = self.workspace.pane(pane).and_then(|pane| pane.active)
            && !self.is_robot_tab(active)
            && (self.tabs.contains_key(&active) || self.ai_tabs.contains_key(&active))
        {
            self.workspace.set_active_pane(pane);
            restored = true;
        }
        if !restored
            && let Some(active) = self.workspace.active_tab()
            && !self.is_robot_tab(active)
        {
            restored = true;
        }
        if restored {
            self.zoom_focus = previous.zoom_focus.filter(|id| {
                !self.is_robot_tab(*id)
                    && (self.tabs.contains_key(id) || self.ai_tabs.contains_key(id))
            });
        } else {
            self.zoom_focus = None;
        }
        if self.workspace.is_empty() {
            self.show_library = true;
        }
        self.after_tab_focus_change();
        self.workspace_dirty = true;
    }

    fn ai_close_active_presentation(&mut self, restore_focus: bool) {
        let Some(active) = self.ai_active_presentation.take() else {
            return;
        };
        if self.tabs.contains_key(&active.tab_id) {
            self.close_tab(active.tab_id);
        }
        if restore_focus {
            self.ai_restore_previous_focus(active.previous_focus);
        }
    }

    /// Open (or reuse) the robot presentation tab at `slide_index`.
    fn ai_show_presentation_slide(
        &mut self,
        deck: Arc<PresentationDeck>,
        conversation_id: &str,
        slide_index: usize,
    ) {
        if deck.slides.is_empty() {
            return;
        }
        let slide_index = deck.slide_index(slide_index);
        let slide = &deck.slides[slide_index];
        let reuse_tab = self
            .ai_active_presentation
            .as_ref()
            .filter(|active| active.deck.id == deck.id && active.conversation_id == conversation_id)
            .map(|active| active.tab_id)
            .filter(|tab_id| {
                self.tabs
                    .get(tab_id)
                    .and_then(|tab| tab.robot.as_ref())
                    .is_some_and(|robot| {
                        robot.deck_id == deck.id && robot.conversation_id == conversation_id
                    })
            });
        if let Some(tab_id) = reuse_tab {
            if let Some(tab) = self.tabs.get_mut(&tab_id) {
                tab.viewer
                    .go_to_presentation_target(slide.page, slide.focus);
            }
            return;
        }
        let inherited_previous = if let Some(old) = self.ai_active_presentation.take() {
            if self.tabs.contains_key(&old.tab_id) {
                self.close_tab(old.tab_id);
            }
            Some(old.previous_focus)
        } else {
            None
        };
        let previous_focus = inherited_previous.unwrap_or_else(|| self.ai_capture_previous_focus());
        let Some(doc_rc) = self.ai_document_for_presentation(&deck) else {
            self.set_toast(
                "The presentation's PDF is no longer open in the workspace.".to_string(),
            );
            return;
        };
        let document_path = doc_rc.borrow().path.clone();
        let config = ViewerConfig {
            zoom: self.settings.default_zoom_mode(),
            layout: self.settings.default_layout,
            rotation: Rotation::ZERO,
            scroll_direction: self.settings.default_scroll_direction,
            initial_page: slide.page.max(1),
        };
        let mut viewer = Viewer::new(doc_rc, config);
        viewer.go_to_presentation_target(slide.page, slide.focus);
        let doc = viewer.doc.clone();
        let tab_id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.insert(
            tab_id,
            Tab {
                doc,
                viewer,
                robot: Some(RobotTab {
                    deck_id: deck.id.clone(),
                    conversation_id: conversation_id.to_string(),
                }),
            },
        );
        let placed = self
            .ai_presentation_target_pane(&document_path)
            .is_some_and(|pane| self.workspace.add_tab(pane, tab_id, None));
        if !placed {
            if self.workspace.is_empty() {
                let pane = self.next_pane_id;
                self.next_pane_id += 1;
                self.workspace.set_root_pane(pane, tab_id);
            } else if let Some(pane) = self.workspace.active_pane() {
                let _ = self.workspace.add_tab(pane, tab_id, None);
            }
        }
        if let Some(pane) = self.workspace.pane_for_tab(tab_id) {
            self.workspace.set_active_tab(pane, tab_id);
        }
        self.zoom_focus = Some(tab_id);
        self.show_library = false;
        self.home_page = HomePage::Library;
        self.after_tab_focus_change();
        self.workspace_dirty = true;
        self.ai_active_presentation = Some(ActivePresentation {
            deck,
            conversation_id: conversation_id.to_string(),
            tab_id,
            previous_focus,
        });
    }

    fn ai_handle_presentation_action(
        &mut self,
        deck: Arc<PresentationDeck>,
        conversation_id: &str,
        action: PresentationCardAction,
    ) {
        if deck.slides.is_empty() {
            return;
        }
        let mut progress = self
            .ai_presentation_progress
            .get(&deck.id)
            .cloned()
            .unwrap_or_default();
        progress.slide = deck.slide_index(progress.slide);
        match action {
            PresentationCardAction::Previous => {
                if progress.slide > 0 {
                    progress.slide -= 1;
                }
                progress.done = false;
                let index = progress.slide;
                self.ai_save_presentation_progress(conversation_id, &deck.id, &progress);
                self.ai_show_presentation_slide(deck, conversation_id, index);
            }
            PresentationCardAction::Next => {
                if progress.slide + 1 < deck.slides.len() {
                    progress.slide += 1;
                }
                progress.done = false;
                let index = progress.slide;
                self.ai_save_presentation_progress(conversation_id, &deck.id, &progress);
                self.ai_show_presentation_slide(deck, conversation_id, index);
            }
            PresentationCardAction::Replay => {
                progress.slide = 0;
                progress.done = false;
                self.ai_save_presentation_progress(conversation_id, &deck.id, &progress);
                self.ai_show_presentation_slide(deck, conversation_id, 0);
            }
            PresentationCardAction::Done => {
                progress.done = true;
                self.ai_save_presentation_progress(conversation_id, &deck.id, &progress);
                if self
                    .ai_active_presentation
                    .as_ref()
                    .is_some_and(|active| active.deck.id == deck.id)
                {
                    self.ai_close_active_presentation(true);
                }
            }
        }
    }

    fn ai_active_presentation_overlays(&self) -> Vec<OverlayMark> {
        let Some(active) = &self.ai_active_presentation else {
            return Vec::new();
        };
        let progress = self
            .ai_presentation_progress
            .get(&active.deck.id)
            .cloned()
            .unwrap_or_default();
        let index = active.deck.slide_index(progress.slide);
        active
            .deck
            .slides
            .get(index)
            .map(|slide| slide.overlays.clone())
            .unwrap_or_default()
    }

    fn ai_quiz_context_text(setup: Option<&QuizSetup>, fallback_title: &str) -> String {
        match setup {
            Some(setup) => {
                let mut text = format!("Quiz: {}\nScope: {}", setup.title, setup.scope);
                if !setup.instructions.trim().is_empty() {
                    text.push_str(&format!("\nInstructions: {}", setup.instructions.trim()));
                }
                text
            }
            None => format!("Quiz: {fallback_title}"),
        }
    }

    fn ai_quiz_question_from_draft(
        question_id: String,
        draft: workflow::QuizQuestionDraft,
        images: Vec<ImageAttachment>,
    ) -> QuizQuestion {
        QuizQuestion {
            id: question_id,
            prompt: draft.prompt,
            answer: draft.answer,
            explanation: draft.explanation,
            options: draft.options,
            option_feedback: draft.option_feedback,
            correct_options: draft.correct_options,
            selected_options: Vec::new(),
            multiple: draft.multiple,
            images,
            user_answer: None,
            verdict: None,
            feedback: None,
            revealed: false,
            attempts: 0,
        }
    }

    fn ai_discard_quiz_attempt(&mut self, conversation_id: &str, attempt_id: &str) {
        self.ai_quiz_attempts.remove(attempt_id);
        self.ai_quiz_inputs.remove(attempt_id);
        self.ai_quiz_prefetched.remove(attempt_id);
        self.ai_quiz_prefetching.remove(attempt_id);
        self.ai_quiz_prefetch_errors.remove(attempt_id);
        self.ai_quiz_review_open.remove(attempt_id);
        let _ = self
            .storage
            .delete_ai_workflow_state(conversation_id, attempt_id);
    }

    fn ai_cancel_quiz_prefetch(&mut self, attempt_id: &str) {
        self.ai_quiz_prefetching.remove(attempt_id);
        self.ai_quiz_prefetch_errors.remove(attempt_id);
        let tab_id = self
            .ai_tabs
            .iter()
            .find(|(_, tab)| {
                matches!(
                    tab.workflow_turn.as_ref(),
                    Some(WorkflowTurnCtx::QuizPrefetch { attempt_id: id, .. }) if id == attempt_id
                )
            })
            .map(|(id, _)| *id);
        if let Some(tab_id) = tab_id {
            self.ai_stop_turn(tab_id);
        }
    }

    fn ai_cancel_quiz_prefetches_for_conversation(&mut self, conversation_id: &str) {
        let attempt_ids: Vec<String> = self
            .ai_tabs
            .values()
            .filter(|tab| tab.conversation_id == conversation_id)
            .filter_map(|tab| match tab.workflow_turn.as_ref() {
                Some(WorkflowTurnCtx::QuizPrefetch { attempt_id, .. }) => Some(attempt_id.clone()),
                _ => None,
            })
            .collect();
        for attempt_id in attempt_ids {
            self.ai_cancel_quiz_prefetch(&attempt_id);
        }
    }

    fn ai_flush_deferred_sends(&mut self, ctx: &egui::Context) {
        if self.ai_deferred_sends.is_empty() {
            return;
        }
        let tab_ids: Vec<TabId> = self.ai_deferred_sends.iter().copied().collect();
        for tab_id in tab_ids {
            let Some(conversation_id) = self
                .ai_tabs
                .get(&tab_id)
                .map(|tab| tab.conversation_id.clone())
            else {
                self.ai_deferred_sends.remove(&tab_id);
                continue;
            };
            let busy = self
                .ai_tabs
                .values()
                .any(|tab| tab.conversation_id == conversation_id && tab.running());
            if busy {
                continue;
            }
            self.ai_deferred_sends.remove(&tab_id);
            self.ai_send_message(ctx, tab_id);
        }
    }

    fn ai_stop_hidden_turn_for_attempt(&mut self, attempt_id: &str) {
        let tab_id = self
            .ai_tabs
            .iter()
            .find(|(_, tab)| {
                tab.running()
                    && tab.workflow_turn.as_ref().is_some_and(|ctx| match ctx {
                        WorkflowTurnCtx::QuizNext { attempt_id: id, .. }
                        | WorkflowTurnCtx::QuizGrade { attempt_id: id, .. }
                        | WorkflowTurnCtx::QuizPrefetch { attempt_id: id, .. } => id == attempt_id,
                        _ => false,
                    })
            })
            .map(|(id, _)| *id);
        if let Some(tab_id) = tab_id {
            self.ai_stop_turn(tab_id);
        }
    }

    fn ai_attempt_tab_id(&self, attempt_id: &str) -> Option<TabId> {
        let attempt = self.ai_quiz_attempts.get(attempt_id)?;
        self.ai_tabs
            .iter()
            .find(|(_, tab)| tab.conversation_id == attempt.conversation_id)
            .map(|(id, _)| *id)
    }

    fn ai_attempt_conversation_running(&self, attempt_id: &str) -> bool {
        let Some(attempt) = self.ai_quiz_attempts.get(attempt_id) else {
            return false;
        };
        self.ai_tabs
            .values()
            .any(|tab| tab.conversation_id == attempt.conversation_id && tab.running())
    }

    fn ai_start_hidden_turn(
        &mut self,
        ctx: &egui::Context,
        tab_id: TabId,
        workflow_ctx: WorkflowTurnCtx,
        extra_tools: Vec<tools::ToolSpec>,
        prompt: &str,
        mode_prompt: &str,
    ) -> Result<(), String> {
        let Some(tab) = self.ai_tabs.get(&tab_id) else {
            return Err("The AI conversation is no longer open.".to_string());
        };
        let conversation_id = tab.conversation_id.clone();
        if self
            .ai_tabs
            .values()
            .any(|tab| tab.conversation_id == conversation_id && tab.running())
        {
            return Err("Finish or stop the current response first.".to_string());
        }
        let provider = tab.provider;
        let model = tab.model.clone();
        if !self.ai_provider_ready(provider) {
            return Err("Connect a provider in Settings → AI.".to_string());
        }
        if model.is_empty() {
            return Err("Choose a model in the composer or Settings → AI.".to_string());
        }
        let effort = ai_effective_effort(&self.ai_state.models, provider, &model, &tab.effort);
        let supports_images = self
            .ai_model_info(provider, &model)
            .map(|info| info.supports_images)
            .unwrap_or(true);
        let session_id = tab.session_id.clone();
        let book_title = tab.book_title.clone();
        let saved = tab.saved;
        let mut history = (*tab.history).clone();
        self.ai_unspawn_pending_marks(&conversation_id);
        history.push(workflow::hidden_turn_history_item());
        history.push(workflow::hidden_user_history_item(prompt));
        let history = Arc::new(history);
        let entries = Arc::new(ai_ui::parse_history(&history));
        let turn_id = self.ai_next_turn_id;
        self.ai_next_turn_id += 1;
        let cancel = CancelToken::new();
        for tab in self
            .ai_tabs
            .values_mut()
            .filter(|tab| tab.conversation_id == conversation_id)
        {
            tab.history = Arc::clone(&history);
            tab.entries = Arc::clone(&entries);
        }
        let Some(tab) = self.ai_tabs.get_mut(&tab_id) else {
            return Err("The AI conversation is no longer open.".to_string());
        };
        tab.cancel = Some(cancel.clone());
        tab.active_turn_id = Some(turn_id);
        tab.live = None;
        tab.active_turn_hidden = true;
        tab.workflow_turn = Some(workflow_ctx);
        tab.scroll_to_bottom = false;
        tab.focus_composer_frames = 0;
        tab.tool_feedback.clear();
        if saved {
            let _ = self.storage.save_ai_conversation_state(
                &conversation_id,
                &history,
                util::now_unix_secs(),
            );
        }
        let mut instructions = tools::system_prompt(&book_title, supports_images);
        instructions.push_str(&tools::general_custom_instructions_prompt(
            &self.settings.ai_custom_instructions,
        ));
        instructions.push_str(mode_prompt);
        instructions.push_str(&tools::quiz_custom_instructions_prompt(
            &self.settings.ai_quiz_instructions,
        ));
        let wake_ctx = ctx.clone();
        let job = AgentJob {
            turn_id,
            conversation_id,
            backend: AgentBackend {
                provider,
                model,
                reasoning_effort: effort,
                store: self.ai_store.clone(),
                chatgpt_endpoints: None,
                go_url_override: None,
            },
            session_id,
            instructions,
            supports_images,
            suggest_title: false,
            extra_tools,
            max_tool_rounds: tools::MAX_TOOL_STEPS,
            read_only_pdf_tools: true,
            history: (*history).clone(),
            user_input: None,
            cancel,
            events: self.ai_tx.clone(),
            wake: Arc::new(move || wake_ctx.request_repaint()),
        };
        let _ = std::thread::Builder::new()
            .name("jpdf-ai-agent".to_string())
            .spawn(move || agent::run(job));
        Ok(())
    }

    fn ai_start_quiz_next_question(
        &mut self,
        ctx: &egui::Context,
        tab_id: TabId,
        attempt_id: &str,
    ) -> bool {
        let Some(attempt) = self.ai_quiz_attempts.get(attempt_id).cloned() else {
            return false;
        };
        if attempt.status != QuizAttemptStatus::Active || attempt.pending {
            return false;
        }
        let question_number = attempt.questions.len() + 1;
        let setup = self
            .ai_quiz_setups
            .get(&attempt.quiz_id)
            .or_else(|| {
                self.ai_quiz_setups
                    .values()
                    .find(|s| s.id == attempt.quiz_id)
            })
            .cloned();
        let context = Self::ai_quiz_context_text(setup.as_ref(), "Quiz");
        let prompt = format!(
            "[jpdf hidden quiz request]\nGenerate question {question_number} for this quiz attempt. The user hasn't seen it yet.\n\n{context}\nQuestions already asked: {}\nNever repeat a previous question. Call quiz_ask_question exactly once with the prompt, the canonical answer, a concise explanation and (for multiple choice) options objects with text, correct and per-choice explanation, then end the turn without writing chat text.",
            attempt.questions.len()
        );
        let previous_question_count = attempt.questions.len();
        if let Some(stored) = self.ai_quiz_attempts.get_mut(attempt_id) {
            stored.pending = true;
            stored.last_error = None;
            let updated = stored.clone();
            self.ai_save_quiz_attempt(&updated);
        }
        let started = self.ai_start_hidden_turn(
            ctx,
            tab_id,
            WorkflowTurnCtx::QuizNext {
                attempt_id: attempt_id.to_string(),
                previous_question_count,
            },
            tools::quiz_question_tool_specs(),
            &prompt,
            tools::quiz_question_prompt(),
        );
        match started {
            Ok(()) => true,
            Err(message) => {
                if let Some(stored) = self.ai_quiz_attempts.get_mut(attempt_id) {
                    stored.pending = false;
                    stored.last_error = Some(message);
                    let updated = stored.clone();
                    self.ai_save_quiz_attempt(&updated);
                }
                false
            }
        }
    }

    /// Start a background hidden turn that prepares the next question while
    /// the user is still reading or answering the current one. The result is
    /// kept in `ai_quiz_prefetched` and only appended when needed.
    fn ai_start_quiz_prefetch(
        &mut self,
        ctx: &egui::Context,
        tab_id: TabId,
        attempt_id: &str,
    ) -> bool {
        let Some(attempt) = self.ai_quiz_attempts.get(attempt_id).cloned() else {
            return false;
        };
        if attempt.status != QuizAttemptStatus::Active
            || self.ai_quiz_prefetched.contains_key(attempt_id)
            || self.ai_quiz_prefetching.contains(attempt_id)
            || self.ai_attempt_conversation_running(attempt_id)
        {
            return false;
        }
        let question_number = attempt.questions.len() + 1;
        let setup = self
            .ai_quiz_setups
            .get(&attempt.quiz_id)
            .or_else(|| {
                self.ai_quiz_setups
                    .values()
                    .find(|setup| setup.id == attempt.quiz_id)
            })
            .cloned();
        let context = Self::ai_quiz_context_text(setup.as_ref(), "Quiz");
        let prompt = format!(
            "[jpdf hidden quiz request]\nPrepare question {question_number} for this quiz attempt in the background. The user is still working on an earlier question and hasn't seen this one yet. Do not mention this request.\n\n{context}\nQuestions already asked: {}\nNever repeat a previous question. Call quiz_ask_question exactly once with the prompt, the canonical answer, a concise explanation and (for multiple choice) options objects with text, correct and per-choice explanation, then end the turn without writing chat text.",
            attempt.questions.len()
        );
        let result = self.ai_start_hidden_turn(
            ctx,
            tab_id,
            WorkflowTurnCtx::QuizPrefetch {
                attempt_id: attempt_id.to_string(),
                question_number,
            },
            tools::quiz_question_tool_specs(),
            &prompt,
            tools::quiz_question_prompt(),
        );
        match result {
            Ok(()) => {
                self.ai_quiz_prefetching.insert(attempt_id.to_string());
                self.ai_quiz_prefetch_errors.remove(attempt_id);
                true
            }
            Err(message) => {
                self.ai_quiz_prefetch_errors
                    .insert(attempt_id.to_string(), message);
                false
            }
        }
    }

    /// Start the hidden grading turn for a submitted free-response answer once
    /// the tab is idle (a cancelled background prefetch may still be winding
    /// down). Reverts the submission and records an error if it cannot start.
    fn ai_try_start_quiz_grade(&mut self, ctx: &egui::Context, attempt_id: &str) -> bool {
        let Some(attempt) = self.ai_quiz_attempts.get(attempt_id).cloned() else {
            return false;
        };
        if attempt.status != QuizAttemptStatus::Active || !attempt.pending {
            return false;
        }
        let Some(question) = attempt.current_question().cloned() else {
            return false;
        };
        if question.verdict.is_some() || question.revealed {
            return false;
        }
        let Some(answer) = question.user_answer.clone() else {
            return false;
        };
        if self.ai_attempt_conversation_running(attempt_id) {
            return false;
        }
        let Some(tab_id) = self.ai_attempt_tab_id(attempt_id) else {
            return false;
        };
        let setup = self
            .ai_quiz_setups
            .get(&attempt.quiz_id)
            .or_else(|| {
                self.ai_quiz_setups
                    .values()
                    .find(|setup| setup.id == attempt.quiz_id)
            })
            .cloned();
        let context = Self::ai_quiz_context_text(setup.as_ref(), "Quiz");
        let attempt_number = question.attempts.max(1);
        let question_id = question.id.clone();
        let mut options_line = String::new();
        if !question.options.is_empty() {
            options_line = format!(
                "Options: {}\n",
                question
                    .options
                    .iter()
                    .map(|option| format!("\"{option}\""))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        let prompt = format!(
            "[jpdf hidden quiz request]\nGrade the user's free-response answer to the current quiz question.\n\n{context}\nQuestion {}: {}\n{options_line}Correct answer: {}\nExplanation: {}\nUser's answer (attempt {attempt_number}): {answer}\n\nCall quiz_record_grade now with verdict \"correct\" or \"wrong\" (plus a short hint when wrong, never revealing the answer). Do not ask another question and do not write chat text; end the turn after the tool.",
            attempt.current + 1,
            question.prompt,
            question.answer,
            if question.explanation.trim().is_empty() {
                "(none)"
            } else {
                question.explanation.trim()
            },
        );
        let started = self.ai_start_hidden_turn(
            ctx,
            tab_id,
            WorkflowTurnCtx::QuizGrade {
                attempt_id: attempt_id.to_string(),
                question_id,
                graded: false,
            },
            tools::quiz_grade_tool_specs(),
            &prompt,
            tools::quiz_grade_prompt(),
        );
        match started {
            Ok(()) => true,
            Err(message) => {
                if let Some(stored) = self.ai_quiz_attempts.get_mut(attempt_id) {
                    if let Some(current) = stored.current_question_mut()
                        && current.user_answer.is_some()
                        && current.verdict.is_none()
                    {
                        current.user_answer = None;
                        current.attempts = current.attempts.saturating_sub(1);
                    }
                    stored.pending = false;
                    stored.last_error = Some(message);
                    let updated = stored.clone();
                    self.ai_save_quiz_attempt(&updated);
                }
                false
            }
        }
    }

    /// Keep quiz attempts moving: start pending free-response grading when the
    /// tab is free, append a ready prefetched next question after a resolved
    /// latest question, and keep one next question prepared while the user is
    /// still answering.
    fn ai_quiz_tick(&mut self, ctx: &egui::Context) {
        let active_ids: Vec<String> = self
            .ai_quiz_attempts
            .iter()
            .filter(|(_, attempt)| attempt.status == QuizAttemptStatus::Active)
            .map(|(id, _)| id.clone())
            .collect();
        for attempt_id in active_ids {
            let grade_pending = self
                .ai_quiz_attempts
                .get(&attempt_id)
                .is_some_and(|attempt| {
                    attempt.pending
                        && attempt.current_question().is_some_and(|question| {
                            question.user_answer.is_some()
                                && question.verdict.is_none()
                                && !question.revealed
                        })
                });
            if grade_pending {
                if !self.ai_attempt_conversation_running(&attempt_id) {
                    self.ai_try_start_quiz_grade(ctx, &attempt_id);
                }
                continue;
            }
            let Some(attempt) = self.ai_quiz_attempts.get(&attempt_id).cloned() else {
                continue;
            };
            if attempt.questions.is_empty() || attempt.current + 1 != attempt.questions.len() {
                continue;
            }
            let Some(question) = attempt.current_question() else {
                continue;
            };
            let auto_advance = matches!(
                question.verdict,
                Some(QuizVerdict::Correct | QuizVerdict::Skipped)
            );
            let waiting_next = attempt.pending
                && (auto_advance
                    || question.revealed
                    || matches!(question.verdict, Some(QuizVerdict::Wrong)));
            if auto_advance || waiting_next {
                if let Some(next_question) = self.ai_quiz_prefetched.remove(&attempt_id) {
                    let Some(stored) = self.ai_quiz_attempts.get_mut(&attempt_id) else {
                        continue;
                    };
                    if stored.status != QuizAttemptStatus::Active {
                        continue;
                    }
                    stored.questions.push(next_question);
                    stored.current = stored.questions.len() - 1;
                    stored.pending = false;
                    stored.last_error = None;
                    let updated = stored.clone();
                    self.ai_save_quiz_attempt(&updated);
                    self.ai_quiz_prefetch_errors.remove(&attempt_id);
                    continue;
                }
                if let Some(message) = self.ai_quiz_prefetch_errors.get(&attempt_id).cloned() {
                    let needs_update =
                        self.ai_quiz_attempts
                            .get(&attempt_id)
                            .is_some_and(|stored| {
                                stored.pending
                                    || stored.last_error.as_deref() != Some(message.as_str())
                            });
                    if needs_update && let Some(stored) = self.ai_quiz_attempts.get_mut(&attempt_id)
                    {
                        stored.pending = false;
                        stored.last_error = Some(message);
                        let updated = stored.clone();
                        self.ai_save_quiz_attempt(&updated);
                    }
                    continue;
                }
                if !attempt.pending
                    && let Some(stored) = self.ai_quiz_attempts.get_mut(&attempt_id)
                {
                    stored.pending = true;
                    let updated = stored.clone();
                    self.ai_save_quiz_attempt(&updated);
                }
                if !self.ai_quiz_prefetching.contains(&attempt_id)
                    && !self.ai_attempt_conversation_running(&attempt_id)
                    && let Some(tab_id) = self.ai_attempt_tab_id(&attempt_id)
                {
                    self.ai_start_quiz_prefetch(ctx, tab_id, &attempt_id);
                }
                continue;
            }
            if !self.ai_quiz_prefetched.contains_key(&attempt_id)
                && !self.ai_quiz_prefetching.contains(&attempt_id)
                && !self.ai_quiz_prefetch_errors.contains_key(&attempt_id)
                && !self.ai_attempt_conversation_running(&attempt_id)
                && let Some(tab_id) = self.ai_attempt_tab_id(&attempt_id)
            {
                self.ai_start_quiz_prefetch(ctx, tab_id, &attempt_id);
            }
        }
    }

    fn ai_start_quiz(&mut self, ctx: &egui::Context, tab_id: TabId, quiz_id: &str) {
        let Some(tab) = self.ai_tabs.get(&tab_id) else {
            return;
        };
        let conversation_id = tab.conversation_id.clone();
        if self
            .ai_tabs
            .values()
            .any(|tab| tab.conversation_id == conversation_id && tab.running())
        {
            self.set_toast("Finish or stop the current response first.".to_string());
            return;
        }
        if !self.ai_provider_ready(tab.provider) || tab.model.is_empty() {
            self.set_toast("Connect a provider and choose a model first.".to_string());
            return;
        }
        let Some(setup) = self.ai_quiz_setups.get(quiz_id).cloned() else {
            self.set_toast("This quiz is no longer available.".to_string());
            return;
        };
        if setup.conversation_id != conversation_id {
            return;
        }
        let attempt_id = format!(
            "attempt-{}",
            util::random_uuid_v4().unwrap_or_else(|_| format!("{}", util::now_unix_secs()))
        );
        let attempt = QuizAttempt {
            id: attempt_id.clone(),
            quiz_id: quiz_id.to_string(),
            conversation_id: conversation_id.clone(),
            created_at: util::now_unix_secs(),
            status: QuizAttemptStatus::Active,
            questions: Vec::new(),
            current: 0,
            pending: false,
            last_error: None,
        };
        self.ai_quiz_attempts
            .insert(attempt_id.clone(), attempt.clone());
        self.ai_save_quiz_attempt(&attempt);
        self.ai_append_local_history(
            &conversation_id,
            &[workflow::quiz_attempt_history_item(quiz_id, &attempt_id)],
        );
        self.ai_start_quiz_next_question(ctx, tab_id, &attempt_id);
    }

    fn ai_submit_quiz_answer(&mut self, ctx: &egui::Context, _tab_id: TabId, attempt_id: &str) {
        let Some(attempt) = self.ai_quiz_attempts.get(attempt_id).cloned() else {
            return;
        };
        if attempt.status != QuizAttemptStatus::Active || attempt.pending {
            return;
        }
        if !attempt.at_last_question() {
            return;
        }
        let Some(question) = attempt.current_question().cloned() else {
            return;
        };
        if question.verdict.is_some() || question.user_answer.is_some() || question.revealed {
            return;
        }
        let Some(input) = self.ai_quiz_inputs.get(attempt_id) else {
            return;
        };
        let Some(answer) = input.answer_text(&question) else {
            return;
        };
        let attempt_number = question.attempts + 1;
        let selected_indices = input.selected_indices(&question);
        if question.has_local_grading() {
            let (verdict, feedback) = question.grade_local(&selected_indices);
            let updated = {
                let Some(stored) = self.ai_quiz_attempts.get_mut(attempt_id) else {
                    return;
                };
                let Some(current) = stored.current_question_mut() else {
                    return;
                };
                current.user_answer = Some(answer);
                current.selected_options = selected_indices;
                current.verdict = Some(verdict);
                current.feedback = feedback;
                current.revealed = false;
                current.attempts = attempt_number;
                stored.pending = false;
                stored.last_error = None;
                stored.clone()
            };
            self.ai_save_quiz_attempt(&updated);
            self.ai_quiz_tick(ctx);
            return;
        }
        // Free-response answers still need an AI grading turn. Cancel any
        // in-flight next-question prefetch so the tab frees up for grading.
        self.ai_cancel_quiz_prefetch(attempt_id);
        let updated = {
            let Some(stored) = self.ai_quiz_attempts.get_mut(attempt_id) else {
                return;
            };
            let Some(current) = stored.current_question_mut() else {
                return;
            };
            current.user_answer = Some(answer);
            current.selected_options = selected_indices;
            current.verdict = None;
            current.feedback = None;
            current.revealed = false;
            current.attempts = attempt_number;
            stored.pending = true;
            stored.last_error = None;
            stored.clone()
        };
        self.ai_save_quiz_attempt(&updated);
        self.ai_try_start_quiz_grade(ctx, attempt_id);
    }

    fn ai_handle_quiz_action(
        &mut self,
        ctx: &egui::Context,
        tab_id: TabId,
        attempt_id: &str,
        action: QuizCardAction,
    ) {
        match action {
            QuizCardAction::Submit => {
                self.ai_submit_quiz_answer(ctx, tab_id, attempt_id);
            }
            QuizCardAction::Skip => {
                let updated = {
                    let Some(attempt) = self.ai_quiz_attempts.get_mut(attempt_id) else {
                        return;
                    };
                    if attempt.pending || attempt.status != QuizAttemptStatus::Active {
                        return;
                    }
                    if !attempt.at_last_question() {
                        return;
                    }
                    let Some(question) = attempt.current_question_mut() else {
                        return;
                    };
                    if matches!(
                        question.verdict,
                        Some(QuizVerdict::Correct | QuizVerdict::Skipped)
                    ) || question.revealed
                    {
                        return;
                    }
                    question.user_answer = None;
                    question.selected_options.clear();
                    question.verdict = Some(QuizVerdict::Skipped);
                    question.feedback = None;
                    question.revealed = false;
                    attempt.pending = false;
                    attempt.last_error = None;
                    attempt.clone()
                };
                self.ai_save_quiz_attempt(&updated);
                self.ai_quiz_tick(ctx);
            }
            QuizCardAction::TryAgain => {
                let updated = {
                    let Some(attempt) = self.ai_quiz_attempts.get_mut(attempt_id) else {
                        return;
                    };
                    if attempt.pending || attempt.status != QuizAttemptStatus::Active {
                        return;
                    }
                    if !attempt.at_last_question() {
                        return;
                    }
                    let Some(question) = attempt.current_question_mut() else {
                        return;
                    };
                    question.user_answer = None;
                    question.selected_options.clear();
                    question.verdict = None;
                    question.feedback = None;
                    question.revealed = false;
                    attempt.last_error = None;
                    attempt.clone()
                };
                self.ai_quiz_prefetch_errors.remove(attempt_id);
                self.ai_save_quiz_attempt(&updated);
                if let Some(question) = updated.current_question() {
                    self.ai_quiz_inputs
                        .insert(attempt_id.to_string(), QuizInputDraft::default());
                    if let Some(input) = self.ai_quiz_inputs.get_mut(attempt_id) {
                        input.reset_for(question);
                    }
                }
                self.ai_quiz_tick(ctx);
            }
            QuizCardAction::ShowAnswer => {
                let updated = {
                    let Some(attempt) = self.ai_quiz_attempts.get_mut(attempt_id) else {
                        return;
                    };
                    if attempt.pending || attempt.status != QuizAttemptStatus::Active {
                        return;
                    }
                    if !attempt.at_last_question() {
                        return;
                    }
                    let Some(question) = attempt.current_question_mut() else {
                        return;
                    };
                    question.revealed = true;
                    attempt.last_error = None;
                    attempt.clone()
                };
                self.ai_save_quiz_attempt(&updated);
            }
            QuizCardAction::Previous => {
                let updated = {
                    let Some(attempt) = self.ai_quiz_attempts.get_mut(attempt_id) else {
                        return;
                    };
                    if attempt.pending || attempt.current == 0 {
                        return;
                    }
                    attempt.current -= 1;
                    attempt.last_error = None;
                    attempt.clone()
                };
                self.ai_save_quiz_attempt(&updated);
            }
            QuizCardAction::Next => {
                enum NextStep {
                    Save(QuizAttempt),
                    AppendPrefetched,
                    WaitForNext(QuizAttempt),
                    GenerateFirst,
                    None,
                }
                let step = {
                    let Some(attempt) = self.ai_quiz_attempts.get_mut(attempt_id) else {
                        return;
                    };
                    if attempt.status == QuizAttemptStatus::Finished {
                        if attempt.current + 1 < attempt.questions.len() {
                            attempt.current += 1;
                            NextStep::Save(attempt.clone())
                        } else {
                            NextStep::None
                        }
                    } else if attempt.pending {
                        NextStep::None
                    } else if attempt.current + 1 < attempt.questions.len() {
                        attempt.current += 1;
                        attempt.last_error = None;
                        NextStep::Save(attempt.clone())
                    } else if attempt.questions.is_empty() {
                        NextStep::GenerateFirst
                    } else if attempt
                        .current_question()
                        .is_some_and(QuizQuestion::resolved)
                    {
                        if self.ai_quiz_prefetched.contains_key(attempt_id) {
                            NextStep::AppendPrefetched
                        } else {
                            attempt.pending = true;
                            attempt.last_error = None;
                            NextStep::WaitForNext(attempt.clone())
                        }
                    } else {
                        NextStep::None
                    }
                };
                match step {
                    NextStep::Save(updated) => self.ai_save_quiz_attempt(&updated),
                    NextStep::AppendPrefetched => {
                        if let Some(question) = self.ai_quiz_prefetched.remove(attempt_id)
                            && let Some(attempt) = self.ai_quiz_attempts.get_mut(attempt_id)
                            && attempt.status == QuizAttemptStatus::Active
                        {
                            attempt.questions.push(question);
                            attempt.current = attempt.questions.len() - 1;
                            attempt.pending = false;
                            attempt.last_error = None;
                            let updated = attempt.clone();
                            self.ai_save_quiz_attempt(&updated);
                            self.ai_quiz_prefetch_errors.remove(attempt_id);
                            self.ai_quiz_tick(ctx);
                        }
                    }
                    NextStep::WaitForNext(updated) => {
                        self.ai_quiz_prefetch_errors.remove(attempt_id);
                        self.ai_save_quiz_attempt(&updated);
                        self.ai_quiz_tick(ctx);
                    }
                    NextStep::GenerateFirst => {
                        self.ai_start_quiz_next_question(ctx, tab_id, attempt_id);
                    }
                    NextStep::None => {}
                }
            }
            QuizCardAction::Finish => {
                self.ai_stop_hidden_turn_for_attempt(attempt_id);
                self.ai_quiz_prefetched.remove(attempt_id);
                self.ai_quiz_prefetching.remove(attempt_id);
                self.ai_quiz_prefetch_errors.remove(attempt_id);
                self.ai_quiz_review_open.remove(attempt_id);
                let updated = {
                    let Some(attempt) = self.ai_quiz_attempts.get_mut(attempt_id) else {
                        return;
                    };
                    if attempt.status == QuizAttemptStatus::Finished {
                        return;
                    }
                    attempt.status = QuizAttemptStatus::Finished;
                    attempt.pending = false;
                    attempt.last_error = None;
                    attempt.clone()
                };
                self.ai_save_quiz_attempt(&updated);
            }
            QuizCardAction::ToggleReview => {
                if self
                    .ai_quiz_attempts
                    .get(attempt_id)
                    .is_some_and(|attempt| attempt.status == QuizAttemptStatus::Finished)
                    && !self.ai_quiz_review_open.remove(attempt_id)
                {
                    self.ai_quiz_review_open.insert(attempt_id.to_string());
                }
            }
            QuizCardAction::StartQuiz | QuizCardAction::ViewImage(_) => {}
        }
    }

    fn ai_finish_hidden_turn(&mut self, workflow_ctx: WorkflowTurnCtx, outcome: HiddenTurnOutcome) {
        match workflow_ctx {
            WorkflowTurnCtx::QuizNext {
                attempt_id,
                previous_question_count,
            } => {
                let mut updated = None;
                if let Some(attempt) = self.ai_quiz_attempts.get_mut(&attempt_id) {
                    attempt.pending = false;
                    if attempt.status == QuizAttemptStatus::Active {
                        match &outcome {
                            HiddenTurnOutcome::Completed => {
                                if attempt.questions.len() == previous_question_count {
                                    attempt.last_error = Some(
                                        "The AI didn't return a question. Press Next to try again."
                                            .to_string(),
                                    );
                                } else {
                                    attempt.last_error = None;
                                }
                            }
                            HiddenTurnOutcome::Failed(message) => {
                                attempt.last_error = Some(message.clone());
                            }
                            HiddenTurnOutcome::Cancelled => {
                                attempt.last_error = None;
                            }
                        }
                    }
                    updated = Some(attempt.clone());
                }
                if let Some(updated) = updated {
                    self.ai_save_quiz_attempt(&updated);
                }
            }
            WorkflowTurnCtx::QuizPrefetch {
                attempt_id,
                question_number: _,
            } => {
                self.ai_quiz_prefetching.remove(&attempt_id);
                let active = self
                    .ai_quiz_attempts
                    .get(&attempt_id)
                    .is_some_and(|attempt| attempt.status == QuizAttemptStatus::Active);
                if active {
                    match &outcome {
                        HiddenTurnOutcome::Completed => {
                            if !self.ai_quiz_prefetched.contains_key(&attempt_id) {
                                self.ai_quiz_prefetch_errors.insert(
                                    attempt_id.clone(),
                                    "The AI didn't prepare the next question.".to_string(),
                                );
                            }
                        }
                        HiddenTurnOutcome::Failed(message) => {
                            self.ai_quiz_prefetch_errors
                                .insert(attempt_id.clone(), message.clone());
                        }
                        HiddenTurnOutcome::Cancelled => {}
                    }
                }
            }
            WorkflowTurnCtx::QuizGrade {
                attempt_id,
                question_id,
                graded,
            } => {
                if graded {
                    // `quiz_record_grade` already recorded the verdict; a later
                    // retry or auto-advance may already have changed pending.
                    return;
                }
                let updated = if let Some(attempt) = self.ai_quiz_attempts.get_mut(&attempt_id)
                    && attempt.status == QuizAttemptStatus::Active
                    && attempt
                        .current_question()
                        .is_some_and(|question| question.id == question_id)
                {
                    let unanswered = attempt.current_question().is_some_and(|question| {
                        question.user_answer.is_some()
                            && question.verdict.is_none()
                            && !question.revealed
                    });
                    if unanswered {
                        if let Some(question) = attempt.current_question_mut() {
                            question.user_answer = None;
                            question.attempts = question.attempts.saturating_sub(1);
                        }
                        attempt.last_error = Some(match &outcome {
                            HiddenTurnOutcome::Failed(message) => message.clone(),
                            HiddenTurnOutcome::Cancelled => {
                                "Grading was interrupted. Submit your answer again.".to_string()
                            }
                            HiddenTurnOutcome::Completed => {
                                "The AI didn't grade that answer. Submit it again.".to_string()
                            }
                        });
                    } else if let HiddenTurnOutcome::Failed(message) = &outcome {
                        attempt.last_error = Some(message.clone());
                    } else if !attempt.pending {
                        attempt.last_error = None;
                    }
                    attempt.pending = false;
                    Some(attempt.clone())
                } else {
                    None
                };
                if let Some(updated) = updated {
                    self.ai_save_quiz_attempt(&updated);
                }
            }
            WorkflowTurnCtx::Presentation { .. } | WorkflowTurnCtx::QuizAuthor { .. } => {}
        }
    }

    fn ai_finalize_normal_workflow_turn(&mut self, conversation_id: &str, ctx: WorkflowTurnCtx) {
        match ctx {
            WorkflowTurnCtx::Presentation { draft } => {
                if let Some(draft) = draft.filter(|draft| !draft.slides.is_empty()) {
                    let deck = Arc::new(PresentationDeck {
                        id: draft.id,
                        title: draft.title,
                        document_path: draft.document_path,
                        document_title: draft.document_title,
                        slides: draft.slides,
                        created_at: util::now_unix_secs(),
                    });
                    self.ai_append_local_history(
                        conversation_id,
                        &[workflow::presentation_history_item(&deck)],
                    );
                    let progress = PresentationProgress::default();
                    self.ai_save_presentation_progress(conversation_id, &deck.id, &progress);
                    self.ai_set_pending_workflow(conversation_id, None);
                    self.ai_show_presentation_slide(Arc::clone(&deck), conversation_id, 0);
                } else {
                    self.ai_set_pending_workflow(conversation_id, Some(WorkflowKind::Presentation));
                }
            }
            WorkflowTurnCtx::QuizAuthor {
                created_quiz_id,
                attempt_id,
            } => {
                self.ai_commit_quiz_author_turn(conversation_id, created_quiz_id, attempt_id);
            }
            _ => {}
        }
    }

    fn ai_abort_normal_workflow_turn(&mut self, conversation_id: &str, ctx: WorkflowTurnCtx) {
        match ctx {
            WorkflowTurnCtx::Presentation { .. } => {
                self.ai_set_pending_workflow(conversation_id, Some(WorkflowKind::Presentation));
            }
            WorkflowTurnCtx::QuizAuthor {
                created_quiz_id,
                attempt_id,
            } => {
                self.ai_commit_quiz_author_turn(conversation_id, created_quiz_id, attempt_id);
            }
            _ => {}
        }
    }

    /// Make an `@quiz` authoring turn's setup and its automatically started
    /// first attempt (with question 1) visible once the turn ends.
    fn ai_commit_quiz_author_turn(
        &mut self,
        conversation_id: &str,
        created_quiz_id: Option<String>,
        attempt_id: Option<String>,
    ) {
        let Some(quiz_id) = created_quiz_id else {
            self.ai_set_pending_workflow(conversation_id, Some(WorkflowKind::Quiz));
            return;
        };
        let mut attempt_marker = None;
        let mut orphan = None;
        if let Some(attempt_id) = attempt_id {
            let has_questions = self
                .ai_quiz_attempts
                .get(&attempt_id)
                .is_some_and(|attempt| !attempt.questions.is_empty());
            if has_questions {
                if let Some(attempt) = self.ai_quiz_attempts.get_mut(&attempt_id) {
                    attempt.pending = false;
                    attempt.last_error = None;
                    let updated = attempt.clone();
                    self.ai_save_quiz_attempt(&updated);
                }
                attempt_marker = Some(attempt_id);
            } else {
                orphan = Some(attempt_id);
            }
        }
        if let Some(attempt_id) = orphan {
            self.ai_discard_quiz_attempt(conversation_id, &attempt_id);
        }
        let mut items = vec![workflow::quiz_setup_history_item(&quiz_id)];
        if let Some(attempt_id) = attempt_marker {
            items.push(workflow::quiz_attempt_history_item(&quiz_id, &attempt_id));
        }
        self.ai_append_local_history(conversation_id, &items);
        self.ai_set_pending_workflow(conversation_id, None);
    }

    fn ai_poll_mark_jobs(&mut self) {
        let mut index = 0;
        while index < self.ai_pending_highlights.len() {
            let received = match self.ai_pending_highlights[index].receiver.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("The highlight couldn't be resolved.".to_string()))
                }
            };
            let Some(result) = received else {
                index += 1;
                continue;
            };
            let pending = self.ai_pending_highlights.remove(index);
            if !self.ai_tabs.values().any(|tab| {
                tab.conversation_id == pending.conversation_id
                    && tab.active_turn_id == Some(pending.turn_id)
            }) {
                let _ = pending
                    .reply
                    .send(ToolReply::error("The AI conversation is no longer open."));
                continue;
            }
            let rects = match result {
                Ok(rects) => rects,
                Err(message) => {
                    let _ = pending.reply.send(ToolReply::error(message));
                    continue;
                }
            };
            let mark = Annotation {
                id: new_mark_id(),
                page: pending.page,
                color: pending.color,
                kind: AnnotationKind::Highlight {
                    rects,
                    text: pending.text.clone(),
                },
            };
            match self.ai_record_mark_proposal(
                &pending.conversation_id,
                pending.turn_id,
                &pending.call_id,
                &pending.document_path,
                mark,
            ) {
                Ok(()) => {
                    let _ = pending.reply.send(ToolReply::text(format!(
                        "Created a {} highlight on page {}. It is waiting for the user to confirm or discard it in the chat.",
                        pending.color.name(),
                        pending.page
                    )));
                }
                Err(message) => {
                    let _ = pending.reply.send(ToolReply::error(message));
                }
            }
        }
    }

    fn ai_poll_workflow_jobs(&mut self) {
        let mut index = 0;
        while index < self.ai_pending_slide_batches.len() {
            let received = match self.ai_pending_slide_batches[index].receiver.try_recv() {
                Ok(result) => Some(Ok(result)),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("The slide check was interrupted.".to_string()))
                }
            };
            let Some(received) = received else {
                index += 1;
                continue;
            };
            let pending = self.ai_pending_slide_batches.remove(index);
            match received {
                Err(message) => {
                    let _ = pending.reply.send(ToolReply::error(message));
                }
                Ok(results) => {
                    let Some(current_len) = self.ai_tabs.get(&pending.tab_id).and_then(|tab| {
                        match &tab.workflow_turn {
                            Some(WorkflowTurnCtx::Presentation { draft: Some(draft) }) => {
                                Some(draft.slides.len())
                            }
                            _ => None,
                        }
                    }) else {
                        let _ = pending.reply.send(ToolReply::error(
                            "The presentation draft is no longer active.",
                        ));
                        continue;
                    };
                    let mut errors = Vec::new();
                    let mut slides = Vec::new();
                    for (offset, result) in results.into_iter().enumerate() {
                        match result {
                            Ok(slide) => slides.push(slide),
                            Err(message) => errors
                                .push(format!("Slide {}: {message}", current_len + offset + 1)),
                        }
                    }
                    if !errors.is_empty() {
                        let _ = pending.reply.send(ToolReply::error(format!(
                            "Slides were not added. Fix these and call presentation_add_slides again:\n- {}",
                            errors.join("\n- ")
                        )));
                    } else if let Some(tab) = self.ai_tabs.get_mut(&pending.tab_id)
                        && let Some(WorkflowTurnCtx::Presentation { draft: Some(draft) }) =
                            tab.workflow_turn.as_mut()
                    {
                        let first = draft.slides.len() + 1;
                        let last = first + slides.len() - 1;
                        draft.slides.extend(slides);
                        let range = if first == last {
                            format!("slide {first}")
                        } else {
                            format!("slides {first}-{last}")
                        };
                        let summary =
                            format!("Added {range} (total {} slides).", draft.slides.len());
                        let _ = pending.reply.send(ToolReply::text(summary));
                    } else {
                        let _ = pending.reply.send(ToolReply::error(
                            "The presentation draft is no longer active.",
                        ));
                    }
                }
            }
            // The removed item shifts the next batch into `index`.
        }

        let mut index = 0;
        while index < self.ai_pending_quiz_questions.len() {
            let done = {
                let pending = &mut self.ai_pending_quiz_questions[index];
                let mut receiver_index = 0;
                while receiver_index < pending.receivers.len() {
                    match pending.receivers[receiver_index].try_recv() {
                        Ok(Ok(image)) => {
                            pending.images.push(image);
                            pending.receivers.remove(receiver_index);
                        }
                        Ok(Err(message)) => {
                            pending.error = Some(message);
                            pending.receivers.remove(receiver_index);
                        }
                        Err(mpsc::TryRecvError::Empty) => receiver_index += 1,
                        Err(mpsc::TryRecvError::Disconnected) => {
                            pending.error =
                                Some("The question image couldn't be rendered.".to_string());
                            pending.receivers.remove(receiver_index);
                        }
                    }
                }
                pending.receivers.is_empty()
            };
            if !done {
                index += 1;
                continue;
            }
            let pending = self.ai_pending_quiz_questions.remove(index);
            if let Some(error) = pending.error {
                let _ = pending.reply.send(ToolReply::error(error));
                continue;
            }
            let active_quiz_turn = self.ai_tabs.get(&pending.tab_id).is_some_and(|tab| {
                tab.workflow_turn.as_ref().is_some_and(|ctx| match ctx {
                    WorkflowTurnCtx::QuizNext { .. } | WorkflowTurnCtx::QuizGrade { .. } => true,
                    WorkflowTurnCtx::QuizPrefetch { attempt_id, .. } if pending.prefetch => {
                        attempt_id == &pending.attempt_id
                    }
                    WorkflowTurnCtx::QuizAuthor {
                        attempt_id: Some(attempt_id),
                        ..
                    } if !pending.prefetch => attempt_id == &pending.attempt_id,
                    _ => false,
                })
            });
            if !active_quiz_turn {
                let _ = pending
                    .reply
                    .send(ToolReply::error("The quiz turn is no longer active."));
                continue;
            }
            let question = Self::ai_quiz_question_from_draft(
                pending.question_id.clone(),
                pending.draft.clone(),
                pending.images,
            );
            if pending.prefetch {
                let Some(attempt) = self.ai_quiz_attempts.get(&pending.attempt_id) else {
                    let _ = pending.reply.send(ToolReply::error(
                        "This quiz attempt is no longer available.",
                    ));
                    continue;
                };
                if attempt.status != QuizAttemptStatus::Active {
                    let _ = pending
                        .reply
                        .send(ToolReply::error("This quiz attempt is already finished."));
                    continue;
                }
                self.ai_quiz_prefetched
                    .insert(pending.attempt_id.clone(), question);
                self.ai_quiz_prefetch_errors.remove(&pending.attempt_id);
                let _ = pending.reply.send(ToolReply::text(
                    "Next question prepared in the background. It stays hidden until the current question resolves; end the turn without mentioning it.",
                ));
                continue;
            }
            let updated = {
                let Some(attempt) = self.ai_quiz_attempts.get_mut(&pending.attempt_id) else {
                    let _ = pending.reply.send(ToolReply::error(
                        "This quiz attempt is no longer available.",
                    ));
                    continue;
                };
                if attempt.status != QuizAttemptStatus::Active {
                    let _ = pending
                        .reply
                        .send(ToolReply::error("This quiz attempt is already finished."));
                    continue;
                }
                attempt.questions.push(question);
                attempt.current = attempt.questions.len() - 1;
                attempt.last_error = None;
                attempt.clone()
            };
            self.ai_save_quiz_attempt(&updated);
            let _ = pending.reply.send(ToolReply::text(format!(
                "Question {} is now displayed in the quiz card. Do not repeat it in chat; end the turn.",
                updated.questions.len()
            )));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn ai_handle_tool_request(
        &mut self,
        _ctx: &egui::Context,
        tab_id: TabId,
        turn_id: u64,
        call_id: String,
        name: String,
        arguments: serde_json::Value,
        reply: Sender<ToolReply>,
    ) {
        let Some(tab) = self.ai_tabs.get(&tab_id) else {
            let _ = reply.send(ToolReply::error("The AI conversation is no longer open."));
            return;
        };
        let book_path = tab.book_path.clone();
        let book_title = tab.book_title.clone();
        let conversation_id = tab.conversation_id.clone();
        match name.as_str() {
            "list_open_documents" => {
                let mut lines = Vec::new();
                let mut saw_book = false;
                for doc_rc in self.documents.values() {
                    let doc = doc_rc.borrow();
                    if doc.path == book_path {
                        saw_book = true;
                    }
                    let current = self.ai_current_page_for_path(&doc.path).unwrap_or(1);
                    lines.push(format!(
                        "- \"{}\" ({} pages, current page {}){}",
                        doc.title,
                        doc.page_count(),
                        current,
                        if doc.path == book_path {
                            " — this conversation's book"
                        } else {
                            ""
                        }
                    ));
                }
                if !saw_book {
                    lines.push(format!(
                        "- \"{book_title}\" — this conversation's book (not open in a viewer)"
                    ));
                }
                let _ = reply.send(ToolReply::text(format!(
                    "Open documents:\n{}",
                    lines.join("\n")
                )));
            }
            "get_document_info" => {
                let result = self.ai_resolve_document(&book_path, &book_title, &arguments);
                let _ = reply.send(match result {
                    Ok((path, title, pages, open)) => {
                        let mut text = format!("Title: {title}\n");
                        if let Some(pages) = pages {
                            text.push_str(&format!("Pages: {pages}\n"));
                        }
                        if open {
                            if let Some(page) = self.ai_current_page_for_path(&path) {
                                text.push_str(&format!("Current page: {page}\n"));
                            }
                            let page_size = self
                                .documents
                                .get(&path)
                                .and_then(|doc| doc.borrow().info.pages.first().copied());
                            if let Some(size) = page_size {
                                text.push_str(&format!(
                                    "Page 1 size: {:.0} x {:.0} pt\n",
                                    size.width, size.height
                                ));
                            }
                            text.push_str("Open in a viewer: yes");
                        } else {
                            text.push_str("Open in a viewer: no");
                        }
                        ToolReply::text(text)
                    }
                    Err(message) => ToolReply::error(message),
                });
            }
            "get_outline" | "search_document" | "get_page_text" | "render_page"
            | "render_region" => {
                let resolved = self.ai_resolve_document(&book_path, &book_title, &arguments);
                let (path, _title, _pages, _open) = match resolved {
                    Ok(value) => value,
                    Err(message) => {
                        let _ = reply.send(ToolReply::error(message));
                        return;
                    }
                };
                let job = match name.as_str() {
                    "get_outline" => Some(PdfJob::Outline { path, reply }),
                    "search_document" => {
                        let Some(query) = Self::ai_arg_str(&arguments, "query")
                            .map(str::trim)
                            .filter(|query| !query.is_empty())
                        else {
                            let _ = reply.send(ToolReply::error("Search query is missing."));
                            return;
                        };
                        let max_results =
                            Self::ai_arg_usize(&arguments, "max_results").unwrap_or(8);
                        Some(PdfJob::Search {
                            path,
                            query: query.to_string(),
                            max_results,
                            reply,
                        })
                    }
                    "get_page_text" => {
                        let Some(page) = Self::ai_arg_usize(&arguments, "page") else {
                            let _ = reply.send(ToolReply::error("Page number is missing."));
                            return;
                        };
                        Some(PdfJob::PageText { path, page, reply })
                    }
                    "render_page" => {
                        let Some(page) = Self::ai_arg_usize(&arguments, "page") else {
                            let _ = reply.send(ToolReply::error("Page number is missing."));
                            return;
                        };
                        let max_width =
                            Self::ai_arg_usize(&arguments, "max_width").map(|v| v as u32);
                        Some(PdfJob::RenderPage {
                            path,
                            page,
                            max_width,
                            reply,
                        })
                    }
                    "render_region" => {
                        let Some(page) = Self::ai_arg_usize(&arguments, "page") else {
                            let _ = reply.send(ToolReply::error("Page number is missing."));
                            return;
                        };
                        let (Some(x), Some(y), Some(width), Some(height)) = (
                            Self::ai_arg_f32(&arguments, "x"),
                            Self::ai_arg_f32(&arguments, "y"),
                            Self::ai_arg_f32(&arguments, "width"),
                            Self::ai_arg_f32(&arguments, "height"),
                        ) else {
                            let _ = reply.send(ToolReply::error(
                                "Region coordinates x, y, width and height are required.",
                            ));
                            return;
                        };
                        let max_width =
                            Self::ai_arg_usize(&arguments, "max_width").map(|v| v as u32);
                        Some(PdfJob::RenderRegion {
                            path,
                            page,
                            rect: NormRect::new(x, y, width, height),
                            max_width,
                            reply,
                        })
                    }
                    _ => None,
                };
                if let Some(job) = job {
                    self.ai_pdf.request(job);
                }
            }
            "get_selection" => {
                let mut best: Option<(usize, String)> = None;
                for (id, tab) in &self.tabs {
                    let doc = tab.doc.borrow();
                    if doc.path != book_path {
                        continue;
                    }
                    if let Some(info) = tab.viewer.selection_info() {
                        if self.zoom_focus == Some(*id) || doc.main_tab == Some(*id) {
                            best = Some(info);
                            break;
                        }
                        if best.is_none() {
                            best = Some(info);
                        }
                    }
                }
                let _ = reply.send(match best {
                    Some((page, text)) => {
                        ToolReply::text(format!("Selected text on page {page}:\n{text}"))
                    }
                    None => ToolReply::text(
                        "No text is currently selected in the PDF viewer.".to_string(),
                    ),
                });
            }
            "get_marks" => {
                let resolved = self.ai_resolve_document(&book_path, &book_title, &arguments);
                let (path, _title, _pages, _open) = match resolved {
                    Ok(value) => value,
                    Err(message) => {
                        let _ = reply.send(ToolReply::error(message));
                        return;
                    }
                };
                let Some(doc_rc) = self.documents.get(&path) else {
                    let _ = reply.send(ToolReply::error(
                        "This book isn't open in a viewer right now.",
                    ));
                    return;
                };
                let page_filter = Self::ai_arg_usize(&arguments, "page");
                let doc = doc_rc.borrow();
                let mut lines = Vec::new();
                for annotation in &doc.annotations {
                    if let Some(page) = page_filter
                        && annotation.page != page
                    {
                        continue;
                    }
                    let snippet = annotation
                        .snippet()
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    let snippet: String = if snippet.chars().count() > 140 {
                        let mut text: String = snippet.chars().take(140).collect();
                        text.push('…');
                        text
                    } else {
                        snippet
                    };
                    lines.push(format!(
                        "- Page {} — {}: {}",
                        annotation.page,
                        annotation.label(),
                        snippet
                    ));
                    if lines.len() >= 60 {
                        lines.push("- …more marks omitted…".to_string());
                        break;
                    }
                }
                let _ = reply.send(if lines.is_empty() {
                    ToolReply::text("No marks found.".to_string())
                } else {
                    ToolReply::text(format!("Marks:\n{}", lines.join("\n")))
                });
            }
            "navigate_to_page" => {
                let Some(page) = Self::ai_arg_usize(&arguments, "page") else {
                    let _ = reply.send(ToolReply::error("Page number is missing."));
                    return;
                };
                let resolved = self.ai_resolve_document(&book_path, &book_title, &arguments);
                let (path, _title, pages, _open) = match resolved {
                    Ok(value) => value,
                    Err(message) => {
                        let _ = reply.send(ToolReply::error(message));
                        return;
                    }
                };
                if let Some(count) = pages
                    && (page == 0 || page > count)
                {
                    let _ = reply.send(ToolReply::error(format!(
                        "Page {page} is out of range (the document has {count} pages)."
                    )));
                    return;
                }
                let mut moved = 0usize;
                for tab in self.tabs.values_mut() {
                    if tab.doc.borrow().path == path {
                        tab.viewer.go_to_page_transient(page);
                        moved += 1;
                    }
                }
                if moved == 0 {
                    let _ = reply.send(ToolReply::error(
                        "This document isn't open in a viewer, so it can't be navigated.",
                    ));
                    return;
                }
                let _ = reply.send(ToolReply::text(format!("Moved the viewer to page {page}.")));
            }
            "add_note" => {
                let Some(page) = Self::ai_arg_usize(&arguments, "page") else {
                    let _ = reply.send(ToolReply::error("Page number is missing."));
                    return;
                };
                let Some(text) = Self::ai_arg_str(&arguments, "text")
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                else {
                    let _ = reply.send(ToolReply::error("Note text is missing."));
                    return;
                };
                let text: String = text
                    .chars()
                    .take(crate::storage::limits::MAX_NOTE_CHARS)
                    .collect();
                let color = match Self::ai_arg_str(&arguments, "color")
                    .map(str::trim)
                    .filter(|color| !color.is_empty())
                {
                    None => MarkColor::Yellow,
                    Some(name) => match MarkColor::parse(&name.to_ascii_lowercase()) {
                        Some(color) if MarkColor::note_palette().contains(&color) => color,
                        _ => {
                            let _ = reply.send(ToolReply::error(
                                "Note colour must be yellow, green, blue or pink.",
                            ));
                            return;
                        }
                    },
                };
                let resolved = self.ai_resolve_document(&book_path, &book_title, &arguments);
                let (path, _title, _pages, _open) = match resolved {
                    Ok(value) => value,
                    Err(message) => {
                        let _ = reply.send(ToolReply::error(message));
                        return;
                    }
                };
                let Some(doc_rc) = self.documents.get(&path).cloned() else {
                    let _ = reply.send(ToolReply::error(
                        "This book isn't open in a viewer right now.",
                    ));
                    return;
                };
                let page_count = doc_rc.borrow().page_count();
                if page == 0 || page > page_count {
                    let _ = reply.send(ToolReply::error(format!(
                        "Page {page} is out of range (the document has {page_count} pages)."
                    )));
                    return;
                }
                let x_arg = arguments.get("x").filter(|value| !value.is_null());
                let y_arg = arguments.get("y").filter(|value| !value.is_null());
                let (x, y) = match (x_arg, y_arg) {
                    (None, None) => {
                        let existing_notes = doc_rc
                            .borrow()
                            .annotations
                            .iter()
                            .filter(|annotation| {
                                annotation.page == page
                                    && matches!(annotation.kind, AnnotationKind::Note { .. })
                            })
                            .count();
                        (
                            0.68,
                            (0.08 + existing_notes as f32 * 0.06).clamp(0.04, 0.84),
                        )
                    }
                    (Some(_), Some(_)) => {
                        let (Some(x), Some(y)) = (
                            Self::ai_arg_f32(&arguments, "x"),
                            Self::ai_arg_f32(&arguments, "y"),
                        ) else {
                            let _ = reply.send(ToolReply::error(
                                "Note position x and y must be numbers between 0 and 1.",
                            ));
                            return;
                        };
                        if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) {
                            let _ = reply.send(ToolReply::error(
                                "Note position x and y must be between 0 and 1.",
                            ));
                            return;
                        }
                        (x, y)
                    }
                    _ => {
                        let _ = reply.send(ToolReply::error(
                            "Provide both x and y, or omit both to place the note automatically.",
                        ));
                        return;
                    }
                };
                let mark = Annotation {
                    id: new_mark_id(),
                    page,
                    color,
                    kind: AnnotationKind::Note {
                        x: crate::storage::round_norm(x),
                        y: crate::storage::round_norm(y),
                        text,
                    },
                };
                match self.ai_record_mark_proposal(&conversation_id, turn_id, &call_id, &path, mark)
                {
                    Ok(()) => {
                        let _ = reply.send(ToolReply::text(format!(
                            "Created a {} note on page {page}. It is waiting for the user to confirm or discard it in the chat.",
                            color.name()
                        )));
                    }
                    Err(message) => {
                        let _ = reply.send(ToolReply::error(message));
                    }
                }
            }
            "add_highlight" => {
                let Some(page) = Self::ai_arg_usize(&arguments, "page") else {
                    let _ = reply.send(ToolReply::error("Page number is missing."));
                    return;
                };
                let Some(text) = Self::ai_arg_str(&arguments, "text")
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                else {
                    let _ = reply.send(ToolReply::error("Text to highlight is missing."));
                    return;
                };
                let text: String = text
                    .chars()
                    .take(crate::storage::limits::MAX_HIGHLIGHT_TEXT)
                    .collect();
                let color = match Self::ai_arg_str(&arguments, "color")
                    .map(str::trim)
                    .filter(|color| !color.is_empty())
                {
                    None => MarkColor::Yellow,
                    Some(name) => match MarkColor::parse(&name.to_ascii_lowercase()) {
                        Some(color) if MarkColor::highlight_palette().contains(&color) => color,
                        _ => {
                            let _ = reply.send(ToolReply::error(
                                "Highlight colour must be yellow, green, blue, pink or orange.",
                            ));
                            return;
                        }
                    },
                };
                let resolved = self.ai_resolve_document(&book_path, &book_title, &arguments);
                let (path, _title, _pages, _open) = match resolved {
                    Ok(value) => value,
                    Err(message) => {
                        let _ = reply.send(ToolReply::error(message));
                        return;
                    }
                };
                let Some(doc_rc) = self.documents.get(&path).cloned() else {
                    let _ = reply.send(ToolReply::error(
                        "This book isn't open in a viewer right now.",
                    ));
                    return;
                };
                let page_count = doc_rc.borrow().page_count();
                if page == 0 || page > page_count {
                    let _ = reply.send(ToolReply::error(format!(
                        "Page {page} is out of range (the document has {page_count} pages)."
                    )));
                    return;
                }
                let (tx, rx) = mpsc::channel();
                self.ai_pending_highlights.push(PendingAiHighlight {
                    conversation_id: conversation_id.clone(),
                    turn_id,
                    call_id: call_id.clone(),
                    document_path: path.clone(),
                    page,
                    text,
                    color,
                    reply,
                    receiver: rx,
                });
                self.ai_pdf.request(PdfJob::ResolveHighlightText {
                    path,
                    page,
                    text: Self::ai_arg_str(&arguments, "text")
                        .map(str::trim)
                        .unwrap_or("")
                        .to_string(),
                    reply: tx,
                });
            }
            "presentation_start" => {
                let active_draft = self.ai_tabs.get(&tab_id).is_some_and(|tab| {
                    matches!(
                        tab.workflow_turn,
                        Some(WorkflowTurnCtx::Presentation { .. })
                    )
                });
                if !active_draft {
                    let _ = reply.send(ToolReply::error(
                        "presentation_start is only available in a @presentation turn.",
                    ));
                    return;
                }
                let Some(title) = Self::ai_arg_str(&arguments, "title")
                    .map(str::trim)
                    .filter(|title| !title.is_empty())
                else {
                    let _ = reply.send(ToolReply::error(
                        "presentation_start needs a non-empty title.",
                    ));
                    return;
                };
                let title: String = title.chars().take(120).collect();
                let requested = Self::ai_arg_str(&arguments, "document");
                let (path, doc_title, pages) =
                    match self.ai_resolve_workspace_document(requested, &book_path, &book_title) {
                        Ok(found) => found,
                        Err(message) => {
                            let _ = reply.send(ToolReply::error(message));
                            return;
                        }
                    };
                let deck_id = format!(
                    "deck-{}",
                    util::random_uuid_v4().unwrap_or_else(|_| format!("{}", util::now_unix_secs()))
                );
                let Some(tab) = self.ai_tabs.get_mut(&tab_id) else {
                    let _ = reply.send(ToolReply::error("The AI conversation is no longer open."));
                    return;
                };
                let Some(WorkflowTurnCtx::Presentation { draft }) = tab.workflow_turn.as_mut()
                else {
                    let _ = reply.send(ToolReply::error(
                        "presentation_start is only available in a @presentation turn.",
                    ));
                    return;
                };
                if draft.is_some() {
                    let _ = reply.send(ToolReply::error(
                        "A presentation draft is already started. Add slides with presentation_add_slides.",
                    ));
                    return;
                }
                *draft = Some(PresentationDraft {
                    id: deck_id,
                    title: title.clone(),
                    document_path: path,
                    document_title: doc_title.clone(),
                    slides: Vec::new(),
                });
                let _ = reply.send(ToolReply::text(format!(
                    "Presentation \"{title}\" started for \"{doc_title}\" ({pages} pages). Add 1-3 slides at a time with presentation_add_slides, then call presentation_finish."
                )));
            }
            "presentation_add_slides" => {
                let document_path = {
                    let Some(tab) = self.ai_tabs.get(&tab_id) else {
                        let _ =
                            reply.send(ToolReply::error("The AI conversation is no longer open."));
                        return;
                    };
                    match &tab.workflow_turn {
                        Some(WorkflowTurnCtx::Presentation { draft: Some(draft) }) => {
                            draft.document_path.clone()
                        }
                        Some(WorkflowTurnCtx::Presentation { draft: None }) => {
                            let _ = reply.send(ToolReply::error(
                                "Call presentation_start before adding slides.",
                            ));
                            return;
                        }
                        _ => {
                            let _ = reply.send(ToolReply::error(
                                "presentation_add_slides is only available in a @presentation turn.",
                            ));
                            return;
                        }
                    }
                };
                let slides = match workflow::parse_presentation_slides(&arguments) {
                    Ok(slides) => slides,
                    Err(message) => {
                        let _ = reply.send(ToolReply::error(message));
                        return;
                    }
                };
                let (tx, rx) = mpsc::channel();
                self.ai_pdf.request(PdfJob::ResolveSlides {
                    path: document_path,
                    slides,
                    reply: tx,
                });
                self.ai_pending_slide_batches
                    .push(PendingPresentationBatch {
                        tab_id,
                        reply,
                        receiver: rx,
                    });
            }
            "presentation_finish" => {
                let summary = match self
                    .ai_tabs
                    .get(&tab_id)
                    .and_then(|tab| tab.workflow_turn.as_ref())
                {
                    Some(WorkflowTurnCtx::Presentation {
                        draft: Some(draft),
                    }) if !draft.slides.is_empty() => Ok(draft.slides.len()),
                    Some(WorkflowTurnCtx::Presentation { .. }) => {
                        Err("Add at least one slide with presentation_add_slides before presentation_finish.".to_string())
                    }
                    _ => Err(
                        "presentation_finish is only available in a @presentation turn."
                            .to_string(),
                    ),
                };
                match summary {
                    Ok(count) => {
                        let _ = reply.send(ToolReply::text(format!(
                            "Presentation finalized with {count} slide{}. The presentation tab opens when this turn ends; end with at most one short sentence.",
                            if count == 1 { "" } else { "s" }
                        )));
                    }
                    Err(message) => {
                        let _ = reply.send(ToolReply::error(message));
                    }
                }
            }
            "quiz_create" => {
                let (is_author, already) = match self
                    .ai_tabs
                    .get(&tab_id)
                    .and_then(|tab| tab.workflow_turn.as_ref())
                {
                    Some(WorkflowTurnCtx::QuizAuthor {
                        created_quiz_id, ..
                    }) => (true, created_quiz_id.is_some()),
                    _ => (false, false),
                };
                if !is_author {
                    let _ = reply.send(ToolReply::error(
                        "quiz_create is only available in an @quiz turn.",
                    ));
                    return;
                }
                if already {
                    let _ = reply.send(ToolReply::error(
                        "A quiz setup was already created this turn.",
                    ));
                    return;
                }
                let (title, scope, instructions) = match workflow::parse_quiz_create(&arguments) {
                    Ok(values) => values,
                    Err(message) => {
                        let _ = reply.send(ToolReply::error(message));
                        return;
                    }
                };
                let quiz_id = format!(
                    "quiz-{}",
                    util::random_uuid_v4().unwrap_or_else(|_| format!("{}", util::now_unix_secs()))
                );
                let setup = QuizSetup {
                    id: quiz_id.clone(),
                    conversation_id: conversation_id.clone(),
                    title,
                    scope,
                    instructions,
                    created_at: util::now_unix_secs(),
                };
                self.ai_quiz_setups.insert(quiz_id.clone(), setup.clone());
                self.ai_save_quiz_setup(&setup);
                if let Some(tab) = self.ai_tabs.get_mut(&tab_id)
                    && let Some(WorkflowTurnCtx::QuizAuthor {
                        created_quiz_id, ..
                    }) = tab.workflow_turn.as_mut()
                {
                    *created_quiz_id = Some(quiz_id);
                }
                let _ = reply.send(ToolReply::text(
                    "Quiz setup created. Call quiz_ask_question exactly once now for question 1 of the automatically started first attempt (prompt, canonical answer, explanation, and options objects for multiple choice). The setup and question 1 will appear together when this turn ends. Don't write the question in chat; after the tool succeeds, write at most one short confirmation sentence and end the turn.",
                ));
            }
            "quiz_ask_question" => {
                enum AskMode {
                    Next {
                        attempt_id: String,
                    },
                    Prefetch {
                        attempt_id: String,
                    },
                    Author {
                        quiz_id: String,
                        attempt_id: Option<String>,
                    },
                }
                let workflow = self
                    .ai_tabs
                    .get(&tab_id)
                    .and_then(|tab| tab.workflow_turn.clone());
                let mode = match workflow {
                    Some(WorkflowTurnCtx::QuizNext { attempt_id, .. }) => {
                        AskMode::Next { attempt_id }
                    }
                    Some(WorkflowTurnCtx::QuizPrefetch {
                        attempt_id,
                        question_number,
                    }) => {
                        let Some(attempt) = self.ai_quiz_attempts.get(&attempt_id) else {
                            let _ = reply.send(ToolReply::error(
                                "This quiz attempt is no longer available.",
                            ));
                            return;
                        };
                        if attempt.status != QuizAttemptStatus::Active {
                            let _ = reply
                                .send(ToolReply::error("This quiz attempt is already finished."));
                            return;
                        }
                        if attempt.questions.len() + 1 != question_number {
                            let _ = reply.send(ToolReply::error(
                                "The quiz moved on; this background question is no longer needed.",
                            ));
                            return;
                        }
                        if self.ai_quiz_prefetched.contains_key(&attempt_id) {
                            let _ = reply.send(ToolReply::error(
                                "A next question is already prepared; don't ask another.",
                            ));
                            return;
                        }
                        AskMode::Prefetch { attempt_id }
                    }
                    Some(WorkflowTurnCtx::QuizAuthor {
                        created_quiz_id,
                        attempt_id,
                    }) => {
                        let Some(quiz_id) = created_quiz_id else {
                            let _ = reply.send(ToolReply::error(
                                "Call quiz_create before quiz_ask_question for the first question.",
                            ));
                            return;
                        };
                        AskMode::Author {
                            quiz_id,
                            attempt_id,
                        }
                    }
                    Some(WorkflowTurnCtx::QuizGrade { .. }) => {
                        let _ = reply.send(ToolReply::error(
                            "quiz_ask_question isn't available while grading; only call quiz_record_grade.",
                        ));
                        return;
                    }
                    _ => {
                        let _ = reply.send(ToolReply::error(
                            "quiz_ask_question is only available in a live quiz turn.",
                        ));
                        return;
                    }
                };
                let draft = match workflow::parse_quiz_question(&arguments) {
                    Ok(draft) => draft,
                    Err(message) => {
                        let _ = reply.send(ToolReply::error(message));
                        return;
                    }
                };
                let (attempt_id, prefetch) = match mode {
                    AskMode::Next { attempt_id } => (attempt_id, false),
                    AskMode::Prefetch { attempt_id } => (attempt_id, true),
                    AskMode::Author {
                        quiz_id,
                        attempt_id,
                    } => {
                        if let Some(attempt_id) = attempt_id {
                            (attempt_id, false)
                        } else {
                            let attempt_id = format!(
                                "attempt-{}",
                                util::random_uuid_v4()
                                    .unwrap_or_else(|_| format!("{}", util::now_unix_secs()))
                            );
                            let attempt = QuizAttempt {
                                id: attempt_id.clone(),
                                quiz_id,
                                conversation_id: conversation_id.clone(),
                                created_at: util::now_unix_secs(),
                                status: QuizAttemptStatus::Active,
                                questions: Vec::new(),
                                current: 0,
                                pending: false,
                                last_error: None,
                            };
                            self.ai_quiz_attempts
                                .insert(attempt_id.clone(), attempt.clone());
                            if let Some(tab) = self.ai_tabs.get_mut(&tab_id)
                                && let Some(WorkflowTurnCtx::QuizAuthor {
                                    attempt_id: slot, ..
                                }) = tab.workflow_turn.as_mut()
                            {
                                *slot = Some(attempt_id.clone());
                            }
                            (attempt_id, false)
                        }
                    }
                };
                let Some(attempt) = self.ai_quiz_attempts.get(&attempt_id).cloned() else {
                    let _ = reply.send(ToolReply::error(
                        "This quiz attempt is no longer available.",
                    ));
                    return;
                };
                if attempt.status != QuizAttemptStatus::Active {
                    let _ = reply.send(ToolReply::error("This quiz attempt is already finished."));
                    return;
                }
                if !prefetch
                    && let Some(current) = attempt.current_question()
                    && !current.resolved()
                {
                    let _ = reply.send(ToolReply::error(
                        "The current question isn't resolved yet. Don't ask a new question until it is correct or the answer is shown.",
                    ));
                    return;
                }
                let question_number = attempt.questions.len() + 1;
                let question_id = if call_id.trim().is_empty() {
                    format!("q-{question_number}-{}", util::now_unix_secs())
                } else {
                    format!("q-{}-{question_number}", call_id)
                };
                if draft.images.is_empty() {
                    let question =
                        Self::ai_quiz_question_from_draft(question_id, draft, Vec::new());
                    if prefetch {
                        self.ai_quiz_prefetched.insert(attempt_id.clone(), question);
                        self.ai_quiz_prefetch_errors.remove(&attempt_id);
                        let _ = reply.send(ToolReply::text(
                            "Next question prepared in the background. It stays hidden until the current question resolves; end the turn without mentioning it.",
                        ));
                    } else {
                        let updated = {
                            let Some(stored) = self.ai_quiz_attempts.get_mut(&attempt_id) else {
                                let _ = reply.send(ToolReply::error(
                                    "This quiz attempt is no longer available.",
                                ));
                                return;
                            };
                            stored.questions.push(question);
                            stored.current = stored.questions.len() - 1;
                            stored.last_error = None;
                            stored.clone()
                        };
                        self.ai_save_quiz_attempt(&updated);
                        let _ = reply.send(ToolReply::text(format!(
                            "Question {} is now displayed in the quiz card. Do not repeat it in chat; end the turn.",
                            updated.questions.len()
                        )));
                    }
                } else {
                    let Some(book_path) =
                        self.ai_tabs.get(&tab_id).map(|tab| tab.book_path.clone())
                    else {
                        let _ =
                            reply.send(ToolReply::error("The AI conversation is no longer open."));
                        return;
                    };
                    let mut receivers = Vec::new();
                    for image in &draft.images {
                        let (tx, rx) = mpsc::channel();
                        self.ai_pdf.request(PdfJob::RenderQuizImage {
                            path: book_path.clone(),
                            page: image.page,
                            rect: image.rect,
                            max_width: 1000,
                            reply: tx,
                        });
                        receivers.push(rx);
                    }
                    self.ai_pending_quiz_questions.push(PendingQuizQuestion {
                        tab_id,
                        attempt_id,
                        question_id,
                        draft,
                        reply,
                        receivers,
                        images: Vec::new(),
                        error: None,
                        prefetch,
                    });
                }
            }
            "quiz_record_grade" => {
                let workflow = self
                    .ai_tabs
                    .get(&tab_id)
                    .and_then(|tab| tab.workflow_turn.clone());
                let Some(WorkflowTurnCtx::QuizGrade {
                    attempt_id,
                    question_id,
                    graded,
                }) = workflow
                else {
                    let _ = reply.send(ToolReply::error(
                        "quiz_record_grade is only available while grading a quiz answer.",
                    ));
                    return;
                };
                if graded {
                    let _ = reply.send(ToolReply::error(
                        "The grade was already recorded for this answer.",
                    ));
                    return;
                }
                let verdict = match Self::ai_arg_str(&arguments, "verdict")
                    .map(str::trim)
                    .unwrap_or("")
                {
                    "correct" => QuizVerdict::Correct,
                    "wrong" => QuizVerdict::Wrong,
                    _ => {
                        let _ = reply.send(ToolReply::error(
                            "verdict must be \"correct\" or \"wrong\".",
                        ));
                        return;
                    }
                };
                let hint = Self::ai_arg_str(&arguments, "hint")
                    .map(str::trim)
                    .filter(|hint| !hint.is_empty())
                    .map(|hint| hint.chars().take(500).collect::<String>());
                let updated = {
                    let Some(attempt) = self.ai_quiz_attempts.get_mut(&attempt_id) else {
                        let _ = reply.send(ToolReply::error(
                            "This quiz attempt is no longer available.",
                        ));
                        return;
                    };
                    if attempt.status != QuizAttemptStatus::Active {
                        let _ =
                            reply.send(ToolReply::error("This quiz attempt is already finished."));
                        return;
                    }
                    let Some(question) = attempt.current_question_mut() else {
                        let _ = reply.send(ToolReply::error(
                            "There is no current quiz question to grade.",
                        ));
                        return;
                    };
                    if question.id != question_id
                        || question.user_answer.is_none()
                        || question.verdict.is_some()
                    {
                        let _ = reply.send(ToolReply::error(
                            "There is no unanswered submission to grade for the current question.",
                        ));
                        return;
                    }
                    question.verdict = Some(verdict);
                    question.feedback = if verdict == QuizVerdict::Wrong {
                        hint
                    } else {
                        None
                    };
                    attempt.pending = false;
                    attempt.last_error = None;
                    attempt.clone()
                };
                if let Some(tab) = self.ai_tabs.get_mut(&tab_id)
                    && let Some(WorkflowTurnCtx::QuizGrade { graded, .. }) =
                        tab.workflow_turn.as_mut()
                {
                    *graded = true;
                }
                self.ai_save_quiz_attempt(&updated);
                let message = if verdict == QuizVerdict::Correct {
                    "Grade recorded: correct. End the turn; the next question is prepared separately."
                } else {
                    "Grade recorded: wrong. Do not ask another question; the card shows Try again and Show answer."
                };
                let _ = reply.send(ToolReply::text(message));
            }
            other => {
                let _ = reply.send(ToolReply::error(format!("Unknown tool \"{other}\".")));
            }
        }
    }

    fn ai_handle_ask_region(
        &mut self,
        ctx: &egui::Context,
        book_path: &str,
        book_title: &str,
        page: usize,
        rect: NormRect,
    ) {
        let Some(tab_id) = self.ai_open_for_book(ctx, book_path, book_title, true) else {
            return;
        };
        let conversation_id = match self.ai_tabs.get(&tab_id) {
            Some(tab) => {
                if tab.running() {
                    self.set_toast(
                        "Finish or stop the current response before asking about a region."
                            .to_string(),
                    );
                    return;
                }
                tab.conversation_id.clone()
            }
            None => return,
        };
        if !self.ai_provider_ready(self.ai_tabs[&tab_id].provider) {
            if let Some(tab) = self.ai_tabs.get_mut(&tab_id) {
                tab.error = Some("Connect a provider in Settings → AI.".to_string());
                tab.error_usage_limit = false;
            }
            return;
        }
        if let Some(tab) = self.ai_tabs.get_mut(&tab_id) {
            tab.pending_region = Some((page, rect));
            tab.error = None;
            tab.error_usage_limit = false;
        }
        let (tx, rx) = mpsc::channel();
        self.ai_pending_crops.push(PendingCrop {
            tab_id,
            conversation_id,
            page,
            rect,
            receiver: rx,
        });
        self.ai_pdf.request(PdfJob::RenderRegion {
            path: book_path.to_string(),
            page,
            rect,
            max_width: Some(1400),
            reply: tx,
        });
    }

    fn ai_handle_ask_selection(
        &mut self,
        ctx: &egui::Context,
        book_path: &str,
        book_title: &str,
        page: usize,
        text: String,
    ) {
        let Some(tab_id) = self.ai_open_for_book(ctx, book_path, book_title, true) else {
            return;
        };
        let Some(tab) = self.ai_tabs.get_mut(&tab_id) else {
            return;
        };
        if tab.running() {
            self.set_toast(
                "Finish or stop the current response before asking about a passage.".to_string(),
            );
            return;
        }
        let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let snippet: String = collapsed.chars().take(1500).collect();
        let prompt = format!("Explain this passage from page {page}:\n\"{snippet}\"");
        if tab.composer_text.trim().is_empty() {
            tab.composer_text = prompt;
        } else {
            tab.composer_text.push_str("\n\n");
            tab.composer_text.push_str(&prompt);
        }
        tab.focus_composer_frames = 2;
        tab.error = None;
        tab.error_usage_limit = false;
    }

    fn ai_poll_pending_crops(&mut self) {
        let mut finished = Vec::new();
        let mut index = 0;
        while index < self.ai_pending_crops.len() {
            match self.ai_pending_crops[index].receiver.try_recv() {
                Ok(reply) => {
                    let crop = self.ai_pending_crops.remove(index);
                    finished.push((crop, reply));
                }
                Err(mpsc::TryRecvError::Empty) => index += 1,
                Err(mpsc::TryRecvError::Disconnected) => {
                    let crop = self.ai_pending_crops.remove(index);
                    finished.push((
                        crop,
                        ToolReply::error("Couldn't render the selected region."),
                    ));
                }
            }
        }
        for (crop, reply) in finished {
            let Some(tab) = self.ai_tabs.get_mut(&crop.tab_id) else {
                continue;
            };
            if tab.conversation_id != crop.conversation_id {
                continue;
            }
            tab.pending_region = None;
            if reply.result.is_error || reply.result.images.is_empty() {
                tab.error = Some(if reply.result.text.trim().is_empty() {
                    "Couldn't render the selected region.".to_string()
                } else {
                    reply.result.text
                });
                tab.error_usage_limit = false;
                continue;
            }
            tab.composer_images.extend(reply.result.images);
            let region = format!(
                "page {} (x={:.2}, y={:.2}, width={:.2}, height={:.2} of the page)",
                crop.page, crop.rect.x, crop.rect.y, crop.rect.w, crop.rect.h
            );
            if tab.composer_text.trim().is_empty() {
                tab.composer_text = format!("Explain this region on {region}.");
            } else {
                tab.composer_text
                    .push_str(&format!("\n\n[Selected region: {region}]"));
            }
            tab.focus_composer_frames = 2;
        }
    }

    fn ai_handle_view_actions(&mut self, ctx: &egui::Context) {
        let actions: Vec<(TabId, ViewerAiAction)> = self
            .tabs
            .iter_mut()
            .filter_map(|(id, tab)| tab.viewer.take_ai_action().map(|action| (*id, action)))
            .collect();
        for (tab_id, action) in actions {
            let (book_path, book_title) = match self.tabs.get(&tab_id) {
                Some(tab) => {
                    let doc = tab.doc.borrow();
                    (doc.path.clone(), doc.title.clone())
                }
                None => continue,
            };
            match action {
                ViewerAiAction::AskRegion { page, rect } => {
                    self.ai_handle_ask_region(ctx, &book_path, &book_title, page, rect);
                }
                ViewerAiAction::AskSelection { page, text } => {
                    self.ai_handle_ask_selection(ctx, &book_path, &book_title, page, text);
                }
            }
        }
    }
}

impl JpdfApp {
    // ---------------------------------------------------------------------
    // AI tab chrome and chat UI
    // ---------------------------------------------------------------------

    fn open_ai_settings(&mut self, ctx: &egui::Context) {
        self.show_library = true;
        self.home_page = HomePage::Settings;
        self.zoom_focus = None;
        self.drawer_open = false;
        self.open_menu = None;
        self.page_input = None;
        self.workspace_dirty = true;
        self.ai_ensure_loaded(ctx);
    }

    fn ai_stage_ui(
        &mut self,
        ui: &mut Ui,
        pal: &Palette,
        tab_id: TabId,
        window_popout: Option<PopoutId>,
    ) {
        self.ai_ensure_loaded(ui.ctx());
        let Some(snapshot) = self.ai_tabs.get(&tab_id) else {
            ui.allocate_space(ui.available_size());
            return;
        };
        let provider = snapshot.provider;
        let model = snapshot.model.clone();
        let model_info = self.ai_model_info(provider, &model).cloned();
        let provider_ready = self.ai_provider_ready(provider);
        let models_loading = self.ai_state.models_loading;
        let models_error = self.ai_state.models_error.clone();
        let models_snapshot: Vec<ModelInfo> = self
            .ai_state
            .models
            .iter()
            .filter(|info| ai_model_enabled(&self.settings, info.provider, &info.id))
            .cloned()
            .collect();
        let chatgpt_ready = self.ai_provider_ready(ProviderId::ChatGpt);
        let go_ready = self.ai_provider_ready(ProviderId::OpenCodeGo);
        let zoom = snapshot.zoom;
        let conversation_id = snapshot.conversation_id.clone();
        let book_path = snapshot.book_path.clone();
        let model_name = self
            .ai_model_info(provider, &model)
            .map(|info| info.name.clone())
            .unwrap_or_else(|| model.clone());
        let model_label = if model.is_empty() {
            "Choose model".to_string()
        } else {
            format!("{} / {}", provider.label(), model_name)
        };
        let effort_options = model_info
            .as_ref()
            .map(|info| info.reasoning_efforts.clone())
            .unwrap_or_default();
        let effort = ai_effective_effort(&self.ai_state.models, provider, &model, &snapshot.effort);
        let effort_label = ai_effort_label(&effort);
        let show_effort = provider_ready && !model.is_empty() && !effort_options.is_empty();

        enum Action {
            SelectConversation(String),
            NewChat,
            RenameConversation(String, String),
            DeleteConversation(String),
            SetModel(ModelSelection),
            SetEffort(String),
            Send,
            Stop,
            RemoveImage(usize),
            RemoveFile(u64),
            AttachFiles,
            OpenSettings,
            OpenUsage,
            ViewImage(ImageAttachment),
            Presentation(Arc<PresentationDeck>, PresentationCardAction),
            QuizStart(String),
            QuizStep(String, QuizCardAction),
        }
        let mut actions: Vec<Action> = Vec::new();
        let mut mark_actions: Vec<(String, AiMarkProposalButton)> = Vec::new();

        let composer_side = ((ui.available_width() - 780.0) * 0.5).clamp(16.0, 240.0) as i8;
        let mut model_anchor: Option<Response> = None;
        let mut effort_anchor: Option<Response> = None;
        let mut history_anchor: Option<Response> = None;
        let mut mention_anchor: Option<(Response, Vec<WorkflowKind>, MentionQuery)> = None;
        let composer = egui::Panel::bottom(Id::unique(("jpdf-ai-composer-panel", tab_id)))
            .frame(
                Frame::NONE
                    .fill(pal.surface)
                    .inner_margin(Margin::symmetric(composer_side, 10)),
            )
            .show(ui, |ui| {
                let Some(tab) = self.ai_tabs.get_mut(&tab_id) else {
                    return;
                };
                let textures = &mut self.ai_image_textures;
                let ctx = ui.ctx().clone();
                let ready = provider_ready && !tab.model.is_empty();
                let running = tab.user_running();
                let model_accepts_images = model_info
                    .as_ref()
                    .map(|i| i.supports_images)
                    .unwrap_or(true);
                let composer_id = Id::unique(("jpdf-ai-composer", tab_id));
                let was_focused = ui.memory(|memory| memory.has_focus(composer_id));
                // egui-winit turns Ctrl+V into Event::Paste (text) or
                // Event::PasteImage (image only) and consumes the key event, so
                // handle both plus a raw Ctrl+V signal as a fallback.
                let (paste_image, paste_text) = if was_focused {
                    ui.input(|input| {
                        let mut image = None;
                        let mut text = false;
                        for event in &input.events {
                            match event {
                                egui::Event::PasteImage(image_event) if image.is_none() => {
                                    image = Some(image_event.clone());
                                }
                                egui::Event::Paste(_) => text = true,
                                _ => {}
                            }
                        }
                        (image, text)
                    })
                } else {
                    (None, false)
                };
                let raw_paste = was_focused
                    && ui.input(|input| input.key_pressed(Key::V) && input.modifiers.command);
                let pasted_png = if let Some(image) = paste_image {
                    let [width, height] = image.resolution();
                    crate::ai::clipboard::encode_color_image(width, height, image.pixels())
                } else if raw_paste && !paste_text {
                    crate::ai::clipboard::read_image().map(|image| image.bytes)
                } else {
                    None
                };
                if let Some(png) = pasted_png {
                    let attachment = ImageAttachment::new(
                        "Pasted image.png",
                        "image/png",
                        util::base64_encode(&png),
                    );
                    if attachment.approx_bytes() > 20 * 1024 * 1024 {
                        tab.error = Some("That pasted image is larger than 20 MB.".to_string());
                        tab.error_usage_limit = false;
                    } else {
                        tab.composer_images.push(attachment);
                    }
                }
                let has_images = !tab.composer_images.is_empty() || tab.pending_region.is_some();
                let images_ok = model_accepts_images || !has_images;
                let files_reading = tab
                    .composer_files
                    .iter()
                    .any(|file| matches!(file.state, ComposerFileState::Reading));
                let has_content = !tab.composer_text.trim().is_empty()
                    || !tab.composer_images.is_empty()
                    || !tab.composer_files.is_empty();
                let can_send = ready
                    && !running
                    && tab.pending_region.is_none()
                    && !files_reading
                    && images_ok
                    && has_content;
                let mut send_enter = false;
                let mut model_open = tab.model_menu_open;
                let mut effort_open = tab.effort_menu_open;
                let mut history_open = tab.history_menu_open;
                let mut remove_image = None;
                let mut remove_file = None;
                let frame = Frame::NONE
                    .fill(pal.input_bg)
                    .stroke(Stroke::new(
                        1.0,
                        if was_focused {
                            pal.accent
                        } else {
                            pal.hairline_soft
                        },
                    ))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        if !tab.composer_images.is_empty()
                            || !tab.composer_files.is_empty()
                            || tab.pending_region.is_some()
                        {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                                for (index, image) in tab.composer_images.iter().enumerate() {
                                    Frame::NONE
                                        .fill(pal.surface_alt)
                                        .stroke(Stroke::new(1.0, pal.hairline_soft))
                                        .corner_radius(CornerRadius::same(4))
                                        .inner_margin(Margin::same(4))
                                        .show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = 2.0;
                                                if ai_ui::paint_image_thumbnail(
                                                    ui, &ctx, textures, image, 42.0, 42.0,
                                                ) {
                                                    actions.push(Action::ViewImage(image.clone()));
                                                }
                                                if compact_icon_button(
                                                    ui,
                                                    pal,
                                                    Icon::X,
                                                    "Remove image",
                                                    false,
                                                    true,
                                                )
                                                .clicked()
                                                {
                                                    remove_image = Some(index);
                                                }
                                            });
                                        });
                                }
                                for file in &tab.composer_files {
                                    let (chip_title, caption, icon) = match &file.state {
                                        ComposerFileState::Reading => (
                                            format!("Reading \"{}\"…", file.name),
                                            "PDF".to_string(),
                                            Icon::BookOpen,
                                        ),
                                        ComposerFileState::Ready(attachment) => (
                                            attachment.name.clone(),
                                            format!("{} · {}", attachment.kind, attachment.detail),
                                            if attachment.kind == "PDF" {
                                                Icon::BookOpen
                                            } else {
                                                Icon::FileText
                                            },
                                        ),
                                    };
                                    let removed = ui
                                        .push_id(("jpdf-ai-composer-file", file.id), |ui| {
                                            attachment_chip_ui(
                                                ui,
                                                pal,
                                                &chip_title,
                                                &caption,
                                                icon,
                                                Some("Remove attachment"),
                                            )
                                        })
                                        .inner;
                                    if removed {
                                        remove_file = Some(file.id);
                                    }
                                }
                                if tab.pending_region.is_some() {
                                    ui.label(
                                        RichText::new("Rendering selected region…")
                                            .font(fonts::ui(11.5))
                                            .color(pal.muted),
                                    );
                                }
                            });
                            ui.add_space(6.0);
                        }
                        let mut old_text = tab.composer_text.clone();
                        let mut mention_selected_now = false;
                        if was_focused {
                            let caret_char =
                                egui::text_edit::TextEditState::load(&ctx, composer_id)
                                    .and_then(|state| state.cursor.char_range())
                                    .map(|range| usize::from(range.primary.index));
                            if let Some(caret_char) = caret_char
                                && !tab.mention_suppressed
                                && let Some(query) =
                                    mention_query_at(&tab.composer_text, caret_char, tab.mention)
                            {
                                let candidates = mention_candidates(&query.query);
                                if !candidates.is_empty() {
                                    let len = candidates.len();
                                    if ui.input_mut(|input| {
                                        input.consume_key(Modifiers::NONE, Key::Escape)
                                    }) {
                                        tab.mention_suppressed = true;
                                    } else if ui.input_mut(|input| {
                                        input.consume_key(Modifiers::NONE, Key::ArrowUp)
                                    }) {
                                        tab.mention_index = if tab.mention_index == 0 {
                                            len - 1
                                        } else {
                                            tab.mention_index - 1
                                        };
                                    } else if ui.input_mut(|input| {
                                        input.consume_key(Modifiers::NONE, Key::ArrowDown)
                                    }) {
                                        tab.mention_index = (tab.mention_index + 1) % len;
                                    } else if ui.input_mut(|input| {
                                        input.consume_key(Modifiers::NONE, Key::Tab)
                                            || input.consume_key(Modifiers::NONE, Key::Enter)
                                    }) {
                                        let kind = candidates[tab.mention_index.min(len - 1)];
                                        if apply_composer_mention(
                                            &ctx,
                                            tab_id,
                                            tab,
                                            kind,
                                            query.start,
                                            query.end,
                                        ) {
                                            old_text = tab.composer_text.clone();
                                            mention_selected_now = true;
                                        }
                                    }
                                }
                            }
                        }
                        let mention_range = tab.mention.map(|mention| (mention.start, mention.end));
                        let mut layouter = |ui: &Ui,
                                            text: &dyn egui::TextBuffer,
                                            wrap_width: f32|
                         -> Arc<egui::Galley> {
                            let source = text.as_str();
                            let mut job = LayoutJob::default();
                            job.wrap.max_width = wrap_width;
                            let base = egui::TextFormat {
                                font_id: fonts::ui(13.0),
                                color: pal.ink,
                                ..Default::default()
                            };
                            let mention_span = mention_range.filter(|(start, end)| {
                                start < end
                                    && *end <= source.len()
                                    && source.is_char_boundary(*start)
                                    && source.is_char_boundary(*end)
                                    && source
                                        .get(*start..*end)
                                        .is_some_and(|token| token.starts_with('@'))
                            });
                            if let Some((start, end)) = mention_span {
                                if start > 0 {
                                    job.append(&source[..start], 0.0, base.clone());
                                }
                                job.append(
                                    &source[start..end],
                                    0.0,
                                    egui::TextFormat {
                                        font_id: fonts::ui_medium(13.0),
                                        color: pal.accent_text,
                                        background: pal.accent_soft,
                                        ..Default::default()
                                    },
                                );
                                if end < source.len() {
                                    job.append(&source[end..], 0.0, base);
                                }
                            } else {
                                job.append(source, 0.0, base);
                            }
                            ui.painter().layout_job(job)
                        };
                        let text_output = egui::TextEdit::multiline(&mut tab.composer_text)
                            .id(composer_id)
                            .font(fonts::ui(13.0))
                            .text_color(pal.ink)
                            .hint_text(RichText::new("Ask about this book").color(pal.muted))
                            .desired_width(f32::INFINITY)
                            .desired_rows(2)
                            .frame(Frame::NONE)
                            .layouter(&mut layouter)
                            .show(ui);
                        let response = text_output.response.response.clone();
                        let caret_char = text_output
                            .cursor_range
                            .map(|range| usize::from(range.primary.index));
                        if mention_selected_now {
                            let mut state = text_output.state.clone();
                            let caret = tab.composer_text.chars().count();
                            state
                                .cursor
                                .set_char_range(Some(egui::text::CCursorRange::one(
                                    egui::text::CCursor::new(caret),
                                )));
                            state.store(&ctx, composer_id);
                        }
                        if tab.composer_text != old_text {
                            sync_composer_mention(tab, &old_text);
                            tab.mention_index = 0;
                            tab.mention_suppressed = false;
                        }
                        if let Some(mention) = tab.mention
                            && !mention_boundary_ok(&tab.composer_text, mention)
                        {
                            tab.mention = None;
                        }
                        if !mention_selected_now && response.has_focus() && !tab.mention_suppressed
                        {
                            let caret =
                                caret_char.unwrap_or_else(|| tab.composer_text.chars().count());
                            if let Some(query) =
                                mention_query_at(&tab.composer_text, caret, tab.mention)
                            {
                                let candidates = mention_candidates(&query.query);
                                if !candidates.is_empty() {
                                    tab.mention_index = tab.mention_index.min(candidates.len() - 1);
                                    mention_anchor = Some((response.clone(), candidates, query));
                                }
                            }
                        }
                        if was_focused && can_send && response.has_focus() {
                            send_enter = ui.input_mut(|input| {
                                if input.key_pressed(Key::Enter) && !input.modifiers.shift {
                                    input.consume_key(Modifiers::NONE, Key::Enter);
                                    true
                                } else {
                                    false
                                }
                            });
                        }
                        ui.add_space(6.0);
                        let row_w = ui.available_width();
                        let model_label_w = text_width(ui, &model_label, fonts::ui(12.5));
                        let effort_label_w =
                            show_effort.then(|| text_width(ui, &effort_label, fonts::ui(12.5)));
                        let footer = composer_footer_layout(row_w, model_label_w, effort_label_w);
                        let (row_rect, _) = ui.allocate_exact_size(
                            vec2(row_w, COMPOSER_CONTROL_SIZE),
                            Sense::hover(),
                        );
                        let origin = row_rect.min;
                        if footer.attach_w > 0.0 {
                            let rect = Rect::from_min_size(
                                origin,
                                vec2(footer.attach_w, COMPOSER_CONTROL_SIZE),
                            );
                            let mut child = ui.new_child(
                                UiBuilder::new()
                                    .max_rect(rect)
                                    .layout(Layout::left_to_right(Align::Center)),
                            );
                            if compact_icon_button(
                                &mut child,
                                pal,
                                Icon::Paperclip,
                                "Attach files",
                                false,
                                !running,
                            )
                            .clicked()
                            {
                                actions.push(Action::AttachFiles);
                            }
                        }
                        if footer.model_w > 0.0 {
                            let rect = Rect::from_min_size(
                                origin + vec2(footer.model_x, 0.0),
                                vec2(footer.model_w, COMPOSER_CONTROL_SIZE),
                            );
                            let resp = ui.interact(
                                rect,
                                Id::unique(("jpdf-ai-composer-model", tab_id)),
                                Sense::click(),
                            );
                            paint_composer_selector_button(
                                ui,
                                pal,
                                rect,
                                &resp,
                                model_open,
                                &model_label,
                                !tab.model.is_empty() && provider_ready,
                            );
                            if resp.hovered() {
                                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                            }
                            let resp = resp.on_hover_text(format!("Model: {model_label}"));
                            if resp.clicked() {
                                model_open = !model_open;
                                effort_open = false;
                                history_open = false;
                            }
                            model_anchor = Some(resp);
                        }
                        if show_effort && footer.effort_w > 0.0 {
                            let rect = Rect::from_min_size(
                                origin + vec2(footer.effort_x, 0.0),
                                vec2(footer.effort_w, COMPOSER_CONTROL_SIZE),
                            );
                            let resp = ui.interact(
                                rect,
                                Id::unique(("jpdf-ai-composer-effort", tab_id)),
                                Sense::click(),
                            );
                            paint_composer_selector_button(
                                ui,
                                pal,
                                rect,
                                &resp,
                                effort_open,
                                &effort_label,
                                !effort.is_empty(),
                            );
                            if resp.hovered() {
                                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                            }
                            let tooltip = if effort.is_empty() {
                                "Effort: Auto (model default)".to_string()
                            } else {
                                format!("Effort: {effort_label}")
                            };
                            let resp = resp.on_hover_text(tooltip);
                            if resp.clicked() {
                                effort_open = !effort_open;
                                model_open = false;
                                history_open = false;
                            }
                            effort_anchor = Some(resp);
                        }
                        if footer.conversation_w > 0.0 {
                            let rect = Rect::from_min_size(
                                origin + vec2(footer.conversation_x, 0.0),
                                vec2(footer.conversation_w, COMPOSER_CONTROL_SIZE),
                            );
                            let mut child = ui.new_child(
                                UiBuilder::new()
                                    .max_rect(rect)
                                    .layout(Layout::left_to_right(Align::Center)),
                            );
                            let resp = compact_icon_button(
                                &mut child,
                                pal,
                                Icon::Clock,
                                "Conversations",
                                history_open,
                                true,
                            );
                            if resp.clicked() {
                                history_open = !history_open;
                                model_open = false;
                                effort_open = false;
                                if history_open {
                                    tab.conv_popover = ConversationsPopoverState {
                                        focus_search: true,
                                        ..Default::default()
                                    };
                                }
                            }
                            history_anchor = Some(resp);
                        }
                        if footer.send_w > 0.0 {
                            let rect = Rect::from_min_size(
                                origin + vec2(footer.send_x, 0.0),
                                vec2(COMPOSER_CONTROL_SIZE, COMPOSER_CONTROL_SIZE),
                            );
                            let mut child = ui.new_child(
                                UiBuilder::new()
                                    .max_rect(rect)
                                    .layout(Layout::left_to_right(Align::Center)),
                            );
                            if running {
                                if compact_action_button(
                                    &mut child,
                                    pal,
                                    Icon::Stop,
                                    "Stop",
                                    ButtonKind::Secondary,
                                    true,
                                )
                                .clicked()
                                {
                                    actions.push(Action::Stop);
                                }
                            } else if compact_action_button(
                                &mut child,
                                pal,
                                Icon::Send,
                                "Send",
                                ButtonKind::Primary,
                                can_send,
                            )
                            .clicked()
                            {
                                actions.push(Action::Send);
                            }
                        }
                        if !images_ok && provider_ready {
                            ui.add_space(6.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new("This model doesn't accept images.")
                                        .font(fonts::ui(11.5))
                                        .color(pal.danger),
                                )
                                .wrap(),
                            );
                        }
                        response
                    });
                let response = frame.inner;
                if tab.focus_composer_frames > 0 {
                    response.request_focus();
                    tab.focus_composer_frames -= 1;
                }
                tab.composer_focused = response.has_focus();
                tab.model_menu_open = model_open;
                tab.effort_menu_open = effort_open;
                tab.history_menu_open = history_open;
                if let Some(index) = remove_image {
                    actions.push(Action::RemoveImage(index));
                }
                if let Some(id) = remove_file {
                    actions.push(Action::RemoveFile(id));
                }
                if send_enter {
                    actions.push(Action::Send);
                }
            });
        ui.painter().hline(
            composer.response.rect.x_range(),
            composer.response.rect.min.y + 0.5,
            Stroke::new(1.0, pal.hairline),
        );

        if let Some((anchor, candidates, query)) = mention_anchor.take() {
            let selected_index = self
                .ai_tabs
                .get(&tab_id)
                .map(|tab| tab.mention_index)
                .unwrap_or(0);
            let mut is_open = true;
            let mut clicked = None;
            Popup::from_response(&anchor)
                .open_bool(&mut is_open)
                .kind(PopupKind::Menu)
                .layout(Layout::top_down_justified(Align::Min))
                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                .align(RectAlign::TOP_START)
                .gap(6.0)
                .width(304.0)
                .frame(popover_frame(pal))
                .show(|ui| {
                    ui.set_width(292.0);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(
                        RichText::new("Workflows")
                            .font(fonts::ui_medium(11.5))
                            .color(pal.muted),
                    );
                    ui.add_space(2.0);
                    for (index, kind) in candidates.iter().enumerate() {
                        let highlighted = index == selected_index;
                        let (rect, resp) = ui
                            .allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::click());
                        let painter = ui.painter().with_clip_rect(ui.clip_rect());
                        if highlighted || resp.hovered() {
                            painter.rect_filled(rect, CornerRadius::same(4), pal.hover);
                        }
                        painter.text(
                            pos2(rect.min.x + 8.0, rect.min.y + 6.0),
                            Align2::LEFT_TOP,
                            kind.token(),
                            fonts::ui_medium(12.5),
                            if highlighted || resp.hovered() {
                                pal.ink
                            } else {
                                pal.text
                            },
                        );
                        painter.text(
                            pos2(rect.min.x + 8.0, rect.min.y + 23.0),
                            Align2::LEFT_TOP,
                            kind.description(),
                            fonts::ui(11.5),
                            pal.muted,
                        );
                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        if resp.clicked() {
                            clicked = Some(*kind);
                        }
                    }
                });
            if let Some(kind) = clicked {
                let popup_ctx = ui.ctx().clone();
                if let Some(tab) = self.ai_tabs.get_mut(&tab_id)
                    && apply_composer_mention(&popup_ctx, tab_id, tab, kind, query.start, query.end)
                {
                    tab.focus_composer_frames = 1;
                }
            } else if !is_open && let Some(tab) = self.ai_tabs.get_mut(&tab_id) {
                tab.mention_suppressed = true;
            }
        }

        if let Some(anchor) = history_anchor {
            let Some(snapshot) = self.ai_tabs.get(&tab_id) else {
                return;
            };
            let mut is_open = snapshot.history_menu_open;
            let mut popover_state = snapshot.conv_popover.clone();
            let mut close_popover = false;
            {
                let storage = &self.storage;
                Popup::from_response(&anchor)
                    .open_bool(&mut is_open)
                    .kind(PopupKind::Menu)
                    .layout(Layout::top_down_justified(Align::Min))
                    .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                    .align(RectAlign::TOP_START)
                    .gap(6.0)
                    .width(372.0)
                    .frame(popover_frame(pal))
                    .show(|ui| {
                        for popover_action in conversations_popover_ui(
                            ui,
                            pal,
                            storage,
                            &book_path,
                            &conversation_id,
                            &mut popover_state,
                        ) {
                            match popover_action {
                                ConversationPopoverAction::Open(id) => {
                                    actions.push(Action::SelectConversation(id));
                                    close_popover = true;
                                }
                                ConversationPopoverAction::NewChat => {
                                    actions.push(Action::NewChat);
                                    close_popover = true;
                                }
                                ConversationPopoverAction::Rename(id, title) => {
                                    actions.push(Action::RenameConversation(id, title));
                                }
                                ConversationPopoverAction::Delete(id) => {
                                    actions.push(Action::DeleteConversation(id));
                                }
                                ConversationPopoverAction::Close => close_popover = true,
                            }
                        }
                    });
            }
            if close_popover {
                is_open = false;
            }
            if !is_open {
                popover_state = ConversationsPopoverState::default();
            }
            if let Some(tab) = self.ai_tabs.get_mut(&tab_id) {
                tab.history_menu_open = is_open;
                tab.conv_popover = popover_state;
            }
        }

        if let Some(anchor) = model_anchor {
            let Some(snapshot) = self.ai_tabs.get(&tab_id) else {
                return;
            };
            let mut is_open = snapshot.model_menu_open;
            let current_model = snapshot.model.clone();
            let current_provider = snapshot.provider;
            Popup::from_response(&anchor)
                .open_bool(&mut is_open)
                .kind(PopupKind::Menu)
                .layout(Layout::top_down_justified(Align::Min))
                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                .align(RectAlign::TOP_START)
                .gap(6.0)
                .width(292.0)
                .frame(popover_frame(pal))
                .show(|ui| {
                    ui.set_width(280.0);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    if models_loading {
                        ui.label(
                            RichText::new("Loading models…")
                                .font(fonts::ui(12.5))
                                .color(pal.muted),
                        );
                    }
                    if let Some(error) = &models_error {
                        ui.add(
                            egui::Label::new(
                                RichText::new(error).font(fonts::ui(11.5)).color(pal.danger),
                            )
                            .wrap(),
                        );
                    }
                    let any = ScrollArea::vertical()
                        .id_salt("jpdf-ai-composer-models")
                        .max_height(360.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            let mut any = false;
                            for provider in [ProviderId::ChatGpt, ProviderId::OpenCodeGo] {
                                let ready = match provider {
                                    ProviderId::ChatGpt => chatgpt_ready,
                                    ProviderId::OpenCodeGo => go_ready,
                                };
                                if !ready {
                                    continue;
                                }
                                let list: Vec<&ModelInfo> = models_snapshot
                                    .iter()
                                    .filter(|info| info.provider == provider)
                                    .collect();
                                if list.is_empty() {
                                    continue;
                                }
                                any = true;
                                ui.label(
                                    RichText::new(provider.label())
                                        .font(fonts::ui_medium(11.5))
                                        .color(pal.muted),
                                );
                                for info in list {
                                    let capability = if info.supports_images {
                                        "Images"
                                    } else {
                                        "Text"
                                    };
                                    let selected = info.provider == current_provider
                                        && info.id == current_model;
                                    if ai_ui::model_picker_row(
                                        ui, pal, &info.name, capability, selected,
                                    )
                                    .clicked()
                                    {
                                        actions.push(Action::SetModel(info.selection()));
                                    }
                                }
                                ui.add_space(6.0);
                            }
                            any
                        })
                        .inner;
                    if !any && !models_loading {
                        ui.add(
                            egui::Label::new(
                                RichText::new(
                                    "No models are available. Connect a provider or enable models in Settings → AI.",
                                )
                                .font(fonts::ui(12.0))
                                .color(pal.muted),
                            )
                            .wrap(),
                        );
                        if button(
                            ui,
                            pal,
                            "Open AI settings",
                            None,
                            ButtonKind::Secondary,
                            true,
                            0.0,
                        )
                        .clicked()
                        {
                            actions.push(Action::OpenSettings);
                        }
                    }
                });
            if let Some(tab) = self.ai_tabs.get_mut(&tab_id) {
                tab.model_menu_open = is_open;
            }
        }

        if let Some(anchor) = effort_anchor {
            let Some(snapshot) = self.ai_tabs.get(&tab_id) else {
                return;
            };
            let mut is_open = snapshot.effort_menu_open;
            let current_effort = ai_effective_effort(
                &self.ai_state.models,
                snapshot.provider,
                &snapshot.model,
                &snapshot.effort,
            );
            let options =
                ai_model_efforts(&self.ai_state.models, snapshot.provider, &snapshot.model)
                    .map(|values| values.to_vec())
                    .unwrap_or_default();
            Popup::from_response(&anchor)
                .open_bool(&mut is_open)
                .kind(PopupKind::Menu)
                .layout(Layout::top_down_justified(Align::Min))
                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                .align(RectAlign::TOP_END)
                .gap(6.0)
                .width(160.0)
                .frame(popover_frame(pal))
                .show(|ui| {
                    ui.set_width(148.0);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    if menu_item(ui, pal, None, "Auto", None, Some(current_effort.is_empty()))
                        .clicked()
                    {
                        actions.push(Action::SetEffort(String::new()));
                    }
                    for value in &options {
                        let label = ai_effort_label(value);
                        if menu_item(ui, pal, None, &label, None, Some(current_effort == *value))
                            .clicked()
                        {
                            actions.push(Action::SetEffort(value.clone()));
                        }
                    }
                });
            if let Some(tab) = self.ai_tabs.get_mut(&tab_id) {
                tab.effort_menu_open = is_open;
            }
        }

        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(pal.desk).inner_margin(Margin::same(0)))
            .show(ui, |ui| {
                let Some(tab) = self.ai_tabs.get_mut(&tab_id) else {
                    return;
                };
                let textures = &mut self.ai_image_textures;
                let presentation_progress = &self.ai_presentation_progress;
                let mark_proposals = self
                    .ai_mark_proposals
                    .get(&conversation_id)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let mark_spawned = &self.ai_mark_spawned;
                let quiz_setups = &self.ai_quiz_setups;
                let quiz_attempts = &mut self.ai_quiz_attempts;
                let quiz_inputs = &mut self.ai_quiz_inputs;
                let quiz_review_open = &self.ai_quiz_review_open;
                let ctx = ui.ctx().clone();
                let show_setup = !provider_ready || tab.model.is_empty();
                let scroll_salt = ("jpdf-ai-chat", tab_id, conversation_id.as_str());
                let scroll_id = ui.make_persistent_id(scroll_salt);
                let mut chat_scroll = ScrollArea::vertical()
                    .id_salt(scroll_salt)
                    .auto_shrink([false, false])
                    .stick_to_bottom(true);
                let pending_scroll = tab.scroll_command.take();
                let viewport_h = ui.available_height().max(1.0);
                let max_scroll = tab.scroll_max.max(0.0);
                if let Some(command) = pending_scroll {
                    // An explicit offset must not be overridden by sticky-bottom
                    // for this frame; the next frame re-evaluates stickiness.
                    chat_scroll = chat_scroll
                        .stick_to_bottom(false)
                        .vertical_scroll_offset({
                            let current = egui::scroll_area::State::load(ui.ctx(), scroll_id)
                                .map(|state| state.clamped_offset().y)
                                .unwrap_or(0.0)
                                .clamp(0.0, max_scroll);
                            match command {
                                AiScrollCommand::PageUp => {
                                    (current - viewport_h * 0.85).max(0.0)
                                }
                                AiScrollCommand::PageDown => {
                                    (current + viewport_h * 0.85).min(max_scroll)
                                }
                                AiScrollCommand::LineUp => (current - 64.0).max(0.0),
                                AiScrollCommand::LineDown => {
                                    (current + 64.0).min(max_scroll)
                                }
                                AiScrollCommand::Top => 0.0,
                                AiScrollCommand::Bottom => max_scroll,
                            }
                        });
                }
                tab.scroll_to_bottom = false;
                let scroll_output = chat_scroll.show(ui, |ui| {
                        ui.add_space(16.0);
                        let avail_w = ui.available_width();
                        let content_w = (avail_w - 32.0).clamp(200.0, 780.0);
                        let pad = ((avail_w - content_w) * 0.5).max(16.0);
                        ui.horizontal(|ui| {
                            ui.add_space(pad);
                            ui.vertical(|ui| {
                                ui.set_width(content_w);
                                if show_setup {
                                    Frame::NONE
                                        .fill(pal.surface)
                                        .stroke(Stroke::new(1.0, pal.hairline))
                                        .corner_radius(CornerRadius::same(4))
                                        .inner_margin(Margin::same(18))
                                        .show(ui, |ui| {
                                            ui.set_width((content_w - 36.0).max(100.0));
                                            let heading = if !provider_ready {
                                                "Connect an AI provider"
                                            } else {
                                                "Choose a model"
                                            };
                                            ui.label(
                                                RichText::new(heading)
                                                    .font(fonts::ui_medium(16.0))
                                                    .color(pal.ink),
                                            );
                                            ui.add_space(4.0);
                                            let caption = if !provider_ready {
                                                "Use your ChatGPT Plus or Pro plan or an OpenCode Go API key. Connect providers in Settings → AI."
                                            } else if models_loading {
                                                "Loading available models…"
                                            } else if !models_snapshot
                                                .iter()
                                                .any(|info| info.provider == provider)
                                            {
                                                "No models are enabled for this provider. Choose models in Settings → AI."
                                            } else {
                                                "Pick a model in the composer, or set a default model in Settings → AI."
                                            };
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(caption)
                                                        .font(fonts::ui(12.5))
                                                        .color(pal.muted),
                                                )
                                                .wrap(),
                                            );
                                            if let Some(error) = &tab.error {
                                                ui.add_space(6.0);
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(error)
                                                            .font(fonts::ui(12.0))
                                                            .color(pal.danger),
                                                    )
                                                    .wrap(),
                                                );
                                            }
                                            if !provider_ready {
                                                ui.add_space(10.0);
                                                if button(
                                                    ui,
                                                    pal,
                                                    "Open AI settings",
                                                    Some(Icon::Settings),
                                                    ButtonKind::Secondary,
                                                    true,
                                                    0.0,
                                                )
                                                .clicked()
                                                {
                                                    actions.push(Action::OpenSettings);
                                                }
                                            }
                                        });
                                    ui.add_space(12.0);
                                }
                                let live_start = if tab.live.is_some() {
                                    tab.entries
                                        .iter()
                                        .rposition(|entry| matches!(entry, ChatEntry::User { .. }))
                                        .map(|index| index + 1)
                                        .unwrap_or(0)
                                } else {
                                    tab.entries.len()
                                };
                                let mut index = 0;
                                while index < live_start {
                                    match &tab.entries[index] {
                                        ChatEntry::User { text, images, files } => {
                                            ui.with_layout(Layout::top_down(Align::Max), |ui| {
                                                Frame::NONE
                                                    .fill(pal.surface_alt)
                                                    .stroke(Stroke::new(1.0, pal.hairline))
                                                    .corner_radius(CornerRadius::same(4))
                                                    .inner_margin(Margin::same(10))
                                                    .show(ui, |ui| {
                                                        ui.set_max_width((content_w * 0.78).max(200.0));
                                                        ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                                        if !images.is_empty() {
                                                            ui.horizontal_wrapped(|ui| {
                                                                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                                                                for image in images {
                                                                    if ai_ui::paint_image_thumbnail(
                                                                        ui, &ctx, textures, image,
                                                                        220.0, 180.0,
                                                                    ) {
                                                                        actions.push(
                                                                            Action::ViewImage(image.clone()),
                                                                        );
                                                                    }
                                                                }
                                                            });
                                                            if !text.is_empty() || !files.is_empty() {
                                                                ui.add_space(4.0);
                                                            }
                                                        }
                                                        if !files.is_empty() {
                                                            ui.horizontal_wrapped(|ui| {
                                                                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                                                                for (file_index, file) in files.iter().enumerate() {
                                                                    let icon = if file.kind == "PDF" {
                                                                        Icon::BookOpen
                                                                    } else {
                                                                        Icon::FileText
                                                                    };
                                                                    let caption = format!("{} · {}", file.kind, file.detail);
                                                                    let _ = ui.push_id(
                                                                        ("jpdf-ai-user-file", index, file_index),
                                                                        |ui| {
                                                                            attachment_chip_ui(
                                                                                ui, pal, &file.name, &caption, icon, None,
                                                                            );
                                                                        },
                                                                    );
                                                                }
                                                            });
                                                            if !text.is_empty() {
                                                                ui.add_space(4.0);
                                                            }
                                                        }
                                                        if !text.is_empty() {
                                                            ai_ui::plain_text_ui_scaled(
                                                                ui,
                                                                text,
                                                                zoom,
                                                                pal.text,
                                                            );
                                                        }
                                                        });
                                                    });
                                            });
                                            ui.add_space(8.0);
                                            index += 1;
                                        }
                                        ChatEntry::Presentation(deck) => {
                                            let progress = presentation_progress
                                                .get(&deck.id)
                                                .cloned()
                                                .unwrap_or_default();
                                            if let Some(card_action) =
                                                ai_workflow_ui::presentation_card_ui(
                                                    ui,
                                                    pal,
                                                    zoom,
                                                    content_w,
                                                    deck,
                                                    &progress,
                                                )
                                            {
                                                actions.push(Action::Presentation(
                                                    Arc::clone(deck),
                                                    card_action,
                                                ));
                                            }
                                            ui.add_space(8.0);
                                            index += 1;
                                        }
                                        ChatEntry::QuizSetup { quiz_id } => {
                                            if let Some(setup) = quiz_setups.get(quiz_id) {
                                                if let Some(card_action) =
                                                    ai_workflow_ui::quiz_setup_card_ui(
                                                        ui,
                                                        pal,
                                                        zoom,
                                                        content_w,
                                                        setup,
                                                    )
                                                    && card_action == QuizCardAction::StartQuiz
                                                {
                                                    actions.push(Action::QuizStart(
                                                        quiz_id.clone(),
                                                    ));
                                                }
                                            } else {
                                                ui.label(
                                                    RichText::new(
                                                        "This quiz setup is no longer available.",
                                                    )
                                                    .font(fonts::ui(12.0))
                                                    .color(pal.muted),
                                                );
                                            }
                                            ui.add_space(8.0);
                                            index += 1;
                                        }
                                        ChatEntry::QuizAttempt { quiz_id, attempt_id } => {
                                            if let Some(attempt) =
                                                quiz_attempts.get_mut(attempt_id)
                                            {
                                                let input = quiz_inputs
                                                    .entry(attempt_id.clone())
                                                    .or_default();
                                                let setup = quiz_setups.get(quiz_id);
                                                if let Some(card_action) =
                                                    ai_workflow_ui::quiz_attempt_card_ui(
                                                        ui,
                                                        pal,
                                                        &ctx,
                                                        zoom,
                                                        content_w,
                                                        attempt,
                                                        setup,
                                                        input,
                                                        textures,
                                                        quiz_review_open.contains(attempt_id),
                                                    )
                                                {
                                                    match card_action {
                                                        QuizCardAction::ViewImage(image) => {
                                                            actions.push(Action::ViewImage(image));
                                                        }
                                                        other => {
                                                            actions.push(Action::QuizStep(
                                                                attempt_id.clone(),
                                                                other,
                                                            ));
                                                        }
                                                    }
                                                }
                                            } else {
                                                ui.label(
                                                    RichText::new(
                                                        "This quiz attempt is no longer available.",
                                                    )
                                                    .font(fonts::ui(12.0))
                                                    .color(pal.muted),
                                                );
                                            }
                                            ui.add_space(8.0);
                                            index += 1;
                                        }
                                        _ => {
                                            let start = index;
                                            while index < live_start
                                                && matches!(
                                                    tab.entries[index],
                                                    ChatEntry::Assistant { .. }
                                                        | ChatEntry::ToolCall { .. }
                                                )
                                            {
                                                index += 1;
                                            }
                                            if index == start {
                                                index += 1;
                                            } else {
                                                ai_assistant_turn_ui(
                                                    ui,
                                                    pal,
                                                    zoom,
                                                    tab_id,
                                                    content_w,
                                                    &tab.entries,
                                                    start,
                                                    index,
                                                    &tab.tool_feedback,
                                                    mark_proposals,
                                                    mark_spawned,
                                                    &mut mark_actions,
                                                );
                                            }
                                        }
                                    }
                                }
                                if let Some(live) = tab.live.as_ref() {
                                    ai_live_turn_ui(
                                        ui,
                                        pal,
                                        zoom,
                                        tab_id,
                                        &tab.entries,
                                        live_start,
                                        live,
                                        &tab.tool_feedback,
                                    );
                                }
                                if let Some(error) = &tab.error {
                                    let usage_limit = tab.error_usage_limit;
                                    let settings_hint = error.contains("Settings → AI");
                                    Frame::NONE
                                        .fill(pal.danger_bg)
                                        .stroke(Stroke::new(1.0, pal.danger_border))
                                        .corner_radius(CornerRadius::same(4))
                                        .inner_margin(Margin::same(10))
                                        .show(ui, |ui| {
                                            ui.set_width((content_w - 20.0).max(100.0));
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(error)
                                                        .font(fonts::ui(12.5 * zoom))
                                                        .color(pal.danger),
                                                )
                                                .wrap(),
                                            );
                                            if usage_limit || settings_hint {
                                                ui.add_space(6.0);
                                                ui.horizontal(|ui| {
                                                    if usage_limit
                                                        && button(
                                                            ui,
                                                            pal,
                                                            "Manage usage",
                                                            None,
                                                            ButtonKind::Secondary,
                                                            true,
                                                            0.0,
                                                        )
                                                        .clicked()
                                                    {
                                                        actions.push(Action::OpenUsage);
                                                    }
                                                    if settings_hint
                                                        && button(
                                                            ui,
                                                            pal,
                                                            "Open AI settings",
                                                            None,
                                                            ButtonKind::Secondary,
                                                            true,
                                                            0.0,
                                                        )
                                                        .clicked()
                                                    {
                                                        actions.push(Action::OpenSettings);
                                                    }
                                                });
                                            }
                                        });
                                    ui.add_space(8.0);
                                }
                                if tab.entries.is_empty() && !show_setup && tab.live.is_none() {
                                    ui.label(
                                        RichText::new(
                                            "Ask questions about this PDF, or drag the Ask tool on a page to ask about a region.",
                                        )
                                        .font(fonts::ui(12.5))
                                        .color(pal.muted),
                                    );
                                }
                                ui.add_space(16.0);
                            });
                        });
                    });
                tab.scroll_max = (scroll_output.content_size.y - scroll_output.inner_rect.height())
                    .max(0.0);
            });

        let ctx = ui.ctx().clone();
        for (group_id, button) in mark_actions {
            self.ai_handle_mark_proposal_action(&group_id, button);
        }
        for action in actions {
            match action {
                Action::SelectConversation(id) => {
                    self.ai_open_conversation_in_tab(&ctx, Some(tab_id), &id)
                }
                Action::NewChat => self.ai_new_chat_in_tab(&ctx, tab_id),
                Action::RenameConversation(id, title) => {
                    self.ai_rename_dialog = Some((id, title));
                }
                Action::DeleteConversation(id) => {
                    if let Some(record) = self.storage.ai_conversation(&id) {
                        self.ai_delete_dialog = Some(record);
                    }
                }
                Action::SetModel(selection) => {
                    self.ai_set_tab_model(&ctx, tab_id, selection);
                    if let Some(tab) = self.ai_tabs.get_mut(&tab_id) {
                        tab.model_menu_open = false;
                        tab.effort_menu_open = false;
                    }
                }
                Action::SetEffort(effort) => {
                    self.ai_set_tab_effort(tab_id, effort);
                    if let Some(tab) = self.ai_tabs.get_mut(&tab_id) {
                        tab.effort_menu_open = false;
                    }
                }
                Action::Send => self.ai_send_message(&ctx, tab_id),
                Action::Stop => self.ai_stop_turn(tab_id),
                Action::RemoveImage(index) => {
                    if let Some(tab) = self.ai_tabs.get_mut(&tab_id)
                        && index < tab.composer_images.len()
                    {
                        tab.composer_images.remove(index);
                    }
                }
                Action::RemoveFile(id) => {
                    if let Some(tab) = self.ai_tabs.get_mut(&tab_id) {
                        tab.composer_files.retain(|file| file.id != id);
                    }
                }
                Action::AttachFiles => self.ai_pick_attachment_files(tab_id),
                Action::OpenSettings => self.open_ai_settings(&ctx),
                Action::OpenUsage => crate::shell::open_url(chatgpt::USAGE_URL),
                Action::ViewImage(image) => {
                    self.ai_image_lightbox = Some(AiImageLightbox {
                        tab_id,
                        popout: window_popout,
                        image,
                    });
                }
                Action::Presentation(deck, card_action) => {
                    let conversation_id = self
                        .ai_tabs
                        .get(&tab_id)
                        .map(|tab| tab.conversation_id.clone())
                        .unwrap_or_default();
                    self.ai_handle_presentation_action(deck, &conversation_id, card_action);
                }
                Action::QuizStart(quiz_id) => self.ai_start_quiz(&ctx, tab_id, &quiz_id),
                Action::QuizStep(attempt_id, card_action) => {
                    self.ai_handle_quiz_action(&ctx, tab_id, &attempt_id, card_action);
                }
            }
        }
    }

    fn ai_image_lightbox_in_main(&self) -> bool {
        self.ai_image_lightbox
            .as_ref()
            .is_some_and(|lightbox| lightbox.popout.is_none())
    }

    fn ai_image_lightbox_in_popout(&self, popout_id: PopoutId) -> bool {
        self.ai_image_lightbox
            .as_ref()
            .is_some_and(|lightbox| lightbox.popout == Some(popout_id))
    }

    fn ai_image_lightbox_ui(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some(lightbox) = self.ai_image_lightbox.clone() else {
            return;
        };
        let Some(texture) = ai_ui::image_texture(ctx, &mut self.ai_image_textures, &lightbox.image)
        else {
            if ai_ui::image_pending(&self.ai_image_textures, &lightbox.image) {
                ctx.request_repaint_after(Duration::from_millis(30));
                return;
            }
            self.ai_image_lightbox = None;
            return;
        };
        let display =
            ai_lightbox_display_size(texture.resolution_vec2(), ctx.content_rect().size());
        let modal = egui::Modal::new(Id::unique(("jpdf-ai-image-lightbox", lightbox.tab_id)))
            .backdrop_color(pal.scrim)
            .frame(Frame::NONE)
            .show(ctx, |ui| {
                let response = ui.add(
                    egui::Image::new(egui::load::SizedTexture::new(texture.id(), display))
                        .corner_radius(CornerRadius::same(4)),
                );
                ui.painter().rect_stroke(
                    response.rect,
                    CornerRadius::same(4),
                    Stroke::new(1.0, pal.hairline),
                    StrokeKind::Inside,
                );
            });
        if modal.should_close() {
            self.ai_image_lightbox = None;
        }
    }
}

enum AiSettingsAction {
    ContinueChatGpt {
        profile_id: Option<String>,
        new_profile: bool,
        reconsent: bool,
    },
    CancelSignIn,
    RequestDisconnectChatGpt(String),
    ConnectGo,
    DisconnectGo,
    OpenUsage,
    RetryModels,
    OpenProviders,
    CloseProviders,
    OpenInstructions,
    SetModelEnabled {
        provider: ProviderId,
        model: String,
        enabled: bool,
    },
}

fn ai_instruction_field(
    ui: &mut Ui,
    pal: &Palette,
    title: &str,
    caption: &str,
    hint: &str,
    salt: &str,
    text: &mut String,
) {
    ui.label(
        RichText::new(title)
            .font(fonts::ui_medium(13.0))
            .color(pal.ink),
    );
    ui.add_space(2.0);
    ui.label(
        RichText::new(caption)
            .font(fonts::ui(11.5))
            .color(pal.muted),
    );
    ui.add_space(6.0);
    Frame::NONE
        .fill(pal.input_bg)
        .stroke(Stroke::new(1.0, pal.hairline_soft))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::same(8))
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(text)
                    .id(Id::unique(("jpdf-ai-instructions", salt)))
                    .font(fonts::ui(13.0))
                    .text_color(pal.ink)
                    .hint_text(RichText::new(hint).color(pal.muted))
                    .desired_width(f32::INFINITY)
                    .desired_rows(4)
                    .frame(Frame::NONE),
            );
        });
}

const AI_CHATGPT_USAGE_NOTE: &str = "ChatGPT plan usage isn't available through the API. Use Manage usage to open ChatGPT settings.";

/// Quiet one-line provider summary for the main Settings → AI group.
fn ai_providers_summary(ai_state: &AiUiState) -> String {
    let active = ai_state.active_summary();
    let chatgpt_connected =
        active.is_some_and(|profile| profile.status == ProfileStatus::Connected || profile.sharing);
    let chatgpt_needs_sign_in = !chatgpt_connected
        && active.is_some_and(|profile| profile.status == ProfileStatus::ReauthRequired);
    let mut connected: Vec<&str> = Vec::new();
    if chatgpt_connected {
        connected.push("ChatGPT plan");
    }
    if ai_state.go_key_set {
        connected.push("OpenCode Go");
    }
    if connected.is_empty() {
        return if chatgpt_needs_sign_in {
            "ChatGPT plan needs sign-in.".to_string()
        } else {
            "No providers connected.".to_string()
        };
    }
    let names = match connected.as_slice() {
        [only] => (*only).to_string(),
        [first, second] => format!("{first} and {second}"),
        many => many.join(", "),
    };
    if chatgpt_needs_sign_in {
        format!("{names} connected; ChatGPT plan needs sign-in.")
    } else {
        format!("{names} connected.")
    }
}

/// Model ids the user hid from `provider`'s model picker.
fn ai_disabled_models(settings: &Settings, provider: ProviderId) -> &Vec<String> {
    match provider {
        ProviderId::ChatGpt => &settings.ai_chatgpt_disabled_models,
        ProviderId::OpenCodeGo => &settings.ai_opencode_go_disabled_models,
    }
}

/// Whether `model` may be offered in the pickers for `provider`.
fn ai_model_enabled(settings: &Settings, provider: ProviderId, model: &str) -> bool {
    !ai_disabled_models(settings, provider)
        .iter()
        .any(|id| id == model)
}

/// Hide or show one model in `provider`'s model picker.
fn ai_set_model_enabled(settings: &mut Settings, provider: ProviderId, model: &str, enabled: bool) {
    let list = match provider {
        ProviderId::ChatGpt => &mut settings.ai_chatgpt_disabled_models,
        ProviderId::OpenCodeGo => &mut settings.ai_opencode_go_disabled_models,
    };
    if enabled {
        list.retain(|id| id != model);
    } else if !list.iter().any(|id| id == model) {
        list.push(model.to_string());
    }
}

/// Friendly label for a provider-reported effort value; empty is Auto.
fn ai_effort_label(effort: &str) -> String {
    let trimmed = effort.trim();
    if trimmed.is_empty() {
        return "Auto".to_string();
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "xhigh" {
        return "Extra high".to_string();
    }
    let mut chars = lower.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
        None => "Auto".to_string(),
    }
}

fn ai_model_efforts<'a>(
    models: &'a [ModelInfo],
    provider: ProviderId,
    model: &str,
) -> Option<&'a [String]> {
    models
        .iter()
        .find(|info| info.provider == provider && info.id == model)
        .map(|info| info.reasoning_efforts.as_slice())
}

/// The explicitly selected Settings  AI Default model, if any.
fn ai_selected_default_model(settings: &Settings) -> Option<(ProviderId, &str)> {
    let model = settings.ai_default_model.trim();
    if model.is_empty() {
        return None;
    }
    let provider = ProviderId::parse(&settings.ai_default_provider)?;
    Some((provider, model))
}

/// Effort that will actually be sent/displayed: only values reported by the
/// provider for this model survive once the model list is loaded.
fn ai_effective_effort(
    models: &[ModelInfo],
    provider: ProviderId,
    model: &str,
    effort: &str,
) -> String {
    let effort = effort.trim();
    if effort.is_empty() {
        return String::new();
    }
    match ai_model_efforts(models, provider, model) {
        Some(efforts) if efforts.iter().any(|value| value == effort) => effort.to_string(),
        Some(_) => String::new(),
        None => effort.to_string(),
    }
}

/// Effort to keep when switching this conversation to another model: keep the
/// current value if still reported, otherwise fall back to the Settings
/// default when supported, else Auto. Auto stays Auto.
fn ai_resolve_effort_for_model(
    settings: &Settings,
    models: &[ModelInfo],
    provider: ProviderId,
    model: &str,
    current: &str,
) -> String {
    let Some(efforts) = ai_model_efforts(models, provider, model) else {
        return ai_effective_effort(models, provider, model, current);
    };
    if efforts.is_empty() {
        return String::new();
    }
    let current = current.trim();
    if !current.is_empty() && efforts.iter().any(|value| value == current) {
        return current.to_string();
    }
    let default = settings.ai_default_effort.trim();
    if !current.is_empty() && !default.is_empty() && efforts.iter().any(|value| value == default) {
        return default.to_string();
    }
    String::new()
}

/// Default effort seeded into a new conversation when the selected Default
/// model matches and reports it.
fn ai_default_effort_for(
    settings: &Settings,
    models: &[ModelInfo],
    provider: ProviderId,
    model: &str,
) -> String {
    if ai_selected_default_model(settings) != Some((provider, model)) {
        return String::new();
    }
    let default = settings.ai_default_effort.trim();
    if default.is_empty() {
        return String::new();
    }
    match ai_model_efforts(models, provider, model) {
        Some(efforts) if !efforts.iter().any(|value| value == default) => String::new(),
        _ => default.to_string(),
    }
}

fn ai_effort_rank(effort: &str) -> u8 {
    match effort.to_ascii_lowercase().as_str() {
        "minimal" => 0,
        "low" => 1,
        "medium" => 2,
        "high" => 3,
        "xhigh" => 4,
        "max" => 5,
        _ => 6,
    }
}

/// Apply a picked Default model, keeping the current default effort only when
/// the new model reports it.
fn ai_set_default_model(settings: &mut Settings, models: &[ModelInfo], selection: ModelSelection) {
    settings.ai_default_provider = selection.provider.as_str().to_string();
    settings.ai_default_model = selection.model;
    let effort = ai_default_effort_for(
        settings,
        models,
        selection.provider,
        &settings.ai_default_model,
    );
    settings.ai_default_effort = effort;
}

/// Efforts reported by one model, canonical order then name.
fn ai_collect_reported_efforts(
    models: &[ModelInfo],
    provider: ProviderId,
    model: &str,
) -> Vec<String> {
    let mut efforts: Vec<String> = Vec::new();
    if let Some(reported) = ai_model_efforts(models, provider, model) {
        for effort in reported {
            if !efforts.contains(effort) {
                efforts.push(effort.clone());
            }
        }
    }
    efforts.sort_by(|a, b| {
        ai_effort_rank(a)
            .cmp(&ai_effort_rank(b))
            .then_with(|| a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()))
    });
    efforts
}

/// Inline danger text row inside a provider panel, aligned with the 14 px
/// horizontal padding of settings rows.
fn ai_settings_error_line(ui: &mut Ui, pal: &Palette, text: &str) {
    let width = (ui.available_width() - 28.0).max(120.0);
    Frame::NONE
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(width);
            ui.add(
                egui::Label::new(RichText::new(text).font(fonts::ui(11.5)).color(pal.danger))
                    .wrap(),
            );
        });
}

/// Padded body inside a provider panel, aligned with the header row's 14 px
/// horizontal padding.
fn ai_provider_body(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui)) {
    let width = (ui.available_width() - 28.0).max(120.0);
    Frame::NONE
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            add_contents(ui);
        });
}

/// Hairline between sections inside a provider panel.
fn ai_provider_divider(ui: &mut Ui, pal: &Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(
        (rect.min.x + 14.0)..=(rect.max.x - 14.0),
        rect.center().y,
        Stroke::new(1.0, pal.hairline_soft),
    );
}

/// Secondary-style 30 px dropdown trigger for Settings → AI pickers.
fn ai_settings_dropdown_button(
    ui: &mut Ui,
    pal: &Palette,
    width: f32,
    label: &str,
    enabled: bool,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(
        vec2(width, 30.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let painter = ui.painter().with_clip_rect(ui.clip_rect());
    let hovered = enabled && response.hovered();
    let radius = CornerRadius::same(4);
    painter.rect_filled(rect, radius, if hovered { pal.hover } else { pal.surface });
    painter.rect_stroke(
        rect.shrink(0.5),
        radius,
        Stroke::new(1.0, pal.hairline),
        StrokeKind::Inside,
    );
    paint_truncated(
        &painter,
        pos2(rect.min.x + 10.0, rect.center().y - 8.5),
        (rect.width() - 20.0 - 18.0 - 4.0).max(0.0),
        label,
        fonts::ui_medium(12.5),
        if enabled { pal.ink } else { pal.faint },
    );
    paint_icon(
        &painter,
        Rect::from_center_size(pos2(rect.max.x - 14.0, rect.center().y), Vec2::splat(13.0)),
        Icon::ChevronDown,
        if enabled { pal.muted } else { pal.faint },
        1.6,
    );
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    response
}

/// Shared secondary-style multi-pick trigger + popover (settings "Undo/Redo
/// applies on" and each provider's model list). Shows a truncated summary and
/// opens a checklist menu; `add_rows` builds the popover content.
fn multi_pick_picker(
    ui: &mut Ui,
    pal: &Palette,
    summary: &str,
    enabled: bool,
    open: &mut bool,
    add_rows: impl FnOnce(&mut Ui),
) {
    let width = 220.0_f32;
    let (rect, response) = ui.allocate_exact_size(
        vec2(width, 30.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let painter = ui.painter().with_clip_rect(ui.clip_rect());
    let hovered = enabled && response.hovered();
    let radius = CornerRadius::same(4);
    painter.rect_filled(rect, radius, if hovered { pal.hover } else { pal.surface });
    painter.rect_stroke(
        rect.shrink(0.5),
        radius,
        Stroke::new(1.0, pal.hairline),
        StrokeKind::Inside,
    );
    paint_truncated(
        &painter,
        pos2(rect.min.x + 10.0, rect.center().y - 8.5),
        (rect.width() - 20.0 - 18.0 - 4.0).max(0.0),
        summary,
        fonts::ui_medium(12.5),
        if enabled { pal.ink } else { pal.faint },
    );
    paint_icon(
        &painter,
        Rect::from_center_size(pos2(rect.max.x - 14.0, rect.center().y), Vec2::splat(13.0)),
        Icon::ChevronDown,
        if enabled { pal.muted } else { pal.faint },
        1.6,
    );
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if enabled && response.clicked() {
        *open = !*open;
    }
    let mut is_open = enabled && *open;
    if enabled {
        Popup::from_response(&response)
            .open_bool(&mut is_open)
            .kind(PopupKind::Menu)
            .layout(Layout::top_down_justified(Align::Min))
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .align(RectAlign::BOTTOM_END)
            .gap(6.0)
            .width(224.0)
            .frame(popover_frame(pal))
            .show(|ui| {
                ui.set_width(212.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                add_rows(ui);
            });
    }
    *open = is_open;
}

/// Summary shown on a provider's model picker button, matching the
/// "Undo/Redo applies on" summary style.
fn ai_models_picker_summary(
    models: &[ModelInfo],
    provider: ProviderId,
    settings: &Settings,
) -> String {
    let names: Vec<&str> = models
        .iter()
        .filter(|info| ai_model_enabled(settings, provider, &info.id))
        .map(|info| info.name.as_str())
        .collect();
    if names.is_empty() {
        "None".to_string()
    } else if names.len() == models.len() {
        "All models".to_string()
    } else {
        names.join(", ")
    }
}

/// Provider model multi-pick: the same control as "Undo/Redo applies on",
/// backed by the provider's reported models. Unchecked models are hidden from
/// the composer and Default model pickers.
#[allow(clippy::too_many_arguments)]
fn ai_models_picker(
    ui: &mut Ui,
    pal: &Palette,
    provider: ProviderId,
    models: &[ModelInfo],
    loading: bool,
    error: Option<&str>,
    settings: &Settings,
    provider_ready: bool,
    open: &mut bool,
    actions: &mut Vec<AiSettingsAction>,
) {
    let loading_only = provider_ready && loading && models.is_empty();
    let enabled = provider_ready && !loading_only;
    let summary = if !provider_ready {
        "No models".to_string()
    } else if loading_only {
        "Loading models…".to_string()
    } else if models.is_empty() {
        "No models".to_string()
    } else {
        ai_models_picker_summary(models, provider, settings)
    };
    multi_pick_picker(ui, pal, &summary, enabled, open, |ui| {
        ScrollArea::vertical()
            .id_salt(("jpdf-ai-models-picker", provider.as_str()))
            .max_height(320.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 0.0;
                if loading {
                    ui.label(
                        RichText::new("Loading models…")
                            .font(fonts::ui(12.5))
                            .color(pal.muted),
                    );
                    ui.add_space(4.0);
                }
                if let Some(error) = error {
                    ui.add(
                        egui::Label::new(
                            RichText::new(error).font(fonts::ui(11.5)).color(pal.danger),
                        )
                        .wrap(),
                    );
                    ui.add_space(4.0);
                }
                for info in models {
                    let checked = ai_model_enabled(settings, provider, &info.id);
                    if check_item(ui, pal, &info.name, checked).clicked() {
                        actions.push(AiSettingsAction::SetModelEnabled {
                            provider,
                            model: info.id.clone(),
                            enabled: !checked,
                        });
                    }
                }
                if !loading && models.is_empty() && error.is_none() {
                    ui.label(
                        RichText::new("No models available.")
                            .font(fonts::ui(12.0))
                            .color(pal.muted),
                    );
                    ui.add_space(4.0);
                }
            });
        ui.add_space(4.0);
        if button(
            ui,
            pal,
            "Refresh models",
            Some(Icon::Refresh),
            ButtonKind::Ghost,
            !loading,
            0.0,
        )
        .clicked()
        {
            actions.push(AiSettingsAction::RetryModels);
        }
    });
}

impl JpdfApp {
    fn ai_settings_group_ui(
        ui: &mut Ui,
        pal: &Palette,
        ai_state: &mut AiUiState,
        settings: &mut Settings,
        actions: &mut Vec<AiSettingsAction>,
    ) {
        group_label(ui, pal, "AI");
        settings_panel(ui, pal, |ui| {
            let summary = ai_providers_summary(ai_state);
            let manage_w = button_width(ui, "Manage providers", None, 0.0);
            setting_row(ui, pal, "Providers", &summary, false, manage_w, |ui| {
                if button(
                    ui,
                    pal,
                    "Manage providers",
                    None,
                    ButtonKind::Secondary,
                    true,
                    0.0,
                )
                .clicked()
                {
                    actions.push(AiSettingsAction::OpenProviders);
                }
            });

            let chatgpt_ready = ai_state.chatgpt_ready();
            let go_ready = ai_state.go_key_set;
            let models = ai_state.models.clone();
            let loading = ai_state.models_loading;
            let models_error = ai_state.models_error.clone();
            let current_label = if settings.ai_default_model.is_empty() {
                "First available model".to_string()
            } else {
                models
                    .iter()
                    .find(|info| {
                        info.id == settings.ai_default_model
                            && ProviderId::parse(&settings.ai_default_provider)
                                == Some(info.provider)
                    })
                    .map(|info| info.name.clone())
                    .unwrap_or_else(|| settings.ai_default_model.clone())
            };
            let mut open = ai_state.settings_model_open;
            let mut picked_default: Option<ModelSelection> = None;
            setting_row(
                ui,
                pal,
                "Default model",
                "Used for new AI conversations.",
                true,
                236.0,
                |ui| {
                    let response =
                        ai_settings_dropdown_button(ui, pal, 236.0, &current_label, true);
                    if response.clicked() {
                        open = !open;
                    }
                    let mut is_open = open;
                    Popup::from_response(&response)
                        .open_bool(&mut is_open)
                        .kind(PopupKind::Menu)
                        .layout(Layout::top_down_justified(Align::Min))
                        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                        .align(RectAlign::BOTTOM_END)
                        .gap(6.0)
                        .width(292.0)
                        .frame(popover_frame(pal))
                        .show(|ui| {
                            ui.set_width(280.0);
                            ui.spacing_mut().item_spacing.y = 2.0;
                            if loading {
                                ui.label(
                                    RichText::new("Loading models…")
                                        .font(fonts::ui(12.5))
                                        .color(pal.muted),
                                );
                            }
                            if let Some(error) = &models_error {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(error)
                                            .font(fonts::ui(11.5))
                                            .color(pal.danger),
                                    )
                                    .wrap(),
                                );
                            }
                            let any = ScrollArea::vertical()
                                .id_salt("jpdf-ai-settings-models")
                                .max_height(360.0)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    let mut any = false;
                                    for provider in [ProviderId::ChatGpt, ProviderId::OpenCodeGo] {
                                        let ready = match provider {
                                            ProviderId::ChatGpt => chatgpt_ready,
                                            ProviderId::OpenCodeGo => go_ready,
                                        };
                                        if !ready {
                                            continue;
                                        }
                                        let list: Vec<&ModelInfo> = models
                                            .iter()
                                            .filter(|info| {
                                                info.provider == provider
                                                    && ai_model_enabled(
                                                        settings, provider, &info.id,
                                                    )
                                            })
                                            .collect();
                                        if list.is_empty() {
                                            continue;
                                        }
                                        any = true;
                                        ui.label(
                                            RichText::new(provider.label())
                                                .font(fonts::ui_medium(11.5))
                                                .color(pal.muted),
                                        );
                                        for info in list {
                                            let selected = settings.ai_default_provider
                                                == provider.as_str()
                                                && settings.ai_default_model == info.id;
                                            let capability = if info.supports_images {
                                                "Images"
                                            } else {
                                                "Text"
                                            };
                                            if ai_ui::model_picker_row(
                                                ui, pal, &info.name, capability, selected,
                                            )
                                            .clicked()
                                            {
                                                picked_default = Some(info.selection());
                                            }
                                        }
                                        ui.add_space(6.0);
                                    }
                                    any
                                })
                                .inner;
                            if !any && !loading {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(
                                            "No models available. Connect a provider first.",
                                        )
                                        .font(fonts::ui(12.0))
                                        .color(pal.muted),
                                    )
                                    .wrap(),
                                );
                            }
                            if button(
                                ui,
                                pal,
                                "Refresh models",
                                Some(Icon::Refresh),
                                ButtonKind::Ghost,
                                true,
                                0.0,
                            )
                            .clicked()
                            {
                                actions.push(AiSettingsAction::RetryModels);
                            }
                        });
                    if picked_default.is_some() {
                        is_open = false;
                    }
                    open = is_open;
                },
            );
            ai_state.settings_model_open = open;
            if let Some(selection) = picked_default {
                ai_set_default_model(settings, &models, selection);
            }

            let default_model = ai_selected_default_model(settings);
            let effort_enabled = default_model.is_some();
            let reported_efforts = default_model
                .map(|(provider, model)| ai_collect_reported_efforts(&models, provider, model))
                .unwrap_or_default();
            let effective_effort = default_model
                .map(|(provider, model)| {
                    ai_effective_effort(&models, provider, model, &settings.ai_default_effort)
                })
                .unwrap_or_default();
            let effort_label = ai_effort_label(&effective_effort);
            let mut effort_open = effort_enabled && ai_state.settings_effort_open;
            let mut picked_effort: Option<String> = None;
            setting_row(
                ui,
                pal,
                "Default effort",
                "Used for new AI conversations when the model supports it.",
                true,
                160.0,
                |ui| {
                    let response =
                        ai_settings_dropdown_button(ui, pal, 160.0, &effort_label, effort_enabled);
                    let response = if effort_enabled {
                        response
                    } else {
                        response.on_hover_text("Choose a default model first.")
                    };
                    if effort_enabled && response.clicked() {
                        effort_open = !effort_open;
                    }
                    let mut is_open = effort_enabled && effort_open;
                    if effort_enabled {
                        Popup::from_response(&response)
                            .open_bool(&mut is_open)
                            .kind(PopupKind::Menu)
                            .layout(Layout::top_down_justified(Align::Min))
                            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                            .align(RectAlign::BOTTOM_END)
                            .gap(6.0)
                            .width(176.0)
                            .frame(popover_frame(pal))
                            .show(|ui| {
                                ui.set_width(164.0);
                                ui.spacing_mut().item_spacing.y = 0.0;
                                if menu_item(
                                    ui,
                                    pal,
                                    None,
                                    "Auto",
                                    None,
                                    Some(effective_effort.is_empty()),
                                )
                                .clicked()
                                {
                                    picked_effort = Some(String::new());
                                }
                                for effort in &reported_efforts {
                                    let label = ai_effort_label(effort);
                                    if menu_item(
                                        ui,
                                        pal,
                                        None,
                                        &label,
                                        None,
                                        Some(effective_effort == *effort),
                                    )
                                    .clicked()
                                    {
                                        picked_effort = Some(effort.clone());
                                    }
                                }
                                if reported_efforts.is_empty() {
                                    ui.add_space(4.0);
                                    let message = if loading {
                                        "Loading models…"
                                    } else {
                                        "No effort options reported for this model."
                                    };
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(message)
                                                .font(fonts::ui(11.5))
                                                .color(pal.muted),
                                        )
                                        .wrap(),
                                    );
                                    ui.add_space(4.0);
                                }
                            });
                    }
                    if picked_effort.is_some() {
                        is_open = false;
                    }
                    effort_open = is_open;
                },
            );
            ai_state.settings_effort_open = effort_open;
            if let Some(effort) = picked_effort {
                settings.ai_default_effort = effort;
            }

            let has_custom = !settings.ai_custom_instructions.trim().is_empty()
                || !settings.ai_presentation_instructions.trim().is_empty()
                || !settings.ai_quiz_instructions.trim().is_empty();
            let custom_caption = if has_custom {
                "Extra guidance for chat, presentations and quizzes. Custom instructions are set."
            } else {
                "Extra guidance for chat, presentations and quizzes."
            };
            setting_row(
                ui,
                pal,
                "Custom instructions",
                custom_caption,
                false,
                button_width(ui, "Edit", None, 0.0),
                |ui| {
                    if button(ui, pal, "Edit", None, ButtonKind::Secondary, true, 0.0).clicked() {
                        actions.push(AiSettingsAction::OpenInstructions);
                    }
                },
            );
        });
    }

    fn ai_settings_instructions_ui(&mut self, ctx: &egui::Context, ui: &mut Ui, pal: &Palette) {
        let before = self.settings.clone();
        let mut back = false;
        ScrollArea::vertical()
            .id_salt("jpdf-settings-ai-instructions")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let avail_w = ui.available_width();
                let content_w = (avail_w - 56.0).clamp(280.0, 680.0);
                let left_pad = ((avail_w - content_w) * 0.5).max(28.0);
                ui.add_space(26.0);
                ui.horizontal(|ui| {
                    ui.add_space(left_pad);
                    if button(
                        ui,
                        pal,
                        "Back to settings",
                        Some(Icon::ChevronLeft),
                        ButtonKind::Ghost,
                        true,
                        0.0,
                    )
                    .clicked()
                    {
                        back = true;
                    }
                });
                ui.add_space(10.0);
                let (heading, _) = ui.allocate_exact_size(vec2(avail_w, 48.0), Sense::hover());
                {
                    let painter = ui.painter().with_clip_rect(ui.clip_rect());
                    let galley = painter.layout_no_wrap(
                        "Custom instructions".to_string(),
                        fonts::ui_medium(24.0),
                        pal.ink,
                    );
                    let size = galley.size();
                    let pos = pos2(heading.min.x + left_pad, heading.min.y);
                    painter.galley(pos, galley, pal.ink);
                    painter.text(
                        pos2(pos.x + size.x + 14.0, pos.y + size.y - 3.0),
                        Align2::LEFT_BOTTOM,
                        "Extra guidance for chat, presentations and quizzes.",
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
                        settings_panel(ui, pal, |ui| {
                            Frame::NONE
                                .inner_margin(Margin::same(14))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ai_instruction_field(
                                        ui,
                                        pal,
                                        "General",
                                        "Added to every AI conversation.",
                                        "Describe how the AI should explain, format answers or treat you.",
                                        "general",
                                        &mut self.settings.ai_custom_instructions,
                                    );
                                    ui.add_space(14.0);
                                    ai_instruction_field(
                                        ui,
                                        pal,
                                        "Presentation",
                                        "Added when building an @presentation deck.",
                                        "Describe pacing, slide style, detail level or emphasis for presentations.",
                                        "presentation",
                                        &mut self.settings.ai_presentation_instructions,
                                    );
                                    ui.add_space(14.0);
                                    ai_instruction_field(
                                        ui,
                                        pal,
                                        "Quiz",
                                        "Added for @quiz setup, live questions and grading.",
                                        "Describe question style, difficulty, feedback or grading expectations for quizzes.",
                                        "quiz",
                                        &mut self.settings.ai_quiz_instructions,
                                    );
                                });
                        });
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new("Changes are saved automatically and apply to the next AI reply.")
                                .font(fonts::ui(11.5))
                                .color(pal.muted),
                        );
                        ui.add_space(26.0);
                    });
                });
            });
        if back {
            self.ai_state.instructions_open = false;
        }
        if self.settings != before {
            if let Err(error) = self.storage.save_settings(&self.settings) {
                self.set_toast(format!("Couldn't save settings: {error}"));
            }
            ctx.request_repaint();
        }
    }

    /// Dedicated Settings subpage: one flat panel per AI provider (connection
    /// state, actions and usage), keeping the main AI group slim.
    fn ai_providers_page_ui(
        ui: &mut Ui,
        pal: &Palette,
        ai_state: &mut AiUiState,
        settings: &Settings,
        actions: &mut Vec<AiSettingsAction>,
    ) {
        // ---- ChatGPT plan ----
        let active = ai_state
            .active_profile
            .clone()
            .and_then(|id| ai_state.profiles.iter().find(|p| p.id == id).cloned());
        let pending = ai_state.sign_in_pending.is_some();
        let busy = ai_state.disconnect_busy;
        let sign_in_error = ai_state.sign_in_error.clone();

        settings_panel(ui, pal, |ui| {
            let (caption, control_w): (String, f32) = if pending {
                (
                    "Waiting for browser sign-in. Finish in your browser.".to_string(),
                    button_width(ui, "Cancel", None, 0.0),
                )
            } else if let Some(profile) = &active {
                if profile.sharing {
                    (
                        format!("{} — ChatGPT plan usage enabled", profile.display_label),
                        button_width(ui, "Disconnect", None, 0.0),
                    )
                } else if profile.status == ProfileStatus::Connected {
                    (
                        format!("{} — plan usage disabled", profile.display_label),
                        button_width(ui, "Disconnect", None, 0.0)
                            + 6.0
                            + button_width(ui, "Enable plan usage", None, 0.0),
                    )
                } else {
                    (
                        "Sign in to use your ChatGPT Plus or Pro plan.".to_string(),
                        button_width(ui, "Continue with ChatGPT", None, 0.0),
                    )
                }
            } else {
                (
                    "Use your ChatGPT Plus or Pro plan in jpdf.".to_string(),
                    button_width(ui, "Continue with ChatGPT", None, 0.0),
                )
            };
            setting_row(ui, pal, "ChatGPT plan", &caption, false, control_w, |ui| {
                if pending {
                    if button(ui, pal, "Cancel", None, ButtonKind::Secondary, true, 0.0).clicked() {
                        actions.push(AiSettingsAction::CancelSignIn);
                    }
                    return;
                }
                if let Some(profile) = &active {
                    if profile.sharing {
                        if button(
                            ui,
                            pal,
                            "Disconnect",
                            None,
                            ButtonKind::Secondary,
                            !busy,
                            0.0,
                        )
                        .clicked()
                        {
                            actions.push(AiSettingsAction::RequestDisconnectChatGpt(
                                profile.id.clone(),
                            ));
                        }
                    } else if profile.status == ProfileStatus::Connected {
                        if button(
                            ui,
                            pal,
                            "Disconnect",
                            None,
                            ButtonKind::Secondary,
                            !busy,
                            0.0,
                        )
                        .clicked()
                        {
                            actions.push(AiSettingsAction::RequestDisconnectChatGpt(
                                profile.id.clone(),
                            ));
                        }
                        ui.add_space(6.0);
                        if button(
                            ui,
                            pal,
                            "Enable plan usage",
                            None,
                            ButtonKind::Primary,
                            true,
                            0.0,
                        )
                        .clicked()
                        {
                            actions.push(AiSettingsAction::ContinueChatGpt {
                                profile_id: Some(profile.id.clone()),
                                new_profile: false,
                                reconsent: true,
                            });
                        }
                    } else if button(
                        ui,
                        pal,
                        "Continue with ChatGPT",
                        None,
                        ButtonKind::Primary,
                        true,
                        0.0,
                    )
                    .clicked()
                    {
                        actions.push(AiSettingsAction::ContinueChatGpt {
                            profile_id: Some(profile.id.clone()),
                            new_profile: false,
                            reconsent: false,
                        });
                    }
                } else if button(
                    ui,
                    pal,
                    "Continue with ChatGPT",
                    None,
                    ButtonKind::Primary,
                    true,
                    0.0,
                )
                .clicked()
                {
                    actions.push(AiSettingsAction::ContinueChatGpt {
                        profile_id: None,
                        new_profile: false,
                        reconsent: false,
                    });
                }
            });
            if let Some(error) = &sign_in_error {
                ai_settings_error_line(ui, pal, error);
                ai_provider_divider(ui, pal);
            }
            let manage_usage = active.as_ref().is_some_and(|profile| profile.sharing);
            ai_provider_body(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    let action_w = if manage_usage {
                        button_width(ui, "Manage usage", None, 0.0) + 12.0
                    } else {
                        0.0
                    };
                    let text_w = (ui.available_width() - action_w).max(120.0);
                    ui.allocate_ui_with_layout(
                        vec2(text_w, 0.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.set_width(text_w);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(AI_CHATGPT_USAGE_NOTE)
                                        .font(fonts::ui(12.0))
                                        .color(pal.muted),
                                )
                                .wrap(),
                            );
                        },
                    );
                    if manage_usage
                        && button(ui, pal, "Manage usage", None, ButtonKind::Ghost, true, 0.0)
                            .clicked()
                    {
                        actions.push(AiSettingsAction::OpenUsage);
                    }
                });
            });
            let chatgpt_ready = active.as_ref().is_some_and(|profile| profile.sharing);
            let caption = if chatgpt_ready {
                "Choose which models appear in the model picker."
            } else if pending {
                "Finish sign-in to choose models."
            } else if let Some(profile) = &active {
                if profile.status == ProfileStatus::Connected {
                    "Enable plan usage to choose models."
                } else {
                    "Sign in to choose models."
                }
            } else {
                "Connect ChatGPT plan to choose models."
            };
            let models: Vec<ModelInfo> = ai_state
                .models
                .iter()
                .filter(|info| info.provider == ProviderId::ChatGpt)
                .cloned()
                .collect();
            let loading = ai_state.models_loading;
            let error = ai_state.chatgpt_models_error.clone();
            ai_provider_divider(ui, pal);
            setting_row(ui, pal, "Models", caption, true, 220.0, |ui| {
                ai_models_picker(
                    ui,
                    pal,
                    ProviderId::ChatGpt,
                    &models,
                    loading,
                    error.as_deref(),
                    settings,
                    chatgpt_ready,
                    &mut ai_state.chatgpt_models_open,
                    actions,
                );
            });
        });

        // ---- OpenCode Go ----
        if ai_state.go_key_set {
            let has_usage_body = ai_state.go_usage_loading
                || ai_state.go_usage_error.is_some()
                || ai_state.go_usage.is_some();
            settings_panel(ui, pal, |ui| {
                setting_row(
                    ui,
                    pal,
                    "OpenCode Go",
                    "Connected with a personal API key. Usage counts toward your Go allowance.",
                    !has_usage_body,
                    button_width(ui, "Disconnect", None, 0.0),
                    |ui| {
                        if button(
                            ui,
                            pal,
                            "Disconnect",
                            None,
                            ButtonKind::Secondary,
                            true,
                            0.0,
                        )
                        .clicked()
                        {
                            actions.push(AiSettingsAction::DisconnectGo);
                        }
                    },
                );
                if ai_state.go_usage_loading {
                    ai_provider_body(ui, |ui| {
                        ui.label(
                            RichText::new("Loading usage…")
                                .font(fonts::ui(11.5))
                                .color(pal.muted),
                        );
                    });
                } else if let Some(error) = &ai_state.go_usage_error {
                    let error = error.clone();
                    ai_settings_error_line(ui, pal, &error);
                } else if let Some(usage) = ai_state.go_usage.clone() {
                    ai_provider_body(ui, |ui| {
                        let meters = [
                            ("5-hour limit", &usage.rolling),
                            ("Weekly limit", &usage.weekly),
                            ("Monthly limit", &usage.monthly),
                        ];
                        for (index, (label, meter)) in meters.iter().enumerate() {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(*label).font(fonts::ui(12.0)).color(pal.text),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let text = if meter.limited() {
                                        format!("{}% used · limit reached", meter.percent)
                                    } else {
                                        format!("{}% used", meter.percent)
                                    };
                                    ui.label(RichText::new(text).font(fonts::ui(11.5)).color(
                                        if meter.limited() {
                                            pal.danger
                                        } else {
                                            pal.muted
                                        },
                                    ));
                                });
                            });
                            ui.add_space(4.0);
                            let (rect, _) = ui.allocate_exact_size(
                                vec2(ui.available_width(), 5.0),
                                Sense::hover(),
                            );
                            ui.painter()
                                .rect_filled(rect, CornerRadius::same(2), pal.hairline);
                            let fraction = (meter.percent as f32 / 100.0).clamp(0.0, 1.0);
                            if fraction > 0.0 {
                                let fill = Rect::from_min_size(
                                    rect.min,
                                    vec2(rect.width() * fraction, rect.height()),
                                );
                                ui.painter().rect_filled(
                                    fill,
                                    CornerRadius::same(2),
                                    if meter.limited() {
                                        pal.danger
                                    } else {
                                        pal.accent
                                    },
                                );
                            }
                            if index + 1 < meters.len() {
                                ui.add_space(10.0);
                            }
                        }
                    });
                }
                let models: Vec<ModelInfo> = ai_state
                    .models
                    .iter()
                    .filter(|info| info.provider == ProviderId::OpenCodeGo)
                    .cloned()
                    .collect();
                let loading = ai_state.models_loading;
                let error = ai_state.go_models_error.clone();
                ai_provider_divider(ui, pal);
                setting_row(
                    ui,
                    pal,
                    "Models",
                    "Choose which models appear in the model picker.",
                    true,
                    220.0,
                    |ui| {
                        ai_models_picker(
                            ui,
                            pal,
                            ProviderId::OpenCodeGo,
                            &models,
                            loading,
                            error.as_deref(),
                            settings,
                            true,
                            &mut ai_state.go_models_open,
                            actions,
                        );
                    },
                );
            });
        } else {
            let busy = ai_state.go_key_busy;
            let key_error = ai_state.go_key_error.clone();
            settings_panel(ui, pal, |ui| {
                const KEY_INPUT_W: f32 = 120.0;
                let connect_w = button_width(ui, "Connect", None, 0.0).max(button_width(
                    ui,
                    "Checking…",
                    None,
                    0.0,
                ));
                let control_w = KEY_INPUT_W + 18.0 + 6.0 + connect_w;
                setting_row(
                    ui,
                    pal,
                    "OpenCode Go",
                    "Use your Go subscription with a personal API key from the OpenCode Console.",
                    key_error.is_none(),
                    control_w,
                    |ui| {
                        if button(
                            ui,
                            pal,
                            if busy { "Checking…" } else { "Connect" },
                            None,
                            ButtonKind::Secondary,
                            !busy,
                            0.0,
                        )
                        .clicked()
                        {
                            actions.push(AiSettingsAction::ConnectGo);
                        }
                        ui.add_space(6.0);
                        ui.allocate_ui_with_layout(
                            vec2(KEY_INPUT_W + 18.0, 30.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                Frame::NONE
                                    .fill(pal.input_bg)
                                    .stroke(Stroke::new(1.0, pal.hairline_soft))
                                    .corner_radius(CornerRadius::same(4))
                                    .inner_margin(Margin::symmetric(8, 4))
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::TextEdit::singleline(&mut ai_state.go_key_input)
                                                .password(true)
                                                .hint_text("oc_sk_...")
                                                .font(fonts::ui(12.5))
                                                .text_color(pal.ink)
                                                .frame(Frame::NONE)
                                                .desired_width(KEY_INPUT_W),
                                        );
                                    });
                            },
                        );
                    },
                );
                if let Some(error) = &key_error {
                    ai_settings_error_line(ui, pal, error);
                }
                ai_provider_divider(ui, pal);
                setting_row(
                    ui,
                    pal,
                    "Models",
                    "Connect OpenCode Go to choose models.",
                    true,
                    220.0,
                    |ui| {
                        ai_models_picker(
                            ui,
                            pal,
                            ProviderId::OpenCodeGo,
                            &[],
                            false,
                            None,
                            settings,
                            false,
                            &mut ai_state.go_models_open,
                            actions,
                        );
                    },
                );
            });
        }
    }

    fn ai_providers_settings_ui(&mut self, ctx: &egui::Context, ui: &mut Ui, pal: &Palette) {
        let mut ai_actions: Vec<AiSettingsAction> = Vec::new();
        let ai_state = &mut self.ai_state;
        let settings = &self.settings;
        ScrollArea::vertical()
            .id_salt("jpdf-settings-ai-providers")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let avail_w = ui.available_width();
                let content_w = (avail_w - 56.0).clamp(280.0, 680.0);
                let left_pad = ((avail_w - content_w) * 0.5).max(28.0);
                ui.add_space(26.0);
                ui.horizontal(|ui| {
                    ui.add_space(left_pad);
                    if button(
                        ui,
                        pal,
                        "Back to settings",
                        Some(Icon::ChevronLeft),
                        ButtonKind::Ghost,
                        true,
                        0.0,
                    )
                    .clicked()
                    {
                        ai_actions.push(AiSettingsAction::CloseProviders);
                    }
                });
                ui.add_space(10.0);
                let (heading, _) = ui.allocate_exact_size(vec2(avail_w, 48.0), Sense::hover());
                {
                    let painter = ui.painter().with_clip_rect(ui.clip_rect());
                    let galley = painter.layout_no_wrap(
                        "AI providers".to_string(),
                        fonts::ui_medium(24.0),
                        pal.ink,
                    );
                    let size = galley.size();
                    let pos = pos2(heading.min.x + left_pad, heading.min.y);
                    painter.galley(pos, galley, pal.ink);
                    painter.text(
                        pos2(pos.x + size.x + 14.0, pos.y + size.y - 3.0),
                        Align2::LEFT_BOTTOM,
                        "Connect providers and review usage.",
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
                        JpdfApp::ai_providers_page_ui(ui, pal, ai_state, settings, &mut ai_actions);
                        ui.add_space(26.0);
                    });
                });
            });
        self.ai_handle_settings_actions(ctx, ai_actions);
    }

    fn ai_handle_settings_actions(&mut self, ctx: &egui::Context, actions: Vec<AiSettingsAction>) {
        for action in actions {
            match action {
                AiSettingsAction::ContinueChatGpt {
                    profile_id,
                    new_profile,
                    reconsent,
                } => self.ai_start_chatgpt_sign_in(ctx, profile_id, new_profile, reconsent),
                AiSettingsAction::CancelSignIn => {
                    if let Some(cancel) = &self.ai_state.sign_in_pending {
                        cancel.cancel();
                    }
                }
                AiSettingsAction::RequestDisconnectChatGpt(profile_id) => {
                    self.ai_disconnect_dialog = Some(profile_id);
                }
                AiSettingsAction::ConnectGo => {
                    let key = self.ai_state.go_key_input.clone();
                    self.ai_connect_go(ctx, key);
                }
                AiSettingsAction::DisconnectGo => self.ai_disconnect_go(ctx),
                AiSettingsAction::OpenUsage => crate::shell::open_url(chatgpt::USAGE_URL),
                AiSettingsAction::RetryModels => {
                    self.ai_state.models_loaded = false;
                    self.ai_refresh_models(ctx);
                }
                AiSettingsAction::OpenProviders => {
                    self.ai_state.providers_open = true;
                    self.ai_state.instructions_open = false;
                }
                AiSettingsAction::CloseProviders => {
                    self.ai_state.providers_open = false;
                    self.ai_state.chatgpt_models_open = false;
                    self.ai_state.go_models_open = false;
                }
                AiSettingsAction::OpenInstructions => {
                    self.ai_state.instructions_open = true;
                    self.ai_state.providers_open = false;
                }
                AiSettingsAction::SetModelEnabled {
                    provider,
                    model,
                    enabled,
                } => {
                    ai_set_model_enabled(&mut self.settings, provider, &model, enabled);
                    if !enabled
                        && self.settings.ai_default_provider == provider.as_str()
                        && self.settings.ai_default_model == model
                    {
                        self.settings.ai_default_provider.clear();
                        self.settings.ai_default_model.clear();
                        self.settings.ai_default_effort.clear();
                    }
                    if let Err(error) = self.storage.save_settings(&self.settings) {
                        self.set_toast(format!("Couldn't save settings: {error}"));
                    }
                    self.ai_pick_models_for_empty_tabs();
                    ctx.request_repaint();
                }
            }
        }
    }

    fn ai_modal_open(&self) -> bool {
        self.ai_notice_modal
            || self.ai_rename_dialog.is_some()
            || self.ai_delete_dialog.is_some()
            || self.ai_disconnect_dialog.is_some()
    }

    fn ai_dismiss_notice(&mut self) {
        self.ai_notice_modal = false;
        self.ai_state.chatgpt_notice_seen = true;
        let _ = self.ai_store.update(|secrets| {
            secrets.chatgpt_plan_notice_seen = true;
            Ok(())
        });
    }

    fn ai_modals_ui(&mut self, ctx: &egui::Context, pal: &Palette) {
        if self.ai_notice_modal {
            let mut dismiss = false;
            let mut open_usage = false;
            let modal = egui::Modal::new(Id::unique("jpdf-ai-notice-modal"))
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
                    ui.set_width(430.0);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    ui.label(
                        RichText::new("You're using your ChatGPT plan")
                            .font(fonts::ui_medium(20.0))
                            .color(pal.ink),
                    );
                    ui.add_space(8.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "Eligible AI requests in jpdf now use your ChatGPT plan or available credits. You can review usage and manage this app in ChatGPT settings.",
                            )
                            .font(fonts::ui(12.5))
                            .color(pal.muted),
                        )
                        .wrap(),
                    );
                    ui.add_space(18.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if button(ui, pal, "Got it", None, ButtonKind::Primary, true, 0.0)
                            .clicked()
                        {
                            dismiss = true;
                        }
                        ui.add_space(8.0);
                        if button(ui, pal, "Manage usage", None, ButtonKind::Ghost, true, 0.0)
                            .clicked()
                        {
                            open_usage = true;
                        }
                    });
                });
            if open_usage {
                crate::shell::open_url(chatgpt::USAGE_URL);
            }
            if dismiss || modal.should_close() {
                self.ai_dismiss_notice();
            }
        }

        if let Some((id, title)) = self.ai_rename_dialog.clone() {
            let mut apply = false;
            let mut cancel = false;
            let modal = egui::Modal::new(Id::unique("jpdf-ai-rename-modal"))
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
                    ui.set_width(430.0);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    ui.label(
                        RichText::new("Rename conversation")
                            .font(fonts::ui_medium(20.0))
                            .color(pal.ink),
                    );
                    ui.add_space(12.0);
                    let edit_id = Id::unique(("jpdf-ai-rename-input", id.as_str()));
                    Frame::NONE
                        .fill(pal.input_bg)
                        .stroke(Stroke::new(1.0, pal.hairline_soft))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::same(10))
                        .show(ui, |ui| {
                            if let Some((_, text)) = self.ai_rename_dialog.as_mut() {
                                let response = ui.add(
                                    egui::TextEdit::singleline(text)
                                        .id(edit_id)
                                        .font(fonts::ui(13.0))
                                        .text_color(pal.ink)
                                        .frame(Frame::NONE)
                                        .desired_width(f32::INFINITY),
                                );
                                if !response.has_focus() {
                                    response.request_focus();
                                }
                            }
                        });
                    if ctx.input(|i| i.key_pressed(Key::Escape)) {
                        cancel = true;
                    }
                    if ctx.input(|i| i.key_pressed(Key::Enter)) {
                        apply = true;
                    }
                    ui.add_space(18.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if button(ui, pal, "Rename", None, ButtonKind::Primary, true, 0.0).clicked()
                        {
                            apply = true;
                        }
                        ui.add_space(8.0);
                        if button(ui, pal, "Cancel", None, ButtonKind::Ghost, true, 0.0).clicked() {
                            cancel = true;
                        }
                    });
                });
            if apply {
                if let Some((id, text)) = self.ai_rename_dialog.take() {
                    self.ai_rename_conversation(&id, &text);
                }
            } else if cancel || modal.should_close() {
                self.ai_rename_dialog = None;
            }
            let _ = title;
        }

        if let Some(record) = self.ai_delete_dialog.clone() {
            let mut delete = false;
            let mut cancel = false;
            let modal = egui::Modal::new(Id::unique("jpdf-ai-delete-modal"))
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
                    ui.set_width(430.0);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    ui.label(
                        RichText::new("Delete conversation?")
                            .font(fonts::ui_medium(20.0))
                            .color(pal.ink),
                    );
                    ui.add_space(8.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "Delete \"{}\" and its messages? This can't be undone.",
                                record.title
                            ))
                            .font(fonts::ui(12.5))
                            .color(pal.muted),
                        )
                        .wrap(),
                    );
                    ui.add_space(18.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if button(ui, pal, "Delete", None, ButtonKind::Danger, true, 0.0).clicked()
                        {
                            delete = true;
                        }
                        ui.add_space(8.0);
                        if button(ui, pal, "Cancel", None, ButtonKind::Ghost, true, 0.0).clicked() {
                            cancel = true;
                        }
                    });
                });
            if delete {
                self.ai_delete_dialog = None;
                self.ai_delete_conversation(&record.id);
            } else if cancel || modal.should_close() {
                self.ai_delete_dialog = None;
            }
        }

        if let Some(profile_id) = self.ai_disconnect_dialog.clone() {
            let mut confirm = false;
            let mut cancel = false;
            let modal = egui::Modal::new(Id::unique("jpdf-ai-disconnect-modal"))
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
                    ui.set_width(430.0);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    ui.label(
                        RichText::new("Disconnect ChatGPT?")
                            .font(fonts::ui_medium(20.0))
                            .color(pal.ink),
                    );
                    ui.add_space(8.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "Remove the saved ChatGPT sign-in from jpdf. Your ChatGPT account and plan stay unchanged.",
                            )
                            .font(fonts::ui(12.5))
                            .color(pal.muted),
                        )
                        .wrap(),
                    );
                    ui.add_space(18.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if button(ui, pal, "Disconnect", None, ButtonKind::Danger, true, 0.0)
                            .clicked()
                        {
                            confirm = true;
                        }
                        ui.add_space(8.0);
                        if button(ui, pal, "Cancel", None, ButtonKind::Ghost, true, 0.0).clicked() {
                            cancel = true;
                        }
                    });
                });
            if confirm {
                self.ai_disconnect_chatgpt(ctx, Some(profile_id));
            } else if cancel || modal.should_close() {
                self.ai_disconnect_dialog = None;
            }
        }
    }
}

impl eframe::App for JpdfApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.home_page != HomePage::Settings || !self.show_library {
            self.settings_undo_open = false;
            self.ai_state.providers_open = false;
            self.ai_state.instructions_open = false;
            self.ai_state.chatgpt_models_open = false;
            self.ai_state.go_models_open = false;
        }
        self.close_pending_history(&ctx);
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
                .and_then(|active| {
                    main_chrome_tab(
                        &self.workspace,
                        &self.tabs,
                        &self.ai_tabs,
                        active,
                        self.zoom_focus,
                    )
                })
                .and_then(|id| self.tabs.get(&id))
                .is_none_or(|tab| tab.doc.borrow().annotations.is_empty());
            if empty {
                self.drawer_open = false;
            }
        }

        let workspace_visible = !self.show_library && !self.workspace.is_empty();
        let active_tab_id = self.workspace.active_tab();
        if !workspace_visible {
            self.scroll_menu_open = false;
        }
        let mut cmd: Option<AppCmd> = None;
        if workspace_visible {
            let chrome_tab = active_tab_id.and_then(|active| {
                main_chrome_tab(
                    &self.workspace,
                    &self.tabs,
                    &self.ai_tabs,
                    active,
                    self.zoom_focus,
                )
            });
            if chrome_tab.is_some() {
                // The PDF chrome is identical for PDF and AI tabs so the stage
                // rect never changes when switching between them.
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
                        painter.vline(
                            rect.min.x + 0.5,
                            rect.y_range(),
                            Stroke::new(1.0, pal.hairline),
                        );
                    }
                }

                // Overlays that sit above the stage must not let pointer events
                // fall through to the document.
                let mut blocked: Vec<Rect> = drawer_rect.into_iter().collect();
                if self.update_dialog.is_some()
                    || self.ai_modal_open()
                    || self.ai_image_lightbox_in_main()
                {
                    blocked.push(ctx.content_rect());
                }
                let central = egui::CentralPanel::default()
                    .frame(Frame::NONE.fill(pal.desk).inner_margin(Margin::same(0)))
                    .show(ui, |ui| self.workspace_ui(ui, &pal, &blocked));
                if let Some(c) = central.inner {
                    cmd = Some(c);
                }
            } else {
                // AI-only main workspace (no PDF tab at all): no PDF chrome
                // exists, so keep only a minimal return-to-library bar; the
                // chat controls live in the composer.
                let top = egui::Panel::top("jpdf-ai-only-topbar")
                    .exact_size(metrics::TOPBAR_HEIGHT)
                    .frame(Frame::NONE.fill(pal.surface).inner_margin(Margin::same(0)))
                    .show(ui, |ui| self.ai_only_topbar_ui(ui, &pal));
                if let Some(c) = top.inner {
                    cmd = Some(c);
                }
                ui.painter().hline(
                    top.response.rect.x_range(),
                    top.response.rect.max.y - 0.5,
                    Stroke::new(1.0, pal.hairline),
                );
                let mut blocked = Vec::new();
                if self.update_dialog.is_some()
                    || self.ai_modal_open()
                    || self.ai_image_lightbox_in_main()
                {
                    blocked.push(ctx.content_rect());
                }
                let central = egui::CentralPanel::default()
                    .frame(Frame::NONE.fill(pal.desk).inner_margin(Margin::same(0)))
                    .show(ui, |ui| self.workspace_ui(ui, &pal, &blocked));
                if let Some(c) = central.inner {
                    cmd = Some(c);
                }
            }
        } else {
            let home_logo = if pal.dark {
                &self.logo_dark
            } else {
                &self.logo_light
            };
            let mut nav_clicked = false;
            let side = egui::Panel::left("jpdf-sidebar")
                .exact_size(metrics::SIDEBAR_WIDTH)
                .frame(Frame::NONE.fill(pal.surface).inner_margin(Margin::same(0)))
                .show(ui, |ui| {
                    let (side_cmd, clicked) =
                        Self::sidebar_ui(ui, &pal, &mut self.home_page, home_logo);
                    nav_clicked = clicked;
                    side_cmd
                });
            if nav_clicked {
                self.ai_state.providers_open = false;
                self.ai_state.instructions_open = false;
                self.ai_state.chatgpt_models_open = false;
                self.ai_state.go_models_open = false;
                self.settings_undo_open = false;
            }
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
        self.ai_handle_view_actions(&ctx);

        if self.bookmark_drag
            && let Some(pos) = ctx.pointer_latest_pos()
        {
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
        if let Some(cmd) = cmd {
            self.handle_cmd(&ctx, cmd);
        }
        if self.ai_image_lightbox_in_main() {
            self.ai_image_lightbox_ui(&ctx, &pal);
        }
        self.toast_ui(&ctx, &pal);
        self.tab_picker_ui(&ctx, &pal);
        self.library_dialog_ui(&ctx, &pal);
        self.update_dialog_ui(&ctx, &pal);
        self.ai_modals_ui(&ctx, &pal);

        self.dispatch_requests();
        self.sync_data();
        self.sync_covers();
        self.sync_window_title(&ctx);
        if self.workspace_dirty {
            let now = Instant::now();
            let deadline = *self
                .workspace_save_at
                .get_or_insert(now + WORKSPACE_SAVE_DELAY);
            if now >= deadline {
                self.save_workspace();
                self.workspace_dirty = false;
                self.workspace_save_at = None;
            } else {
                ctx.request_repaint_after(deadline - now);
            }
        } else {
            self.workspace_save_at = None;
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

/// Apply one per-tab view command to a single viewer.
fn apply_viewer_action_to_viewer(viewer: &mut Viewer, action: ViewerAction) {
    match action {
        ViewerAction::Zoom(action) => apply_zoom_action_to_viewer(viewer, action),
        ViewerAction::Rotate(delta) => viewer.rotate_by(delta),
        ViewerAction::Layout(mode) => viewer.set_layout(mode),
        ViewerAction::ScrollDirection(direction) => {
            viewer.set_scroll_direction(direction);
            viewer.set_layout(LayoutMode::Scroll);
        }
        ViewerAction::NextPage => viewer.next_page(),
        ViewerAction::PreviousPage => viewer.previous_page(),
        ViewerAction::GoToPage(page) => viewer.go_to_page(page),
        ViewerAction::GoToProgress(progress) => {
            let count = viewer.page_count().max(1);
            let page = ((progress.clamp(0.0, 1.0) * (count - 1) as f32).round() as usize + 1)
                .clamp(1, count);
            if page != viewer.page {
                viewer.go_to_page(page);
            }
        }
        ViewerAction::ScrollStep(direction) => {
            if viewer.layout == LayoutMode::Paged {
                if direction > 0 {
                    viewer.next_page();
                } else {
                    viewer.previous_page();
                }
            } else {
                let extent = if viewer.scroll_direction == ScrollDirection::Horizontal {
                    viewer.viewport_width()
                } else {
                    viewer.viewport_height()
                };
                let step = (extent * 0.85).max(60.0);
                viewer.scroll_by(step * direction as f32);
            }
        }
        ViewerAction::Tool(tool) => viewer.set_tool(tool),
        ViewerAction::NoteColor(color) => viewer.note_color = color,
        ViewerAction::PenColor(color) => viewer.pen_color = color,
    }
}

/// Tab whose viewer supplies top-bar/status-bar page, zoom and progress values
/// for a window. When no tab is focused these follow the document's main tab;
/// with a focused tab they follow the window's active tab.
fn display_tab_id(
    tabs: &HashMap<TabId, Tab>,
    active_tab: TabId,
    zoom_focus: Option<TabId>,
) -> TabId {
    if zoom_focus.is_some() {
        return active_tab;
    }
    tabs.get(&active_tab)
        .and_then(|tab| tab.doc.borrow().main_tab)
        .filter(|id| tabs.contains_key(id))
        .unwrap_or(active_tab)
}

fn tab_doc(tabs: &HashMap<TabId, Tab>, tab_id: TabId) -> Option<Rc<RefCell<Document>>> {
    tabs.get(&tab_id).map(|tab| tab.doc.clone())
}

/// Resolve the PDF tab that supplies the main-window PDF chrome. For an active
/// PDF tab this is the existing `display_tab_id` rule (the focused tab itself,
/// or the document's main tab when unfocused). For an active AI tab, follow its
/// book into the main workspace: that book's main tab first, then a same-book
/// tab in the active pane, then a same-book tab elsewhere, then any PDF in the
/// active pane, then any PDF in the workspace (main tabs preferred). Returns
/// `None` for an AI-only workspace.
fn main_chrome_tab(
    workspace: &Workspace,
    tabs: &HashMap<TabId, Tab>,
    ai_tabs: &HashMap<TabId, AiTab>,
    active_tab: TabId,
    zoom_focus: Option<TabId>,
) -> Option<TabId> {
    if tabs.contains_key(&active_tab) {
        let display = display_tab_id(tabs, active_tab, zoom_focus);
        return tabs.contains_key(&display).then_some(display);
    }
    let ai = ai_tabs.get(&active_tab)?;
    let workspace_tabs: Vec<TabId> = workspace
        .all_tabs()
        .into_iter()
        .filter(|id| tabs.contains_key(id))
        .collect();
    if workspace_tabs.is_empty() {
        return None;
    }
    let pane_tabs: Vec<TabId> = workspace
        .active_pane()
        .and_then(|pane| workspace.pane(pane))
        .map(|pane| {
            pane.tabs
                .iter()
                .copied()
                .filter(|id| tabs.contains_key(id))
                .collect()
        })
        .unwrap_or_default();
    let is_main = |id: TabId| {
        tabs.get(&id)
            .is_some_and(|tab| tab.doc.borrow().main_tab == Some(id))
    };
    let same_book = |id: TabId| {
        tabs.get(&id)
            .is_some_and(|tab| tab.doc.borrow().path == ai.book_path)
    };
    // 1. The book's main tab anywhere in the main workspace.
    if let Some(id) = workspace_tabs
        .iter()
        .copied()
        .find(|id| same_book(*id) && is_main(*id))
    {
        return Some(id);
    }
    // 2. A same-book PDF tab in the active pane, then anywhere in the workspace.
    if let Some(id) = pane_tabs.iter().copied().find(|id| same_book(*id)) {
        return Some(id);
    }
    if let Some(id) = workspace_tabs.iter().copied().find(|id| same_book(*id)) {
        return Some(id);
    }
    // 3. Any PDF in the active pane (main tabs preferred), then the workspace.
    let prefer_main = |ids: &[TabId]| -> Option<TabId> {
        ids.iter()
            .copied()
            .find(|id| is_main(*id))
            .or_else(|| ids.first().copied())
    };
    if let Some(id) = prefer_main(&pane_tabs) {
        return Some(id);
    }
    prefer_main(&workspace_tabs)
}

/// Main window target: a focused tab inside the main workspace is targeted
/// alone; no focus applies the action to every open tab; a focus that belongs
/// to a pop-out window falls back to this window's active tab.
fn main_action_focus(workspace: &Workspace, zoom_focus: Option<TabId>) -> Option<TabId> {
    match zoom_focus {
        Some(id) if workspace.pane_for_tab(id).is_some() => Some(id),
        Some(_) => workspace.active_tab(),
        None => None,
    }
}

/// PDF-command focus for the main-window chrome: mirrors `main_action_focus`,
/// but a focused (or active) AI tab maps to the PDF tab the chrome displays so
/// toolbar, rail and status-bar commands still target that viewer. No focused
/// tab keeps the unfocused all-tab / displayed-document rules.
fn main_pdf_focus(
    workspace: &Workspace,
    tabs: &HashMap<TabId, Tab>,
    zoom_focus: Option<TabId>,
    chrome_tab: TabId,
) -> Option<TabId> {
    match main_action_focus(workspace, zoom_focus) {
        Some(id) if tabs.contains_key(&id) => Some(id),
        Some(_) => Some(chrome_tab),
        None => None,
    }
}

/// Pop-out target: same scoping, restricted to tabs in this pop-out window.
fn popout_action_focus(popout: &Popout, zoom_focus: Option<TabId>) -> Option<TabId> {
    match zoom_focus {
        Some(id) if popout.tabs.contains(&id) => Some(id),
        Some(_) => popout.active,
        None => None,
    }
}

/// Tabs on screen in one pop-out window: only its active tab.
fn popout_visible_tabs(popout: &Popout) -> Vec<TabId> {
    popout.active.into_iter().collect()
}

/// Apply one undo entry. Returns the matching redo entry, or `None` when the
/// entry no longer has live targets (e.g. its document/tab was closed).
fn undo_history_entry(
    entry: HistoryEntry,
    tabs: &mut HashMap<TabId, Tab>,
    workspace: &mut Workspace,
    zoom_focus: &mut Option<TabId>,
    current_popout: Option<&mut Popout>,
) -> Option<HistoryEntry> {
    match entry {
        HistoryEntry::Marks { doc, before, .. } => {
            let doc_rc = doc.upgrade()?;
            let current = doc_rc
                .borrow_mut()
                .replace_annotations_for_history(before.clone());
            for tab in tabs.values_mut() {
                if Rc::ptr_eq(&tab.doc, &doc_rc) {
                    tab.viewer.prune_stale_refs();
                }
            }
            Some(HistoryEntry::Marks {
                doc,
                before,
                after: Some(current),
            })
        }
        HistoryEntry::View {
            category, changes, ..
        } => {
            let mut applied = false;
            for change in &changes {
                if let Some(tab) = tabs.get_mut(&change.tab) {
                    tab.viewer.restore_view_snapshot(&change.before);
                    applied = true;
                }
            }
            applied.then_some(HistoryEntry::View {
                category,
                changes,
                coalescable: false,
            })
        }
        HistoryEntry::Selection { before, after } => before
            .restore(workspace, zoom_focus, current_popout)
            .then_some(HistoryEntry::Selection { before, after }),
    }
}

fn redo_history_entry(
    entry: HistoryEntry,
    tabs: &mut HashMap<TabId, Tab>,
    workspace: &mut Workspace,
    zoom_focus: &mut Option<TabId>,
    current_popout: Option<&mut Popout>,
) -> Option<HistoryEntry> {
    match entry {
        HistoryEntry::Marks { doc, after, .. } => {
            let doc_rc = doc.upgrade()?;
            let target = after?;
            let current = doc_rc.borrow_mut().replace_annotations_for_history(target);
            for tab in tabs.values_mut() {
                if Rc::ptr_eq(&tab.doc, &doc_rc) {
                    tab.viewer.prune_stale_refs();
                }
            }
            Some(HistoryEntry::Marks {
                doc,
                before: current,
                after: None,
            })
        }
        HistoryEntry::View {
            category, changes, ..
        } => {
            let mut applied = false;
            for change in &changes {
                if let Some(tab) = tabs.get_mut(&change.tab) {
                    tab.viewer.restore_view_snapshot(&change.after);
                    applied = true;
                }
            }
            applied.then_some(HistoryEntry::View {
                category,
                changes,
                coalescable: false,
            })
        }
        HistoryEntry::Selection { before, after } => after
            .restore(workspace, zoom_focus, current_popout)
            .then_some(HistoryEntry::Selection { before, after }),
    }
}

fn undo_history(
    history: &HistoryHandle,
    tabs: &mut HashMap<TabId, Tab>,
    workspace: &mut Workspace,
    zoom_focus: &mut Option<TabId>,
    mut current_popout: Option<&mut Popout>,
) -> bool {
    let mut history = history.borrow_mut();
    while let Some(entry) = history.pop_undo() {
        if let Some(redo_entry) = undo_history_entry(
            entry,
            tabs,
            workspace,
            zoom_focus,
            current_popout.as_deref_mut(),
        ) {
            history.push_redo(redo_entry);
            return true;
        }
    }
    false
}

fn redo_history(
    history: &HistoryHandle,
    tabs: &mut HashMap<TabId, Tab>,
    workspace: &mut Workspace,
    zoom_focus: &mut Option<TabId>,
    mut current_popout: Option<&mut Popout>,
) -> bool {
    let mut history = history.borrow_mut();
    while let Some(entry) = history.pop_redo() {
        if let Some(undo_entry) = redo_history_entry(
            entry,
            tabs,
            workspace,
            zoom_focus,
            current_popout.as_deref_mut(),
        ) {
            history.push_undo_from_redo(undo_entry);
            return true;
        }
    }
    false
}

fn viewer_action_history(action: ViewerAction) -> Option<(UndoCategory, bool)> {
    match action {
        ViewerAction::Zoom(_) => Some((UndoCategory::Zoom, false)),
        ViewerAction::Rotate(_) => Some((UndoCategory::Rotation, false)),
        ViewerAction::Layout(_) | ViewerAction::ScrollDirection(_) => {
            Some((UndoCategory::Layout, false))
        }
        ViewerAction::NextPage | ViewerAction::PreviousPage | ViewerAction::GoToPage(_) => {
            Some((UndoCategory::Navigation, false))
        }
        ViewerAction::GoToProgress(_) => Some((UndoCategory::Navigation, true)),
        ViewerAction::ScrollStep(_)
        | ViewerAction::Tool(_)
        | ViewerAction::NoteColor(_)
        | ViewerAction::PenColor(_) => None,
    }
}

fn viewer_action_uses_navigation_scope(action: ViewerAction) -> bool {
    matches!(
        action,
        ViewerAction::NextPage
            | ViewerAction::PreviousPage
            | ViewerAction::GoToPage(_)
            | ViewerAction::GoToProgress(_)
            | ViewerAction::ScrollStep(_)
    )
}

fn capture_view_snapshots(tabs: &HashMap<TabId, Tab>, ids: &[TabId]) -> Vec<(TabId, ViewSnapshot)> {
    ids.iter()
        .filter_map(|id| tabs.get(id).map(|tab| (*id, tab.viewer.view_snapshot())))
        .collect()
}

fn record_view_change(
    history: &HistoryHandle,
    tabs: &HashMap<TabId, Tab>,
    before: Vec<(TabId, ViewSnapshot)>,
    category: UndoCategory,
    coalescable: bool,
) {
    let changes: Vec<ViewChange> = before
        .into_iter()
        .filter_map(|(tab, before)| {
            let after = tabs.get(&tab)?.viewer.view_snapshot();
            (before != after).then_some(ViewChange { tab, before, after })
        })
        .collect();
    history
        .borrow_mut()
        .record_view(category, changes, coalescable);
}

/// View-command dispatch with history. With a focused tab only that tab
/// changes; with no focused tab navigation applies to every open tab of the
/// displayed main tab's document (`navigation_doc`), tools/layout/rotation
/// apply to every open tab, and zoom applies only to `visible_tabs` (the
/// visible pane tabs in the window the command comes from).
fn apply_viewer_action_to_tabs_scoped(
    tabs: &mut HashMap<TabId, Tab>,
    focused: Option<TabId>,
    action: ViewerAction,
    navigation_doc: Option<&Rc<RefCell<Document>>>,
    visible_tabs: Option<&[TabId]>,
    history: Option<&HistoryHandle>,
) {
    let focused_tab = focused.filter(|id| tabs.contains_key(id));
    if focused_tab.is_none()
        && let ViewerAction::Tool(tool) = action
    {
        // Clicking the shared active tool toggles every tab back to Select;
        // otherwise all tabs switch to the clicked tool (no mixed toggling).
        let all_match = tabs.values().all(|tab| tab.viewer.tool == tool);
        let target = if all_match && tool != Tool::Select {
            Tool::Select
        } else {
            tool
        };
        for tab in tabs.values_mut() {
            if tab.viewer.tool != target {
                tab.viewer.set_tool(target);
            }
        }
        return;
    }
    let targets: Vec<TabId> = if let Some(id) = focused_tab {
        vec![id]
    } else if matches!(action, ViewerAction::Zoom(_)) && visible_tabs.is_some() {
        let mut ids: Vec<TabId> = visible_tabs
            .unwrap_or_default()
            .iter()
            .copied()
            .filter(|id| tabs.contains_key(id))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    } else {
        let doc_filter = viewer_action_uses_navigation_scope(action)
            .then_some(navigation_doc)
            .flatten();
        let mut ids: Vec<TabId> = tabs
            .iter()
            .filter_map(|(&id, tab)| {
                doc_filter
                    .is_none_or(|doc| Rc::ptr_eq(&tab.doc, doc))
                    .then_some(id)
            })
            .collect();
        ids.sort_unstable();
        ids
    };
    let record = history.zip(viewer_action_history(action));
    let before = if record.is_some() {
        capture_view_snapshots(tabs, &targets)
    } else {
        Vec::new()
    };
    for id in &targets {
        if let Some(tab) = tabs.get_mut(id) {
            apply_viewer_action_to_viewer(&mut tab.viewer, action);
        }
    }
    if let (Some(history), Some((category, coalescable))) = (history, viewer_action_history(action))
    {
        record_view_change(history, tabs, before, category, coalescable);
    }
}

#[cfg(test)]
fn apply_viewer_action_to_tabs(
    tabs: &mut HashMap<TabId, Tab>,
    focused: Option<TabId>,
    action: ViewerAction,
) {
    apply_viewer_action_to_tabs_scoped(tabs, focused, action, None, None, None);
}

/// Mark selection: with a focused tab only that tab jumps to and pulses the
/// mark; with no focused tab every open tab showing the mark's document does
/// (main workspace and pop-outs). Tabs on other documents are skipped.
fn apply_focus_annotation_to_tabs(
    tabs: &mut HashMap<TabId, Tab>,
    doc: &Rc<RefCell<Document>>,
    focused: Option<TabId>,
    mark_id: &str,
    history: Option<&HistoryHandle>,
) {
    let targets: Vec<TabId> = if let Some(id) = focused {
        tabs.get(&id)
            .filter(|tab| Rc::ptr_eq(&tab.doc, doc))
            .map(|_| vec![id])
            .unwrap_or_default()
    } else {
        let mut ids: Vec<TabId> = tabs
            .iter()
            .filter_map(|(&id, tab)| Rc::ptr_eq(&tab.doc, doc).then_some(id))
            .collect();
        ids.sort_unstable();
        ids
    };
    let before = if history.is_some() {
        capture_view_snapshots(tabs, &targets)
    } else {
        Vec::new()
    };
    for id in &targets {
        if let Some(tab) = tabs.get_mut(id) {
            tab.viewer.focus_annotation(mark_id);
        }
    }
    if let Some(history) = history {
        record_view_change(history, tabs, before, UndoCategory::Navigation, false);
    }
}

/// Zoom dispatch: with a focused tab only that tab zooms; with no focused
/// tab every open tab zooms by the same command (same relative step).
#[cfg(test)]
fn apply_zoom_action_to_tabs(
    tabs: &mut HashMap<TabId, Tab>,
    focused: Option<TabId>,
    action: ZoomAction,
) {
    apply_viewer_action_to_tabs_scoped(tabs, focused, ViewerAction::Zoom(action), None, None, None);
}

fn apply_zoom_action_to_tabs_recorded(
    tabs: &mut HashMap<TabId, Tab>,
    focused: Option<TabId>,
    action: ZoomAction,
    visible_tabs: &[TabId],
    history: &HistoryHandle,
) {
    apply_viewer_action_to_tabs_scoped(
        tabs,
        focused,
        ViewerAction::Zoom(action),
        None,
        Some(visible_tabs),
        Some(history),
    );
}

fn apply_zoom_factor_to_tabs_scoped(
    tabs: &mut HashMap<TabId, Tab>,
    focused: Option<TabId>,
    visible_tabs: Option<&[TabId]>,
    factor: f32,
    history: Option<&HistoryHandle>,
) {
    let focused_tab = focused.filter(|id| tabs.contains_key(id));
    let targets: Vec<TabId> = if let Some(id) = focused_tab {
        vec![id]
    } else if let Some(visible) = visible_tabs {
        let mut ids: Vec<TabId> = visible
            .iter()
            .copied()
            .filter(|id| tabs.contains_key(id))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    } else {
        let mut ids: Vec<TabId> = tabs.keys().copied().collect();
        ids.sort_unstable();
        ids
    };
    let before = if history.is_some() {
        capture_view_snapshots(tabs, &targets)
    } else {
        Vec::new()
    };
    for id in &targets {
        if let Some(tab) = tabs.get_mut(id) {
            tab.viewer.zoom_by(factor);
        }
    }
    if let Some(history) = history {
        record_view_change(history, tabs, before, UndoCategory::Zoom, true);
    }
}

#[cfg(test)]
fn apply_zoom_factor_to_tabs(tabs: &mut HashMap<TabId, Tab>, focused: Option<TabId>, factor: f32) {
    apply_zoom_factor_to_tabs_scoped(tabs, focused, None, factor, None);
}

/// Keyboard zoom shortcuts (`Ctrl+0`, `Ctrl+=`/`+`, `Ctrl+-`), consumed once
/// per frame and dispatched with the focused/all-tab rule.
fn consume_zoom_shortcuts(ctx: &egui::Context) -> Option<ZoomAction> {
    if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Num0)))
    {
        return Some(ZoomAction::ActualSize);
    }
    if ctx.input_mut(|i| {
        i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Equals))
            || i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Plus))
    }) {
        return Some(ZoomAction::ZoomIn);
    }
    if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Minus)))
    {
        return Some(ZoomAction::ZoomOut);
    }
    None
}

#[derive(Default)]
struct ViewerShortcutResult {
    actions: Vec<ViewerAction>,
    undo: bool,
    redo: bool,
}

/// Shared viewer shortcuts (also used inside pop-out windows). Copy runs on the
/// active view directly; undo/redo are returned as flags for the app-wide
/// history dispatcher, and per-view actions are returned for scoped dispatch.
fn viewer_shortcuts(ctx: &egui::Context, viewer: &mut Viewer) -> ViewerShortcutResult {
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
    if (copy_event || copy_shortcut)
        && let Some(text) = viewer.selected_text().map(str::to_string)
    {
        ctx.copy_text(text);
        viewer.set_notice("Text copied to clipboard.");
    }
    let mut result = ViewerShortcutResult::default();
    if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Z))) {
        result.undo = true;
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
        result.redo = true;
    }
    let mut actions = Vec::new();
    // Tools: V select, N note, P marker, R ask AI about a region.
    for tool in [Tool::Select, Tool::Note, Tool::Marker, Tool::Ask] {
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, tool.key())) {
            actions.push(ViewerAction::Tool(tool));
        }
    }
    if viewer.layout == LayoutMode::Paged {
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowRight)) {
            actions.push(ViewerAction::NextPage);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowLeft)) {
            actions.push(ViewerAction::PreviousPage);
        }
    }
    if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::PageDown)) {
        actions.push(ViewerAction::ScrollStep(1));
    }
    if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::PageUp)) {
        actions.push(ViewerAction::ScrollStep(-1));
    }
    if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Home)) {
        actions.push(ViewerAction::GoToPage(1));
    }
    if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::End)) {
        actions.push(ViewerAction::GoToPage(usize::MAX));
    }
    result.actions = actions;
    result
}

fn collect_cover_requests(
    entries: &[LibraryEntry],
    previews: &HashMap<PathBuf, Vec<FolderPreview>>,
    all_books: &[LibraryBookItem],
    requested: &HashSet<String>,
    out: &mut Vec<(String, String)>,
) {
    let mut push_target = |key: &str, target: &Path| {
        if requested.contains(key) || out.iter().any(|(existing, _)| existing == key) {
            return;
        }
        out.push((key.to_string(), target.to_string_lossy().to_string()));
    };
    for entry in entries {
        if !entry.is_dir && !entry.missing {
            push_target(&entry.key, &entry.target);
        }
    }
    for preview_list in previews.values() {
        for preview in preview_list {
            push_target(&preview.key, &preview.path);
        }
    }
    for book in all_books {
        if !book.entry.is_dir && !book.entry.missing {
            push_target(&book.key, &book.entry.target);
        }
    }
}

fn replace_library_path_prefix(value: &str, old_prefix: &str, new_prefix: &str) -> Option<String> {
    if value.len() < old_prefix.len()
        || !value.is_char_boundary(old_prefix.len())
        || !value[..old_prefix.len()].eq_ignore_ascii_case(old_prefix)
    {
        return None;
    }
    let rest = &value[old_prefix.len()..];
    if rest.is_empty() {
        return Some(new_prefix.to_string());
    }
    if rest.starts_with('\\') || rest.starts_with('/') {
        return Some(format!("{new_prefix}{rest}"));
    }
    None
}

fn library_root_segment(path: PathBuf) -> LibrarySegment {
    LibrarySegment {
        name: "Library".to_string(),
        path,
        shortcut_root: false,
    }
}

fn library_scanned_entries(nav: &[LibrarySegment], recents_enabled: bool) -> Vec<LibraryEntry> {
    let dir = nav
        .last()
        .map(|segment| segment.path.as_path())
        .unwrap_or_else(|| Path::new(""));
    let mut entries = library::scan_dir(dir);
    if nav.len() == 1 && !recents_enabled {
        entries.retain(|entry| {
            !(entry.is_dir && !entry.shortcut && library::is_recents_dir(&entry.path))
        });
    }
    entries
}

fn clear_library_selection(browser: &mut LibraryBrowserState) {
    browser.selected.clear();
    browser.selection_anchor = None;
    browser.marquee = None;
}

fn refresh_library_browser(browser: &mut LibraryBrowserState, recents_enabled: bool) {
    let entries = library_scanned_entries(&browser.nav, recents_enabled);
    let folder_paths: HashSet<PathBuf> = entries
        .iter()
        .filter(|entry| entry.is_dir && !entry.missing)
        .map(|entry| entry.path.clone())
        .collect();
    for entry in &entries {
        if entry.is_dir && !entry.missing && !browser.folder_previews.contains_key(&entry.path) {
            let previews = library::preview_pdfs(&entry.target, 3)
                .into_iter()
                .map(|path| FolderPreview {
                    key: crate::storage::normalize_path(&path),
                    path,
                })
                .collect();
            browser.folder_previews.insert(entry.path.clone(), previews);
        }
    }
    browser
        .folder_previews
        .retain(|path, _| folder_paths.contains(path));
    browser.entries = entries;
    browser.records.clear();
    browser.records_loaded = false;
    if browser.view == LibraryView::AllBooks {
        browser.all_books = build_all_books_list(recents_enabled);
    }
    let valid: HashSet<PathBuf> = if browser.view == LibraryView::AllBooks {
        browser
            .all_books
            .iter()
            .map(|book| book.entry.path.clone())
            .collect()
    } else {
        browser
            .entries
            .iter()
            .map(|entry| entry.path.clone())
            .collect()
    };
    browser.selected.retain(|path| valid.contains(path));
    if browser
        .selection_anchor
        .as_ref()
        .is_some_and(|anchor| !valid.contains(anchor))
    {
        browser.selection_anchor = None;
    }
}

/// Painted geometry of one folder card, used for drag-drop hit testing,
/// insertion-line placement and rebuilding the custom folder order.
#[derive(Clone, Debug)]
struct FolderGeom {
    path: PathBuf,
    cell: Rect,
    visual: Rect,
    managed: bool,
}

fn entry_file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// Insertion index (in `cards`) for a pointer over the folder grid. Cards are
/// in visible row-major order; rows share their top edge.
fn folder_insertion_index(cards: &[&FolderGeom], pointer: Pos2) -> usize {
    let mut base = 0usize;
    let mut index = 0usize;
    while index < cards.len() {
        let row_top = cards[index].cell.min.y;
        let mut end = index;
        let mut row_bottom = cards[index].cell.max.y;
        while end < cards.len() && (cards[end].cell.min.y - row_top).abs() < 0.5 {
            row_bottom = row_bottom.max(cards[end].cell.max.y);
            end += 1;
        }
        if pointer.y <= row_bottom {
            let before = cards[index..end]
                .iter()
                .filter(|card| pointer.x > card.cell.center().x)
                .count();
            return base + before;
        }
        base += end - index;
        index = end;
    }
    cards.len()
}

/// Pointer eligible for drag-hover breadcrumb navigation. Once a crumb fires,
/// the latch stays held while the pointer remains in the crumb row so a
/// reflowed truncated trail cannot navigate again without the user leaving it.
fn drag_crumb_pointer(
    pointer: Option<Pos2>,
    primary_down: bool,
    latched: bool,
    crumb_row: Rect,
) -> (Option<Pos2>, bool) {
    let Some(pointer) = pointer else {
        return (None, false);
    };
    if !primary_down {
        return (None, false);
    }
    let latched = latched && crumb_row.contains(pointer);
    if latched {
        (None, true)
    } else {
        (Some(pointer), false)
    }
}

/// Shared column-slot metrics for the Library grid and its canvas header.
/// Returns `(columns, slot_width, visual_item_width)`.
fn library_grid_metrics(content_w: f32, entry_count: usize) -> (usize, f32, f32) {
    let gap_x = 28.0_f32;
    let min_card_w = 168.0_f32;
    let capacity = (((content_w + gap_x) / (min_card_w + gap_x)).floor() as usize).clamp(1, 5);
    let cols = capacity.min(entry_count).max(1);
    let card_w = ((content_w - gap_x * (cols - 1) as f32) / cols as f32).min(214.0);
    let visual_w = (card_w * 0.78).max(96.0).min(card_w);
    (cols, card_w, visual_w)
}

/// Lay out the folder trail (nav[1..]); indices in the result are navigation
/// indices (1..=widths.len()). A full trail fits as-is; overlong trails keep
/// trailing folders with a leading ellipsis, or just the current folder.
fn breadcrumb_slots(
    widths: &[f32],
    ellipsis_w: f32,
    sep: f32,
    max_w: f32,
) -> Vec<(Option<usize>, f32)> {
    let count = widths.len();
    if count == 0 {
        return Vec::new();
    }
    let full_w: f32 = widths.iter().sum::<f32>() + sep * count.saturating_sub(1) as f32;
    if full_w <= max_w {
        return widths
            .iter()
            .enumerate()
            .map(|(offset, width)| (Some(offset + 1), *width))
            .collect();
    }
    for start in 1..count {
        let tail: f32 = widths[start..].iter().sum::<f32>() + sep * (count - 1 - start) as f32;
        if ellipsis_w + sep + tail <= max_w {
            let mut slots = Vec::with_capacity(1 + count - start);
            slots.push((None, ellipsis_w));
            for (offset, width) in widths.iter().enumerate().skip(start) {
                slots.push((Some(offset + 1), *width));
            }
            return slots;
        }
    }
    vec![(Some(count), widths[count - 1])]
}

/// Minimal single-line breadcrumb row under the Library header: starts at the
/// first folder inside the Library (no "Library" segment); ancestor folders are
/// clickable/drag-hover targets and the current folder is ink `ui_medium`.
/// Overlong paths keep trailing folders with a leading "…".
/// Returns the target ancestor (with whether drag-hover triggered it) and the
/// x coordinate just past the painted trail.
#[allow(clippy::too_many_arguments)]
fn library_breadcrumbs_ui(
    ui: &mut Ui,
    pal: &Palette,
    nav: &[LibrarySegment],
    left: f32,
    max_w: f32,
    top: f32,
    locked: bool,
    drag_pointer: Option<Pos2>,
) -> (Option<BreadcrumbHit>, f32) {
    let count = nav.len();
    if count <= 1 || max_w <= 0.0 {
        return (None, left);
    }
    let link_font = fonts::ui(12.0);
    let current_font = fonts::ui_medium(12.0);
    let sep = 16.0_f32;
    // Folder trail starts at nav[1] (skip the Library root segment).
    let trail = &nav[1..];
    let widths: Vec<f32> = trail
        .iter()
        .enumerate()
        .map(|(offset, segment)| {
            let index = offset + 1;
            let font = if index + 1 == count {
                current_font.clone()
            } else {
                link_font.clone()
            };
            text_width(ui, &segment.name, font)
        })
        .collect();
    let ellipsis_w = text_width(ui, "…", link_font.clone());
    // Slots are (nav index or None for "…", width).
    let slots = breadcrumb_slots(&widths, ellipsis_w, sep, max_w);

    let cy = top + 8.0;
    let clip = ui.clip_rect();
    let painter = ui.painter().with_clip_rect(clip);
    let mut x = left;
    let mut clicked = None;
    for (slot_index, &(index, width)) in slots.iter().enumerate() {
        if slot_index > 0 {
            paint_icon(
                &painter,
                Rect::from_center_size(pos2(x + sep * 0.5, cy), Vec2::splat(10.0)),
                Icon::ChevronRight,
                pal.muted,
                1.5,
            );
            x += sep;
        }
        let Some(index) = index else {
            painter.text(
                pos2(x, cy),
                Align2::LEFT_CENTER,
                "…",
                link_font.clone(),
                pal.muted,
            );
            x += width;
            continue;
        };
        let is_last = index + 1 == count;
        let label = nav[index].name.as_str();
        if is_last {
            let remaining = (left + max_w - x).max(0.0);
            if width <= remaining {
                painter.text(
                    pos2(x, cy),
                    Align2::LEFT_CENTER,
                    label,
                    current_font.clone(),
                    pal.ink,
                );
            } else {
                paint_truncated(
                    &painter,
                    pos2(x, cy - 8.0),
                    remaining,
                    label,
                    current_font.clone(),
                    pal.ink,
                );
            }
            x += width.min(remaining);
        } else {
            let hit = Rect::from_min_size(pos2(x - 2.0, top - 2.0), vec2(width + 4.0, 20.0));
            let response = ui.interact(
                hit,
                ui.scope_id().with(("jpdf-crumb", index)),
                Sense::click(),
            );
            let hovered = response.hovered();
            let drag_hover = drag_pointer.is_some_and(|pointer| hit.contains(pointer)) && !locked;
            let highlighted = (hovered || drag_hover) && !locked;
            let color = if highlighted {
                pal.accent_text
            } else {
                pal.muted
            };
            if drag_hover {
                painter.rect_filled(hit, CornerRadius::same(4), pal.accent_soft);
            }
            painter.text(
                pos2(x, cy),
                Align2::LEFT_CENTER,
                label,
                link_font.clone(),
                color,
            );
            if hovered && !locked {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if (response.clicked() || drag_hover) && !locked {
                clicked = Some(BreadcrumbHit { index, drag_hover });
            }
            x += width;
        }
    }
    (clicked, x)
}

fn build_all_books_list(recents_enabled: bool) -> Vec<LibraryBookItem> {
    let root = library::library_root();
    let root_segment = library_root_segment(root.clone());
    let nested = library::walk_books(&root, recents_enabled);
    let mut dedup: HashMap<String, LibraryBookItem> = HashMap::new();
    for nested_book in nested {
        let key = nested_book.entry.key.clone();
        let mut nav = Vec::with_capacity(1 + nested_book.folders.len());
        nav.push(root_segment.clone());
        for (name, path, shortcut) in nested_book.folders {
            nav.push(LibrarySegment {
                name,
                path,
                shortcut_root: shortcut,
            });
        }
        let is_recents = nav
            .last()
            .is_some_and(|segment| library::is_recents_dir(&segment.path));
        let item = LibraryBookItem {
            entry: nested_book.entry,
            nav,
            key: key.clone(),
        };
        match dedup.get(&key) {
            Some(existing) => {
                let existing_recents = existing
                    .nav
                    .last()
                    .is_some_and(|segment| library::is_recents_dir(&segment.path));
                if existing_recents && !is_recents {
                    dedup.insert(key, item);
                }
            }
            None => {
                dedup.insert(key, item);
            }
        }
    }
    let mut books: Vec<LibraryBookItem> = dedup.into_values().collect();
    books.sort_by(|a, b| {
        a.entry
            .name
            .to_lowercase()
            .cmp(&b.entry.name.to_lowercase())
            .then_with(|| a.entry.name.cmp(&b.entry.name))
            .then_with(|| a.key.cmp(&b.key))
    });
    books
}

fn library_entry_can_drag(entry: &LibraryEntry, in_recents: bool) -> bool {
    !(in_recents || entry.missing || entry.is_dir && library::is_recents_dir(&entry.path))
}

fn library_entry_segment(entry: &LibraryEntry, parent_shortcut_root: bool) -> LibrarySegment {
    LibrarySegment {
        name: entry.name.clone(),
        path: if entry.shortcut {
            entry.target.clone()
        } else {
            entry.path.clone()
        },
        shortcut_root: parent_shortcut_root || entry.shortcut,
    }
}

fn selected_library_items(
    view: LibraryView,
    entries: &[LibraryEntry],
    all_books: &[LibraryBookItem],
    selected: &HashSet<PathBuf>,
) -> Vec<LibrarySelectionItem> {
    if view == LibraryView::AllBooks {
        all_books
            .iter()
            .filter(|book| selected.contains(&book.entry.path))
            .map(|book| LibrarySelectionItem {
                path: book.entry.path.clone(),
                name: book.entry.name.clone(),
                target: book.entry.target.clone(),
                is_dir: false,
                shortcut: book.entry.shortcut,
                missing: book.entry.missing,
                managed: false,
                book_key: book.key.clone(),
                nav: Some(book.nav.clone()),
            })
            .collect()
    } else {
        entries
            .iter()
            .filter(|entry| selected.contains(&entry.path))
            .map(|entry| {
                let managed = entry.is_dir && library::is_recents_dir(&entry.path);
                LibrarySelectionItem {
                    path: entry.path.clone(),
                    name: entry.name.clone(),
                    target: entry.target.clone(),
                    is_dir: entry.is_dir,
                    shortcut: entry.shortcut,
                    missing: entry.missing,
                    managed,
                    book_key: if entry.is_dir {
                        String::new()
                    } else {
                        entry.key.clone()
                    },
                    nav: None,
                }
            })
            .collect()
    }
}

fn library_apply_click_selection(
    selected: &mut HashSet<PathBuf>,
    anchor: &mut Option<PathBuf>,
    order: &[PathBuf],
    clicked: &Path,
    ctrl: bool,
    shift: bool,
) {
    if shift {
        let anchor_path = anchor
            .clone()
            .filter(|path| order.iter().any(|candidate| candidate == path))
            .unwrap_or_else(|| clicked.to_path_buf());
        let start = order
            .iter()
            .position(|path| path == &anchor_path)
            .unwrap_or(0);
        let end = order
            .iter()
            .position(|path| path == clicked)
            .unwrap_or(start);
        let (lo, hi) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        if !ctrl {
            selected.clear();
        }
        for path in &order[lo..=hi] {
            selected.insert(path.clone());
        }
        if anchor
            .as_ref()
            .is_none_or(|path| !order.iter().any(|candidate| candidate == path))
        {
            *anchor = Some(anchor_path);
        }
    } else if ctrl {
        if !selected.remove(clicked) {
            selected.insert(clicked.to_path_buf());
        }
        *anchor = Some(clicked.to_path_buf());
    } else {
        selected.clear();
        selected.insert(clicked.to_path_buf());
        *anchor = Some(clicked.to_path_buf());
    }
}

fn library_marquee_selection(
    base: &HashSet<PathBuf>,
    rect: Rect,
    cards: &[LibraryCardGeom],
) -> HashSet<PathBuf> {
    let mut selected = base.clone();
    for card in cards {
        if card.cell.intersects(rect) {
            selected.insert(card.path.clone());
        }
    }
    selected
}

fn library_context_menu_available(selected: &HashSet<PathBuf>) -> bool {
    if selected.is_empty() {
        return false;
    }
    if selected.len() == 1 {
        return true;
    }
    // A multi-selection that includes the managed Recents folder has no
    // eligible shared action (no delete, no reset progress, no single-item rows).
    !selected.iter().any(|path| library::is_recents_dir(path))
}

fn library_delete_dialog_for_items(items: &[LibrarySelectionItem]) -> Option<LibraryDialog> {
    if items.is_empty() || items.iter().any(|item| item.managed) {
        return None;
    }
    if items.len() == 1 {
        let item = &items[0];
        return Some(if item.is_dir {
            LibraryDialog::ConfirmDeleteFolder {
                path: item.path.clone(),
                name: item.name.clone(),
                shortcut: item.shortcut,
            }
        } else {
            LibraryDialog::ConfirmDeleteBook {
                path: item.path.clone(),
                name: item.name.clone(),
                shortcut: item.shortcut,
            }
        });
    }
    Some(LibraryDialog::ConfirmDeleteSelection {
        items: items
            .iter()
            .map(|item| LibraryDeleteItem {
                path: item.path.clone(),
                name: item.name.clone(),
                shortcut: item.shortcut,
            })
            .collect(),
    })
}

const SHORTCUT_FOLDER_EDIT_HINT: &str =
    "Enable changes inside folder shortcuts in Settings → Library.";

/// Shared right-click menu for the current selection (single or multi).
#[allow(clippy::too_many_arguments)]
fn library_context_menu(
    ui: &mut Ui,
    pal: &Palette,
    view: LibraryView,
    items: &[LibrarySelectionItem],
    actions: &mut LibraryUiActions,
    pending_edit: &mut Option<InlineFolderEdit>,
    in_shortcut_target: bool,
    can_edit_folder: bool,
) {
    if items.is_empty() {
        return;
    }
    ui.set_width(208.0);
    ui.spacing_mut().item_spacing.y = 0.0;
    let single = items.len() == 1;

    // Open is always the first entry for a single folder or file.
    if single && !items[0].missing {
        let item = &items[0];
        let icon = if item.is_dir {
            Icon::FolderOpen
        } else {
            Icon::BookOpen
        };
        if menu_item(ui, pal, Some(icon), "Open", None, None).clicked() {
            if item.is_dir {
                actions.enter_folder = Some(LibrarySegment {
                    name: item.name.clone(),
                    path: if item.shortcut {
                        item.target.clone()
                    } else {
                        item.path.clone()
                    },
                    shortcut_root: in_shortcut_target || item.shortcut,
                });
            } else {
                actions.open_book = Some(item.target.clone());
            }
            ui.close();
        }
    }
    if view == LibraryView::AllBooks
        && single
        && let Some(nav) = items[0].nav.clone()
        && menu_item(
            ui,
            pal,
            Some(Icon::Folder),
            "Show in folder view",
            None,
            None,
        )
        .clicked()
    {
        actions.navigate = Some(nav);
        ui.close();
    }
    if single
        && menu_item(
            ui,
            pal,
            Some(Icon::FolderOpen),
            "Show in File Explorer",
            None,
            None,
        )
        .clicked()
    {
        actions.show_in_explorer = Some(items[0].path.clone());
        ui.close();
    }
    if single && items[0].is_dir && !items[0].managed {
        if can_edit_folder {
            if menu_item(ui, pal, Some(Icon::PenLine), "Rename folder", None, None).clicked() {
                *pending_edit = Some(InlineFolderEdit {
                    path: items[0].path.clone(),
                    name: items[0].name.clone(),
                    shortcut: items[0].shortcut,
                    focus: true,
                });
                ui.close();
            }
        } else {
            menu_item_disabled(
                ui,
                pal,
                Some(Icon::PenLine),
                "Rename folder",
                SHORTCUT_FOLDER_EDIT_HINT,
            );
        }
    }

    let all_files = !items.is_empty() && items.iter().all(|item| !item.is_dir);
    let mut has_above_delete = false;
    if all_files {
        if menu_item(ui, pal, Some(Icon::Undo), "Reset book progress", None, None).clicked() {
            actions.dialog = Some(if single {
                LibraryDialog::ConfirmResetProgress {
                    path: items[0].book_key.clone(),
                    name: items[0].name.clone(),
                }
            } else {
                LibraryDialog::ConfirmResetProgressSelection {
                    books: items
                        .iter()
                        .map(|item| (item.book_key.clone(), item.name.clone()))
                        .collect(),
                }
            });
            ui.close();
        }
        has_above_delete = true;
    }

    if let Some(dialog) = library_delete_dialog_for_items(items) {
        if has_above_delete || (single && items[0].is_dir && !items[0].managed) {
            menu_divider(ui, pal);
        }
        let label = if single && items[0].is_dir {
            if items[0].shortcut {
                "Remove shortcut"
            } else {
                "Delete folder"
            }
        } else {
            "Delete"
        };
        if can_edit_folder {
            if menu_item(ui, pal, Some(Icon::Trash), label, None, None).clicked() {
                actions.dialog = Some(dialog);
                ui.close();
            }
        } else {
            menu_item_disabled(ui, pal, Some(Icon::Trash), label, SHORTCUT_FOLDER_EDIT_HINT);
        }
    }
}

/// Shared Library browser used by the main Library page and by the tab "+"
/// open-panel popup: header with clickable Library title and Folders / All
/// books toggle, folder illustration/cover grid, drag/drop and context menus.
fn paint_library_card_tile(painter: &egui::Painter, pal: &Palette, tile: Rect, selected: bool) {
    if selected {
        painter.rect_filled(tile, CornerRadius::same(4), pal.accent_soft);
        painter.rect_stroke(
            tile.shrink(0.5),
            CornerRadius::same(4),
            Stroke::new(1.0, pal.accent_soft_border),
            StrokeKind::Inside,
        );
    } else {
        painter.rect_filled(tile, CornerRadius::same(4), pal.hover);
        painter.rect_stroke(
            tile.shrink(0.5),
            CornerRadius::same(4),
            Stroke::new(1.0, pal.hairline),
            StrokeKind::Inside,
        );
    }
}

fn centered_clamped_height(
    painter: &egui::Painter,
    max_width: f32,
    max_rows: usize,
    text: &str,
    font: eframe::egui::FontId,
) -> f32 {
    let mut job = LayoutJob::simple(text.to_owned(), font, Color32::WHITE, max_width);
    job.halign = Align::Center;
    job.wrap.max_rows = max_rows;
    job.wrap.overflow_character = Some('.');
    painter.layout_job(job).size().y
}

/// Uniform selection tile around a card's visual, title and meta line, so the
/// item sits centered in the highlight instead of hugging the cell's empty
/// bottom text band.
fn library_card_selection_rect(
    painter: &egui::Painter,
    cell: Rect,
    visual: Rect,
    card_w: f32,
    title: &str,
    editing: bool,
    has_progress: bool,
) -> Rect {
    let title_h = if editing {
        26.0
    } else {
        centered_clamped_height(painter, card_w, 2, title, fonts::ui_medium(14.0))
    };
    let meta_h = painter
        .layout_no_wrap("PDF".to_string(), fonts::ui(11.5), Color32::WHITE)
        .size()
        .y;
    let meta_y = visual.max.y + 10.0 + title_h + 1.0;
    let mut content_bottom = meta_y + meta_h;
    let bottom_pad = if has_progress {
        content_bottom = content_bottom.max(meta_y + 22.0);
        8.0
    } else {
        // The single-line meta box reserves descender space below its glyphs;
        // a smaller bottom pad keeps the visible card content centered.
        4.0
    };
    Rect::from_min_max(
        pos2(cell.min.x, visual.min.y - 8.0),
        pos2(
            cell.max.x,
            (content_bottom + bottom_pad).min(cell.max.y - 4.0),
        ),
    )
}

#[allow(clippy::too_many_arguments)]
fn library_browser_ui(
    ui: &mut Ui,
    pal: &Palette,
    browser: &mut LibraryBrowserState,
    storage: &Storage,
    cover_textures: &HashMap<String, (TextureHandle, f32)>,
    logo: &TextureHandle,
    allow_shortcuts: bool,
    allow_shortcut_folder_changes: bool,
) -> LibraryUiActions {
    let mut actions = LibraryUiActions::default();
    let ctx = ui.ctx().clone();
    let refresh_flashing = match browser.refresh_flash_until {
        Some(until) => {
            let now = Instant::now();
            if now < until {
                ctx.request_repaint_after(until - now);
                true
            } else {
                browser.refresh_flash_until = None;
                false
            }
        }
        None => false,
    };
    let browser_area = ui.max_rect();
    let base_layer = ui.layer_id();
    let bg_response = ui.interact(
        browser_area,
        ui.scope_id().with("jpdf-library-bg"),
        Sense::click(),
    );
    let max_scroll_h = ui.available_height().max(120.0);
    let mut selected = std::mem::take(&mut browser.selected);
    let mut selection_anchor = browser.selection_anchor.take();
    let mut marquee = browser.marquee.take();
    let mut drag_previous = browser.drag.clone();
    let mut inline_edit = browser.inline_edit.take();
    let had_inline_edit = inline_edit.is_some();
    if !browser.records_loaded {
        browser.records.clear();
        for entry in browser
            .entries
            .iter()
            .filter(|entry| !entry.is_dir && !entry.missing)
        {
            if let Some(record) = storage.book_by_path(&entry.key) {
                browser.records.insert(entry.key.clone(), record);
            }
        }
        for book in &browser.all_books {
            if !browser.records.contains_key(&book.key)
                && let Some(record) = storage.book_by_path(&book.key)
            {
                browser.records.insert(book.key.clone(), record);
            }
        }
        browser.records_loaded = true;
    }
    let entries = browser.entries.as_slice();
    let nav = browser.nav.as_slice();
    let view = browser.view;
    let in_shortcut_target = nav.iter().any(|segment| segment.shortcut_root);
    let can_edit_folder = !in_shortcut_target || allow_shortcut_folder_changes;
    let all_books = browser.all_books.as_slice();
    let folder_previews = &browser.folder_previews;
    let records = &browser.records;
    let (modifier_ctrl, modifier_shift) = ctx.input(|input| {
        let mut ctrl = input.modifiers.ctrl || input.modifiers.command;
        let mut shift = input.modifiers.shift;
        // Use the modifier state carried by the primary button event itself:
        // release and key-up can arrive in the same frame (egui would then only
        // expose the already-cleared `input.modifiers` when `clicked()` fires).
        for event in &input.events {
            if let egui::Event::PointerButton {
                button: egui::PointerButton::Primary,
                modifiers,
                ..
            } = event
            {
                ctrl = modifiers.ctrl || modifiers.command;
                shift = modifiers.shift;
            }
        }
        (ctrl, shift)
    });
    let visible_order: Vec<PathBuf> = if view == LibraryView::AllBooks {
        all_books
            .iter()
            .map(|book| book.entry.path.clone())
            .collect()
    } else {
        entries.iter().map(|entry| entry.path.clone()).collect()
    };
    let in_recents = nav
        .last()
        .is_some_and(|segment| library::is_recents_dir(&segment.path));
    if let Some(drag) = drag_previous.as_mut()
        && let Some(pointer) = ctx.pointer_latest_pos()
    {
        drag.pointer = pointer;
    }
    let drag_pointer = drag_previous
        .as_ref()
        .map(|drag| drag.pointer)
        .filter(|_| ctx.input(|input| input.pointer.primary_down()));
    let drag_paths: HashSet<PathBuf> = drag_previous
        .as_ref()
        .map(|drag| drag.items.iter().map(|item| item.path.clone()).collect())
        .unwrap_or_default();
    let mut drag_nav_latched = browser.drag_nav_latched
        && drag_pointer.is_some()
        && view == LibraryView::Folders
        && nav.len() > 1;
    let mut drag_start: Option<LibraryDrag> = None;
    let mut pending_edit: Option<InlineFolderEdit> = None;
    let mut inline_commit = false;
    let mut inline_cancel = false;
    let mut card_geoms: Vec<LibraryCardGeom> = Vec::new();
    let mut body_rect: Option<Rect> = None;
    let mut folder_geoms: Vec<FolderGeom> = Vec::new();
    let mut folder_grid_rect: Option<Rect> = None;

    ScrollArea::vertical()
        .max_height(max_scroll_h)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let avail_w = ui.available_width();
            let margin = ((avail_w - 980.0) * 0.5).clamp(28.0, 160.0);
            let content_w = (avail_w - 2.0 * margin).max(200.0);

            // ---- Header: clickable Library title, then the canvas row with
            // breadcrumbs/count on the left and the view toggle on the right ----
            let show_crumbs = view == LibraryView::Folders && nav.len() > 1;
            let header_h = 102.0;
            let (header, _) = ui.allocate_exact_size(vec2(avail_w, header_h), Sense::hover());
            let left = header.min.x + margin;
            let right = header.max.x - margin;
            let row_cy = header.min.y + 76.0;
            let count_items = if view == LibraryView::AllBooks {
                all_books.len()
            } else {
                entries.len()
            };
            let (_, slot_w, visual_w) = library_grid_metrics(content_w, count_items);
            let canvas_inset = (slot_w - visual_w) * 0.5;
            let canvas_left = left + canvas_inset;
            let canvas_right = right - canvas_inset;
            let can_go_root = nav.len() > 1 || view != LibraryView::Folders;
            let title_w = text_width(ui, "Library", fonts::ui_medium(24.0));
            let title_rect = Rect::from_min_size(
                pos2(left - 4.0, header.min.y + 12.0),
                vec2(title_w + 8.0, 40.0),
            );
            let title_resp = ui.interact(
                title_rect,
                ui.scope_id().with("jpdf-library-title"),
                Sense::click(),
            );
            if title_resp.clicked() && can_go_root && !had_inline_edit {
                actions.go_root = true;
            }
            if title_resp.hovered() && can_go_root {
                ctx.set_cursor_icon(CursorIcon::PointingHand);
            }
            let title_color = if title_resp.hovered() && can_go_root {
                pal.accent_text
            } else {
                pal.ink
            };
            {
                let painter = ui.painter().with_clip_rect(ui.clip_rect());
                let galley = painter.layout_no_wrap(
                    "Library".to_string(),
                    fonts::ui_medium(24.0),
                    title_color,
                );
                painter.galley(pos2(left, header.min.y + 18.0), galley, title_color);
            }
            let count = if view == LibraryView::AllBooks {
                match all_books.len() {
                    0 => "0 books".to_string(),
                    1 => "1 book".to_string(),
                    n => format!("{n} books"),
                }
            } else {
                match entries.len() {
                    0 => "0 items".to_string(),
                    1 => "1 item".to_string(),
                    n => format!("{n} items"),
                }
            };
            let count_w = text_width(ui, &count, fonts::ui(12.0));
            let view_options = [
                (LibraryView::Folders, "Folders"),
                (LibraryView::AllBooks, "All books"),
            ];
            let seg_w = segmented_width(ui, &view_options);
            let seg_rect =
                Rect::from_min_size(pos2(canvas_right - seg_w, row_cy - 13.0), vec2(seg_w, 26.0));
            {
                let mut child = ui.new_child(
                    UiBuilder::new()
                        .max_rect(seg_rect)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                if let Some(picked) = segmented(&mut child, pal, &view_options, view)
                    && !had_inline_edit
                {
                    actions.switch_view = Some(picked);
                }
            }
            let count_gap = 12.0_f32;
            let toggle_gap = 14.0_f32;
            let crumbs_max_w =
                (seg_rect.min.x - toggle_gap - canvas_left - count_w - count_gap).max(40.0);
            let mut count_x = canvas_left;
            if show_crumbs {
                let crumb_top = row_cy - 8.0;
                let crumb_row = Rect::from_min_size(
                    pos2(canvas_left, crumb_top - 6.0),
                    vec2((canvas_right - canvas_left).max(0.0), 32.0),
                );
                let (crumb_pointer, latched) =
                    drag_crumb_pointer(drag_pointer, true, drag_nav_latched, crumb_row);
                drag_nav_latched = latched;
                let (hit, crumb_end) = library_breadcrumbs_ui(
                    ui,
                    pal,
                    nav,
                    canvas_left,
                    crumbs_max_w,
                    crumb_top,
                    had_inline_edit,
                    crumb_pointer,
                );
                if let Some(hit) = hit {
                    actions.navigate = Some(nav[..=hit.index].to_vec());
                    if hit.drag_hover {
                        drag_nav_latched = true;
                    }
                }
                count_x = crumb_end + count_gap;
            }
            {
                let painter = ui.painter().with_clip_rect(ui.clip_rect());
                painter.text(
                    pos2(count_x, row_cy),
                    Align2::LEFT_CENTER,
                    count,
                    fonts::ui(12.0),
                    pal.muted,
                );
            }
            ui.add_space(8.0);
            let viewport_clip = ui.clip_rect().intersect(browser_area);
            let body = Rect::from_min_max(
                pos2(
                    viewport_clip.min.x,
                    (header.max.y + 4.0).max(viewport_clip.min.y),
                ),
                viewport_clip.max,
            );
            if body.is_positive() {
                body_rect = Some(body);
            }

            if refresh_flashing {
                let grid_h = if count_items == 0 {
                    320.0 + 24.0
                } else if view == LibraryView::AllBooks {
                    let (cols, _, visual_w) = library_grid_metrics(content_w, all_books.len());
                    let cell_h = (visual_w * 4.0 / 3.0).round() + 82.0;
                    let rows = all_books.len().div_ceil(cols);
                    rows as f32 * cell_h + rows.saturating_sub(1) as f32 * 28.0 + 36.0 + 32.0
                } else {
                    let (cols, _, visual_w) = library_grid_metrics(content_w, entries.len());
                    let folder_h = (visual_w * 0.82).round();
                    let file_h = (visual_w * 4.0 / 3.0).round();
                    let rows = entries.len().div_ceil(cols);
                    let mut total = 0.0_f32;
                    for row in 0..rows {
                        let start = row * cols;
                        let end = ((row + 1) * cols).min(entries.len());
                        let visual_h = entries[start..end]
                            .iter()
                            .map(|entry| if entry.is_dir { folder_h } else { file_h })
                            .fold(0.0_f32, f32::max);
                        total += visual_h + 82.0;
                    }
                    total + rows.saturating_sub(1) as f32 * 28.0 + 36.0 + 32.0
                };
                let _ = ui.allocate_exact_size(vec2(avail_w, grid_h), Sense::hover());
            } else if view == LibraryView::Folders {
                if entries.is_empty() {
                    let (rect, _) = ui.allocate_exact_size(vec2(avail_w, 320.0), Sense::hover());
                    let cx = rect.center().x;
                    let top = rect.min.y + 64.0;
                    {
                        let painter = ui.painter().with_clip_rect(ui.clip_rect());
                        if in_recents {
                            paint_icon(
                                &painter,
                                Rect::from_center_size(pos2(cx, top + 20.0), Vec2::splat(40.0)),
                                Icon::Clock,
                                pal.muted,
                                1.7,
                            );
                            painter.text(
                                pos2(cx, top + 54.0),
                                Align2::CENTER_TOP,
                                "No recent files yet",
                                fonts::ui_medium(21.0),
                                pal.ink,
                            );
                            painter.text(
                                pos2(cx, top + 90.0),
                                Align2::CENTER_TOP,
                                "PDFs opened from outside the Library appear here as shortcuts.",
                                fonts::ui(13.0),
                                pal.muted,
                            );
                        } else if nav.len() == 1 {
                            painter.image(
                                logo.id(),
                                Rect::from_center_size(pos2(cx, top + 20.0), Vec2::splat(44.0)),
                                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                Color32::WHITE,
                            );
                            painter.text(
                                pos2(cx, top + 54.0),
                                Align2::CENTER_TOP,
                                "Your library is empty",
                                fonts::ui_medium(21.0),
                                pal.ink,
                            );
                            painter.text(
                                pos2(cx, top + 90.0),
                                Align2::CENTER_TOP,
                                "Right-click to import a PDF or create a folder.",
                                fonts::ui(13.0),
                                pal.muted,
                            );
                        } else {
                            paint_icon(
                                &painter,
                                Rect::from_center_size(pos2(cx, top + 20.0), Vec2::splat(40.0)),
                                Icon::Folder,
                                pal.muted,
                                1.7,
                            );
                            painter.text(
                                pos2(cx, top + 54.0),
                                Align2::CENTER_TOP,
                                "This folder is empty",
                                fonts::ui_medium(21.0),
                                pal.ink,
                            );
                            painter.text(
                                pos2(cx, top + 90.0),
                                Align2::CENTER_TOP,
                                "Right-click to import a PDF or create a folder.",
                                fonts::ui(13.0),
                                pal.muted,
                            );
                        }
                    }
                    ui.add_space(24.0);
                    return;
                }

                let gap_x = 28.0_f32;
                let gap_y = 28.0_f32;
                let (cols, card_w, visual_w) = library_grid_metrics(content_w, entries.len());
                let grid_left = left;
                // Folders and paper covers share the same visual width (the old
                // folder size); titles/meta sit directly beneath, centered on a
                // shared shelf baseline for each row.
                let folder_h = (visual_w * 0.82).round();
                let file_h = (visual_w * 4.0 / 3.0).round();
                let text_h = 82.0_f32;
                let rows = entries.len().div_ceil(cols);
                let mut row_heights = Vec::with_capacity(rows);
                for row in 0..rows {
                    let start = row * cols;
                    let end = ((row + 1) * cols).min(entries.len());
                    let visual_h = entries[start..end]
                        .iter()
                        .map(|entry| if entry.is_dir { folder_h } else { file_h })
                        .fold(0.0_f32, f32::max);
                    row_heights.push(visual_h + text_h);
                }
                let mut row_y = Vec::with_capacity(rows);
                let mut row_top = 0.0_f32;
                for height in &row_heights {
                    row_y.push(row_top);
                    row_top += height + gap_y;
                }
                let grid_h =
                    row_heights.iter().sum::<f32>() + rows.saturating_sub(1) as f32 * gap_y + 36.0;
                let (grid, _) = ui.allocate_exact_size(vec2(avail_w, grid_h), Sense::hover());
                let clip = ui.clip_rect();
                let painter = ui.painter().with_clip_rect(clip);
                folder_grid_rect = Some(grid);

                for (index, entry) in entries.iter().enumerate() {
                    let col = index % cols;
                    let row = index / cols;
                    let row_height = row_heights[row];
                    let is_folder = entry.is_dir;
                    let shortcut = entry.shortcut;
                    let missing = entry.missing;
                    let managed = library::is_recents_dir(&entry.path);
                    let visual_h = if is_folder { folder_h } else { file_h };
                    let cell = Rect::from_min_size(
                        pos2(
                            grid_left + col as f32 * (card_w + gap_x),
                            grid.min.y + row_y[row],
                        ),
                        vec2(card_w, row_height),
                    );
                    let shelf_bottom = cell.min.y + row_height - text_h;
                    let visual = Rect::from_min_size(
                        pos2(cell.center().x - visual_w * 0.5, shelf_bottom - visual_h),
                        vec2(visual_w, visual_h),
                    );
                    let folder_target = if is_folder {
                        if shortcut {
                            entry.target.clone()
                        } else {
                            entry.path.clone()
                        }
                    } else {
                        PathBuf::new()
                    };
                    if is_folder {
                        folder_geoms.push(FolderGeom {
                            path: entry.path.clone(),
                            cell,
                            visual,
                            managed,
                        });
                    }
                    if !cell.intersects(clip) {
                        continue;
                    }
                    let can_drag = library_entry_can_drag(entry, in_recents) && can_edit_folder;
                    let key = entry.key.as_str();
                    let record = if is_folder { None } else { records.get(key) };
                    let sense = if can_drag {
                        Sense::click_and_drag()
                    } else {
                        Sense::click()
                    };
                    let response =
                        ui.interact(cell, ui.scope_id().with(("jpdf-entry", index)), sense);
                    let editing_this = inline_edit
                        .as_ref()
                        .is_some_and(|edit| edit.path == entry.path);
                    card_geoms.push(LibraryCardGeom {
                        path: entry.path.clone(),
                        cell,
                        is_dir: is_folder,
                        folder_target: folder_target.clone(),
                        managed,
                        missing,
                    });
                    if can_drag && !had_inline_edit && response.drag_started() {
                        if !selected.contains(&entry.path) {
                            selected.clear();
                            selected.insert(entry.path.clone());
                            selection_anchor = Some(entry.path.clone());
                        }
                        let items: Vec<LibraryDragItem> = entries
                            .iter()
                            .filter(|candidate| {
                                selected.contains(&candidate.path)
                                    && library_entry_can_drag(candidate, in_recents)
                            })
                            .map(|candidate| LibraryDragItem {
                                path: candidate.path.clone(),
                                name: candidate.name.clone(),
                                is_dir: candidate.is_dir,
                            })
                            .collect();
                        if !items.is_empty() {
                            let label = if items.len() == 1 {
                                items[0].name.clone()
                            } else {
                                format!("{} items", items.len())
                            };
                            drag_start = Some(LibraryDrag {
                                items,
                                label,
                                pointer: ctx.pointer_latest_pos().unwrap_or(cell.center()),
                            });
                        }
                    }
                    if !had_inline_edit && response.clicked() {
                        library_apply_click_selection(
                            &mut selected,
                            &mut selection_anchor,
                            &visible_order,
                            &entry.path,
                            modifier_ctrl,
                            modifier_shift,
                        );
                    }
                    if !had_inline_edit
                        && response.secondary_clicked()
                        && !selected.contains(&entry.path)
                    {
                        selected.clear();
                        selected.insert(entry.path.clone());
                        selection_anchor = Some(entry.path.clone());
                    }
                    let is_selected = selected.contains(&entry.path);
                    let card_hovered = response.hovered();
                    let hovered = card_hovered || response.dragged();
                    if is_selected || (card_hovered && !had_inline_edit) {
                        let has_progress =
                            !missing && !is_folder && record.is_some_and(|book| book.last_page > 1);
                        let tile = library_card_selection_rect(
                            &painter,
                            cell,
                            visual,
                            card_w,
                            &entry.name,
                            editing_this,
                            has_progress,
                        );
                        paint_library_card_tile(&painter, pal, tile, is_selected);
                    }
                    if is_folder {
                        let slots: Vec<Option<&(TextureHandle, f32)>> = folder_previews
                            .get(&entry.path)
                            .map(|previews| {
                                previews
                                    .iter()
                                    .map(|preview| cover_textures.get(&preview.key))
                                    .collect()
                            })
                            .unwrap_or_default();
                        paint_library_folder(&painter, pal, visual, &slots, hovered, shortcut);
                        if missing {
                            painter.text(
                                visual.center(),
                                Align2::CENTER_CENTER,
                                "Folder not found",
                                fonts::ui(12.5),
                                pal.danger,
                            );
                        }
                    } else {
                        paint_pdf_cover(
                            &painter,
                            pal,
                            visual,
                            &entry.name,
                            cover_textures.get(key),
                            missing,
                            shortcut,
                            hovered,
                        );
                    }
                    if let Some(drag) = drag_previous.as_ref() {
                        let target_ok = !in_recents
                            && !managed
                            && !missing
                            && !drag_paths.contains(&entry.path)
                            && cell.contains(drag.pointer);
                        if target_ok {
                            painter.rect_stroke(
                                visual.expand(2.0),
                                CornerRadius::same(5),
                                Stroke::new(2.0, pal.accent),
                                StrokeKind::Inside,
                            );
                        }
                    }

                    let meta_y = if editing_this {
                        let edit = inline_edit.as_mut().expect("editing folder");
                        let field_rect = Rect::from_min_size(
                            pos2(cell.min.x, visual.max.y + 8.0),
                            vec2(card_w, 26.0),
                        );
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
                        let edit_id = ui.scope_id().with(("jpdf-inline-folder", index));
                        let inner = field_rect.shrink2(vec2(6.0, 3.0));
                        let mut child = ui.new_child(
                            UiBuilder::new()
                                .max_rect(inner)
                                .layout(Layout::left_to_right(Align::Center)),
                        );
                        let resp = child.add(
                            egui::TextEdit::singleline(&mut edit.name)
                                .id(edit_id)
                                .frame(Frame::NONE)
                                .font(fonts::ui_medium(13.5))
                                .text_color(pal.ink)
                                .margin(Margin::same(0))
                                .desired_width(inner.width()),
                        );
                        if edit.focus {
                            resp.request_focus();
                            if let Some(mut state) =
                                egui::text_edit::TextEditState::load(&ctx, edit_id)
                            {
                                state.cursor.set_char_range(Some(
                                    egui::text_selection::CCursorRange::select_all_str(&edit.name),
                                ));
                                state.store(&ctx, edit_id);
                            }
                            edit.focus = false;
                        }
                        let enter =
                            resp.has_focus() && ctx.input(|input| input.key_pressed(Key::Enter));
                        let escape = ctx.input(|input| input.key_pressed(Key::Escape));
                        if escape {
                            inline_cancel = true;
                        } else if enter || resp.lost_focus() {
                            inline_commit = true;
                        }
                        field_rect.max.y + 3.0
                    } else {
                        let title_size = paint_centered_clamped(
                            &painter,
                            cell.center().x,
                            visual.max.y + 10.0,
                            card_w,
                            2,
                            &entry.name,
                            fonts::ui_medium(14.0),
                            if missing { pal.muted } else { pal.ink },
                        );
                        visual.max.y + 10.0 + title_size.y + 1.0
                    };
                    let (meta, meta_color) = if missing {
                        (
                            if is_folder {
                                "Folder missing".to_string()
                            } else {
                                "File missing".to_string()
                            },
                            pal.danger,
                        )
                    } else if is_folder {
                        (
                            if shortcut {
                                "Shortcut folder".to_string()
                            } else {
                                "Folder".to_string()
                            },
                            pal.muted,
                        )
                    } else if let Some(book) = record {
                        if book.last_page > 1 {
                            (
                                format!("Page {} of {}", book.last_page, book.page_count),
                                pal.muted,
                            )
                        } else if book.page_count == 1 {
                            ("1 page".to_string(), pal.muted)
                        } else {
                            (format!("{} pages", book.page_count), pal.muted)
                        }
                    } else {
                        ("PDF".to_string(), pal.muted)
                    };
                    paint_centered_truncated(
                        &painter,
                        cell.center().x,
                        meta_y,
                        card_w,
                        &meta,
                        fonts::ui(11.5),
                        meta_color,
                    );
                    if !missing
                        && !is_folder
                        && let Some(book) = record
                        && book.last_page > 1
                    {
                        let progress =
                            (book.last_page as f32 / book.page_count.max(1) as f32).clamp(0.0, 1.0);
                        let bar_y = meta_y + 19.0;
                        let track = Rect::from_min_max(
                            pos2(visual.min.x, bar_y),
                            pos2(visual.max.x, bar_y + 3.0),
                        );
                        painter.rect_filled(
                            track,
                            CornerRadius::same(2),
                            with_alpha(pal.accent, 0.20),
                        );
                        if progress > 0.0 {
                            let filled = Rect::from_min_max(
                                track.min,
                                pos2(track.min.x + track.width() * progress, track.max.y),
                            );
                            painter.rect_filled(filled, CornerRadius::same(2), pal.accent);
                        }
                    }

                    if !had_inline_edit && library_context_menu_available(&selected) {
                        Popup::context_menu(&response)
                            .frame(popover_frame(pal))
                            .layout(Layout::top_down_justified(Align::Min))
                            .width(220.0)
                            .show(|ui| {
                                let items =
                                    selected_library_items(view, entries, all_books, &selected);
                                library_context_menu(
                                    ui,
                                    pal,
                                    view,
                                    &items,
                                    &mut actions,
                                    &mut pending_edit,
                                    in_shortcut_target
                                        || items
                                            .iter()
                                            .any(LibrarySelectionItem::in_shortcut_target),
                                    allow_shortcut_folder_changes
                                        || !items.iter().any(|item| {
                                            item.in_shortcut_target() || in_shortcut_target
                                        }),
                                );
                            });
                    }
                    if !had_inline_edit && response.double_clicked() && !missing {
                        if is_folder {
                            actions.enter_folder =
                                Some(library_entry_segment(entry, in_shortcut_target));
                        } else {
                            actions.open_book = Some(entry.target.clone());
                        }
                    }
                    if hovered && !had_inline_edit {
                        ctx.set_cursor_icon(CursorIcon::PointingHand);
                    }
                }
                if can_edit_folder
                    && let Some(drag) = drag_previous.as_ref().filter(|drag| {
                        !drag.items.is_empty() && drag.items.iter().all(|item| item.is_dir)
                    })
                    && view == LibraryView::Folders
                    && !in_recents
                    && let Some(current_dir) = nav.last().map(|segment| segment.path.as_path())
                    && drag
                        .items
                        .iter()
                        .all(|item| library::is_same_parent(&item.path, current_dir))
                {
                    let over_card = card_geoms
                        .iter()
                        .any(|card| card.cell.contains(drag.pointer));
                    if !over_card && grid.contains(drag.pointer) {
                        let remaining: Vec<&FolderGeom> = folder_geoms
                            .iter()
                            .filter(|card| !card.managed && !drag_paths.contains(&card.path))
                            .collect();
                        if !remaining.is_empty() {
                            let index = folder_insertion_index(&remaining, drag.pointer);
                            let (x, top, bottom) = if index < remaining.len() {
                                let next = remaining[index];
                                (
                                    next.cell.min.x - gap_x * 0.5,
                                    next.visual.min.y,
                                    next.visual.max.y,
                                )
                            } else {
                                let prev = remaining[remaining.len() - 1];
                                (
                                    prev.cell.max.x + gap_x * 0.5,
                                    prev.visual.min.y,
                                    prev.visual.max.y,
                                )
                            };
                            let line =
                                Rect::from_min_max(pos2(x - 1.0, top), pos2(x + 1.0, bottom));
                            painter.rect_filled(line, CornerRadius::same(1), pal.accent);
                        }
                    }
                }
                ui.add_space(32.0);
            } else {
                // ---- All books view ----
                if all_books.is_empty() {
                    let (rect, _) = ui.allocate_exact_size(vec2(avail_w, 320.0), Sense::hover());
                    let cx = rect.center().x;
                    let top = rect.min.y + 64.0;
                    let painter = ui.painter().with_clip_rect(ui.clip_rect());
                    paint_icon(
                        &painter,
                        Rect::from_center_size(pos2(cx, top + 20.0), Vec2::splat(40.0)),
                        Icon::BookOpen,
                        pal.muted,
                        1.7,
                    );
                    painter.text(
                        pos2(cx, top + 54.0),
                        Align2::CENTER_TOP,
                        "No books yet",
                        fonts::ui_medium(21.0),
                        pal.ink,
                    );
                    painter.text(
                        pos2(cx, top + 90.0),
                        Align2::CENTER_TOP,
                        "Right-click to switch to folder view and add PDFs.",
                        fonts::ui(13.0),
                        pal.muted,
                    );
                    ui.add_space(24.0);
                    return;
                }

                let gap_x = 28.0_f32;
                let gap_y = 28.0_f32;
                let (cols, card_w, visual_w) = library_grid_metrics(content_w, all_books.len());
                let grid_left = left;
                let cover_h = (visual_w * 4.0 / 3.0).round();
                let text_h = 82.0_f32;
                let cell_h = cover_h + text_h;
                let rows = all_books.len().div_ceil(cols);
                let grid_h = rows as f32 * cell_h + rows.saturating_sub(1) as f32 * gap_y + 36.0;
                let (grid, _) = ui.allocate_exact_size(vec2(avail_w, grid_h), Sense::hover());
                let clip = ui.clip_rect();
                let painter = ui.painter().with_clip_rect(clip);

                for (index, book) in all_books.iter().enumerate() {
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
                    let cover = Rect::from_min_size(
                        pos2(cell.center().x - visual_w * 0.5, cell.min.y),
                        vec2(visual_w, cover_h),
                    );
                    let entry = &book.entry;
                    let missing = entry.missing;
                    let shortcut = entry.shortcut;
                    let record = records.get(&book.key);
                    let response = ui.interact(
                        cell,
                        ui.scope_id().with(("jpdf-book", index)),
                        Sense::click(),
                    );
                    card_geoms.push(LibraryCardGeom {
                        path: entry.path.clone(),
                        cell,
                        is_dir: false,
                        folder_target: PathBuf::new(),
                        managed: false,
                        missing,
                    });
                    if !had_inline_edit && response.clicked() {
                        library_apply_click_selection(
                            &mut selected,
                            &mut selection_anchor,
                            &visible_order,
                            &entry.path,
                            modifier_ctrl,
                            modifier_shift,
                        );
                    }
                    if !had_inline_edit
                        && response.secondary_clicked()
                        && !selected.contains(&entry.path)
                    {
                        selected.clear();
                        selected.insert(entry.path.clone());
                        selection_anchor = Some(entry.path.clone());
                    }
                    let is_selected = selected.contains(&entry.path);
                    let hovered = response.hovered();
                    if is_selected || (hovered && !had_inline_edit) {
                        let has_progress =
                            !missing && record.is_some_and(|book| book.last_page > 1);
                        let tile = library_card_selection_rect(
                            &painter,
                            cell,
                            cover,
                            card_w,
                            &entry.name,
                            false,
                            has_progress,
                        );
                        paint_library_card_tile(&painter, pal, tile, is_selected);
                    }
                    paint_pdf_cover(
                        &painter,
                        pal,
                        cover,
                        &entry.name,
                        cover_textures.get(&book.key),
                        missing,
                        shortcut,
                        hovered,
                    );
                    let title_size = paint_centered_clamped(
                        &painter,
                        cell.center().x,
                        cover.max.y + 10.0,
                        card_w,
                        2,
                        &entry.name,
                        fonts::ui_medium(14.0),
                        if missing { pal.muted } else { pal.ink },
                    );
                    let (meta, meta_color) = if missing {
                        ("File missing".to_string(), pal.danger)
                    } else if let Some(record) = record {
                        if record.last_page > 1 {
                            (
                                format!("Page {} of {}", record.last_page, record.page_count),
                                pal.muted,
                            )
                        } else if record.page_count == 1 {
                            ("1 page".to_string(), pal.muted)
                        } else {
                            (format!("{} pages", record.page_count), pal.muted)
                        }
                    } else {
                        ("PDF".to_string(), pal.muted)
                    };
                    let meta_y = cover.max.y + 10.0 + title_size.y + 1.0;
                    paint_centered_truncated(
                        &painter,
                        cell.center().x,
                        meta_y,
                        card_w,
                        &meta,
                        fonts::ui(11.5),
                        meta_color,
                    );
                    if !missing
                        && let Some(record) = record
                        && record.last_page > 1
                    {
                        let progress = (record.last_page as f32 / record.page_count.max(1) as f32)
                            .clamp(0.0, 1.0);
                        let bar_y = meta_y + 19.0;
                        let track = Rect::from_min_max(
                            pos2(cover.min.x, bar_y),
                            pos2(cover.max.x, bar_y + 3.0),
                        );
                        painter.rect_filled(
                            track,
                            CornerRadius::same(2),
                            with_alpha(pal.accent, 0.20),
                        );
                        if progress > 0.0 {
                            let filled = Rect::from_min_max(
                                track.min,
                                pos2(track.min.x + track.width() * progress, track.max.y),
                            );
                            painter.rect_filled(filled, CornerRadius::same(2), pal.accent);
                        }
                    }

                    if !had_inline_edit && library_context_menu_available(&selected) {
                        Popup::context_menu(&response)
                            .frame(popover_frame(pal))
                            .layout(Layout::top_down_justified(Align::Min))
                            .width(220.0)
                            .show(|ui| {
                                let items =
                                    selected_library_items(view, entries, all_books, &selected);
                                library_context_menu(
                                    ui,
                                    pal,
                                    view,
                                    &items,
                                    &mut actions,
                                    &mut pending_edit,
                                    in_shortcut_target
                                        || items
                                            .iter()
                                            .any(LibrarySelectionItem::in_shortcut_target),
                                    allow_shortcut_folder_changes
                                        || !items.iter().any(|item| {
                                            item.in_shortcut_target() || in_shortcut_target
                                        }),
                                );
                            });
                    }
                    if !had_inline_edit && response.double_clicked() && !missing {
                        actions.open_book = Some(entry.target.clone());
                    }
                    if hovered && !had_inline_edit {
                        ctx.set_cursor_icon(CursorIcon::PointingHand);
                    }
                }
                ui.add_space(32.0);
            }
        });
    browser.drag_nav_latched = drag_nav_latched;

    if let Some(edit) = pending_edit {
        inline_edit = Some(edit);
    } else if inline_cancel {
        inline_edit = None;
    } else if inline_commit && let Some(edit) = inline_edit.take() {
        let trimmed = edit.name.trim().to_string();
        if !trimmed.is_empty() {
            actions.rename_inline = Some(InlineRename {
                path: edit.path,
                name: trimmed,
                shortcut: edit.shortcut,
            });
        }
    }
    browser.inline_edit = inline_edit;

    // Finish/update drag (folder view): dropping onto a folder moves the
    // selection inside; dropping onto a file groups the selection with it;
    // dropping sibling folders in gaps reorders them; releasing elsewhere in
    // folder view moves the selection into the open folder.
    let pointer_down = ctx.input(|input| input.pointer.primary_down());
    if let Some(start) = drag_start {
        browser.drag = Some(start);
        browser.drag_nav_latched = false;
    } else if let Some(drag) = &mut browser.drag
        && let Some(pointer) = ctx.pointer_latest_pos()
    {
        drag.pointer = pointer;
    }
    if !pointer_down && let Some(drag) = browser.drag.take() {
        browser.drag_nav_latched = false;
        let drag_paths: HashSet<PathBuf> =
            drag.items.iter().map(|item| item.path.clone()).collect();
        let mut dropped = false;
        if let Some(card) = card_geoms
            .iter()
            .rev()
            .find(|card| card.cell.contains(drag.pointer))
        {
            dropped = true;
            if !drag_paths.contains(&card.path) && !card.managed && !card.missing {
                if card.is_dir {
                    let target_is_shortcut = card.folder_target != card.path;
                    if card.folder_target.is_dir()
                        && !library::is_recents_dir(&card.folder_target)
                        && can_edit_folder
                        && (!target_is_shortcut || allow_shortcut_folder_changes)
                    {
                        let items: Vec<PathBuf> = drag
                            .items
                            .iter()
                            .map(|item| item.path.clone())
                            .filter(|path| !library::is_same_parent(path, &card.folder_target))
                            .collect();
                        if !items.is_empty() {
                            actions.move_entries = Some((items, card.folder_target.clone()));
                        }
                    }
                } else {
                    let mut items: Vec<PathBuf> =
                        drag.items.iter().map(|item| item.path.clone()).collect();
                    items.push(card.path.clone());
                    actions.group_items = Some(items);
                }
            }
        }
        if !dropped && view == LibraryView::Folders && !in_recents && can_edit_folder {
            let current_dir = nav.last().map(|segment| segment.path.clone());
            let all_dirs = drag.items.iter().all(|item| item.is_dir);
            let same_parent = current_dir.as_ref().is_some_and(|dir| {
                drag.items
                    .iter()
                    .all(|item| library::is_same_parent(&item.path, dir))
            });
            if all_dirs
                && same_parent
                && folder_grid_rect.is_some_and(|rect| rect.contains(drag.pointer))
                && let Some(current_dir) = current_dir.clone()
            {
                let folders: Vec<&FolderGeom> =
                    folder_geoms.iter().filter(|card| !card.managed).collect();
                let original: Vec<String> = folders
                    .iter()
                    .map(|card| entry_file_name(&card.path))
                    .collect();
                let dragged_names: Vec<String> = drag
                    .items
                    .iter()
                    .map(|item| entry_file_name(&item.path))
                    .collect();
                let remaining: Vec<&FolderGeom> = folders
                    .iter()
                    .copied()
                    .filter(|card| !drag_paths.contains(&card.path))
                    .collect();
                let index = folder_insertion_index(&remaining, drag.pointer);
                let new_order =
                    library::reordered_folder_names_many(&original, &dragged_names, index);
                dropped = true;
                if new_order != original {
                    actions.reorder_folders = Some((current_dir, new_order));
                }
            }
        }
        // Releasing anywhere else in folder view drops the selection into
        // the open folder (e.g. after hover-navigating to an ancestor crumb).
        if !dropped
            && can_edit_folder
            && browser_area.contains(drag.pointer)
            && view == LibraryView::Folders
            && !in_recents
            && let Some(current_dir) = nav.last().map(|segment| segment.path.clone())
        {
            let items: Vec<PathBuf> = drag
                .items
                .iter()
                .map(|item| item.path.clone())
                .filter(|path| !library::is_same_parent(path, &current_dir))
                .collect();
            if !items.is_empty() {
                actions.move_entries = Some((items, current_dir));
            }
        }
    }
    if let Some(drag) = &browser.drag {
        let painter = ctx.layer_painter(egui::LayerId::new(
            Order::Foreground,
            Id::unique("jpdf-library-drag"),
        ));
        let rect = Rect::from_min_size(
            pos2(drag.pointer.x + 10.0, drag.pointer.y + 12.0),
            vec2(190.0, 28.0),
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
            rect.width() - 20.0,
            &drag.label,
            fonts::ui_medium(12.5),
            pal.ink,
        );
    }

    // Windows-style marquee selection on empty grid space.
    let primary_pressed = ctx.input(|input| input.pointer.primary_pressed());
    if let Some(body) = body_rect {
        let pointer = ctx.pointer_latest_pos();
        let layer_ok =
            pointer.is_none_or(|pos| ctx.layer_id_at(pos).is_none_or(|layer| layer == base_layer));
        if marquee.is_none()
            && !had_inline_edit
            && primary_pressed
            && let Some(pos) = pointer
            && layer_ok
            && body.contains(pos)
            && !card_geoms.iter().any(|card| card.cell.contains(pos))
        {
            if !modifier_ctrl && !modifier_shift {
                selected.clear();
                selection_anchor = None;
            }
            marquee = Some(LibraryMarquee {
                start: pos,
                current: pos,
                base: if modifier_ctrl || modifier_shift {
                    selected.clone()
                } else {
                    HashSet::new()
                },
                moved: false,
            });
        }
        if let Some(m) = marquee.as_mut() {
            if let Some(pos) = pointer {
                m.current = pos2(
                    pos.x.clamp(body.min.x, body.max.x),
                    pos.y.clamp(body.min.y, body.max.y),
                );
                if m.moved || (m.current - m.start).length() > 3.0 {
                    m.moved = true;
                    let rect = Rect::from_two_pos(m.start, m.current);
                    selected = library_marquee_selection(&m.base, rect, &card_geoms);
                    selection_anchor = None;
                }
            }
            if !pointer_down {
                marquee = None;
            }
        }
        if let Some(m) = &marquee
            && m.moved
        {
            let painter = ctx.layer_painter(egui::LayerId::new(
                Order::Foreground,
                Id::unique("jpdf-library-marquee"),
            ));
            let painter = painter.with_clip_rect(body);
            let rect = Rect::from_two_pos(m.start, m.current);
            painter.rect_filled(rect, 0.0, with_alpha(pal.accent, 0.12));
            painter.rect_stroke(rect, 0.0, Stroke::new(1.0, pal.accent), StrokeKind::Inside);
        }
    }

    if !had_inline_edit
        && bg_response.clicked()
        && !modifier_ctrl
        && !modifier_shift
        && !ctx
            .pointer_latest_pos()
            .is_some_and(|pos| card_geoms.iter().any(|card| card.cell.contains(pos)))
    {
        selected.clear();
        selection_anchor = None;
    }

    if allow_shortcuts
        && !had_inline_edit
        && !ctx.any_popup_open()
        && !ctx.egui_wants_keyboard_input()
        && ctx.input(|input| input.key_pressed(Key::Delete))
    {
        let items = selected_library_items(view, entries, all_books, &selected);
        let selection_shortcut_target =
            in_shortcut_target || items.iter().any(LibrarySelectionItem::in_shortcut_target);
        if !items.is_empty() && selection_shortcut_target && !allow_shortcut_folder_changes {
            actions.toast = Some(SHORTCUT_FOLDER_EDIT_HINT.to_string());
        } else if let Some(dialog) = library_delete_dialog_for_items(&items) {
            actions.dialog = Some(dialog);
        }
    }

    if !had_inline_edit
        && bg_response.secondary_clicked()
        && !ctx
            .pointer_latest_pos()
            .is_some_and(|pos| card_geoms.iter().any(|card| card.cell.contains(pos)))
    {
        selected.clear();
        selection_anchor = None;
        marquee = None;
    }

    // Empty-space context menu.
    if !had_inline_edit {
        Popup::context_menu(&bg_response)
            .frame(popover_frame(pal))
            .layout(Layout::top_down_justified(Align::Min))
            .width(220.0)
            .show(|ui| {
                ui.set_width(208.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                if view == LibraryView::AllBooks {
                    if menu_item(
                        ui,
                        pal,
                        Some(Icon::Folder),
                        "Switch to folder view",
                        None,
                        None,
                    )
                    .clicked()
                    {
                        actions.switch_view = Some(LibraryView::Folders);
                        ui.close();
                    }
                } else {
                    if menu_item(ui, pal, Some(Icon::Refresh), "Refresh", None, None).clicked() {
                        actions.refresh = true;
                        ui.close();
                    }
                    if !in_recents && can_edit_folder {
                        if menu_item(ui, pal, Some(Icon::FolderPlus), "New folder", None, None)
                            .clicked()
                        {
                            actions.new_folder = true;
                            ui.close();
                        }
                        menu_divider(ui, pal);
                        if menu_item(ui, pal, Some(Icon::BookOpen), "Import file", None, None)
                            .clicked()
                        {
                            actions.import_pdf = true;
                            ui.close();
                        }
                        if menu_item(ui, pal, Some(Icon::FolderOpen), "Import folder", None, None)
                            .clicked()
                        {
                            actions.import_folder = true;
                            ui.close();
                        }
                    } else if !in_recents {
                        menu_item_disabled(
                            ui,
                            pal,
                            Some(Icon::FolderPlus),
                            "New folder",
                            SHORTCUT_FOLDER_EDIT_HINT,
                        );
                        menu_divider(ui, pal);
                        menu_item_disabled(
                            ui,
                            pal,
                            Some(Icon::BookOpen),
                            "Import file",
                            SHORTCUT_FOLDER_EDIT_HINT,
                        );
                        menu_item_disabled(
                            ui,
                            pal,
                            Some(Icon::FolderOpen),
                            "Import folder",
                            SHORTCUT_FOLDER_EDIT_HINT,
                        );
                    }
                }
            });
    }

    browser.selected = selected;
    browser.selection_anchor = selection_anchor;
    browser.marquee = marquee;
    actions
}

fn valid_folder_name(name: &str) -> Result<&str, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Enter a folder name.".to_string());
    }
    let base = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let upper = base.to_ascii_uppercase();
    let reserved_device = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|prefix| {
            upper
                .strip_prefix(prefix)
                .and_then(|suffix| suffix.parse::<u32>().ok())
                .is_some_and(|number| (1..=9).contains(&number))
        });
    if name == "."
        || name == ".."
        || name.ends_with('.')
        || name.ends_with(' ')
        || reserved_device
        || name.chars().any(|c| {
            c.is_control() || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
    {
        return Err("That folder name isn't valid on Windows.".to_string());
    }
    Ok(name)
}

fn paint_shortcut_badge(painter: &egui::Painter, pal: &Palette, cover: Rect) {
    let rect = Rect::from_min_size(
        pos2(cover.min.x + 8.0, cover.max.y - 30.0),
        Vec2::splat(22.0),
    );
    painter.rect_filled(rect, CornerRadius::same(4), pal.surface);
    painter.rect_stroke(
        rect.shrink(0.5),
        CornerRadius::same(4),
        Stroke::new(1.0, pal.hairline),
        StrokeKind::Inside,
    );
    paint_icon(
        painter,
        Rect::from_center_size(rect.center(), Vec2::splat(12.0)),
        Icon::ArrowUpRight,
        pal.ink,
        1.6,
    );
}

/// Three-step soft shadow shared by Library folder and paper cards; hover
/// deepens it slightly for both.
fn paint_library_card_shadow(painter: &egui::Painter, pal: &Palette, rect: Rect, hovered: bool) {
    let strength = if hovered { 1.35 } else { 1.0 };
    let base_alpha = pal.page_shadow.a() as f32 / 255.0;
    for (expand, dy, mul) in [
        (5.0_f32, 2.5_f32, 0.12_f32),
        (2.6, 1.3, 0.24),
        (1.0, 0.5, 0.46),
    ] {
        let alpha = (base_alpha * mul * strength).clamp(0.0, 0.7);
        painter.rect_filled(
            rect.expand(expand).translate(vec2(0.0, dy)),
            CornerRadius::same(4),
            with_alpha(pal.page_shadow, alpha),
        );
    }
}

/// Open-folder illustration at its own landscape size: empty folders show the
/// hollow interior; non-empty folders show up to three paper covers peeking
/// behind the front flap. Hover uses the same muted outline and deepened
/// shadow as paper covers.
fn paint_library_folder(
    painter: &egui::Painter,
    pal: &Palette,
    folder: Rect,
    preview_slots: &[Option<&(TextureHandle, f32)>],
    hovered: bool,
    shortcut: bool,
) {
    let x0 = folder.min.x;
    let y0 = folder.min.y;
    let x1 = folder.max.x;
    let y1 = folder.max.y;
    let tab_h = (folder.height() * 0.14).clamp(8.0, 14.0);
    let tab_w = folder.width() * 0.38;
    let body_top = y0 + tab_h;
    let stroke = Stroke::new(1.0, if hovered { pal.muted } else { pal.page_border });

    let body = Rect::from_min_max(pos2(x0, body_top), pos2(x1, y1));
    paint_library_card_shadow(painter, pal, body, hovered);
    painter.rect_filled(body, CornerRadius::same(4), pal.surface);
    painter.rect_stroke(body, CornerRadius::same(4), stroke, StrokeKind::Inside);

    let tab = Rect::from_min_max(pos2(x0, y0), pos2(x0 + tab_w, body_top + 4.0));
    painter.rect_filled(tab, CornerRadius::same(4), pal.surface);
    painter.rect_stroke(tab, CornerRadius::same(4), stroke, StrokeKind::Inside);

    // Hollow interior of the open folder.
    let opening = Rect::from_min_max(pos2(x0 + 5.0, body_top + 5.0), pos2(x1 - 5.0, y1 - 6.0));
    painter.rect_filled(opening, CornerRadius::same(2), pal.desk);
    painter.rect_stroke(
        opening,
        CornerRadius::same(2),
        Stroke::new(1.0, pal.hairline_soft),
        StrokeKind::Inside,
    );

    let y_front = y0 + folder.height() * 0.64;
    if !preview_slots.is_empty() {
        let n = preview_slots.len().min(3);
        let gap = 3.0;
        let max_w = (opening.width() - 8.0 - gap * (n as f32 - 1.0)) / n as f32;
        let pw = match n {
            1 => (opening.width() * 0.58).min(max_w),
            2 => (opening.width() * 0.42).min(max_w),
            _ => max_w.min(opening.width() * 0.31),
        };
        let ph = pw * 4.0 / 3.0;
        let total = n as f32 * pw + (n as f32 - 1.0) * gap;
        let start_x = folder.center().x - total * 0.5;
        let top_y = (y_front + 8.0 - ph).max(y0 + tab_h - 4.0);
        for (index, slot) in preview_slots.iter().take(3).enumerate() {
            let rect = Rect::from_min_size(
                pos2(start_x + index as f32 * (pw + gap), top_y),
                vec2(pw, ph),
            );
            painter.rect_filled(rect, CornerRadius::same(2), pal.paper);
            if let Some((texture, aspect)) = slot {
                let card_aspect = rect.width() / rect.height();
                let image = if *aspect > card_aspect {
                    Rect::from_center_size(rect.center(), vec2(rect.width(), rect.width() / aspect))
                } else {
                    Rect::from_center_size(
                        rect.center(),
                        vec2(rect.height() * aspect, rect.height()),
                    )
                };
                painter.image(
                    texture.id(),
                    image,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            } else {
                painter.rect_filled(
                    Rect::from_min_size(
                        pos2(rect.min.x + 3.0, rect.min.y + 6.0),
                        vec2((rect.width() * 0.45).max(4.0), 1.5),
                    ),
                    CornerRadius::same(1),
                    pal.accent,
                );
            }
            painter.rect_stroke(
                rect.shrink(0.5),
                CornerRadius::same(2),
                Stroke::new(1.0, pal.page_border),
                StrokeKind::Inside,
            );
        }
    }

    let flap = Rect::from_min_max(pos2(x0, y_front), pos2(x1, y1));
    painter.rect_filled(flap, CornerRadius::same(4), pal.surface);
    painter.rect_stroke(flap, CornerRadius::same(4), stroke, StrokeKind::Inside);

    if shortcut {
        paint_shortcut_badge(painter, pal, folder);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_pdf_cover(
    painter: &egui::Painter,
    pal: &Palette,
    cover: Rect,
    name: &str,
    texture: Option<&(TextureHandle, f32)>,
    missing: bool,
    shortcut: bool,
    hovered: bool,
) {
    paint_library_card_shadow(painter, pal, cover, hovered);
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
    } else if let Some((texture, aspect)) = texture {
        let card_aspect = cover.width() / cover.height();
        let image = if *aspect > card_aspect {
            Rect::from_center_size(cover.center(), vec2(cover.width(), cover.width() / aspect))
        } else {
            Rect::from_center_size(
                cover.center(),
                vec2(cover.height() * aspect, cover.height()),
            )
        };
        painter.image(
            texture.id(),
            image,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    } else {
        let px = cover.min.x + 16.0;
        let rule_y = cover.min.y + cover.height() * 0.24;
        painter.rect_filled(
            Rect::from_min_size(pos2(px, rule_y), vec2(22.0, 2.0)),
            CornerRadius::same(1),
            pal.accent,
        );
        paint_clamped(
            painter,
            pos2(px, rule_y + 14.0),
            cover.width() - 32.0,
            5,
            name,
            fonts::ui_medium(15.0),
            pal.ink,
        );
    }
    painter.rect_stroke(
        cover.shrink(0.5),
        CornerRadius::same(4),
        Stroke::new(1.0, if hovered { pal.muted } else { pal.page_border }),
        StrokeKind::Inside,
    );
    if shortcut {
        paint_shortcut_badge(painter, pal, cover);
    }
}

fn remap_layout_node(node: &LayoutNode, panes: &HashMap<PaneId, PaneId>) -> LayoutNode {
    match node {
        LayoutNode::Pane(id) => LayoutNode::Pane(*panes.get(id).unwrap_or(id)),
        LayoutNode::Split {
            axis,
            ratio,
            first,
            second,
        } => LayoutNode::Split {
            axis: *axis,
            ratio: *ratio,
            first: Box::new(remap_layout_node(first, panes)),
            second: Box::new(remap_layout_node(second, panes)),
        },
    }
}

/// Recreate a saved per-book workspace with fresh tab/pane/pop-out ids.
fn remap_workspace(
    saved: &Workspace,
    tab_map: &HashMap<TabId, TabId>,
    next_pane_id: &mut PaneId,
    next_popout_id: &mut PopoutId,
) -> Workspace {
    let mut pane_map: HashMap<PaneId, PaneId> = HashMap::new();
    for old in saved.panes.keys() {
        pane_map.insert(*old, *next_pane_id);
        *next_pane_id += 1;
    }
    let root = saved
        .root
        .as_ref()
        .map(|node| remap_layout_node(node, &pane_map));
    let mut panes = BTreeMap::new();
    for (old_id, pane) in &saved.panes {
        let id = pane_map[old_id];
        let tabs: Vec<TabId> = pane
            .tabs
            .iter()
            .filter_map(|tab| tab_map.get(tab).copied())
            .collect();
        let active = pane
            .active
            .and_then(|tab| tab_map.get(&tab).copied())
            .filter(|tab| tabs.contains(tab))
            .or_else(|| tabs.first().copied());
        panes.insert(id, Pane { id, tabs, active });
    }
    let active_pane = saved
        .active_pane
        .and_then(|pane| pane_map.get(&pane).copied());
    let mut workspace = Workspace {
        root,
        panes,
        active_pane,
        popouts: Vec::new(),
    };
    for popout in &saved.popouts {
        let tabs: Vec<TabId> = popout
            .tabs
            .iter()
            .filter_map(|tab| tab_map.get(tab).copied())
            .collect();
        if tabs.is_empty() {
            continue;
        }
        let id = *next_popout_id;
        *next_popout_id += 1;
        let active = popout
            .active
            .and_then(|tab| tab_map.get(&tab).copied())
            .filter(|tab| tabs.contains(tab))
            .or_else(|| tabs.first().copied());
        workspace.popouts.push(Popout {
            id,
            tabs,
            active,
            x: popout.x,
            y: popout.y,
            width: popout.width,
            height: popout.height,
        });
    }
    let valid: HashSet<TabId> = tab_map.values().copied().collect();
    workspace.retain_tabs(&valid);
    let pane = *next_pane_id;
    if workspace.ensure_main_tab(pane) {
        *next_pane_id += 1;
    }
    workspace
}

/// Tab-strip entry: `(tab id, title, is_main_tab, is_robot_presentation_tab)`.
type TabEntry = (TabId, String, bool, bool);

fn tab_entries_for(
    tabs: &HashMap<TabId, Tab>,
    ai_tabs: &HashMap<TabId, AiTab>,
    ids: &[TabId],
    main_tab: Option<TabId>,
) -> Vec<TabEntry> {
    ids.iter()
        .filter_map(|id| {
            if let Some(tab) = tabs.get(id) {
                let doc = tab.doc.borrow();
                let is_robot = tab.robot.is_some();
                return Some((
                    *id,
                    doc.title.clone(),
                    !is_robot && main_tab == Some(*id),
                    is_robot,
                ));
            }
            ai_tabs
                .get(id)
                .map(|tab| (*id, tab.title.clone(), false, false))
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StripPlusAction {
    /// Active tab is an AI conversation: start a fresh draft chat in a new AI tab.
    NewAiChat,
    /// Active tab is a PDF (or none): open the Library PDF picker.
    OpenPdfPicker,
}

fn strip_plus_action(active_is_ai: bool) -> StripPlusAction {
    if active_is_ai {
        StripPlusAction::NewAiChat
    } else {
        StripPlusAction::OpenPdfPicker
    }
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

fn tab_widths(ui: &Ui, entries: &[TabEntry], available: f32) -> Vec<f32> {
    let count = entries.len();
    if count == 0 {
        return Vec::new();
    }
    let font = fonts::ui_medium(12.5);
    let available = available.max(24.0);
    let natural: Vec<f32> = entries
        .iter()
        .map(|(_, title, _, _)| {
            let text = text_width(ui, title, font.clone());
            let overhead = 44.0;
            (text + overhead).clamp(metrics::TAB_MIN_WIDTH, metrics::TAB_MAX_WIDTH)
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

#[allow(clippy::too_many_arguments)]
fn tabstrip_paint(
    ui: &mut Ui,
    pal: &Palette,
    strip_rect: Rect,
    entries: &[TabEntry],
    active: Option<TabId>,
    pane_active: bool,
    show_plus: bool,
    plus_is_ai: bool,
    drag: Option<&TabDrag>,
    _popout_host: bool,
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

    for ((tab_id, title, is_main, is_robot), width) in entries.iter().zip(widths.iter()) {
        let is_main = *is_main;
        let is_robot = *is_robot;
        let tab_rect = Rect::from_min_size(pos2(x, tab_y), vec2(*width, tab_h));
        x += *width + 2.0;
        let is_active = active == Some(*tab_id);

        let tab_resp = ui.interact(tab_rect, id.with(("tab", *tab_id)), Sense::click_and_drag());
        let close_rect = Rect::from_center_size(
            pos2(tab_rect.max.x - 6.0 - close_size * 0.5, tab_rect.center().y),
            Vec2::splat(close_size),
        );
        let close_resp = if is_main || is_robot {
            None
        } else {
            Some(ui.interact(close_rect, id.with(("close", *tab_id)), Sense::click()))
        };
        let crown_resp = if is_main {
            Some(ui.interact(close_rect, id.with(("crown", *tab_id)), Sense::hover()))
        } else {
            None
        };
        let robot_resp = if is_robot {
            Some(ui.interact(close_rect, id.with(("robot", *tab_id)), Sense::hover()))
        } else {
            None
        };
        let close_hovered = close_resp.as_ref().is_some_and(|resp| resp.hovered());
        let crown_hovered = crown_resp.as_ref().is_some_and(|resp| resp.hovered());
        let robot_hovered = robot_resp.as_ref().is_some_and(|resp| resp.hovered());
        let tab_hovered = tab_resp.hovered()
            || close_hovered
            || crown_hovered
            || robot_hovered
            || tab_resp.dragged();
        let show_close = !is_main && !is_robot && (is_active || tab_hovered);

        if close_resp.as_ref().is_some_and(|resp| resp.clicked()) {
            out.close = Some(*tab_id);
        } else if tab_resp.clicked() {
            out.activate = Some(*tab_id);
        }
        if tab_resp.drag_started() && !is_robot {
            let grab_x = tab_resp
                .interact_pointer_pos()
                .map(|p| p.x - tab_rect.min.x)
                .unwrap_or(width * 0.5);
            out.drag_started = Some((*tab_id, grab_x));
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
        if is_main {
            paint_icon(
                &painter,
                Rect::from_center_size(close_rect.center(), Vec2::splat(13.0)),
                Icon::Crown,
                if is_active && pane_active {
                    pal.accent_text
                } else {
                    pal.muted
                },
                1.55,
            );
        } else if is_robot {
            paint_icon(
                &painter,
                Rect::from_center_size(close_rect.center(), Vec2::splat(14.0)),
                Icon::Robot,
                if is_active && pane_active {
                    pal.accent_text
                } else {
                    pal.muted
                },
                1.55,
            );
        } else if show_close {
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
        if crown_hovered || robot_hovered {
            ui.ctx().set_cursor_icon(CursorIcon::Default);
        } else if tab_hovered || close_hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if let Some(close_resp) = close_resp {
            let _ = close_resp.on_hover_text("Close tab");
        }
        if let Some(crown_resp) = crown_resp {
            let _ = crown_resp.on_hover_text("Main Tab");
        }
        if let Some(robot_resp) = robot_resp {
            let _ = robot_resp.on_hover_text("AI presentation tab");
        }
        if truncated && !close_hovered && !crown_hovered && !robot_hovered {
            let _ = tab_resp.on_hover_text(title);
        }
        out.tab_rects.push((*tab_id, tab_rect));
    }

    if show_plus {
        let plus_rect = Rect::from_center_size(
            pos2(
                (x + 1.0 + 13.0).min(strip_rect.max.x - 14.0),
                strip_rect.center().y,
            ),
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
        let plus_tooltip = if plus_is_ai {
            "Start a new chat"
        } else {
            "Open a PDF in a new tab"
        };
        if resp.on_hover_text(plus_tooltip).clicked() {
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
                DropZone::Top => Rect::from_min_max(stage.min, pos2(stage.max.x, stage.center().y)),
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

fn paint_tab_ghost(ctx: &egui::Context, pal: &Palette, title: &str, pointer: Pos2, grab_x: f32) {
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
    let rect = Rect::from_min_size(pos2(pointer.x - grab_x, pointer.y - h * 0.5), vec2(w, h));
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
                    ui.label(RichText::new(notes).font(fonts::ui(12.5)).color(pal.text));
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
    scale: f32,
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
    let pct_rect = Rect::from_min_max(
        pos2(out_rect.max.x, inner.min.y),
        pos2(in_rect.min.x, inner.max.y),
    );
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
    let percent = format!("{}%", (scale * 100.0).round().max(1.0) as i64);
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

/// Accent primary button in the home sidebar.
fn open_pdf_button(ui: &mut Ui, pal: &Palette, rect: Rect) -> Response {
    let response = ui.interact(rect, ui.scope_id().with("jpdf-open-pdf"), Sense::click());
    let hovered = response.hovered();
    let radius = CornerRadius::same(4);
    let fg = pal.on_accent;
    {
        let painter = ui.painter().with_clip_rect(ui.clip_rect());
        painter.rect_filled(
            rect,
            radius,
            if hovered {
                pal.accent_hover
            } else {
                pal.accent
            },
        );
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
            "Quick open",
            fonts::ui_medium(13.0),
            fg,
        );
    }
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    response.on_hover_text("Quick open a PDF from this computer without importing it (Ctrl+O)")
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

/// Multi-select settings control for "Undo/Redo applies on".
fn undo_categories_picker(
    ui: &mut Ui,
    pal: &Palette,
    categories: &mut UndoCategories,
    open: &mut bool,
) -> bool {
    let summary = categories.summary();
    let mut changed = false;
    multi_pick_picker(ui, pal, &summary, true, open, |ui| {
        for category in UndoCategory::ALL {
            let checked = categories.enabled(category);
            if check_item(ui, pal, category.label(), checked).clicked() {
                categories.set(category, !checked);
                changed = true;
            }
        }
    });
    changed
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
    let (rect, response) = ui.allocate_exact_size(
        vec2(rail_w + gap + value_w, height),
        Sense::click_and_drag(),
    );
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
            Stroke::new(
                1.0,
                if active {
                    pal.hairline
                } else {
                    pal.hairline_soft
                },
            ),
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
fn reading_ribbon(ui: &mut Ui, pal: &Palette, viewer: &Viewer, width: f32) -> Option<ViewerAction> {
    let mut action = None;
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
        action = Some(ViewerAction::GoToProgress(bookmark_t(page)));
    }
    let holding = response.is_pointer_button_down_on() || response.dragged() || response.clicked();
    if enabled
        && jumped.is_none()
        && holding
        && let Some(pos) = response.interact_pointer_pos()
        && bookmark_at(pos).is_none()
    {
        let t = ((pos.x - track.min.x) / track.width().max(1.0)).clamp(0.0, 1.0);
        action = Some(ViewerAction::GoToProgress(t));
    }
    let progress = if enabled {
        (viewer.page.saturating_sub(1) as f32 / (count - 1) as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let active = enabled
        && (response.hovered() || response.dragged() || response.is_pointer_button_down_on());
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
            painter.circle_filled(
                pos2(x, track.center().y),
                15.0,
                with_alpha(pal.accent, 0.16),
            );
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
        let percent = if count <= 1 { 100.0 } else { progress * 100.0 };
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
    action
}

const AI_LIGHTBOX_PAD: f32 = 32.0;

/// Fit an image's native pixel size inside the window with a 32 px margin on
/// every side. Small images keep their native size instead of being upscaled.
fn ai_lightbox_display_size(native: Vec2, viewport: Vec2) -> Vec2 {
    if native.x <= 0.0 || native.y <= 0.0 {
        return Vec2::ZERO;
    }
    let max_w = (viewport.x - AI_LIGHTBOX_PAD * 2.0).max(1.0);
    let max_h = (viewport.y - AI_LIGHTBOX_PAD * 2.0).max(1.0);
    let scale = (max_w / native.x).min(max_h / native.y).clamp(0.05, 1.0);
    native * scale
}

const COMPOSER_CONTROL_SIZE: f32 = 28.0;
const COMPOSER_CONTROL_GAP: f32 = 4.0;
const COMPOSER_SEND_GAP: f32 = 6.0;

/// Relative geometry of the compact AI composer footer: paperclip Attach files,
/// model selector, optional effort selector (only for models that report
/// effort values), Clock Conversations button and the Send/Stop action pinned
/// right. The conversation selector is always a 28 px Clock icon button and
/// drops out in very narrow panes; the effort selector is only laid out when
/// it fits beside the model selector and Clock button.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct ComposerFooterLayout {
    attach_w: f32,
    model_x: f32,
    model_w: f32,
    effort_x: f32,
    effort_w: f32,
    conversation_x: f32,
    conversation_w: f32,
    send_x: f32,
    send_w: f32,
}

fn composer_footer_layout(
    width: f32,
    model_label_w: f32,
    effort_label_w: Option<f32>,
) -> ComposerFooterLayout {
    let width = width.max(0.0);
    let mut layout = ComposerFooterLayout::default();
    if width < COMPOSER_CONTROL_SIZE {
        return layout;
    }
    layout.send_w = COMPOSER_CONTROL_SIZE;
    layout.send_x = width - COMPOSER_CONTROL_SIZE;
    let left_end = layout.send_x - COMPOSER_SEND_GAP;
    if left_end < COMPOSER_CONTROL_SIZE {
        return layout;
    }
    layout.attach_w = COMPOSER_CONTROL_SIZE;
    let cursor = COMPOSER_CONTROL_SIZE + COMPOSER_CONTROL_GAP;
    let remaining = (left_end - cursor).max(0.0);
    let model_natural = 29.0 + model_label_w;
    let effort_natural = effort_label_w.map(|label_w| (29.0 + label_w).clamp(56.0, 120.0));
    let effort_required = effort_natural.map(|effort_w| {
        48.0 + COMPOSER_CONTROL_GAP + effort_w + COMPOSER_CONTROL_GAP + COMPOSER_CONTROL_SIZE
    });
    if let (Some(effort_w), Some(required)) = (effort_natural, effort_required)
        && remaining >= required
    {
        let conv_w = COMPOSER_CONTROL_SIZE;
        let model_w = model_natural
            .min(remaining - COMPOSER_CONTROL_GAP - effort_w - COMPOSER_CONTROL_GAP - conv_w);
        layout.model_x = cursor;
        layout.model_w = model_w;
        layout.effort_x = cursor + model_w + COMPOSER_CONTROL_GAP;
        layout.effort_w = effort_w;
        layout.conversation_x = layout.effort_x + effort_w + COMPOSER_CONTROL_GAP;
        layout.conversation_w = conv_w;
    } else if remaining >= 80.0 {
        let conv_w = COMPOSER_CONTROL_SIZE;
        let model_w = model_natural.min(remaining - COMPOSER_CONTROL_GAP - conv_w);
        layout.model_x = cursor;
        layout.model_w = model_w;
        layout.conversation_x = cursor + model_w + COMPOSER_CONTROL_GAP;
        layout.conversation_w = conv_w;
    } else if remaining >= 40.0 {
        layout.model_x = cursor;
        layout.model_w = model_natural.min(remaining);
    }
    layout
}

fn paint_composer_selector_button(
    ui: &Ui,
    pal: &Palette,
    rect: Rect,
    response: &Response,
    open: bool,
    label: &str,
    selected: bool,
) {
    let painter = ui.painter().with_clip_rect(ui.clip_rect());
    let radius = CornerRadius::same(4);
    if open {
        painter.rect_filled(rect, radius, pal.accent_soft);
        painter.rect_stroke(
            rect.shrink(0.5),
            radius,
            Stroke::new(1.0, pal.accent_soft_border),
            StrokeKind::Inside,
        );
    } else if response.hovered() {
        painter.rect_filled(rect, radius, pal.hover);
    }
    let text_color = if selected { pal.accent_text } else { pal.muted };
    let chevron_color = if open { pal.accent_text } else { pal.muted };
    paint_truncated(
        &painter,
        pos2(rect.min.x + 7.0, rect.center().y - 8.5),
        (rect.width() - 7.0 - 6.0 - 4.0 - 12.0).max(0.0),
        label,
        fonts::ui(12.5),
        text_color,
    );
    paint_icon(
        &painter,
        Rect::from_center_size(pos2(rect.max.x - 12.0, rect.center().y), Vec2::splat(12.0)),
        Icon::ChevronDown,
        chevron_color,
        1.6,
    );
}

const MAX_ATTACHMENT_IMAGE_BYTES: usize = 20 * 1024 * 1024;
const MAX_ATTACHMENT_FILES: usize = 6;
const MAX_TEXT_FILE_BYTES: usize = 256 * 1024;
const MAX_ATTACHMENT_FILE_CHARS: usize = 100_000;
const MAX_ATTACHMENT_TOTAL_CHARS: usize = 300_000;
const ATTACHMENT_IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif"];
const ATTACHMENT_TEXT_EXTENSIONS: &[&str] = &[
    "txt", "md", "markdown", "csv", "tsv", "json", "yaml", "yml", "toml", "xml", "html", "htm",
    "css", "js", "jsx", "ts", "tsx", "py", "rs", "c", "h", "cpp", "hpp", "cs", "java", "kt", "go",
    "rb", "php", "sh", "bash", "ps1", "bat", "tex", "bib", "log", "sql", "cfg", "ini", "conf",
    "lua", "r", "swift", "dart", "scala", "vue", "svelte",
];

fn attachment_file_count_error() -> String {
    format!("Up to {MAX_ATTACHMENT_FILES} files can be attached at a time.")
}

fn attachment_total_chars_error() -> String {
    "Attachments can include up to 300,000 characters at a time.".to_string()
}

fn attachment_file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file")
        .to_string()
}

fn sanitize_attachment_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|ch| match ch {
            '"' => '\'',
            '\n' | '\r' | '\t' => ' ',
            other => other,
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "file".to_string()
    } else {
        trimmed.to_string()
    }
}

fn attachment_size_label(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KB", (bytes / 1024).max(1))
    } else {
        format!("{bytes} B")
    }
}

fn attachment_is_text_bytes(bytes: &[u8]) -> bool {
    !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok()
}

fn read_text_attachment(
    path: &Path,
    name: &str,
    allowlisted: bool,
) -> Result<FileAttachment, String> {
    let unsupported =
        || format!("\"{name}\" isn't a supported attachment. Attach images, PDFs or text files.");
    let metadata = std::fs::metadata(path).map_err(|_| format!("\"{name}\" couldn't be read."))?;
    if !metadata.is_file() {
        return Err(unsupported());
    }
    if metadata.len() > MAX_TEXT_FILE_BYTES as u64 {
        if allowlisted {
            return Err(format!(
                "\"{name}\" is larger than 256 KB and couldn't be attached."
            ));
        }
        return Err(unsupported());
    }
    let bytes = std::fs::read(path).map_err(|_| format!("\"{name}\" couldn't be read."))?;
    if !attachment_is_text_bytes(&bytes) {
        if allowlisted {
            return Err(format!(
                "\"{name}\" isn't valid UTF-8 text and couldn't be attached."
            ));
        }
        return Err(unsupported());
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| unsupported())?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let truncated = text.chars().count() > MAX_ATTACHMENT_FILE_CHARS;
    let mut content: String = if truncated {
        text.chars().take(MAX_ATTACHMENT_FILE_CHARS).collect()
    } else {
        text.to_string()
    };
    if truncated {
        content.push_str("\n[text truncated]");
    }
    let mut detail = attachment_size_label(bytes.len());
    if truncated {
        detail.push_str(" · truncated");
    }
    Ok(FileAttachment {
        name: sanitize_attachment_name(name),
        kind: "Text".to_string(),
        detail,
        text: content,
    })
}

fn pdf_attachment_detail(extracted: &PdfAttachmentText) -> String {
    let page_word = |count: usize| if count == 1 { "page" } else { "pages" };
    if extracted.pages_read < extracted.total_pages {
        format!(
            "{} of {} pages",
            extracted.pages_read, extracted.total_pages
        )
    } else if extracted.truncated {
        format!(
            "{} {} · truncated",
            extracted.total_pages,
            page_word(extracted.total_pages)
        )
    } else {
        format!(
            "{} {}",
            extracted.total_pages,
            page_word(extracted.total_pages)
        )
    }
}

fn pdf_attachment_error_message(name: &str, error: PdfAttachmentError) -> String {
    let name = sanitize_attachment_name(name);
    match error {
        PdfAttachmentError::Read => format!("\"{name}\" couldn't be read."),
        PdfAttachmentError::Open => {
            format!("\"{name}\" couldn't be opened. It may be damaged or password-protected.")
        }
        PdfAttachmentError::NoText => {
            format!("\"{name}\" has no extractable text. It may be a scanned PDF.")
        }
    }
}

/// Compact attachment chip used by the composer (with a remove X button) and
/// by reloaded user message bubbles (without one). Returns true when removed.
fn attachment_chip_ui(
    ui: &mut Ui,
    pal: &Palette,
    title: &str,
    caption: &str,
    icon: Icon,
    remove_tooltip: Option<&str>,
) -> bool {
    let title_font = fonts::ui_medium(12.0);
    let caption_font = fonts::ui(11.0);
    let title_w = text_width(ui, title, title_font.clone());
    let caption_w = text_width(ui, caption, caption_font.clone());
    let text_w = title_w.max(caption_w).min(150.0);
    let remove_w = if remove_tooltip.is_some() { 34.0 } else { 8.0 };
    let width = 8.0 + 16.0 + 6.0 + text_w + remove_w;
    let height = 42.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let painter = ui.painter().with_clip_rect(ui.clip_rect());
    let radius = CornerRadius::same(4);
    painter.rect_filled(rect, radius, pal.surface_alt);
    painter.rect_stroke(
        rect.shrink(0.5),
        radius,
        Stroke::new(1.0, pal.hairline_soft),
        StrokeKind::Inside,
    );
    paint_icon(
        &painter,
        Rect::from_center_size(
            pos2(rect.min.x + 8.0 + 8.0, rect.center().y),
            Vec2::splat(16.0),
        ),
        icon,
        pal.muted,
        1.55,
    );
    let text_x = rect.min.x + 8.0 + 16.0 + 6.0;
    paint_truncated(
        &painter,
        pos2(text_x, rect.min.y + 5.0),
        text_w,
        title,
        title_font,
        pal.ink,
    );
    paint_truncated(
        &painter,
        pos2(text_x, rect.min.y + 22.0),
        text_w,
        caption,
        caption_font,
        pal.muted,
    );
    if let Some(tooltip) = remove_tooltip {
        let button_rect = Rect::from_min_size(
            pos2(rect.max.x - 2.0 - 30.0, rect.center().y - 15.0),
            Vec2::splat(30.0),
        );
        let mut child = ui.new_child(
            UiBuilder::new()
                .id_salt(("jpdf-attachment-remove", title))
                .max_rect(button_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        return icon_button(&mut child, pal, Icon::X, tooltip, false, true).clicked();
    }
    false
}

#[derive(Debug)]
enum ConversationPopoverAction {
    Open(String),
    NewChat,
    Rename(String, String),
    Delete(String),
    Close,
}

struct ConversationRowState {
    hovered: bool,
    open: bool,
    rename: bool,
    delete: bool,
}

fn move_conversation_highlight(
    current: Option<usize>,
    count: usize,
    delta: isize,
) -> Option<usize> {
    if count == 0 {
        return None;
    }
    match current {
        Some(index) => {
            let moved = (index as isize + delta).clamp(0, count as isize - 1);
            Some(moved as usize)
        }
        None => Some(if delta >= 0 { 0 } else { count - 1 }),
    }
}

fn pick_conversation_highlight<'a>(
    highlighted: Option<&'a str>,
    ids: &'a [String],
    current_id: &str,
    query_is_empty: bool,
) -> Option<&'a str> {
    if let Some(id) = highlighted
        && ids.iter().any(|candidate| candidate == id)
    {
        return Some(id);
    }
    if query_is_empty && let Some(id) = ids.iter().find(|id| id.as_str() == current_id) {
        return Some(id.as_str());
    }
    ids.first().map(String::as_str)
}

fn ensure_conversation_highlight(
    highlighted: &mut Option<String>,
    results: &[AiConversationSearchResult],
    current_id: &str,
    query_is_empty: bool,
) {
    let ids: Vec<String> = results
        .iter()
        .map(|result| result.record.id.clone())
        .collect();
    *highlighted =
        pick_conversation_highlight(highlighted.as_deref(), &ids, current_id, query_is_empty)
            .map(str::to_string);
}

/// Conversation history popover body: live title/full-text search field,
/// keyboard-navigable highlighted rows (Up/Down, Enter, Esc), current
/// conversation check mark, and aligned Rename/Delete icon columns. Kept as a
/// standalone helper so the composer footer can host the same panel.
fn conversations_popover_ui(
    ui: &mut Ui,
    pal: &Palette,
    storage: &Storage,
    book_path: &str,
    current_id: &str,
    state: &mut ConversationsPopoverState,
) -> Vec<ConversationPopoverAction> {
    let mut actions: Vec<ConversationPopoverAction> = Vec::new();
    ui.set_width(360.0);
    ui.spacing_mut().item_spacing.y = 6.0;
    let cache_valid = state.results.is_some()
        && state.cached_book == book_path
        && state.cached_query == state.query;
    if !cache_valid {
        state.results = Some(Rc::new(
            storage.ai_search_conversations(book_path, &state.query),
        ));
        state.cached_book = book_path.to_string();
        state.cached_query = state.query.clone();
    }
    let mut results = state.results.clone().unwrap_or_default();
    ensure_conversation_highlight(
        &mut state.highlighted,
        &results,
        current_id,
        state.query.trim().is_empty(),
    );

    let (move_up, move_down, enter, escape) = ui.input_mut(|input| {
        (
            input.consume_key(Modifiers::NONE, Key::ArrowUp),
            input.consume_key(Modifiers::NONE, Key::ArrowDown),
            input.consume_key(Modifiers::NONE, Key::Enter),
            input.consume_key(Modifiers::NONE, Key::Escape),
        )
    });
    if escape {
        actions.push(ConversationPopoverAction::Close);
    }
    if move_up || move_down {
        let current_index = state
            .highlighted
            .as_deref()
            .and_then(|id| results.iter().position(|result| result.record.id == id));
        if let Some(index) = move_conversation_highlight(
            current_index,
            results.len(),
            if move_down { 1 } else { -1 },
        ) {
            state.highlighted = results.get(index).map(|result| result.record.id.clone());
        }
    }
    if enter && let Some(id) = state.highlighted.clone() {
        actions.push(ConversationPopoverAction::Open(id));
    }

    let search_id = ui.scope_id().with("jpdf-conversation-search");
    let search_focused = ui.memory(|memory| memory.has_focus(search_id));
    let mut search_changed = false;
    Frame::NONE
        .fill(pal.input_bg)
        .stroke(Stroke::new(
            1.0,
            if search_focused {
                pal.accent
            } else {
                pal.hairline_soft
            },
        ))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 0))
        .show(ui, |ui| {
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), 30.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 7.0;
                    let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                    paint_icon(ui.painter(), icon_rect, Icon::Search, pal.muted, 1.6);
                    let clear_space = if state.query.is_empty() { 0.0 } else { 36.0 };
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut state.query)
                            .id(search_id)
                            .font(fonts::ui(12.5))
                            .text_color(pal.ink)
                            .hint_text(RichText::new("Search conversations").color(pal.muted))
                            .frame(Frame::NONE)
                            .align(Align2::LEFT_CENTER)
                            .desired_width((ui.available_width() - clear_space).max(40.0)),
                    );
                    if state.focus_search {
                        response.request_focus();
                        state.focus_search = false;
                    }
                    if response.changed() {
                        search_changed = true;
                    }
                    if !state.query.is_empty()
                        && icon_button(ui, pal, Icon::X, "Clear search", false, true).clicked()
                    {
                        state.query.clear();
                        state.highlighted = None;
                        search_changed = true;
                        response.request_focus();
                    }
                },
            );
        });
    if search_changed {
        state.highlighted = None;
        state.results = Some(Rc::new(
            storage.ai_search_conversations(book_path, &state.query),
        ));
        state.cached_book = book_path.to_string();
        state.cached_query = state.query.clone();
        results = state.results.clone().unwrap_or_default();
        ensure_conversation_highlight(
            &mut state.highlighted,
            &results,
            current_id,
            state.query.trim().is_empty(),
        );
    }

    if results.is_empty() {
        ui.add_space(2.0);
        let empty_text = if state.query.trim().is_empty() {
            "No conversations yet."
        } else {
            "No matching conversations."
        };
        ui.label(
            RichText::new(empty_text)
                .font(fonts::ui(12.5))
                .color(pal.muted),
        );
        ui.add_space(4.0);
    } else {
        let highlighted = state.highlighted.clone();
        let pointer_moved = ui.input(|input| input.pointer.delta() != Vec2::ZERO);
        let mut hovered_id: Option<String> = None;
        ScrollArea::vertical()
            .id_salt("jpdf-conversations-results")
            .max_height(360.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 2.0;
                for result in results.iter() {
                    let id = &result.record.id;
                    let current = id == current_id;
                    let is_highlighted = highlighted.as_deref() == Some(id.as_str());
                    let outcome = ui
                        .push_id(("jpdf-conversation-row", id.as_str()), |ui| {
                            conversation_row_ui(ui, pal, result, current, is_highlighted)
                        })
                        .inner;
                    if outcome.hovered {
                        hovered_id = Some(id.clone());
                    }
                    if outcome.delete {
                        actions.push(ConversationPopoverAction::Delete(id.clone()));
                    } else if outcome.rename {
                        actions.push(ConversationPopoverAction::Rename(
                            id.clone(),
                            result.record.title.clone(),
                        ));
                    } else if outcome.open {
                        state.highlighted = Some(id.clone());
                        actions.push(ConversationPopoverAction::Open(id.clone()));
                    }
                }
            });
        if pointer_moved && let Some(id) = hovered_id {
            state.highlighted = Some(id);
        }
    }

    ui.spacing_mut().item_spacing.y = 0.0;
    ui.add_space(2.0);
    menu_divider(ui, pal);
    if menu_item(ui, pal, Some(Icon::Plus), "New chat", None, None).clicked() {
        actions.push(ConversationPopoverAction::NewChat);
    }
    actions
}

fn conversation_row_ui(
    ui: &mut Ui,
    pal: &Palette,
    result: &AiConversationSearchResult,
    current: bool,
    highlighted: bool,
) -> ConversationRowState {
    let width = ui.available_width();
    let row_h = if result.snippet.is_some() { 46.0 } else { 32.0 };
    let (rect, row_resp) = ui.allocate_exact_size(vec2(width, row_h), Sense::click());
    let delete_rect = Rect::from_min_size(
        pos2(rect.max.x - 4.0 - 30.0, rect.center().y - 15.0),
        Vec2::splat(30.0),
    );
    let rename_rect = Rect::from_min_size(
        pos2(delete_rect.min.x - 2.0 - 30.0, rect.center().y - 15.0),
        Vec2::splat(30.0),
    );
    let pointer_on_icons = ui.input(|input| {
        input
            .pointer
            .hover_pos()
            .is_some_and(|pos| delete_rect.contains(pos) || rename_rect.contains(pos))
    });
    let row_hovered = row_resp.hovered() && !pointer_on_icons;
    let painter = ui.painter().with_clip_rect(ui.clip_rect());
    let radius = CornerRadius::same(4);
    if highlighted {
        painter.rect_filled(rect, radius, pal.accent_soft);
        painter.rect_stroke(
            rect.shrink(0.5),
            radius,
            Stroke::new(1.0, pal.accent_soft_border),
            StrokeKind::Inside,
        );
    } else if row_hovered {
        painter.rect_filled(rect, radius, pal.hover);
    }
    let title_x = rect.min.x + 28.0;
    let text_max = (rename_rect.min.x - 6.0 - title_x).max(20.0);
    if current {
        paint_icon(
            &painter,
            Rect::from_center_size(pos2(rect.min.x + 14.0, rect.center().y), Vec2::splat(13.0)),
            Icon::Check,
            pal.accent_text,
            1.75,
        );
    }
    let title_color = if highlighted || current {
        pal.accent_text
    } else {
        pal.ink
    };
    let title_font = if highlighted || current {
        fonts::ui_medium(12.5)
    } else {
        fonts::ui(12.5)
    };
    let title_y = if result.snippet.is_some() {
        rect.min.y + 5.0
    } else {
        rect.center().y - 8.5
    };
    paint_truncated(
        &painter,
        pos2(title_x, title_y),
        text_max,
        &result.record.title,
        title_font,
        title_color,
    );
    if let Some(snippet) = &result.snippet {
        paint_truncated(
            &painter,
            pos2(title_x, rect.min.y + 23.0),
            text_max,
            snippet,
            fonts::ui(11.5),
            pal.muted,
        );
    }
    if row_hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let mut delete_child = ui.new_child(
        UiBuilder::new()
            .id_salt("conversation-delete")
            .max_rect(delete_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let delete_resp = icon_button(
        &mut delete_child,
        pal,
        Icon::Trash,
        "Delete conversation",
        false,
        true,
    );
    let mut rename_child = ui.new_child(
        UiBuilder::new()
            .id_salt("conversation-rename")
            .max_rect(rename_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let rename_resp = icon_button(
        &mut rename_child,
        pal,
        Icon::PenLine,
        "Rename conversation",
        false,
        true,
    );
    let delete_clicked = delete_resp.clicked();
    let rename_clicked = rename_resp.clicked();
    let icon_clicked = delete_clicked || rename_clicked;
    let open = row_resp.clicked() && !icon_clicked && !pointer_on_icons;
    if row_hovered {
        let _ = row_resp.on_hover_text("Open conversation");
    }
    ConversationRowState {
        hovered: row_hovered,
        open,
        rename: rename_clicked,
        delete: delete_clicked,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{DocumentInfo, PageInfo};

    fn make_tab(zoom: ZoomMode, last_scale: f32) -> Tab {
        make_tab_with_pages(zoom, last_scale, 1)
    }

    fn make_tab_with_pages(zoom: ZoomMode, last_scale: f32, pages: usize) -> Tab {
        let book = BookRecord {
            id: 1,
            path: String::new(),
            title: "Test".to_string(),
            page_count: pages,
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
                pages
            ],
        };
        let doc = Rc::new(RefCell::new(Document::new(1, &book, info, Vec::new())));
        let mut viewer = Viewer::new(
            doc.clone(),
            ViewerConfig {
                zoom,
                layout: LayoutMode::Scroll,
                rotation: Rotation::ZERO,
                scroll_direction: ScrollDirection::Vertical,
                initial_page: 1,
            },
        );
        viewer.last_scale = last_scale;
        Tab {
            doc,
            viewer,
            robot: None,
        }
    }

    fn custom_scale(tab: &Tab) -> Option<f32> {
        match tab.viewer.zoom {
            ZoomMode::Custom(scale) => Some(scale),
            _ => None,
        }
    }

    #[test]
    fn unfocused_zoom_only_changes_visible_tabs() {
        let mut tabs = HashMap::new();
        tabs.insert(1, make_tab_with_pages(ZoomMode::Width, 1.0, 5));
        tabs.insert(2, make_tab_with_pages(ZoomMode::Width, 1.0, 5));
        tabs.insert(3, make_tab_with_pages(ZoomMode::Width, 1.0, 5));
        let visible = [1, 3];

        apply_viewer_action_to_tabs_scoped(
            &mut tabs,
            None,
            ViewerAction::Zoom(ZoomAction::ZoomIn),
            None,
            Some(&visible),
            None,
        );
        assert!(custom_scale(&tabs[&1]).is_some());
        assert!(custom_scale(&tabs[&3]).is_some());
        assert_eq!(tabs[&2].viewer.zoom, ZoomMode::Width);

        let zoomed = custom_scale(&tabs[&1]).unwrap();
        apply_zoom_factor_to_tabs_scoped(&mut tabs, None, Some(&[2]), 1.2, None);
        assert!((custom_scale(&tabs[&2]).unwrap() - 1.2).abs() < 1e-4);
        assert!((custom_scale(&tabs[&1]).unwrap() - zoomed).abs() < 1e-4);
        assert!((custom_scale(&tabs[&3]).unwrap() - zoomed).abs() < 1e-4);

        // A focused tab still targets only itself regardless of the visible list.
        apply_viewer_action_to_tabs_scoped(
            &mut tabs,
            Some(2),
            ViewerAction::Zoom(ZoomAction::ZoomIn),
            None,
            Some(&[1]),
            None,
        );
        assert!((custom_scale(&tabs[&2]).unwrap() - 1.44).abs() < 1e-4);
        assert!((custom_scale(&tabs[&1]).unwrap() - zoomed).abs() < 1e-4);
    }

    #[test]
    fn duplicate_ai_tab_shares_history_and_entries() {
        let record = AiConversationRecord {
            id: "conv_shared".to_string(),
            book_path: r"C:\Books\Math.pdf".to_string(),
            book_title: "Math".to_string(),
            title: "Chat".to_string(),
            provider: "chatgpt".to_string(),
            model: "gpt".to_string(),
            effort: String::new(),
            session_id: "ses_shared".to_string(),
            created_at: 1,
            updated_at: 1,
        };
        let tab = AiTab::from_record(
            &record,
            vec![serde_json::json!({"role": "user", "content": "Hello"})],
        );
        let duplicate = tab.duplicate();
        assert!(Arc::ptr_eq(&tab.history, &duplicate.history));
        assert!(Arc::ptr_eq(&tab.entries, &duplicate.entries));
        assert_eq!(tab.conversation_id, duplicate.conversation_id);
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
    fn view_actions_apply_to_focused_tab_or_all_tabs_when_unfocused() {
        let mut tabs = HashMap::new();
        tabs.insert(1, make_tab_with_pages(ZoomMode::Width, 1.0, 11));
        tabs.insert(2, make_tab_with_pages(ZoomMode::Width, 1.0, 5));

        // Focused: only tab 1 changes.
        apply_viewer_action_to_tabs(&mut tabs, Some(1), ViewerAction::Rotate(90));
        apply_viewer_action_to_tabs(&mut tabs, Some(1), ViewerAction::Layout(LayoutMode::Paged));
        apply_viewer_action_to_tabs(&mut tabs, Some(1), ViewerAction::GoToProgress(0.5));
        assert_eq!(tabs[&1].viewer.rotation, Rotation::from_degrees(90));
        assert_eq!(tabs[&1].viewer.layout, LayoutMode::Paged);
        assert_eq!(tabs[&1].viewer.page, 6);
        assert_eq!(tabs[&2].viewer.rotation, Rotation::ZERO);
        assert_eq!(tabs[&2].viewer.layout, LayoutMode::Scroll);
        assert_eq!(tabs[&2].viewer.page, 1);

        // Unfocused: rotation, layout, tool/colour and percentage hit all tabs.
        apply_viewer_action_to_tabs(&mut tabs, None, ViewerAction::Rotate(90));
        apply_viewer_action_to_tabs(&mut tabs, None, ViewerAction::Layout(LayoutMode::Paged));
        apply_viewer_action_to_tabs(&mut tabs, None, ViewerAction::Tool(Tool::Marker));
        apply_viewer_action_to_tabs(&mut tabs, None, ViewerAction::PenColor(MarkColor::Blue));
        apply_viewer_action_to_tabs(&mut tabs, None, ViewerAction::GoToProgress(0.5));
        assert_eq!(tabs[&1].viewer.rotation, Rotation::from_degrees(180));
        assert_eq!(tabs[&2].viewer.rotation, Rotation::from_degrees(90));
        assert_eq!(tabs[&2].viewer.layout, LayoutMode::Paged);
        assert_eq!(tabs[&2].viewer.tool, Tool::Marker);
        assert_eq!(tabs[&2].viewer.pen_color, MarkColor::Blue);
        assert_eq!(tabs[&1].viewer.page, 6);
        assert_eq!(tabs[&2].viewer.page, 3);

        // Mixed tools converge on the clicked tool; clicking it again toggles all off.
        tabs.get_mut(&1).unwrap().viewer.set_tool(Tool::Note);
        apply_viewer_action_to_tabs(&mut tabs, None, ViewerAction::Tool(Tool::Marker));
        assert_eq!(tabs[&1].viewer.tool, Tool::Marker);
        assert_eq!(tabs[&2].viewer.tool, Tool::Marker);
        apply_viewer_action_to_tabs(&mut tabs, None, ViewerAction::Tool(Tool::Marker));
        assert_eq!(tabs[&1].viewer.tool, Tool::Select);
        assert_eq!(tabs[&2].viewer.tool, Tool::Select);
        // Focused path toggles the active tool off on a second press too.
        apply_viewer_action_to_tabs(&mut tabs, Some(1), ViewerAction::Tool(Tool::Marker));
        assert_eq!(tabs[&1].viewer.tool, Tool::Marker);
        assert_eq!(tabs[&2].viewer.tool, Tool::Select);
        apply_viewer_action_to_tabs(&mut tabs, Some(1), ViewerAction::Tool(Tool::Marker));
        assert_eq!(tabs[&1].viewer.tool, Tool::Select);
    }

    #[test]
    fn scroll_direction_is_scoped_and_undoes_as_a_layout_action() {
        let mut tabs = HashMap::new();
        tabs.insert(1, make_tab_with_pages(ZoomMode::Width, 1.0, 5));
        tabs.insert(2, make_tab_with_pages(ZoomMode::Width, 1.0, 5));
        let history = Rc::new(RefCell::new(History::new(UndoCategories::default())));
        let mut workspace = Workspace::new();
        workspace.set_root_pane(1, 1);
        workspace.set_active_pane(1);
        let mut zoom_focus = None;

        // Focused: only that tab flips and undo restores it.
        apply_viewer_action_to_tabs_scoped(
            &mut tabs,
            Some(1),
            ViewerAction::ScrollDirection(ScrollDirection::Horizontal),
            None,
            None,
            Some(&history),
        );
        assert_eq!(
            tabs[&1].viewer.scroll_direction,
            ScrollDirection::Horizontal
        );
        assert_eq!(tabs[&2].viewer.scroll_direction, ScrollDirection::Vertical);
        assert!(undo_history(
            &history,
            &mut tabs,
            &mut workspace,
            &mut zoom_focus,
            None
        ));
        assert_eq!(tabs[&1].viewer.scroll_direction, ScrollDirection::Vertical);

        // Unfocused: applies to every open tab and undoes on the same set.
        apply_viewer_action_to_tabs_scoped(
            &mut tabs,
            None,
            ViewerAction::ScrollDirection(ScrollDirection::Horizontal),
            None,
            None,
            Some(&history),
        );
        assert_eq!(
            tabs[&1].viewer.scroll_direction,
            ScrollDirection::Horizontal
        );
        assert_eq!(
            tabs[&2].viewer.scroll_direction,
            ScrollDirection::Horizontal
        );
        assert!(undo_history(
            &history,
            &mut tabs,
            &mut workspace,
            &mut zoom_focus,
            None
        ));
        assert_eq!(tabs[&1].viewer.scroll_direction, ScrollDirection::Vertical);
        assert_eq!(tabs[&2].viewer.scroll_direction, ScrollDirection::Vertical);

        // Turning off the Layout category stops recording direction changes.
        let gated = Rc::new(RefCell::new(History::new(UndoCategories::default())));
        let mut categories = UndoCategories::default();
        categories.set(UndoCategory::Layout, false);
        gated.borrow_mut().set_categories(categories);
        apply_viewer_action_to_tabs_scoped(
            &mut tabs,
            Some(1),
            ViewerAction::ScrollDirection(ScrollDirection::Horizontal),
            None,
            None,
            Some(&gated),
        );
        assert_eq!(
            tabs[&1].viewer.scroll_direction,
            ScrollDirection::Horizontal
        );
        assert!(!gated.borrow().can_undo());

        // Picking a direction from the split menu activates Scroll as one undo step.
        let split_history = Rc::new(RefCell::new(History::new(UndoCategories::default())));
        tabs.get_mut(&1)
            .unwrap()
            .viewer
            .set_layout(LayoutMode::Paged);
        tabs.get_mut(&1)
            .unwrap()
            .viewer
            .set_scroll_direction(ScrollDirection::Vertical);
        apply_viewer_action_to_tabs_scoped(
            &mut tabs,
            Some(1),
            ViewerAction::ScrollDirection(ScrollDirection::Horizontal),
            None,
            None,
            Some(&split_history),
        );
        assert_eq!(tabs[&1].viewer.layout, LayoutMode::Scroll);
        assert_eq!(
            tabs[&1].viewer.scroll_direction,
            ScrollDirection::Horizontal
        );
        assert!(undo_history(
            &split_history,
            &mut tabs,
            &mut workspace,
            &mut zoom_focus,
            None
        ));
        assert_eq!(tabs[&1].viewer.layout, LayoutMode::Paged);
        assert_eq!(tabs[&1].viewer.scroll_direction, ScrollDirection::Vertical);
    }

    #[test]
    fn selecting_a_mark_moves_all_tabs_of_its_document_when_unfocused() {
        // Focused tab: only that tab jumps to and focuses the mark.
        let first = make_tab_with_pages(ZoomMode::Width, 1.0, 5);
        let shared_doc = first.doc.clone();
        shared_doc.borrow_mut().bookmark_page(3, true, false);
        let mark_id = shared_doc.borrow().annotations[0].id.clone();
        let second = Tab {
            doc: shared_doc.clone(),
            viewer: Viewer::new(
                shared_doc.clone(),
                ViewerConfig {
                    zoom: ZoomMode::Width,
                    layout: LayoutMode::Scroll,
                    rotation: Rotation::ZERO,
                    scroll_direction: ScrollDirection::Vertical,
                    initial_page: 1,
                },
            ),
            robot: None,
        };
        let other = make_tab_with_pages(ZoomMode::Width, 1.0, 5);
        let mut tabs = HashMap::new();
        tabs.insert(1, first);
        tabs.insert(2, second);
        tabs.insert(3, other);
        apply_focus_annotation_to_tabs(&mut tabs, &shared_doc, Some(1), &mark_id, None);
        assert_eq!(tabs[&1].viewer.page, 3);
        assert_eq!(tabs[&1].viewer.focused_id(), Some(mark_id.as_str()));
        assert_eq!(tabs[&2].viewer.page, 1);
        assert_eq!(tabs[&2].viewer.focused_id(), None);
        assert_eq!(tabs[&3].viewer.page, 1);
        assert_eq!(tabs[&3].viewer.focused_id(), None);

        // No focused tab: every tab of the mark's document moves to it and
        // pulses; tabs on other documents are skipped.
        let first = make_tab_with_pages(ZoomMode::Width, 1.0, 5);
        let shared_doc = first.doc.clone();
        shared_doc.borrow_mut().bookmark_page(3, true, false);
        let mark_id = shared_doc.borrow().annotations[0].id.clone();
        let second = Tab {
            doc: shared_doc.clone(),
            viewer: Viewer::new(
                shared_doc.clone(),
                ViewerConfig {
                    zoom: ZoomMode::Width,
                    layout: LayoutMode::Scroll,
                    rotation: Rotation::ZERO,
                    scroll_direction: ScrollDirection::Vertical,
                    initial_page: 1,
                },
            ),
            robot: None,
        };
        let other = make_tab_with_pages(ZoomMode::Width, 1.0, 5);
        let mut tabs = HashMap::new();
        tabs.insert(1, first);
        tabs.insert(2, second);
        tabs.insert(3, other);
        apply_focus_annotation_to_tabs(&mut tabs, &shared_doc, None, &mark_id, None);
        assert_eq!(tabs[&1].viewer.page, 3);
        assert_eq!(tabs[&2].viewer.page, 3);
        assert_eq!(tabs[&1].viewer.focused_id(), Some(mark_id.as_str()));
        assert_eq!(tabs[&2].viewer.focused_id(), Some(mark_id.as_str()));
        assert_eq!(tabs[&3].viewer.page, 1);
        assert_eq!(tabs[&3].viewer.focused_id(), None);
    }

    #[test]
    fn history_undoes_scoped_all_tab_actions_and_tab_selection_in_order() {
        let first = make_tab_with_pages(ZoomMode::Width, 1.0, 5);
        first.doc.borrow_mut().main_tab = Some(1);
        let doc = first.doc.clone();
        let second = Tab {
            doc: doc.clone(),
            viewer: Viewer::new(
                doc.clone(),
                ViewerConfig {
                    zoom: ZoomMode::Width,
                    layout: LayoutMode::Scroll,
                    rotation: Rotation::ZERO,
                    scroll_direction: ScrollDirection::Vertical,
                    initial_page: 1,
                },
            ),
            robot: None,
        };
        let mut tabs = HashMap::new();
        tabs.insert(1, first);
        tabs.insert(2, second);
        let history = Rc::new(RefCell::new(History::new(UndoCategories::default())));

        // Two continuous all-tab wheel zoom frames merge into one undo step.
        apply_zoom_factor_to_tabs_scoped(&mut tabs, None, None, 1.2, Some(&history));
        apply_zoom_factor_to_tabs_scoped(&mut tabs, None, None, 1.2, Some(&history));
        let all_zoomed = custom_scale(&tabs[&1]).unwrap();
        assert!((all_zoomed - 1.44).abs() < 1e-4);
        assert!((custom_scale(&tabs[&2]).unwrap() - all_zoomed).abs() < 1e-4);

        // All-tab navigation on the displayed main tab's document.
        apply_viewer_action_to_tabs_scoped(
            &mut tabs,
            None,
            ViewerAction::NextPage,
            Some(&doc),
            None,
            Some(&history),
        );
        assert_eq!(tabs[&1].viewer.page, 2);
        assert_eq!(tabs[&2].viewer.page, 2);

        // Clicking a tab is recorded as a selection step.
        let mut workspace = Workspace::new();
        workspace.set_root_pane(1, 1);
        workspace.add_tab(1, 2, None);
        workspace.set_active_tab(1, 1);
        workspace.set_active_pane(1);
        let mut zoom_focus = None;
        let before = SelectionSnapshot::capture(&workspace, zoom_focus, None);
        workspace.set_active_tab(1, 2);
        zoom_focus = Some(2);
        let after = SelectionSnapshot::capture(&workspace, zoom_focus, None);
        history.borrow_mut().record_selection(before, after);

        // Focused zoom only changes tab 2.
        apply_viewer_action_to_tabs_scoped(
            &mut tabs,
            Some(2),
            ViewerAction::Zoom(ZoomAction::ZoomIn),
            Some(&doc),
            None,
            Some(&history),
        );
        let tab2_zoomed = custom_scale(&tabs[&2]).unwrap();
        assert!(tab2_zoomed > all_zoomed + 0.01);
        assert!((custom_scale(&tabs[&1]).unwrap() - all_zoomed).abs() < 1e-4);

        // Undo: single-tab zoom → selection → all-tab navigation → all-tab zoom.
        assert!(undo_history(
            &history,
            &mut tabs,
            &mut workspace,
            &mut zoom_focus,
            None
        ));
        assert!((custom_scale(&tabs[&2]).unwrap() - all_zoomed).abs() < 1e-4);
        assert_eq!(zoom_focus, Some(2));
        assert_eq!(workspace.active_tab(), Some(2));

        assert!(undo_history(
            &history,
            &mut tabs,
            &mut workspace,
            &mut zoom_focus,
            None
        ));
        assert_eq!(zoom_focus, None);
        assert_eq!(workspace.active_tab(), Some(1));

        assert!(undo_history(
            &history,
            &mut tabs,
            &mut workspace,
            &mut zoom_focus,
            None
        ));
        assert_eq!(tabs[&1].viewer.page, 1);
        assert_eq!(tabs[&2].viewer.page, 1);

        assert!(undo_history(
            &history,
            &mut tabs,
            &mut workspace,
            &mut zoom_focus,
            None
        ));
        assert_eq!(tabs[&1].viewer.zoom, ZoomMode::Width);
        assert_eq!(tabs[&2].viewer.zoom, ZoomMode::Width);
        assert!(!history.borrow().can_undo());

        // Redo replays the same sequence in order.
        assert!(redo_history(
            &history,
            &mut tabs,
            &mut workspace,
            &mut zoom_focus,
            None
        ));
        assert!((custom_scale(&tabs[&1]).unwrap() - all_zoomed).abs() < 1e-4);
        assert!((custom_scale(&tabs[&2]).unwrap() - all_zoomed).abs() < 1e-4);
        assert!(redo_history(
            &history,
            &mut tabs,
            &mut workspace,
            &mut zoom_focus,
            None
        ));
        assert_eq!(tabs[&1].viewer.page, 2);
        assert_eq!(tabs[&2].viewer.page, 2);
        assert!(redo_history(
            &history,
            &mut tabs,
            &mut workspace,
            &mut zoom_focus,
            None
        ));
        assert_eq!(zoom_focus, Some(2));
        assert_eq!(workspace.active_tab(), Some(2));
        assert!(redo_history(
            &history,
            &mut tabs,
            &mut workspace,
            &mut zoom_focus,
            None
        ));
        assert!((custom_scale(&tabs[&2]).unwrap() - tab2_zoomed).abs() < 1e-4);
        assert!((custom_scale(&tabs[&1]).unwrap() - all_zoomed).abs() < 1e-4);
        assert!(!history.borrow().can_redo());
    }

    #[test]
    fn navigation_when_unfocused_only_targets_the_displayed_main_tab_document() {
        let a1 = make_tab_with_pages(ZoomMode::Width, 1.0, 5);
        a1.doc.borrow_mut().main_tab = Some(1);
        let a_doc = a1.doc.clone();
        let a2 = Tab {
            doc: a_doc.clone(),
            viewer: Viewer::new(
                a_doc.clone(),
                ViewerConfig {
                    zoom: ZoomMode::Width,
                    layout: LayoutMode::Scroll,
                    rotation: Rotation::ZERO,
                    scroll_direction: ScrollDirection::Vertical,
                    initial_page: 1,
                },
            ),
            robot: None,
        };
        let b1 = make_tab_with_pages(ZoomMode::Width, 1.0, 5);
        b1.doc.borrow_mut().main_tab = Some(3);
        let mut tabs = HashMap::new();
        tabs.insert(1, a1);
        tabs.insert(2, a2);
        tabs.insert(3, b1);
        assert_eq!(display_tab_id(&tabs, 2, None), 1);
        assert_eq!(display_tab_id(&tabs, 2, Some(2)), 2);

        // Unfocused navigation moves every tab of doc A (main + side) only.
        apply_viewer_action_to_tabs_scoped(
            &mut tabs,
            None,
            ViewerAction::GoToPage(4),
            Some(&a_doc),
            None,
            None,
        );
        assert_eq!(tabs[&1].viewer.page, 4);
        assert_eq!(tabs[&2].viewer.page, 4);
        assert_eq!(tabs[&3].viewer.page, 1);
        apply_viewer_action_to_tabs_scoped(
            &mut tabs,
            None,
            ViewerAction::NextPage,
            Some(&a_doc),
            None,
            None,
        );
        assert_eq!(tabs[&1].viewer.page, 5);
        assert_eq!(tabs[&2].viewer.page, 5);
        assert_eq!(tabs[&3].viewer.page, 1);

        // Explicitly focusing another document's tab navigates only that tab.
        apply_viewer_action_to_tabs_scoped(
            &mut tabs,
            Some(3),
            ViewerAction::NextPage,
            Some(&a_doc),
            None,
            None,
        );
        assert_eq!(tabs[&3].viewer.page, 2);
        assert_eq!(tabs[&1].viewer.page, 5);
        assert_eq!(tabs[&2].viewer.page, 5);
    }

    #[test]
    fn pending_zoom_gesture_closes_and_categories_gate_recording() {
        use crate::model::AnnotationKind;

        let first = make_tab_with_pages(ZoomMode::Width, 1.0, 5);
        first.doc.borrow_mut().main_tab = Some(1);
        let doc = first.doc.clone();
        let history = Rc::new(RefCell::new(History::new(UndoCategories::default())));
        doc.borrow_mut()
            .attach_history(history.clone(), Rc::downgrade(&doc));
        let mut tabs = HashMap::new();
        tabs.insert(1, first);
        let mut workspace = Workspace::new();
        workspace.set_root_pane(1, 1);
        workspace.set_active_pane(1);
        let mut zoom_focus = None;

        // Closing the pending gesture splits two wheel bursts into two steps.
        apply_zoom_factor_to_tabs_scoped(&mut tabs, Some(1), None, 1.2, Some(&history));
        apply_zoom_factor_to_tabs_scoped(&mut tabs, Some(1), None, 1.2, Some(&history));
        history.borrow_mut().close_pending();
        apply_zoom_factor_to_tabs_scoped(&mut tabs, Some(1), None, 1.2, Some(&history));
        assert!(undo_history(
            &history,
            &mut tabs,
            &mut workspace,
            &mut zoom_focus,
            None
        ));
        assert!((custom_scale(&tabs[&1]).unwrap() - 1.44).abs() < 1e-4);
        assert!(undo_history(
            &history,
            &mut tabs,
            &mut workspace,
            &mut zoom_focus,
            None
        ));
        assert_eq!(tabs[&1].viewer.zoom, ZoomMode::Width);

        // Shared mark edits record and undo through the same history.
        let added = tabs[&1].doc.borrow_mut().add_annotation(Annotation {
            id: "m1".into(),
            page: 2,
            color: MarkColor::Yellow,
            kind: AnnotationKind::Note {
                x: 0.2,
                y: 0.2,
                text: "Note".into(),
            },
        });
        assert!(added);
        assert!(undo_history(
            &history,
            &mut tabs,
            &mut workspace,
            &mut zoom_focus,
            None
        ));
        assert!(
            !tabs[&1]
                .doc
                .borrow()
                .annotations
                .iter()
                .any(|ann| ann.id == "m1")
        );
        assert!(redo_history(
            &history,
            &mut tabs,
            &mut workspace,
            &mut zoom_focus,
            None
        ));
        assert!(
            tabs[&1]
                .doc
                .borrow()
                .annotations
                .iter()
                .any(|ann| ann.id == "m1")
        );

        // Disabling categories stops recording them and prunes existing ones.
        let mut categories = UndoCategories::default();
        categories.set(UndoCategory::Zoom, false);
        categories.set(UndoCategory::Marks, false);
        let gated = Rc::new(RefCell::new(History::new(categories)));
        let tab = make_tab_with_pages(ZoomMode::Width, 1.0, 5);
        tab.doc
            .borrow_mut()
            .attach_history(gated.clone(), Rc::downgrade(&tab.doc));
        let mut tabs = HashMap::new();
        tabs.insert(1, tab);
        apply_zoom_factor_to_tabs_scoped(&mut tabs, Some(1), None, 1.2, Some(&gated));
        assert!(!gated.borrow().can_undo());
        tabs[&1].doc.borrow_mut().bookmark_page(2, true, false);
        assert!(!gated.borrow().can_undo());
        apply_viewer_action_to_tabs_scoped(
            &mut tabs,
            Some(1),
            ViewerAction::NextPage,
            None,
            None,
            Some(&gated),
        );
        assert!(gated.borrow().can_undo());
        let before = SelectionSnapshot::capture(&workspace, zoom_focus, None);
        let after = SelectionSnapshot::capture(&workspace, Some(1), None);
        gated.borrow_mut().record_selection(before, after);
        zoom_focus = Some(1);
        assert!(gated.borrow().can_undo());
        let mut no_nav = categories;
        no_nav.set(UndoCategory::Navigation, false);
        gated.borrow_mut().set_categories(no_nav);
        // Only the selection entry remains.
        assert!(undo_history(
            &gated,
            &mut tabs,
            &mut workspace,
            &mut zoom_focus,
            None
        ));
        assert_eq!(zoom_focus, None);
        assert!(!gated.borrow().can_undo());
    }

    #[test]
    fn window_action_focus_scopes_to_the_input_window() {
        // Main workspace has tab 10; pop-out holds tab 20.
        let mut ws = Workspace::new();
        ws.set_root_pane(1, 10);
        assert_eq!(main_action_focus(&ws, None), None);
        assert_eq!(main_action_focus(&ws, Some(10)), Some(10));
        assert_eq!(main_action_focus(&ws, Some(20)), Some(10));
        let popout = Popout::new(7, vec![20], Some(20), 0.0, 0.0, 640.0, 480.0);
        assert_eq!(popout_action_focus(&popout, None), None);
        assert_eq!(popout_action_focus(&popout, Some(20)), Some(20));
        assert_eq!(popout_action_focus(&popout, Some(10)), Some(20));
    }

    #[test]
    fn folder_insertion_index_maps_grid_gaps_and_rows() {
        let geom = |x: f32, y: f32| {
            let cell = Rect::from_min_size(pos2(x, y), vec2(168.0, 150.0));
            let visual = Rect::from_min_size(pos2(x + 18.0, y + 20.0), vec2(132.0, 108.0));
            FolderGeom {
                path: PathBuf::from(format!("folder-{x}-{y}")),
                cell,
                visual,
                managed: false,
            }
        };
        // Row 0: columns 0..3; row 1: columns 0..2.
        let row0 = [geom(100.0, 100.0), geom(296.0, 100.0), geom(492.0, 100.0)];
        let row1 = [geom(100.0, 280.0), geom(296.0, 280.0)];
        let cards: Vec<&FolderGeom> = row0.iter().chain(row1.iter()).collect();
        assert_eq!(folder_insertion_index(&cards, pos2(90.0, 150.0)), 0);
        assert_eq!(folder_insertion_index(&cards, pos2(282.0, 150.0)), 1);
        assert_eq!(folder_insertion_index(&cards, pos2(478.0, 150.0)), 2);
        assert_eq!(folder_insertion_index(&cards, pos2(700.0, 150.0)), 3);
        // Vertical gap between rows follows the next row's column.
        assert_eq!(folder_insertion_index(&cards, pos2(90.0, 265.0)), 3);
        assert_eq!(folder_insertion_index(&cards, pos2(282.0, 265.0)), 4);
        assert_eq!(folder_insertion_index(&cards, pos2(600.0, 500.0)), 5);
        assert_eq!(folder_insertion_index(&[], pos2(0.0, 0.0)), 0);
    }

    #[test]
    fn breadcrumb_slots_hide_root_and_keep_trailing_folders() {
        // Two folders fit fully; indices are nav indices starting at 1.
        assert_eq!(
            breadcrumb_slots(&[40.0, 60.0], 12.0, 16.0, 200.0),
            vec![(Some(1), 40.0), (Some(2), 60.0)]
        );
        // Overlong trail: leading ellipsis + trailing folders.
        assert_eq!(
            breadcrumb_slots(&[100.0, 40.0, 80.0], 12.0, 16.0, 200.0),
            vec![(None, 12.0), (Some(2), 40.0), (Some(3), 80.0)]
        );
        // Even "… › current" doesn't fit: only the current folder remains.
        assert_eq!(
            breadcrumb_slots(&[100.0, 40.0, 80.0], 12.0, 16.0, 60.0),
            vec![(Some(3), 80.0)]
        );
        // Single folder never shows an ellipsis.
        assert_eq!(
            breadcrumb_slots(&[70.0], 12.0, 16.0, 40.0),
            vec![(Some(1), 70.0)]
        );
    }

    #[test]
    fn drag_hover_crumb_latch_waits_until_leaving_the_crumb_row() {
        let row = Rect::from_min_size(pos2(232.0, 52.0), vec2(940.0, 32.0));
        let inside = pos2(270.0, 66.0);
        let moved_inside = pos2(320.0, 74.0);
        let outside = pos2(270.0, 110.0);
        // Moving around inside the row stays latched after a navigation fires.
        assert_eq!(
            drag_crumb_pointer(Some(inside), true, true, row),
            (None, true)
        );
        assert_eq!(
            drag_crumb_pointer(Some(moved_inside), true, true, row),
            (None, true)
        );
        // Leaving the row re-arms drag-hover navigation.
        assert_eq!(
            drag_crumb_pointer(Some(outside), true, true, row),
            (Some(outside), false)
        );
        assert_eq!(
            drag_crumb_pointer(Some(inside), true, false, row),
            (Some(inside), false)
        );
        // Releasing the drag clears the latch.
        assert_eq!(
            drag_crumb_pointer(Some(inside), false, true, row),
            (None, false)
        );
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

    #[test]
    fn remap_workspace_keeps_splits_popouts_and_ratios() {
        let mut saved = Workspace::new();
        saved.set_root_pane(1, 10);
        saved.add_tab(1, 11, None);
        saved.split_pane(1, DropZone::Right, 2).unwrap();
        saved.add_tab(2, 12, None);
        assert!(saved.set_ratio(&[], 0.35));
        assert!(saved.popout_tab(11, 7, 40.0, 50.0, 640.0, 480.0));
        saved.set_active_pane(2);

        let mut tab_map = HashMap::new();
        tab_map.insert(10, 100);
        tab_map.insert(11, 101);
        tab_map.insert(12, 102);
        let mut next_pane = 5;
        let mut next_popout = 9;
        let remapped = remap_workspace(&saved, &tab_map, &mut next_pane, &mut next_popout);
        assert_eq!(next_pane, 7);
        assert_eq!(next_popout, 10);
        assert_eq!(remapped.ratio_at(&[]), Some(0.35));
        assert_eq!(remapped.active_pane(), Some(6));
        assert_eq!(remapped.pane(5).unwrap().tabs, vec![100]);
        assert_eq!(remapped.pane(6).unwrap().tabs, vec![102]);
        assert_eq!(remapped.popouts.len(), 1);
        let popout = &remapped.popouts[0];
        assert_eq!(popout.id, 9);
        assert_eq!(popout.tabs, vec![101]);
        assert_eq!(
            (popout.x, popout.y, popout.width, popout.height),
            (40.0, 50.0, 640.0, 480.0)
        );
    }

    #[test]
    fn library_click_selection_matches_explorer_modifiers() {
        let order: Vec<PathBuf> = ["A", "B", "C", "D"].iter().map(PathBuf::from).collect();
        let mut selected = HashSet::new();
        let mut anchor = None;

        library_apply_click_selection(&mut selected, &mut anchor, &order, &order[0], false, false);
        assert_eq!(selected, HashSet::from([order[0].clone()]));
        assert_eq!(anchor, Some(order[0].clone()));

        // Shift+click selects the inclusive range from the anchor.
        library_apply_click_selection(&mut selected, &mut anchor, &order, &order[2], false, true);
        assert_eq!(
            selected,
            HashSet::from([order[0].clone(), order[1].clone(), order[2].clone()])
        );
        assert_eq!(anchor, Some(order[0].clone()));

        // Plain click collapses the selection and moves the anchor.
        library_apply_click_selection(&mut selected, &mut anchor, &order, &order[3], false, false);
        assert_eq!(selected, HashSet::from([order[3].clone()]));
        assert_eq!(anchor, Some(order[3].clone()));

        // Shift+click backwards selects the range above the anchor.
        library_apply_click_selection(&mut selected, &mut anchor, &order, &order[1], false, true);
        assert_eq!(
            selected,
            HashSet::from([order[1].clone(), order[2].clone(), order[3].clone()])
        );

        // Ctrl+click toggles single items and moves the anchor; Ctrl+Shift adds
        // a range to the existing selection without clearing it.
        library_apply_click_selection(&mut selected, &mut anchor, &order, &order[0], true, false);
        assert_eq!(
            selected,
            HashSet::from([
                order[0].clone(),
                order[1].clone(),
                order[2].clone(),
                order[3].clone()
            ])
        );
        library_apply_click_selection(&mut selected, &mut anchor, &order, &order[3], true, false);
        assert_eq!(
            selected,
            HashSet::from([order[0].clone(), order[1].clone(), order[2].clone()])
        );
        assert_eq!(anchor, Some(order[3].clone()));
        library_apply_click_selection(&mut selected, &mut anchor, &order, &order[3], true, false);
        assert_eq!(anchor, Some(order[3].clone()));
        assert_eq!(selected.len(), 4);

        selected.clear();
        anchor = None;
        library_apply_click_selection(&mut selected, &mut anchor, &order, &order[0], false, false);
        library_apply_click_selection(&mut selected, &mut anchor, &order, &order[2], true, false);
        assert_eq!(
            selected,
            HashSet::from([order[0].clone(), order[2].clone()])
        );
        library_apply_click_selection(&mut selected, &mut anchor, &order, &order[3], true, true);
        assert_eq!(
            selected,
            HashSet::from([order[0].clone(), order[2].clone(), order[3].clone()])
        );
    }

    #[test]
    fn library_marquee_selects_intersecting_cards_and_keeps_base() {
        let card = |name: &str, min: Pos2, max: Pos2| LibraryCardGeom {
            path: PathBuf::from(name),
            cell: Rect::from_min_max(min, max),
            is_dir: false,
            folder_target: PathBuf::new(),
            managed: false,
            missing: false,
        };
        let cards = vec![
            card("A", pos2(0.0, 0.0), pos2(100.0, 100.0)),
            card("B", pos2(120.0, 0.0), pos2(220.0, 100.0)),
            card("C", pos2(300.0, 0.0), pos2(400.0, 100.0)),
        ];
        let base = HashSet::from([PathBuf::from("Z")]);
        let selected = library_marquee_selection(
            &base,
            Rect::from_min_max(pos2(50.0, 50.0), pos2(150.0, 150.0)),
            &cards,
        );
        assert_eq!(
            selected,
            HashSet::from([PathBuf::from("Z"), PathBuf::from("A"), PathBuf::from("B")])
        );
        let none = library_marquee_selection(
            &HashSet::new(),
            Rect::from_min_max(pos2(230.0, 200.0), pos2(290.0, 260.0)),
            &cards,
        );
        assert!(none.is_empty());
    }

    #[test]
    fn library_selection_actions_respect_item_eligibility() {
        let item = |name: &str, is_dir: bool, managed: bool, shortcut: bool| LibrarySelectionItem {
            path: PathBuf::from(name),
            name: name.to_string(),
            target: PathBuf::from(name),
            is_dir,
            shortcut,
            missing: false,
            managed,
            book_key: crate::storage::normalize_path(Path::new(name)),
            nav: None,
        };
        let folder = item("Alpha", true, false, false);
        let book = item("Book.pdf", false, false, false);
        let recents = item("Recents", true, true, false);

        assert!(library_delete_dialog_for_items(&[]).is_none());
        assert!(library_delete_dialog_for_items(std::slice::from_ref(&recents)).is_none());
        assert!(library_delete_dialog_for_items(&[book.clone(), recents]).is_none());
        assert!(matches!(
            library_delete_dialog_for_items(std::slice::from_ref(&folder)),
            Some(LibraryDialog::ConfirmDeleteFolder { .. })
        ));
        assert!(matches!(
            library_delete_dialog_for_items(std::slice::from_ref(&book)),
            Some(LibraryDialog::ConfirmDeleteBook { .. })
        ));
        match library_delete_dialog_for_items(&[folder, book]) {
            Some(LibraryDialog::ConfirmDeleteSelection { items }) => assert_eq!(items.len(), 2),
            _ => panic!("expected multi-selection delete dialog"),
        }

        let recents_path = library::recents_dir();
        assert!(!library_context_menu_available(&HashSet::new()));
        assert!(library_context_menu_available(&HashSet::from([
            recents_path.clone()
        ])));
        assert!(!library_context_menu_available(&HashSet::from([
            PathBuf::from("Book.pdf"),
            recents_path.clone(),
        ])));
        assert!(library_context_menu_available(&HashSet::from([
            PathBuf::from("Book.pdf"),
            PathBuf::from("Alpha"),
        ])));

        let entry = |name: &str, is_dir: bool, missing: bool| LibraryEntry {
            name: name.to_string(),
            path: PathBuf::from(name),
            target: PathBuf::from(name),
            key: crate::storage::normalize_path(Path::new(name)),
            is_dir,
            shortcut: false,
            missing,
        };
        assert!(library_entry_can_drag(
            &entry("Book.pdf", false, false),
            false
        ));
        assert!(!library_entry_can_drag(
            &entry("Book.pdf", false, false),
            true
        ));
        assert!(!library_entry_can_drag(
            &entry("Book.pdf", false, true),
            false
        ));
        assert!(library_entry_can_drag(&entry("Alpha", true, false), false));
        let recents_entry = LibraryEntry {
            name: "Recents".to_string(),
            path: recents_path.clone(),
            target: recents_path.clone(),
            key: crate::storage::normalize_path(&recents_path),
            is_dir: true,
            shortcut: false,
            missing: false,
        };
        assert!(!library_entry_can_drag(&recents_entry, false));
    }

    #[test]
    fn folder_names_reject_windows_reserved_devices() {
        for name in [
            "CON", "con.txt", "PRN", "AUX.log", "NUL", "COM1", "lpt9.pdf",
        ] {
            assert!(
                valid_folder_name(name).is_err(),
                "{name} should be rejected"
            );
        }
        assert_eq!(valid_folder_name("Studio Notes").unwrap(), "Studio Notes");
        assert_eq!(valid_folder_name("COM10").unwrap(), "COM10");
    }

    fn make_ai_tab(id: &str, book_path: &str, title: &str) -> AiTab {
        let record = AiConversationRecord {
            id: id.to_string(),
            book_path: book_path.to_string(),
            book_title: "Book".to_string(),
            title: title.to_string(),
            provider: "chatgpt".to_string(),
            model: "gpt-6.2-sol".to_string(),
            effort: String::new(),
            session_id: "ses_test".to_string(),
            created_at: 1,
            updated_at: 2,
        };
        AiTab::from_record(&record, Vec::new())
    }

    #[test]
    fn tab_entries_include_ai_tabs_without_main_crown() {
        let mut tabs = HashMap::new();
        let pdf_tab = make_tab(ZoomMode::Width, 1.0);
        pdf_tab.doc.borrow_mut().main_tab = Some(1);
        tabs.insert(1, pdf_tab);
        let other = make_tab(ZoomMode::Width, 1.0);
        other.doc.borrow_mut().main_tab = Some(3);
        tabs.insert(3, other);
        let mut ai_tabs = HashMap::new();
        ai_tabs.insert(
            2,
            make_ai_tab("conv_1", r"C:\Books\Math.pdf", "Explain chapter 2"),
        );
        let entries = tab_entries_for(&tabs, &ai_tabs, &[1, 2, 3, 99], Some(1));
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0], (1, "Test".to_string(), true, false));
        assert_eq!(
            entries[1],
            (2, "Explain chapter 2".to_string(), false, false)
        );
        // Only the single workspace main tab is crowned, never another PDF's
        // own progress-writing tab.
        assert_eq!(entries[2], (3, "Test".to_string(), false, false));
    }

    #[test]
    fn ai_lightbox_image_fits_without_upscaling() {
        let large = ai_lightbox_display_size(vec2(1920.0, 1080.0), vec2(1440.0, 900.0));
        assert!(large.x <= 1440.0 - AI_LIGHTBOX_PAD * 2.0 + 0.01);
        assert!(large.y <= 900.0 - AI_LIGHTBOX_PAD * 2.0 + 0.01);
        assert!((large.x / large.y - 1920.0 / 1080.0).abs() < 0.001);
        let small = ai_lightbox_display_size(vec2(220.0, 120.0), vec2(1440.0, 900.0));
        assert_eq!(small, vec2(220.0, 120.0));
        let portrait = ai_lightbox_display_size(vec2(800.0, 2400.0), vec2(1440.0, 900.0));
        assert!((portrait.y - (900.0 - AI_LIGHTBOX_PAD * 2.0)).abs() < 0.01);
        assert!((portrait.x / portrait.y - 800.0 / 2400.0).abs() < 0.001);
        assert_eq!(
            ai_lightbox_display_size(vec2(0.0, 100.0), vec2(1440.0, 900.0)),
            Vec2::ZERO
        );
    }

    #[test]
    fn composer_footer_layout_fits_wide_and_narrow_panes() {
        // Wide desktop composer: attach, model label, Clock Conversations and Send
        // all fit without overlap and Send stays pinned right.
        let wide = composer_footer_layout(744.0, 160.0, None);
        assert_eq!(wide.attach_w, 28.0);
        assert_eq!(wide.send_w, 28.0);
        assert_eq!(wide.send_x + wide.send_w, 744.0);
        assert!(wide.model_w >= 160.0);
        assert_eq!(wide.conversation_w, 28.0);
        assert!(
            wide.conversation_x + wide.conversation_w <= wide.send_x - COMPOSER_SEND_GAP + 0.001
        );
        assert!(wide.model_x + wide.model_w <= wide.conversation_x);

        // Half-split pane: the Clock button still fits and the model slot takes
        // the remaining room (truncating its label in paint).
        let split = composer_footer_layout(338.0, 240.0, None);
        assert_eq!(split.conversation_w, 28.0);
        assert!(split.model_w > 48.0);
        assert!(split.model_x + split.model_w <= split.conversation_x);
        assert!(
            split.conversation_x + split.conversation_w <= split.send_x - COMPOSER_SEND_GAP + 0.001
        );
        assert!(split.send_x + split.send_w <= 338.0 + 0.001);

        // Narrow split: the Clock button keeps its slot while the model shrinks.
        let narrow = composer_footer_layout(220.0, 240.0, None);
        assert_eq!(narrow.conversation_w, 28.0);
        assert!(narrow.model_w >= 48.0);
        assert!(
            narrow.conversation_x + narrow.conversation_w
                <= narrow.send_x - COMPOSER_SEND_GAP + 0.001
        );
        assert!(narrow.model_x + narrow.model_w <= narrow.conversation_x);

        // Very narrow: model only, never overlapping the send button.
        let tiny = composer_footer_layout(120.0, 240.0, None);
        assert_eq!(tiny.conversation_w, 0.0);
        assert!(tiny.model_w > 0.0);
        assert!(tiny.model_x + tiny.model_w <= tiny.send_x - COMPOSER_SEND_GAP + 0.001);

        // Unusable width: no controls overlap.
        let zero = composer_footer_layout(10.0, 240.0, None);
        assert_eq!(zero.attach_w, 0.0);
        assert_eq!(zero.model_w, 0.0);
        assert_eq!(zero.effort_w, 0.0);
        assert_eq!(zero.send_w, 0.0);

        // Model-reported effort options add a selector between the model and
        // Clock buttons when everything fits.
        let wide_effort = composer_footer_layout(744.0, 160.0, Some(24.0));
        assert_eq!(wide_effort.effort_w, 56.0);
        assert!(wide_effort.effort_x >= wide_effort.model_x + wide_effort.model_w);
        assert!(wide_effort.effort_x + wide_effort.effort_w <= wide_effort.conversation_x);
        assert_eq!(wide_effort.conversation_w, 28.0);
        assert!(
            wide_effort.conversation_x + wide_effort.conversation_w
                <= wide_effort.send_x - COMPOSER_SEND_GAP + 0.001
        );
        let split_effort = composer_footer_layout(338.0, 240.0, Some(54.0));
        assert!(split_effort.effort_w >= 56.0);
        assert!(split_effort.model_w >= 48.0);
        assert!(split_effort.model_x + split_effort.model_w <= split_effort.effort_x);
        assert!(split_effort.effort_x + split_effort.effort_w <= split_effort.conversation_x);
        assert!(
            split_effort.conversation_x + split_effort.conversation_w
                <= split_effort.send_x - COMPOSER_SEND_GAP + 0.001
        );
        // Too tight for the effort selector: it drops out while model + Clock stay.
        let tight_effort = composer_footer_layout(200.0, 240.0, Some(24.0));
        assert_eq!(tight_effort.effort_w, 0.0);
        assert_eq!(tight_effort.conversation_w, 28.0);
        assert!(tight_effort.model_w > 48.0);
    }

    #[test]
    fn ai_effort_lists_and_defaults_follow_provider_values() {
        let mut settings = Settings {
            ai_default_provider: ProviderId::OpenCodeGo.as_str().to_string(),
            ai_default_model: "deepseek".to_string(),
            ai_default_effort: "max".to_string(),
            ..Default::default()
        };
        let models = vec![
            ModelInfo {
                provider: ProviderId::OpenCodeGo,
                id: "deepseek".to_string(),
                name: "DeepSeek".to_string(),
                supports_tools: true,
                supports_images: false,
                context_window: None,
                max_output: None,
                reasoning_efforts: vec!["low".to_string(), "high".to_string(), "max".to_string()],
            },
            ModelInfo {
                provider: ProviderId::ChatGpt,
                id: "gpt".to_string(),
                name: "GPT".to_string(),
                supports_tools: true,
                supports_images: true,
                context_window: None,
                max_output: None,
                reasoning_efforts: vec![
                    "minimal".to_string(),
                    "low".to_string(),
                    "medium".to_string(),
                    "high".to_string(),
                    "xhigh".to_string(),
                ],
            },
            ModelInfo {
                provider: ProviderId::OpenCodeGo,
                id: "plain".to_string(),
                name: "Plain".to_string(),
                supports_tools: true,
                supports_images: false,
                context_window: None,
                max_output: None,
                reasoning_efforts: Vec::new(),
            },
        ];
        assert_eq!(ai_effort_label(""), "Auto");
        assert_eq!(ai_effort_label("max"), "Max");
        assert_eq!(ai_effort_label("xhigh"), "Extra high");
        assert_eq!(ai_effort_label("custom-level"), "Custom-level");
        assert_eq!(
            ai_effective_effort(&models, ProviderId::OpenCodeGo, "deepseek", "max"),
            "max"
        );
        assert_eq!(
            ai_effective_effort(&models, ProviderId::OpenCodeGo, "deepseek", "medium"),
            ""
        );
        assert_eq!(
            ai_default_effort_for(&settings, &models, ProviderId::OpenCodeGo, "deepseek"),
            "max"
        );
        assert_eq!(
            ai_default_effort_for(&settings, &models, ProviderId::ChatGpt, "gpt"),
            ""
        );
        assert_eq!(
            ai_default_effort_for(&settings, &models, ProviderId::OpenCodeGo, "plain"),
            ""
        );
        let mut no_default_model = settings.clone();
        no_default_model.ai_default_provider.clear();
        no_default_model.ai_default_model.clear();
        assert_eq!(
            ai_default_effort_for(
                &no_default_model,
                &models,
                ProviderId::OpenCodeGo,
                "deepseek"
            ),
            ""
        );
        assert_eq!(
            ai_resolve_effort_for_model(
                &settings,
                &models,
                ProviderId::OpenCodeGo,
                "deepseek",
                "high"
            ),
            "high"
        );
        settings.ai_default_effort = "low".to_string();
        assert_eq!(
            ai_resolve_effort_for_model(&settings, &models, ProviderId::ChatGpt, "gpt", "max"),
            "low"
        );
        assert_eq!(
            ai_resolve_effort_for_model(&settings, &models, ProviderId::OpenCodeGo, "plain", "low"),
            ""
        );
        assert_eq!(
            ai_resolve_effort_for_model(&settings, &models, ProviderId::OpenCodeGo, "deepseek", ""),
            ""
        );
        let mut picked = settings.clone();
        picked.ai_default_effort = "max".to_string();
        ai_set_default_model(
            &mut picked,
            &models,
            ModelSelection {
                provider: ProviderId::ChatGpt,
                model: "gpt".to_string(),
            },
        );
        assert_eq!(picked.ai_default_effort, "");
        picked.ai_default_effort = "low".to_string();
        ai_set_default_model(
            &mut picked,
            &models,
            ModelSelection {
                provider: ProviderId::OpenCodeGo,
                model: "deepseek".to_string(),
            },
        );
        assert_eq!(picked.ai_default_effort, "low");
        ai_set_default_model(
            &mut picked,
            &models,
            ModelSelection {
                provider: ProviderId::OpenCodeGo,
                model: "plain".to_string(),
            },
        );
        assert_eq!(picked.ai_default_effort, "");
        assert_eq!(
            ai_collect_reported_efforts(&models, ProviderId::OpenCodeGo, "deepseek"),
            vec!["low", "high", "max"]
        );
        assert_eq!(
            ai_collect_reported_efforts(&models, ProviderId::ChatGpt, "gpt"),
            vec!["minimal", "low", "medium", "high", "xhigh"]
        );
        assert!(ai_collect_reported_efforts(&models, ProviderId::OpenCodeGo, "plain").is_empty());
        assert!(ai_collect_reported_efforts(&models, ProviderId::OpenCodeGo, "missing").is_empty());
    }

    #[test]
    fn pdf_chrome_resolves_associated_pdf_when_ai_tab_is_active() {
        let mut tabs = HashMap::new();
        let a_main = make_tab_with_pages(ZoomMode::Width, 1.0, 5);
        a_main.doc.borrow_mut().path = r"C:\Books\Math.pdf".to_string();
        a_main.doc.borrow_mut().main_tab = Some(10);
        let a_doc = a_main.doc.clone();
        let a_side = Tab {
            doc: a_doc.clone(),
            viewer: Viewer::new(
                a_doc.clone(),
                ViewerConfig {
                    zoom: ZoomMode::Width,
                    layout: LayoutMode::Scroll,
                    rotation: Rotation::ZERO,
                    scroll_direction: ScrollDirection::Vertical,
                    initial_page: 1,
                },
            ),
            robot: None,
        };
        let b_main = make_tab(ZoomMode::Width, 1.0);
        b_main.doc.borrow_mut().path = r"C:\Books\Physics.pdf".to_string();
        b_main.doc.borrow_mut().main_tab = Some(20);
        tabs.insert(10, a_main);
        tabs.insert(11, a_side);
        tabs.insert(20, b_main);
        let mut ai_tabs = HashMap::new();
        ai_tabs.insert(100, make_ai_tab("c1", r"C:\Books\Math.pdf", "Math chat"));
        ai_tabs.insert(
            101,
            make_ai_tab("c2", r"C:\Books\Missing.pdf", "Missing chat"),
        );

        // Split: pane 1 holds the Math main tab, pane 2 holds the Math AI tab
        // (active and focused). The chrome follows the AI tab's book.
        let mut ws = Workspace::new();
        ws.set_root_pane(1, 10);
        ws.split_pane(1, DropZone::Right, 2).unwrap();
        ws.add_tab(2, 100, None);
        ws.set_active_pane(2);
        assert_eq!(ws.active_tab(), Some(100));
        assert_eq!(
            main_chrome_tab(&ws, &tabs, &ai_tabs, 100, Some(100)),
            Some(10)
        );
        assert_eq!(main_pdf_focus(&ws, &tabs, Some(100), 10), Some(10));
        assert_eq!(main_pdf_focus(&ws, &tabs, Some(999), 10), Some(10));
        assert_eq!(main_pdf_focus(&ws, &tabs, None, 10), None);

        // Unfocused AI tab still resolves the book's main tab, never its side tab.
        ws.add_tab(2, 11, None);
        ws.set_active_tab(2, 100);
        assert_eq!(main_chrome_tab(&ws, &tabs, &ai_tabs, 100, None), Some(10));

        // AI tab for a book with no open PDF: prefer a PDF in the active pane,
        // then any PDF in the workspace.
        ws.set_active_tab(2, 101);
        assert_eq!(
            main_chrome_tab(&ws, &tabs, &ai_tabs, 101, Some(101)),
            Some(11)
        );
        ws.remove_tab(11);
        ws.set_active_tab(2, 101);
        assert_eq!(
            main_chrome_tab(&ws, &tabs, &ai_tabs, 101, Some(101)),
            Some(10)
        );

        // Active PDF tabs keep the existing display_tab_id rule.
        let mut pdf_ws = Workspace::new();
        pdf_ws.set_root_pane(4, 11);
        assert_eq!(
            main_chrome_tab(&pdf_ws, &tabs, &ai_tabs, 11, None),
            Some(10)
        );
        assert_eq!(
            main_chrome_tab(&pdf_ws, &tabs, &ai_tabs, 11, Some(11)),
            Some(11)
        );
        assert_eq!(main_pdf_focus(&pdf_ws, &tabs, Some(11), 10), Some(11));
        assert_eq!(main_pdf_focus(&pdf_ws, &tabs, None, 10), None);

        // AI-only workspace has no PDF chrome.
        let mut ai_only = Workspace::new();
        ai_only.set_root_pane(3, 100);
        assert_eq!(
            main_chrome_tab(&ai_only, &tabs, &ai_tabs, 100, Some(100)),
            None
        );
        assert_eq!(main_chrome_tab(&ai_only, &tabs, &ai_tabs, 101, None), None);
    }

    #[test]
    fn saved_workspace_round_trips_ai_tabs() {
        let mut workspace = Workspace::new();
        workspace.set_root_pane(5, 3);
        let saved = SavedWorkspace {
            version: WORKSPACE_VERSION,
            workspace,
            tabs: Vec::new(),
            main_tab: Some(3),
            ai_tabs: vec![SavedAiTab {
                id: 3,
                conversation_id: "conv_abc".to_string(),
                zoom: 1.0,
            }],
            next_tab_id: 4,
            next_pane_id: 6,
            next_popout_id: 2,
            show_library: false,
        };
        let json = serde_json::to_string(&saved).unwrap();
        let decoded: SavedWorkspace = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.version, WORKSPACE_VERSION);
        assert_eq!(decoded.main_tab, Some(3));
        assert_eq!(decoded.ai_tabs.len(), 1);
        assert_eq!(decoded.ai_tabs[0].id, 3);
        assert_eq!(decoded.ai_tabs[0].conversation_id, "conv_abc");
        assert_eq!(decoded.ai_tabs[0].zoom, 1.0);
        assert_eq!(decoded.workspace.active_tab(), Some(3));
    }

    fn ai_profile_summary(id: &str, status: ProfileStatus, sharing: bool) -> AiProfileSummary {
        AiProfileSummary {
            id: id.to_string(),
            display_label: "user@example.com".to_string(),
            status,
            sharing,
        }
    }

    #[test]
    fn ai_providers_summary_reflects_connected_providers() {
        let mut state = AiUiState::default();
        assert!(!state.providers_open);
        assert!(!state.any_provider_connected());
        assert_eq!(ai_providers_summary(&state), "No providers connected.");

        state.go_key_set = true;
        assert!(state.any_provider_connected());
        assert_eq!(ai_providers_summary(&state), "OpenCode Go connected.");

        state.active_profile = Some("p1".to_string());
        state.profiles = vec![ai_profile_summary("p1", ProfileStatus::Connected, false)];
        assert_eq!(
            ai_providers_summary(&state),
            "ChatGPT plan and OpenCode Go connected."
        );

        state.go_key_set = false;
        assert!(state.any_provider_connected());
        assert_eq!(ai_providers_summary(&state), "ChatGPT plan connected.");

        state.profiles[0].sharing = true;
        assert!(state.any_provider_connected());
        assert_eq!(ai_providers_summary(&state), "ChatGPT plan connected.");

        state.profiles[0].status = ProfileStatus::ReauthRequired;
        state.profiles[0].sharing = false;
        assert!(!state.any_provider_connected());
        assert_eq!(ai_providers_summary(&state), "ChatGPT plan needs sign-in.");

        state.go_key_set = true;
        assert!(state.any_provider_connected());
        assert_eq!(
            ai_providers_summary(&state),
            "OpenCode Go connected; ChatGPT plan needs sign-in."
        );

        state.profiles[0].status = ProfileStatus::Disconnected;
        assert!(state.any_provider_connected());
        assert_eq!(ai_providers_summary(&state), "OpenCode Go connected.");

        // Inactive or leftover disconnected registrations don't count.
        state.go_key_set = false;
        state.active_profile = None;
        state.profiles = vec![ai_profile_summary("p1", ProfileStatus::Connected, true)];
        assert!(!state.any_provider_connected());
        assert_eq!(ai_providers_summary(&state), "No providers connected.");
    }

    #[test]
    fn tab_strip_plus_follows_the_active_tab_kind() {
        assert_eq!(strip_plus_action(true), StripPlusAction::NewAiChat);
        assert_eq!(strip_plus_action(false), StripPlusAction::OpenPdfPicker);
    }

    #[test]
    fn ai_transcript_zoom_steps_and_clamps() {
        assert_eq!(ai_zoom_percent(1.0), 100);
        assert!((ai_zoom_action(1.0, ZoomAction::ZoomIn) - 1.1).abs() < 0.0001);
        assert!((ai_zoom_action(1.1, ZoomAction::ZoomOut) - 1.0).abs() < 0.0001);
        assert_eq!(ai_zoom_action(1.4, ZoomAction::FitWidth), 1.4);
        assert_eq!(ai_zoom_action(1.4, ZoomAction::FitHeight), 1.4);
        assert_eq!(ai_zoom_action(1.34, ZoomAction::ActualSize), 1.0);
        assert_eq!(ai_zoom_action(2.5, ZoomAction::ZoomIn), 2.5);
        assert_eq!(ai_zoom_action(0.6, ZoomAction::ZoomOut), 0.6);
        assert_eq!(ai_zoom_percent(ai_zoom_factor(1.0, 10.0)), 250);
        assert_eq!(ai_zoom_percent(ai_zoom_factor(1.0, 0.01)), 60);
        assert_eq!(ai_zoom_percent(f32::NAN), 100);
    }

    #[test]
    fn provider_model_toggles_hide_and_restore_models() {
        let mut settings = Settings::default();
        assert!(ai_model_enabled(&settings, ProviderId::OpenCodeGo, "glm-5"));
        ai_set_model_enabled(&mut settings, ProviderId::OpenCodeGo, "glm-5", false);
        assert!(!ai_model_enabled(
            &settings,
            ProviderId::OpenCodeGo,
            "glm-5"
        ));
        assert!(ai_model_enabled(&settings, ProviderId::ChatGpt, "glm-5"));
        assert!(ai_model_enabled(
            &settings,
            ProviderId::OpenCodeGo,
            "kimi-k2"
        ));
        // Repeated hides stay deduplicated.
        ai_set_model_enabled(&mut settings, ProviderId::OpenCodeGo, "glm-5", false);
        assert_eq!(settings.ai_opencode_go_disabled_models, vec!["glm-5"]);
        ai_set_model_enabled(&mut settings, ProviderId::OpenCodeGo, "glm-5", true);
        assert!(ai_model_enabled(&settings, ProviderId::OpenCodeGo, "glm-5"));
        assert!(settings.ai_opencode_go_disabled_models.is_empty());
    }

    #[test]
    fn conversation_highlight_moves_clamped_and_prefers_current_then_first() {
        assert_eq!(move_conversation_highlight(None, 0, 1), None);
        assert_eq!(move_conversation_highlight(None, 3, 1), Some(0));
        assert_eq!(move_conversation_highlight(None, 3, -1), Some(2));
        assert_eq!(move_conversation_highlight(Some(0), 3, -1), Some(0));
        assert_eq!(move_conversation_highlight(Some(2), 3, 1), Some(2));
        assert_eq!(move_conversation_highlight(Some(1), 3, 1), Some(2));
        assert_eq!(move_conversation_highlight(Some(1), 3, -1), Some(0));

        let ids = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        assert_eq!(
            pick_conversation_highlight(None, &ids, "b", true),
            Some("b")
        );
        assert_eq!(
            pick_conversation_highlight(None, &ids, "missing", true),
            Some("a")
        );
        assert_eq!(
            pick_conversation_highlight(None, &ids, "b", false),
            Some("a")
        );
        assert_eq!(
            pick_conversation_highlight(Some("c"), &ids, "b", true),
            Some("c")
        );
        assert_eq!(
            pick_conversation_highlight(Some("gone"), &ids, "c", true),
            Some("c")
        );
        assert_eq!(
            pick_conversation_highlight(Some("gone"), &[], "c", true),
            None
        );
    }

    #[test]
    fn conversations_popover_keyboard_search_and_escape_work_headless() {
        let storage = Storage::open_in_memory().unwrap();
        let book = r"C:\Books\Math.pdf";
        let record = |id: &str, title: &str, updated_at: i64| AiConversationRecord {
            id: id.to_string(),
            book_path: book.to_string(),
            book_title: "Math".to_string(),
            title: title.to_string(),
            provider: "chatgpt".to_string(),
            model: "gpt-6.2-sol".to_string(),
            effort: String::new(),
            session_id: format!("ses_{id}"),
            created_at: 1,
            updated_at,
        };
        storage
            .insert_ai_conversation(&record("conv_a", "Derivative", 10))
            .unwrap();
        storage
            .insert_ai_conversation(&record("conv_b", "Integrals", 20))
            .unwrap();
        storage
            .save_ai_conversation_state(
                "conv_b",
                &[
                    serde_json::json!({"role": "user", "content": "Explain partial fractions"}),
                    serde_json::json!({"role": "assistant", "content": "Use decomposition."}),
                ],
                25,
            )
            .unwrap();
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let pal = crate::theme::palette(false);
        let mut state = ConversationsPopoverState {
            focus_search: true,
            ..Default::default()
        };
        let key = |key: Key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let run = |events: Vec<egui::Event>,
                   state: &mut ConversationsPopoverState|
         -> Vec<ConversationPopoverAction> {
            let mut actions = Vec::new();
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 700.0))),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                actions = conversations_popover_ui(ui, &pal, &storage, book, "conv_a", state);
            });
            output.textures_delta.clear();
            actions
        };

        // Frame 1 requests search focus; empty query highlights the current
        // conversation (conv_a is second in updated_at order).
        assert!(run(vec![], &mut state).is_empty());
        assert_eq!(state.highlighted.as_deref(), Some("conv_a"));

        // The bottom New chat row emits NewChat (below the two result rows).
        let new_chat_pos = pos2(80.0, 141.0);
        let click = |pressed| egui::Event::PointerButton {
            pos: new_chat_pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let mut clicked = Vec::new();
        clicked.extend(run(
            vec![egui::Event::PointerMoved(new_chat_pos)],
            &mut state,
        ));
        clicked.extend(run(vec![click(true)], &mut state));
        clicked.extend(run(vec![click(false)], &mut state));
        assert!(
            matches!(clicked.as_slice(), [ConversationPopoverAction::NewChat]),
            "{clicked:?}"
        );
        state.focus_search = true;
        assert!(run(vec![], &mut state).is_empty());

        // Up moves to conv_b (clamped at the top) and Enter opens it.
        let actions = run(vec![key(Key::ArrowUp), key(Key::Enter)], &mut state);
        assert!(
            matches!(actions.as_slice(), [ConversationPopoverAction::Open(id)] if id == "conv_b"),
            "{actions:?}"
        );
        assert_eq!(state.highlighted.as_deref(), Some("conv_b"));

        // Typing in the focused field updates the query live, resets the
        // highlight to the best content match and does not jump the caret.
        assert!(run(vec![egui::Event::Text("partial".to_string())], &mut state).is_empty());
        assert_eq!(state.query, "partial");
        assert_eq!(state.highlighted.as_deref(), Some("conv_b"));
        assert!(matches!(
            run(vec![key(Key::Escape)], &mut state).as_slice(),
            [ConversationPopoverAction::Close]
        ));

        // Empty results state still allows typing and keeps no highlight.
        state.query = "zzzz-no-match".to_string();
        state.highlighted = None;
        assert!(run(vec![], &mut state).is_empty());
        assert_eq!(state.highlighted, None);
    }

    #[test]
    fn attachment_text_files_validate_encoding_size_and_caps() {
        let dir = std::env::temp_dir().join(format!(
            "jpdf-attachment-test-{}-{}",
            std::process::id(),
            util::now_unix_millis()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let write = |name: &str, bytes: &[u8]| {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };

        let notes = write("notes.md", b"\xEF\xBB\xBF# Notes\r\nLine two\r\n");
        let attachment = read_text_attachment(&notes, "notes.md", true).unwrap();
        assert_eq!(attachment.kind, "Text");
        assert_eq!(attachment.name, "notes.md");
        assert!(attachment.text.starts_with("# Notes"));
        assert!(!attachment.text.contains('\u{feff}'));
        assert_eq!(attachment.detail, attachment_size_label(22));

        // A valid UTF-8 file without an allowlisted extension still attaches.
        let readme = write("README", b"plain text readme");
        assert!(read_text_attachment(&readme, "README", false).is_ok());

        // Binary/UTF-16 data is rejected instead of attaching gibberish.
        let binary = write("report.docx", b"PK\x03\x04\x00\xff\xfe\x00binary");
        let error = read_text_attachment(&binary, "report.docx", false).unwrap_err();
        assert_eq!(
            error,
            "\"report.docx\" isn't a supported attachment. Attach images, PDFs or text files."
        );
        let utf16 = write("utf16.txt", b"\xFF\xFEh\x00i\x00");
        let error = read_text_attachment(&utf16, "utf16.txt", true).unwrap_err();
        assert!(error.contains("isn't valid UTF-8 text"));

        // Oversized text files fail with a clear message.
        let big = write("big.txt", &vec![b'a'; MAX_TEXT_FILE_BYTES + 1]);
        let error = read_text_attachment(&big, "big.txt", true).unwrap_err();
        assert_eq!(
            error,
            "\"big.txt\" is larger than 256 KB and couldn't be attached."
        );
        let unknown_big = write("blob.bin", &vec![b'a'; MAX_TEXT_FILE_BYTES + 1]);
        let error = read_text_attachment(&unknown_big, "blob.bin", false).unwrap_err();
        assert!(error.contains("isn't a supported attachment"));

        // Per-file character cap appends a truncation note and caption.
        let long = "x".repeat(MAX_ATTACHMENT_FILE_CHARS + 25);
        let long_path = write("long.log", long.as_bytes());
        let attachment = read_text_attachment(&long_path, "long.log", true).unwrap();
        assert!(attachment.text.ends_with("\n[text truncated]"));
        assert!(attachment.detail.ends_with(" · truncated"));
        assert!(attachment.text.chars().count() <= MAX_ATTACHMENT_FILE_CHARS + 20);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn attachment_detail_labels_cover_pages_and_truncation() {
        let extracted = |pages_read, total_pages, truncated| PdfAttachmentText {
            text: "text".to_string(),
            pages_read,
            total_pages,
            truncated,
        };
        assert_eq!(pdf_attachment_detail(&extracted(2, 2, false)), "2 pages");
        assert_eq!(pdf_attachment_detail(&extracted(1, 1, false)), "1 page");
        assert_eq!(
            pdf_attachment_detail(&extracted(30, 200, true)),
            "30 of 200 pages"
        );
        assert_eq!(
            pdf_attachment_detail(&extracted(1, 1, true)),
            "1 page · truncated"
        );
        assert_eq!(
            pdf_attachment_error_message("scan.pdf", PdfAttachmentError::NoText),
            "\"scan.pdf\" has no extractable text. It may be a scanned PDF."
        );
        assert_eq!(
            pdf_attachment_error_message("broken.pdf", PdfAttachmentError::Open),
            "\"broken.pdf\" couldn't be opened. It may be damaged or password-protected."
        );
        assert_eq!(
            pdf_attachment_error_message("missing.pdf", PdfAttachmentError::Read),
            "\"missing.pdf\" couldn't be read."
        );
    }

    #[test]
    fn robot_tab_strip_entry_renders_without_close_or_crown() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let pal = theme::palette(false);
        let entries: Vec<TabEntry> = vec![
            (1, "Main".to_string(), true, false),
            (2, "Deck".to_string(), false, true),
            (3, "Side".to_string(), false, false),
        ];
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 40.0))),
            ..Default::default()
        };
        let mut painted: Option<StripOutput> = None;
        let mut output = ctx.run_ui(raw, |ui| {
            let rect = ui.max_rect();
            painted = Some(tabstrip_paint(
                ui,
                &pal,
                rect,
                &entries,
                Some(2),
                true,
                true,
                false,
                None,
                false,
                Id::unique("jpdf-robot-strip-test"),
            ));
        });
        output.textures_delta.clear();
        let out = painted.unwrap();
        assert_eq!(out.tab_rects.len(), 3);
        assert!(out.close.is_none());
        assert!(out.activate.is_none());
        assert!(out.drag_started.is_none());
        assert!(!out.open_dialog);
    }

    #[test]
    fn composer_mentions_track_edits_and_only_apply_after_selection() {
        let ctx = egui::Context::default();
        assert!(mention_query_at("mail@pre", 8, None).is_none());
        let query = mention_query_at("Explain @pre", "Explain @pre".chars().count(), None).unwrap();
        assert_eq!(query.query, "pre");
        assert_eq!((query.start, query.end), (8, 12));
        assert_eq!(mention_candidates("pre"), vec![WorkflowKind::Presentation]);
        assert_eq!(
            mention_candidates(""),
            vec![WorkflowKind::Presentation, WorkflowKind::Quiz]
        );
        assert!(mention_candidates("zzz").is_empty());
        assert!(
            mention_query_at(
                "Explain @presentation ",
                "Explain @presentation ".chars().count(),
                None
            )
            .is_none()
        );

        let mut tab = make_ai_tab("conv_m", r"C:\Books\Math.pdf", "Chat");
        tab.composer_text = "Explain @pre".to_string();
        assert!(apply_composer_mention(
            &ctx,
            1,
            &mut tab,
            WorkflowKind::Presentation,
            8,
            12
        ));
        assert_eq!(tab.composer_text, "Explain @presentation ");
        let mention = tab.mention.unwrap();
        assert_eq!((mention.start, mention.end), (8, 21));
        assert!(mention_boundary_ok(&tab.composer_text, mention));
        assert!(
            mention_query_at(
                &tab.composer_text,
                tab.composer_text.chars().count(),
                tab.mention
            )
            .is_none()
        );

        let mut old = tab.composer_text.clone();
        tab.composer_text.insert_str(0, "Please ");
        sync_composer_mention(&mut tab, &old);
        let shifted = tab.mention.unwrap();
        assert_eq!((shifted.start, shifted.end), (15, 28));
        old = tab.composer_text.clone();
        tab.composer_text.push_str("chapter 2");
        sync_composer_mention(&mut tab, &old);
        assert_eq!(tab.mention.unwrap().end, 28);
        old = tab.composer_text.clone();
        tab.composer_text.replace_range(15..16, "x");
        sync_composer_mention(&mut tab, &old);
        assert!(tab.mention.is_none());

        tab.composer_text = "@quiz".to_string();
        assert!(apply_composer_mention(
            &ctx,
            1,
            &mut tab,
            WorkflowKind::Quiz,
            0,
            5
        ));
        assert_eq!(tab.composer_text, "@quiz ");
        assert_eq!(tab.mention.unwrap().kind, WorkflowKind::Quiz);
        tab.composer_text.insert(5, 'x');
        assert!(!mention_boundary_ok(
            &tab.composer_text,
            tab.mention.unwrap()
        ));
    }

    #[test]
    fn ai_mark_proposal_row_shows_review_states_headless() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let pal = crate::theme::palette(false);
        let mark = Annotation {
            id: "ai-h".to_string(),
            page: 1,
            color: MarkColor::Yellow,
            kind: AnnotationKind::Highlight {
                rects: vec![NormRect::new(0.1, 0.2, 0.3, 0.04)],
                text: "Term".to_string(),
            },
        };
        let proposal = AiMarkProposal {
            id: "marks-1".to_string(),
            call_ids: vec!["call_1".to_string()],
            status: AiMarkStatus::Pending,
            marks: vec![AiMarkProposalItem {
                document_path: r"C:\Books\Math.pdf".to_string(),
                mark,
            }],
        };
        let run = |proposal: &AiMarkProposal,
                   spawned: bool|
         -> (Option<(String, AiMarkProposalButton)>, Vec<String>) {
            let mut clicked = None;
            let mut texts = Vec::new();
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(500.0, 300.0))),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                clicked = ai_mark_proposal_row_ui(ui, &pal, 1.0, proposal, spawned);
            });
            let mut shapes = output.shapes;
            fn collect(shape: &egui::epaint::Shape, texts: &mut Vec<String>) {
                match shape {
                    egui::epaint::Shape::Text(text) => texts.push(text.galley.job.text.clone()),
                    egui::epaint::Shape::Vec(list) => {
                        for child in list {
                            collect(child, texts);
                        }
                    }
                    _ => {}
                }
            }
            for clipped in &shapes {
                collect(&clipped.shape, &mut texts);
            }
            output.textures_delta.clear();
            let _ = &mut shapes;
            (clicked, texts)
        };
        let (clicked, texts) = run(&proposal, true);
        assert!(clicked.is_none());
        assert!(texts.iter().any(|text| text == "Confirm AI Marks"));
        assert!(texts.iter().any(|text| text == "Discard"));
        assert!(!texts.iter().any(|text| text == "View changes"));

        let (clicked, texts) = run(&proposal, false);
        assert!(clicked.is_none());
        assert!(texts.iter().any(|text| text == "View changes"));
        assert!(!texts.iter().any(|text| text == "Confirm AI Marks"));

        let mut confirmed = proposal.clone();
        confirmed.status = AiMarkStatus::Confirmed;
        let (clicked, texts) = run(&confirmed, false);
        assert!(clicked.is_none());
        assert!(texts.iter().any(|text| text == "Confirmed"));
        assert!(!texts.iter().any(|text| text == "View changes"));

        let mut discarded = proposal;
        discarded.status = AiMarkStatus::Discarded;
        let (_, texts) = run(&discarded, false);
        assert!(texts.iter().any(|text| text == "Discarded"));
    }

    #[test]
    fn assistant_turn_shows_mark_review_row_only_for_mark_tools() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let pal = crate::theme::palette(false);
        let entries = vec![
            ChatEntry::Assistant {
                text: "Here is the result.".to_string(),
                reasoning: String::new(),
                duration_ms: Some(1200),
            },
            ChatEntry::ToolCall {
                call_id: "call_marks".to_string(),
                name: "add_highlight".to_string(),
                arguments: "{}".to_string(),
                output_text: Some("Created a highlight.".to_string()),
                output_images: 0,
                is_error: false,
            },
        ];
        let proposal = AiMarkProposal {
            id: "marks-1".to_string(),
            call_ids: vec!["call_marks".to_string()],
            status: AiMarkStatus::Pending,
            marks: Vec::new(),
        };
        let run = |entries: &[ChatEntry],
                   proposals: &[AiMarkProposal],
                   spawned: &HashSet<String>|
         -> (Vec<(String, AiMarkProposalButton)>, Vec<String>) {
            let mut actions = Vec::new();
            let mut texts = Vec::new();
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))),
                ..Default::default()
            };
            let tool_feedback = HashMap::new();
            let mut output = ctx.run_ui(input, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ai_assistant_turn_ui(
                        ui,
                        &pal,
                        1.0,
                        1,
                        700.0,
                        entries,
                        0,
                        entries.len(),
                        &tool_feedback,
                        proposals,
                        spawned,
                        &mut actions,
                    );
                });
            });
            fn collect(shape: &egui::epaint::Shape, texts: &mut Vec<String>) {
                match shape {
                    egui::epaint::Shape::Text(text) => texts.push(text.galley.job.text.clone()),
                    egui::epaint::Shape::Vec(list) => {
                        for child in list {
                            collect(child, texts);
                        }
                    }
                    _ => {}
                }
            }
            for clipped in &output.shapes {
                collect(&clipped.shape, &mut texts);
            }
            output.textures_delta.clear();
            (actions, texts)
        };
        let spawned = HashSet::from(["marks-1".to_string()]);
        let (actions, texts) = run(&entries, std::slice::from_ref(&proposal), &spawned);
        assert!(actions.is_empty());
        assert!(texts.iter().any(|text| text == "Confirm AI Marks"));
        assert!(texts.iter().any(|text| text == "Discard"));

        let other_tool = vec![
            entries[0].clone(),
            ChatEntry::ToolCall {
                call_id: "call_other".to_string(),
                name: "get_page_text".to_string(),
                arguments: "{}".to_string(),
                output_text: Some("Text".to_string()),
                output_images: 0,
                is_error: false,
            },
        ];
        let (_, texts) = run(&other_tool, std::slice::from_ref(&proposal), &spawned);
        assert!(!texts.iter().any(|text| text == "Confirm AI Marks"));
        assert!(!texts.iter().any(|text| text == "View changes"));
    }
}
