//! Apply BSN AST patches to ECS entities via reflection.
//!
//! [`apply_dirty_ast_patches`] processes entities marked [`AstDirty`],
//! reading their patches from the AST and inserting the corresponding
//! ECS components. Called explicitly during scene load and paste operations.

use std::any::TypeId;

use bevy::asset::uuid::Uuid;
use bevy::asset::{Asset, AssetServer, ReflectHandle};
use bevy::ecs::reflect::{AppTypeRegistry, ReflectComponent};
use bevy::platform::collections::HashSet;
use bevy::prelude::*;
use bevy::reflect::{
    PartialReflect, ReflectFromReflect, ReflectMut, ReflectRef, TypeRegistry,
    enums::{DynamicEnum, DynamicVariant, Enum, VariantType},
    list::DynamicList,
    map::{DynamicMap, Map},
    prelude::ReflectDefault,
};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::{
    AstNodeRef, BsnField, BsnPatch, BsnStructData, BsnStructFields, BsnTupleStructData, BsnValue,
    SceneBsnAst,
};

/// Marker component: the entity's AST patches have changed and need to be
/// applied to ECS.
#[derive(Component)]
pub struct AstDirty;

/// Assets available while applying document values: a map of the references
/// already loaded, consulted first for any string a handle field spells, and
/// the asset server for everything else.
pub struct BsnApplyAssets<'a> {
    pub server: &'a AssetServer,
    pub local: Option<&'a bevy::platform::collections::HashMap<String, bevy::asset::UntypedHandle>>,
    /// Where a reference `local` has no entry for is noted, when the caller
    /// follows up on references that start resolving later.
    pub unresolved: Option<&'a UnresolvedReferences>,
}

/// The high half of a placeholder's id, which says what it is with no lookup.
const PLACEHOLDER_HIGH: u64 = u64::from_be_bytes(*b"jackdaw\0");

/// Whether `handle` holds a name with no asset behind it yet.
pub fn is_placeholder<A: Asset>(handle: &Handle<A>) -> bool {
    match handle {
        Handle::Uuid(uuid, _) => is_placeholder_uuid(*uuid),
        Handle::Strong(_) => false,
    }
}

/// [`is_placeholder`] for an id.
pub fn is_placeholder_id(id: bevy::asset::UntypedAssetId) -> bool {
    matches!(id, bevy::asset::UntypedAssetId::Uuid { uuid, .. } if is_placeholder_uuid(uuid))
}

fn is_placeholder_uuid(uuid: Uuid) -> bool {
    uuid.as_u64_pair().0 == PLACEHOLDER_HIGH
}

/// Whether `handle` has nothing to draw: it is cleared, or waits on a name.
pub fn holds_no_asset<A: Asset>(handle: &Handle<A>) -> bool {
    *handle == Handle::default() || is_placeholder(handle)
}

/// What the editor holds for references with no asset behind them.
///
/// A `#Name`, an `@Name` or a document path with no file that does not resolve
/// becomes a placeholder handle, as any other path that does not load is still a
/// handle holding its path. It is weak and keeps nothing alive, it travels with
/// whatever copies the field, and a default handle therefore only ever means
/// cleared. Only the editor installs this: a game reading the same document holds
/// the default handle for a name, and asks its asset server for a path.
#[derive(Resource, Default, Clone)]
pub struct UnresolvedReferences(Arc<Mutex<Unresolved>>);

#[derive(Default)]
struct Unresolved {
    /// References no asset has answered yet, the paths of failed loads among them.
    waiting: HashSet<(String, TypeId)>,
    placeholders: bevy::platform::collections::HashMap<(String, TypeId), Uuid>,
    /// Kept after a name arrives: an undo record may still hold the placeholder.
    names: bevy::platform::collections::HashMap<Uuid, (String, TypeId)>,
    /// Assets whose file went while they stayed held, with the path it was at.
    retired: bevy::platform::collections::HashMap<
        bevy::asset::UntypedAssetId,
        (String, bevy::asset::UntypedHandle),
    >,
    /// Where the open project's files are, to tell a document path with no file.
    assets_dir: Option<std::path::PathBuf>,
}

impl UnresolvedReferences {
    fn held(&self) -> MutexGuard<'_, Unresolved> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The one placeholder for `reference` as an asset of `type_id`.
    pub fn placeholder(&self, reference: &str, type_id: TypeId) -> bevy::asset::UntypedHandle {
        let key = (reference.to_string(), type_id);
        let mut held = self.held();
        if held.waiting.insert(key.clone()) {
            log::warn!(
                "asset reference '{reference}' did not resolve in the project catalog or \
                 embedded assets; it stays named and holds no asset"
            );
        }
        let uuid = match held.placeholders.get(&key) {
            Some(uuid) => *uuid,
            None => {
                let uuid = Uuid::from_u64_pair(PLACEHOLDER_HIGH, held.names.len() as u64);
                held.placeholders.insert(key.clone(), uuid);
                held.names.insert(uuid, key);
                uuid
            }
        };
        bevy::asset::UntypedHandle::Uuid { type_id, uuid }
    }

    /// Say where the open project's files are.
    pub fn set_assets_dir(&self, assets: Option<std::path::PathBuf>) {
        self.held().assets_dir = assets;
    }

    /// Whether `reference` is a document path the open project has no file for.
    /// A path to any other asset type is the asset server's to find. A path already
    /// waiting is not looked for again: its file arrives through the asset index,
    /// so a scene naming it on every face costs one look.
    fn names_missing_document(&self, reference: &str, type_id: TypeId) -> bool {
        let path = std::path::Path::new(reference);
        if !crate::file::is_document_path(path) || reference.contains("://") {
            return false;
        }
        let assets = {
            let held = self.held();
            let key = (reference.to_string(), type_id);
            if held.waiting.contains(&key) && held.placeholders.contains_key(&key) {
                return true;
            }
            held.assets_dir.clone()
        };
        assets.is_some_and(|assets| crate::file::existing_form(&assets.join(path)).is_none())
    }

    /// Hold `reference`, a path, as something a later asset may answer.
    pub fn note(&self, reference: &str, type_id: TypeId) {
        self.held().waiting.insert((reference.to_string(), type_id));
    }

    /// The name a placeholder stands for, or the path of a retired asset's file.
    pub fn name_of(&self, id: bevy::asset::UntypedAssetId) -> Option<String> {
        let held = self.held();
        if let bevy::asset::UntypedAssetId::Uuid { uuid, .. } = id
            && is_placeholder_uuid(uuid)
        {
            return held.names.get(&uuid).map(|(name, _)| name.clone());
        }
        held.retired.get(&id).map(|(path, _)| path.clone())
    }

    /// Every asset [`Self::name_of`] has a name for.
    pub fn named_ids(&self) -> Vec<bevy::asset::UntypedAssetId> {
        let held = self.held();
        held.names
            .iter()
            .map(|(uuid, (_, type_id))| bevy::asset::UntypedAssetId::Uuid {
                type_id: *type_id,
                uuid: *uuid,
            })
            .chain(held.retired.keys().copied())
            .collect()
    }

    /// Hold on to an asset whose file at `path` has gone: what names it keeps the
    /// path, as a reference that cannot be found does, and it stays what the path
    /// resolves to until the file returns.
    pub fn retire(&self, path: &str, handle: &bevy::asset::UntypedHandle) {
        self.held()
            .retired
            .insert(handle.id(), (path.to_string(), handle.clone()));
    }

    /// Whether `id`'s file has gone.
    pub fn is_retired(&self, id: bevy::asset::UntypedAssetId) -> bool {
        self.held().retired.contains_key(&id)
    }

    /// The retired assets by the path their file was at, in a settled order so the
    /// same one answers for a path each time.
    pub fn retired(&self) -> Vec<(String, bevy::asset::UntypedHandle)> {
        let mut retired: Vec<_> = self.held().retired.values().cloned().collect();
        retired.sort_by_key(|(_, handle)| handle.id());
        retired
    }

    /// The asset of `type_id` retired from `path`, for a file returning there.
    pub fn retired_at(&self, path: &str, type_id: TypeId) -> Option<bevy::asset::UntypedHandle> {
        self.retired()
            .into_iter()
            .find(|(from, handle)| from == path && handle.type_id() == type_id)
            .map(|(_, handle)| handle)
    }

    /// Forget the retired assets `filed` says have a file again.
    pub fn refile(&self, filed: impl Fn(bevy::asset::UntypedAssetId) -> bool) {
        self.held().retired.retain(|id, _| !filed(*id));
    }

    /// Stop waiting on anything and let go of retired assets, as opening another
    /// project does. Placeholders stay, since the ones held by name mean the same
    /// in the next project.
    pub fn clear(&self) {
        let mut held = self.held();
        held.waiting.clear();
        held.retired.clear();
    }

    /// Stop waiting on the references `arrived` accepts, and hand them over.
    pub fn take_arrived(&self, arrived: impl Fn(&str, TypeId) -> bool) -> HashSet<String> {
        let mut held = self.held();
        let mut taken = HashSet::new();
        held.waiting.retain(|(reference, type_id)| {
            let answered = arrived(reference, *type_id);
            if answered {
                taken.insert(reference.clone());
            }
            !answered
        });
        taken
    }
}

/// The references the open scene resolves: the paths of the project's asset
/// files, the `#Name` entries the document embeds, and the `@Name` spelling
/// older files use. Kept as a resource so document applies after load resolve
/// what a handle field names.
#[derive(Resource, Default)]
pub struct BsnSceneAssets(
    pub bevy::platform::collections::HashMap<String, bevy::asset::UntypedHandle>,
);

/// The references the project holds outside any one scene: an asset file under
/// the path that names it, and the bare name older files spell it by.
///
/// A scene load folds this into [`BsnSceneAssets`], so a scene resolves the
/// project's asset files as well as the ones it embeds.
#[derive(Resource, Default)]
pub struct BsnProjectAssets(
    pub bevy::platform::collections::HashMap<String, bevy::asset::UntypedHandle>,
);

/// The reference each loaded asset is emitted under: the path of the file it
/// came from, for the handles the asset server cannot name.
#[derive(Resource, Default)]
pub struct BsnAssetPaths(
    pub bevy::platform::collections::HashMap<bevy::asset::UntypedAssetId, String>,
);

/// Every reference a value can be resolved against: the project's asset files,
/// with the open scene's own entries over them.
///
/// A scene load folds the project's references into [`BsnSceneAssets`], so an
/// apply reads that one map; this is for the callers that resolve a reference
/// outside a scene, such as an operator setting a field by path.
pub fn apply_reference_map(
    world: &World,
) -> bevy::platform::collections::HashMap<String, bevy::asset::UntypedHandle> {
    let mut map = world
        .get_resource::<BsnProjectAssets>()
        .map(|assets| assets.0.clone())
        .unwrap_or_default();
    if let Some(scene) = world.get_resource::<BsnSceneAssets>() {
        for (reference, handle) in &scene.0 {
            map.insert(reference.clone(), handle.clone());
        }
    }
    map
}

/// Type paths the open project's schema reports and the editor has no ECS
/// registration for, so apply skips a patch naming one without the "not in the
/// registry" warning.
///
/// Absent in the game runtime, which registers the project's types. The set is
/// only as fresh as the last extraction.
#[derive(Resource, Default)]
pub struct DocumentOnlyTypes {
    types: HashSet<String>,
    /// The enums among them, which alone answer for a name one segment longer
    /// than a reported type (`Team::Red` against a reported `Team`).
    enums: HashSet<String>,
}

impl DocumentOnlyTypes {
    /// Build the set from the project's component type paths and the subset of
    /// those that are enums.
    pub fn new(types: HashSet<String>, enums: HashSet<String>) -> Self {
        Self { types, enums }
    }

    /// Whether the project's schema accounts for `type_path`, directly or as a
    /// variant of one of its enums.
    pub fn covers(&self, type_path: &str) -> bool {
        if self.types.contains(type_path) {
            return true;
        }
        type_path
            .rsplit_once("::")
            .is_some_and(|(owner, _)| self.enums.contains(owner))
    }
}

/// Type paths the last apply resolved to nothing, absent from the registry and
/// from [`DocumentOnlyTypes`] both, which loaders read to report once that the
/// project needs rebuilding.
#[derive(Resource, Default)]
pub struct UnresolvedTypes {
    types: std::collections::BTreeSet<String>,
    /// What the last emitted remedy named, so an unchanged one stays quiet
    /// across the reloads an undo restore causes.
    reported: std::collections::BTreeSet<String>,
}

impl UnresolvedTypes {
    /// The type paths the last apply could not resolve.
    pub fn types(&self) -> &std::collections::BTreeSet<String> {
        &self.types
    }

    /// Whether the last apply resolved everything it was given.
    pub fn is_empty(&self) -> bool {
        self.types.is_empty()
    }

    /// Forget the previous scene's findings, keeping what was last reported so
    /// an unchanged remedy stays quiet across reloads.
    pub fn start_scene(&mut self) {
        self.types.clear();
    }

    /// The remedy to log, or `None` when there is nothing new to say.
    pub fn take_remedy(&mut self) -> Option<String> {
        if self.types.is_empty() || self.types == self.reported {
            return None;
        }
        self.reported = self.types.clone();
        Some(unresolved_remedy(&self.types))
    }
}

