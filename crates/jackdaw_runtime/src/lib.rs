//! Load a scene authored in the editor, in a game that does not have the
//! editor.
//!
//! A game adds [`JackdawPlugin`], points a [`JackdawSceneRoot`] at a `.bsn`
//! file, and the scene's entities spawn under that root: transforms, brushes,
//! lights, cameras, UI canvases, glTF instances, and, under the features
//! below, terrain, colliders and a baked navmesh.
//!
//! ```ignore
//! App::new()
//!     .add_plugins((DefaultPlugins, jackdaw_runtime::JackdawPlugin))
//!     .add_systems(Startup, |mut commands: Commands, assets: Res<AssetServer>| {
//!         commands.spawn(JackdawSceneRoot(assets.load("scene.bsn")));
//!     })
//!     .run();
//! ```
//!
//! # What a game provides
//!
//! - **An asset folder**, as `AssetPlugin` was configured with: the `assets/`
//!   beside the executable unless the game said otherwise. Terrain sidecars
//!   and the catalog are read from it directly rather than through the asset
//!   server. Add [`JackdawPlugin`] *after* `DefaultPlugins` so it can see how
//!   `AssetPlugin` was configured. [`JackdawCatalogPath`] overrides the
//!   location for a game that keeps its project elsewhere.
//! - **[`JackdawAssetSourcePlugin`], for a project exported to the binary
//!   form**, added *before* `DefaultPlugins`: it registers the default asset
//!   source so a `.bsn` path handed to the asset server reads the `.bsb` twin
//!   when that is the form on disk. An asset source can only be registered
//!   before `AssetPlugin`, which is why this half is its own plugin.
//! - **A camera.** Scenes usually carry one. A game that spawns its own can
//!   mark it `TerrainViewer` so terrain lays its detail around the camera
//!   the player looks through rather than a UI overlay.
//!
//! No registration call, manifest or export step: the editor and the game
//! read the same files with the same code.
//!
//! # What it reads
//!
//! - `<scene>.bsn`: the scene, its entities and their components, plus inline
//!   `#Name` assets.
//! - Every `.bsn` under the asset folder that holds a registered asset type,
//!   loaded at startup into [`JackdawCatalog`] under the path it sits at, and
//!   under the `@Name` a reference written before paths spells. `catalog.bsn`
//!   is read after them for the entries that have no file of their own.
//! - `<scene>.terrain-<n>.jdterrain`: one terrain's heights, control map,
//!   colors and material slots, named by the `Terrain` component's `data_path`
//!   relative to the scene. Read under the `terrain` feature.
//! - `<scene>.jdnav`: the navmesh baked for that scene. Read under the
//!   `navmesh` feature onto the scene root as a `JackdawNavmesh`.
//!
//! # Features
//!
//! - `render` (default): draw what the scene authored. A build without it does
//!   not compile, because `jackdaw_scene_types` registers its types through
//!   its own `render` feature.
//! - `terrain`: draw the authored terrain. Implies `render` and `navmesh`.
//! - `navmesh`: load the baked navmesh without drawing anything. A server that
//!   validates moves is `render` plus `navmesh` and no `terrain`, which leaves
//!   out the mesher, the splat material and the texture loads.
//! - `animation`: play the animation sets a scene authored, binding each to
//!   the skeleton spawned under it. Off by default: a game with no rigs links
//!   neither Bevy's animation support nor its glTF loader.
//! - `pie`: play-in-editor, streaming this world to a running editor.

use std::any::TypeId;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use bevy::asset::{AssetLoader, LoadContext, ReflectAsset, UntypedHandle, io::Reader};
use bevy::ecs::reflect::AppTypeRegistry;
use bevy::prelude::*;
use bevy::reflect::TypeRegistry;
#[cfg(feature = "render")]
use bevy::world_serialization::{WorldAsset, WorldAssetRoot};
use jackdaw_bsn::{
    BsnApplyAssets, BsnPatch, BsnSceneAssets, BsnValue, SceneBsnAst, apply_component_patch,
    bsn_value_to_reflect, load_bsn_assets, parse_bsn_text,
};

pub use jackdaw_scene_types::{
    Brush, BrushFaceData, CustomProperties, DetailPresser, EditorCategory, EditorDescription,
    EditorHidden, EditorPreview, GltfSource, HIDDEN_IN_GAME_TYPE_PATH, HiddenInGame,
    NAVMESH_EXCLUDE_TYPE_PATH, NavmeshExclude, PropertyValue, ScatterGroup, ScatterInstance,
    SkipSerialization,
};

#[cfg(feature = "pie")]
mod game_query;
#[cfg(feature = "pie")]
mod pie;
#[cfg(feature = "pie")]
mod pie_audio;
#[cfg(feature = "pie")]
mod pie_frames;
#[cfg(feature = "pie")]
mod pie_windowless;
#[cfg(feature = "pie")]
mod served_scene;
#[cfg(feature = "pie")]
pub use pie_windowless::{maybe_windowless, windowless_requested};

/// Returns the plugin group unchanged. A build without the `pie` feature
/// never runs inside the editor's viewport, so it always opens its window.
#[cfg(not(feature = "pie"))]
pub fn maybe_windowless(plugins: impl bevy::app::PluginGroup) -> bevy::app::PluginGroupBuilder {
    plugins.build()
}

/// False in a build without the `pie` feature.
#[cfg(not(feature = "pie"))]
pub fn windowless_requested() -> bool {
    false
}

pub mod frame_work;
#[cfg(feature = "render")]
mod live_levels;
#[cfg(feature = "render")]
mod lod;
pub mod node_structure;
pub mod node_sync;
pub mod play_overlay;
#[cfg(feature = "render")]
pub use live_levels::{
    AwaitingModelSettings, LiveLevelProgress, LiveLevelSettings, LiveLevels, LiveLevelsPlugin,
    LodPart, LodPartLevel, ModelPlacement, drawn_ranges, is_level_of, is_lod_level,
    model_placement,
};
#[cfg(feature = "render")]
pub use lod::{
    ForcedLod, LodPlugin, LodQuality, LodSwitches, LodView, level_shows, lod_distance, lod_ranges,
};
#[cfg(feature = "render")]
mod material_overrides;
#[cfg(feature = "render")]
pub use material_overrides::{
    MaterialOverridesPlugin, ModelMaterial, dress_model, dress_part, material_of_reference,
    overrides_reaching,
};

#[cfg(feature = "terrain")]
mod terrain;
#[cfg(feature = "terrain")]
pub use jackdaw_terrain::render::{DetailPressers, DetailSettings, DetailViewer};
#[cfg(feature = "terrain")]
pub use terrain::{TerrainHeights, TerrainViewer};

#[cfg(feature = "tilemap")]
mod tilemap;
#[cfg(feature = "tilemap")]
pub use jackdaw_tileset::chunk::TilemapChunkOf;
#[cfg(feature = "tilemap")]
pub use tilemap::{TilemapChunkCollision, TilemapCollision, TilemapSidecarMissing};

#[cfg(feature = "navmesh")]
mod navmesh;
#[cfg(feature = "navmesh")]
pub use navmesh::JackdawNavmesh;

mod fallback_camera;
pub use fallback_camera::FallbackCamera2d;

/// Marks what the runtime spawns for itself, such as the fallback camera and
/// the pixel canvas helpers: never saved and never taken for the game's own
/// camera.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct RuntimeOnly;

/// Where pixel canvases expand, so cameras are retargeted after it.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct CanvasExpansionSystems;
mod hidden_in_game;
#[cfg(feature = "render")]
mod pixel_canvas;
#[cfg(feature = "render")]
pub use pixel_canvas::{
    CANVAS_ORDER, CanvasCursor, PixelCanvasExpanded, PixelCanvasHelper, PixelCanvasPlugin,
};
#[cfg(feature = "render")]
mod sampling;
#[cfg(feature = "render")]
pub mod texture_import;
#[cfg(feature = "render")]
pub use sampling::{
    GAME_SETTINGS_FILE, SAMPLING_KEY, Sampling, default_image_sampler, game_settings_file,
    image_plugin,
};
mod twin;
pub use twin::{DocumentTwinReader, JackdawAssetSourcePlugin, with_document_twins};

mod schema_cli;
pub use schema_cli::{
    SCHEMA_FLAG, extract_schema_and_exit_if_requested, extract_schema_from_world,
    extract_schema_json, schema_extraction_requested,
};

pub mod prelude {
    #[cfg(feature = "navmesh")]
    pub use crate::JackdawNavmesh;
    pub use crate::{
        DetailPresser, EditorCategory, EditorDescription, EditorHidden, EditorPreview,
        JackdawAssetSourcePlugin, JackdawCatalog, JackdawCatalogPath, JackdawPlugin,
        JackdawSceneMember, JackdawSceneReady, JackdawSceneRoot, JackdawSceneSpawnFailed,
        JackdawSceneSpawned, SceneRefused, SkipSerialization,
    };
    #[cfg(feature = "terrain")]
    pub use crate::{DetailPressers, DetailSettings, DetailViewer, TerrainViewer};
}

/// Marks the transform trees of entities spawned into a freed entity index as changed, which
/// Bevy's static transform optimization can miss, leaving the entity with a stale `GlobalTransform`.
pub fn propagate_into_reused_indices(app: &mut App) {
    if app.world().contains_resource::<ReusedIndexTracking>() {
        return;
    }
    app.init_resource::<ReusedIndexTracking>().add_systems(
        PostUpdate,
        mark_reused_index_trees.before(bevy::transform::TransformSystems::Propagate),
    );
}

/// Entities whose parent link was removed in the previous frame, checked again for reuse in case
/// their index was taken after that frame's check.
#[derive(Resource, Default)]
struct ReusedIndexTracking {
    previous: Vec<Entity>,
}

fn mark_reused_index_trees(
    mut removed: RemovedComponents<ChildOf>,
    mut tracking: ResMut<ReusedIndexTracking>,
    mut marked: Local<bevy::ecs::entity::EntityHashSet>,
    entities: &bevy::ecs::entity::Entities,
    parents: Query<&ChildOf>,
    mut trees: Query<&mut bevy::transform::components::TransformTreeChanged>,
) {
    let current: Vec<Entity> = removed.read().collect();
    marked.clear();
    for freed in tracking.previous.iter().chain(&current) {
        let mut next = entities.resolve_from_index(freed.index());
        if next == *freed {
            continue;
        }
        while marked.insert(next) {
            let Ok(mut tree) = trees.get_mut(next) else {
                break;
            };
            tree.set_changed();
            let Ok(child_of) = parents.get(next) else {
                break;
            };
            next = child_of.parent();
        }
    }
    tracking.previous = current;
}

pub struct JackdawPlugin;

