//! What editor code asks of the dock: find tabs, bring them to the front, open
//! and close them. Callers name tabs by [`PanelTab`] and windows by id, and
//! never see the tree's nodes, splits or sizes.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::ui_widgets::DockEdge;

use crate::area::{DockAreaStyle, DockTabContent};
use crate::dock_layout::{DockLayout, LayoutError};
use crate::registry::WindowRegistry;
use crate::tree::{DockNode, DockTree, Edge, NodeId, TabId};
use crate::workspace::WorkspaceDescriptor;

/// A tab in one dock layout. Stable while the tab exists and unique within
/// that layout. Ids start again when a layout is set, and another
/// workspace's layout may use the same id.
#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub struct PanelTab(TabId);

impl PanelTab {
    pub(crate) fn new(id: TabId) -> Self {
        Self(id)
    }

    /// The tab as an integer, for operator parameters and remote calls.
    pub fn to_int(self) -> i64 {
        self.0.0 as i64
    }

    /// The tab that an integer from [`PanelTab::to_int`] names.
    pub fn from_int(value: i64) -> Self {
        Self(TabId(value as u64))
    }
}

/// Read access to the tabs of the editor dock.
#[derive(Clone, Copy)]
pub struct DockView<'a> {
    tree: &'a DockTree,
}

impl<'a> DockView<'a> {
    pub(crate) fn new(tree: &'a DockTree) -> Self {
        Self { tree }
    }

    pub(crate) fn tree(self) -> &'a DockTree {
        self.tree
    }

    /// The dock of `world`, if it has one.
    pub fn of(world: &'a World) -> Option<Self> {
        world.get_resource::<DockTree>().map(Self::new)
    }

    /// The dock `workspace` shows when it is switched to.
    pub fn of_workspace(workspace: &'a WorkspaceDescriptor) -> Self {
        Self::new(&workspace.tree)
    }

    /// Every tab showing `window_id`, in dock order.
    pub fn tabs_of(self, window_id: &str) -> impl Iterator<Item = PanelTab> {
        self.tree
            .tabs()
            .filter(move |(_, tab)| tab.window_id == window_id)
            .map(|(_, tab)| PanelTab(tab.id))
    }

    /// A tab showing `window_id`, if one is docked.
    pub fn window_tab(self, window_id: &str) -> Option<PanelTab> {
        let leaf = self.tree.find_leaf_with_window(window_id)?;
        let leaf = self.tree.get(leaf)?.as_leaf()?;
        leaf.tabs()
            .find(|(window, _)| *window == window_id)
            .map(|(_, tab)| PanelTab(tab))
    }

    /// The tab of `window_id` showing the document `payload`, if one is open.
    pub fn document_tab(self, window_id: &str, payload: &str) -> Option<PanelTab> {
        self.tree
            .tabs()
            .find(|(_, tab)| tab.window_id == window_id && tab.payload.as_deref() == Some(payload))
            .map(|(_, tab)| PanelTab(tab.id))
    }

    /// The window `tab` shows.
    pub fn window_of(self, tab: PanelTab) -> Option<&'a str> {
        self.tree.tab(tab.0).map(|entry| entry.window_id.as_str())
    }

    /// The document `tab` shows, for a window that opens one tab per document.
    pub fn payload_of(self, tab: PanelTab) -> Option<&'a str> {
        self.tree
            .tab(tab.0)
            .and_then(|entry| entry.payload.as_deref())
    }

    /// The tab shown in the group that holds `tab`.
    pub fn group_front(self, tab: PanelTab) -> Option<PanelTab> {
        let leaf = self.tree.find_leaf_for_tab(tab.0)?;
        self.tree.get(leaf)?.as_leaf()?.active.map(PanelTab)
    }

    /// Whether `tab` is the one shown in its group.
    pub fn is_in_front(self, tab: PanelTab) -> bool {
        self.group_front(tab) == Some(tab)
    }

    /// The tab in front of the group holding `window_id`, when it shows another window.
    pub fn front_beside(self, window_id: &str) -> Option<PanelTab> {
        let front = self.group_front(self.window_tab(window_id)?)?;
        (self.window_of(front) != Some(window_id)).then_some(front)
    }

    /// The label `tab` shows in place of its window's name.
    pub fn title_of(self, tab: PanelTab) -> Option<&'a str> {
        self.tree
            .tab(tab.0)
            .and_then(|entry| entry.title.as_deref())
    }

    /// Every tab in the group holding `tab`, in tab order.
    pub fn group_tabs(self, tab: PanelTab) -> Vec<PanelTab> {
        self.tree
            .find_leaf_for_tab(tab.0)
            .and_then(|leaf| self.tree.get(leaf))
            .and_then(DockNode::as_leaf)
            .map(|leaf| leaf.tabs().map(|(_, tab)| PanelTab(tab)).collect())
            .unwrap_or_default()
    }

    /// Every group's tabs, groups in layout order.
    pub fn groups(self) -> Vec<Vec<PanelTab>> {
        self.tree
            .iter_dfs()
            .into_iter()
            .filter_map(|(node, _)| self.tree.get(node)?.as_leaf())
            .map(|leaf| leaf.tabs().map(|(_, tab)| PanelTab(tab)).collect())
            .collect()
    }

    /// The share of its split that the group holding `tab` takes, or `None`
    /// when the group fills the dock.
    pub fn group_share(self, tab: PanelTab) -> Option<f32> {
        let leaf = self.tree.find_leaf_for_tab(tab.0)?;
        let split = self.tree.parent_of(leaf)?;
        let split = self.tree.get(split)?.as_split()?;
        Some(if split.a == leaf {
            split.fraction
        } else {
            1.0 - split.fraction
        })
    }

    /// The marker the content entity showing `tab` carries.
    pub fn content_marker(self, tab: PanelTab) -> Option<DockTabContent> {
        Some(DockTabContent {
            window_id: self.window_of(tab)?.to_string(),
            tab_id: tab.0,
        })
    }
}

