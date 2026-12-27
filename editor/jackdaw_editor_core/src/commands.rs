use std::any::TypeId;

use bevy::{
    ecs::{
        component::ComponentId,
        entity::{EntityHashMap, EntityHashSet},
        reflect::{AppTypeRegistry, ReflectComponent},
    },
    prelude::*,
    reflect::PartialReflect,
    world_serialization::{WorldInstance, WorldInstanceSpawner},
};
use jackdaw_scene_types::SceneNodeId;
use serde::de::DeserializeSeed;

// Re-export the core command framework from the jackdaw_commands crate
pub use jackdaw_commands::{CommandGroup, CommandHistory, EditorCommand};

use crate::EditorEntity;
use crate::scene_io::asset_names::AssetReferences;
use crate::scene_nodes::live_entity;
use crate::selection::{Selected, Selection};

pub struct CommandHistoryPlugin;

impl Plugin for CommandHistoryPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(CommandHistory::default())
            .init_resource::<FieldEditSessions>()
            .add_plugins(crate::scene_nodes::plugin);
    }
}

/// Key for an in-progress field-edit gesture session entry.
#[derive(Clone, PartialEq, Eq, Hash)]
struct FieldEditSessionKey {
    entity: Entity,
    type_path: String,
    field_path: String,
}

/// Live field values at [`field_edit_begin`] for in-progress gestures.
///
/// Lifecycle: [`field_edit_begin`] -> [`field_edit_preview`]* ->
/// [`field_edit_commit`].
///
/// Preview mutates ECS before any `SetBsnField` exists. Capturing live values
/// at begin lets commit build undo baselines for derived (no-patch) components.
#[derive(Resource, Default)]
pub(crate) struct FieldEditSessions {
    /// Live field value at gesture start, keyed by entity + field.
    live_at_begin: std::collections::HashMap<FieldEditSessionKey, jackdaw_bsn::BsnValue>,
}

fn field_edit_session_targets(world: &World) -> Vec<Entity> {
    world
        .get_resource::<Selection>()
        .map(|selection| selection.entities.clone())
        .unwrap_or_default()
}

fn document_has_component_patch(world: &World, entity: Entity, type_path: &str) -> bool {
    let ast = world.resource::<jackdaw_bsn::SceneBsnAst>();
    ast.ast_for(entity)
        .is_some_and(|node| ast.find_patch_by_type_path(node, type_path).is_some())
}

fn clear_field_edit_session(world: &mut World, type_path: &str, field_path: &str) {
    let mut sessions = world.resource_mut::<FieldEditSessions>();
    sessions
        .live_at_begin
        .retain(|key, _| key.type_path != type_path || key.field_path != field_path);
}

fn peek_live_at_begin(
    world: &World,
    entity: Entity,
    type_path: &str,
    field_path: &str,
) -> Option<jackdaw_bsn::BsnValue> {
    world
        .resource::<FieldEditSessions>()
        .live_at_begin
        .get(&FieldEditSessionKey {
            entity,
            type_path: type_path.to_string(),
            field_path: field_path.to_string(),
        })
        .cloned()
}

/// Undo baseline for one target: authored document field, else what a list
/// element that leaves the field out holds, else `None` when the component
/// patch exists but the field does not (sparse absence), else
/// the live value captured at begin (derived), else the current live field.
fn resolve_field_edit_old_value(
    world: &World,
    entity: Entity,
    type_path: &str,
    field_path: &str,
) -> Option<jackdaw_bsn::BsnValue> {
    if let Some(authored) = authored_bsn_field(world, entity, type_path, field_path) {
        return Some(authored);
    }
    if let Some(omitted) = omitted_list_field(world, entity, type_path, field_path) {
        return Some(omitted);
    }
    if document_has_component_patch(world, entity, type_path) {
        // Sparse patch: field was not authored. Undo must remove it, not
        // write back the live default captured for cancel.
        return None;
    }
    peek_live_at_begin(world, entity, type_path, field_path)
        .or_else(|| live_bsn_field(world, entity, type_path, field_path))
}

/// Begin a field-edit gesture for the current selection.
///
/// Captures each target's live field value so later preview ticks can mutate
/// ECS without losing the pre-gesture baseline. Idempotent for entities that
/// already have an entry for this field.
pub(crate) fn field_edit_begin(world: &mut World, type_path: &str, field_path: &str) {
    let targets = field_edit_session_targets(world);
    if targets.is_empty() {
        return;
    }

    let already_captured: std::collections::HashSet<Entity> = world
        .resource::<FieldEditSessions>()
        .live_at_begin
        .keys()
        .filter(|key| key.type_path == type_path && key.field_path == field_path)
        .map(|key| key.entity)
        .collect();

    let mut to_capture: Vec<(Entity, jackdaw_bsn::BsnValue)> = Vec::new();
    for &entity in &targets {
        if already_captured.contains(&entity) {
            continue;
        }
        if let Some(live) = live_bsn_field(world, entity, type_path, field_path) {
            to_capture.push((entity, live));
        }
    }
    if to_capture.is_empty() {
        return;
    }
    let mut sessions = world.resource_mut::<FieldEditSessions>();
    for (entity, live) in to_capture {
        sessions.live_at_begin.insert(
            FieldEditSessionKey {
                entity,
                type_path: type_path.to_string(),
                field_path: field_path.to_string(),
            },
            live,
        );
    }
}

/// Preview a field value on live ECS for the current selection.
///
/// Does not touch the scene document or mint undo. Calls [`field_edit_begin`]
/// so a baseline exists before the first write.
pub(crate) fn field_edit_preview(
    world: &mut World,
    type_path: &str,
    field_path: &str,
    value: &serde_json::Value,
) {
    if crate::definition_assets::preview_definition_field(world, type_path, field_path, value) {
        return;
    }
    field_edit_begin(world, type_path, field_path);
    let targets = field_edit_session_targets(world);
    for target in targets {
        crate::play_sync::note_drag_tick(world, target, type_path, field_path);
        apply_previewed_value(world, target, type_path, field_path, value);
    }
}

fn apply_previewed_value(
    world: &mut World,
    target: Entity,
    type_path: &str,
    field_path: &str,
    value: &serde_json::Value,
) {
    if !apply_json_map_entry_to_ecs(world, target, type_path, field_path, value) {
        apply_json_field_to_ecs(world, target, type_path, field_path, value);
    }
}

/// Put back on every target of a previewed gesture the value it held when the
/// gesture began, and close the gesture without recording anything.
pub(crate) fn field_edit_cancel(world: &mut World, type_path: &str, field_path: &str) {
    if crate::definition_assets::cancel_definition_field(world, type_path, field_path) {
        return;
    }
    for target in field_edit_session_targets(world) {
        match peek_live_at_begin(world, target, type_path, field_path) {
            Some(start) => {
                jackdaw_bsn::write_live_field(world, target, type_path, field_path, &start);
            }
            None => mirror_document_field(world, target, type_path, field_path),
        }
    }
    clear_field_edit_session(world, type_path, field_path);
}

/// Whether a field-edit gesture on `entity` is still open.
pub(crate) fn field_edit_is_open(
    world: &World,
    entity: Entity,
    type_path: &str,
    field_path: &str,
) -> bool {
    peek_live_at_begin(world, entity, type_path, field_path).is_some()
}

/// Close a field-edit gesture on `entity` that will not be committed.
pub(crate) fn forget_field_edit_on(
    world: &mut World,
    entity: Entity,
    type_path: &str,
    field_path: &str,
) {
    world
        .resource_mut::<FieldEditSessions>()
        .live_at_begin
        .remove(&FieldEditSessionKey {
            entity,
            type_path: type_path.to_string(),
            field_path: field_path.to_string(),
        });
}

/// Commit a field edit: build [`SetBsnField`] commands from session / document
/// baselines, execute them, push history, and clear the gesture session.
///
/// A target whose component the running binding preview drives is dropped
/// here: the evaluator rewrites that value every frame.
pub(crate) fn field_edit_commit(
    world: &mut World,
    type_path: &str,
    field_path: &str,
    new_json: &serde_json::Value,
    group_label: &str,
) {
    if let Err(refused) = try_field_edit_commit(world, type_path, field_path, new_json, group_label)
    {
        warn!("{refused}");
    }
}

/// [`field_edit_commit`], refused when no target took the value: it does not
/// read as the field's type, the path names no field, or the running preview
/// drives the component. A refusal records nothing.
pub(crate) fn try_field_edit_commit(
    world: &mut World,
    type_path: &str,
    field_path: &str,
    new_json: &serde_json::Value,
    group_label: &str,
) -> Result<(), FieldEditRefused> {
    if crate::definition_assets::commit_definition_field(world, type_path, field_path, new_json) {
        return Ok(());
    }
    // Immediate commits (no prior preview) still need a derived baseline.
    field_edit_begin(world, type_path, field_path);
    let targets = field_edit_session_targets(world);
    if targets.is_empty() {
        return Err(FieldEditRefused(format!(
            "{type_path}: nothing selected to set `{field_path}` on"
        )));
    }
    let mut edits = Vec::new();
    let mut refused = None;
    let mut unchanged = false;
    for &target in &targets {
        let (path, new_value) =
            match field_edit_to_bsn_value(world, target, type_path, field_path, new_json) {
                Ok(edit) => edit,
                Err(why) => {
                    refused.get_or_insert(why);
                    continue;
                }
            };
        match set_bsn_field_command(world, target, type_path, &path, new_value) {
            Ok(edit) => edits.push(edit),
            Err(FieldEditSkip::Unchanged) => {
                unchanged = true;
                // A drag that ends or is cancelled where it began: the document
                // is right, the entity may still hold the drag's last tick.
                apply_previewed_value(world, target, type_path, field_path, new_json);
            }
            Err(FieldEditSkip::Previewed) => {
                refused.get_or_insert(previewed(type_path));
            }
        }
    }
    let taken = unchanged || !edits.is_empty();
    clear_field_edit_session(world, type_path, field_path);
    push_field_edits(world, edits, group_label);
    match refused {
        Some(why) if !taken => Err(why),
        _ => Ok(()),
    }
}

/// Set one field on one entity's component, as one undo entry. Unlike
/// `field_edit_commit`, which writes the whole selection, this writes only
/// the named entity.
///
/// Returns whether the value was taken; `false` when the JSON does not
/// convert to the field's type or the running preview drives the component.
pub fn field_edit_commit_on(
    world: &mut World,
    entity: Entity,
    type_path: &str,
    field_path: &str,
    new_json: &serde_json::Value,
) -> bool {
    try_field_edit_commit_on(world, entity, type_path, field_path, new_json).is_ok()
}

/// [`field_edit_commit_on`], saying why when the value was not taken.
pub(crate) fn try_field_edit_commit_on(
    world: &mut World,
    entity: Entity,
    type_path: &str,
    field_path: &str,
    new_json: &serde_json::Value,
) -> Result<(), FieldEditRefused> {
    let (path, new_value) =
        field_edit_to_bsn_value(world, entity, type_path, field_path, new_json)?;
    match set_bsn_field_command(world, entity, type_path, &path, new_value) {
        Ok(edit) => {
            push_field_edits(world, vec![edit], "Set field");
            Ok(())
        }
        Err(FieldEditSkip::Unchanged) => {
            // Nothing to record, but the live component may have drifted
            // from the document; put the document's value back on it.
            mirror_document_field(world, entity, type_path, &path);
            Ok(())
        }
        Err(FieldEditSkip::Previewed) => Err(previewed(type_path)),
    }
}

fn previewed(type_path: &str) -> FieldEditRefused {
    FieldEditRefused(format!(
        "{}: `{type_path}`",
        crate::preview_context::PREVIEW_EDIT_REFUSED
    ))
}

/// Why [`set_bsn_field_command`] built no command.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FieldEditSkip {
    /// The field already holds the value; an entry would undo to itself.
    Unchanged,
    /// The running binding preview drives the component and rewrites it every
    /// frame.
    Previewed,
}

/// A [`SetBsnField`] writing `new_value` to `field_path` of `entity`'s
/// `type_path`, undoing to what the field holds now. Every field edit builds
/// its command here.
pub(crate) fn set_bsn_field_command(
    world: &World,
    entity: Entity,
    type_path: &str,
    field_path: &str,
    new_value: jackdaw_bsn::BsnValue,
) -> Result<SetBsnField, FieldEditSkip> {
    if crate::preview_context::preview_writes_type_path(world, entity, type_path) {
        warn!(
            "{}: `{type_path}` on {entity}",
            crate::preview_context::PREVIEW_EDIT_REFUSED
        );
        return Err(FieldEditSkip::Previewed);
    }
    let old_value = resolve_field_edit_old_value(world, entity, type_path, field_path);
    if old_value.as_ref() == Some(&new_value) {
        return Err(FieldEditSkip::Unchanged);
    }
    Ok(SetBsnField {
        entity,
        type_path: type_path.to_string(),
        field_path: field_path.to_string(),
        old_value,
        new_value,
        was_derived: false,
    })
}

/// Execute `edits` and push them as one history entry.
pub(crate) fn push_field_edits(world: &mut World, edits: Vec<SetBsnField>, group_label: &str) {
    push_executed_edits(world, Vec::new(), edits, group_label);
}

/// Execute `edits` and push them after the already executed `done` as one
/// history entry: alone when there is one, grouped under `group_label` when
/// there are more, and nothing when there are none.
pub(crate) fn push_executed_edits(
    world: &mut World,
    mut done: Vec<Box<dyn EditorCommand>>,
    edits: Vec<SetBsnField>,
    group_label: &str,
) {
    for mut edit in edits {
        edit.execute(world);
        done.push(Box::new(edit));
    }
    let entry: Box<dyn EditorCommand> = match done.len() {
        0 => return,
        1 => done.pop().expect("one command"),
        _ => Box::new(CommandGroup {
            label: group_label.to_string(),
            commands: done,
        }),
    };
    world.resource_mut::<CommandHistory>().push_executed(entry);
}

/// Set one field on one entity's component, as one undo entry, undoing to the
/// baseline the caller supplies rather than one read back off the live value.
///
/// An asset `Handle<T>` reflects as no path at all, so a row that already
/// knows the file the handle names hands that path over and undo puts it back.
pub(crate) fn field_edit_commit_on_from(
    world: &mut World,
    entity: Entity,
    type_path: &str,
    field_path: &str,
    new_json: &serde_json::Value,
    baseline: jackdaw_bsn::BsnValue,
) -> bool {
    let key = FieldEditSessionKey {
        entity,
        type_path: type_path.to_string(),
        field_path: field_path.to_string(),
    };
    let held = world
        .resource_mut::<FieldEditSessions>()
        .live_at_begin
        .insert(key.clone(), baseline);
    let written = field_edit_commit_on(world, entity, type_path, field_path, new_json);
    let mut sessions = world.resource_mut::<FieldEditSessions>();
    match held {
        Some(held) => sessions.live_at_begin.insert(key, held),
        None => sessions.live_at_begin.remove(&key),
    };
    written
}

pub struct SetTransform {
    pub entity: Entity,
    pub old_transform: Transform,
    pub new_transform: Transform,
}

impl EditorCommand for SetTransform {
    fn execute(&mut self, world: &mut World) {
        self.entity = live_entity(world, self.entity);
        if let Some(mut transform) = world.get_mut::<Transform>(self.entity) {
            *transform = self.new_transform;
        }
        sync_component_to_ast::<Transform>(
            world,
            self.entity,
            "bevy_transform::components::transform::Transform",
            &self.new_transform,
        );
    }

    fn undo(&mut self, world: &mut World) {
        self.entity = live_entity(world, self.entity);
        if let Some(mut transform) = world.get_mut::<Transform>(self.entity) {
            *transform = self.old_transform;
        }
        sync_component_to_ast::<Transform>(
            world,
            self.entity,
            "bevy_transform::components::transform::Transform",
            &self.old_transform,
        );
    }

    fn description(&self) -> &str {
        "Set transform"
    }

    fn sync_after_external_execute(&self, world: &mut World) {
        // Live-drag paths (gizmo, modal transform) mutate the ECS
        // Transform every frame. By the time the command reaches the
        // history, the ECS is already at `new_transform`. Only the
        // AST sync still needs to happen.
        sync_component_to_ast::<Transform>(
            world,
            self.entity,
            "bevy_transform::components::transform::Transform",
            &self.new_transform,
        );
    }
}

pub struct ReparentEntity {
    pub entity: Entity,
    pub old_parent: Option<Entity>,
    pub new_parent: Option<Entity>,
    /// The sibling slot the entity left, read by every execute so undo puts
    /// it back there.
    pub old_index: Option<usize>,
}

impl ReparentEntity {
    fn relive(&mut self, world: &World) {
        self.entity = live_entity(world, self.entity);
        self.old_parent = self.old_parent.map(|parent| live_entity(world, parent));
        self.new_parent = self.new_parent.map(|parent| live_entity(world, parent));
    }
}

