//! The editor dock driven the way the user drives it: changes Bevy's dock
//! UI sends, the close buttons, each group's menus, the frame around groups,
//! group minimums, split handles, panel resizing and saved layouts that
//! cannot be read.

use std::sync::Arc;

use super::editor_dock::{DOCUMENT, FIRST, SECOND, app_with_dock};
use crate::util;

use bevy::camera::{NormalizedRenderTarget, RenderTarget};
use bevy::feathers::controls::{FeathersMenuDivider, FeathersMenuPopup, FeathersTabList};
use bevy::feathers::theme::ThemeBackgroundColor;
use bevy::input_focus::{FocusCause, InputFocus, InputFocusVisible};
use bevy::picking::{
    backend::HitData,
    events::{
        Pointer, PointerClick, PointerDrag, PointerDragEnd, PointerDragStart, PointerPress,
        PointerRelease,
    },
    pointer::{Location, PointerButton, PointerId},
};
use bevy::prelude::*;
use bevy::ui::{Checked, ComputedNode, InteractionDisabled, UiGlobalTransform};
use bevy::ui_widgets::popover::{Popover, PopoverAlign, PopoverSide};
use bevy::ui_widgets::{
    ControlOrientation, DockChange, DockEdge, DockEdit, DockNodeBinding, DockNodeId,
    DockPanelContent, DockTabBinding, DockTree, Pane, SplitPane, SplitPaneHandle,
};
use bevy::window::{PrimaryWindow, WindowRef};
use jackdaw_api::prelude::*;
use jackdaw_feathers::tokens::CORNER_RADIUS_LG;
use jackdaw_panels::{
    AddWindowButton, AddWindowMenuItem, DockLayout, DockTabClose, DockView, DockWindowDescriptor,
    EditorDock, GroupTabMenuItem, LayoutGroup, LiveDock, MIN_GROUP_SIZE, PANE_GAP, PaneMenuButton,
    PaneMenuItem, PanelTab, SPLIT_HANDLE_SIZE, SavedDock, WindowRegistry, WorkspaceChanged,
    WorkspacePersist, WorkspaceRegistry, WorkspacesPersist,
};

fn host(app: &mut App) -> Entity {
    app.world_mut()
        .query_filtered::<Entity, With<EditorDock>>()
        .single(app.world())
        .expect("one editor dock")
}

/// Send `edit` to the dock as its UI does, and run a frame.
fn change(app: &mut App, edit: DockEdit) {
    let dock = host(app);
    app.world_mut().trigger(DockChange {
        dock,
        edit,
        is_final: true,
    });
    app.update();
}

fn assert_mirrored(app: &mut App) {
    let dock = host(app);
    let live = app.world().resource::<LiveDock>().tree().clone();
    assert_eq!(app.world().get::<DockTree>(dock), Some(&live));
}

fn group(app: &App, name: &str) -> DockNodeId {
    DockView::of(app.world())
        .and_then(|dock| dock.find_group(name))
        .expect("the group")
}

fn view(app: &App) -> DockView<'_> {
    DockView::of(app.world()).expect("a dock")
}

/// Two groups: `left` holding the first window, `center` the second and
/// the document window.
fn two_groups(app: &mut App) -> [PanelTab; 3] {
    let layout = DockLayout::row([
        (0.5, LayoutGroup::new("left", [FIRST]).persistent().into()),
        (
            0.5,
            LayoutGroup::new("center", [SECOND, DOCUMENT])
                .persistent()
                .into(),
        ),
    ]);
    let tabs = jackdaw_panels::dock::set_layout(app.world_mut(), &layout).expect("a valid layout");
    app.update();
    [tabs[0], tabs[1], tabs[2]]
}

#[test]
fn changes_from_the_dock_ui_reach_the_live_dock_and_its_copy() {
    let mut app = app_with_dock();
    let [first, second, document] = two_groups(&mut app);
    let (left, center) = (group(&app, "left"), group(&app, "center"));

    let (split, _) = view(&app).split_of(left).expect("a split");
    change(
        &mut app,
        DockEdit::Resize {
            split,
            sizes: vec![0.3, 0.7],
        },
    );
    let share = view(&app).group_share(first).expect("a share");
    assert!((share - 0.3).abs() < 1e-5, "{share}");
    assert_mirrored(&mut app);

    change(
        &mut app,
        DockEdit::Activate {
            leaf: center,
            tab: document.into(),
        },
    );
    assert!(view(&app).is_in_front(document));
    assert_mirrored(&mut app);

    change(
        &mut app,
        DockEdit::MoveTab {
            tab: document.into(),
            to_leaf: left,
            index: None,
        },
    );
    assert_eq!(view(&app).group_tabs(first), [first, document]);
    assert_mirrored(&mut app);

    change(
        &mut app,
        DockEdit::MoveToEdge {
            tab: second.into(),
            to_node: left,
            edge: DockEdge::Bottom,
        },
    );
    assert_eq!(view(&app).group_tabs(second), [second]);
    assert!(!view(&app).group_tabs(first).contains(&second));
    assert_mirrored(&mut app);
}

#[test]
fn a_change_naming_a_closed_tab_is_dropped() {
    let mut app = app_with_dock();
    let [_, _, document] = two_groups(&mut app);
    let center = group(&app, "center");
    assert!(jackdaw_panels::dock::close(app.world_mut(), document));
    app.update();
    let before = app.world().resource::<LiveDock>().clone();

    change(
        &mut app,
        DockEdit::Activate {
            leaf: center,
            tab: document.into(),
        },
    );
    assert_eq!(*app.world().resource::<LiveDock>(), before);
    assert_mirrored(&mut app);
}

#[derive(Resource, Default)]
struct DockChanges(usize);

fn pointer(app: &mut App) -> Pointer {
    let window = app
        .world_mut()
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(app.world())
        .expect("a primary window");
    let target: NormalizedRenderTarget = RenderTarget::Window(WindowRef::Primary)
        .normalize(Some(window))
        .expect("the primary window normalizes");
    Pointer::new(
        PointerId::Mouse,
        Location {
            target,
            position: Vec2::ZERO,
        },
    )
}