/// Dock access for systems: the tabs, and the content entities they show.
#[derive(SystemParam)]
pub struct Dock<'w, 's> {
    tree: Res<'w, DockTree>,
    contents: Query<'w, 's, (Entity, &'static DockTabContent)>,
}

impl Dock<'_, '_> {
    /// Read access to the dock's tabs.
    pub fn view(&self) -> DockView<'_> {
        DockView::new(&self.tree)
    }

    /// The content entity of every tab of `window_id` shown in its group.
    pub fn fronted_contents<'a>(&'a self, window_id: &'a str) -> impl Iterator<Item = Entity> {
        let view = self.view();
        view.tabs_of(window_id)
            .filter(move |tab| view.is_in_front(*tab))
            .flat_map(move |tab| {
                self.contents
                    .iter()
                    .filter(move |(_, content)| content.tab_id == tab.0)
                    .map(|(entity, _)| entity)
            })
    }

    /// Whether `entity` is the content of a dock tab.
    pub fn is_content(&self, entity: Entity) -> bool {
        self.contents.contains(entity)
    }
}

/// Show `tab` in its group. False when it is not docked.
pub fn activate(world: &mut World, tab: PanelTab) -> bool {
    let Some(view) = DockView::of(world) else {
        return false;
    };
    let Some(leaf) = view.tree.find_leaf_for_tab(tab.0) else {
        return false;
    };
    if view.is_in_front(tab) {
        return true;
    }
    let Some(mut tree) = world.get_resource_mut::<DockTree>() else {
        return false;
    };
    tree.set_active(leaf, tab.0);
    true
}

/// Bring a tab of `window_id` to the front of its group. False when none is docked.
pub fn front_window(world: &mut World, window_id: &str) -> bool {
    let Some(tab) = DockView::of(world).and_then(|view| view.window_tab(window_id)) else {
        return false;
    };
    activate(world, tab)
}