impl EditorCommand for ReparentEntity {
    fn execute(&mut self, world: &mut World) {
        self.relive(world);
        self.old_index = Some(HierarchyLocation::from_world(world, self.entity).index);
        set_hierarchy_location(
            world,
            self.entity,
            HierarchyLocation {
                parent: self.new_parent,
                index: usize::MAX,
            },
        );
    }

    fn undo(&mut self, world: &mut World) {
        self.relive(world);
        set_hierarchy_location(
            world,
            self.entity,
            HierarchyLocation {
                parent: self.old_parent,
                index: self.old_index.unwrap_or(usize::MAX),
            },
        );
    }

    fn description(&self) -> &str {
        "Reparent entity"
    }
}

/// Exact authored position of an entity in Jackdaw's ordered hierarchy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HierarchyLocation {
    pub parent: Option<Entity>,
    pub index: usize,
}

impl HierarchyLocation {
    /// The same place, its parent named by the entity holding that parent now.
    pub fn live(self, world: &World) -> Self {
        Self {
            parent: self.parent.map(|parent| live_entity(world, parent)),
            index: self.index,
        }
    }

    /// Read an entity's current parent and sibling index.
    pub fn from_world(world: &World, entity: Entity) -> Self {
        let parent = world.get::<ChildOf>(entity).map(ChildOf::parent);
        let index = parent
            .and_then(|parent| world.get::<Children>(parent))
            .and_then(|children| children.iter().position(|child| child == entity))
            .unwrap_or_else(|| {
                let Some(ast) = world.get_resource::<jackdaw_bsn::SceneBsnAst>() else {
                    return 0;
                };
                let Some(node) = ast.ast_for(entity) else {
                    return 0;
                };
                ast.roots
                    .iter()
                    .position(|candidate| *candidate == node)
                    .unwrap_or(0)
            });
        Self { parent, index }
    }
}

/// Undoable reparent/reorder to an exact ordered location. `ReparentEntity`
/// is the same move without a sibling index.
pub struct MoveEntity {
    pub entity: Entity,
    pub old: HierarchyLocation,
    pub new: HierarchyLocation,
}

impl MoveEntity {
    pub fn new(world: &World, entity: Entity, new: HierarchyLocation) -> Self {
        Self {
            entity,
            old: HierarchyLocation::from_world(world, entity),
            new,
        }
    }
}

impl MoveEntity {
    fn relive(&mut self, world: &World) {
        self.entity = live_entity(world, self.entity);
        self.old = self.old.live(world);
        self.new = self.new.live(world);
    }
}

impl EditorCommand for MoveEntity {
    fn execute(&mut self, world: &mut World) {
        self.relive(world);
        set_hierarchy_location(world, self.entity, self.new);
    }

    fn undo(&mut self, world: &mut World) {
        self.relive(world);
        set_hierarchy_location(world, self.entity, self.old);
    }

    fn description(&self) -> &str {
        "Move entity"
    }
}

/// Reparent `entity` under `parent` (or to top-level if `None`), keeping
/// the live scene document authoritative: the node's place in the document
/// hierarchy is the source of truth; the ECS `ChildOf` is mirrored from it
/// so the visual scene tracks the document. Preserves the entity's world
/// position across the move.
///
/// Any code path that needs to change an entity's parent should call
/// this (or push `ReparentEntity` through the command history) -- never
/// `world.entity_mut(e).insert(ChildOf(..))` directly. Bypassing the
/// document update leaves the node's parent stale, and later consumers
/// (prefab save, scene serialization, tab swap) read the document and
/// silently disagree with the visible hierarchy.
pub(crate) fn set_parent(world: &mut World, entity: Entity, parent: Option<Entity>) {
    set_hierarchy_location(
        world,
        entity,
        HierarchyLocation {
            parent,
            index: usize::MAX,
        },
    );
}

/// Whether a placement re-expresses the entity's world position against its
/// new parent.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WorldTransform {
    /// The entity is already somewhere: keep it there by writing a new local
    /// `Transform` measured against the new parent.
    Keep,
    /// The entity is freshly spawned, so its `GlobalTransform` still reads
    /// identity and there is no position worth preserving.
    Unplaced,
}

/// Apply an exact ordered hierarchy location to both the live ECS and BSN
/// document while preserving an entity's world-space transform.
pub fn set_hierarchy_location(world: &mut World, entity: Entity, location: HierarchyLocation) {
    place_entity(world, entity, location, WorldTransform::Keep);
}

/// [`set_hierarchy_location`] saying whether the entity has a world position
/// worth keeping.
pub fn place_entity(
    world: &mut World,
    entity: Entity,
    location: HierarchyLocation,
    transform: WorldTransform,
) {
    // A move recorded before the scene was respawned names entities the
    // document no longer holds. Undoing it moves nothing rather than taking
    // the editor down with it.
    if world.get_entity(entity).is_err() {
        warn!("{entity} is no longer in the scene, so its move was skipped");
        return;
    }
    if let Some(parent) = location.parent
        && world.get_entity(parent).is_err()
    {
        warn!("{parent} is no longer in the scene, so the move under it was skipped");
        return;
    }
    let current_world = (transform == WorldTransform::Keep)
        .then(|| jackdaw_scene_types::unsorted_global(world, entity))
        .flatten();
    let new_parent_world = location
        .parent
        .and_then(|parent| jackdaw_scene_types::unsorted_global(world, parent));

    jackdaw_bsn::sync_hierarchy_to_ast_at(world, entity, location.parent, location.index);

    match location.parent {
        Some(parent) => {
            // `insert_children` removes the entity before re-inserting it,
            // so a child already under this parent shifts one slot.
            let index = world
                .get::<Children>(parent)
                .map(|children| {
                    let already = children.iter().any(|child| child == entity);
                    location.index.min(children.len() - usize::from(already))
                })
                .unwrap_or(0);
            world.entity_mut(parent).insert_children(index, &[entity]);
        }
        None => {
            world.entity_mut(entity).remove::<ChildOf>();
        }
    }

    let new_transform =
        if let (Some(world_tf), Some(parent_world)) = (current_world, new_parent_world) {
            Some(Transform::from_matrix(
                (parent_world.affine().inverse() * world_tf.affine()).into(),
            ))
        } else if location.parent.is_none() {
            current_world.map(|w| Transform::from_matrix(w.affine().into()))
        } else {
            None
        };
    if let Some(new_tf) = new_transform
        && let Some(mut tf) = world.get_mut::<Transform>(entity)
    {
        *tf = new_tf;
    }
    if let Some(new_tf) = new_transform {
        sync_component_to_ast(
            world,
            entity,
            "bevy_transform::components::transform::Transform",
            &new_tf,
        );
    }
}

pub struct AddComponent {
    pub entity: Entity,
    pub type_id: TypeId,
    pub component_id: ComponentId,
    pub type_path: String,
    /// The value to add. The type's default when `None`.
    pub value: Option<Box<dyn Reflect>>,
}

impl AddComponent {
    pub fn new(
        entity: Entity,
        type_id: TypeId,
        component_id: ComponentId,
        type_path: String,
    ) -> Self {
        Self {
            entity,
            type_id,
            component_id,
            type_path,
            value: None,
        }
    }

    /// Add `value` rather than the type's default.
    pub fn with_value(mut self, value: Box<dyn Reflect>) -> Self {
        self.value = Some(value);
        self
    }
}

impl EditorCommand for AddComponent {
    fn execute(&mut self, world: &mut World) {
        self.entity = live_entity(world, self.entity);
        info!(
            "AddComponent::execute entered: type_path={}, type_id={:?}, component_id={:?}, entity={:?}",
            self.type_path, self.type_id, self.component_id, self.entity
        );
        if world
            .resource::<jackdaw_bsn::SceneBsnAst>()
            .ast_for(self.entity)
            .is_none()
        {
            warn!(
                "AddComponent: entity {:?} is not tracked in the scene document; \
                 {} was not added.",
                self.entity, self.type_path
            );
            return;
        }

        let registry = world.resource::<AppTypeRegistry>().clone();
        let registry = registry.read();

        let Some(registration) = registry.get(self.type_id) else {
            warn!(
                "AddComponent::execute: registry has no entry for type_id {:?} (type_path={})",
                self.type_id, self.type_path
            );
            return;
        };

        // `build_reflective_default` lets user components reach
        // the editor without `#[derive(Default)]` by walking
        // their fields recursively. Falls back to
        // `ReflectDefault` when the type opted in.
        let initial = match &self.value {
            Some(value) => value.reflect_clone().ok(),
            None => crate::reflect_default::build_reflective_default(self.type_id, &registry),
        };
        let Some(default_value) = initial else {
            warn!(
                "AddComponent::execute: type {} has no `ReflectDefault` and a field is an \
                 opaque type, list, map, or set with no default. Add `Default` to derives \
                 and `#[reflect(...)]`, or simplify the fields to reflected primitives.",
                self.type_path
            );
            return;
        };
        if registration.data::<ReflectComponent>().is_none() {
            warn!(
                "AddComponent::execute: type {} has no ReflectComponent. Add `Component` \
                 to `#[reflect(...)]`.",
                self.type_path
            );
            return;
        }
        drop(registry);

        sync_component_to_bsn_doc(world, self.entity, default_value.as_partial_reflect());

        // Insert through reflection so types without `ReflectDefault` still
        // land, and so `#[require]` companions appear the same way they do
        // on a fresh spawn. Remove/undo resync from the document; add does
        // not, because apply cannot rebuild every user type.
        info!(
            "AddComponent: inserting `{}` (type_id {:?}, component_id {:?}) on entity {:?}",
            self.type_path, self.type_id, self.component_id, self.entity
        );
        {
            let registry = world.resource::<AppTypeRegistry>().clone();
            let registry = registry.read();
            let Some(registration) = registry.get(self.type_id) else {
                return;
            };
            let Some(reflect_component) = registration.data::<ReflectComponent>() else {
                return;
            };
            reflect_component.insert(
                &mut world.entity_mut(self.entity),
                default_value.as_partial_reflect(),
                &registry,
            );
        }
        let has_after = world
            .get_entity(self.entity)
            .ok()
            .map(|e| e.archetype().components().contains(&self.component_id))
            .unwrap_or(false);
        info!(
            "AddComponent: post-insert, entity {:?} has component_id {:?}: {has_after}",
            self.entity, self.component_id
        );
    }

    fn undo(&mut self, world: &mut World) {
        self.entity = live_entity(world, self.entity);
        {
            let mut ast = world.resource_mut::<jackdaw_bsn::SceneBsnAst>();
            if let Some(node) = ast.ast_for(self.entity) {
                ast.remove_component_patch(node, &self.type_path);
            }
        }
        crate::scene_io::resync_entity_from_ast(world, self.entity);
        if let Ok(mut ec) = world.get_entity_mut(self.entity) {
            ec.insert(crate::inspector::InspectorDirty);
        }
    }

    fn description(&self) -> &str {
        "Add component"
    }
}

/// Add a project component to an entity as a document-only patch.
/// Project types are never registered as real ECS components in the
/// editor -- loading their code would leak -- so the component lives
/// purely in the scene document as a default-valued struct patch,
/// editable through the inspector's document path and materialized as
/// a real component only in the game binary at Play.
pub struct AddProjectComponent {
    pub entity: Entity,
    pub type_path: String,
}

impl AddProjectComponent {
    pub fn new(entity: Entity, type_path: String) -> Self {
        Self { entity, type_path }
    }
}

impl EditorCommand for AddProjectComponent {
    fn execute(&mut self, world: &mut World) {
        self.entity = live_entity(world, self.entity);
        let tuple = project_tuple_defaults(world, &self.type_path).is_some();
        let mut ast = world.resource_mut::<jackdaw_bsn::SceneBsnAst>();
        let Some(node) = ast.ast_for(self.entity) else {
            warn!(
                "AddProjectComponent: entity {:?} is not tracked in the scene document; \
                 project component {} cannot be added.",
                self.entity, self.type_path
            );
            return;
        };
        if ast.find_patch_by_type_path(node, &self.type_path).is_some() {
            return;
        }
        // A patch with no field overrides materializes as the type's
        // Default at Play; the inspector shows the schema defaults until a
        // field is edited (which writes an override). A tuple struct starts
        // as the bare type, since its values are positional.
        let patch = if tuple {
            jackdaw_bsn::BsnPatch::Type(self.type_path.clone())
        } else {
            jackdaw_bsn::BsnPatch::Struct(jackdaw_bsn::BsnStructData {
                type_path: self.type_path.clone(),
                fields: jackdaw_bsn::BsnStructFields(Vec::new()),
            })
        };
        let patch_entity = ast.world.spawn(patch).id();
        if let Some(patches) = ast.get_patches_mut(node) {
            patches.0.push(patch_entity);
        }

        if let Ok(mut ec) = world.get_entity_mut(self.entity) {
            ec.insert(crate::inspector::InspectorDirty);
        }
    }

    fn undo(&mut self, world: &mut World) {
        self.entity = live_entity(world, self.entity);
        {
            let mut ast = world.resource_mut::<jackdaw_bsn::SceneBsnAst>();
            if let Some(node) = ast.ast_for(self.entity) {
                ast.remove_component_patch(node, &self.type_path);
            }
        }
        if let Ok(mut ec) = world.get_entity_mut(self.entity) {
            ec.insert(crate::inspector::InspectorDirty);
        }
    }

    fn description(&self) -> &str {
        "Add component"
    }
}

/// Drop a project component's document patch. Project types have no live ECS
/// component in the editor, so this is the whole of the removal.
pub struct RemoveProjectComponent {
    pub entity: Entity,
    pub type_path: String,
    ast_snapshot: jackdaw_bsn::BsnPatch,
}

impl RemoveProjectComponent {
    pub fn from_world(world: &World, entity: Entity, type_path: String) -> Option<Self> {
        let ast = world.resource::<jackdaw_bsn::SceneBsnAst>();
        let ast_snapshot = ast.ast_for(entity).and_then(|node| {
            ast.find_patch_by_type_path(node, &type_path)
                .and_then(|pe| ast.get_patch(pe))
                .cloned()
        })?;
        Some(Self {
            entity,
            type_path,
            ast_snapshot,
        })
    }
}

impl EditorCommand for RemoveProjectComponent {
    fn execute(&mut self, world: &mut World) {
        self.entity = live_entity(world, self.entity);
        {
            let mut ast = world.resource_mut::<jackdaw_bsn::SceneBsnAst>();
            let Some(node) = ast.ast_for(self.entity) else {
                return;
            };
            if ast.find_patch_by_type_path(node, &self.type_path).is_none() {
                return;
            }
            ast.remove_component_patch(node, &self.type_path);
        }
        if let Ok(mut ec) = world.get_entity_mut(self.entity) {
            ec.insert(crate::inspector::InspectorDirty);
        }
    }

    fn undo(&mut self, world: &mut World) {
        self.entity = live_entity(world, self.entity);
        restore_ast_component_patch(
            world,
            self.entity,
            &self.type_path,
            self.ast_snapshot.clone(),
        );
        if let Ok(mut ec) = world.get_entity_mut(self.entity) {
            ec.insert(crate::inspector::InspectorDirty);
        }
    }

    fn description(&self) -> &str {
        "Remove component"
    }
}

pub struct RemoveComponent {
    pub entity: Entity,
    pub type_id: TypeId,
    pub component_id: ComponentId,
    pub type_path: String,
    /// Live value when the type was not in the document, so undo can put a
    /// derived component back without authoring it.
    derived_snapshot: Option<Box<dyn PartialReflect>>,
    /// Document patch snapshot for undo.
    ast_snapshot: Option<jackdaw_bsn::BsnPatch>,
}

impl RemoveComponent {
    pub fn from_world(
        world: &World,
        entity: Entity,
        type_id: TypeId,
        component_id: ComponentId,
        type_path: String,
    ) -> Self {
        let ast = world.resource::<jackdaw_bsn::SceneBsnAst>();
        let ast_snapshot = ast.ast_for(entity).and_then(|node| {
            ast.find_patch_by_type_path(node, &type_path)
                .and_then(|pe| ast.get_patch(pe))
                .cloned()
        });
        let derived_snapshot = if ast_snapshot.is_none() {
            let registry = world.resource::<AppTypeRegistry>().clone();
            let registry = registry.read();
            registry
                .get(type_id)
                .and_then(|registration| registration.data::<ReflectComponent>())
                .and_then(|reflect_component| {
                    let entity_ref = world.get_entity(entity).ok()?;
                    reflect_component.reflect(entity_ref)
                })
                .and_then(|value| value.to_dynamic().ok())
        } else {
            None
        };
        Self {
            entity,
            type_id,
            component_id,
            type_path,
            derived_snapshot,
            ast_snapshot,
        }
    }
}