impl Plugin for JackdawPlugin {
    fn build(&self, app: &mut App) {
        // The editor asks for this binary's reflected types by launching
        // it with `--jackdaw-extract-schema`. The dump waits for the rest of
        // the app to finish building, where the game's events and functions get
        // registered, and exits before `App::run` opens a window.
        schema_cli::extract_schema_and_exit_if_requested(app);

        // Sidecars and the catalog are read from the filesystem rather than
        // through the asset server, so the folder Bevy reads assets from is
        // recovered from the `AssetPlugin` this app added. It is only
        // readable while the app is being built, so it is captured here.
        app.insert_resource(AssetFolder(asset_folder(app)));

        propagate_into_reused_indices(app);

        #[cfg(feature = "render")]
        texture_import::register_texture_import_processor(app);

        // Registers every scene type for reflection and installs
        // `MeshRebuildPlugin` (which embeds the bundled grid texture
        // used as the brush fallback material).
        app.add_plugins(jackdaw_scene_types::SceneTypesPlugin {
            runtime_mesh_rebuild: true,
        });

        app.add_plugins(jackdaw_prefab::PrefabTypesPlugin);

        // The whole plugin, unlike the editor's slim registration: a game has
        // no preview mode to gate evaluation behind.
        app.add_plugins(jackdaw_bind::JackdawBindPlugin);

        // `bevy_ui_widgets` supplies neither the reflected defaults a load
        // rebuilds markers from nor the observers a click goes through.
        app.add_plugins(jackdaw_widgets_runtime::AuthoredWidgetPlugin);

        // Neither crate can name the other's half of a text binding, so this
        // is where the two meet: where a string binding writes, and which half
        // runs first.
        app.insert_resource(jackdaw_bind::ValueTextTarget(jackdaw_bind::BindPath::new(
            jackdaw_widgets_runtime::text_value_write_path(),
        )));
        app.configure_sets(
            PostUpdate,
            jackdaw_widgets_runtime::AuthoredTextSystems.after(jackdaw_bind::BindEvaluationSystems),
        );
        // The same edge for the derived `Node` values, or a bound progress bar
        // is always a frame behind the number beside it.
        app.configure_sets(
            PostUpdate,
            jackdaw_widgets_runtime::AuthoredNodeSystems.after(jackdaw_bind::BindEvaluationSystems),
        );
        // And for the chrome a bound list or choice is drawn from.
        app.configure_sets(
            PostUpdate,
            jackdaw_widgets_runtime::AuthoredChromeSystems
                .after(jackdaw_bind::BindEvaluationSystems),
        );

        let scene_loader = JackdawSceneLoader::default();
        #[cfg(feature = "pie")]
        app.insert_resource(LeaveParseToSpawn(scene_loader.leave_parse_to_spawn.clone()));
        app.init_asset::<JackdawScene>()
            .register_asset_loader(scene_loader)
            .init_resource::<JackdawCatalog>();

        app.add_systems(Startup, load_asset_files);
        app.add_systems(Update, drop_unspawned_documents);
        app.add_systems(
            Update,
            (
                clear_modified_scene_roots,
                spawn_loaded_scenes,
                cleanup_orphaned_scene_members,
            )
                .chain(),
        );
        app.add_observer(respawn_reinserted_root);
        app.add_observer(hidden_in_game::hide_on_add);
        app.add_observer(fallback_camera::yield_to_game_camera)
            .add_observer(fallback_camera::leave_with_last_2d_scene);

        #[cfg(feature = "render")]
        app.add_plugins((
            MaterialTextureFormatPlugin,
            jackdaw_surface::LayeredSurfacePlugin,
            jackdaw_surface::FoliagePlugin,
            jackdaw_surface::WaterPlugin,
            jackdaw_surface::EnvironmentPlugin,
            jackdaw_surface::ReflectionProbePlugin,
            jackdaw_surface::ShadowViewCleanupPlugin,
            MaterialOverridesPlugin,
            LodPlugin,
            PixelCanvasPlugin,
        ));

        // Game code may add a model to an entity long after the scene it lives
        // in was loaded, and such a source resolves exactly as an authored one.
        #[cfg(feature = "render")]
        app.add_systems(
            Update,
            (
                attach_inserted_gltf_sources,
                attach_models_left_by_lod_groups,
                attach_awaited_models,
            )
                .chain()
                .after(spawn_loaded_scenes),
        );

        #[cfg(feature = "terrain")]
        app.add_plugins(terrain::plugin);

        #[cfg(feature = "tilemap")]
        app.add_plugins(tilemap::plugin);

        // Registers the authored animation types as well as playing them, so
        // a set survives a load in the same build that runs it.
        #[cfg(feature = "animation")]
        app.add_plugins(jackdaw_animation_runtime::AnimationRuntimePlugin);

        // When `JACKDAW_PIE` is set, open the ipc-channel link to the editor
        // and attach the PIE stream / control systems. A connect failure logs
        // and leaves the runtime untouched.
        #[cfg(feature = "pie")]
        if let Some(cfg) = pie::pie_config() {
            match jackdaw_pie_protocol::connect(&cfg.server) {
                Ok(transport) => pie::attach_pie(app, transport),
                Err(err) => bevy::log::error!("PIE connect failed: {err}"),
            }
        }
    }
}

/// Project-wide asset catalog. Maps the references found in scene files to
/// loaded `UntypedHandle`s: the assets-relative path of an asset file, and the
/// `@Name` the same asset was spelled by before references were paths.
///
/// Populated at startup by a walk of the asset root (mirrors
/// `FileAssetReader::get_base_path()`) and then of `catalog.bsn`. To read from
/// a different location, insert a [`JackdawCatalogPath`] resource before
/// [`JackdawPlugin`] is built.
#[derive(Resource, Default)]
pub struct JackdawCatalog {
    handles: HashMap<String, UntypedHandle>,
    files: HashMap<String, UntypedHandle>,
}

impl JackdawCatalog {
    /// Look up a catalog handle by the reference a document spells it as: the
    /// path of the file holding it, or its `@Name`.
    pub fn get(&self, name: &str) -> Option<&UntypedHandle> {
        self.handles.get(name).or_else(|| self.files.get(name))
    }

    /// Number of references the catalog answers to.
    pub fn len(&self) -> usize {
        self.handles.len() + self.files.len()
    }

    /// True when no catalog has been loaded.
    pub fn is_empty(&self) -> bool {
        self.handles.is_empty() && self.files.is_empty()
    }
}

/// Optional override for where the project's assets are read from. Insert this
/// resource before [`JackdawPlugin`] to name an explicit `catalog.bsn`; its
/// directory is the root the walk covers.
#[derive(Resource, Clone, Debug)]
pub struct JackdawCatalogPath(pub PathBuf);

/// A loaded scene, kept as the file's own form of the document plus the origin
/// metadata the spawn loop needs. A [`SceneBsnAst`] owns a private [`World`] and
/// cannot be cloned, so only the first spawn can use the loader's reading, and any
/// other reads the source again.
#[derive(Asset, TypePath)]
pub struct JackdawScene {
    source: SceneSource,
    /// The document the loader read from `source`, which the first spawn takes
    /// instead of reading it again. A further spawn reads `source`. Asset trait
    /// bounds need `Sync` and only the main thread touches this, so the lock is
    /// never contended. Dropped unused after [`PARSED_SCENE_KEPT_FOR`]: a large
    /// document costs far more than its source, and a preloaded scene may never
    /// spawn.
    parsed: std::sync::Mutex<Option<SceneBsnAst>>,
    /// When the loader read `parsed`.
    parsed_at: std::time::Instant,
    parent_path: PathBuf,
    /// Source file stem (`starter` from `zones/starter.bsn`), captured at
    /// load time. Used to give the spawned scene root a readable `Name` so
    /// the scene root shows the scene name instead of an entity id.
    /// `None` when the asset was built without a source path.
    stem: Option<String>,
}

/// A scene's document in the form its file holds it.
enum SceneSource {
    Text(String),
    Binary(Vec<u8>),
}

impl JackdawScene {
    /// The document the loader parsed, for the first spawn to use.
    fn take_parsed(&self) -> Option<SceneBsnAst> {
        self.parsed.lock().ok()?.take()
    }

    /// Drop a parsed document no spawn took in time. A spawn after this reads
    /// `source`.
    fn drop_parsed_older_than(&self, age: std::time::Duration) {
        if self.parsed_at.elapsed() >= age
            && let Ok(mut parsed) = self.parsed.lock()
        {
            *parsed = None;
        }
    }

    /// Build a scene asset directly from in-memory `.bsn` text.
    /// Used by integration tests that drive scene-load codepaths
    /// without a real `.bsn` file on disk.
    pub fn new(bsn: String, parent_path: PathBuf) -> Self {
        Self::with_stem(bsn, parent_path, None)
    }

    /// Like [`JackdawScene::new`] but with an explicit source file stem, so
    /// tests can exercise the root-naming path without a real `.bsn` file.
    pub fn with_stem(bsn: String, parent_path: PathBuf, stem: Option<String>) -> Self {
        Self {
            source: SceneSource::Text(bsn),
            parsed: std::sync::Mutex::new(None),
            parsed_at: std::time::Instant::now(),
            parent_path,
            stem,
        }
    }

    /// The document to spawn: what the loader already read, if it read one and a
    /// spawn has not taken it, and otherwise a fresh reading of the source.
    fn document(&self) -> Result<SceneBsnAst, String> {
        if let Some(parsed) = self.take_parsed() {
            return Ok(parsed);
        }
        let (bytes, extension) = match &self.source {
            SceneSource::Text(text) => (text.as_bytes(), "bsn"),
            SceneSource::Binary(bytes) => (bytes.as_slice(), "bsb"),
        };
        let stem = self.stem.as_deref().filter(|stem| !stem.is_empty());
        let path = self
            .parent_path
            .join(format!("{}.{extension}", stem.unwrap_or("scene")));
        jackdaw_bsn::document_from_bytes(bytes, &path)
            .map(|document| document.ast)
            .map_err(|err| err.to_string())
    }
}

/// Scene entities spawn as children of this root.
///
/// Requires `Transform` and `Visibility` so the hierarchy has a
/// propagation backbone (otherwise every child would have
/// `GlobalTransform`/`InheritedVisibility` but no upstream
/// chain, triggering Bevy B0004 warnings and silently breaking
/// rendering). Callers can spawn `JackdawSceneRoot(handle)` by
/// itself; Bevy fills in the requires.
///
/// Inserting it again on a spawned root respawns the scene, as restarting a level does.
#[derive(Component, Deref)]
#[require(Transform, Visibility, SceneInstanceMembers)]
pub struct JackdawSceneRoot(pub Handle<JackdawScene>);

/// Associates a top-level spawned entity with its scene instance independently
/// from the ECS hierarchy.
///
/// UI canvases must remain ECS roots for Bevy layout, so [`ChildOf`] cannot be
/// used as their ownership relation.
///
/// A loaded scene's roots are not children of the entity carrying
/// [`JackdawSceneRoot`], so a `jackdaw_bind::BindContext` put on the handle
/// entity is inherited by nothing. Mark the document's root with a component of
/// the game's own and insert the context on that entity once the scene has
/// spawned.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct JackdawSceneMember {
    /// The [`JackdawSceneRoot`] that owns this entity.
    pub root: Entity,
}

#[derive(Component, Default)]
struct SceneInstanceMembers(Vec<Entity>);

/// Marks a root whose spawn pass has run, whether it spawned or was refused.
#[derive(Component)]
struct SceneSpawned;

/// Marks a [`JackdawSceneRoot`] whose scene has spawned, until a reload takes
/// the scene down to spawn it again.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct JackdawSceneReady;

/// Triggered on a [`JackdawSceneRoot`] each time its scene has spawned, from a
/// file or from the document the editor serves under Play, with the scene's
/// authored entities already in the world. It fires in `Update` before
/// `GlobalTransform` propagates, so read `Transform`, and models and sidecars
/// such as terrain and tilemaps finish loading after it.
#[derive(EntityEvent, Clone, Copy, Debug, PartialEq, Eq)]
pub struct JackdawSceneSpawned {
    pub entity: Entity,
}

/// Triggered on a [`JackdawSceneRoot`] when its scene was refused, alongside
/// [`SceneRefused`].
#[derive(EntityEvent, Clone, Debug, PartialEq, Eq)]
pub struct JackdawSceneSpawnFailed {
    pub entity: Entity,
    /// Why the scene was refused.
    pub error: String,
}

/// Marks a scene root spawned from the document the editor served under Play
/// rather than from its file, so a change to the file does not respawn it: the
/// document already reaches the game through live sync.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServedScene;

/// Marks a scene root the loader would not spawn.
///
/// A refused scene and a scene that held nothing both leave the root with no
/// children, and this tells the two apart; the reason is in the log. It
/// describes one load attempt, and the next load of a corrected file removes
/// it.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct SceneRefused;

/// How long a parsed document waits for a spawn to take it.
const PARSED_SCENE_KEPT_FOR: std::time::Duration = std::time::Duration::from_secs(30);

/// Drop the parsed documents of loaded scenes nothing has spawned.
fn drop_unspawned_documents(
    scenes: Res<Assets<JackdawScene>>,
    mut next_check: Local<Option<std::time::Instant>>,
) {
    let now = std::time::Instant::now();
    if next_check.is_some_and(|next| now < next) {
        return;
    }
    *next_check = Some(now + std::time::Duration::from_secs(5));
    for (_, scene) in scenes.iter() {
        scene.drop_parsed_older_than(PARSED_SCENE_KEPT_FOR);
    }
}

