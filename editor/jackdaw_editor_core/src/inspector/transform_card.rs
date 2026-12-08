//! The `Transform` card shows translation, rotation in Euler degrees, the
//! underlying quaternion, and scale. Dragging an Euler angle previews the
//! rotation and commits a single undo step on release.

use bevy::{
    ecs::system::SystemState,
    feathers::{controls::FeathersNumberInput, tokens as axis_colors},
    input_focus::InputFocus,
    prelude::*,
    reflect::PartialReflect,
    ui_widgets::{NumericValue, ValueChange},
};
use jackdaw_feathers::{
    icons::{EditorFont, IconFont},
    number_input::{NumberEdit, NumberEdits, decimal_places, is_scrubbing_or_focused},
    tokens,
};

use super::reflect_fields::spawn_card_field_row;

#[derive(Component, Clone, Copy)]
pub(crate) struct EulerAxisInput {
    source: Entity,
    axis: usize,
}

pub(crate) fn fill_transform_card_body(world: &mut World, source: Entity, body: Entity) {
    if world.get_entity(body).is_err() {
        return;
    }
    let Some(transform) = world.get::<Transform>(source).copied() else {
        return;
    };

    let editor_font = world
        .get_resource::<EditorFont>()
        .map(|font| font.0.clone())
        .unwrap_or_default();
    let icon_font = world
        .get_resource::<IconFont>()
        .map(|font| font.0.clone())
        .unwrap_or_default();
    let registry = world
        .get_resource::<AppTypeRegistry>()
        .cloned()
        .unwrap_or_default();

    let mut state: SystemState<(Commands, Query<&Name>)> = SystemState::new(world);

    if let Ok((mut commands, names)) = state.get_mut(world) {
        let reflected_row =
            |commands: &mut Commands, label: &str, path: &str, value: &dyn PartialReflect| {
                spawn_card_field_row(
                    commands,
                    body,
                    label,
                    value,
                    path,
                    source,
                    Transform::type_path(),
                    &names,
                    &registry,
                    &editor_font,
                    &icon_font,
                );
            };

        reflected_row(
            &mut commands,
            "Translation",
            "translation",
            &transform.translation,
        );
        spawn_euler_row(&mut commands, body, source, transform.rotation);
        reflected_row(&mut commands, "Quaternion", "rotation", &transform.rotation);
        reflected_row(&mut commands, "Scale", "scale", &transform.scale);
    }

    state.apply(world);
    world.flush();
}

fn euler_degrees(rotation: Quat) -> Vec3 {
    let (y, x, z) = rotation.to_euler(EulerRot::YXZ);
    Vec3::new(x.to_degrees(), y.to_degrees(), z.to_degrees())
}

fn spawn_euler_row(commands: &mut Commands, body: Entity, source: Entity, rotation: Quat) {
    let column = commands
        .spawn((
            Node {
                flex_direction: FlexDirection::Column,
                row_gap: px(tokens::SPACING_XS),
                width: Val::Percent(100.0),
                ..default()
            },
            ChildOf(body),
        ))
        .id();

    commands.spawn((
        Text::new("Rotation (°)"),
        TextFont {
            font_size: tokens::TEXT_SIZE_SM,
            ..default()
        },
        TextColor(tokens::TEXT_TERTIARY),
        ChildOf(column),
    ));

    let axes_row = commands
        .spawn((
            Node {
                flex_direction: FlexDirection::Row,
                column_gap: px(tokens::SPACING_MD),
                width: Val::Percent(100.0),
                ..default()
            },
            ChildOf(column),
        ))
        .id();

    let degrees = euler_degrees(rotation);
    let axes = [
        ("X", axis_colors::TEXT_INPUT_X_AXIS),
        ("Y", axis_colors::TEXT_INPUT_Y_AXIS),
        ("Z", axis_colors::TEXT_INPUT_Z_AXIS),
    ];
    for (axis, (label, color)) in axes.into_iter().enumerate() {
        commands
            .spawn_scene(bsn! {
                @FeathersNumberInput { @sigil_color: {color}, @label_text: {label} }
            })
            .insert((
                ChildOf(axes_row),
                EulerAxisInput { source, axis },
                decimal_places(2),
                NumericValue::F64(f64::from(degrees[axis])),
            ));
    }
}

pub(super) fn on_euler_change(
    event: On<ValueChange<f64>>,
    axes: Query<&EulerAxisInput>,
    transforms: Query<&Transform>,
    edits: NumberEdits,
    mut drag_start: Local<Option<(Entity, Vec3)>>,
    mut commands: Commands,
) {
    let widget = event.source;
    let Ok(input) = axes.get(widget) else {
        return;
    };
    let is_final = match edits.read(widget, event.value, event.is_final) {
        NumberEdit::Preview => false,
        NumberEdit::Commit => true,
        NumberEdit::Ignore => return,
    };
    let Ok(transform) = transforms.get(input.source) else {
        return;
    };

    let value = event.value as f32;
    if !value.is_finite() {
        return;
    }

    // Keep the other two angles at their drag-start values so crossing 90 degrees
    // of pitch cannot switch Euler representations halfway through the drag.
    let mut degrees = match *drag_start {
        Some((active, degrees)) if active == widget => degrees,
        _ => euler_degrees(transform.rotation),
    };

    *drag_start = if is_final {
        None
    } else {
        Some((widget, degrees))
    };

    degrees[input.axis] = value;
    let rotation = Quat::from_euler(
        EulerRot::YXZ,
        degrees.y.to_radians(),
        degrees.x.to_radians(),
        degrees.z.to_radians(),
    );
    let json = serde_json::json!(rotation.to_array());

    commands
        .entity(widget)
        .insert(NumericValue::F64(event.value));

    commands.queue(move |world: &mut World| {
        let type_path = Transform::type_path();
        if is_final {
            crate::commands::field_edit_commit(world, type_path, "rotation", &json, "Rotate");
        } else {
            crate::commands::field_edit_preview(world, type_path, "rotation", &json);
        }
    });
}

pub(super) fn sync_euler_inputs(world: &mut World) {
    let focus = world.resource::<InputFocus>().get();
    let mut query = world.query::<(Entity, &EulerAxisInput, &NumericValue)>();
    let mut updates = Vec::new();

    for (widget, input, current) in query.iter(world) {
        let Some(transform) = world.get::<Transform>(input.source) else {
            continue;
        };
        let degrees = euler_degrees(transform.rotation);
        let next = NumericValue::F64(f64::from(degrees[input.axis]));

        if *current != next && !is_scrubbing_or_focused(world, widget, focus) {
            updates.push((widget, next));
        }
    }

    for (widget, next) in updates {
        world.entity_mut(widget).insert(next);
    }
}
