//! The dock a workspace keeps and a project saves: Bevy's dock tree and the
//! groups named as areas, in a record with a version.

use std::collections::{HashMap, HashSet};

use bevy::ui_widgets::{DockLeaf, DockNode, DockNodeId, DockTabId, DockTree};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dock_convert::{
    DockAreas, LayoutRepair, is_valid_window_id, parse_panel_key, repaired_shares, visit,
};
use crate::dock_layout::{DockLayout, LayoutError, LayoutGroup, LayoutSplit, LayoutTab};
use crate::saved_tree::SavedTree;

/// A dock as a workspace keeps it and a project saves it: Bevy's dock tree,
/// the groups windows name as their default area, and the version of the
/// record.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedDock {
    version: u32,
    tree: DockTree,
    areas: DockAreas,
}

impl Default for SavedDock {
    fn default() -> Self {
        Self::new(DockTree::new(), DockAreas::default())
    }
}

impl SavedDock {
    /// The version of the record this editor writes and reads.
    pub const VERSION: u32 = 1;

    /// A record of `tree` and `areas`. A dock made outside the editor is
    /// checked with [`SavedDock::validated`] before it is shown.
    pub fn new(tree: DockTree, areas: DockAreas) -> Self {
        Self {
            version: Self::VERSION,
            tree,
            areas,
        }
    }

    /// The dock `layout` describes.
    pub fn from_layout(layout: &DockLayout) -> Result<Self, LayoutError> {
        let (tree, areas) = layout.build_bevy()?;
        Ok(Self::new(tree, areas))
    }

    /// The dock's tree.
    pub fn tree(&self) -> &DockTree {
        &self.tree
    }

    /// The groups windows name as their default area.
    pub fn areas(&self) -> &DockAreas {
        &self.areas
    }

    /// The layout this dock shows.
    pub fn layout(&self) -> Result<DockLayout, LayoutError> {
        DockLayout::from_bevy(&self.tree, &self.areas)
    }

    /// Whether a tab of the dock shows `window_id`.
    pub fn names_window(&self, window_id: &str) -> bool {
        (self.tree.tabs()).any(|(_, tab)| parse_panel_key(tab.panel.as_str()).0 == window_id)
    }

    /// Close every tab showing `window_id`.
    pub fn close_window(&mut self, window_id: &str) -> Result<(), LayoutError> {
        let tabs: Vec<DockTabId> = (self.tree.tabs())
            .filter(|(_, tab)| parse_panel_key(tab.panel.as_str()).0 == window_id)
            .map(|(_, tab)| tab.id)
            .collect();
        for tab in tabs {
            self.tree.remove_tab(tab)?;
        }
        self.areas.retain_held(&self.tree);
        Ok(())
    }

    /// Read a saved record and check it as [`SavedDock::validated`] does. A
    /// record without a version, or with a version this editor does not
    /// know, is refused.
    pub fn read(record: &Value) -> Result<(Self, Vec<LayoutRepair>), LayoutError> {
        let version = (record.get("version"))
            .and_then(Value::as_u64)
            .ok_or_else(|| LayoutError::Unreadable("the record has no version".to_string()))?;
        if version > u64::from(Self::VERSION) {
            return Err(LayoutError::NewerVersion(version));
        }
        if version < u64::from(Self::VERSION) {
            return Err(LayoutError::Unreadable(format!(
                "version {version} is unknown"
            )));
        }
        let tree = (record.get("tree"))
            .ok_or_else(|| LayoutError::Unreadable("the record has no tree".to_string()))?;
        let dock: Self = serde_json::from_value(record.clone()).map_err(unreadable)?;
        dock.checked(tree)
    }

    /// Read a dock saved without a version, as a binary tree of splits, and
    /// what was repaired to read it. `None` when it holds no layout.
    pub fn read_without_version(
        tree: &Value,
    ) -> Result<Option<(Self, Vec<LayoutRepair>)>, LayoutError> {
        let tree: SavedTree = serde_json::from_value(tree.clone()).map_err(unreadable)?;
        if tree.root.is_none() {
            return Ok(None);
        }
        let (layout, repairs) = DockLayout::repaired_from_tree(&tree)?;
        Ok(Some((Self::from_layout(&layout)?, repairs)))
    }