#[derive(TypePath, Default)]
struct JackdawSceneLoader {
    /// Set when a link to the editor comes up. A game under Play spawns the
    /// editor's document rather than this file, so reading it, by parsing text or
    /// decoding binary, is left to a spawn, which only happens if the editor sends
    /// the game to the file.
    leave_parse_to_spawn: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// The switch that makes [`JackdawSceneLoader`] leave its parse to the spawn.
#[cfg(feature = "pie")]
#[derive(Resource)]
pub(crate) struct LeaveParseToSpawn(pub(crate) std::sync::Arc<std::sync::atomic::AtomicBool>);

impl AssetLoader for JackdawSceneLoader {
    type Asset = JackdawScene;
    type Settings = ();
    type Error = JackdawLoadError;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &Self::Settings,
        load_context: &mut LoadContext<'_>,
    ) -> Result<Self::Asset, Self::Error> {
        let mut bytes = Vec::new();
        reader
            .read_to_end(&mut bytes)
            .await
            .map_err(|e| JackdawLoadError::Io(e.to_string()))?;

        // Read here, off the main thread, so a malformed scene fails with a clear
        // error and the first spawn can take the result.
        let parsed = if self
            .leave_parse_to_spawn
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            None
        } else {
            let document = jackdaw_bsn::document_from_bytes(&bytes, load_context.path().path())
                .map_err(|e| JackdawLoadError::Parse(e.to_string()))?;
            // A document naming a component the engine does not have would load as
            // a scene missing part of itself, so the load fails here by name.
            jackdaw_bsn::reject_retired_ui_components(&document.ast)
                .map_err(|e| JackdawLoadError::RetiredComponents(e.to_string()))?;
            Some(document.ast)
        };

        let source = if jackdaw_bsn::is_binary(&bytes) {
            SceneSource::Binary(bytes)
        } else {
            SceneSource::Text(
                String::from_utf8(bytes).map_err(|e| JackdawLoadError::Parse(e.to_string()))?,
            )
        };

        let source_path = load_context.path().path();
        let parent_path = source_path.parent().unwrap_or(Path::new("")).to_owned();
        let stem = source_path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned());

        Ok(JackdawScene {
            source,
            parsed: std::sync::Mutex::new(parsed),
            parsed_at: std::time::Instant::now(),
            parent_path,
            stem,
        })
    }

    fn extensions(&self) -> &[&str] {
        &["bsn", "bsb"]
    }
}

#[derive(Debug, thiserror::Error)]
pub enum JackdawLoadError {
    #[error("IO error: {0}")]
    Io(String),
    #[error("Parse error: {0}")]
    Parse(String),
    /// The document names components the engine does not have, so loading it
    /// would hand the game a scene missing part of itself.
    #[error("{0}")]
    RetiredComponents(String),
}

/// On `JackdawScene` change, despawn the previously-spawned
/// children and clear `SceneSpawned` so the next
/// `spawn_loaded_scenes` tick re-instantiates from the new
/// asset content. Pair with Bevy's `file_watcher` feature to get
/// hot reload of `assets/scene.bsn` in the standalone game binary.
fn clear_modified_scene_roots(
    mut events: bevy::ecs::message::MessageReader<bevy::asset::AssetEvent<JackdawScene>>,
    roots: Query<
        (Entity, &JackdawSceneRoot, &SceneInstanceMembers),
        (With<SceneSpawned>, Without<ServedScene>),
    >,
    mut commands: Commands,
) {
    use bevy::asset::AssetEvent;

    let modified: Vec<bevy::asset::AssetId<JackdawScene>> = events
        .read()
        .filter_map(|event| match event {
            AssetEvent::Modified { id } | AssetEvent::LoadedWithDependencies { id } => Some(*id),
            _ => None,
        })
        .collect();
    if modified.is_empty() {
        return;
    }

    for (root_entity, root, members) in &roots {
        if !modified.contains(&root.0.id()) {
            continue;
        }
        for &member in &members.0 {
            commands.entity(member).despawn();
        }
        commands
            .entity(root_entity)
            .remove::<(SceneSpawned, JackdawSceneReady)>()
            .insert(SceneInstanceMembers::default());
    }
}

/// A spawned root inserted again, as a game restarting a level does, drops what
/// it spawned and spawns on the next pass, whether it was served or read from
/// its file.
fn respawn_reinserted_root(
    insert: On<Insert<JackdawSceneRoot>>,
    roots: Query<&SceneInstanceMembers, With<SceneSpawned>>,
    mut commands: Commands,
) {
    let Ok(members) = roots.get(insert.entity) else {
        return;
    };
    for &member in &members.0 {
        commands.entity(member).try_despawn();
    }
    commands
        .entity(insert.entity)
        .remove::<(SceneSpawned, JackdawSceneReady, ServedScene)>()
        .insert(SceneInstanceMembers::default());
}

/// Why the asset server gave up on a scene, when it has. A load still in
/// progress answers `None`.
fn scene_load_failure(world: &World, handle: &Handle<JackdawScene>) -> Option<String> {
    match world.get_resource::<AssetServer>()?.get_load_state(handle) {
        Some(bevy::asset::LoadState::Failed(err)) => Some(err.to_string()),
        _ => None,
    }
}

fn cleanup_orphaned_scene_members(
    members: Query<(Entity, &JackdawSceneMember)>,
    roots: Query<(), With<JackdawSceneRoot>>,
    mut commands: Commands,
) {
    for (entity, member) in &members {
        if roots.get(member.root).is_err() {
            commands.entity(entity).despawn();
        }
    }
}

pub(crate) fn spawn_loaded_scenes(
    world: &mut World,
    scene_roots: &mut QueryState<(Entity, &JackdawSceneRoot), Without<SceneSpawned>>,
) {
    let to_spawn: Vec<(Entity, Handle<JackdawScene>)> = scene_roots
        .iter(world)
        .map(|(e, root)| (e, root.0.clone()))
        .collect();

    #[cfg(feature = "pie")]
    served_scene::begin_pass(world);

    let mut outcomes = Vec::new();
    for (root_entity, handle) in to_spawn {
        // The reload path removes `SceneSpawned` when the document changes, so
        // the previous attempt's verdict does not carry over.
        if world.get::<SceneRefused>(root_entity).is_some() {
            world.entity_mut(root_entity).remove::<SceneRefused>();
        }

        #[cfg(feature = "pie")]
        match served_scene::gate(world, root_entity, &handle) {
            served_scene::Gate::File => {}
            served_scene::Gate::Hold => continue,
            served_scene::Gate::Document {
                document,
                dir,
                stem,
            } => {
                world.entity_mut(root_entity).insert(ServedScene);
                outcomes.push(spawn_scene_document(
                    world,
                    root_entity,
                    *document,
                    Path::new(&dir),
                    Some(stem),
                ));
                continue;
            }
        }

        let loaded = {
            let scenes = world.resource::<Assets<JackdawScene>>();
            scenes.get(&handle).map(|scene| {
                (
                    scene.document(),
                    scene.parent_path.clone(),
                    scene.stem.clone(),
                )
            })
        };
        let Some((document, parent_path, stem)) = loaded else {
            // A document the asset loader refuses never reaches the gates
            // below, so the root would otherwise sit empty with nothing to say
            // why.
            if let Some(err) = scene_load_failure(world, &handle) {
                warn!("Cannot spawn scene: {err}");
                outcomes.push(refuse_scene(world, root_entity, err));
            }
            continue;
        };
        outcomes.push(spawn_scene_document(
            world,
            root_entity,
            document,
            &parent_path,
            stem,
        ));
    }

    #[cfg(feature = "pie")]
    served_scene::end_pass(world);

    // Observers run once every root has spawned, so one despawning another root
    // cannot pull it out from under the pass.
    for outcome in outcomes {
        match outcome {
            SpawnOutcome::Spawned(entity) => {
                if world.get_entity(entity).is_ok() {
                    world.trigger(JackdawSceneSpawned { entity });
                    world.flush();
                }
            }
            SpawnOutcome::Refused(entity, error) => {
                if world.get_entity(entity).is_ok() {
                    world.trigger(JackdawSceneSpawnFailed { entity, error });
                    world.flush();
                }
            }
        }
    }
}

/// What a spawn attempt did with a root, reported to observers after the pass.
enum SpawnOutcome {
    Spawned(Entity),
    Refused(Entity, String),
}

/// Whether a scene root has yet to spawn, for any reason: its file is loading,
/// or it is waiting on the editor's document.
pub(crate) fn scene_root_awaiting_spawn(world: &mut World) -> bool {
    world
        .query_filtered::<(), (With<JackdawSceneRoot>, Without<SceneSpawned>)>()
        .iter(world)
        .next()
        .is_some()
}

/// Spawn a document under `root_entity`, whichever source it came from.
/// `parent_path` is the folder it counts as being in, relative to the asset
/// folder, and `stem` the name it goes by. One that could not be read leaves
/// the root marked [`SceneRefused`].
fn spawn_scene_document(
    world: &mut World,
    root_entity: Entity,
    document: Result<SceneBsnAst, String>,
    parent_path: &Path,
    stem: Option<String>,
) -> SpawnOutcome {
    let mut ast = match document {
        Ok(ast) => ast,
        Err(err) => {
            warn!("Cannot read scene: {err}");
            return refuse_scene(world, root_entity, err);
        }
    };

    // A served document's assets loaded when its answer arrived, and the handles
    // made then are the ones later definitions write into.
    if world.get::<ServedScene>(root_entity).is_some() {
        let registry = world.resource::<AppTypeRegistry>().clone();
        let reg = registry.read();
        let roots: Vec<Entity> = ast
            .roots
            .iter()
            .copied()
            .filter(|&root| !is_asset_root(&ast, root, &reg))
            .collect();
        ast.roots = roots;
    }

    // Names this scene in anything the prefab pass has to refuse, so a game
    // loading several at once can tell which one degraded.
    let scene_name = match stem.as_deref().filter(|s| !s.is_empty()) {
        Some(stem) => parent_path
            .join(format!("{stem}.bsn"))
            .display()
            .to_string(),
        None => "a scene built in memory".to_string(),
    };
    let (ast, expanded) = resolve_prefab_references(world, ast, &scene_name, parent_path);

    // Spawning is the one place every route meets, including in-memory
    // text through `JackdawScene::new`, and it reads the resolved document
    // because a prefab base can hand retired vocabulary to an instance
    // whose own file never names it.
    if let Err(err) = jackdaw_bsn::reject_retired_ui_components(&ast) {
        warn!("Cannot spawn scene '{scene_name}': {err}");
        return refuse_scene(world, root_entity, format!("{scene_name}: {err}"));
    }

    let members = spawn_scene_entities(world, root_entity, &ast, parent_path, &expanded);
    debug!("Spawned scene '{scene_name}'");
    #[cfg(feature = "pie")]
    if world.get::<ServedScene>(root_entity).is_some() {
        info!(
            "PIE: spawned the served scene '{scene_name}', first shown in streamed frame {}",
            pie_frames::first_frame_showing_now(world)
        );
    }
    world
        .entity_mut(root_entity)
        .insert(SceneInstanceMembers(members));

    // A bake is saved under the scene's own name, which is known here.
    #[cfg(feature = "navmesh")]
    navmesh::attach_navmesh(world, root_entity, parent_path, stem.as_deref());

    // Give the container root a readable name from the scene's file
    // stem so the scene root shows the scene name instead of an
    // entity id. Never overwrite an author-supplied name, and never
    // insert an empty one.
    if world.get::<Name>(root_entity).is_none()
        && let Some(stem) = stem.filter(|s| !s.is_empty())
    {
        world.entity_mut(root_entity).insert(Name::new(stem));
    }

    // Tag the container so the editor's outliner classifies it as a scene
    // root and shows the scene icon. The tag streams in the snapshot.
    if world
        .get::<jackdaw_scene_types::SceneRootTag>(root_entity)
        .is_none()
    {
        world
            .entity_mut(root_entity)
            .insert(jackdaw_scene_types::SceneRootTag);
    }

    world
        .entity_mut(root_entity)
        .insert((SceneSpawned, JackdawSceneReady));
    SpawnOutcome::Spawned(root_entity)
}

fn refuse_scene(world: &mut World, root_entity: Entity, error: String) -> SpawnOutcome {
    world
        .entity_mut(root_entity)
        .remove::<JackdawSceneReady>()
        .insert((SceneSpawned, SceneRefused));
    SpawnOutcome::Refused(root_entity, error)
}

