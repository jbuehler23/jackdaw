//! Conversions between [`DockLayout`], Bevy's dock tree and the tree layouts
//! were saved as before they carried a version, and the panel keys Bevy's
//! dock tabs carry.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::Hash;

use bevy::prelude::*;
use bevy::ui_widgets::{
    ControlOrientation, DockEdge, DockNode as BevyDockNode, DockNodeId, DockPanelKey, DockTabId,
    DockTree as BevyDockTree,
};
use serde::{Deserialize, Serialize};

use crate::dock_layout::{DockLayout, LayoutError, LayoutGroup, LayoutSplit, LayoutTab};
use crate::saved_tree::{NodeId, SavedLeaf, SavedNode, SavedTree, SplitAxis};

/// Separates a panel key's window id from its payload.
pub const PAYLOAD_SEPARATOR: char = '?';

/// The deepest split nesting a tree may have when it is read.
pub const MAX_DEPTH: usize = 64;
/// The most nodes a tree may have when it is read.
pub const MAX_NODES: usize = 4096;

/// Whether `window_id` can name a window: it is not empty and holds no `?`.
pub fn is_valid_window_id(window_id: &str) -> bool {
    !window_id.is_empty() && !window_id.contains(PAYLOAD_SEPARATOR)
}

/// The panel key of a tab showing `window_id`: the window id alone, or the
/// window id, `?` and the payload as is. Keys split at their first `?`, so a
/// window id may not hold one.
pub fn panel_key(window_id: &str, payload: Option<&str>) -> Result<DockPanelKey, LayoutError> {
    if !is_valid_window_id(window_id) {
        return Err(LayoutError::InvalidWindowId(window_id.to_string()));
    }
    Ok(DockPanelKey(match payload {
        Some(payload) => format!("{window_id}{PAYLOAD_SEPARATOR}{payload}"),
        None => window_id.to_string(),
    }))
}

/// The window id and payload of a panel key, split at its first `?`.
pub fn parse_panel_key(key: &str) -> (&str, Option<&str>) {
    match key.split_once(PAYLOAD_SEPARATOR) {
        Some((window_id, payload)) => (window_id, Some(payload)),
        None => (key, None),
    }
}

/// What was repaired to read a saved dock.
#[derive(Clone, Debug, PartialEq)]
pub enum LayoutRepair {
    /// A tab was dropped because its window id is empty or holds a `?`.
    DroppedTab { area: String, window_id: String },
    /// A group lost its area name because an earlier group has it.
    UnnamedDuplicateArea(String),
    /// A split fraction that is not strictly between 0 and 1 was set to a
    /// usable one.
    ClampedFraction { from: f32, to: f32 },
    /// A split share too small to hold in an `f32` was raised to the smallest one.
    RaisedShare(f32),
    /// A group's front tab is not one of its tabs, so its first tab is in front.
    MissingFrontTab { area: String },
    /// A split size that is not finite and positive was set to a usable one.
    ResetSize { from: f32, to: f32 },
    /// An area name was dropped because it names no group of the tree.
    DroppedArea(String),
    /// Ids were repeated or past the tree's counters, so the tree was built
    /// again with new ids.
    Renumbered,
    /// Nodes no split reaches were dropped.
    DroppedUnreachableNodes(usize),
}

impl std::fmt::Display for LayoutRepair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DroppedTab { area, window_id } => {
                write!(f, "dropped tab `{window_id}` from group `{area}`")
            }
            Self::UnnamedDuplicateArea(area) => {
                write!(f, "a second group named `{area}` was left unnamed")
            }
            Self::ClampedFraction { from, to } => write!(f, "split fraction {from} set to {to}"),
            Self::RaisedShare(share) => write!(f, "split share {share} raised above zero"),
            Self::MissingFrontTab { area } => {
                write!(
                    f,
                    "group `{area}` does not hold its front tab, so its first tab is in front"
                )
            }
            Self::ResetSize { from, to } => write!(f, "split size {from} set to {to}"),
            Self::DroppedArea(area) => write!(f, "area `{area}` names no group, so it was dropped"),
            Self::Renumbered => write!(f, "repeated tab or node ids were given new ones"),
            Self::DroppedUnreachableNodes(count) => {
                write!(f, "dropped {count} nodes no split reaches")
            }
        }
    }
}

/// The groups of a Bevy dock that are areas windows name as their default
/// area, by area name.
#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DockAreas(pub BTreeMap<String, DockNodeId>);

impl DockAreas {
    /// The group that is `area`.
    pub fn get(&self, area: &str) -> Option<DockNodeId> {
        self.0.get(area).copied()
    }

    /// The area name of the group `leaf`, if it has one.
    pub fn name_of(&self, leaf: DockNodeId) -> Option<&str> {
        (self.0.iter())
            .find(|(_, node)| **node == leaf)
            .map(|(area, _)| area.as_str())
    }

    /// Forget the names of groups `tree` no longer holds.
    pub fn retain_held(&mut self, tree: &BevyDockTree) {
        self.0.retain(|_, node| tree.leaf(*node).is_some());
    }
}

impl LayoutTab {
    /// The key of the panel this tab shows in Bevy's dock.
    pub fn panel_key(&self) -> Result<DockPanelKey, LayoutError> {
        panel_key(&self.window_id, self.payload.as_deref())
    }

    /// The tab a Bevy dock panel key names.
    pub fn from_panel_key(key: &DockPanelKey) -> Self {
        let (window_id, payload) = parse_panel_key(key.as_str());
        Self {
            window_id: window_id.to_string(),
            payload: payload.map(str::to_string),
        }
    }
}

impl DockLayout {
    /// Bevy's dock tree for this layout and the leaf of each named group.
    ///
    /// The tree is the layout [`flattened`](Self::flattened) without its empty
    /// groups that are not persistent, which Bevy's dock removes. A layout left
    /// with no group gives Bevy's empty root leaf.
    pub fn build_bevy(&self) -> Result<(BevyDockTree, DockAreas), LayoutError> {
        self.validate()?;
        let mut builder = BevyBuilder {
            tree: BevyDockTree::new(),
            areas: DockAreas::default(),
            reusable: HashMap::new(),
        };
        if let Some(layout) = normalize(self, false) {
            check_shares(&layout)?;
            let root = builder.tree.root();
            let placeholder = builder.tree.add_tab(root, SLOT_KEY)?;
            builder.realize(&layout, root, placeholder)?;
        }
        Ok((builder.tree, builder.areas))
    }

