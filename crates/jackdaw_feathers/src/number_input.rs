//! Editor behaviour on top of `bevy::feathers`' `FeathersNumberInput`.
//!
//! The widget emits `ValueChange<T>` with `is_final == false` on every drag
//! tick and `is_final == true` on drag end, Enter and blur, whether or not the
//! text was edited. [`NumberEdits`] tells a field's owner which of those to
//! preview, commit or ignore, so a blur that changed nothing records nothing.
//! Enter releases focus, Escape drops what was typed, a cancelled drag settles
//! on the value it began from, and [`decimal_places`] shows a fixed number of
//! decimals where that drops only float noise.

use bevy::ecs::system::SystemParam;
use bevy::feathers::controls::{
    FeathersNumberInput, NumberInputPrecision, NumberInputUnits, UnitsFormat, UnitsRegistry,
};
use bevy::input::{
    ButtonState,
    keyboard::{KeyCode, KeyboardInput},
};
use bevy::input_focus::{FocusGained, FocusLost, FocusedInput, InputFocus};
use bevy::picking::events::PointerCancel;
use bevy::prelude::*;
use bevy::text::{EditableText, EditableTextSystems, TextEdit};
use bevy::ui::InteractionDisabled;
use bevy::ui_widgets::{NumericFormat, NumericValue, ValueChange};

pub fn plugin(app: &mut App) {
    app.add_observer(track_scrub::<f32>)
        .add_observer(track_scrub::<f64>)
        .add_observer(track_scrub::<i32>)
        .add_observer(track_scrub::<i64>)
        .add_observer(settle_on_key)
        .add_observer(release_disabled_field)
        .add_observer(forget_cancel_on_blur)
        .add_observer(settle_cancelled_scrub)
        .add_systems(PostUpdate, park_readout_caret.before(EditableTextSystems));
}

/// Registers the fixed-decimal readouts with the feathers units registry once
/// every plugin has been built, so the registry the feathers plugin inserts is
/// the one that holds them.
pub struct NumberInputUnitsPlugin;

impl Plugin for NumberInputUnitsPlugin {
    fn build(&self, _app: &mut App) {}

    fn finish(&self, app: &mut App) {
        let mut registry = app.world_mut().get_resource_or_init::<UnitsRegistry>();
        for format in &FIXED_PLACES {
            registry.insert(format);
        }
    }
}

/// The most decimal places a readout shows.
const MAX_PLACES: usize = 6;

/// Difference below which two readings are the same number, relative to the
/// larger of the value and one: the error an `f32` picks up on its way through
/// an `f64`, or a rotation picks up near zero.
const FLOAT_NOISE: f64 = 1e-6;

/// A plain number shown with `places` decimals when rounding to them drops
/// only float noise, and with all of its digits otherwise, so the text parses
/// back to the value it shows give or take that noise.
struct FixedPlaces {
    id: &'static str,
    places: usize,
}

static FIXED_PLACES: [FixedPlaces; MAX_PLACES + 1] = [
    FixedPlaces {
        id: "jackdaw_places_0",
        places: 0,
    },
    FixedPlaces {
        id: "jackdaw_places_1",
        places: 1,
    },
    FixedPlaces {
        id: "jackdaw_places_2",
        places: 2,
    },
    FixedPlaces {
        id: "jackdaw_places_3",
        places: 3,
    },
    FixedPlaces {
        id: "jackdaw_places_4",
        places: 4,
    },
    FixedPlaces {
        id: "jackdaw_places_5",
        places: 5,
    },
    FixedPlaces {
        id: "jackdaw_places_6",
        places: 6,
    },
];

