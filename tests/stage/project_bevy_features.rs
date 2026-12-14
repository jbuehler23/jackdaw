//! File > Bevy Features: the dialog shows what the game's Cargo.toml asks of
//! Bevy and what the rest of the game's graph turns on, and
//! `project.set_bevy_features` rewrites the manifest and nothing else.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use bevy::prelude::*;
use bevy::ui::{Checked, InteractionDisabled};
use jackdaw::project::{ProjectConfig, ProjectRoot};
use jackdaw::project_bevy_features::{
    BevyCatalogCache, BevyFeatureToggle, BevyFeaturesDialog, CatalogState,
};
use jackdaw_api::prelude::*;
use jackdaw_feathers::dialog::{DialogChoice, EditorDialog, OpenDialogEvent, answer_dialog};
use jackdaw_project_build::bevy_features::{
    BevyCatalog, BevyFeatures, BevyManifest, CachedCatalog, read_manifest,
};

use crate::util::{self, OperatorResultExt as _};

const MANIFEST: &str = "[package]\nname = \"game\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
                        [dependencies]\n\
                        # the engine\n\
                        bevy = { version = \"0.20\", default-features = false, features = [\"2d\", \"ui\"] }\n\
                        serde = \"1\"\n";

fn open(app: &mut App, root: &Path) {
    app.world_mut().insert_resource(ProjectRoot {
        root: root.to_path_buf(),
        config: ProjectConfig::default(),
    });
    app.update();
}

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("Cargo.toml"), MANIFEST).expect("manifest");
    dir
}

fn only(names: &[&str]) -> BevyFeatures {
    BevyFeatures {
        default_features: false,
        features: names.iter().map(ToString::to_string).collect(),
    }
}

/// A Bevy offering the listed groups, with `forced` turned on by the rest of
/// the game's graph.
fn catalog(forced: &[&str]) -> BevyCatalog {
    let table: BTreeMap<String, Vec<String>> = [
        ("default", vec!["2d", "3d", "ui", "audio"]),
        ("2d", vec!["bevy_sprite"]),
        ("3d", vec!["bevy_pbr"]),
        ("ui", vec!["bevy_ui"]),
        ("audio", vec!["bevy_audio", "vorbis"]),
        ("audio-all-formats", vec!["bevy_audio", "vorbis", "mp3"]),
        ("bevy_gltf", vec![]),
        ("file_watcher", vec![]),
        ("bevy_dev_tools", vec![]),
        ("dynamic_linking", vec![]),
    ]
    .into_iter()
    .map(|(name, includes)| {
        (
            name.to_string(),
            includes.into_iter().map(str::to_string).collect(),
        )
    })
    .collect();
    BevyCatalog::new(table, forced.iter().map(ToString::to_string))
}

/// Make `catalog` the one the editor already read for the project at `root`.
fn known(app: &mut App, root: &Path, catalog: BevyCatalog) {
    let manifest = BevyManifest::load(&root.join("Cargo.toml")).expect("the manifest reads");
    let cached = CachedCatalog::new(root, &manifest, catalog).expect("the catalog caches");
    app.world_mut().resource_mut::<BevyCatalogCache>().0 = Some(cached);
}

/// Each listed feature's checkbox: whether it is ticked and whether it is
/// disabled.
fn toggles(app: &mut App) -> Vec<(String, bool, bool)> {
    app.world_mut()
        .query::<(&BevyFeatureToggle, Has<Checked>, Has<InteractionDisabled>)>()
        .iter(app.world())
        .map(|(toggle, checked, disabled)| (toggle.feature.clone(), checked, disabled))
        .collect()
}

fn texts(app: &mut App) -> Vec<String> {
    app.world_mut()
        .query::<&Text>()
        .iter(app.world())
        .map(|text| text.0.clone())
        .collect()
}

