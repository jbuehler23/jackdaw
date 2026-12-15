//! The launcher: opening projects with the editor their pin names, the
//! Open with dialog, editor installs through `jd`, new projects and the
//! Extensions page, driven through its operators and through clicks.

use crate::util;

use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use bevy::camera::RenderTarget;
use bevy::picking::{
    backend::HitData,
    events::{Pointer, PointerClick, PointerPress, PointerRelease},
    pointer::{Location, PointerButton, PointerId},
};
use bevy::prelude::*;
use bevy::window::{PrimaryWindow, WindowRef};
use jackdaw_api::prelude::*;
use jackdaw_editor_launcher::launcher::{
    EditorHandoff, JdJobs, JdProgram, JobKind, JobStatus, LauncherDialog, LauncherPage,
    ProjectFilter, ProjectListView,
};
use jackdaw_feathers::button::ButtonOperatorCall;
use jackdaw_releases::{Channel, Install, Installs, Layout};
use jackdaw_scene_types::PropertyValue;

/// A config directory of this process's own: the recent list, the
/// installed-editor registry and the extension list all live under it.
static CONFIG: LazyLock<PathBuf> = LazyLock::new(|| {
    let dir = std::env::temp_dir().join(format!("jackdaw_launcher_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a config directory for the test");
    // SAFETY: set once, before this process builds an app, and never
    // written again.
    unsafe {
        std::env::set_var(jackdaw_env::paths::CONFIG_DIR_VAR, &dir);
        std::env::set_var(jackdaw_editor_core::project_build::ENV_PIE_PREBUILD, "0");
        std::env::set_var(
            jackdaw_editor_launcher::launcher::prepared_build::ENV_PREPARED_BUILD,
            "0",
        );
    }
    dir
});

/// Point every per-user file at [`CONFIG`] before anything reads or
/// writes one, and check that it took.
fn isolated() {
    LazyLock::force(&CONFIG);
    assert_eq!(
        jackdaw_env::paths::config_dir().as_deref(),
        Some(CONFIG.as_path()),
        "the test writes only under its own config directory"
    );
}

static HANDOFFS: Mutex<Vec<(PathBuf, PathBuf)>> = Mutex::new(Vec::new());

fn record_handoff(executable: &Path, project: &Path) {
    HANDOFFS
        .lock()
        .unwrap()
        .push((executable.to_path_buf(), project.to_path_buf()));
}

fn launcher_app() -> App {
    isolated();
    let mut app = util::editor_test_app();
    app.insert_resource(JdProgram(PathBuf::from("/nonexistent/jd")));
    app.insert_resource(EditorHandoff(record_handoff));
    app
}

fn layout() -> Layout {
    isolated();
    Layout::from_env().expect("a launcher directory")
}

fn write_installs(installs: &Installs) {
    std::fs::create_dir_all(layout().root()).unwrap();
    layout().save_installs(installs).unwrap();
}

fn stable_install(version: &str, dir: &Path) -> Install {
    let path = dir.join(format!("editor-{version}"));
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(
        path.join(jackdaw_releases::installs::EDITOR_EXECUTABLE),
        b"",
    )
    .unwrap();
    Install {
        version: version.into(),
        channel: Channel::Stable,
        bevy: jackdaw_releases::version::line_of(version).unwrap(),
        bevy_rev: None,
        path,
        managed: true,
        modules: Vec::new(),
        known_good: false,
    }
}

/// A project folder whose `jackdaw.toml` pins `version`, listed in the
/// recent projects.
fn pinned_project(dir: &Path, name: &str, version: &str) -> PathBuf {
    isolated();
    let root = dir.join(name);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"),
    )
    .unwrap();
    std::fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
    let bevy = jackdaw_releases::version::line_of(version).unwrap();
    std::fs::write(
        root.join("jackdaw.toml"),
        format!("[jackdaw]\nversion = \"{version}\"\nbevy = \"{bevy}\"\nchannel = \"stable\"\n"),
    )
    .unwrap();
    jackdaw_editor_core::project::touch_recent(&root, name);
    root
}

fn refresh(app: &mut App) {
    jackdaw_editor_launcher::launcher::refresh_launcher(app.world_mut());
    app.update();
}

