//! Editor behavior on top of `bevy::feathers`' `FeathersColorInput`.
//!
//! The input emits `ValueChange<Color>` with `is_final == false` on every drag
//! tick and `is_final == true` when a drag ends or a value is typed or picked.
//! Its number and hex fields send a final change on blur and Enter whether or
//! not anything was typed, and a press that never becomes a drag sends no final
//! change at all. [`ColorPickerEdit`] tells the picker's owner which colors to
//! preview, commit or put back, so a blur that changed nothing records nothing
//! and Escape in the middle of a drag puts back the color it began from.

use std::collections::HashSet;

use bevy::feathers::controls::{
    ColorInputMode, ColorInputSettings, ColorInputValue, FeathersColorInput, FeathersMenuPopup,
    FeathersNumberInput, HardLimit,
};
use bevy::input::{
    ButtonState,
    keyboard::{KeyCode, KeyboardInput},
};
use bevy::input_focus::{FocusGained, FocusedInput, InputFocus, tab_navigation::NavAction};
use bevy::picking::pointer::PointerPressState;
use bevy::prelude::*;
use bevy::text::{EditableText, EditableTextFilter, EditableTextSystems};
use bevy::ui_widgets::{MenuAction, MenuEvent, NumericValue, ValueChange};

use crate::number_input::{NumberEdit, NumberEdits};

pub fn plugin(app: &mut App) {
    app.insert_resource(ColorInputSettings {
        mode: ColorInputMode::RGPlane,
        ..default()
    })
    .init_resource::<HeldFinals>()
    .add_observer(on_color_change)
    .add_observer(hold_unchanged_channel)
    .add_observer(note_channel_typing)
    .add_observer(forget_channel_typing)
    .add_observer(restore_on_escape)
    .add_observer(forget_closed_popup)
    .add_systems(Update, settle_released_gestures)
    .add_systems(
        PostUpdate,
        (
            mark_hex_entries.before(EditableTextSystems),
            show_hex_readouts,
        ),
    )
    .add_systems(Last, forget_unread_holds);
}

/// A `FeathersColorInput` whose changes reach its owner as [`ColorPickerEdit`].
#[derive(Component, Default, Clone)]
pub struct ColorPicker;

/// A picker that shows its color but takes no edit.
#[derive(Component, Default, Clone)]
pub struct ColorPickerReadOnly;

/// A color picker showing `color`. Its owner observes [`ColorPickerEdit`] on
/// it and puts outside changes in with [`show_color`].
pub fn color_picker(color: Color) -> impl Scene {
    bsn! {
        @FeathersColorInput
        ColorInputValue({color})
        ColorPicker
    }
}

/// What a change on a color picker asks of its owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorEdit {
    /// A drag tick: show it live, record nothing.
    Preview,
    /// A finished drag, or a typed or picked color: record it.
    Commit,
    /// A drag was dropped: put back the color it began from and record
    /// nothing.
    Restore,
}

/// A color picked on the picker `entity`. See [`ColorEdit`].
#[derive(EntityEvent, Clone, Copy, Debug)]
pub struct ColorPickerEdit {
    pub entity: Entity,
    pub color: Color,
    pub edit: ColorEdit,
}

/// The color a picker showed when a drag over it began. Present from the
/// first drag tick until the drag settles.
#[derive(Component, Clone, Copy)]
struct ColorGesture(Color);

/// Pickers whose final changes this frame are no edit, pickers whose final
/// changes this frame come from a channel field or slider, and pickers whose
/// popup Escape closed.
#[derive(Resource, Default)]
struct HeldFinals {
    unchanged: HashSet<Entity>,
    from_channel: HashSet<Entity>,
    cancelled: HashSet<Entity>,
}

/// A text that reads out the hex of the picker it names.
#[derive(Component)]
pub struct ColorHexReadout(pub Entity);

/// `color` as the hex a picker reads out: `#RRGGBB`, with alpha when it is
/// not opaque.
pub fn hex_of(color: Color) -> String {
    Srgba::from(color).to_hex()
}

