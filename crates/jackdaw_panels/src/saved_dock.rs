//! The dock a workspace keeps and a project saves: Bevy's dock tree and the
//! groups named as areas, in a record with a version.

use std::collections::{HashMap, HashSet};

use bevy::ui_widgets::{DockLeaf, DockNode, DockNodeId, DockTabId, DockTree};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dock_convert::{
    DockAreas, LayoutRepair, is_valid_window_id, parse_panel_key, raise_vanishing_shares, visit,
};
use crate::dock_layout::{DockLayout, LayoutError, LayoutGroup, LayoutSplit, LayoutTab};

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

    /// Read a dock saved without a version, as the editor's own tree, and
    /// what was repaired to read it. `None` when it holds no layout.
    pub fn read_without_version(
        tree: &Value,
    ) -> Result<Option<(Self, Vec<LayoutRepair>)>, LayoutError> {
        let tree: crate::tree::DockTree =
            serde_json::from_value(tree.clone()).map_err(unreadable)?;
        if tree.root.is_none() {
            return Ok(None);
        }
        let (layout, repairs) = DockLayout::repaired_from_tree(&tree)?;
        Ok(Some((Self::from_layout(&layout)?, repairs)))
    }

    /// The dock checked before it is shown, and what was repaired. The root,
    /// every node reached once, the size limits and splits with children are
    /// required. Sizes that are not finite and positive, front tabs missing
    /// from their group, tabs whose window id is not valid, repeated or past
    /// ids, unreachable nodes and area names that name no group are repaired,
    /// and a repaired dock is built again from its layout with new ids.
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
            repairs: Vec::new(),
        };
        reader.name_groups(&self.areas);
        let mut layout = reader.read(root, 0)?;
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
        if reader.repairs.is_empty() {
            return Ok((self, Vec::new()));
        }
        let mut repairs = reader.repairs;
        raise_vanishing_shares(&mut layout, &mut repairs);
        Ok((Self::from_layout(&layout)?, repairs))
    }
}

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
                    usable.iter().sum::<f32>() / usable.len() as f32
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
    /// would let the dock give it out again.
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

        let tree: crate::tree::DockTree =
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
