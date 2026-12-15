//! Where a project gets the Bevy this build was made against.
//!
//! A release targets a Bevy minor from crates.io, and a project asks for that
//! minor. A build that tracks Bevy's main branch asks for the branch, the way
//! every jackdaw crate does, and pins the commit in the project's lockfile:
//! the editor's types and its SDK are built from [`BEVY_REV`], so a project
//! has to resolve exactly that commit. Cargo allows no `rev` beside the
//! branch the jackdaw crates name; it would be a second copy of Bevy.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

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
    /// What went wrong on one line: the last line cargo printed, where it
    /// ran.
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

/// The longest cause a [`PinError`] keeps, in characters.
const CAUSE_LIMIT: usize = 200;

/// The last non-empty line of `output`, trimmed and cut to [`CAUSE_LIMIT`]
/// characters.
fn short_cause(output: &str) -> String {
    let line = output
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or("cargo printed no reason");
    match line.char_indices().nth(CAUSE_LIMIT) {
        Some((end, _)) => format!("{}...", &line[..end]),
        None => line.to_string(),
    }
}

/// Whether the package whose manifest is `member` takes Bevy from the main
/// branch of Bevy's own repository, with nothing patching it. `workspace` is
/// the manifest of the workspace root when that is another file. Any other
/// shape, a fork, a `rev` or `tag`, another branch, a registry version or a
/// manifest that does not parse, reads as `false`.
pub fn tracks_bevy_main(member: &str, workspace: Option<&str>) -> bool {
    let Ok(member) = toml::from_str::<toml::Table>(member) else {
        return false;
    };
    let workspace = match workspace.map(toml::from_str::<toml::Table>) {
        Some(Ok(table)) => Some(table),
        Some(Err(_)) => return false,
        None => None,
    };
    let root = workspace.as_ref().unwrap_or(&member);
    if patches_bevy(&member) || patches_bevy(root) {
        return false;
    }
    let Some(bevy) = member.get("dependencies").and_then(|deps| deps.get("bevy")) else {
        return false;
    };
    if bevy.get("workspace").and_then(toml::Value::as_bool) != Some(true) {
        return is_bevy_main(bevy);
    }
    root.get("workspace")
        .and_then(|workspace| workspace.get("dependencies"))
        .and_then(|deps| deps.get("bevy"))
        .is_some_and(is_bevy_main)
}

/// Whether `manifest` replaces `bevy` through `[patch]` or `[replace]`.
fn patches_bevy(manifest: &toml::Table) -> bool {
    let patched = manifest
        .get("patch")
        .and_then(toml::Value::as_table)
        .is_some_and(|sources| sources.values().any(|source| source.get("bevy").is_some()));
    let replaced = manifest
        .get("replace")
        .and_then(toml::Value::as_table)
        .is_some_and(|specs| {
            specs.keys().any(|spec| {
                spec == "bevy" || spec.starts_with("bevy:") || spec.starts_with("bevy@")
            })
        });
    patched || replaced
}

/// Whether the dependency `entry` names the main branch of Bevy's own
/// repository and nothing else that picks a commit.
fn is_bevy_main(entry: &toml::Value) -> bool {
    const KEYS: [&str; 8] = [
        "git",
        "branch",
        "version",
        "package",
        "features",
        "default-features",
        "default_features",
        "optional",
    ];
    let Some(table) = entry.as_table() else {
        return false;
    };
    table.keys().all(|key| KEYS.contains(&key.as_str()))
        && table
            .get("git")
            .and_then(toml::Value::as_str)
            .is_some_and(|url| repository(url) == repository(BEVY_GIT))
        && table
            .get("branch")
            .is_none_or(|branch| branch.as_str() == Some(BEVY_BRANCH))
        && table
            .get("package")
            .is_none_or(|package| package.as_str() == Some("bevy"))
}

/// The scheme and host of a repository URL in lower case, and its path
/// without a trailing slash or `.git`.
fn repository(url: &str) -> Option<(String, String, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    Some((scheme.to_ascii_lowercase(), host.to_ascii_lowercase(), path))
}