/// `color` in the color space `like` is held in, so an edit keeps the space a
/// field stores.
pub fn in_space_of(color: Color, like: Color) -> Color {
    match like {
        Color::Srgba(_) => Color::Srgba(color.into()),
        Color::LinearRgba(_) => Color::LinearRgba(color.into()),
        Color::Hsla(_) => Color::Hsla(color.into()),
        Color::Hsva(_) => Color::Hsva(color.into()),
        Color::Hwba(_) => Color::Hwba(color.into()),
        Color::Laba(_) => Color::Laba(color.into()),
        Color::Lcha(_) => Color::Lcha(color.into()),
        Color::Oklaba(_) => Color::Oklaba(color.into()),
        Color::Oklcha(_) => Color::Oklcha(color.into()),
        Color::Okhsla(_) => Color::Okhsla(color.into()),
        Color::Okhsva(_) => Color::Okhsva(color.into()),
        Color::Okhwba(_) => Color::Okhwba(color.into()),
        Color::Xyza(_) => Color::Xyza(color.into()),
    }
}

/// Show `color` on `picker`, as after an undo or a write from outside. A drag
/// in progress and typing in the picker's fields keep what they show.
pub fn show_color(world: &mut World, picker: Entity, color: Color) {
    let Some(&ColorInputValue(shown)) = world.get::<ColorInputValue>(picker) else {
        return;
    };
    if same_color(shown, color) || world.get::<ColorGesture>(picker).is_some() {
        return;
    }
    if let Some(focus) = world.resource::<InputFocus>().get()
        && world.get::<EditableText>(focus).is_some()
        && is_within(world, focus, picker)
    {
        return;
    }
    world.entity_mut(picker).insert(ColorInputValue(color));
}

/// Whether `a` and `b` are one color, whatever spaces they are held in. A
/// picker keeps its hue and saturation only while it is not told the color
/// again in another space.
fn same_color(a: Color, b: Color) -> bool {
    if a == b {
        return true;
    }
    let a = LinearRgba::from(a).to_f32_array();
    let b = LinearRgba::from(b).to_f32_array();
    a.iter()
        .zip(b)
        .all(|(a, b)| (a - b).abs() <= 1e-5 * a.abs().max(b.abs()).max(1.0))
}

/// Whether the popup of `picker` is open.
pub fn is_color_picker_open(world: &World, picker: Entity) -> bool {
    world.get::<Children>(picker).is_some_and(|children| {
        children
            .iter()
            .any(|child| world.get::<FeathersMenuPopup>(child).is_some())
    })
}

/// Open the popup of `picker`.
pub fn open_color_picker(world: &mut World, picker: Entity) {
    if is_color_picker_open(world, picker) {
        return;
    }
    world.trigger(MenuEvent {
        source: picker,
        action: MenuAction::Open(NavAction::First),
    });
}

fn is_within(world: &World, entity: Entity, ancestor: Entity) -> bool {
    let mut at = entity;
    while let Some(&ChildOf(parent)) = world.get::<ChildOf>(at) {
        if parent == ancestor {
            return true;
        }
        at = parent;
    }
    false
}

fn on_color_change(
    change: On<ValueChange<Color>>,
    pickers: Query<
        (
            &ColorInputValue,
            Option<&ColorGesture>,
            Has<ColorPickerReadOnly>,
        ),
        With<ColorPicker>,
    >,
    held: Res<HeldFinals>,
    mut commands: Commands,
) {
    let picker = change.source;
    let Ok((&ColorInputValue(shown), gesture, read_only)) = pickers.get(picker) else {
        return;
    };
    if held.cancelled.contains(&picker) {
        return;
    }
    let color = change.value;
    let unchanged = change.is_final && held.unchanged.contains(&picker);
    let settled_unmoved = change.is_final
        && gesture.is_none()
        && (color == shown || (!held.from_channel.contains(&picker) && reads_as_hex(color, shown)));
    if read_only || unchanged || settled_unmoved {
        commands.entity(picker).try_insert(ColorInputValue(shown));
        return;
    }
    if !change.is_final {
        if gesture.is_none() {
            commands.entity(picker).try_insert(ColorGesture(shown));
        }
        commands.entity(picker).try_insert(ColorInputValue(color));
        commands.trigger(ColorPickerEdit {
            entity: picker,
            color,
            edit: ColorEdit::Preview,
        });
        return;
    }
    match gesture {
        Some(&ColorGesture(start)) if start == color => restore(&mut commands, picker, start),
        _ => {
            commands
                .entity(picker)
                .try_remove::<ColorGesture>()
                .try_insert(ColorInputValue(color));
            commands.trigger(ColorPickerEdit {
                entity: picker,
                color,
                edit: ColorEdit::Commit,
            });
        }
    }
}