impl EditorCommand for RemoveComponent {
    fn execute(&mut self, world: &mut World) {
        self.entity = live_entity(world, self.entity);
        let tracked = world
            .resource::<jackdaw_bsn::SceneBsnAst>()
            .ast_for(self.entity)
            .is_some();
        if tracked {
            {
                let mut ast = world.resource_mut::<jackdaw_bsn::SceneBsnAst>();
                if let Some(node) = ast.ast_for(self.entity) {
                    ast.remove_component_patch(node, &self.type_path);
                }
            }
            crate::scene_io::resync_entity_from_ast(world, self.entity);
        } else if let Ok(mut entity) = world.get_entity_mut(self.entity) {
            entity.remove_by_id(self.component_id);
        }
        if let Ok(mut ec) = world.get_entity_mut(self.entity) {
            ec.insert(crate::inspector::InspectorDirty);
        }
    }

    fn undo(&mut self, world: &mut World) {
        self.entity = live_entity(world, self.entity);
        if let Some(patch) = self.ast_snapshot.clone() {
            restore_ast_component_patch(world, self.entity, &self.type_path, patch);
            crate::scene_io::resync_entity_from_ast(world, self.entity);
        } else if let Some(snapshot) = &self.derived_snapshot {
            let registry = world.resource::<AppTypeRegistry>().clone();
            let registry = registry.read();
            if let Some(registration) = registry.get(self.type_id)
                && let Some(reflect_component) = registration.data::<ReflectComponent>()
                && let Ok(mut entity_mut) = world.get_entity_mut(self.entity)
            {
                reflect_component.insert(&mut entity_mut, snapshot.as_ref(), &registry);
            }
        }
        if let Ok(mut ec) = world.get_entity_mut(self.entity) {
            ec.insert(crate::inspector::InspectorDirty);
        }
    }

    fn description(&self) -> &str {
        "Remove component"
    }
}

/// Scene entities spawned during the call being watched. Outside a watched
/// call nothing is recorded.
#[derive(Resource, Default)]
pub struct SpawnedEntities {
    /// Whether a caller is waiting for this list.
    watching: bool,
    entities: Vec<Entity>,
}

impl SpawnedEntities {
    /// Start recording, discarding whatever the last call left.
    pub fn watch(world: &mut World) {
        let mut spawned = world.get_resource_or_init::<Self>();
        spawned.watching = true;
        spawned.entities.clear();
    }

    /// Stop recording and take what was spawned.
    pub fn take(world: &mut World) -> Vec<Entity> {
        let mut spawned = world.get_resource_or_init::<Self>();
        spawned.watching = false;
        std::mem::take(&mut spawned.entities)
    }

    /// Whether a caller is waiting for the list.
    pub(crate) fn is_watching(world: &World) -> bool {
        world
            .get_resource::<Self>()
            .is_some_and(|spawned| spawned.watching)
    }

    /// What has been recorded so far, leaving it for the caller waiting on it.
    pub(crate) fn peek(world: &World) -> Vec<Entity> {
        world
            .get_resource::<Self>()
            .map(|spawned| spawned.entities.clone())
            .unwrap_or_default()
    }

    /// Take the list being recorded out, for a call that dispatches calls of
    /// its own; [`Self::put_back`] restores it.
    pub(crate) fn set_aside(world: &mut World) -> Self {
        std::mem::take(&mut *world.get_resource_or_init::<Self>())
    }

    pub(crate) fn put_back(world: &mut World, held: Self) {
        *world.get_resource_or_init::<Self>() = held;
    }

    /// Record `entity` as spawned, if anyone is watching.
    pub(crate) fn record(world: &mut World, entity: Entity) {
        if let Some(mut spawned) = world.get_resource_mut::<Self>()
            && spawned.watching
        {
            spawned.entities.push(entity);
        }
    }

    /// Forget `entity`, for a command that has just taken its spawn back.
    fn forget(world: &mut World, entity: Entity) {
        if let Some(mut spawned) = world.get_resource_mut::<Self>() {
            spawned.entities.retain(|&recorded| recorded != entity);
        }
    }
}

pub struct SpawnEntity {
    /// The entity that was spawned (set after first execute).
    pub spawned: Option<Entity>,
    /// Builder function that spawns the entity and returns its Entity id.
    pub spawn_fn: Box<dyn Fn(&mut World) -> Entity + Send + Sync>,
    pub label: String,
    /// The document node the first execute spawned, which every redo spawns
    /// again so the entries above this one still find it.
    node: Option<SceneNodeId>,
}

impl SpawnEntity {
    pub fn new(
        spawn_fn: impl Fn(&mut World) -> Entity + Send + Sync + 'static,
        label: impl Into<String>,
    ) -> Self {
        Self {
            spawned: None,
            spawn_fn: Box::new(spawn_fn),
            label: label.into(),
            node: None,
        }
    }
}

impl EditorCommand for SpawnEntity {
    fn execute(&mut self, world: &mut World) {
        let entity = (self.spawn_fn)(world);
        match self.node {
            Some(node) => crate::scene_nodes::rename_node(world, entity, node),
            None => self.node = world.get::<SceneNodeId>(entity).copied(),
        }
        self.spawned = Some(entity);
        SpawnedEntities::record(world, entity);
    }

    fn undo(&mut self, world: &mut World) {
        if let Some(entity) = self.spawned.take() {
            let entity = live_entity(world, entity);
            SpawnedEntities::forget(world, entity);
            deselect_entities(world, &[entity]);
            despawn_scene_entity(world, entity);
        }
    }

    fn description(&self) -> &str {
        &self.label
    }
}

pub struct DespawnEntity {
    /// The entity as it stands in the world now, rewritten by every undo to
    /// whatever id the restore minted.
    pub entity: Entity,
    restore: Restore,
    /// Where the entity sat before the despawn, so undo can put it back.
    pub location: HierarchyLocation,
    pub label: String,
}

/// What undoing a despawn spawns again.
enum Restore {
    /// The entity's document subtree, spawned the way a scene load spawns it.
    Document(Box<jackdaw_bsn::SceneBsnAst>),
    /// A world snapshot, for an entity the document does not hold.
    World {
        /// The id the snapshot was taken under, and so the only id a
        /// restore's entity map answers to.
        snapshot_root: Entity,
        scene: DynamicWorld,
        /// The snapshot's entities parents first, each list of siblings in
        /// order.
        hierarchy_order: Vec<Entity>,
    },
}

impl DespawnEntity {
    /// Record `entity` as it was authored: its document subtree, or a world
    /// snapshot when the document does not hold it. Preview writes are
    /// suspended around a world snapshot, so a running preview's values are
    /// not captured.
    pub fn from_world(world: &mut World, entity: Entity) -> Self {
        let location = HierarchyLocation::from_world(world, entity);
        let restore = match document_subtree(world, entity) {
            Some(document) => Restore::Document(Box::new(document)),
            None => {
                let held = crate::preview_context::suspend_preview_writes(world);
                let mut hierarchy_order = Vec::new();
                collect_entity_ids(world, entity, &mut hierarchy_order);
                let scene = snapshot_entities(world, &hierarchy_order);
                crate::preview_context::resume_preview_writes(world, held);
                Restore::World {
                    snapshot_root: entity,
                    scene,
                    hierarchy_order,
                }
            }
        };
        Self {
            entity,
            restore,
            location,
            label: format!("Despawn entity {entity}"),
        }
    }
}

/// A document holding a copy of `entity`'s node and everything under it.
fn document_subtree(world: &World, entity: Entity) -> Option<jackdaw_bsn::SceneBsnAst> {
    let live = world.get_resource::<jackdaw_bsn::SceneBsnAst>()?;
    let node = live.ast_for(entity)?;
    let mut copy = jackdaw_bsn::SceneBsnAst::default();
    jackdaw_bsn::clone_subtree_into(&mut copy, live, node, None);
    Some(copy)
}

impl EditorCommand for DespawnEntity {
    fn execute(&mut self, world: &mut World) {
        self.entity = live_entity(world, self.entity);
        deselect_entities(world, &[self.entity]);
        despawn_scene_entity(world, self.entity);
    }

    fn undo(&mut self, world: &mut World) {
        self.location = self.location.live(world);
        // A parent that has gone since leaves the entity at the top.
        let location = HierarchyLocation {
            parent: self
                .location
                .parent
                .filter(|parent| world.get_entity(*parent).is_ok()),
            index: self.location.index,
        };
        let restored = match &self.restore {
            Restore::Document(document) => spawn_document_subtree(world, document, location.parent),
            Restore::World {
                snapshot_root,
                scene,
                hierarchy_order,
            } => {
                let scene = snapshot_rebuild(scene);
                let mut entity_map = EntityHashMap::default();
                let _ = scene.write_to_world(world, &mut entity_map);
                relink_restored_children(world, hierarchy_order, &entity_map);
                let restored = entity_map.get(snapshot_root).copied();
                if let Some(entity) = restored {
                    crate::scene_io::register_entity_in_ast(world, entity);
                }
                restored
            }
        };
        if let Some(entity) = restored {
            self.entity = entity;
        }
        place_entity(world, self.entity, location, WorldTransform::Unplaced);
        crate::hierarchy::sync_outliner_row_order(world, location.parent);
    }

    fn description(&self) -> &str {
        &self.label
    }
}

/// Graft `document`'s root under `parent` in the live document and spawn it,
/// returning the entity spawned for the root.
fn spawn_document_subtree(
    world: &mut World,
    document: &jackdaw_bsn::SceneBsnAst,
    parent: Option<Entity>,
) -> Option<Entity> {
    let &root = document.roots.first()?;
    let (node, parent) = {
        let mut live = world.resource_mut::<jackdaw_bsn::SceneBsnAst>();
        let parent_node = parent.and_then(|parent| live.ast_for(parent));
        let node = jackdaw_bsn::clone_subtree_into(&mut live, document, root, parent_node);
        (node, parent_node.and(parent))
    };
    let mut spawned = Vec::new();
    jackdaw_bsn::spawn_ast_node(world, node, parent, &mut spawned);
    jackdaw_bsn::apply_dirty_ast_patches(world);
    spawned.first().copied()
}

/// Create a `DynamicWorldBuilder` that excludes computed components which become
/// stale when restored (Children references dead mesh entities, visibility flags
/// block rendering).
pub(crate) fn filtered_scene_builder<'w>(
    world: &'w World,
    type_registry: &'w bevy::reflect::TypeRegistry,
) -> DynamicWorldBuilder<'w> {
    DynamicWorldBuilder::from_world(world, type_registry)
        .deny_component::<Children>()
        .deny_component::<GlobalTransform>()
        .deny_component::<InheritedVisibility>()
        .deny_component::<ViewVisibility>()
}

/// Deselect the given entities: remove the `Selected` component and purge them
/// from the `Selection` resource. Call this before despawn so Selection does
/// not keep ids of entities that no longer exist.
pub(crate) fn deselect_entities(world: &mut World, entities: &[Entity]) {
    for &entity in entities {
        if let Ok(mut ec) = world.get_entity_mut(entity) {
            ec.remove::<Selected>();
        }
    }
    let mut selection = world.resource_mut::<Selection>();
    selection.entities.retain(|e| !entities.contains(e));
}

/// Remove `entity` from the live BSN document, then despawn it from ECS.
pub fn despawn_scene_entity(world: &mut World, entity: Entity) {
    jackdaw_bsn::delete_entity_from_ast(world, entity);
    if let Ok(entity_mut) = world.get_entity_mut(entity) {
        entity_mut.despawn();
    }
}

/// A `DynamicWorld` snapshot of `entities`.
fn snapshot_entities(world: &World, entities: &[Entity]) -> DynamicWorld {
    let type_registry = world.resource::<AppTypeRegistry>().read();
    filtered_scene_builder(world, &type_registry)
        .extract_entities(entities.iter().copied())
        .build()
}

/// Put each restored entity back on its parent's `Children`, in
/// `hierarchy_order`. Writing a snapshot skips relationship hooks and the
/// snapshot holds no `Children`, so a restored `ChildOf` alone leaves the
/// parent unaware of the child.
fn relink_restored_children(
    world: &mut World,
    hierarchy_order: &[Entity],
    entity_map: &EntityHashMap<Entity>,
) {
    for restored in hierarchy_order
        .iter()
        .filter_map(|entity| entity_map.get(entity).copied())
    {
        let Some(parent) = world.get::<ChildOf>(restored).map(ChildOf::parent) else {
            continue;
        };
        if world.get_entity(parent).is_ok() {
            world.entity_mut(restored).insert(ChildOf(parent));
        }
    }
}

/// The entities the world-asset spawner built under `entity` from its model.
/// The model's source builds them again, so a snapshot leaves them out.
fn model_instance_entities(world: &World, entity: Entity) -> EntityHashSet {
    let (Some(instance), Some(spawner)) = (
        world.get::<WorldInstance>(entity),
        world.get_resource::<WorldInstanceSpawner>(),
    ) else {
        return EntityHashSet::default();
    };
    spawner.iter_instance_entities(**instance).collect()
}

pub(crate) fn collect_entity_ids(world: &World, entity: Entity, out: &mut Vec<Entity>) {
    out.push(entity);
    if let Some(children) = world.get::<Children>(entity) {
        let model_instance = model_instance_entities(world, entity);
        for child in children.iter() {
            if model_instance.contains(&child) {
                continue;
            }
            // A dangling child reference (e.g. left by an older duplicate) points at a
            // despawned entity; skip it so callers never feed it to DynamicSceneBuilder.
            if world.get_entity(child).is_err() {
                continue;
            }
            // Skip editor-only entities and runtime-generated children
            // (e.g. BrushMeshChunk meshes). Including NonSerializable
            // children causes them to be restored as orphans at origin
            // after undo, while the parent regenerates its own.
            if world.get::<EditorEntity>(child).is_some()
                || world.get::<crate::NonSerializable>(child).is_some()
            {
                continue;
            }
            collect_entity_ids(world, child, out);
        }
    }
}

/// Rebuild a `DynamicWorld` by copying its entity data (since `DynamicWorld` doesn't impl Clone).
pub(crate) fn snapshot_rebuild(scene: &DynamicWorld) -> DynamicWorld {
    DynamicWorld {
        resources: scene
            .resources
            .iter()
            .filter_map(|r| r.to_dynamic().ok())
            .collect(),
        entities: scene
            .entities
            .iter()
            .map(|e| bevy::world_serialization::DynamicEntity {
                entity: e.entity,
                components: e
                    .components
                    .iter()
                    .filter_map(|c| c.to_dynamic().ok())
                    .collect(),
            })
            .collect(),
    }
}

// ============================== Document-First Commands ==============================

/// Write a field into the live [`jackdaw_bsn::SceneBsnAst`] document, promote
/// the component to authored if it was derived, and mirror the change onto
/// the live ECS entity. The dispatched field-edit command for inspector and
/// tool edits.
pub struct SetBsnField {
    pub entity: Entity,
    pub type_path: String,
    pub field_path: String,
    /// Pre-edit baseline for undo. `None` when the field/component did not
    /// exist before this edit; undo then removes what execute authored.
    ///
    /// For derived (ECS-only) components, callers should supply the pre-edit
    /// live value via `field_edit_commit` / the gesture session. If still
    /// `None` at execute, the live field is captured as a fallback for
    /// immediate edits that never preview-mutated ECS.
    pub old_value: Option<jackdaw_bsn::BsnValue>,
    pub new_value: jackdaw_bsn::BsnValue,
    /// True when execute authored an override for a component that was not
    /// already in the document: either a derived (ECS-only) component, or a
    /// project (document-only) component. Undo drops that override patch;
    /// for derived components the live ECS value stays (optionally restored
    /// from [`Self::old_value`]).
    pub was_derived: bool,
}

/// Reflect type path of [`Name`], which the document stores as a
/// [`jackdaw_bsn::BsnPatch::Name`] reference patch rather than a component
/// patch. [`SetBsnField`] routes edits of this type through the name patch.
pub(crate) const NAME_TYPE_PATH: &str = "bevy_ecs::name::Name";

/// The string carried by a [`jackdaw_bsn::BsnValue`], for name edits.
fn bsn_value_string(value: &jackdaw_bsn::BsnValue) -> Option<&str> {
    match value {
        jackdaw_bsn::BsnValue::String(s) => Some(s.as_str()),
        _ => None,
    }
}

/// Give a scene node a new name, in the document and on the live entity.
pub(crate) fn rename_scene_node(world: &mut World, entity: Entity, name: &str) {
    {
        let mut document = world.resource_mut::<jackdaw_bsn::SceneBsnAst>();
        if let Some(node) = document.ast_for(entity) {
            set_name_patch(&mut document, node, Some(name));
        }
    }
    world.entity_mut(entity).insert(Name::new(name.to_string()));
}

