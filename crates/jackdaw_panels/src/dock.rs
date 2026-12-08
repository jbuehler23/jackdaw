//! What editor code asks of the dock: find tabs, bring them to the front, open
//! and close them. Callers name tabs by [`PanelTab`] and windows by id, and
//! never see the tree's nodes, splits or sizes.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::ui_widgets::{
    ControlOrientation, DockEdge, DockNode, DockNodeId, DockPanelKey, DockTab, DockTabId, DockTree,
};

use crate::area::DockTabContent;
use crate::dock_convert::{DockAreas, panel_key, parse_panel_key};
use crate::dock_layout::{DockLayout, LayoutError, LayoutGroup};
use crate::registry::WindowRegistry;
use crate::saved_dock::SavedDock;

/// The editor dock's tree and the groups windows name as their default area.
/// The entity carrying [`EditorDock`](crate::panels::EditorDock) shows a copy.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub struct LiveDock {
    pub(crate) tree: DockTree,
    pub(crate) areas: DockAreas,
}

impl LiveDock {
    /// The dock's tree.
    pub fn tree(&self) -> &DockTree {
        &self.tree
    }
}

/// A tab in the editor dock. Stable while the tab exists and unique within
/// the dock, including across workspace switches that keep the tab.
#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub struct PanelTab(DockTabId);

impl PanelTab {
    /// The tab as an integer, for operator parameters and remote calls.
    pub fn to_int(self) -> Option<i64> {
        serde_json::to_value(self.0).ok()?.as_i64()
    }

    /// The tab that an integer from [`PanelTab::to_int`] names.
    pub fn from_int(value: i64) -> Option<Self> {
        serde_json::from_value(serde_json::Value::from(value))
            .ok()
            .map(Self)
    }
}

impl From<DockTabId> for PanelTab {
    fn from(id: DockTabId) -> Self {
        Self(id)
    }
}

impl From<PanelTab> for DockTabId {
    fn from(tab: PanelTab) -> Self {
        tab.0
    }
}

/// Read access to the tabs of the editor dock.
#[derive(Clone, Copy)]
pub struct DockView<'a> {
    tree: &'a DockTree,
    areas: &'a DockAreas,
}

impl<'a> DockView<'a> {
    pub(crate) fn new(dock: &'a LiveDock) -> Self {
        Self {
            tree: &dock.tree,
            areas: &dock.areas,
        }
    }

    /// The dock of `world`, if it has one.
    pub fn of(world: &'a World) -> Option<Self> {
        world.get_resource::<LiveDock>().map(Self::new)
    }