#[test]
fn the_close_button_closes_a_background_tab_and_leaves_the_front_one() {
    let mut app = app_with_dock();
    let layout = LayoutGroup::new("center", [FIRST, SECOND]).persistent();
    let tabs =
        jackdaw_panels::dock::set_layout(app.world_mut(), &layout.into()).expect("a valid layout");
    for _ in 0..3 {
        app.update();
    }
    let dock = host(&mut app);
    app.init_resource::<DockChanges>();
    app.world_mut()
        .entity_mut(dock)
        .observe(|_: On<DockChange>, mut changes: ResMut<DockChanges>| changes.0 += 1);
    let close = app
        .world_mut()
        .query::<(Entity, &DockTabClose)>()
        .iter(app.world())
        .find(|(_, close)| close.0 == tabs[1])
        .map(|(entity, _)| entity)
        .expect("the background tab's close button");
    let beside = app
        .world()
        .entity(close)
        .get::<ChildOf>()
        .map(ChildOf::parent);
    assert!(
        beside.is_some_and(|tab| app.world().entity(tab).contains::<DockTabBinding>()),
        "the close button sits on the tab, outside the caption a narrow tab clips"
    );

    let pointer = pointer(&mut app);
    let hit = HitData::new(Entity::PLACEHOLDER, 0.0, None, None);
    app.world_mut().trigger(PointerPress {
        entity: close,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit: hit.clone(),
        count: 1,
    });
    app.world_mut().flush();
    app.world_mut().trigger(PointerClick {
        entity: close,
        pointer,
        button: PointerButton::Primary,
        hit,
        duration: core::time::Duration::ZERO,
        count: 1,
    });
    for _ in 0..2 {
        app.update();
    }
    let dock = view(&app);
    assert_eq!(dock.tabs_of(SECOND).count(), 0, "the click closed the tab");
    assert!(dock.is_in_front(tabs[0]));
    assert_eq!(
        app.world().resource::<DockChanges>().0,
        0,
        "the click never reached the tab"
    );
}

#[test]
fn each_group_has_one_add_button_that_goes_with_it() {
    let mut app = app_with_dock();
    let layout = DockLayout::row([
        (0.5, LayoutGroup::new("left", [FIRST]).into()),
        (
            0.5,
            LayoutGroup::new("center", [SECOND]).persistent().into(),
        ),
    ]);
    let tabs = jackdaw_panels::dock::set_layout(app.world_mut(), &layout).expect("a layout");
    for _ in 0..2 {
        app.update();
    }
    let buttons_per_group = |app: &mut App| -> Vec<usize> {
        let dock = host(app);
        let world = app.world_mut();
        let groups: Vec<Entity> = world
            .query_filtered::<(Entity, &DockNodeBinding), Without<SplitPane>>()
            .iter(world)
            .filter(|(_, binding)| binding.dock == dock)
            .map(|(entity, _)| entity)
            .collect();
        let buttons: Vec<Entity> = world
            .query::<&AddWindowButton>()
            .iter(world)
            .map(|button| button.group)
            .collect();
        assert!(
            buttons.iter().all(|group| groups.contains(group)),
            "a button outlived its group"
        );
        (groups.iter())
            .map(|group| buttons.iter().filter(|button| *button == group).count())
            .collect()
    };
    assert_eq!(buttons_per_group(&mut app), [1, 1]);

    assert!(jackdaw_panels::dock::close(app.world_mut(), tabs[0]));
    for _ in 0..2 {
        app.update();
    }
    assert_eq!(buttons_per_group(&mut app), [1]);
}

const LISTED: &str = "dock_test.listed";

/// Register a window that group menus offer.
fn register_listed_window(app: &mut App) {
    app.world_mut()
        .resource_mut::<WindowRegistry>()
        .register(DockWindowDescriptor {
            id: LISTED.to_string(),
            name: "Listed".to_string(),
            icon: None,
            default_area: "center".to_string(),
            priority: 0,
            build: Arc::new(|panel| {
                panel.spawn(Text::new("listed"));
            }),
            unlisted: false,
        });
    app.update();
}

/// Press, click and release the primary button on `entity`, as the pointer
/// does, and run two frames.
fn click(app: &mut App, entity: Entity) {
    let pointer = pointer(app);
    let hit = HitData::new(Entity::PLACEHOLDER, 0.0, None, None);
    let world = app.world_mut();
    world.trigger(PointerPress {
        entity,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit: hit.clone(),
        count: 1,
    });
    world.flush();
    world.trigger(PointerClick {
        entity,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit: hit.clone(),
        duration: core::time::Duration::ZERO,
        count: 1,
    });
    world.flush();
    world.trigger(PointerRelease {
        entity,
        pointer,
        button: PointerButton::Primary,
        hit,
    });
    for _ in 0..2 {
        app.update();
    }
}

/// The add button of the group `leaf`.
fn add_button(app: &mut App, leaf: DockNodeId) -> Entity {
    let world = app.world_mut();
    let buttons: Vec<(Entity, Entity)> = world
        .query::<(Entity, &AddWindowButton)>()
        .iter(world)
        .map(|(entity, button)| (entity, button.group))
        .collect();
    buttons
        .into_iter()
        .find(|(_, group)| {
            world
                .get::<DockNodeBinding>(*group)
                .is_some_and(|binding| binding.node == leaf)
        })
        .map(|(button, _)| button)
        .expect("the group's add button")
}

/// The menu popup that `button` opens.
fn popup_of(app: &App, button: Entity) -> Entity {
    let world = app.world();
    let menu = world.get::<ChildOf>(button).expect("a menu").parent();
    world
        .get::<Children>(menu)
        .expect("the menu's children")
        .iter()
        .find(|child| world.entity(*child).contains::<FeathersMenuPopup>())
        .expect("the menu's popup")
}

fn is_open(app: &App, popup: Entity) -> bool {
    app.world().get::<Visibility>(popup) == Some(&Visibility::Visible)
}

/// One entry of a group's menu, in menu order.
#[derive(Debug, PartialEq)]
enum Entry {
    Tab(PanelTab, bool),
    Divider,
    Window(String),
}