/// Materialize the prefab instances a scene document names.
///
/// A scene stores an instance as an `IsA` pointing at another document plus the
/// fields that differ from what it inherits; this turns that reference into the
/// entities it stands for before anything spawns.
///
/// Fail-soft: a scene whose references cannot be followed spawns as authored,
/// with the reason and the scene named. A game follows references only inside
/// its own asset root, since a reference is an instruction to open whatever it
/// names and a scene file is content a player can replace.
///
/// Also returns the prefab files the instances really inherited from, so
/// sidecars resolve against the document that wrote them.
fn resolve_prefab_references(
    world: &World,
    mut ast: SceneBsnAst,
    scene_name: &str,
    scene_dir: &Path,
) -> (SceneBsnAst, HashSet<PathBuf>) {
    if ast
        .entities_with_component(jackdaw_prefab::ISA_TYPE)
        .is_empty()
    {
        return (ast, HashSet::new());
    }
    let Some(assets_root) = assets_root(world) else {
        warn!(
            "Scene '{scene_name}' references a prefab but no asset root was found; \
             spawning it as authored"
        );
        return (ast, HashSet::new());
    };
    let assets_root = jackdaw_prefab::normalize_path(&assets_root);
    let document_dir = jackdaw_prefab::normalize_path(&assets_root.join(scene_dir));
    jackdaw_prefab::absolutize_isa_sources(&mut ast, &assets_root, &document_dir);

    let sources = match read_prefab_sources(world, &ast, &assets_root, scene_name) {
        Ok(sources) => sources,
        Err(outside) => {
            warn!(
                "Scene '{scene_name}' references the prefab {} from outside the asset root {}; \
                 refusing to read it, and spawning the scene as authored",
                outside.display(),
                assets_root.display()
            );
            return (ast, HashSet::new());
        }
    };
    let get_prefab = |path: &Path| sources.get(path);
    match jackdaw_prefab::resolve_scene(&ast, &get_prefab) {
        Ok(resolved) => (resolved, sources.into_keys().collect()),
        Err(err) => {
            warn!(
                "Prefab resolution failed for scene '{scene_name}': {err}; spawning it as authored"
            );
            (ast, HashSet::new())
        }
    }
}

/// Reads every prefab document `ast` reaches, directly or through another
/// prefab, keyed by the file each one came from.
///
/// Sources are normalized to real paths first, so a loop between two prefabs
/// ends here. A source outside `assets_root` returns `Err(source)` before that
/// file is opened, checked as it comes off the queue so a prefab reached
/// through another is checked too. Under Play, the unsaved text the editor sent
/// for a prefab stands in for its file.
fn read_prefab_sources(
    world: &World,
    ast: &SceneBsnAst,
    assets_root: &Path,
    scene_name: &str,
) -> Result<HashMap<PathBuf, SceneBsnAst>, PathBuf> {
    let mut documents: HashMap<PathBuf, SceneBsnAst> = HashMap::new();
    let mut pending = isa_sources(ast);
    while let Some(path) = pending.pop() {
        if documents.contains_key(&path) {
            continue;
        }
        if !path.starts_with(assets_root) {
            return Err(path);
        }
        if let Some(document) = play_overlay::overlaid_prefab(world, &path, assets_root) {
            pending.extend(isa_sources(&document));
            documents.insert(path, document);
            continue;
        }
        let file = jackdaw_bsn::existing_form(&path).unwrap_or_else(|| path.clone());
        match jackdaw_prefab::read_prefab_document(&file, assets_root) {
            Ok(document) => {
                pending.extend(isa_sources(&document));
                documents.insert(path, document);
            }
            Err(err) => warn!(
                "Scene '{scene_name}': failed to read prefab {}: {err}",
                path.display()
            ),
        }
    }
    Ok(documents)
}

/// The sources every `IsA` in `ast` names, meaningful only once the document
/// has been through `absolutize_isa_sources`.
fn isa_sources(ast: &SceneBsnAst) -> Vec<PathBuf> {
    ast.entities_with_component(jackdaw_prefab::ISA_TYPE)
        .into_iter()
        .filter_map(|node| jackdaw_prefab::read_isa_source(ast, node))
        .collect()
}

/// Spawn a scene document's entities under `root_entity`.
///
/// Embedded named-asset roots load into their `Assets<T>` stores first (so
/// `#Name`/`@Name` references resolve), then entity roots spawn parent-first
/// by walking `roots` and each node's `Children` relation.
fn spawn_scene_entities(
    world: &mut World,
    root_entity: Entity,
    ast: &SceneBsnAst,
    parent_path: &Path,
    expanded: &HashSet<PathBuf>,
) -> Vec<Entity> {
    let registry = world.resource::<AppTypeRegistry>().clone();

    #[cfg(feature = "render")]
    let _preloaded_textures = preload_textures(world, ast);

    // Embedded assets keyed as both `#Name` (scene-inline) and `@Name`
    // (catalog spelling), merged with the project catalog under every
    // reference it answers to. Kept in `BsnSceneAssets` so
    // `apply_component_patch` resolves reference strings.
    let mut local_assets = load_embedded_assets(world, ast, &registry);
    {
        let catalog = world.resource::<JackdawCatalog>();
        let entries: Vec<(String, UntypedHandle)> = catalog
            .handles
            .iter()
            .chain(catalog.files.iter())
            .map(|(name, handle)| (name.clone(), handle.clone()))
            .collect();
        for (name, handle) in entries {
            local_assets.entry(name).or_insert(handle);
        }
    }
    // Under the editor's link, live sync can name an asset of any scene the
    // game has spawned, so a later scene adds to the map rather than replacing
    // it. The scene spawning now wins a name both spell.
    let keep_earlier = world.contains_resource::<node_sync::SceneNodeIndex>();
    let mut scene_assets = world
        .remove_resource::<BsnSceneAssets>()
        .filter(|_| keep_earlier)
        .map(|assets| assets.0)
        .unwrap_or_default();
    for (name, handle) in &local_assets {
        scene_assets.insert(name.clone(), handle.clone());
    }
    world.insert_resource(BsnSceneAssets(scene_assets));

    spawn_document_nodes(world, root_entity, None, ast, parent_path, expanded)
}

/// Spawn `ast`'s entity roots parent-first, under `under` or at the top of the scene
/// `root_entity`, along with what each entity reads beyond the document. Returns the
/// entity of each root. The assets it names must be loaded already.
pub(crate) fn spawn_document_nodes(
    world: &mut World,
    root_entity: Entity,
    under: Option<Entity>,
    ast: &SceneBsnAst,
    parent_path: &Path,
    expanded: &HashSet<PathBuf>,
) -> Vec<Entity> {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let mut spawned: Vec<Entity> = Vec::new();
    let mut members: Vec<Entity> = Vec::new();
    for root in ast.roots.clone() {
        let is_asset = {
            let reg = registry.read();
            is_asset_root(ast, root, &reg)
        };
        if is_asset {
            continue;
        }
        if let Some(member) = spawn_node(
            world,
            ast,
            root,
            under.unwrap_or(root_entity),
            root_entity,
            under.is_none(),
            &registry,
            &mut spawned,
        ) {
            members.push(member);
        }
    }

    #[cfg(feature = "render")]
    {
        let assets_dir = assets_root(world);
        let asset_server = world.resource::<AssetServer>().clone();
        let gltf_entities: Vec<(Entity, jackdaw_scene_types::GltfSource)> = spawned
            .iter()
            .filter_map(|&e| {
                world
                    .get::<jackdaw_scene_types::GltfSource>(e)
                    .map(|source| (e, source.clone()))
            })
            .collect();
        for (entity, source) in gltf_entities {
            match live_levels::model_placement(world, entity) {
                live_levels::ModelPlacement::Levels => {}
                live_levels::ModelPlacement::Waiting => {
                    world
                        .entity_mut(entity)
                        .insert(live_levels::AwaitingModelSettings);
                }
                live_levels::ModelPlacement::Instance => {
                    let root = world_asset_root(
                        &asset_server,
                        world.get_resource(),
                        &source,
                        assets_dir.as_deref(),
                    );
                    world.entity_mut(entity).insert(root);
                }
            }
        }
    }
    // Sidecars are named relative to the document that wrote them, the scene
    // or a prefab, which is known here.
    #[cfg(any(feature = "terrain", feature = "tilemap"))]
    if let Some(dirs) = sidecar_dirs(world, root_entity, &spawned, parent_path, expanded) {
        #[cfg(feature = "terrain")]
        terrain::attach_sidecars(world, &dirs);
        #[cfg(feature = "tilemap")]
        tilemap::attach_sidecars(world, &dirs);
    }

    #[cfg(not(any(feature = "terrain", feature = "tilemap")))]
    let _ = (parent_path, expanded);

    fallback_camera::one_camera_per_window_order(world, &spawned);
    fallback_camera::spawn_for_2d_scene(world, &spawned);
    members
}

/// Where a spawned terrain or tilemap finds its sidecar.
#[cfg(any(feature = "terrain", feature = "tilemap"))]
pub(crate) struct SidecarDir {
    entity: Entity,
    /// The folder its `data_path` names its file against.
    dir: PathBuf,
    /// The folder that path names an unsaved copy against, under Play.
    copies: Option<PathBuf>,
}

/// The folders each spawned terrain or tilemap under `scene_root` names its sidecar
/// against: the prefab it inherits from when that prefab really expanded, else the
/// scene's.
#[cfg(any(feature = "terrain", feature = "tilemap"))]
fn sidecar_dirs(
    world: &World,
    scene_root: Entity,
    spawned: &[Entity],
    parent_path: &Path,
    expanded: &HashSet<PathBuf>,
) -> Option<Vec<SidecarDir>> {
    let has_sidecar = |entity: Entity| {
        world.get::<jackdaw_scene_types::Terrain>(entity).is_some()
            || world.get::<jackdaw_scene_types::Tilemap>(entity).is_some()
    };
    if !spawned.iter().any(|&entity| has_sidecar(entity)) {
        return None;
    }
    let Some(root) = assets_root(world) else {
        warn!("no asset root found; terrain and tilemap sidecars cannot be located");
        return None;
    };
    let scene_dir = root.join(parent_path);
    let inherited = |source: &Path| expanded.contains(&jackdaw_prefab::normalize_path(source));
    let dirs = (spawned
        .iter()
        .copied()
        .filter(|&entity| has_sidecar(entity)))
    .map(|entity| {
        let dir = match jackdaw_prefab::owning_source(world, entity, inherited) {
            Some(source) => jackdaw_prefab::source_path(source, &root, &scene_dir)
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default(),
            None => scene_dir.clone(),
        };
        let copies = play_overlay::overlaid_sidecar_dir(world, scene_root, &root, &dir);
        SidecarDir {
            entity,
            dir,
            copies,
        }
    })
    .collect();
    Some(dirs)
}

/// The glTF scene an authored [`GltfSource`] names, as the handle the
/// world-asset spawner instantiates.
///
/// The path is read the way the editor reads it, from the assets root rather
/// than from beside the scene file, so a prefab stored in a subdirectory shows
/// the same model in a built game that it showed while it was authored.
///
/// [`GltfSource`]: jackdaw_scene_types::GltfSource
#[cfg(feature = "render")]
fn world_asset_root(
    asset_server: &AssetServer,
    imports: Option<&jackdaw_scene_types::model_import::ModelLodIndex>,
    source: &jackdaw_scene_types::GltfSource,
    assets_dir: Option<&Path>,
) -> WorldAssetRoot {
    let path = jackdaw_scene_types::to_asset_path(&source.path, assets_dir);
    let scene: Handle<WorldAsset> = jackdaw_scene_types::render_assets::load_model(
        asset_server,
        imports,
        format!("{path}#Scene{}", source.scene_index),
    );
    WorldAssetRoot(scene)
}

/// Give a [`GltfSource`] inserted by game code the same `WorldAssetRoot` a
/// scene-authored one gets at spawn.
///
/// Scene loading attaches the handle as it spawns, so this finds only sources
/// that arrived some other way; re-inserting an equal handle would make the
/// world-asset spawner despawn and rebuild the instance, so an entity that
/// already points at the same glTF scene is left alone.
///
/// [`GltfSource`]: jackdaw_scene_types::GltfSource
#[cfg(feature = "render")]
fn attach_inserted_gltf_sources(
    added: Query<Entity, Added<jackdaw_scene_types::GltfSource>>,
    mut commands: Commands,
) {
    for entity in &added {
        commands.queue(move |world: &mut World| attach_model(world, entity));
    }
}