/// Set, replace, or remove the [`jackdaw_bsn::BsnPatch::Name`] patch on a
/// document node.
pub(crate) fn set_name_patch(ast: &mut jackdaw_bsn::SceneBsnAst, node: Entity, name: Option<&str>) {
    let existing = ast.get_patches(node).and_then(|patches| {
        patches
            .0
            .iter()
            .copied()
            .find(|&pe| matches!(ast.get_patch(pe), Some(jackdaw_bsn::BsnPatch::Name(_))))
    });
    match name {
        Some(name) => {
            if let Some(pe) = existing {
                ast.set_patch(pe, jackdaw_bsn::BsnPatch::Name(name.to_string()));
            } else {
                let pe = ast
                    .world
                    .spawn(jackdaw_bsn::BsnPatch::Name(name.to_string()))
                    .id();
                if let Some(patches) = ast.get_patches_mut(node) {
                    patches.0.insert(0, pe);
                }
            }
        }
        None => {
            if let Some(pe) = existing {
                if let Some(patches) = ast.get_patches_mut(node) {
                    patches.0.retain(|&x| x != pe);
                }
                ast.world.despawn(pe);
            }
        }
    }
}

impl SetBsnField {
    /// A name edit. `authored` is the name the document's `#name` patch holds
    /// now, `None` when the node has none; `live` is the name it shows now.
    /// Undo restores `authored`, and when there was no patch it removes the
    /// patch and puts `live` back on the entity.
    pub(crate) fn name(
        entity: Entity,
        authored: Option<String>,
        live: Option<String>,
        new_name: String,
    ) -> Self {
        let was_derived = authored.is_none();
        Self {
            entity,
            type_path: NAME_TYPE_PATH.to_string(),
            field_path: String::new(),
            old_value: authored.or(live).map(jackdaw_bsn::BsnValue::String),
            new_value: jackdaw_bsn::BsnValue::String(new_name),
            was_derived,
        }
    }

    /// Write an entity name into the document's `#name` reference patch and
    /// mirror it onto the live ECS entity. `None` removes both.
    fn apply_name(&self, world: &mut World, name: Option<&str>) {
        self.apply_name_split(world, name, name);
    }

    fn apply_name_split(&self, world: &mut World, doc: Option<&str>, name: Option<&str>) {
        {
            let mut ast = world.resource_mut::<jackdaw_bsn::SceneBsnAst>();
            if let Some(node) = ast.ast_for(self.entity) {
                set_name_patch(&mut ast, node, doc);
            }
        }
        let Ok(mut entity_mut) = world.get_entity_mut(self.entity) else {
            return;
        };
        match name {
            Some(name) => {
                entity_mut.insert(Name::new(name.to_string()));
            }
            None => {
                entity_mut.remove::<Name>();
            }
        }
    }

    /// Re-apply this command's field from the document to the live entity, so
    /// ECS matches the document after execute or undo.
    fn mirror_patch_to_ecs(&self, world: &mut World) {
        mirror_document_field(world, self.entity, &self.type_path, &self.field_path);
    }
}

impl SetBsnField {
    fn write(&mut self, world: &mut World) {
        self.entity = live_entity(world, self.entity);
        // Names live in the document as `#name` reference patches, not
        // component patches, so route them through the name path.
        if self.type_path == NAME_TYPE_PATH {
            let new_name = bsn_value_string(&self.new_value)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            self.apply_name(world, new_name.as_deref());
            return;
        }
        let is_project = world
            .get_resource::<crate::project_types::ProjectTypes>()
            .is_some_and(|pt| pt.is_project_component(&self.type_path));
        let tuple_defaults = is_project
            .then(|| project_tuple_defaults(world, &self.type_path))
            .flatten();
        let had_patch = {
            let ast = world.resource::<jackdaw_bsn::SceneBsnAst>();
            ast.ast_for(self.entity)
                .is_some_and(|node| ast.find_patch_by_type_path(node, &self.type_path).is_some())
        };
        // Derived = on the live entity with no document patch. Project
        // components are document-only; a missing patch is still a first
        // author that undo should drop entirely.
        let live_before =
            !is_project && entity_has_reflected_component(world, self.entity, &self.type_path);
        // First override of a derived component, or a field of a sparse patch
        // that removing cannot restore because the type's default has no such
        // field: capture the pre-edit live field when the caller did not supply
        // a baseline.
        if self.old_value.is_none()
            && !self.field_path.is_empty()
            && live_before
            && (!had_patch || !default_holds_field(world, &self.type_path, &self.field_path))
        {
            self.old_value = live_bsn_field(world, self.entity, &self.type_path, &self.field_path);
        }
        if self.old_value.is_none() {
            self.old_value =
                omitted_list_field(world, self.entity, &self.type_path, &self.field_path);
        }
        {
            let registry = world.resource::<AppTypeRegistry>().clone();
            let registry = registry.read();
            let mut ast = world.resource_mut::<jackdaw_bsn::SceneBsnAst>();
            let Some(patches_entity) = ast.ast_for(self.entity) else {
                return;
            };
            if is_project {
                set_project_field(
                    &mut ast,
                    patches_entity,
                    &self.type_path,
                    &self.field_path,
                    self.new_value.clone(),
                    tuple_defaults.as_deref(),
                );
            } else {
                jackdaw_bsn::set_bsn_field(
                    &mut ast,
                    patches_entity,
                    &self.type_path,
                    &self.field_path,
                    self.new_value.clone(),
                    &registry,
                );
            }
            if !had_patch && (is_project || live_before) {
                self.was_derived = true;
                if live_before {
                    info!(
                        "Authored override for previously derived component '{}'",
                        self.type_path
                    );
                }
            }
        }
        // A project component has no real ECS counterpart to mirror into; the
        // document is the whole of its editor state.
        if !is_project {
            self.mirror_patch_to_ecs(world);
        }
    }

    fn unwrite(&mut self, world: &mut World) {
        self.entity = live_entity(world, self.entity);
        if self.type_path == NAME_TYPE_PATH {
            let old_name = self
                .old_value
                .as_ref()
                .and_then(bsn_value_string)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if self.was_derived {
                self.apply_name_split(world, None, old_name.as_deref());
            } else {
                self.apply_name(world, old_name.as_deref());
            }
            return;
        }
        // A missing old value means execute authored something that did not
        // exist before: a whole component (empty field path) or a single
        // field of a sparse patch. Undo removes what execute authored.
        let removes_component = self.field_path.is_empty() && self.old_value.is_none();
        let removes_field = !self.field_path.is_empty() && self.old_value.is_none();
        let is_project = world
            .get_resource::<crate::project_types::ProjectTypes>()
            .is_some_and(|pt| pt.is_project_component(&self.type_path));
        let tuple_defaults = is_project
            .then(|| project_tuple_defaults(world, &self.type_path))
            .flatten();
        {
            let registry = world.resource::<AppTypeRegistry>().clone();
            let registry = registry.read();
            let mut ast = world.resource_mut::<jackdaw_bsn::SceneBsnAst>();
            let Some(patches_entity) = ast.ast_for(self.entity) else {
                return;
            };
            if self.was_derived {
                // Drop the override so the component is derived (or absent
                // from the document) again. Restore the pre-edit live field
                // onto the temporary patch when one exists, so mirror can
                // put ECS back before the patch is removed.
                if let Some(old_value) = &self.old_value {
                    jackdaw_bsn::set_bsn_field(
                        &mut ast,
                        patches_entity,
                        &self.type_path,
                        &self.field_path,
                        old_value.clone(),
                        &registry,
                    );
                }
            } else if removes_component {
                ast.remove_component_patch(patches_entity, &self.type_path);
            } else if removes_field && tuple_defaults.is_some() {
                remove_project_tuple_field(
                    &mut ast,
                    patches_entity,
                    &self.type_path,
                    &self.field_path,
                    tuple_defaults.as_deref().unwrap_or_default(),
                );
            } else if removes_field {
                jackdaw_bsn::remove_bsn_field(
                    &mut ast,
                    patches_entity,
                    &self.type_path,
                    &self.field_path,
                );
            } else if let Some(old_value) = &self.old_value {
                if is_project {
                    set_project_field(
                        &mut ast,
                        patches_entity,
                        &self.type_path,
                        &self.field_path,
                        old_value.clone(),
                        tuple_defaults.as_deref(),
                    );
                } else {
                    jackdaw_bsn::set_bsn_field(
                        &mut ast,
                        patches_entity,
                        &self.type_path,
                        &self.field_path,
                        old_value.clone(),
                        &registry,
                    );
                }
            }
        }
        // Project components have no ECS counterpart; the document write above
        // is the whole of the undo.
        if is_project {
            if self.was_derived {
                let mut ast = world.resource_mut::<jackdaw_bsn::SceneBsnAst>();
                if let Some(patches_entity) = ast.ast_for(self.entity) {
                    ast.remove_component_patch(patches_entity, &self.type_path);
                }
            }
            return;
        }
        if self.was_derived {
            // Demote only: restore the pre-edit live field when captured,
            // then drop the override. The component stays on the entity.
            if self.old_value.is_some() {
                self.mirror_patch_to_ecs(world);
            }
            let mut ast = world.resource_mut::<jackdaw_bsn::SceneBsnAst>();
            if let Some(patches_entity) = ast.ast_for(self.entity) {
                ast.remove_component_patch(patches_entity, &self.type_path);
            }
        } else if removes_component {
            remove_component_from_ecs(world, self.entity, &self.type_path);
        } else if removes_field {
            // The doc field is gone; restore the ECS field to the type's
            // default, which is what the sparse patch resolves to when the
            // field is absent.
            reset_ecs_field_to_default(world, self.entity, &self.type_path, &self.field_path);
        } else {
            self.mirror_patch_to_ecs(world);
        }
    }
}

impl EditorCommand for SetBsnField {
    fn execute(&mut self, world: &mut World) {
        self.write(world);
        world.trigger(FieldWritten {
            entity: self.entity,
            type_path: self.type_path.clone(),
            undo: false,
        });
    }

    fn undo(&mut self, world: &mut World) {
        self.unwrite(world);
        world.trigger(FieldWritten {
            entity: self.entity,
            type_path: self.type_path.clone(),
            undo: true,
        });
    }

    fn description(&self) -> &str {
        "Set component field"
    }
}

/// Re-apply `field_path` of `entity`'s `type_path` patch from the document to
/// the live component, leaving the rest of it as it stands.
pub(crate) fn mirror_document_field(
    world: &mut World,
    entity: Entity,
    type_path: &str,
    field_path: &str,
) {
    jackdaw_bsn::apply_component_patch_field(world, entity, type_path, field_path);
}

/// Whether the type's default has a value at `field_path`.
fn default_holds_field(world: &World, type_path: &str, field_path: &str) -> bool {
    use bevy::reflect::GetPath;
    use bevy::reflect::prelude::ReflectDefault;

    let registry = world.resource::<AppTypeRegistry>().read();
    registry
        .get_with_type_path(type_path)
        .and_then(|registration| registration.data::<ReflectDefault>())
        .is_some_and(|reflect_default| reflect_default.default().reflect_path(field_path).is_ok())
}

/// A [`SetBsnField`] wrote a field of `type_path` on `entity`, on execute or
/// redo, or put it back on undo. For a card whose controls are not plain field
/// rows to follow the value.
#[derive(Event, Debug, Clone)]
pub struct FieldWritten {
    pub entity: Entity,
    pub type_path: String,
    pub undo: bool,
}

/// Apply a JSON value to an ECS component -- either full component replacement
/// (empty `field_path`) or field-level update.
///
/// Writes only the live ECS component, leaving the scene document untouched.
/// Prefer [`field_edit_preview`] for inspector gestures; this is the live write
/// primitive that preview uses.
pub(crate) fn apply_json_field_to_ecs(
    world: &mut World,
    entity: Entity,
    type_path: &str,
    field_path: &str,
    value: &serde_json::Value,
) {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();

    let Some(registration) = registry.get_with_type_path(type_path) else {
        return;
    };
    let Some(reflect_component) = registration.data::<ReflectComponent>() else {
        return;
    };

    if field_path.is_empty() {
        // Full component replacement via TypedReflectDeserializer.
        // Always use `insert` (not `apply`)  -- this handles:
        //  - Immutable components like RigidBody (apply panics on immutable)
        //  - Components removed externally (e.g. a one-shot constructor its plugin consumed)
        //  - Normal mutable components (insert replaces in-place)
        let deserializer =
            bevy::reflect::serde::TypedReflectDeserializer::new(registration, &registry);
        if let Ok(reflected) = deserializer.deserialize(value) {
            reflect_component.insert(&mut world.entity_mut(entity), reflected.as_ref(), &registry);
        }
    } else {
        // Field-level update via reflect_path_mut
        let Some(reflected) = reflect_component.reflect_mut(world.entity_mut(entity)) else {
            return;
        };
        if let Ok(field) = reflected.into_inner().reflect_path_mut(field_path) {
            apply_json_to_reflect(field, value, &registry);
        }
    }
}

/// Remove a reflected component from an ECS entity by type path. A no-op when
/// the type is unregistered or the entity is gone.
/// Reset one field of a live ECS component to the type's default value:
/// the state a sparse patch resolves to when the field is not authored.
fn reset_ecs_field_to_default(
    world: &mut World,
    entity: Entity,
    type_path: &str,
    field_path: &str,
) {
    use bevy::reflect::GetPath;
    use bevy::reflect::prelude::ReflectDefault;

    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let Some(registration) = registry.get_with_type_path(type_path) else {
        return;
    };
    let Some(reflect_default) = registration.data::<ReflectDefault>() else {
        return;
    };
    let Some(reflect_component) = registration.data::<ReflectComponent>() else {
        return;
    };

    let default_instance = reflect_default.default();
    let Ok(default_field) = default_instance.reflect_path(field_path) else {
        return;
    };
    let Ok(default_field) = default_field.to_dynamic() else {
        return;
    };

    let Some(component) = reflect_component.reflect_mut(world.entity_mut(entity)) else {
        return;
    };
    if let Ok(field) = component.into_inner().reflect_path_mut(field_path) {
        field.apply(&*default_field);
    }
}

fn remove_component_from_ecs(world: &mut World, entity: Entity, type_path: &str) {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let Some(registration) = registry.get_with_type_path(type_path) else {
        return;
    };
    let Some(reflect_component) = registration.data::<ReflectComponent>() else {
        return;
    };
    let Ok(mut entity_mut) = world.get_entity_mut(entity) else {
        return;
    };
    reflect_component.remove(&mut entity_mut);
}

/// Whether `entity` currently carries the reflected component named by
/// `type_path`. Used to distinguish derived (ECS-only) components from
/// components that execute will mint for the first time.
fn entity_has_reflected_component(world: &World, entity: Entity, type_path: &str) -> bool {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let Some(registration) = registry.get_with_type_path(type_path) else {
        return false;
    };
    let Some(reflect_component) = registration.data::<ReflectComponent>() else {
        return false;
    };
    let Ok(entity_ref) = world.get_entity(entity) else {
        return false;
    };
    reflect_component.reflect(entity_ref).is_some()
}

/// Write a JSON number into an integer field when it holds the number exactly:
/// a whole value, as a drag-scrub widget writes `3.0`, inside `T`'s range.
/// Whether it did.
fn set_whole<T: TryFrom<i128>>(slot: &mut T, n: &serde_json::Number) -> bool {
    let whole = n
        .as_i64()
        .map(i128::from)
        .or_else(|| n.as_u64().map(i128::from))
        .or_else(|| {
            n.as_f64()
                .filter(|value| value.is_finite() && value.fract() == 0.0)
                .map(|value| value as i128)
        });
    let Some(value) = whole.and_then(|whole| T::try_from(whole).ok()) else {
        return false;
    };
    *slot = value;
    true
}