fn entries(app: &App, popup: Entity) -> Vec<Entry> {
    let world = app.world();
    let Some(children) = world.get::<Children>(popup) else {
        return Vec::new();
    };
    children
        .iter()
        .filter_map(|child| {
            let entity = world.entity(child);
            if let Some(GroupTabMenuItem(tab)) = entity.get::<GroupTabMenuItem>() {
                Some(Entry::Tab(*tab, entity.contains::<Checked>()))
            } else if let Some(item) = entity.get::<AddWindowMenuItem>() {
                Some(Entry::Window(item.window_id.clone()))
            } else if entity.contains::<FeathersMenuDivider>() {
                Some(Entry::Divider)
            } else {
                None
            }
        })
        .collect()
}

fn window_item(app: &App, popup: Entity, window_id: &str) -> Entity {
    let world = app.world();
    world
        .get::<Children>(popup)
        .expect("menu items")
        .iter()
        .find(|child| {
            world
                .get::<AddWindowMenuItem>(*child)
                .is_some_and(|item| item.window_id == window_id)
        })
        .expect("the window's menu item")
}

fn tab_item(app: &App, popup: Entity, tab: PanelTab) -> Entity {
    let world = app.world();
    world
        .get::<Children>(popup)
        .expect("menu items")
        .iter()
        .find(|child| {
            world
                .get::<GroupTabMenuItem>(*child)
                .is_some_and(|item| item.0 == tab)
        })
        .expect("the tab's menu item")
}

/// The tab strip of the group whose add button is `button`.
fn tab_strip(app: &mut App, button: Entity) -> Entity {
    let group = app
        .world()
        .get::<AddWindowButton>(button)
        .expect("an add button")
        .group;
    let world = app.world();
    world
        .get::<Children>(group)
        .expect("the group's children")
        .iter()
        .find(|child| world.entity(*child).contains::<FeathersTabList>())
        .expect("the group's tab strip")
}

fn left_edge(app: &App, entity: Entity) -> f32 {
    let world = app.world();
    let computed = world.get::<ComputedNode>(entity).expect("a laid out node");
    let transform = world
        .get::<UiGlobalTransform>(entity)
        .expect("a placed node");
    transform.translation.x - computed.size().x / 2.0
}

fn right_edge(app: &App, entity: Entity) -> f32 {
    let world = app.world();
    let computed = world.get::<ComputedNode>(entity).expect("a laid out node");
    let transform = world
        .get::<UiGlobalTransform>(entity)
        .expect("a placed node");
    transform.translation.x + computed.size().x / 2.0
}

#[test]
fn a_groups_menu_opens_right_aligned_under_its_button_first() {
    let mut app = app_with_dock();
    two_groups(&mut app);
    let leaf = group(&app, "center");
    let button = add_button(&mut app, leaf);
    let popup = popup_of(&app, button);
    let popover = app.world().get::<Popover>(popup).expect("a popover");
    let first = popover.positions.first().expect("a placement");
    assert_eq!(first.side, PopoverSide::Bottom);
    assert_eq!(first.align, PopoverAlign::End);
    assert!((popover.positions.iter()).any(
        |placement| placement.side == PopoverSide::Top && placement.align == PopoverAlign::End
    ));
}

#[test]
fn a_groups_menu_closes_when_the_dock_changes_while_it_is_open() {
    let mut app = app_with_dock();
    let [first, _, _] = two_groups(&mut app);
    let leaf = group(&app, "center");
    let button = add_button(&mut app, leaf);
    let popup = popup_of(&app, button);
    click(&mut app, button);
    assert!(is_open(&app, popup));

    jackdaw_panels::dock::open_in_group(app.world_mut(), first, SECOND).expect("a tab");
    for _ in 0..2 {
        app.update();
    }
    assert!(!is_open(&app, popup));
}

#[test]
fn keyboard_focus_on_a_groups_add_button_is_kept() {
    let mut app = app_with_dock();
    two_groups(&mut app);
    let leaf = group(&app, "center");
    let button = add_button(&mut app, leaf);
    app.world_mut().resource_mut::<InputFocusVisible>().0 = true;
    app.world_mut()
        .resource_mut::<InputFocus>()
        .set(button, FocusCause::Navigated);
    for _ in 0..2 {
        app.update();
    }
    assert_eq!(app.world().resource::<InputFocus>().get(), Some(button));
}

#[test]
fn a_groups_add_button_opens_a_menu_of_its_tabs_then_the_windows_it_can_add() {
    let mut app = app_with_dock();
    let [_, second, document] = two_groups(&mut app);
    register_listed_window(&mut app);
    let leaf = group(&app, "center");
    let button = add_button(&mut app, leaf);
    let popup = popup_of(&app, button);
    assert!(!is_open(&app, popup));

    click(&mut app, button);
    assert!(is_open(&app, popup), "the click opened the menu");
    let entries = entries(&app, popup);
    let front = view(&app).group_front(second).expect("a front tab");
    assert_eq!(
        entries[..3],
        [
            Entry::Tab(second, front == second),
            Entry::Tab(document, front == document),
            Entry::Divider,
        ]
    );
    let windows: Vec<&str> = (entries[3..].iter())
        .map(|entry| match entry {
            Entry::Window(id) => id.as_str(),
            other => panic!("{other:?} after the divider"),
        })
        .collect();
    let mut listed: Vec<_> = (app.world().resource::<WindowRegistry>().iter())
        .filter(|window| !window.unlisted)
        .collect();
    listed.sort_by_key(|window| window.name.to_lowercase());
    let listed: Vec<String> = listed.iter().map(|window| window.id.clone()).collect();
    assert_eq!(windows, listed, "every listed window, ordered by name");
    assert!(windows.contains(&LISTED) && !windows.contains(&FIRST));
}

#[test]
fn choosing_a_window_in_a_groups_menu_opens_it_there_in_front_and_closes_the_menu() {
    let mut app = app_with_dock();
    let [first, second, _] = two_groups(&mut app);
    register_listed_window(&mut app);
    let leaf = group(&app, "center");
    let button = add_button(&mut app, leaf);
    let popup = popup_of(&app, button);
    click(&mut app, button);
    let item = window_item(&app, popup, LISTED);

    click(&mut app, item);
    let dock = view(&app);
    let opened = dock.window_tab(LISTED).expect("the window opened");
    assert!(
        dock.group_tabs(second).contains(&opened),
        "in the chosen group"
    );
    assert!(!dock.group_tabs(first).contains(&opened));
    assert!(dock.is_in_front(opened));
    assert!(!is_open(&app, popup), "the choice closed the menu");
    assert_eq!(
        app.world().resource::<InputFocus>().get(),
        None,
        "no keyboard focus is left on the dock"
    );
}