fn restore(commands: &mut Commands, picker: Entity, start: Color) {
    commands
        .entity(picker)
        .try_remove::<ColorGesture>()
        .try_insert(ColorInputValue(start));
    commands.trigger(ColorPickerEdit {
        entity: picker,
        color: start,
        edit: ColorEdit::Restore,
    });
}

/// A number field in a picker that was left or entered without a change. A
/// field shows a channel above its limit as the limit, and sends that limit
/// when it is left without being typed in.
fn hold_unchanged_channel(
    change: On<ValueChange<f32>>,
    edits: NumberEdits,
    limits: Query<(&NumericValue, &HardLimit), Without<ChannelTyped>>,
    parents: Query<&ChildOf>,
    pickers: Query<(), With<ColorPicker>>,
    mut held: ResMut<HeldFinals>,
) {
    if !change.is_final {
        return;
    }
    let Some(picker) = parents
        .iter_ancestors(change.source)
        .find(|ancestor| pickers.contains(*ancestor))
    else {
        return;
    };
    held.from_channel.insert(picker);
    let shown_at_limit = limits
        .get(change.source)
        .is_ok_and(|(shown, limit)| limit.0.clamp(*shown).as_f64() == f64::from(change.value));
    if shown_at_limit
        || edits.read(change.source, f64::from(change.value), true) == NumberEdit::Ignore
    {
        held.unchanged.insert(picker);
    }
}

/// A channel field in a picker that was typed in since it took focus.
#[derive(Component)]
struct ChannelTyped;

fn note_channel_typing(
    key: On<FocusedInput<KeyboardInput>>,
    parents: Query<&ChildOf>,
    numbers: Query<(), With<FeathersNumberInput>>,
    pickers: Query<(), With<ColorPicker>>,
    mut commands: Commands,
) {
    if key.event_target() != key.original_event_target()
        || key.input.state != ButtonState::Pressed
        || matches!(
            key.input.key_code,
            KeyCode::Enter
                | KeyCode::NumpadEnter
                | KeyCode::Escape
                | KeyCode::Tab
                | KeyCode::ShiftLeft
                | KeyCode::ShiftRight
                | KeyCode::ControlLeft
                | KeyCode::ControlRight
                | KeyCode::AltLeft
                | KeyCode::AltRight
                | KeyCode::SuperLeft
                | KeyCode::SuperRight
        )
    {
        return;
    }
    let Ok(&ChildOf(field)) = parents.get(key.event_target()) else {
        return;
    };
    if numbers.contains(field)
        && parents
            .iter_ancestors(field)
            .any(|ancestor| pickers.contains(ancestor))
    {
        commands.entity(field).try_insert(ChannelTyped);
    }
}

fn forget_channel_typing(
    gained: On<FocusGained>,
    parents: Query<&ChildOf>,
    typed: Query<(), With<ChannelTyped>>,
    mut commands: Commands,
) {
    if let Ok(&ChildOf(field)) = parents.get(gained.event_target())
        && typed.contains(field)
    {
        commands.entity(field).try_remove::<ChannelTyped>();
    }
}

/// Whether `color` is what the hex entry reads for `shown`. The hex entry sends
/// that rounded color as a final change when it is entered or left untouched.
fn reads_as_hex(color: Color, shown: Color) -> bool {
    Srgba::hex(hex_of(shown)).is_ok_and(|read| Color::from(read) == color)
}