impl UnitsFormat for FixedPlaces {
    fn id(&self) -> &'static str {
        self.id
    }

    fn format(&self, display: f64, fmt: NumericFormat, _editing: bool) -> String {
        let exact = NumericValue::from_f64(display, fmt);
        if matches!(exact, NumericValue::I32(_) | NumericValue::I64(_)) {
            return exact.to_string();
        }
        let places = self.places;
        let fixed = format!("{display:.places$}");
        let Ok(rounded) = fixed.parse::<f64>() else {
            return exact.to_string();
        };
        if (rounded - display).abs() > display.abs().max(1.0) * FLOAT_NOISE {
            return exact.to_string();
        }
        if rounded == 0.0 {
            return format!("{:.places$}", 0.0);
        }
        fixed
    }

    fn parse(&self, text: &str) -> Result<f64, String> {
        text.trim()
            .parse::<f64>()
            .map_err(|_| format!("Could not parse '{text}' as a number"))
    }
}

fn fixed_places(places: i32) -> &'static FixedPlaces {
    let index = usize::try_from(places.max(0)).unwrap_or(0).min(MAX_PLACES);
    &FIXED_PLACES[index]
}

/// Drag rounding and the readout for a float field: `places` decimals, so a
/// value does not jump between `4` and `4.25` mid-drag and an `f32` read as an
/// `f64` shows `0.10` rather than `0.10000000149011612`.
pub fn decimal_places(places: i32) -> (NumberInputPrecision, NumberInputUnits) {
    (
        NumberInputPrecision(places),
        NumberInputUnits::new_static(fixed_places(places).id),
    )
}

/// The value a field showed when a drag over it began. Present from the first
/// drag tick until the drag's final change.
#[derive(Component, Clone, Copy)]
struct Scrubbing(NumericValue);

/// Escape was pressed in the field, so the blur that follows commits nothing.
#[derive(Component)]
struct EditCancelled;

/// Marks a drag from its first tick to its final change. The press that starts
/// a drag also focuses the field's text; a finished drag lets go of it, so the
/// editor's shortcuts work again and outside updates reach the field.
fn track_scrub<T: Send + Sync + 'static>(
    change: On<ValueChange<T>>,
    fields: Query<(&NumericValue, Has<Scrubbing>), With<FeathersNumberInput>>,
    parents: Query<&ChildOf>,
    mut focus: ResMut<InputFocus>,
    mut commands: Commands,
) {
    let field = change.source;
    let Ok((shown, scrubbing)) = fields.get(field) else {
        return;
    };
    if change.is_final {
        commands
            .entity(field)
            .try_remove::<(Scrubbing, EditCancelled)>();
        if scrubbing
            && let Some(focused) = focus.get()
            && parents.get(focused).is_ok_and(|parent| parent.0 == field)
        {
            focus.clear();
        }
    } else if !scrubbing {
        commands.entity(field).try_insert(Scrubbing(*shown));
    }
}

/// Enter releases focus, so one Enter is one commit and the field takes
/// outside updates again. Escape marks the edit as cancelled; the text input
/// itself releases focus.
fn settle_on_key(
    key: On<FocusedInput<KeyboardInput>>,
    fields: Query<(), With<FeathersNumberInput>>,
    mut focus: ResMut<InputFocus>,
    mut commands: Commands,
) {
    let field = key.event_target();
    if key.input.state != ButtonState::Pressed || !fields.contains(field) {
        return;
    }
    match key.input.key_code {
        KeyCode::Escape => {
            commands.entity(field).try_insert(EditCancelled);
        }
        KeyCode::Enter | KeyCode::NumpadEnter => focus.clear(),
        _ => {}
    }
}

/// A readout wider than its field shows its leading digits: a rewrite nobody is
/// typing into leaves the caret at the start, which the field scrolls to.
fn park_readout_caret(
    mut texts: Query<(Entity, &mut EditableText, &ChildOf), Changed<EditableText>>,
    fields: Query<Has<Scrubbing>, With<FeathersNumberInput>>,
    focus: Res<InputFocus>,
) {
    for (text, mut editable, parent) in &mut texts {
        let Ok(scrubbing) = fields.get(parent.parent()) else {
            continue;
        };
        let typing = focus.get() == Some(text) && !scrubbing;
        if typing
            || editable.pending_edits.is_empty()
            || editable.pending_edits.last() == Some(&TextEdit::TextStart(false))
        {
            continue;
        }
        editable.queue_edit(TextEdit::TextStart(false));
    }
}