#[test]
fn choosing_a_tab_in_a_groups_menu_brings_it_to_the_front_and_closes_the_menu() {
    let mut app = app_with_dock();
    let [_, second, document] = two_groups(&mut app);
    assert!(jackdaw_panels::dock::activate(app.world_mut(), second));
    app.update();
    let leaf = group(&app, "center");
    let button = add_button(&mut app, leaf);
    let popup = popup_of(&app, button);
    click(&mut app, button);
    assert!(entries(&app, popup).contains(&Entry::Tab(second, true)));
    let item = tab_item(&app, popup, document);

    click(&mut app, item);
    assert!(view(&app).is_in_front(document));
    assert!(!is_open(&app, popup), "the choice closed the menu");
    assert_eq!(app.world().resource::<InputFocus>().get(), None);

    click(&mut app, button);
    assert!(entries(&app, popup).contains(&Entry::Tab(document, true)));
    assert!(entries(&app, popup).contains(&Entry::Tab(second, false)));
}

#[test]
fn a_group_too_narrow_for_its_tabs_offers_every_tab_in_its_menu() {
    let mut app = app_with_dock();
    let layout = DockLayout::row([
        (0.97, LayoutGroup::new("left", [FIRST]).persistent().into()),
        (
            0.03,
            LayoutGroup::new("narrow", [SECOND]).persistent().into(),
        ),
    ]);
    let tabs = jackdaw_panels::dock::set_layout(app.world_mut(), &layout).expect("a layout");
    for window in [DOCUMENT, FIRST, DOCUMENT, SECOND, DOCUMENT] {
        jackdaw_panels::dock::open_in_group(app.world_mut(), tabs[1], window).expect("a tab");
    }
    for _ in 0..3 {
        app.update();
    }
    let narrow = view(&app).group_tabs(tabs[1]);
    assert_eq!(narrow.len(), 6);
    let leaf = group(&app, "narrow");
    let button = add_button(&mut app, leaf);
    let popup = popup_of(&app, button);
    let strip = tab_strip(&mut app, button);
    let strip_right = right_edge(&app, strip);
    let headers: Vec<Entity> = app
        .world()
        .get::<Children>(strip)
        .expect("tab headers")
        .iter()
        .filter(|child| app.world().entity(*child).contains::<DockTabBinding>())
        .collect();
    assert_eq!(headers.len(), 6);
    assert!(
        headers
            .iter()
            .any(|header| left_edge(&app, *header) >= strip_right),
        "a tab lies past the strip's right edge"
    );

    click(&mut app, button);
    let offered: Vec<PanelTab> = (entries(&app, popup).into_iter())
        .filter_map(|entry| match entry {
            Entry::Tab(tab, _) => Some(tab),
            Entry::Divider | Entry::Window(_) => None,
        })
        .collect();
    assert_eq!(offered, narrow);
}

#[test]
fn a_split_of_groups_is_kept_as_large_as_the_groups_it_holds_need() {
    let mut app = app_with_dock();
    jackdaw::init_layout(app.world_mut());
    app.world_mut().trigger(WorkspaceChanged {
        old: Some("layout".to_string()),
        new: "level_design".to_string(),
    });
    for _ in 0..3 {
        app.update();
    }
    let viewport = group(&app, "center");
    let (row, _) = view(&app).split_of(viewport).expect("the top row");
    let (quad, _) = view(&app).split_of(row).expect("the column of viewports");
    let dock = host(&mut app);
    let mut minimum = |node: DockNodeId| {
        app.world_mut()
            .query::<(&Pane, &DockNodeBinding)>()
            .iter(app.world())
            .find(|(_, binding)| binding.dock == dock && binding.node == node)
            .map(|(pane, _)| pane.min_size)
            .expect("a pane")
    };

    assert_eq!(minimum(viewport), MIN_GROUP_SIZE);
    assert_eq!(minimum(row), MIN_GROUP_SIZE, "two groups side by side");
    assert_eq!(
        minimum(quad),
        2.0 * MIN_GROUP_SIZE + 5.0,
        "two groups and a handle across"
    );
}

/// The share of its split `node` has, and the sum of that split's sizes.
fn node_share(app: &App, node: DockNodeId) -> (f32, f32) {
    let tree = app.world().resource::<LiveDock>().tree();
    let split = tree.parent_of(node).expect("a split");
    let children = (tree.node(split))
        .and_then(|node| node.as_split())
        .expect("a split")
        .children();
    let total: f32 = children.iter().map(|child| child.size).sum();
    let own = (children.iter())
        .find(|child| child.node == node)
        .expect("the node")
        .size;
    (own / total, total)
}

/// The share of its split the group `area` has, and the sum of that split's
/// sizes.
fn share_of(app: &App, area: &str) -> (f32, f32) {
    node_share(app, group(app, area))
}

/// The share of its row the column holding the group `area` has.
fn column_share_of(app: &App, area: &str) -> (f32, f32) {
    let column = (app.world().resource::<LiveDock>().tree())
        .parent_of(group(app, area))
        .expect("a column");
    node_share(app, column)
}

/// The primary window's logical size.
fn window_size(app: &mut App) -> Vec2 {
    let window = app
        .world_mut()
        .query_filtered::<&Window, With<PrimaryWindow>>()
        .single(app.world())
        .expect("a primary window");
    Vec2::new(window.width(), window.height())
}

/// Ask `window.resize_panel` to give the panel of `area` `pixels` along
/// `dimension`, "width" or "height".
fn resize_panel(app: &mut App, area: &str, dimension: &'static str, pixels: f64) {
    let result = app
        .world_mut()
        .operator("window.resize_panel")
        .param("window_id", area.to_string())
        .param(dimension, pixels)
        .call()
        .expect("window.resize_panel dispatches");
    assert_eq!(result, OperatorResult::Finished);
}

