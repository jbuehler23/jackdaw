//! Number fields, driven through the window's own pointer and key streams. A
//! field is a `FeathersNumberInput`: a typed value committed with Enter or a
//! click elsewhere and a whole drag each leave one undo entry, Escape drops
//! what was typed or dragged, undo shows up in the field, only numbers are
//! taken, and a disabled field takes nothing. The Timeline toolbar's fields
//! drive the playhead, the snap rate and the clip the same way.

use crate::util;
use crate::util::OperatorResultExt as _;

use bevy::feathers::controls::{FeathersNumberInput, HardLimit};
use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::reflect::TypePath;
use bevy::text::EditableText;
use bevy::ui::{InteractionDisabled, UiGlobalTransform};
use bevy::ui_widgets::NumericValue;
use bevy::window::{PrimaryWindow, WindowResolution};
use jackdaw::commands::CommandHistory;
use jackdaw::selection::Selection;
use jackdaw::test_input::SyntheticInput;

const TRANSFORM: &str = "bevy_transform::components::transform::Transform";

#[derive(Component, Reflect, Clone, Default)]
#[reflect(Component, Default)]
struct Counter {
    count: u32,
}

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
    app.register_type::<Counter>();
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
                .spawn((
                    Name::new("block"),
                    Transform::from_xyz(0.0, y, 0.0),
                    Counter { count: 3 },
                ))
                .id();
            jackdaw::scene_io::register_entity_in_ast(app.world_mut(), entity);
            entity
        })
        .collect();
    app.world_mut().resource_mut::<Selection>().entities = blocks.clone();
    settle(&mut app);
    run(&mut app, "inspector.card name=Transform open=true");
    run(&mut app, "inspector.card name=Counter open=true");
    (app, blocks)
}

/// The number field that writes `path` of the inspected `Transform`.
fn field(app: &mut App, path: &str) -> Entity {
    field_of(app, TRANSFORM, path)
}