/// Run operator `id` and let its queued work happen.
fn run(app: &mut App, id: &str, params: &[(&str, PropertyValue)]) {
    let mut call = app.world_mut().operator(id.to_string());
    for (key, value) in params {
        call = call.param(key.to_string(), value.clone());
    }
    let result = call.call().expect("the operator runs");
    assert!(
        matches!(result, OperatorResult::Finished),
        "{id} finished: {result:?}"
    );
    app.update();
}

fn path_value(path: &Path) -> PropertyValue {
    path.to_string_lossy().into_owned().into()
}

/// Click `entity` the way a user does: press, click and release, the
/// pointer events a button turns into `Activate`.
fn click(app: &mut App, entity: Entity) {
    let window = app
        .world_mut()
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(app.world())
        .expect("headless apps still have a primary window");
    let target = RenderTarget::Window(WindowRef::Primary)
        .normalize(Some(window))
        .expect("the primary window normalizes");
    let pointer = || {
        Pointer::new(
            PointerId::Mouse,
            Location {
                target: target.clone(),
                position: Vec2::ZERO,
            },
        )
    };
    let hit = || HitData::new(Entity::PLACEHOLDER, 0.0, None, None);
    app.world_mut().trigger(PointerPress {
        entity,
        pointer: pointer(),
        button: PointerButton::Primary,
        hit: hit(),
        count: 1,
    });
    app.update();
    app.world_mut().trigger(PointerClick {
        entity,
        pointer: pointer(),
        button: PointerButton::Primary,
        hit: hit(),
        duration: Duration::ZERO,
        count: 1,
    });
    app.world_mut().trigger(PointerRelease {
        entity,
        pointer: pointer(),
        button: PointerButton::Primary,
        hit: hit(),
    });
    app.update();
    app.update();
}

/// The button that runs `id` with `key` set to `value`.
fn button(app: &mut App, id: &str, key: &str, value: &str) -> Entity {
    for _ in 0..4 {
        app.update();
    }
    app.world_mut()
        .query::<(Entity, &ButtonOperatorCall)>()
        .iter(app.world())
        .find(|(_, call)| {
            call.id == id
                && call
                    .params
                    .iter()
                    .any(|(k, v)| k == key && v == &PropertyValue::from(value.to_string()))
        })
        .map(|(entity, _)| entity)
        .unwrap_or_else(|| {
            let shown: Vec<String> = app
                .world_mut()
                .query::<&ButtonOperatorCall>()
                .iter(app.world())
                .map(ToString::to_string)
                .collect();
            let projects = app.world().resource::<jackdaw_editor_launcher::launcher::Launcher>().projects.len();
            let texts: Vec<String> = app
                .world_mut()
                .query::<&Text>()
                .iter(app.world())
                .map(|text| text.0.clone())
                .collect();
            panic!("no button runs {id} with {key}={value}; shown: {shown:?} projects {projects} texts {texts:?}")
        })
}

fn jobs(app: &App) -> Vec<(JobKind, Vec<String>, JobStatus)> {
    app.world()
        .resource::<JdJobs>()
        .jobs
        .iter()
        .map(|job| (job.kind.clone(), job.args.clone(), job.status.clone()))
        .collect()
}

#[test]
fn clicking_a_page_in_the_sidebar_and_a_filter_shows_them() {
    let mut app = launcher_app();
    let editors = button(&mut app, "launcher.show_page", "page", "editors");
    click(&mut app, editors);
    assert_eq!(
        app.world().resource::<LauncherPage>(),
        &LauncherPage::Editors
    );

    let projects = button(&mut app, "launcher.show_page", "page", "projects");
    click(&mut app, projects);
    let needs = button(
        &mut app,
        "launcher.project_filter",
        "filter",
        "needs-editor",
    );
    click(&mut app, needs);
    assert_eq!(
        app.world().resource::<ProjectListView>().filter,
        ProjectFilter::NeedsEditor
    );
}

