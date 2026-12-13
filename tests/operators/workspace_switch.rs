//! The workspace operators, from the remote and from the title bar's
//! workspace menu driven the way the user drives it.

use crate::util;

use bevy::camera::{NormalizedRenderTarget, RenderTarget};
use bevy::feathers::controls::FeathersMenuPopup;
use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::input_focus::InputFocus;
use bevy::picking::{
    backend::HitData,
    events::{Pointer, PointerClick, PointerPress, PointerRelease},
    pointer::{Location, PointerButton, PointerId},
};
use bevy::prelude::*;
use bevy::text::{EditableText, TextEdit};
use bevy::ui::Checked;
use bevy::window::{PrimaryWindow, WindowRef};
use jackdaw::draw_brush::ActivateDrawBrushModalOp;
use jackdaw::workspace_dropdown::{
    WorkspaceDropdownTrigger, WorkspaceDropdownTriggerLabel, WorkspaceMenuAction,
    WorkspaceMenuItem, WorkspaceRenameInput, workspace_dropdown_trigger,
};
use jackdaw_api::prelude::*;
use jackdaw_api_internal::lifecycle::ActiveModalOperator;
use jackdaw_api_internal::operator::OperatorWarnings;
use jackdaw_feathers::button::ButtonOperatorCall;
use jackdaw_panels::WorkspaceRegistry;
use jackdaw_scene_types::PropertyValue;

const SWITCH: &str = "workspace.switch";

fn app() -> App {
    let mut app = util::editor_test_app();
    settle(&mut app);
    app
}

fn settle(app: &mut App) {
    for _ in 0..3 {
        app.update();
    }
}

fn active(app: &App) -> Option<String> {
    app.world().resource::<WorkspaceRegistry>().active.clone()
}

fn active_name(app: &App) -> Option<String> {
    let registry = app.world().resource::<WorkspaceRegistry>();
    registry.active_workspace().map(|w| w.name.clone())
}

fn switch(app: &mut App, param: &'static str, value: &str) -> OperatorResult {
    app.world_mut()
        .get_resource_or_init::<OperatorWarnings>()
        .0
        .clear();
    let result = app
        .world_mut()
        .operator(SWITCH)
        .param(param, PropertyValue::from(value.to_string()))
        .call()
        .expect("dispatches");
    settle(app);
    result
}

#[test]
fn workspace_switch_takes_an_id_or_a_name() {
    let mut app = app();
    assert_eq!(switch(&mut app, "id", "2d"), OperatorResult::Finished);
    assert_eq!(active(&app).as_deref(), Some("2d"));
    assert_eq!(
        switch(&mut app, "name", "Animation"),
        OperatorResult::Finished
    );
    assert_eq!(active(&app).as_deref(), Some("animation"));
    assert_eq!(
        switch(&mut app, "id", "animation"),
        OperatorResult::Finished
    );
    assert_eq!(active(&app).as_deref(), Some("animation"));

    assert_eq!(
        switch(&mut app, "name", "Sculpt"),
        OperatorResult::Cancelled
    );
    assert_eq!(active(&app).as_deref(), Some("animation"));
    let told = app.world().resource::<OperatorWarnings>().0.join("\n");
    assert!(
        told.contains("no workspace `Sculpt`") && told.contains("2d (2D)"),
        "{told}"
    );
}

#[test]
fn workspace_rename_names_a_workspace_and_refuses_an_empty_name() {
    let mut app = app();
    let rename = |app: &mut App, name: &str| {
        let result = app
            .world_mut()
            .operator("workspace.rename")
            .param("id", PropertyValue::from("2d".to_string()))
            .param("name", PropertyValue::from(name.to_string()))
            .call()
            .expect("dispatches");
        settle(app);
        result
    };
    assert_eq!(rename(&mut app, "  Tiles "), OperatorResult::Finished);
    assert_eq!(
        (app.world().resource::<WorkspaceRegistry>().get("2d")).map(|w| w.name.as_str()),
        Some("Tiles")
    );
    assert_eq!(rename(&mut app, "  "), OperatorResult::Cancelled);
    assert_eq!(
        (app.world().resource::<WorkspaceRegistry>().get("2d")).map(|w| w.name.as_str()),
        Some("Tiles")
    );
}