    fn entry(self, tab: PanelTab) -> Option<&'a DockTab> {
        let leaf = self.tree.find_leaf_for_tab(tab.0)?;
        let leaf = self.tree.leaf(leaf)?;
        leaf.tabs().iter().find(|entry| entry.id == tab.0)
    }

    /// Every tab showing `window_id`, in dock order.
    pub fn tabs_of(self, window_id: &str) -> impl Iterator<Item = PanelTab> {
        self.tree
            .tabs()
            .filter(move |(_, tab)| parse_panel_key(tab.panel.as_str()).0 == window_id)
            .map(|(_, tab)| PanelTab(tab.id))
    }

    /// A tab showing `window_id`, if one is docked.
    pub fn window_tab(self, window_id: &str) -> Option<PanelTab> {
        self.tabs_of(window_id).next()
    }

    /// The tab of `window_id` showing the document `payload`, if one is open.
    pub fn document_tab(self, window_id: &str, payload: &str) -> Option<PanelTab> {
        self.tree
            .tabs()
            .find(|(_, tab)| parse_panel_key(tab.panel.as_str()) == (window_id, Some(payload)))
            .map(|(_, tab)| PanelTab(tab.id))
    }

    /// The window `tab` shows.
    pub fn window_of(self, tab: PanelTab) -> Option<&'a str> {
        self.entry(tab)
            .map(|entry| parse_panel_key(entry.panel.as_str()).0)
    }

    /// The document `tab` shows, for a window that opens one tab per document.
    pub fn payload_of(self, tab: PanelTab) -> Option<&'a str> {
        self.entry(tab)
            .and_then(|entry| parse_panel_key(entry.panel.as_str()).1)
    }

    /// The tab shown in the group that holds `tab`.
    pub fn group_front(self, tab: PanelTab) -> Option<PanelTab> {
        let leaf = self.tree.find_leaf_for_tab(tab.0)?;
        self.tree.leaf(leaf)?.active().map(PanelTab)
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

    /// The label a document tab shows in place of its window's name.
    pub fn title_of(self, tab: PanelTab) -> Option<&'a str> {
        self.payload_of(tab).and_then(document_title)
    }

    /// Every tab in the group holding `tab`, in tab order.
    pub fn group_tabs(self, tab: PanelTab) -> Vec<PanelTab> {
        self.tree
            .find_leaf_for_tab(tab.0)
            .and_then(|leaf| self.tree.leaf(leaf))
            .map(|leaf| leaf.tabs().iter().map(|tab| PanelTab(tab.id)).collect())
            .unwrap_or_default()
    }

    /// Every group's tabs, groups in layout order. An empty dock has none.
    pub fn groups(self) -> Vec<Vec<PanelTab>> {
        self.tree
            .leaves()
            .filter(|(_, leaf)| leaf.is_persistent() || !leaf.tabs().is_empty())
            .map(|(_, leaf)| leaf.tabs().iter().map(|tab| PanelTab(tab.id)).collect())
            .collect()
    }

    /// The share of its split that the group holding `tab` takes, or `None`
    /// when the group fills the dock.
    pub fn group_share(self, tab: PanelTab) -> Option<f32> {
        let leaf = self.tree.find_leaf_for_tab(tab.0)?;
        let (split, _) = self.split_of(leaf)?;
        let children = self.tree.node(split)?.as_split()?.children();
        let total: f32 = children.iter().map(|child| child.size).sum();
        let own = children.iter().find(|child| child.node == leaf)?.size;
        Some(own / total)
    }

    /// The marker the content entity showing `tab` carries.
    pub fn content_marker(self, tab: PanelTab) -> Option<DockTabContent> {
        Some(DockTabContent {
            window_id: self.window_of(tab)?.to_string(),
            tab_id: tab.0,
        })
    }

    /// The group holding a tab of `name` as a window, else the group with
    /// `name` as its area.
    pub fn find_group(self, name: &str) -> Option<DockNodeId> {
        let by_window = self.window_tab(name);
        by_window
            .and_then(|tab| self.tree.find_leaf_for_tab(tab.0))
            .or_else(|| {
                self.areas
                    .get(name)
                    .filter(|leaf| self.tree.leaf(*leaf).is_some())
            })
    }

    /// The split holding `node` and its orientation, or `None` when the
    /// node fills the dock.
    pub fn split_of(self, node: DockNodeId) -> Option<(DockNodeId, ControlOrientation)> {
        let split = self.tree.parent_of(node)?;
        Some((split, self.tree.node(split)?.as_split()?.orientation()))
    }

    /// Each group's area name and the windows it holds, in layout order.
    pub fn describe_groups(self) -> Vec<String> {
        self.tree
            .leaves()
            .map(|(id, leaf)| {
                let windows: Vec<&str> = (leaf.tabs().iter())
                    .map(|tab| parse_panel_key(tab.panel.as_str()).0)
                    .collect();
                format!("{} {windows:?}", self.areas.name_of(id).unwrap_or_default())
            })
            .collect()
    }

    /// The layout this dock shows.
    pub fn layout(self) -> Result<DockLayout, LayoutError> {
        DockLayout::from_bevy(self.tree, self.areas)
    }

    /// The dock as a workspace keeps it, naming only the groups it holds.
    pub fn saved_dock(self) -> SavedDock {
        let mut areas = self.areas.clone();
        areas.retain_held(self.tree);
        SavedDock::new(self.tree.clone(), areas)
    }
}

