//! Unified application undo/redo history: shared mark edits, per-action view
//! snapshots (scoped to the tabs they were applied to), and tab/workspace
//! selection state. One chronological stack is kept for the app session;
//! actions recorded for all tabs are undone on all of those tabs.

use crate::document::{Document, MarksSnapshot};
use crate::viewer::ViewSnapshot;
use crate::workspace::{PaneId, Popout, PopoutId, TabId, Workspace};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::rc::{Rc, Weak};

pub const MAX_HISTORY_STEPS: usize = 100;
pub type HistoryHandle = Rc<RefCell<History>>;

/// One controllable kind of undoable action (the "Undo/Redo applies on" list).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UndoCategory {
    Marks,
    Zoom,
    Navigation,
    Layout,
    Rotation,
    Tabs,
}

impl UndoCategory {
    pub const ALL: [UndoCategory; 6] = [
        UndoCategory::Marks,
        UndoCategory::Zoom,
        UndoCategory::Navigation,
        UndoCategory::Layout,
        UndoCategory::Rotation,
        UndoCategory::Tabs,
    ];

    pub fn label(self) -> &'static str {
        match self {
            UndoCategory::Marks => "Marks",
            UndoCategory::Zoom => "Zoom",
            UndoCategory::Navigation => "Navigation",
            UndoCategory::Layout => "Layout",
            UndoCategory::Rotation => "Rotation",
            UndoCategory::Tabs => "Tabs",
        }
    }
}

fn undo_category_default_enabled() -> bool {
    true
}

/// Persisted "Undo/Redo applies on" multi-pick. All categories are on by
/// default. Tab selection/focus stays in history regardless so scoped
/// all-tabs sequences always undo and redo in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoCategories {
    pub marks: bool,
    pub zoom: bool,
    pub navigation: bool,
    pub layout: bool,
    pub rotation: bool,
    #[serde(default = "undo_category_default_enabled")]
    pub tabs: bool,
}

impl Default for UndoCategories {
    fn default() -> Self {
        UndoCategories {
            marks: true,
            zoom: true,
            navigation: true,
            layout: true,
            rotation: true,
            tabs: true,
        }
    }
}

impl UndoCategories {
    pub fn enabled(&self, category: UndoCategory) -> bool {
        match category {
            UndoCategory::Marks => self.marks,
            UndoCategory::Zoom => self.zoom,
            UndoCategory::Navigation => self.navigation,
            UndoCategory::Layout => self.layout,
            UndoCategory::Rotation => self.rotation,
            UndoCategory::Tabs => self.tabs,
        }
    }

    pub fn set(&mut self, category: UndoCategory, on: bool) {
        match category {
            UndoCategory::Marks => self.marks = on,
            UndoCategory::Zoom => self.zoom = on,
            UndoCategory::Navigation => self.navigation = on,
            UndoCategory::Layout => self.layout = on,
            UndoCategory::Rotation => self.rotation = on,
            UndoCategory::Tabs => self.tabs = on,
        }
    }

    pub fn all_enabled(&self) -> bool {
        UndoCategory::ALL.iter().all(|c| self.enabled(*c))
    }

    pub fn any_enabled(&self) -> bool {
        UndoCategory::ALL.iter().any(|c| self.enabled(*c))
    }

    /// Comma-separated selected labels for the settings button summary.
    pub fn summary(&self) -> String {
        match self.enabled_count() {
            0 => "None".to_string(),
            n if n == UndoCategory::ALL.len() => "All actions".to_string(),
            _ => UndoCategory::ALL
                .iter()
                .filter(|c| self.enabled(**c))
                .map(|c| c.label())
                .collect::<Vec<_>>()
                .join(", "),
        }
    }

    pub fn enabled_count(&self) -> usize {
        UndoCategory::ALL
            .iter()
            .filter(|c| self.enabled(**c))
            .count()
    }
}

/// Per-tab view state stored before/after a view action.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewChange {
    pub tab: TabId,
    pub before: ViewSnapshot,
    pub after: ViewSnapshot,
}

