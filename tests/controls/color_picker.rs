//! Color fields, driven through the window's own pointer and key streams. A
//! field is a swatch that opens the feathers color picker: a whole drag and a
//! typed hex each leave one undo entry, opening and closing the picker leaves
//! the stored color as it was, Escape puts back what a drag moved, only hex is
//! typed, and undo shows up on the swatch.

use crate::util;
use crate::util::OperatorResultExt as _;

use bevy::feathers::controls::{
    ColorChannel, ColorInputValue, ColorSlider, ColorSwatchValue, FeathersColorPlane,
    FeathersMenuButton, FeathersMenuPopup, FeathersNumberInput, FeathersSelect,
};
use bevy::prelude::*;
use bevy::reflect::TypePath;
use bevy::text::EditableText;
use bevy::ui::UiGlobalTransform;
use bevy::ui_widgets::{MenuFocusState, MenuPopup, SliderValue};
use bevy::window::{PrimaryWindow, WindowResolution};
use jackdaw::commands::CommandHistory;
use jackdaw::selection::Selection;
use jackdaw::test_input::SyntheticInput;
use jackdaw_feathers::color_picker::ColorPicker;

/// A color no 8-bit channel holds, so a rounded write would show.
const START: Color = Color::Srgba(Srgba::new(0.123_456, 0.456_789, 0.789_012, 1.0));

#[derive(Component, Reflect, Clone)]
#[reflect(Component, Default)]
struct Tint {
    color: Color,
    finish: Finish,
}

impl Default for Tint {
    fn default() -> Self {
        Self {
            color: START,
            finish: Finish::Matte,
        }
    }
}

/// A choice the inspector shows as a dropdown.
#[derive(Reflect, Clone, Copy, Default, PartialEq, Debug)]
enum Finish {
    #[default]
    Matte,
    Gloss,
}

/// A light color held linear and brighter than white, the way an emissive
/// color is.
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

/// Named colors, a map the inspector shows a row per entry of.
#[derive(Component, Reflect, Clone, Default)]
#[reflect(Component, Default)]
struct Palette {
    swatches: std::collections::HashMap<String, Color>,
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
    let (app, blocks) = inspected_blocks(&[START]);
    (app, blocks[0])
}

/// [`inspected_block`] for a block per tint, all of them selected, the first
/// one primary.
fn inspected_blocks(tints: &[Color]) -> (App, Vec<Entity>) {
    let mut app = util::editor_test_app();
    app.register_type::<Tint>()
        .register_type::<Glow>()
        .register_type::<Palette>();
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
    let blocks: Vec<Entity> = tints
        .iter()
        .map(|&color| {
            let block = app
                .world_mut()
                .spawn((
                    Name::new("block"),
                    Tint { color, ..default() },
                    Glow::default(),
                ))
                .id();
            jackdaw::scene_io::register_entity_in_ast(app.world_mut(), block);
            block
        })
        .collect();
    app.world_mut().resource_mut::<Selection>().entities = blocks.clone();
    settle(&mut app);
    run(&mut app, "inspector.card name=Tint open=true");
    run(&mut app, "inspector.card name=Glow open=true");
    (app, blocks)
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
        .unwrap_or_else(|| panic!("no color picker writes {type_path}"))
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
fn center_of(app: &App, entity: Entity) -> Vec2 {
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
    let at = center_of(app, picker);
    pointer(app, at, "click");
    open_popup(app, picker).expect("a click on the swatch opens the picker")
}

/// The color plane the picker shows.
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
    channel_entry(app, popup, 0)
}

/// The text entry of the picker's channel field `row`, counted from the top.
fn channel_entry(app: &App, popup: Entity, row: usize) -> Entity {
    let mut fields: Vec<Entity> = descendants(app, popup)
        .into_iter()
        .filter(|entity| {
            app.world().get::<FeathersNumberInput>(*entity).is_some() && drawn(app, *entity)
        })
        .collect();
    fields.sort_by(|a, b| center_of(app, *a).y.total_cmp(&center_of(app, *b).y));
    let field = *fields
        .get(row)
        .expect("the picker shows its channel fields");
    descendants(app, field)
        .into_iter()
        .find(|entity| app.world().get::<EditableText>(*entity).is_some())
        .expect("the field has a text entry")
}

