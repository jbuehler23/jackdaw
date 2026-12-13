//! What the Timeline tab's widgets need from the editor: the fields it reads
//! back, the selection a marquee asks for, the move a key drag reports, the
//! key an inspector edit records, and what an imported clip looks like.
//!
//! The animation crate draws and asks; nothing in it reaches for the
//! selection, the command history or the asset server, all of which live here.

use bevy::animation::AnimationTargetId;
use bevy::prelude::*;
use bevy::ui_widgets::{NumericValue, ValueChange};
use jackdaw_animation::{
    AnimationTrack, Clip, ClipRecording, ImportedClipView, KeyframeRetimed,
    KeyframesMarqueeSelected, SelectedClip, SelectedTrack, TimelineCursor, TimelineDirty,
    TimelineSnap, TimelineZoom,
};
use jackdaw_api::prelude::*;
use jackdaw_feathers::number_input::{
    NumberEdit, NumberEdits, is_scrubbing_or_focused, round_to_places,
};
use jackdaw_feathers::text_edit::TextEditCommitEvent;

use crate::preview::AnimationPreview;
use jackdaw_editor_core::selection::Selection;

/// How far up from a committed field the marker that owns it can sit.
///
/// A text edit spawns its own node, so the marker goes on a wrapper; the
/// commit fires on the inner input.
const MARKER_DEPTH: usize = 4;

/// The marker of the given kind above `from`, when there is one.
fn owner<'a, M: Component>(
    from: Entity,
    markers: &'a Query<&M>,
    parents: &Query<&ChildOf>,
) -> Option<&'a M> {
    let mut at = from;
    for _ in 0..MARKER_DEPTH {
        if let Ok(marker) = markers.get(at) {
            return Some(marker);
        }
        at = parents.get(at).ok()?.parent();
    }
    None
}

/// Moves a number field to the value a change carries, unless the change is
/// one to ignore, and says what the change asks of the field's owner.
fn follow(change: &ValueChange<f32>, edits: &NumberEdits, commands: &mut Commands) -> NumberEdit {
    let edit = edits.read(change.source, f64::from(change.value), change.is_final);
    if edit != NumberEdit::Ignore {
        commands
            .entity(change.source)
            .try_insert(NumericValue::F32(change.value));
    }
    edit
}

/// Moves a number field to the value a change carries, and says whether the
/// change is one to record: a typed value, a step or a finished drag.
pub(crate) fn follow_number_change(
    change: &ValueChange<f32>,
    edits: &NumberEdits,
    commands: &mut Commands,
) -> bool {
    follow(change, edits, commands) == NumberEdit::Commit
}

/// Moves a number field to the value a change carries, and says whether the
/// change is one to show live: a drag tick as well as a committed value.
fn follow_number_live(
    change: &ValueChange<f32>,
    edits: &NumberEdits,
    commands: &mut Commands,
) -> bool {
    follow(change, edits, commands) != NumberEdit::Ignore
}

/// The playhead field: seconds straight into a seek, live while dragging.
pub(super) fn on_time_change(
    change: On<ValueChange<f32>>,
    markers: Query<(), With<jackdaw_animation::TimelineTimeInput>>,
    edits: NumberEdits,
    mut seek: MessageWriter<jackdaw_animation::AnimationSeek>,
    mut commands: Commands,
) {
    if !markers.contains(change.source) || !follow_number_live(&change, &edits, &mut commands) {
        return;
    }
    seek.write(jackdaw_animation::AnimationSeek(change.value.max(0.0)));
}

/// The frame field: the same reading, counted at the snap rate, live while
/// dragging.
pub(super) fn on_frame_change(
    change: On<ValueChange<f32>>,
    markers: Query<(), With<jackdaw_animation::TimelineFrameInput>>,
    edits: NumberEdits,
    snap: Res<TimelineSnap>,
    mut seek: MessageWriter<jackdaw_animation::AnimationSeek>,
    mut commands: Commands,
) {
    if !markers.contains(change.source) || !follow_number_live(&change, &edits, &mut commands) {
        return;
    }
    if snap.rate > 0.0 {
        seek.write(jackdaw_animation::AnimationSeek(
            (change.value / snap.rate).max(0.0),
        ));
    }
}