/// Active-pane/tab, pop-out tab and view-focus state for one instant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectionSnapshot {
    zoom_focus: Option<TabId>,
    active_pane: Option<PaneId>,
    pane_active: Vec<(PaneId, Option<TabId>)>,
    popout_active: Vec<(PopoutId, Option<TabId>)>,
}

impl SelectionSnapshot {
    pub fn capture(
        workspace: &Workspace,
        zoom_focus: Option<TabId>,
        popout_override: Option<(PopoutId, Option<TabId>)>,
    ) -> Self {
        let mut popout_active: Vec<(PopoutId, Option<TabId>)> = workspace
            .popouts
            .iter()
            .map(|popout| (popout.id, popout.active))
            .collect();
        if let Some((id, active)) = popout_override {
            if let Some(slot) = popout_active.iter_mut().find(|(pid, _)| *pid == id) {
                slot.1 = active;
            } else {
                popout_active.push((id, active));
            }
        }
        SelectionSnapshot {
            zoom_focus,
            active_pane: workspace.active_pane(),
            pane_active: workspace
                .panes
                .values()
                .map(|pane| (pane.id, pane.active))
                .collect(),
            popout_active,
        }
    }

    /// Restore this selection snapshot, updating the pop-out currently being
    /// rendered separately because it is temporarily outside `workspace`.
    /// Returns true when any visible selection state changed.
    pub fn restore(
        &self,
        workspace: &mut Workspace,
        zoom_focus: &mut Option<TabId>,
        mut current_popout: Option<&mut Popout>,
    ) -> bool {
        let before = SelectionSnapshot::capture(
            workspace,
            *zoom_focus,
            current_popout
                .as_ref()
                .map(|popout| (popout.id, popout.active)),
        );
        for &(pane_id, active) in &self.pane_active {
            if let Some(pane) = workspace.panes.get_mut(&pane_id)
                && (active.is_none() || active.is_some_and(|tab| pane.tabs.contains(&tab)))
            {
                pane.active = active;
            }
        }
        if let Some(pane_id) = self.active_pane
            && workspace.panes.contains_key(&pane_id)
        {
            workspace.active_pane = Some(pane_id);
        } else if self.active_pane.is_none() && workspace.panes.is_empty() {
            workspace.active_pane = None;
        }
        for &(popout_id, active) in &self.popout_active {
            // Restored pop-outs get fresh ids; match them by their active tab.
            let index = workspace
                .popouts
                .iter()
                .position(|p| p.id == popout_id)
                .or_else(|| {
                    active.and_then(|tab| {
                        workspace.popouts.iter().position(|p| p.tabs.contains(&tab))
                    })
                });
            if let Some(popout) = index.and_then(|i| workspace.popouts.get_mut(i))
                && (active.is_none() || active.is_some_and(|tab| popout.tabs.contains(&tab)))
            {
                popout.active = active;
            }
        }
        if let Some(popout) = current_popout.as_deref_mut() {
            let recorded = self
                .popout_active
                .iter()
                .find(|(id, _)| *id == popout.id)
                .or_else(|| {
                    self.popout_active
                        .iter()
                        .find(|(_, active)| active.is_some_and(|tab| popout.tabs.contains(&tab)))
                });
            if let Some(&(_, active)) = recorded
                && (active.is_none() || active.is_some_and(|tab| popout.tabs.contains(&tab)))
            {
                popout.active = active;
            }
        }
        let focus_valid = match self.zoom_focus {
            None => true,
            Some(tab) => {
                workspace
                    .panes
                    .values()
                    .any(|pane| pane.tabs.contains(&tab))
                    || workspace
                        .popouts
                        .iter()
                        .any(|popout| popout.tabs.contains(&tab))
                    || current_popout
                        .as_deref()
                        .is_some_and(|popout| popout.tabs.contains(&tab))
            }
        };
        *zoom_focus = if focus_valid { self.zoom_focus } else { None };
        let after = SelectionSnapshot::capture(
            workspace,
            *zoom_focus,
            current_popout
                .as_deref()
                .map(|popout| (popout.id, popout.active)),
        );
        before != after
    }
}

