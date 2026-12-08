//! Colour fields, driven through the window's own pointer and key streams. A
//! field is a swatch that opens the feathers colour picker: a whole drag and a
//! typed hex each leave one undo entry, opening and closing the picker leaves
//! the stored colour as it was, Escape puts back what a drag moved, only hex is
//! typed, and undo shows up on the swatch.

use crate::util;
use crate::util::OperatorResultExt as _;

use bevy::feathers::controls::{
    ColorChannel, ColorInputValue, ColorSlider, ColorSwatchValue, FeathersColorPlane,
    FeathersMenuPopup, FeathersNumberInput,
};
use bevy::prelude::*;
use bevy::reflect::TypePath;
use bevy::text::EditableText;
use bevy::ui::UiGlobalTransform;
use bevy::window::{PrimaryWindow, WindowResolution};
use jackdaw::commands::CommandHistory;
use jackdaw::selection::Selection;
use jackdaw::test_input::SyntheticInput;
use jackdaw_feathers::color_picker::ColorPicker;

/// A colour no 8-bit channel holds, so a rounded write would show.
const START: Color = Color::Srgba(Srgba::new(0.123_456, 0.456_789, 0.789_012, 1.0));

#[derive(Component, Reflect, Clone)]
#[reflect(Component, Default)]
struct Tint {
    color: Color,
}

impl Default for Tint {
    fn default() -> Self {
        Self { color: START }
    }
}

/// A light colour held linear and brighter than white, the way an emissive
/// colour is.
#[derive(Component, Reflect, Clone)]
#[reflect(Component, Default)]
struct Glow {
    color: Color,
}