/// Bring on the models of children a LOD group no longer keeps as levels:
/// those past its last level after a change, and all of them once the group is
/// gone.
#[cfg(feature = "render")]
fn attach_models_left_by_lod_groups(
    groups: Query<
        (&jackdaw_scene_types::LodGroup, &Children),
        Changed<jackdaw_scene_types::LodGroup>,
    >,
    mut removed: RemovedComponents<jackdaw_scene_types::LodGroup>,
    mut unleveled: RemovedComponents<jackdaw_scene_types::model_import::ModelLevels>,
    children_of: Query<&Children>,
    unplaced: Query<
        (),
        (
            With<jackdaw_scene_types::GltfSource>,
            Without<WorldAssetRoot>,
        ),
    >,
    mut commands: Commands,
) {
    let past_last_level = groups
        .iter()
        .flat_map(|(group, children)| children.iter().skip(group.levels.len()));
    let ungrouped: Vec<Entity> = removed
        .read()
        .flat_map(|group| {
            let levels = children_of
                .get(group)
                .into_iter()
                .flat_map(RelationshipTarget::iter);
            std::iter::once(group).chain(levels)
        })
        .chain(unleveled.read())
        .collect();
    for model in past_last_level.chain(ungrouped) {
        if unplaced.contains(model) {
            commands.queue(move |world: &mut World| attach_model(world, model));
        }
    }
}

/// Give the models that waited for their import settings an instance, now
/// the settings are read, unless they draw live levels instead.
#[cfg(feature = "render")]
fn attach_awaited_models(
    awaiting: Query<
        (Entity, &jackdaw_scene_types::GltfSource),
        With<live_levels::AwaitingModelSettings>,
    >,
    index: Res<jackdaw_scene_types::model_import::ModelLodIndex>,
    mut commands: Commands,
) {
    for (entity, source) in &awaiting {
        if !index.is_known(&jackdaw_scene_types::model_parts::source_path(source)) {
            continue;
        }
        commands
            .entity(entity)
            .remove::<live_levels::AwaitingModelSettings>();
        commands.queue(move |world: &mut World| attach_model(world, entity));
    }
}

/// Give `entity` its model's instance unless it draws live levels, or mark it
/// to wait while its model's import settings are read.
///
/// An entity that already points at the same glTF scene is left alone:
/// re-inserting an equal handle would make the world-asset spawner despawn and
/// rebuild the instance.
#[cfg(feature = "render")]
fn attach_model(world: &mut World, entity: Entity) {
    let Some(source) = world
        .get::<jackdaw_scene_types::GltfSource>(entity)
        .cloned()
    else {
        return;
    };
    match live_levels::model_placement(world, entity) {
        live_levels::ModelPlacement::Levels => {}
        live_levels::ModelPlacement::Waiting => {
            world
                .entity_mut(entity)
                .insert(live_levels::AwaitingModelSettings);
        }
        live_levels::ModelPlacement::Instance => {
            let assets_dir = assets_root(world);
            let root = world_asset_root(
                world.resource::<AssetServer>(),
                world.get_resource(),
                &source,
                assets_dir.as_deref(),
            );
            let mut entity = world.entity_mut(entity);
            if entity
                .get::<WorldAssetRoot>()
                .is_none_or(|current| current.0 != root.0)
            {
                entity.insert(root);
            }
        }
    }
}

/// Spawn one document node and its subtree.
///
/// `Transform` and `Visibility` are pulled into a single `world.spawn` along
/// with a `GlobalTransform`/`InheritedVisibility` computed from the parent's
/// already-final values, so the entity reaches its structural state in one
/// archetype move. `On<Insert<T>>` observers for the remaining components then
/// see correct globals. Children are spawned parent-first via recursion.
///
/// Limitation: component fields of type `Entity` that reference another node
/// in the same scene are not remapped to the spawned entity. No built-in
/// component uses such a field today; a cross-entity reference feature must add
/// a post-spawn pass mapping document node order to spawned entities.
fn spawn_node(
    world: &mut World,
    ast: &SceneBsnAst,
    node: Entity,
    parent_entity: Entity,
    scene_root: Entity,
    is_document_root: bool,
    registry: &AppTypeRegistry,
    spawned: &mut Vec<Entity>,
) -> Option<Entity> {
    let patches = ast.get_patches(node).map(|p| p.0.clone())?;
    if patches.is_empty() {
        // A document with no content parses to a single empty root; skip it
        // rather than spawn a phantom entity.
        return None;
    }

    let mut name: Option<String> = None;
    let mut children: Vec<Entity> = Vec::new();
    let mut transform = Transform::default();
    let mut visibility = Visibility::default();
    let mut deferred: Vec<BsnPatch> = Vec::new();
    let mut is_ui_root = false;

    {
        let reg = registry.read();
        for &pe in &patches {
            let Some(patch) = ast.get_patch(pe) else {
                continue;
            };
            match patch {
                BsnPatch::Name(n) => name = Some(n.clone()),
                BsnPatch::Children(kids) => children = kids.clone(),
                BsnPatch::Base(_) | BsnPatch::Template(_, _) => {}
                BsnPatch::Type(_) | BsnPatch::Struct(_) | BsnPatch::TupleStruct(_) => {
                    let Some(type_path) = patch_type_path(patch) else {
                        continue;
                    };
                    match resolve_component_type_id(&reg, type_path) {
                        Some(id) if id == TypeId::of::<Transform>() => {
                            if let Some(t) = convert_component::<Transform>(patch, &reg) {
                                transform = t;
                            }
                        }
                        Some(id) if id == TypeId::of::<Visibility>() => {
                            if let Some(v) = convert_component::<Visibility>(patch, &reg) {
                                visibility = v;
                            }
                        }
                        Some(id) if id == TypeId::of::<jackdaw_scene_types::UiSceneRoot>() => {
                            is_ui_root = true;
                            deferred.push(patch.clone());
                        }
                        _ => deferred.push(patch.clone()),
                    }
                }
            }
        }
    }

    // GT / IV from the parent's already-final values + local overrides.
    // A UI scene root must be a real ECS root: Bevy's layout only lays out
    // `Node` trees that start at an unparented entity.
    let unparented_ui_root = is_document_root && is_ui_root;
    let parent_gt = if unparented_ui_root {
        GlobalTransform::IDENTITY
    } else {
        world
            .get::<GlobalTransform>(parent_entity)
            .copied()
            .unwrap_or(GlobalTransform::IDENTITY)
    };
    let computed_gt = parent_gt.mul_transform(transform);

    let parent_iv = if unparented_ui_root {
        InheritedVisibility::VISIBLE
    } else {
        world
            .get::<InheritedVisibility>(parent_entity)
            .copied()
            .unwrap_or(InheritedVisibility::VISIBLE)
    };
    let computed_iv = match visibility {
        Visibility::Hidden => InheritedVisibility::HIDDEN,
        Visibility::Visible => InheritedVisibility::VISIBLE,
        Visibility::Inherited => parent_iv,
    };

    // One archetype move for all structural state. `AuthoredWidget` rides
    // along: everything a scene document spawns is authored content.
    let entity = world
        .spawn((
            transform,
            visibility,
            computed_gt,
            computed_iv,
            jackdaw_widgets_runtime::AuthoredWidget,
        ))
        .id();
    if !unparented_ui_root {
        world.entity_mut(entity).insert(ChildOf(parent_entity));
    }
    if is_document_root {
        world
            .entity_mut(entity)
            .insert(JackdawSceneMember { root: scene_root });
    }
    spawned.push(entity);

    if let Some(name) = name {
        world.entity_mut(entity).insert(Name::new(name));
    }

    // User components on top. `On<Insert<T>>` fires here with
    // GlobalTransform / InheritedVisibility already correct. `SceneNodeId`
    // rides through this path as a normal registered tuple-struct component.
    for patch in &deferred {
        apply_component_patch(world, entity, patch);
    }

    for child in children {
        spawn_node(
            world, ast, child, entity, scene_root, false, registry, spawned,
        );
    }

    Some(entity)
}

/// The `BsnValue` form of a component patch (`Type`/`Struct`/`TupleStruct`),
/// or `None` for the relational/name patches that carry no component value.
fn patch_to_bsn_value(patch: &BsnPatch) -> Option<BsnValue> {
    match patch {
        BsnPatch::Type(tp) => Some(BsnValue::Type(tp.clone())),
        BsnPatch::Struct(data) => Some(BsnValue::Struct(data.clone())),
        BsnPatch::TupleStruct(data) => Some(BsnValue::TupleStruct(data.clone())),
        _ => None,
    }
}

/// The authored type path of a component patch, which may be enum-variant
/// qualified (`Enum::Variant`).
fn patch_type_path(patch: &BsnPatch) -> Option<&str> {
    match patch {
        BsnPatch::Type(tp) => Some(tp),
        BsnPatch::Struct(data) => Some(&data.type_path),
        BsnPatch::TupleStruct(data) => Some(&data.type_path),
        _ => None,
    }
}

/// The registered component's `TypeId` for a patch type path, resolving an
/// enum-variant path (`Enum::Variant`) back to its base enum registration.
fn resolve_component_type_id(reg: &TypeRegistry, type_path: &str) -> Option<TypeId> {
    let registration = reg.get_with_type_path(type_path).or_else(|| {
        type_path
            .rfind("::")
            .and_then(|sep| reg.get_with_type_path(&type_path[..sep]))
    })?;
    Some(registration.type_id())
}

/// Convert a component patch to a concrete `T` via the BSN document layer.
/// `assets` is `None`: the structural components this is used for (`Transform`,
/// `Visibility`) carry no asset references.
fn convert_component<T: bevy::reflect::FromReflect>(
    patch: &BsnPatch,
    reg: &TypeRegistry,
) -> Option<T> {
    let value = patch_to_bsn_value(patch)?;
    let reflected = bsn_value_to_reflect(&value, TypeId::of::<T>(), reg, None)?;
    <T as bevy::reflect::FromReflect>::from_reflect(reflected.as_ref())
}

/// The asset type path and value carried by a document root's component patch.
/// Mirrors the private helper in `jackdaw_bsn::catalog`.
fn asset_value_from_root(ast: &SceneBsnAst, root: Entity) -> Option<(String, BsnValue)> {
    let patches = ast.get_patches(root)?;
    for &pe in &patches.0 {
        match ast.get_patch(pe)? {
            BsnPatch::Struct(data) => {
                return Some((data.type_path.clone(), BsnValue::Struct(data.clone())));
            }
            BsnPatch::TupleStruct(data) => {
                return Some((data.type_path.clone(), BsnValue::TupleStruct(data.clone())));
            }
            BsnPatch::Type(tp) => return Some((tp.clone(), BsnValue::Type(tp.clone()))),
            _ => {}
        }
    }
    None
}

/// Whether a document root is a named asset entry (its component patch resolves
/// to a registered `Asset` type). Scene loading routes these into `Assets<T>`
/// stores instead of spawning them as entities.
fn is_asset_root(ast: &SceneBsnAst, root: Entity, reg: &TypeRegistry) -> bool {
    asset_value_from_root(ast, root)
        .and_then(|(type_path, _)| reg.get_with_type_path(&type_path))
        .is_some_and(|registration| registration.data::<ReflectAsset>().is_some())
}

/// Load a scene's embedded named assets into their `Assets<T>` stores.
/// Returns a map of `#Name` and `@Name` reference strings to handles.
fn load_embedded_assets(
    world: &mut World,
    ast: &SceneBsnAst,
    registry: &AppTypeRegistry,
) -> HashMap<String, UntypedHandle> {
    let mut map: HashMap<String, UntypedHandle> = HashMap::new();
    let server = world.resource::<AssetServer>().clone();

    for root in ast.roots.clone() {
        let reg = registry.read();
        let Some((type_path, asset_value)) = asset_value_from_root(ast, root) else {
            continue;
        };
        let Some(registration) = reg.get_with_type_path(&type_path) else {
            warn!(
                "embedded asset type '{type_path}' is not registered in this app; \
                 entities referencing it will fall back to a default handle"
            );
            continue;
        };
        let Some(reflect_asset) = registration.data::<ReflectAsset>() else {
            continue;
        };
        let type_id = registration.type_id();
        let Some(name) = ast.get_name(root).map(str::to_owned) else {
            continue;
        };
        let assets_ctx = BsnApplyAssets {
            server: &server,
            local: None,
            unresolved: None,
        };
        let Some(value) = bsn_value_to_reflect(&asset_value, type_id, &reg, Some(&assets_ctx))
        else {
            continue;
        };
        let handle = reflect_asset.add(world, &*value);
        map.insert(format!("#{name}"), handle.clone());
        map.insert(format!("@{name}"), handle);
    }

    map
}