    /// Bevy's dock tree for this layout made from `live` by moving its tabs,
    /// so a tab of `live` showing a panel the layout holds keeps its id, and
    /// with it its content. Tabs the layout has no place for are removed.
    pub fn build_bevy_from(
        &self,
        live: &BevyDockTree,
    ) -> Result<(BevyDockTree, DockAreas), LayoutError> {
        self.validate()?;
        let mut builder = BevyBuilder {
            tree: live.clone(),
            areas: DockAreas::default(),
            reusable: HashMap::new(),
        };
        let leaves: Vec<DockNodeId> = live.leaves().map(|(id, _)| id).collect();
        for leaf in leaves {
            builder.tree.set_persistent(leaf, false)?;
        }
        for (_, tab) in live.tabs() {
            (builder.reusable.entry(tab.panel.clone()).or_default()).push_back(tab.id);
        }
        if let Some(layout) = normalize(self, false) {
            check_shares(&layout)?;
            // The new layout grows beside the live one, across the axis of
            // its own top split, so neither merges into the other.
            let edge = match &layout {
                DockLayout::Split(split) if split.orientation == ControlOrientation::Horizontal => {
                    DockEdge::Top
                }
                _ => DockEdge::Left,
            };
            let root = builder.tree.root();
            let (slot, placeholder) = builder.tree.split(root, edge, SLOT_KEY)?;
            builder.realize(&layout, slot, placeholder)?;
        }
        let unplaced: Vec<DockTabId> = builder.reusable.into_values().flatten().collect();
        for tab in unplaced {
            builder.tree.remove_tab(tab)?;
        }
        builder.tree.simplify();
        Ok((builder.tree, builder.areas))
    }

    /// The layout of a Bevy dock tree, naming the groups `areas` holds. A
    /// group named twice takes the name that sorts first, other groups get an
    /// empty name, and names of nodes the tree does not hold are ignored.
    pub fn from_bevy(tree: &BevyDockTree, areas: &DockAreas) -> Result<Self, LayoutError> {
        let mut names: HashMap<DockNodeId, &str> = HashMap::new();
        for (area, node) in &areas.0 {
            names.entry(*node).or_insert(area.as_str());
        }
        from_bevy_node(tree, tree.root(), &names, &mut HashSet::new(), 0)
    }

    /// The layout of a tree saved without a version, flattened, and what was
    /// repaired to read it. Tabs with a window id that cannot be a panel key
    /// are dropped, a repeated area name is kept by its first group only,
    /// fractions not strictly between 0 and 1 are made usable, and a group whose
    /// front tab is gone fronts its first tab. The result always builds a Bevy
    /// dock. Tab titles are left out: a document tab's title is its payload's
    /// file name, and any other tab's is its window's name.
    pub(crate) fn repaired_from_tree(
        tree: &SavedTree,
    ) -> Result<(Self, Vec<LayoutRepair>), LayoutError> {
        let root = tree.root.ok_or(LayoutError::EmptyTree)?;
        let mut reader = TreeReader {
            tree,
            seen: HashSet::new(),
            areas: HashSet::new(),
            repairs: Vec::new(),
        };
        let mut layout = reader.read(root, 0)?;
        raise_vanishing_shares(&mut layout, &mut reader.repairs);
        Ok((layout, reader.repairs))
    }

    /// The same layout with a split of one child replaced by the child, and a
    /// split inside a split of the same orientation merged into it, each child
    /// keeping its space.
    pub fn flattened(&self) -> Self {
        normalize(self, true).unwrap_or_else(|| self.clone())
    }
}

const SLOT_KEY: &str = "";

struct BevyBuilder {
    tree: BevyDockTree,
    areas: DockAreas,
    /// Tabs of the tree a layout is built from, by panel, to move into the
    /// layout's groups before any new tab is made.
    reusable: HashMap<DockPanelKey, VecDeque<DockTabId>>,
}

impl BevyBuilder {
    /// Puts `layout` in the leaf `slot`, which holds only the tab `placeholder`.
    fn realize(
        &mut self,
        layout: &DockLayout,
        slot: DockNodeId,
        placeholder: DockTabId,
    ) -> Result<(), LayoutError> {
        let split = match layout {
            DockLayout::Group(group) => return self.fill(group, slot, placeholder),
            DockLayout::Split(split) => split,
        };
        let edge = match split.orientation {
            ControlOrientation::Horizontal => DockEdge::Right,
            ControlOrientation::Vertical => DockEdge::Bottom,
        };
        let mut slots = vec![(slot, placeholder)];
        let mut last = slot;
        for _ in 1..split.children.len() {
            let next = self.tree.split(last, edge, SLOT_KEY)?;
            last = next.0;
            slots.push(next);
        }
        let parent = self.tree.parent_of(slot).ok_or(LayoutError::MissingNode)?;
        let sizes: Vec<f32> = split.children.iter().map(|(share, _)| *share).collect();
        self.tree.set_sizes(parent, &sizes)?;
        for ((_, child), (slot, placeholder)) in split.children.iter().zip(slots) {
            self.realize(child, slot, placeholder)?;
        }
        Ok(())
    }

    fn fill(
        &mut self,
        group: &LayoutGroup,
        leaf: DockNodeId,
        placeholder: DockTabId,
    ) -> Result<(), LayoutError> {
        if !group.area.is_empty() && self.areas.0.insert(group.area.clone(), leaf).is_some() {
            return Err(LayoutError::DuplicateArea(group.area.clone()));
        }
        self.tree.set_persistent(leaf, group.persistent)?;
        let mut tabs = Vec::with_capacity(group.tabs.len());
        for tab in &group.tabs {
            let key = tab.panel_key()?;
            let reused = self.reusable.get_mut(&key).and_then(VecDeque::pop_front);
            let id = match reused {
                Some(id) => {
                    self.tree.move_tab(id, leaf, None)?;
                    id
                }
                None => self.tree.add_tab(leaf, key)?,
            };
            tabs.push(id);
        }
        self.tree.remove_tab(placeholder)?;
        if let Some(front) = tabs.get(group.front) {
            self.tree.set_active(leaf, *front)?;
        }
        Ok(())
    }
}