#[test]
fn clicking_a_project_pinned_to_another_install_hands_it_to_that_editor() {
    let dir = tempfile::tempdir().unwrap();
    let install = stable_install("0.30.1", dir.path());
    let mut installs = Installs::default();
    installs.add(install.clone());
    write_installs(&installs);
    let project = pinned_project(dir.path(), "pinned-elsewhere", "0.30.0");

    let mut app = launcher_app();
    refresh(&mut app);
    let row = button(
        &mut app,
        "launcher.open_project",
        "path",
        &project.to_string_lossy(),
    );
    click(&mut app, row);

    let handed = HANDOFFS.lock().unwrap().clone();
    assert!(
        handed.contains(&(install.executable(), project.clone())),
        "the newest install of the pinned line opens it: {handed:?}"
    );
    assert!(
        app.world()
            .get_resource::<jackdaw_editor_core::project::ProjectRoot>()
            .is_none(),
        "and it does not open here"
    );
}

#[test]
fn a_project_whose_editor_is_missing_asks_and_installing_runs_jd() {
    let dir = tempfile::tempdir().unwrap();
    write_installs(&Installs::default());
    let project = pinned_project(dir.path(), "needs-old-editor", "0.17.3");

    let mut app = launcher_app();
    refresh(&mut app);
    run(
        &mut app,
        "launcher.open_project",
        &[("path", path_value(&project))],
    );
    let LauncherDialog::OpenWith(form) = app.world().resource::<LauncherDialog>().clone() else {
        panic!("the open-with dialog asks what to do");
    };
    assert_eq!(form.project, project);

    run(
        &mut app,
        "launcher.open_with_choice",
        &[("choice", "install".to_string().into())],
    );
    run(&mut app, "launcher.open_with_confirm", &[]);
    let jobs = jobs(&app);
    let (kind, args, status) = jobs.last().expect("an install was started");
    assert_eq!(
        kind,
        &JobKind::Install {
            query: "0.17".into()
        }
    );
    assert_eq!(args, &["editor", "install", "0.17", "--json"]);
    assert!(
        matches!(status, JobStatus::Failed(reason) if reason.contains("/nonexistent/jd")),
        "a jd that cannot run is reported on the job: {status:?}"
    );
    assert_eq!(
        app.world().resource::<LauncherDialog>(),
        &LauncherDialog::Downloads,
        "and Downloads shows it"
    );
}

#[test]
fn opening_a_copy_moves_the_copy_to_this_editor_and_leaves_the_original() {
    let dir = tempfile::tempdir().unwrap();
    write_installs(&Installs::default());
    let project = pinned_project(dir.path(), "older-project", "0.17.3");

    let mut app = launcher_app();
    refresh(&mut app);
    run(
        &mut app,
        "launcher.open_with",
        &[("path", path_value(&project))],
    );
    run(
        &mut app,
        "launcher.open_with_choice",
        &[
            ("choice", "copy".to_string().into()),
            ("version", jackdaw_project_build::VERSION.to_string().into()),
        ],
    );
    run(&mut app, "launcher.open_with_confirm", &[]);

    let line = jackdaw_project_build::BEVY_VERSION;
    let copy = dir.path().join(format!("older-project-{line}"));
    util::update_until(
        &mut app,
        "the copy to open",
        Duration::from_secs(60),
        |app| {
            app.world()
                .get_resource::<jackdaw_editor_core::project::ProjectRoot>()
                .is_some_and(|root| root.root == copy)
        },
    );
    let copied = std::fs::read_to_string(copy.join("jackdaw.toml")).unwrap();
    // A Bleeding Edge editor pins the copy to its build instead of a version.
    let pin = match jackdaw_project_build::BEVY_REV {
        Some(_) => format!("build = \"{}\"", jackdaw_project_build::build_name()),
        None => format!("version = \"{}\"", jackdaw_project_build::VERSION),
    };
    assert!(copied.contains(&pin), "{copied}");
    let original = std::fs::read_to_string(project.join("jackdaw.toml")).unwrap();
    assert!(original.contains("0.17.3"), "{original}");
}

#[test]
fn uninstalling_an_editor_projects_open_with_asks_first_then_forces() {
    let dir = tempfile::tempdir().unwrap();
    let install = stable_install("0.30.1", dir.path());
    let project = pinned_project(dir.path(), "uses-it", "0.30.1");
    let mut installs = Installs::default();
    installs.add(install);
    installs.record_project(&project, "0.30.1");
    write_installs(&installs);

    let mut app = launcher_app();
    refresh(&mut app);
    run(
        &mut app,
        "launcher.uninstall_editor",
        &[("version", "0.30.1".to_string().into())],
    );
    let LauncherDialog::Uninstall { version, projects } =
        app.world().resource::<LauncherDialog>().clone()
    else {
        panic!("uninstalling an editor a project uses asks first");
    };
    assert_eq!(version, "0.30.1");
    assert_eq!(projects, vec![project]);
    assert!(
        jobs(&app).is_empty(),
        "nothing is removed before the answer"
    );

    let anyway = button(&mut app, "launcher.uninstall_editor", "version", "0.30.1");
    click(&mut app, anyway);
    let (kind, args, _) = jobs(&app).pop().expect("the removal ran");
    assert_eq!(
        kind,
        JobKind::Remove {
            version: "0.30.1".into()
        }
    );
    assert_eq!(args, &["editor", "remove", "0.30.1", "--force", "--json"]);
}

