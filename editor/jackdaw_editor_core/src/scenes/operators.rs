//! Multi-scene operators. Each is a Bevy system that mutates the
//! `Scenes` resource and (where appropriate) triggers a tab swap.

use bevy::input::ButtonInput;
use bevy::prelude::*;
use jackdaw_api::prelude::*;
use jackdaw_api_internal::keymap::PresetInput;

use crate::scene_io::SceneFilePath;
use crate::scenes::{SceneTab, Scenes, TabKind, swap::swap_active_tab};

/// Counter for default `untitled-N` names. Persists across the editor
/// session so closing unsaved tabs and creating new ones doesn't reuse
/// names.
#[derive(Resource, Default)]
pub struct UntitledCounter(pub u32);

pub(crate) fn add_to_extension(ctx: &mut ExtensionContext) {
    ctx.register_operator::<SceneNewOp>()
        .register_operator::<SceneOpenOp>()
        .register_operator::<SceneExternalChangeOp>()
        .register_operator::<SceneCloseOp>()
        .register_operator::<SceneCloseOthersOp>()
        .register_operator::<SceneSaveTabOp>()
        .register_operator::<SceneSaveTabAsOp>()
        .register_operator::<SceneSwitchOp>()
        .register_operator::<SceneSaveAllOp>()
        .register_operator::<SceneCycleNextOp>()
        .register_operator::<SceneCyclePrevOp>();
    ctx.register_menu_entry::<SceneNewOp>(TopLevelMenu::File)
        .register_menu_entry::<SceneOpenOp>(TopLevelMenu::File)
        .register_menu_entry::<SceneSaveAllOp>(TopLevelMenu::File)
        .register_menu_entry::<SceneCloseOp>(TopLevelMenu::File);
    ctx.entity_mut().world_scope(|w| {
        w.init_resource::<UntitledCounter>();
    });

    ctx.bind_operator::<crate::core_extension::CoreExtensionInputContext, SceneNewOp>([
        PresetInput::key("KeyT").ctrl_or_super(),
    ]);
    ctx.bind_operator::<crate::core_extension::CoreExtensionInputContext, SceneOpenOp>([
        PresetInput::key("KeyO").ctrl_or_super(),
    ]);
    ctx.bind_operator::<crate::core_extension::CoreExtensionInputContext, SceneCloseOp>([
        PresetInput::key("KeyW").ctrl_or_super(),
    ]);
    // Ctrl on every platform, as in browsers: macOS keeps Cmd+Tab for
    // switching applications.
    ctx.bind_operator::<crate::core_extension::CoreExtensionInputContext, SceneCycleNextOp>([
        PresetInput::key("Tab").ctrl(),
    ]);
    ctx.bind_operator::<crate::core_extension::CoreExtensionInputContext, SceneCyclePrevOp>([
        PresetInput::key("Tab").ctrl().shift(),
    ]);
}

/// Which kind of scene a `scene.new` makes. The kind decides what the document
/// is seeded with, which panel comes forward, and which marker a save writes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SceneKind {
    /// A 3D world scene. The editor's default.
    #[default]
    ThreeD,
    /// A 2D world scene: sprites in the world viewport, no 3D furniture.
    TwoD,
    /// A UI screen, authored on the 2D canvas.
    Ui,
}

impl SceneKind {
    /// Read the operator's `kind` clause: `3d`, `2d` or `ui`, defaulting to 3D.
    pub fn from_clause(value: &str) -> Self {
        match value {
            "2d" => Self::TwoD,
            "ui" => Self::Ui,
            _ => Self::ThreeD,
        }
    }
}

#[operator(
    id = "scene.new",
    leaves_history = true,
    label = "New Scene",
    allows_undo = false,
    params(
        kind(
            String,
            default = "3d",
            doc = "Which kind of scene to make: 3d, 2d or ui."
        ),
        ui(
            bool,
            default = false,
            doc = "Deprecated alias for kind=ui. Start the scene with a UI root."
        ),
        path(String, doc = "File the new scene saves to. Untitled when omitted."),
    )
)]
pub fn scene_new(In(params): In<OperatorParameters>, world: &mut World) -> OperatorResult {
    // `ui=true` is a deprecated alias, and only speaks when `kind` is absent.
    let kind = match params.as_str("kind") {
        Some(kind) => SceneKind::from_clause(kind),
        None if params.as_bool("ui").unwrap_or(false) => SceneKind::Ui,
        None => SceneKind::ThreeD,
    };
    let path = params.as_str("path").map(std::path::Path::new);
    let Err(why) = try_scene_new(world, kind, path) else {
        return OperatorResult::Finished;
    };
    jackdaw_api_internal::operator::warn_caller(world, format!("scene.new: {why}"));
    OperatorResult::Cancelled
}

/// Sync system body. Public so tests can run it directly.
pub fn scene_new_system(world: &mut World) {
    scene_new_configured(world, SceneKind::ThreeD, None);
}