fn alpha_slider(app: &App, popup: Entity) -> Entity {
    slider(app, popup, ColorChannel::Alpha)
}

fn slider(app: &App, popup: Entity, channel: ColorChannel) -> Entity {
    descendants(app, popup)
        .into_iter()
        .find(|entity| {
            app.world()
                .get::<ColorSlider>(*entity)
                .is_some_and(|slider| {
                    std::mem::discriminant(&slider.channel) == std::mem::discriminant(&channel)
                })
                && drawn(app, *entity)
        })
        .expect("the picker shows a slider for the channel")
}

/// The drawn node under `root` whose text reads `label`.
fn labeled(app: &App, root: Entity, label: &str) -> Entity {
    descendants(app, root)
        .into_iter()
        .find(|entity| {
            app.world()
                .get::<Text>(*entity)
                .is_some_and(|text| text.0 == label)
                && drawn(app, *entity)
        })
        .unwrap_or_else(|| panic!("nothing under {root} reads {label:?}"))
}

/// Type `text` into the entry at `entry` and press Enter.
fn type_into(app: &mut App, entry: Entity, text: &str) {
    let at = center_of(app, entry);
    pointer(app, at, "click");
    run(app, "input.key key=KeyA mods=ctrl");
    run(app, &format!("input.text text={}", spelled(text)));
    run(app, "input.key key=Enter");
}

fn document_tint(app: &App, block: Entity) -> Option<jackdaw_bsn::BsnValue> {
    let ast = app.world().resource::<jackdaw_bsn::SceneBsnAst>();
    let node = ast.ast_for(block)?;
    jackdaw_bsn::get_bsn_field(ast, node, Tint::type_path(), "color")
}

/// The dropdown the [`Tint`] card shows for its finish, and its list.
fn finish_dropdown(app: &mut App) -> (Entity, Entity) {
    let mut selects = app
        .world_mut()
        .query_filtered::<Entity, With<FeathersSelect>>();
    let selects: Vec<Entity> = selects.iter(app.world()).collect();
    let select = selects
        .into_iter()
        .find(|select| {
            descendants(app, *select).into_iter().any(|entity| {
                app.world()
                    .get::<Text>(entity)
                    .is_some_and(|text| text.0 == "Matte")
            })
        })
        .expect("the tint card shows its finish as a dropdown");
    let list = descendants(app, select)
        .into_iter()
        .find(|entity| app.world().get::<MenuPopup>(*entity).is_some())
        .expect("the dropdown holds its list");
    (select, list)
}

fn menu_is_open(app: &App, list: Entity) -> bool {
    app.world()
        .get::<MenuFocusState>(list)
        .is_some_and(|state| *state != MenuFocusState::Closed)
}