#[test]
fn resizing_a_panel_takes_the_space_from_its_neighbor_only() {
    let mut app = util::editor_test_app();
    jackdaw::init_layout(app.world_mut());
    let height = window_size(&mut app).y;
    let (viewport, _) = share_of(&app, "center");
    let (sidebar, _) = column_share_of(&app, "left");

    resize_panel(&mut app, "left", "height", 300.0);
    let (outliner, total) = share_of(&app, "left");
    assert!((outliner - 300.0 / height).abs() < 0.01, "{outliner}");
    let (inspector, total_after) = share_of(&app, "right_sidebar");
    assert!(
        (outliner + inspector - 1.0).abs() < 1e-5,
        "the inspector took the rest: {inspector}"
    );
    assert!(
        (total_after - total).abs() < 1e-4,
        "{total} became {total_after}"
    );
    let (viewport_after, _) = share_of(&app, "center");
    let (sidebar_after, _) = column_share_of(&app, "left");
    assert!((viewport_after - viewport).abs() < 1e-5, "{viewport_after}");
    assert!((sidebar_after - sidebar).abs() < 1e-5, "{sidebar_after}");
}

#[test]
fn widening_a_panel_in_a_column_widens_its_column() {
    let mut app = util::editor_test_app();
    jackdaw::init_layout(app.world_mut());
    let width = window_size(&mut app).x;
    let (outliner, _) = share_of(&app, "left");
    let (_, total) = column_share_of(&app, "right_sidebar");

    resize_panel(&mut app, "right_sidebar", "width", 400.0);
    let (sidebar, total_after) = column_share_of(&app, "right_sidebar");
    assert!((sidebar - 400.0 / width).abs() < 0.01, "{sidebar}");
    assert!(
        (total_after - total).abs() < 1e-4,
        "{total} became {total_after}"
    );
    let (outliner_after, _) = share_of(&app, "left");
    assert!(
        (outliner_after - outliner).abs() < 1e-5,
        "{outliner} became {outliner_after}"
    );
    assert_eq!(
        column_share_of(&app, "left").0,
        sidebar,
        "the outliner shares the column"
    );
}

/// A saved dock whose tree names a root it does not hold.
fn unreadable_dock() -> serde_json::Value {
    serde_json::json!({
        "version": SavedDock::VERSION,
        "tree": { "nodes": {}, "root": 4242, "next_node": 1, "next_tab": 0 },
        "areas": {}
    })
}

/// The record the registry saves for `workspace`'s dock.
fn saved_record(app: &App, workspace: &str) -> Option<serde_json::Value> {
    let persist = WorkspacesPersist::from_registry(app.world().resource::<WorkspaceRegistry>())
        .expect("the workspaces serialize");
    (persist.workspaces.into_iter())
        .find(|persisted| persisted.id == workspace)
        .and_then(|persisted| persisted.dock)
}

/// A project whose saved layout holds `level_design` with `dock` as its
/// dock, active.
fn project_with_level_design(app: &mut App, dock: serde_json::Value) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().expect("tempdir");
    let persist = WorkspacesPersist {
        active: Some("level_design".to_string()),
        workspaces: vec![WorkspacePersist {
            id: "level_design".to_string(),
            name: "Level Design".to_string(),
            icon: None,
            accent_color: [1.0; 4],
            dock: Some(dock),
            tree: None,
        }],
    };
    let config = jackdaw::project::ProjectConfig {
        layout: Some(serde_json::to_value(&persist).expect("serializes")),
        ..default()
    };
    app.world_mut()
        .insert_resource(jackdaw::project::ProjectRoot {
            root: tmp.path().to_path_buf(),
            config,
        });
    tmp
}

#[test]
fn a_workspace_whose_saved_layout_cannot_be_read_opens_with_its_built_in_one() {
    let mut app = app_with_dock();
    jackdaw::init_layout(app.world_mut());
    app.update();
    let persist = WorkspacesPersist {
        active: Some("layout".to_string()),
        workspaces: vec![WorkspacePersist {
            id: "level_design".to_string(),
            name: "Level Design".to_string(),
            icon: None,
            accent_color: [1.0; 4],
            dock: Some(unreadable_dock()),
            tree: None,
        }],
    };
    persist.apply_to_registry(&mut app.world_mut().resource_mut::<WorkspaceRegistry>());

    app.world_mut().trigger(WorkspaceChanged {
        old: Some("layout".to_string()),
        new: "level_design".to_string(),
    });
    app.update();
    assert_eq!(
        app.world()
            .resource::<WorkspaceRegistry>()
            .active
            .as_deref(),
        Some("level_design")
    );
    assert!(
        view(&app)
            .find_group("split.jackdaw.viewport.qv_top")
            .is_some()
    );

    app.world_mut().trigger(WorkspaceChanged {
        old: Some("level_design".to_string()),
        new: "layout".to_string(),
    });
    app.update();
    let saved = saved_record(&app, "level_design").expect("a saved dock");
    assert_ne!(saved, unreadable_dock());
    SavedDock::read(&saved).expect("the layout shown is saved");
}

/// The project settings `app` wrote to disk.
fn written_settings(app: &App) -> serde_json::Value {
    let root = &app.world().resource::<jackdaw::project::ProjectRoot>().root;
    let text = std::fs::read_to_string(root.join(".jackdaw").join("project.json"))
        .expect("the project settings");
    serde_json::from_str(&text).expect("readable settings")
}

/// A dock written by a later editor is copied with the whole layout to
/// `layout_backup`, the workspace shows its built-in layout, and saves
/// write the layout on screen.
#[test]
fn a_layout_saved_by_a_later_editor_is_backed_up() {
    let mut app = app_with_dock();
    let mut newer = unreadable_dock();
    newer["version"] = serde_json::json!(SavedDock::VERSION + 1);
    newer["shape"] = serde_json::json!("unknown to this editor");
    let _project = project_with_level_design(&mut app, newer.clone());
    let original = (app.world().resource::<jackdaw::project::ProjectRoot>())
        .config
        .layout
        .clone()
        .expect("a saved layout");
    jackdaw::init_layout(app.world_mut());
    app.update();

    assert!(
        view(&app)
            .find_group("split.jackdaw.viewport.qv_top")
            .is_some(),
        "the built-in layout is shown"
    );
    jackdaw::scene_io::save_layout_to_project(app.world_mut());
    let settings = written_settings(&app);
    assert_eq!(
        serde_json::to_string(&settings["layout_backup"]).expect("serializes"),
        serde_json::to_string(&original).expect("serializes")
    );
    let saved = saved_record(&app, "level_design").expect("a saved dock");
    assert_ne!(saved, newer);
    SavedDock::read(&saved).expect("the layout shown is saved");

    jackdaw_panels::dock::open_window(app.world_mut(), FIRST).expect("a tab");
    jackdaw::scene_io::save_layout_to_project(app.world_mut());
    assert_eq!(written_settings(&app)["layout_backup"], original);
}

