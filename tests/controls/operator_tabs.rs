//! Tab lists whose tabs run an operator: choosing a tab runs it, choosing the
//! selected tab again runs it too, and a panel's list follows the state its
//! operator sets.

use crate::util;
use crate::util::OperatorResultExt as _;

use bevy::feathers::controls::{FeathersTab, FeathersTabList};
use bevy::prelude::*;
use bevy::ui::{Selected, UiGlobalTransform};
use bevy::ui_widgets::{SelectedTab, TabList, ValueChange};
use bevy::window::{PrimaryWindow, WindowResolution};
use jackdaw::test_input::SyntheticInput;
use jackdaw::view_modes::ViewModeSettings;
use jackdaw_api::prelude::*;
use jackdaw_api_internal::operator::{CallOperatorSettings, ExecutionContext};
use jackdaw_feathers::button::ButtonOperatorCall;
use jackdaw_scene_types::PropertyValue;

/// A parameterless operator whose whole effect is one bool, so the
/// assertions are about dispatch and not about what the operator does.
const TOGGLE_WIREFRAME: &str = "view.toggle_wireframe";

fn wireframe(app: &App) -> bool {
    app.world().resource::<ViewModeSettings>().wireframe
}

fn settle(app: &mut App) {
    for _ in 0..8 {
        app.update();
    }
}

fn click_on(app: &mut App, entity: Entity) {
    let transform = app
        .world()
        .get::<UiGlobalTransform>(entity)
        .expect("the tab is placed");
    let computed = app
        .world()
        .get::<ComputedNode>(entity)
        .expect("the tab is laid out");
    let at = transform.translation
        * computed.inverse_scale_factor()
        * app.world().resource::<UiScale>().0;
    jackdaw::boot_ops::run_op_clause(
        app.world_mut(),
        &format!("input.pointer x={} y={} action=click", at.x, at.y),
    )
    .expect("the clause dispatches")
    .assert_finished();
    for _ in 0..200 {
        app.update();
        if app.world().resource::<SyntheticInput>().is_idle() {
            break;
        }
    }
    settle(app);
}

/// A list of two wireframe tabs, the first selected.
fn wireframe_tabs(app: &mut App) -> (Entity, Entity) {
    {
        let mut windows = app
            .world_mut()
            .query_filtered::<&mut Window, With<PrimaryWindow>>();
        let mut window = windows
            .single_mut(app.world_mut())
            .expect("headless apps still have a primary window");
        window.resolution = WindowResolution::new(1600, 1000);
    }
    let root = app
        .world_mut()
        .spawn(Node {
            width: px(400.0),
            flex_direction: FlexDirection::Column,
            ..default()
        })
        .id();
    let list = app
        .world_mut()
        .spawn_scene(bsn! { @FeathersTabList })
        .expect("the tab list scene spawns")
        .insert(ChildOf(root))
        .id();
    let tab = |app: &mut App, label: &'static str| {
        app.world_mut()
            .spawn_scene(bsn! { @FeathersTab { @caption: bsn! { Text(label) } } })
            .expect("the tab scene spawns")
            .insert((ButtonOperatorCall::new(TOGGLE_WIREFRAME), ChildOf(list)))
            .id()
    };
    let first = tab(app, "First");
    let second = tab(app, "Second");
    app.world_mut()
        .entity_mut(list)
        .insert(SelectedTab(Some(first)));
    settle(app);
    (first, second)
}

/// Clicking the tab that is already selected still runs its operator, as a
/// button would, so a tab whose operator opens a window can reopen it.
#[test]
fn clicking_the_selected_tab_runs_its_operator() {
    let mut app = util::editor_test_app();
    let (first, _) = wireframe_tabs(&mut app);
    let before = wireframe(&app);

    click_on(&mut app, first);

    assert_eq!(
        wireframe(&app),
        !before,
        "the click on the selected tab ran its operator",
    );
}

/// Clicking another tab runs its operator once, not once for the choice and
/// again for the click.
#[test]
fn clicking_another_tab_runs_its_operator_once() {
    let mut app = util::editor_test_app();
    let (_, second) = wireframe_tabs(&mut app);
    let before = wireframe(&app);

    click_on(&mut app, second);

    assert_eq!(
        wireframe(&app),
        !before,
        "the click on the other tab ran its operator exactly once",
    );
}

fn editor_app() -> App {
    let mut app = util::editor_test_app();
    app.world_mut()
        .resource_mut::<NextState<jackdaw::AppState>>()
        .set(jackdaw::AppState::Editor);
    app.update();
    app
}

fn call(app: &mut App, id: &'static str, params: &[(&'static str, PropertyValue)]) {
    let mut call = app.world_mut().operator(id).settings(CallOperatorSettings {
        execution_context: ExecutionContext::Invoke,
        creates_history_entry: true,
    });
    for (key, value) in params {
        call = call.param(*key, value.clone());
    }
    let result = call.call().expect("the operator dispatched");
    assert_eq!(result, OperatorResult::Finished, "{id} did not finish");
}

/// The caption text of a tab, found anywhere beneath it.
fn tab_caption(app: &App, tab: Entity) -> Option<String> {
    if let Some(text) = app.world().get::<Text>(tab) {
        return Some(text.0.clone());
    }
    app.world()
        .get::<Children>(tab)?
        .iter()
        .find_map(|child| tab_caption(app, child))
}