    /// The dock checked before it is shown, and what was repaired. The root,
    /// every node reached once, the size limits and splits with children are
    /// required. Sizes that are not finite and positive, splits whose sizes
    /// sum past `f32` or leave a child a vanishing share, also once nested
    /// splits merge, front tabs missing from their group, tabs whose window
    /// id is not valid, repeated or past ids, id counters past `u32::MAX`,
    /// unreachable nodes and area names that name no group are repaired. A
    /// repaired dock, or one with a split inside a split of the same
    /// orientation, is built again from its merged layout with new ids.
    pub fn validated(self) -> Result<(Self, Vec<LayoutRepair>), LayoutError> {
        let tree = serde_json::to_value(&self.tree).map_err(unreadable)?;
        self.checked(&tree)
    }

    fn checked(self, raw_tree: &Value) -> Result<(Self, Vec<LayoutRepair>), LayoutError> {
        let root = self.tree.root();
        if self.tree.node(root).is_none() {
            return Err(LayoutError::EmptyTree);
        }
        let counter = |name: &str| raw_tree.get(name).and_then(Value::as_u64);
        let mut reader = Reader {
            tree: &self.tree,
            names: HashMap::new(),
            seen: HashSet::new(),
            tabs: HashSet::new(),
            next_node: counter("next_node"),
            next_tab: counter("next_tab"),
            renumbered: false,
            nested: false,
            repairs: Vec::new(),
        };
        let counters = [reader.next_node, reader.next_tab];
        if counters
            .into_iter()
            .any(|next| next.is_none_or(|next| next > MAX_ID))
        {
            reader.renumber();
        }
        reader.name_groups(&self.areas);
        let layout = reader.read(root, 0)?;
        let nodes = (raw_tree.get("nodes"))
            .and_then(Value::as_object)
            .map_or(0, serde_json::Map::len);
        if nodes > reader.seen.len() {
            (reader.repairs).push(LayoutRepair::DroppedUnreachableNodes(
                nodes - reader.seen.len(),
            ));
        }
        for (area, node) in &self.areas.0 {
            if !reader.seen.contains(node) || self.tree.leaf(*node).is_none() {
                (reader.repairs).push(LayoutRepair::DroppedArea(area.clone()));
            }
        }
        let layout = repaired_shares(layout, &mut reader.repairs);
        if reader.repairs.is_empty() && !reader.nested {
            return Ok((self, Vec::new()));
        }
        Ok((Self::from_layout(&layout)?, reader.repairs))
    }
}

/// The largest id counter a saved dock keeps. A dock with a counter past it
/// is built again with new ids, so its ids never near the end of their range.
const MAX_ID: u64 = u32::MAX as u64;

fn unreadable(error: serde_json::Error) -> LayoutError {
    LayoutError::Unreadable(error.to_string())
}

/// The number Bevy saves for a dock id.
fn id_number<T: Serialize>(id: T) -> Option<u64> {
    serde_json::to_value(id).ok()?.as_u64()
}

struct Reader<'a> {
    tree: &'a DockTree,
    names: HashMap<DockNodeId, &'a str>,
    seen: HashSet<DockNodeId>,
    tabs: HashSet<DockTabId>,
    next_node: Option<u64>,
    next_tab: Option<u64>,
    renumbered: bool,
    /// A split holds a split of its own orientation, which Bevy's dock
    /// merges in `f32`, so the dock is built again from its merged layout.
    nested: bool,
    repairs: Vec<LayoutRepair>,
}

impl<'a> Reader<'a> {
    /// Gives each group the first of its area names in sorted order.
    fn name_groups(&mut self, areas: &'a DockAreas) {
        for (area, node) in &areas.0 {
            if self.names.contains_key(node) {
                self.repairs
                    .push(LayoutRepair::UnnamedDuplicateArea(area.clone()));
            } else {
                self.names.insert(*node, area.as_str());
            }
        }
    }