/// What holding a lockfile at a Bevy commit takes.
#[derive(Debug, PartialEq, Eq)]
enum PinStep {
    /// The lockfile is at the commit already, or takes Bevy from a registry.
    Keep,
    /// Write a lockfile, as there is none yet.
    Create,
    /// Move the lockfile to the commit, from the one it names, if any.
    Move { from: Option<String> },
}

/// What holding `lockfile`, `None` when there is none yet, at `rev` takes.
fn pin_step(lockfile: Option<&str>, rev: &str) -> PinStep {
    let Some(text) = lockfile else {
        return PinStep::Create;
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
/// does not exist yet. Returns what it did, for a log; `Ok(None)` for
/// a build on a Bevy release, a project that takes Bevy from the registry,
/// and one already at the commit.
pub fn pin_project(root: &Path) -> Result<Option<String>, PinError> {
    pin_project_at(root, BEVY_REV, || user_toolchain_command("cargo"))
}

/// [`pin_project`] for a caller that may stop it: runs `cargo`'s update in
/// a process group of its own and stops that group once `cancel` is set,
/// which fails the pin.
pub fn pin_project_cancellable(
    root: &Path,
    cargo: &dyn Fn() -> Command,
    cancel: &AtomicBool,
) -> Result<Option<String>, PinError> {
    pin_project_cancellable_at(root, BEVY_REV, cargo, cancel)
}

fn pin_project_cancellable_at(
    root: &Path,
    rev: Option<&str>,
    cargo: &dyn Fn() -> Command,
    cancel: &AtomicBool,
) -> Result<Option<String>, PinError> {
    pin_project_running(root, rev, cargo, |command| {
        run_until_cancelled(command, cancel)
    })
}

/// [`pin_project`] to `rev`, running the cargo that `cargo` returns.
fn pin_project_at(
    root: &Path,
    rev: Option<&str>,
    cargo: impl Fn() -> Command,
) -> Result<Option<String>, PinError> {
    pin_project_running(root, rev, cargo, |mut command| {
        let output = command
            .output()
            .map_err(|error| format!("could not run cargo: {error}"))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).to_string())
        }
    })
}

/// [`pin_project_at`] with `run` running the update and giving cargo's
/// error output when it fails.
fn pin_project_running(
    root: &Path,
    rev: Option<&str>,
    cargo: impl Fn() -> Command,
    run: impl FnOnce(Command) -> Result<(), String>,
) -> Result<Option<String>, PinError> {
    let Some(rev) = rev else {
        return Ok(None);
    };
    let failed = |detail: String| PinError {
        rev: rev.to_string(),
        detail: short_cause(&detail),
    };
    let lockfile = workspace_manifest_with(root, &cargo)
        .map_err(failed)?
        .with_file_name("Cargo.lock");
    let text = std::fs::read_to_string(&lockfile).ok();
    let step = pin_step(text.as_deref(), rev);
    if step == PinStep::Keep {
        return Ok(None);
    }
    let mut command = cargo();
    command
        .args(["update", "--package", "bevy", "--precise", rev])
        .current_dir(root)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    crate::detach_from_host_build(&mut command);
    run(command).map_err(failed)?;
    let done = match step {
        PinStep::Move { from: Some(from) } => format!("moved bevy from {from} to {rev}"),
        PinStep::Create => format!("created Cargo.lock with bevy at {rev}"),
        PinStep::Keep | PinStep::Move { from: None } => format!("pinned bevy to {rev}"),
    };
    Ok(Some(format!(
        "{done}, the commit this editor is built against"
    )))
}