/// The speed field, which is authored on the clip.
pub(super) fn on_speed_change(
    change: On<ValueChange<f32>>,
    markers: Query<&jackdaw_animation::TimelineSpeedInput>,
    edits: NumberEdits,
    clips: Query<&Clip>,
    mut commands: Commands,
) {
    let Ok(marker) = markers.get(change.source) else {
        return;
    };
    if !follow_number_change(&change, &edits, &mut commands) {
        return;
    }
    let clip = marker.clip;
    let speed = change.value;
    if clips.get(clip).is_ok_and(|held| held.speed == speed) {
        return;
    }
    commands.queue(move |world: &mut World| {
        jackdaw_editor_core::commands::field_edit_commit_on(
            world,
            clip,
            "jackdaw_animation::clip::Clip",
            "speed",
            &serde_json::json!(speed),
        );
    });
}

/// The snap rate field, which goes through the operator so a script and the
/// field agree on what a rate is.
pub(super) fn on_snap_rate_change(
    change: On<ValueChange<f32>>,
    markers: Query<(), With<jackdaw_animation::TimelineSnapRateInput>>,
    edits: NumberEdits,
    mut commands: Commands,
) {
    if !markers.contains(change.source) || !follow_number_change(&change, &edits, &mut commands) {
        return;
    }
    commands
        .operator(crate::timeline_ops::ClipSnapOp::ID)
        .param("rate", f64::from(change.value))
        .call();
}

/// The zoom field in the footer.
pub(super) fn on_zoom_change(
    change: On<ValueChange<f32>>,
    markers: Query<(), With<jackdaw_animation::TimelineZoomSlider>>,
    edits: NumberEdits,
    mut commands: Commands,
) {
    if !markers.contains(change.source) || !follow_number_change(&change, &edits, &mut commands) {
        return;
    }
    commands
        .operator(crate::timeline_ops::ClipZoomOp::ID)
        .param("factor", f64::from(change.value))
        .call();
}

/// The Add property row: `Component.field` starts a track, through the same
/// path the inspector's keyframe diamond takes.
pub(super) fn on_add_property_commit(
    event: On<TextEditCommitEvent>,
    markers: Query<&jackdaw_animation::TimelineAddPropertyInput>,
    parents: Query<&ChildOf>,
    mut commands: Commands,
) {
    let Some(marker) = owner(event.entity, &markers, &parents) else {
        return;
    };
    let Some((type_path, field)) = split_property(event.text.trim()) else {
        return;
    };
    let clip = marker.clip;
    commands.queue(move |world: &mut World| {
        let Some(target) = world.get::<ChildOf>(clip).map(ChildOf::parent) else {
            return;
        };
        world
            .run_system_cached_with(
                crate::anim_diamond::toggle_keyframe,
                (target, type_path, field),
            )
            .ok();
    });
}

/// A typed `Component.field` split into the pair a track addresses a property
/// with.
///
/// A bare `translation` is taken as a `Transform` field, which is what almost
/// everything animated today is, and a full type path is left as it was typed.
fn split_property(typed: &str) -> Option<(String, String)> {
    const TRANSFORM: &str = "bevy_transform::components::transform::Transform";
    if typed.is_empty() {
        return None;
    }
    let (head, field) = typed.rsplit_once('.')?;
    let type_path = match head {
        "Transform" => TRANSFORM.to_string(),
        other => other.to_string(),
    };
    Some((type_path, field.to_string()))
}

/// Clicking a track row chooses the track the curves view draws.
pub(super) fn on_track_row_click(
    mut event: On<PointerClick>,
    rows: Query<&jackdaw_animation::TimelineTrackRow>,
    mut chosen: ResMut<SelectedTrack>,
    mut dirty: ResMut<TimelineDirty>,
) {
    let Ok(row) = rows.get(event.event_target()) else {
        return;
    };
    chosen.0 = Some(row.track);
    dirty.0 = true;
    event.propagate(false);
}

/// Clicking half of the view toggle draws that half of the sheet.
///
/// A segment reports a radio change rather than a button click, so the toggle
/// dispatches its operator from here rather than through `ButtonOperatorCall`.
pub(super) fn on_view_segment_click(
    mut event: On<PointerClick>,
    segments: Query<&jackdaw_animation::TimelineViewSegment>,
    mut commands: Commands,
) {
    let Ok(segment) = segments.get(event.event_target()) else {
        return;
    };
    commands
        .operator(crate::timeline_ops::ClipViewOp::ID)
        .param("mode", segment.view.as_str().to_string())
        .call();
    event.propagate(false);
}