/// New tab of `kind`, optionally pointed at a file.
///
/// Seeding runs after the tab is active: activating replaces the live entities,
/// so a root spawned first would be despawned with the previous scene. Each
/// kind seeds its own root and nothing else.
pub fn scene_new_configured(world: &mut World, kind: SceneKind, path: Option<&std::path::Path>) {
    if let Err(why) = try_scene_new(world, kind, path) {
        warn!("{why}");
    }
}

/// [`scene_new_configured`], refused when the path leaves the open project.
pub fn try_scene_new(
    world: &mut World,
    kind: SceneKind,
    path: Option<&std::path::Path>,
) -> Result<(), String> {
    let path = path
        .map(|path| project_scene_path(world, path))
        .transpose()?;
    let path = path.as_deref();
    let n = {
        let mut c = world.resource_mut::<UntitledCounter>();
        c.0 += 1;
        c.0
    };
    let mut tab = SceneTab::new_untitled(n);
    if let Some(path) = path {
        tab.display_name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("scene")
            .to_string();
        tab.path = Some(path.to_path_buf());
    }
    let target = world.resource_mut::<Scenes>().push_tab(tab);
    activate_pushed_tab(world, target);
    match kind {
        SceneKind::ThreeD => crate::entity_ops::seed_new_scene_defaults(world),
        SceneKind::TwoD | SceneKind::Ui => crate::entity_ops::ensure_scene_document(world),
    }

    // Point the save path at the new tab, or clear it when untitled: a
    // leftover path would send the next `scene.save` at the previous file.
    if let Some(mut file_path) = world.get_resource_mut::<SceneFilePath>() {
        file_path.path = path.map(|path| path.to_string_lossy().into_owned());
    }

    match kind {
        SceneKind::TwoD => {
            crate::entity_ops::seed_2d_scene_root(world);
        }
        SceneKind::Ui => {
            crate::ui_palette::seed_ui_scene_root(world);
        }
        SceneKind::ThreeD => {}
    }

    // The kind picks the mode; a flat scene also brings its canvas forward.
    let mode = crate::viewport_host::mode_for_scene_kind(kind);
    match kind {
        SceneKind::TwoD | SceneKind::Ui => crate::viewport_host::focus_viewport(world, mode),
        SceneKind::ThreeD => crate::viewport_host::set_viewport_mode(world, mode, false),
    }
    Ok(())
}

/// Activate a tab that was just appended. The first tab cannot go through
/// `swap_active_tab`: `Scenes.active` defaults to 0, so swap would see
/// `current == target` and no-op without loading the document.
fn activate_pushed_tab(world: &mut World, target: usize) {
    let tab_count = world.resource::<Scenes>().tabs.len();
    if tab_count == 1 {
        world.resource_mut::<Scenes>().active = target;
        crate::scenes::swap::activate_tab(world, target);
    } else {
        swap_active_tab(world, target);
    }
}

#[operator(
    id = "scene.open",
    leaves_history = true,
    label = "Open Scene...",
    allows_undo = false,
    params(
        path(
            String,
            doc = "Scene file to open, absolute or relative to the project's assets \
                   directory. Asks for one when omitted."
        ),
        reload(
            bool,
            doc = "Reread the file when its tab is already open. Defaults to \
                   false, which reads it only when the file has moved on and the \
                   tab holds no unsaved edits."
        ),
    )
)]
pub fn scene_open(In(params): In<OperatorParameters>, mut commands: Commands) -> OperatorResult {
    let path = params.as_str("path").map(std::path::PathBuf::from);
    let reload = params.as_bool("reload").unwrap_or(false);
    commands.queue(move |world: &mut World| {
        let path = match path.map(|path| resolve_scene_path(world, &path)) {
            Some(Ok(path)) => Some(path),
            Some(Err(refusal)) => {
                warn!("scene.open: {refusal}");
                return;
            }
            None => None,
        };
        let Some(path) = path else {
            crate::scene_io::spawn_open_dialog(world);
            return;
        };
        // An already open tab is activated in place, and reread when asked
        // for or when the file has moved on under it.
        if reopen_open_tab(world, &path, reload) {
            return;
        }
        // Legacy .jsn picks confirm conversion before opening.
        crate::migrate_dialog::request_open_with_conversion(world, &path);
    });
    OperatorResult::Finished
}