fn show_dialog(app: &mut App) {
    app.world_mut()
        .operator("project.bevy_features")
        .call()
        .expect("project.bevy_features dispatches")
        .assert_finished();
    util::update_until(
        app,
        "the Bevy features dialog to read the project",
        Duration::from_secs(60),
        |app| {
            app.world()
                .get_resource::<BevyFeaturesDialog>()
                .is_some_and(|dialog| dialog.catalog != CatalogState::Reading)
                && !toggles(app).is_empty()
        },
    );
}

fn dialog_entity(app: &mut App) -> Entity {
    app.world_mut()
        .query_filtered::<Entity, With<EditorDialog>>()
        .single(app.world())
        .expect("one dialog is up")
}

fn answer(app: &mut App, choice: DialogChoice) {
    let dialog = dialog_entity(app);
    let mut commands = app.world_mut().commands();
    answer_dialog(&mut commands, dialog, choice);
    app.world_mut().flush();
    app.update();
}

fn checkbox(shown: &[(String, bool, bool)], feature: &str) -> Option<(bool, bool)> {
    shown
        .iter()
        .find(|(name, ..)| name == feature)
        .map(|(_, checked, disabled)| (*checked, *disabled))
}

#[test]
fn the_dialog_ticks_what_the_manifest_asks_for_and_locks_what_the_graph_turns_on() {
    let dir = project();
    let mut app = util::editor_test_app();
    open(&mut app, dir.path());
    known(&mut app, dir.path(), catalog(&["bevy_gltf", "bevy_audio"]));
    show_dialog(&mut app);

    let dialog = app.world().resource::<BevyFeaturesDialog>();
    assert_eq!(dialog.chosen, Some(only(&["2d", "ui"])));
    let shown = toggles(&mut app);
    assert_eq!(checkbox(&shown, "2d"), Some((true, false)), "{shown:?}");
    assert_eq!(checkbox(&shown, "3d"), Some((false, false)), "{shown:?}");
    assert_eq!(
        checkbox(&shown, "bevy_gltf"),
        Some((true, true)),
        "{shown:?}"
    );
    assert!(
        texts(&mut app)
            .iter()
            .any(|text| text.starts_with("Always on")),
        "a locked row says why"
    );
}

#[test]
fn a_feature_nothing_else_turns_on_can_be_ticked() {
    let dir = project();
    let mut app = util::editor_test_app();
    open(&mut app, dir.path());
    known(&mut app, dir.path(), catalog(&[]));
    show_dialog(&mut app);

    let shown = toggles(&mut app);
    assert_eq!(
        checkbox(&shown, "bevy_gltf"),
        Some((false, false)),
        "{shown:?}"
    );
}

#[test]
fn setting_bevy_features_rewrites_the_manifest_and_keeps_the_rest() {
    let dir = project();
    let manifest = dir.path().join("Cargo.toml");
    let mut app = util::editor_test_app();
    open(&mut app, dir.path());

    app.world_mut()
        .operator("project.set_bevy_features")
        .param("features", "3d, file_watcher".to_string())
        .param("default_features", false)
        .call()
        .expect("project.set_bevy_features dispatches")
        .assert_finished();
    app.update();

    assert_eq!(
        read_manifest(&manifest).expect("the manifest reads"),
        only(&["3d", "file_watcher"])
    );
    let text = std::fs::read_to_string(&manifest).expect("the manifest");
    assert!(text.contains("# the engine\n"), "{text}");
    assert!(text.contains("serde = \"1\"\n"), "{text}");

    app.world_mut()
        .operator("project.set_bevy_features")
        .param("features", String::new())
        .call()
        .expect("project.set_bevy_features dispatches")
        .assert_finished();
    assert_eq!(
        read_manifest(&manifest).expect("the manifest reads"),
        BevyFeatures::default()
    );
}