/// The line a load reports when a type resolved to nothing: what is missing,
/// and the rebuild that would supply it.
fn unresolved_remedy(types: &std::collections::BTreeSet<String>) -> String {
    let plural = if types.len() == 1 { "" } else { "s" };
    format!(
        "{} type{plural} in this scene {} in neither the editor's registry nor \
         the project's extracted schema ({}); rebuild the project so the editor \
         picks up its types.",
        types.len(),
        if types.len() == 1 { "is" } else { "are" },
        types
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// Records `type_path` as unapplied and answers whether it is a known project
/// component, in which case the caller stays quiet.
fn note_unapplied(world: &mut World, type_path: &str) -> bool {
    if world
        .get_resource::<DocumentOnlyTypes>()
        .is_some_and(|known| known.covers(type_path))
    {
        return true;
    }
    if let Some(mut unresolved) = world.get_resource_mut::<UnresolvedTypes>() {
        unresolved.types.insert(type_path.to_string());
    }
    false
}

/// Spawn ECS entities from the [`SceneBsnAst`] resource, linking them back to
/// AST nodes. All entities are marked [`AstDirty`] so a following call to
/// [`apply_dirty_ast_patches`] populates ECS components.
pub fn spawn_from_ast(world: &mut World) -> Vec<Entity> {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let roots = {
        let reg = registry.read();
        let ast = world.resource::<SceneBsnAst>();
        // Named asset entries stay in the document for round-trip save but
        // are not scene entities; the loader routes them into asset stores.
        crate::catalog::entity_roots(ast, &reg)
    };
    let mut spawned = Vec::new();

    for root in roots {
        spawn_ast_node(world, root, None, &mut spawned);
    }

    spawned
}

/// Spawn an ECS entity for `ast_entity` (and recursively its authored children),
/// link them in [`SceneBsnAst`], and mark them [`AstDirty`]. `parent` is the
/// live ECS parent (`ChildOf`), when any. Callers must follow with
/// [`apply_dirty_ast_patches`].
pub fn spawn_ast_node(
    world: &mut World,
    ast_entity: Entity,
    parent: Option<Entity>,
    spawned: &mut Vec<Entity>,
) {
    spawn_ast_node_to_depth(world, ast_entity, parent, spawned, 0);
}

/// [`spawn_ast_node`] counting how deep it has gone, so a document whose
/// `Children` lists form a cycle stops at [`crate::MAX_AST_DEPTH`] rather
/// than spawning entities until memory runs out.
fn spawn_ast_node_to_depth(
    world: &mut World,
    ast_entity: Entity,
    parent: Option<Entity>,
    spawned: &mut Vec<Entity>,
    depth: usize,
) {
    if depth >= crate::MAX_AST_DEPTH {
        log::warn!(
            "document node {ast_entity} is deeper than {}; it was not spawned",
            crate::MAX_AST_DEPTH
        );
        return;
    }
    let ecs_entity = world
        .spawn((
            AstNodeRef {
                patches_entity: ast_entity,
            },
            AstDirty,
        ))
        .id();

    if let Some(parent) = parent {
        world.entity_mut(ecs_entity).insert(ChildOf(parent));
    }

    // Link ECS to AST in the resource.
    world
        .resource_mut::<SceneBsnAst>()
        .link(ecs_entity, ast_entity);

    spawned.push(ecs_entity);

    // Recurse into children.
    let children_ast = {
        let ast = world.resource::<SceneBsnAst>();
        let Some(patches) = ast.get_patches(ast_entity) else {
            return;
        };
        let mut children = Vec::new();
        for &pe in &patches.0 {
            if let Some(BsnPatch::Children(child_list)) = ast.get_patch(pe) {
                children.extend(child_list.iter().copied());
            }
        }
        children
    };

    for child_ast in children_ast {
        spawn_ast_node_to_depth(world, child_ast, Some(ecs_entity), spawned, depth + 1);
    }
}

/// Applies AST patches to all dirty entities, then removes the marker. Called
/// explicitly during scene load; it is not registered as a per-frame system.
pub fn apply_dirty_ast_patches(world: &mut World) {
    let references = scene_references(world);
    let dirty: Vec<Entity> = world
        .query_filtered::<Entity, With<AstDirty>>()
        .iter(world)
        .collect();

    for entity in dirty {
        apply_ast_to_entity(world, entity, references.as_ref());
        if let Ok(mut ec) = world.get_entity_mut(entity) {
            ec.remove::<AstDirty>();
        }
    }
}

/// Read an entity's AST patches and apply them to the ECS entity via reflection.
pub fn apply_ast_to_ecs(world: &mut World, entity: Entity) {
    let references = scene_references(world);
    apply_ast_to_entity(world, entity, references.as_ref());
}

type SceneReferences = bevy::platform::collections::HashMap<String, bevy::asset::UntypedHandle>;

/// A copy of [`BsnSceneAssets`], held across a pass that writes to the world
/// while resolving references, and made once for the whole of it.
fn scene_references(world: &World) -> Option<SceneReferences> {
    world
        .get_resource::<BsnSceneAssets>()
        .map(|assets| assets.0.clone())
}

fn apply_ast_to_entity(world: &mut World, entity: Entity, references: Option<&SceneReferences>) {
    let Some(ast_ref) = world.get::<AstNodeRef>(entity) else {
        return;
    };
    let patches_entity = ast_ref.patches_entity;

    let ast = world.resource::<SceneBsnAst>();
    let Some(patches) = ast.get_patches(patches_entity) else {
        return;
    };
    let patch_entities: Vec<Entity> = patches.0.clone();

    // Sibling entities are comma-separated; a hand-edited file that
    // drops the comma silently folds the next entity's patches into
    // this one, with only the extra Name patch as evidence. Merged
    // camera-plus-light entities from exactly this mistake shipped in
    // the scaffold template once, so the trap deserves a loud pointer.
    let names = patch_entities
        .iter()
        .filter(|&&pe| matches!(ast.get_patch(pe), Some(BsnPatch::Name(_))))
        .count();
    if names > 1 {
        log::warn!(
            "BSN entity has {names} #names; a missing comma between sibling \
             entities merges them into one. Check the scene file for a \
             patch group holding more than one #name."
        );
    }

    for pe in patch_entities {
        let Some((patch, moved)) = patch_to_apply(world, pe) else {
            continue;
        };
        match &patch {
            BsnPatch::Name(name) => {
                world.entity_mut(entity).insert(Name::new(name.clone()));
            }
            BsnPatch::Type(type_path) => {
                apply_type_patch(world, entity, type_path);
            }
            BsnPatch::Struct(data) => {
                apply_struct_patch(world, entity, data, references);
            }
            BsnPatch::TupleStruct(data) => {
                apply_tuple_struct_patch(world, entity, data, references);
            }
            // Base, Template, Children handled elsewhere.
            _ => {}
        }
        if moved {
            restore_applied_patch(world, pe, patch);
        }
    }

    // A saved document leaves out the default `Visibility`, and a placed entity
    // without one breaks visibility propagation for its children.
    if let Ok(mut entity_mut) = world.get_entity_mut(entity)
        && entity_mut.contains::<Transform>()
        && !entity_mut.contains::<Visibility>()
    {
        entity_mut.insert(Visibility::Inherited);
    }
}

/// `pe`'s patch, free of the document so the world can be written while it is
/// read, and whether it was moved out and has to go back. A brush holds most of a
/// large document, so it is moved rather than copied; nothing reads a brush's
/// patch while the component goes in, since its observers only queue work.
fn patch_to_apply(world: &mut World, pe: Entity) -> Option<(BsnPatch, bool)> {
    let mut ast = world.resource_mut::<SceneBsnAst>();
    let ast = ast.bypass_change_detection();
    let mut slot = ast.world.get_mut::<BsnPatch>(pe)?;
    let is_brush = matches!(&*slot, BsnPatch::Struct(data) if data.type_path == crate::emitter::BRUSH_TYPE_PATH);
    if !is_brush {
        return Some((slot.clone(), false));
    }
    let moved = std::mem::replace(
        slot.bypass_change_detection(),
        BsnPatch::Type(String::new()),
    );
    Some((moved, true))
}

fn restore_applied_patch(world: &mut World, pe: Entity, patch: BsnPatch) {
    let mut ast = world.resource_mut::<SceneBsnAst>();
    let ast = ast.bypass_change_detection();
    if let Some(mut slot) = ast.world.get_mut::<BsnPatch>(pe) {
        *slot.bypass_change_detection() = patch;
    }
}

/// Apply a single component patch to an ECS entity. The editor's field-edit
/// command uses this to mirror a document change onto the live entity through
/// the same code paths as scene load.
pub fn apply_component_patch(world: &mut World, entity: Entity, patch: &BsnPatch) {
    match patch {
        BsnPatch::Type(type_path) => apply_type_patch(world, entity, type_path),
        BsnPatch::Struct(data) => {
            let references = scene_references(world);
            apply_struct_patch(world, entity, data, references.as_ref());
        }
        BsnPatch::TupleStruct(data) => {
            let references = scene_references(world);
            apply_tuple_struct_patch(world, entity, data, references.as_ref());
        }
        BsnPatch::Name(_)
        | BsnPatch::Base(_)
        | BsnPatch::Template(_, _)
        | BsnPatch::Children(_) => {}
    }
}

/// Apply what `field_path` of `entity`'s `type_path` patch holds to the live
/// component, leaving the rest of it as it stands.
///
/// A field a list element leaves out is written as the default it reads back
/// as. When the live component cannot take the path, the deepest step of it that
/// both sides hold is written. An empty path, a component the entity does not
/// hold yet, or a patch the path cannot read into, applies the patch whole.
pub fn apply_component_patch_field(
    world: &mut World,
    entity: Entity,
    type_path: &str,
    field_path: &str,
) {
    apply_component_patch_fields(world, entity, type_path, &[field_path]);
}

/// [`apply_component_patch_field`] for several fields of one component, which is
/// written once.
pub fn apply_component_patch_fields(
    world: &mut World,
    entity: Entity,
    type_path: &str,
    field_paths: &[&str],
) {
    if let Some(written) = live_with_patch_fields(world, entity, type_path, field_paths) {
        let registry = world.resource::<AppTypeRegistry>().clone();
        let reg = registry.read();
        if let Some(reflect_component) = reg
            .get_with_type_path(type_path)
            .and_then(|registration| registration.data::<ReflectComponent>())
            && let Ok(mut entity_mut) = world.get_entity_mut(entity)
        {
            reflect_component.insert(&mut entity_mut, written.as_partial_reflect(), &reg);
        }
        return;
    }
    let ast = world.resource::<SceneBsnAst>();
    let patch = ast
        .ast_for(entity)
        .and_then(|node| ast.find_patch_by_type_path(node, type_path))
        .and_then(|patch| ast.get_patch(patch))
        .cloned();
    if let Some(patch) = patch {
        apply_component_patch(world, entity, &patch);
    }
}

/// Write `value` to `field_path` of `entity`'s live `type_path` component,
/// leaving the document as it is. Whether the field took the value.
pub fn write_live_field(
    world: &mut World,
    entity: Entity,
    type_path: &str,
    field_path: &str,
    value: &BsnValue,
) -> bool {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let reg = registry.read();
    let Some(reflect_component) = reg
        .get_with_type_path(type_path)
        .and_then(|registration| registration.data::<ReflectComponent>())
    else {
        return false;
    };
    let Some(written) = live_with_field(world, entity, reflect_component, field_path, value, &reg)
    else {
        return false;
    };
    let Ok(mut entity_mut) = world.get_entity_mut(entity) else {
        return false;
    };
    reflect_component.insert(&mut entity_mut, written.as_partial_reflect(), &reg);
    true
}

/// A copy of `entity`'s live component with `value` written at `field_path`.
fn live_with_field(
    world: &World,
    entity: Entity,
    reflect_component: &ReflectComponent,
    field_path: &str,
    value: &BsnValue,
    registry: &TypeRegistry,
) -> Option<Box<dyn PartialReflect>> {
    let held = reflect_component.reflect(world.get_entity(entity).ok()?)?;
    let mut live = held.to_dynamic().ok()?;
    let steps = path_steps(field_path)?;
    let server = world.get_resource::<AssetServer>();
    let assets = server.map(|server| BsnApplyAssets {
        server,
        local: world
            .get_resource::<BsnSceneAssets>()
            .map(|assets| &assets.0),
        unresolved: world.get_resource::<UnresolvedReferences>(),
    });
    let target = live_value_at(&mut *live, &steps, registry)?;
    write_whole(target, value, registry, assets.as_ref())?;
    Some(live)
}

/// A copy of `entity`'s live component with `field_paths` taken from its patch.
fn live_with_patch_fields(
    world: &World,
    entity: Entity,
    type_path: &str,
    field_paths: &[&str],
) -> Option<Box<dyn PartialReflect>> {
    let ast = world.resource::<SceneBsnAst>();
    let node = ast.ast_for(entity)?;
    let patch = ast.get_patch(ast.find_patch_by_type_path(node, type_path)?)?;
    let root = patch_to_value(patch)?;
    if matches!(root, BsnValue::Type(_)) {
        return None;
    }
    let registry = world.resource::<AppTypeRegistry>().read();
    let held = registry
        .get_with_type_path(type_path)?
        .data::<ReflectComponent>()?
        .reflect(world.get_entity(entity).ok()?)?;
    let mut live = held.to_dynamic().ok()?;
    let server = world.get_resource::<AssetServer>();
    let assets = server.map(|server| BsnApplyAssets {
        server,
        local: world
            .get_resource::<BsnSceneAssets>()
            .map(|assets| &assets.0),
        unresolved: world.get_resource::<UnresolvedReferences>(),
    });
    for field_path in field_paths {
        if field_path.is_empty() {
            return None;
        }
        let steps = path_steps(field_path)?;
        if document_value_at(&root, &steps).is_none()
            && let Some(omitted) = omitted_list_field(ast, node, type_path, field_path, &registry)
            && let Some(target) = live_value_at(&mut *live, &steps, &registry)
        {
            merge_bsn_value_into_reflect(target, &omitted, &registry, assets.as_ref());
            continue;
        }
        let depth = (0..=steps.len()).rev().find(|&depth| {
            document_value_at(&root, &steps[..depth]).is_some()
                && live_value_at(&mut *live, &steps[..depth], &registry).is_some()
        })?;
        let value = document_value_at(&root, &steps[..depth])?;
        let target = live_value_at(&mut *live, &steps[..depth], &registry)?;
        if reached_through_list(&root, &steps[..depth]) {
            write_whole(target, value, &registry, assets.as_ref())?;
        } else {
            merge_bsn_value_into_reflect(target, value, &registry, assets.as_ref());
        }
    }
    Some(live)
}

/// Whether `steps` go through a list element, whose left-out fields hold their
/// defaults rather than inherit what the live value holds.
fn reached_through_list(root: &BsnValue, steps: &[PathStep]) -> bool {
    let mut held = root;
    for step in steps {
        if matches!(held, BsnValue::List(_)) {
            return true;
        }
        let Some(next) = navigate_step(held, *step) else {
            return false;
        };
        held = next;
    }
    false
}

/// Replace `target` with what `value` reads as on its own.
fn write_whole(
    target: &mut dyn PartialReflect,
    value: &BsnValue,
    registry: &TypeRegistry,
    assets: Option<&BsnApplyAssets>,
) -> Option<()> {
    let type_id = target.get_represented_type_info()?.type_id();
    let reflected = bsn_value_to_reflect(value, type_id, registry, assets)?;
    apply_authored_value(target, &*reflected);
    Some(())
}

/// The field paths of `patch` that hold one of `names`, as
/// [`apply_component_patch_fields`] takes them. A map is one path: a reference
/// in it is written with the rest of the map.
pub fn fields_naming(patch: &BsnPatch, names: &HashSet<String>) -> Vec<String> {
    let mut found = Vec::new();
    let mut path = String::new();
    match patch {
        BsnPatch::Struct(data) => {
            collect_in_fields(&data.fields, &mut path, names, &mut found);
        }
        BsnPatch::Template(_, Some(fields)) => {
            collect_in_fields(fields, &mut path, names, &mut found);
        }
        BsnPatch::TupleStruct(data) => {
            collect_in_values(&data.values, &mut path, names, &mut found);
        }
        _ => {}
    }
    found
}

fn collect_in_fields(
    fields: &BsnStructFields,
    path: &mut String,
    names: &HashSet<String>,
    found: &mut Vec<String>,
) {
    for field in &fields.0 {
        let at = path.len();
        if at > 0 {
            path.push('.');
        }
        path.push_str(&field.name);
        collect_naming(&field.value, path, names, found);
        path.truncate(at);
    }
}

fn collect_in_values(
    values: &[BsnValue],
    path: &mut String,
    names: &HashSet<String>,
    found: &mut Vec<String>,
) {
    for (index, value) in values.iter().enumerate() {
        let at = path.len();
        if at > 0 {
            path.push('.');
        }
        path.push_str(&index.to_string());
        collect_naming(value, path, names, found);
        path.truncate(at);
    }
}

fn collect_naming(
    value: &BsnValue,
    path: &mut String,
    names: &HashSet<String>,
    found: &mut Vec<String>,
) {
    match value {
        BsnValue::String(reference) => {
            if names.contains(reference) {
                found.push(path.clone());
            }
        }
        BsnValue::Struct(data) => collect_in_fields(&data.fields, path, names, found),
        BsnValue::TupleStruct(data) => collect_in_values(&data.values, path, names, found),
        BsnValue::List(items) => {
            for (index, item) in items.iter().enumerate() {
                let at = path.len();
                path.push_str(&format!("[{index}]"));
                collect_naming(item, path, names, found);
                path.truncate(at);
            }
        }
        BsnValue::Map(entries) => {
            let before = found.len();
            for (_, item) in entries {
                collect_naming(item, path, names, found);
            }
            if found.len() > before {
                found.truncate(before);
                found.push(path.clone());
            }
        }
        _ => {}
    }
}

fn document_value_at<'a>(root: &'a BsnValue, steps: &[PathStep]) -> Option<&'a BsnValue> {
    steps
        .iter()
        .try_fold(root, |value, step| navigate_step(value, *step))
}

fn live_value_at<'a>(
    root: &'a mut dyn PartialReflect,
    steps: &[PathStep],
    registry: &TypeRegistry,
) -> Option<&'a mut dyn PartialReflect> {
    let mut current = root;
    for step in steps {
        current = reflect_step_mut(current, *step, registry)?;
    }
    Some(current)
}

/// Apply a bare type patch (unit struct or enum variant with all defaults).
fn apply_type_patch(world: &mut World, entity: Entity, type_path: &str) {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let reg = registry.read();

    // Try as a direct type first.
    if let Some(registration) = reg.get_with_type_path(type_path) {
        let Some(reflect_default) = registration.data::<ReflectDefault>() else {
            log::warn!("cannot apply '{type_path}': no ReflectDefault registered");
            return;
        };
        let Some(reflect_component) = registration.data::<ReflectComponent>() else {
            log::warn!("cannot apply '{type_path}': not a reflectable component");
            return;
        };
        let value = reflect_default.default();
        reflect_component.insert(
            &mut world.entity_mut(entity),
            value.as_partial_reflect(),
            &reg,
        );
        return;
    }

    // Try as an enum variant: split off last `::` segment.
    if let Some(last_sep) = type_path.rfind("::") {
        let enum_path = &type_path[..last_sep];
        let variant_name = &type_path[last_sep + 2..];

        let Some(registration) = reg.get_with_type_path(enum_path) else {
            if !note_unapplied(world, type_path) {
                log::warn!("cannot apply '{type_path}': type not in the registry");
            }
            return;
        };
        let Some(reflect_default) = registration.data::<ReflectDefault>() else {
            log::warn!("cannot apply '{enum_path}': no ReflectDefault registered");
            return;
        };
        let Some(reflect_component) = registration.data::<ReflectComponent>() else {
            log::warn!("cannot apply '{enum_path}': not a reflectable component");
            return;
        };

        let mut value = reflect_default.default();
        if let ReflectMut::Enum(e) = value.reflect_mut() {
            let dynamic_enum = DynamicEnum::new(variant_name, DynamicVariant::Unit);
            if !apply_enum_variant(e, &dynamic_enum, type_path) {
                return;
            }
        }
        reflect_component.insert(
            &mut world.entity_mut(entity),
            value.as_partial_reflect(),
            &reg,
        );
    }
}

/// Switch `target` to the variant `dynamic` names, refusing rather than dying
/// on one the enum cannot take.
///
/// `PartialReflect::apply` panics on every mismatch a hand-edited document can
/// write, such as an associated constant like `Color::WHITE`, which reads
/// exactly like a unit variant in a type path.
///
/// Returns whether the variant was applied.
fn apply_enum_variant(target: &mut dyn Enum, dynamic: &DynamicEnum, type_path: &str) -> bool {
    match target.try_apply(dynamic) {
        Ok(()) => true,
        Err(err) => {
            let variants = match target.get_represented_type_info() {
                Some(bevy::reflect::TypeInfo::Enum(info)) => info.variant_names().join(", "),
                _ => String::new(),
            };
            log::warn!("cannot apply '{type_path}': {err} (the type has {variants})");
            false
        }
    }
}

/// Apply a struct patch: merge specified fields over existing component (or
/// default if it doesn't exist yet). Nested struct fields are merged
/// recursively so that partial patches like `Transform { translation: Vec3 { x: 5.0 } }`
/// only update the specified sub-fields.
/// Build a `DynamicStruct` carrying the patch's fields, typed from the struct's
/// reflected field info and tagged with its represented type. Used when a struct
/// component has no `ReflectDefault` to seed from and is not already present on
/// the entity, so the patch fields alone define the value. Fields the struct
/// does not declare are ignored; fields the patch omits are left unset, which a
/// strict `FromReflect` will reject for a type without a default.
fn dynamic_struct_from_patch(
    registration: &bevy::reflect::TypeRegistration,
    data: &BsnStructData,
    reg: &TypeRegistry,
    assets_ctx: Option<&BsnApplyAssets>,
) -> bevy::reflect::structs::DynamicStruct {
    let field_types: std::collections::HashMap<String, std::any::TypeId> =
        match registration.type_info() {
            bevy::reflect::TypeInfo::Struct(struct_info) => (0..struct_info.field_len())
                .filter_map(|i| struct_info.field_at(i))
                .map(|field_info| (field_info.name().to_string(), field_info.type_id()))
                .collect(),
            _ => std::collections::HashMap::new(),
        };

    let mut dynamic_struct = bevy::reflect::structs::DynamicStruct::default();
    dynamic_struct.set_represented_type(Some(registration.type_info()));
    for field in &data.fields.0 {
        let Some(&field_type_id) = field_types.get(&field.name) else {
            continue;
        };
        if let Some(reflected) = bsn_value_to_reflect(&field.value, field_type_id, reg, assets_ctx)
        {
            dynamic_struct.insert_boxed(&field.name, reflected);
        }
    }
    dynamic_struct
}