/// Clicking half of the loop toggle writes that mode on the clip.
pub(super) fn on_loop_segment_click(
    mut event: On<PointerClick>,
    segments: Query<&jackdaw_animation::TimelineLoopSegment>,
    mut commands: Commands,
) {
    let Ok(segment) = segments.get(event.event_target()) else {
        return;
    };
    commands
        .operator(crate::timeline_ops::ClipLoopModeOp::ID)
        .param("mode", segment.mode.as_str().to_string())
        .call();
    event.propagate(false);
}

/// Clicking an event marker parks the playhead on it, which is also what says
/// which event `clip.event.remove` means.
pub(super) fn on_event_marker_click(
    mut event: On<PointerClick>,
    markers: Query<&jackdaw_animation::TimelineEventHandle>,
    events: Query<&jackdaw_animation::ClipEvent>,
    mut seek: MessageWriter<jackdaw_animation::AnimationSeek>,
) {
    let Ok(marker) = markers.get(event.event_target()) else {
        return;
    };
    if let Ok(held) = events.get(marker.event) {
        seek.write(jackdaw_animation::AnimationSeek(held.time));
    }
    event.propagate(false);
}

/// Put a finished key drag through the document, so it undoes and saves.
///
/// The drag already wrote the live component; this writes the same value the
/// way every other field edit is written.
pub(super) fn commit_retimed_keyframes(
    mut retimed: MessageReader<KeyframeRetimed>,
    mut commands: Commands,
) {
    for moved in retimed.read().copied() {
        commands.queue(move |world: &mut World| {
            let Some(type_path) = keyframe_type_path(world, moved.keyframe) else {
                return;
            };
            jackdaw_editor_core::commands::field_edit_commit_on(
                world,
                moved.keyframe,
                type_path,
                "time",
                &serde_json::json!(moved.to),
            );
        });
    }
}

fn keyframe_type_path(world: &World, keyframe: Entity) -> Option<&'static str> {
    if world
        .get::<jackdaw_animation::Vec3Keyframe>(keyframe)
        .is_some()
    {
        Some("jackdaw_animation::clip::Vec3Keyframe")
    } else if world
        .get::<jackdaw_animation::QuatKeyframe>(keyframe)
        .is_some()
    {
        Some("jackdaw_animation::clip::QuatKeyframe")
    } else if world
        .get::<jackdaw_animation::F32Keyframe>(keyframe)
        .is_some()
    {
        Some("jackdaw_animation::clip::F32Keyframe")
    } else {
        None
    }
}

/// Turn a closed marquee into a selection.
pub(super) fn apply_marquee_selection(
    mut asked: MessageReader<KeyframesMarqueeSelected>,
    mut selection: ResMut<Selection>,
    mut commands: Commands,
) {
    for ask in asked.read() {
        if !ask.additive {
            selection.clear(&mut commands);
        }
        for &keyframe in &ask.keyframes {
            selection.extend(&mut commands, keyframe);
        }
    }
}

/// While recording, write a key at the playhead for the field just edited.
///
/// Reads the edit rather than intercepting it: the inspector has already put
/// the new value on the entity, which is exactly what the key has to hold.
pub(super) fn record_edited_fields(
    recording: Res<ClipRecording>,
    cursor: Res<TimelineCursor>,
    changed: Query<Entity, (Changed<Transform>, With<Name>)>,
    tracked: Query<(&AnimationTrack, &ChildOf)>,
    clips: Query<&ChildOf, With<Clip>>,
    mut commands: Commands,
) {
    if !recording.0 || cursor.is_playing {
        return;
    }
    for (track, on_clip) in &tracked {
        let Ok(animates) = clips.get(on_clip.parent()) else {
            continue;
        };
        let target = animates.parent();
        if !changed.contains(target) {
            continue;
        }
        let type_path = track.component_type_path.clone();
        let field = track.field_path.clone();
        commands.queue(move |world: &mut World| {
            world
                .run_system_cached_with(
                    crate::anim_diamond::toggle_keyframe,
                    (target, type_path, field),
                )
                .ok();
        });
    }
}

