//! Conversions between [`DockLayout`], the dock tree the editor runs on and
//! Bevy's dock tree, and the panel keys Bevy's dock tabs carry.

use std::collections::{BTreeMap, HashMap, HashSet};

use bevy::prelude::*;
use bevy::ui_widgets::{
    ControlOrientation, DockEdge, DockNode as BevyDockNode, DockNodeId, DockPanelKey, DockTabId,
    DockTree as BevyDockTree,
};
use serde::{Deserialize, Serialize};

use crate::dock_layout::{DockLayout, LayoutError, LayoutGroup, LayoutSplit, LayoutTab};
use crate::tree::{DockNode, DockTree, NodeId, SplitAxis};

/// Separates a panel key's window id from its payload.
pub const PAYLOAD_SEPARATOR: char = '?';

/// The panel key of a tab showing `window_id`: the window id alone, or the
/// window id, `?` and the payload as is. Keys split at their first `?`, so a
/// window id may not hold one.
pub fn panel_key(window_id: &str, payload: Option<&str>) -> Result<DockPanelKey, LayoutError> {
    if window_id.is_empty() || window_id.contains(PAYLOAD_SEPARATOR) {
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

/// The groups of a Bevy dock that are areas windows name as their default
/// area, by area name.
#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DockAreas(pub BTreeMap<String, DockNodeId>);

impl DockAreas {
    /// The group that is `area`.
    pub fn get(&self, area: &str) -> Option<DockNodeId> {
        self.0.get(area).copied()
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
        };
        if let Some(layout) = normalize(self, false) {
            let root = builder.tree.root();
            let placeholder = builder.tree.add_tab(root, SLOT_KEY)?;
            builder.realize(&layout, root, placeholder)?;
        }
        Ok((builder.tree, builder.areas))
    }

    /// The layout of a Bevy dock tree, naming the groups `areas` holds. Other
    /// groups get an empty area name.
    pub fn from_bevy(tree: &BevyDockTree, areas: &DockAreas) -> Result<Self, LayoutError> {
        let names: HashMap<DockNodeId, &str> = areas
            .0
            .iter()
            .map(|(area, node)| (*node, area.as_str()))
            .collect();
        from_bevy_node(tree, tree.root(), &names, &mut HashSet::new())
    }

    /// The layout of a dock tree the editor runs on, flattened. Tab titles are
    /// left out: a document tab's title is its payload's file name, and any
    /// other tab's is its window's name.
    pub fn from_tree(tree: &DockTree) -> Result<Self, LayoutError> {
        let root = tree.root.ok_or(LayoutError::EmptyTree)?;
        from_tree_node(tree, root, &mut HashSet::new())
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
            tabs.push(self.tree.add_tab(leaf, tab.panel_key()?)?);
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
/// merged into it.
fn merged_split(
    orientation: ControlOrientation,
    children: impl IntoIterator<Item = (f32, DockLayout)>,
) -> DockLayout {
    let mut merged = Vec::new();
    for (share, child) in children {
        match child {
            DockLayout::Split(inner) if inner.orientation == orientation => {
                let total: f32 = inner.children.iter().map(|(size, _)| size).sum();
                merged.extend(
                    (inner.children.into_iter()).map(|(size, node)| (share * size / total, node)),
                );
            }
            other => merged.push((share, other)),
        }
    }
    DockLayout::Split(LayoutSplit {
        orientation,
        children: merged,
    })
}

fn from_tree_node(
    tree: &DockTree,
    id: NodeId,
    seen: &mut HashSet<NodeId>,
) -> Result<DockLayout, LayoutError> {
    if !seen.insert(id) {
        return Err(LayoutError::NodeReachedTwice);
    }
    match tree.get(id).ok_or(LayoutError::MissingNode)? {
        DockNode::Leaf(leaf) => Ok(DockLayout::Group(LayoutGroup {
            area: leaf.area_id.clone(),
            tabs: (leaf.windows.iter())
                .map(|entry| LayoutTab {
                    window_id: entry.window_id.clone(),
                    payload: entry.payload.clone(),
                })
                .collect(),
            front: (leaf.active)
                .and_then(|tab| leaf.tab_index(tab))
                .unwrap_or(0),
            persistent: leaf.persistent,
        })),
        DockNode::Split(split) => {
            let orientation = match split.axis {
                SplitAxis::Horizontal => ControlOrientation::Horizontal,
                SplitAxis::Vertical => ControlOrientation::Vertical,
            };
            let a = from_tree_node(tree, split.a, seen)?;
            let b = from_tree_node(tree, split.b, seen)?;
            Ok(merged_split(
                orientation,
                [(split.fraction, a), (1.0 - split.fraction, b)],
            ))
        }
    }
}

fn from_bevy_node(
    tree: &BevyDockTree,
    id: DockNodeId,
    names: &HashMap<DockNodeId, &str>,
    seen: &mut HashSet<DockNodeId>,
) -> Result<DockLayout, LayoutError> {
    if !seen.insert(id) {
        return Err(LayoutError::NodeReachedTwice);
    }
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
                children.push((child.size, from_bevy_node(tree, child.node, names, seen)?));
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
    fn a_layout_reads_back_flattened_from_the_tree_it_builds() {
        for (name, layout) in edge_cases() {
            let tree = layout.build().expect("a valid layout");
            let read = DockLayout::from_tree(&tree).expect("a readable tree");
            assert_same_layout(&read, &layout.flattened(), name);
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
    fn a_tree_changed_at_run_time_reads_back_into_a_bevy_dock() {
        let mut tree =
            DockLayout::row([(0.3, group("left", &["a"])), (0.7, group("center", &["b"]))])
                .build()
                .expect("a valid layout");
        let center = tree.find_by_area_id("center").expect("the center group");
        tree.split(center, crate::tree::Edge::Bottom, "c".to_string())
            .expect("a split");
        let layout = DockLayout::from_tree(&tree).expect("a readable tree");
        let (bevy_tree, areas) = layout.build_bevy().expect("a valid layout");
        assert_sound_bevy_tree(&bevy_tree);
        let read = DockLayout::from_bevy(&bevy_tree, &areas).expect("a readable tree");
        assert_same_layout(&read, &layout, "a run-time split");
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
        assert_eq!(
            DockLayout::from_tree(&DockTree::new()),
            Err(LayoutError::EmptyTree)
        );
        let mut tree = DockTree::new();
        let leaf = tree.insert(DockNode::Leaf(crate::tree::DockLeaf::new(
            "left",
            crate::area::DockAreaStyle::TabBar,
        )));
        let split = |a, b| {
            DockNode::Split(crate::tree::DockSplit {
                axis: SplitAxis::Horizontal,
                fraction: 0.5,
                a,
                b,
            })
        };
        tree.root = Some(tree.insert(split(leaf, leaf)));
        assert_eq!(
            DockLayout::from_tree(&tree),
            Err(LayoutError::NodeReachedTwice)
        );
        tree.root = Some(tree.insert(split(leaf, NodeId(99))));
        assert_eq!(DockLayout::from_tree(&tree), Err(LayoutError::MissingNode));

        let (bevy_tree, areas) = group("left", &["a"]).build_bevy().expect("a valid layout");
        let mut json = serde_json::to_value(&bevy_tree).expect("the tree serializes");
        json["root"] = serde_json::json!(99);
        let dangling: BevyDockTree = serde_json::from_value(json).expect("the tree deserializes");
        assert_eq!(
            DockLayout::from_bevy(&dangling, &areas),
            Err(LayoutError::MissingNode)
        );
    }
}
