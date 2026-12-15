//! Launcher-side scaffolding entry point.
//!
//! New projects come from the templates embedded in the binary (see
//! [`jackdaw_editor_core::scaffold`]); this module adds the launcher's thin wrapper.

use std::path::{Path, PathBuf};

pub use jackdaw_scaffold::dev_checkout::jackdaw_dev_checkout;

/// Create `<location>/<name>` from an embedded template, a game using
/// `modules`, and return the created project directory.
pub fn scaffold_project(
    name: &str,
    location: &Path,
    kind: jackdaw_editor_core::scaffold::TemplateKind,
    modules: &jackdaw_project_build::modules::ModuleSet,
) -> Result<PathBuf, jackdaw_editor_core::scaffold::ScaffoldError> {
    scaffold_project_with(
        name,
        location,
        kind,
        modules,
        jackdaw_editor_core::scaffold::StarterScene::default(),
        true,
    )
}

/// As [`scaffold_project`], with the game's starter scene chosen and the
/// git repository optional.
pub fn scaffold_project_with(
    name: &str,
    location: &Path,
    kind: jackdaw_editor_core::scaffold::TemplateKind,
    modules: &jackdaw_project_build::modules::ModuleSet,
    starter: jackdaw_editor_core::scaffold::StarterScene,
    git: bool,
) -> Result<PathBuf, jackdaw_editor_core::scaffold::ScaffoldError> {
    scaffold_project_choosing(name, location, kind, modules, starter, git, None)
}

/// As [`scaffold_project_with`], with the game asking for `bevy_features`
/// when given.
pub fn scaffold_project_choosing(
    name: &str,
    location: &Path,
    kind: jackdaw_editor_core::scaffold::TemplateKind,
    modules: &jackdaw_project_build::modules::ModuleSet,
    starter: jackdaw_editor_core::scaffold::StarterScene,
    git: bool,
    bevy_features: Option<&jackdaw_project_build::bevy_features::BevyFeatures>,
) -> Result<PathBuf, jackdaw_editor_core::scaffold::ScaffoldError> {
    scaffold_project_reporting(
        name,
        location,
        kind,
        modules,
        starter,
        git,
        bevy_features,
        &mut |_| {},
    )
    .map(|(dest, _)| dest)
}

/// As [`scaffold_project_choosing`], handing `fill_progress` the progress of
/// copying the prepared Bevy build into a game. Returns the project and, for
/// a game, what the copy did.
pub fn scaffold_project_reporting(
    name: &str,
    location: &Path,
    kind: jackdaw_editor_core::scaffold::TemplateKind,
    modules: &jackdaw_project_build::modules::ModuleSet,
    starter: jackdaw_editor_core::scaffold::StarterScene,
    git: bool,
    bevy_features: Option<&jackdaw_project_build::bevy_features::BevyFeatures>,
    fill_progress: &mut dyn FnMut(jackdaw_project_build::warm::FillProgress),
) -> Result<
    (PathBuf, Option<jackdaw_project_build::warm::FillReport>),
    jackdaw_editor_core::scaffold::ScaffoldError,
> {
    // The default location is a guess (`~/Projects`) that does not
    // exist on a fresh machine, so refusing here failed the very first
    // New Game a downloaded jackdaw ever sees, for a path the user
    // never chose. Creating it is what `cargo new` effectively does.
    if !location.is_dir() {
        std::fs::create_dir_all(location).map_err(|error| {
            jackdaw_editor_core::scaffold::ScaffoldError::Io(format!(
                "could not create {}: {error}",
                location.display()
            ))
        })?;
    }
    let dest = location.join(name);
    jackdaw_editor_core::scaffold::scaffold_new_project_choosing(
        &dest,
        name,
        kind,
        modules,
        bevy_features,
    )?;
    let mut report = None;
    if kind == jackdaw_editor_core::scaffold::TemplateKind::Game {
        jackdaw_editor_core::scaffold::write_starter_scene(&dest, starter)?;
        let filled = jackdaw_project_build::warm::fill(
            &dest,
            jackdaw_project_build::warm::LockfileSeeding::IfMissing,
            fill_progress,
        );
        bevy::log::info!("{}: {}", dest.display(), filled.summary());
        if let Some(hint) = filled.hint() {
            bevy::log::info!("{hint}");
        }
        report = Some(filled);
    }
    // Parity with `jd new`, which inits a repository the way `cargo new`
    // does. Two entry points producing differently-set-up projects is a
    // difference nobody can see until they try to commit.
    if git {
        jackdaw_editor_core::scaffold::init_git_repository(&dest);
    }
    Ok((dest, report))
}