#[operator(
    id = "scene.external_change",
    leaves_history = true,
    label = "Answer File Changed on Disk",
    allows_undo = false,
    params(
        answer(
            String,
            doc = "keep, to keep what the editor has open and overwrite the files on \
                   the next save, or reload, to read them from disk."
        ),
        path(
            String,
            doc = "Scene file the question is about, absolute or relative to the \
                   project's assets directory. Defaults to the first one waiting."
        ),
    )
)]
pub fn scene_external_change(
    In(params): In<OperatorParameters>,
    world: &mut World,
) -> OperatorResult {
    use crate::scenes::external_watch::{
        ExternalReloadChoice, ExternalSceneChanges, answer_external_change, canonical,
    };
    let choice = match params.as_str("answer") {
        Some("keep") => ExternalReloadChoice::Keep,
        Some("reload") => ExternalReloadChoice::Reload,
        other => {
            warn_caller(
                world,
                format!("scene.external_change: answer must be keep or reload, not {other:?}"),
            );
            return OperatorResult::Cancelled;
        }
    };
    let path = match params.as_str("path").map(std::path::PathBuf::from) {
        Some(path) => match resolve_scene_path(world, &path) {
            Ok(path) => canonical(&path),
            Err(refusal) => {
                warn_caller(world, format!("scene.external_change: {refusal}"));
                return OperatorResult::Cancelled;
            }
        },
        None => {
            let waiting = world
                .get_resource::<ExternalSceneChanges>()
                .and_then(|changes| changes.prompts.first())
                .map(|prompt| prompt.path.clone());
            let Some(waiting) = waiting else {
                warn_caller(world, "scene.external_change: no file change is waiting");
                return OperatorResult::Cancelled;
            };
            waiting
        }
    };
    let asked = world
        .get_resource::<ExternalSceneChanges>()
        .is_some_and(|changes| changes.prompts.iter().any(|prompt| prompt.path == path));
    if !asked {
        warn_caller(
            world,
            format!(
                "scene.external_change: no change to {} is waiting",
                path.display()
            ),
        );
        return OperatorResult::Cancelled;
    }
    answer_external_change(world, &path, choice);
    OperatorResult::Finished
}

/// Where a scene path given by name lands. A relative path names a file under
/// the project's `assets/`, else under the project root; a new file goes under
/// `assets/` unless the path already starts with that folder.
///
/// With a project open the file has to be inside it, since `path=` is reachable
/// from the remote surface. The File > Open dialog does not come through here,
/// so opening a scene from outside the project by hand still works.
#[doc(hidden)]
pub fn resolve_scene_path(
    world: &World,
    path: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    let Some(project) = world.get_resource::<crate::project::ProjectRoot>() else {
        return Ok(path.to_path_buf());
    };
    let assets = project.assets_dir();
    let in_assets = assets.join(path);
    let in_root = project.root.join(path);
    let names_assets = assets
        .strip_prefix(&project.root)
        .is_ok_and(|folder| path.starts_with(folder));
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else if !in_assets.is_file() && (names_assets || in_root.is_file()) {
        in_root
    } else {
        in_assets
    };
    let root = dunce::canonicalize(&project.root).unwrap_or_else(|_| project.root.clone());
    let resolved = settled_path(&candidate);
    if resolved.starts_with(&root) {
        Ok(resolved)
    } else {
        Err(format!(
            "{} is outside the open project at {}",
            resolved.display(),
            root.display()
        ))
    }
}

/// [`resolve_scene_path`] for a relative path; an absolute one, as a file
/// dialog picks it, stays as it is. Every scene path a tab takes by name comes
/// through here, so no tab holds a path read against the working directory.
pub(crate) fn project_scene_path(
    world: &World,
    path: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    resolve_scene_path(world, path)
}

/// `path` with its `..` steps taken out and its deepest existing folder made
/// canonical, so a file that does not exist yet still resolves.
fn settled_path(path: &std::path::Path) -> std::path::PathBuf {
    use std::path::Component;

    let mut normal = std::path::PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                normal.pop();
            }
            Component::CurDir => {}
            part => normal.push(part),
        }
    }
    let existing = normal.ancestors().find(|folder| folder.exists());
    existing
        .and_then(|folder| {
            let rest = normal.strip_prefix(folder).ok()?;
            let base = dunce::canonicalize(folder).ok()?;
            Some(if rest.as_os_str().is_empty() {
                base
            } else {
                base.join(rest)
            })
        })
        .unwrap_or_else(|| normal.clone())
}

/// Does this document describe a prefab rather than a scene?
pub fn document_is_prefab(doc: &jackdaw_bsn::SceneBsnAst) -> bool {
    doc.roots.first().is_some_and(|&root| {
        doc.component_type_paths(root)
            .iter()
            .any(|tp| tp == "jackdaw::prefab::components::Prefab")
    })
}

/// The open tab holding `path`, if one does.
///
/// A legacy `.jsn` pick also matches its converted `.bsn` sibling, since
/// opening it would convert to (or already produced) that file.
fn tab_holding(world: &World, canonical: &std::path::Path) -> Option<usize> {
    let bsn_sibling = canonical
        .extension()
        .is_some_and(|e| e == "jsn")
        .then(|| canonical.with_extension("bsn"));
    world.resource::<Scenes>().tabs.iter().position(|tab| {
        tab.path
            .as_ref()
            .map(|path| {
                let tab_path = dunce::canonicalize(path).unwrap_or_else(|_| path.clone());
                tab_path == *canonical || Some(&tab_path) == bsn_sibling.as_ref()
            })
            .unwrap_or(false)
    })
}