/// Press on the plane and move across it, without letting go.
fn drag_and_hold(app: &mut App, popup: Entity) -> Vec2 {
    let at = center_of(app, plane(app, popup));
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
    let at = center_of(app, hex_entry(app, popup));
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
fn opening_and_closing_the_picker_leaves_the_color_as_it_was() {
    let (mut app, block) = inspected_block();
    let picker = tint_picker(&mut app);
    let before = undo_depth(&app);

    let popup = open(&mut app, picker);
    let at = center_of(&app, red_entry(&app, popup));
    pointer(&mut app, at, "click");
    let at = center_of(&app, hex_entry(&app, popup));
    pointer(&mut app, at, "click");
    run(&mut app, "input.key key=Enter");
    run(&mut app, "input.key key=Escape");
    assert!(popup_closed(&app, picker), "Escape closes the picker");

    open(&mut app, picker);
    pointer(&mut app, Vec2::new(1200.0, 900.0), "click");
    assert!(popup_closed(&app, picker), "a click outside closes it");

    assert_eq!(tint(&app, block), START, "not a bit of the color moved");
    assert_eq!(undo_depth(&app), before);
}

fn popup_closed(app: &App, picker: Entity) -> bool {
    open_popup(app, picker).is_none()
}

#[test]
fn escape_in_the_middle_of_a_drag_puts_the_color_back() {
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
        "the swatch shows the color put back"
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

    let at = center_of(&app, hex_entry(&app, popup));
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
fn undo_shows_the_old_color_on_the_swatch() {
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
fn a_color_brighter_than_white_survives_the_picker() {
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
    let at = center_of(&app, slider);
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
    let at = center_of(&app, picker);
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

#[test]
fn a_second_click_on_the_swatch_closes_the_picker() {
    let (mut app, _block) = inspected_block();
    let picker = tint_picker(&mut app);
    open(&mut app, picker);
    let at = center_of(&app, picker);
    pointer(&mut app, at, "click");
    assert!(popup_closed(&app, picker));
}

#[test]
fn escape_in_the_middle_of_a_drag_puts_back_each_selected_color() {
    let other = Color::srgb(0.9, 0.1, 0.3);
    let (mut app, blocks) = inspected_blocks(&[START, other]);
    let documented: Vec<_> = blocks
        .iter()
        .map(|block| document_tint(&app, *block))
        .collect();
    let picker = tint_picker(&mut app);
    let before = undo_depth(&app);
    let popup = open(&mut app, picker);

    let end = drag_and_hold(&mut app, popup);
    assert_ne!(tint(&app, blocks[1]), other, "the drag previews on both");
    run(&mut app, "input.key key=Escape");
    pointer(&mut app, end, "release");

    assert_eq!(tint(&app, blocks[0]), START);
    assert_eq!(tint(&app, blocks[1]), other, "each keeps its own color");
    assert_eq!(undo_depth(&app), before);
    let after: Vec<_> = blocks
        .iter()
        .map(|block| document_tint(&app, *block))
        .collect();
    assert_eq!(after, documented, "the document was never written");
}

#[test]
fn leaving_a_channel_field_keeps_a_color_brighter_than_white() {
    let (mut app, block) = inspected_block();
    let picker = picker_of(&mut app, Glow::type_path());
    let stored = glow(&app, block);
    let before = undo_depth(&app);

    let popup = open(&mut app, picker);
    let at = center_of(&app, channel_entry(&app, popup, 1));
    pointer(&mut app, at, "click");
    let at = center_of(&app, channel_entry(&app, popup, 0));
    pointer(&mut app, at, "click");
    run(&mut app, "input.key key=Escape");
    assert!(popup_closed(&app, picker), "Escape closes the picker");
    assert_eq!(glow(&app, block), stored, "not a bit of the color moved");
    assert_eq!(undo_depth(&app), before);

    let popup = open(&mut app, picker);
    let green = channel_entry(&app, popup, 1);
    type_into(&mut app, green, "100");
    assert_eq!(undo_depth(&app), before + 1, "one typed channel, one entry");
    let Color::LinearRgba(edited) = glow(&app, block) else {
        panic!("the field stays linear: {:?}", glow(&app, block));
    };
    assert!((edited.red - 4.0).abs() < 1e-3, "red stays: {edited:?}");
    assert!(
        (edited.green - LinearRgba::from(Srgba::new(0.0, 100.0 / 255.0, 0.0, 1.0)).green).abs()
            < 1e-3,
        "green is what was typed: {edited:?}"
    );
}

#[test]
fn hue_holds_when_saturation_drops_to_nothing() {
    let (mut app, block) = inspected_block();
    let picker = tint_picker(&mut app);
    let popup = open(&mut app, picker);
    let at = center_of(&app, labeled(&app, popup, "HSL"));
    pointer(&mut app, at, "click");
    let hue = |app: &App| {
        app.world()
            .get::<SliderValue>(slider(app, popup, ColorChannel::HslHue))
            .expect("the hue slider holds a value")
            .0
    };
    let hue_before = hue(&app);
    assert!(hue_before > 1.0, "the start color has a hue: {hue_before}");

    let at = center_of(&app, slider(&app, popup, ColorChannel::HslSaturation));
    pointer(&mut app, at, "press");
    pointer(&mut app, at - Vec2::new(60.0, 0.0), "move");
    pointer(&mut app, at - Vec2::new(400.0, 0.0), "move");
    pointer(&mut app, at - Vec2::new(400.0, 0.0), "release");

    let gray = Srgba::from(tint(&app, block));
    assert!(
        (gray.red - gray.green).abs() < 1e-3 && (gray.green - gray.blue).abs() < 1e-3,
        "saturation went to nothing: {gray:?}"
    );
    assert!(
        (hue(&app) - hue_before).abs() < 0.5,
        "hue {} held at {hue_before}",
        hue(&app)
    );
}

#[test]
fn a_channel_typed_between_two_readings_still_commits() {
    let (mut app, blocks) = inspected_blocks(&[Color::srgb(0.5, 0.0, 0.0)]);
    let picker = tint_picker(&mut app);
    let before = undo_depth(&app);
    let popup = open(&mut app, picker);

    let red = red_entry(&app, popup);
    type_into(&mut app, red, "128");

    assert_eq!(undo_depth(&app), before + 1);
    assert_eq!(tint(&app, blocks[0]), Color::srgb(128.0 / 255.0, 0.0, 0.0));
}

#[test]
fn escape_clears_the_selection_beside_a_closed_dropdown() {
    let (mut app, _block) = inspected_block();
    let (_, list) = finish_dropdown(&mut app);
    assert!(!menu_is_open(&app, list));

    run(&mut app, "input.key key=Escape");

    assert!(app.world().resource::<Selection>().entities.is_empty());
}

#[test]
fn escape_in_an_open_dropdown_closes_it_and_keeps_the_selection() {
    let (mut app, block) = inspected_block();
    let (select, list) = finish_dropdown(&mut app);
    let button = descendants(&app, select)
        .into_iter()
        .find(|entity| app.world().get::<FeathersMenuButton>(*entity).is_some())
        .expect("the dropdown has a button");
    let at = center_of(&app, button);
    pointer(&mut app, at, "click");
    assert!(menu_is_open(&app, list), "the click opens the list");

    run(&mut app, "input.key key=Escape");

    assert!(!menu_is_open(&app, list), "Escape closes the list");
    assert_eq!(app.world().resource::<Selection>().entities, vec![block]);
}

#[test]
fn escape_in_an_open_color_picker_closes_it_and_keeps_the_selection() {
    let (mut app, block) = inspected_block();
    let picker = tint_picker(&mut app);
    open(&mut app, picker);

    run(&mut app, "input.key key=Escape");

    assert!(popup_closed(&app, picker), "Escape closes the picker");
    assert_eq!(app.world().resource::<Selection>().entities, vec![block]);
}

#[test]
fn a_channel_typed_down_to_its_limit_commits() {
    let (mut app, block) = inspected_block();
    let picker = picker_of(&mut app, Glow::type_path());
    let before = undo_depth(&app);
    let popup = open(&mut app, picker);

    let red = red_entry(&app, popup);
    type_into(&mut app, red, "255");

    assert_eq!(undo_depth(&app), before + 1, "the typed limit is an edit");
    let Color::LinearRgba(edited) = glow(&app, block) else {
        panic!("the field stays linear: {:?}", glow(&app, block));
    };
    assert!(
        (edited.red - 1.0).abs() < 1e-4,
        "red came down to one: {edited:?}"
    );
}

#[test]
fn escape_in_the_middle_of_a_drag_puts_back_a_color_held_in_a_map() {
    let (mut app, block) = inspected_block();
    let start = Color::srgb(0.2, 0.7, 0.4);
    app.world_mut().entity_mut(block).insert(Palette {
        swatches: [("leaf".to_string(), start)].into_iter().collect(),
    });
    settle(&mut app);
    run(&mut app, "inspector.card name=Palette open=true");
    let swatch = |app: &App| {
        app.world()
            .get::<Palette>(block)
            .and_then(|palette| palette.swatches.get("leaf").copied())
            .expect("the palette holds the leaf color")
    };
    let mut all = app
        .world_mut()
        .query_filtered::<Entity, With<ColorPicker>>();
    let pickers: Vec<Entity> = all.iter(app.world()).collect();
    let picker = pickers
        .into_iter()
        .find(|entity| {
            jackdaw::inspector::field_edited_by(app.world(), *entity)
                .is_some_and(|(type_path, _)| type_path == Palette::type_path())
        })
        .expect("the palette card shows a color picker for its entry");
    let before = undo_depth(&app);
    let popup = open(&mut app, picker);

    let end = drag_and_hold(&mut app, popup);
    assert_ne!(swatch(&app), start, "the drag previews on the entry");
    run(&mut app, "input.key key=Escape");
    pointer(&mut app, end, "release");

    assert_eq!(swatch(&app), start);
    assert_eq!(undo_depth(&app), before);
}