/// `layout` flattened, without its empty groups that are not persistent
/// unless `keep_empty`. `None` when nothing is left.
fn normalize(layout: &DockLayout, keep_empty: bool) -> Option<DockLayout> {
    let split = match layout {
        DockLayout::Group(group) => {
            let kept = keep_empty || group.persistent || !group.tabs.is_empty();
            return kept.then(|| layout.clone());
        }
        DockLayout::Split(split) => split,
    };
    let children: Vec<(f32, DockLayout)> = split
        .children
        .iter()
        .filter_map(|(share, child)| normalize(child, keep_empty).map(|child| (*share, child)))
        .collect();
    if children.len() > 1 {
        return Some(merged_split(split.orientation, children));
    }
    children.into_iter().next().map(|(_, child)| child)
}

/// A split of `children`, with each child split of the same orientation
/// merged into it: each of its children takes the split's size times its own
/// share of the split, worked out in `f64`.
fn merged_split(
    orientation: ControlOrientation,
    children: impl IntoIterator<Item = (f32, DockLayout)>,
) -> DockLayout {
    let mut merged = Vec::new();
    for (share, child) in children {
        match child {
            DockLayout::Split(inner) if inner.orientation == orientation => {
                let total: f64 = (inner.children.iter())
                    .map(|(size, _)| f64::from(*size))
                    .sum();
                merged.extend((inner.children.into_iter()).map(|(size, node)| {
                    let own = f64::from(size) / total;
                    ((f64::from(share) * own) as f32, node)
                }));
            }
            other => merged.push((share, other)),
        }
    }
    DockLayout::Split(LayoutSplit {
        orientation,
        children: merged,
    })
}

/// Marks `id` as read at `depth`, refusing a tree past the size limits or a
/// node read twice.
pub(crate) fn visit<T: Hash + Eq>(
    seen: &mut HashSet<T>,
    id: T,
    depth: usize,
) -> Result<(), LayoutError> {
    if depth > MAX_DEPTH {
        return Err(LayoutError::TooDeep);
    }
    if seen.len() >= MAX_NODES {
        return Err(LayoutError::TooManyNodes);
    }
    if !seen.insert(id) {
        return Err(LayoutError::NodeReachedTwice);
    }
    Ok(())
}

fn check_shares(layout: &DockLayout) -> Result<(), LayoutError> {
    let DockLayout::Split(split) = layout else {
        return Ok(());
    };
    for (share, child) in &split.children {
        if !share.is_finite() || *share <= 0.0 {
            return Err(LayoutError::InvalidShare(*share));
        }
        check_shares(child)?;
    }
    Ok(())
}

/// The smallest share of its split a child keeps when a saved dock is read.
pub(crate) const MIN_SHARE: f32 = 1e-4;

/// `layout` with the sizes of each split repaired, then those of the layout
/// Bevy's dock builds from it, nested splits merged, so every split's sizes
/// have a finite sum and no child's share of it is below [`MIN_SHARE`].
/// The layout as given when it holds nothing to build.
pub(crate) fn repaired_shares(
    mut layout: DockLayout,
    repairs: &mut Vec<LayoutRepair>,
) -> DockLayout {
    repair_split_sizes(&mut layout, repairs);
    let Some(mut built) = normalize(&layout, false) else {
        return layout;
    };
    repair_split_sizes(&mut built, repairs);
    built
}

fn repair_split_sizes(layout: &mut DockLayout, repairs: &mut Vec<LayoutRepair>) {
    let DockLayout::Split(split) = layout else {
        return;
    };
    repair_shares_of(&mut split.children, repairs);
    for (_, child) in &mut split.children {
        repair_split_sizes(child, repairs);
    }
}

/// The smallest sum of a split's sizes kept as it is when a saved dock is
/// read, so a share of it at [`MIN_SHARE`] is a normal `f32`.
const MIN_TOTAL: f32 = f32::MIN_POSITIVE / MIN_SHARE;

/// When one split's sizes do not have a finite sum of at least [`MIN_TOTAL`],
/// or a child's share of the sum is below [`MIN_SHARE`], sets every child's
/// size to its share of the sum, worked out in `f64`, with every share below
/// twice [`MIN_SHARE`] raised to that. No share can then fall below
/// [`MIN_SHARE`] for a split of fewer than `1 / (2 * MIN_SHARE)` children.
fn repair_shares_of(children: &mut [(f32, DockLayout)], repairs: &mut Vec<LayoutRepair>) {
    let total: f32 = children.iter().map(|(size, _)| *size).sum();
    let sound = total.is_finite()
        && total >= MIN_TOTAL
        && (children.iter()).all(|(size, _)| *size / total >= MIN_SHARE);
    if sound {
        return;
    }
    let total: f64 = (children.iter())
        .map(|(size, _)| f64::from(*size))
        .filter(|size| size.is_finite() && *size > 0.0)
        .sum();
    let least = f64::from(2.0 * MIN_SHARE);
    for (size, _) in children.iter_mut() {
        let share = if total <= 0.0 {
            1.0
        } else if size.is_finite() && *size > 0.0 {
            f64::from(*size) / total
        } else {
            0.0
        };
        reset_size(size, share.max(least) as f32, repairs);
    }
}

fn reset_size(size: &mut f32, to: f32, repairs: &mut Vec<LayoutRepair>) {
    if *size != to {
        repairs.push(LayoutRepair::ResetSize { from: *size, to });
        *size = to;
    }
}

pub(crate) fn raise_vanishing_shares(layout: &mut DockLayout, repairs: &mut Vec<LayoutRepair>) {
    let DockLayout::Split(split) = layout else {
        return;
    };
    for (share, child) in &mut split.children {
        if *share < f32::MIN_POSITIVE {
            repairs.push(LayoutRepair::RaisedShare(*share));
            *share = f32::MIN_POSITIVE;
        }
        raise_vanishing_shares(child, repairs);
    }
}

/// The fraction read for a saved split whose fraction is zero or less.
const MIN_FRACTION: f32 = 0.05;
/// The fraction read for a saved split whose fraction is one or more.
const MAX_FRACTION: f32 = 0.95;

struct TreeReader<'a> {
    tree: &'a SavedTree,
    seen: HashSet<NodeId>,
    areas: HashSet<String>,
    repairs: Vec<LayoutRepair>,
}