/// Convert a `serde_json::Value` into the matching reflect primitive and apply it.
/// Falls back to Bevy's typed deserialization for complex types (enums, structs)
/// that can't be handled by simple primitive downcasts. Whether the value was
/// taken.
pub(crate) fn apply_json_to_reflect(
    field: &mut dyn bevy::reflect::PartialReflect,
    value: &serde_json::Value,
    registry: &bevy::reflect::TypeRegistry,
) -> bool {
    match value {
        serde_json::Value::Number(n) => {
            if let Some(f) = field.try_downcast_mut::<f32>() {
                *f = n.as_f64().unwrap_or_default() as f32;
            } else if let Some(f) = field.try_downcast_mut::<f64>() {
                *f = n.as_f64().unwrap_or_default();
            } else if let Some(i) = field.try_downcast_mut::<i32>() {
                return set_whole(i, n);
            } else if let Some(i) = field.try_downcast_mut::<u32>() {
                return set_whole(i, n);
            } else if let Some(i) = field.try_downcast_mut::<usize>() {
                return set_whole(i, n);
            } else if let Some(i) = field.try_downcast_mut::<i8>() {
                return set_whole(i, n);
            } else if let Some(i) = field.try_downcast_mut::<i16>() {
                return set_whole(i, n);
            } else if let Some(i) = field.try_downcast_mut::<i64>() {
                return set_whole(i, n);
            } else if let Some(i) = field.try_downcast_mut::<u8>() {
                return set_whole(i, n);
            } else if let Some(i) = field.try_downcast_mut::<u16>() {
                return set_whole(i, n);
            } else if let Some(i) = field.try_downcast_mut::<u64>() {
                return set_whole(i, n);
            } else {
                // A number can still be the whole of an `Option<f32>` or a
                // `NonZero`, which reflect takes through serde's own paths.
                return try_typed_deserialize(field, value, registry);
            }
            true
        }
        serde_json::Value::Bool(b) => {
            if let Some(f) = field.try_downcast_mut::<bool>() {
                *f = *b;
                return true;
            }
            try_typed_deserialize(field, value, registry)
        }
        serde_json::Value::String(s) => {
            if let Some(f) = field.try_downcast_mut::<String>() {
                *f = s.clone();
                return true;
            }
            // Unit enum variants serialize as a bare string  -- fall through to the
            // typed-deserializer path below.
            try_typed_deserialize(field, value, registry)
        }
        serde_json::Value::Object(_) | serde_json::Value::Array(_) => {
            // Structs, tuple structs, enum struct/tuple variants, lists, etc.
            try_typed_deserialize(field, value, registry)
        }
        serde_json::Value::Null => try_typed_deserialize(field, value, registry),
    }
}

/// Look up the field's `TypeRegistration` via its represented type info and run
/// `TypedReflectDeserializer` on the JSON, then apply the result, which replaces
/// a list, map or set rather than applying over it. Whether the JSON read as the
/// field's type.
fn try_typed_deserialize(
    field: &mut dyn bevy::reflect::PartialReflect,
    value: &serde_json::Value,
    registry: &bevy::reflect::TypeRegistry,
) -> bool {
    let Some(registration) = field
        .get_represented_type_info()
        .and_then(|info| registry.get(info.type_id()))
    else {
        return false;
    };
    let deserializer = bevy::reflect::serde::TypedReflectDeserializer::new(registration, registry);
    let Ok(reflected) = deserializer.deserialize(value) else {
        return false;
    };
    match field.reflect_mut() {
        bevy::reflect::ReflectMut::List(list) => {
            list.drain();
        }
        bevy::reflect::ReflectMut::Map(map) => {
            map.drain();
        }
        bevy::reflect::ReflectMut::Set(set) => {
            set.drain();
        }
        _ => {}
    }
    field.try_apply(reflected.as_ref()).is_ok()
}

/// The authored value of one field on `entity`'s document node, read from the
/// live BSN document. `None` when the entity has no node or the component or
/// field is not authored.
pub(crate) fn authored_bsn_field(
    world: &World,
    entity: Entity,
    type_path: &str,
    field_path: &str,
) -> Option<jackdaw_bsn::BsnValue> {
    let ast = world.resource::<jackdaw_bsn::SceneBsnAst>();
    let node = ast.ast_for(entity)?;
    jackdaw_bsn::get_bsn_field(ast, node, type_path, field_path)
}

/// What `field_path` holds where a list element in `entity`'s document node
/// leaves it out.
fn omitted_list_field(
    world: &World,
    entity: Entity,
    type_path: &str,
    field_path: &str,
) -> Option<jackdaw_bsn::BsnValue> {
    let ast = world.resource::<jackdaw_bsn::SceneBsnAst>();
    let registry = world.get_resource::<AppTypeRegistry>()?.read();
    jackdaw_bsn::omitted_list_field(ast, ast.ast_for(entity)?, type_path, field_path, &registry)
}

/// The path to author a field edit at and the value to author there.
///
/// An edit reaching into a map entry authors the whole map at the map's own
/// path: a reflect path cannot name a map key, so the entry is written on a
/// copy of the map and the map is what the document records.
pub(crate) fn field_edit_to_bsn_value(
    world: &World,
    entity: Entity,
    type_path: &str,
    field_path: &str,
    value: &serde_json::Value,
) -> Result<(String, jackdaw_bsn::BsnValue), FieldEditRefused> {
    if let Some(edit) = map_entry_edit(world, entity, type_path, field_path, value) {
        return Ok(edit);
    }
    json_field_edit(world, entity, type_path, field_path, value)
}

/// Where a field path steps into a map entry: the map's own path, the entry's
/// key as the inspector spells it (`"Leaves"` for a string key), and the path
/// that runs on inside the entry's value.
struct MapEntryPath<'a> {
    map: &'a str,
    key: &'a str,
    rest: &'a str,
}

/// The last `[key]` step of `field_path` that reads into a map held by
/// `component`, or `None` when no step does. A `[n]` into a list is left to
/// the reflect path, which reads one already.
fn map_entry_path<'a>(
    component: &dyn bevy::reflect::PartialReflect,
    field_path: &'a str,
) -> Option<MapEntryPath<'a>> {
    use bevy::reflect::{ReflectPath, ReflectRef};

    field_path.match_indices('[').rev().find_map(|(open, _)| {
        let close = open + field_path[open..].find(']')?;
        let map = &field_path[..open];
        let holder = if map.is_empty() {
            component
        } else {
            map.reflect_element(component).ok()?
        };
        matches!(holder.reflect_ref(), ReflectRef::Map(_)).then(|| MapEntryPath {
            map,
            key: &field_path[open + 1..close],
            rest: field_path[close + 1..].trim_start_matches('.'),
        })
    })
}

/// The value `field_path` names under `root`, reading a `[key]` step into a
/// map as the entry the inspector spells with that key.
pub(crate) fn read_field_path<'a>(
    root: &'a dyn bevy::reflect::PartialReflect,
    field_path: &str,
) -> Option<&'a dyn bevy::reflect::PartialReflect> {
    use bevy::reflect::{ReflectPath, ReflectRef};

    if let Ok(field) = field_path.reflect_element(root) {
        return Some(field);
    }
    let entry = map_entry_path(root, field_path)?;
    let holder = if entry.map.is_empty() {
        root
    } else {
        entry.map.reflect_element(root).ok()?
    };
    let ReflectRef::Map(map) = holder.reflect_ref() else {
        return None;
    };
    let (_, value) = map.iter().find(|(key, _)| {
        crate::inspector::reflect_fields::format_partial_reflect_value(*key) == entry.key
    })?;
    if entry.rest.is_empty() {
        Some(value)
    } else {
        read_field_path(value, entry.rest)
    }
}

/// Write `value` into the map entry `field_path` names, on a copy of the
/// entity's component, and return the map's own path with the whole map as
/// it then stands. `None` when the path steps into no map entry, or names a
/// key the map does not hold.
fn map_entry_edit(
    world: &World,
    entity: Entity,
    type_path: &str,
    field_path: &str,
    value: &serde_json::Value,
) -> Option<(String, jackdaw_bsn::BsnValue)> {
    use bevy::reflect::GetPath;

    if !field_path.contains('[') {
        return None;
    }
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let registration = registry.get_with_type_path(type_path)?;
    let component = registration
        .data::<ReflectComponent>()?
        .reflect(world.get_entity(entity).ok()?)?;
    let mut merged: Box<dyn Reflect> = registration
        .data::<bevy::reflect::ReflectFromReflect>()?
        .from_reflect(component.as_partial_reflect())?;
    let map_path = write_map_entry(
        merged.as_partial_reflect_mut(),
        field_path,
        value,
        &registry,
    )?;
    let map = if map_path.is_empty() {
        merged.as_partial_reflect()
    } else {
        merged.reflect_path(map_path.as_str()).ok()?
    };
    Some((map_path.clone(), authorable(world, map, &registry)?))
}

/// Write `value` into the live map entry `field_path` names. Whether the path
/// named one the component holds.
fn apply_json_map_entry_to_ecs(
    world: &mut World,
    entity: Entity,
    type_path: &str,
    field_path: &str,
    value: &serde_json::Value,
) -> bool {
    if !field_path.contains('[') {
        return false;
    }
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let Some(reflect_component) = registry
        .get_with_type_path(type_path)
        .and_then(|registration| registration.data::<ReflectComponent>())
    else {
        return false;
    };
    let Some(live) = reflect_component.reflect_mut(world.entity_mut(entity)) else {
        return false;
    };
    write_map_entry(
        live.into_inner().as_partial_reflect_mut(),
        field_path,
        value,
        &registry,
    )
    .is_some()
}

/// Write `value` into the map entry `field_path` names under `root`, returning
/// the map's own path, or `None` when the path steps into no entry `root`
/// holds.
fn write_map_entry(
    root: &mut dyn bevy::reflect::PartialReflect,
    field_path: &str,
    value: &serde_json::Value,
    registry: &bevy::reflect::TypeRegistry,
) -> Option<String> {
    use bevy::reflect::{ReflectMut, ReflectPath};

    let (map_path, key, rest) = {
        let entry = map_entry_path(root, field_path)?;
        (
            entry.map.to_string(),
            entry.key.to_string(),
            entry.rest.to_string(),
        )
    };
    let holder: &mut dyn bevy::reflect::PartialReflect = if map_path.is_empty() {
        root
    } else {
        map_path.as_str().reflect_element_mut(root).ok()?
    };
    let ReflectMut::Map(map) = holder.reflect_mut() else {
        return None;
    };
    let mut written = false;
    map.retain(&mut |entry_key, entry_value| {
        if !written
            && crate::inspector::reflect_fields::format_partial_reflect_value(entry_key) == key
        {
            let target = if rest.is_empty() {
                Some(entry_value)
            } else {
                rest.as_str().reflect_element_mut(entry_value).ok()
            };
            if let Some(target) = target {
                apply_json_to_reflect(target, value, registry);
                written = true;
            }
        }
        true
    });
    written.then_some(map_path)
}

/// Convert one field edit given as reflect-format JSON into the path to
/// author and the [`jackdaw_bsn::BsnValue`] to author there. Field-level edits
/// merge the JSON into a copy of the entity's current component so nested
/// values convert with their concrete types; whole-component edits deserialize
/// the JSON directly.
///
/// An edit inside a value the document does not hold yet and can only spell
/// whole, such as an enum variant left at its default, authors that whole
/// value at its own path (see [`jackdaw_bsn::whole_value_write`]).
pub(crate) fn json_field_edit(
    world: &World,
    entity: Entity,
    type_path: &str,
    field_path: &str,
    value: &serde_json::Value,
) -> Result<(String, jackdaw_bsn::BsnValue), FieldEditRefused> {
    use bevy::reflect::GetPath;
    use serde::de::DeserializeSeed;

    let refused = |why: String| FieldEditRefused(format!("{type_path}: {why}"));
    let unsaveable = || refused(format!("`{field_path}` has no form the scene can save"));
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let Some(registration) = registry.get_with_type_path(type_path) else {
        // Project (schema-reported) components have no editor registration; the
        // field's authored value comes straight from the extracted schema type.
        drop(registry);
        return project_field_edit_to_bsn_value(world, entity, type_path, field_path, value)
            .ok_or_else(|| refused(format!("`{field_path}` does not take {value}")));
    };
    if field_path.is_empty() {
        let deserializer =
            bevy::reflect::serde::TypedReflectDeserializer::new(registration, &registry);
        let reflected = deserializer
            .deserialize(value)
            .map_err(|err| refused(format!("{value} does not read as the component: {err}")))?;
        let authored = authorable(world, reflected.as_ref(), &registry).ok_or_else(unsaveable)?;
        return Ok((String::new(), authored));
    }
    let component = registration
        .data::<ReflectComponent>()
        .zip(world.get_entity(entity).ok())
        .and_then(|(reflect, held)| reflect.reflect(held))
        .ok_or_else(|| refused("the entity does not hold it".to_owned()))?;
    // Path navigation needs a concrete (`Reflect`) clone of the component.
    let mut merged: Box<dyn Reflect> = registration
        .data::<bevy::reflect::ReflectFromReflect>()
        .and_then(|from| from.from_reflect(component.as_partial_reflect()))
        .ok_or_else(|| refused("cannot be copied to edit".to_owned()))?;
    let Ok(field) = merged.reflect_path_mut(field_path) else {
        return Err(refused(missing_field(
            merged.as_partial_reflect(),
            field_path,
        )));
    };
    // A field naming an asset is authored as the path itself.
    if let Some(text) = value.as_str()
        && field
            .get_represented_type_info()
            .is_some_and(|info| crate::typed_values::takes_asset_path(&registry, info.type_id()))
    {
        return Ok((
            field_path.to_string(),
            jackdaw_bsn::BsnValue::String(text.to_string()),
        ));
    }
    if !apply_json_to_reflect(field, value, &registry) {
        let shape = expected_shape(field, &registry);
        return Err(refused(format!(
            "`{field_path}` does not take {value}; it takes {shape}"
        )));
    }
    let field = merged
        .reflect_path(field_path)
        .map_err(|_| refused(missing_field(merged.as_partial_reflect(), field_path)))?;
    let whole = world
        .get_resource::<jackdaw_bsn::SceneBsnAst>()
        .and_then(|ast| {
            jackdaw_bsn::whole_value_write(
                ast,
                ast.ast_for(entity)?,
                type_path,
                field_path,
                merged.as_partial_reflect(),
                &registry,
            )
        });
    let (path, authored) = whole.unwrap_or((field_path.to_string(), field));
    Ok((
        path,
        authorable(world, authored, &registry).ok_or_else(unsaveable)?,
    ))
}

/// Why a field edit wrote nothing, worded for whoever asked for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FieldEditRefused(pub String);

impl std::fmt::Display for FieldEditRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A refusal for `field_path`, which does not resolve under `root`: the
/// fields the deepest step that does resolve holds.
fn missing_field(root: &dyn bevy::reflect::PartialReflect, field_path: &str) -> String {
    use bevy::reflect::{ReflectPath, ReflectRef};

    let steps: Vec<&str> = field_path.split('.').collect();
    let (prefix, holder) = (0..steps.len())
        .rev()
        .find_map(|n| {
            let prefix = steps[..n].join(".");
            let holder = if n == 0 {
                Some(root)
            } else {
                prefix.as_str().reflect_element(root).ok()
            };
            holder.map(|holder| (prefix, holder))
        })
        .unwrap_or((String::new(), root));
    let names: Vec<String> = match holder.reflect_ref() {
        ReflectRef::Struct(value) => (0..value.field_len())
            .filter_map(|i| value.name_at(i).map(str::to_owned))
            .collect(),
        ReflectRef::TupleStruct(value) => (0..value.field_len()).map(|i| i.to_string()).collect(),
        ReflectRef::Tuple(value) => (0..value.field_len()).map(|i| i.to_string()).collect(),
        ReflectRef::Enum(value) => (0..value.field_len())
            .map(|i| {
                value
                    .name_at(i)
                    .map_or_else(|| i.to_string(), str::to_owned)
            })
            .collect(),
        _ => Vec::new(),
    };
    let at = if prefix.is_empty() {
        "the component".to_owned()
    } else {
        format!("`{prefix}`")
    };
    if names.is_empty() {
        format!("no field `{field_path}`; {at} has no fields")
    } else {
        format!("no field `{field_path}`; {at} has: {}", names.join(", "))
    }
}

/// How a value for `field` is written, for a refusal: its type, and an
/// example in the JSON an edit reads. An `Option` takes its inner value bare.
fn expected_shape(
    field: &dyn bevy::reflect::PartialReflect,
    registry: &bevy::reflect::TypeRegistry,
) -> String {
    use bevy::reflect::{TypeInfo, enums::VariantInfo, prelude::ReflectDefault};

    let example = |value: &dyn bevy::reflect::PartialReflect| {
        serde_json::to_string(&bevy::reflect::serde::TypedReflectSerializer::new(
            value, registry,
        ))
        .ok()
    };
    let Some(info) = field.get_represented_type_info() else {
        return "a value of its own type".to_owned();
    };
    let type_path = info.type_path();
    let inner = match info {
        TypeInfo::Enum(info) if type_path.starts_with("core::option::Option<") => {
            match info.variant("Some") {
                Some(VariantInfo::Tuple(some)) => {
                    some.field_at(0).map(bevy::reflect::UnnamedField::type_id)
                }
                _ => None,
            }
        }
        _ => None,
    };
    let Some(inner) = inner else {
        return match example(field) {
            Some(json) => format!("{type_path}, like {json}"),
            None => type_path.to_owned(),
        };
    };
    let like = registry
        .get(inner)
        .and_then(|inner| inner.data::<ReflectDefault>())
        .and_then(|default| example(default.default().as_partial_reflect()))
        .map(|json| format!(", like {json},"))
        .unwrap_or_default();
    format!(
        "{type_path}: the inner value bare{like} or null for none; {{\"Some\": ...}} is not read"
    )
}