/// Every texture path the document binds to a material slot, and whether that
/// slot holds linear data.
#[cfg(feature = "render")]
fn collect_texture_slots(ast: &SceneBsnAst) -> Vec<(String, bool)> {
    use jackdaw_scene_types::render_assets::{is_file_reference, texture_slot};

    fn collect(data: &jackdaw_bsn::BsnStructData, slots: &mut Vec<(String, bool)>) {
        for field in &data.fields.0 {
            match &field.value {
                BsnValue::String(path) if is_file_reference(path) => {
                    if let Some(linear) = texture_slot(&field.name) {
                        slots.push((path.clone(), linear));
                    }
                }
                BsnValue::Struct(nested) => collect(nested, slots),
                _ => {}
            }
        }
    }

    let mut slots = Vec::new();
    let mut stack: Vec<Entity> = ast.roots.clone();
    while let Some(node) = stack.pop() {
        let Some(patches) = ast.get_patches(node) else {
            continue;
        };
        for &pe in &patches.0 {
            match ast.get_patch(pe) {
                Some(BsnPatch::Struct(data)) => collect(data, &mut slots),
                Some(BsnPatch::Children(kids)) => stack.extend(kids.iter().copied()),
                _ => {}
            }
        }
    }
    slots
}

/// Load the document's material textures with each slot's colour space before
/// the generic resolve reaches the same paths. The returned handles keep the
/// images alive until the materials hold their own.
#[cfg(feature = "render")]
fn preload_textures(world: &mut World, ast: &SceneBsnAst) -> Vec<UntypedHandle> {
    let asset_server = world.resource::<AssetServer>().clone();
    collect_texture_slots(ast)
        .into_iter()
        .map(|(path, linear)| {
            asset_server
                .load_builder()
                .with_settings(jackdaw_scene_types::render_assets::drawn_texture_settings(
                    linear,
                ))
                .load::<Image>(&path)
                .untyped()
        })
        .collect()
}

/// The `Unorm` twin of a 16-bit `Uint` texture format: same bytes per texel,
/// same channel order, but float-filterable where the `Uint` side is not.
///
/// Bevy decodes 16-bit grayscale PNGs as `R16Uint` and grayscale+alpha as
/// `Rg16Uint`. A `StandardMaterial` slot demands a filterable float sampler,
/// so binding either one fails the whole bind group.
#[cfg(feature = "render")]
fn filterable_twin(
    format: bevy::render::render_resource::TextureFormat,
) -> Option<bevy::render::render_resource::TextureFormat> {
    use bevy::render::render_resource::TextureFormat;
    match format {
        TextureFormat::R16Uint => Some(TextureFormat::R16Unorm),
        TextureFormat::Rg16Uint => Some(TextureFormat::Rg16Unorm),
        TextureFormat::Rgba16Uint => Some(TextureFormat::Rgba16Unorm),
        _ => None,
    }
}

/// The images a `StandardMaterial` binds, over the slots every build has.
#[cfg(feature = "render")]
fn material_texture_ids(
    material: &StandardMaterial,
) -> impl Iterator<Item = bevy::asset::AssetId<Image>> {
    [
        material.base_color_texture.as_ref(),
        material.emissive_texture.as_ref(),
        material.metallic_roughness_texture.as_ref(),
        material.normal_map_texture.as_ref(),
        material.occlusion_texture.as_ref(),
        material.depth_map.as_ref(),
    ]
    .into_iter()
    .flatten()
    .map(Handle::id)
}

/// Retags 16-bit `Uint` material textures as their filterable `Unorm`
/// twins.
///
/// The editor adds this plugin rather than keeping a copy of the retag, so a
/// pack of 16-bit maps renders the same in the editor and in a built game.
#[cfg(feature = "render")]
pub struct MaterialTextureFormatPlugin;

#[cfg(feature = "render")]
impl Plugin for MaterialTextureFormatPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            promote_material_texture_formats.after(bevy::asset::AssetEventSystems),
        );
    }
}

/// Retag every 16-bit `Uint` image a material binds as its `Unorm` twin.
///
/// Descriptor only: the texels already have the layout the twin declares. Runs
/// after the asset events are published and before the render world extracts.
/// Both event streams matter, since an image may decode long after the material
/// naming it, or the other way round.
#[cfg(feature = "render")]
fn promote_material_texture_formats(
    mut image_events: MessageReader<AssetEvent<Image>>,
    mut material_events: MessageReader<AssetEvent<StandardMaterial>>,
    materials: Res<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    asset_server: Res<AssetServer>,
) {
    use bevy::asset::AssetId;

    let touched: Vec<AssetId<Image>> = image_events
        .read()
        .filter_map(|event| match event {
            AssetEvent::Added { id }
            | AssetEvent::Modified { id }
            | AssetEvent::LoadedWithDependencies { id } => Some(*id),
            _ => None,
        })
        .collect();
    let materials_changed = material_events.read().any(|event| {
        matches!(
            event,
            AssetEvent::Added { .. } | AssetEvent::Modified { .. }
        )
    });
    if touched.is_empty() && !materials_changed {
        return;
    }

    let bound: HashSet<AssetId<Image>> = materials
        .iter()
        .flat_map(|(_, material)| material_texture_ids(material))
        .collect();
    let candidates: Vec<AssetId<Image>> = if materials_changed {
        bound.into_iter().collect()
    } else {
        touched
            .into_iter()
            .filter(|id| bound.contains(id))
            .collect()
    };

    for id in candidates {
        let Some(image) = images.get(id) else {
            continue;
        };
        let Some(twin) = filterable_twin(image.texture_descriptor.format) else {
            continue;
        };
        if image.data.is_none() {
            if let Some(path) = asset_server.get_path(id) {
                asset_server.reload(path.into_owned());
            }
            continue;
        }
        if let Some(mut image) = images.get_mut(id) {
            image.texture_descriptor.format = twin;
        }
    }
}

/// The file the project's remaining named assets are read from, under the
/// asset root.
const CATALOG_FILE: &str = "catalog.bsn";

/// Startup system: read the project's asset files into [`JackdawCatalog`].
///
/// Every `.bsn` under the asset root is sniffed for the type it holds, and one
/// that holds a registered asset is loaded under the path it sits at and,
/// while a project still spells references by name, under its stem. The
/// entries `catalog.bsn` holds are read after the files, so a file wins the
/// name it shares with one.
///
/// Honours [`JackdawCatalogPath`] if present; otherwise mirrors Bevy's
/// `FileAssetReader::get_base_path()` to find the asset root.
fn load_asset_files(world: &mut World) {
    let root = assets_root(world);
    let catalog_path = world
        .get_resource::<JackdawCatalogPath>()
        .map(|path| path.0.clone())
        .or_else(|| root.as_ref().map(|root| root.join(CATALOG_FILE)))
        .and_then(|path| jackdaw_bsn::existing_form(&path).or(Some(path)));

    if let Some(root) = root.clone() {
        load_walked_assets(world, &root, catalog_path.as_deref());
    }

    let Some(catalog_path) = catalog_path else {
        return;
    };
    if !catalog_path.is_file() {
        info!(
            "No catalog at {}, skipping catalog load",
            catalog_path.display()
        );
        return;
    }

    let text = match jackdaw_bsn::read_document_text(&catalog_path) {
        Ok(text) => text,
        Err(err) => {
            warn!("Failed to read catalog {}: {err}", catalog_path.display());
            return;
        }
    };

    #[cfg(feature = "render")]
    let _preloaded_textures = parse_bsn_text(&text)
        .ok()
        .map(|ast| preload_textures(world, &ast))
        .unwrap_or_default();

    match load_bsn_assets(world, &text) {
        Ok(entries) => {
            let count = entries.len();
            let mut catalog = world.resource_mut::<JackdawCatalog>();
            for entry in entries {
                // A file already holding the name wins over the inline entry.
                catalog
                    .handles
                    .entry(format!("@{}", entry.name))
                    .or_insert(entry.handle);
            }
            info!(
                "Loaded project catalog with {count} entries from {}",
                catalog_path.display()
            );
        }
        Err(err) => warn!("Failed to parse catalog {}: {err}", catalog_path.display()),
    }
}

/// Walk the asset files under `root` into [`JackdawCatalog`], skipping the
/// catalog file, which is read as a document of its own.
///
/// A file whose header names a type this app does not load is passed over on
/// the header alone; one with no header costs the parse that tells a file
/// holding an asset from one spawning a scene.
fn load_walked_assets(world: &mut World, root: &Path, catalog_path: Option<&Path>) {
    let began = std::time::Instant::now();
    let mut stems = jackdaw_bsn::StemIndex::default();
    let mut loaded: Vec<(String, String, UntypedHandle)> = Vec::new();
    let mut skipped = SkippedTypes::default();
    let mut binary_seen = false;
    let mut walked = 0usize;

    for path in jackdaw_bsn::walk_document_files(root) {
        if !jackdaw_bsn::is_document_path(&path) || Some(path.as_path()) == catalog_path {
            continue;
        }
        binary_seen |= jackdaw_bsn::is_binary_path(&path);
        let Some(key) = assets_relative_key(root, &jackdaw_bsn::text_twin(&path)) else {
            continue;
        };
        stems.insert(PathBuf::from(&key));
        walked += 1;
        let Some(handle) = load_asset_file(world, &path, &mut skipped) else {
            continue;
        };
        {
            let mut catalog = world.resource_mut::<JackdawCatalog>();
            catalog.files.insert(key.clone(), handle.clone());
            if let Some(written) = assets_relative_key(root, &path) {
                catalog.files.insert(written, handle.clone());
            }
        }
        loaded.push((jackdaw_bsn::path_stem(&path), key, handle));
    }

    let count = loaded.len();
    let mut ambiguous: Vec<String> = Vec::new();
    {
        let mut catalog = world.resource_mut::<JackdawCatalog>();
        for (stem, _, handle) in loaded {
            if stems.unique(&stem).is_some() {
                catalog.handles.insert(format!("@{stem}"), handle);
            } else if !ambiguous.contains(&stem) {
                ambiguous.push(stem);
            }
        }
    }
    for stem in ambiguous {
        if let Some((first, second)) = stems.shared(&stem) {
            warn!(
                "'{stem}' names both {} and {}; spell the one you mean as a path",
                first.display(),
                second.display()
            );
        }
    }

    skipped.report();
    debug!(
        "Walked {walked} documents under {} in {:?}",
        root.display(),
        began.elapsed()
    );
    if binary_seen && !world.contains_resource::<twin::DocumentTwins>() {
        warn!(
            "Documents under {} are in the binary form; add JackdawAssetSourcePlugin before DefaultPlugins so a .bsn reference loads its twin through the asset server",
            root.display()
        );
    }
    if count > 0 {
        info!("Loaded {count} asset files from {}", root.display());
    }
}

/// The types the walk passed over, so a project whose materials this app does
/// not render costs one line rather than one per file.
#[derive(Default)]
struct SkippedTypes {
    unregistered: BTreeMap<String, usize>,
    unreflected: BTreeMap<String, usize>,
    on_header: usize,
}

impl SkippedTypes {
    fn report(&self) {
        if self.on_header > 0 {
            warn!(
                "Took {} asset files at their header's word: a header naming a type this app does not load keeps the file out of the catalog, whatever its first root says",
                self.on_header
            );
        }
        if !self.unregistered.is_empty() {
            warn!(
                "Skipped {} asset files holding types this app has not registered: {}",
                self.unregistered.values().sum::<usize>(),
                summarize(&self.unregistered)
            );
        }
        if !self.unreflected.is_empty() {
            warn!(
                "Skipped {} asset files holding types this app registered without register_asset_reflect: {}",
                self.unreflected.values().sum::<usize>(),
                summarize(&self.unreflected)
            );
        }
    }
}