/// One chronological undo/redo entry.
#[derive(Clone)]
pub enum HistoryEntry {
    /// Shared mark edit. `before` is the annotation list before the edit;
    /// `after` is captured when the entry is undone so redo can replay it.
    Marks {
        doc: Weak<RefCell<Document>>,
        /// Stable book path used to rebind after the document is closed and
        /// restored by undoing a tab close.
        path: String,
        before: MarksSnapshot,
        after: Option<MarksSnapshot>,
    },
    /// View snapshot changes for the exact set of tabs affected by one action.
    View {
        category: UndoCategory,
        changes: Vec<ViewChange>,
        coalescable: bool,
    },
    /// Tab/focus selection change (always recorded so scoped sequences replay).
    Selection {
        before: SelectionSnapshot,
        after: SelectionSnapshot,
    },
    /// Workspace tab layout/membership change (open, close, move, split,
    /// duplicate, pop-out, AI chat visibility toggle). Snapshots hold the
    /// layout and enough tab metadata to recreate closed tabs on undo/redo.
    Tabs {
        before: Box<crate::app::TabsHistoryState>,
        after: Box<crate::app::TabsHistoryState>,
    },
}

impl HistoryEntry {
    fn close_coalescing(&mut self) {
        if let HistoryEntry::View { coalescable, .. } = self {
            *coalescable = false;
        }
    }

    fn category_enabled(&self, categories: &UndoCategories) -> bool {
        match self {
            HistoryEntry::Marks { .. } => categories.marks,
            HistoryEntry::View { category, .. } => categories.enabled(*category),
            HistoryEntry::Selection { .. } => true,
            HistoryEntry::Tabs { .. } => categories.tabs,
        }
    }
}

#[derive(Default)]
pub struct History {
    categories: UndoCategories,
    undo: Vec<HistoryEntry>,
    redo: Vec<HistoryEntry>,
}

