//! The build directory a game build shares with the developer's own cargo
//! builds of the project, so the project's dependencies compile once for both.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use jackdaw_env::user_toolchain_command;

use crate::binary::{cargo_home, config_files, detach_from_host_build, game_target_dir, read_toml};
use crate::build::build_running;

/// A cargo release, as `major.minor`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) struct CargoVersion {
    major: u32,
    minor: u32,
}

/// The first cargo release with a stable `build.build-dir`.
const BUILD_DIR_SINCE: CargoVersion = CargoVersion {
    major: 1,
    minor: 91,
};

/// The release `cargo -V` printed, such as `cargo 1.100.0 (3acc79c0c 2026-11-05)`.
pub(crate) fn parse_cargo_version(text: &str) -> Option<CargoVersion> {
    let version = text.split_whitespace().nth(1)?;
    let mut parts = version.split(['.', '-']);
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some(CargoVersion { major, minor })
}

/// Whether a cargo of `version` takes `build.build-dir`. An unknown version
/// does not.
pub(crate) fn supports_build_dir(version: Option<CargoVersion>) -> bool {
    version.is_some_and(|version| version >= BUILD_DIR_SINCE)
}

/// The release of the cargo that builds the project at `project_root`.
pub(crate) fn project_cargo_version(project_root: &Path) -> Option<CargoVersion> {
    let mut command = user_toolchain_command("cargo");
    command.arg("-V").current_dir(project_root);
    detach_from_host_build(&mut command);
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    parse_cargo_version(&String::from_utf8_lossy(&output.stdout))
}

/// The cargo variables that place a developer's build.
#[derive(Clone, Default, Debug)]
pub(crate) struct BuildDirEnv {
    /// `CARGO_BUILD_BUILD_DIR`.
    pub(crate) build_dir: Option<OsString>,
    /// `CARGO_TARGET_DIR`.
    pub(crate) target_dir: Option<OsString>,
    /// `CARGO_BUILD_TARGET_DIR`.
    pub(crate) build_target_dir: Option<OsString>,
}

impl BuildDirEnv {
    /// The variables of this process.
    fn of_this_process() -> Self {
        Self::from_vars(|name| std::env::var_os(name))
    }

    /// The variables `var` holds. A process cargo launched carries the
    /// placement of its own build, not the developer's, so it reads none.
    fn from_vars(var: impl Fn(&str) -> Option<OsString>) -> Self {
        let launched_by_cargo =
            var("CARGO_MANIFEST_DIR").is_some() || var("CARGO_PKG_NAME").is_some();
        if launched_by_cargo {
            return Self::default();
        }
        Self {
            build_dir: var("CARGO_BUILD_BUILD_DIR"),
            target_dir: var("CARGO_TARGET_DIR"),
            build_target_dir: var("CARGO_BUILD_TARGET_DIR"),
        }
    }
}

/// A path setting and the folder a relative value is taken from.
struct PathSetting {
    value: OsString,
    base: PathBuf,
}

impl PathSetting {
    /// The setting as `build.build-dir` takes it: absolute, or starting with
    /// one of cargo's path templates, which cargo expands itself.
    fn resolved(self) -> Option<String> {
        let value = self.value.into_string().ok()?;
        if value.starts_with('{') || Path::new(&value).is_absolute() {
            return Some(value);
        }
        self.base.join(value).into_os_string().into_string().ok()
    }
}