/// Activate the tab already holding `path`, rereading the file when `asked`
/// for or when the file has moved on under a tab holding no unsaved edits.
///
/// Answers whether a tab held the path at all; a caller opens it itself when
/// none did.
fn reopen_open_tab(world: &mut World, path: &std::path::Path, asked: bool) -> bool {
    let canonical = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let Some(index) = tab_holding(world, &canonical) else {
        return false;
    };
    let tab_path = world.resource::<Scenes>().tabs[index]
        .path
        .clone()
        .unwrap_or(canonical);
    let dirty = world.resource::<Scenes>().tabs[index].dirty
        || crate::scene_io::hooks::has_unsaved_edits(world, index);
    let reread = if dirty {
        if asked {
            warn_caller(
                world,
                "scene.open: the tab holds unsaved edits, so the file was not reread",
            );
        }
        false
    } else {
        crate::scene_io::save_worker::land_saves(world);
        asked || crate::scenes::external_watch::file_has_moved_on(world, &tab_path)
    };
    if !reread {
        // The swap also refreshes any sidecar the file has moved on from.
        swap_active_tab(world, index);
        return true;
    }
    let kept: Vec<String> = selected_names(world);
    crate::scenes::external_watch::reread_tab_from_disk(world, &tab_path);
    reselect_by_name(world, &kept);
    true
}

/// The names of the selected entities, which is all a respawned scene keeps
/// of a selection: the entities themselves are gone with the document.
fn selected_names(world: &mut World) -> Vec<String> {
    let selection = world
        .resource::<crate::selection::Selection>()
        .entities
        .clone();
    selection
        .into_iter()
        .filter_map(|entity| world.get::<Name>(entity).map(ToString::to_string))
        .collect()
}

/// Select the entities carrying `names` again. A name the reread document no
/// longer holds is dropped.
fn reselect_by_name(world: &mut World, names: &[String]) {
    if names.is_empty() {
        return;
    }
    let mut query = world.query_filtered::<(Entity, &Name), Without<crate::EditorEntity>>();
    let found: Vec<Entity> = query
        .iter(world)
        .filter(|(_, name)| names.iter().any(|kept| kept == name.as_str()))
        .map(|(entity, _)| entity)
        .collect();
    crate::selection::select_many(world, &found);
}

/// Sync system body. Public so tests and the Project window can call it
/// without going through the file-dialog path.
pub fn scene_open_system(world: &mut World, path: &std::path::Path) {
    let _span = info_span!("open.scene_open").entered();
    let canonical = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if switch_to_open_tab(world, &canonical) {
        return;
    }
    crate::scenes::load_progress::begin_scene_load(world, &canonical, false);
    let Some(read) = read_scene_for_load(world, &canonical) else {
        return;
    };
    open_read_scene(world, read);
}

/// Bring forward the tab already holding `canonical`, if one does.
pub fn switch_to_open_tab(world: &mut World, canonical: &std::path::Path) -> bool {
    let Some(idx) = tab_holding(world, canonical) else {
        return false;
    };
    // The swap also refreshes any sidecar the file has moved on from.
    swap_active_tab(world, idx);
    true
}

/// A scene file read and parsed, waiting for [`open_read_scene`] to give it a
/// tab.
pub struct ReadScene {
    canonical: std::path::PathBuf,
    /// The bytes the document was read from, as the watcher will read them back.
    known: Vec<u8>,
    doc: jackdaw_bsn::SceneBsnAst,
    saved_camera: Option<Transform>,
    pending_conversion: Option<crate::jsn_to_bsn::PendingConversion>,
}

/// `read_scene`, reporting a failure as the end of the scene load.
pub fn read_scene_for_load(world: &mut World, canonical: &std::path::Path) -> Option<ReadScene> {
    match read_scene(world, canonical) {
        Ok(read) => {
            crate::scenes::load_progress::scene_read(world);
            Some(read)
        }
        Err(err) => {
            warn!("scene.open: {err}");
            crate::scenes::load_progress::fail_scene_load(world, err);
            None
        }
    }
}

