//! Where a project gets the Bevy this build was made against.
//!
//! A release targets a Bevy minor from crates.io, and a project asks for that
//! minor. A build that tracks Bevy's main branch asks for the branch, the way
//! every jackdaw crate does, and pins the commit in the project's lockfile:
//! the editor's types and its SDK are built from [`BEVY_REV`], so a project
//! has to resolve exactly that commit. Cargo allows no `rev` beside the
//! branch the jackdaw crates name; it would be a second copy of Bevy.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use jackdaw_env::user_toolchain_command;

use crate::{BEVY_REV, BEVY_VERSION};

/// The repository Bevy's main branch is taken from.
pub const BEVY_GIT: &str = "https://github.com/bevyengine/bevy";

/// The branch a build that tracks Bevy takes it from.
pub const BEVY_BRANCH: &str = "main";

/// The body of the inline table a project's `bevy` dependency states, before
/// any `features` or `default-features`: `version = "0.20"`, or the git
/// branch.
pub fn requirement() -> String {
    match BEVY_REV {
        Some(_) => format!("git = \"{BEVY_GIT}\", branch = \"{BEVY_BRANCH}\""),
        None => format!("version = \"{BEVY_VERSION}\""),
    }
}

/// The value of a project's `bevy` dependency: `"0.20"`, or the git branch
/// as an inline table.
pub fn dependency() -> String {
    match BEVY_REV {
        Some(_) => format!("{{ {} }}", requirement()),
        None => format!("\"{BEVY_VERSION}\""),
    }
}

/// The commit `lockfile` pins the `bevy` package's git source to.
pub fn locked_rev(lockfile: &str) -> Option<String> {
    let table: toml::Table = toml::from_str(lockfile).ok()?;
    table
        .get("package")?
        .as_array()?
        .iter()
        .filter_map(toml::Value::as_table)
        .filter(|package| package.get("name").and_then(toml::Value::as_str) == Some("bevy"))
        .find_map(|package| {
            let source = package.get("source")?.as_str()?.strip_prefix("git+")?;
            let (_, rev) = source.rsplit_once('#')?;
            Some(rev.to_string())
        })
}

/// Why a project's lockfile could not be held at a Bevy commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinError {
    /// The commit the lockfile was to be held at.
    pub rev: String,
    /// What went wrong, from cargo where it ran.
    pub detail: String,
}

impl PinError {
    /// The command that holds the lockfile at the commit, run in the project.
    pub fn command(&self) -> String {
        format!("cargo update --package bevy --precise {}", self.rev)
    }
}

impl std::fmt::Display for PinError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "could not pin bevy to {}: {}", self.rev, self.detail)
    }
}

/// What holding a lockfile at a Bevy commit takes.
#[derive(Debug, PartialEq, Eq)]
enum PinStep {
    /// The lockfile is at the commit already, or takes Bevy from a registry.
    Keep,
    /// Move the lockfile to the commit, from the one it names, if any.
    Move { from: Option<String> },
}

/// What holding `lockfile`, `None` when there is none yet, at `rev` takes.
fn pin_step(lockfile: Option<&str>, rev: &str) -> PinStep {
    let Some(text) = lockfile else {
        return PinStep::Move { from: None };
    };
    match locked_rev(text) {
        Some(locked) if locked == rev => PinStep::Keep,
        Some(locked) => PinStep::Move { from: Some(locked) },
        None if text.contains("name = \"bevy\"") => PinStep::Keep,
        None => PinStep::Move { from: None },
    }
}

/// Make the project at `root` resolve Bevy at [`BEVY_REV`], moving its
/// lockfile with `cargo update --precise` when it names another commit or
/// does not exist yet. Returns what it did, for the build log; `Ok(None)` for
/// a build on a Bevy release, a project that takes Bevy from the registry,
/// and one already at the commit.
pub fn pin_project(root: &Path) -> Result<Option<String>, PinError> {
    pin_project_at(root, BEVY_REV, || user_toolchain_command("cargo"))
}