fn apply_struct_patch(
    world: &mut World,
    entity: Entity,
    data: &BsnStructData,
    references: Option<&SceneReferences>,
) {
    let server = world.get_resource::<AssetServer>().cloned();
    let unresolved = world.get_resource::<UnresolvedReferences>().cloned();
    let assets_ctx = server.as_ref().map(|s| BsnApplyAssets {
        server: s,
        local: references,
        unresolved: unresolved.as_ref(),
    });
    let registry = world.resource::<AppTypeRegistry>().clone();
    let reg = registry.read();

    // Direct lookup: the type_path is a struct component.
    if let Some(registration) = reg.get_with_type_path(&data.type_path) {
        let Some(reflect_component) = registration.data::<ReflectComponent>() else {
            return;
        };
        let reflect_default = registration.data::<ReflectDefault>();

        let mut value: Box<dyn PartialReflect> = {
            let Ok(entity_ref) = world.get_entity(entity) else {
                return;
            };
            if let Some(existing) = reflect_component.reflect(entity_ref) {
                match existing.to_dynamic() {
                    Ok(value) => value,
                    Err(err) => {
                        log::warn!("cannot patch '{}': {err}", data.type_path);
                        return;
                    }
                }
            } else if let Some(reflect_default) = reflect_default {
                reflect_default.default().into_partial_reflect()
            } else {
                // No existing component and no ReflectDefault to seed from:
                // build the struct fieldwise from the patch so components that
                // do not derive Default (such as the prefab IsA marker) still
                // apply instead of being silently dropped.
                Box::new(dynamic_struct_from_patch(
                    registration,
                    data,
                    &reg,
                    assets_ctx.as_ref(),
                ))
            }
        };

        if let ReflectMut::Struct(s) = value.reflect_mut() {
            for field in &data.fields.0 {
                if let Some(target) = s.field_mut(&field.name) {
                    merge_bsn_value_into_reflect(target, &field.value, &reg, assets_ctx.as_ref());
                } else {
                    log::warn!("unknown field '{}' on '{}'", field.name, data.type_path);
                }
            }
        }

        reflect_component.insert(
            &mut world.entity_mut(entity),
            value.as_partial_reflect(),
            &reg,
        );
        return;
    }

    // Enum variant lookup: type_path is "EnumType::Variant" with struct fields.
    if let Some(last_sep) = data.type_path.rfind("::") {
        let enum_path = &data.type_path[..last_sep];
        let variant_name = &data.type_path[last_sep + 2..];

        let Some(registration) = reg.get_with_type_path(enum_path) else {
            if !note_unapplied(world, &data.type_path) {
                log::warn!(
                    "cannot apply '{}': type not in the registry",
                    data.type_path
                );
            }
            return;
        };
        let Some(reflect_default) = registration.data::<ReflectDefault>() else {
            return;
        };
        let Some(reflect_component) = registration.data::<ReflectComponent>() else {
            return;
        };

        // Read the existing component if present (preserves current variant).
        // Only fall back to default() if the component doesn't exist yet.
        let mut value: Box<dyn PartialReflect> = {
            let Ok(entity_ref) = world.get_entity(entity) else {
                return;
            };
            if let Some(existing) = reflect_component.reflect(entity_ref) {
                match existing.to_dynamic() {
                    Ok(value) => value,
                    Err(err) => {
                        log::warn!("cannot patch '{}': {err}", data.type_path);
                        return;
                    }
                }
            } else {
                reflect_default.default().into_partial_reflect()
            }
        };

        if let ReflectMut::Enum(e) = value.reflect_mut() {
            if e.variant_name() == variant_name {
                // Same variant: update fields in place (common case: field edit).
                for field in &data.fields.0 {
                    if let Some(target) = e.field_mut(&field.name)
                        && let Some(type_info) = target.get_represented_type_info()
                        && let Some(reflected) = bsn_value_to_reflect(
                            &field.value,
                            type_info.type_id(),
                            &reg,
                            assets_ctx.as_ref(),
                        )
                    {
                        apply_authored_value(target, &*reflected);
                    }
                }
            } else {
                // Different variant: switch to it (variant change via BSN apply).
                let variant_field_types: std::collections::HashMap<String, std::any::TypeId> = e
                    .get_represented_type_info()
                    .and_then(|info| {
                        if let bevy::reflect::TypeInfo::Enum(enum_info) = info
                            && let Some(bevy::reflect::enums::VariantInfo::Struct(struct_info)) =
                                enum_info.variant(variant_name)
                        {
                            let mut map = std::collections::HashMap::new();
                            for i in 0..struct_info.field_len() {
                                let fi = struct_info.field_at(i).unwrap();
                                map.insert(fi.name().to_string(), fi.type_id());
                            }
                            return Some(map);
                        }
                        None
                    })
                    .unwrap_or_default();

                let mut dynamic_struct = bevy::reflect::structs::DynamicStruct::default();
                for field in &data.fields.0 {
                    let field_type_id = variant_field_types
                        .get(&field.name)
                        .copied()
                        .unwrap_or(std::any::TypeId::of::<f32>());
                    if let Some(reflected) =
                        bsn_value_to_reflect(&field.value, field_type_id, &reg, assets_ctx.as_ref())
                    {
                        dynamic_struct.insert_boxed(&field.name, reflected);
                    }
                }
                let dynamic_enum =
                    DynamicEnum::new(variant_name, DynamicVariant::Struct(dynamic_struct));
                if !apply_enum_variant(e, &dynamic_enum, &data.type_path) {
                    return;
                }
            }
        }

        reflect_component.insert(
            &mut world.entity_mut(entity),
            value.as_partial_reflect(),
            &reg,
        );
    }
}

/// Recursively merge a BSN value into an existing reflected value.
/// For struct values, only the specified sub-fields are updated; unmentioned
/// fields keep their current value. For primitives, the value is replaced.
fn merge_bsn_value_into_reflect(
    target: &mut dyn PartialReflect,
    value: &BsnValue,
    registry: &TypeRegistry,
    assets: Option<&BsnApplyAssets>,
) {
    if let BsnValue::Struct(data) = value
        && let ReflectMut::Struct(s) = target.reflect_mut()
    {
        for field in &data.fields.0 {
            if let Some(target_field) = s.field_mut(&field.name) {
                merge_bsn_value_into_reflect(target_field, &field.value, registry, assets);
            }
        }
        return;
    }
    // Everything else is converted whole and written over the target: a braced
    // value on a non-struct field is an enum variant carrying fields, and the
    // target may be sitting on a different variant entirely.
    let Some(type_info) = target.get_represented_type_info() else {
        log::warn!("cannot apply an authored value: the field has no type of its own");
        return;
    };
    let Some(reflected) = bsn_value_to_reflect(value, type_info.type_id(), registry, assets) else {
        log::warn!(
            "cannot apply an authored value to '{}': it does not read as that type",
            type_info.type_path(),
        );
        return;
    };
    apply_authored_value(target, &*reflected);
}

/// Apply a tuple struct patch: merge over existing component (or default).
/// Applies a tuple patch whose type path names an enum's tuple variant rather
/// than a tuple struct, such as `EntityCursor::System(Pointer)`.
///
/// Answers whether the patch named such a variant, so the caller reports an
/// unknown type only when it did not. One named but unbuildable still answers
/// `true`, having been reported here.
fn apply_tuple_variant_patch(
    world: &mut World,
    entity: Entity,
    data: &BsnTupleStructData,
    reg: &TypeRegistry,
    assets: Option<&BsnApplyAssets>,
) -> bool {
    let Some(separator) = data.type_path.rfind("::") else {
        return false;
    };
    let Some(registration) = reg.get_with_type_path(&data.type_path[..separator]) else {
        return false;
    };
    let bevy::reflect::TypeInfo::Enum(enum_info) = registration.type_info() else {
        return false;
    };
    let variant_name = variant_name_of(&data.type_path);
    let Some(variant) = enum_info.variant(variant_name) else {
        return false;
    };
    if !matches!(variant, bevy::reflect::enums::VariantInfo::Tuple(_)) {
        log::warn!(
            "cannot apply '{}': '{variant_name}' is not a tuple variant of '{}', so it takes no \
             values in parentheses",
            data.type_path,
            enum_info.type_path(),
        );
        return true;
    }
    let Some(reflect_component) = registration.data::<ReflectComponent>() else {
        log::warn!(
            "cannot apply '{}': not a reflectable component",
            data.type_path
        );
        return true;
    };
    let value = BsnValue::TupleStruct(data.clone());
    let Some(built) = enum_variant_value_to_reflect(&value, enum_info, registration, reg, assets)
    else {
        return true;
    };
    // A conversion that could not read a value hands back one of the wrong type
    // rather than nothing, which `ReflectComponent::insert` would carry as far
    // as `apply` and die on, so the value is made concrete here first.
    let Some(from_reflect) = registration.data::<ReflectFromReflect>() else {
        log::warn!(
            "cannot apply '{}': no FromReflect registered",
            data.type_path
        );
        return true;
    };
    let Some(concrete) = from_reflect.from_reflect(&*built) else {
        log::warn!(
            "cannot apply '{}': its authored values do not fit the variant",
            data.type_path
        );
        return true;
    };
    let Ok(mut entity_mut) = world.get_entity_mut(entity) else {
        return true;
    };
    reflect_component.insert(&mut entity_mut, concrete.as_partial_reflect(), reg);
    true
}

fn apply_tuple_struct_patch(
    world: &mut World,
    entity: Entity,
    data: &BsnTupleStructData,
    references: Option<&SceneReferences>,
) {
    let server = world.get_resource::<AssetServer>().cloned();
    let unresolved = world.get_resource::<UnresolvedReferences>().cloned();
    let assets_ctx = server.as_ref().map(|s| BsnApplyAssets {
        server: s,
        local: references,
        unresolved: unresolved.as_ref(),
    });
    let registry = world.resource::<AppTypeRegistry>().clone();
    let reg = registry.read();

    let Some(registration) = reg.get_with_type_path(&data.type_path) else {
        // `Enum::Variant(value)` is not itself a registered type, so without
        // this fallback it reads as an unknown type and is dropped on load.
        if apply_tuple_variant_patch(world, entity, data, &reg, assets_ctx.as_ref()) {
            return;
        }
        if !note_unapplied(world, &data.type_path) {
            log::warn!(
                "cannot apply '{}': type not in the registry",
                data.type_path
            );
        }
        return;
    };
    let Some(reflect_component) = registration.data::<ReflectComponent>() else {
        log::warn!(
            "cannot apply '{}': not a reflectable component",
            data.type_path
        );
        return;
    };

    let Ok(tuple_info) = registration.type_info().as_tuple_struct() else {
        log::warn!("cannot apply '{}': not a tuple struct", data.type_path);
        return;
    };

    // Start from the existing component value if present, else from the
    // type's default. A tuple struct without a default (like a stable-id
    // newtype) is fully specified by its patch values: build it directly
    // from the converted values and insert.
    let existing: Option<Box<dyn PartialReflect>> = {
        let Ok(entity_ref) = world.get_entity(entity) else {
            return;
        };
        match reflect_component
            .reflect(entity_ref)
            .map(bevy::prelude::PartialReflect::to_dynamic)
            .transpose()
        {
            Ok(existing) => existing,
            Err(err) => {
                log::warn!("cannot patch '{}': {err}", data.type_path);
                return;
            }
        }
    };
    let mut value: Box<dyn PartialReflect> = match existing {
        Some(existing) => existing,
        None => match registration.data::<ReflectDefault>() {
            Some(reflect_default) => reflect_default.default().into_partial_reflect(),
            None => {
                let mut dynamic = bevy::reflect::tuple_struct::DynamicTupleStruct::default();
                for (i, bsn_val) in data.values.iter().enumerate() {
                    let Some(field_info) = tuple_info.field_at(i) else {
                        log::warn!(
                            "cannot apply '{}': it has {} values but the type takes {}",
                            data.type_path,
                            data.values.len(),
                            tuple_info.field_len(),
                        );
                        return;
                    };
                    let Some(reflected) = bsn_value_to_reflect(
                        bsn_val,
                        field_info.ty().id(),
                        &reg,
                        assets_ctx.as_ref(),
                    ) else {
                        log::warn!(
                            "cannot apply '{}': value {i} does not read as '{}'",
                            data.type_path,
                            field_info.ty().path(),
                        );
                        return;
                    };
                    dynamic.insert_boxed(reflected);
                }
                if dynamic.field_len() != tuple_info.field_len() {
                    log::warn!(
                        "cannot apply '{}': it has {} values but the type takes {}",
                        data.type_path,
                        dynamic.field_len(),
                        tuple_info.field_len(),
                    );
                    return;
                }
                dynamic.set_represented_type(Some(registration.type_info()));
                // `ReflectComponent::insert` panics when the dynamic value
                // cannot be made concrete, which a document is free to ask for.
                let Some(from_reflect) = registration.data::<ReflectFromReflect>() else {
                    log::warn!(
                        "cannot apply '{}': no default and no FromReflect registered",
                        data.type_path,
                    );
                    return;
                };
                let Some(concrete) = from_reflect.from_reflect(dynamic.as_partial_reflect()) else {
                    log::warn!(
                        "cannot apply '{}': its authored value does not fit the type",
                        data.type_path,
                    );
                    return;
                };
                reflect_component.insert(
                    &mut world.entity_mut(entity),
                    concrete.as_partial_reflect(),
                    &reg,
                );
                return;
            }
        },
    };

    if let ReflectMut::TupleStruct(ts) = value.reflect_mut() {
        for (i, bsn_val) in data.values.iter().enumerate() {
            let Some(field_info) = tuple_info.field_at(i) else {
                log::warn!(
                    "cannot apply value {i} of '{}': the type takes {}",
                    data.type_path,
                    tuple_info.field_len(),
                );
                continue;
            };
            let Some(reflected) =
                bsn_value_to_reflect(bsn_val, field_info.ty().id(), &reg, assets_ctx.as_ref())
            else {
                log::warn!(
                    "cannot apply value {i} of '{}': it does not read as '{}'",
                    data.type_path,
                    field_info.ty().path(),
                );
                continue;
            };
            if let Some(target) = ts.field_mut(i) {
                apply_authored_value(target, &*reflected);
            }
        }
    }

    reflect_component.insert(
        &mut world.entity_mut(entity),
        value.as_partial_reflect(),
        &reg,
    );
}

/// Apply an authored value onto a target field. Lists and maps replace the
/// target's contents instead of merging: reflection `apply` writes elements
/// by position/key and never removes the rest, which would leave stale
/// entries from the seeded default (or the previous value) behind.
fn apply_authored_value(target: &mut dyn PartialReflect, value: &dyn PartialReflect) {
    // Held until the write lands, so a refused value leaves a cleared list or
    // map as it was.
    let clears = matches!(
        target.reflect_mut(),
        ReflectMut::List(_) | ReflectMut::Map(_) | ReflectMut::Set(_)
    );
    let prior = clears.then(|| target.to_dynamic().ok()).flatten();

    match target.reflect_mut() {
        ReflectMut::List(list) => {
            while !list.is_empty() {
                list.remove(list.len() - 1);
            }
        }
        ReflectMut::Map(map) => {
            map.drain();
        }
        ReflectMut::Set(set) => {
            set.drain();
        }
        _ => {}
    }
    // Plain `apply` panics on a value the document shaped wrong: refusing the
    // write costs the field, panicking costs the document.
    if let Err(err) = target.try_apply(value) {
        log::warn!("cannot apply a value to '{}': {err}", type_path_of(target));
        if let Some(prior) = prior
            && let Err(err) = target.try_apply(&*prior)
        {
            log::warn!(
                "and could not put back what '{}' was holding: {err}",
                type_path_of(target),
            );
        }
    }
}

/// What a reflected value calls itself, for a message about it.
fn type_path_of(value: &dyn PartialReflect) -> &str {
    value
        .get_represented_type_info()
        .map_or("<dynamic>", bevy::reflect::TypeInfo::type_path)
}