/// Read and parse the scene at `canonical`, converting a legacy `.jsn` in
/// memory.
fn read_scene(world: &mut World, canonical: &std::path::Path) -> Result<ReadScene, String> {
    let _span = info_span!("open.read_scene").entered();
    let bytes = std::fs::read(canonical)
        .map_err(|err| format!("failed to read {}: {err}", canonical.display()))?;
    let file_text = jackdaw_bsn::document_text_from_bytes(&bytes, canonical)
        .map_err(|err| format!("failed to read {}: {err}", canonical.display()))?;

    // A BSN document parses directly. Legacy `.jsn` converts to a `.bsn`
    // document held in memory until it is accepted below.
    let mut saved_camera: Option<Transform> = None;
    // The path the user picked; `canonical` becomes the conversion's target,
    // which does not exist until the commit below.
    let opened = canonical.to_path_buf();
    let (canonical, file_text, pending_conversion) = if jackdaw_bsn::is_document_path(canonical) {
        (canonical.to_path_buf(), file_text, None)
    } else {
        // Read the camera framing sidecar before the source is renamed.
        saved_camera = serde_json::from_str::<jackdaw_jsn::format::JsnScene>(&file_text)
            .ok()
            .and_then(|jsn| jsn.editor.as_ref().and_then(|e| e.camera.clone()))
            .map(std::convert::Into::into);
        let pending = crate::jsn_to_bsn::convert_scene_file_pending(world, canonical)
            .map_err(|err| format!("legacy conversion of {} failed: {err}", canonical.display()))?;
        (
            pending.bsn_path.clone(),
            pending.scene_bsn.clone(),
            Some(pending),
        )
    };
    let mut doc = jackdaw_bsn::parse_bsn_text(&file_text)
        .map_err(|err| format!("failed to parse {}: {err}", opened.display()))?;

    // A saved scene names its prefabs under the assets folder; in memory they
    // are absolute, since the cache is keyed by path. Without this the sources
    // resolve against whatever directory the editor was launched from, and a
    // scene holding instances opens with none of them.
    let scene_dir = canonical.parent().map_or_else(
        || std::path::PathBuf::from("."),
        std::path::Path::to_path_buf,
    );
    let assets_root = crate::prefab::save_load::source_root(world, &scene_dir);
    jackdaw_prefab::absolutize_isa_sources(&mut doc, &assets_root, &scene_dir);
    crate::prefab::save_load::retarget_isa_sources(&mut doc, &assets_root, &scene_dir);
    if !document_is_prefab(&doc) {
        let registry = world.resource::<AppTypeRegistry>().clone();
        crate::scene_nodes::name_scene_nodes(&mut doc, &registry.read());
    }

    // A document naming the removed facade UI vocabulary gets no tab at all,
    // rather than opening with its UI silently missing.
    jackdaw_bsn::reject_retired_ui_components(&doc)
        .map_err(|err| format!("cannot open {}: {err}", opened.display()))?;

    // A conversion is written as its text, once it is accepted.
    let known = match pending_conversion {
        Some(_) => file_text.into_bytes(),
        None => bytes,
    };
    Ok(ReadScene {
        canonical,
        known,
        doc,
        saved_camera,
        pending_conversion,
    })
}

/// Give a read scene its tab and spawn it.
pub fn open_read_scene(world: &mut World, read: ReadScene) {
    let _span = info_span!("open.read_scene_done").entered();
    let ReadScene {
        canonical,
        known,
        mut doc,
        saved_camera,
        pending_conversion,
    } = read;
    if let Some(pending) = pending_conversion {
        let bsn_path = pending.bsn_path.clone();
        if let Err(err) = crate::jsn_to_bsn::commit_conversion(world, pending) {
            let err = format!("failed to write converted {}: {err}", bsn_path.display());
            warn!("scene.open: {err}");
            crate::scenes::load_progress::fail_scene_load(world, err);
            return;
        }
        info!(
            "Converted legacy scene to {}; original kept as .jsn.bak",
            bsn_path.display()
        );
    }
    let dirty = false;
    // Record the bytes before the tab exists: the watcher starts with the tab,
    // and an edit landing in that gap still has to be reported.
    crate::scenes::external_watch::note_known_content(world, &canonical, &known);

    let is_prefab = document_is_prefab(&doc);
    let upgrade = if is_prefab {
        None
    } else {
        crate::lod_upgrade::upgrade_scene_being_opened(world, &mut doc, &canonical)
    };

    // Build the new tab.
    let display_name = canonical
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("scene")
        .to_string();
    let kind = if is_prefab {
        crate::scenes::TabKind::Prefab
    } else {
        crate::scenes::TabKind::Scene
    };
    let mut tab = SceneTab::new_untitled(0);
    tab.kind = kind.clone();
    tab.path = Some(canonical.clone());
    tab.display_name = display_name;
    tab.dirty = dirty;
    if dirty {
        tab.history.forget_saved();
    }
    // Restore the saved viewport camera framing if the scene file
    // carried one; otherwise leave the default (0, 4, 8) from
    // `new_untitled`.
    if let Some(camera) = saved_camera {
        tab.view_state.camera_transform = camera;
    }
    tab.content = match kind {
        crate::scenes::TabKind::Prefab => {
            let canonical_path = crate::prefab::canonical_prefab_path(&canonical);
            let needs_cache = world
                .get_resource::<crate::prefab::PrefabAstCache>()
                .is_some_and(|cache| cache.get_canonical(&canonical_path).is_none());
            if needs_cache {
                world
                    .resource_mut::<crate::prefab::PrefabAstCache>()
                    .insert(canonical_path.as_path(), doc);
            }
            crate::scenes::TabContent::Prefab(canonical_path)
        }
        crate::scenes::TabKind::Scene => crate::scenes::TabContent::Scene(Some(Box::new(doc))),
    };

    let target = world.resource_mut::<Scenes>().push_tab(tab);
    activate_pushed_tab(world, target);
    if let Some(upgrade) = upgrade {
        crate::lod_upgrade::finish_upgrade(world, upgrade);
    }
    crate::scenes::load_progress::scene_spawned(world, target);
}

#[operator(
    id = "scene.close",
    leaves_history = true,
    label = "Close Tab",
    allows_undo = false,
    params(tab(
        i64,
        doc = "Index of the tab to close, counting from zero. The front tab when omitted."
    ))
)]
pub fn scene_close(In(params): In<OperatorParameters>, mut commands: Commands) -> OperatorResult {
    let tab = params.as_int("tab").map(|tab| tab.max(0) as usize);
    commands.queue(move |world: &mut World| {
        let target = tab.unwrap_or(world.resource::<Scenes>().active);
        scene_close_system(world, target);
    });
    OperatorResult::Finished
}