impl TreeReader<'_> {
    fn read(&mut self, id: NodeId, depth: usize) -> Result<DockLayout, LayoutError> {
        visit(&mut self.seen, id, depth)?;
        match self.tree.nodes.get(&id).ok_or(LayoutError::MissingNode)? {
            SavedNode::Leaf(leaf) => Ok(DockLayout::Group(self.read_group(leaf))),
            SavedNode::Split(split) => {
                let orientation = match split.axis {
                    SplitAxis::Horizontal => ControlOrientation::Horizontal,
                    SplitAxis::Vertical => ControlOrientation::Vertical,
                };
                let fraction = self.repaired_fraction(split.fraction);
                let a = self.read(split.a, depth + 1)?;
                let b = self.read(split.b, depth + 1)?;
                Ok(merged_split(
                    orientation,
                    [(fraction, a), (1.0 - fraction, b)],
                ))
            }
        }
    }

    fn read_group(&mut self, leaf: &SavedLeaf) -> LayoutGroup {
        let mut area = leaf.area_id.clone();
        if !area.is_empty() && !self.areas.insert(area.clone()) {
            self.repairs
                .push(LayoutRepair::UnnamedDuplicateArea(std::mem::take(
                    &mut area,
                )));
        }
        let mut tabs = Vec::with_capacity(leaf.windows.len());
        let mut front = None;
        for entry in &leaf.windows {
            if !is_valid_window_id(&entry.window_id) {
                self.repairs.push(LayoutRepair::DroppedTab {
                    area: leaf.area_id.clone(),
                    window_id: entry.window_id.clone(),
                });
                continue;
            }
            if leaf.active == Some(entry.id) {
                front = Some(tabs.len());
            }
            tabs.push(LayoutTab {
                window_id: entry.window_id.clone(),
                payload: entry.payload.clone(),
            });
        }
        if front.is_none() && !tabs.is_empty() {
            self.repairs.push(LayoutRepair::MissingFrontTab {
                area: leaf.area_id.clone(),
            });
        }
        LayoutGroup {
            area,
            tabs,
            front: front.unwrap_or(0),
            persistent: leaf.persistent,
        }
    }

    fn repaired_fraction(&mut self, fraction: f32) -> f32 {
        if fraction > 0.0 && fraction < 1.0 {
            return fraction;
        }
        let repaired = if fraction.is_nan() {
            0.5
        } else if fraction <= 0.0 {
            MIN_FRACTION
        } else {
            MAX_FRACTION
        };
        self.repairs.push(LayoutRepair::ClampedFraction {
            from: fraction,
            to: repaired,
        });
        repaired
    }
}