/// Convert a [`BsnValue`] to a boxed reflected value given the expected type.
pub fn bsn_value_to_reflect(
    value: &BsnValue,
    expected: TypeId,
    registry: &TypeRegistry,
    assets: Option<&BsnApplyAssets>,
) -> Option<Box<dyn PartialReflect>> {
    // If the expected type is a Handle<T>, resolve from an asset path string.
    if let Some(reflect_handle) = registry.get_type_data::<ReflectHandle>(expected) {
        if let BsnValue::String(path) = value
            && !path.is_empty()
            && let Some(assets) = assets
        {
            if let Some(local) = assets.local
                && let Some(handle) = local.get(path)
                && handle.type_id() == reflect_handle.asset_type_id()
            {
                let typed = reflect_handle.typed(handle.clone());
                return Some(typed.into_partial_reflect());
            }
            let asset_type_id = reflect_handle.asset_type_id();
            let waits = path.starts_with('#')
                || path.starts_with('@')
                || assets
                    .unresolved
                    .is_some_and(|table| table.names_missing_document(path, asset_type_id));
            if waits {
                if let Some(unresolved) = assets.unresolved {
                    let waiting = unresolved.placeholder(path, asset_type_id);
                    return Some(reflect_handle.typed(waiting).into_partial_reflect());
                }
                log::warn!(
                    "asset reference '{path}' did not resolve in the project catalog or \
                     embedded assets; using the default handle"
                );
            } else {
                if let Some(unresolved) = assets.unresolved {
                    unresolved.note(path, asset_type_id);
                }
                let untyped = assets
                    .server
                    .load_builder()
                    .load_erased(asset_type_id, path.to_owned());
                let typed = reflect_handle.typed(untyped);
                return Some(typed.into_partial_reflect());
            }
        }
        // An empty string, no asset server, or a non-string value: the handle
        // a field holds when it names nothing. With a table of unresolved
        // references a name became a placeholder above; a game has no table and
        // falls through to here.
        let cleared = reflect_handle.typed(bevy::asset::UntypedHandle::default_for_type(
            reflect_handle.asset_type_id(),
        ));
        return Some(cleared.into_partial_reflect());
    }

    // If the expected type is `Option<Handle<T>>`, resolve a path string into
    // `Some(handle)` (or `None` for an empty string / missing value).
    if let Some(registration) = registry.get(expected)
        && let bevy::reflect::TypeInfo::Enum(enum_info) = registration.type_info()
        && enum_info.type_path().starts_with("core::option::Option<")
        && let Some(bevy::reflect::enums::VariantInfo::Tuple(some_var)) = enum_info.variant("Some")
        && let Some(inner_field) = some_var.field_at(0)
        && registry
            .get_type_data::<ReflectHandle>(inner_field.type_id())
            .is_some()
    {
        let inner_ty = inner_field.type_id();
        if let BsnValue::String(path) = value
            && !path.is_empty()
            && let Some(inner) = bsn_value_to_reflect(value, inner_ty, registry, assets)
        {
            let mut dynamic_tuple = bevy::reflect::tuple::DynamicTuple::default();
            dynamic_tuple.insert_boxed(inner);
            let mut dynamic_enum = DynamicEnum::new("Some", DynamicVariant::Tuple(dynamic_tuple));
            dynamic_enum.set_represented_type(Some(registration.type_info()));
            return Some(Box::new(dynamic_enum));
        }
        let mut dynamic_enum = DynamicEnum::new("None", DynamicVariant::Unit);
        dynamic_enum.set_represented_type(Some(registration.type_info()));
        return Some(Box::new(dynamic_enum));
    }

    // If the expected type is an enum and the value names one of its variants
    // (a data variant as Struct/TupleStruct, or a unit variant as a bare Type),
    // build the variant value directly. `component_to_bsn_patch` emits a
    // variant's value with a `Enum::Variant` type path, which is not itself a
    // registered type, so the plain struct/tuple-struct paths below would fail
    // to resolve it.
    if let Some(registration) = registry.get(expected)
        && let bevy::reflect::TypeInfo::Enum(enum_info) = registration.type_info()
        && let Some(result) =
            enum_variant_value_to_reflect(value, enum_info, registration, registry, assets)
    {
        return Some(result);
    }

    let native: Option<Box<dyn PartialReflect>> = match value {
        BsnValue::Float(f) => float_to_reflect(*f, expected),
        BsnValue::Int(i) => int_to_reflect(*i, expected),
        BsnValue::Bool(b) => Some(Box::new(*b)),
        BsnValue::String(s) => {
            if expected == TypeId::of::<std::borrow::Cow<'static, str>>() {
                Some(Box::new(std::borrow::Cow::<'static, str>::Owned(s.clone())))
            } else if expected == TypeId::of::<std::path::PathBuf>() {
                Some(Box::new(std::path::PathBuf::from(s.clone())))
            } else if expected == TypeId::of::<smol_str::SmolStr>() {
                Some(Box::new(smol_str::SmolStr::new(s)))
            } else {
                Some(Box::new(s.clone()))
            }
        }
        BsnValue::Type(type_path) => type_value_to_reflect(type_path, expected, registry),
        BsnValue::Struct(data) => struct_value_to_reflect(data, registry, assets),
        BsnValue::TupleStruct(data) => tuple_struct_value_to_reflect(data, registry, assets),
        BsnValue::List(items) => list_value_to_reflect(items, expected, registry, assets),
        BsnValue::Map(entries) => map_value_to_reflect(entries, expected, registry, assets),
    };
    let fits = native.as_ref().is_some_and(|native| {
        native
            .get_represented_type_info()
            .is_some_and(|info| info.type_id() == expected)
    });
    if fits {
        return native;
    }
    opaque_value_to_reflect(value, expected, registry).or(native)
}

/// Read a value bevy reflects as opaque: a range from its two bounds, anything
/// else through the type's own `Deserialize`, the counterpart of how
/// `BsnValue::from_reflect` wrote it.
fn opaque_value_to_reflect(
    value: &BsnValue,
    expected: TypeId,
    registry: &TypeRegistry,
) -> Option<Box<dyn PartialReflect>> {
    if let Some(range) = range_value_to_reflect(value, expected, registry) {
        return Some(range);
    }
    let registration = registry.get(expected)?;
    if !matches!(registration.type_info(), bevy::reflect::TypeInfo::Opaque(_)) {
        return None;
    }
    let deserialize = registration.data::<bevy::reflect::ReflectDeserialize>()?;
    match deserialize.deserialize(crate::document::serde_value::ValueDeserializer(value)) {
        Ok(read) => Some(read.into_partial_reflect()),
        Err(err) => {
            log::warn!(
                "cannot read a '{}' from the document: {err}",
                registration.type_info().type_path()
            );
            None
        }
    }
}

/// A `Range` or `RangeInclusive` from the `{ start, end }` it is written as.
fn range_value_to_reflect(
    value: &BsnValue,
    expected: TypeId,
    registry: &TypeRegistry,
) -> Option<Box<dyn PartialReflect>> {
    let BsnValue::Struct(data) = value else {
        return None;
    };
    let bound = |name: &str| {
        data.fields
            .0
            .iter()
            .find(|f| f.name == name)
            .map(|f| &f.value)
    };
    macro_rules! bounds {
        ($($t:ty),*) => {
            $(
                if expected == TypeId::of::<core::ops::Range<$t>>() {
                    let start = range_bound::<$t>(bound("start")?, registry)?;
                    let end = range_bound::<$t>(bound("end")?, registry)?;
                    return Some(Box::new(start..end));
                }
                if expected == TypeId::of::<core::ops::RangeInclusive<$t>>() {
                    let start = range_bound::<$t>(bound("start")?, registry)?;
                    let end = range_bound::<$t>(bound("end")?, registry)?;
                    return Some(Box::new(start..=end));
                }
            )*
        };
    }
    bounds!(
        f32, f64, i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize
    );
    None
}

fn range_bound<T: bevy::reflect::FromReflect>(
    value: &BsnValue,
    registry: &TypeRegistry,
) -> Option<T> {
    T::from_reflect(bsn_value_to_reflect(value, TypeId::of::<T>(), registry, None)?.as_ref())
}

/// Refuses a variant the document named and could not build, wording the
/// message against the document rather than the type.
fn refused_variant(
    enum_info: &bevy::reflect::enums::EnumInfo,
    variant: &str,
    reason: &str,
) -> Option<Box<dyn PartialReflect>> {
    log::warn!(
        "cannot read '{}::{variant}': {reason}",
        enum_info.type_path(),
    );
    None
}

/// The trailing `Variant` segment of an `Enum::Variant` type path (or the whole
/// string if it has no `::`).
fn variant_name_of(type_path: &str) -> &str {
    match type_path.rfind("::") {
        Some(sep) => &type_path[sep + 2..],
        None => type_path,
    }
}

/// Build a value of the expected enum type from a `BsnValue` that names one of
/// its variants. Returns `None` when the value does not name a variant of this
/// enum (so the caller can fall through to other conversions).
fn enum_variant_value_to_reflect(
    value: &BsnValue,
    enum_info: &bevy::reflect::enums::EnumInfo,
    enum_registration: &bevy::reflect::TypeRegistration,
    registry: &TypeRegistry,
    assets: Option<&BsnApplyAssets>,
) -> Option<Box<dyn PartialReflect>> {
    use bevy::reflect::enums::VariantInfo;
    // `field_len` on the dynamic forms is the trait's, not inherent.
    use bevy::reflect::tuple::Tuple;

    // Why a struct variant came up short, when it did.
    let mut elided: Option<String> = None;
    let (variant_name, dynamic_variant) = match value {
        BsnValue::Type(type_path) => {
            let name = variant_name_of(type_path);
            match enum_info.variant(name)? {
                VariantInfo::Unit(_) => (name.to_string(), DynamicVariant::Unit),
                _ => return None,
            }
        }
        BsnValue::TupleStruct(data) => {
            let name = variant_name_of(&data.type_path);
            let VariantInfo::Tuple(tuple_var) = enum_info.variant(name)? else {
                return None;
            };
            let mut dynamic_tuple = bevy::reflect::tuple::DynamicTuple::default();
            for (i, item) in data.values.iter().enumerate() {
                let Some(field) = tuple_var.field_at(i) else {
                    return refused_variant(enum_info, name, "it has more values than the variant");
                };
                let Some(reflected) = bsn_value_to_reflect(item, field.type_id(), registry, assets)
                else {
                    return refused_variant(
                        enum_info,
                        name,
                        &format!("value {i} does not read as '{}'", field.type_path()),
                    );
                };
                dynamic_tuple.insert_boxed(reflected);
            }
            if dynamic_tuple.field_len() != tuple_var.field_len() {
                return refused_variant(
                    enum_info,
                    name,
                    &format!(
                        "it gives {} of the variant's {} values",
                        dynamic_tuple.field_len(),
                        tuple_var.field_len(),
                    ),
                );
            }
            (name.to_string(), DynamicVariant::Tuple(dynamic_tuple))
        }
        BsnValue::Struct(data) => {
            let name = variant_name_of(&data.type_path);
            let VariantInfo::Struct(struct_var) = enum_info.variant(name)? else {
                return None;
            };
            let mut dynamic_struct = bevy::reflect::structs::DynamicStruct::default();
            for field in &data.fields.0 {
                let Some(field_info) = struct_var.field(&field.name) else {
                    return refused_variant(
                        enum_info,
                        name,
                        &format!("the variant has no field '{}'", field.name),
                    );
                };
                let Some(reflected) =
                    bsn_value_to_reflect(&field.value, field_info.type_id(), registry, assets)
                else {
                    return refused_variant(
                        enum_info,
                        name,
                        &format!(
                            "field '{}' does not read as '{}'",
                            field.name,
                            field_info.type_path(),
                        ),
                    );
                };
                dynamic_struct.insert_boxed(&field.name, reflected);
            }
            elided = (dynamic_struct.field_len() != struct_var.field_len()).then(|| {
                format!(
                    "it gives {} of the variant's {} fields",
                    dynamic_struct.field_len(),
                    struct_var.field_len(),
                )
            });
            (name.to_string(), DynamicVariant::Struct(dynamic_struct))
        }
        _ => return None,
    };

    let mut dynamic_enum = DynamicEnum::new(variant_name.clone(), dynamic_variant);
    dynamic_enum.set_represented_type(Some(enum_registration.type_info()));
    // A dynamic enum answers 0 for its variant index whatever it is named, which
    // a serializer reads as the type's first variant, so the value is made
    // concrete. `FromReflect` also decides a variant naming fewer fields than
    // the type declares, filling the ones marked `#[reflect(default)]`.
    let concrete = enum_registration
        .data::<ReflectFromReflect>()
        .and_then(|from_reflect| from_reflect.from_reflect(&dynamic_enum));
    match (concrete, elided) {
        (Some(concrete), _) => Some(concrete.into_partial_reflect()),
        (None, Some(short)) => refused_variant(enum_info, &variant_name, &short),
        (None, None) => Some(Box::new(dynamic_enum)),
    }
}

fn float_to_reflect(f: f64, expected: TypeId) -> Option<Box<dyn PartialReflect>> {
    if expected == TypeId::of::<f32>() {
        Some(Box::new(f as f32))
    } else if expected == TypeId::of::<f64>() {
        Some(Box::new(f))
    } else {
        None
    }
}

fn int_to_reflect(i: i128, expected: TypeId) -> Option<Box<dyn PartialReflect>> {
    if expected == TypeId::of::<i8>() {
        Some(Box::new(i as i8))
    } else if expected == TypeId::of::<u8>() {
        Some(Box::new(i as u8))
    } else if expected == TypeId::of::<i16>() {
        Some(Box::new(i as i16))
    } else if expected == TypeId::of::<u16>() {
        Some(Box::new(i as u16))
    } else if expected == TypeId::of::<i32>() {
        Some(Box::new(i as i32))
    } else if expected == TypeId::of::<u32>() {
        Some(Box::new(i as u32))
    } else if expected == TypeId::of::<i64>() {
        Some(Box::new(i as i64))
    } else if expected == TypeId::of::<u64>() {
        Some(Box::new(i as u64))
    } else if expected == TypeId::of::<isize>() {
        Some(Box::new(i as isize))
    } else if expected == TypeId::of::<usize>() {
        Some(Box::new(i as usize))
    } else if expected == TypeId::of::<f32>() {
        Some(Box::new(i as f32))
    } else if expected == TypeId::of::<f64>() {
        Some(Box::new(i as f64))
    // `NonZero` refuses rather than wraps, unlike the casting arms above: a
    // wrapped value would disagree with the reflect side, which refuses it.
    } else if expected == TypeId::of::<std::num::NonZeroI16>() {
        nonzero_to_reflect(i16::try_from(i).ok().and_then(std::num::NonZeroI16::new))
    } else if expected == TypeId::of::<std::num::NonZeroU16>() {
        nonzero_to_reflect(u16::try_from(i).ok().and_then(std::num::NonZeroU16::new))
    } else if expected == TypeId::of::<std::num::NonZeroI32>() {
        nonzero_to_reflect(i32::try_from(i).ok().and_then(std::num::NonZeroI32::new))
    } else if expected == TypeId::of::<std::num::NonZeroU32>() {
        nonzero_to_reflect(u32::try_from(i).ok().and_then(std::num::NonZeroU32::new))
    } else {
        None
    }
}

fn nonzero_to_reflect<T: PartialReflect>(value: Option<T>) -> Option<Box<dyn PartialReflect>> {
    value.map(|v| Box::new(v) as Box<dyn PartialReflect>)
}

fn type_value_to_reflect(
    type_path: &str,
    expected: TypeId,
    registry: &TypeRegistry,
) -> Option<Box<dyn PartialReflect>> {
    // Try as a direct type (unit struct).
    if let Some(registration) = registry.get_with_type_path(type_path) {
        let reflect_default = registration.data::<ReflectDefault>()?;
        return Some(reflect_default.default().into_partial_reflect());
    }

    // Try as an enum variant.
    let last_sep = type_path.rfind("::")?;
    let enum_path = &type_path[..last_sep];
    let variant_name = &type_path[last_sep + 2..];

    let registration = registry
        .get(expected)
        .or_else(|| registry.get_with_type_path(enum_path))?;
    let reflect_default = registration.data::<ReflectDefault>()?;
    let mut value = reflect_default.default();
    if let ReflectMut::Enum(e) = value.reflect_mut() {
        let dynamic_enum = DynamicEnum::new(variant_name, DynamicVariant::Unit);
        if !apply_enum_variant(e, &dynamic_enum, type_path) {
            return None;
        }
    }
    Some(value.into_partial_reflect())
}

fn struct_value_to_reflect(
    data: &BsnStructData,
    registry: &TypeRegistry,
    assets: Option<&BsnApplyAssets>,
) -> Option<Box<dyn PartialReflect>> {
    let registration = registry.get_with_type_path(&data.type_path)?;
    let struct_info = registration.type_info().as_struct().ok()?;

    // Without a default to seed, build a dynamic struct from the emitted
    // fields; the receiving container converts it via `FromReflect` (ignored
    // fields fall back to their own defaults).
    let Some(reflect_default) = registration.data::<ReflectDefault>() else {
        let mut dynamic = bevy::reflect::structs::DynamicStruct::default();
        for field in &data.fields.0 {
            let field_info = struct_info.field(&field.name)?;
            let reflected =
                bsn_value_to_reflect(&field.value, field_info.ty().id(), registry, assets)?;
            dynamic.insert_boxed(&field.name, reflected);
        }
        dynamic.set_represented_type(Some(registration.type_info()));
        return Some(Box::new(dynamic));
    };

    let mut value = reflect_default.default();
    if let ReflectMut::Struct(s) = value.reflect_mut() {
        for field in &data.fields.0 {
            if let Some(field_info) = struct_info.field(&field.name)
                && let Some(reflected) =
                    bsn_value_to_reflect(&field.value, field_info.ty().id(), registry, assets)
                && let Some(target) = s.field_mut(&field.name)
            {
                apply_authored_value(target, &*reflected);
            }
        }
    }
    Some(value.into_partial_reflect())
}

fn tuple_struct_value_to_reflect(
    data: &BsnTupleStructData,
    registry: &TypeRegistry,
    assets: Option<&BsnApplyAssets>,
) -> Option<Box<dyn PartialReflect>> {
    let registration = registry.get_with_type_path(&data.type_path)?;
    let tuple_info = registration.type_info().as_tuple_struct().ok()?;

    let Some(reflect_default) = registration.data::<ReflectDefault>() else {
        let mut dynamic = bevy::reflect::tuple_struct::DynamicTupleStruct::default();
        for (i, bsn_val) in data.values.iter().enumerate() {
            let field_info = tuple_info.field_at(i)?;
            let reflected = bsn_value_to_reflect(bsn_val, field_info.ty().id(), registry, assets)?;
            dynamic.insert_boxed(reflected);
        }
        dynamic.set_represented_type(Some(registration.type_info()));
        return Some(Box::new(dynamic));
    };

    let mut value = reflect_default.default();
    if let ReflectMut::TupleStruct(ts) = value.reflect_mut() {
        for (i, bsn_val) in data.values.iter().enumerate() {
            if let Some(field_info) = tuple_info.field_at(i)
                && let Some(reflected) =
                    bsn_value_to_reflect(bsn_val, field_info.ty().id(), registry, assets)
                && let Some(target) = ts.field_mut(i)
            {
                apply_authored_value(target, &*reflected);
            }
        }
    }
    Some(value.into_partial_reflect())
}

fn list_value_to_reflect(
    items: &[BsnValue],
    expected: TypeId,
    registry: &TypeRegistry,
    assets: Option<&BsnApplyAssets>,
) -> Option<Box<dyn PartialReflect>> {
    let registration = registry.get(expected)?;

    // BSN has no tuple syntax, so tuples take the same `[a, b]` literal;
    // without this a `Vec<(String, T)>` round-trips as its `Debug` text.
    if let Ok(tuple_info) = registration.type_info().as_tuple() {
        let mut dynamic = bevy::reflect::tuple::DynamicTuple::default();
        for (index, item) in items.iter().enumerate() {
            let field_type_id = tuple_info.field_at(index)?.type_id();
            dynamic.insert_boxed(bsn_value_to_reflect(item, field_type_id, registry, assets)?);
        }
        dynamic.set_represented_type(Some(registration.type_info()));
        return Some(Box::new(dynamic));
    }

    // Sets take the list literal too.
    if let Ok(set_info) = registration.type_info().as_set() {
        let item_type_id = set_info.value_ty().id();
        use bevy::reflect::set::Set as _;
        let mut dynamic = bevy::reflect::set::DynamicSet::default();
        for item in items {
            dynamic.insert_boxed(bsn_value_to_reflect(item, item_type_id, registry, assets)?);
        }
        dynamic.set_represented_type(Some(registration.type_info()));
        return Some(Box::new(dynamic));
    }

    // Fixed-size arrays take the same `[a, b]` literal as lists.
    if let Ok(array_info) = registration.type_info().as_array() {
        let item_type_id = array_info.item_ty().id();
        let mut converted = Vec::new();
        for item in items {
            converted.push(bsn_value_to_reflect(item, item_type_id, registry, assets)?);
        }
        let mut dynamic = bevy::reflect::array::DynamicArray::new(converted.into_boxed_slice());
        dynamic.set_represented_type(Some(registration.type_info()));
        return Some(Box::new(dynamic));
    }

    let list_info = registration.type_info().as_list().ok()?;
    let item_type_id = list_info.item_ty().id();

    // Bevy's `Vec` impl panics when `T::from_reflect` fails, so an element the
    // document spells wrong would take the editor down on load; converting here
    // makes that a warning and one dropped element. An item type with no
    // `FromReflect` registration keeps the dynamic value.
    let from_reflect = registry.get_type_data::<ReflectFromReflect>(item_type_id);
    let mut dynamic_list = DynamicList::default();
    let list_path = registration.type_info().type_path();
    let item_path = list_info.item_ty().path();
    for (index, item) in items.iter().enumerate() {
        let Some(reflected) = bsn_value_to_reflect(item, item_type_id, registry, assets) else {
            log::warn!(
                "{list_path}[{index}]: the document's value is not a {item_path}; dropping it"
            );
            continue;
        };
        match from_reflect {
            Some(from_reflect) => match from_reflect.from_reflect(reflected.as_ref()) {
                Some(concrete) => dynamic_list.push_box(concrete.into_partial_reflect()),
                None => log::warn!("{list_path}[{index}]: does not fit {item_path}; dropping it"),
            },
            None => dynamic_list.push_box(reflected),
        }
    }
    dynamic_list.set_represented_type(Some(registration.type_info()));
    Some(Box::new(dynamic_list))
}

/// Build a [`DynamicMap`] for a `map[(k, v), ...]` value against the expected
/// concrete map type. The dynamic map carries the target type info, so applying
/// it onto a concrete `HashMap<K, V>` field converts each key/value through that
/// map's `FromReflect`-backed `insert_boxed`.
fn map_value_to_reflect(
    entries: &[(BsnValue, BsnValue)],
    expected: TypeId,
    registry: &TypeRegistry,
    assets: Option<&BsnApplyAssets>,
) -> Option<Box<dyn PartialReflect>> {
    let registration = registry.get(expected)?;
    let map_info = registration.type_info().as_map().ok()?;
    let key_type_id = map_info.key_ty().id();
    let value_type_id = map_info.value_ty().id();

    let mut dynamic_map = DynamicMap::default();
    for (key, value) in entries {
        if let Some(reflected_key) = bsn_value_to_reflect(key, key_type_id, registry, assets)
            && let Some(reflected_value) =
                bsn_value_to_reflect(value, value_type_id, registry, assets)
        {
            dynamic_map.insert_boxed(reflected_key, reflected_value);
        }
    }
    dynamic_map.set_represented_type(Some(registration.type_info()));
    Some(Box::new(dynamic_map))
}

/// Why [`try_set_bsn_field`] wrote nothing.
#[derive(Debug, thiserror::Error)]
pub enum FieldWriteError {
    /// The component type is not in the registry.
    #[error("'{0}' is not a registered type")]
    UnregisteredType(String),
    /// The path runs through a value the document does not spell and can only
    /// spell whole, such as an enum variant or a tuple, and there was no
    /// current value to spell it from.
    #[error(
        "'{path}' on '{type_path}' runs through a value the document does not hold, \
         and there is no current value to write it from"
    )]
    Unseeded { type_path: String, path: String },
    /// The path names nothing in the value it runs through.
    #[error("'{path}' does not name a value of '{type_path}'")]
    NoSuchPath { type_path: String, path: String },
    /// The value the path runs through has no document form.
    #[error(transparent)]
    Unencodable(#[from] crate::UnencodableValue),
}