/// Make the dock fill the window, as the editor layout does.
pub(crate) fn fill_window(app: &mut App) {
    let dock = host(app);
    let mut node = app
        .world_mut()
        .get_mut::<Node>(dock)
        .expect("the dock's node");
    node.width = percent(100);
    node.height = percent(100);
}

/// The group entity Bevy's dock built for `leaf`.
pub(crate) fn group_entity(app: &mut App, leaf: DockNodeId) -> Entity {
    let dock = host(app);
    let world = app.world_mut();
    world
        .query_filtered::<(Entity, &DockNodeBinding), Without<SplitPane>>()
        .iter(world)
        .find(|(_, binding)| binding.dock == dock && binding.node == leaf)
        .map(|(entity, _)| entity)
        .expect("the group's entity")
}

/// The only split handle of the editor dock.
fn only_handle(app: &mut App) -> Entity {
    let world = app.world_mut();
    let handles: Vec<Entity> = world
        .query_filtered::<Entity, With<SplitPaneHandle>>()
        .iter(world)
        .collect();
    assert_eq!(handles.len(), 1, "one split");
    handles[0]
}

fn width(app: &App, entity: Entity) -> f32 {
    let computed = app.world().get::<ComputedNode>(entity).expect("laid out");
    computed.size().x * computed.inverse_scale_factor()
}

fn top_edge(app: &App, entity: Entity) -> f32 {
    let world = app.world();
    let computed = world.get::<ComputedNode>(entity).expect("a laid out node");
    let transform = world
        .get::<UiGlobalTransform>(entity)
        .expect("a placed node");
    transform.translation.y - computed.size().y / 2.0
}

fn close_to(actual: f32, expected: f32) -> bool {
    (actual - expected).abs() < 0.5
}

#[test]
fn neighboring_groups_are_apart_by_a_gap_their_split_handle_fills() {
    let mut app = app_with_dock();
    two_groups(&mut app);
    for _ in 0..2 {
        app.update();
    }
    let leaf = group(&app, "left");
    let left = group_entity(&mut app, leaf);
    let leaf = group(&app, "center");
    let center = group_entity(&mut app, leaf);
    let handle = only_handle(&mut app);
    let dock = host(&mut app);

    let gap = left_edge(&app, center) - right_edge(&app, left);
    assert!(
        close_to(gap, SPLIT_HANDLE_SIZE),
        "the groups are {gap} apart"
    );
    assert!(close_to(left_edge(&app, handle), right_edge(&app, left)));
    assert!(close_to(right_edge(&app, handle), left_edge(&app, center)));

    let inset = left_edge(&app, left) - left_edge(&app, dock);
    assert!(close_to(inset, PANE_GAP), "the dock's edge is {inset} away");
    let inset = top_edge(&app, left) - top_edge(&app, dock);
    assert!(close_to(inset, PANE_GAP), "the dock's top is {inset} away");
}

#[test]
fn groups_are_rounded_on_the_themed_pane_background_under_a_borderless_strip() {
    let mut app = app_with_dock();
    two_groups(&mut app);
    let leaf = group(&app, "center");
    let center = group_entity(&mut app, leaf);
    let world = app.world();
    assert!(
        world
            .get::<ThemeBackgroundColor>(center)
            .is_some_and(|background| background.0 == bevy::feathers::tokens::PANE_BODY_BG)
    );
    let node = world.get::<Node>(center).expect("a node");
    assert_eq!(node.border_radius, BorderRadius::all(CORNER_RADIUS_LG));
    assert_eq!(
        node.overflow,
        Overflow::clip(),
        "content stays in the group"
    );

    let leaf = group(&app, "center");
    let button = add_button(&mut app, leaf);
    let strip = tab_strip(&mut app, button);
    let strip = app.world().get::<Node>(strip).expect("a node");
    assert_eq!(strip.border_radius, BorderRadius::top(CORNER_RADIUS_LG));
    assert_eq!(strip.border.bottom, Val::Px(0.0));
}

#[test]
fn a_groups_tabs_sit_between_its_pane_menu_and_add_buttons() {
    let mut app = app_with_dock();
    two_groups(&mut app);
    fill_window(&mut app);
    for _ in 0..2 {
        app.update();
    }
    let leaf = group(&app, "center");
    let menu_button = pane_menu_button(&mut app, leaf);
    let add = add_button(&mut app, leaf);
    let strip = tab_strip(&mut app, add);
    let headers: Vec<Entity> = app
        .world()
        .get::<Children>(strip)
        .expect("tab headers")
        .iter()
        .filter(|child| app.world().entity(*child).contains::<DockTabBinding>())
        .collect();
    assert_eq!(headers.len(), 2);
    let (first_left, menu_right) = (left_edge(&app, headers[0]), right_edge(&app, menu_button));
    assert!(first_left >= menu_right, "{first_left} < {menu_right}");
    let (last_right, add_left) = (right_edge(&app, headers[1]), left_edge(&app, add));
    assert!(last_right <= add_left, "{last_right} > {add_left}");
}

/// The pane menu button of the group `leaf`.
fn pane_menu_button(app: &mut App, leaf: DockNodeId) -> Entity {
    let group = group_entity(app, leaf);
    let world = app.world_mut();
    world
        .query::<(Entity, &PaneMenuButton)>()
        .iter(world)
        .find(|(_, button)| button.group == group)
        .map(|(entity, _)| entity)
        .expect("the group's pane menu button")
}

