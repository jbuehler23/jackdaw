//! Inspector number fields, driven through the window's own pointer and key
//! streams. A field is a `FeathersNumberInput`: a typed value committed with
//! Enter and a whole drag each leave one undo entry, undo shows up in the
//! field, and a disabled field takes nothing.

use crate::util;
use crate::util::OperatorResultExt as _;

use bevy::feathers::controls::FeathersNumberInput;
use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::text::EditableText;
use bevy::ui::{InteractionDisabled, UiGlobalTransform};
use bevy::ui_widgets::NumericValue;
use bevy::window::{PrimaryWindow, WindowResolution};
use jackdaw::commands::CommandHistory;
use jackdaw::selection::Selection;
use jackdaw::test_input::SyntheticInput;

const TRANSFORM: &str = "bevy_transform::components::transform::Transform";

fn settle(app: &mut App) {
    for _ in 0..8 {
        app.update();
    }
}

fn run(app: &mut App, clause: &str) {
    jackdaw::boot_ops::run_op_clause(app.world_mut(), clause)
        .expect("the clause dispatches")
        .assert_finished();
    for _ in 0..300 {
        app.update();
        if app.world().resource::<SyntheticInput>().is_idle() {
            break;
        }
    }
    settle(app);
}

/// An inspector drawn over the viewport, showing the first of `heights`, every
/// one of them selected.
fn inspected_blocks(heights: &[f32]) -> (App, Vec<Entity>) {
    let mut app = util::editor_test_app();
    {
        let mut windows = app
            .world_mut()
            .query_filtered::<&mut Window, With<PrimaryWindow>>();
        let mut window = windows
            .single_mut(app.world_mut())
            .expect("headless apps still have a primary window");
        window.resolution = WindowResolution::new(1600, 1000);
    }
    let panel = app
        .world_mut()
        .spawn((
            Node {
                width: px(360),
                height: px(900),
                ..default()
            },
            GlobalZIndex(10),
        ))
        .id();
    app.world_mut().spawn((
        jackdaw::layout::inspector_components_content(),
        ChildOf(panel),
    ));
    app.world_mut()
        .resource_mut::<NextState<jackdaw::AppState>>()
        .set(jackdaw::AppState::Editor);
    app.update();
    let blocks: Vec<Entity> = heights
        .iter()
        .map(|&y| {
            let entity = app
                .world_mut()
                .spawn((Name::new("block"), Transform::from_xyz(0.0, y, 0.0)))
                .id();
            jackdaw::scene_io::register_entity_in_ast(app.world_mut(), entity);
            entity
        })
        .collect();
    app.world_mut().resource_mut::<Selection>().entities = blocks.clone();
    settle(&mut app);
    run(&mut app, "inspector.card name=Transform open=true");
    (app, blocks)
}

/// The number field that writes `path` of the inspected `Transform`.
fn field(app: &mut App, path: &str) -> Entity {
    let mut all = app
        .world_mut()
        .query_filtered::<Entity, With<FeathersNumberInput>>();
    let fields: Vec<Entity> = all.iter(app.world()).collect();
    fields
        .into_iter()
        .find(|entity| {
            jackdaw::inspector::field_edited_by(app.world(), *entity) == Some((TRANSFORM, path))
        })
        .unwrap_or_else(|| panic!("no number field writes {path}"))
}

fn text_entry(app: &App, field: Entity) -> Entity {
    let mut stack = vec![field];
    while let Some(entity) = stack.pop() {
        if app.world().get::<EditableText>(entity).is_some() {
            return entity;
        }
        if let Some(children) = app.world().get::<Children>(entity) {
            stack.extend(children.iter());
        }
    }
    panic!("the field has a text entry")
}

/// Where the middle of `entity` is drawn, in window logical pixels.
fn centre_of(app: &App, entity: Entity) -> Vec2 {
    let transform = app
        .world()
        .get::<UiGlobalTransform>(entity)
        .expect("the node is placed");
    let computed = app
        .world()
        .get::<ComputedNode>(entity)
        .expect("the node is laid out");
    assert!(computed.size().x > 0.0, "{entity} is on screen");
    transform.translation * computed.inverse_scale_factor() * app.world().resource::<UiScale>().0
}

fn click(app: &mut App, at: Vec2) {
    run(
        app,
        &format!("input.pointer x={} y={} action=click", at.x, at.y),
    );
}

