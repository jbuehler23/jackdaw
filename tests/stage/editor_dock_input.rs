//! The editor dock driven the way the user drives it: changes Bevy's dock
//! UI sends, the close and add buttons, group minimums, panel resizing and
//! saved layouts that cannot be read.

use super::editor_dock::{DOCUMENT, FIRST, SECOND, app_with_dock};
use crate::util;

use bevy::camera::{NormalizedRenderTarget, RenderTarget};
use bevy::ecs::system::RunSystemOnce;
use bevy::picking::{
    backend::HitData,
    events::{Pointer, PointerClick, PointerPress},
    pointer::{Location, PointerButton, PointerId},
};
use bevy::prelude::*;
use bevy::ui_widgets::{
    DockChange, DockEdge, DockEdit, DockNodeBinding, DockNodeId, DockTabBinding, DockTree, Pane,
    SplitPane,
};
use bevy::window::{PrimaryWindow, WindowRef};
use jackdaw_api::prelude::*;
use jackdaw_panels::{
    AddWindowButton, DockLayout, DockTabClose, DockView, EditorDock, LayoutGroup, LiveDock,
    MIN_GROUP_SIZE, PanelTab, SavedDock, WorkspaceChanged, WorkspacePersist, WorkspaceRegistry,
    WorkspacesPersist,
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

/// The share of its split the group `area` has, and the sum of that split's
/// sizes.
fn share_of(app: &App, area: &str) -> (f32, f32) {
    let leaf = group(app, area);
    let tree = app.world().resource::<LiveDock>().tree();
    let split = tree.parent_of(leaf).expect("a split");
    let children = (tree.node(split))
        .and_then(|node| node.as_split())
        .expect("a split")
        .children();
    let total: f32 = children.iter().map(|child| child.size).sum();
    let own = (children.iter())
        .find(|child| child.node == leaf)
        .expect("the group")
        .size;
    (own / total, total)
}

#[test]
fn resizing_a_panel_takes_the_space_from_its_neighbor_only() {
    let mut app = util::editor_test_app();
    jackdaw::init_layout(app.world_mut());
    let width = app
        .world_mut()
        .query_filtered::<&Window, With<PrimaryWindow>>()
        .single(app.world())
        .expect("a primary window")
        .width();
    let resize = |app: &mut App, area: &str, pixels: f64| {
        let result = app
            .world_mut()
            .operator("window.resize_panel")
            .param("window_id", area.to_string())
            .param("width", pixels)
            .call()
            .expect("window.resize_panel dispatches");
        assert_eq!(result, OperatorResult::Finished);
    };

    resize(&mut app, "left", 300.0);
    let (left, total) = share_of(&app, "left");
    assert!((left - 300.0 / width).abs() < 0.01, "{left}");

    resize(&mut app, "right_sidebar", 400.0);
    let (left_after, total_after) = share_of(&app, "left");
    let (right, _) = share_of(&app, "right_sidebar");
    assert!(
        (left_after - left).abs() < 1e-5,
        "{left} became {left_after}"
    );
    assert!((right - 400.0 / width).abs() < 0.01, "{right}");
    assert!(
        (total_after - total).abs() < 1e-4,
        "{total} became {total_after}"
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
    assert_eq!(saved_record(&app, "level_design"), Some(unreadable_dock()));
}

#[test]
fn a_saved_layout_that_cannot_be_read_is_kept_until_the_layout_changes() {
    let mut app = app_with_dock();
    let _project = project_with_level_design(&mut app, unreadable_dock());
    jackdaw::init_layout(app.world_mut());
    app.update();

    assert!(
        view(&app)
            .find_group("split.jackdaw.viewport.qv_top")
            .is_some()
    );
    jackdaw::scene_io::save_layout_to_project(app.world_mut());
    assert_eq!(saved_record(&app, "level_design"), Some(unreadable_dock()));

    jackdaw_panels::dock::open_window(app.world_mut(), FIRST).expect("a tab");
    jackdaw::scene_io::save_layout_to_project(app.world_mut());
    assert_eq!(
        saved_record(&app, "level_design"),
        Some(unreadable_dock()),
        "a window the editor docks is not a change the user made"
    );

    let result = app
        .world_mut()
        .operator("window.open")
        .param("window_id", SECOND.to_string())
        .call()
        .expect("window.open dispatches");
    assert_eq!(result, OperatorResult::Finished);
    app.update();
    jackdaw::scene_io::save_layout_to_project(app.world_mut());
    assert_ne!(saved_record(&app, "level_design"), Some(unreadable_dock()));
}

#[test]
fn a_new_workspace_keeps_a_saved_layout_that_cannot_be_read() {
    let mut app = app_with_dock();
    let _project = project_with_level_design(&mut app, unreadable_dock());
    jackdaw::init_layout(app.world_mut());
    app.update();

    app.world_mut()
        .run_system_once(
            |mut registry: ResMut<WorkspaceRegistry>,
             dock: jackdaw_panels::Dock,
             mut commands: Commands| {
                jackdaw_panels::workspace_tabs::add_workspace(
                    &mut registry,
                    dock.view(),
                    &mut commands,
                );
            },
        )
        .expect("the system runs");
    app.update();
    jackdaw::scene_io::save_layout_to_project(app.world_mut());
    assert_ne!(
        app.world()
            .resource::<WorkspaceRegistry>()
            .active
            .as_deref(),
        Some("level_design")
    );
    assert_eq!(saved_record(&app, "level_design"), Some(unreadable_dock()));
}

#[test]
fn a_layout_saved_by_a_later_editor_is_never_written_over() {
    let mut app = app_with_dock();
    let mut newer = unreadable_dock();
    newer["version"] = serde_json::json!(SavedDock::VERSION + 1);
    newer["shape"] = serde_json::json!("unknown to this editor");
    let _project = project_with_level_design(&mut app, newer.clone());
    jackdaw::init_layout(app.world_mut());
    app.update();

    assert!(
        view(&app)
            .find_group("split.jackdaw.viewport.qv_top")
            .is_some(),
        "the built-in layout is shown"
    );
    jackdaw_panels::dock::open_window(app.world_mut(), FIRST).expect("a tab");
    jackdaw::scene_io::save_layout_to_project(app.world_mut());
    let saved = (app.world().resource::<jackdaw::project::ProjectRoot>())
        .config
        .layout
        .clone()
        .expect("a saved layout");
    let level_design = (saved["workspaces"].as_array().into_iter().flatten())
        .find(|workspace| workspace["id"] == "level_design")
        .expect("the level design workspace");
    assert_eq!(level_design["dock"], newer);
}