/// Dock access for systems: the tabs, and the content entities they show.
#[derive(SystemParam)]
pub struct Dock<'w, 's> {
    dock: Res<'w, LiveDock>,
    contents: Query<'w, 's, (Entity, &'static DockTabContent)>,
}

impl Dock<'_, '_> {
    /// Read access to the dock's tabs.
    pub fn view(&self) -> DockView<'_> {
        DockView::new(&self.dock)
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
    let Some(mut dock) = world.get_resource_mut::<LiveDock>() else {
        return false;
    };
    dock.tree.set_active(leaf, tab.0).is_ok()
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

/// Open a new tab of `window_id` in its default area, else in the largest
/// group, which takes the area's name when it has none.
pub fn open_window(world: &mut World, window_id: &str) -> Option<PanelTab> {
    let key = panel_key(window_id, None).ok()?;
    open_keyed(world, window_id, key)
}

/// Open a new tab of `window_id` showing the document `payload`, titled with its file name.
pub fn open_document(world: &mut World, window_id: &str, payload: &str) -> Option<PanelTab> {
    let key = panel_key(window_id, Some(payload)).ok()?;
    open_keyed(world, window_id, key)
}

fn open_keyed(world: &mut World, window_id: &str, key: DockPanelKey) -> Option<PanelTab> {
    let area = world
        .get_resource::<WindowRegistry>()?
        .get(window_id)
        .map(|descriptor| descriptor.default_area.clone())?;
    let dock = world.get_resource_mut::<LiveDock>()?.into_inner();
    dock.areas.retain_held(&dock.tree);
    let named = (!area.is_empty()).then(|| dock.areas.get(&area)).flatten();
    let target = match named {
        Some(leaf) => leaf,
        None => {
            let leaf = largest_group(&dock.tree)?;
            if !area.is_empty() {
                warn!(
                    "open_window({window_id}): area `{area}` not found; placing in largest group"
                );
                if dock.areas.name_of(leaf).is_none() {
                    dock.areas.0.insert(area, leaf);
                }
            }
            leaf
        }
    };
    dock.tree.add_tab(target, key).ok().map(PanelTab)
}

/// The label of a tab showing the document `payload`: its file name.
pub fn document_title(payload: &str) -> Option<&str> {
    std::path::Path::new(payload)
        .file_name()
        .and_then(|name| name.to_str())
}

/// Open a new tab of `window_id` in the group holding `beside`, in front.
pub fn open_in_group(world: &mut World, beside: PanelTab, window_id: &str) -> Option<PanelTab> {
    let leaf = DockView::of(world)?.tree.find_leaf_for_tab(beside.0)?;
    open_in_leaf(world, leaf, window_id)
}

/// Open a new tab of `window_id` in the group `leaf`, in front.
pub(crate) fn open_in_leaf(
    world: &mut World,
    leaf: DockNodeId,
    window_id: &str,
) -> Option<PanelTab> {
    let key = panel_key(window_id, None).ok()?;
    let mut dock = world.get_resource_mut::<LiveDock>()?;
    dock.tree.add_tab(leaf, key).ok().map(PanelTab)
}

/// Move `tab` into a new group at `edge` of the group holding it, as a drop
/// on that edge does. The tab keeps its id. False when it is not docked.
pub fn move_to_edge(world: &mut World, tab: PanelTab, edge: DockEdge) -> bool {
    let Some(mut dock) = world.get_resource_mut::<LiveDock>() else {
        return false;
    };
    let Some(leaf) = dock.tree.find_leaf_for_tab(tab.0) else {
        return false;
    };
    dock.tree.move_tab_to_edge(tab.0, leaf, edge).is_ok()
}

/// Give the group `leaf` `share` of its split, taking the space from or giving
/// it to the next child, or the previous one for the last child. The other
/// children keep their sizes, and the neighbor keeps at least `min_share`.
/// False when the group fills the dock or has no neighbor.
pub fn set_group_share(world: &mut World, leaf: DockNodeId, share: f32, min_share: f32) -> bool {
    let Some(mut dock) = world.get_resource_mut::<LiveDock>() else {
        return false;
    };
    let Some(split) = dock.tree.parent_of(leaf) else {
        return false;
    };
    let Some(children) = (dock.tree.node(split))
        .and_then(DockNode::as_split)
        .map(|split| split.children().to_vec())
    else {
        return false;
    };
    let Some(index) = children.iter().position(|child| child.node == leaf) else {
        return false;
    };
    let mut sizes: Vec<f32> = children.iter().map(|child| child.size).collect();
    let neighbor = if index + 1 < sizes.len() {
        index + 1
    } else if index > 0 {
        index - 1
    } else {
        return false;
    };
    let total: f32 = sizes.iter().sum();
    let pair = sizes[index] + sizes[neighbor];
    let room = pair - min_share * total;
    if !share.is_finite() || !room.is_finite() || room <= 0.0 {
        return false;
    }
    let own = (share * total).clamp(0.0, room);
    if own <= 0.0 {
        return false;
    }
    sizes[neighbor] = pair - own;
    sizes[index] = own;
    dock.tree.set_sizes(split, &sizes).is_ok()
}

/// Replace the dock's layout with `layout`. A tab already docked showing a
/// panel the layout holds stays, with its id and content. Returns the tabs
/// in layout order. The dock is left as it was when `layout` cannot be built.
pub fn set_layout(world: &mut World, layout: &DockLayout) -> Result<Vec<PanelTab>, LayoutError> {
    let live = world
        .get_resource::<LiveDock>()
        .map(|dock| dock.tree.clone())
        .unwrap_or_default();
    let (tree, areas) = layout.build_bevy_from(&live)?;
    let dock = LiveDock { tree, areas };
    let tabs = DockView::new(&dock)
        .groups()
        .into_iter()
        .flatten()
        .collect();
    replace(world, dock);
    Ok(tabs)
}

/// Show a saved dock. A dock that has never shown a tab takes it as it is,
/// ids included. Otherwise a tab already docked showing a panel it holds
/// stays, with its id and content.
pub fn show_saved_dock(world: &mut World, dock: &SavedDock) -> Result<(), LayoutError> {
    let fresh = (world.get_resource::<LiveDock>()).is_none_or(|live| *live == LiveDock::default());
    if fresh {
        let live = LiveDock {
            tree: dock.tree().clone(),
            areas: dock.areas().clone(),
        };
        replace(world, live);
        return Ok(());
    }
    set_layout(world, &dock.layout()?).map(|_| ())
}

/// A workspace whose saved layout could not be read, and the layout shown in
/// its place.
#[derive(Resource)]
struct UnreadLayout {
    workspace: String,
    shown: Option<DockLayout>,
}

/// The layout `world` shows, without the ids that tell its tabs apart.
fn shown_layout(world: &World) -> Option<DockLayout> {
    let layout = DockView::of(world)?.layout().ok()?;
    Some(layout.flattened())
}

/// Keep the saved layout of `workspace`, which could not be read, until the
/// layout on screen changes.
pub fn keep_unread_layout(world: &mut World, workspace: &str) {
    let shown = shown_layout(world);
    world.insert_resource(UnreadLayout {
        workspace: workspace.to_string(),
        shown,
    });
}

/// Let the layout on screen be saved over one that could not be read.
pub fn forget_unread_layout(world: &mut World) {
    world.remove_resource::<UnreadLayout>();
}

/// Whether the saved layout of `workspace` could not be read and the dock
/// still shows the layout put in its place, so the saved one is kept. Tabs
/// opened again with new ids do not count as a change.
pub fn keeps_unread_layout(world: &mut World, workspace: &str) -> bool {
    let Some(unread) = world.get_resource::<UnreadLayout>() else {
        return false;
    };
    if unread.workspace != workspace {
        return false;
    }
    let unchanged = shown_layout(world) == unread.shown;
    if !unchanged {
        world.remove_resource::<UnreadLayout>();
    }
    unchanged
}

/// The dock of `world` as a workspace keeps it.
pub fn saved_dock(world: &World) -> SavedDock {
    DockView::of(world)
        .map(DockView::saved_dock)
        .unwrap_or_default()
}

/// Give `world` an empty dock, closing every tab.
pub fn clear(world: &mut World) {
    let empty = LayoutGroup::new("", Vec::<String>::new()).into();
    if let Err(error) = set_layout(world, &empty) {
        error!("the dock cannot be cleared: {error}");
        replace(world, LiveDock::default());
    }
}

fn replace(world: &mut World, dock: LiveDock) {
    match world.get_resource_mut::<LiveDock>() {
        Some(mut live) => *live = dock,
        None => world.insert_resource(dock),
    }
}

/// Close `tab`. False when it is not docked.
pub fn close(world: &mut World, tab: PanelTab) -> bool {
    let Some(mut dock) = world.get_resource_mut::<LiveDock>() else {
        return false;
    };
    dock.tree.remove_tab(tab.0).is_ok()
}

/// Close every tab of `window_id`.
pub fn close_window(world: &mut World, window_id: &str) {
    let tabs: Vec<PanelTab> = DockView::of(world)
        .map(|view| view.tabs_of(window_id).collect())
        .unwrap_or_default();
    for tab in tabs {
        close(world, tab);
    }
}

/// The editor dock as it is, to put back with [`restore_lost_tabs`].
#[derive(Clone, Debug)]
pub struct DockSnapshot(LiveDock);

/// The editor dock of `world` as it is.
pub fn snapshot(world: &World) -> Option<DockSnapshot> {
    world.get_resource::<LiveDock>().cloned().map(DockSnapshot)
}

/// Put `snapshot`'s layout back when the dock has lost every tab of a window
/// the snapshot holds, leaving out the tabs of windows that are not
/// registered. Tabs still docked keep their ids, and lost ones get new ids.
pub fn restore_lost_tabs(world: &mut World, snapshot: DockSnapshot) {
    let (Some(view), Some(registry)) =
        (DockView::of(world), world.get_resource::<WindowRegistry>())
    else {
        return;
    };
    let mut restored = snapshot.0;
    let lost = (restored.tree.tabs()).any(|(_, tab)| {
        view.window_tab(parse_panel_key(tab.panel.as_str()).0)
            .is_none()
    });
    if !lost {
        return;
    }
    let unregistered: Vec<DockTabId> = (restored.tree.tabs())
        .filter(|(_, tab)| {
            registry
                .get(parse_panel_key(tab.panel.as_str()).0)
                .is_none()
        })
        .map(|(_, tab)| tab.id)
        .collect();
    for tab in unregistered {
        restored.tree.remove_tab(tab).ok();
    }
    let layout = match DockView::new(&restored).layout() {
        Ok(layout) => layout,
        Err(error) => {
            warn!("the dock layout before the reload cannot be put back: {error}");
            return;
        }
    };
    if let Err(error) = set_layout(world, &layout) {
        warn!("the dock layout before the reload cannot be put back: {error}");
    }
}

/// The group with the largest share of the dock.
fn largest_group(tree: &DockTree) -> Option<DockNodeId> {
    fn walk(tree: &DockTree, node: DockNodeId, area: f32, out: &mut Vec<(DockNodeId, f32)>) {
        match tree.node(node) {
            Some(DockNode::Leaf(_)) => out.push((node, area)),
            Some(DockNode::Split(split)) => {
                let total: f32 = split.children().iter().map(|child| child.size).sum();
                for child in split.children() {
                    walk(tree, child.node, area * child.size / total, out);
                }
            }
            None => {}
        }
    }

    let mut leaves = Vec::new();
    walk(tree, tree.root(), 1.0, &mut leaves);
    leaves
        .into_iter()
        .max_by(|(_, a), (_, b)| a.total_cmp(b))
        .map(|(id, _)| id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use crate::registry::DockWindowDescriptor;

    fn registry(windows: &[(&str, &str)]) -> WindowRegistry {
        let mut registry = WindowRegistry::default();
        for (id, area) in windows {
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
        registry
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
        let mut world = World::new();
        set_layout(&mut world, &layout).expect("a valid layout");
        world.insert_resource(registry(&[
            ("outliner", "left"),
            ("inspector", "right_sidebar"),
            ("tileset", "bottom_dock"),
        ]));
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
        assert!(!world.resource_ref::<LiveDock>().is_changed());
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

    /// The group a window opens in when its area's group has gone takes the
    /// area's name only when it has none of its own, so the next window of
    /// that area joins it.
    #[test]
    fn a_window_whose_area_was_dragged_away_opens_in_the_largest_group() {
        let layout = DockLayout::row([
            (0.2, LayoutGroup::new("left", ["outliner"]).into()),
            (0.5, LayoutGroup::new("", ["viewport"]).into()),
            (0.3, LayoutGroup::new("right_sidebar", ["inspector"]).into()),
        ]);
        let mut world = World::new();
        set_layout(&mut world, &layout).expect("a valid layout");
        world.insert_resource(registry(&[
            ("outliner", "left"),
            ("inspector", "right_sidebar"),
            ("materials", "right_sidebar"),
        ]));
        let inspector = tab(&world, "inspector");
        let outliner = tab(&world, "outliner");
        {
            let mut dock = world.resource_mut::<LiveDock>();
            let left = dock.tree.find_leaf_for_tab(outliner.0).expect("a group");
            dock.tree
                .move_tab(inspector.0, left, None)
                .expect("the tab moves");
        }
        assert_eq!(DockView::of(&world).expect("a dock").groups().len(), 2);

        let opened = open_window(&mut world, "materials").expect("a new tab");
        let view = DockView::of(&world).expect("a dock");
        assert_eq!(
            view.group_tabs(opened),
            vec![tab(&world, "viewport"), opened]
        );

        let again = open_window(&mut world, "inspector").expect("a new tab");
        let view = DockView::of(&world).expect("a dock");
        assert_eq!(view.group_front(opened), Some(again));

        let outliner_area = open_window(&mut world, "outliner").expect("a new tab");
        let view = DockView::of(&world).expect("a dock");
        assert_eq!(view.group_tabs(outliner_area).len(), 3);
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
        assert_eq!(view.window_of(opened), Some("tileset"));
        assert_eq!(
            view.document_tab("tileset", "tiles/grass.tileset.ron"),
            Some(opened)
        );
        assert_eq!(view.document_tab("tileset", "tiles/sand.tileset.ron"), None);
        assert_eq!(view.title_of(opened), Some("grass.tileset.ron"));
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

    #[test]
    fn equal_groups_resolve_to_the_later_one() {
        let layout = DockLayout::row([
            (0.5, LayoutGroup::new("left", ["outliner"]).into()),
            (0.5, LayoutGroup::new("right_sidebar", ["inspector"]).into()),
        ]);
        let (tree, areas) = layout.build_bevy().expect("a valid layout");
        assert_eq!(largest_group(&tree), areas.get("right_sidebar"));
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
    fn a_share_beside_groups_too_thin_to_give_room_changes_nothing() {
        let layout = DockLayout::row([
            (0.01, LayoutGroup::new("left", ["a"]).into()),
            (0.01, LayoutGroup::new("center", ["b"]).into()),
            (0.98, LayoutGroup::new("right_sidebar", ["c"]).into()),
        ]);
        let mut world = World::new();
        set_layout(&mut world, &layout).expect("a valid layout");
        let before = world.resource::<LiveDock>().clone();
        let left = DockView::of(&world)
            .and_then(|view| view.find_group("left"))
            .expect("a group");
        assert!(!set_group_share(&mut world, left, 0.5, 0.05));
        assert!(!set_group_share(&mut world, left, f32::NAN, 0.0));
        assert_eq!(*world.resource::<LiveDock>(), before);
    }

    #[test]
    fn a_tab_survives_the_integer_round_trip() {
        let world = world_with_two_groups();
        let game = tab(&world, "game");
        let int = game.to_int().expect("an integer");
        assert_eq!(PanelTab::from_int(int), Some(game));
        assert_eq!(PanelTab::from_int(-1), None);
    }

    /// Switching layouts moves a tab showing the same panel instead of
    /// making a new one, so its id, and the content Bevy keeps by id,
    /// survive the switch. Tabs the new layout has no place for close.
    #[test]
    fn a_layout_switch_keeps_the_id_of_every_tab_it_keeps() {
        let mut world = world_with_two_groups();
        let inspector = tab(&world, "inspector");
        let outliner = tab(&world, "outliner");
        let next = DockLayout::column([
            (
                0.6,
                DockLayout::row([
                    (0.5, LayoutGroup::new("center", ["inspector"]).into()),
                    (0.5, LayoutGroup::new("", ["inspector"]).into()),
                ]),
            ),
            (
                0.4,
                LayoutGroup::new("bottom_dock", ["outliner", "timeline"])
                    .persistent()
                    .into(),
            ),
        ]);
        let tabs = set_layout(&mut world, &next).expect("a valid layout");
        let view = DockView::of(&world).expect("a dock");
        assert_eq!(tabs.len(), 4);
        assert_eq!(tabs[0], inspector);
        assert_eq!(tabs[2], outliner);
        assert_ne!(tabs[1], inspector);
        assert!(view.window_tab("game").is_none());
        assert_eq!(
            view.layout().expect("a layout").flattened(),
            next.flattened()
        );
    }

    #[test]
    fn tabs_opened_after_a_restore_never_reuse_an_id() {
        let mut world = world_with_two_groups();
        let snapshot = snapshot(&world).expect("a dock");
        let outliner = tab(&world, "outliner");
        assert!(close(&mut world, outliner));
        let opened = open_window(&mut world, "tileset").expect("a tab");

        restore_lost_tabs(&mut world, snapshot);
        let view = DockView::of(&world).expect("a dock");
        assert!(
            view.window_tab("outliner").is_some(),
            "the lost tab is back"
        );
        let next = open_document(&mut world, "tileset", "a.ron").expect("a tab");
        let id = |tab: PanelTab| tab.to_int().expect("an integer id");
        assert!(id(next) > id(opened), "{next:?} after {opened:?}");
    }
}