fn from_bevy_node(
    tree: &BevyDockTree,
    id: DockNodeId,
    names: &HashMap<DockNodeId, &str>,
    seen: &mut HashSet<DockNodeId>,
    depth: usize,
) -> Result<DockLayout, LayoutError> {
    visit(seen, id, depth)?;
    match tree.node(id).ok_or(LayoutError::MissingNode)? {
        BevyDockNode::Leaf(leaf) => Ok(DockLayout::Group(LayoutGroup {
            area: names.get(&id).copied().unwrap_or_default().to_string(),
            tabs: (leaf.tabs().iter())
                .map(|tab| LayoutTab::from_panel_key(&tab.panel))
                .collect(),
            front: (leaf.active())
                .and_then(|tab| leaf.tab_index(tab))
                .unwrap_or(0),
            persistent: leaf.is_persistent(),
        })),
        BevyDockNode::Split(split) => {
            let mut children = Vec::with_capacity(split.children().len());
            for child in split.children() {
                children.push((
                    child.size,
                    from_bevy_node(tree, child.node, names, seen, depth + 1)?,
                ));
            }
            Ok(DockLayout::Split(LayoutSplit {
                orientation: split.orientation(),
                children,
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::saved_tree::{SavedSplit, SavedTab, TabId};

    /// Writes trees in the form layouts were saved in before they carried a
    /// version.
    #[derive(Default)]
    struct TreeWriter {
        tree: SavedTree,
        tabs: u64,
    }

    impl TreeWriter {
        fn insert(&mut self, node: SavedNode) -> NodeId {
            let id = NodeId(self.tree.nodes.len() as u64);
            self.tree.nodes.insert(id, node);
            id
        }

        fn leaf(&mut self, area: &str, windows: &[&str]) -> SavedLeaf {
            let group = LayoutGroup::new(area, windows.iter().copied());
            self.saved_leaf(&group)
        }

        fn saved_leaf(&mut self, group: &LayoutGroup) -> SavedLeaf {
            let mut windows = Vec::with_capacity(group.tabs.len());
            for tab in &group.tabs {
                self.tabs += 1;
                windows.push(SavedTab {
                    window_id: tab.window_id.clone(),
                    id: TabId(self.tabs),
                    payload: tab.payload.clone(),
                });
            }
            SavedLeaf {
                area_id: group.area.clone(),
                active: windows.get(group.front).map(|tab| tab.id),
                windows,
                persistent: group.persistent,
            }
        }

        fn split(&mut self, axis: SplitAxis, fraction: f32, a: NodeId, b: NodeId) -> NodeId {
            self.insert(SavedNode::Split(SavedSplit {
                axis,
                fraction,
                a,
                b,
            }))
        }

        fn layout(&mut self, layout: &DockLayout) -> Option<NodeId> {
            match layout {
                DockLayout::Group(group) => {
                    let leaf = self.saved_leaf(group);
                    Some(self.insert(SavedNode::Leaf(leaf)))
                }
                DockLayout::Split(split) => self.children(split.orientation, &split.children),
            }
        }

        /// `children` as splits of two, the first child against the rest.
        fn children(
            &mut self,
            orientation: ControlOrientation,
            children: &[(f32, DockLayout)],
        ) -> Option<NodeId> {
            let ((share, first), rest) = children.split_first()?;
            let a = self.layout(first);
            let b = self.children(orientation, rest);
            let Some(a) = a else {
                return b;
            };
            let Some(b) = b else {
                return Some(a);
            };
            let share = f64::from(*share);
            let rest_share: f64 = rest.iter().map(|(size, _)| f64::from(*size)).sum();
            let axis = match orientation {
                ControlOrientation::Horizontal => SplitAxis::Horizontal,
                ControlOrientation::Vertical => SplitAxis::Vertical,
            };
            Some(self.split(axis, (share / (share + rest_share)) as f32, a, b))
        }

        fn finish(mut self, root: Option<NodeId>) -> SavedTree {
            self.tree.root = root;
            self.tree
        }
    }

    fn saved_tree(layout: &DockLayout) -> SavedTree {
        let mut writer = TreeWriter::default();
        let root = writer.layout(layout);
        writer.finish(root)
    }

    fn read_tree(tree: &SavedTree) -> DockLayout {
        let (layout, repairs) = DockLayout::repaired_from_tree(tree).expect("a readable tree");
        assert!(repairs.is_empty(), "{repairs:?}");
        layout
    }

    fn group(area: &str, windows: &[&str]) -> DockLayout {
        LayoutGroup::new(area, windows.iter().copied()).into()
    }

    fn document(area: &str, window_id: &str, payload: &str) -> DockLayout {
        let mut group = LayoutGroup::new(area, [window_id]);
        group.tabs[0].payload = Some(payload.to_string());
        group.into()
    }

    /// Asserts two layouts have the same groups and splits, and the same share
    /// of each split for every child, to within rounding.
    fn assert_same_layout(actual: &DockLayout, expected: &DockLayout, context: &str) {
        match actual {
            DockLayout::Group(actual) => {
                let DockLayout::Group(expected) = expected else {
                    panic!("{context}: {actual:?} is not shaped like {expected:?}");
                };
                assert_eq!(actual, expected, "{context}");
            }
            DockLayout::Split(actual) => {
                let DockLayout::Split(expected) = expected else {
                    panic!("{context}: {actual:?} is not shaped like {expected:?}");
                };
                assert_eq!(actual.orientation, expected.orientation, "{context}");
                assert_eq!(actual.children.len(), expected.children.len(), "{context}");
                let total =
                    |split: &LayoutSplit| -> f32 { split.children.iter().map(|c| c.0).sum() };
                let (actual_total, expected_total) = (total(actual), total(expected));
                for ((share, child), (expected_share, expected_child)) in
                    actual.children.iter().zip(&expected.children)
                {
                    let difference = share / actual_total - expected_share / expected_total;
                    assert!(
                        difference.abs() < 1e-5,
                        "{context}: share {share} against {expected_share}"
                    );
                    assert_same_layout(child, expected_child, context);
                }
            }
        }
    }

    /// Asserts Bevy's dock keeps `tree` as it is: it survives a serde round
    /// trip, is already simplified, and every split takes its own sizes.
    fn assert_sound_bevy_tree(tree: &BevyDockTree) {
        let json = serde_json::to_string(tree).expect("the tree serializes");
        let read: BevyDockTree = serde_json::from_str(&json).expect("the tree deserializes");
        assert_eq!(&read, tree);
        let mut simplified = tree.clone();
        simplified.simplify();
        assert_eq!(&simplified, tree, "the tree is in Bevy's simplified form");
        let mut resized = tree.clone();
        for (id, _) in tree.iter_dfs() {
            if let Some(split) = tree.node(id).and_then(BevyDockNode::as_split) {
                let sizes: Vec<f32> = split.children().iter().map(|c| c.size).collect();
                resized
                    .set_sizes(id, &sizes)
                    .expect("the split takes its sizes");
            }
        }
        for (_, leaf) in tree.leaves() {
            assert_eq!(leaf.active().is_none(), leaf.tabs().is_empty());
        }
    }

    fn edge_cases() -> Vec<(&'static str, DockLayout)> {
        let deep = DockLayout::row([
            (0.3, group("left", &["a"])),
            (
                0.7,
                DockLayout::column([
                    (0.6, group("center", &["b"])),
                    (
                        0.4,
                        DockLayout::row([
                            (0.5, group("c", &["c"])),
                            (
                                0.5,
                                DockLayout::column([
                                    (0.25, group("d", &["d", "e"])),
                                    (0.75, group("f", &["f"])),
                                ]),
                            ),
                        ]),
                    ),
                ]),
            ),
        ]);
        let same_axis = DockLayout::row([
            (0.5, group("left", &["a"])),
            (
                0.5,
                DockLayout::row([
                    (0.5, group("center", &["b"])),
                    (0.5, group("right", &["c"])),
                ]),
            ),
        ]);
        let front = LayoutGroup::new("right", ["a", "b", "c"])
            .fronting("b")
            .expect("the group holds b");
        let bottom_row = DockLayout::column([
            (0.72, group("center", &["viewport"])),
            (
                0.28,
                DockLayout::row([
                    (
                        0.55,
                        LayoutGroup::new("bottom_dock", ["palette"])
                            .persistent()
                            .into(),
                    ),
                    (0.45, group("split.project.two_d", &["project"])),
                ]),
            ),
        ]);
        vec![
            ("single group", group("center", &["a", "b"])),
            ("deep nesting", deep),
            ("same-axis nesting", same_axis),
            ("front tab", front.into()),
            (
                "document tab",
                DockLayout::row([
                    (0.5, group("left", &["a"])),
                    (0.5, document("center", "tileset", "tiles/grass a?b.ron")),
                ]),
            ),
            (
                "empty persistent group",
                DockLayout::row([
                    (
                        0.2,
                        LayoutGroup::new("left", Vec::<String>::new())
                            .persistent()
                            .into(),
                    ),
                    (0.8, group("center", &["a"])),
                ]),
            ),
            ("bottom dock in a row", bottom_row),
        ]
    }

    #[test]
    fn panel_keys_read_back_the_window_and_any_payload() {
        let payloads = [
            "tiles/grass.tileset.ron",
            "a?b??c",
            "with spaces/and\\back slashes",
            "\u{e9}t\u{e9}/\u{65e5}\u{672c}.ron",
            "",
        ];
        for payload in payloads {
            let key = panel_key("jackdaw.tileset", Some(payload)).expect("a valid window id");
            assert_eq!(
                parse_panel_key(key.as_str()),
                ("jackdaw.tileset", Some(payload))
            );
        }
        let key = panel_key("jackdaw.outliner", None).expect("a valid window id");
        assert_eq!(key.as_str(), "jackdaw.outliner");
        assert_eq!(parse_panel_key(key.as_str()), ("jackdaw.outliner", None));
    }

    #[test]
    fn a_window_id_that_is_empty_or_holds_a_question_mark_has_no_panel_key() {
        for window_id in ["", "a?b", "?"] {
            assert_eq!(
                panel_key(window_id, None),
                Err(LayoutError::InvalidWindowId(window_id.to_string()))
            );
        }
    }

    #[test]
    fn a_saved_tree_reads_back_flattened_as_the_layout_it_was_saved_from() {
        for (name, layout) in edge_cases() {
            assert_same_layout(&read_tree(&saved_tree(&layout)), &layout.flattened(), name);
        }
    }

    #[test]
    fn a_row_in_a_row_flattens_keeping_each_groups_share() {
        let layout = DockLayout::row([
            (0.5, group("left", &["a"])),
            (
                0.5,
                DockLayout::row([
                    (1.0, group("center", &["b"])),
                    (3.0, group("right", &["c"])),
                ]),
            ),
        ]);
        let DockLayout::Split(split) = layout.flattened() else {
            panic!("a split");
        };
        let shares: Vec<f32> = split.children.iter().map(|(share, _)| *share).collect();
        assert_eq!(shares, [0.5, 0.125, 0.375]);
    }

    #[test]
    fn thin_groups_of_a_saved_tree_keep_their_sizes_in_a_bevy_dock() {
        let layout = DockLayout::row([
            (0.03, group("left", &["a"])),
            (0.95, group("center", &["b"])),
            (0.02, group("right", &["c"])),
        ]);
        let shares = |layout: &DockLayout| -> Vec<f32> {
            let DockLayout::Split(split) = layout else {
                panic!("a split");
            };
            let total: f32 = split.children.iter().map(|(share, _)| share).sum();
            split
                .children
                .iter()
                .map(|(share, _)| share / total)
                .collect()
        };

        let (loaded, repairs) =
            DockLayout::repaired_from_tree(&saved_tree(&layout)).expect("a readable tree");
        assert!(repairs.is_empty(), "{repairs:?}");
        let (tree, areas) = loaded.build_bevy().expect("a valid layout");
        let shown = DockLayout::from_bevy(&tree, &areas).expect("a readable dock");

        for (before, after) in shares(&layout).into_iter().zip(shares(&shown)) {
            assert!((before - after).abs() < 1e-5, "{before} became {after}");
        }
    }

    #[test]
    fn a_layout_reads_back_flattened_from_the_bevy_dock_it_builds() {
        for (name, layout) in edge_cases() {
            let (tree, areas) = layout.build_bevy().expect("a valid layout");
            assert_sound_bevy_tree(&tree);
            let read = DockLayout::from_bevy(&tree, &areas).expect("a readable tree");
            assert_same_layout(&read, &layout.flattened(), name);
            for group in layout.groups() {
                let leaf = areas.get(&group.area).expect("a named group");
                let leaf = tree.leaf(leaf).expect("a leaf");
                assert_eq!(leaf.is_persistent(), group.persistent);
                let front = leaf
                    .active_tab()
                    .map(|tab| LayoutTab::from_panel_key(&tab.panel));
                assert_eq!(front.as_ref(), group.tabs.get(group.front));
            }
        }
    }

    #[test]
    fn a_document_tab_in_a_bevy_dock_is_keyed_by_window_and_payload() {
        let layout = document("center", "jackdaw.tileset", "tiles/grass.ron");
        let (tree, _) = layout.build_bevy().expect("a valid layout");
        let keys: Vec<&str> = tree.tabs().map(|(_, tab)| tab.panel.as_str()).collect();
        assert_eq!(keys, ["jackdaw.tileset?tiles/grass.ron"]);
    }

    #[test]
    fn an_empty_group_that_is_not_persistent_is_left_out_of_a_bevy_dock() {
        let layout = DockLayout::row([(0.5, group("left", &[])), (0.5, group("center", &["a"]))]);
        let (tree, areas) = layout.build_bevy().expect("a valid layout");
        assert_eq!(tree.leaves().count(), 1);
        assert_eq!(areas.get("left"), None);
        assert_eq!(areas.get("center"), Some(tree.root()));

        let (tree, areas) = group("left", &[]).build_bevy().expect("a valid layout");
        assert_eq!(tree, BevyDockTree::new());
        assert_eq!(areas, DockAreas::default());
    }

    #[test]
    fn layouts_bevy_cannot_hold_are_refused() {
        let duplicate =
            DockLayout::row([(0.5, group("left", &["a"])), (0.5, group("left", &["b"]))]);
        assert_eq!(
            duplicate.build_bevy().err(),
            Some(LayoutError::DuplicateArea("left".to_string()))
        );
        let bad_window = group("left", &["a?b"]);
        assert_eq!(
            bad_window.build_bevy().err(),
            Some(LayoutError::InvalidWindowId("a?b".to_string()))
        );
        let bad_share =
            DockLayout::row([(f32::NAN, group("left", &["a"])), (1.0, group("c", &["b"]))]);
        assert!(matches!(
            bad_share.build_bevy(),
            Err(LayoutError::InvalidShare(_))
        ));
    }

    #[test]
    fn broken_trees_are_refused() {
        let read = |tree: &SavedTree| DockLayout::repaired_from_tree(tree).err();
        assert_eq!(read(&SavedTree::default()), Some(LayoutError::EmptyTree));
        let mut writer = TreeWriter::default();
        let leaf = writer.leaf("left", &[]);
        let leaf = writer.insert(SavedNode::Leaf(leaf));
        let twice = writer.split(SplitAxis::Horizontal, 0.5, leaf, leaf);
        let dangling = writer.split(SplitAxis::Horizontal, 0.5, leaf, NodeId(99));
        let mut tree = writer.finish(Some(twice));
        assert_eq!(read(&tree), Some(LayoutError::NodeReachedTwice));
        tree.root = Some(dangling);
        assert_eq!(read(&tree), Some(LayoutError::MissingNode));

        let (bevy_tree, areas) = group("left", &["a"]).build_bevy().expect("a valid layout");
        let mut json = serde_json::to_value(&bevy_tree).expect("the tree serializes");
        json["root"] = serde_json::json!(99);
        let dangling: BevyDockTree = serde_json::from_value(json).expect("the tree deserializes");
        assert_eq!(
            DockLayout::from_bevy(&dangling, &areas),
            Err(LayoutError::MissingNode)
        );
    }

    #[test]
    fn a_saved_tree_with_bad_entries_is_repaired_into_a_buildable_layout() {
        let mut writer = TreeWriter::default();
        let bad_tabs = writer.leaf("left", &["a?b", "a", "", "b"]);
        let bad_tabs = writer.insert(SavedNode::Leaf(bad_tabs));
        let mut no_front = writer.leaf("left", &["c", "d"]);
        no_front.active = None;
        let no_front = writer.insert(SavedNode::Leaf(no_front));
        let right = writer.leaf("right", &["e"]);
        let right = writer.insert(SavedNode::Leaf(right));
        let inner = writer.split(SplitAxis::Vertical, 0.0, bad_tabs, no_front);
        let root = writer.split(SplitAxis::Horizontal, f32::NAN, inner, right);
        let tree = writer.finish(Some(root));

        let (layout, repairs) = DockLayout::repaired_from_tree(&tree).expect("a readable tree");
        let dropped = |window_id: &str| LayoutRepair::DroppedTab {
            area: "left".to_string(),
            window_id: window_id.to_string(),
        };
        let missing_front = LayoutRepair::MissingFrontTab {
            area: "left".to_string(),
        };
        assert!(matches!(
            repairs.first(),
            Some(LayoutRepair::ClampedFraction { from, to: 0.5 }) if from.is_nan()
        ));
        assert_eq!(
            repairs[1..],
            [
                LayoutRepair::ClampedFraction {
                    from: 0.0,
                    to: 0.05
                },
                dropped("a?b"),
                dropped(""),
                missing_front.clone(),
                LayoutRepair::UnnamedDuplicateArea("left".to_string()),
                missing_front,
            ]
        );
        let groups: Vec<(&str, Vec<&str>, usize)> = (layout.groups().into_iter())
            .map(|group| {
                let windows = group
                    .tabs
                    .iter()
                    .map(|tab| tab.window_id.as_str())
                    .collect();
                (group.area.as_str(), windows, group.front)
            })
            .collect();
        assert_eq!(
            groups,
            [
                ("left", vec!["a", "b"], 0),
                ("", vec!["c", "d"], 0),
                ("right", vec!["e"], 0),
            ]
        );
        let (bevy_tree, _) = layout.build_bevy().expect("a repaired layout builds");
        assert_sound_bevy_tree(&bevy_tree);
    }

    #[test]
    fn a_same_axis_chain_too_thin_for_an_f32_is_repaired_into_a_buildable_layout() {
        let mut writer = TreeWriter::default();
        let first = writer.leaf("", &["a"]);
        let mut node = writer.insert(SavedNode::Leaf(first));
        for index in 0..40 {
            let other = writer.leaf(&index.to_string(), &["b"]);
            let other = writer.insert(SavedNode::Leaf(other));
            node = writer.split(SplitAxis::Horizontal, 0.05, node, other);
        }
        let tree = writer.finish(Some(node));
        let (layout, repairs) = DockLayout::repaired_from_tree(&tree).expect("a readable tree");
        assert!(matches!(
            repairs.first(),
            Some(LayoutRepair::RaisedShare(_))
        ));
        let (bevy_tree, _) = layout.build_bevy().expect("a repaired layout builds");
        assert_sound_bevy_tree(&bevy_tree);
    }

    #[test]
    fn a_tree_past_the_depth_or_node_limit_is_refused_without_overflowing() {
        let mut writer = TreeWriter::default();
        let first = writer.leaf("", &["a"]);
        let mut node = writer.insert(SavedNode::Leaf(first));
        for _ in 0..100_000 {
            let other = writer.leaf("", &["b"]);
            let other = writer.insert(SavedNode::Leaf(other));
            node = writer.split(SplitAxis::Vertical, 0.5, node, other);
        }
        let tree = writer.finish(Some(node));
        assert_eq!(
            DockLayout::repaired_from_tree(&tree).err(),
            Some(LayoutError::TooDeep)
        );

        fn balanced(writer: &mut TreeWriter, depth: usize) -> NodeId {
            if depth == 0 {
                let leaf = writer.leaf("", &["a"]);
                return writer.insert(SavedNode::Leaf(leaf));
            }
            let a = balanced(writer, depth - 1);
            let b = balanced(writer, depth - 1);
            writer.split(SplitAxis::Horizontal, 0.5, a, b)
        }
        let mut writer = TreeWriter::default();
        let root = balanced(&mut writer, 13);
        let wide = writer.finish(Some(root));
        assert_eq!(
            DockLayout::repaired_from_tree(&wide).err(),
            Some(LayoutError::TooManyNodes)
        );

        let mut bevy_tree = BevyDockTree::new();
        let mut last = bevy_tree.root();
        bevy_tree.add_tab(last, "a").expect("a tab");
        for index in 0..=MAX_DEPTH {
            let edge = if index % 2 == 0 {
                DockEdge::Right
            } else {
                DockEdge::Bottom
            };
            last = bevy_tree.split(last, edge, "b").expect("a split").0;
        }
        assert_eq!(
            DockLayout::from_bevy(&bevy_tree, &DockAreas::default()).err(),
            Some(LayoutError::TooDeep)
        );
    }

    #[test]
    fn a_vanishing_merged_share_is_refused_and_a_large_one_stays_finite() {
        let tiny = DockLayout::row([
            (
                1e-30,
                DockLayout::row([(1e-30, group("a", &["a"])), (1.0, group("b", &["b"]))]),
            ),
            (1.0, group("c", &["c"])),
        ]);
        assert_eq!(
            tiny.build_bevy().err(),
            Some(LayoutError::InvalidShare(0.0))
        );
        let huge = DockLayout::row([
            (
                3e38,
                DockLayout::row([(3e38, group("a", &["a"])), (1.0, group("b", &["b"]))]),
            ),
            (1.0, group("c", &["c"])),
        ]);
        let (tree, _) = huge.build_bevy().expect("shares merged in f64 stay finite");
        let root = tree.node(tree.root()).and_then(BevyDockNode::as_split);
        let sizes: Vec<f32> = (root.expect("a split").children().iter())
            .map(|child| child.size)
            .collect();
        assert_eq!(sizes.len(), 3);
        assert!(
            sizes.iter().all(|size| size.is_finite() && *size > 0.0),
            "{sizes:?}"
        );
    }

    #[test]
    fn a_group_named_twice_reads_back_with_the_first_name_and_unknown_names_are_ignored() {
        let (tree, mut areas) = group("center", &["a"])
            .build_bevy()
            .expect("a valid layout");
        areas.0.insert("another".to_string(), tree.root());
        let missing: DockNodeId = serde_json::from_value(serde_json::json!(999)).expect("an id");
        areas.0.insert("gone".to_string(), missing);
        let DockLayout::Group(read) =
            DockLayout::from_bevy(&tree, &areas).expect("a readable tree")
        else {
            panic!("a group");
        };
        assert_eq!(read.area, "another");
        assert_eq!(read.tabs.len(), 1);
    }

    /// Each leaf's area and its left, top, width and height in a 1280 by 720
    /// window, in layout order.
    fn tree_rects(tree: &SavedTree, node: NodeId, rect: Vec4, out: &mut Vec<(String, Vec4)>) {
        match tree.nodes.get(&node) {
            Some(SavedNode::Leaf(leaf)) => out.push((leaf.area_id.clone(), rect)),
            Some(SavedNode::Split(split)) => {
                let horizontal = split.axis == SplitAxis::Horizontal;
                let first = part(rect, horizontal, 0.0, split.fraction);
                tree_rects(tree, split.a, first, out);
                let second = part(rect, horizontal, split.fraction, 1.0 - split.fraction);
                tree_rects(tree, split.b, second, out);
            }
            None => {}
        }
    }

    fn bevy_rects(
        tree: &BevyDockTree,
        node: DockNodeId,
        areas: &DockAreas,
        rect: Vec4,
        out: &mut Vec<(String, Vec4)>,
    ) {
        match tree.node(node) {
            Some(BevyDockNode::Leaf(_)) => {
                let area = areas.0.iter().find(|(_, leaf)| **leaf == node);
                out.push((area.map(|(area, _)| area.clone()).unwrap_or_default(), rect));
            }
            Some(BevyDockNode::Split(split)) => {
                let horizontal = split.orientation() == ControlOrientation::Horizontal;
                let total: f32 = split.children().iter().map(|child| child.size).sum();
                let mut start = 0.0;
                for child in split.children() {
                    let share = child.size / total;
                    bevy_rects(
                        tree,
                        child.node,
                        areas,
                        part(rect, horizontal, start, share),
                        out,
                    );
                    start += share;
                }
            }
            None => {}
        }
    }

    fn part(rect: Vec4, horizontal: bool, start: f32, share: f32) -> Vec4 {
        if horizontal {
            Vec4::new(rect.x + start * rect.z, rect.y, share * rect.z, rect.w)
        } else {
            Vec4::new(rect.x, rect.y + start * rect.w, rect.z, share * rect.w)
        }
    }

    /// A layout saved by the editor, with an icon strip, a group made by
    /// splitting at run time, a document tab and a cleared workspace, opens
    /// in Bevy's dock with every group in its place.
    #[test]
    fn a_saved_layout_opens_in_a_bevy_dock_with_every_pane_in_place() {
        let saved: serde_json::Value =
            serde_json::from_str(include_str!("saved_layout.json")).expect("the saved layout");
        let tree = |index: usize| -> SavedTree {
            serde_json::from_value(saved["workspaces"][index]["tree"].clone()).expect("a tree")
        };
        let (main, blank) = (tree(0), tree(1));

        let (layout, repairs) = DockLayout::repaired_from_tree(&main).expect("a readable tree");
        assert!(repairs.is_empty(), "{repairs:?}");
        let (tree, areas) = layout.build_bevy().expect("a buildable layout");
        assert_sound_bevy_tree(&tree);
        let read = DockLayout::from_bevy(&tree, &areas).expect("a readable tree");
        let groups: Vec<(&str, Vec<LayoutTab>, usize, bool)> = (read.groups().into_iter())
            .map(|group| {
                (
                    group.area.as_str(),
                    group.tabs.clone(),
                    group.front,
                    group.persistent,
                )
            })
            .collect();
        let tabs = |windows: &[&str]| -> Vec<LayoutTab> {
            (windows.iter())
                .map(|window_id| LayoutTab {
                    window_id: window_id.to_string(),
                    payload: None,
                })
                .collect()
        };
        let mut bottom = tabs(&["jackdaw.timeline", "jackdaw.build", "jackdaw.tileset"]);
        bottom[2].payload = Some("tiles/grass.tileset.ron".to_string());
        assert_eq!(
            groups,
            [
                (
                    "left",
                    tabs(&["jackdaw.hierarchy", "jackdaw.project"]),
                    0,
                    true
                ),
                ("center", tabs(&["jackdaw.viewport"]), 0, true),
                (
                    "split.jackdaw.outliner.7",
                    tabs(&["jackdaw.outliner"]),
                    0,
                    false
                ),
                ("bottom_dock", bottom, 1, true),
                (
                    "right_sidebar",
                    tabs(&["jackdaw.inspector.components"]),
                    0,
                    true
                ),
            ]
        );

        let window = Vec4::new(0.0, 0.0, 1280.0, 720.0);
        let (mut saved_rects, mut bevy_rects_out) = (Vec::new(), Vec::new());
        let root = main.root.expect("a root");
        tree_rects(&main, root, window, &mut saved_rects);
        bevy_rects(&tree, tree.root(), &areas, window, &mut bevy_rects_out);
        assert_eq!(saved_rects.len(), bevy_rects_out.len());
        for ((area, rect), (bevy_area, bevy_rect)) in saved_rects.iter().zip(&bevy_rects_out) {
            assert_eq!(area, bevy_area);
            assert!(
                rect.abs_diff_eq(*bevy_rect, 1.0),
                "`{area}` at {bevy_rect}, saved at {rect}"
            );
        }

        let (layout, repairs) = DockLayout::repaired_from_tree(&blank).expect("a readable tree");
        assert!(repairs.is_empty(), "{repairs:?}");
        let (tree, areas) = layout.build_bevy().expect("a buildable layout");
        assert_eq!(tree, BevyDockTree::new());
        assert_eq!(areas, DockAreas::default());
    }
}