fn names(app: &App) -> Vec<(String, String)> {
    (app.world().resource::<WorkspaceRegistry>().iter())
        .map(|w| (w.id.clone(), w.name.clone()))
        .collect()
}

fn rename(app: &mut App, id: &str, name: &str) -> OperatorResult {
    let result = app
        .world_mut()
        .operator("workspace.rename")
        .param("id", PropertyValue::from(id.to_string()))
        .param("name", PropertyValue::from(name.to_string()))
        .call()
        .expect("dispatches");
    settle(app);
    result
}

#[test]
fn workspace_rename_refuses_an_unknown_id_a_taken_name_and_a_long_name() {
    let mut app = app();
    let before = names(&app);
    assert_eq!(
        rename(&mut app, "sculpt", "Fresh"),
        OperatorResult::Cancelled
    );
    assert_eq!(
        rename(&mut app, "2d", " animation "),
        OperatorResult::Cancelled
    );
    let long = "x".repeat(jackdaw::workspace_dropdown::MAX_WORKSPACE_NAME_CHARS + 1);
    assert_eq!(rename(&mut app, "2d", &long), OperatorResult::Cancelled);
    assert_eq!(names(&app), before, "nothing was renamed");
    assert_eq!(rename(&mut app, "2d", "2d"), OperatorResult::Finished);
}

fn add(app: &mut App) {
    let result = app
        .world_mut()
        .operator("workspace.add")
        .call()
        .expect("dispatches");
    assert_eq!(result, OperatorResult::Finished);
    settle(app);
}

#[test]
fn workspace_add_gives_each_workspace_its_own_id_and_name() {
    let mut app = app();
    let next = app.world().resource::<WorkspaceRegistry>().workspaces.len() + 1;
    app.world_mut()
        .resource_mut::<WorkspaceRegistry>()
        .register(jackdaw_panels::WorkspaceDescriptor {
            id: format!("workspace_{next}"),
            name: format!("Workspace {}", next + 1),
            icon: None,
            accent_color: Color::WHITE,
            dock: None,
        });
    add(&mut app);
    add(&mut app);
    let all = names(&app);
    for (index, (id, name)) in all.iter().enumerate() {
        assert!(
            (all[index + 1..].iter())
                .all(|(other_id, other_name)| other_id != id
                    && !other_name.eq_ignore_ascii_case(name)),
            "{all:?}"
        );
    }
    assert_eq!(all.len(), next + 2);
}

fn window(app: &mut App) -> Entity {
    app.world_mut()
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(app.world())
        .expect("a primary window")
}

