//! UI-independent workspace layout: a recursive tree of panes (each with its
//! own tab strip and active tab), drop zones for tab docking, draggable split
//! dividers and pop-out window tab groups. Serializable so the open workspace
//! can be restored on launch.

use eframe::egui::{Pos2, Rect, pos2, vec2};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

pub type TabId = u64;
pub type PaneId = u64;
pub type PopoutId = u64;

/// Clamp for split ratios so a pane can never be dragged to zero size.
pub const MIN_RATIO: f32 = 0.12;
pub const MAX_RATIO: f32 = 0.88;
/// Fraction of a pane's width/height (per side) that acts as a drop-to-split
/// edge; the middle remains a move-to-pane target.
pub const DROP_EDGE_FRACTION: f32 = 0.25;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SplitAxis {
    /// Children sit side by side (left, right).
    Horizontal,
    /// Children stack (top, bottom).
    Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropZone {
    Center,
    Left,
    Right,
    Top,
    Bottom,
}

impl DropZone {
    /// Split axis for an edge drop, or `None` for the centre (move into pane).
    pub fn axis(self) -> Option<SplitAxis> {
        match self {
            DropZone::Left | DropZone::Right => Some(SplitAxis::Horizontal),
            DropZone::Top | DropZone::Bottom => Some(SplitAxis::Vertical),
            DropZone::Center => None,
        }
    }

    /// True when the newly created pane goes before (left/top of) the target.
    pub fn splits_before(self) -> bool {
        matches!(self, DropZone::Left | DropZone::Top)
    }
}

/// Which region of a pane rect a drag is hovering over.
pub fn drop_zone(rect: Rect, pos: Pos2) -> DropZone {
    if !rect.is_positive() {
        return DropZone::Center;
    }
    let left = (pos.x - rect.min.x) / rect.width();
    let right = (rect.max.x - pos.x) / rect.width();
    let top = (pos.y - rect.min.y) / rect.height();
    let bottom = (rect.max.y - pos.y) / rect.height();
    let dx = left.min(right);
    let dy = top.min(bottom);
    let edge = dx.min(dy);
    if edge > DROP_EDGE_FRACTION {
        return DropZone::Center;
    }
    if dx <= dy {
        if left <= right {
            DropZone::Left
        } else {
            DropZone::Right
        }
    } else if top <= bottom {
        DropZone::Top
    } else {
        DropZone::Bottom
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum LayoutNode {
    Pane(PaneId),
    Split {
        axis: SplitAxis,
        ratio: f32,
        first: Box<LayoutNode>,
        second: Box<LayoutNode>,
    },
}

impl LayoutNode {
    fn contains(&self, pane: PaneId) -> bool {
        match self {
            LayoutNode::Pane(id) => *id == pane,
            LayoutNode::Split { first, second, .. } => {
                first.contains(pane) || second.contains(pane)
            }
        }
    }

    fn first_leaf(&self) -> PaneId {
        match self {
            LayoutNode::Pane(id) => *id,
            LayoutNode::Split { first, .. } => first.first_leaf(),
        }
    }

    fn collect_leaves(&self, out: &mut Vec<PaneId>) {
        match self {
            LayoutNode::Pane(id) => out.push(*id),
            LayoutNode::Split { first, second, .. } => {
                first.collect_leaves(out);
                second.collect_leaves(out);
            }
        }
    }

    fn leaves(&self) -> Vec<PaneId> {
        let mut out = Vec::new();
        self.collect_leaves(&mut out);
        out
    }

    /// Split the leaf `target` into `first`/`second` children. `new_first`
    /// places the new leaf before the existing target in layout order.
    fn split_leaf(
        &mut self,
        target: PaneId,
        axis: SplitAxis,
        ratio: f32,
        new_leaf: LayoutNode,
        new_first: bool,
    ) -> bool {
        match self {
            LayoutNode::Pane(id) if *id == target => {
                let existing = LayoutNode::Pane(*id);
                let (first, second) = if new_first {
                    (new_leaf, existing)
                } else {
                    (existing, new_leaf)
                };
                *self = LayoutNode::Split {
                    axis,
                    ratio,
                    first: Box::new(first),
                    second: Box::new(second),
                };
                true
            }
            LayoutNode::Pane(_) => false,
            LayoutNode::Split { first, second, .. } => {
                first.split_leaf(target, axis, ratio, new_leaf.clone(), new_first)
                    || second.split_leaf(target, axis, ratio, new_leaf, new_first)
            }
        }
    }

    /// Remove a leaf; returns the replacement node (sibling when a split loses
    /// one side) or `None` when this whole subtree is gone.
    fn remove_leaf(self, target: PaneId) -> Option<LayoutNode> {
        match self {
            LayoutNode::Pane(id) => (id != target).then_some(LayoutNode::Pane(id)),
            LayoutNode::Split {
                axis,
                ratio,
                first,
                second,
            } => match (first.remove_leaf(target), second.remove_leaf(target)) {
                (Some(a), Some(b)) => Some(LayoutNode::Split {
                    axis,
                    ratio,
                    first: Box::new(a),
                    second: Box::new(b),
                }),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            },
        }
    }

    fn set_ratio(&mut self, path: &[bool], ratio: f32) -> bool {
        let LayoutNode::Split {
            ratio: current,
            first,
            second,
            ..
        } = self
        else {
            return false;
        };
        let Some((head, tail)) = path.split_first() else {
            *current = ratio.clamp(MIN_RATIO, MAX_RATIO);
            return true;
        };
        if *head {
            second.set_ratio(tail, ratio)
        } else {
            first.set_ratio(tail, ratio)
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pane {
    pub id: PaneId,
    pub tabs: Vec<TabId>,
    pub active: Option<TabId>,
}

impl Pane {
    fn new(id: PaneId) -> Self {
        Pane {
            id,
            tabs: Vec::new(),
            active: None,
        }
    }

    fn normalize(&mut self) {
        if self
            .active
            .as_ref()
            .is_none_or(|active| !self.tabs.contains(active))
        {
            self.active = self.tabs.first().copied();
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Popout {
    pub id: PopoutId,
    pub tabs: Vec<TabId>,
    pub active: Option<TabId>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Popout {
    pub fn new(
        id: PopoutId,
        tabs: Vec<TabId>,
        active: Option<TabId>,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    ) -> Self {
        let mut popout = Popout {
            id,
            tabs,
            active,
            x,
            y,
            width: width.max(320.0),
            height: height.max(240.0),
        };
        popout.normalize();
        popout
    }

    pub fn normalize(&mut self) {
        if self
            .active
            .as_ref()
            .is_none_or(|active| !self.tabs.contains(active))
        {
            self.active = self.tabs.first().copied();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabLocation {
    Pane(PaneId),
    Popout(PopoutId),
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Workspace {
    pub root: Option<LayoutNode>,
    pub panes: BTreeMap<PaneId, Pane>,
    pub active_pane: Option<PaneId>,
    pub popouts: Vec<Popout>,
}

#[derive(Clone, Debug)]
pub struct PaneLayout {
    pub pane: PaneId,
    pub rect: Rect,
}

#[derive(Clone, Debug)]
pub struct DividerLayout {
    /// Path to the split node from the root (`false` = first child, `true` =
    /// second child); stored in drag state and passed to [`Workspace::set_ratio`].
    pub path: Vec<bool>,
    pub rect: Rect,
    pub axis: SplitAxis,
    /// Combined extent of both children along `axis` (excluding the gap), used
    /// to convert pointer movement into a ratio delta.
    pub span: f32,
    pub ratio: f32,
}

#[derive(Clone, Debug, Default)]
pub struct WorkspaceLayout {
    pub panes: Vec<PaneLayout>,
    pub dividers: Vec<DividerLayout>,
}

impl WorkspaceLayout {
    pub fn pane_at(&self, pos: Pos2) -> Option<PaneId> {
        self.panes
            .iter()
            .find(|layout| layout.rect.contains(pos))
            .map(|layout| layout.pane)
    }

    pub fn pane_rect(&self, pane: PaneId) -> Option<Rect> {
        self.panes
            .iter()
            .find(|layout| layout.pane == pane)
            .map(|layout| layout.rect)
    }

    pub fn divider_at(&self, pos: Pos2) -> Option<&DividerLayout> {
        self.dividers
            .iter()
            .find(|divider| divider.rect.contains(pos))
    }
}

impl Workspace {
    pub fn new() -> Self {
        Workspace::default()
    }

    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    pub fn pane(&self, pane: PaneId) -> Option<&Pane> {
        self.panes.get(&pane)
    }

    pub fn pane_mut(&mut self, pane: PaneId) -> Option<&mut Pane> {
        self.panes.get_mut(&pane)
    }

    pub fn popout(&self, id: PopoutId) -> Option<&Popout> {
        self.popouts.iter().find(|popout| popout.id == id)
    }

    pub fn popout_mut(&mut self, id: PopoutId) -> Option<&mut Popout> {
        self.popouts.iter_mut().find(|popout| popout.id == id)
    }

    pub fn active_pane(&self) -> Option<PaneId> {
        self.active_pane
            .filter(|pane| self.panes.contains_key(pane))
            .or_else(|| self.root.as_ref().map(LayoutNode::first_leaf))
    }

    pub fn active_tab(&self) -> Option<TabId> {
        let pane = self.active_pane()?;
        self.panes.get(&pane).and_then(|pane| pane.active)
    }

    pub fn set_active_pane(&mut self, pane: PaneId) {
        if self.panes.contains_key(&pane) {
            self.active_pane = Some(pane);
        }
    }

    pub fn set_active_tab(&mut self, pane: PaneId, tab: TabId) {
        if let Some(p) = self.panes.get_mut(&pane)
            && p.tabs.contains(&tab)
        {
            p.active = Some(tab);
            self.active_pane = Some(pane);
        }
    }

    /// True when any open tab (main panes or pop-outs) matches `predicate`.
    /// Allocation-free shortcut for per-frame visibility checks.
    pub fn any_tab(&self, mut predicate: impl FnMut(TabId) -> bool) -> bool {
        fn walk(
            node: &LayoutNode,
            predicate: &mut impl FnMut(TabId) -> bool,
            panes: &BTreeMap<PaneId, Pane>,
        ) -> bool {
            match node {
                LayoutNode::Pane(id) => panes
                    .get(id)
                    .is_some_and(|pane| pane.tabs.iter().copied().any(&mut *predicate)),
                LayoutNode::Split { first, second, .. } => {
                    walk(first, predicate, panes) || walk(second, predicate, panes)
                }
            }
        }
        if let Some(root) = &self.root
            && walk(root, &mut predicate, &self.panes)
        {
            return true;
        }
        for popout in &self.popouts {
            if popout.tabs.iter().copied().any(&mut predicate) {
                return true;
            }
        }
        false
    }

    /// All tab ids in main panes, in layout order.
    pub fn all_tabs(&self) -> Vec<TabId> {
        self.root
            .as_ref()
            .map(LayoutNode::leaves)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|pane| self.panes.get(&pane))
            .flat_map(|pane| pane.tabs.iter().copied())
            .collect()
    }

    /// Active tab of every visible main-workspace pane (layout order). These
    /// are the only tabs on screen; hidden tabs in the same panes are skipped.
    pub fn visible_tabs(&self) -> Vec<TabId> {
        self.root
            .as_ref()
            .map(LayoutNode::leaves)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|pane| self.panes.get(&pane).and_then(|pane| pane.active))
            .collect()
    }

    /// Pane ids in comic reading order: top-to-bottom visual rows, left to
    /// right within a row. Computed from the split-tree geometry so a grid
    /// built as two side-by-side vertical columns still reads row by row
    /// (top-left, top-right, bottom-left, bottom-right).
    pub fn pane_reading_order(&self) -> Vec<PaneId> {
        let Some(root) = &self.root else {
            return Vec::new();
        };
        let mut panes = Vec::new();
        collect_pane_positions(
            root,
            Rect::from_min_size(Pos2::ZERO, vec2(1.0, 1.0)),
            &mut panes,
        );
        // Pane and pop-out counts are small: a short insertion sort avoids
        // monomorphizing two separate generic stable-sort routines.
        for index in 1..panes.len() {
            let mut slot = index;
            while slot > 0 {
                let (a, b) = (&panes[slot], &panes[slot - 1]);
                let ord =
                    a.1.y
                        .total_cmp(&b.1.y)
                        .then_with(|| a.1.x.total_cmp(&b.1.x))
                        .then_with(|| a.0.cmp(&b.0));
                if ord.is_lt() {
                    panes.swap(slot - 1, slot);
                    slot -= 1;
                } else {
                    break;
                }
            }
        }
        panes.into_iter().map(|(pane, _)| pane).collect()
    }

    /// All tabs in Ctrl+Tab order: every main-pane tab strip in comic reading
    /// order (top-left to bottom-right, strip order inside each pane), then
    /// related pop-out windows after the main workspace (top-left to
    /// bottom-right by window position, strip order inside each window).
    pub fn cycle_tab_order(&self) -> Vec<TabId> {
        let mut order = Vec::new();
        for pane_id in self.pane_reading_order() {
            if let Some(pane) = self.panes.get(&pane_id) {
                order.extend(pane.tabs.iter().copied());
            }
        }
        let mut popouts: Vec<&Popout> = self.popouts.iter().collect();
        for index in 1..popouts.len() {
            let mut slot = index;
            while slot > 0 {
                let (a, b) = (popouts[slot], popouts[slot - 1]);
                let ord =
                    a.y.total_cmp(&b.y)
                        .then_with(|| a.x.total_cmp(&b.x))
                        .then_with(|| a.id.cmp(&b.id));
                if ord.is_lt() {
                    popouts.swap(slot - 1, slot);
                    slot -= 1;
                } else {
                    break;
                }
            }
        }
        for popout in popouts {
            order.extend(popout.tabs.iter().copied());
        }
        order
    }

    pub fn contains_tab(&self, tab: TabId) -> bool {
        self.locate_tab(tab).is_some()
    }

    pub fn locate_tab(&self, tab: TabId) -> Option<TabLocation> {
        for (id, pane) in &self.panes {
            if pane.tabs.contains(&tab) {
                return Some(TabLocation::Pane(*id));
            }
        }
        for popout in &self.popouts {
            if popout.tabs.contains(&tab) {
                return Some(TabLocation::Popout(popout.id));
            }
        }
        None
    }

    pub fn pane_for_tab(&self, tab: TabId) -> Option<PaneId> {
        match self.locate_tab(tab)? {
            TabLocation::Pane(pane) => Some(pane),
            TabLocation::Popout(_) => None,
        }
    }

    /// Pane at the far-right edge of the main layout (last leaf in layout order).
    pub fn last_leaf(&self) -> Option<PaneId> {
        self.root
            .as_ref()
            .and_then(|root| root.leaves().last().copied())
    }

    /// Fraction of the main workspace width occupied by `pane` in the layout.
    pub fn pane_width_fraction(&self, pane: PaneId) -> Option<f32> {
        fn walk(node: &LayoutNode, target: PaneId) -> Option<f32> {
            match node {
                LayoutNode::Pane(id) => (*id == target).then_some(1.0),
                LayoutNode::Split {
                    axis,
                    ratio,
                    first,
                    second,
                } => {
                    let ratio = ratio.clamp(MIN_RATIO, MAX_RATIO);
                    match axis {
                        SplitAxis::Horizontal => walk(first, target)
                            .map(|width| width * ratio)
                            .or_else(|| walk(second, target).map(|width| width * (1.0 - ratio))),
                        SplitAxis::Vertical => walk(first, target).or_else(|| walk(second, target)),
                    }
                }
            }
        }
        self.root.as_ref().and_then(|root| walk(root, pane))
    }

    /// Wrap the whole main layout in a horizontal split with a new full-height
    /// pane on the far right. `ratio` is the existing layout's share of the
    /// width; the new right pane takes the rest.
    pub fn wrap_root_with_right_pane(&mut self, new_pane: PaneId, ratio: f32) -> bool {
        if self.panes.contains_key(&new_pane) {
            return false;
        }
        let Some(root) = self.root.take() else {
            return false;
        };
        self.panes.insert(new_pane, Pane::new(new_pane));
        self.root = Some(LayoutNode::Split {
            axis: SplitAxis::Horizontal,
            ratio: ratio.clamp(MIN_RATIO, MAX_RATIO),
            first: Box::new(root),
            second: Box::new(LayoutNode::Pane(new_pane)),
        });
        self.active_pane = Some(new_pane);
        true
    }

    pub fn tab_count(&self) -> usize {
        self.all_tabs().len() + self.popouts.iter().map(|p| p.tabs.len()).sum::<usize>()
    }

    /// Create the first (root) pane holding `tab`.
    pub fn set_root_pane(&mut self, pane_id: PaneId, tab: TabId) {
        let mut pane = Pane::new(pane_id);
        pane.tabs.push(tab);
        pane.active = Some(tab);
        self.panes.insert(pane_id, pane);
        self.root = Some(LayoutNode::Pane(pane_id));
        self.active_pane = Some(pane_id);
    }

    pub fn active_pane_has_tab(&self, tab: TabId) -> bool {
        self.active_pane()
            .and_then(|pane| self.panes.get(&pane))
            .is_some_and(|pane| pane.tabs.contains(&tab))
    }

    /// Append/insert a tab in an existing main pane and activate it.
    pub fn add_tab(&mut self, pane: PaneId, tab: TabId, index: Option<usize>) -> bool {
        let Some(p) = self.panes.get_mut(&pane) else {
            return false;
        };
        if p.tabs.contains(&tab) {
            return false;
        }
        let index = index.unwrap_or(p.tabs.len()).min(p.tabs.len());
        p.tabs.insert(index, tab);
        p.active = Some(tab);
        self.active_pane = Some(pane);
        true
    }

    /// Append/insert a tab in a pop-out window and activate it.
    pub fn add_popout_tab(&mut self, popout: PopoutId, tab: TabId, index: Option<usize>) -> bool {
        let Some(p) = self.popout_mut(popout) else {
            return false;
        };
        if p.tabs.contains(&tab) {
            return false;
        }
        let index = index.unwrap_or(p.tabs.len()).min(p.tabs.len());
        p.tabs.insert(index, tab);
        p.active = Some(tab);
        true
    }

    pub fn add_popout(&mut self, popout: Popout) {
        if !self.popouts.iter().any(|p| p.id == popout.id) {
            self.popouts.push(popout);
        }
    }

    fn normalize_active(&mut self) {
        for pane in self.panes.values_mut() {
            pane.normalize();
        }
        for popout in &mut self.popouts {
            popout.normalize();
        }
        if let Some(root) = &self.root {
            if self
                .active_pane
                .is_none_or(|pane| !self.panes.contains_key(&pane))
            {
                self.active_pane = Some(root.first_leaf());
            }
        } else {
            self.active_pane = None;
        }
    }

    /// Remove a main pane from the map and collapse its parent split. The
    /// sibling subtree takes the parent's place.
    pub fn remove_pane(&mut self, pane: PaneId) -> Option<Pane> {
        let removed = self.panes.remove(&pane)?;
        if let Some(root) = self.root.take() {
            self.root = root.remove_leaf(pane);
        }
        if self.root.is_none() {
            self.panes.clear();
            self.active_pane = None;
        } else {
            if self.active_pane == Some(pane) {
                self.active_pane = None;
            }
            self.normalize_active();
        }
        Some(removed)
    }

    /// Split a pane along an edge drop zone, creating a new empty pane beside
    /// it. Returns the new pane id, or `None` for a centre drop/unknown pane.
    pub fn split_pane(
        &mut self,
        target: PaneId,
        zone: DropZone,
        new_pane: PaneId,
    ) -> Option<PaneId> {
        let axis = zone.axis()?;
        if !self.panes.contains_key(&target) || self.panes.contains_key(&new_pane) {
            return None;
        }
        let root = self.root.as_mut()?;
        if !root.contains(target) {
            return None;
        }
        let new_first = zone.splits_before();
        if !root.split_leaf(target, axis, 0.5, LayoutNode::Pane(new_pane), new_first) {
            return None;
        }
        self.panes.insert(new_pane, Pane::new(new_pane));
        self.active_pane = Some(new_pane);
        Some(new_pane)
    }

    /// Remove `tab` from whichever pane/popout holds it. Empty panes collapse
    /// into their sibling; empty popouts are removed. Returns where it was.
    pub fn remove_tab(&mut self, tab: TabId) -> Option<TabLocation> {
        let location = self.locate_tab(tab)?;
        match location {
            TabLocation::Pane(pane) => {
                let empty = if let Some(p) = self.panes.get_mut(&pane) {
                    let was_active = p.active == Some(tab);
                    let index = p.tabs.iter().position(|&t| t == tab);
                    let next = index.and_then(|i| {
                        p.tabs
                            .get(i + 1)
                            .or_else(|| i.checked_sub(1).and_then(|prev| p.tabs.get(prev)))
                            .copied()
                    });
                    p.tabs.retain(|&t| t != tab);
                    if was_active {
                        p.active = next;
                    }
                    p.normalize();
                    p.tabs.is_empty()
                } else {
                    return None;
                };
                if empty {
                    self.remove_pane(pane);
                } else {
                    self.normalize_active();
                }
            }
            TabLocation::Popout(id) => {
                let empty = if let Some(p) = self.popout_mut(id) {
                    let was_active = p.active == Some(tab);
                    let index = p.tabs.iter().position(|&t| t == tab);
                    let next = index.and_then(|i| {
                        p.tabs
                            .get(i + 1)
                            .or_else(|| i.checked_sub(1).and_then(|prev| p.tabs.get(prev)))
                            .copied()
                    });
                    p.tabs.retain(|&t| t != tab);
                    if was_active {
                        p.active = next;
                    }
                    p.normalize();
                    p.tabs.is_empty()
                } else {
                    return None;
                };
                if empty {
                    self.popouts.retain(|p| p.id != id);
                }
            }
        }
        Some(location)
    }

    /// Move a tab to a main pane (optionally at an index; `None` appends).
    /// Activates the tab and its pane.
    pub fn move_tab_to_pane(&mut self, tab: TabId, to: PaneId, index: Option<usize>) -> bool {
        if !self.panes.contains_key(&to) {
            return false;
        }
        let Some(from) = self.locate_tab(tab) else {
            return false;
        };
        match from {
            TabLocation::Pane(source) if source == to => {
                let Some(p) = self.panes.get_mut(&to) else {
                    return false;
                };
                let Some(current) = p.tabs.iter().position(|&t| t == tab) else {
                    return false;
                };
                p.tabs.remove(current);
                let index = index.unwrap_or(p.tabs.len()).min(p.tabs.len());
                p.tabs.insert(index, tab);
                p.active = Some(tab);
                self.active_pane = Some(to);
                true
            }
            _ => {
                self.remove_tab(tab);
                if !self.panes.contains_key(&to) {
                    return false;
                }
                self.add_tab(to, tab, index)
            }
        }
    }

    /// Move a tab into a pop-out window.
    pub fn move_tab_to_popout(&mut self, tab: TabId, to: PopoutId, index: Option<usize>) -> bool {
        if self.popout(to).is_none() {
            return false;
        }
        let Some(from) = self.locate_tab(tab) else {
            return false;
        };
        // Never move the last tab out of the main workspace.
        if matches!(from, TabLocation::Pane(_)) && self.all_tabs().len() <= 1 {
            return false;
        }
        if from == TabLocation::Popout(to) {
            let Some(p) = self.popout_mut(to) else {
                return false;
            };
            let Some(current) = p.tabs.iter().position(|&t| t == tab) else {
                return false;
            };
            p.tabs.remove(current);
            let index = index.unwrap_or(p.tabs.len()).min(p.tabs.len());
            p.tabs.insert(index, tab);
            p.active = Some(tab);
            return true;
        }
        self.remove_tab(tab);
        if self.popout(to).is_none() {
            return false;
        }
        self.add_popout_tab(to, tab, index)
    }

    /// Split `target` along `zone` and move `tab` into the new pane. A lone tab
    /// in `target` dropping on its own edge is a no-op (returns `None`).
    pub fn split_with_tab(
        &mut self,
        tab: TabId,
        target: PaneId,
        zone: DropZone,
        new_pane: PaneId,
    ) -> Option<PaneId> {
        let axis = zone.axis()?;
        let _ = axis;
        let location = self.locate_tab(tab)?;
        if location == TabLocation::Pane(target)
            && self
                .panes
                .get(&target)
                .is_some_and(|pane| pane.tabs.len() <= 1)
        {
            return None;
        }
        let previous_source = match location {
            TabLocation::Pane(pane) => Some(pane),
            TabLocation::Popout(_) => None,
        };
        self.split_pane(target, zone, new_pane)?;
        let removed = self.remove_tab(tab);
        if let (Some(source), Some(_)) = (previous_source, removed.as_ref())
            && source != target
            && self.panes.contains_key(&source)
            && self.pane(source).is_some_and(|pane| pane.tabs.is_empty())
        {
            self.remove_pane(source);
        }
        // `remove_tab` may have removed the freshly created empty pane if the
        // source was the target pane and became empty; guard for that.
        if !self.panes.contains_key(&new_pane) {
            return None;
        }
        if let Some(pane) = self.panes.get_mut(&new_pane) {
            pane.tabs.push(tab);
            pane.active = Some(tab);
            self.active_pane = Some(new_pane);
            Some(new_pane)
        } else {
            None
        }
    }

    /// Pull `tab` out of a main pane into a new pop-out window. Returns false
    /// if the tab is already in a popout, unknown, or the last tab left in the
    /// main workspace.
    pub fn popout_tab(
        &mut self,
        tab: TabId,
        popout_id: PopoutId,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    ) -> bool {
        if self.popouts.iter().any(|p| p.id == popout_id) {
            return false;
        }
        if !matches!(self.locate_tab(tab), Some(TabLocation::Pane(_))) {
            return false;
        }
        if self.all_tabs().len() <= 1 {
            return false;
        }
        self.remove_tab(tab);
        self.popouts.push(Popout::new(
            popout_id,
            vec![tab],
            Some(tab),
            x,
            y,
            width,
            height,
        ));
        true
    }

    /// Guarantee the main workspace has a tab: when all remaining tabs live
    /// in pop-out windows, move one back into a fresh root pane. Returns true
    /// when a tab was moved.
    pub fn ensure_main_tab(&mut self, new_pane_id: PaneId) -> bool {
        if self.root.is_some() {
            return false;
        }
        let mut removed_popout = None;
        let Some(tab) = self.popouts.iter_mut().find_map(|popout| {
            let tab = popout
                .active
                .filter(|tab| popout.tabs.contains(tab))
                .or_else(|| popout.tabs.first().copied())?;
            popout.tabs.retain(|&t| t != tab);
            popout.normalize();
            if popout.tabs.is_empty() {
                removed_popout = Some(popout.id);
            }
            Some(tab)
        }) else {
            return false;
        };
        if let Some(id) = removed_popout {
            self.popouts.retain(|popout| popout.id != id);
        }
        self.set_root_pane(new_pane_id, tab);
        true
    }

    /// Move every tab of a pop-out into the main workspace (appending to the
    /// active pane, or creating a root pane with `new_pane_id` when empty).
    /// Removes the popout entry. Returns the moved tabs, or empty when the
    /// popout does not exist.
    pub fn dock_popout(&mut self, popout_id: PopoutId, new_pane_id: PaneId) -> Vec<TabId> {
        let Some(index) = self.popouts.iter().position(|p| p.id == popout_id) else {
            return Vec::new();
        };
        let popout = self.popouts.remove(index);
        if popout.tabs.is_empty() {
            return Vec::new();
        }
        if self.root.is_none() {
            let mut pane = Pane::new(new_pane_id);
            pane.tabs = popout.tabs.clone();
            pane.active = Some(popout.active.unwrap_or(pane.tabs[0]));
            self.panes.insert(new_pane_id, pane);
            self.root = Some(LayoutNode::Pane(new_pane_id));
            self.active_pane = Some(new_pane_id);
        } else {
            let existing: HashSet<TabId> = self
                .panes
                .values()
                .flat_map(|pane| pane.tabs.iter().copied())
                .collect();
            let to_add: Vec<TabId> = popout
                .tabs
                .iter()
                .copied()
                .filter(|tab| !existing.contains(tab))
                .collect();
            if let Some(active) = self.active_pane()
                && let Some(pane) = self.panes.get_mut(&active)
            {
                for tab in to_add {
                    pane.tabs.push(tab);
                }
                pane.active = Some(popout.active.unwrap_or(pane.tabs[0]));
                self.active_pane = Some(active);
            }
        }
        popout.tabs
    }

    /// Remove a popout and return its tabs so the app can close them.
    pub fn remove_popout(&mut self, popout_id: PopoutId) -> Option<Popout> {
        let index = self.popouts.iter().position(|p| p.id == popout_id)?;
        Some(self.popouts.remove(index))
    }

    /// Drop tab ids that no longer exist (e.g. a restored file failed to open),
    /// collapsing empty panes/popouts.
    pub fn retain_tabs(&mut self, valid: &HashSet<TabId>) {
        for pane in self.panes.values_mut() {
            pane.tabs.retain(|tab| valid.contains(tab));
            pane.normalize();
        }
        let empty_panes: Vec<PaneId> = self
            .panes
            .iter()
            .filter(|(_, pane)| pane.tabs.is_empty())
            .map(|(id, _)| *id)
            .collect();
        for pane in empty_panes {
            self.remove_pane(pane);
        }
        for popout in &mut self.popouts {
            popout.tabs.retain(|tab| valid.contains(tab));
            popout.normalize();
        }
        self.popouts.retain(|popout| !popout.tabs.is_empty());
        self.normalize_active();
    }

    /// Split ratio drag: clamp and store a new ratio at `path`.
    pub fn set_ratio(&mut self, path: &[bool], ratio: f32) -> bool {
        self.root
            .as_mut()
            .is_some_and(|root| root.set_ratio(path, ratio))
    }

    pub fn ratio_at(&self, path: &[bool]) -> Option<f32> {
        let mut node = self.root.as_ref()?;
        for &step in path {
            match node {
                LayoutNode::Split { first, second, .. } => {
                    node = if step { second } else { first };
                }
                LayoutNode::Pane(_) => return None,
            }
        }
        match node {
            LayoutNode::Split { ratio, .. } => Some(*ratio),
            LayoutNode::Pane(_) => None,
        }
    }

    /// Compute pane and divider rectangles for `rect`, leaving `gap` pixels
    /// between split children for the draggable divider handle.
    pub fn layout(&self, rect: Rect, gap: f32) -> WorkspaceLayout {
        let mut out = WorkspaceLayout::default();
        let Some(root) = &self.root else {
            return out;
        };
        let gap = gap.max(0.0);
        let mut path = Vec::new();
        layout_node(root, rect, gap, &mut path, &mut out);
        out
    }
}

fn collect_pane_positions(node: &LayoutNode, rect: Rect, out: &mut Vec<(PaneId, Pos2)>) {
    match node {
        LayoutNode::Pane(pane) => out.push((*pane, rect.min)),
        LayoutNode::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let ratio = ratio.clamp(MIN_RATIO, MAX_RATIO);
            match axis {
                SplitAxis::Horizontal => {
                    let split_x = rect.min.x + rect.width().max(0.0) * ratio;
                    collect_pane_positions(
                        first,
                        Rect::from_min_max(rect.min, pos2(split_x, rect.max.y)),
                        out,
                    );
                    collect_pane_positions(
                        second,
                        Rect::from_min_max(pos2(split_x, rect.min.y), rect.max),
                        out,
                    );
                }
                SplitAxis::Vertical => {
                    let split_y = rect.min.y + rect.height().max(0.0) * ratio;
                    collect_pane_positions(
                        first,
                        Rect::from_min_max(rect.min, pos2(rect.max.x, split_y)),
                        out,
                    );
                    collect_pane_positions(
                        second,
                        Rect::from_min_max(pos2(rect.min.x, split_y), rect.max),
                        out,
                    );
                }
            }
        }
    }
}

fn layout_node(
    node: &LayoutNode,
    rect: Rect,
    gap: f32,
    path: &mut Vec<bool>,
    out: &mut WorkspaceLayout,
) {
    match node {
        LayoutNode::Pane(pane) => out.panes.push(PaneLayout { pane: *pane, rect }),
        LayoutNode::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let ratio = ratio.clamp(MIN_RATIO, MAX_RATIO);
            match axis {
                SplitAxis::Horizontal => {
                    let gap = gap.min((rect.width() * 0.4).max(0.0));
                    let span = (rect.width() - gap).max(0.0);
                    let split_x = rect.min.x + span * ratio;
                    let first_rect = Rect::from_min_max(rect.min, pos2(split_x, rect.max.y));
                    let divider = Rect::from_min_max(
                        pos2(split_x, rect.min.y),
                        pos2(split_x + gap, rect.max.y),
                    );
                    let second_rect = Rect::from_min_max(pos2(split_x + gap, rect.min.y), rect.max);
                    out.dividers.push(DividerLayout {
                        path: path.clone(),
                        rect: divider,
                        axis: *axis,
                        span: span.max(1.0),
                        ratio,
                    });
                    path.push(false);
                    layout_node(first, first_rect, gap, path, out);
                    path.pop();
                    path.push(true);
                    layout_node(second, second_rect, gap, path, out);
                    path.pop();
                }
                SplitAxis::Vertical => {
                    let gap = gap.min((rect.height() * 0.4).max(0.0));
                    let span = (rect.height() - gap).max(0.0);
                    let split_y = rect.min.y + span * ratio;
                    let first_rect = Rect::from_min_max(rect.min, pos2(rect.max.x, split_y));
                    let divider = Rect::from_min_max(
                        pos2(rect.min.x, split_y),
                        pos2(rect.max.x, split_y + gap),
                    );
                    let second_rect = Rect::from_min_max(pos2(rect.min.x, split_y + gap), rect.max);
                    out.dividers.push(DividerLayout {
                        path: path.clone(),
                        rect: divider,
                        axis: *axis,
                        span: span.max(1.0),
                        ratio,
                    });
                    path.push(false);
                    layout_node(first, first_rect, gap, path, out);
                    path.pop();
                    path.push(true);
                    layout_node(second, second_rect, gap, path, out);
                    path.pop();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{pos2, vec2};

    fn rect() -> Rect {
        Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 600.0))
    }

    #[test]
    fn cycle_order_reads_grid_rows_then_popouts() {
        let mut ws = Workspace::new();
        ws.set_root_pane(1, 1);
        ws.add_tab(1, 2, None); // pane 1 strip: [1, 2]
        ws.split_pane(1, DropZone::Right, 2).unwrap();
        ws.split_pane(1, DropZone::Bottom, 3).unwrap();
        ws.add_tab(3, 3, None);
        ws.split_pane(2, DropZone::Bottom, 4).unwrap();
        ws.add_tab(2, 4, None);
        ws.add_tab(4, 5, None);
        // A horizontal root split of two vertical columns would put pane 3
        // before pane 2 in tree order; comic order reads the top row first.
        assert_eq!(ws.pane_reading_order(), vec![1, 2, 3, 4]);
        ws.add_popout(Popout::new(
            1,
            vec![6, 7],
            Some(6),
            100.0,
            50.0,
            500.0,
            300.0,
        ));
        ws.add_popout(Popout::new(2, vec![8], Some(8), 20.0, 10.0, 500.0, 300.0));
        assert_eq!(ws.cycle_tab_order(), vec![1, 2, 4, 3, 5, 8, 6, 7]);
    }

    #[test]
    fn drop_zones_split_edges_and_centre() {
        let r = rect();
        assert_eq!(drop_zone(r, pos2(500.0, 300.0)), DropZone::Center);
        assert_eq!(drop_zone(r, pos2(20.0, 300.0)), DropZone::Left);
        assert_eq!(drop_zone(r, pos2(980.0, 300.0)), DropZone::Right);
        assert_eq!(drop_zone(r, pos2(500.0, 20.0)), DropZone::Top);
        assert_eq!(drop_zone(r, pos2(500.0, 580.0)), DropZone::Bottom);
        assert_eq!(DropZone::Left.axis(), Some(SplitAxis::Horizontal));
        assert_eq!(DropZone::Bottom.axis(), Some(SplitAxis::Vertical));
        assert_eq!(DropZone::Center.axis(), None);
    }

    #[test]
    fn visible_tabs_only_include_active_pane_tabs() {
        let mut ws = Workspace::new();
        ws.set_root_pane(1, 10);
        ws.add_tab(1, 11, None);
        ws.split_pane(1, DropZone::Right, 2).unwrap();
        ws.add_tab(2, 20, None);
        ws.add_tab(2, 21, None);
        assert_eq!(ws.all_tabs().len(), 4);
        assert_eq!(ws.visible_tabs(), vec![11, 21]);
    }

    #[test]
    fn split_left_and_bottom_nest_recursively() {
        let mut ws = Workspace::new();
        ws.set_root_pane(1, 10);
        let right = ws.split_pane(1, DropZone::Right, 2).unwrap();
        assert_eq!(right, 2);
        let bottom = ws.split_pane(2, DropZone::Bottom, 3).unwrap();
        assert_eq!(bottom, 3);
        // Tab 10 stays in pane 1; add tabs to the new panes.
        assert!(ws.add_tab(2, 11, None));
        assert!(ws.add_tab(3, 12, None));

        let layout = ws.layout(rect(), 6.0);
        assert_eq!(layout.panes.len(), 3);
        assert_eq!(layout.dividers.len(), 2);

        let r1 = layout.pane_rect(1).unwrap();
        let r2 = layout.pane_rect(2).unwrap();
        let r3 = layout.pane_rect(3).unwrap();
        assert!(r1.max.x < r2.min.x);
        assert!((r2.min.y - r3.min.y).abs() < 0.01 || r2.min.y < r3.min.y);
        assert!(r2.max.y < r3.min.y);
        assert!((r3.max.x - r2.max.x).abs() < 0.01);
        assert!((r3.max.y - rect().max.y).abs() < 0.01);
        assert_eq!(layout.pane_at(pos2(10.0, 10.0)), Some(1));
        assert_eq!(layout.pane_at(r3.center()), Some(3));
    }

    #[test]
    fn divider_drag_updates_ratio_and_is_clamped() {
        let mut ws = Workspace::new();
        ws.set_root_pane(1, 10);
        ws.add_tab(1, 11, None);
        ws.split_pane(1, DropZone::Right, 2).unwrap();
        ws.add_tab(2, 12, None);

        let layout = ws.layout(rect(), 6.0);
        let divider = layout.divider_at(pos2(500.0, 300.0)).unwrap();
        assert_eq!(divider.axis, SplitAxis::Horizontal);
        assert!(divider.path.is_empty());
        ws.set_ratio(&divider.path, 0.7);
        assert_eq!(ws.ratio_at(&[]), Some(0.7));
        ws.set_ratio(&[], 5.0);
        assert_eq!(ws.ratio_at(&[]), Some(MAX_RATIO));
        ws.set_ratio(&[], -1.0);
        assert_eq!(ws.ratio_at(&[]), Some(MIN_RATIO));
    }

    #[test]
    fn move_tab_between_panes_and_empty_pane_collapses() {
        let mut ws = Workspace::new();
        ws.set_root_pane(1, 10);
        ws.add_tab(1, 11, None);
        assert!(ws.split_with_tab(11, 1, DropZone::Right, 2).is_some());
        assert_eq!(ws.pane(1).unwrap().tabs, vec![10]);
        assert_eq!(ws.pane(2).unwrap().tabs, vec![11]);
        assert_eq!(ws.active_pane(), Some(2));

        // Moving the last tab of pane 2 back to pane 1 collapses pane 2.
        assert!(ws.move_tab_to_pane(11, 1, Some(0)));
        assert!(ws.pane(2).is_none());
        assert_eq!(ws.pane(1).unwrap().tabs, vec![11, 10]);
        assert_eq!(ws.pane(1).unwrap().active, Some(11));
        assert!(matches!(ws.root, Some(LayoutNode::Pane(1))));
    }

    #[test]
    fn removing_last_tab_collapses_workspace() {
        let mut ws = Workspace::new();
        ws.set_root_pane(1, 10);
        ws.add_tab(1, 11, None);
        ws.split_with_tab(11, 1, DropZone::Top, 2);
        ws.remove_tab(11);
        assert!(ws.pane(2).is_none());
        ws.remove_tab(10);
        assert!(ws.is_empty());
        assert_eq!(ws.active_pane(), None);
    }

    #[test]
    fn reorder_within_pane() {
        let mut ws = Workspace::new();
        ws.set_root_pane(1, 10);
        ws.add_tab(1, 11, None);
        ws.add_tab(1, 12, None);
        assert!(ws.move_tab_to_pane(10, 1, Some(2)));
        assert_eq!(ws.pane(1).unwrap().tabs, vec![11, 12, 10]);
        assert_eq!(ws.pane(1).unwrap().active, Some(10));
    }

    #[test]
    fn popout_and_dock_round_trip() {
        let mut ws = Workspace::new();
        ws.set_root_pane(1, 10);
        ws.add_tab(1, 11, None);
        ws.split_with_tab(11, 1, DropZone::Bottom, 2);
        assert!(ws.popout_tab(11, 7, 100.0, 80.0, 900.0, 700.0));
        assert!(ws.pane(2).is_none());
        assert_eq!(ws.popouts.len(), 1);
        assert_eq!(ws.popouts[0].active, Some(11));

        let moved = ws.dock_popout(7, 3);
        assert_eq!(moved.len(), 1);
        assert!(ws.popouts.is_empty());
        assert_eq!(ws.active_pane(), Some(1));
        assert_eq!(ws.pane(1).unwrap().tabs, vec![10, 11]);
    }

    #[test]
    fn at_least_one_tab_stays_in_the_main_workspace() {
        let mut ws = Workspace::new();
        ws.set_root_pane(1, 10);
        ws.add_tab(1, 11, None);
        assert!(ws.popout_tab(11, 7, 100.0, 80.0, 900.0, 700.0));
        assert!(!ws.popout_tab(10, 8, 100.0, 80.0, 900.0, 700.0));
        assert!(!ws.move_tab_to_popout(10, 7, None));
        assert_eq!(ws.all_tabs(), vec![10]);
        assert_eq!(ws.popouts[0].tabs, vec![11]);

        // Restoring an all-popped-out layout brings one tab back to main.
        ws.remove_tab(10);
        assert!(ws.is_empty());
        assert!(ws.ensure_main_tab(2));
        assert!(!ws.ensure_main_tab(3));
        assert_eq!(ws.all_tabs(), vec![11]);
        assert!(ws.popouts.is_empty());
        assert_eq!(ws.pane(2).unwrap().active, Some(11));
    }

    #[test]
    fn serde_round_trip_restores_tree_and_popouts() {
        let mut ws = Workspace::new();
        ws.set_root_pane(1, 10);
        ws.add_tab(1, 11, None);
        ws.split_with_tab(11, 1, DropZone::Right, 2).unwrap();
        ws.add_tab(1, 12, None);
        ws.set_active_pane(2);
        ws.popout_tab(10, 5, 50.0, 60.0, 800.0, 600.0);
        assert!(ws.set_ratio(&[], 0.42));

        let json = serde_json::to_string(&ws).unwrap();
        let restored: Workspace = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.panes.len(), 2);
        assert_eq!(restored.popouts.len(), 1);
        assert_eq!(restored.popouts[0].id, 5);
        assert_eq!(restored.ratio_at(&[]), Some(0.42));
        assert_eq!(restored.active_tab(), Some(11));
        assert_eq!(restored.pane_for_tab(11), Some(2));
    }

    #[test]
    fn retain_tabs_prunes_missing_tabs_and_panes() {
        let mut ws = Workspace::new();
        ws.set_root_pane(1, 10);
        ws.add_tab(1, 11, None);
        ws.split_with_tab(11, 1, DropZone::Right, 2).unwrap();
        ws.add_tab(1, 12, None);
        ws.popout_tab(10, 5, 50.0, 60.0, 800.0, 600.0);
        let valid: HashSet<TabId> = [11].into_iter().collect();
        ws.retain_tabs(&valid);
        assert_eq!(ws.pane_for_tab(11), Some(2));
        assert!(ws.popouts.is_empty());
        assert_eq!(ws.panes.len(), 1);
        assert!(matches!(ws.root, Some(LayoutNode::Pane(2))));
    }

    #[test]
    fn right_dock_helpers_and_any_tab_cover_nested_layouts() {
        let mut ws = Workspace::new();
        assert!(!ws.wrap_root_with_right_pane(9, 0.5));
        ws.set_root_pane(1, 10);
        let right = ws.split_pane(1, DropZone::Right, 2).unwrap();
        assert_eq!(right, 2);
        let bottom = ws.split_pane(2, DropZone::Bottom, 3).unwrap();
        assert_eq!(bottom, 3);
        assert!(ws.add_tab(2, 11, None));
        assert!(ws.add_tab(3, 12, None));
        ws.popout_tab(12, 5, 0.0, 0.0, 800.0, 600.0);
        assert_eq!(ws.last_leaf(), Some(2));
        assert!((ws.pane_width_fraction(2).unwrap() - 0.5).abs() < 0.001);
        assert_eq!(ws.pane_width_fraction(99), None);
        assert!(ws.any_tab(|id| id == 12), "pop-out tabs count");
        assert!(!ws.any_tab(|id| id == 99));

        assert!(!ws.wrap_root_with_right_pane(1, 0.5));
        assert!(ws.wrap_root_with_right_pane(4, 0.7));
        assert_eq!(ws.last_leaf(), Some(4));
        assert_eq!(ws.active_pane(), Some(4));
        assert!((ws.pane_width_fraction(4).unwrap() - 0.3).abs() < 0.001);
        assert!((ws.pane_width_fraction(2).unwrap() - 0.35).abs() < 0.001);
        let layout = ws.layout(rect(), 6.0);
        let old = layout.pane_rect(1).unwrap();
        let dock = layout.pane_rect(4).unwrap();
        assert!(old.max.x < dock.min.x);
        assert!((dock.min.y - old.min.y).abs() < 0.01);
        assert!((dock.max.y - old.max.y).abs() < 0.01);
        // Out-of-range wrap ratios clamp like split ratios.
        assert!(ws.wrap_root_with_right_pane(5, 5.0));
        assert!((ws.pane_width_fraction(5).unwrap() - (1.0 - MAX_RATIO)).abs() < 0.001);
    }
}