/// Bring a tab of `window_id` to the front, or open one in its default area.
pub fn open_or_front_window(world: &mut World, window_id: &str) -> Option<PanelTab> {
    if let Some(tab) = DockView::of(world).and_then(|view| view.window_tab(window_id)) {
        activate(world, tab);
        return Some(tab);
    }
    open_window(world, window_id)
}

/// Open a new tab of `window_id` in its default area, else in the largest group.
pub fn open_window(world: &mut World, window_id: &str) -> Option<PanelTab> {
    let default_area = world
        .get_resource::<WindowRegistry>()?
        .get(window_id)
        .map(|descriptor| descriptor.default_area.clone())?;
    let tree = world.get_resource::<DockTree>()?;
    let canonical = if default_area.is_empty() {
        None
    } else {
        tree.find_by_area_id(&default_area)
    };
    let target = match canonical {
        Some(leaf) => leaf,
        None => {
            let pick = largest_visible_leaf(tree);
            if pick.is_none() {
                warn!(
                    "open_window({window_id}): no leaf matched `{default_area}` and no \
                     visible leaf available as fallback",
                );
            } else if !default_area.is_empty() {
                warn!(
                    "open_window({window_id}): canonical area `{default_area}` not found; \
                     placing in largest visible leaf",
                );
            }
            pick?
        }
    };
    let target_is_empty = tree
        .get(target)
        .and_then(DockNode::as_leaf)
        .is_some_and(|leaf| leaf.windows.is_empty());

    let mut tree = world.get_resource_mut::<DockTree>()?;
    // An emptied leaf left by a collapsed split keeps its synthetic area id;
    // filling it with a window from this area gives it the canonical id back.
    if target_is_empty
        && let Some(leaf) = tree.get_mut(target).and_then(DockNode::as_leaf_mut)
        && leaf.area_id != default_area
    {
        leaf.area_id = default_area;
    }
    tree.add_tab(target, window_id).map(PanelTab)
}

/// Open a new tab of `window_id` showing the document `payload`, titled with its file name.
pub fn open_document(world: &mut World, window_id: &str, payload: &str) -> Option<PanelTab> {
    let tab = open_window(world, window_id)?;
    let mut tree = world.get_resource_mut::<DockTree>()?;
    let entry = tree.tab_mut(tab.0)?;
    entry.title = document_title(payload);
    entry.payload = Some(payload.to_string());
    Some(tab)
}

/// The label of a tab showing the document `payload`: its file name.
pub(crate) fn document_title(payload: &str) -> Option<String> {
    std::path::Path::new(payload)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
}

/// Open a new tab of `window_id` in the group holding `beside`, in front.
pub fn open_in_group(world: &mut World, beside: PanelTab, window_id: &str) -> Option<PanelTab> {
    let mut tree = world.get_resource_mut::<DockTree>()?;
    let leaf = tree.find_leaf_for_tab(beside.0)?;
    tree.add_tab(leaf, window_id).map(PanelTab)
}

/// Move `tab` into a new group at `edge` of the group holding it, as a drop
/// on that edge does. The tab keeps its id. False when it is not docked.
pub fn move_to_edge(world: &mut World, tab: PanelTab, edge: DockEdge) -> bool {
    let Some(mut tree) = world.get_resource_mut::<DockTree>() else {
        return false;
    };
    let Some(leaf) = tree.find_leaf_for_tab(tab.0) else {
        return false;
    };
    let edge = match edge {
        DockEdge::Top => Edge::Top,
        DockEdge::Bottom => Edge::Bottom,
        DockEdge::Left => Edge::Left,
        DockEdge::Right => Edge::Right,
    };
    tree.move_tab_to_edge(tab.0, leaf, edge).is_some()
}

/// Replace the dock's layout with `layout`. Returns its tabs in layout order.
/// The dock is left as it was when `layout` cannot be built.
pub fn set_layout(world: &mut World, layout: &DockLayout) -> Result<Vec<PanelTab>, LayoutError> {
    let tree = layout.build()?;
    let tabs = DockView::new(&tree)
        .groups()
        .into_iter()
        .flatten()
        .collect();
    replace_tree(world, tree);
    Ok(tabs)
}