fn summarize(counts: &BTreeMap<String, usize>) -> String {
    counts
        .iter()
        .map(|(type_path, count)| format!("{type_path} ({count})"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Whether this app registered a type, and whether it registered it as an
/// asset. `None` for a type it has never heard of.
fn asset_registration(world: &World, type_path: &str) -> Option<bool> {
    let registry = world.resource::<AppTypeRegistry>().read();
    registry
        .get_with_type_path(type_path)
        .map(|registration| registration.data::<ReflectAsset>().is_some())
}

/// Whether this app loads `type_path` as an asset, noting a type it does not for
/// the walk's report. A registered non-asset is only worth noting when the file's
/// header claimed it held an asset.
fn loads_as_asset(
    world: &World,
    type_path: &str,
    has_header: bool,
    skipped: &mut SkippedTypes,
) -> bool {
    match asset_registration(world, type_path) {
        None => {
            *skipped
                .unregistered
                .entry(type_path.to_string())
                .or_default() += 1;
            false
        }
        Some(false) => {
            if has_header {
                *skipped
                    .unreflected
                    .entry(type_path.to_string())
                    .or_default() += 1;
            }
            false
        }
        Some(true) => true,
    }
}

/// Load the asset the file at `path` holds, or nothing when it holds a scene,
/// a prefab, or a type this app has not registered as an asset.
///
/// A file whose header names a type this app will not load is passed over on
/// the header alone, before it is parsed.
fn load_asset_file(
    world: &mut World,
    path: &Path,
    skipped: &mut SkippedTypes,
) -> Option<UntypedHandle> {
    let text = match jackdaw_bsn::read_document_text(path) {
        Ok(text) => text,
        Err(err) => {
            warn!("Failed to read {}: {err}", path.display());
            return None;
        }
    };
    let header = jackdaw_bsn::read_asset_header(&text);
    if header.as_deref() == Some(jackdaw_bsn::PREFAB_TYPE) {
        return None;
    }
    if let Some(header) = header.clone() {
        match asset_registration(world, &header) {
            None => {
                *skipped.unregistered.entry(header).or_default() += 1;
                skipped.on_header += 1;
                return None;
            }
            Some(false) => {
                *skipped.unreflected.entry(header).or_default() += 1;
                skipped.on_header += 1;
                return None;
            }
            Some(true) => {}
        }
    }
    // Most of the parse a large scene would cost is avoided here: a file whose
    // first root can only be a scene, or a type this app does not load, is done.
    match jackdaw_bsn::read_document_opening(&text) {
        jackdaw_bsn::DocumentOpening::Hierarchy => return None,
        jackdaw_bsn::DocumentOpening::Value(type_path)
            if !jackdaw_bsn::names_prefab_marker(&text)
                && !loads_as_asset(world, &type_path, header.is_some(), skipped) =>
        {
            return None;
        }
        _ => {}
    }
    let ast = match parse_bsn_text(&text) {
        Ok(ast) => ast,
        Err(err) => {
            warn!("Failed to parse {}: {err}", path.display());
            return None;
        }
    };
    let root = *ast.roots.first()?;
    if !ast.get_children_ast(root).is_empty()
        || ast
            .find_patch_by_type_path(root, jackdaw_bsn::PREFAB_TYPE)
            .is_some()
    {
        return None;
    }
    let type_path = jackdaw_bsn::root_type_path(&ast, root).or(header.clone())?;

    if !loads_as_asset(world, &type_path, header.is_some(), skipped) {
        return None;
    }
    if ast.roots.len() > 1 {
        warn!(
            "{} holds {} values; only the first answers to its path",
            path.display(),
            ast.roots.len()
        );
    }

    #[cfg(feature = "render")]
    let _preloaded_textures = preload_textures(world, &ast);

    jackdaw_bsn::load_asset_root(world, &ast, root)
}

/// Where a file sits under the asset root, as the reference a document spells
/// it by: forward slashes, whatever the platform's separator is.
fn assets_relative_key(root: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?;
    let mut key = String::new();
    for component in relative.components() {
        if !key.is_empty() {
            key.push('/');
        }
        key.push_str(component.as_os_str().to_str()?);
    }
    (!key.is_empty()).then_some(key)
}

/// The folder Bevy reads assets from, as this app's [`AssetPlugin`] was
/// configured. Captured when [`JackdawPlugin`] is built.
#[derive(Resource, Clone, Debug)]
struct AssetFolder(Option<PathBuf>);

/// The asset root every sidecar and catalog path is resolved against: the
/// directory [`JackdawCatalogPath`] points into when it is set, else the
/// folder the app's [`AssetPlugin`] reads from.
pub(crate) fn assets_root(world: &World) -> Option<PathBuf> {
    resolve_assets_root(
        world.get_resource::<JackdawCatalogPath>(),
        world.get_resource::<AssetFolder>(),
    )
}

/// [`assets_root`] over the two resources it reads, for systems that take them
/// as parameters rather than reaching into the world.
fn resolve_assets_root(
    catalog_path: Option<&JackdawCatalogPath>,
    asset_folder: Option<&AssetFolder>,
) -> Option<PathBuf> {
    if let Some(path) = catalog_path {
        return path.0.parent().map(ToOwned::to_owned);
    }
    asset_folder.and_then(|folder| folder.0.clone())
}

/// Where the app reads assets from: [`AssetPlugin::file_path`] resolved the
/// way `bevy::asset::io::file::FileAssetReader` resolves it, against
/// `BEVY_ASSET_ROOT`, `CARGO_MANIFEST_DIR`, or the executable's directory.
///
/// With no `AssetPlugin` added yet, the default folder stands in.
fn asset_folder(app: &App) -> Option<PathBuf> {
    let file_path = app
        .get_added_plugins::<AssetPlugin>()
        .first()
        .map_or_else(|| AssetPlugin::default().file_path, |p| p.file_path.clone());
    let base = asset_base(|key| std::env::var(key).ok(), std::env::current_exe().ok())?;
    Some(base.join(file_path))
}

/// The folder Bevy's file reader resolves an asset folder against:
/// `BEVY_ASSET_ROOT`, else `CARGO_MANIFEST_DIR`, else the executable's
/// directory. Play sets `BEVY_ASSET_ROOT`, `cargo run` sets
/// `CARGO_MANIFEST_DIR`, and a shipped game has its assets beside it.
pub(crate) fn asset_base(
    var: impl Fn(&str) -> Option<String>,
    executable: Option<PathBuf>,
) -> Option<PathBuf> {
    var("BEVY_ASSET_ROOT")
        .or_else(|| var("CARGO_MANIFEST_DIR"))
        .map(PathBuf::from)
        .or_else(|| executable?.parent().map(Path::to_path_buf))
}

#[cfg(test)]
mod asset_file_tests {
    use super::*;
    use bevy::app::App;
    use bevy::asset::{AssetApp, AssetPlugin};

    /// A prefab's header names a component, which no app loads as an asset. A
    /// prefab is read when something instances it, so the walk says nothing of it.
    #[test]
    fn a_prefab_file_is_not_reported_as_a_skipped_asset() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = dir.path().join("door.bsn");
        std::fs::write(
            &path,
            jackdaw_bsn::with_asset_header(
                jackdaw_bsn::PREFAB_TYPE,
                "#Door\njackdaw::prefab::components::Prefab\n",
            ),
        )
        .expect("a prefab");
        let mut app = runtime_app();
        app.add_plugins(jackdaw_prefab::PrefabTypesPlugin);
        let mut skipped = SkippedTypes::default();
        assert!(load_asset_file(app.world_mut(), &path, &mut skipped).is_none());
        assert!(skipped.unreflected.is_empty(), "{:?}", skipped.unreflected);
        assert!(skipped.unregistered.is_empty());
        assert_eq!(skipped.on_header, 0);
    }

    /// A game's own asset type, registered by the app rather than compiled
    /// into the runtime.
    #[derive(Asset, Reflect, Default)]
    #[reflect(Default)]
    struct Recipe {
        steps: u32,
    }

    fn runtime_app() -> App {
        let mut app = App::new();
        app.add_plugins((bevy::app::TaskPoolPlugin::default(), AssetPlugin::default()));
        app.init_asset::<Image>();
        app.init_asset::<StandardMaterial>();
        app.register_asset_reflect::<Image>();
        app.register_asset_reflect::<StandardMaterial>();
        app.init_resource::<JackdawCatalog>();
        app
    }

    const GRASS: &str =
        "#grass\nbevy_pbr::pbr_material::StandardMaterial {\n    perceptual_roughness: 0.25,\n}\n";

    fn write(root: &Path, relative: &str, text: &str) {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().expect("a parent directory")).expect("dir");
        std::fs::write(path, text).expect("write");
    }

    #[test]
    fn a_missing_assets_directory_is_not_an_error() {
        let mut app = runtime_app();
        let tmp = tempfile::tempdir().expect("tempdir");
        load_walked_assets(app.world_mut(), &tmp.path().join("gone"), None);
        assert!(app.world().resource::<JackdawCatalog>().is_empty());
    }

    #[test]
    fn an_asset_file_in_any_folder_answers_to_its_path() {
        let mut app = runtime_app();
        let tmp = tempfile::tempdir().expect("tempdir");
        write(tmp.path(), "content/props/grass.material.bsn", GRASS);
        write(tmp.path(), "content/props/notes.txt", "ignored");

        load_walked_assets(app.world_mut(), tmp.path(), None);

        let catalog = app.world().resource::<JackdawCatalog>();
        assert!(
            catalog.get("content/props/grass.material.bsn").is_some(),
            "a material outside the materials folder is still the project's"
        );
    }

    #[test]
    fn an_asset_file_answers_to_the_name_its_stem_gives_it() {
        let mut app = runtime_app();
        let tmp = tempfile::tempdir().expect("tempdir");
        write(tmp.path(), "materials/grass.material.bsn", GRASS);

        load_walked_assets(app.world_mut(), tmp.path(), None);

        let catalog = app.world().resource::<JackdawCatalog>();
        assert_eq!(
            catalog
                .get("materials/grass.material.bsn")
                .map(UntypedHandle::id),
            catalog.get("@grass").map(UntypedHandle::id),
            "a scene saved with the path reaches the same material the name did"
        );
    }

    #[test]
    fn two_files_of_one_stem_answer_by_path_and_neither_by_name() {
        let mut app = runtime_app();
        let tmp = tempfile::tempdir().expect("tempdir");
        write(tmp.path(), "materials/grass.material.bsn", GRASS);
        write(tmp.path(), "content/props/grass.bsn", GRASS);

        load_walked_assets(app.world_mut(), tmp.path(), None);

        let catalog = app.world().resource::<JackdawCatalog>();
        assert!(catalog.get("materials/grass.material.bsn").is_some());
        assert!(catalog.get("content/props/grass.bsn").is_some());
        assert!(
            catalog.get("@grass").is_none(),
            "an ambiguous name stands for neither file"
        );
    }

    #[test]
    fn an_asset_type_the_game_registered_is_loaded_into_its_store() {
        let mut app = runtime_app();
        app.init_asset::<Recipe>();
        app.register_asset_reflect::<Recipe>();
        let tmp = tempfile::tempdir().expect("tempdir");
        let type_path = <Recipe as TypePath>::type_path();
        write(
            tmp.path(),
            "content/recipes/stew.bsn",
            &jackdaw_bsn::with_asset_header(type_path, &format!("{type_path} {{ steps: 4 }}\n")),
        );

        load_walked_assets(app.world_mut(), tmp.path(), None);

        let handle = app
            .world()
            .resource::<JackdawCatalog>()
            .get("content/recipes/stew.bsn")
            .cloned()
            .expect("the file is in the catalog");
        let handle = handle.try_typed::<Recipe>().expect("a recipe handle");
        assert_eq!(
            app.world()
                .resource::<Assets<Recipe>>()
                .get(&handle)
                .map(|recipe| recipe.steps),
            Some(4)
        );
    }

    #[test]
    fn a_file_naming_a_type_the_game_did_not_register_is_skipped() {
        let mut app = runtime_app();
        let tmp = tempfile::tempdir().expect("tempdir");
        write(
            tmp.path(),
            "content/items/torch.bsn",
            "#torch\nmy_game::content::ItemDef { damage: 3.0 }\n",
        );

        load_walked_assets(app.world_mut(), tmp.path(), None);

        assert!(app.world().resource::<JackdawCatalog>().is_empty());
    }

    #[test]
    fn an_asset_type_registered_without_its_reflection_is_skipped() {
        let mut app = runtime_app();
        app.init_asset::<Recipe>();
        app.register_type::<Recipe>();
        let tmp = tempfile::tempdir().expect("tempdir");
        let type_path = <Recipe as TypePath>::type_path();
        write(
            tmp.path(),
            "content/recipes/stew.bsn",
            &jackdaw_bsn::with_asset_header(type_path, &format!("{type_path} {{ steps: 4 }}\n")),
        );

        load_walked_assets(app.world_mut(), tmp.path(), None);

        assert!(app.world().resource::<JackdawCatalog>().is_empty());
        assert!(app.world().resource::<Assets<Recipe>>().is_empty());
    }

    const HIERARCHY: &str = "#Root\nbevy_transform::components::transform::Transform\nbevy_ecs::hierarchy::Children [\n    bevy_transform::components::transform::Transform\n]\n";

    /// The walk reads a scene file for nothing, so it must not cost a parse.
    #[test]
    fn the_walk_does_not_parse_a_scene_or_a_type_it_cannot_load() {
        let mut app = runtime_app();
        let tmp = tempfile::tempdir().expect("tempdir");
        write(tmp.path(), "zones/starter.bsn", HIERARCHY);
        write(
            tmp.path(),
            "lone.bsn",
            "bevy_transform::components::transform::Transform\n",
        );

        let before = jackdaw_bsn::parses_on_this_thread();
        load_walked_assets(app.world_mut(), tmp.path(), None);
        assert_eq!(jackdaw_bsn::parses_on_this_thread(), before);
        assert!(app.world().resource::<JackdawCatalog>().is_empty());
    }

    /// A scene opening on an entity with no children, with prefab instances in it,
    /// is told from an asset file without a parse.
    #[test]
    fn the_walk_does_not_parse_a_scene_of_prefab_instances() {
        let mut app = runtime_app();
        let tmp = tempfile::tempdir().expect("tempdir");
        write(
            tmp.path(),
            "level.bsn",
            "bevy_ecs::hierarchy::Children [\n\
             #Sun\n\
             bevy_transform::components::transform::Transform\n\
             --\n\
             jackdaw::prefab::components::IsA { source: \"prefabs/lamp.bsn\", deleted: [] }\n\
             jackdaw::prefab::components::PrefabEntityId(0)\n\
             ]\n",
        );

        let before = jackdaw_bsn::parses_on_this_thread();
        load_walked_assets(app.world_mut(), tmp.path(), None);
        assert_eq!(jackdaw_bsn::parses_on_this_thread(), before);
        assert!(app.world().resource::<JackdawCatalog>().is_empty());
    }

    /// A scene nothing spawns does not keep its document for long, and can still
    /// spawn from its source.
    #[test]
    fn a_parsed_document_nothing_spawns_is_dropped() {
        let scene = JackdawScene {
            source: SceneSource::Text(HIERARCHY.to_string()),
            parsed: std::sync::Mutex::new(Some(
                jackdaw_bsn::parse_bsn_text(HIERARCHY).expect("it parses"),
            )),
            parsed_at: std::time::Instant::now(),
            parent_path: PathBuf::new(),
            stem: None,
        };
        scene.drop_parsed_older_than(PARSED_SCENE_KEPT_FOR);
        assert!(scene.parsed.lock().expect("a lock").is_some(), "too soon");
        scene.drop_parsed_older_than(std::time::Duration::ZERO);
        assert!(scene.take_parsed().is_none());
        assert!(scene.document().is_ok());
    }

    /// The load parses and the first spawn takes the result, adding no parse; a
    /// later spawn has only the text.
    #[test]
    fn a_scene_file_parses_once_from_load_to_spawn() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write(tmp.path(), "scene.bsn", HIERARCHY);
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::transform::TransformPlugin,
            AssetPlugin {
                file_path: tmp.path().to_string_lossy().into_owned(),
                ..Default::default()
            },
            bevy::world_serialization::WorldSerializationPlugin,
            JackdawPlugin,
        ));
        app.update();
        let handle: Handle<JackdawScene> = app.world().resource::<AssetServer>().load("scene.bsn");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while app
            .world()
            .resource::<Assets<JackdawScene>>()
            .get(&handle)
            .is_none()
        {
            assert!(std::time::Instant::now() < deadline, "never loaded");
            app.update();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        let before = jackdaw_bsn::parses_on_this_thread();
        let root = app.world_mut().spawn(JackdawSceneRoot(handle.clone())).id();
        app.update();
        assert!(app.world().get::<SceneSpawned>(root).is_some());
        assert_eq!(jackdaw_bsn::parses_on_this_thread(), before);
        let scenes = app.world().resource::<Assets<JackdawScene>>();
        let scene = scenes.get(&handle).expect("the scene loaded");
        assert!(scene.take_parsed().is_none(), "the spawn took the document");

        let second = app.world_mut().spawn(JackdawSceneRoot(handle)).id();
        app.update();
        assert!(app.world().get::<SceneSpawned>(second).is_some());
        assert_eq!(jackdaw_bsn::parses_on_this_thread(), before + 1);
    }

    /// A game restarting a level inserts the root again with the handle it had.
    #[test]
    fn a_file_root_inserted_again_with_its_handle_respawns_once() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write(tmp.path(), "scene.bsn", HIERARCHY);
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::transform::TransformPlugin,
            AssetPlugin {
                file_path: tmp.path().to_string_lossy().into_owned(),
                ..Default::default()
            },
            bevy::world_serialization::WorldSerializationPlugin,
            JackdawPlugin,
        ));
        let spawns: std::sync::Arc<std::sync::Mutex<Vec<Entity>>> = Default::default();
        let record = spawns.clone();
        app.add_observer(move |spawned: On<JackdawSceneSpawned>| {
            if let Ok(mut spawns) = record.lock() {
                spawns.push(spawned.entity);
            }
        });
        let handle: Handle<JackdawScene> = app.world().resource::<AssetServer>().load("scene.bsn");
        let root = app.world_mut().spawn(JackdawSceneRoot(handle.clone())).id();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while app.world().get::<JackdawSceneReady>(root).is_none() {
            assert!(std::time::Instant::now() < deadline, "never spawned");
            app.update();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        for _ in 0..3 {
            app.update();
        }
        let members = |app: &App| {
            app.world()
                .get::<SceneInstanceMembers>(root)
                .map(|members| members.0.clone())
                .unwrap_or_default()
        };
        let first = members(&app);
        assert!(!first.is_empty());
        assert_eq!(*spawns.lock().expect("the record"), vec![root]);

        app.world_mut()
            .entity_mut(root)
            .insert(JackdawSceneRoot(handle));
        assert!(app.world().get::<JackdawSceneReady>(root).is_none());
        app.update();
        assert!(app.world().get::<JackdawSceneReady>(root).is_some());
        for _ in 0..3 {
            app.update();
        }
        let second = members(&app);
        assert!(!second.is_empty());
        assert!(
            first
                .iter()
                .all(|&entity| app.world().get_entity(entity).is_err()),
            "the first spawn is gone"
        );
        assert_eq!(*spawns.lock().expect("the record"), vec![root, root]);
    }

    #[test]
    fn a_scene_file_is_not_taken_for_an_asset() {
        let mut app = runtime_app();
        let tmp = tempfile::tempdir().expect("tempdir");
        write(
            tmp.path(),
            "zones/starter.bsn",
            "#Root\nbevy_transform::components::transform::Transform\nbevy_ecs::hierarchy::Children [\n    bevy_transform::components::transform::Transform\n]\n",
        );

        load_walked_assets(app.world_mut(), tmp.path(), None);

        assert!(app.world().resource::<JackdawCatalog>().is_empty());
    }

    #[test]
    fn an_asset_file_outranks_an_inline_catalog_entry_of_the_same_name() {
        let mut app = runtime_app();
        let tmp = tempfile::tempdir().expect("tempdir");
        write(tmp.path(), "materials/grass.material.bsn", GRASS);

        load_walked_assets(app.world_mut(), tmp.path(), None);
        let from_file = app
            .world()
            .resource::<JackdawCatalog>()
            .get("@grass")
            .expect("file entry")
            .clone();

        // The catalog file is read second and must not displace it.
        let inline = "#grass\nbevy_pbr::pbr_material::StandardMaterial {\n    perceptual_roughness: 0.9,\n}\n";
        let entries = load_bsn_assets(app.world_mut(), inline).expect("parse");
        let mut catalog = app.world_mut().resource_mut::<JackdawCatalog>();
        for entry in entries {
            catalog
                .handles
                .entry(format!("@{}", entry.name))
                .or_insert(entry.handle);
        }

        assert_eq!(
            app.world()
                .resource::<JackdawCatalog>()
                .get("@grass")
                .map(UntypedHandle::id),
            Some(from_file.id())
        );
    }
}