#[operator(
    id = "scene.close_others",
    leaves_history = true,
    label = "Close Other Tabs",
    allows_undo = false,
    params(tab(i64, doc = "Index of the tab to keep, counting from zero."))
)]
pub fn scene_close_others(
    In(params): In<OperatorParameters>,
    mut commands: Commands,
) -> OperatorResult {
    let Some(kept) = tab_param(&params, "scene.close_others") else {
        return OperatorResult::Cancelled;
    };
    commands.queue(move |world: &mut World| {
        let count = world.resource::<Scenes>().tabs.len();
        for index in (0..count).rev() {
            if index != kept {
                scene_close_system(world, index);
            }
        }
    });
    OperatorResult::Finished
}

#[operator(
    id = "scene.save_tab",
    writes_disk = true,
    leaves_history = true,
    label = "Save Tab",
    allows_undo = false,
    params(tab(i64, doc = "Index of the tab to save, counting from zero."))
)]
pub fn scene_save_tab(
    In(params): In<OperatorParameters>,
    mut commands: Commands,
) -> OperatorResult {
    let Some(target) = tab_param(&params, "scene.save_tab") else {
        return OperatorResult::Cancelled;
    };
    commands.queue(move |world: &mut World| {
        if !bring_tab_forward(world, target) {
            return;
        }
        let path = world.resource::<Scenes>().tabs[target].path.clone();
        if let Some(path) = path
            && let Some(mut file) = world.get_resource_mut::<crate::scene_io::SceneFilePath>()
        {
            file.path = Some(path.to_string_lossy().into_owned());
        }
        crate::scene_io::save_in_background(world);
    });
    OperatorResult::Finished
}

#[operator(
    id = "scene.save_tab_as",
    writes_disk = true,
    leaves_history = true,
    label = "Save Tab As...",
    allows_undo = false,
    params(tab(i64, doc = "Index of the tab to save, counting from zero."))
)]
pub fn scene_save_tab_as(
    In(params): In<OperatorParameters>,
    mut commands: Commands,
) -> OperatorResult {
    let Some(target) = tab_param(&params, "scene.save_tab_as") else {
        return OperatorResult::Cancelled;
    };
    commands.queue(move |world: &mut World| {
        if bring_tab_forward(world, target) {
            crate::scene_io::save_scene_as(world);
        }
    });
    OperatorResult::Finished
}

/// The `tab` parameter of `operator` as an index, warning when it is missing.
fn tab_param(params: &OperatorParameters, operator: &str) -> Option<usize> {
    let Some(tab) = params.as_int("tab") else {
        warn!("{operator}: missing 'tab' parameter");
        return None;
    };
    Some(tab.max(0) as usize)
}

/// Put tab `target` in front unless it already is. False when it is not open
/// or did not come forward.
fn bring_tab_forward(world: &mut World, target: usize) -> bool {
    let scenes = world.resource::<Scenes>();
    if target >= scenes.tabs.len() {
        return false;
    }
    target == scenes.active || crate::scenes::swap::swap_active_tab(world, target)
}

/// Sync system body. Closes the tab at `target`. Blocks closing the
/// last open tab. If the tab is dirty, defers to the confirm dialog.
/// If the target IS the active tab, the live entities are despawned
/// and a neighbor tab is activated. If the target is inactive, just
/// remove it from the list.
pub fn scene_close_system(world: &mut World, target: usize) {
    let tab_count = world.resource::<Scenes>().tabs.len();
    if tab_count <= 1 {
        info!("scene.close: cannot close the last open tab");
        return;
    }
    if target >= tab_count {
        warn!("scene.close: target {target} out of range");
        return;
    }

    // Its save is on the way, and may be what its dirty state is waiting for.
    let id = world.resource::<Scenes>().tabs[target].id;
    if crate::scene_io::save_worker::tab_is_being_saved(world, id) {
        crate::scene_io::save_worker::after_saves(
            world,
            crate::scene_io::save_worker::AfterSaves::CloseTab(id),
        );
        return;
    }

    let dirty = world.resource::<Scenes>().tabs[target].dirty;
    if dirty {
        // If a dialog is already up, ignore the new request.
        if world
            .resource::<crate::scenes::confirm_dialog::PendingTabClose>()
            .tab_id
            .is_some()
        {
            return;
        }
        world
            .resource_mut::<crate::scenes::confirm_dialog::PendingTabClose>()
            .tab_id = Some(id);
        let display_name = world.resource::<Scenes>().tabs[target].display_name.clone();
        crate::scenes::confirm_dialog::spawn_confirm_dialog(world, &display_name);
        return;
    }

    scene_close_system_unprompted(world, target);
}