/// Why a nested write stopped, before the caller names the path.
enum Refusal {
    Unseeded,
    Missing,
}

impl Refusal {
    fn for_path(self, type_path: &str, path: &str) -> FieldWriteError {
        let (type_path, path) = (type_path.to_string(), path.to_string());
        match self {
            Refusal::Unseeded => FieldWriteError::Unseeded { type_path, path },
            Refusal::Missing => FieldWriteError::NoSuchPath { type_path, path },
        }
    }
}

/// Set a field value at a dotted path within an entity's AST patches.
///
/// - an unregistered `type_path` is a no-op (no patch is created),
/// - an empty `field_path` replaces the whole component value,
/// - dotted segments navigate named struct fields, numeric tuple-struct
///   indices, `field[i]` list elements, and `field[key]` map entries.
///
/// A value the path runs through that the document does not hold yet is taken
/// from the component's default, as [`try_set_bsn_field`] describes; a write
/// that cannot be made is logged and leaves the document as it was.
pub fn set_bsn_field(
    ast: &mut SceneBsnAst,
    patches_entity: Entity,
    type_path: &str,
    field_path: &str,
    value: BsnValue,
    registry: &TypeRegistry,
) {
    match try_set_bsn_field(
        ast,
        patches_entity,
        type_path,
        field_path,
        value,
        registry,
        None,
    ) {
        Ok(()) | Err(FieldWriteError::UnregisteredType(_)) => {}
        Err(err) => log::warn!("cannot write a field: {err}"),
    }
}

/// Set a field value at a dotted path within an entity's AST patches, as
/// [`set_bsn_field`] does, answering why when nothing was written.
///
/// A struct the document does not spell yet is created empty, since a struct
/// patch names only the fields it changes. Any other value the path runs
/// through and the document does not hold, an enum variant, a tuple, a tuple
/// struct, a list, is written whole: taken from `current`, the component's
/// current value, or from its default when `current` is `None`, with `value`
/// written into it. Without either such a write is refused.
pub fn try_set_bsn_field(
    ast: &mut SceneBsnAst,
    patches_entity: Entity,
    type_path: &str,
    field_path: &str,
    value: BsnValue,
    registry: &TypeRegistry,
    current: Option<&dyn PartialReflect>,
) -> Result<(), FieldWriteError> {
    let Some(registration) = registry.get_with_type_path(type_path) else {
        return Err(FieldWriteError::UnregisteredType(type_path.to_string()));
    };
    let default = current
        .is_none()
        .then(|| {
            registration
                .data::<ReflectDefault>()
                .map(ReflectDefault::default)
        })
        .flatten();
    let current = current.or_else(|| default.as_deref().map(PartialReflect::as_partial_reflect));
    let steps =
        path_steps(field_path).ok_or_else(|| Refusal::Missing.for_path(type_path, field_path))?;
    let (field_path, value) = match current.and_then(|current| {
        whole_write_at(ast, patches_entity, type_path, &steps, current, registry)
    }) {
        Some((at, holder)) => {
            let mut whole = BsnValue::try_from_reflect(holder, registry)?;
            let holder_type = holder
                .get_represented_type_info()
                .map_or("", bevy::reflect::TypeInfo::type_path);
            let rest = spell_steps(&steps[at..]);
            let segments: Vec<&str> = rest.split('.').filter(|s| !s.is_empty()).collect();
            set_nested_value(&mut whole, &segments, value, holder_type, false, registry)
                .map_err(|refusal| refusal.for_path(type_path, field_path))?;
            (spell_steps(&steps[..at]), whole)
        }
        None => (field_path.to_string(), value),
    };

    // Empty path: replace the whole component value.
    if field_path.is_empty() {
        let Some(replacement) = value_to_patch(value) else {
            return Err(Refusal::Missing.for_path(type_path, &field_path));
        };
        match ast.find_patch_by_type_path(patches_entity, type_path) {
            Some(patch_entity) => {
                if let Some(mut patch) = ast.world.get_mut::<BsnPatch>(patch_entity) {
                    *patch = replacement;
                }
            }
            None => {
                let patch_entity = ast.world.spawn(replacement).id();
                if let Some(patches) = ast.get_patches_mut(patches_entity) {
                    patches.0.push(patch_entity);
                }
            }
        }
        return Ok(());
    }

    // A bare Type (all defaults) or a missing patch starts as an empty patch of
    // the type's own shape, preserving a variant-qualified path.
    let existing = ast.find_patch_by_type_path(patches_entity, type_path);
    let mut root = match existing.and_then(|patch| ast.get_patch(patch)) {
        Some(BsnPatch::Struct(data)) => BsnValue::Struct(data.clone()),
        Some(BsnPatch::TupleStruct(data)) => BsnValue::TupleStruct(data.clone()),
        Some(BsnPatch::Type(existing_tp)) => empty_component_value_for_type(existing_tp, registry)
            .ok_or_else(|| Refusal::Unseeded.for_path(type_path, &field_path))?,
        Some(_) => return Err(Refusal::Missing.for_path(type_path, &field_path)),
        None => empty_component_value_for_type(type_path, registry)
            .ok_or_else(|| Refusal::Unseeded.for_path(type_path, &field_path))?,
    };
    let root_type_path = match &root {
        BsnValue::Struct(d) => d.type_path.clone(),
        BsnValue::TupleStruct(d) => d.type_path.clone(),
        _ => String::new(),
    };

    let segments: Vec<&str> = field_path.split('.').filter(|s| !s.is_empty()).collect();
    set_nested_value(
        &mut root,
        &segments,
        value,
        &root_type_path,
        false,
        registry,
    )
    .map_err(|refusal| refusal.for_path(type_path, &field_path))?;

    let Some(written) = value_to_patch(root) else {
        return Err(Refusal::Missing.for_path(type_path, &field_path));
    };
    match existing {
        Some(patch_entity) => {
            if let Some(mut patch) = ast.world.get_mut::<BsnPatch>(patch_entity) {
                *patch = written;
            }
        }
        None => {
            let patch_entity = ast.world.spawn(written).id();
            if let Some(patches) = ast.get_patches_mut(patches_entity) {
                patches.0.push(patch_entity);
            }
        }
    }
    Ok(())
}

/// Where a write of `field_path` has to land when the document cannot hold
/// the field on its own, and the value found there in `current`.
///
/// A struct patch names only the fields it changes, so a field of a struct is
/// written alone. A value of any other kind the document does not hold yet, an
/// enum variant, a tuple, a tuple struct, a list, has no spelling for one of
/// its parts: the write has to author that whole value, at the path returned.
/// `None` when `field_path` can be written as it stands.
///
/// `current` is the component the path reads into, typically its live value
/// with the edit already made, so the returned value is what to author.
pub fn whole_value_write<'a>(
    ast: &SceneBsnAst,
    patches_entity: Entity,
    type_path: &str,
    field_path: &str,
    current: &'a dyn PartialReflect,
    registry: &TypeRegistry,
) -> Option<(String, &'a dyn PartialReflect)> {
    let steps = path_steps(field_path)?;
    let (at, holder) = whole_write_at(ast, patches_entity, type_path, &steps, current, registry)?;
    Some((spell_steps(&steps[..at]), holder))
}

/// The step at which [`whole_value_write`] has to write a whole value, and
/// that value.
fn whole_write_at<'a>(
    ast: &SceneBsnAst,
    patches_entity: Entity,
    type_path: &str,
    steps: &[PathStep],
    current: &'a dyn PartialReflect,
    registry: &TypeRegistry,
) -> Option<(usize, &'a dyn PartialReflect)> {
    let root = ast
        .find_patch_by_type_path(patches_entity, type_path)
        .and_then(|patch| ast.get_patch(patch))
        .and_then(patch_to_value);
    let mut held = root.as_ref();
    let mut current = current;
    for (at, step) in steps.iter().enumerate() {
        let next = held.and_then(|value| navigate_step(value, *step));
        let partial = matches!(held, Some(BsnValue::Struct(_)))
            || (matches!(current.reflect_ref(), ReflectRef::Struct(_))
                && current
                    .get_represented_type_info()
                    .is_some_and(|info| registry.contains(info.type_id())));
        if next.is_none() && !partial {
            return Some((at, current));
        }
        current = reflect_step(current, *step, registry)?;
        held = next;
    }
    None
}

/// One step of a field path: a named field or numeric position, or a
/// bracketed list index or map key.
#[derive(Clone, Copy)]
enum PathStep<'a> {
    Name(&'a str),
    Key(&'a str),
}

/// The steps of a dotted field path, `a.b[2].c` reading as `a`, `b`, `[2]`,
/// `c`; `None` for a bracket left open.
fn path_steps(field_path: &str) -> Option<Vec<PathStep<'_>>> {
    let mut steps = Vec::new();
    for segment in field_path.split('.').filter(|s| !s.is_empty()) {
        let (name, mut keys) = segment.split_at(segment.find('[').unwrap_or(segment.len()));
        if !name.is_empty() {
            steps.push(PathStep::Name(name));
        }
        while let Some(open) = keys.strip_prefix('[') {
            let close = open.find(']')?;
            steps.push(PathStep::Key(&open[..close]));
            keys = &open[close + 1..];
        }
        if !keys.is_empty() {
            return None;
        }
    }
    Some(steps)
}

/// Spell steps back as the dotted path they were read from.
fn spell_steps(steps: &[PathStep]) -> String {
    let mut out = String::new();
    for step in steps {
        match step {
            PathStep::Name(name) => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(name);
            }
            PathStep::Key(key) => {
                out.push('[');
                out.push_str(key);
                out.push(']');
            }
        }
    }
    out
}

fn navigate_step<'a>(value: &'a BsnValue, step: PathStep) -> Option<&'a BsnValue> {
    match step {
        PathStep::Name(name) => navigate_named(value, name),
        PathStep::Key(key) => index_into_value(value, key),
    }
}

/// The reflected value one path step reads into.
fn reflect_step<'a>(
    value: &'a dyn PartialReflect,
    step: PathStep,
    registry: &TypeRegistry,
) -> Option<&'a dyn PartialReflect> {
    let (PathStep::Name(at) | PathStep::Key(at)) = step;
    let index = at.parse::<usize>().ok();
    match value.reflect_ref() {
        ReflectRef::Struct(s) => s.field(at),
        ReflectRef::TupleStruct(t) => t.field(index?),
        ReflectRef::Tuple(t) => t.field(index?),
        ReflectRef::Enum(e) => match e.variant_type() {
            VariantType::Struct => e.field(at),
            _ => e.field_at(index?),
        },
        ReflectRef::List(l) => l.get(index?),
        ReflectRef::Array(a) => a.get(index?),
        ReflectRef::Map(m) => m
            .iter()
            .find(|(key, _)| key_matches(&BsnValue::from_reflect(*key, registry), at))
            .map(|(_, value)| value),
        _ => None,
    }
}

/// [`reflect_step`] for writing.
fn reflect_step_mut<'a>(
    value: &'a mut dyn PartialReflect,
    step: PathStep,
    registry: &TypeRegistry,
) -> Option<&'a mut dyn PartialReflect> {
    let (PathStep::Name(at) | PathStep::Key(at)) = step;
    let index = at.parse::<usize>().ok();
    match value.reflect_mut() {
        ReflectMut::Struct(s) => s.field_mut(at),
        ReflectMut::TupleStruct(t) => t.field_mut(index?),
        ReflectMut::Tuple(t) => t.field_mut(index?),
        ReflectMut::Enum(e) => match e.variant_type() {
            VariantType::Struct => e.field_mut(at),
            _ => e.field_at_mut(index?),
        },
        ReflectMut::List(l) => l.get_mut(index?),
        ReflectMut::Array(a) => a.get_mut(index?),
        ReflectMut::Map(m) => {
            let key = m
                .iter()
                .find(|(key, _)| key_matches(&BsnValue::from_reflect(*key, registry), at))
                .and_then(|(key, _)| key.to_dynamic().ok())?;
            m.get_mut(&*key)
        }
        _ => None,
    }
}

/// Get a field value at a dotted path within an entity's AST patches.
///
/// An empty `field_path` returns the
/// whole component value; dotted segments navigate named struct fields,
/// numeric tuple-struct indices, `field[i]` list elements, and `field[key]`
/// map entries.
pub fn get_bsn_field(
    ast: &SceneBsnAst,
    patches_entity: Entity,
    type_path: &str,
    field_path: &str,
) -> Option<BsnValue> {
    let patch_entity = ast.find_patch_by_type_path(patches_entity, type_path)?;
    let patch = ast.get_patch(patch_entity)?;
    let root = patch_to_value(patch)?;

    let segments: Vec<&str> = field_path.split('.').filter(|s| !s.is_empty()).collect();
    get_nested_value(&root, &segments).cloned()
}

/// The whole-component [`BsnValue`] view of a patch, or `None` for patches that
/// carry no addressable value (Name, Base, Template, Children).
fn patch_to_value(patch: &BsnPatch) -> Option<BsnValue> {
    match patch {
        BsnPatch::Struct(data) => Some(BsnValue::Struct(data.clone())),
        BsnPatch::TupleStruct(data) => Some(BsnValue::TupleStruct(data.clone())),
        BsnPatch::Type(tp) => Some(BsnValue::Type(tp.clone())),
        _ => None,
    }
}

/// Convert a whole-component [`BsnValue`] back into the patch that stores it.
/// Used by the empty-path set case.
fn value_to_patch(value: BsnValue) -> Option<BsnPatch> {
    match value {
        BsnValue::Struct(data) => Some(BsnPatch::Struct(data)),
        BsnValue::TupleStruct(data) => Some(BsnPatch::TupleStruct(data)),
        BsnValue::Type(tp) => Some(BsnPatch::Type(tp)),
        _ => None,
    }
}

/// Whether a map key is the one `segment` names, bare or, for a string key,
/// quoted the way the inspector spells it.
fn key_matches(key: &BsnValue, segment: &str) -> bool {
    match key {
        BsnValue::String(s) => {
            s == segment
                || segment
                    .strip_prefix('"')
                    .and_then(|rest| rest.strip_suffix('"'))
                    == Some(s.as_str())
        }
        BsnValue::Type(t) => t == segment,
        BsnValue::Int(i) => segment.parse::<i128>().ok() == Some(*i),
        BsnValue::Bool(b) => segment.parse::<bool>().ok() == Some(*b),
        _ => false,
    }
}

/// Read a nested value by path segments, navigating structs (named fields),
/// tuple structs / lists (numeric or `[i]` indices), and maps (`[key]`).
fn get_nested_value<'a>(root: &'a BsnValue, segments: &[&str]) -> Option<&'a BsnValue> {
    let mut current = root;
    for segment in segments {
        current = navigate_value(current, segment)?;
    }
    Some(current)
}