#[test]
fn the_new_project_page_creates_the_chosen_template_pinned_to_this_editor() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = launcher_app();
    run(
        &mut app,
        "launcher.new_project",
        &[("template", "2d".to_string().into())],
    );
    assert_eq!(
        app.world().resource::<LauncherPage>(),
        &LauncherPage::NewProject
    );
    run(
        &mut app,
        "launcher.new_project_module",
        &[
            ("id", "navmesh".to_string().into()),
            ("enabled", true.into()),
        ],
    );
    let modules = app
        .world()
        .resource::<jackdaw_editor_launcher::launcher::NewProjectForm>()
        .modules
        .clone();
    assert!(modules.contains("navmesh"), "navmesh is on: {modules:?}");
    let refused = app
        .world_mut()
        .operator("launcher.new_project_module")
        .param("id", "physics")
        .param("enabled", true)
        .call()
        .expect("the operator runs");
    assert!(matches!(refused, OperatorResult::Cancelled));
    assert!(
        !app.world()
            .resource::<jackdaw_editor_launcher::launcher::NewProjectForm>()
            .modules
            .contains("physics"),
        "physics is not compatible with this Bevy, so it stays off"
    );
    run(
        &mut app,
        "launcher.new_project_git",
        &[("enabled", false.into())],
    );
    run(
        &mut app,
        "launcher.new_project_create",
        &[
            ("name", "flat_game".to_string().into()),
            ("location", path_value(dir.path())),
        ],
    );
    let project = dir.path().join(
        jackdaw_editor_core::scaffold::validated_project_name("flat_game").expect("a usable name"),
    );
    util::update_until(
        &mut app,
        "the new project to open",
        Duration::from_secs(60),
        |app| {
            app.world()
                .get_resource::<jackdaw_editor_core::project::ProjectRoot>()
                .is_some_and(|root| root.root == project)
        },
    );
    util::update_until(
        &mut app,
        "the 2D starter scene's sprite",
        Duration::from_secs(30),
        |app| {
            app.world_mut()
                .query_filtered::<(), With<Sprite>>()
                .iter(app.world())
                .next()
                .is_some()
        },
    );
    let manifest = std::fs::read_to_string(project.join("jackdaw.toml")).unwrap();
    assert!(
        manifest.contains(&format!("version = \"{}\"", jackdaw_project_build::VERSION)),
        "pinned to this editor: {manifest}"
    );
    assert!(manifest.contains("navmesh = true"), "{manifest}");
    assert!(
        !project.join(".git").exists(),
        "no repository was asked for"
    );
}

/// The features the New project page's Bevy features list offers, as
/// checkboxes on the page.
fn bevy_feature_checkboxes(app: &mut App) -> Vec<String> {
    for _ in 0..4 {
        app.update();
    }
    app.world_mut()
        .query::<&jackdaw_editor_launcher::launcher::ui::ToggleOperatorCall>()
        .iter(app.world())
        .filter(|call| call.0.id == "launcher.new_project_bevy_feature")
        .filter_map(|call| {
            call.0
                .params
                .iter()
                .find(|(key, _)| key == "feature")
                .map(|(_, value)| value.to_string())
        })
        .collect()
}

fn bevy_features(app: &App) -> jackdaw_project_build::bevy_features::BevyFeatures {
    app.world()
        .resource::<jackdaw_editor_launcher::launcher::NewProjectForm>()
        .bevy_features
        .clone()
}