/// Throw away what tab `target` holds as unsaved outside its own document, so
/// nothing reads those edits after the tab goes: its prefab's cache entry, which
/// open scenes and a running game read, and what the document hooks hold. Runs while
/// the tab is still open.
pub fn discard_tab_edits(world: &mut World, target: usize) {
    let Some(tab) = world.resource::<Scenes>().tabs.get(target) else {
        return;
    };
    let prefab = match &tab.content {
        crate::scenes::TabContent::Prefab(path) => Some(path.as_path().to_path_buf()),
        crate::scenes::TabContent::Scene(_) => None,
    };
    crate::scene_io::hooks::discard_document(world, target);
    if let Some(path) = prefab {
        let in_front = world.resource::<Scenes>().active == target;
        crate::prefab::watcher::return_prefab_to_file(world, &path, !in_front);
    }
}

/// The actual close logic, called either directly (clean tab) or from
/// the dialog's Save/Discard branches (after the user has confirmed).
/// Does not check the dirty flag.
pub fn scene_close_system_unprompted(world: &mut World, target: usize) {
    crate::scene_io::save_worker::land_saves(world);
    let tab_count = world.resource::<Scenes>().tabs.len();
    if tab_count <= 1 {
        info!("scene.close: cannot close the last open tab");
        return;
    }
    if target >= tab_count {
        warn!("scene.close: target {target} out of range");
        return;
    }

    let active = world.resource::<Scenes>().active;
    if target == active {
        // Despawn the live world entities (we are NOT capturing them
        // back into the closed tab).
        crate::scene_io::clear_scene_entities(world);
        // Pick a neighbor BEFORE removing the closed tab.
        let neighbor = if active + 1 < tab_count {
            active + 1
        } else {
            active - 1
        };
        // Remove the closed tab.
        world.resource_mut::<Scenes>().tabs.remove(target);
        // Indices shift if the removed tab came BEFORE the neighbor.
        let new_target = if neighbor > target {
            neighbor - 1
        } else {
            neighbor
        };
        world.resource_mut::<Scenes>().active = new_target;
        crate::scenes::swap::reactivate_after_close(world, new_target);
    } else {
        let closed = world.resource_mut::<Scenes>().tabs.remove(target);
        if let crate::scenes::TabContent::Scene(Some(document)) = closed.content {
            jackdaw_bsn::drop_document(*document);
        }
        let mut scenes = world.resource_mut::<Scenes>();
        if scenes.active > target {
            scenes.active -= 1;
        }
    }
}

#[operator(
    id = "scene.switch",
    leaves_history = true,
    label = "Switch Scene",
    allows_undo = false,
    params(
        tab(i64, doc = "Index of the tab to activate, counting from zero."),
        after_paint(
            bool,
            default = false,
            doc = "Draw the tab as selected for a frame before its scene comes forward."
        ),
    )
)]
pub fn scene_switch(In(params): In<OperatorParameters>, mut commands: Commands) -> OperatorResult {
    let Some(target) = params.as_int("tab") else {
        warn!("scene.switch: missing 'tab' parameter");
        return OperatorResult::Cancelled;
    };
    let target = target.max(0) as usize;
    if params.as_bool("after_paint").unwrap_or(false) {
        commands
            .queue(move |world: &mut World| crate::scenes::ui::request_tab_switch(world, target));
    } else {
        commands.queue(move |world: &mut World| scene_switch_system(world, target));
    }
    OperatorResult::Finished
}

pub fn scene_switch_system(world: &mut World, target: usize) {
    crate::scenes::swap::swap_active_tab(world, target);
}

#[operator(
    id = "scene.save_all",
    writes_disk = true,
    label = "Save All",
    allows_undo = false,
    invoke = scene_save_all_in_background
)]
pub fn scene_save_all(_: In<OperatorParameters>, mut commands: Commands) -> OperatorResult {
    commands.queue(|world: &mut World| {
        scene_save_all_system(world);
    });
    OperatorResult::Finished
}

fn scene_save_all_in_background(
    _: In<OperatorParameters>,
    mut commands: Commands,
) -> OperatorResult {
    commands.queue(save_all_in_background);
    OperatorResult::Finished
}

/// [`scene_save_all_system`] with the tab in front saved with the main thread free;
/// what it found goes to whatever [`crate::scene_io::save_worker::after_saves`] holds.
pub(crate) fn save_all_in_background(world: &mut World) {
    let with_path = tabs_with_files(world);
    crate::scene_io::save_worker::save_tabs_front_last(world, &with_path);
}

/// Iterate tabs, switching to each in turn, serializing tabs with a path
/// to disk synchronously, then return to the originally-active tab.
///
/// Clean tabs without a path (untitled) are skipped. A dirty untitled tab or
/// any authoritative write failure makes the result `false` and leaves that
/// tab dirty, allowing callers such as quit confirmation to refuse to exit.
pub fn scene_save_all_system(world: &mut World) -> bool {
    let with_path = tabs_with_files(world);
    let all_saved = !world
        .resource::<Scenes>()
        .tabs
        .iter()
        .any(|tab| tab.path.is_none() && tab.dirty);
    save_tabs(world, &with_path).is_empty() && all_saved
}