/// Give `world` an empty dock, replacing any layout it had.
pub fn clear(world: &mut World) {
    replace_tree(world, DockTree::default());
}

fn replace_tree(world: &mut World, tree: DockTree) {
    match world.get_resource_mut::<DockTree>() {
        Some(mut live) => *live = tree,
        None => world.insert_resource(tree),
    }
}

/// Close `tab`. False when it is not docked.
pub fn close(world: &mut World, tab: PanelTab) -> bool {
    let docked = DockView::of(world).is_some_and(|view| view.window_of(tab).is_some());
    if !docked {
        return false;
    }
    let Some(mut tree) = world.get_resource_mut::<DockTree>() else {
        return false;
    };
    tree.remove_tab(tab.0);
    true
}

/// The leaf with the largest share of the layout, leaving out icon rails.
fn largest_visible_leaf(tree: &DockTree) -> Option<NodeId> {
    fn walk(tree: &DockTree, node: NodeId, area: f32, out: &mut Vec<(NodeId, f32)>) {
        match tree.get(node) {
            Some(DockNode::Leaf(leaf)) => {
                if !matches!(leaf.style, DockAreaStyle::IconSidebar) {
                    out.push((node, area));
                }
            }
            Some(DockNode::Split(split)) => {
                walk(tree, split.a, area * split.fraction, out);
                walk(tree, split.b, area * (1.0 - split.fraction), out);
            }
            None => {}
        }
    }

    let mut leaves = Vec::new();
    walk(tree, tree.root?, 1.0, &mut leaves);
    leaves
        .into_iter()
        .max_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(id, _)| id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use crate::dock_layout::LayoutGroup;
    use crate::registry::DockWindowDescriptor;
    use crate::tree::{DockLeaf, DockSplit, SplitAxis};

    fn leaf(tree: &mut DockTree, area: &str, windows: &[&str]) -> NodeId {
        tree.insert(DockNode::Leaf(
            DockLeaf::new(area, DockAreaStyle::TabBar)
                .with_windows(windows.iter().map(ToString::to_string).collect())
                .persistent(),
        ))
    }

    fn world_with_two_groups() -> World {
        let layout = DockLayout::row([
            (
                0.3,
                LayoutGroup::new("left", ["outliner", "project"])
                    .persistent()
                    .into(),
            ),
            (
                0.7,
                LayoutGroup::new("right_sidebar", ["inspector", "game", "build"])
                    .persistent()
                    .into(),
            ),
        ]);
        let mut registry = WindowRegistry::default();
        for (id, area) in [
            ("outliner", "left"),
            ("inspector", "right_sidebar"),
            ("tileset", "bottom_dock"),
        ] {
            registry.register(DockWindowDescriptor {
                id: id.to_string(),
                name: id.to_string(),
                icon: None,
                default_area: area.to_string(),
                priority: 0,
                build: Arc::new(|_| {}),
                unlisted: false,
            });
        }
        let mut world = World::new();
        set_layout(&mut world, &layout).expect("a valid layout");
        world.insert_resource(registry);
        world
    }

    fn tab(world: &World, window_id: &str) -> PanelTab {
        DockView::of(world)
            .and_then(|view| view.window_tab(window_id))
            .expect("the window is docked")
    }

    fn front_window_beside(world: &World, window_id: &str) -> Option<String> {
        let view = DockView::of(world)?;
        let front = view.group_front(view.window_tab(window_id)?)?;
        view.window_of(front).map(str::to_string)
    }

    #[test]
    fn the_first_tab_of_each_group_starts_in_front() {
        let world = world_with_two_groups();
        let view = DockView::of(&world).expect("a dock");
        assert!(view.is_in_front(tab(&world, "outliner")));
        assert!(view.is_in_front(tab(&world, "inspector")));
        assert!(!view.is_in_front(tab(&world, "game")));
        assert_eq!(view.window_of(tab(&world, "game")), Some("game"));
    }

    #[test]
    fn activating_a_tab_fronts_it_and_leaves_other_groups_alone() {
        let mut world = world_with_two_groups();
        let game = tab(&world, "game");
        assert!(activate(&mut world, game));
        let view = DockView::of(&world).expect("a dock");
        assert!(view.is_in_front(game));
        assert!(!view.is_in_front(tab(&world, "inspector")));
        assert!(view.is_in_front(tab(&world, "outliner")));
    }

    #[test]
    fn activating_the_front_tab_does_not_touch_the_dock() {
        let mut world = world_with_two_groups();
        let inspector = tab(&world, "inspector");
        world.clear_trackers();
        assert!(activate(&mut world, inspector));
        assert!(!world.resource_ref::<DockTree>().is_changed());
    }

    #[test]
    fn fronting_a_window_with_no_tab_reports_it() {
        let mut world = world_with_two_groups();
        assert!(!front_window(&mut world, "terminal"));
        assert!(front_window(&mut world, "build"));
        assert_eq!(
            front_window_beside(&world, "inspector").as_deref(),
            Some("build")
        );
    }

    #[test]
    fn open_or_front_fronts_a_docked_window_without_a_second_tab() {
        let mut world = world_with_two_groups();
        let inspector = tab(&world, "inspector");
        front_window(&mut world, "game");
        assert_eq!(
            open_or_front_window(&mut world, "inspector"),
            Some(inspector)
        );
        let view = DockView::of(&world).expect("a dock");
        assert!(view.is_in_front(inspector));
        assert_eq!(view.tabs_of("inspector").count(), 1);
    }

    #[test]
    fn opening_a_window_adds_a_tab_to_its_default_area() {
        let mut world = world_with_two_groups();
        let opened = open_window(&mut world, "outliner").expect("a new tab");
        let view = DockView::of(&world).expect("a dock");
        assert_eq!(view.tabs_of("outliner").count(), 2);
        assert!(view.is_in_front(opened));
        assert_eq!(
            view.group_front(tab(&world, "project")),
            Some(opened),
            "the new tab joins the outliner's group",
        );
    }

    #[test]
    fn a_window_without_its_area_opens_in_the_largest_group() {
        let mut world = world_with_two_groups();
        let opened = open_window(&mut world, "tileset").expect("a new tab");
        let view = DockView::of(&world).expect("a dock");
        assert_eq!(view.group_front(tab(&world, "game")), Some(opened));
    }

    #[test]
    fn an_unregistered_window_does_not_open() {
        let mut world = world_with_two_groups();
        assert_eq!(open_window(&mut world, "terminal"), None);
    }

    #[test]
    fn a_document_tab_carries_its_payload_and_is_found_by_it() {
        let mut world = world_with_two_groups();
        let opened =
            open_document(&mut world, "tileset", "tiles/grass.tileset.ron").expect("a new tab");
        let view = DockView::of(&world).expect("a dock");
        assert_eq!(view.payload_of(opened), Some("tiles/grass.tileset.ron"));
        assert_eq!(
            view.document_tab("tileset", "tiles/grass.tileset.ron"),
            Some(opened)
        );
        assert_eq!(view.document_tab("tileset", "tiles/sand.tileset.ron"), None);
        assert_eq!(
            world
                .resource::<DockTree>()
                .tab(opened.0)
                .and_then(|t| t.title.clone()),
            Some("grass.tileset.ron".to_string())
        );
    }

    #[test]
    fn closing_a_tab_fronts_its_neighbor() {
        let mut world = world_with_two_groups();
        let inspector = tab(&world, "inspector");
        assert!(close(&mut world, inspector));
        assert!(!close(&mut world, inspector));
        let view = DockView::of(&world).expect("a dock");
        assert_eq!(view.window_of(inspector), None);
        assert!(view.is_in_front(tab(&world, "game")));
    }

    #[test]
    fn front_beside_names_the_other_window_in_front_of_a_windows_group() {
        let mut world = world_with_two_groups();
        let view = DockView::of(&world).expect("a dock");
        assert_eq!(view.front_beside("game"), Some(tab(&world, "inspector")));
        assert_eq!(view.front_beside("terminal"), None);
        front_window(&mut world, "game");
        let view = DockView::of(&world).expect("a dock");
        assert_eq!(view.front_beside("game"), None);
    }

    fn split(tree: &mut DockTree, fraction: f32, a: NodeId, b: NodeId) -> NodeId {
        tree.insert(DockNode::Split(DockSplit {
            axis: SplitAxis::Vertical,
            fraction,
            a,
            b,
        }))
    }

    #[test]
    fn the_largest_group_leaves_out_icon_rails() {
        let mut tree = DockTree::new();
        let rail = tree.insert(DockNode::Leaf(
            DockLeaf::new("bottom_dock", DockAreaStyle::IconSidebar)
                .with_windows(vec!["build".to_string()]),
        ));
        let small = leaf(&mut tree, "left", &["outliner"]);
        tree.root = Some(split(&mut tree, 0.8, rail, small));
        assert_eq!(largest_visible_leaf(&tree), Some(small));
    }

    #[test]
    fn equal_groups_resolve_to_the_later_one() {
        let mut tree = DockTree::new();
        let first = leaf(&mut tree, "left", &["outliner"]);
        let second = leaf(&mut tree, "right_sidebar", &["inspector"]);
        tree.root = Some(split(&mut tree, 0.5, first, second));
        assert_eq!(largest_visible_leaf(&tree), Some(second));
    }

    #[test]
    fn groups_list_their_tabs_and_shares_in_layout_order() {
        let world = world_with_two_groups();
        let view = DockView::of(&world).expect("a dock");
        let groups = view.groups();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[1], view.group_tabs(tab(&world, "game")));
        let windows: Vec<_> = groups[1]
            .iter()
            .filter_map(|t| view.window_of(*t))
            .collect();
        assert_eq!(windows, ["inspector", "game", "build"]);
        let share = view.group_share(tab(&world, "game")).expect("a share");
        assert!((share - 0.7).abs() < 1e-6);
        assert_eq!(
            view.content_marker(tab(&world, "game"))
                .map(|marker| marker.window_id),
            Some("game".to_string())
        );
    }

    #[test]
    fn a_window_opens_beside_a_tab_and_moves_to_an_edge_with_its_document() {
        let mut world = world_with_two_groups();
        let outliner = tab(&world, "outliner");
        let opened = open_in_group(&mut world, outliner, "inspector").expect("a new tab");
        let view = DockView::of(&world).expect("a dock");
        assert_eq!(view.group_front(outliner), Some(opened));
        let document = open_document(&mut world, "tileset", "a/b.tileset.ron").expect("a tab");
        assert!(move_to_edge(&mut world, document, DockEdge::Right));
        let view = DockView::of(&world).expect("a dock");
        assert_eq!(view.groups().len(), 3);
        assert_eq!(view.group_tabs(document), vec![document]);
        assert_eq!(view.payload_of(document), Some("a/b.tileset.ron"));
        assert_eq!(view.title_of(document), Some("b.tileset.ron"));
        assert!(
            move_to_edge(&mut world, document, DockEdge::Bottom),
            "a lone tab moves to an edge of its own group"
        );
        let view = DockView::of(&world).expect("a dock");
        assert_eq!(view.groups().len(), 3);
        assert_eq!(view.group_tabs(document), vec![document]);
        clear(&mut world);
        assert!(DockView::of(&world).expect("a dock").groups().is_empty());
    }

    #[test]
    fn a_tab_survives_the_integer_round_trip() {
        let world = world_with_two_groups();
        let game = tab(&world, "game");
        assert_eq!(PanelTab::from_int(game.to_int()), game);
    }
}