/// A pane menu's items in menu order, `None` for a divider, with whether
/// each is enabled.
fn pane_entries(app: &App, popup: Entity) -> Vec<Option<(PaneMenuItem, bool)>> {
    let world = app.world();
    let Some(children) = world.get::<Children>(popup) else {
        return Vec::new();
    };
    children
        .iter()
        .filter_map(|child| {
            let entity = world.entity(child);
            if let Some(item) = entity.get::<PaneMenuItem>() {
                Some(Some((*item, !entity.contains::<InteractionDisabled>())))
            } else if entity.contains::<FeathersMenuDivider>() {
                Some(None)
            } else {
                None
            }
        })
        .collect()
}

fn pane_item(app: &App, popup: Entity, wanted: PaneMenuItem) -> Entity {
    let world = app.world();
    world
        .get::<Children>(popup)
        .expect("menu items")
        .iter()
        .find(|child| world.get::<PaneMenuItem>(*child) == Some(&wanted))
        .expect("the menu item")
}

#[test]
fn the_pane_menu_offers_the_front_tab_and_closes_it() {
    let mut app = app_with_dock();
    let [_, second, document] = two_groups(&mut app);
    assert!(jackdaw_panels::dock::activate(app.world_mut(), document));
    app.update();
    let leaf = group(&app, "center");
    let button = pane_menu_button(&mut app, leaf);
    let popup = popup_of(&app, button);
    click(&mut app, button);
    assert!(is_open(&app, popup), "the click opened the menu");
    assert_eq!(
        pane_entries(&app, popup),
        [
            Some((PaneMenuItem::CloseTab(document), true)),
            Some((PaneMenuItem::CloseOtherTabs(document), true)),
            None,
            Some((
                PaneMenuItem::MoveToNewGroup(document, DockEdge::Right),
                true
            )),
            Some((
                PaneMenuItem::MoveToNewGroup(document, DockEdge::Bottom),
                true
            )),
            None,
            Some((PaneMenuItem::ResetLayout, true)),
        ]
    );

    let item = pane_item(&app, popup, PaneMenuItem::CloseTab(document));
    click(&mut app, item);
    let dock = view(&app);
    assert_eq!(dock.tabs_of(DOCUMENT).count(), 0, "the front tab closed");
    assert_eq!(dock.group_tabs(second), [second]);
    assert!(!is_open(&app, popup), "the choice closed the menu");
    assert_eq!(app.world().resource::<InputFocus>().get(), None);
}

#[test]
fn close_other_tabs_leaves_only_the_front_tab_and_then_is_disabled() {
    let mut app = app_with_dock();
    let [first, second, _] = two_groups(&mut app);
    jackdaw_panels::dock::open_in_group(app.world_mut(), second, FIRST).expect("a tab");
    assert!(jackdaw_panels::dock::activate(app.world_mut(), second));
    app.update();
    let leaf = group(&app, "center");
    let button = pane_menu_button(&mut app, leaf);
    let popup = popup_of(&app, button);
    click(&mut app, button);
    let item = pane_item(&app, popup, PaneMenuItem::CloseOtherTabs(second));

    click(&mut app, item);
    let dock = view(&app);
    assert_eq!(dock.group_tabs(second), [second]);
    assert_eq!(dock.tabs_of(DOCUMENT).count(), 0);
    assert_eq!(dock.group_tabs(first), [first], "other groups are kept");

    click(&mut app, button);
    let entries = pane_entries(&app, popup);
    assert!(entries.contains(&Some((PaneMenuItem::CloseOtherTabs(second), false))));
    assert!(entries.contains(&Some((
        PaneMenuItem::MoveToNewGroup(second, DockEdge::Right),
        false
    ))));
}

/// Drag `handle` along x by `distance` with the primary button, as the
/// pointer does, and run two frames.
fn drag_handle(app: &mut App, handle: Entity, distance: f32) {
    let pointer = pointer(app);
    let hit = HitData::new(Entity::PLACEHOLDER, 0.0, None, None);
    let distance = Vec2::new(distance, 0.0);
    let world = app.world_mut();
    world.trigger(PointerDragStart {
        entity: handle,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        hit,
    });
    world.trigger(PointerDrag {
        entity: handle,
        pointer: pointer.clone(),
        button: PointerButton::Primary,
        distance,
        delta: distance,
    });
    world.trigger(PointerDragEnd {
        entity: handle,
        pointer,
        button: PointerButton::Primary,
        distance,
    });
    world.flush();
    for _ in 0..2 {
        app.update();
    }
}

#[test]
fn dragging_a_split_handle_resizes_its_groups_down_to_the_minimum() {
    let mut app = app_with_dock();
    let [first, _, _] = two_groups(&mut app);
    fill_window(&mut app);
    for _ in 0..2 {
        app.update();
    }
    let leaf = group(&app, "left");
    let left = group_entity(&mut app, leaf);
    let handle = only_handle(&mut app);
    let before = width(&app, left);

    drag_handle(&mut app, handle, -100.0);
    let after = width(&app, left);
    assert!(close_to(after, before - 100.0), "{before} became {after}");
    let share = view(&app).group_share(first).expect("a share");
    assert!(share < 0.5, "the live dock took the new size: {share}");

    drag_handle(&mut app, handle, -10_000.0);
    let narrowest = width(&app, left);
    assert!(
        close_to(narrowest, MIN_GROUP_SIZE),
        "the group stopped at {narrowest}"
    );
}

/// The rect `entity` covers on screen: left, top, right and bottom.
fn rect(app: &App, entity: Entity) -> [f32; 4] {
    [
        left_edge(app, entity),
        top_edge(app, entity),
        right_edge(app, entity),
        top_edge(app, entity)
            + app
                .world()
                .get::<ComputedNode>(entity)
                .expect("laid out")
                .size()
                .y,
    ]
}