#[test]
fn a_feature_the_projects_bevy_lacks_is_refused() {
    let dir = project();
    let manifest = dir.path().join("Cargo.toml");
    let mut app = util::editor_test_app();
    open(&mut app, dir.path());
    known(&mut app, dir.path(), catalog(&[]));

    app.world_mut()
        .operator("project.set_bevy_features")
        .param("features", "3d, made_up".to_string())
        .param("default_features", false)
        .call()
        .expect("project.set_bevy_features dispatches")
        .assert_cancelled();
    assert_eq!(
        std::fs::read_to_string(&manifest).expect("manifest"),
        MANIFEST
    );
}

#[test]
fn a_manifest_shape_it_cannot_edit_is_left_alone() {
    let dir = tempfile::tempdir().expect("tempdir");
    let manifest = dir.path().join("Cargo.toml");
    let text = "[package]\nname = \"game\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
                [target.'cfg(unix)'.dependencies]\nbevy = \"0.20\"\n";
    std::fs::write(&manifest, text).expect("manifest");
    let mut app = util::editor_test_app();
    open(&mut app, dir.path());

    app.world_mut()
        .operator("project.set_bevy_features")
        .param("features", "3d".to_string())
        .call()
        .expect("project.set_bevy_features dispatches")
        .assert_cancelled();
    assert_eq!(std::fs::read_to_string(&manifest).expect("manifest"), text);
}

#[test]
fn a_save_refused_because_the_file_changed_keeps_the_dialog_and_the_choice() {
    let dir = project();
    let manifest = dir.path().join("Cargo.toml");
    let mut app = util::editor_test_app();
    open(&mut app, dir.path());
    known(&mut app, dir.path(), catalog(&[]));
    show_dialog(&mut app);

    app.world_mut().resource_mut::<BevyFeaturesDialog>().chosen = Some(only(&["3d"]));
    let edited = format!("{MANIFEST}rand = \"0.9\"\n");
    std::fs::write(&manifest, &edited).expect("manifest");
    let first = dialog_entity(&mut app);
    answer(&mut app, DialogChoice::Action);

    util::update_until(
        &mut app,
        "the dialog to come back with the error",
        Duration::from_secs(30),
        |app| {
            app.world()
                .get_resource::<BevyFeaturesDialog>()
                .is_some_and(|dialog| dialog.dialog.is_some())
                && !toggles(app).is_empty()
        },
    );
    assert_ne!(dialog_entity(&mut app), first);
    let dialog = app.world().resource::<BevyFeaturesDialog>();
    assert_eq!(dialog.chosen, Some(only(&["3d"])));
    let error = dialog.error.clone().unwrap_or_default();
    assert!(error.contains("changed on disk"), "{error}");
    assert!(texts(&mut app).contains(&error));
    assert_eq!(
        std::fs::read_to_string(&manifest).expect("manifest"),
        edited
    );
}

#[test]
fn another_open_dialog_is_left_alone_and_bevy_features_opens_after_it() {
    let dir = project();
    let mut app = util::editor_test_app();
    open(&mut app, dir.path());
    known(&mut app, dir.path(), catalog(&[]));
    app.world_mut()
        .trigger(OpenDialogEvent::new("Something else", "OK"));
    for _ in 0..3 {
        app.update();
    }

    app.world_mut()
        .operator("project.bevy_features")
        .call()
        .expect("project.bevy_features dispatches")
        .assert_finished();
    for _ in 0..3 {
        app.update();
    }
    assert!(
        toggles(&mut app).is_empty(),
        "the other dialog is not filled"
    );
    assert!(app.world().get_resource::<BevyFeaturesDialog>().is_none());

    answer(&mut app, DialogChoice::Action);
    assert!(
        app.world().get_resource::<BevyFeaturesDialog>().is_none(),
        "answering the other dialog saves nothing"
    );
    show_dialog(&mut app);
    assert_eq!(
        app.world().resource::<BevyFeaturesDialog>().chosen,
        Some(only(&["2d", "ui"]))
    );
}
