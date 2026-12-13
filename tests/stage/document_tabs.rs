//! The scene tabs in the title bar driven the way the user drives them: a
//! click on a tab, its close button, a middle click and the add button, the
//! unsaved marker, and a bar full of tabs.

use crate::util::{self, OperatorResultExt as _};

use bevy::camera::{NormalizedRenderTarget, RenderTarget};
use bevy::feathers::controls::FeathersTab;
use bevy::picking::{
    backend::HitData,
    events::{Pointer, PointerClick, PointerPress, PointerRelease},
    pointer::{Location, PointerButton, PointerId},
};
use bevy::prelude::*;
use bevy::ui::{ComputedNode, Selected, UiGlobalTransform};
use bevy::ui_widgets::SelectedTab;
use bevy::window::{PrimaryWindow, WindowRef};
use jackdaw::project::{ProjectConfig, ProjectRoot};
use jackdaw::scenes::Scenes;
use jackdaw::scenes::ui::{
    SceneTabAddButton, SceneTabAddSlot, SceneTabCloseButton, SceneTabDirtyDot, SceneTabIndex,
    SceneTabList, SceneTabStrip,
};
use jackdaw::workspace_dropdown::WorkspaceDropdownTrigger;
use jackdaw_api::prelude::*;
use jackdaw_api_internal::operator::{CallOperatorSettings, ExecutionContext};
use jackdaw_feathers::icons::IconFont;

const BAR_WIDTH: f32 = 1000.0;
const BAR_HEIGHT: f32 = 36.0;

/// An editor with the title bar laid out across a window-wide row, and a
/// project to save into.
fn editor() -> (App, tempfile::TempDir) {
    let dir = tempfile::Builder::new()
        .prefix("jackdaw-document-tabs-")
        .tempdir()
        .expect("temp dir");
    std::fs::create_dir_all(dir.path().join("assets")).expect("an assets dir");
    let mut app = util::editor_test_app();
    app.world_mut().insert_resource(ProjectRoot::new(
        dir.path().to_path_buf(),
        ProjectConfig::default(),
    ));
    let icon_font = app.world().resource::<IconFont>().0.clone();
    app.world_mut().spawn((
        Node {
            width: px(BAR_WIDTH),
            height: px(BAR_HEIGHT),
            ..default()
        },
        children![jackdaw::layout::window_title_bar_content(
            icon_font,
            Handle::default()
        )],
    ));
    settle(&mut app);
    (app, dir)
}

fn settle(app: &mut App) {
    for _ in 0..3 {
        app.update();
    }
}

fn new_scene(app: &mut App) {
    app.world_mut()
        .operator("scene.new")
        .call()
        .expect("scene.new dispatches")
        .assert_finished();
    settle(app);
}

/// Open new scenes until `count` are open.
fn open_scenes(app: &mut App, count: usize) {
    while tab_count(app) < count {
        new_scene(app);
    }
    assert_eq!(tab_count(app), count);
}

fn active(app: &App) -> usize {
    app.world().resource::<Scenes>().active
}

fn tab_count(app: &App) -> usize {
    app.world().resource::<Scenes>().tabs.len()
}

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

/// Press, click and release `button` on `entity`, as the pointer does, and
/// let the editor settle.
fn click_with(app: &mut App, entity: Entity, button: PointerButton) {
    let pointer = pointer(app);
    let hit = HitData::new(Entity::PLACEHOLDER, 0.0, None, None);
    let world = app.world_mut();
    world.trigger(PointerPress {
        entity,
        pointer: pointer.clone(),
        button,
        hit: hit.clone(),
        count: 1,
    });
    world.flush();
    world.trigger(PointerClick {
        entity,
        pointer: pointer.clone(),
        button,
        hit: hit.clone(),
        duration: core::time::Duration::ZERO,
        count: 1,
    });
    world.flush();
    world.trigger(PointerRelease {
        entity,
        pointer,
        button,
        hit,
    });
    settle(app);
}