/// Every tab list holding a tab captioned `caption`, with its tabs by caption.
fn lists_with(app: &mut App, caption: &str) -> Vec<(Entity, Vec<(String, Entity)>)> {
    let lists: Vec<(Entity, Vec<Entity>)> = app
        .world_mut()
        .query_filtered::<(Entity, &Children), With<TabList>>()
        .iter(app.world())
        .map(|(list, tabs)| (list, tabs.to_vec()))
        .collect();
    lists
        .into_iter()
        .map(|(list, tabs)| {
            let captions: Vec<(String, Entity)> = tabs
                .into_iter()
                .filter_map(|tab| tab_caption(app, tab).map(|caption| (caption, tab)))
                .collect();
            (list, captions)
        })
        .filter(|(_, captions)| captions.iter().any(|(text, _)| text == caption))
        .collect()
}

fn selected_caption(app: &mut App, caption: &str) -> Option<String> {
    let (_, tabs) = lists_with(app, caption).pop()?;
    tabs.into_iter()
        .find(|(_, tab)| app.world().get::<Selected>(*tab).is_some())
        .map(|(text, _)| text)
}

/// Open a panel and check it holds one tab list, after enough frames that a
/// strip filled more than once would show it.
fn open_panel_with_one_list(app: &mut App, window_id: &'static str, caption: &str) {
    call(app, "window.open", &[("window_id", window_id.into())]);
    for _ in 0..30 {
        app.update();
    }
    assert_eq!(
        lists_with(app, caption).len(),
        1,
        "{window_id} holds one tab list",
    );
}

/// Choose the tab captioned `caption` the way the list does when it is clicked.
fn choose(app: &mut App, caption: &str) {
    let (list, tabs) = lists_with(app, caption)
        .pop()
        .expect("the panel has a tab list");
    let tab = tabs
        .iter()
        .find(|(text, _)| text == caption)
        .map(|(_, tab)| *tab)
        .expect("the list has the tab");
    app.world_mut().trigger(ValueChange {
        source: list,
        value: Some(tab),
        is_final: true,
    });
    settle(app);
}

#[test]
fn choosing_an_animation_panel_tab_shows_and_selects_it() {
    let mut app = editor_app();
    open_panel_with_one_list(&mut app, "jackdaw.timeline", "Timeline");
    call(
        &mut app,
        "animation.panel.tab",
        &[("tab", "library".into())],
    );
    settle(&mut app);
    assert_eq!(
        selected_caption(&mut app, "Timeline").as_deref(),
        Some("Library"),
        "the tab list selects the tab showing",
    );

    choose(&mut app, "Timeline");
    assert_eq!(
        *app.world()
            .resource::<jackdaw::animation::AnimationPanelTab>(),
        jackdaw::animation::AnimationPanelTab::Timeline,
        "choosing the tab ran the panel's tab operator",
    );
    assert_eq!(
        selected_caption(&mut app, "Timeline").as_deref(),
        Some("Timeline"),
        "and the list selects the chosen tab",
    );

    call(
        &mut app,
        "animation.panel.tab",
        &[("tab", "library".into())],
    );
    settle(&mut app);
    assert_eq!(
        selected_caption(&mut app, "Timeline").as_deref(),
        Some("Library"),
        "a scripted switch moves the selection too",
    );
}

#[test]
fn choosing_a_terrain_panel_tab_shows_and_selects_it() {
    let mut app = editor_app();
    open_panel_with_one_list(&mut app, "jackdaw.inspector.terrain", "Detail");
    assert_eq!(
        selected_caption(&mut app, "Detail").as_deref(),
        Some("Scatter"),
        "the list starts on the section showing",
    );

    choose(&mut app, "Detail");
    assert_eq!(
        selected_caption(&mut app, "Detail").as_deref(),
        Some("Detail"),
        "choosing the tab ran the panel's tab operator and selected the tab",
    );

    call(
        &mut app,
        "terrain.panel.tab",
        &[("tab", "generation".into())],
    );
    settle(&mut app);
    assert_eq!(
        selected_caption(&mut app, "Detail").as_deref(),
        Some("Generation"),
        "a scripted switch moves the selection too",
    );
}

/// Press, click and release the primary button on `entity`, as the pointer
/// does, wherever it is laid out.
fn press_and_release(app: &mut App, entity: Entity) {
    use bevy::camera::{NormalizedRenderTarget, RenderTarget};
    use bevy::picking::backend::HitData;
    use bevy::picking::events::{Pointer, PointerClick, PointerPress, PointerRelease};
    use bevy::picking::pointer::{Location, PointerButton, PointerId};
    use bevy::window::WindowRef;

    let window = app
        .world_mut()
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(app.world())
        .expect("a primary window");
    let target: NormalizedRenderTarget = RenderTarget::Window(WindowRef::Primary)
        .normalize(Some(window))
        .expect("the primary window normalizes");
    let pointer = Pointer::new(
        PointerId::Mouse,
        Location {
            target,
            position: Vec2::ZERO,
        },
    );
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
    settle(app);
}

#[test]
fn clicking_an_animation_panel_tab_runs_the_panel_tab_operator() {
    let mut app = editor_app();
    open_panel_with_one_list(&mut app, "jackdaw.timeline", "Timeline");
    let (_, tabs) = lists_with(&mut app, "Timeline")
        .pop()
        .expect("the panel has a tab list");
    let graph = (tabs.iter())
        .find(|(text, _)| text == "Graph")
        .map(|(_, tab)| *tab)
        .expect("the list has the Graph tab");

    press_and_release(&mut app, graph);
    assert_eq!(
        *app.world()
            .resource::<jackdaw::animation::AnimationPanelTab>(),
        jackdaw::animation::AnimationPanelTab::Graph,
        "the click ran the panel's tab operator",
    );
    assert_eq!(
        selected_caption(&mut app, "Timeline").as_deref(),
        Some("Graph"),
        "and the list selects the clicked tab",
    );
}