/// Navigate one path segment into a value. A segment may carry a trailing
/// bracket index (`name[i]`, `name[key]`, or `[i]`/`[key]` with an empty name).
fn navigate_value<'a>(value: &'a BsnValue, segment: &str) -> Option<&'a BsnValue> {
    if let Some(bracket_pos) = segment.find('[') {
        if !segment.ends_with(']') {
            return None;
        }
        let key = &segment[..bracket_pos];
        let inner = &segment[bracket_pos + 1..segment.len() - 1];
        let base = if key.is_empty() {
            value
        } else {
            navigate_named(value, key)?
        };
        return index_into_value(base, inner);
    }
    navigate_named(value, segment)
}

/// Navigate a named struct field or a numeric tuple-struct/list index.
fn navigate_named<'a>(value: &'a BsnValue, name: &str) -> Option<&'a BsnValue> {
    match value {
        BsnValue::Struct(data) => data
            .fields
            .0
            .iter()
            .find(|f| f.name == name)
            .map(|f| &f.value),
        BsnValue::TupleStruct(data) => name.parse::<usize>().ok().and_then(|i| data.values.get(i)),
        BsnValue::List(items) => name.parse::<usize>().ok().and_then(|i| items.get(i)),
        BsnValue::Map(entries) => entries
            .iter()
            .find(|(k, _)| key_matches(k, name))
            .map(|(_, v)| v),
        _ => None,
    }
}

/// Index into a list (by number), tuple struct (by number), or map (by key).
fn index_into_value<'a>(value: &'a BsnValue, inner: &str) -> Option<&'a BsnValue> {
    match value {
        BsnValue::List(items) => inner.parse::<usize>().ok().and_then(|i| items.get(i)),
        BsnValue::TupleStruct(data) => inner.parse::<usize>().ok().and_then(|i| data.values.get(i)),
        BsnValue::Map(entries) => entries
            .iter()
            .find(|(k, _)| key_matches(k, inner))
            .map(|(_, v)| v),
        _ => None,
    }
}

/// What a field left out of a list element holds: the default of the struct
/// that leaves it out, or of the type a bare value names. A list replaces whole,
/// so unlike a field left out of a sparse patch it has a value of its own, and
/// that value is what an edit to the field undoes to.
///
/// `None` when the document holds the field, the path does not run through a
/// list, or no element is there.
pub fn omitted_list_field(
    ast: &SceneBsnAst,
    patches_entity: Entity,
    type_path: &str,
    field_path: &str,
    registry: &TypeRegistry,
) -> Option<BsnValue> {
    let steps = path_steps(field_path)?;
    let patch = ast.find_patch_by_type_path(patches_entity, type_path)?;
    let root = patch_to_value(ast.get_patch(patch)?)?;
    let mut held = &root;
    let mut in_list = false;
    for (at, step) in steps.iter().enumerate() {
        if in_list && let BsnValue::Type(path) = held {
            return default_at(path, &steps[at..], registry);
        }
        match navigate_step(held, *step) {
            Some(next) => {
                in_list |= matches!(held, BsnValue::List(_));
                held = next;
            }
            None if in_list => {
                let BsnValue::Struct(data) = held else {
                    return None;
                };
                return default_at(&data.type_path, &steps[at..], registry);
            }
            None => return None,
        }
    }
    None
}

/// What a field of a document holds: the value written there or, where a list
/// element leaves the field out, the [`omitted_list_field`] it reads back as.
pub fn held_bsn_field(
    ast: &SceneBsnAst,
    patches_entity: Entity,
    type_path: &str,
    field_path: &str,
    registry: &TypeRegistry,
) -> Option<BsnValue> {
    get_bsn_field(ast, patches_entity, type_path, field_path)
        .or_else(|| omitted_list_field(ast, patches_entity, type_path, field_path, registry))
}

/// The value `steps` reach in the default of the type at `type_path`.
fn default_at(type_path: &str, steps: &[PathStep], registry: &TypeRegistry) -> Option<BsnValue> {
    let default = registry
        .get_with_type_path(type_path)?
        .data::<ReflectDefault>()?
        .default();
    let mut at = default.as_partial_reflect();
    for step in steps {
        at = reflect_step(at, *step, registry)?;
    }
    BsnValue::try_from_reflect(at, registry).ok()
}

/// Remove one named field from a component's sparse patch: the inverse of a
/// [`set_bsn_field`] that authored a previously-absent field. Only dotted
/// struct paths are supported; the leaf field is dropped from its enclosing
/// struct value, and intermediate structs emptied by the removal stay (they
/// are harmless in a sparse patch). A missing patch, path, or field is a
/// no-op.
pub fn remove_bsn_field(
    ast: &mut SceneBsnAst,
    patches_entity: Entity,
    type_path: &str,
    field_path: &str,
) {
    if field_path.is_empty() {
        ast.remove_component_patch(patches_entity, type_path);
        return;
    }
    let Some(patch_entity) = ast.find_patch_by_type_path(patches_entity, type_path) else {
        return;
    };
    let Some(patch) = ast.world.get_mut::<BsnPatch>(patch_entity) else {
        return;
    };
    let patch = patch.into_inner();
    let BsnPatch::Struct(data) = patch else {
        return;
    };

    let segments: Vec<&str> = field_path.split('.').filter(|s| !s.is_empty()).collect();
    remove_nested_field(&mut data.fields, &segments);
}

/// Remove the field at `segments` from `fields`, and every struct on the way
/// down that the removal leaves without fields.
fn remove_nested_field(fields: &mut BsnStructFields, segments: &[&str]) {
    let Some((segment, rest)) = segments.split_first() else {
        return;
    };
    if rest.is_empty() {
        fields.0.retain(|f| f.name != *segment);
        return;
    }
    let Some(index) = fields.0.iter().position(|f| f.name == *segment) else {
        return;
    };
    let BsnValue::Struct(inner) = &mut fields.0[index].value else {
        return;
    };
    remove_nested_field(&mut inner.fields, rest);
    if inner.fields.0.is_empty() {
        fields.0.remove(index);
    }
}

fn set_nested_value(
    current: &mut BsnValue,
    segments: &[&str],
    value: BsnValue,
    current_type_path: &str,
    in_list: bool,
    registry: &TypeRegistry,
) -> Result<(), Refusal> {
    let Some((segment, rest)) = segments.split_first() else {
        *current = value;
        return Ok(());
    };
    if let BsnValue::Type(path) = &*current
        && let Some(seeded) = empty_struct_value_for_type(path, registry)
    {
        *current = seeded;
    }

    // Bracket navigation: `name[inner]` or `[inner]`.
    if let Some(bracket_pos) = segment.find('[') {
        if !segment.ends_with(']') {
            return Err(Refusal::Missing);
        }
        let key = &segment[..bracket_pos];
        let inner = &segment[bracket_pos + 1..segment.len() - 1];
        if in_list
            && !key.is_empty()
            && let BsnValue::Struct(data) = &mut *current
            && !data.fields.0.iter().any(|field| field.name == key)
            && let Some(seeded) = owner_default_field(&data.type_path, key, registry)
        {
            data.fields.0.push(BsnField {
                name: key.to_string(),
                value: seeded,
            });
        }
        let base: Option<&mut BsnValue> = if key.is_empty() {
            Some(current)
        } else {
            navigate_named_mut(current, key)
        };
        let is_list = matches!(base, Some(BsnValue::List(_)));
        let target = base
            .and_then(|base| index_into_value_mut(base, inner))
            .ok_or(Refusal::Missing)?;
        return match is_list {
            true => set_in_list_element(target, rest, value, registry),
            false => set_nested_value(target, rest, value, "", in_list, registry),
        };
    }

    match current {
        BsnValue::Struct(data) => {
            // A Rust field is never named by a number; a position belongs to a
            // tuple, which a struct value cannot spell.
            if segment.starts_with(|c: char| c.is_ascii_digit()) {
                return Err(Refusal::Missing);
            }
            if rest.is_empty() {
                if let Some(field) = data.fields.0.iter_mut().find(|f| f.name == *segment) {
                    field.value = value;
                } else {
                    data.fields.0.push(BsnField {
                        name: segment.to_string(),
                        value,
                    });
                }
                return Ok(());
            }
            let owner = match current_type_path {
                "" => data.type_path.as_str(),
                known => known,
            };
            let nested_type_path =
                get_field_type_path(owner, segment, registry).unwrap_or_default();
            let pos = match data.fields.0.iter().position(|f| f.name == *segment) {
                Some(p) => p,
                None => {
                    let omitted = in_list
                        .then(|| owner_default_field(owner, segment, registry))
                        .flatten();
                    data.fields.0.push(BsnField {
                        name: segment.to_string(),
                        value: omitted
                            .or_else(|| empty_struct_value_for_type(&nested_type_path, registry))
                            .ok_or(Refusal::Unseeded)?,
                    });
                    data.fields.0.len() - 1
                }
            };
            let field = &mut data.fields.0[pos];
            if !is_container(&field.value) {
                field.value = seed_in_place_of(&field.value, &nested_type_path, registry)?;
            }
            set_nested_value(
                &mut field.value,
                rest,
                value,
                &nested_type_path,
                in_list,
                registry,
            )
        }
        BsnValue::TupleStruct(data) => {
            let index = segment.parse::<usize>().map_err(|_| Refusal::Missing)?;
            // Positions before this one would need values of their own.
            if index > data.values.len() {
                return Err(Refusal::Unseeded);
            }
            let nested_type_path =
                get_tuple_field_type_path(current_type_path, index, registry).unwrap_or_default();
            if index == data.values.len() {
                if rest.is_empty() {
                    data.values.push(value);
                    return Ok(());
                }
                data.values.push(
                    empty_struct_value_for_type(&nested_type_path, registry)
                        .ok_or(Refusal::Unseeded)?,
                );
            }
            if rest.is_empty() {
                data.values[index] = value;
                return Ok(());
            }
            if !is_container(&data.values[index]) {
                data.values[index] =
                    seed_in_place_of(&data.values[index], &nested_type_path, registry)?;
            }
            set_nested_value(
                &mut data.values[index],
                rest,
                value,
                &nested_type_path,
                in_list,
                registry,
            )
        }
        BsnValue::List(items) => {
            let target = segment
                .parse::<usize>()
                .ok()
                .and_then(|i| items.get_mut(i))
                .ok_or(Refusal::Missing)?;
            set_in_list_element(target, rest, value, registry)
        }
        BsnValue::Map(entries) => {
            let (_, target) = entries
                .iter_mut()
                .find(|(k, _)| key_matches(k, segment))
                .ok_or(Refusal::Missing)?;
            set_nested_value(target, rest, value, "", in_list, registry)
        }
        _ => Err(Refusal::Missing),
    }
}

/// Write through one element of a list. An element leaves out fields at their
/// defaults, and a bare element leaves out all of them, so the write names the
/// element's own type to seed what it reaches through, an omitted field starting
/// from the value it holds, and what it leaves at a default comes out again.
fn set_in_list_element(
    target: &mut BsnValue,
    rest: &[&str],
    value: BsnValue,
    registry: &TypeRegistry,
) -> Result<(), Refusal> {
    if !rest.is_empty()
        && let BsnValue::Type(type_path) = &*target
        && let Some(seeded) = empty_struct_value_for_type(type_path, registry)
    {
        *target = seeded;
    }
    let item_type_path = match &*target {
        BsnValue::Struct(data) => data.type_path.clone(),
        BsnValue::TupleStruct(data) => data.type_path.clone(),
        _ => String::new(),
    };
    set_nested_value(target, rest, value, &item_type_path, true, registry)?;
    crate::document::compact_list_element(
        target,
        &mut crate::document::TypeDefaults::new(registry),
    );
    Ok(())
}

/// What `owner`, part of a list element, holds in a field it leaves out.
fn owner_default_field(owner: &str, field: &str, registry: &TypeRegistry) -> Option<BsnValue> {
    default_at(owner, &[PathStep::Name(field)], registry)
}

/// The empty struct a write goes through in place of `held`: of the type a bare
/// value names, which holds that type's default whatever its owner defaults to,
/// else of the type the path expects there.
fn seed_in_place_of(
    held: &BsnValue,
    expected_type_path: &str,
    registry: &TypeRegistry,
) -> Result<BsnValue, Refusal> {
    let named = match held {
        BsnValue::Type(path) => empty_struct_value_for_type(path, registry),
        _ => None,
    };
    named
        .or_else(|| empty_struct_value_for_type(expected_type_path, registry))
        .ok_or(Refusal::Unseeded)
}

fn is_container(value: &BsnValue) -> bool {
    matches!(
        value,
        BsnValue::Struct(_) | BsnValue::TupleStruct(_) | BsnValue::List(_) | BsnValue::Map(_)
    )
}

/// Mutable analog of [`navigate_named`].
fn navigate_named_mut<'a>(value: &'a mut BsnValue, name: &str) -> Option<&'a mut BsnValue> {
    match value {
        BsnValue::Struct(data) => data
            .fields
            .0
            .iter_mut()
            .find(|f| f.name == name)
            .map(|f| &mut f.value),
        BsnValue::TupleStruct(data) => name
            .parse::<usize>()
            .ok()
            .and_then(move |i| data.values.get_mut(i)),
        BsnValue::List(items) => name
            .parse::<usize>()
            .ok()
            .and_then(move |i| items.get_mut(i)),
        BsnValue::Map(entries) => entries
            .iter_mut()
            .find(|(k, _)| key_matches(k, name))
            .map(|(_, v)| v),
        _ => None,
    }
}

/// Mutable analog of [`index_into_value`].
fn index_into_value_mut<'a>(value: &'a mut BsnValue, inner: &str) -> Option<&'a mut BsnValue> {
    match value {
        BsnValue::List(items) => inner
            .parse::<usize>()
            .ok()
            .and_then(move |i| items.get_mut(i)),
        BsnValue::TupleStruct(data) => inner
            .parse::<usize>()
            .ok()
            .and_then(move |i| data.values.get_mut(i)),
        BsnValue::Map(entries) => entries
            .iter_mut()
            .find(|(k, _)| key_matches(k, inner))
            .map(|(_, v)| v),
        _ => None,
    }
}

fn get_field_type_path(
    parent_type_path: &str,
    field_name: &str,
    registry: &TypeRegistry,
) -> Option<String> {
    let registration = registry.get_with_type_path(parent_type_path)?;
    let struct_info = registration.type_info().as_struct().ok()?;
    let field_info = struct_info.field(field_name)?;
    let field_reg = registry.get(field_info.ty().id())?;
    Some(field_reg.type_info().type_path().to_string())
}

fn get_tuple_field_type_path(
    parent_type_path: &str,
    index: usize,
    registry: &TypeRegistry,
) -> Option<String> {
    let registration = registry.get_with_type_path(parent_type_path)?;
    let tuple_info = registration.type_info().as_tuple_struct().ok()?;
    let field_info = tuple_info.field_at(index)?;
    let field_reg = registry.get(field_info.ty().id())?;
    Some(field_reg.type_info().type_path().to_string())
}

/// Empty component value shaped like the reflected type kind, or `None` for a
/// kind an empty patch cannot stand for, such as an enum.
fn empty_component_value_for_type(type_path: &str, registry: &TypeRegistry) -> Option<BsnValue> {
    match registry
        .get_with_type_path(type_path)
        .map(bevy::reflect::TypeRegistration::type_info)
    {
        Some(bevy::reflect::TypeInfo::TupleStruct(_)) => {
            Some(BsnValue::TupleStruct(BsnTupleStructData {
                type_path: type_path.to_string(),
                values: Vec::new(),
            }))
        }
        _ => empty_struct_value_for_type(type_path, registry),
    }
}

/// An empty struct value for a registered struct type, used when minting an
/// intermediate path segment: a struct patch names only the fields it changes.
/// `None` for any other type, whose value has to be written whole.
fn empty_struct_value_for_type(type_path: &str, registry: &TypeRegistry) -> Option<BsnValue> {
    matches!(
        registry
            .get_with_type_path(type_path)
            .map(bevy::reflect::TypeRegistration::type_info),
        Some(bevy::reflect::TypeInfo::Struct(_))
    )
    .then(|| {
        BsnValue::Struct(BsnStructData {
            type_path: type_path.to_string(),
            fields: BsnStructFields::default(),
        })
    })
}

#[cfg(test)]
mod document_only_tests {
    use super::*;

    fn set(paths: &[&str]) -> HashSet<String> {
        paths.iter().map(|p| (*p).to_string()).collect()
    }

    /// `structs` are project components of any non-enum shape; `enums` are the
    /// ones whose variants a document may name.
    fn world_knowing(structs: &[&str], enums: &[&str]) -> World {
        let mut world = World::new();
        let mut all = set(structs);
        all.extend(set(enums));
        world.insert_resource(DocumentOnlyTypes::new(all, set(enums)));
        world.init_resource::<UnresolvedTypes>();
        world
    }

    fn unresolved(world: &World) -> Vec<String> {
        world
            .resource::<UnresolvedTypes>()
            .types()
            .iter()
            .cloned()
            .collect()
    }

    #[test]
    fn a_reported_project_component_is_quiet_and_unrecorded() {
        let mut world = world_knowing(&["mygame::Health"], &[]);
        assert!(note_unapplied(&mut world, "mygame::Health"));
        assert!(world.resource::<UnresolvedTypes>().is_empty());
    }

    #[test]
    fn a_variant_of_a_reported_project_enum_answers_through_its_owner() {
        let mut world = world_knowing(&[], &["mygame::Team"]);
        assert!(note_unapplied(&mut world, "mygame::Team::Red"));
        assert!(world.resource::<UnresolvedTypes>().is_empty());
    }

    /// A name one segment longer than a reported struct is a different type,
    /// not a variant of it.
    #[test]
    fn a_name_below_a_reported_struct_is_not_a_variant_of_it() {
        let mut world = world_knowing(&["mygame::Health"], &[]);
        assert!(!note_unapplied(&mut world, "mygame::Health::Bogus"));
        assert_eq!(unresolved(&world), ["mygame::Health::Bogus"]);
    }

    #[test]
    fn an_unreported_type_in_a_reported_module_is_still_recorded() {
        let mut world = world_knowing(&[], &["mygame::Team"]);
        assert!(!note_unapplied(&mut world, "mygame::Ghost"));
        assert_eq!(unresolved(&world), ["mygame::Ghost"]);
    }