fn click(app: &mut App, entity: Entity) {
    click_with(app, entity, PointerButton::Primary);
}

fn list(app: &mut App) -> Entity {
    app.world_mut()
        .query_filtered::<Entity, With<SceneTabList>>()
        .single(app.world())
        .expect("one scene tab list")
}

fn tab(app: &mut App, index: usize) -> Entity {
    app.world_mut()
        .query::<(Entity, &SceneTabIndex)>()
        .iter(app.world())
        .find(|(_, tab)| tab.0 == index)
        .map(|(entity, _)| entity)
        .expect("the scene's tab")
}

fn close_button(app: &mut App, index: usize) -> Entity {
    app.world_mut()
        .query::<(Entity, &SceneTabCloseButton)>()
        .iter(app.world())
        .find(|(_, close)| close.0 == index)
        .map(|(entity, _)| entity)
        .expect("the tab's close button")
}

fn single<T: Component>(app: &mut App) -> Entity {
    app.world_mut()
        .query_filtered::<Entity, With<T>>()
        .single(app.world())
        .expect("one entity")
}

fn left_edge(app: &App, entity: Entity) -> f32 {
    let world = app.world();
    let computed = world.get::<ComputedNode>(entity).expect("a laid out node");
    let transform = world
        .get::<UiGlobalTransform>(entity)
        .expect("a placed node");
    (transform.translation.x - computed.size().x / 2.0) * computed.inverse_scale_factor()
}

fn right_edge(app: &App, entity: Entity) -> f32 {
    let world = app.world();
    let computed = world.get::<ComputedNode>(entity).expect("a laid out node");
    let transform = world
        .get::<UiGlobalTransform>(entity)
        .expect("a placed node");
    (transform.translation.x + computed.size().x / 2.0) * computed.inverse_scale_factor()
}

#[test]
fn each_open_scene_has_a_feathers_tab_and_the_front_one_is_selected() {
    let (mut app, _dir) = editor();
    open_scenes(&mut app, 2);
    let list = list(&mut app);
    let tabs: Vec<Entity> = (0..tab_count(&app)).map(|i| tab(&mut app, i)).collect();
    assert_eq!(tabs.len(), 2);
    for tab in &tabs {
        assert!(app.world().entity(*tab).contains::<FeathersTab>());
        assert_eq!(
            app.world().get::<ChildOf>(*tab).map(ChildOf::parent),
            Some(list)
        );
    }
    let front = tabs[active(&app)];
    assert_eq!(
        app.world().get::<SelectedTab>(list).and_then(|tab| tab.0),
        Some(front)
    );
    assert!(app.world().entity(front).contains::<Selected>());
}

#[test]
fn clicking_a_scene_tab_brings_its_scene_forward() {
    let (mut app, _dir) = editor();
    open_scenes(&mut app, 2);
    assert_eq!(active(&app), 1);

    let first = tab(&mut app, 0);
    click(&mut app, first);

    assert_eq!(active(&app), 0);
    let list = list(&mut app);
    assert_eq!(
        app.world().get::<SelectedTab>(list).and_then(|tab| tab.0),
        Some(first)
    );
}

#[test]
fn a_tabs_close_button_closes_that_scene_and_leaves_the_front_one() {
    let (mut app, _dir) = editor();
    open_scenes(&mut app, 3);
    assert_eq!(active(&app), 2);
    let front_id = app.world().resource::<Scenes>().tabs[2].id;
    let closed_id = app.world().resource::<Scenes>().tabs[0].id;

    let close = close_button(&mut app, 0);
    let owner = tab(&mut app, 0);
    assert_eq!(
        app.world().get::<ChildOf>(close).map(ChildOf::parent),
        Some(owner),
        "the close button sits on the tab, outside the caption a narrow tab clips"
    );
    click(&mut app, close);

    let scenes = app.world().resource::<Scenes>();
    assert_eq!(scenes.tabs.len(), 2);
    assert!(scenes.tabs.iter().all(|tab| tab.id != closed_id));
    assert_eq!(scenes.tabs[scenes.active].id, front_id);
}