#[test]
fn a_bevy_feature_turned_off_on_the_new_project_page_is_left_out_of_the_manifest() {
    use jackdaw_project_build::bevy_features::{self, BevyFeatures};

    let dir = tempfile::tempdir().unwrap();
    let mut app = launcher_app();
    run(
        &mut app,
        "launcher.new_project",
        &[("template", "3d".to_string().into())],
    );
    assert!(
        bevy_feature_checkboxes(&mut app).is_empty(),
        "the list starts closed"
    );
    run(
        &mut app,
        "launcher.new_project_bevy_features_open",
        &[("enabled", true.into())],
    );
    assert_eq!(
        bevy_feature_checkboxes(&mut app).len(),
        bevy_features::GROUPS.len()
    );
    let texts: Vec<String> = app
        .world_mut()
        .query::<&Text>()
        .iter(app.world())
        .map(|text| text.0.clone())
        .collect();
    assert!(
        texts.iter().any(|text| text == bevy_features::REBUILD_NOTE),
        "the build cost is stated beside the list: {texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|text| text
                == "Off removes: vorbis. Jackdaw and the other features keep the rest on."),
        "turning audio off says what it removes: {texts:?}"
    );

    run(
        &mut app,
        "launcher.new_project_bevy_feature",
        &[
            ("feature", "audio".to_string().into()),
            ("enabled", false.into()),
        ],
    );
    let without_audio = BevyFeatures {
        default_features: false,
        features: ["2d", "3d", "ui"].map(String::from).into(),
    };
    assert_eq!(bevy_features(&app), without_audio);
    let refused = app
        .world_mut()
        .operator("launcher.new_project_bevy_feature")
        .param("feature", "bevy_gltf")
        .param("enabled", false)
        .call()
        .expect("the operator runs");
    assert!(
        matches!(refused, OperatorResult::Cancelled),
        "a feature Jackdaw needs stays on"
    );

    run(
        &mut app,
        "launcher.new_project_template",
        &[("template", "2d".to_string().into())],
    );
    assert_eq!(
        bevy_features(&app),
        BevyFeatures::default(),
        "a template switch starts from that template's features"
    );
    run(
        &mut app,
        "launcher.new_project_bevy_feature",
        &[
            ("feature", "audio".to_string().into()),
            ("enabled", false.into()),
        ],
    );
    run(
        &mut app,
        "launcher.new_project_git",
        &[("enabled", false.into())],
    );
    run(
        &mut app,
        "launcher.new_project_create",
        &[
            ("name", "quiet_game".to_string().into()),
            ("location", path_value(dir.path())),
        ],
    );
    let project = dir.path().join(
        jackdaw_editor_core::scaffold::validated_project_name("quiet_game").expect("a usable name"),
    );
    util::update_until(
        &mut app,
        "the new project to open",
        Duration::from_secs(60),
        |app| {
            app.world()
                .get_resource::<jackdaw_editor_core::project::ProjectRoot>()
                .is_some_and(|root| root.root == project)
        },
    );
    let cargo = project.join("Cargo.toml");
    assert_eq!(
        bevy_features::read_manifest(&cargo).expect("the manifest reads"),
        without_audio,
        "{}",
        std::fs::read_to_string(&cargo).unwrap_or_default()
    );
}

#[test]
fn a_module_whose_crates_turn_on_a_bevy_feature_locks_its_row() {
    let mut app = launcher_app();
    run(
        &mut app,
        "launcher.new_project",
        &[("template", "3d".to_string().into())],
    );
    let set_file_watcher = |app: &mut App| {
        app.world_mut()
            .operator("launcher.new_project_bevy_feature")
            .param("feature", "file_watcher")
            .param("enabled", true)
            .call()
            .expect("the operator runs")
    };
    assert!(matches!(
        set_file_watcher(&mut app),
        OperatorResult::Finished
    ));
    run(
        &mut app,
        "launcher.new_project_bevy_feature",
        &[
            ("feature", "file_watcher".to_string().into()),
            ("enabled", false.into()),
        ],
    );
    run(
        &mut app,
        "launcher.new_project_module",
        &[
            ("id", "multiplayer".to_string().into()),
            ("enabled", true.into()),
        ],
    );
    assert!(
        matches!(set_file_watcher(&mut app), OperatorResult::Cancelled),
        "the multiplayer crate turns file_watcher on, so its row is locked"
    );
}