/// A press on a disabled field still focuses its text; give the keyboard back.
fn release_disabled_field(
    gained: On<FocusGained>,
    fields: Query<(), (With<FeathersNumberInput>, With<InteractionDisabled>)>,
    mut focus: ResMut<InputFocus>,
) {
    if fields.contains(gained.event_target()) {
        focus.clear();
    }
}

fn forget_cancel_on_blur(
    lost: On<FocusLost>,
    fields: Query<(), (With<FeathersNumberInput>, With<EditCancelled>)>,
    mut commands: Commands,
) {
    let field = lost.event_target();
    if fields.contains(field) {
        commands.entity(field).try_remove::<EditCancelled>();
    }
}

/// The widget drops a cancelled drag without a final change; send one holding
/// the value the drag began from, so the owner puts its preview back.
fn settle_cancelled_scrub(
    cancel: On<PointerCancel>,
    parents: Query<&ChildOf>,
    fields: Query<&Scrubbing, With<FeathersNumberInput>>,
    mut commands: Commands,
) {
    let Ok(&ChildOf(text)) = parents.get(cancel.event_target()) else {
        return;
    };
    let Ok(&ChildOf(field)) = parents.get(text) else {
        return;
    };
    let Ok(&Scrubbing(began)) = fields.get(field) else {
        return;
    };
    trigger_final(&mut commands, field, began);
}

fn trigger_final(commands: &mut Commands, source: Entity, value: NumericValue) {
    match value {
        NumericValue::F32(value) => commands.trigger(ValueChange {
            source,
            value,
            is_final: true,
        }),
        NumericValue::F64(value) => commands.trigger(ValueChange {
            source,
            value,
            is_final: true,
        }),
        NumericValue::I32(value) => commands.trigger(ValueChange {
            source,
            value,
            is_final: true,
        }),
        NumericValue::I64(value) => commands.trigger(ValueChange {
            source,
            value,
            is_final: true,
        }),
    }
}

/// What a `ValueChange` from a number field asks of the field's owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumberEdit {
    /// A drag tick: show it live, record nothing.
    Preview,
    /// A finished drag, or a typed or stepped value: record it.
    Commit,
    /// A blur or Enter that changed nothing, or an edit Escape dropped.
    Ignore,
}

/// Reads number field changes for their owners. See [`NumberEdit`].
#[derive(SystemParam)]
pub struct NumberEdits<'w, 's> {
    fields: Query<
        'w,
        's,
        (
            &'static NumericValue,
            Option<&'static NumberInputUnits>,
            Has<Scrubbing>,
            Has<EditCancelled>,
        ),
        With<FeathersNumberInput>,
    >,
    units: Option<Res<'w, UnitsRegistry>>,
}

impl NumberEdits<'_, '_> {
    /// `value` is the change's value as an `f64`. A field this does not know
    /// commits every final change.
    pub fn read(&self, field: Entity, value: f64, is_final: bool) -> NumberEdit {
        if !is_final {
            return NumberEdit::Preview;
        }
        let Ok((shown, units, scrubbing, cancelled)) = self.fields.get(field) else {
            return NumberEdit::Commit;
        };
        if cancelled {
            return NumberEdit::Ignore;
        }
        if scrubbing || !self.reads_as(shown, units, value) {
            return NumberEdit::Commit;
        }
        NumberEdit::Ignore
    }

    /// Whether `value` is what the field shows, either exactly or as its
    /// readout parses back.
    fn reads_as(&self, shown: &NumericValue, units: Option<&NumberInputUnits>, value: f64) -> bool {
        if shown.as_f64() == value {
            return true;
        }
        let Some(registry) = self.units.as_deref() else {
            return false;
        };
        let format = registry.resolve(units);
        let readout = format.format(
            format.canonical_to_display(shown.as_f64()),
            shown.format(),
            false,
        );
        format.parse(&readout).is_ok_and(|display| {
            NumericValue::from_f64(format.display_to_canonical(display), shown.format()).as_f64()
                == value
        })
    }
}