/// Say what the Timeline tab should show for the clip the library is
/// previewing, so a glTF clip has a read-only sheet of its own.
pub(super) fn describe_previewed_clip(
    preview: Res<AnimationPreview>,
    selected: Res<SelectedClip>,
    mut view: ResMut<ImportedClipView>,
    mut dirty: ResMut<TimelineDirty>,
    gltfs: Res<Assets<bevy::gltf::Gltf>>,
    clips: Res<Assets<AnimationClip>>,
    targets: Query<(&AnimationTargetId, &Name)>,
    children: Query<&Children>,
    names: Query<&Name>,
    placed: Query<(), With<Transform>>,
) {
    let wanted = preview
        .clip()
        .filter(|_| selected.0.is_none())
        .map(|(file, name)| (file.to_string(), name.to_string()));
    let Some((file, name)) = wanted else {
        if view.clip.is_some() {
            *view = ImportedClipView::default();
            dirty.0 = true;
        }
        return;
    };
    let row = preview.owner().and_then(|owner| {
        crate::markers::clip_event_row(owner, &file, &name, &children, &names, &placed)
    });
    let spec = format!("{file}#{name}");
    if view.clip.as_deref() == Some(spec.as_str()) {
        if view.row != row {
            view.row = row;
            dirty.0 = true;
        }
        return;
    }

    let clip = preview
        .gltf()
        .and_then(|handle| gltfs.get(handle))
        .and_then(|gltf| gltf.named_animations.get(name.as_str()).cloned())
        .and_then(|clip| clips.get(&clip));
    let Some(clip) = clip else {
        return;
    };

    let mut bones_a_skeleton_in_the_scene_can_name: Vec<String> = clip
        .curves()
        .keys()
        .filter_map(|wanted| {
            targets
                .iter()
                .find(|(id, _)| *id == wanted)
                .map(|(_, name)| name.as_str().to_string())
        })
        .collect();
    bones_a_skeleton_in_the_scene_can_name.sort_unstable();
    bones_a_skeleton_in_the_scene_can_name.dedup();

    *view = ImportedClipView {
        clip: Some(spec),
        name,
        duration: clip.duration(),
        bones: bones_a_skeleton_in_the_scene_can_name,
        curve_count: clip.curves().len(),
        row,
    };
    dirty.0 = true;
}

/// Keep the toolbar's readouts on what they read: the playhead in seconds and
/// in frames, and how far the sheet is zoomed. A field being typed into or
/// dragged is left alone.
pub(super) fn refresh_timeline_readouts(world: &mut World) {
    let cursor = world.resource::<TimelineCursor>();
    let seek_time = cursor.seek_time;
    let snap = *world.resource::<TimelineSnap>();
    let zoom = world.resource::<TimelineZoom>().0;

    let wanted: [(Vec<Entity>, f32); 3] = [
        (
            fields_of::<jackdaw_animation::TimelineTimeInput>(world),
            round_to_places(seek_time, jackdaw_animation::TIME_PLACES),
        ),
        (
            fields_of::<jackdaw_animation::TimelineFrameInput>(world),
            snap.frame_of(seek_time) as f32,
        ),
        (
            fields_of::<jackdaw_animation::TimelineZoomSlider>(world),
            round_to_places(zoom, jackdaw_animation::ZOOM_PLACES),
        ),
    ];
    let focused = world.resource::<bevy::input_focus::InputFocus>().get();
    for (fields, value) in wanted {
        for field in fields {
            if is_scrubbing_or_focused(world, field, focused)
                || world.get::<NumericValue>(field) == Some(&NumericValue::F32(value))
            {
                continue;
            }
            world.entity_mut(field).insert(NumericValue::F32(value));
        }
    }
}

fn fields_of<M: Component>(world: &mut World) -> Vec<Entity> {
    world
        .query_filtered::<Entity, With<M>>()
        .iter(world)
        .collect()
}

pub(super) fn plugin(app: &mut App) {
    app.add_observer(on_time_change)
        .add_observer(on_frame_change)
        .add_observer(on_speed_change)
        .add_observer(on_snap_rate_change)
        .add_observer(on_zoom_change)
        .add_observer(on_add_property_commit)
        .add_observer(on_track_row_click)
        .add_observer(on_view_segment_click)
        .add_observer(on_loop_segment_click)
        .add_observer(on_event_marker_click)
        .add_systems(
            Update,
            (
                commit_retimed_keyframes,
                apply_marquee_selection,
                record_edited_fields,
                describe_previewed_clip,
                refresh_timeline_readouts,
            )
                .run_if(in_state(jackdaw_editor_core::AppState::Editor)),
        );
}