/// Run `command` in a process group of its own until it exits, stopping
/// the group once `cancel` is set. Gives its error output when it fails.
fn run_until_cancelled(mut command: Command, cancel: &AtomicBool) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("could not run cargo: {error}"))?;
    let errors = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = pipe.read_to_string(&mut text);
            text
        })
    });
    loop {
        if cancel.load(Ordering::Relaxed) {
            crate::warm::stop(&mut child);
            return Err("stopped before it finished".to_string());
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => {
                return Err(errors
                    .and_then(|reader| reader.join().ok())
                    .unwrap_or_default());
            }
            Ok(None) => std::thread::sleep(crate::warm::CANCEL_POLL),
            Err(error) => {
                crate::warm::stop(&mut child);
                return Err(format!("could not wait for cargo: {error}"));
            }
        }
    }
}

/// The lockfile of the workspace `root` belongs to.
pub(crate) fn workspace_lockfile(root: &Path) -> Result<PathBuf, String> {
    Ok(workspace_manifest(root)?.with_file_name("Cargo.lock"))
}

/// The root manifest of the workspace `root` belongs to.
pub(crate) fn workspace_manifest(root: &Path) -> Result<PathBuf, String> {
    workspace_manifest_with(root, &|| user_toolchain_command("cargo"))
}