    fn read(&mut self, id: DockNodeId, depth: usize) -> Result<DockLayout, LayoutError> {
        visit(&mut self.seen, id, depth)?;
        self.check_id(id_number(id), self.next_node);
        match self.tree.node(id).ok_or(LayoutError::MissingNode)? {
            DockNode::Leaf(leaf) => Ok(DockLayout::Group(self.read_group(id, leaf))),
            DockNode::Split(split) => {
                if split.children().is_empty() {
                    return Err(LayoutError::EmptySplit);
                }
                let usable: Vec<f32> = (split.children().iter())
                    .map(|child| child.size)
                    .filter(|size| size.is_finite() && *size > 0.0)
                    .collect();
                let fallback = if usable.is_empty() {
                    1.0
                } else {
                    let sum: f64 = usable.iter().map(|size| f64::from(*size)).sum();
                    (sum / usable.len() as f64) as f32
                };
                let mut children = Vec::with_capacity(split.children().len());
                for child in split.children() {
                    let mut size = child.size;
                    if !size.is_finite() || size <= 0.0 {
                        self.repairs.push(LayoutRepair::ResetSize {
                            from: size,
                            to: fallback,
                        });
                        size = fallback;
                    }
                    let inner = self.tree.node(child.node).and_then(DockNode::as_split);
                    if inner.is_some_and(|inner| inner.orientation() == split.orientation()) {
                        self.nested = true;
                    }
                    children.push((size, self.read(child.node, depth + 1)?));
                }
                Ok(DockLayout::Split(LayoutSplit {
                    orientation: split.orientation(),
                    children,
                }))
            }
        }
    }

    fn read_group(&mut self, id: DockNodeId, leaf: &DockLeaf) -> LayoutGroup {
        let area = self.names.get(&id).copied().unwrap_or_default().to_string();
        let mut tabs = Vec::with_capacity(leaf.tabs().len());
        let mut front = None;
        for tab in leaf.tabs() {
            let repeated = !self.tabs.insert(tab.id);
            if repeated {
                self.renumber();
            }
            self.check_id(id_number(tab.id), self.next_tab);
            let (window_id, payload) = parse_panel_key(tab.panel.as_str());
            if !is_valid_window_id(window_id) {
                self.repairs.push(LayoutRepair::DroppedTab {
                    area: area.clone(),
                    window_id: tab.panel.0.clone(),
                });
                continue;
            }
            if leaf.active() == Some(tab.id) {
                front = Some(tabs.len());
            }
            tabs.push(LayoutTab {
                window_id: window_id.to_string(),
                payload: payload.map(str::to_string),
            });
        }
        if front.is_none() && (leaf.active().is_some() || !tabs.is_empty()) {
            self.repairs
                .push(LayoutRepair::MissingFrontTab { area: area.clone() });
        }
        LayoutGroup {
            area,
            tabs,
            front: front.unwrap_or(0),
            persistent: leaf.is_persistent(),
        }
    }

    /// Notes an id at or past the counter that hands out the next one, which
    /// would let the dock give it out again. A counter past [`MAX_ID`] is
    /// noted when the tree is checked.
    fn check_id(&mut self, id: Option<u64>, next: Option<u64>) {
        if id.zip(next).is_none_or(|(id, next)| id >= next) {
            self.renumber();
        }
    }