#[test]
fn bevy_features_are_left_to_another_editor_chosen_for_the_project() {
    use jackdaw_project_build::bevy_features::BevyFeatures;

    let mut app = launcher_app();
    run(
        &mut app,
        "launcher.new_project",
        &[("template", "3d".to_string().into())],
    );
    run(
        &mut app,
        "launcher.new_project_bevy_features_open",
        &[("enabled", true.into())],
    );
    app.world_mut()
        .resource_mut::<jackdaw_editor_launcher::launcher::NewProjectForm>()
        .editor = Some("0.0.1".to_string());
    assert!(bevy_feature_checkboxes(&mut app).is_empty());
    let texts: Vec<String> = app
        .world_mut()
        .query::<&Text>()
        .iter(app.world())
        .map(|text| text.0.clone())
        .collect();
    assert!(
        texts
            .iter()
            .any(|text| text.starts_with("Choose them in that editor")),
        "{texts:?}"
    );
    assert!(
        !texts
            .iter()
            .any(|text| text.starts_with("Bevy's default features")),
        "no summary of a choice that is ignored: {texts:?}"
    );
    let refused = app
        .world_mut()
        .operator("launcher.new_project_bevy_feature")
        .param("feature", "audio")
        .param("enabled", false)
        .call()
        .expect("the operator runs");
    assert!(matches!(refused, OperatorResult::Cancelled));
    assert_eq!(bevy_features(&app), BevyFeatures::default());
}

#[test]
fn the_extensions_page_lists_optional_extensions_and_applies_module_changes() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = launcher_app();
    let project = dir.path().join("with-overrides");
    jackdaw_editor_launcher::new_project::scaffold_project_with(
        "with-overrides",
        dir.path(),
        jackdaw_editor_core::scaffold::TemplateKind::Game,
        &jackdaw_project_build::modules::ModuleSet::new(),
        jackdaw_editor_core::scaffold::StarterScene::ThreeD,
        false,
    )
    .unwrap();
    let manifest_path = project.join("jackdaw.toml");
    let text = std::fs::read_to_string(&manifest_path).unwrap();
    let overrides = std::collections::BTreeMap::from([("acme.dialogue".to_string(), true)]);
    std::fs::write(
        &manifest_path,
        jackdaw_project_build::project_manifest::with_extensions(&text, &overrides).unwrap(),
    )
    .unwrap();

    run(
        &mut app,
        "launcher.extensions",
        &[("path", path_value(&project))],
    );
    for _ in 0..4 {
        app.update();
    }
    let texts: Vec<String> = app
        .world_mut()
        .query::<&Text>()
        .iter(app.world())
        .map(|text| text.0.clone())
        .collect();
    assert!(
        texts.iter().any(|text| text == "acme.dialogue")
            && texts
                .iter()
                .any(|text| text == "not installed in this editor"),
        "an extension the project names but this editor lacks is shown as missing: {texts:?}"
    );
    assert!(
        !texts
            .iter()
            .any(|text| text == "Inspector" || text == "Viewport"),
        "the editor's own windows are not listed as extensions: {texts:?}"
    );

    run(
        &mut app,
        "launcher.extensions_toggle",
        &[
            ("kind", "extension".to_string().into()),
            ("id", "acme.dialogue".to_string().into()),
            ("enabled", false.into()),
        ],
    );
    for id in ["physics", "navmesh"] {
        run(
            &mut app,
            "launcher.extensions_toggle",
            &[
                ("kind", "module".to_string().into()),
                ("id", id.to_string().into()),
                ("enabled", true.into()),
            ],
        );
    }
    let pending = app
        .world()
        .resource::<jackdaw_editor_launcher::launcher::ExtensionsView>()
        .pending
        .clone();
    assert_eq!(
        pending
            .keys()
            .map(jackdaw_editor_launcher::launcher::ExtensionItem::id)
            .collect::<Vec<_>>(),
        ["navmesh"],
        "a missing extension and an incompatible module cannot be toggled; the module change waits"
    );
    let untouched = std::fs::read_to_string(&manifest_path).unwrap();
    assert!(
        untouched.contains("navmesh = false"),
        "nothing is written before Apply"
    );

    run(&mut app, "launcher.extensions_apply", &[]);
    let manifest = jackdaw_project_build::project_manifest::ProjectManifest::read(&project);
    assert_eq!(
        manifest
            .modules
            .as_ref()
            .and_then(|table| table.get("navmesh")),
        Some(&true)
    );
    assert!(
        app.world()
            .resource::<jackdaw_editor_launcher::launcher::ExtensionsView>()
            .pending
            .is_empty()
    );
}