/// The one definition of the `Uint` retag, exercised through the plugin both
/// the editor and a built game add.
#[cfg(all(test, feature = "render"))]
mod material_texture_format_tests {
    use super::*;
    use bevy::app::App;
    use bevy::asset::{AssetApp, AssetPlugin, RenderAssetUsages};
    use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

    fn promotion_app() -> App {
        let mut app = App::new();
        app.add_plugins((bevy::app::TaskPoolPlugin::default(), AssetPlugin::default()));
        app.init_asset::<Image>();
        app.init_asset::<StandardMaterial>();
        app.add_plugins(MaterialTextureFormatPlugin);
        app
    }

    /// A one-texel image in `format`, sized from the texel it is given.
    fn raw_image(app: &mut App, texel: &[u8], format: TextureFormat) -> Handle<Image> {
        let image = Image::new(
            Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            texel.to_vec(),
            format,
            RenderAssetUsages::default(),
        );
        app.world_mut().resource_mut::<Assets<Image>>().add(image)
    }

    fn format_of(app: &App, handle: &Handle<Image>) -> TextureFormat {
        app.world()
            .resource::<Assets<Image>>()
            .get(handle)
            .expect("image")
            .texture_descriptor
            .format
    }

    /// A 16-bit grayscale PNG decodes as `R16Uint`, which has no filterable
    /// sampler; bound to a material slot it fails the whole bind group.
    #[test]
    fn a_sixteen_bit_uint_image_a_material_binds_is_retagged_as_its_unorm_twin() {
        let mut app = promotion_app();
        let occlusion = raw_image(&mut app, &[0x00, 0x80], TextureFormat::R16Uint);
        let gray_alpha = raw_image(&mut app, &[0x00, 0x80, 0x00, 0xff], TextureFormat::Rg16Uint);
        let _material = app
            .world_mut()
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial {
                occlusion_texture: Some(occlusion.clone()),
                depth_map: Some(gray_alpha.clone()),
                ..default()
            });

        app.update();

        assert_eq!(format_of(&app, &occlusion), TextureFormat::R16Unorm);
        assert_eq!(format_of(&app, &gray_alpha), TextureFormat::Rg16Unorm);
    }

    /// The texels are what they were: only the descriptor is rewritten.
    #[test]
    fn promotion_leaves_the_texels_alone() {
        let mut app = promotion_app();
        let image = raw_image(&mut app, &[0x34, 0x12], TextureFormat::R16Uint);
        let _material = app
            .world_mut()
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial {
                depth_map: Some(image.clone()),
                ..default()
            });

        app.update();

        let images = app.world().resource::<Assets<Image>>();
        assert_eq!(
            images.get(&image).unwrap().data.as_deref(),
            Some(&[0x34u8, 0x12][..])
        );
    }

    /// An image no material binds keeps its format: an integer texture read
    /// with `textureLoad` is meant to stay integer.
    #[test]
    fn an_image_no_material_binds_keeps_its_uint_format() {
        let mut app = promotion_app();
        let unbound = raw_image(&mut app, &[0x00, 0x80], TextureFormat::R16Uint);

        app.update();

        assert_eq!(format_of(&app, &unbound), TextureFormat::R16Uint);
    }

    /// An image may decode before the material naming it, so the material's own
    /// event has to sweep the slots it just claimed.
    #[test]
    fn a_material_added_after_its_image_still_gets_it_promoted() {
        let mut app = promotion_app();
        let image = raw_image(&mut app, &[0x00, 0x80], TextureFormat::R16Uint);
        app.update();
        assert_eq!(format_of(&app, &image), TextureFormat::R16Uint);

        let _material = app
            .world_mut()
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial {
                normal_map_texture: Some(image.clone()),
                ..default()
            });
        app.update();

        assert_eq!(format_of(&app, &image), TextureFormat::R16Unorm);
    }
}