/// The build directory the developer's own cargo uses for the project at
/// `project_root`, in the form `build.build-dir` takes.
///
/// Cargo takes `CARGO_BUILD_BUILD_DIR`, then `build.build-dir` from the nearest
/// config file, then the target directory: `CARGO_TARGET_DIR`,
/// `CARGO_BUILD_TARGET_DIR`, `build.target-dir` from the nearest config file,
/// and last `target` in the workspace root. A relative path in a config file
/// is taken from the folder holding its `.cargo`, and one in a variable from
/// the project. `None` when the directory is unknown or is not UTF-8.
pub(crate) fn developer_build_dir(
    project_root: &Path,
    cargo_home: Option<&Path>,
    env: &BuildDirEnv,
    workspace_root: impl FnOnce() -> Option<PathBuf>,
) -> Option<String> {
    let configs: Vec<(toml::Value, PathBuf)> = config_files(project_root, cargo_home)
        .into_iter()
        .filter_map(|file| {
            let base = file.parent()?.parent()?.to_path_buf();
            Some((read_toml(&file)?, base))
        })
        .collect();
    let configured = |key: &str| {
        configs.iter().find_map(|(config, base)| {
            let value = config.get("build")?.get(key)?.as_str()?;
            (!value.is_empty()).then(|| PathSetting {
                value: value.into(),
                base: base.clone(),
            })
        })
    };
    let variable = |value: &Option<OsString>| {
        value
            .as_ref()
            .filter(|value| !value.is_empty())
            .map(|value| PathSetting {
                value: value.clone(),
                base: project_root.to_path_buf(),
            })
    };
    let setting = variable(&env.build_dir)
        .or_else(|| configured("build-dir"))
        .or_else(|| variable(&env.target_dir))
        .or_else(|| variable(&env.build_target_dir))
        .or_else(|| configured("target-dir"))
        .or_else(|| {
            workspace_root().map(|root| PathSetting {
                value: root.join("target").into_os_string(),
                base: root,
            })
        })?;
    setting.resolved()
}