/// A value as the document writes it, or `None`, logged, when it has no
/// document form: an edit that cannot be saved is refused rather than saved
/// as text that reads back as something else.
fn authorable(
    world: &World,
    value: &dyn bevy::reflect::PartialReflect,
    registry: &bevy::reflect::TypeRegistry,
) -> Option<jackdaw_bsn::BsnValue> {
    AssetReferences::new(world)
        .document_value(value, registry)
        .inspect_err(|err| warn!("cannot author the edit: {err}"))
        .ok()
}

/// Convert a field edit on a project (schema-reported) component into the path
/// and the [`jackdaw_bsn::BsnValue`] to author, without an editor registration.
/// The value is read as the field's schema type, so a type the editor does know
/// -- a colour, an asset path -- converts through its own registration, and a
/// value the type does not take is refused rather than authored as its own
/// JSON text.
///
/// A path reaching past the field itself is merged into the field's current
/// value, so `tint.Srgba.red` writes one channel of the colour the field
/// already holds and the answer is still the whole field, which is what
/// [`set_project_field`] authors. A path into the variant of an enum component
/// merges the same way into the whole component, whose path is empty.
fn project_field_edit_to_bsn_value(
    world: &World,
    entity: Entity,
    type_path: &str,
    field_path: &str,
    value: &serde_json::Value,
) -> Option<(String, jackdaw_bsn::BsnValue)> {
    use crate::inspector::project_component_display::project_enum_json;
    use crate::schema_values::{self, Step};

    let types = world.get_resource::<crate::project_types::ProjectTypes>()?;
    let schema = types.component(type_path)?;
    let steps = schema_values::parse_path(field_path);
    let Some(Step::Field(name)) = steps.first() else {
        let whole = schema_values::bsn_for_json(world, types, type_path, value)?;
        return Some((String::new(), whole));
    };
    if schema.kind == jackdaw_schema::TypeKind::Enum {
        let ast = world.get_resource::<jackdaw_bsn::SceneBsnAst>()?;
        let mut held = project_enum_json(world, ast.ast_for(entity)?, schema);
        // Only the variant the component is on has fields to edit.
        held.get(name)?;
        if !schema_values::json_set(&mut held, &steps, value.clone()) {
            return None;
        }
        let whole = schema_values::bsn_for_json(world, types, type_path, &held)?;
        return Some((String::new(), whole));
    }
    let field = schema.fields.iter().find(|f| &f.name == name)?;
    if steps.len() == 1 {
        let whole = schema_values::bsn_for_json(world, types, &field.type_path, value)?;
        return Some((field_path.to_string(), whole));
    }

    let mut held = authored_project_field_json(world, entity, types, schema, field)?;
    if !schema_values::json_set(&mut held, &steps[1..], value.clone()) {
        warn!("`{field_path}` does not reach into the value `{type_path}` holds");
        return None;
    }
    let whole = schema_values::bsn_for_json(world, types, &field.type_path, &held)?;
    Some((field_path.to_string(), whole))
}

/// One field of a project component as JSON: what the document authors for it,
/// and the type's default where the document is silent.
fn authored_project_field_json(
    world: &World,
    entity: Entity,
    types: &crate::project_types::ProjectTypes,
    schema: &jackdaw_schema::TypeSchema,
    field: &jackdaw_schema::FieldSchema,
) -> Option<serde_json::Value> {
    let authored = world
        .get_resource::<jackdaw_bsn::SceneBsnAst>()
        .and_then(|ast| {
            let node = ast.ast_for(entity)?;
            let patch = ast.find_patch_by_type_path(node, &schema.type_path)?;
            crate::schema_values::authored_fields(ast.get_patch(patch)?)
        });
    match authored {
        Some(data) => crate::schema_values::field_json(world, types, schema, &data, field),
        None => crate::schema_values::default_field_json(schema, &field.name),
    }
}

/// The default of each position of a project tuple struct, as BSN, or `None`
/// when the project type is not a tuple struct. A position whose default
/// cannot be spelled is `None`.
fn project_tuple_defaults(
    world: &World,
    type_path: &str,
) -> Option<Vec<Option<jackdaw_bsn::BsnValue>>> {
    let types = world.get_resource::<crate::project_types::ProjectTypes>()?;
    let schema = types.component(type_path)?;
    if schema.kind != jackdaw_schema::TypeKind::TupleStruct {
        return None;
    }
    Some(
        schema
            .fields
            .iter()
            .map(|field| {
                let json = crate::schema_values::default_field_json(schema, &field.name)?;
                crate::schema_values::bsn_for_json(world, types, &field.type_path, &json)
            })
            .collect(),
    )
}

/// Author a field value on a project component's document patch without a
/// registration. Project types are never in the editor registry, so the
/// registry-gated [`jackdaw_bsn::set_bsn_field`] refuses them; this upserts the
/// named field directly on the node's struct patch instead. A path reaching
/// deeper names the same top-level field, whose whole new value
/// [`project_field_edit_to_bsn_value`] has already merged.
///
/// `tuple_defaults` is given for a tuple struct, whose fields are named by
/// position: the value is written at its position in a tuple patch, and any
/// position before it the patch does not spell yet takes its default.
fn set_project_field(
    ast: &mut jackdaw_bsn::SceneBsnAst,
    node: Entity,
    type_path: &str,
    field_path: &str,
    value: jackdaw_bsn::BsnValue,
    tuple_defaults: Option<&[Option<jackdaw_bsn::BsnValue>]>,
) {
    let patch_entity = match ast.find_patch_by_type_path(node, type_path) {
        Some(pe) => pe,
        None => {
            let pe = ast
                .world
                .spawn(jackdaw_bsn::BsnPatch::Type(type_path.to_string()))
                .id();
            if let Some(patches) = ast.get_patches_mut(node) {
                patches.0.push(pe);
            }
            pe
        }
    };
    let Some(patch) = ast.world.get_mut::<jackdaw_bsn::BsnPatch>(patch_entity) else {
        return;
    };
    let patch = patch.into_inner();
    if let jackdaw_bsn::BsnPatch::Type(existing) = patch {
        let type_path = existing.clone();
        *patch = if tuple_defaults.is_some() {
            jackdaw_bsn::BsnPatch::TupleStruct(jackdaw_bsn::BsnTupleStructData {
                type_path,
                values: Vec::new(),
            })
        } else {
            jackdaw_bsn::BsnPatch::Struct(jackdaw_bsn::BsnStructData {
                type_path,
                fields: jackdaw_bsn::BsnStructFields(Vec::new()),
            })
        };
    }
    if field_path.is_empty() {
        match value {
            jackdaw_bsn::BsnValue::Struct(data) => *patch = jackdaw_bsn::BsnPatch::Struct(data),
            jackdaw_bsn::BsnValue::TupleStruct(data) => {
                *patch = jackdaw_bsn::BsnPatch::TupleStruct(data);
            }
            // A unit variant of a project enum.
            jackdaw_bsn::BsnValue::Type(type_path) => {
                *patch = jackdaw_bsn::BsnPatch::Type(type_path);
            }
            other => warn!("`{type_path}` cannot be written as {other:?}"),
        }
        return;
    }
    let steps = crate::schema_values::parse_path(field_path);
    let Some(crate::schema_values::Step::Field(name)) = steps.first() else {
        return;
    };
    match patch {
        jackdaw_bsn::BsnPatch::Struct(data) => {
            if let Some(existing) = data.fields.0.iter_mut().find(|f| &f.name == name) {
                existing.value = value;
            } else {
                data.fields.0.push(jackdaw_bsn::BsnField {
                    name: name.clone(),
                    value,
                });
            }
        }
        jackdaw_bsn::BsnPatch::TupleStruct(data) => {
            let Ok(at) = name.parse::<usize>() else {
                warn!("`{type_path}` is a tuple struct, which has no field `{name}`");
                return;
            };
            if at < data.values.len() {
                data.values[at] = value;
                return;
            }
            let defaults = tuple_defaults.unwrap_or_default();
            let mut filled = Vec::new();
            for position in data.values.len()..at {
                let Some(Some(default)) = defaults.get(position) else {
                    warn!(
                        "`{type_path}` has no default to write at position {position}, \
                         before the edited position {at}"
                    );
                    return;
                };
                filled.push(default.clone());
            }
            data.values.extend(filled);
            data.values.push(value);
        }
        _ => {}
    }
}

/// Undo the first authoring of one position of a project tuple struct. The
/// last position is dropped, and the patch goes back to the bare type once it
/// spells nothing; an earlier position takes its default, since the ones
/// after it hold their place.
fn remove_project_tuple_field(
    ast: &mut jackdaw_bsn::SceneBsnAst,
    node: Entity,
    type_path: &str,
    field_path: &str,
    defaults: &[Option<jackdaw_bsn::BsnValue>],
) {
    let Some(patch_entity) = ast.find_patch_by_type_path(node, type_path) else {
        return;
    };
    let Some(mut patch) = ast.world.get_mut::<jackdaw_bsn::BsnPatch>(patch_entity) else {
        return;
    };
    let jackdaw_bsn::BsnPatch::TupleStruct(data) = &mut *patch else {
        return;
    };
    let Some(crate::schema_values::Step::Field(name)) =
        crate::schema_values::parse_path(field_path)
            .first()
            .cloned()
    else {
        return;
    };
    let Ok(at) = name.parse::<usize>() else {
        return;
    };
    if at + 1 == data.values.len() {
        data.values.pop();
    } else if let (Some(slot), Some(Some(default))) = (data.values.get_mut(at), defaults.get(at)) {
        *slot = default.clone();
    }
    if data.values.is_empty() {
        *patch = jackdaw_bsn::BsnPatch::Type(type_path.to_string());
    }
}

/// Write a component value into the live scene document. The patch key
/// comes from the value's own reflected type path, so a stale
/// caller-supplied string cannot skew it; `type_path` is kept in the
/// signature for call-site clarity.
pub fn sync_component_to_ast<T: bevy::reflect::Reflect>(
    world: &mut World,
    entity: Entity,
    type_path: &str,
    value: &T,
) {
    let _ = type_path;
    sync_component_to_bsn_doc(world, entity, value.as_partial_reflect());
}

/// Record an authored layout edit a live gesture already applied to the ECS,
/// as one history entry. A gesture on a `Node` the running binding preview
/// drives is refused and the live value put back.
pub fn push_layout_edit(world: &mut World, entity: Entity, before: Node, after: Node) {
    push_layout_edits(world, vec![(entity, before, after)]);
}

/// Undo label a layout gesture on more than one node lands under.
const LAYOUT_GROUP_LABEL: &str = "Edit UI layout";

/// [`push_layout_edit`] for a gesture that moved a whole selection, still as
/// one history entry. Nodes the gesture left where they were drop out.
pub fn push_layout_edits(world: &mut World, edits: Vec<(Entity, Node, Node)>) {
    let mut commands: Vec<Box<dyn EditorCommand>> = Vec::new();
    for (entity, before, after) in edits {
        if before == after {
            continue;
        }
        if crate::preview_context::preview_writes(world, entity, std::any::TypeId::of::<Node>()) {
            warn!(
                "{}: `Node` on {entity}",
                crate::preview_context::PREVIEW_EDIT_REFUSED
            );
            if let Some(mut node) = world.get_mut::<Node>(entity) {
                *node = before;
            }
            continue;
        }
        let command = SetUiNode {
            entity,
            before,
            after,
        };
        command.sync_after_external_execute(world);
        commands.push(Box::new(command));
    }
    let entry: Box<dyn EditorCommand> = match commands.len() {
        0 => return,
        1 => commands.pop().expect("one command"),
        _ => Box::new(CommandGroup {
            commands,
            label: LAYOUT_GROUP_LABEL.to_string(),
        }),
    };
    world.resource_mut::<CommandHistory>().push_executed(entry);
}

/// Undoable edit of one authored UI [`Node`].
pub struct SetUiNode {
    pub entity: Entity,
    pub before: Node,
    pub after: Node,
}

impl SetUiNode {
    fn apply(&self, world: &mut World, value: &Node) {
        if let Some(mut node) = world.get_mut::<Node>(self.entity) {
            *node = value.clone();
        }
        sync_component_to_ast::<Node>(
            world,
            self.entity,
            crate::inspector::node_card::node_type_path(),
            value,
        );
    }
}

impl EditorCommand for SetUiNode {
    fn execute(&mut self, world: &mut World) {
        self.entity = live_entity(world, self.entity);
        let after = self.after.clone();
        self.apply(world, &after);
    }

    fn undo(&mut self, world: &mut World) {
        self.entity = live_entity(world, self.entity);
        let before = self.before.clone();
        self.apply(world, &before);
    }

    fn description(&self) -> &str {
        "Edit UI layout"
    }

    fn sync_after_external_execute(&self, world: &mut World) {
        let after = self.after.clone();
        sync_component_to_ast::<Node>(
            world,
            self.entity,
            crate::inspector::node_card::node_type_path(),
            &after,
        );
    }
}

/// Undoable edit of one UI or 2D world scene root's [`jackdaw_scene_types::CanvasGuides`].
/// `None` on either side means the component is absent, so the first guide
/// inserts it and the last one takes it off again.
pub struct SetCanvasGuides {
    pub root: Entity,
    pub before: Option<jackdaw_scene_types::CanvasGuides>,
    pub after: Option<jackdaw_scene_types::CanvasGuides>,
}

impl SetCanvasGuides {
    fn apply(&self, world: &mut World, value: &Option<jackdaw_scene_types::CanvasGuides>) {
        let type_path = <jackdaw_scene_types::CanvasGuides as bevy::reflect::TypePath>::type_path();
        match value {
            Some(guides) => {
                if let Ok(mut entity) = world.get_entity_mut(self.root) {
                    entity.insert(guides.clone());
                }
                sync_component_to_ast(world, self.root, type_path, guides);
            }
            None => {
                if let Ok(mut entity) = world.get_entity_mut(self.root) {
                    entity.remove::<jackdaw_scene_types::CanvasGuides>();
                }
                if let Some(mut ast) = world.get_resource_mut::<jackdaw_bsn::SceneBsnAst>()
                    && let Some(node) = ast.ast_for(self.root)
                {
                    ast.remove_component_patch(node, type_path);
                }
            }
        }
        if let Ok(mut entity) = world.get_entity_mut(self.root) {
            entity.insert(crate::inspector::InspectorDirty);
        }
    }
}

impl EditorCommand for SetCanvasGuides {
    fn execute(&mut self, world: &mut World) {
        self.root = live_entity(world, self.root);
        let after = self.after.clone();
        self.apply(world, &after);
    }

    fn undo(&mut self, world: &mut World) {
        self.root = live_entity(world, self.root);
        let before = self.before.clone();
        self.apply(world, &before);
    }

    fn description(&self) -> &str {
        "Edit canvas guides"
    }
}

/// Put `patch` back on `entity`'s document node when that type is absent.
fn restore_ast_component_patch(
    world: &mut World,
    entity: Entity,
    type_path: &str,
    patch: jackdaw_bsn::BsnPatch,
) {
    let mut ast = world.resource_mut::<jackdaw_bsn::SceneBsnAst>();
    let Some(node) = ast.ast_for(entity) else {
        return;
    };
    if ast.find_patch_by_type_path(node, type_path).is_some() {
        return;
    }
    let pe = ast.world.spawn(patch).id();
    if let Some(patches) = ast.get_patches_mut(node) {
        patches.0.push(pe);
    }
}

/// Upsert one component's patch on the entity's BSN document node from a
/// reflected value, its handles named as the document names assets.
pub(crate) fn sync_component_to_bsn_doc(
    world: &mut World,
    entity: Entity,
    value: &dyn bevy::reflect::PartialReflect,
) {
    let Some(info) = value.get_represented_type_info() else {
        return;
    };
    let patch = AssetReferences::new(world).document_patch(entity, value);
    if let Some(patch) = patch {
        upsert_bsn_patch(world, entity, info.type_path(), patch);
    }
}

/// Put `patch` on the entity's BSN document node as its `type_path` patch,
/// replacing one already there.
pub(crate) fn upsert_bsn_patch(
    world: &mut World,
    entity: Entity,
    type_path: &str,
    patch: jackdaw_bsn::BsnPatch,
) {
    let Some(mut ast) = world.get_resource_mut::<jackdaw_bsn::SceneBsnAst>() else {
        return;
    };
    let Some(patches_entity) = ast.ast_for(entity) else {
        return;
    };
    if let Some(existing) = ast.find_patch_by_type_path(patches_entity, type_path) {
        ast.set_patch(existing, patch);
    } else {
        let patch_entity = ast.world.spawn(patch).id();
        if let Some(patches) = ast.get_patches_mut(patches_entity) {
            patches.0.push(patch_entity);
        }
    }
}