/// Whether the field rooted at `root` is being dragged or typed in. Code that
/// pushes outside values into a field checks this first, since the widget
/// rewrites its text on every value insert.
pub fn is_scrubbing_or_focused(world: &World, root: Entity, focus: Option<Entity>) -> bool {
    world.get::<Scrubbing>(root).is_some() || is_focused_for_editing(world, root, focus)
}

/// Whether the text entry under `root` holds keyboard focus.
pub fn is_focused_for_editing(world: &World, root: Entity, focus: Option<Entity>) -> bool {
    let Some(focus) = focus else {
        return false;
    };
    if world.get::<bevy::text::EditableText>(focus).is_none() {
        return false;
    }
    let mut entity = focus;
    while let Some(&ChildOf(parent)) = world.get::<ChildOf>(entity) {
        if parent == root {
            return true;
        }
        entity = parent;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_float_readout_shows_its_places() {
        let format = fixed_places(2);
        assert_eq!(format.format(4.0, NumericFormat::F64, false), "4.00");
        assert_eq!(
            format.format(f64::from(0.1_f32), NumericFormat::F64, false),
            "0.10"
        );
        assert_eq!(
            fixed_places(0).format(42.0, NumericFormat::F32, false),
            "42"
        );
    }

    #[test]
    fn a_readout_keeps_digits_its_places_would_drop() {
        assert_eq!(
            fixed_places(2).format(1.4999, NumericFormat::F64, false),
            "1.4999"
        );
    }

    #[test]
    fn a_readout_of_zero_or_noise_around_it_has_no_sign() {
        let format = fixed_places(2);
        assert_eq!(format.format(-0.0, NumericFormat::F64, false), "0.00");
        assert_eq!(format.format(-1e-9, NumericFormat::F64, false), "0.00");
        assert_eq!(format.format(0.001, NumericFormat::F64, false), "0.001");
    }

    #[test]
    fn an_integer_readout_has_no_decimals() {
        assert_eq!(
            fixed_places(2).format(42.0, NumericFormat::I64, false),
            "42"
        );
    }

    #[test]
    fn places_outside_the_table_clamp() {
        assert_eq!(fixed_places(-3).places, 0);
        assert_eq!(fixed_places(40).places, MAX_PLACES);
    }

    #[derive(Resource, Default)]
    struct Settled(Vec<(f64, bool)>);

    #[test]
    fn a_cancelled_scrub_settles_on_the_value_it_began_from() {
        let mut world = World::new();
        world.init_resource::<Settled>();
        world.add_observer(settle_cancelled_scrub);
        world.add_observer(
            |change: On<ValueChange<f64>>, mut settled: ResMut<Settled>| {
                settled.0.push((change.value, change.is_final));
            },
        );
        let field = world
            .spawn((
                FeathersNumberInput,
                NumericValue::F64(3.25),
                Scrubbing(NumericValue::F64(0.25)),
            ))
            .id();
        let text = world.spawn(ChildOf(field)).id();
        let scrubber = world.spawn(ChildOf(text)).id();

        let camera = world.spawn_empty().id();
        world.trigger(PointerCancel {
            entity: scrubber,
            pointer: bevy::picking::events::Pointer::new(
                bevy::picking::pointer::PointerId::Mouse,
                bevy::picking::pointer::Location {
                    target: bevy::camera::NormalizedRenderTarget::Image(Handle::default().into()),
                    position: Vec2::ZERO,
                },
            ),
            hit: bevy::picking::backend::HitData::new(camera, 0.0, None, None),
        });
        world.flush();

        assert_eq!(world.resource::<Settled>().0, vec![(0.25, true)]);
    }
}