/// The number field that writes `path` of the inspected component `type_path`.
fn field_of(app: &mut App, type_path: &str, path: &str) -> Entity {
    let mut all = app
        .world_mut()
        .query_filtered::<Entity, With<FeathersNumberInput>>();
    let fields: Vec<Entity> = all.iter(app.world()).collect();
    fields
        .into_iter()
        .find(|entity| {
            jackdaw::inspector::field_edited_by(app.world(), *entity) == Some((type_path, path))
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

/// Click into the field and replace its text with `text`, leaving it focused.
fn type_into(app: &mut App, field: Entity, text: &str) {
    let at = centre_of(app, text_entry(app, field));
    click(app, at);
    run(app, "input.key key=KeyA mods=ctrl");
    run(app, &format!("input.text text={}", spelled(text)));
}

fn pointer(app: &mut App, at: Vec2, action: &str) {
    run(
        app,
        &format!("input.pointer x={} y={} action={action}", at.x, at.y),
    );
}

/// Press on the field and move right in steps, without letting go.
fn drag_and_hold(app: &mut App, field: Entity) -> Vec2 {
    let at = centre_of(app, text_entry(app, field));
    pointer(app, at, "press");
    for step in 1..=6 {
        pointer(app, at + Vec2::new(10.0 * step as f32, 0.0), "move");
    }
    at + Vec2::new(60.0, 0.0)
}

fn focused(app: &App) -> Option<Entity> {
    app.world().resource::<InputFocus>().get()
}

const AWAY: Vec2 = Vec2::new(180.0, 880.0);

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
fn up_and_down_step_a_focused_number_field_one_undo_entry_each() {
    let (mut app, blocks) = inspected_blocks(&[1.0]);
    let y = field(&mut app, "translation.y");
    let before = undo_depth(&app);

    let at = centre_of(&app, text_entry(&app, y));
    click(&mut app, at);
    run(&mut app, "input.key key=ArrowUp");
    assert_eq!(height(&app, blocks[0]), 2.0);
    assert_eq!(undo_depth(&app), before + 1, "one press, one entry");

    run(&mut app, "input.key key=ArrowDown mods=shift");
    assert_eq!(
        height(&app, blocks[0]),
        -8.0,
        "Shift steps ten times as far"
    );
    assert_eq!(undo_depth(&app), before + 2);
}

#[test]
fn a_hard_limit_clamps_typed_and_dragged_values() {
    let (mut app, blocks) = inspected_blocks(&[1.0]);
    let y = field(&mut app, "translation.y");
    app.world_mut()
        .entity_mut(y)
        .insert(HardLimit::f64(0.0..=1.25));
    settle(&mut app);

    drag_right(&mut app, y, 60.0);
    assert_eq!(height(&app, blocks[0]), 1.25, "the drag stops at the limit");
    assert_eq!(shown(&app, y), 1.25);

    type_and_enter(&mut app, y, "-50");
    assert_eq!(height(&app, blocks[0]), 0.0, "a typed value is clamped");
    assert_eq!(shown(&app, y), 0.0);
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

#[test]
fn escape_while_typing_keeps_the_value() {
    let (mut app, blocks) = inspected_blocks(&[1.0]);
    let y = field(&mut app, "translation.y");
    let before = undo_depth(&app);

    type_into(&mut app, y, "9");
    run(&mut app, "input.key key=Escape");

    assert_eq!(height(&app, blocks[0]), 1.0);
    assert_eq!(shown(&app, y), 1.0);
    assert_eq!(undo_depth(&app), before);
}

#[test]
fn a_typed_number_committed_by_clicking_away_sets_the_component_once() {
    let (mut app, blocks) = inspected_blocks(&[1.0]);
    let y = field(&mut app, "translation.y");
    let before = undo_depth(&app);

    type_into(&mut app, y, "4.5");
    click(&mut app, AWAY);

    assert_eq!(height(&app, blocks[0]), 4.5);
    assert_eq!(undo_depth(&app), before + 1);
}

#[test]
fn typing_something_other_than_a_number_commits_nothing() {
    let (mut app, blocks) = inspected_blocks(&[1.0]);
    let y = field(&mut app, "translation.y");
    let before = undo_depth(&app);

    for text in ["nan", "inf", "infinity", "1e999"] {
        type_and_enter(&mut app, y, text);
        assert_eq!(height(&app, blocks[0]), 1.0, "{text}");
    }
    assert_eq!(undo_depth(&app), before);
}

#[test]
fn an_integer_field_takes_whole_numbers_only() {
    let (mut app, blocks) = inspected_blocks(&[1.0]);
    let count = field_of(&mut app, Counter::type_path(), "count");
    let before = undo_depth(&app);
    let counted = |app: &App| app.world().get::<Counter>(blocks[0]).map(|c| c.count);

    type_and_enter(&mut app, count, "2.5");
    assert_eq!(counted(&app), Some(3));
    assert_eq!(undo_depth(&app), before);

    type_and_enter(&mut app, count, "7");
    assert_eq!(counted(&app), Some(7));
    assert_eq!(undo_depth(&app), before + 1);
}

#[test]
fn escape_in_the_middle_of_a_drag_puts_the_start_value_back() {
    let (mut app, blocks) = inspected_blocks(&[1.0]);
    let y = field(&mut app, "translation.y");
    let before = undo_depth(&app);

    let end = drag_and_hold(&mut app, y);
    assert!(height(&app, blocks[0]) > 1.0, "the drag previews live");
    assert_ne!(shown(&app, y), 1.0, "the readout follows the drag");
    assert!(
        !jackdaw_feathers::number_input::is_focused_for_editing(app.world(), y, focused(&app)),
        "a dragged field takes outside values"
    );
    run(&mut app, "input.key key=Escape");
    pointer(&mut app, end, "release");

    assert_eq!(height(&app, blocks[0]), 1.0);
    assert_eq!(shown(&app, y), 1.0);
    assert_eq!(undo_depth(&app), before);

    drag_right(&mut app, y, 60.0);
    assert!(height(&app, blocks[0]) > 1.0);
    assert_eq!(undo_depth(&app), before + 1, "the next drag is one entry");
}

/// The rotation inputs, left to right: the unbound fields on the row below
/// the translation row.
fn euler_inputs(app: &mut App) -> Vec<Entity> {
    let translation = field(app, "translation.y");
    let below = centre_of(app, translation).y;
    let mut all = app
        .world_mut()
        .query_filtered::<Entity, With<FeathersNumberInput>>();
    let mut found: Vec<(Vec2, Entity)> = all
        .iter(app.world())
        .filter(|entity| jackdaw::inspector::field_edited_by(app.world(), *entity).is_none())
        .filter(|entity| {
            app.world()
                .get::<ComputedNode>(*entity)
                .is_some_and(|computed| computed.size().x > 0.0)
        })
        .map(|entity| (centre_of(app, entity), entity))
        .filter(|(at, _)| at.y > below)
        .collect();
    found.sort_by(|a, b| a.0.y.total_cmp(&b.0.y).then(a.0.x.total_cmp(&b.0.x)));
    let row = found
        .first()
        .map(|(at, _)| at.y)
        .expect("a row of rotation inputs");
    found
        .into_iter()
        .filter(|(at, _)| (at.y - row).abs() < 1.0)
        .map(|(_, entity)| entity)
        .collect()
}

#[test]
fn a_rotation_drag_after_an_escaped_one_starts_from_the_current_angles() {
    let (mut app, blocks) = inspected_blocks(&[1.0]);
    let pitch = euler_inputs(&mut app)[0];

    let end = drag_and_hold(&mut app, pitch);
    run(&mut app, "input.key key=Escape");
    pointer(&mut app, end, "release");

    app.world_mut()
        .get_mut::<Transform>(blocks[0])
        .expect("transform")
        .rotation = Quat::from_euler(EulerRot::YXZ, 30f32.to_radians(), 0.0, 0.0);
    settle(&mut app);
    let pitch = euler_inputs(&mut app)[0];
    drag_right(&mut app, pitch, 60.0);

    let rotation = app
        .world()
        .get::<Transform>(blocks[0])
        .expect("transform")
        .rotation;
    let (yaw, pitched, _) = rotation.to_euler(EulerRot::YXZ);
    assert!(pitched.abs() > 0.0, "the drag pitched the block");
    assert!(
        (yaw.to_degrees() - 30.0).abs() < 0.1,
        "the yaw set between the drags stays, got {}",
        yaw.to_degrees()
    );
}

#[test]
fn a_field_disabled_mid_drag_lets_go() {
    let (mut app, blocks) = inspected_blocks(&[1.0]);
    let y = field(&mut app, "translation.y");
    let before = undo_depth(&app);

    let end = drag_and_hold(&mut app, y);
    app.world_mut().entity_mut(y).insert(InteractionDisabled);
    settle(&mut app);
    pointer(&mut app, end, "release");

    assert_eq!(height(&app, blocks[0]), 1.0);
    assert_eq!(undo_depth(&app), before);
    assert_ne!(focused(&app), Some(text_entry(&app, y)));

    app.world_mut()
        .entity_mut(y)
        .remove::<InteractionDisabled>();
    settle(&mut app);
    drag_right(&mut app, y, 60.0);
    assert!(height(&app, blocks[0]) > 1.0);
    assert_eq!(undo_depth(&app), before + 1);
}

#[derive(Component)]
struct TestChip;

#[derive(Resource, Default)]
struct ChipCommits(Vec<f32>);

/// A scrub chip whose owner reads its changes the way the book shows.
fn chip_app() -> (App, Entity) {
    let mut app = util::editor_test_app();
    {
        let mut windows = app
            .world_mut()
            .query_filtered::<&mut Window, With<PrimaryWindow>>();
        windows
            .single_mut(app.world_mut())
            .expect("headless apps still have a primary window")
            .resolution = WindowResolution::new(1600, 1000);
    }
    app.init_resource::<ChipCommits>();
    app.add_observer(
        |change: On<bevy::ui_widgets::ValueChange<f32>>,
         chips: Query<(), With<TestChip>>,
         edits: jackdaw_api::ui::NumberEdits,
         mut commits: ResMut<ChipCommits>| {
            if chips.contains(change.source)
                && edits.read(change.source, f64::from(change.value), change.is_final)
                    == jackdaw_api::ui::NumberEdit::Commit
            {
                commits.0.push(change.value);
            }
        },
    );
    let bar = app
        .world_mut()
        .spawn((
            Node {
                padding: UiRect::all(px(40)),
                ..default()
            },
            GlobalZIndex(10),
        ))
        .id();
    let mut commands = app.world_mut().commands();
    jackdaw_api::ui::spawn_scrub_chip(
        &mut commands,
        bar,
        "Size",
        "How big",
        2.0,
        0.0..10.0,
        jackdaw_api::ui::FieldKind::Continuous,
        TestChip,
    );
    app.world_mut().flush();
    settle(&mut app);
    let chip = app
        .world_mut()
        .query_filtered::<Entity, With<TestChip>>()
        .single(app.world())
        .expect("one chip");
    (app, chip)
}

#[test]
fn a_chip_owner_sees_only_real_commits() {
    let (mut app, chip) = chip_app();
    let commits = |app: &App| app.world().resource::<ChipCommits>().0.clone();

    let at = centre_of(&app, text_entry(&app, chip));
    click(&mut app, at);
    click(&mut app, Vec2::new(1200.0, 900.0));
    assert!(
        commits(&app).is_empty(),
        "clicking in and out commits nothing"
    );

    type_into(&mut app, chip, "7");
    run(&mut app, "input.key key=Escape");
    assert!(commits(&app).is_empty(), "Escape commits nothing");

    type_and_enter(&mut app, chip, "3");
    assert_eq!(commits(&app), vec![3.0], "Enter commits once");
}

/// The Timeline tab over the viewport, on a clip with one key.
fn timeline_app() -> App {
    let mut app = util::editor_test_app();
    {
        let mut windows = app
            .world_mut()
            .query_filtered::<&mut Window, With<PrimaryWindow>>();
        windows
            .single_mut(app.world_mut())
            .expect("headless apps still have a primary window")
            .resolution = WindowResolution::new(1600, 1000);
    }
    app.world_mut()
        .resource_mut::<NextState<jackdaw::AppState>>()
        .set(jackdaw::AppState::Editor);
    app.update();
    let target = app
        .world_mut()
        .spawn((Name::new("Cube"), Transform::default()))
        .id();
    jackdaw::scene_io::register_entity_in_ast(app.world_mut(), target);
    app.world_mut().resource_mut::<Selection>().entities = vec![target];
    settle(&mut app);
    {
        use jackdaw_api::prelude::*;
        app.world_mut()
            .operator("animation.toggle_keyframe")
            .param("entity", target)
            .param("component_type_path", TRANSFORM)
            .param("field_path", "translation")
            .call()
            .expect("the operator dispatched")
            .assert_finished();
    }
    settle(&mut app);
    let panel = app
        .world_mut()
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                top: px(300),
                width: px(1200),
                height: px(400),
                ..default()
            },
            GlobalZIndex(10),
        ))
        .id();
    app.world_mut()
        .spawn((jackdaw_animation::timeline_panel(), ChildOf(panel)));
    app.world_mut()
        .resource_mut::<jackdaw_animation::TimelineDirty>()
        .0 = true;
    settle(&mut app);
    app
}

fn timeline_field<M: Component>(app: &mut App) -> Entity {
    app.world_mut()
        .query_filtered::<Entity, (With<M>, With<FeathersNumberInput>)>()
        .single(app.world())
        .expect("the toolbar has the field")
}

/// Scroll the toolbar holding `field` as far right as it goes, which is where
/// a toolbar wider than the tab keeps its last fields.
fn scroll_toolbar_to_its_end(app: &mut App, field: Entity) {
    let bar = app
        .world()
        .get::<ChildOf>(field)
        .expect("the field sits in the toolbar")
        .parent();
    app.world_mut()
        .entity_mut(bar)
        .insert(ScrollPosition(Vec2::new(10_000.0, 0.0)));
    settle(app);
}

fn the_clip(app: &mut App) -> jackdaw_animation::Clip {
    *app.world_mut()
        .query::<&jackdaw_animation::Clip>()
        .single(app.world())
        .expect("one clip")
}

#[test]
fn a_time_typed_into_the_timeline_moves_the_playhead() {
    let mut app = timeline_app();
    let time = timeline_field::<jackdaw_animation::TimelineTimeInput>(&mut app);

    type_and_enter(&mut app, time, "0.5");

    assert_eq!(
        app.world()
            .resource::<jackdaw_animation::TimelineCursor>()
            .seek_time,
        0.5
    );
}

#[derive(Resource, Default)]
struct SentRates(Vec<f32>);

#[test]
fn a_snap_rate_typed_into_the_timeline_sets_the_rate_and_clamps() {
    let mut app = timeline_app();
    app.init_resource::<SentRates>();
    app.add_observer(
        |change: On<bevy::ui_widgets::ValueChange<f32>>,
         rates: Query<(), With<jackdaw_animation::TimelineSnapRateInput>>,
         mut sent: ResMut<SentRates>| {
            if rates.contains(change.source) && change.is_final {
                sent.0.push(change.value);
            }
        },
    );
    let rate = timeline_field::<jackdaw_animation::TimelineSnapRateInput>(&mut app);

    scroll_toolbar_to_its_end(&mut app, rate);
    type_and_enter(&mut app, rate, "48");
    assert_eq!(
        app.world()
            .resource::<jackdaw_animation::TimelineSnap>()
            .rate,
        48.0
    );

    let rate = timeline_field::<jackdaw_animation::TimelineSnapRateInput>(&mut app);
    scroll_toolbar_to_its_end(&mut app, rate);
    type_and_enter(&mut app, rate, "500");
    assert_eq!(
        app.world().resource::<SentRates>().0.last(),
        Some(&240.0),
        "the field clamps a rate past its limit before it reaches the operator"
    );
    assert_eq!(
        app.world()
            .resource::<jackdaw_animation::TimelineSnap>()
            .rate,
        240.0
    );
}

#[test]
fn a_frame_typed_into_the_timeline_moves_the_playhead_at_the_snap_rate() {
    let mut app = timeline_app();
    let rate = app
        .world()
        .resource::<jackdaw_animation::TimelineSnap>()
        .rate;
    let frame = timeline_field::<jackdaw_animation::TimelineFrameInput>(&mut app);

    type_and_enter(&mut app, frame, "12");

    let seek = app
        .world()
        .resource::<jackdaw_animation::TimelineCursor>()
        .seek_time;
    assert!((seek - 12.0 / rate).abs() < 1e-5, "{seek}");
}

#[test]
fn a_zoom_typed_into_the_timeline_footer_zooms_the_sheet() {
    let mut app = timeline_app();
    let zoom = timeline_field::<jackdaw_animation::TimelineZoomSlider>(&mut app);

    type_and_enter(&mut app, zoom, "4");

    assert_eq!(
        app.world().resource::<jackdaw_animation::TimelineZoom>().0,
        4.0
    );
}

#[test]
fn a_drag_over_the_timeline_time_seeks_while_dragging() {
    let mut app = timeline_app();
    let time = timeline_field::<jackdaw_animation::TimelineTimeInput>(&mut app);

    let held_at = drag_and_hold(&mut app, time);
    let seek = |app: &App| {
        app.world()
            .resource::<jackdaw_animation::TimelineCursor>()
            .seek_time
    };
    assert!(seek(&app) > 0.0, "the playhead follows the drag");
    pointer(&mut app, held_at, "release");
    assert!(seek(&app) > 0.0);
}

#[test]
fn the_timeline_time_readout_shows_two_decimals_during_playback() {
    let mut app = timeline_app();
    app.world_mut()
        .resource_mut::<jackdaw_animation::TimelineCursor>()
        .seek_time = 1.0 / 24.0;
    settle(&mut app);

    let time = timeline_field::<jackdaw_animation::TimelineTimeInput>(&mut app);
    let entry = text_entry(&app, time);
    let shown = app
        .world()
        .get::<EditableText>(entry)
        .expect("the field has text")
        .value()
        .into_owned();
    assert_eq!(shown, "0.04");
}

#[test]
fn a_drag_over_the_clip_speed_is_one_undo_entry() {
    let mut app = timeline_app();
    let speed = timeline_field::<jackdaw_animation::TimelineSpeedInput>(&mut app);
    let before_speed = the_clip(&mut app).speed;
    let before = undo_depth(&app);

    drag_right(&mut app, speed, 60.0);

    assert!(
        the_clip(&mut app).speed > before_speed,
        "the drag raised the speed"
    );
    assert_eq!(undo_depth(&app), before + 1, "one drag, one entry");
}

#[test]
fn a_clip_length_typed_past_its_limits_is_clamped_in_one_undo_entry_each() {
    let mut app = timeline_app();
    let length = timeline_field::<jackdaw_animation::TimelineDurationInput>(&mut app);
    let before = undo_depth(&app);

    type_and_enter(&mut app, length, "9000");
    assert_eq!(the_clip(&mut app).duration, 3600.0);
    assert_eq!(undo_depth(&app), before + 1, "one Enter, one entry");

    let length = timeline_field::<jackdaw_animation::TimelineDurationInput>(&mut app);
    type_and_enter(&mut app, length, "0");
    assert_eq!(the_clip(&mut app).duration, 0.01);
    assert_eq!(undo_depth(&app), before + 2);
}

#[test]
fn a_clip_speed_typed_below_its_limit_is_clamped() {
    let mut app = timeline_app();
    let speed = timeline_field::<jackdaw_animation::TimelineSpeedInput>(&mut app);

    type_and_enter(&mut app, speed, "0");

    assert_eq!(the_clip(&mut app).speed, 0.05);
}

#[test]
fn clicking_into_the_clip_speed_and_away_writes_nothing() {
    let mut app = timeline_app();
    let speed = timeline_field::<jackdaw_animation::TimelineSpeedInput>(&mut app);
    let before_speed = the_clip(&mut app).speed;
    let before = undo_depth(&app);

    let at = centre_of(&app, text_entry(&app, speed));
    click(&mut app, at);
    click(&mut app, Vec2::new(600.0, 100.0));

    assert_eq!(the_clip(&mut app).speed, before_speed);
    assert_eq!(
        undo_depth(&app),
        before,
        "a blur with no change adds no entry"
    );
}

#[test]
fn escape_while_typing_a_clip_speed_keeps_it() {
    let mut app = timeline_app();
    let speed = timeline_field::<jackdaw_animation::TimelineSpeedInput>(&mut app);
    let before_speed = the_clip(&mut app).speed;
    let before = undo_depth(&app);

    type_into(&mut app, speed, "7");
    run(&mut app, "input.key key=Escape");

    assert_eq!(the_clip(&mut app).speed, before_speed);
    assert_eq!(shown(&app, speed), f64::from(before_speed));
    assert_eq!(undo_depth(&app), before);
}

#[test]
fn up_and_down_step_the_clip_speed_by_its_step_within_its_limits() {
    let mut app = timeline_app();
    let speed = timeline_field::<jackdaw_animation::TimelineSpeedInput>(&mut app);
    let before = undo_depth(&app);

    let at = centre_of(&app, text_entry(&app, speed));
    click(&mut app, at);
    run(&mut app, "input.key key=ArrowUp");
    assert_eq!(the_clip(&mut app).speed, 1.05);
    assert_eq!(undo_depth(&app), before + 1, "one press, one entry");

    let speed = timeline_field::<jackdaw_animation::TimelineSpeedInput>(&mut app);
    let at = centre_of(&app, text_entry(&app, speed));
    click(&mut app, at);
    run(&mut app, "input.key key=ArrowUp mods=shift");
    assert!((the_clip(&mut app).speed - 1.55).abs() < 1e-6);

    for _ in 0..4 {
        let speed = timeline_field::<jackdaw_animation::TimelineSpeedInput>(&mut app);
        let at = centre_of(&app, text_entry(&app, speed));
        click(&mut app, at);
        run(&mut app, "input.key key=ArrowDown mods=shift");
    }
    assert_eq!(
        the_clip(&mut app).speed,
        0.05,
        "the step stops at the limit"
    );
}