#[test]
fn an_idle_launcher_spawns_and_rebuilds_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = launcher_app();
    pinned_project(dir.path(), "idle-project", "0.30.0");
    refresh(&mut app);
    for _ in 0..10 {
        app.update();
    }
    let nodes = |app: &mut App| -> std::collections::BTreeSet<Entity> {
        app.world_mut()
            .query_filtered::<Entity, With<Node>>()
            .iter(app.world())
            .collect()
    };
    let before = nodes(&mut app);
    for _ in 0..30 {
        app.update();
    }
    assert_eq!(before, nodes(&mut app), "the idle launcher keeps its nodes");
}

#[test]
fn a_module_description_is_the_widest_part_of_its_row_in_a_narrow_window() {
    let mut app = launcher_app();
    let (window, mut state) = app
        .world_mut()
        .query_filtered::<(Entity, &mut Window), With<PrimaryWindow>>()
        .single_mut(app.world_mut())
        .expect("headless apps still have a primary window");
    state.resolution = bevy::window::WindowResolution::new(950, 720);
    app.world_mut().write_message(bevy::window::WindowResized {
        window,
        width: 950.0,
        height: 720.0,
    });
    run(
        &mut app,
        "launcher.new_project",
        &[("template", "3d".to_string().into())],
    );
    for _ in 0..8 {
        app.update();
    }
    let catalog = jackdaw_project_build::modules::ModuleCatalog::builtin();
    for module in catalog.modules() {
        let text = app
            .world_mut()
            .query::<(Entity, &Text)>()
            .iter(app.world())
            .find_map(|(entity, text)| text.0.starts_with(&module.description).then_some(entity))
            .unwrap_or_else(|| panic!("the page describes {}", module.id));
        let parent = |entity: Entity| app.world().get::<ChildOf>(entity).unwrap().parent();
        let column = parent(text);
        let row = parent(column);
        let width = |entity: Entity| {
            app.world()
                .get::<bevy::ui::ComputedNode>(entity)
                .expect("laid out")
                .size()
                .x
        };
        let others: Vec<f32> = app
            .world()
            .get::<Children>(row)
            .unwrap()
            .iter()
            .filter(|&child| child != column)
            .map(width)
            .collect();
        assert!(
            others.iter().all(|&other| width(column) > other),
            "{}: the description gets {} of a {} row beside {others:?}",
            module.id,
            width(column),
            width(row),
        );
    }
}

/// The prepared Bevy build in the setup row, built with a cargo that reports
/// two of three units and finishes once the test lets it.
#[cfg(unix)]
mod prepared_build {
    use super::*;
    use jackdaw_editor_launcher::launcher::NewProjectForm;
    use jackdaw_editor_launcher::launcher::prepared_build::{
        PreparedBuild, PreparedBuildState, PreparedBuildTools,
    };
    use jackdaw_project_build::warm::{WarmKey, WarmSet, warm_root};

    const FAKE_CARGO: &str = r#"
case "$1" in
locate-project)
  echo "$PWD/Cargo.toml" ;;
build)
  for n in 1 2; do echo "{\"reason\":\"compiler-artifact\",\"target\":{\"name\":\"unit$n\"},\"fresh\":false}"; done
  while [ ! -f ../go ]; do sleep 0.05; done
  mkdir -p target/debug/build/serde/0f1a/fingerprint ;;
tree)
  printf 'prepared-bevy v0.1.0\nbevy v0.19.0\nserde v1.0.0\n' ;;