/// [`workspace_manifest`], asking the cargo that `cargo` returns.
fn workspace_manifest_with(root: &Path, cargo: &dyn Fn() -> Command) -> Result<PathBuf, String> {
    let output = cargo()
        .args(["locate-project", "--workspace", "--message-format", "plain"])
        .current_dir(root)
        .output()
        .map_err(|error| format!("could not run cargo: {error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let manifest = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if manifest.is_empty() {
        return Err("cargo did not say which workspace the project is in".to_string());
    }
    Ok(PathBuf::from(manifest))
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
        assert_eq!(pin_step(None, "aaaa"), PinStep::Create);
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
        assert!(pinned.is_some_and(|line| line.starts_with("created Cargo.lock")));
        assert_eq!(locked_rev(&lockfile()), Some(first.clone()));

        let moved = pin_project_at(&project, Some(&second), cargo).expect("moves the lockfile");
        assert!(moved.is_some_and(|line| line.contains(&format!("from {first} to {second}"))));
        assert_eq!(locked_rev(&lockfile()), Some(second.clone()));

        assert_eq!(pin_project_at(&project, Some(&second), cargo), Ok(None));

        let failed = pin_project_at(
            &project,
            Some("0000000000000000000000000000000000000000"),
            cargo,
        )
        .expect_err("a commit the repository lacks");
        assert!(!failed.detail.is_empty() && !failed.detail.contains('\n'));
        assert_eq!(locked_rev(&lockfile()), Some(second));
    }

    #[cfg(unix)]
    #[test]
    fn a_cancelled_pin_stops_cargo_and_what_it_started() {
        use std::time::{Duration, Instant};

        let project = tempfile::tempdir().expect("a temporary directory");
        std::fs::write(
            project.path().join("Cargo.toml"),
            "[package]\nname = \"game\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
        )
        .expect("project manifest");
        std::fs::create_dir_all(project.path().join("src")).expect("project sources");
        std::fs::write(project.path().join("src/lib.rs"), "").expect("project library");
        let fake = || {
            let mut command = Command::new("sh");
            command.args([
                "-c",
                "case \"$1\" in \
                 locate-project) echo \"$PWD/Cargo.toml\" ;; \
                 update) sleep 30 & echo $! > update.pid.part && mv update.pid.part update.pid; wait ;; \
                 esac",
                "sh",
            ]);
            command
        };
        let pid_file = project.path().join("update.pid");
        let cancel = AtomicBool::new(false);
        let pinned = std::thread::scope(|scope| {
            scope.spawn(|| {
                let deadline = Instant::now() + Duration::from_secs(10);
                while !pid_file.exists() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(20));
                }
                cancel.store(true, Ordering::Relaxed);
            });
            pin_project_cancellable_at(project.path(), Some("aaaa"), &fake, &cancel)
        });
        assert!(pinned.is_err(), "a stopped pin does not succeed");
        let pid: u32 = std::fs::read_to_string(&pid_file)
            .expect("the update started")
            .trim()
            .parse()
            .expect("a process id");
        let deadline = Instant::now() + Duration::from_secs(5);
        while jackdaw_env::process::is_alive(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !jackdaw_env::process::is_alive(pid),
            "the update's child is gone"
        );
    }

    #[test]
    fn a_pin_failure_keeps_the_last_line_of_cargos_output() {
        let output = "error: failed to load source for dependency `bevy`\n\n\
                      Caused by:\n  unable to update https://github.com/bevyengine/bevy\n\n";
        assert_eq!(
            short_cause(output),
            "unable to update https://github.com/bevyengine/bevy"
        );
        let long = "x".repeat(CAUSE_LIMIT + 50);
        assert_eq!(short_cause(&long).len(), CAUSE_LIMIT + 3);
        assert_eq!(short_cause(" \n"), "cargo printed no reason");
    }

    fn package_with(bevy: &str) -> String {
        format!("[package]\nname = \"game\"\n\n[dependencies]\nbevy = {bevy}\n")
    }

    #[test]
    fn bevys_own_main_branch_is_tracked() {
        for bevy in [
            "{ git = \"https://github.com/bevyengine/bevy\" }",
            "{ git = \"https://github.com/bevyengine/bevy\", branch = \"main\" }",
            "{ git = \"https://github.com/bevyengine/bevy.git\", branch = \"main\" }",
            "{ git = \"https://GitHub.com/bevyengine/bevy/\", features = [\"dynamic_linking\"] }",
        ] {
            assert!(tracks_bevy_main(&package_with(bevy), None), "{bevy}");
        }
    }

    #[test]
    fn a_fork_a_commit_a_tag_another_branch_or_a_release_is_not_tracked() {
        for bevy in [
            "{ git = \"https://github.com/someone/bevy\", branch = \"main\" }",
            "{ git = \"https://github.com/bevyengine/bevy\", rev = \"abc123\" }",
            "{ git = \"https://github.com/bevyengine/bevy\", tag = \"v0.16.0\" }",
            "{ git = \"https://github.com/bevyengine/bevy\", branch = \"release-0.16\" }",
            "{ git = \"https://github.com/bevyengine/bevy\", package = \"bevy_internal\" }",
            "{ path = \"../bevy\" }",
            "\"0.16\"",
        ] {
            assert!(!tracks_bevy_main(&package_with(bevy), None), "{bevy}");
        }
        assert!(!tracks_bevy_main("[package]\nname = \"game\"\n", None));
        assert!(!tracks_bevy_main("not toml [", None));
    }

    #[test]
    fn a_patched_bevy_is_not_tracked() {
        let main = package_with("{ git = \"https://github.com/bevyengine/bevy\" }");
        let patched = format!(
            "{main}\n[patch.\"https://github.com/bevyengine/bevy\"]\nbevy = {{ path = \"../bevy\" }}\n"
        );
        assert!(!tracks_bevy_main(&patched, None));
        let replaced =
            format!("{main}\n[replace]\n\"bevy:0.17.0-dev\" = {{ path = \"../bevy\" }}\n");
        assert!(!tracks_bevy_main(&replaced, None));
        let workspace = "[workspace]\nmembers = [\"game\"]\n\n\
                         [patch.crates-io]\nbevy = { path = \"../bevy\" }\n";
        assert!(!tracks_bevy_main(&main, Some(workspace)));
    }

    #[test]
    fn a_member_inherits_bevy_from_its_workspace() {
        let member = package_with("{ workspace = true, features = [\"wayland\"] }");
        let on_main =
            "[workspace.dependencies]\nbevy = { git = \"https://github.com/bevyengine/bevy\" }\n";
        assert!(tracks_bevy_main(&member, Some(on_main)));
        let on_release = "[workspace.dependencies]\nbevy = \"0.16\"\n";
        assert!(!tracks_bevy_main(&member, Some(on_release)));
        assert!(!tracks_bevy_main(&member, None));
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