/// Escape closes the popup. A drag under way goes back to where it began, and
/// whatever the fields send as they let go is dropped.
fn restore_on_escape(
    key: On<FocusedInput<KeyboardInput>>,
    popups: Query<&ChildOf, With<FeathersMenuPopup>>,
    pickers: Query<Option<&ColorGesture>, With<ColorPicker>>,
    mut held: ResMut<HeldFinals>,
    mut commands: Commands,
) {
    if key.input.key_code != KeyCode::Escape || key.input.state != ButtonState::Pressed {
        return;
    }
    let Ok(&ChildOf(picker)) = popups.get(key.event_target()) else {
        return;
    };
    let Ok(gesture) = pickers.get(picker) else {
        return;
    };
    held.cancelled.insert(picker);
    if let Some(&ColorGesture(start)) = gesture {
        restore(&mut commands, picker, start);
    }
}

fn forget_closed_popup(
    removed: On<Remove<FeathersMenuPopup>>,
    parents: Query<&ChildOf>,
    mut held: ResMut<HeldFinals>,
) {
    if let Ok(&ChildOf(picker)) = parents.get(removed.entity) {
        held.cancelled.remove(&picker);
    }
}

fn forget_unread_holds(mut held: ResMut<HeldFinals>) {
    if !held.unchanged.is_empty() || !held.from_channel.is_empty() {
        held.unchanged.clear();
        held.from_channel.clear();
    }
}

/// A press on a plane or slider that never becomes a drag sends no final
/// change, nor does a cancelled pointer. Once no pointer is held, commit what
/// such a gesture left.
fn settle_released_gestures(
    pointers: Query<&PointerPressState>,
    open: Query<(Entity, &ColorInputValue), With<ColorGesture>>,
    mut commands: Commands,
) {
    if open.is_empty() || pointers.iter().any(PointerPressState::is_any_pressed) {
        return;
    }
    for (picker, &ColorInputValue(color)) in &open {
        commands.entity(picker).remove::<ColorGesture>();
        commands.trigger(ColorPickerEdit {
            entity: picker,
            color,
            edit: ColorEdit::Commit,
        });
    }
}

/// Keeps out of a picker's hex entry every character a hex color cannot hold.
fn mark_hex_entries(
    texts: Query<(Entity, &ChildOf), (Added<EditableText>, Without<EditableTextFilter>)>,
    numbers: Query<(), With<FeathersNumberInput>>,
    parents: Query<&ChildOf>,
    pickers: Query<(), With<ColorPicker>>,
    mut commands: Commands,
) {
    for (text, &ChildOf(parent)) in &texts {
        if numbers.contains(parent) {
            continue;
        }
        if !parents
            .iter_ancestors(text)
            .any(|ancestor| pickers.contains(ancestor))
        {
            continue;
        }
        commands.entity(text).insert(EditableTextFilter::new(|c| {
            c.is_ascii_hexdigit() || c == '#'
        }));
    }
}

fn show_hex_readouts(
    changed: Query<&ColorInputValue, (Changed<ColorInputValue>, With<ColorPicker>)>,
    mut readouts: Query<(&ColorHexReadout, &mut Text)>,
) {
    if changed.is_empty() {
        return;
    }
    for (&ColorHexReadout(picker), mut text) in &mut readouts {
        if let Ok(&ColorInputValue(color)) = changed.get(picker) {
            let hex = hex_of(color);
            if text.0 != hex {
                text.0 = hex;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edit_keeps_the_space_its_field_stores() {
        let edited = Color::srgb(0.5, 0.25, 1.0);
        assert!(matches!(
            in_space_of(edited, Color::LinearRgba(LinearRgba::RED)),
            Color::LinearRgba(_)
        ));
        assert!(matches!(
            in_space_of(edited, Color::hsl(10.0, 0.5, 0.5)),
            Color::Hsla(_)
        ));
    }

    #[test]
    fn a_readout_shows_alpha_only_when_the_color_is_not_opaque() {
        assert_eq!(hex_of(Color::srgb(1.0, 0.0, 0.5)), "#FF0080");
        assert_eq!(hex_of(Color::srgba(1.0, 0.0, 0.5, 0.5)), "#FF008080");
    }
}