/// `value` as a TOML basic string.
pub(crate) fn toml_string(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for character in value.chars() {
        match character {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            control if control.is_control() => {
                let _ = write!(quoted, "\\u{:04X}", u32::from(control));
            }
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

/// The `--config` argument that puts a build's intermediate artifacts in
/// `build_dir`.
pub(crate) fn build_dir_config(build_dir: &str) -> String {
    format!("build.build-dir={}", toml_string(build_dir))
}

/// The build directory a game build of `project_root` shares with the
/// developer's own builds, or `None` when the project's cargo does not take
/// `build.build-dir` or the directory is unknown.
pub(crate) fn shared_build_dir(project_root: &Path) -> Option<String> {
    if !supports_build_dir(project_cargo_version(project_root)) {
        return None;
    }
    developer_build_dir(
        project_root,
        cargo_home().as_deref(),
        &BuildDirEnv::of_this_process(),
        || {
            crate::bevy_source::workspace_manifest(project_root)
                .ok()?
                .parent()
                .map(Path::to_path_buf)
        },
    )
}

/// Folders cargo keeps intermediate artifacts in, inside a profile folder.
const INTERMEDIATE_DIRS: [&str; 4] = ["deps", "build", ".fingerprint", "incremental"];

/// Marks a game folder whose earlier intermediate folders were dealt with.
const INTERMEDIATES_CLEANED: &str = ".intermediates-cleaned";

/// What became of the intermediate folders a game build left in its own
/// folder while it built there alone.
#[derive(Debug)]
pub(crate) enum IntermediatesCleanup {
    /// These folders were removed.
    Removed(Vec<PathBuf>),
    /// The folders were left, for this reason.
    Left(String),
    /// Removing them failed.
    Failed(std::io::Error),
    /// An earlier build dealt with them.
    Done,
    /// A cargo build is running in the game's folder; the next build tries
    /// again.
    Busy,
}

/// Remove the intermediate folders a game build left in its own folder under
/// `jackdaw_dir` before it shared `build_dir`, once per folder and never
/// while a cargo build runs there. Call after a shared build succeeded.
pub(crate) fn clean_unshared_intermediates(
    project_root: &Path,
    jackdaw_dir: &Path,
    build_dir: &str,
) -> IntermediatesCleanup {
    let target_dir = game_target_dir(jackdaw_dir);
    let marker = target_dir.join(INTERMEDIATES_CLEANED);
    if marker.exists() {
        return IntermediatesCleanup::Done;
    }
    if build_running(&target_dir) {
        return IntermediatesCleanup::Busy;
    }
    let effective = cargo_build_directory(project_root, build_dir);
    let cleanup = match removable_intermediates(jackdaw_dir, build_dir, effective.as_deref()) {
        Ok(dirs) => remove_all(dirs),
        Err(reason) => IntermediatesCleanup::Left(reason),
    };
    if !matches!(cleanup, IntermediatesCleanup::Failed(_)) {
        let _ = std::fs::write(&marker, "");
    }
    cleanup
}

fn remove_all(dirs: Vec<PathBuf>) -> IntermediatesCleanup {
    for dir in &dirs {
        if let Err(error) = std::fs::remove_dir_all(dir) {
            return IntermediatesCleanup::Failed(error);
        }
    }
    IntermediatesCleanup::Removed(dirs)
}

/// The build directory cargo uses for a build of `project_root` that sets
/// `build.build-dir` to `build_dir`, as `cargo metadata` reports it.
pub(crate) fn cargo_build_directory(project_root: &Path, build_dir: &str) -> Option<String> {
    let mut command = user_toolchain_command("cargo");
    command
        .args(["metadata", "--no-deps", "--format-version", "1", "--config"])
        .arg(build_dir_config(build_dir))
        .current_dir(project_root);
    detach_from_host_build(&mut command);
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    metadata
        .get("build_directory")?
        .as_str()
        .map(str::to_string)
}

/// The intermediate folders in the dev profile folder of the game's own folder
/// under `jackdaw_dir` that are safe to remove, or why none are. `configured`
/// is the build directory the build was given and `effective` the one cargo
/// reported for it. Nothing is removed when the build directory is set with a
/// template, does not exist, or is the game's own folder or inside it, or
/// when any folder from `jackdaw_dir` down to the profile folder is a link.
/// A link among the intermediate folders is left in place.
fn removable_intermediates(
    jackdaw_dir: &Path,
    configured: &str,
    effective: Option<&str>,
) -> Result<Vec<PathBuf>, String> {
    if configured.contains('{') {
        return Err(format!(
            "the build directory {configured} is set with a template"
        ));
    }
    let target_dir = game_target_dir(jackdaw_dir);
    let profile = target_dir.join("debug");
    for dir in [
        jackdaw_dir.to_path_buf(),
        jackdaw_dir.join("target"),
        target_dir.clone(),
        profile.clone(),
    ] {
        let Ok(metadata) = std::fs::symlink_metadata(&dir) else {
            return Ok(Vec::new());
        };
        if !metadata.is_dir() {
            return Err(format!("{} is a link or not a folder", dir.display()));
        }
    }
    let build_dir = effective.unwrap_or(configured);
    let build = dunce::canonicalize(build_dir)
        .ok()
        .filter(|build| build.is_dir())
        .ok_or_else(|| format!("the build directory {build_dir} is not a folder"))?;
    let game = dunce::canonicalize(&target_dir).map_err(|error| error.to_string())?;
    if build.starts_with(&game) {
        return Err(format!(
            "the build directory {build_dir} is in the game's own folder"
        ));
    }
    Ok(INTERMEDIATE_DIRS
        .iter()
        .map(|name| profile.join(name))
        .filter(|dir| std::fs::symlink_metadata(dir).is_ok_and(|metadata| metadata.is_dir()))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, contents: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    fn resolve(project: &Path, home: Option<&Path>, env: &BuildDirEnv) -> Option<String> {
        developer_build_dir(project, home, env, || Some(project.to_path_buf()))
    }

    fn path_string(path: PathBuf) -> Option<String> {
        path.into_os_string().into_string().ok()
    }

    #[test]
    fn a_project_with_no_settings_builds_in_its_workspace_target() {
        let project = tempfile::tempdir().unwrap();
        assert_eq!(
            resolve(project.path(), None, &BuildDirEnv::default()),
            path_string(project.path().join("target"))
        );
        assert_eq!(
            developer_build_dir(project.path(), None, &BuildDirEnv::default(), || None),
            None
        );
    }

    #[test]
    fn a_configured_build_dir_is_taken_from_the_folder_holding_its_config() {
        let parent = tempfile::tempdir().unwrap();
        let project = parent.path().join("game");
        write(
            &parent.path().join(".cargo/config.toml"),
            "[build]\nbuild-dir = \"shared\"\ntarget-dir = \"out\"\n",
        );
        std::fs::create_dir_all(&project).unwrap();
        assert_eq!(
            resolve(&project, None, &BuildDirEnv::default()),
            path_string(parent.path().join("shared"))
        );
    }

    #[test]
    fn the_nearest_config_outranks_a_parent_and_cargo_home() {
        let parent = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let project = parent.path().join("game");
        let home_cargo = home.path().join(".cargo");
        std::fs::create_dir_all(&project).unwrap();
        let build_dir = |value: &str| format!("[build]\nbuild-dir = \"{value}\"\n");

        write(&home_cargo.join("config.toml"), &build_dir("from-home"));
        assert_eq!(
            resolve(&project, Some(&home_cargo), &BuildDirEnv::default()),
            path_string(home.path().join("from-home"))
        );
        write(
            &parent.path().join(".cargo/config.toml"),
            &build_dir("from-parent"),
        );
        assert_eq!(
            resolve(&project, Some(&home_cargo), &BuildDirEnv::default()),
            path_string(parent.path().join("from-parent"))
        );
        write(&project.join(".cargo/config"), &build_dir("from-project"));
        assert_eq!(
            resolve(&project, Some(&home_cargo), &BuildDirEnv::default()),
            path_string(project.join("from-project"))
        );
    }

    #[test]
    fn the_build_dir_variable_outranks_every_config_file() {
        let project = tempfile::tempdir().unwrap();
        write(
            &project.path().join(".cargo/config.toml"),
            "[build]\nbuild-dir = \"configured\"\n",
        );
        let env = BuildDirEnv {
            build_dir: Some("from-variable".into()),
            target_dir: Some("target-variable".into()),
            ..BuildDirEnv::default()
        };
        assert_eq!(
            resolve(project.path(), None, &env),
            path_string(project.path().join("from-variable"))
        );
    }

    #[test]
    fn a_configured_build_dir_outranks_the_target_dir_variables() {
        let project = tempfile::tempdir().unwrap();
        write(
            &project.path().join(".cargo/config.toml"),
            "[build]\nbuild-dir = \"configured\"\n",
        );
        let env = BuildDirEnv {
            target_dir: Some("target-variable".into()),
            build_target_dir: Some("build-target-variable".into()),
            ..BuildDirEnv::default()
        };
        assert_eq!(
            resolve(project.path(), None, &env),
            path_string(project.path().join("configured"))
        );
    }

    #[test]
    fn without_a_build_dir_the_target_dir_is_used_in_cargos_order() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        write(
            &root.join(".cargo/config.toml"),
            "[build]\ntarget-dir = \"configured-target\"\n",
        );
        let mut env = BuildDirEnv {
            target_dir: Some("target-variable".into()),
            build_target_dir: Some("build-target-variable".into()),
            ..BuildDirEnv::default()
        };
        assert_eq!(
            resolve(root, None, &env),
            path_string(root.join("target-variable"))
        );
        env.target_dir = None;
        assert_eq!(
            resolve(root, None, &env),
            path_string(root.join("build-target-variable"))
        );
        env.build_target_dir = Some(OsString::new());
        assert_eq!(
            resolve(root, None, &env),
            path_string(root.join("configured-target"))
        );
    }

    #[test]
    fn an_absolute_setting_is_kept_as_it_is() {
        let project = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let env = BuildDirEnv {
            build_dir: Some(elsewhere.path().as_os_str().to_owned()),
            ..BuildDirEnv::default()
        };
        assert_eq!(
            resolve(project.path(), None, &env),
            path_string(elsewhere.path().to_path_buf())
        );
    }

    #[test]
    fn a_templated_build_dir_is_left_for_cargo_to_expand() {
        let project = tempfile::tempdir().unwrap();
        write(
            &project.path().join(".cargo/config.toml"),
            "[build]\nbuild-dir = \"{cargo-cache-home}/build/{workspace-path-hash}\"\n",
        );
        assert_eq!(
            resolve(project.path(), None, &BuildDirEnv::default()).as_deref(),
            Some("{cargo-cache-home}/build/{workspace-path-hash}")
        );
    }

    #[test]
    fn a_path_is_quoted_as_a_toml_string_that_reads_back_the_same() {
        for path in [
            r"C:\Users\dev\game\target",
            r#"/home/dev/a "quoted" game/target"#,
            "/home/dev/tab\there",
        ] {
            let config = build_dir_config(path);
            let value: toml::Table = toml::from_str(&config).unwrap();
            let read = value
                .get("build")
                .and_then(|build| build.get("build-dir"))
                .and_then(toml::Value::as_str);
            assert_eq!(read, Some(path), "{config}");
        }
        assert_eq!(toml_string(r"C:\a"), r#""C:\\a""#);
    }

    #[test]
    fn only_a_cargo_that_stabilized_the_build_dir_gets_it() {
        let version = |text| parse_cargo_version(text);
        assert!(supports_build_dir(version(
            "cargo 1.100.0 (3acc79c0c 2026-11-05)"
        )));
        assert!(supports_build_dir(version(
            "cargo 1.91.0 (ea2d97820 2025-10-10)"
        )));
        assert!(supports_build_dir(version(
            "cargo 1.102.0-nightly (abcdef012 2026-12-01)"
        )));
        assert!(supports_build_dir(version("cargo 2.0.0")));
        assert!(!supports_build_dir(version(
            "cargo 1.90.0 (840b83a10 2025-07-30)"
        )));
        assert!(!supports_build_dir(version("cargo 1.9.0")));
        assert!(!supports_build_dir(version("not cargo")));
        assert!(!supports_build_dir(None));
    }

    /// A project's `.jackdaw` whose game folder holds the intermediate
    /// folders of a build made there alone, beside its final files.
    fn game_folder_with_intermediates() -> (tempfile::TempDir, PathBuf) {
        let project = tempfile::tempdir().unwrap();
        let jackdaw_dir = project.path().join(".jackdaw");
        let debug = game_target_dir(&jackdaw_dir).join("debug");
        for name in ["deps", "build/game/abc/out", ".fingerprint", "incremental"] {
            std::fs::create_dir_all(debug.join(name)).unwrap();
        }
        std::fs::create_dir_all(debug.join("examples")).unwrap();
        std::fs::write(debug.join("game"), "binary").unwrap();
        std::fs::write(debug.join("libbevy_dylib.so"), "library").unwrap();
        (project, jackdaw_dir)
    }

    fn debug_dir(jackdaw_dir: &Path) -> PathBuf {
        game_target_dir(jackdaw_dir).join("debug")
    }

    fn dir_string(dir: &tempfile::TempDir) -> String {
        dir.path().to_str().unwrap().to_string()
    }

    #[test]
    fn only_intermediate_folders_are_removed_from_the_games_own_folder_and_only_once() {
        let (project, jackdaw_dir) = game_folder_with_intermediates();
        let shared = tempfile::tempdir().unwrap();

        let cleanup =
            clean_unshared_intermediates(project.path(), &jackdaw_dir, &dir_string(&shared));

        let IntermediatesCleanup::Removed(removed) = cleanup else {
            panic!("the folders are removed, got {cleanup:?}");
        };
        assert_eq!(removed.len(), 4);
        let debug = debug_dir(&jackdaw_dir);
        for name in ["deps", "build", ".fingerprint", "incremental"] {
            assert!(!debug.join(name).exists(), "{name}");
        }
        assert!(debug.join("examples").is_dir());
        assert!(debug.join("game").is_file());
        assert!(debug.join("libbevy_dylib.so").is_file());

        std::fs::create_dir_all(debug.join("deps")).unwrap();
        assert!(matches!(
            clean_unshared_intermediates(project.path(), &jackdaw_dir, &dir_string(&shared)),
            IntermediatesCleanup::Done
        ));
        assert!(debug.join("deps").is_dir());
    }

    #[test]
    fn nothing_is_removed_while_a_cargo_build_runs_in_the_games_folder() {
        let (project, jackdaw_dir) = game_folder_with_intermediates();
        let shared = tempfile::tempdir().unwrap();
        let lock = std::fs::File::create(debug_dir(&jackdaw_dir).join(".cargo-lock")).unwrap();
        lock.lock().unwrap();

        let cleanup =
            clean_unshared_intermediates(project.path(), &jackdaw_dir, &dir_string(&shared));

        assert!(matches!(cleanup, IntermediatesCleanup::Busy), "{cleanup:?}");
        assert!(debug_dir(&jackdaw_dir).join("deps").is_dir());
        drop(lock);
        assert!(matches!(
            clean_unshared_intermediates(project.path(), &jackdaw_dir, &dir_string(&shared)),
            IntermediatesCleanup::Removed(_)
        ));
    }

    #[test]
    fn nothing_is_removed_when_the_build_dir_is_the_games_own_folder() {
        let (_project, jackdaw_dir) = game_folder_with_intermediates();
        let game = game_target_dir(&jackdaw_dir);
        let game = game.to_str().unwrap();
        assert!(removable_intermediates(&jackdaw_dir, game, None).is_err());
        assert!(removable_intermediates(&jackdaw_dir, &format!("{game}/inner"), None).is_err());
        assert!(debug_dir(&jackdaw_dir).join("deps").is_dir());
    }

    #[test]
    fn nothing_is_removed_when_the_build_dir_is_a_template() {
        let (_project, jackdaw_dir) = game_folder_with_intermediates();
        let reason =
            removable_intermediates(&jackdaw_dir, "{workspace-root}/.jackdaw/target/game", None)
                .unwrap_err();
        assert!(reason.contains("template"), "{reason}");
    }

    #[test]
    fn nothing_is_removed_when_the_build_dir_does_not_exist() {
        let (project, jackdaw_dir) = game_folder_with_intermediates();
        let missing = project.path().join("not-built");
        assert!(removable_intermediates(&jackdaw_dir, missing.to_str().unwrap(), None).is_err());
    }

    #[test]
    fn the_effective_build_dir_cargo_reports_is_the_one_checked() {
        let (_project, jackdaw_dir) = game_folder_with_intermediates();
        let shared = tempfile::tempdir().unwrap();
        let game = game_target_dir(&jackdaw_dir);
        assert!(
            removable_intermediates(&jackdaw_dir, &dir_string(&shared), game.to_str()).is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn nothing_is_removed_through_a_linked_folder() {
        let shared = tempfile::tempdir().unwrap();
        for linked in ["target/game/debug", "target/game", "target"] {
            let project = tempfile::tempdir().unwrap();
            let developer = tempfile::tempdir().unwrap();
            let jackdaw_dir = project.path().join(".jackdaw");
            let link = jackdaw_dir.join(linked);
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            let real = developer.path().join("real");
            let below = Path::new("target/game/debug").strip_prefix(linked).unwrap();
            let deps = real.join(below).join("deps");
            std::fs::create_dir_all(&deps).unwrap();
            std::os::unix::fs::symlink(&real, &link).unwrap();

            let found = removable_intermediates(&jackdaw_dir, &dir_string(&shared), None);

            assert!(found.is_err(), "{linked}: {found:?}");
            assert!(deps.is_dir(), "{linked}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_intermediate_folder_is_left_with_its_contents() {
        let (_project, jackdaw_dir) = game_folder_with_intermediates();
        let shared = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::write(elsewhere.path().join("keep"), "kept").unwrap();
        let deps = debug_dir(&jackdaw_dir).join("deps");
        std::fs::remove_dir_all(&deps).unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), &deps).unwrap();

        let found = removable_intermediates(&jackdaw_dir, &dir_string(&shared), None).unwrap();

        assert!(!found.contains(&deps));
        assert_eq!(found.len(), 3);
        assert!(elsewhere.path().join("keep").is_file());
    }

    #[test]
    fn a_process_cargo_launched_reads_no_build_placement() {
        let vars = |launched: bool| {
            move |name: &str| -> Option<OsString> {
                match name {
                    "CARGO_MANIFEST_DIR" if launched => Some("/editor".into()),
                    "CARGO_BUILD_BUILD_DIR" => Some("/shared".into()),
                    "CARGO_TARGET_DIR" => Some("/target".into()),
                    "CARGO_BUILD_TARGET_DIR" => Some("/build-target".into()),
                    _ => None,
                }
            }
        };
        let launched = BuildDirEnv::from_vars(vars(true));
        assert_eq!(launched.build_dir, None);
        assert_eq!(launched.target_dir, None);
        assert_eq!(launched.build_target_dir, None);

        let shell = BuildDirEnv::from_vars(vars(false));
        assert_eq!(
            shell.build_dir.as_deref(),
            Some(std::ffi::OsStr::new("/shared"))
        );
        assert_eq!(
            shell.target_dir.as_deref(),
            Some(std::ffi::OsStr::new("/target"))
        );
        assert_eq!(
            shell.build_target_dir.as_deref(),
            Some(std::ffi::OsStr::new("/build-target"))
        );
    }

    /// The build directory `cargo metadata` reports for `project`, as a
    /// developer's cargo there sees it.
    fn cargo_build_directory(project: &Path) -> Option<String> {
        let mut command = user_toolchain_command("cargo");
        command
            .args(["metadata", "--no-deps", "--format-version", "1"])
            .current_dir(project);
        detach_from_host_build(&mut command);
        command.env_remove("CARGO_BUILD_BUILD_DIR");
        let output = command.output().ok()?;
        assert!(output.status.success(), "{output:?}");
        let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
        metadata["build_directory"].as_str().map(str::to_string)
    }

    #[test]
    fn the_build_dir_is_the_one_cargo_reports() {
        let temp = tempfile::tempdir().unwrap();
        let parent = dunce::canonicalize(temp.path()).unwrap();
        let project = parent.join("game");
        write(
            &project.join("Cargo.toml"),
            "[package]\nname = \"game\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n",
        );
        write(&project.join("src/main.rs"), "fn main() {}\n");
        let ours = || {
            developer_build_dir(
                &project,
                cargo_home().as_deref(),
                &BuildDirEnv::default(),
                || {
                    crate::bevy_source::workspace_manifest(&project)
                        .ok()?
                        .parent()
                        .map(Path::to_path_buf)
                },
            )
        };
        let Some(reported) = cargo_build_directory(&project) else {
            return;
        };
        assert_eq!(ours(), Some(reported));

        write(
            &parent.join(".cargo/config.toml"),
            "[build]\nbuild-dir = \"shared\"\n",
        );
        assert_eq!(ours(), cargo_build_directory(&project));
        assert_eq!(ours(), path_string(parent.join("shared")));
    }
}