    fn renumber(&mut self) {
        if !self.renumbered {
            self.renumbered = true;
            self.repairs.push(LayoutRepair::Renumbered);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ui_widgets::{DockEdge, DockEdit};
    use serde_json::json;

    use crate::workspace::{WorkspaceRegistry, WorkspacesPersist};

    fn group(area: &str, windows: &[&str]) -> DockLayout {
        LayoutGroup::new(area, windows.iter().copied()).into()
    }

    fn layout() -> DockLayout {
        DockLayout::row([
            (0.3, group("left", &["a", "b"])),
            (
                0.7,
                DockLayout::column([
                    (0.6, group("center", &["c"])),
                    (
                        0.4,
                        LayoutGroup::new("bottom_dock", ["d", "e"])
                            .fronting("e")
                            .expect("the group holds e")
                            .persistent()
                            .into(),
                    ),
                ]),
            ),
        ])
    }

    fn record() -> Value {
        let dock = SavedDock::from_layout(&layout()).expect("a valid layout");
        serde_json::to_value(&dock).expect("the dock serializes")
    }

    fn root_split(record: &mut Value) -> &mut Value {
        let root = record["tree"]["root"].to_string();
        &mut record["tree"]["nodes"][&root]["Split"]["children"]
    }

    /// The node id of the leaf holding `window`, as saved.
    fn leaf_of(record: &Value, window: &str) -> String {
        let nodes = record["tree"]["nodes"].as_object().expect("nodes");
        let (id, _) = (nodes.iter())
            .find(|(_, node)| {
                node["Leaf"]["tabs"]
                    .as_array()
                    .is_some_and(|tabs| tabs.iter().any(|tab| tab["panel"] == json!(window)))
            })
            .expect("a leaf");
        id.clone()
    }

    fn read(record: &Value) -> Result<(SavedDock, Vec<LayoutRepair>), LayoutError> {
        SavedDock::read(record)
    }

    fn windows(dock: &SavedDock) -> Vec<(String, Vec<String>, usize)> {
        let layout = dock.layout().expect("a readable dock");
        (layout.groups().into_iter())
            .map(|group| {
                let windows = group.tabs.iter().map(|tab| tab.window_id.clone()).collect();
                (group.area.clone(), windows, group.front)
            })
            .collect()
    }

    #[test]
    fn a_saved_dock_reads_back_as_it_was_with_no_repairs() {
        let saved = SavedDock::from_layout(&layout()).expect("a valid layout");
        let text = serde_json::to_string(&saved).expect("the dock serializes");
        assert!(text.starts_with(r#"{"version":1,"tree":"#), "{text}");
        let (read, repairs) = SavedDock::read(&serde_json::from_str(&text).expect("json"))
            .expect("a readable record");
        assert!(repairs.is_empty(), "{repairs:?}");
        assert_eq!(read, saved);
        assert_eq!(serde_json::to_string(&read).expect("serializes"), text);
    }

    /// Tabs dragged within and between groups and to an edge, and a split
    /// resized, as the dock reports them, save and load to the same bytes.
    #[test]
    fn a_dock_changed_by_drags_and_resizes_saves_and_loads_to_the_same_bytes() {
        let mut world = bevy::prelude::World::new();
        crate::dock::set_layout(&mut world, &layout()).expect("a valid layout");
        let (tab, other_leaf, split) = {
            let live = world.resource::<crate::dock::LiveDock>();
            let view = crate::dock::DockView::of(&world).expect("a dock");
            let tab = view.window_tab("a").expect("a tab");
            let other = view.find_group("center").expect("a group");
            (tab.into(), other, live.tree().root())
        };
        let edits = [
            DockEdit::MoveTab {
                tab,
                to_leaf: other_leaf,
                index: Some(0),
            },
            DockEdit::Resize {
                split,
                sizes: vec![0.25, 0.75],
            },
            DockEdit::MoveToEdge {
                tab,
                to_node: other_leaf,
                edge: DockEdge::Bottom,
            },
        ];
        for edit in edits {
            let mut live = world.resource_mut::<crate::dock::LiveDock>();
            edit.apply(&mut live.tree).expect("the edit applies");
        }

        let text = serde_json::to_string(&crate::dock::saved_dock(&world)).expect("serializes");
        let (read, repairs) = read(&serde_json::from_str(&text).expect("json")).expect("readable");
        assert!(repairs.is_empty(), "{repairs:?}");
        let mut loaded = bevy::prelude::World::new();
        crate::dock::show_saved_dock(&mut loaded, &read).expect("the dock shows");
        let again = serde_json::to_string(&crate::dock::saved_dock(&loaded)).expect("serializes");
        assert_eq!(again, text);
    }

    #[test]
    fn a_broken_structure_is_refused() {
        let mut missing_root = record();
        missing_root["tree"]["root"] = json!(999);
        assert_eq!(read(&missing_root).err(), Some(LayoutError::EmptyTree));

        let mut dangling = record();
        root_split(&mut dangling)[0]["node"] = json!(999);
        assert_eq!(read(&dangling).err(), Some(LayoutError::MissingNode));

        let mut twice = record();
        let first = root_split(&mut twice)[0]["node"].clone();
        root_split(&mut twice)[1]["node"] = first;
        assert_eq!(read(&twice).err(), Some(LayoutError::NodeReachedTwice));

        let mut cycle = record();
        let root = cycle["tree"]["root"].clone();
        root_split(&mut cycle)[1]["node"] = root;
        assert_eq!(read(&cycle).err(), Some(LayoutError::NodeReachedTwice));

        let mut empty_split = record();
        *root_split(&mut empty_split) = json!([]);
        assert_eq!(read(&empty_split).err(), Some(LayoutError::EmptySplit));

        let mut nan = record();
        root_split(&mut nan)[0]["size"] = json!(null);
        assert!(matches!(read(&nan), Err(LayoutError::Unreadable(_))));

        let mut tree = DockTree::new();
        let mut last = tree.root();
        tree.add_tab(last, "a").expect("a tab");
        for index in 0..=crate::dock_convert::MAX_DEPTH {
            let edge = if index % 2 == 0 {
                DockEdge::Right
            } else {
                DockEdge::Bottom
            };
            last = tree.split(last, edge, "b").expect("a split").0;
        }
        let deep = SavedDock::new(tree, DockAreas::default());
        assert_eq!(deep.validated().err(), Some(LayoutError::TooDeep));
    }

    #[test]
    fn a_record_with_an_unknown_or_no_version_is_refused() {
        let mut newer = record();
        newer["version"] = json!(2);
        assert_eq!(read(&newer).err(), Some(LayoutError::NewerVersion(2)));
        for version in [json!(0), json!(null), json!("1")] {
            let mut unknown = record();
            unknown["version"] = version;
            assert!(matches!(read(&unknown), Err(LayoutError::Unreadable(_))));
        }
        let mut no_areas = record();
        no_areas["areas"] = json!([1, 2]);
        assert!(matches!(read(&no_areas), Err(LayoutError::Unreadable(_))));
    }

    #[test]
    fn bad_sizes_fronts_keys_and_areas_are_repaired() {
        let mut damaged = record();
        root_split(&mut damaged)[0]["size"] = json!(0.0);
        root_split(&mut damaged)[1]["size"] = json!(-2.0);
        let left = leaf_of(&damaged, "a");
        let leaf = &mut damaged["tree"]["nodes"][&left]["Leaf"];
        leaf["tabs"][0]["panel"] = json!("");
        leaf["tabs"][1]["panel"] = json!("?payload");
        let center = leaf_of(&damaged, "c");
        let leaf = &mut damaged["tree"]["nodes"][&center]["Leaf"];
        leaf["active"] = json!(4000);
        let root = damaged["tree"]["root"].clone();
        damaged["areas"]["gone"] = json!(999);
        damaged["areas"]["a split"] = root;

        let (dock, repairs) = read(&damaged).expect("a repairable record");
        assert_eq!(
            repairs,
            [
                LayoutRepair::ResetSize { from: 0.0, to: 1.0 },
                LayoutRepair::DroppedTab {
                    area: "left".to_string(),
                    window_id: String::new(),
                },
                LayoutRepair::DroppedTab {
                    area: "left".to_string(),
                    window_id: "?payload".to_string(),
                },
                LayoutRepair::MissingFrontTab {
                    area: "left".to_string(),
                },
                LayoutRepair::ResetSize {
                    from: -2.0,
                    to: 1.0
                },
                LayoutRepair::MissingFrontTab {
                    area: "center".to_string(),
                },
                LayoutRepair::DroppedArea("a split".to_string()),
                LayoutRepair::DroppedArea("gone".to_string()),
            ]
        );
        assert_eq!(
            windows(&dock),
            [
                ("center".to_string(), vec!["c".to_string()], 0),
                (
                    "bottom_dock".to_string(),
                    vec!["d".to_string(), "e".to_string()],
                    1
                ),
            ]
        );
        let (_, again) = dock.validated().expect("a sound dock");
        assert!(again.is_empty(), "{again:?}");
    }

    #[test]
    fn repeated_or_past_ids_and_unreachable_nodes_are_built_again() {
        let mut stale = record();
        stale["tree"]["next_tab"] = json!(0);
        stale["tree"]["next_node"] = json!(0);
        let (dock, repairs) = read(&stale).expect("a repairable record");
        assert_eq!(repairs, [LayoutRepair::Renumbered]);
        assert_eq!(
            windows(&dock),
            windows(&read(&record()).expect("readable").0)
        );
        assert!(dock.validated().expect("sound").1.is_empty());

        let mut repeated = record();
        let left = leaf_of(&repeated, "a");
        let first = repeated["tree"]["nodes"][&left]["Leaf"]["tabs"][0]["id"].clone();
        repeated["tree"]["nodes"][&left]["Leaf"]["tabs"][1]["id"] = first;
        let (_, repairs) = read(&repeated).expect("a repairable record");
        assert!(repairs.contains(&LayoutRepair::Renumbered), "{repairs:?}");

        let mut unreachable = record();
        unreachable["tree"]["nodes"]["5000"] = json!({ "Leaf": {
            "tabs": [{ "id": 0, "panel": "z" }], "active": 0, "persistent": false
        }});
        let (dock, repairs) = read(&unreachable).expect("a repairable record");
        assert_eq!(repairs, [LayoutRepair::DroppedUnreachableNodes(1)]);
        assert!(!dock.names_window("z"));
    }

    /// Adds a tab and splits it off, as docking a window does, which needs
    /// fresh tab and node ids.
    fn dock_a_window(dock: &SavedDock) {
        let mut tree = dock.tree().clone();
        let (leaf, _) = tree.leaves().next().expect("a group");
        let tab = tree.add_tab(leaf, "z").expect("a tab");
        tree.split(leaf, DockEdge::Right, "y").expect("a split");
        assert!(crate::dock::PanelTab::from(tab).to_int().is_some());
        for (_, tab) in tree.tabs() {
            assert!(crate::dock::PanelTab::from(tab.id).to_int().is_some());
        }
    }

    #[test]
    fn id_counters_near_the_end_of_their_range_are_built_again() {
        for counter in ["next_tab", "next_node"] {
            let mut late = record();
            late["tree"][counter] = json!(u64::MAX);
            let (dock, repairs) = read(&late).expect("a repairable record");
            assert_eq!(repairs, [LayoutRepair::Renumbered], "{counter}");
            assert_eq!(
                windows(&dock),
                windows(&read(&record()).expect("readable").0)
            );
            dock_a_window(&dock);
            assert!(dock.validated().expect("sound").1.is_empty());
        }
    }

    #[test]
    fn a_tab_id_past_the_integer_range_is_built_again() {
        let mut large = record();
        let left = leaf_of(&large, "a");
        let past = 1_u64 << 63;
        let leaf = &mut large["tree"]["nodes"][&left]["Leaf"];
        leaf["tabs"][0]["id"] = json!(past);
        leaf["active"] = json!(past);
        large["tree"]["next_tab"] = json!(past + 1);
        let (dock, repairs) = read(&large).expect("a repairable record");
        assert_eq!(repairs, [LayoutRepair::Renumbered]);
        dock_a_window(&dock);
    }

    #[test]
    fn id_counters_at_the_largest_kept_value_read_with_no_repairs() {
        let mut at_bound = record();
        at_bound["tree"]["next_tab"] = json!(MAX_ID);
        at_bound["tree"]["next_node"] = json!(MAX_ID);
        let (dock, repairs) = read(&at_bound).expect("a readable record");
        assert!(repairs.is_empty(), "{repairs:?}");
        dock_a_window(&dock);
    }

    /// The sizes of the dock's root split.
    fn root_sizes(dock: &SavedDock) -> Vec<f32> {
        let tree = dock.tree();
        let split = tree.node(tree.root()).and_then(DockNode::as_split);
        let children = split.expect("a split").children();
        children.iter().map(|child| child.size).collect()
    }

    /// Whether every split of `dock` has sizes with a finite sum and no
    /// child below the smallest share.
    fn shares_are_sound(dock: &SavedDock) -> bool {
        (dock.tree().iter_dfs().into_iter()).all(|(id, _)| {
            let Some(split) = dock.tree().node(id).and_then(DockNode::as_split) else {
                return true;
            };
            let total: f32 = split.children().iter().map(|child| child.size).sum();
            total.is_finite()
                && (split.children().iter())
                    .all(|child| child.size / total >= crate::dock_convert::MIN_SHARE)
        })
    }

    #[test]
    fn sizes_that_sum_past_the_float_range_are_set_to_their_shares() {
        let mut huge = record();
        root_split(&mut huge)[0]["size"] = json!(3e38);
        root_split(&mut huge)[1]["size"] = json!(3e38);
        let (dock, repairs) = read(&huge).expect("a repairable record");
        let reset = LayoutRepair::ResetSize {
            from: 3e38_f64 as f32,
            to: 0.5,
        };
        assert_eq!(repairs, [reset.clone(), reset]);
        assert_eq!(root_sizes(&dock), [0.5, 0.5]);
        assert!(shares_are_sound(&dock));
        assert!(dock.validated().expect("sound").1.is_empty());
    }

    #[test]
    fn a_vanishing_share_is_raised() {
        let mut tiny = record();
        root_split(&mut tiny)[0]["size"] = json!(1e-30);
        let (dock, repairs) = read(&tiny).expect("a repairable record");
        let raised = LayoutRepair::ResetSize {
            from: 1e-30_f64 as f32,
            to: 2.0 * crate::dock_convert::MIN_SHARE,
        };
        assert!(repairs.contains(&raised), "{repairs:?}");
        assert!(shares_are_sound(&dock));
        assert!(dock.validated().expect("sound").1.is_empty());

        let mut all_tiny = record();
        root_split(&mut all_tiny)[0]["size"] = json!(1e-40);
        root_split(&mut all_tiny)[1]["size"] = json!(1e-40);
        let (dock, _) = read(&all_tiny).expect("a repairable record");
        assert!(shares_are_sound(&dock));
    }

    /// A dock of one row of groups sized `sizes`.
    fn row_of(sizes: &[f32]) -> SavedDock {
        let groups = (sizes.iter().enumerate()).map(|(index, size)| {
            let group = LayoutGroup::new(format!("g{index}"), [format!("w{index}")]);
            (*size, group.into())
        });
        SavedDock::from_layout(&DockLayout::row(groups)).expect("a valid layout")
    }

    /// Raising one share leaves no sibling just above the smallest share to
    /// fall under it, so a repaired dock needs no repair when read again.
    #[test]
    fn a_repaired_split_reads_again_with_no_repairs() {
        let (dock, repairs) = row_of(&[1.0, 1.0002e-4, 1e-6])
            .validated()
            .expect("a repairable dock");
        assert!(!repairs.is_empty());
        assert!(shares_are_sound(&dock));
        assert!(dock.validated().expect("sound").1.is_empty());
    }

    #[test]
    fn generated_sizes_repair_to_a_dock_that_reads_again_with_no_repairs() {
        let mut state: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for case in 0..400 {
            let count = if case % 50 == 0 {
                400
            } else {
                2 + (next() % 11) as usize
            };
            let sizes: Vec<f32> = (0..count)
                .map(|_| {
                    let exponent = (next() % 77) as i32 - 38;
                    let mantissa = 1.0 + (next() % 1000) as f32 / 1000.0;
                    mantissa * 10f32.powi(exponent)
                })
                .filter(|size| size.is_finite() && *size > 0.0)
                .collect();
            if sizes.len() < 2 {
                continue;
            }
            let (dock, _) = row_of(&sizes).validated().expect("a repairable dock");
            assert!(shares_are_sound(&dock), "{sizes:?}");
            let again = dock.validated().expect("sound").1;
            assert!(again.is_empty(), "{sizes:?} gave {again:?}");
        }
    }

    /// The shares of the children of the dock's root split.
    fn root_shares(dock: &SavedDock) -> Vec<f64> {
        let sizes = root_sizes(dock);
        let total: f64 = sizes.iter().map(|size| f64::from(*size)).sum();
        sizes.iter().map(|size| f64::from(*size) / total).collect()
    }

    /// Nested splits of one orientation with sizes whose products leave the
    /// `f32` range merge to the shares they describe.
    #[test]
    fn nested_splits_with_extreme_sizes_merge_to_their_shares() {
        for size in [1e30, 1e-25] {
            let mut nested = record();
            let root = nested["tree"]["root"].to_string();
            let inner = root_split(&mut nested)[1]["node"].to_string();
            let orientation = nested["tree"]["nodes"][&root]["Split"]["orientation"].clone();
            nested["tree"]["nodes"][&inner]["Split"]["orientation"] = orientation;
            root_split(&mut nested)[0]["size"] = json!(size);
            root_split(&mut nested)[1]["size"] = json!(size);
            let children = &mut nested["tree"]["nodes"][&inner]["Split"]["children"];
            children[0]["size"] = json!(size);
            children[1]["size"] = json!(size);

            let (dock, repairs) = read(&nested).expect("a readable record");
            assert!(repairs.is_empty(), "{size}: {repairs:?}");
            let shares = root_shares(&dock);
            assert_eq!(shares.len(), 3, "{size}: {shares:?}");
            for (share, expected) in shares.iter().zip([0.5, 0.25, 0.25]) {
                assert!((share - expected).abs() < 1e-4, "{size}: {shares:?}");
            }
            assert!(dock.validated().expect("sound").1.is_empty());
        }
    }

    /// Shares that are each sound within their own split, but vanish once a
    /// split nested in one of the same orientation merges into it.
    #[test]
    fn a_share_that_vanishes_when_nested_splits_merge_is_raised() {
        let mut nested = record();
        let root = nested["tree"]["root"].to_string();
        let inner = root_split(&mut nested)[1]["node"].to_string();
        let orientation = nested["tree"]["nodes"][&root]["Split"]["orientation"].clone();
        nested["tree"]["nodes"][&inner]["Split"]["orientation"] = orientation;
        root_split(&mut nested)[0]["size"] = json!(1.0);
        root_split(&mut nested)[1]["size"] = json!(2e-4);
        let (dock, repairs) = read(&nested).expect("a repairable record");
        assert!(
            (repairs.iter()).all(|repair| matches!(repair, LayoutRepair::ResetSize { .. })),
            "{repairs:?}"
        );
        assert!(!repairs.is_empty());
        assert!(shares_are_sound(&dock));
        assert_eq!(root_sizes(&dock).len(), 3);
        assert!(dock.validated().expect("sound").1.is_empty());
    }

    /// A layout saved without a version opens as the dock it described, and
    /// is written back as a record with a version, which reads back the same.
    #[test]
    fn a_layout_saved_without_a_version_is_written_back_with_one() {
        let saved: Value =
            serde_json::from_str(include_str!("saved_layout.json")).expect("the saved layout");
        let persist: WorkspacesPersist =
            serde_json::from_value(saved.clone()).expect("the saved workspaces");
        let mut registry = WorkspaceRegistry::default();
        persist.apply_to_registry(&mut registry);

        let tree: SavedTree =
            serde_json::from_value(saved["workspaces"][0]["tree"].clone()).expect("a tree");
        let (layout, _) = DockLayout::repaired_from_tree(&tree).expect("a readable tree");
        let converted = SavedDock::from_layout(&layout).expect("a buildable layout");
        let main = registry.get("layout").and_then(|ws| ws.dock.clone());
        assert_eq!(main.as_ref(), Some(&converted));
        let blank = registry.get("blank").and_then(|ws| ws.dock.clone());
        assert_eq!(blank, Some(SavedDock::default()));

        let written = WorkspacesPersist::from_registry(&registry).expect("serializes");
        let written = serde_json::to_value(&written).expect("serializes");
        for workspace in written["workspaces"].as_array().expect("workspaces") {
            assert_eq!(workspace["dock"]["version"], json!(SavedDock::VERSION));
            assert!(workspace.get("tree").is_none(), "{workspace}");
            let (read, repairs) = SavedDock::read(&workspace["dock"]).expect("readable");
            assert!(repairs.is_empty(), "{repairs:?}");
            let id = workspace["id"].as_str().expect("an id");
            assert_eq!(
                Some(&read),
                registry.get(id).and_then(|ws| ws.dock.as_ref())
            );
        }
    }

    #[test]
    fn a_tree_saved_without_a_version_that_holds_no_layout_reads_as_none() {
        let tree = json!({ "nodes": {}, "root": null });
        assert_eq!(SavedDock::read_without_version(&tree), Ok(None));
        let dangling = json!({ "nodes": {}, "root": 4242 });
        assert_eq!(
            SavedDock::read_without_version(&dangling),
            Err(LayoutError::MissingNode)
        );
    }
}