#[test]
fn a_middle_click_on_a_tab_closes_that_scene() {
    let (mut app, _dir) = editor();
    open_scenes(&mut app, 2);
    let closed_id = app.world().resource::<Scenes>().tabs[0].id;

    let first = tab(&mut app, 0);
    click_with(&mut app, first, PointerButton::Middle);

    let scenes = app.world().resource::<Scenes>();
    assert_eq!(scenes.tabs.len(), 1);
    assert!(scenes.tabs.iter().all(|tab| tab.id != closed_id));
}

#[test]
fn the_add_button_opens_a_scene_and_sits_right_after_the_last_tab() {
    let (mut app, _dir) = editor();
    open_scenes(&mut app, 1);
    let before = tab_count(&app);

    let add = single::<SceneTabAddButton>(&mut app);
    click(&mut app, add);
    settle(&mut app);

    assert_eq!(tab_count(&app), before + 1);
    assert_eq!(active(&app), before);
    let last = tab(&mut app, before);
    let slot = single::<SceneTabAddSlot>(&mut app);
    assert!(
        right_edge(&app, last) - left_edge(&app, last) > 1.0,
        "the tab is laid out"
    );
    assert!(
        right_edge(&app, slot) - left_edge(&app, slot) > 1.0,
        "the button is laid out"
    );
    let gap = left_edge(&app, slot) - right_edge(&app, last);
    assert!(
        gap.abs() < 1.0,
        "the add button is {gap} px from the last tab"
    );
}

fn marker_shown(app: &mut App, index: usize) -> bool {
    app.world_mut()
        .query::<(&SceneTabDirtyDot, &Node)>()
        .iter(app.world())
        .find(|(marker, _)| marker.0 == index)
        .is_some_and(|(_, node)| node.display != Display::None)
}

#[test]
fn the_unsaved_marker_shows_after_an_edit_and_clears_on_save() {
    let (mut app, dir) = editor();
    open_scenes(&mut app, 1);
    let front = active(&app);
    assert!(!marker_shown(&mut app, front));

    app.world_mut()
        .operator("entity.add.cube")
        .settings(CallOperatorSettings {
            execution_context: ExecutionContext::Invoke,
            creates_history_entry: true,
        })
        .call()
        .expect("entity.add.cube dispatches")
        .assert_finished();
    settle(&mut app);
    assert!(
        marker_shown(&mut app, front),
        "an edit marks the tab unsaved"
    );

    let path = dir.path().join("assets/level.bsn");
    app.world_mut()
        .operator("scene.save")
        .param("path", path.to_string_lossy().into_owned())
        .call()
        .expect("scene.save dispatches")
        .assert_finished();
    jackdaw::scene_io::wait_for_saves(app.world_mut());
    settle(&mut app);
    assert!(!marker_shown(&mut app, front), "a save clears the marker");
}

#[test]
fn many_scene_tabs_stay_left_of_the_workspace_menu() {
    let (mut app, _dir) = editor();
    open_scenes(&mut app, 30);
    let strip = single::<SceneTabStrip>(&mut app);
    let list = list(&mut app);
    let menu = single::<WorkspaceDropdownTrigger>(&mut app);
    assert!(
        right_edge(&app, list) - left_edge(&app, list) > 100.0,
        "the tabs are laid out"
    );
    assert!(
        left_edge(&app, menu) > 100.0,
        "the workspace menu is laid out"
    );
    assert!(
        right_edge(&app, list) <= left_edge(&app, menu),
        "the tabs reach {} past the workspace menu at {}",
        right_edge(&app, list),
        left_edge(&app, menu)
    );
    assert!(right_edge(&app, strip) <= left_edge(&app, menu));
    assert!(right_edge(&app, menu) <= BAR_WIDTH + 0.5);
}