    #[test]
    fn a_world_without_the_resources_records_nothing_and_stays_loud() {
        let mut world = World::new();
        assert!(!note_unapplied(&mut world, "mygame::Health"));
    }

    #[test]
    fn the_remedy_names_what_is_missing_and_the_rebuild() {
        let mut types = UnresolvedTypes::default();
        types.types.insert("mygame::Ghost".to_string());
        let remedy = types.take_remedy().expect("a missing type earns a remedy");
        assert!(remedy.contains("mygame::Ghost"), "{remedy}");
        assert!(remedy.contains("rebuild the project"), "{remedy}");
        assert!(
            remedy.starts_with("1 type in this scene is in neither"),
            "one missing type reads singular: {remedy}",
        );
    }

    #[test]
    fn two_missing_types_read_plural() {
        let mut types = UnresolvedTypes::default();
        types.types.insert("mygame::Ghost".to_string());
        types.types.insert("mygame::Wraith".to_string());
        let remedy = types.take_remedy().expect("a remedy");
        assert!(
            remedy.starts_with("2 types in this scene are in neither"),
            "{remedy}",
        );
    }

    #[test]
    fn an_unchanged_remedy_is_not_repeated() {
        let mut types = UnresolvedTypes::default();
        types.types.insert("mygame::Ghost".to_string());
        assert!(types.take_remedy().is_some());

        types.start_scene();
        types.types.insert("mygame::Ghost".to_string());
        assert!(
            types.take_remedy().is_none(),
            "the same gap must not re-announce itself",
        );
    }

    /// Opening a second scene does not inherit the first one's findings.
    #[test]
    fn a_following_scene_reports_only_its_own_gaps() {
        let mut types = UnresolvedTypes::default();
        types.types.insert("mygame::Ghost".to_string());
        assert!(types.take_remedy().is_some());

        types.start_scene();
        assert!(types.is_empty(), "scene B starts with nothing recorded");
        types.types.insert("mygame::Wraith".to_string());
        let remedy = types.take_remedy().expect("scene B has its own gap");
        assert!(remedy.contains("mygame::Wraith"), "{remedy}");
        assert!(!remedy.contains("Ghost"), "scene A's gap leaked: {remedy}");
    }

    /// A clean scene after a dirty one has nothing to report.
    #[test]
    fn a_clean_scene_says_nothing() {
        let mut types = UnresolvedTypes::default();
        types.types.insert("mygame::Ghost".to_string());
        assert!(types.take_remedy().is_some());

        types.start_scene();
        assert!(types.take_remedy().is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BsnPatches, BsnStructFields};
    use bevy::reflect::Reflect;

    // A registered struct so `set_bsn_field`'s registry check passes.
    #[derive(Component, Reflect, Default, Clone)]
    #[reflect(Default)]
    struct Marker {
        x: f32,
        value: bool,
    }

    fn marker_registry() -> (TypeRegistry, String) {
        let mut registry = TypeRegistry::new();
        registry.register::<Marker>();
        registry.register::<f32>();
        registry.register::<bool>();
        let type_path = registry
            .get(std::any::TypeId::of::<Marker>())
            .unwrap()
            .type_info()
            .type_path()
            .to_string();
        (registry, type_path)
    }

    /// A value a `NonZero` cannot hold leaves the field alone rather than
    /// landing on a neighbouring number.
    #[test]
    fn a_nonzero_field_takes_an_int_it_can_hold() {
        use std::num::{NonZeroI16, NonZeroU16};

        let value =
            int_to_reflect(3, std::any::TypeId::of::<NonZeroI16>()).expect("three is a grid line");
        assert_eq!(
            value.try_downcast_ref::<NonZeroI16>().map(|v| v.get()),
            Some(3),
        );

        let span = int_to_reflect(2, std::any::TypeId::of::<NonZeroU16>()).expect("a span of two");
        assert_eq!(
            span.try_downcast_ref::<NonZeroU16>().map(|v| v.get()),
            Some(2),
        );
    }

    #[test]
    fn a_nonzero_field_refuses_zero_and_out_of_range() {
        use std::num::{NonZeroI16, NonZeroU16};

        assert!(
            int_to_reflect(0, std::any::TypeId::of::<NonZeroI16>()).is_none(),
            "zero is the one number this type cannot hold",
        );
        assert!(
            int_to_reflect(70_000, std::any::TypeId::of::<NonZeroI16>()).is_none(),
            "and a number past the width refuses rather than wrapping to 4464",
        );
        assert!(
            int_to_reflect(-1, std::any::TypeId::of::<NonZeroU16>()).is_none(),
            "an unsigned line has no negative side to wrap onto",
        );
    }

    /// A `NonZero` field reads back as a plain number rather than as the
    /// quoted `Debug` fallback, which the reader refuses.
    #[test]
    fn a_nonzero_value_round_trips_through_the_document() {
        use std::num::NonZeroI16;

        use std::num::{NonZeroI32, NonZeroU16, NonZeroU32};

        let registry = TypeRegistry::new();
        let line = NonZeroI16::new(-3).expect("a negative grid line");
        let value = BsnValue::from_reflect(&line, &registry);
        assert_eq!(value, BsnValue::Int(-3), "it reads back as a plain number");

        for (read, expected) in [
            (
                BsnValue::from_reflect(&NonZeroU16::new(7).unwrap(), &registry),
                7,
            ),
            (
                BsnValue::from_reflect(&NonZeroI32::new(-9).unwrap(), &registry),
                -9,
            ),
            (
                BsnValue::from_reflect(&NonZeroU32::new(11).unwrap(), &registry),
                11,
            ),
        ] {
            assert_eq!(read, BsnValue::Int(expected));
        }
        assert!(
            int_to_reflect(11, std::any::TypeId::of::<NonZeroU32>()).is_some(),
            "and the widest one comes back too",
        );

        let BsnValue::Int(i) = value else {
            unreachable!("just asserted");
        };
        let back = int_to_reflect(i, std::any::TypeId::of::<NonZeroI16>())
            .expect("and the number goes back to the value it came from");
        assert_eq!(
            back.try_downcast_ref::<NonZeroI16>().map(|v| v.get()),
            Some(-3),
        );
    }

    #[test]
    fn set_and_get_nested_field() {
        let mut ast = SceneBsnAst::default();
        let (registry, type_path) = marker_registry();

        // Create an entity with an empty Marker struct patch.
        let patch = ast
            .world
            .spawn(BsnPatch::Struct(BsnStructData {
                type_path: type_path.clone(),
                fields: BsnStructFields::default(),
            }))
            .id();
        let patches_entity = ast.world.spawn(BsnPatches(vec![patch])).id();

        set_bsn_field(
            &mut ast,
            patches_entity,
            &type_path,
            "x",
            BsnValue::Float(5.0),
            &registry,
        );

        let val = get_bsn_field(&ast, patches_entity, &type_path, "x");
        assert!(matches!(val, Some(BsnValue::Float(f)) if (f - 5.0).abs() < f64::EPSILON));
    }

    fn struct_value(type_path: &str, fields: Vec<(&str, BsnValue)>) -> BsnStructData {
        BsnStructData {
            type_path: type_path.to_string(),
            fields: BsnStructFields(
                fields
                    .into_iter()
                    .map(|(name, value)| BsnField {
                        name: name.to_string(),
                        value,
                    })
                    .collect(),
            ),
        }
    }

    fn nested_patch(ast: &mut SceneBsnAst, axis: Vec<(&str, BsnValue)>) -> Entity {
        let patch = ast
            .world
            .spawn(BsnPatch::Struct(struct_value(
                "Spin",
                vec![
                    ("axis", BsnValue::Struct(struct_value("Axis", axis))),
                    ("speed", BsnValue::Float(1.0)),
                ],
            )))
            .id();
        ast.world.spawn(BsnPatches(vec![patch])).id()
    }

    #[test]
    fn removing_the_last_field_of_a_nested_struct_removes_the_struct() {
        let mut ast = SceneBsnAst::default();
        let node = nested_patch(&mut ast, vec![("y", BsnValue::Float(4.0))]);

        remove_bsn_field(&mut ast, node, "Spin", "axis.y");

        assert!(get_bsn_field(&ast, node, "Spin", "axis").is_none());
        assert!(get_bsn_field(&ast, node, "Spin", "speed").is_some());
    }

    #[test]
    fn removing_one_field_of_a_nested_struct_keeps_its_siblings() {
        let mut ast = SceneBsnAst::default();
        let node = nested_patch(
            &mut ast,
            vec![("x", BsnValue::Float(2.0)), ("y", BsnValue::Float(4.0))],
        );

        remove_bsn_field(&mut ast, node, "Spin", "axis.y");

        assert!(get_bsn_field(&ast, node, "Spin", "axis.x").is_some());
        assert!(get_bsn_field(&ast, node, "Spin", "axis.y").is_none());
    }

    #[test]
    fn promotes_type_patch_to_struct() {
        let mut ast = SceneBsnAst::default();
        let (registry, type_path) = marker_registry();

        let patch = ast.world.spawn(BsnPatch::Type(type_path.clone())).id();
        let patches_entity = ast.world.spawn(BsnPatches(vec![patch])).id();

        set_bsn_field(
            &mut ast,
            patches_entity,
            &type_path,
            "value",
            BsnValue::Bool(true),
            &registry,
        );

        let val = get_bsn_field(&ast, patches_entity, &type_path, "value");
        assert!(matches!(val, Some(BsnValue::Bool(true))));
    }

    #[derive(Reflect, Default, Clone)]
    #[reflect(Default)]
    struct Axis {
        x: f32,
        y: f32,
        z: f32,
    }

    #[derive(Component, Reflect, Default, Clone)]
    #[reflect(Default, Component)]
    struct Spin(Axis);

    fn spin_registry() -> (TypeRegistry, String) {
        let mut registry = TypeRegistry::new();
        registry.register::<Spin>();
        registry.register::<Axis>();
        registry.register::<f32>();
        let type_path = registry
            .get(std::any::TypeId::of::<Spin>())
            .unwrap()
            .type_info()
            .type_path()
            .to_string();
        (registry, type_path)
    }

    #[test]
    fn set_field_on_newtype_tuple_struct_authors_tuple_patch() {
        let mut ast = SceneBsnAst::default();
        let (registry, type_path) = spin_registry();
        let patches_entity = ast.world.spawn(BsnPatches(Vec::new())).id();

        set_bsn_field(
            &mut ast,
            patches_entity,
            &type_path,
            "0.x",
            BsnValue::Float(1.5),
            &registry,
        );

        let patch_entity = ast
            .find_patch_by_type_path(patches_entity, &type_path)
            .expect("patch should be created");
        let patch = ast.get_patch(patch_entity).expect("patch entity");
        assert!(
            matches!(patch, BsnPatch::TupleStruct(_)),
            "newtype components must author as TupleStruct, got {patch:?}"
        );

        let val = get_bsn_field(&ast, patches_entity, &type_path, "0.x");
        assert!(matches!(val, Some(BsnValue::Float(f)) if (f - 1.5).abs() < f64::EPSILON));
    }

    // A struct component that registers no ReflectDefault, standing in for the
    // prefab IsA marker.
    #[derive(Component, Reflect, Clone)]
    #[reflect(Component)]
    struct NoDefaultMarker {
        source: String,
        count: u32,
    }

    #[test]
    fn applies_default_less_struct_fieldwise() {
        let mut world = World::new();
        let registry = AppTypeRegistry::default();
        {
            let mut reg = registry.write();
            reg.register::<NoDefaultMarker>();
            reg.register::<String>();
            reg.register::<u32>();
        }
        let type_path = {
            let reg = registry.read();
            reg.get(std::any::TypeId::of::<NoDefaultMarker>())
                .unwrap()
                .type_info()
                .type_path()
                .to_string()
        };
        world.insert_resource(registry);

        let entity = world.spawn_empty().id();
        let patch = BsnPatch::Struct(BsnStructData {
            type_path,
            fields: BsnStructFields(vec![
                BsnField {
                    name: "source".to_string(),
                    value: BsnValue::String("prefabs/tree.bsn".to_string()),
                },
                BsnField {
                    name: "count".to_string(),
                    value: BsnValue::Int(3),
                },
            ]),
        });

        apply_component_patch(&mut world, entity, &patch);

        let applied = world
            .get::<NoDefaultMarker>(entity)
            .expect("Default-less struct component must apply, not be dropped");
        assert_eq!(applied.source, "prefabs/tree.bsn");
        assert_eq!(applied.count, 3);
    }

    /// A struct on the far side of the pair, so the second half is seen to
    /// survive as a value rather than as text.
    #[derive(Component, Reflect, Default, Clone, PartialEq, Debug)]
    #[reflect(Default)]
    struct Leg {
        raw: String,
    }

    #[derive(Component, Reflect, Default, Clone)]
    #[reflect(Component, Default)]
    struct Pairs {
        entries: Vec<(String, Leg)>,
    }

    fn one_pair() -> Vec<(String, Leg)> {
        vec![(
            "amount".to_string(),
            Leg {
                raw: "game::Health.current".to_string(),
            },
        )]
    }

    #[test]
    fn a_tuple_field_round_trips_through_the_document() {
        let mut world = World::new();
        let registry = AppTypeRegistry::default();
        {
            let mut reg = registry.write();
            reg.register::<Pairs>();
        }
        let patch = {
            let reg = registry.read();
            crate::component_to_bsn_patch(
                &Pairs {
                    entries: one_pair(),
                },
                &reg,
            )
        };

        // The `Debug` text contains the same words, so only the shape tells a
        // real pair from one.
        let BsnPatch::Struct(data) = &patch else {
            panic!("a struct component authors as a struct patch, got {patch:?}");
        };
        let BsnValue::List(entries) = &data.fields.0[0].value else {
            panic!(
                "the entries author as a list, got {:?}",
                data.fields.0[0].value
            );
        };
        let Some(BsnValue::List(pair)) = entries.first() else {
            panic!("a pair authors as a list of its parts, got {entries:?}");
        };
        assert!(
            matches!(pair.first(), Some(BsnValue::String(name)) if name == "amount"),
            "the first half is the name as a string: {pair:?}",
        );
        assert!(
            matches!(pair.get(1), Some(BsnValue::Struct(leg)) if leg.type_path.ends_with("Leg")),
            "the second half is a struct value, not its Debug text: {pair:?}",
        );

        world.insert_resource(registry);
        let entity = world.spawn_empty().id();
        apply_component_patch(&mut world, entity, &patch);

        let applied = world
            .get::<Pairs>(entity)
            .expect("a component with a tuple field must apply");
        assert_eq!(applied.entries, one_pair());
    }
}

/// Field-navigation matrix for `set_bsn_field`/`get_bsn_field`. Each case
/// covers one of the reflect-JSON shapes field editing must handle (struct,
/// unit enum variant, tuple, map), or (where the primitives don't yet cover a
/// case) documents the gap with an ignored test.
#[cfg(test)]
mod field_navigation_matrix {
    use super::*;
    use crate::{BsnPatches, component_to_bsn_patch};
    use bevy::reflect::Reflect;

    fn type_path_of<T: Reflect>(registry: &TypeRegistry) -> String {
        registry
            .get(std::any::TypeId::of::<T>())
            .expect("type should be registered")
            .type_info()
            .type_path()
            .to_string()
    }

    fn one_patch_ast(patch: BsnPatch) -> (SceneBsnAst, Entity) {
        let mut ast = SceneBsnAst::default();
        let patch_entity = ast.world.spawn(patch).id();
        let patches_entity = ast.world.spawn(BsnPatches(vec![patch_entity])).id();
        (ast, patches_entity)
    }

    /// A list of enum values, the shape `Bindings(Vec<Binding>)` has.
    #[derive(Reflect, Debug, PartialEq)]
    enum TestChoice {
        Sized { size: f32 },
        Plain,
    }

    /// A list element that does not fit its type is dropped with a warning
    /// rather than panicking inside bevy's `Vec` impl.
    #[test]
    fn a_list_element_that_does_not_fit_is_dropped_not_panicked_on() {
        let mut registry = TypeRegistry::new();
        registry.register::<TestChoice>();
        registry.register::<Vec<TestChoice>>();
        registry.register::<f32>();

        let items = BsnValue::List(vec![
            BsnValue::Struct(BsnStructData {
                type_path: "TestChoice::Sized".into(),
                fields: BsnStructFields(vec![BsnField {
                    name: "size".into(),
                    value: BsnValue::String("wide".into()),
                }]),
            }),
            BsnValue::Type("TestChoice::Plain".into()),
        ]);

        let reflected = bsn_value_to_reflect(
            &items,
            std::any::TypeId::of::<Vec<TestChoice>>(),
            &registry,
            None,
        )
        .expect("a list of a registered enum converts");

        let mut target: Vec<TestChoice> = Vec::new();
        apply_authored_value(&mut target, reflected.as_ref());

        assert_eq!(
            target,
            vec![TestChoice::Plain],
            "the element that fits survives; the one that does not is dropped",
        );
    }

    /// A `translation.x` style nested read: a struct component holding a
    /// nested struct field, read via a dotted path. Mirrors
    /// `get_field_reads_named_struct_field`.
    #[test]
    fn get_field_reads_named_struct_field() {
        let (ast, patches_entity) = one_patch_ast(BsnPatch::Struct(BsnStructData {
            type_path: "Transform".into(),
            fields: BsnStructFields(vec![BsnField {
                name: "translation".into(),
                value: BsnValue::Struct(BsnStructData {
                    type_path: "Vec3".into(),
                    fields: BsnStructFields(vec![
                        BsnField {
                            name: "x".into(),
                            value: BsnValue::Float(1.0),
                        },
                        BsnField {
                            name: "y".into(),
                            value: BsnValue::Float(2.0),
                        },
                        BsnField {
                            name: "z".into(),
                            value: BsnValue::Float(3.0),
                        },
                    ]),
                }),
            }]),
        }));

        let x = get_bsn_field(&ast, patches_entity, "Transform", "translation.x");
        assert!(matches!(x, Some(BsnValue::Float(f)) if (f - 1.0).abs() < f64::EPSILON));

        // Reading the intermediate struct returns the nested value whole.
        let translation = get_bsn_field(&ast, patches_entity, "Transform", "translation");
        assert!(matches!(translation, Some(BsnValue::Struct(_))));
    }