/// Every tab with a file, warning of each dirty one without.
fn tabs_with_files(world: &World) -> Vec<usize> {
    let mut with_path = Vec::new();
    for (i, tab) in world.resource::<Scenes>().tabs.iter().enumerate() {
        if tab.path.is_some() {
            with_path.push(i);
        } else if tab.dirty {
            warn!("scene.save_all: cannot save dirty untitled tab {i} without a path");
        }
    }
    with_path
}

/// Whether the active tab has changes no save has written, counting an edit
/// made this frame that the dirty tracking has not seen yet.
pub fn active_tab_modified(world: &World) -> bool {
    let Some(scenes) = world.get_resource::<Scenes>() else {
        return false;
    };
    let Some(tab) = scenes.tabs.get(scenes.active) else {
        return false;
    };
    let Some(history) = world.get_resource::<jackdaw_commands::CommandHistory>() else {
        return tab.dirty;
    };
    match tab.history_state_at_last_check {
        Some(state) if state == history.state() => tab.dirty,
        Some(_) => !history.is_saved(),
        None => tab.dirty || !history.is_saved(),
    }
}

/// A tab that did not save.
pub struct TabSaveFailure {
    /// What the tab holds.
    pub kind: TabKind,
    /// The tab's name and why it did not save.
    pub message: String,
}

/// Save the tabs at `indices`, switching to each in turn, then return to the
/// tab that was active. Returns a failure for each tab that did not save.
pub(crate) fn save_tabs(world: &mut World, indices: &[usize]) -> Vec<TabSaveFailure> {
    let original_active = world.resource::<Scenes>().active;
    let mut failures = Vec::new();

    for &i in indices {
        let (path, name, kind) = {
            let tab = &world.resource::<Scenes>().tabs[i];
            (tab.path.clone(), tab.display_name.clone(), tab.kind.clone())
        };
        let Some(path) = path else {
            continue;
        };

        if i != world.resource::<Scenes>().active && !swap_active_tab(world, i) {
            failures.push(TabSaveFailure {
                kind: kind.clone(),
                message: format!("{name} (it is no longer open)"),
            });
            continue;
        }

        // Use the same persistence boundary as a single-scene save: terrain
        // sidecars complete before scene text, legacy paths redirect safely,
        // and dirty state only clears after every authoritative write.
        let path_str = path.to_string_lossy().into_owned();
        if let Some(mut sfp) = world.get_resource_mut::<SceneFilePath>() {
            sfp.path = Some(path_str);
        }

        if let Err(err) = crate::scene_io::save_scene_inner(world) {
            warn!("failed to save {path:?}: {err}");
            failures.push(TabSaveFailure {
                kind,
                message: format!("{name} ({err})"),
            });
        }
    }

    // Restore to the originally active tab, then re-point SceneFilePath at
    // the (possibly redirected) path of whichever tab is in front.
    if original_active != world.resource::<Scenes>().active {
        swap_active_tab(world, original_active);
    }
    if !failures.is_empty() {
        let names: Vec<&str> = failures
            .iter()
            .map(|failure| failure.message.as_str())
            .collect();
        crate::status_bar::notify_error(world, format!("Not saved: {}", names.join("; ")));
    }
    let scenes = world.resource::<Scenes>();
    let active_path = scenes
        .tabs
        .get(scenes.active)
        .and_then(|tab| tab.path.as_ref())
        .map(|p| p.to_string_lossy().into_owned());
    if let Some(mut sfp) = world.get_resource_mut::<SceneFilePath>() {
        sfp.path = active_path;
    }

    failures
}

#[operator(
    id = "scene.cycle_next",
    leaves_history = true,
    label = "Next Scene Tab",
    allows_undo = false
)]
pub fn scene_cycle_next(_: In<OperatorParameters>, mut commands: Commands) -> OperatorResult {
    commands.queue(|world: &mut World| {
        // Ctrl+Tab also fires the Ctrl-only binding because the modifier
        // matcher is "must include these mods, others ignored". Bail when
        // Shift is held so cycle_prev runs alone.
        let shift_held = world
            .get_resource::<ButtonInput<KeyCode>>()
            .is_some_and(|kb| kb.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]));
        if shift_held {
            return;
        }
        let scenes = world.resource::<Scenes>();
        let count = scenes.tabs.len();
        if count <= 1 {
            return;
        }
        let target = (scenes.active + 1) % count;
        crate::scenes::ui::request_tab_switch(world, target);
    });
    OperatorResult::Finished
}

#[operator(
    id = "scene.cycle_prev",
    leaves_history = true,
    label = "Previous Scene Tab",
    allows_undo = false
)]
pub fn scene_cycle_prev(_: In<OperatorParameters>, mut commands: Commands) -> OperatorResult {
    commands.queue(|world: &mut World| {
        let scenes = world.resource::<Scenes>();
        let count = scenes.tabs.len();
        if count <= 1 {
            return;
        }
        let target = (scenes.active + count - 1) % count;
        crate::scenes::ui::request_tab_switch(world, target);
    });
    OperatorResult::Finished
}