/// Reflect a live ECS component field into a [`jackdaw_bsn::BsnValue`] for
/// undo when the field was not previously authored in the document.
pub(crate) fn live_bsn_field(
    world: &World,
    entity: Entity,
    type_path: &str,
    field_path: &str,
) -> Option<jackdaw_bsn::BsnValue> {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let registration = registry.get_with_type_path(type_path)?;
    let reflect_component = registration.data::<ReflectComponent>()?;
    let entity_ref = world.get_entity(entity).ok()?;
    let component = reflect_component.reflect(entity_ref)?;
    let field = read_field_path(component.as_partial_reflect(), field_path)?;
    AssetReferences::new(world)
        .document_value(field, &registry)
        .ok()
}

#[cfg(test)]
mod set_bsn_field_tests {
    use super::*;
    use bevy::pbr::{DistanceFog, FogFalloff};
    use bevy::text::{FontSize, TextFont};
    use jackdaw_bsn::{BsnValue, SceneBsnAst, create_entity_in_ast, get_bsn_field};

    fn field_app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<SceneBsnAst>();
        app.init_resource::<FieldEditSessions>();
        app.init_resource::<Selection>();
        app.init_resource::<CommandHistory>();
        app
    }

    #[derive(Component, Reflect, Default, Clone)]
    #[reflect(Component, Default)]
    struct WideFloat {
        wide: f64,
    }

    /// Two `f64` values that round to one `f32` are two values.
    #[test]
    fn an_f64_edit_that_narrows_to_the_same_f32_is_a_change() {
        let mut app = field_app();
        app.init_resource::<AppTypeRegistry>();
        app.register_type::<WideFloat>();
        let entity = app.world_mut().spawn(WideFloat { wide: 0.1 }).id();
        create_entity_in_ast(app.world_mut(), entity, None);
        let type_path = <WideFloat as bevy::reflect::TypePath>::type_path();
        let authored = BsnValue::Float(0.1);
        SetBsnField {
            entity,
            type_path: type_path.to_string(),
            field_path: "wide".to_string(),
            old_value: None,
            new_value: authored.clone(),
            was_derived: false,
        }
        .execute(app.world_mut());

        let widened = BsnValue::Float(f64::from(0.1_f32));
        assert!(
            set_bsn_field_command(app.world(), entity, type_path, "wide", widened).is_ok(),
            "the edit was read as no change"
        );
        assert!(matches!(
            set_bsn_field_command(app.world(), entity, type_path, "wide", authored),
            Err(FieldEditSkip::Unchanged)
        ));
    }

    /// A model's material overrides, by the model's material name.
    #[derive(Component, Reflect, Default, Clone)]
    #[reflect(Component, Default)]
    struct Worn {
        materials: std::collections::BTreeMap<String, String>,
        tints: std::collections::BTreeMap<String, Vec3>,
    }

    fn worn_app() -> (App, Entity, String) {
        let mut app = field_app();
        app.init_resource::<AppTypeRegistry>();
        app.register_type::<Worn>();
        let entity = app
            .world_mut()
            .spawn(Worn {
                materials: [
                    ("Bark".to_string(), "bark.bsn".to_string()),
                    ("Leaves".to_string(), "leaves.bsn".to_string()),
                ]
                .into(),
                tints: [("Leaves".to_string(), Vec3::ONE)].into(),
            })
            .id();
        create_entity_in_ast(app.world_mut(), entity, None);
        jackdaw_bsn::sync_to_ast(app.world_mut(), entity, std::any::TypeId::of::<Worn>());
        app.world_mut().resource_mut::<Selection>().entities = vec![entity];
        let type_path = <Worn as bevy::reflect::TypePath>::type_path().to_string();
        (app, entity, type_path)
    }

    #[test]
    fn an_edit_to_one_map_entry_authors_the_map_and_undoes() {
        let (mut app, entity, type_path) = worn_app();
        field_edit_commit(
            app.world_mut(),
            &type_path,
            r#"materials["Leaves"]"#,
            &serde_json::json!("pine.bsn"),
            "Set field on multiple entities",
        );

        let worn = app.world().get::<Worn>(entity).expect("worn");
        assert_eq!(worn.materials["Leaves"], "pine.bsn");
        assert_eq!(
            worn.materials["Bark"], "bark.bsn",
            "the other entry is untouched"
        );
        {
            let ast = app.world().resource::<SceneBsnAst>();
            let node = ast.ast_for(entity).expect("linked");
            let authored = get_bsn_field(ast, node, &type_path, "materials");
            assert!(
                format!("{authored:?}").contains("pine.bsn"),
                "the document holds the new entry: {authored:?}"
            );
        }
        assert_eq!(
            app.world().resource::<CommandHistory>().undo_stack.len(),
            1,
            "one undo entry"
        );

        app.world_mut()
            .resource_scope(|world, mut history: Mut<CommandHistory>| history.undo(world));
        let worn = app.world().get::<Worn>(entity).expect("worn");
        assert_eq!(worn.materials["Leaves"], "leaves.bsn", "undo puts it back");
        assert_eq!(worn.materials["Bark"], "bark.bsn");
    }

    #[test]
    fn a_path_running_on_inside_a_map_entry_writes_that_part_of_it() {
        let (mut app, entity, type_path) = worn_app();
        field_edit_commit(
            app.world_mut(),
            &type_path,
            r#"tints["Leaves"].y"#,
            &serde_json::json!(0.5),
            "Set field on multiple entities",
        );
        let worn = app.world().get::<Worn>(entity).expect("worn");
        assert_eq!(worn.tints["Leaves"], Vec3::new(1.0, 0.5, 1.0));
    }

    #[test]
    fn a_key_the_map_does_not_hold_writes_nothing() {
        let (mut app, entity, type_path) = worn_app();
        field_edit_commit(
            app.world_mut(),
            &type_path,
            r#"materials["Moss"]"#,
            &serde_json::json!("moss.bsn"),
            "Set field on multiple entities",
        );
        let worn = app.world().get::<Worn>(entity).expect("worn");
        assert_eq!(worn.materials.len(), 2);
        assert!(
            app.world()
                .resource::<CommandHistory>()
                .undo_stack
                .is_empty()
        );
    }

    #[test]
    fn set_bsn_field_round_trips_document_and_ecs_with_undo() {
        let mut app = field_app();
        let entity = app
            .world_mut()
            .spawn(Transform::from_xyz(1.0, 0.0, 0.0))
            .id();
        create_entity_in_ast(app.world_mut(), entity, None);
        // Author the transform into the document so the field edit has a
        // baseline value to restore.
        jackdaw_bsn::sync_to_ast(app.world_mut(), entity, std::any::TypeId::of::<Transform>());

        let type_path = "bevy_transform::components::transform::Transform";
        let mut command = SetBsnField {
            entity,
            type_path: type_path.to_string(),
            field_path: "translation.x".to_string(),
            old_value: Some(BsnValue::Float(1.0)),
            new_value: BsnValue::Float(9.0),
            was_derived: false,
        };

        command.execute(app.world_mut());
        {
            let ast = app.world().resource::<SceneBsnAst>();
            let pe = ast.ast_for(entity).expect("linked");
            let value = get_bsn_field(ast, pe, type_path, "translation.x");
            assert!(
                matches!(value, Some(BsnValue::Float(x)) if (x - 9.0).abs() < 1e-6),
                "document holds the new value"
            );
        }
        let x = app.world().get::<Transform>(entity).unwrap().translation.x;
        assert!((x - 9.0).abs() < 1e-6, "ECS mirrors the new value, got {x}");

        command.undo(app.world_mut());
        let x = app.world().get::<Transform>(entity).unwrap().translation.x;
        assert!((x - 1.0).abs() < 1e-6, "undo restores ECS, got {x}");
        {
            let ast = app.world().resource::<SceneBsnAst>();
            let pe = ast.ast_for(entity).expect("linked");
            let value = get_bsn_field(ast, pe, type_path, "translation.x");
            assert!(
                matches!(value, Some(BsnValue::Float(x)) if (x - 1.0).abs() < 1e-6),
                "undo restores the document"
            );
        }
    }

    /// A field-level execute with no old value authored a previously-absent
    /// field of a sparse patch; undo removes the field again and resets the
    /// live ECS field to the type's default.
    #[test]
    fn undo_removes_field_authored_by_execute() {
        let mut app = field_app();
        let entity = app
            .world_mut()
            .spawn(Transform::from_xyz(5.0, 0.0, 0.0))
            .id();
        create_entity_in_ast(app.world_mut(), entity, None);
        let type_path = "bevy_transform::components::transform::Transform";
        // Author only translation.x, mirroring a sparse patch.
        let mut cmd_translation = SetBsnField {
            entity,
            type_path: type_path.to_string(),
            field_path: "translation.x".to_string(),
            old_value: None,
            new_value: BsnValue::Float(5.0),
            was_derived: false,
        };
        cmd_translation.execute(app.world_mut());

        // Author a second, previously-absent field.
        let mut cmd_scale = SetBsnField {
            entity,
            type_path: type_path.to_string(),
            field_path: "scale.x".to_string(),
            old_value: None,
            new_value: BsnValue::Float(3.0),
            was_derived: false,
        };
        cmd_scale.execute(app.world_mut());
        assert_eq!(app.world().get::<Transform>(entity).unwrap().scale.x, 3.0);

        cmd_scale.undo(app.world_mut());

        // The doc field is gone and the ECS field is back at the default.
        {
            let ast = app.world().resource::<SceneBsnAst>();
            let node = ast.ast_for(entity).expect("linked");
            assert!(
                get_bsn_field(ast, node, type_path, "scale.x").is_none(),
                "undo removes the authored field from the sparse patch"
            );
        }
        assert_eq!(
            app.world().get::<Transform>(entity).unwrap().scale.x,
            1.0,
            "the live field resets to the type default"
        );
        // The other authored field is untouched.
        assert_eq!(
            app.world().get::<Transform>(entity).unwrap().translation.x,
            5.0
        );
    }

    #[test]
    fn undo_removes_component_authored_by_execute() {
        let mut app = field_app();
        let entity = app.world_mut().spawn_empty().id();
        create_entity_in_ast(app.world_mut(), entity, None);

        let type_path = "bevy_transform::components::transform::Transform";
        let registry = app.world().resource::<AppTypeRegistry>().clone();
        let registry = registry.read();
        let new_value = BsnValue::from_reflect(&Transform::from_xyz(4.0, 0.0, 0.0), &registry);
        drop(registry);

        // Whole-component mint: no prior ECS component, empty field path.
        let mut command = SetBsnField {
            entity,
            type_path: type_path.to_string(),
            field_path: String::new(),
            old_value: None,
            new_value,
            was_derived: false,
        };
        command.execute(app.world_mut());
        assert!(
            !command.was_derived,
            "mint from nothing is not a derived promote"
        );
        assert!(app.world().get::<Transform>(entity).is_some());

        command.undo(app.world_mut());
        assert!(
            app.world().get::<Transform>(entity).is_none(),
            "undo removes the component execute authored"
        );
        let ast = app.world().resource::<SceneBsnAst>();
        let pe = ast.ast_for(entity).expect("linked");
        assert!(
            ast.find_patch_by_type_path(pe, type_path).is_none(),
            "document no longer carries the authored patch"
        );
    }

    #[test]
    fn whole_component_author_of_derived_undo_keeps_ecs() {
        let mut app = field_app();
        let entity = app
            .world_mut()
            .spawn(Transform::from_xyz(2.0, 5.0, 8.0))
            .id();
        create_entity_in_ast(app.world_mut(), entity, None);

        let type_path = "bevy_transform::components::transform::Transform";
        let registry = app.world().resource::<AppTypeRegistry>().clone();
        let registry = registry.read();
        let new_value = BsnValue::from_reflect(&Transform::from_xyz(9.0, 5.0, 8.0), &registry);
        drop(registry);

        let mut command = SetBsnField {
            entity,
            type_path: type_path.to_string(),
            field_path: String::new(),
            old_value: None,
            new_value,
            was_derived: false,
        };
        command.execute(app.world_mut());
        assert!(
            command.was_derived,
            "pre-existing ECS-only component is a derived promote"
        );
        assert_eq!(
            app.world().get::<Transform>(entity).unwrap().translation.x,
            9.0
        );

        command.undo(app.world_mut());
        {
            let ast = app.world().resource::<SceneBsnAst>();
            let pe = ast.ast_for(entity).unwrap();
            assert!(
                !ast.component_type_paths(pe).iter().any(|p| p == type_path),
                "undo drops the authored override"
            );
        }
        assert!(
            app.world().get::<Transform>(entity).is_some(),
            "demote keeps the live component"
        );
        assert_eq!(
            app.world().get::<Transform>(entity).unwrap().translation.x,
            9.0,
            "without an old_value baseline, live state stays at the post-edit value"
        );
    }

    #[test]
    fn editing_derived_component_authors_override_and_undo_drops_it() {
        let mut app = field_app();
        let entity = app
            .world_mut()
            .spawn(Transform::from_xyz(2.0, 5.0, 8.0))
            .id();
        create_entity_in_ast(app.world_mut(), entity, None);
        // Transform is on the entity but not in the document, so it is derived.
        let type_path = "bevy_transform::components::transform::Transform";
        {
            let ast = app.world().resource::<SceneBsnAst>();
            let pe = ast.ast_for(entity).unwrap();
            assert!(
                !ast.component_type_paths(pe).iter().any(|p| p == type_path),
                "precondition: Transform is not authored"
            );
        }

        let mut command = SetBsnField {
            entity,
            type_path: type_path.to_string(),
            field_path: "translation.x".to_string(),
            old_value: None,
            new_value: BsnValue::Float(7.0),
            was_derived: false,
        };
        command.execute(app.world_mut());
        assert!(command.was_derived, "execute records prior derived state");
        assert!(
            command.old_value.is_some(),
            "execute captures the live field for undo"
        );
        {
            let ast = app.world().resource::<SceneBsnAst>();
            let pe = ast.ast_for(entity).unwrap();
            assert!(
                ast.component_type_paths(pe).iter().any(|p| p == type_path),
                "edit authors an override patch"
            );
            assert_eq!(
                get_bsn_field(ast, pe, type_path, "translation.x"),
                Some(BsnValue::Float(7.0))
            );
            assert!(
                get_bsn_field(ast, pe, type_path, "translation.y").is_none(),
                "sibling fields stay unauthored (sparse override)"
            );
            assert!(
                get_bsn_field(ast, pe, type_path, "translation.z").is_none(),
                "sibling fields stay unauthored (sparse override)"
            );
        }
        let translation = app.world().get::<Transform>(entity).unwrap().translation;
        assert_eq!(translation, Vec3::new(7.0, 5.0, 8.0));

        command.undo(app.world_mut());
        {
            let ast = app.world().resource::<SceneBsnAst>();
            let pe = ast.ast_for(entity).unwrap();
            assert!(
                !ast.component_type_paths(pe).iter().any(|p| p == type_path),
                "undo drops the override; component is derived again"
            );
        }
        assert_eq!(
            app.world().get::<Transform>(entity).unwrap().translation,
            Vec3::new(2.0, 5.0, 8.0),
            "undo restores the pre-edit live field; siblings unchanged"
        );
    }

    #[test]
    fn gesture_session_baseline_survives_live_preview_mutation() {
        let mut app = field_app();
        let entity = app
            .world_mut()
            .spawn(Transform::from_xyz(2.0, 5.0, 8.0))
            .id();
        create_entity_in_ast(app.world_mut(), entity, None);
        app.world_mut().resource_mut::<Selection>().entities = vec![entity];

        let type_path = "bevy_transform::components::transform::Transform";
        let field_path = "translation.x";

        // Preview ticks capture begin baseline then mutate live ECS.
        field_edit_preview(
            app.world_mut(),
            type_path,
            field_path,
            &serde_json::json!(7.0),
        );
        assert_eq!(
            app.world().get::<Transform>(entity).unwrap().translation.x,
            7.0
        );

        // Commit must use the session baseline, not the post-preview live value.
        field_edit_commit(
            app.world_mut(),
            type_path,
            field_path,
            &serde_json::json!(7.0),
            "test",
        );
        assert_eq!(
            app.world().get::<Transform>(entity).unwrap().translation.x,
            7.0
        );
        {
            let history = app.world().resource::<CommandHistory>();
            assert_eq!(history.undo_stack.len(), 1);
        }
        app.world_mut()
            .resource_scope(|world, mut history: Mut<CommandHistory>| {
                history.undo(world);
            });
        assert_eq!(
            app.world().get::<Transform>(entity).unwrap().translation,
            Vec3::new(2.0, 5.0, 8.0),
            "undo restores the gesture-start live value, not the previewed value"
        );
    }

    #[test]
    fn sparse_missing_field_commit_undo_removes_field() {
        let mut app = field_app();
        let entity = app
            .world_mut()
            .spawn(Transform::from_xyz(5.0, 0.0, 0.0))
            .id();
        create_entity_in_ast(app.world_mut(), entity, None);
        app.world_mut().resource_mut::<Selection>().entities = vec![entity];
        let type_path = "bevy_transform::components::transform::Transform";

        // Author only translation.x (sparse patch).
        let mut cmd_translation = SetBsnField {
            entity,
            type_path: type_path.to_string(),
            field_path: "translation.x".to_string(),
            old_value: None,
            new_value: BsnValue::Float(5.0),
            was_derived: false,
        };
        cmd_translation.execute(app.world_mut());

        // Preview+commit a previously-absent field; undo must remove it,
        // not write the live default back into the sparse patch.
        field_edit_preview(
            app.world_mut(),
            type_path,
            "scale.x",
            &serde_json::json!(3.0),
        );
        field_edit_commit(
            app.world_mut(),
            type_path,
            "scale.x",
            &serde_json::json!(3.0),
            "test",
        );
        assert_eq!(app.world().get::<Transform>(entity).unwrap().scale.x, 3.0);

        app.world_mut()
            .resource_scope(|world, mut history: Mut<CommandHistory>| {
                history.undo(world);
            });
        {
            let ast = app.world().resource::<SceneBsnAst>();
            let node = ast.ast_for(entity).expect("linked");
            assert!(
                get_bsn_field(ast, node, type_path, "scale.x").is_none(),
                "undo removes the authored field from the sparse patch"
            );
        }
        assert_eq!(app.world().get::<Transform>(entity).unwrap().scale.x, 1.0);
    }

    /// The `#name` reference patches on an entity's document node.
    fn name_patch_count(ast: &SceneBsnAst, node: Entity) -> usize {
        ast.get_patches(node)
            .map(|patches| {
                patches
                    .0
                    .iter()
                    .filter(|&&pe| {
                        matches!(ast.get_patch(pe), Some(jackdaw_bsn::BsnPatch::Name(_)))
                    })
                    .count()
            })
            .unwrap_or(0)
    }

    /// The document name and the ECS `Name` for an entity, together.
    fn doc_and_ecs_name(app: &App, entity: Entity) -> (Option<String>, Option<String>) {
        let ast = app.world().resource::<SceneBsnAst>();
        let doc = ast
            .ast_for(entity)
            .and_then(|node| ast.get_name(node))
            .map(str::to_string);
        let ecs = app
            .world()
            .get::<Name>(entity)
            .map(|n| n.as_str().to_string());
        (doc, ecs)
    }

    fn name_command(entity: Entity, old: Option<&str>, new: &str) -> SetBsnField {
        SetBsnField::name(entity, old.map(str::to_string), None, new.to_string())
    }

    #[test]
    fn naming_an_unnamed_entity_inserts_the_name_patch_and_undo_removes_it() {
        let mut app = field_app();
        let entity = app.world_mut().spawn_empty().id();
        create_entity_in_ast(app.world_mut(), entity, None);

        let mut command = name_command(entity, None, "Hero");
        command.execute(app.world_mut());
        assert_eq!(
            doc_and_ecs_name(&app, entity),
            (Some("Hero".to_string()), Some("Hero".to_string())),
            "document and ECS agree after execute"
        );

        command.undo(app.world_mut());
        assert_eq!(
            doc_and_ecs_name(&app, entity),
            (None, None),
            "undo removes the name from both document and ECS"
        );
    }

    #[test]
    fn renaming_replaces_the_existing_name_patch_and_undo_restores_it() {
        let mut app = field_app();
        let entity = app.world_mut().spawn(Name::new("Old")).id();
        // create_entity_in_ast seeds the node's name patch from the ECS Name.
        create_entity_in_ast(app.world_mut(), entity, None);

        let mut command = name_command(entity, Some("Old"), "New");
        command.execute(app.world_mut());
        assert_eq!(
            doc_and_ecs_name(&app, entity),
            (Some("New".to_string()), Some("New".to_string()))
        );
        {
            let ast = app.world().resource::<SceneBsnAst>();
            let node = ast.ast_for(entity).unwrap();
            assert_eq!(
                name_patch_count(ast, node),
                1,
                "a rename replaces the patch instead of stacking a second one"
            );
        }

        command.undo(app.world_mut());
        assert_eq!(
            doc_and_ecs_name(&app, entity),
            (Some("Old".to_string()), Some("Old".to_string())),
            "undo restores the old name in both document and ECS"
        );
        let ast = app.world().resource::<SceneBsnAst>();
        let node = ast.ast_for(entity).unwrap();
        assert_eq!(name_patch_count(ast, node), 1);
    }

    #[test]
    fn renaming_to_an_empty_string_removes_the_name_and_undo_restores_it() {
        let mut app = field_app();
        let entity = app.world_mut().spawn(Name::new("Old")).id();
        create_entity_in_ast(app.world_mut(), entity, None);

        let mut command = name_command(entity, Some("Old"), "");
        command.execute(app.world_mut());
        assert_eq!(
            doc_and_ecs_name(&app, entity),
            (None, None),
            "an empty name removes the patch and the ECS Name"
        );

        command.undo(app.world_mut());
        assert_eq!(
            doc_and_ecs_name(&app, entity),
            (Some("Old".to_string()), Some("Old".to_string()))
        );
    }

    /// One entity carrying `component`, linked into the document and selected.
    fn selected_app<T: Component + bevy::reflect::GetTypeRegistration>(
        component: T,
    ) -> (App, Entity) {
        let mut app = field_app();
        app.register_type::<T>();
        let entity = app.world_mut().spawn(component).id();
        create_entity_in_ast(app.world_mut(), entity, None);
        jackdaw_bsn::sync_to_ast(app.world_mut(), entity, std::any::TypeId::of::<T>());
        app.world_mut().resource_mut::<Selection>().entities = vec![entity];
        (app, entity)
    }

    /// The `T` a save and reload gives back: the document emitted to text, read
    /// back, and applied onto a fresh entity.
    fn reloaded<T: Component + Clone + bevy::reflect::TypePath>(app: &App) -> T {
        let text = jackdaw_bsn::emit_scene(app.world().resource::<SceneBsnAst>());
        let (ast, root) = jackdaw_bsn::parse_bsn(&text)
            .unwrap_or_else(|err| panic!("the saved text reads back: {err}\n{text}"));
        let patch = ast
            .find_patch_by_type_path(root, T::type_path())
            .and_then(|patch| ast.get_patch(patch))
            .cloned()
            .unwrap_or_else(|| panic!("the saved text holds the component:\n{text}"));
        let mut world = World::new();
        world.insert_resource(app.world().resource::<AppTypeRegistry>().clone());
        let entity = world.spawn_empty().id();
        jackdaw_bsn::apply_component_patch(&mut world, entity, &patch);
        world
            .get::<T>(entity)
            .cloned()
            .unwrap_or_else(|| panic!("the component applies from:\n{text}"))
    }

    fn undo(app: &mut App) {
        app.world_mut()
            .resource_scope(|world, mut history: Mut<CommandHistory>| history.undo(world));
    }

    fn authored(app: &App, entity: Entity, type_path: &str, field_path: &str) -> Option<BsnValue> {
        let ast = app.world().resource::<SceneBsnAst>();
        get_bsn_field(ast, ast.ast_for(entity)?, type_path, field_path)
    }

    #[test]
    fn a_font_size_edit_at_its_default_variant_saves_and_reloads() {
        let (mut app, entity) = selected_app(TextFont::default());
        let type_path = TextFont::type_path();
        field_edit_commit(
            app.world_mut(),
            type_path,
            "font_size.0",
            &serde_json::json!(1.5),
            "Set field",
        );

        assert!(matches!(
            app.world().get::<TextFont>(entity).map(|font| font.font_size.clone()),
            Some(FontSize::Rem(size)) if size == 1.5
        ));
        assert!(matches!(
            reloaded::<TextFont>(&app).font_size,
            FontSize::Rem(size) if size == 1.5
        ));

        undo(&mut app);
        assert_eq!(
            authored(&app, entity, type_path, "font_size"),
            None,
            "undo takes back the whole variant the edit authored"
        );
        assert!(matches!(
            app.world().get::<TextFont>(entity).map(|font| font.font_size.clone()),
            Some(FontSize::Rem(size)) if size == 1.0
        ));
    }

    #[test]
    fn a_struct_variant_edit_at_its_default_keeps_the_other_fields() {
        let (mut app, _) = selected_app(DistanceFog::default());
        field_edit_commit(
            app.world_mut(),
            DistanceFog::type_path(),
            "falloff.start",
            &serde_json::json!(5.0),
            "Set field",
        );

        let fog = reloaded::<DistanceFog>(&app);
        assert!(
            matches!(fog.falloff, FogFalloff::Linear { start, end } if start == 5.0 && end == 100.0),
            "got {:?}",
            fog.falloff
        );
    }

    #[derive(Component, Reflect, Default, Clone, PartialEq, Debug)]
    #[reflect(Component, Default)]
    struct Reach {
        range: (f32, f32),
    }

    #[test]
    fn a_tuple_field_edit_at_its_default_saves_and_reloads() {
        let (mut app, _) = selected_app(Reach::default());
        field_edit_commit(
            app.world_mut(),
            Reach::type_path(),
            "range.1",
            &serde_json::json!(4.0),
            "Set field",
        );

        assert_eq!(reloaded::<Reach>(&app).range, (0.0, 4.0));
    }

    #[derive(Component, Reflect, Default, Clone, PartialEq, Debug)]
    #[reflect(Component, Default)]
    struct Cooldown {
        timer: Timer,
    }

    #[test]
    fn a_timer_saves_and_reloads_with_its_duration() {
        let cooldown = Cooldown {
            timer: Timer::from_seconds(2.5, TimerMode::Repeating),
        };
        let (app, _) = selected_app(cooldown.clone());

        assert_eq!(reloaded::<Cooldown>(&app), cooldown);
    }

    #[test]
    fn a_commit_with_nothing_selected_is_refused() {
        let mut app = field_app();
        app.register_type::<Reach>();
        let refused = try_field_edit_commit(
            app.world_mut(),
            Reach::type_path(),
            "range.0",
            &serde_json::json!(1.0),
            "Set field",
        )
        .expect_err("no target took it");
        assert!(refused.0.contains("nothing selected"), "{refused}");
        assert!(
            app.world()
                .resource::<CommandHistory>()
                .undo_stack
                .is_empty()
        );
    }
}