fn overlap(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

#[test]
fn a_tab_in_a_group_at_the_minimum_width_keeps_its_close_button_clear_of_the_header_buttons() {
    let mut app = app_with_dock();
    let layout = DockLayout::row([
        (0.01, LayoutGroup::new("left", [FIRST]).persistent().into()),
        (
            0.99,
            LayoutGroup::new("center", [SECOND]).persistent().into(),
        ),
    ]);
    let tabs = jackdaw_panels::dock::set_layout(app.world_mut(), &layout).expect("a layout");
    fill_window(&mut app);
    for _ in 0..3 {
        app.update();
    }
    let leaf = group(&app, "left");
    let left = group_entity(&mut app, leaf);
    let narrowest = width(&app, left);
    assert!(
        close_to(narrowest, MIN_GROUP_SIZE),
        "the group is {narrowest} wide"
    );

    let close = app
        .world_mut()
        .query::<(Entity, &DockTabClose)>()
        .iter(app.world())
        .find(|(_, close)| close.0 == tabs[0])
        .map(|(entity, _)| entity)
        .expect("the tab's close button");
    let close = rect(&app, close);
    let menu_button = pane_menu_button(&mut app, leaf);
    let add = add_button(&mut app, leaf);
    assert!(
        !overlap(close, rect(&app, menu_button)),
        "{close:?} under the pane menu button"
    );
    assert!(
        !overlap(close, rect(&app, add)),
        "{close:?} under the add button"
    );
    assert!(
        close[2] <= right_edge(&app, left),
        "the close button is inside the group"
    );
}

/// The content entity Bevy's dock keeps for `tab`.
fn content_of(app: &mut App, tab: PanelTab) -> Entity {
    let id = bevy::ui_widgets::DockTabId::from(tab);
    let world = app.world_mut();
    world
        .query::<(Entity, &DockPanelContent)>()
        .iter(world)
        .find(|(_, content)| content.tab == id)
        .map(|(entity, _)| entity)
        .expect("the tab's content")
}

/// Choose "Move to new group" toward `edge` from the center group's pane
/// menu for its front tab, the document, and check where it went.
fn move_document_from_the_menu(edge: DockEdge, orientation: ControlOrientation) {
    let mut app = app_with_dock();
    let [_, second, document] = two_groups(&mut app);
    assert!(jackdaw_panels::dock::activate(app.world_mut(), document));
    app.update();
    let content = content_of(&mut app, document);
    let center = group(&app, "center");
    let button = pane_menu_button(&mut app, center);
    let popup = popup_of(&app, button);
    click(&mut app, button);
    let item = pane_item(&app, popup, PaneMenuItem::MoveToNewGroup(document, edge));

    click(&mut app, item);
    let dock = view(&app);
    assert_eq!(
        dock.group_tabs(document),
        [document],
        "alone in a new group"
    );
    assert_eq!(dock.group_tabs(second), [second]);
    let tree = app.world().resource::<LiveDock>().tree();
    let moved = tree
        .find_leaf_for_tab(document.into())
        .expect("the new group");
    let (split, along) = dock.split_of(moved).expect("a split");
    assert_eq!(along, orientation);
    let children: Vec<DockNodeId> = (tree.node(split))
        .and_then(|node| node.as_split())
        .expect("a split")
        .children()
        .iter()
        .map(|child| child.node)
        .collect();
    let at = |node| children.iter().position(|child| *child == node);
    assert_eq!(
        at(moved),
        at(center).map(|index| index + 1),
        "{edge:?} of the group"
    );
    assert_eq!(
        content_of(&mut app, document),
        content,
        "the content is kept"
    );

    let button = pane_menu_button(&mut app, moved);
    let popup = popup_of(&app, button);
    click(&mut app, button);
    let entries = pane_entries(&app, popup);
    for edge in [DockEdge::Right, DockEdge::Bottom] {
        assert!(entries.contains(&Some((PaneMenuItem::MoveToNewGroup(document, edge), false))));
    }
}

#[test]
fn move_to_new_group_right_puts_the_tab_in_a_group_beside_its_own() {
    move_document_from_the_menu(DockEdge::Right, ControlOrientation::Horizontal);
}

#[test]
fn move_to_new_group_below_puts_the_tab_in_a_group_under_its_own() {
    move_document_from_the_menu(DockEdge::Bottom, ControlOrientation::Vertical);
}

#[test]
fn reset_layout_from_the_pane_menu_restores_the_built_in_layout() {
    let mut app = app_with_dock();
    jackdaw::init_layout(app.world_mut());
    for _ in 0..2 {
        app.update();
    }
    let built_in = view(&app).describe_groups();
    two_groups(&mut app);
    assert_ne!(view(&app).describe_groups(), built_in);

    let center = group(&app, "center");
    let button = pane_menu_button(&mut app, center);
    let popup = popup_of(&app, button);
    click(&mut app, button);
    let item = pane_item(&app, popup, PaneMenuItem::ResetLayout);
    click(&mut app, item);
    assert_eq!(view(&app).describe_groups(), built_in);
}

#[test]
fn moving_a_tab_to_a_new_group_is_refused_for_an_unknown_edge_or_a_lone_tab() {
    let mut app = app_with_dock();
    let [first, second, _] = two_groups(&mut app);
    let move_tab = |app: &mut App, tab: PanelTab, edge: &str| {
        app.world_mut()
            .operator("dock.move_tab_to_new_group")
            .param("tab_id", tab.to_int().expect("an integer id"))
            .param("edge", edge.to_string())
            .call()
            .expect("dock.move_tab_to_new_group dispatches")
    };
    let before = app.world().resource::<LiveDock>().clone();
    assert_eq!(
        move_tab(&mut app, second, "sideways"),
        OperatorResult::Cancelled
    );
    assert_eq!(
        move_tab(&mut app, first, "right"),
        OperatorResult::Cancelled
    );
    app.update();
    assert_eq!(*app.world().resource::<LiveDock>(), before);
}

#[test]
fn a_panel_with_no_split_along_the_asked_dimension_is_not_resized() {
    let mut app = util::editor_test_app();
    jackdaw::init_layout(app.world_mut());
    let switched = app
        .world_mut()
        .operator("workspace.switch")
        .param("name", "2D".to_string())
        .call()
        .expect("workspace.switch dispatches");
    assert_eq!(switched, OperatorResult::Finished);
    app.update();
    let (before, _) = share_of(&app, "left");

    let result = app
        .world_mut()
        .operator("window.resize_panel")
        .param("window_id", "left".to_string())
        .param("height", 300.0)
        .call()
        .expect("window.resize_panel dispatches");

    assert_eq!(result, OperatorResult::Cancelled);
    let (after, _) = share_of(&app, "left");
    assert!((before - after).abs() < 1e-6, "{before} -> {after}");
}