/// [`pin_project`] to `rev`, running the cargo that `cargo` returns.
fn pin_project_at(
    root: &Path,
    rev: Option<&str>,
    cargo: impl Fn() -> Command,
) -> Result<Option<String>, PinError> {
    let Some(rev) = rev else {
        return Ok(None);
    };
    let failed = |detail: String| PinError {
        rev: rev.to_string(),
        detail,
    };
    let lockfile = workspace_lockfile(root).map_err(failed)?;
    let text = std::fs::read_to_string(&lockfile).ok();
    let PinStep::Move { from } = pin_step(text.as_deref(), rev) else {
        return Ok(None);
    };
    let mut command = cargo();
    command
        .args(["update", "--package", "bevy", "--precise", rev])
        .current_dir(root)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    crate::detach_from_host_build(&mut command);
    let output = command
        .output()
        .map_err(|error| failed(format!("could not run cargo: {error}")))?;
    if !output.status.success() {
        return Err(failed(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    Ok(Some(match from {
        Some(from) => {
            format!("moved bevy from {from} to {rev}, the commit this editor is built against")
        }
        None => format!("pinned bevy to {rev}, the commit this editor is built against"),
    }))
}

/// The lockfile of the workspace `root` belongs to.
pub(crate) fn workspace_lockfile(root: &Path) -> Result<PathBuf, String> {
    let output = user_toolchain_command("cargo")
        .args(["locate-project", "--workspace", "--message-format", "plain"])
        .current_dir(root)
        .output()
        .map_err(|error| format!("could not run cargo: {error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let manifest = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    Ok(manifest.with_file_name("Cargo.lock"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: &str = "git+https://github.com/bevyengine/bevy?branch=main#";

    #[test]
    fn the_locked_commit_is_read_from_the_bevy_package() {
        let lockfile = format!(
            "version = 4\n\n\
             [[package]]\nname = \"bevy_ecs\"\nversion = \"0.20.0-dev\"\nsource = \"{MAIN}bbbb\"\n\n\
             [[package]]\nname = \"bevy\"\nversion = \"0.20.0-dev\"\nsource = \"{MAIN}aaaa\"\n"
        );
        assert_eq!(locked_rev(&lockfile).as_deref(), Some("aaaa"));
    }

    #[test]
    fn a_registry_bevy_has_no_locked_commit() {
        let lockfile = "version = 4\n\n[[package]]\nname = \"bevy\"\nversion = \"0.20.0\"\n\
                        source = \"registry+https://github.com/rust-lang/crates.io-index\"\n";
        assert_eq!(locked_rev(lockfile), None);
    }

    #[test]
    fn a_lockfile_at_the_commit_or_on_a_registry_bevy_is_kept() {
        let at = format!("[[package]]\nname = \"bevy\"\nsource = \"{MAIN}aaaa\"\n");
        assert_eq!(pin_step(Some(&at), "aaaa"), PinStep::Keep);
        let registry = "[[package]]\nname = \"bevy\"\nversion = \"0.20.0\"\n\
                        source = \"registry+https://github.com/rust-lang/crates.io-index\"\n";
        assert_eq!(pin_step(Some(registry), "aaaa"), PinStep::Keep);
    }

    #[test]
    fn a_lockfile_at_another_commit_or_none_at_all_is_moved() {
        let other = format!("[[package]]\nname = \"bevy\"\nsource = \"{MAIN}bbbb\"\n");
        assert_eq!(
            pin_step(Some(&other), "aaaa"),
            PinStep::Move {
                from: Some("bbbb".to_string())
            }
        );
        assert_eq!(pin_step(None, "aaaa"), PinStep::Move { from: None });
        assert_eq!(
            pin_step(Some("version = 4\n"), "aaaa"),
            PinStep::Move { from: None }
        );
    }

    #[test]
    fn a_build_on_a_bevy_release_leaves_the_project_alone() {
        let project = tempfile::tempdir().expect("a temporary directory");
        let pinned = pin_project_at(project.path(), None, || {
            panic!("a release build runs no cargo")
        });
        assert_eq!(pinned, Ok(None));
        assert!(!project.path().join("Cargo.lock").exists());
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args([
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git runs");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    #[test]
    fn the_lockfile_ends_at_the_commit_it_is_pinned_to() {
        let scratch = tempfile::tempdir().expect("a temporary directory");
        let upstream = scratch.path().join("bevy");
        std::fs::create_dir_all(upstream.join("src")).expect("upstream sources");
        std::fs::write(
            upstream.join("Cargo.toml"),
            "[package]\nname = \"bevy\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .expect("upstream manifest");
        std::fs::write(upstream.join("src/lib.rs"), "").expect("upstream library");
        git(&upstream, &["init", "--quiet", "--initial-branch", "main"]);
        git(&upstream, &["add", "."]);
        git(&upstream, &["commit", "--quiet", "-m", "first"]);
        let first = git(&upstream, &["rev-parse", "HEAD"]);
        std::fs::write(upstream.join("src/lib.rs"), "pub fn second() {}\n")
            .expect("upstream library");
        git(&upstream, &["commit", "--quiet", "-am", "second"]);
        let second = git(&upstream, &["rev-parse", "HEAD"]);

        let project = scratch.path().join("game");
        std::fs::create_dir_all(project.join("src")).expect("project sources");
        let url = url_of(&upstream);
        std::fs::write(
            project.join("Cargo.toml"),
            format!(
                "[package]\nname = \"game\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
                 [workspace]\n\n[dependencies]\nbevy = {{ git = \"{url}\", branch = \"main\" }}\n"
            ),
        )
        .expect("project manifest");
        std::fs::write(project.join("src/lib.rs"), "").expect("project library");

        let home = scratch.path().join("cargo-home");
        let cargo = || {
            let mut command = user_toolchain_command("cargo");
            command.env("CARGO_HOME", &home);
            command
        };
        let lockfile = || std::fs::read_to_string(project.join("Cargo.lock")).unwrap_or_default();

        let pinned = pin_project_at(&project, Some(&first), cargo).expect("pins a new lockfile");
        assert!(pinned.is_some_and(|line| line.starts_with("pinned bevy")));
        assert_eq!(locked_rev(&lockfile()), Some(first.clone()));

        let moved = pin_project_at(&project, Some(&second), cargo).expect("moves the lockfile");
        assert!(moved.is_some_and(|line| line.contains(&format!("from {first} to {second}"))));
        assert_eq!(locked_rev(&lockfile()), Some(second.clone()));

        assert_eq!(pin_project_at(&project, Some(&second), cargo), Ok(None));
    }

    fn url_of(path: &Path) -> String {
        let path = path.to_string_lossy().replace('\\', "/");
        if path.starts_with('/') {
            format!("file://{path}")
        } else {
            format!("file:///{path}")
        }
    }

    #[test]
    fn a_project_asks_for_bevy_where_this_build_got_it() {
        let dependency: toml::Value =
            toml::from_str(&format!("bevy = {}", dependency())).expect("a TOML value");
        let bevy = &dependency["bevy"];
        match BEVY_REV {
            Some(_) => {
                assert_eq!(bevy["git"].as_str(), Some(BEVY_GIT));
                assert_eq!(bevy["branch"].as_str(), Some(BEVY_BRANCH));
            }
            None => assert_eq!(bevy.as_str(), Some(BEVY_VERSION)),
        }
        let table: toml::Value = toml::from_str(&format!(
            "bevy = {{ {}, default-features = false }}",
            requirement()
        ))
        .expect("an inline table body");
        assert_eq!(table["bevy"]["default-features"].as_bool(), Some(false));
    }
}