/// Press, click and release the primary button on `entity`, as the pointer
/// does.
fn click(app: &mut App, entity: Entity) {
    let window = window(app);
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

fn press_key(app: &mut App, key_code: KeyCode, logical_key: Key) {
    let window = window(app);
    for state in [ButtonState::Pressed, ButtonState::Released] {
        app.world_mut().write_message(KeyboardInput {
            key_code,
            logical_key: logical_key.clone(),
            state,
            text: None,
            repeat: false,
            window,
        });
        app.update();
    }
    settle(app);
}

/// The title bar's workspace menu button, in an editor showing it.
fn menu_button(app: &mut App) -> Entity {
    app.world_mut().spawn(workspace_dropdown_trigger());
    settle(app);
    app.world_mut()
        .query_filtered::<Entity, With<WorkspaceDropdownTrigger>>()
        .single(app.world())
        .expect("the workspace menu button")
}

fn popup(app: &App, button: Entity) -> Entity {
    let world = app.world();
    let menu = world.get::<ChildOf>(button).expect("a menu").parent();
    (world
        .get::<Children>(menu)
        .expect("the menu's children")
        .iter())
    .find(|child| world.entity(*child).contains::<FeathersMenuPopup>())
    .expect("the menu's popup")
}

fn is_open(app: &App, popup: Entity) -> bool {
    app.world().get::<Visibility>(popup) == Some(&Visibility::Visible)
}

/// The workspaces the open menu lists, each with whether it is checked.
fn listed(app: &App, popup: Entity) -> Vec<(String, bool)> {
    let world = app.world();
    (world.get::<Children>(popup).into_iter().flatten())
        .filter_map(|child| {
            let entity = world.entity(*child);
            let item = entity.get::<WorkspaceMenuItem>()?;
            Some((item.workspace_id.clone(), entity.contains::<Checked>()))
        })
        .collect()
}

fn workspace_item(app: &App, popup: Entity, id: &str) -> Entity {
    let world = app.world();
    (world.get::<Children>(popup).expect("menu items").iter())
        .find(|child| {
            world
                .get::<WorkspaceMenuItem>(*child)
                .is_some_and(|item| item.workspace_id == id)
        })
        .expect("the workspace's menu item")
}

fn action_item(app: &App, popup: Entity, add: bool) -> Entity {
    let world = app.world();
    (world.get::<Children>(popup).expect("menu items").iter())
        .find(|child| {
            world
                .get::<WorkspaceMenuAction>(*child)
                .is_some_and(|action| (*action == WorkspaceMenuAction::Add) == add)
        })
        .expect("the action's menu item")
}

fn button_label(app: &mut App) -> String {
    app.world_mut()
        .query_filtered::<&Text, With<WorkspaceDropdownTriggerLabel>>()
        .single(app.world())
        .map(|text| text.0.clone())
        .expect("the menu button's caption")
}

fn modal_running(app: &mut App) -> bool {
    app.world_mut()
        .query::<&ActiveModalOperator>()
        .iter(app.world())
        .next()
        .is_some()
}

#[test]
fn the_workspace_menu_switches_workspace_and_keeps_a_running_modal() {
    let mut app = app();
    let button = menu_button(&mut app);
    assert_eq!(Some(button_label(&mut app)), active_name(&app));
    let popup = popup(&app, button);
    assert!(!is_open(&app, popup));

    click(&mut app, button);
    assert!(is_open(&app, popup), "the click opened the menu");
    let shown = active(&app).expect("a workspace on screen");
    let ids: Vec<String> = (app.world().resource::<WorkspaceRegistry>().iter())
        .map(|w| w.id.clone())
        .collect();
    let expected: Vec<(String, bool)> = (ids.iter()).map(|id| (id.clone(), *id == shown)).collect();
    assert_eq!(listed(&app, popup), expected, "every workspace, in order");
    let item = workspace_item(&app, popup, "2d");
    assert!(app.world().get::<ButtonOperatorCall>(item).is_none());

    let result = app
        .world_mut()
        .operator(ActivateDrawBrushModalOp::ID)
        .call()
        .expect("dispatches");
    assert_eq!(result, OperatorResult::Running);
    click(&mut app, item);
    assert_eq!(active(&app).as_deref(), Some("2d"));
    assert!(!is_open(&app, popup), "the choice closed the menu");
    assert_eq!(button_label(&mut app), "2D");
    assert!(modal_running(&mut app), "switching keeps the running modal");
}

#[test]
fn the_workspace_menu_adds_a_workspace_and_shows_it() {
    let mut app = app();
    let button = menu_button(&mut app);
    let popup = popup(&app, button);
    let before = app.world().resource::<WorkspaceRegistry>().workspaces.len();

    click(&mut app, button);
    let add = action_item(&app, popup, true);
    click(&mut app, add);
    let registry = app.world().resource::<WorkspaceRegistry>();
    assert_eq!(registry.workspaces.len(), before + 1);
    let added = registry.workspaces.last().expect("the added workspace");
    assert_eq!(registry.active.as_ref(), Some(&added.id), "and shows it");
    let name = added.name.clone();
    assert!(!is_open(&app, popup));
    assert_eq!(button_label(&mut app), name);

    click(&mut app, button);
    let listed = listed(&app, popup);
    assert_eq!(listed.len(), before + 1);
    assert_eq!(listed.last().map(|(_, checked)| *checked), Some(true));
}

/// Open the rename field from the menu and put `name` in it, as typing does.
fn rename_to(app: &mut App, button: Entity, name: &str) -> Entity {
    let popup = popup(app, button);
    click(app, button);
    let rename = action_item(app, popup, false);
    click(app, rename);
    let input = app
        .world_mut()
        .query_filtered::<Entity, With<WorkspaceRenameInput>>()
        .single(app.world())
        .expect("a rename field");
    assert_eq!(
        app.world().resource::<InputFocus>().get(),
        Some(input),
        "the field holds the keyboard"
    );
    let shown = app
        .world()
        .get::<EditableText>(input)
        .map(|text| text.value().to_string());
    assert_eq!(shown, active_name(app), "the field starts with the name");
    let mut editable = app
        .world_mut()
        .get_mut::<EditableText>(input)
        .expect("a text buffer");
    editable.queue_edit(TextEdit::SelectAll);
    editable.queue_edit(TextEdit::Insert(name.to_string().into()));
    settle(app);
    input
}

fn rename_fields(app: &mut App) -> usize {
    app.world_mut()
        .query::<&WorkspaceRenameInput>()
        .iter(app.world())
        .count()
}

fn menu_shown(app: &App, button: Entity) -> bool {
    let menu = app.world().get::<ChildOf>(button).expect("a menu").parent();
    app.world()
        .get::<Node>(menu)
        .is_some_and(|node| node.display != Display::None)
}

#[test]
fn renaming_a_workspace_from_its_menu_commits_on_enter() {
    let mut app = app();
    let button = menu_button(&mut app);
    let id = active(&app).expect("a workspace on screen");
    rename_to(&mut app, button, "Blocking");
    assert!(
        !menu_shown(&app, button),
        "the field stands in for the menu"
    );

    press_key(&mut app, KeyCode::Enter, Key::Enter);
    assert_eq!(active(&app), Some(id));
    assert_eq!(active_name(&app).as_deref(), Some("Blocking"));
    assert_eq!(rename_fields(&mut app), 0, "Enter closed the field");
    assert!(menu_shown(&app, button));
    assert_eq!(button_label(&mut app), "Blocking");
}

#[test]
fn renaming_a_workspace_from_its_menu_is_dropped_on_escape() {
    let mut app = app();
    let button = menu_button(&mut app);
    let name = active_name(&app);
    rename_to(&mut app, button, "Blocking");

    press_key(&mut app, KeyCode::Escape, Key::Escape);
    assert_eq!(active_name(&app), name, "the name is kept");
    assert_eq!(rename_fields(&mut app), 0, "Escape closed the field");
    assert!(menu_shown(&app, button));
}

#[test]
fn clicking_away_from_the_rename_field_commits_the_name() {
    let mut app = app();
    let button = menu_button(&mut app);
    rename_to(&mut app, button, "Blocking");

    app.world_mut().resource_mut::<InputFocus>().clear();
    settle(&mut app);
    assert_eq!(active_name(&app).as_deref(), Some("Blocking"));
    assert_eq!(
        rename_fields(&mut app),
        0,
        "the click away closed the field"
    );
    assert!(menu_shown(&app, button));
}

#[test]
fn the_workspace_menu_closes_when_a_workspace_is_added_while_it_is_open() {
    let mut app = app();
    let button = menu_button(&mut app);
    let popup = popup(&app, button);
    click(&mut app, button);
    assert!(is_open(&app, popup));

    add(&mut app);
    assert!(
        !is_open(&app, popup),
        "the menu closed with the workspaces it listed"
    );
}