esac
"#;

    fn set_for(editor: &str) -> Result<WarmSet, String> {
        isolated();
        let root = warm_root().ok_or("no folder for the prepared Bevy build")?;
        Ok(WarmSet::new(
            &root,
            WarmKey {
                editor: editor.to_string(),
                bevy: "fake".to_string(),
                rustc: "rustc 0.0.0-fake".to_string(),
                cargo: "cargo 0.0.0-fake".to_string(),
                target: "fake".to_string(),
            },
        ))
    }

    fn row_set() -> Result<WarmSet, String> {
        set_for("row")
    }

    fn create_set() -> Result<WarmSet, String> {
        set_for("create")
    }

    fn fake_prepare(dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"prepared-bevy\"\n",
        )
        .map_err(|error| error.to_string())
    }

    fn fake_cargo() -> std::process::Command {
        let mut command = std::process::Command::new("sh");
        command.args(["-c", FAKE_CARGO, "sh"]);
        command
    }

    fn app_building_with(set: fn() -> Result<WarmSet, String>) -> App {
        let mut app = launcher_app();
        app.insert_resource(PreparedBuildTools {
            set,
            prepare: fake_prepare,
            cargo: fake_cargo,
        });
        app.update();
        let tools = *app.world().resource::<PreparedBuildTools>();
        assert!(app.world_mut().resource_mut::<PreparedBuild>().look(tools));
        util::update_until(
            &mut app,
            "the look at the set",
            Duration::from_secs(30),
            |app| state(app) == PreparedBuildState::Missing,
        );
        run(&mut app, "launcher.prepared_build_resume", &[]);
        app
    }

    fn texts(app: &mut App) -> Vec<String> {
        app.world_mut()
            .query::<&Text>()
            .iter(app.world())
            .map(|text| text.0.clone())
            .collect()
    }

    fn shows(app: &mut App, line: &str) -> bool {
        texts(app).iter().any(|text| text.contains(line))
    }

    fn state(app: &App) -> PreparedBuildState {
        app.world().resource::<PreparedBuild>().state().clone()
    }

    #[test]
    fn the_setup_row_shows_the_build_running_then_ready() {
        let mut app = app_building_with(row_set);
        util::update_until(
            &mut app,
            "two units counted",
            Duration::from_secs(30),
            |app| shows(app, "2 of 3"),
        );
        assert!(shows(
            &mut app,
            "Preparing Bevy for this editor. This happens once and takes ten to twenty minutes."
        ));
        assert_eq!(state(&app), PreparedBuildState::Building);
        assert!(
            shows(&mut app, "Extension SDK"),
            "the SDK's line stays in the same row"
        );

        std::fs::write(row_set().unwrap().dir().join("go"), b"").unwrap();
        util::update_until(&mut app, "the ready line", Duration::from_secs(30), |app| {
            shows(app, "Bevy is prepared for new projects (")
        });
        assert!(matches!(state(&app), PreparedBuildState::Ready { .. }));
        assert!(!shows(&mut app, "Preparing Bevy for this editor."));
    }

    #[test]
    fn a_game_created_during_the_build_is_told_the_count_and_the_build_pauses() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_building_with(create_set);
        util::update_until(
            &mut app,
            "two units counted",
            Duration::from_secs(30),
            |app| shows(app, "2 of 3"),
        );
        run(
            &mut app,
            "launcher.new_project",
            &[("template", "3d".to_string().into())],
        );
        util::update_until(
            &mut app,
            "the page's note",
            Duration::from_secs(10),
            |app| {
                shows(
                    app,
                    "The prepared Bevy build is not ready yet (2 of 3). A game created now \
                     compiles Bevy itself on its first build",
                )
            },
        );
        run(
            &mut app,
            "launcher.new_project_git",
            &[("enabled", false.into())],
        );
        run(
            &mut app,
            "launcher.new_project_create",
            &[
                ("name", "early_game".to_string().into()),
                ("location", path_value(dir.path())),
            ],
        );
        let project = dir.path().join(
            jackdaw_editor_core::scaffold::validated_project_name("early_game")
                .expect("a usable name"),
        );
        util::update_until(
            &mut app,
            "the new project to open",
            Duration::from_secs(60),
            |app| {
                app.world()
                    .get_resource::<jackdaw_editor_core::project::ProjectRoot>()
                    .is_some_and(|root| root.root == project)
            },
        );
        assert_eq!(
            app.world().resource::<NewProjectForm>().status,
            None,
            "the page keeps no line about a project that already opened"
        );
        assert!(
            !project.join("target").exists(),
            "nothing was copied into the project"
        );
        util::update_until(
            &mut app,
            "the build to pause while the project is open",
            Duration::from_secs(10),
            |app| state(app) == PreparedBuildState::Paused,
        );
        assert!(
            !app.world().resource::<PreparedBuild>().paused(),
            "the launcher carries it on, so no pause is remembered"
        );
    }
}