impl History {
    pub fn new(categories: UndoCategories) -> Self {
        History {
            categories,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Close any open coalescing gesture (zoom/ribbon drag) so the next
    /// continuous change starts a fresh undo step.
    pub fn close_pending(&mut self) {
        if let Some(entry) = self.undo.last_mut() {
            entry.close_coalescing();
        }
    }

    /// Apply changed category flags: entries for newly disabled categories are
    /// discarded from both stacks so unchecked actions are neither recorded nor
    /// undone.
    pub fn set_categories(&mut self, categories: UndoCategories) {
        self.close_pending();
        self.categories = categories;
        self.undo
            .retain(|entry| entry.category_enabled(&categories));
        self.redo
            .retain(|entry| entry.category_enabled(&categories));
    }

    fn push_new(&mut self, entry: HistoryEntry) {
        if let Some(last) = self.undo.last_mut() {
            last.close_coalescing();
        }
        self.undo.push(entry);
        if self.undo.len() > MAX_HISTORY_STEPS {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// Record a shared mark edit (called by `Document::record_history`).
    pub fn record_marks(
        &mut self,
        doc: Weak<RefCell<Document>>,
        path: String,
        before: MarksSnapshot,
    ) {
        if !self.categories.marks {
            self.close_pending();
            return;
        }
        self.push_new(HistoryEntry::Marks {
            doc,
            path,
            before,
            after: None,
        });
    }

    pub fn remap_paths(&mut self, mappings: &[(String, String)]) {
        fn replace(path: &mut String, mappings: &[(String, String)]) {
            for (old, new) in mappings {
                if path.len() < old.len()
                    || !path.is_char_boundary(old.len())
                    || !path[..old.len()].eq_ignore_ascii_case(old)
                {
                    continue;
                }
                let rest = path[old.len()..].to_string();
                if rest.is_empty() || rest.starts_with('\\') || rest.starts_with('/') {
                    *path = format!("{new}{rest}");
                    return;
                }
            }
        }
        for entry in self.undo.iter_mut().chain(self.redo.iter_mut()) {
            match entry {
                HistoryEntry::Marks { path, .. } => replace(path, mappings),
                HistoryEntry::Tabs { before, after } => {
                    before.remap_paths(mappings);
                    after.remap_paths(mappings);
                }
                HistoryEntry::View { .. } | HistoryEntry::Selection { .. } => {}
            }
        }
    }

    pub fn record_view(
        &mut self,
        category: UndoCategory,
        mut changes: Vec<ViewChange>,
        coalescable: bool,
    ) {
        changes.retain(|change| change.before != change.after);
        if changes.is_empty() {
            return;
        }
        changes.sort_by_key(|change| change.tab);
        if !self.categories.enabled(category) {
            self.close_pending();
            return;
        }
        if coalescable
            && let Some(HistoryEntry::View {
                category: top_category,
                changes: top_changes,
                coalescable: true,
            }) = self.undo.last_mut()
            && *top_category == category
            && top_changes.len() == changes.len()
            && top_changes
                .iter()
                .zip(&changes)
                .all(|(slot, new)| slot.tab == new.tab)
        {
            for (slot, new) in top_changes.iter_mut().zip(changes) {
                slot.after = new.after;
            }
            let net_noop = top_changes
                .iter()
                .all(|change| change.before == change.after);
            if net_noop {
                self.undo.pop();
            }
            self.redo.clear();
            return;
        }
        self.push_new(HistoryEntry::View {
            category,
            changes,
            coalescable,
        });
    }

    pub fn record_selection(&mut self, before: SelectionSnapshot, after: SelectionSnapshot) {
        if before == after {
            return;
        }
        self.push_new(HistoryEntry::Selection { before, after });
    }

    /// Record a workspace tab layout/membership change when the Tabs category
    /// is enabled.
    pub fn record_tabs(
        &mut self,
        before: crate::app::TabsHistoryState,
        after: crate::app::TabsHistoryState,
    ) {
        if before.structurally_equal(&after) {
            return;
        }
        if !self.categories.tabs {
            self.close_pending();
            return;
        }
        self.push_new(HistoryEntry::Tabs {
            before: Box::new(before),
            after: Box::new(after),
        });
    }

    pub(crate) fn tabs_enabled(&self) -> bool {
        self.categories.tabs
    }

    pub fn pop_undo(&mut self) -> Option<HistoryEntry> {
        self.undo.pop()
    }

    pub fn pop_redo(&mut self) -> Option<HistoryEntry> {
        self.redo.pop()
    }

    pub fn push_redo(&mut self, mut entry: HistoryEntry) {
        entry.close_coalescing();
        self.redo.push(entry);
    }

    pub fn push_undo_from_redo(&mut self, mut entry: HistoryEntry) {
        entry.close_coalescing();
        self.undo.push(entry);
        if self.undo.len() > MAX_HISTORY_STEPS {
            self.undo.remove(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_restore_matches_recreated_popout_by_active_tab() {
        let mut workspace = Workspace::new();
        let pane = 1;
        workspace.set_root_pane(pane, 10);
        workspace.add_popout(Popout::new(
            4,
            vec![20, 21],
            Some(21),
            0.0,
            0.0,
            640.0,
            480.0,
        ));
        let snapshot = SelectionSnapshot::capture(&workspace, Some(21), None);
        // Undo of closing a pop-out recreates it with a fresh id.
        let mut recreated = Workspace::new();
        recreated.set_root_pane(pane, 10);
        recreated.add_popout(Popout::new(
            9,
            vec![20, 21],
            Some(20),
            0.0,
            0.0,
            640.0,
            480.0,
        ));
        let mut focus = None;
        snapshot.restore(&mut recreated, &mut focus, None);
        assert_eq!(recreated.popout(9).unwrap().active, Some(21));
        assert_eq!(focus, Some(21));
    }

    #[test]
    fn remap_paths_rewrites_open_and_closed_mark_history() {
        let mut history = History::default();
        history.record_marks(
            Weak::new(),
            r"C:\Lib\Book.pdf".to_string(),
            MarksSnapshot::default(),
        );
        history.remap_paths(&[(r"C:\Lib".to_string(), r"C:\Library".to_string())]);
        let Some(HistoryEntry::Marks { path, .. }) = history.pop_undo() else {
            panic!("expected mark entry");
        };
        assert_eq!(path, r"C:\Library\Book.pdf");
    }
}