    /// An empty path returns the whole component value, matching the JSON
    /// layer's `get_field_empty_path_returns_whole_component`.
    #[test]
    fn get_field_empty_path_returns_whole_component() {
        let (ast, patches_entity) = one_patch_ast(BsnPatch::Struct(BsnStructData {
            type_path: "Transform".into(),
            fields: BsnStructFields(vec![BsnField {
                name: "x".into(),
                value: BsnValue::Float(5.0),
            }]),
        }));

        let whole = get_bsn_field(&ast, patches_entity, "Transform", "");
        assert!(
            matches!(whole, Some(BsnValue::Struct(ref data)) if data.type_path == "Transform"),
            "empty path should return the whole component value"
        );
    }

    /// A path segment that doesn't exist on the struct returns `None`.
    /// Mirrors `get_field_missing_path_returns_none`.
    #[test]
    fn get_field_missing_path_returns_none() {
        let (ast, patches_entity) = one_patch_ast(BsnPatch::Struct(BsnStructData {
            type_path: "Transform".into(),
            fields: BsnStructFields(vec![BsnField {
                name: "x".into(),
                value: BsnValue::Float(5.0),
            }]),
        }));

        let result = get_bsn_field(&ast, patches_entity, "Transform", "does_not_exist");
        assert!(result.is_none());
    }

    /// Querying a type path with no matching patch in the AST returns `None`.
    /// This is the BSN analog of `get_field_unregistered_type_returns_none`:
    /// there is no reflect `TypeRegistry` lookup involved in `get_bsn_field`
    /// at all (it addresses patches purely by their stored type-path string),
    /// so "unregistered" here means "no patch of that type exists yet".
    #[test]
    fn get_field_unregistered_type_returns_none() {
        let (ast, patches_entity) = one_patch_ast(BsnPatch::Struct(BsnStructData {
            type_path: "Transform".into(),
            fields: BsnStructFields::default(),
        }));

        let result = get_bsn_field(
            &ast,
            patches_entity,
            "not::A::RegisteredType",
            "translation",
        );
        assert!(result.is_none());
    }

    /// A `PathBuf` component field (as in the prefab `IsA.source` field)
    /// serializes through `component_to_bsn_patch` as a plain
    /// `BsnValue::String`, reads back through `get_bsn_field` without literal
    /// quote characters, and applies back onto a reflected `PathBuf` field. The
    /// prefab BSN resolver reads `IsA.source` as `BsnValue::String`, so a Debug
    /// fallback (which wraps the path in quotes) would break cache lookups.
    #[derive(bevy::reflect::Reflect, Default, PartialEq, Debug)]
    struct PathBufProbe {
        source: std::path::PathBuf,
        deleted: Vec<u32>,
    }

    #[test]
    fn pathbuf_field_round_trips_as_plain_string() {
        let mut registry = TypeRegistry::new();
        registry.register::<PathBufProbe>();
        registry.register::<std::path::PathBuf>();
        registry.register::<Vec<u32>>();
        let tp = type_path_of::<PathBufProbe>(&registry);

        let probe = PathBufProbe {
            source: std::path::PathBuf::from("prefabs/tree.bsn"),
            deleted: vec![1, 2],
        };
        let patch = component_to_bsn_patch(probe.as_partial_reflect(), &registry);

        let mut ast = SceneBsnAst::default();
        let patch_entity = ast.world.spawn(patch).id();
        let patches_entity = ast.world.spawn(BsnPatches(vec![patch_entity])).id();

        let source = get_bsn_field(&ast, patches_entity, &tp, "source");
        match source {
            Some(BsnValue::String(s)) => {
                assert_eq!(
                    s, "prefabs/tree.bsn",
                    "PathBuf must serialize as a plain string with no quote characters"
                );
            }
            other => panic!("expected BsnValue::String, got {}", describe_value(&other)),
        }

        // The plain string applies back onto a reflected PathBuf field.
        let reflected = bsn_value_to_reflect(
            &BsnValue::String("prefabs/tree.bsn".to_string()),
            std::any::TypeId::of::<std::path::PathBuf>(),
            &registry,
            None,
        )
        .expect("string converts to a reflected PathBuf");
        let path = reflected
            .try_downcast_ref::<std::path::PathBuf>()
            .expect("reflected value is a PathBuf");
        assert_eq!(path, &std::path::PathBuf::from("prefabs/tree.bsn"));
    }

    fn describe_value(value: &Option<BsnValue>) -> String {
        match value {
            None => "None".to_string(),
            Some(BsnValue::String(s)) => format!("String({s:?})"),
            Some(BsnValue::Struct(d)) => format!("Struct({})", d.type_path),
            Some(BsnValue::TupleStruct(d)) => format!("TupleStruct({})", d.type_path),
            Some(BsnValue::Type(t)) => format!("Type({t})"),
            Some(_) => "Other".to_string(),
        }
    }

    /// `set_bsn_field` then `get_bsn_field` round-trips a nested field.
    /// Mirrors `get_field_round_trips_with_set_field`.
    #[test]
    fn get_field_round_trips_with_set_field() {
        let mut registry = TypeRegistry::new();
        registry.register::<Transform>();
        let tp = type_path_of::<Transform>(&registry);

        let (mut ast, patches_entity) = one_patch_ast(BsnPatch::Struct(BsnStructData {
            type_path: tp.clone(),
            fields: BsnStructFields(vec![BsnField {
                name: "translation".into(),
                value: BsnValue::Struct(BsnStructData {
                    type_path: "Vec3".into(),
                    fields: BsnStructFields::default(),
                }),
            }]),
        }));

        set_bsn_field(
            &mut ast,
            patches_entity,
            &tp,
            "translation.y",
            BsnValue::Float(7.0),
            &registry,
        );

        let result = get_bsn_field(&ast, patches_entity, &tp, "translation.y");
        assert!(matches!(result, Some(BsnValue::Float(f)) if (f - 7.0).abs() < f64::EPSILON));
    }

    /// An empty path replaces the whole component value in one call.
    #[test]
    fn set_field_empty_path_replaces_whole_value() {
        let mut registry = TypeRegistry::new();
        registry.register::<Transform>();
        let tp = type_path_of::<Transform>(&registry);

        let (mut ast, patches_entity) = one_patch_ast(BsnPatch::Struct(BsnStructData {
            type_path: tp.clone(),
            fields: BsnStructFields(vec![BsnField {
                name: "x".into(),
                value: BsnValue::Float(0.0),
            }]),
        }));

        let replacement = BsnValue::Struct(BsnStructData {
            type_path: tp.clone(),
            fields: BsnStructFields(vec![BsnField {
                name: "x".into(),
                value: BsnValue::Float(9.0),
            }]),
        });
        set_bsn_field(&mut ast, patches_entity, &tp, "", replacement, &registry);

        let whole = get_bsn_field(&ast, patches_entity, &tp, "x");
        assert!(matches!(whole, Some(BsnValue::Float(f)) if (f - 9.0).abs() < f64::EPSILON));
    }

    /// `set_bsn_field` refuses to write a field for a type the reflect
    /// `TypeRegistry` does not know about.
    #[test]
    fn set_field_on_unregistered_type_is_noop() {
        let mut ast = SceneBsnAst::default();
        let patches_entity = ast.world.spawn(BsnPatches(Vec::new())).id();

        let registry = TypeRegistry::default();
        set_bsn_field(
            &mut ast,
            patches_entity,
            "not::A::RegisteredType",
            "translation",
            BsnValue::Float(1.0),
            &registry,
        );

        assert!(
            ast.find_patch_by_type_path(patches_entity, "not::A::RegisteredType")
                .is_none(),
            "no patch should be created for an unregistered type"
        );
    }

    // A small reflect-derived enum with a struct variant, mirroring the
    // `TestShape` pattern from the JSN-path test suite.
    #[derive(Component, Reflect, Clone)]
    #[reflect(Default)]
    enum TestShape {
        Sphere { radius: f32 },
        Box { half_x: f32, half_y: f32 },
    }

    impl Default for TestShape {
        fn default() -> Self {
            TestShape::Sphere { radius: 0.0 }
        }
    }

    /// Reading a field of the active enum variant navigates through the
    /// flattened struct-variant patch. `find_patch_by_type_path` matches the
    /// base enum type path against the stored `Enum::Variant` path, and the
    /// variant's fields land directly on that `BsnPatch::Struct`. Mirrors
    /// `get_field_unwraps_enum_variant_and_reads_field`.
    #[test]
    fn get_field_unwraps_enum_variant_and_reads_field() {
        let mut registry = TypeRegistry::new();
        registry.register::<TestShape>();
        registry.register::<f32>();
        let base_type_path = type_path_of::<TestShape>(&registry);

        let shape = TestShape::Sphere { radius: 1.0 };
        let patch = component_to_bsn_patch(&shape, &registry);
        let (ast, patches_entity) = one_patch_ast(patch);

        let result = get_bsn_field(&ast, patches_entity, &base_type_path, "radius");
        assert!(matches!(result, Some(BsnValue::Float(f)) if (f - 1.0).abs() < f64::EPSILON));
    }

    // A reflect-derived struct wrapped in a tuple ("newtype") enum variant,
    // mirroring the `TestModifier::Wrap(TestInner)` pattern from the JSN
    // test suite.
    #[derive(Component, Reflect, Default, Clone)]
    #[reflect(Default)]
    struct TestInner {
        flag: bool,
        amount: f32,
    }

    #[derive(Component, Reflect, Clone)]
    #[reflect(Default)]
    enum TestModifier {
        Wrap(TestInner),
    }

    impl Default for TestModifier {
        fn default() -> Self {
            TestModifier::Wrap(TestInner::default())
        }
    }

    /// Reads and writes a newtype-wrapped variant's inner field through index
    /// `0` (`"0.flag"`). Bevy reflects a tuple-variant enum as a
    /// `BsnPatch::TupleStruct`, and the navigator descends its values by index,
    /// matching the JSON layer's
    /// `newtype_variant_field_round_trips_through_index_zero`.
    #[test]
    fn newtype_variant_field_round_trips_through_index_zero() {
        let mut registry = TypeRegistry::new();
        registry.register::<TestModifier>();
        registry.register::<TestInner>();
        registry.register::<bool>();
        registry.register::<f32>();
        let base_type_path = type_path_of::<TestModifier>(&registry);

        let modifier = TestModifier::Wrap(TestInner {
            flag: false,
            amount: 1.5,
        });
        let patch = component_to_bsn_patch(&modifier, &registry);
        let (mut ast, patches_entity) = one_patch_ast(patch);

        let read = get_bsn_field(&ast, patches_entity, &base_type_path, "0.flag");
        assert!(matches!(read, Some(BsnValue::Bool(false))));

        set_bsn_field(
            &mut ast,
            patches_entity,
            &base_type_path,
            "0.flag",
            BsnValue::Bool(true),
            &registry,
        );
        let read_back = get_bsn_field(&ast, patches_entity, &base_type_path, "0.flag");
        assert!(matches!(read_back, Some(BsnValue::Bool(true))));
    }

    // A reflect-derived struct with a list field, mirroring the `TestList`
    // pattern from the JSN-path test suite.
    #[derive(Component, Reflect, Default, Clone)]
    #[reflect(Default)]
    struct TestList {
        items: Vec<f32>,
    }

    /// Reads a list element via `items[1]` bracket syntax, matching the JSON
    /// layer's `get_field_bracket_index_reads_list_element`.
    #[test]
    fn get_field_bracket_index_reads_list_element() {
        let mut registry = TypeRegistry::new();
        registry.register::<TestList>();
        registry.register::<Vec<f32>>();
        registry.register::<f32>();
        let base_type_path = type_path_of::<TestList>(&registry);

        let list = TestList {
            items: vec![10.0, 20.0, 30.0],
        };
        let patch = component_to_bsn_patch(&list, &registry);
        let (ast, patches_entity) = one_patch_ast(patch);

        let result = get_bsn_field(&ast, patches_entity, &base_type_path, "items[1]");
        assert!(matches!(result, Some(BsnValue::Float(f)) if (f - 20.0).abs() < f64::EPSILON));
    }

    /// A struct with a map field, whose entries are read and written via
    /// `field[key]` bracket-key syntax (the shape the inspector emits for
    /// map-valued components like custom properties).
    #[derive(Component, Reflect, Default, Clone)]
    #[reflect(Default)]
    struct TestMap {
        props: std::collections::HashMap<String, f32>,
    }

    #[test]
    fn bracket_key_reads_and_writes_map_entry() {
        let mut registry = TypeRegistry::new();
        registry.register::<TestMap>();
        registry.register::<std::collections::HashMap<String, f32>>();
        registry.register::<String>();
        registry.register::<f32>();
        let base_type_path = type_path_of::<TestMap>(&registry);

        let mut props = std::collections::HashMap::new();
        props.insert("hp".to_string(), 10.0_f32);
        let map = TestMap { props };
        let patch = component_to_bsn_patch(&map, &registry);
        let (mut ast, patches_entity) = one_patch_ast(patch);

        let read = get_bsn_field(&ast, patches_entity, &base_type_path, "props[hp]");
        assert!(matches!(read, Some(BsnValue::Float(f)) if (f - 10.0).abs() < f64::EPSILON));

        set_bsn_field(
            &mut ast,
            patches_entity,
            &base_type_path,
            "props[hp]",
            BsnValue::Float(25.0),
            &registry,
        );
        let read_back = get_bsn_field(&ast, patches_entity, &base_type_path, "props[hp]");
        assert!(matches!(read_back, Some(BsnValue::Float(f)) if (f - 25.0).abs() < f64::EPSILON));
    }
}

/// Value-level reflection tests: applying BSN patches that carry enum-variant
/// values (including maps of enums) back onto concrete components.
#[cfg(test)]
mod apply_value_tests {
    use super::*;
    use crate::component_to_bsn_patch;
    use bevy::reflect::Reflect;
    use std::collections::HashMap;

    #[derive(Reflect, Clone, PartialEq, Debug, Default)]
    #[reflect(Default)]
    enum Prop {
        Number(f32),
        Flag(bool),
        #[default]
        Empty,
    }

    #[derive(Component, Reflect, Default, Clone, PartialEq, Debug)]
    #[reflect(Component, Default)]
    struct EnumFieldHolder {
        prop: Prop,
    }

    #[derive(Component, Reflect, Default, Clone, PartialEq, Debug)]
    #[reflect(Component, Default)]
    struct PropMapHolder {
        props: HashMap<String, Prop>,
    }

    fn base_world() -> World {
        let mut world = World::new();
        let registry = AppTypeRegistry::default();
        {
            let mut w = registry.write();
            w.register::<f32>();
            w.register::<bool>();
            w.register::<String>();
            w.register::<Prop>();
            w.register::<EnumFieldHolder>();
            w.register::<PropMapHolder>();
            w.register::<HashMap<String, Prop>>();
        }
        world.insert_resource(registry);
        world.insert_resource(SceneBsnAst::default());
        world
    }

    /// Emit a component to a BSN patch, apply it onto a fresh entity, and
    /// return that entity so the caller can read the reconstructed component.
    fn round_trip_patch(world: &mut World, patch: BsnPatch) -> Entity {
        let patches_entity = world
            .resource_mut::<SceneBsnAst>()
            .create_entity_node(vec![patch]);
        let entity = world.spawn(AstNodeRef { patches_entity }).id();
        world
            .resource_mut::<SceneBsnAst>()
            .link(entity, patches_entity);
        apply_ast_to_ecs(world, entity);
        entity
    }

    fn placed_world() -> World {
        let world = base_world();
        {
            let registry = world.resource::<AppTypeRegistry>().clone();
            let mut registry = registry.write();
            registry.register::<Transform>();
            registry.register::<Visibility>();
        }
        world
    }

    fn type_patch<T: bevy::reflect::TypePath>(variant: Option<&str>) -> BsnPatch {
        let path = T::type_path();
        BsnPatch::Type(match variant {
            Some(variant) => format!("{path}::{variant}"),
            None => path.to_string(),
        })
    }

    #[test]
    fn a_placed_entity_saved_without_visibility_inherits_it() {
        let mut world = placed_world();
        let entity = round_trip_patch(&mut world, type_patch::<Transform>(None));
        assert_eq!(
            world.get::<Visibility>(entity),
            Some(&Visibility::Inherited)
        );
    }

    #[test]
    fn an_authored_visibility_is_kept() {
        let mut world = placed_world();
        let patches_entity = world.resource_mut::<SceneBsnAst>().create_entity_node(vec![
            type_patch::<Transform>(None),
            type_patch::<Visibility>(Some("Hidden")),
        ]);
        let entity = world.spawn(AstNodeRef { patches_entity }).id();
        world
            .resource_mut::<SceneBsnAst>()
            .link(entity, patches_entity);
        apply_ast_to_ecs(&mut world, entity);
        assert_eq!(world.get::<Visibility>(entity), Some(&Visibility::Hidden));
    }

    #[test]
    fn an_entity_with_no_transform_gets_no_visibility() {
        let mut world = placed_world();
        let entity = round_trip_patch(&mut world, BsnPatch::Name("loose".into()));
        assert_eq!(world.get::<Visibility>(entity), None);
    }

    #[test]
    fn enum_typed_field_data_variant_round_trips_through_apply() {
        let mut world = base_world();

        let patch = {
            let registry = world.resource::<AppTypeRegistry>().read();
            component_to_bsn_patch(
                &EnumFieldHolder {
                    prop: Prop::Number(7.0),
                },
                &registry,
            )
        };
        let entity = round_trip_patch(&mut world, patch);

        let holder = world
            .get::<EnumFieldHolder>(entity)
            .expect("holder applied");
        assert_eq!(holder.prop, Prop::Number(7.0));
    }

    #[test]
    fn map_of_enum_round_trips_through_apply() {
        let mut world = base_world();

        let mut props = HashMap::new();
        props.insert("hp".to_string(), Prop::Number(7.0));
        props.insert("alive".to_string(), Prop::Flag(true));

        let patch = {
            let registry = world.resource::<AppTypeRegistry>().read();
            component_to_bsn_patch(&PropMapHolder { props }, &registry)
        };
        let entity = round_trip_patch(&mut world, patch);

        let holder = world.get::<PropMapHolder>(entity).expect("holder applied");
        assert_eq!(holder.props.get("hp"), Some(&Prop::Number(7.0)));
        assert_eq!(holder.props.get("alive"), Some(&Prop::Flag(true)));
    }
}