#[cfg(test)]
mod spawned_entities_tests {
    use super::*;

    /// The list belongs to the call that opened it: outside one nothing is
    /// recorded, so a session driven from the menus never grows a list
    /// nobody is going to read.
    #[test]
    fn nothing_is_recorded_while_no_call_is_watching() {
        let mut world = World::new();
        let entity = world.spawn_empty().id();
        SpawnedEntities::record(&mut world, entity);
        assert!(SpawnedEntities::take(&mut world).is_empty());
    }

    /// Taking the list ends the watch, so what the next spawn does is not
    /// reported against the call that has already answered.
    #[test]
    fn a_spawn_after_the_call_took_its_list_is_not_recorded() {
        let mut world = World::new();
        SpawnedEntities::watch(&mut world);
        let first = world.spawn_empty().id();
        SpawnedEntities::record(&mut world, first);
        assert_eq!(SpawnedEntities::take(&mut world), vec![first]);

        let second = world.spawn_empty().id();
        SpawnedEntities::record(&mut world, second);
        assert!(SpawnedEntities::take(&mut world).is_empty());
    }

    /// An undo inside a watched call takes its spawn back, and a caller
    /// told about an entity that is no longer there cannot act on it.
    #[test]
    fn a_spawn_taken_back_is_not_reported() {
        let mut world = World::new();
        SpawnedEntities::watch(&mut world);
        let kept = world.spawn_empty().id();
        let undone = world.spawn_empty().id();
        SpawnedEntities::record(&mut world, kept);
        SpawnedEntities::record(&mut world, undone);
        SpawnedEntities::forget(&mut world, undone);
        assert_eq!(SpawnedEntities::take(&mut world), vec![kept]);
    }
}

#[cfg(test)]
mod bsn_doc_coherence_tests {
    use super::*;
    use jackdaw_api_internal::snapshot::SceneSnapshotter;
    use jackdaw_bsn::{BsnValue, SceneBsnAst, get_bsn_field};

    /// A world holding what the snapshotter reads.
    fn coherence_app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        app.init_resource::<SceneBsnAst>();
        app.init_resource::<crate::selection::Selection>();
        app.init_resource::<jackdaw_commands::CommandHistory>();
        // Editor-state resources the snapshotter captures alongside the doc.
        app.init_resource::<crate::brush::EditMode>();
        app.init_resource::<crate::active_tool::ActiveTool>();
        app.init_resource::<crate::gizmos::GizmoSpace>();
        app.init_resource::<crate::snapping::SnapSettings>();
        app.init_resource::<crate::view_modes::ViewModeSettings>();
        app.init_resource::<crate::viewport_overlays::OverlaySettings>();
        app.register_type::<Name>();
        app.register_type::<Transform>();
        app.register_type::<jackdaw_scene_types::SceneRootTag>();
        app
    }

    #[test]
    fn undo_respawn_rebuilds_the_bsn_document() {
        let mut app = coherence_app();

        let entity = app
            .world_mut()
            .spawn((
                Name::new("Node"),
                Transform::from_xyz(1.0, 0.0, 0.0),
                jackdaw_scene_types::SceneRootTag,
            ))
            .id();
        crate::scene_io::register_entity_in_ast(app.world_mut(), entity);

        // Snapshot through the document snapshotter (the undo baseline).
        let snapshot = crate::undo_snapshot::BsnDocumentSnapshotter.capture(app.world_mut());

        let type_path = "bevy_transform::components::transform::Transform";
        let mut command = SetBsnField {
            entity,
            type_path: type_path.to_string(),
            field_path: "translation.x".to_string(),
            old_value: Some(BsnValue::Float(1.0)),
            new_value: BsnValue::Float(9.0),
            was_derived: false,
        };
        command.execute(app.world_mut());

        // Undo restore path: respawn the world from the snapshot.
        snapshot.apply(app.world_mut());

        // The respawn re-minted the entity; the document must follow it.
        let mut query = app
            .world_mut()
            .query_filtered::<Entity, With<jackdaw_scene_types::SceneRootTag>>();
        let respawned = query.single(app.world()).expect("respawned entity");
        let ast = app.world().resource::<SceneBsnAst>();
        let pe = ast
            .ast_for(respawned)
            .expect("document links the respawned entity");
        let value = get_bsn_field(ast, pe, type_path, "translation.x");
        assert!(
            matches!(value, Some(BsnValue::Float(x)) if (x - 1.0).abs() < 1e-6),
            "document reflects the restored value"
        );
        assert!(
            ast.ast_for(entity).is_none() || entity == respawned,
            "no stale link to the pre-undo entity"
        );
    }

    /// A restore mints a fresh id, so a second undo must still find the
    /// snapshot under the id it was taken with.
    #[test]
    fn a_despawn_undoes_again_after_a_redo() {
        let mut app = coherence_app();
        let entity = app
            .world_mut()
            .spawn((
                Name::new("Node"),
                Transform::from_xyz(1.0, 0.0, 0.0),
                jackdaw_scene_types::SceneRootTag,
            ))
            .id();
        crate::scene_io::register_entity_in_ast(app.world_mut(), entity);

        let mut command = DespawnEntity::from_world(app.world_mut(), entity);
        command.execute(app.world_mut());
        command.undo(app.world_mut());
        assert!(
            app.world().get_entity(command.entity).is_ok(),
            "the first undo puts the entity back"
        );

        command.execute(app.world_mut());
        command.undo(app.world_mut());

        assert!(
            app.world().get_entity(command.entity).is_ok(),
            "the second undo puts the entity back too"
        );
        assert!(
            app.world()
                .resource::<SceneBsnAst>()
                .ast_for(command.entity)
                .is_some(),
            "and the document links what it put back"
        );
    }
}

#[cfg(test)]
mod whole_number_tests {
    use super::*;

    #[test]
    fn integer_fields_refuse_values_they_cannot_hold_exactly() {
        let registry = bevy::reflect::TypeRegistry::new();
        let mut unsigned: u32 = 7;
        assert!(!apply_json_to_reflect(
            &mut unsigned,
            &serde_json::json!(-5),
            &registry
        ));
        assert_eq!(unsigned, 7, "a negative is not clamped to 0");

        let mut signed: i32 = 7;
        assert!(!apply_json_to_reflect(
            &mut signed,
            &serde_json::json!(1.5),
            &registry
        ));
        assert!(!apply_json_to_reflect(
            &mut signed,
            &serde_json::json!(3e9),
            &registry
        ));
        assert_eq!(signed, 7, "neither truncated nor wrapped");

        assert!(apply_json_to_reflect(
            &mut signed,
            &serde_json::json!(3.0),
            &registry
        ));
        assert_eq!(signed, 3, "a whole float is the number it spells");
        assert!(apply_json_to_reflect(
            &mut unsigned,
            &serde_json::json!(4_000_000_000u64),
            &registry
        ));
        assert_eq!(unsigned, 4_000_000_000);
    }
}