/// `text` as a clause value that stays a string, whatever it spells.
fn spelled(text: &str) -> String {
    text.bytes().map(|byte| format!("%{byte:02x}")).collect()
}

/// Click into the field, replace its text with `text` and press Enter.
fn type_and_enter(app: &mut App, field: Entity, text: &str) {
    let at = centre_of(app, text_entry(app, field));
    click(app, at);
    run(app, "input.key key=KeyA mods=ctrl");
    run(app, &format!("input.text text={}", spelled(text)));
    run(app, "input.key key=Enter");
}

fn drag_right(app: &mut App, field: Entity, pixels: f32) {
    let at = centre_of(app, text_entry(app, field));
    run(
        app,
        &format!("input.pointer x={} y={} action=move", at.x, at.y),
    );
    run(
        app,
        &format!(
            "input.pointer x={} y={} action=drag_to steps=10",
            at.x + pixels,
            at.y
        ),
    );
}

fn height(app: &App, entity: Entity) -> f32 {
    app.world()
        .get::<Transform>(entity)
        .expect("transform")
        .translation
        .y
}

fn undo_depth(app: &App) -> usize {
    app.world().resource::<CommandHistory>().undo_stack.len()
}

fn shown(app: &App, field: Entity) -> f64 {
    app.world()
        .get::<NumericValue>(field)
        .expect("the field holds a value")
        .as_f64()
}

#[test]
fn a_typed_number_committed_with_enter_sets_the_component_once() {
    let (mut app, blocks) = inspected_blocks(&[1.0]);
    let y = field(&mut app, "translation.y");
    let before = undo_depth(&app);

    type_and_enter(&mut app, y, "4.5");
    settle(&mut app);

    assert_eq!(height(&app, blocks[0]), 4.5);
    assert_eq!(undo_depth(&app), before + 1, "one Enter, one entry");
    assert_ne!(
        app.world().resource::<InputFocus>().get(),
        Some(text_entry(&app, y)),
        "Enter lets go of the field"
    );
}

#[test]
fn a_drag_over_a_number_field_is_one_undo_entry() {
    let (mut app, blocks) = inspected_blocks(&[1.0]);
    let y = field(&mut app, "translation.y");
    let before = undo_depth(&app);

    drag_right(&mut app, y, 60.0);

    assert!(height(&app, blocks[0]) > 1.0, "the drag moved the value");
    assert_eq!(undo_depth(&app), before + 1, "one drag, one entry");
}

#[test]
fn undo_puts_the_old_value_back_in_the_field() {
    let (mut app, blocks) = inspected_blocks(&[1.0]);
    let y = field(&mut app, "translation.y");

    type_and_enter(&mut app, y, "4.5");
    assert_eq!(shown(&app, y), 4.5);
    run(&mut app, "history.undo");

    assert_eq!(height(&app, blocks[0]), 1.0);
    assert_eq!(shown(&app, y), 1.0, "the field shows what undo put back");
}

#[test]
fn a_disabled_number_field_takes_no_drag_and_no_typing() {
    let (mut app, blocks) = inspected_blocks(&[1.0]);
    let y = field(&mut app, "translation.y");
    app.world_mut().entity_mut(y).insert(InteractionDisabled);
    settle(&mut app);
    let before = undo_depth(&app);

    drag_right(&mut app, y, 60.0);
    let entry = text_entry(&app, y);
    let at = centre_of(&app, entry);
    click(&mut app, at);
    assert_ne!(
        app.world().resource::<InputFocus>().get(),
        Some(entry),
        "a click leaves the keyboard with the editor"
    );
    run(&mut app, &format!("input.text text={}", spelled("9")));
    run(&mut app, "input.key key=Enter");

    assert_eq!(height(&app, blocks[0]), 1.0);
    assert_eq!(shown(&app, y), 1.0);
    assert_eq!(undo_depth(&app), before);
}

/// With two blocks at different heights selected, clicking into the field and
/// away again must not write the first block's height onto the second.
#[test]
fn clicking_into_a_number_field_and_away_writes_nothing() {
    let (mut app, blocks) = inspected_blocks(&[1.0, 3.0]);
    let y = field(&mut app, "translation.y");
    let before = undo_depth(&app);

    let at = centre_of(&app, text_entry(&app, y));
    click(&mut app, at);
    click(&mut app, Vec2::new(180.0, 880.0));

    assert_eq!(height(&app, blocks[0]), 1.0);
    assert_eq!(height(&app, blocks[1]), 3.0);
    assert_eq!(undo_depth(&app), before);
}