impl Default for Glow {
    fn default() -> Self {
        Self {
            color: Color::LinearRgba(LinearRgba::new(4.0, 2.0, 0.5, 1.0)),
        }
    }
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

/// An inspector drawn over the viewport, showing a block with a [`Tint`] and a
/// [`Glow`].
fn inspected_block() -> (App, Entity) {
    let mut app = util::editor_test_app();
    app.register_type::<Tint>().register_type::<Glow>();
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
    let block = app
        .world_mut()
        .spawn((Name::new("block"), Tint::default(), Glow::default()))
        .id();
    jackdaw::scene_io::register_entity_in_ast(app.world_mut(), block);
    app.world_mut().resource_mut::<Selection>().entities = vec![block];
    settle(&mut app);
    run(&mut app, "inspector.card name=Tint open=true");
    run(&mut app, "inspector.card name=Glow open=true");
    (app, block)
}

fn picker_of(app: &mut App, type_path: &str) -> Entity {
    let mut all = app
        .world_mut()
        .query_filtered::<Entity, With<ColorPicker>>();
    let pickers: Vec<Entity> = all.iter(app.world()).collect();
    pickers
        .into_iter()
        .find(|entity| {
            jackdaw::inspector::field_edited_by(app.world(), *entity) == Some((type_path, "color"))
        })
        .unwrap_or_else(|| panic!("no colour picker writes {type_path}"))
}

fn tint_picker(app: &mut App) -> Entity {
    picker_of(app, Tint::type_path())
}

fn tint(app: &App, block: Entity) -> Color {
    app.world().get::<Tint>(block).expect("the tint").color
}

fn glow(app: &App, block: Entity) -> Color {
    app.world().get::<Glow>(block).expect("the glow").color
}

fn undo_depth(app: &App) -> usize {
    app.world().resource::<CommandHistory>().undo_stack.len()
}

fn descendants(app: &App, root: Entity) -> Vec<Entity> {
    let mut stack = vec![root];
    let mut out = Vec::new();
    while let Some(entity) = stack.pop() {
        out.push(entity);
        if let Some(children) = app.world().get::<Children>(entity) {
            stack.extend(children.iter());
        }
    }
    out
}

fn drawn(app: &App, entity: Entity) -> bool {
    app.world()
        .get::<ComputedNode>(entity)
        .is_some_and(|computed| computed.size().x > 0.0)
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

fn pointer(app: &mut App, at: Vec2, action: &str) {
    run(
        app,
        &format!("input.pointer x={} y={} action={action}", at.x, at.y),
    );
}

/// `text` as a clause value that stays a string, whatever it spells.
fn spelled(text: &str) -> String {
    text.bytes().map(|byte| format!("%{byte:02x}")).collect()
}

fn open_popup(app: &App, picker: Entity) -> Option<Entity> {
    app.world().get::<Children>(picker).and_then(|children| {
        children
            .iter()
            .find(|child| app.world().get::<FeathersMenuPopup>(*child).is_some())
    })
}

fn open(app: &mut App, picker: Entity) -> Entity {
    let at = centre_of(app, picker);
    pointer(app, at, "click");
    open_popup(app, picker).expect("a click on the swatch opens the picker")
}

/// The colour plane the picker shows.
fn plane(app: &App, popup: Entity) -> Entity {
    descendants(app, popup)
        .into_iter()
        .find(|entity| {
            app.world().get::<FeathersColorPlane>(*entity).is_some() && drawn(app, *entity)
        })
        .expect("the picker shows a plane")
}

/// The picker's hex entry.
fn hex_entry(app: &App, popup: Entity) -> Entity {
    descendants(app, popup)
        .into_iter()
        .find(|entity| {
            app.world().get::<EditableText>(*entity).is_some()
                && drawn(app, *entity)
                && app.world().get::<ChildOf>(*entity).is_some_and(|parent| {
                    app.world()
                        .get::<FeathersNumberInput>(parent.parent())
                        .is_none()
                })
        })
        .expect("the picker shows a hex entry")
}

/// The text entry of the picker's red channel field, the topmost one drawn.
fn red_entry(app: &App, popup: Entity) -> Entity {
    let field = descendants(app, popup)
        .into_iter()
        .filter(|entity| {
            app.world().get::<FeathersNumberInput>(*entity).is_some() && drawn(app, *entity)
        })
        .min_by(|a, b| centre_of(app, *a).y.total_cmp(&centre_of(app, *b).y))
        .expect("the picker shows its channel fields");
    descendants(app, field)
        .into_iter()
        .find(|entity| app.world().get::<EditableText>(*entity).is_some())
        .expect("the field has a text entry")
}

fn alpha_slider(app: &App, popup: Entity) -> Entity {
    descendants(app, popup)
        .into_iter()
        .find(|entity| {
            app.world()
                .get::<ColorSlider>(*entity)
                .is_some_and(|slider| matches!(slider.channel, ColorChannel::Alpha))
        })
        .expect("the picker shows an alpha slider")
}

/// Press on the plane and move across it, without letting go.
fn drag_and_hold(app: &mut App, popup: Entity) -> Vec2 {
    let at = centre_of(app, plane(app, popup));
    pointer(app, at, "press");
    for step in 1..=6 {
        pointer(
            app,
            at + Vec2::new(8.0 * step as f32, -6.0 * step as f32),
            "move",
        );
    }
    at + Vec2::new(48.0, -36.0)
}

fn type_hex(app: &mut App, popup: Entity, text: &str) {
    let at = centre_of(app, hex_entry(app, popup));
    pointer(app, at, "click");
    run(app, "input.key key=KeyA mods=ctrl");
    run(app, &format!("input.text text={}", spelled(text)));
    run(app, "input.key key=Enter");
}

#[test]
fn a_drag_in_the_picker_is_one_undo_entry() {
    let (mut app, block) = inspected_block();
    let picker = tint_picker(&mut app);
    let before = undo_depth(&app);
    let popup = open(&mut app, picker);

    let end = drag_and_hold(&mut app, popup);
    assert_ne!(tint(&app, block), START, "the drag previews live");
    assert_eq!(undo_depth(&app), before, "a held drag records nothing");
    pointer(&mut app, end, "release");

    assert_ne!(tint(&app, block), START);
    assert_eq!(undo_depth(&app), before + 1, "one drag, one entry");
    assert!(open_popup(&app, picker).is_some(), "the picker stays open");
}

#[test]
fn a_typed_hex_commits_once() {
    let (mut app, block) = inspected_block();
    let picker = tint_picker(&mut app);
    let before = undo_depth(&app);
    let popup = open(&mut app, picker);

    type_hex(&mut app, popup, "3366FF");
    assert_eq!(tint(&app, block), Color::srgb_u8(0x33, 0x66, 0xff));
    assert_eq!(undo_depth(&app), before + 1, "one Enter, one entry");

    run(&mut app, "input.key key=Escape");
    assert_eq!(tint(&app, block), Color::srgb_u8(0x33, 0x66, 0xff));
    assert_eq!(undo_depth(&app), before + 1, "closing records nothing more");
}

#[test]
fn opening_and_closing_the_picker_leaves_the_colour_as_it_was() {
    let (mut app, block) = inspected_block();
    let picker = tint_picker(&mut app);
    let before = undo_depth(&app);

    let popup = open(&mut app, picker);
    let at = centre_of(&app, red_entry(&app, popup));
    pointer(&mut app, at, "click");
    let at = centre_of(&app, hex_entry(&app, popup));
    pointer(&mut app, at, "click");
    run(&mut app, "input.key key=Enter");
    run(&mut app, "input.key key=Escape");
    assert!(popup_closed(&app, picker), "Escape closes the picker");

    open(&mut app, picker);
    pointer(&mut app, Vec2::new(1200.0, 900.0), "click");
    assert!(popup_closed(&app, picker), "a click outside closes it");

    assert_eq!(tint(&app, block), START, "not a bit of the colour moved");
    assert_eq!(undo_depth(&app), before);
}

fn popup_closed(app: &App, picker: Entity) -> bool {
    open_popup(app, picker).is_none()
}

#[test]
fn escape_in_the_middle_of_a_drag_puts_the_colour_back() {
    let (mut app, block) = inspected_block();
    let picker = tint_picker(&mut app);
    let before = undo_depth(&app);
    let popup = open(&mut app, picker);

    let end = drag_and_hold(&mut app, popup);
    assert_ne!(tint(&app, block), START);
    run(&mut app, "input.key key=Escape");
    pointer(&mut app, end, "release");

    assert_eq!(tint(&app, block), START);
    assert_eq!(undo_depth(&app), before);
    assert_eq!(
        app.world()
            .get::<ColorInputValue>(picker)
            .map(|shown| shown.0),
        Some(START),
        "the swatch shows the colour put back"
    );
}

#[test]
fn the_hex_entry_takes_hex_digits_only() {
    let (mut app, block) = inspected_block();
    let picker = tint_picker(&mut app);
    let before = undo_depth(&app);
    let popup = open(&mut app, picker);

    for text in ["nan", "inf", "-1", "zz"] {
        type_hex(&mut app, popup, text);
        assert_eq!(tint(&app, block), START, "{text}");
    }
    assert_eq!(undo_depth(&app), before);

    let at = centre_of(&app, hex_entry(&app, popup));
    pointer(&mut app, at, "click");
    run(&mut app, "input.key key=KeyA mods=ctrl");
    run(&mut app, &format!("input.text text={}", spelled("x#f0x8")));
    assert_eq!(
        app.world()
            .get::<EditableText>(hex_entry(&app, popup))
            .map(|text| text.value().to_string()),
        Some("#f08".to_string()),
    );
    run(&mut app, "input.key key=Enter");
    assert_eq!(tint(&app, block), Color::srgb_u8(0xff, 0x00, 0x88));
    assert_eq!(undo_depth(&app), before + 1);
}

#[test]
fn undo_shows_the_old_colour_on_the_swatch() {
    let (mut app, block) = inspected_block();
    let picker = tint_picker(&mut app);
    let popup = open(&mut app, picker);
    type_hex(&mut app, popup, "3366FF");
    run(&mut app, "input.key key=Escape");

    run(&mut app, "history.undo");

    assert_eq!(tint(&app, block), START);
    assert_eq!(
        app.world()
            .get::<ColorInputValue>(picker)
            .map(|shown| shown.0),
        Some(START),
    );
    let swatch = descendants(&app, picker)
        .into_iter()
        .find_map(|entity| app.world().get::<ColorSwatchValue>(entity))
        .expect("the field draws a swatch")
        .0;
    assert_eq!(swatch, START, "the swatch shows what undo put back");
}

#[test]
fn a_colour_brighter_than_white_survives_the_picker() {
    let (mut app, block) = inspected_block();
    let picker = picker_of(&mut app, Glow::type_path());
    let stored = glow(&app, block);
    let before = undo_depth(&app);

    let popup = open(&mut app, picker);
    run(&mut app, "input.key key=Escape");
    assert_eq!(
        glow(&app, block),
        stored,
        "opening and closing writes nothing"
    );
    assert_eq!(undo_depth(&app), before);

    let popup_again = open(&mut app, picker);
    assert_ne!(popup, popup_again);
    let slider = alpha_slider(&app, popup_again);
    let at = centre_of(&app, slider);
    pointer(&mut app, at, "click");

    assert_eq!(undo_depth(&app), before + 1, "the alpha click is one entry");
    let Color::LinearRgba(edited) = glow(&app, block) else {
        panic!("the field stays linear: {:?}", glow(&app, block));
    };
    assert!(edited.alpha < 1.0, "alpha moved: {edited:?}");
    assert!(
        (edited.red - 4.0).abs() < 1e-3,
        "red stays above one: {edited:?}"
    );
    assert!((edited.green - 2.0).abs() < 1e-3, "{edited:?}");
}

#[test]
fn only_a_primary_click_opens_the_picker() {
    let (mut app, _block) = inspected_block();
    let picker = tint_picker(&mut app);
    let at = centre_of(&app, picker);
    run(
        &mut app,
        &format!(
            "input.pointer x={} y={} action=click button=secondary",
            at.x, at.y
        ),
    );
    assert!(popup_closed(&app, picker), "a right click leaves it closed");
    open(&mut app, picker);
}
