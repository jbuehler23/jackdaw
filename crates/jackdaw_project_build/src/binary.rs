//! Builds a project as its own cargo binary. The project is a normal Bevy
//! app, so `cargo build` in the project root is the whole build.

use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use jackdaw_env::process::StderrCapture;
use jackdaw_env::user_toolchain_command;
use jackdaw_schema::{
    PROJECT_CRATES_ENV, ProjectSchema, SCHEMA_FLAG, SCHEMA_KEEP_RENDERER_ENV, parse_from_stdout,
    write_schema,
};

use crate::build::{BuildEvent, ProjectBuildError, parse_build_line};
use crate::shim::ShimSpec;

/// A completed binary build.
pub struct ProjectBinaryBuild {
    /// The game executable cargo produced. The same program a plain `cargo run`
    /// in the project would produce, with its dependencies optimised unless the
    /// project chose otherwise.
    pub binary: PathBuf,
    /// The project's type schema, extracted by running the binary in
    /// schema mode. `None` when extraction could not run; the editor
    /// keeps its previous schema in that case.
    pub schema: Option<ProjectSchema>,
}

/// How much of the machine a build may take. A build the user asked for gets
/// everything; one the editor started on its own competes with the editor's own
/// frame and with the user's terminal.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum BuildLoad {
    /// All cores at normal priority.
    #[default]
    Foreground,
    /// Half the cores, de-prioritized.
    Background,
}

/// Cores a [`BuildLoad::Background`] build may use on a machine with
/// `total_threads` of them: half, and never fewer than one. Split out from the
/// command builder because the process-wide core count is not testable.
pub fn background_jobs(total_threads: usize) -> usize {
    (total_threads / 2).max(1)
}

/// The `CARGO_BUILD_JOBS` value for a background build, honouring a cap
/// this process already carries: an ambient one lower than half the cores
/// was chosen deliberately and must not be raised.
fn background_jobs_env() -> usize {
    let cores = std::thread::available_parallelism()
        .map(std::num::NonZero::get)
        .unwrap_or(1);
    let ours = background_jobs(cores);
    match std::env::var("CARGO_BUILD_JOBS")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
    {
        Some(ambient) if ambient > 0 => ours.min(ambient),
        _ => ours,
    }
}

/// Apply `load` to a cargo invocation. Call after
/// [`detach_from_host_build`], which clears inherited cargo variables.
pub(crate) fn apply_load(command: &mut Command, load: BuildLoad) {
    if load == BuildLoad::Foreground {
        return;
    }
    command.env("CARGO_BUILD_JOBS", background_jobs_env().to_string());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // The whole cargo process group, since `setpriority` is inherited
        // by the rustc children cargo spawns.
        unsafe {
            command.pre_exec(|| {
                libc::setpriority(libc::PRIO_PROCESS, 0, 10);
                Ok(())
            });
        }
    }
}

/// Where the editor puts a project's game binary, which is never the
/// project's own `target/`.
pub fn game_target_dir(jackdaw_dir: &Path) -> PathBuf {
    jackdaw_dir.join("target/game")
}

/// Build a project's game binary and extract its type schema.
///
/// `jackdaw_dir` is the project's `.jackdaw/`, where the schema is persisted for
/// the editor's watcher. It builds against the user's own manifest, lockfile and
/// toolchain. The game binary lands in [`game_target_dir`], and compiled
/// dependencies go to the build directory the developer's own cargo uses for
/// the project, so each side reuses what the other compiled and neither
/// replaces the other's binary. With a cargo older than 1.91 everything builds
/// in [`game_target_dir`]. Both travel as flags rather than variables, which
/// `detach_from_host_build` strips along with the rest of the editor's own
/// build environment.
pub fn build_project_binary(
    spec: &ShimSpec,
    jackdaw_dir: &Path,
    report: &mut dyn FnMut(BuildEvent),
) -> Result<ProjectBinaryBuild, ProjectBuildError> {
    build_project_binary_with_load(spec, jackdaw_dir, BuildLoad::Foreground, report)
}

/// [`build_project_binary`], with a say in how much of the machine the
/// cargo run may take.
pub fn build_project_binary_with_load(
    spec: &ShimSpec,
    jackdaw_dir: &Path,
    load: BuildLoad,
    report: &mut dyn FnMut(BuildEvent),
) -> Result<ProjectBinaryBuild, ProjectBuildError> {
    build_project_binary_cancellable(spec, jackdaw_dir, load, &AtomicBool::new(false), report)
}

/// How often a running cargo build checks whether it was cancelled.
const CANCEL_POLL: Duration = Duration::from_millis(50);

/// [`build_project_binary_with_load`], killing cargo once `cancel` is set. A
/// cancelled build returns an `Interrupted` io error.
pub fn build_project_binary_cancellable(
    spec: &ShimSpec,
    jackdaw_dir: &Path,
    load: BuildLoad,
    cancel: &AtomicBool,
    report: &mut dyn FnMut(BuildEvent),
) -> Result<ProjectBinaryBuild, ProjectBuildError> {
    let target_dir = game_target_dir(jackdaw_dir);
    report(BuildEvent::Log(format!(
        "building {} as a cargo binary in {}, into {}",
        spec.package_name,
        spec.project_root.display(),
        target_dir.display()
    )));
    let build_dir = crate::shared_build::shared_build_dir(&spec.project_root);
    match &build_dir {
        Some(build_dir) => report(BuildEvent::Log(format!(
            "compiled dependencies are shared with the project's own builds in {build_dir}"
        ))),
        None => report(BuildEvent::Log(
            "compiled dependencies are not shared with the project's own builds, which needs \
             cargo 1.91 or newer"
                .to_string(),
        )),
    }

    // A build on Bevy's main branch hands the game its own Bevy commit; a
    // lockfile at another commit would build a game whose types are not
    // the editor's.
    match crate::bevy_source::pin_project(&spec.project_root) {
        Ok(Some(pinned)) => report(BuildEvent::Log(pinned)),
        Ok(None) => {}
        Err(error) => report(BuildEvent::Log(format!("warning: {error}"))),
    }
    match crate::windows_crate::align_project(&spec.project_root) {
        Ok(Some(aligned)) => report(BuildEvent::Log(aligned)),
        Ok(None) => {}
        Err(error) => report(BuildEvent::Log(format!("warning: {error}"))),
    }

    let mut command = game_build_command(spec, &target_dir, build_dir.as_deref(), load);
    let mut child = command.spawn()?;

    let stdout = child.stdout.take().expect("piped stdout");
    let (lock_send, lock_waits) = mpsc::channel();
    let stderr = StderrCapture::watched(&mut child, move |line| {
        if let Some(wait) = build_lock_wait(line) {
            let _ = lock_send.send(wait);
        }
    });
    let lines = lines_on_a_thread(stdout);
    let mut done = 0u32;
    let mut log = String::new();
    let mut executables: Vec<PathBuf> = Vec::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            report(BuildEvent::Log("build cancelled".to_string()));
            return Err(ProjectBuildError::Io(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "build cancelled",
            )));
        }
        while let Ok(line) = lock_waits.try_recv() {
            report(BuildEvent::WaitingForBuildLock(line));
        }
        match lines.recv_timeout(CANCEL_POLL) {
            Ok(line) => {
                if let Some(path) = executable_for_package(&line, &spec.package_name) {
                    executables.push(path);
                }
                parse_build_line(&line, &mut done, &mut log, report);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let status = child.wait()?;
    if !status.success() {
        let stderr = stderr.finish();
        // Cargo's own account of the failure never goes through the JSON stream.
        // `Display` for `Compile` is one line, so the detail has to reach the
        // panel line by line the way rustc's diagnostics do.
        for line in stderr.lines() {
            report(BuildEvent::Log(line.to_string()));
        }
        return Err(ProjectBuildError::Compile {
            log: with_toolchain_hint(
                compile_failure_log(log, &stderr),
                &stderr,
                &spec.project_root,
            ),
        });
    }

    let binary = executables
        .pop()
        .ok_or_else(|| ProjectBuildError::Compile {
            log: no_binary_message(spec),
        })?;

    let library_dirs = game_library_dirs(
        &binary,
        effective_build_dir(&spec.project_root, build_dir.as_deref()).as_deref(),
        project_target_libdir(&spec.project_root).as_deref(),
    );
    if let Err(error) = record_library_dirs(&binary, &library_dirs) {
        report(BuildEvent::Log(format!(
            "warning: could not record where the game finds its shared libraries: {error}"
        )));
    }

    if let Some(build_dir) = &build_dir {
        report_intermediates_cleanup(
            crate::shared_build::clean_unshared_intermediates(
                &spec.project_root,
                jackdaw_dir,
                build_dir,
            ),
            report,
        );
    }

    // Ask the freshly built game for its types: a throwaway run that prints and
    // exits. A failure here is not fatal, and the editor keeps its prior schema.
    let schema = match run_binary_extractor(&binary, spec) {
        Ok((schema, panic)) => {
            if let Some(panic) = panic {
                let message = format!(
                    "project schema is incomplete, the game panicked while reporting its types: {panic}"
                );
                tracing::warn!("{message}");
                report(BuildEvent::Log(message));
            }
            Some(schema)
        }
        Err(err) => {
            tracing::warn!("project schema extraction skipped: {err}");
            report(BuildEvent::Log(format!(
                "project schema extraction skipped: {err}"
            )));
            None
        }
    };

    if let Some(schema) = &schema
        && let Err(err) = write_schema(jackdaw_dir, schema)
    {
        tracing::warn!("failed to persist project schema: {err}");
    }

    Ok(ProjectBinaryBuild { binary, schema })
}

/// Profile overrides for a game the editor builds. A game spends its load and
/// its frames in Bevy and the runtime, which are many times slower unoptimised,
/// while the game's own crate stays at the profile's level so a rebuild is quick.
/// Line tables keep backtraces readable without the memory and link time of full
/// debug info on optimised code.
const GAME_DEPENDENCY_OPT_LEVEL: &str = "profile.dev.package.\"*\".opt-level=2";
const GAME_DEPENDENCY_DEBUG: &str = "profile.dev.package.\"*\".debug=\"line-tables-only\"";

/// A dev profile setting for every dependency of a game, which a game build
/// passes to cargo when the project sets none of its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DependencyProfileSetting {
    /// `opt-level = 2`.
    OptLevel,
    /// `debug = "line-tables-only"`.
    LineTablesOnly,
}

impl DependencyProfileSetting {
    /// The setting as a `--config` value.
    fn config_arg(self) -> &'static str {
        match self {
            Self::OptLevel => GAME_DEPENDENCY_OPT_LEVEL,
            Self::LineTablesOnly => GAME_DEPENDENCY_DEBUG,
        }
    }

    /// The key under `[profile.dev.package."*"]`.
    pub fn key(self) -> &'static str {
        match self {
            Self::OptLevel => "opt-level",
            Self::LineTablesOnly => "debug",
        }
    }

    /// The value under [`Self::key`].
    pub fn value(self) -> toml_edit::Value {
        match self {
            Self::OptLevel => 2.into(),
            Self::LineTablesOnly => "line-tables-only".into(),
        }
    }
}

/// The manifest cargo reads `project_root`'s profiles from: the workspace
/// root's, or the project's own.
pub fn profile_manifest(project_root: &Path) -> PathBuf {
    project_root
        .ancestors()
        .map(|dir| dir.join("Cargo.toml"))
        .filter(|manifest| manifest.is_file())
        .find(|manifest| read_toml(manifest).is_some_and(|toml| toml.get("workspace").is_some()))
        .unwrap_or_else(|| project_root.join("Cargo.toml"))
}

/// Cargo's home folder, which holds the user's own cargo config.
pub(crate) fn cargo_home() -> Option<PathBuf> {
    std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|home| PathBuf::from(home).join(".cargo"))
        })
}

/// The dependency profile settings a game build of `project_root` passes on
/// the command line. Config on the command line outranks the manifest and every
/// config file, so each setting stands aside for a project that says anything
/// about it, wherever cargo would read that from. A project that chose a dev
/// optimization of its own gets neither: line tables are only the right trade
/// on code built optimized. A dev debug setting, in a profile file or
/// `CARGO_PROFILE_DEV_DEBUG`, is a choice about debug info too. A dependency
/// built under a command-line setting is not reused by a build that reads the
/// same setting from the manifest.
pub fn missing_dependency_profile(project_root: &Path) -> Vec<DependencyProfileSetting> {
    let cargo_home = cargo_home();
    let env_opt_level = std::env::var_os("CARGO_PROFILE_DEV_OPT_LEVEL").is_some();
    let env_debug = std::env::var_os("CARGO_PROFILE_DEV_DEBUG").is_some();
    dependency_profile_for(
        project_root,
        cargo_home.as_deref(),
        DevProfileEnv {
            opt_level: env_opt_level,
            debug: env_debug,
        },
    )
}

/// Which `CARGO_PROFILE_DEV_*` variables are set.
#[derive(Clone, Copy)]
struct DevProfileEnv {
    opt_level: bool,
    debug: bool,
}

fn dependency_profile_for(
    project_root: &Path,
    cargo_home: Option<&Path>,
    env: DevProfileEnv,
) -> Vec<DependencyProfileSetting> {
    let files = profile_files(project_root, cargo_home);
    let dev_profiles: Vec<toml::Value> = files
        .iter()
        .filter_map(|file| read_toml(file))
        .filter_map(|toml| toml.get("profile")?.get("dev").cloned())
        .collect();
    let dependencies_set = |key: &str| {
        dev_profiles.iter().any(|dev| {
            dev.get("package")
                .and_then(|package| package.get("*"))
                .and_then(|dependencies| dependencies.get(key))
                .is_some()
        })
    };
    let chose_optimisation = env.opt_level
        || dependencies_set("opt-level")
        || dev_profiles
            .iter()
            .any(|dev| dev.get("opt-level").is_some());
    if chose_optimisation {
        return Vec::new();
    }
    let mut settings = vec![DependencyProfileSetting::OptLevel];
    let chose_debug = env.debug
        || dependencies_set("debug")
        || dev_profiles.iter().any(|dev| dev.get("debug").is_some());
    if !chose_debug {
        settings.push(DependencyProfileSetting::LineTablesOnly);
    }
    settings
}

/// Where cargo reads a dev profile from for `project_root`: the manifest it takes
/// profiles from, then [`config_files`].
fn profile_files(project_root: &Path, cargo_home: Option<&Path>) -> Vec<PathBuf> {
    let mut files = vec![profile_manifest(project_root)];
    files.extend(config_files(project_root, cargo_home));
    files
}

/// The config files cargo reads for a build run in `project_root`, nearest
/// first: those of the project's folder and every parent, then the one in
/// cargo's home. A folder holding both `config` and `config.toml` is read
/// from `config`, as cargo does.
pub(crate) fn config_files(project_root: &Path, cargo_home: Option<&Path>) -> Vec<PathBuf> {
    project_root
        .ancestors()
        .map(|dir| dir.join(".cargo"))
        .chain(cargo_home.map(Path::to_path_buf))
        .filter_map(|dir| {
            [dir.join("config"), dir.join("config.toml")]
                .into_iter()
                .find(|file| file.is_file())
        })
        .collect()
}

pub(crate) fn read_toml(file: &Path) -> Option<toml::Value> {
    toml::from_str(&std::fs::read_to_string(file).ok()?).ok()
}

/// The `cargo build` that compiles the game, run by the project's own
/// toolchain and detached from the editor's build environment. `build_dir`
/// is where cargo keeps intermediate artifacts, when not in `target_dir`.
fn game_build_command(
    spec: &ShimSpec,
    target_dir: &Path,
    build_dir: Option<&str>,
    load: BuildLoad,
) -> Command {
    let profile = missing_dependency_profile(&spec.project_root);
    game_build_command_with(spec, target_dir, build_dir, load, &profile)
}

fn game_build_command_with(
    spec: &ShimSpec,
    target_dir: &Path,
    build_dir: Option<&str>,
    load: BuildLoad,
    profile: &[DependencyProfileSetting],
) -> Command {
    let mut command = user_toolchain_command("cargo");
    command
        .arg("build")
        .args(["-p", &spec.package_name])
        .arg("--target-dir")
        .arg(target_dir);
    if let Some(build_dir) = build_dir {
        command
            .arg("--config")
            .arg(crate::shared_build::build_dir_config(build_dir));
    }
    for setting in profile {
        command.arg("--config").arg(setting.config_arg());
    }
    command
        // Plain `json`, not `json-render-diagnostics`: that variant renders
        // diagnostics to cargo's own stderr and emits no `compiler-message`
        // records, leaving the parser below with nothing to report.
        .arg("--message-format=json")
        .current_dir(&spec.project_root)
        .stdout(Stdio::piped())
        // Captured rather than inherited: cargo's own failures, such as an
        // unresolvable dependency, are never in the JSON stream, and inherited
        // they reach only the terminal the editor was launched from.
        .stderr(Stdio::piped());
    detach_from_host_build(&mut command);
    apply_load(&mut command, load);
    command
}

/// Report what [`crate::shared_build::clean_unshared_intermediates`] did.
fn report_intermediates_cleanup(
    cleanup: crate::shared_build::IntermediatesCleanup,
    report: &mut dyn FnMut(BuildEvent),
) {
    match cleanup {
        crate::shared_build::IntermediatesCleanup::Removed(dirs) => {
            for dir in dirs {
                report(BuildEvent::Log(format!(
                    "removed unused build files in {}",
                    dir.display()
                )));
            }
        }
        crate::shared_build::IntermediatesCleanup::Left(reason) => {
            report(BuildEvent::Log(format!(
                "left the game's earlier build files in place: {reason}"
            )));
        }
        crate::shared_build::IntermediatesCleanup::Failed(error) => {
            report(BuildEvent::Log(format!(
                "warning: could not remove unused build files: {error}"
            )));
        }
        crate::shared_build::IntermediatesCleanup::Done
        | crate::shared_build::IntermediatesCleanup::Busy => {}
    }
}

/// `line` without terminal escape sequences.
fn without_escapes(line: &str) -> String {
    let mut plain = String::with_capacity(line.len());
    let mut characters = line.chars();
    while let Some(character) = characters.next() {
        if character != '\u{1b}' {
            plain.push(character);
            continue;
        }
        if characters.next() == Some('[') {
            for code in characters.by_ref() {
                if ('\u{40}'..='\u{7e}').contains(&code) {
                    break;
                }
            }
        }
    }
    plain
}

/// cargo's line, without color, when it says it waits for another cargo build
/// of the same project to release the build or artifact directory.
fn build_lock_wait(line: &str) -> Option<String> {
    let plain = without_escapes(line);
    let trimmed = plain.trim();
    let waits = trimmed.starts_with("Blocking waiting for file lock on build directory")
        || trimmed.starts_with("Blocking waiting for file lock on artifact directory");
    waits.then(|| trimmed.to_string())
}

/// What a failed build reports: rustc's diagnostics, then cargo's own stderr.
///
/// rustc's arrive as `compiler-message` records on stdout; cargo's are on stderr
/// and are the only account of a failure before any code was compiled. Either
/// can be empty, so both are carried.
pub(crate) fn compile_failure_log(diagnostics: String, stderr: &str) -> String {
    let mut log = diagnostics;
    let stderr = stderr.trim();
    if !stderr.is_empty() {
        if !log.trim().is_empty() {
            log.push('\n');
        }
        log.push_str(stderr);
        log.push('\n');
    }
    if log.trim().is_empty() {
        log.push_str("project failed to compile, and cargo reported no diagnostics");
    }
    log
}

const TOOLCHAIN_TOO_OLD: &str = "is not supported by the following package";

/// Cargo's rust-version refusal names the packages but not the way out, which
/// depends on whether the project picks its own toolchain.
fn with_toolchain_hint(mut log: String, stderr: &str, project: &Path) -> String {
    if stderr.contains(TOOLCHAIN_TOO_OLD) {
        log.push_str(&toolchain_too_old_hint(
            jackdaw_env::project_toolchain_file(project).as_deref(),
        ));
        log.push('\n');
    }
    log
}

fn toolchain_too_old_hint(toolchain_file: Option<&Path>) -> String {
    match toolchain_file {
        Some(file) => format!(
            "hint: this project builds with the toolchain {} selects, which is older than its \
             dependencies need. Raise the channel in that file.",
            file.display()
        ),
        None => "hint: this project builds with the rustup default toolchain, which is older \
                 than its dependencies need. Run `rustup update stable`."
            .to_string(),
    }
}

/// How long the extractor may run before it is killed. This path compiles
/// nothing, so only a stuck process reaches the deadline.
const EXTRACTOR_TIMEOUT: Duration = Duration::from_secs(120);

/// Overrides [`EXTRACTOR_TIMEOUT`], in whole seconds.
const EXTRACTOR_TIMEOUT_VAR: &str = "JACKDAW_SCHEMA_EXTRACT_TIMEOUT_SECS";

/// The deadline to run the extractor under, from `value` (the raw environment
/// override). Anything unparseable or zero falls back to the default rather than
/// disabling the deadline.
fn extractor_timeout_from(value: Option<&str>) -> Duration {
    value
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|seconds| *seconds > 0)
        .map_or(EXTRACTOR_TIMEOUT, Duration::from_secs)
}

fn extractor_timeout() -> Duration {
    extractor_timeout_from(std::env::var(EXTRACTOR_TIMEOUT_VAR).ok().as_deref())
}

/// What a failed extractor run said, without the game's startup log: the
/// panic if there was one, else the last lines of stderr. A missing GPU or
/// display gets a pointer to the fix.
fn extractor_failure_summary(stderr: &str) -> String {
    const PANIC_LINES: usize = 8;
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        return "it printed nothing".to_string();
    }
    let mut kept: Vec<&str> = match lines.iter().position(|line| line.contains("panicked at")) {
        Some(start) => lines[start..]
            .iter()
            .take_while(|line| {
                !line.starts_with("note: run with") && !line.starts_with("stack backtrace:")
            })
            .copied()
            .collect(),
        None => lines[lines.len().saturating_sub(5)..].to_vec(),
    };
    let cut = kept.len() > PANIC_LINES;
    kept.truncate(PANIC_LINES);
    let mut summary = kept.join("\n");
    if cut {
        summary.push_str("\n...");
    }
    let needs_gpu_or_display = ["Unable to find a GPU", "EventLoop", "event loop"]
        .iter()
        .any(|needle| summary.contains(needle));
    if needs_gpu_or_display {
        summary.push_str(
            "\nA game reports its types without a window or a GPU when its plugin group goes \
             through `jackdaw_runtime::maybe_windowless` and `RenderPlugin` is not set again \
             after that.",
        );
    }
    summary
}

/// A schema, and the panic the game hit on the way when the schema is only
/// what its link-time inventory holds.
type Extracted = (ProjectSchema, Option<String>);

/// Ask a built project binary for its schema.
///
/// The binary is the same artifact Play runs; the flag makes it report and exit
/// before it opens a window. `cwd` is the project root so the game resolves
/// assets as it would when played.
///
/// The game is first asked without a renderer. If that run fails or panics,
/// it is asked again with the renderer it would play with, for a game whose
/// plugins need one to build.
///
/// Each run is under a deadline, because the extractor answers from inside the
/// game's own `App` build and a project whose plugins block would otherwise hang
/// the editor's build. A kill becomes an ordinary extractor failure.
fn run_binary_extractor(binary: &Path, spec: &ShimSpec) -> Result<Extracted, String> {
    if !binary.is_file() {
        return Err(format!("game binary not found at {}", binary.display()));
    }
    let project_crates =
        crate::cargo_meta::project_crates(&spec.project_root, &spec.package_name, &spec.crate_name);
    let run = |renderer: Renderer| {
        let mut command = extractor_command(binary, spec, &project_crates);
        if renderer == Renderer::Kept {
            command.env(SCHEMA_KEEP_RENDERER_ENV, "1");
        }
        let child = command
            .spawn()
            .map_err(|e| format!("spawn extractor: {e}"))?;
        let output = wait_with_deadline(child, extractor_timeout())?;
        let mut extracted = read_extractor_output(&output)?;
        extracted.0.project_crates.clone_from(&project_crates);
        Ok(extracted)
    };
    better_extraction(run(Renderer::Off), || run(Renderer::Kept))
}

/// Whether the extractor run leaves the game's renderer as the game set it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Renderer {
    Off,
    Kept,
}

/// The first run if it was whole, else whichever of the two got further: a
/// whole second run, then a schema from either, then the first failure.
fn better_extraction(
    first: Result<Extracted, String>,
    second: impl FnOnce() -> Result<Extracted, String>,
) -> Result<Extracted, String> {
    if matches!(first, Ok((_, None))) {
        return first;
    }
    let second = second();
    if matches!(second, Ok((_, None))) {
        return second;
    }
    if first.is_err() && second.is_ok() {
        second
    } else {
        first
    }
}

/// The schema one extractor run printed, with the panic it recovered from if
/// it did.
fn read_extractor_output(output: &Output) -> Result<Extracted, String> {
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        return Err(format!(
            "extractor failed ({}): {}",
            output.status,
            extractor_failure_summary(&stderr)
        ));
    }
    let schema = parse_from_stdout(&output.stdout)?;
    let panic = stderr
        .contains("panicked at")
        .then(|| extractor_failure_summary(&stderr));
    Ok((schema, panic))
}

fn extractor_command(binary: &Path, spec: &ShimSpec, project_crates: &[String]) -> Command {
    let mut command = Command::new(binary);
    command
        .arg(SCHEMA_FLAG)
        .current_dir(&spec.project_root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    prepare_game_command(&mut command, binary);
    command.env(PROJECT_CRATES_ENV, project_crates.join(","));
    command
}

/// Each line `stdout` gives, read on a thread of its own so the reader can stop
/// waiting on it.
pub(crate) fn lines_on_a_thread(stdout: impl Read + Send + 'static) -> mpsc::Receiver<String> {
    let (send, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if send.send(line).is_err() {
                return;
            }
        }
    });
    lines
}

/// Collect a child's output, killing it if it outlives `timeout`.
///
/// `Child::wait_with_output` has no deadline and `Child::wait` alone
/// would deadlock against a full pipe, so the pipes are drained on their
/// own threads while the main one polls for exit.
fn wait_with_deadline(mut child: Child, timeout: Duration) -> Result<Output, String> {
    let stdout = child.stdout.take().map(drain_on_a_thread);
    let stderr = child.stderr.take().map(drain_on_a_thread);
    let deadline = Instant::now() + timeout;

    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => return Err(format!("wait for extractor: {e}")),
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "extractor did not finish within {}s (set {EXTRACTOR_TIMEOUT_VAR} to allow longer)",
                timeout.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(25));
    };

    let collect = |handle: Option<std::thread::JoinHandle<Vec<u8>>>| {
        handle.and_then(|h| h.join().ok()).unwrap_or_default()
    };
    Ok(Output {
        status,
        stdout: collect(stdout),
        stderr: collect(stderr),
    })
}

fn drain_on_a_thread(mut pipe: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = pipe.read_to_end(&mut buffer);
        buffer
    })
}

/// Variables that describe *this* process's build rather than the project's,
/// removed before invoking cargo on the project.
const HOST_BUILD_VARS: &[&str] = &[
    // The one that matters most: the editor runs under a pinned toolchain, and
    // an inherited `RUSTUP_TOOLCHAIN` overrides the project's own
    // `rust-toolchain.toml`.
    "RUSTUP_TOOLCHAIN",
    "RUSTC",
    "RUSTDOC",
    "RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "RUSTFLAGS",
    "CARGO_ENCODED_RUSTFLAGS",
    "CARGO",
    "CARGO_TARGET_DIR",
    "CARGO_BUILD_TARGET",
    "CARGO_BUILD_TARGET_DIR",
    "CARGO_BUILD_BUILD_DIR",
    "CARGO_MANIFEST_DIR",
    "CARGO_MANIFEST_PATH",
    "CARGO_CRATE_NAME",
    "CARGO_BIN_NAME",
    "CARGO_PRIMARY_PACKAGE",
    "CARGO_TARGET_TMPDIR",
];

/// Library search paths. `cargo run` puts the editor's own build directories
/// on them for the process it launches, and the user's shell may hold entries
/// a game needs to find system libraries.
const LIBRARY_PATH_VARS: &[&str] = &[
    "LD_LIBRARY_PATH",
    "DYLD_LIBRARY_PATH",
    "DYLD_FALLBACK_LIBRARY_PATH",
];

/// Prefixes of the per-crate variables cargo exports to a build.
const HOST_BUILD_PREFIXES: &[&str] = &["CARGO_PKG_", "CARGO_CFG_", "CARGO_FEATURE_"];

/// Detach `command` from the build environment the editor is running under.
///
/// The editor is usually itself launched by cargo, which fills the environment
/// with variables describing the editor's build. `RUSTUP_TOOLCHAIN` outranks a
/// project's `rust-toolchain.toml`, so inheriting it compiles the project with
/// the editor's compiler, which shares no fingerprints with the user's own
/// builds.
///
/// `CARGO_HOME`, `RUSTUP_HOME` and `PATH` are deliberately kept: they locate the
/// toolchain and the shared package cache. The library search paths are kept
/// too, less the entries inside the editor's own cargo target directory.
pub fn detach_from_host_build(command: &mut Command) {
    for variable in HOST_BUILD_VARS {
        command.env_remove(variable);
    }
    // The prefixed ones are per-crate and unbounded, so they have to be
    // discovered from this process's environment rather than listed.
    for (key, _) in std::env::vars_os() {
        if is_host_build_var(&key.to_string_lossy()) {
            command.env_remove(&key);
        }
    }
    for variable in LIBRARY_PATH_VARS {
        match inherited_search_path(variable) {
            Some(path) => command.env(variable, path),
            None => command.env_remove(variable),
        };
    }
}

/// The value of a search path variable a build or a game should start from.
///
/// For the library path variables this is what the editor was started with,
/// less the entries inside the editor's own cargo target directory.
fn inherited_search_path(variable: &str) -> Option<OsString> {
    let inherited = std::env::var_os(variable)?;
    if !LIBRARY_PATH_VARS.contains(&variable) {
        return Some(inherited);
    }
    let editor_target = std::env::current_exe()
        .ok()
        .and_then(|exe| cargo_target_dir_of(&exe));
    without_entries_under(&inherited, editor_target.as_deref())
}

/// The cargo target directory `exe` was built into, when it sits in one.
fn cargo_target_dir_of(exe: &Path) -> Option<PathBuf> {
    exe.ancestors()
        .skip(1)
        .find(|dir| dir.join(".rustc_info.json").is_file())
        .map(Path::to_path_buf)
}

/// `search_path` without the entries inside `excluded`, or `None` when nothing
/// is left. Entries are compared with symlinks resolved, and an empty entry,
/// which the loader reads as the working directory, is kept.
fn without_entries_under(search_path: &OsStr, excluded: Option<&Path>) -> Option<OsString> {
    let excluded = excluded.map(|dir| dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf()));
    let kept: Vec<PathBuf> = std::env::split_paths(search_path)
        .filter(|entry| {
            let Some(excluded) = &excluded else {
                return true;
            };
            if entry.as_os_str().is_empty() {
                return true;
            }
            let resolved = entry.canonicalize().unwrap_or_else(|_| entry.clone());
            !resolved.starts_with(excluded)
        })
        .collect();
    if kept.is_empty() {
        return None;
    }
    std::env::join_paths(kept).ok()
}

/// Whether a variable describes this process's build rather than the
/// project's, and so must not be inherited by a build or a game.
fn is_host_build_var(name: &str) -> bool {
    HOST_BUILD_VARS.contains(&name)
        || HOST_BUILD_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// Prepare a command that runs a built game: Play, and the schema extractor.
///
/// Keeps it from opening a console window of its own, detaches it from the
/// editor's build environment, then puts the directory holding the binary
/// on the dynamic library search path.
pub fn prepare_game_command(command: &mut Command, binary: &Path) {
    jackdaw_env::without_console_window(command);
    detach_from_host_build(command);
    put_game_libraries_first(command, binary);
}

/// Where Play and `jd run` run a copy of the built game from.
pub fn game_run_dir(jackdaw_dir: &Path) -> PathBuf {
    jackdaw_dir.join("run")
}

/// A command that runs the built game at `binary` from a copy in
/// [`game_run_dir`], prepared as [`prepare_game_command`] does, so a rebuild
/// can replace `binary` while the game runs. The libraries beside `binary`
/// stay on the search path. When the copy cannot be made, `binary` itself
/// runs.
pub fn game_command(binary: &Path, jackdaw_dir: &Path) -> Command {
    let program = match launch_copy(binary, &game_run_dir(jackdaw_dir)) {
        Ok(copy) => copy,
        Err(error) => {
            tracing::warn!(
                "running {} in place, since it could not be copied: {error}",
                binary.display()
            );
            binary.to_path_buf()
        }
    };
    let mut command = Command::new(program);
    prepare_game_command(&mut command, binary);
    command
}

/// A copy of `binary` in `dir`, made only when the copy there is missing or
/// differs from `binary` in size or modification time. The copy takes
/// `binary`'s modification time, and replaces an earlier one by rename, which
/// leaves a copy that is still running untouched.
fn launch_copy(binary: &Path, dir: &Path) -> std::io::Result<PathBuf> {
    let name = binary.file_name().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} names no file", binary.display()),
        )
    })?;
    let copy = dir.join(name);
    let source = std::fs::metadata(binary)?;
    let modified = source.modified()?;
    if let Ok(existing) = std::fs::metadata(&copy)
        && existing.len() == source.len()
        && existing.modified().is_ok_and(|time| time == modified)
    {
        return Ok(copy);
    }
    std::fs::create_dir_all(dir)?;
    let mut staging_name = OsString::from(".");
    staging_name.push(name);
    staging_name.push(format!(".{}", std::process::id()));
    let staging = dir.join(staging_name);
    let staged = std::fs::copy(binary, &staging).and_then(|_| {
        std::fs::File::options()
            .write(true)
            .open(&staging)?
            .set_modified(modified)?;
        std::fs::rename(&staging, &copy)
    });
    if let Err(error) = staged {
        let _ = std::fs::remove_file(&staging);
        return Err(error);
    }
    Ok(copy)
}

/// `inherited` with `first` ahead of it. Without `inherited`, `defaults`
/// follow, standing in for the loader's own defaults that setting the
/// variable replaces. An entry the variable cannot hold is left out and
/// logged.
fn search_path_after(
    first: Vec<PathBuf>,
    inherited: Option<OsString>,
    defaults: Vec<PathBuf>,
) -> Option<OsString> {
    let mut paths = first;
    match &inherited {
        Some(inherited) => paths.extend(std::env::split_paths(inherited)),
        None => paths.extend(defaults),
    }
    let kept: Vec<PathBuf> = paths
        .into_iter()
        .filter(|path| {
            let joinable = std::env::join_paths([path]).is_ok();
            if !joinable {
                tracing::warn!(
                    "left {} off the library search path, which cannot hold it",
                    path.display()
                );
            }
            joinable
        })
        .collect();
    std::env::join_paths(kept).ok()
}

/// The folders the loader searches by default that setting
/// [`dynamic_library_path_var`] replaces, as `cargo run` adds them back.
fn loader_defaults() -> Vec<PathBuf> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    let mut defaults = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        defaults.push(PathBuf::from(home).join("lib"));
    }
    defaults.push(PathBuf::from("/usr/local/lib"));
    defaults.push(PathBuf::from("/usr/lib"));
    defaults
}

/// The file beside a built game that lists the folders it loads shared
/// libraries from.
const LIBRARY_DIRS_FILE: &str = ".jackdaw-library-dirs";

/// The folders a game built at `binary` loads shared libraries from, in the
/// order `cargo run` searches them: the binary's folder, its `deps`, the
/// same profile's `deps` in `build_dir`, and the toolchain's `target_libdir`.
fn game_library_dirs(
    binary: &Path,
    build_dir: Option<&Path>,
    target_libdir: Option<&Path>,
) -> Vec<PathBuf> {
    let Some(dir) = binary.parent() else {
        return Vec::new();
    };
    let mut candidates = vec![dir.to_path_buf(), dir.join("deps")];
    if let Some(build_dir) = build_dir
        && let Some(profile) = dir.file_name()
    {
        candidates.push(build_dir.join(profile).join("deps"));
    }
    if let Some(target_libdir) = target_libdir {
        candidates.push(target_libdir.to_path_buf());
    }
    let mut dirs = Vec::new();
    for candidate in candidates {
        if !dirs.contains(&candidate) {
            dirs.push(candidate);
        }
    }
    dirs
}

/// The build directory cargo used, for `configured` as the game build gave
/// it. A path set with one of cargo's templates is asked of cargo.
fn effective_build_dir(project_root: &Path, configured: Option<&str>) -> Option<PathBuf> {
    let configured = configured?;
    if configured.contains('{') {
        return crate::shared_build::cargo_build_directory(project_root, configured)
            .map(PathBuf::from);
    }
    Some(PathBuf::from(configured))
}

/// The library folder of the toolchain that builds `project_root`, where its
/// standard library sits.
fn project_target_libdir(project_root: &Path) -> Option<PathBuf> {
    let mut command = user_toolchain_command("rustc");
    command
        .args(["--print", "target-libdir"])
        .current_dir(project_root);
    detach_from_host_build(&mut command);
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let dir = text.trim();
    (!dir.is_empty()).then(|| PathBuf::from(dir))
}

/// Write `dirs` beside `binary`, one per line, for the commands that later
/// run it. A folder the file cannot hold is left out and logged.
fn record_library_dirs(binary: &Path, dirs: &[PathBuf]) -> std::io::Result<()> {
    let mut contents = Vec::new();
    for dir in dirs {
        match library_dir_line(dir) {
            Some(line) => {
                contents.extend_from_slice(&line);
                contents.push(b'\n');
            }
            None => tracing::warn!(
                "left {} out of the game's library folders, since its path cannot be recorded",
                dir.display()
            ),
        }
    }
    std::fs::write(binary.with_file_name(LIBRARY_DIRS_FILE), contents)
}

/// `dir` as one line of [`LIBRARY_DIRS_FILE`], or `None` when it holds a
/// line break.
#[cfg(unix)]
fn library_dir_line(dir: &Path) -> Option<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt as _;
    let bytes = dir.as_os_str().as_bytes();
    (!bytes.contains(&b'\n')).then(|| bytes.to_vec())
}

/// `dir` as one line of [`LIBRARY_DIRS_FILE`], or `None` when it holds a
/// line break or is not Unicode.
#[cfg(not(unix))]
fn library_dir_line(dir: &Path) -> Option<Vec<u8>> {
    let text = dir.to_str()?;
    (!text.contains('\n')).then(|| text.as_bytes().to_vec())
}

/// The folders [`record_library_dirs`] wrote beside `binary`.
fn recorded_library_dirs(binary: &Path) -> Option<Vec<PathBuf>> {
    let contents = std::fs::read(binary.with_file_name(LIBRARY_DIRS_FILE)).ok()?;
    let dirs: Vec<PathBuf> = contents
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .filter_map(library_dir_from_line)
        .collect();
    (!dirs.is_empty()).then_some(dirs)
}

/// The folder one line of [`LIBRARY_DIRS_FILE`] names.
#[cfg(unix)]
fn library_dir_from_line(line: &[u8]) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt as _;
    Some(PathBuf::from(OsStr::from_bytes(line)))
}

/// The folder one line of [`LIBRARY_DIRS_FILE`] names.
#[cfg(not(unix))]
fn library_dir_from_line(line: &[u8]) -> Option<PathBuf> {
    let line = std::str::from_utf8(line).ok()?;
    Some(PathBuf::from(line.trim_end_matches('\r')))
}

/// The environment variable holding the dynamic library search path.
fn dynamic_library_path_var() -> &'static str {
    if cfg!(windows) {
        "PATH"
    } else if cfg!(target_os = "macos") {
        "DYLD_FALLBACK_LIBRARY_PATH"
    } else {
        "LD_LIBRARY_PATH"
    }
}

/// Put the folders a game built at `binary` loads shared libraries from at
/// the front of the dynamic library search path for `command`, as `cargo run`
/// does, keeping the value the command already sets, or else the inherited
/// one. Call it again after setting a game's own environment.
///
/// A game built with `bevy/dynamic_linking` does not start without them: it
/// needs the Bevy library from the build's `deps` and the toolchain's
/// standard library.
pub fn put_game_libraries_first(command: &mut Command, binary: &Path) {
    if !binary.parent().is_some_and(Path::is_dir) {
        return;
    }
    let dirs =
        recorded_library_dirs(binary).unwrap_or_else(|| game_library_dirs(binary, None, None));
    let variable = dynamic_library_path_var();
    let current = match command.get_envs().find(|(key, _)| *key == variable) {
        Some((_, value)) => value.map(OsStr::to_os_string),
        None => inherited_search_path(variable),
    };
    let already_first = current.as_ref().is_some_and(|current| {
        std::env::split_paths(current)
            .collect::<Vec<_>>()
            .starts_with(&dirs)
    });
    if already_first {
        return;
    }
    if let Some(joined) = search_path_after(dirs, current, loader_defaults()) {
        command.env(variable, joined);
    }
}

/// The executable path from one `compiler-artifact` line, when that artifact is
/// a binary belonging to `package_name`.
///
/// cargo emits `executable` as null for every non-binary unit, and the graph
/// contains binaries from dependencies too, so both filters are needed.
fn executable_for_package(line: &str, package_name: &str) -> Option<PathBuf> {
    let value = serde_json::from_str::<serde_json::Value>(line).ok()?;
    if value.get("reason").and_then(serde_json::Value::as_str)? != "compiler-artifact" {
        return None;
    }
    let executable = value.get("executable")?.as_str()?;
    let package_id = value
        .get("package_id")
        .and_then(serde_json::Value::as_str)?;
    if !package_id_names(package_id, package_name) {
        return None;
    }
    Some(PathBuf::from(executable))
}

/// Whether a cargo package id refers to `package_name`. Ids spell the
/// name either in the fragment (`...#my-game@0.1.0`) or, for path
/// packages that carry only a version there, as the last path segment
/// (`path+file:///home/u/my-game#0.1.0`).
fn package_id_names(package_id: &str, package_name: &str) -> bool {
    let normalize = |s: &str| s.replace('-', "_");
    let Some((base, fragment)) = package_id.rsplit_once('#') else {
        return false;
    };
    let name = match fragment.rsplit_once('@') {
        Some((name, _)) => name.to_string(),
        None => base.rsplit(['/', '\\']).next().unwrap_or("").to_string(),
    };
    normalize(&name) == normalize(package_name)
}

/// The error text when the build succeeded but produced no executable.
/// Almost always means the crate is a library with no `src/main.rs`.
fn no_binary_message(spec: &ShimSpec) -> String {
    format!(
        "`{}` built, but produced no executable.\n\
         note: jackdaw runs your game as an ordinary cargo binary, so the package needs a \
         binary target.\n\
         note: add a `src/main.rs` that builds a bevy `App` and adds your game plugin, or run \
         `jd migrate` to have one written for you.",
        spec.package_name,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_editor_builds_the_game_away_from_the_one_a_developer_builds() {
        let project = Path::new("/game");

        let editor = game_target_dir(&project.join(".jackdaw"));

        assert!(
            !editor.starts_with(project.join("target")),
            "an editor build must not land where a developer's own build does, got {}",
            editor.display()
        );
    }

    /// A background build leaves the user half the machine, and never
    /// asks for zero jobs on a single-core box.
    #[test]
    fn a_background_build_takes_half_the_cores() {
        assert_eq!(background_jobs(1), 1);
        assert_eq!(background_jobs(2), 1);
        assert_eq!(background_jobs(12), 6);
        assert_eq!(background_jobs(64), 32);
    }

    /// The editor pins its own toolchain; leaking that into the
    /// project's build compiles it with the wrong compiler, which shares
    /// no fingerprints with the user's own builds.
    #[test]
    fn the_editors_toolchain_and_crate_vars_do_not_reach_the_project() {
        assert!(is_host_build_var("RUSTUP_TOOLCHAIN"));
        assert!(is_host_build_var("CARGO_MANIFEST_DIR"));
        assert!(is_host_build_var("CARGO_TARGET_DIR"));
        assert!(is_host_build_var("CARGO_PKG_VERSION"));
        assert!(is_host_build_var("CARGO_FEATURE_DEFAULT"));
    }

    #[test]
    fn a_library_path_keeps_the_users_entries_and_drops_the_editors_build() {
        let target = Path::new("/work/jackdaw/target");
        let inherited = std::env::join_paths([
            Path::new("/work/jackdaw/target/debug/deps"),
            Path::new("/nix/store/vulkan-loader/lib"),
            Path::new("/work/jackdaw/target/debug"),
            Path::new("/run/opengl-driver/lib"),
        ])
        .unwrap();
        let kept = without_entries_under(&inherited, Some(target)).unwrap();
        assert_eq!(
            std::env::split_paths(&kept).collect::<Vec<_>>(),
            [
                PathBuf::from("/nix/store/vulkan-loader/lib"),
                PathBuf::from("/run/opengl-driver/lib"),
            ]
        );
    }

    #[test]
    fn a_library_path_is_kept_whole_for_an_installed_editor() {
        let inherited = std::env::join_paths([
            Path::new("/nix/store/vulkan-loader/lib"),
            Path::new("/run/opengl-driver/lib"),
        ])
        .unwrap();
        assert_eq!(
            without_entries_under(&inherited, None).as_deref(),
            Some(inherited.as_os_str())
        );
    }

    #[test]
    fn a_library_path_holding_only_the_editors_build_is_left_unset() {
        let inherited =
            std::env::join_paths([Path::new("/work/jackdaw/target/debug/deps")]).unwrap();
        assert_eq!(
            without_entries_under(&inherited, Some(Path::new("/work/jackdaw/target"))),
            None
        );
    }

    #[test]
    fn an_editor_built_by_cargo_knows_its_target_directory() {
        let target = tempfile::tempdir().unwrap();
        std::fs::write(target.path().join(".rustc_info.json"), "{}").unwrap();
        let exe = target.path().join("debug").join("jackdaw");
        assert_eq!(cargo_target_dir_of(&exe).as_deref(), Some(target.path()));

        let installed = tempfile::tempdir().unwrap();
        assert_eq!(
            cargo_target_dir_of(&installed.path().join("bin").join("jd")),
            None
        );
    }

    #[test]
    fn a_library_path_keeps_an_entry_for_the_working_directory() {
        let inherited = OsString::from("/nix/store/vulkan-loader/lib:");
        if cfg!(windows) {
            return;
        }
        assert_eq!(
            without_entries_under(&inherited, Some(Path::new("/work/jackdaw/target"))),
            Some(inherited)
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_editor_build_reached_through_a_symlink_is_still_dropped() {
        let home = tempfile::tempdir().unwrap();
        let target = home.path().join("real-target");
        std::fs::create_dir_all(target.join("debug/deps")).unwrap();
        let link = home.path().join("tgt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let inherited =
            std::env::join_paths([link.join("debug/deps"), PathBuf::from("/usr/lib")]).unwrap();
        let kept = without_entries_under(&inherited, Some(&target)).unwrap();
        assert_eq!(
            std::env::split_paths(&kept).collect::<Vec<_>>(),
            [PathBuf::from("/usr/lib")]
        );
    }

    #[test]
    fn a_games_own_libraries_come_before_the_inherited_ones() {
        let inherited = std::env::join_paths([Path::new("/usr/lib")]).unwrap();
        let defaults = vec![PathBuf::from("/usr/local/lib")];
        let joined = search_path_after(
            vec![PathBuf::from("/game/debug")],
            Some(inherited),
            defaults.clone(),
        )
        .unwrap();
        assert_eq!(
            std::env::split_paths(&joined).collect::<Vec<_>>(),
            [PathBuf::from("/game/debug"), PathBuf::from("/usr/lib")]
        );
        let alone =
            search_path_after(vec![PathBuf::from("/game/debug")], None, Vec::new()).unwrap();
        assert_eq!(alone, OsString::from("/game/debug"));
        let with_defaults =
            search_path_after(vec![PathBuf::from("/game/debug")], None, defaults).unwrap();
        assert_eq!(
            std::env::split_paths(&with_defaults).collect::<Vec<_>>(),
            [
                PathBuf::from("/game/debug"),
                PathBuf::from("/usr/local/lib")
            ]
        );
    }

    #[test]
    fn a_game_finds_its_libraries_in_the_shared_build_dir_and_the_projects_toolchain() {
        let binary = Path::new("/game/.jackdaw/target/game/debug/game");
        let toolchain = Path::new("/rustup/toolchains/1.92-x86_64/lib/rustlib/x86_64/lib");
        assert_eq!(
            game_library_dirs(binary, Some(Path::new("/game/target")), Some(toolchain)),
            [
                PathBuf::from("/game/.jackdaw/target/game/debug"),
                PathBuf::from("/game/.jackdaw/target/game/debug/deps"),
                PathBuf::from("/game/target/debug/deps"),
                toolchain.to_path_buf(),
            ]
        );
    }

    #[test]
    fn a_game_built_without_a_shared_build_dir_lists_each_folder_once() {
        let binary = Path::new("/game/.jackdaw/target/game/debug/game");
        let expected = [
            PathBuf::from("/game/.jackdaw/target/game/debug"),
            PathBuf::from("/game/.jackdaw/target/game/debug/deps"),
        ];
        assert_eq!(game_library_dirs(binary, None, None), expected);
        assert_eq!(
            game_library_dirs(binary, Some(Path::new("/game/.jackdaw/target/game")), None),
            expected
        );
    }

    #[test]
    fn a_plain_build_dir_is_taken_as_it_is() {
        assert_eq!(
            effective_build_dir(Path::new("/game"), Some("/game/target")),
            Some(PathBuf::from("/game/target"))
        );
        assert_eq!(effective_build_dir(Path::new("/game"), None), None);
    }

    #[test]
    fn play_searches_the_folders_the_build_recorded() {
        let project = tempfile::tempdir().unwrap();
        let jackdaw_dir = project.path().join(".jackdaw");
        let built_dir = game_target_dir(&jackdaw_dir).join("debug");
        std::fs::create_dir_all(&built_dir).unwrap();
        let built = built_dir.join("game");
        std::fs::write(&built, "binary").unwrap();
        let shared = project.path().join("target/debug/deps");
        let toolchain = project.path().join("toolchain/lib");
        let dirs = game_library_dirs(
            &built,
            Some(&project.path().join("target")),
            Some(&toolchain),
        );
        record_library_dirs(&built, &dirs).unwrap();

        let command = game_command(&built, &jackdaw_dir);

        let library_path = command
            .get_envs()
            .find(|(key, _)| *key == dynamic_library_path_var())
            .and_then(|(_, value)| value)
            .expect("the library path is set");
        let searched: Vec<PathBuf> = std::env::split_paths(library_path).collect();
        assert_eq!(
            &searched[..4],
            [built_dir.clone(), built_dir.join("deps"), shared, toolchain]
        );
    }

    #[test]
    fn a_failed_extractor_reports_its_panic_without_the_startup_log() {
        let stderr = "2026-11-24T20:46:11Z  INFO bevy_diagnostic: SystemInfo { os: \"Linux\" }\n\
            2026-11-24T20:46:11Z  WARN bevy_asset::io::source: Skip creating file watcher\n\
            \n\
            thread 'main' (870407) panicked at bevy_render/src/renderer/mod.rs:308:36:\n\
            Unable to find a GPU! Make sure you have installed required drivers!\n\
            note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n";
        let summary = extractor_failure_summary(stderr);
        assert!(summary.starts_with("thread 'main' (870407) panicked at"));
        assert!(summary.contains("Unable to find a GPU"));
        assert!(!summary.contains("SystemInfo"));
        assert!(!summary.contains("RUST_BACKTRACE"));
        assert!(summary.contains("jackdaw_runtime::maybe_windowless"));
    }

    #[test]
    fn a_failed_extractor_without_a_panic_reports_its_last_lines() {
        let stderr = "one\ntwo\nthree\nfour\nfive\nsix\nerror: schema extraction failed\n";
        let summary = extractor_failure_summary(stderr);
        assert_eq!(
            summary,
            "three\nfour\nfive\nsix\nerror: schema extraction failed"
        );
        assert!(!summary.contains("maybe_windowless"));
    }

    #[test]
    fn a_failed_extractor_that_printed_nothing_says_so() {
        assert_eq!(extractor_failure_summary("\n"), "it printed nothing");
    }

    #[test]
    fn a_long_panic_is_cut_with_a_mark_and_stops_at_the_backtrace() {
        let long: String = (0..12).map(|n| format!("line {n}\n")).collect();
        let summary =
            extractor_failure_summary(&format!("thread 'main' panicked at x.rs:1:1:\n{long}"));
        assert_eq!(summary.lines().count(), 9);
        assert!(summary.ends_with("..."));

        let traced = "thread 'main' panicked at x.rs:1:1:\nboom\nstack backtrace:\n   0: frame\n";
        assert_eq!(
            extractor_failure_summary(traced),
            "thread 'main' panicked at x.rs:1:1:\nboom"
        );
    }

    fn whole() -> Result<Extracted, String> {
        Ok((ProjectSchema::default(), None))
    }

    fn partial(panic: &str) -> Result<Extracted, String> {
        Ok((ProjectSchema::default(), Some(panic.to_string())))
    }

    #[test]
    fn a_whole_answer_without_a_renderer_is_not_asked_again() {
        let answer = better_extraction(whole(), || panic!("asked twice"));
        assert!(matches!(answer, Ok((_, None))));
    }

    #[test]
    fn a_game_that_needs_its_renderer_is_asked_again_with_it() {
        let after_panic = better_extraction(partial("no render app"), whole);
        assert!(matches!(after_panic, Ok((_, None))));
        let after_failure = better_extraction(Err("died".to_string()), whole);
        assert!(matches!(after_failure, Ok((_, None))));
    }

    #[test]
    fn a_partial_answer_is_kept_with_its_panic_when_the_renderer_does_not_help() {
        let answer = better_extraction(partial("no render app"), || Err("no gpu".to_string()));
        assert_eq!(answer.unwrap().1.as_deref(), Some("no render app"));
    }

    #[test]
    fn two_failures_report_the_first() {
        let answer = better_extraction(Err("first".to_string()), || Err("second".to_string()));
        assert_eq!(answer.unwrap_err(), "first");
    }

    #[test]
    fn the_extractor_is_told_the_project_s_crates() {
        let spec = ShimSpec {
            package_name: "bevy-jam".to_string(),
            crate_name: "bevy_jam".to_string(),
            project_root: PathBuf::from("/game"),
            extension_type: None,
        };

        let crates = ["bevy_jam".to_string(), "bevy_jam_core".to_string()];
        let command = extractor_command(Path::new("/game/bin"), &spec, &crates);

        let told = command
            .get_envs()
            .find(|(key, _)| *key == PROJECT_CRATES_ENV)
            .and_then(|(_, value)| value)
            .expect("the crate list is set");
        assert_eq!(told, "bevy_jam,bevy_jam_core");
    }

    #[test]
    fn a_game_command_uses_the_projects_toolchain() {
        let spec = ShimSpec {
            package_name: "my-game".to_string(),
            crate_name: "my_game".to_string(),
            project_root: PathBuf::from("/game"),
            extension_type: None,
        };
        let command = game_build_command(&spec, Path::new("/target"), None, BuildLoad::Foreground);
        let toolchain: Vec<_> = command
            .get_envs()
            .filter(|(key, _)| *key == "RUSTUP_TOOLCHAIN")
            .collect();
        assert_eq!(
            toolchain,
            [(std::ffi::OsStr::new("RUSTUP_TOOLCHAIN"), None)],
            "the editor's toolchain must be removed so the project's own applies"
        );
    }

    /// Locating the toolchain and the shared package cache is exactly
    /// what should carry over, so a project build reuses what is
    /// already downloaded.
    #[test]
    fn the_shared_toolchain_and_cache_locations_are_kept() {
        assert!(!is_host_build_var("PATH"));
        assert!(!is_host_build_var("CARGO_HOME"));
        assert!(!is_host_build_var("RUSTUP_HOME"));
    }

    const NO_ENV: DevProfileEnv = DevProfileEnv {
        opt_level: false,
        debug: false,
    };

    fn build_args(project: &Path) -> Vec<String> {
        let spec = ShimSpec {
            package_name: "game".to_string(),
            crate_name: "game".to_string(),
            project_root: project.to_path_buf(),
            extension_type: None,
        };
        let profile = dependency_profile_for(project, None, NO_ENV);
        game_build_command_with(
            &spec,
            Path::new("/target"),
            None,
            BuildLoad::Foreground,
            &profile,
        )
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
    }

    fn project_with_manifest(manifest: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("a temp dir");
        std::fs::write(dir.path().join("Cargo.toml"), manifest).expect("a manifest");
        dir
    }

    const PLAIN: &str = "[package]\nname = \"game\"\n[workspace]\n";

    /// An existing project's manifest stays as it is, and still gets a game
    /// that loads a large scene at a usable speed.
    #[test]
    fn a_plain_project_builds_with_optimised_dependencies() {
        let project = project_with_manifest(PLAIN);
        assert_eq!(
            dependency_profile_for(project.path(), None, NO_ENV),
            vec![
                DependencyProfileSetting::OptLevel,
                DependencyProfileSetting::LineTablesOnly
            ]
        );
        let args = build_args(project.path());
        for setting in [GAME_DEPENDENCY_OPT_LEVEL, GAME_DEPENDENCY_DEBUG] {
            let position = args.iter().position(|arg| arg == setting);
            let position = position.expect("the override is on the command line");
            assert_eq!(args[position - 1], "--config");
        }
        assert!(!args.iter().any(|arg| arg.contains("profile.dev.opt-level")));
    }

    #[test]
    fn a_project_that_picks_its_own_optimisation_keeps_it() {
        for profile in [
            "[profile.dev]\nopt-level = 1\n",
            "[profile.dev.package.\"*\"]\nopt-level = 3\n",
        ] {
            let project = project_with_manifest(&format!("{PLAIN}{profile}"));
            let args = build_args(project.path());
            assert!(!args.iter().any(|arg| arg == "--config"), "{profile}");
        }

        let project = project_with_manifest(PLAIN);
        std::fs::create_dir(project.path().join(".cargo")).expect("a folder");
        std::fs::write(
            project.path().join(".cargo/config.toml"),
            "[profile.dev.package.\"*\"]\nopt-level = 1\n",
        )
        .expect("a config");
        assert!(
            !build_args(project.path())
                .iter()
                .any(|arg| arg == "--config")
        );
    }

    /// Cargo reads config from every parent folder and its home, and from the
    /// environment, and a setting in any of them is the project's choice.
    #[test]
    fn a_dev_profile_in_any_config_cargo_reads_is_kept() {
        const CHOSEN: &str = "[profile.dev.package.\"*\"]\nopt-level = 1\n";
        let write_config = |folder: &Path| {
            std::fs::create_dir_all(folder).expect("a folder");
            std::fs::write(folder.join("config.toml"), CHOSEN).expect("a config");
        };

        let parent = tempfile::tempdir().expect("a temp dir");
        let project = parent.path().join("game");
        std::fs::create_dir(&project).expect("a project");
        std::fs::write(project.join("Cargo.toml"), PLAIN).expect("a manifest");
        assert_eq!(dependency_profile_for(&project, None, NO_ENV).len(), 2);
        assert!(
            dependency_profile_for(
                &project,
                None,
                DevProfileEnv {
                    opt_level: true,
                    ..NO_ENV
                }
            )
            .is_empty(),
            "the environment"
        );
        assert_eq!(
            dependency_profile_for(
                &project,
                None,
                DevProfileEnv {
                    debug: true,
                    ..NO_ENV
                }
            ),
            vec![DependencyProfileSetting::OptLevel],
            "the debug environment variable"
        );

        let home = tempfile::tempdir().expect("a temp dir");
        write_config(home.path());
        assert!(
            dependency_profile_for(&project, Some(home.path()), NO_ENV).is_empty(),
            "cargo's home"
        );

        write_config(&parent.path().join(".cargo"));
        assert!(
            dependency_profile_for(&project, None, NO_ENV).is_empty(),
            "a parent folder"
        );
    }

    #[test]
    fn a_project_that_sets_only_dependency_debug_info_keeps_it() {
        let project = project_with_manifest(&format!(
            "{PLAIN}[profile.dev.package.\"*\"]\ndebug = true\n"
        ));
        assert_eq!(
            dependency_profile_for(project.path(), None, NO_ENV),
            vec![DependencyProfileSetting::OptLevel]
        );
    }

    #[test]
    fn a_project_that_sets_the_dev_debug_level_keeps_it() {
        let project = project_with_manifest(&format!("{PLAIN}[profile.dev]\ndebug = 0\n"));
        assert_eq!(
            dependency_profile_for(project.path(), None, NO_ENV),
            vec![DependencyProfileSetting::OptLevel]
        );
    }

    #[test]
    fn a_workspace_members_profile_comes_from_the_workspace_root() {
        let root = project_with_manifest(
            "[workspace]\nmembers = [\"game\"]\n[profile.dev.package.\"*\"]\nopt-level = 3\n",
        );
        let member = root.path().join("game");
        std::fs::create_dir(&member).expect("a member");
        std::fs::write(member.join("Cargo.toml"), "[package]\nname = \"game\"\n")
            .expect("a manifest");
        assert!(!build_args(&member).iter().any(|arg| arg == "--config"));
    }

    #[test]
    fn registry_and_path_package_ids_are_recognised() {
        assert!(package_id_names(
            "registry+https://github.com/rust-lang/crates.io-index#my-game@0.1.0",
            "my-game"
        ));
        assert!(package_id_names(
            "path+file:///home/u/my-game#0.1.0",
            "my-game"
        ));
        assert!(package_id_names(
            "path+file:///home/u/my-game#0.1.0",
            "my_game"
        ));
        assert!(!package_id_names(
            "path+file:///home/u/other#0.1.0",
            "my-game"
        ));
    }

    #[test]
    fn a_broken_timeout_override_cannot_reintroduce_a_hang() {
        assert_eq!(extractor_timeout_from(None), EXTRACTOR_TIMEOUT);
        assert_eq!(
            extractor_timeout_from(Some("300")),
            Duration::from_secs(300)
        );
        assert_eq!(
            extractor_timeout_from(Some(" 45 ")),
            Duration::from_secs(45)
        );
        assert_eq!(extractor_timeout_from(Some("0")), EXTRACTOR_TIMEOUT);
        assert_eq!(extractor_timeout_from(Some("forever")), EXTRACTOR_TIMEOUT);
        assert_eq!(extractor_timeout_from(Some("-1")), EXTRACTOR_TIMEOUT);
    }

    /// A game that never exits must not hold the editor's build open.
    #[cfg(unix)]
    #[test]
    fn an_extractor_that_never_exits_is_killed_at_the_deadline() {
        let child = Command::new("sleep")
            .arg("120")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn sleep");

        let started = Instant::now();
        let result = wait_with_deadline(child, Duration::from_millis(200));

        let message = result.expect_err("a hung extractor must not succeed");
        assert!(message.contains("did not finish"), "got {message}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the deadline must fire, not the process"
        );
    }

    #[cfg(unix)]
    #[test]
    fn output_still_reaches_the_caller_when_the_extractor_exits_in_time() {
        let child = Command::new("echo")
            .arg("hello")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn echo");

        let output = wait_with_deadline(child, Duration::from_secs(30)).expect("echo finishes");
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "hello");
    }

    /// A build cancelled while cargo runs stops at once rather than finishing.
    #[test]
    fn a_cancelled_build_stops_without_finishing() {
        let root = std::env::temp_dir().join(format!("jackdaw-cancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).expect("fixture dirs");
        std::fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"cancelled-game\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
             [workspace]\n\n[dependencies]\n",
        )
        .expect("fixture manifest");
        std::fs::write(root.join("src/main.rs"), "fn main() {}\n").expect("fixture source");
        let spec = ShimSpec {
            package_name: "cancelled-game".to_string(),
            crate_name: "cancelled_game".to_string(),
            project_root: root.clone(),
            extension_type: None,
        };
        let jackdaw_dir = root.join(".jackdaw");
        std::fs::create_dir_all(&jackdaw_dir).expect("jackdaw dir");

        let result = build_project_binary_cancellable(
            &spec,
            &jackdaw_dir,
            BuildLoad::Foreground,
            &AtomicBool::new(true),
            &mut |_| {},
        );
        let Err(ProjectBuildError::Io(error)) = result else {
            panic!("a cancelled build must not succeed");
        };
        assert_eq!(error.kind(), std::io::ErrorKind::Interrupted);
        assert!(
            !game_target_dir(&jackdaw_dir)
                .join("debug/cancelled-game")
                .exists(),
            "cargo was stopped before it linked the game"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A project that does not compile fails with the compiler's own errors
    /// in it. The editor shows this text and nothing else, so a build that
    /// drops them leaves only "project failed to compile".
    #[test]
    fn a_project_that_does_not_compile_reports_the_compilers_own_errors() {
        let root = std::env::temp_dir().join(format!("jackdaw-broken-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).expect("fixture dirs");
        std::fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"broken-game\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
             [workspace]\n\n[dependencies]\n",
        )
        .expect("fixture manifest");
        // No dependencies, so this compiles (and fails) in about a second.
        std::fs::write(
            root.join("src/main.rs"),
            "fn main() { let _: u32 = \"not a number\"; }\n",
        )
        .expect("fixture source");

        let spec = ShimSpec {
            package_name: "broken-game".to_string(),
            crate_name: "broken_game".to_string(),
            project_root: root.clone(),
            extension_type: None,
        };
        let jackdaw_dir = root.join(".jackdaw");
        std::fs::create_dir_all(&jackdaw_dir).expect("jackdaw dir");

        let mut reported: Vec<String> = Vec::new();
        let result = build_project_binary(&spec, &jackdaw_dir, &mut |event| {
            if let BuildEvent::Log(line) = event {
                reported.push(line);
            }
        });
        let Err(ProjectBuildError::Compile { log }) = result else {
            panic!("a project that does not compile must fail as a compile error");
        };
        assert!(
            log.contains("E0308") && log.contains("mismatched types"),
            "the compiler's own diagnostic has to survive the trip:\n{log}"
        );
        assert!(
            !log.contains("no diagnostics"),
            "and it must not be reported as having said nothing:\n{log}"
        );
        // The panel shows what the reporter is handed, and `Display` for a
        // compile failure is one line, so cargo's own account has to arrive
        // here rather than only inside the error.
        let reported = reported.join("\n");
        assert!(
            reported.contains("E0308"),
            "the diagnostic reaches the build panel:\n{reported}"
        );
        assert!(
            reported.contains("could not compile"),
            "and so does cargo's own account of the failure:\n{reported}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_build_that_says_nothing_at_all_still_says_so() {
        assert_eq!(
            compile_failure_log(String::new(), "   \n"),
            "project failed to compile, and cargo reported no diagnostics"
        );
    }

    /// A failure before compilation starts is cargo's alone: nothing reaches
    /// the JSON stream, so the stderr is the whole account of it.
    #[test]
    fn cargos_own_failure_is_carried_when_no_diagnostic_is() {
        let log = compile_failure_log(
            String::new(),
            "error: failed to select a version for `serde`\n",
        );
        assert!(log.contains("failed to select a version"), "got {log}");
        assert!(!log.contains("no diagnostics"), "got {log}");
    }

    #[test]
    fn both_accounts_are_kept_when_both_have_something_to_say() {
        let log = compile_failure_log(
            "error[E0308]: mismatched types\n".to_string(),
            "error: could not compile `broken-game` due to 1 previous error",
        );
        assert!(log.contains("E0308"), "got {log}");
        assert!(log.contains("could not compile"), "got {log}");
    }

    #[test]
    fn an_old_toolchain_failure_names_the_fix() {
        let dir = temp_project_dir("old_toolchain");
        for stderr in [
            "error: rustc 1.96.0 is not supported by the following packages:\n",
            "error: rustc 1.96.0 is not supported by the following package:\n",
        ] {
            let log = with_toolchain_hint(String::new(), stderr, &dir);
            assert!(log.contains("rustup update stable"), "got {log}");
        }
        let other = with_toolchain_hint(String::new(), "error: could not compile `x`\n", &dir);
        assert!(other.is_empty(), "got {other}");

        std::fs::write(
            dir.join("rust-toolchain.toml"),
            "[toolchain]\nchannel = \"1.90.0\"\n",
        )
        .unwrap();
        let pinned = with_toolchain_hint(
            String::new(),
            "rustc 1.90.0 is not supported by the following packages",
            &dir,
        );
        assert!(pinned.contains("Raise the channel"), "got {pinned}");
        assert!(!pinned.contains("rustup update"), "got {pinned}");
    }

    fn temp_project_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("jackdaw_hint_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn only_binary_artifacts_of_the_game_package_are_taken() {
        let bin = r#"{"reason":"compiler-artifact","package_id":"path+file:///w/my-game#0.1.0","executable":"/w/target/debug/my-game"}"#;
        assert_eq!(
            executable_for_package(bin, "my-game"),
            Some(PathBuf::from("/w/target/debug/my-game"))
        );

        let lib = r#"{"reason":"compiler-artifact","package_id":"path+file:///w/my-game#0.1.0","executable":null}"#;
        assert_eq!(executable_for_package(lib, "my-game"), None);

        let other = r#"{"reason":"compiler-artifact","package_id":"path+file:///w/tool#0.1.0","executable":"/w/target/debug/tool"}"#;
        assert_eq!(executable_for_package(other, "my-game"), None);
    }

    #[test]
    fn a_shared_build_dir_reaches_cargo_as_config_and_is_absent_otherwise() {
        let spec = ShimSpec {
            package_name: "game".to_string(),
            crate_name: "game".to_string(),
            project_root: PathBuf::from("/game"),
            extension_type: None,
        };
        let args = |build_dir: Option<&str>| -> Vec<String> {
            game_build_command_with(
                &spec,
                Path::new("/game/.jackdaw/target/game"),
                build_dir,
                BuildLoad::Foreground,
                &[],
            )
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
        };

        let shared = args(Some(r"C:\game\target"));
        let position = shared
            .iter()
            .position(|arg| arg.starts_with("build.build-dir="))
            .expect("the build directory is set");
        assert_eq!(shared[position - 1], "--config");
        assert_eq!(shared[position], r#"build.build-dir="C:\\game\\target""#);
        assert!(shared.iter().any(|arg| arg == "--target-dir"));

        let alone = args(None);
        assert!(!alone.iter().any(|arg| arg.contains("build-dir")));
        assert!(alone.iter().any(|arg| arg == "--target-dir"));
    }

    #[test]
    fn only_a_wait_on_the_projects_own_build_lock_is_reported() {
        let waiting = "Blocking waiting for file lock on build directory";
        assert_eq!(
            build_lock_wait(&format!("    {waiting}")).as_deref(),
            Some(waiting)
        );
        assert!(
            build_lock_wait("    Blocking waiting for file lock on artifact directory").is_some()
        );
        assert!(build_lock_wait("    Blocking waiting for file lock on package cache").is_none());
        assert!(build_lock_wait("   Compiling game v0.1.0").is_none());
    }

    #[test]
    fn a_colored_wait_is_still_reported_without_its_color() {
        let colored =
            "\u{1b}[1m\u{1b}[36m    Blocking\u{1b}[0m waiting for file lock on build directory";
        assert_eq!(
            build_lock_wait(colored).as_deref(),
            Some("Blocking waiting for file lock on build directory")
        );
    }

    #[test]
    fn the_editors_own_build_dir_does_not_reach_the_project() {
        assert!(is_host_build_var("CARGO_BUILD_BUILD_DIR"));
    }

    fn set_modified(path: &Path, time: std::time::SystemTime) {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

    #[test]
    fn the_game_is_copied_only_when_the_build_changed_it() {
        let dir = tempfile::tempdir().unwrap();
        let built = dir.path().join("debug/game");
        std::fs::create_dir_all(built.parent().unwrap()).unwrap();
        std::fs::write(&built, "first").unwrap();
        let play = dir.path().join("play");

        let copy = launch_copy(&built, &play).unwrap();
        assert_eq!(copy, play.join("game"));
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "first");
        let built_time = std::fs::metadata(&built).unwrap().modified().unwrap();
        assert_eq!(
            std::fs::metadata(&copy).unwrap().modified().unwrap(),
            built_time
        );

        std::fs::write(&copy, "marks").unwrap();
        set_modified(&copy, built_time);
        launch_copy(&built, &play).unwrap();
        assert_eq!(
            std::fs::read_to_string(&copy).unwrap(),
            "marks",
            "an unchanged build is not copied again"
        );

        std::fs::write(&built, "rebuilt with more").unwrap();
        launch_copy(&built, &play).unwrap();
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "rebuilt with more");

        std::fs::write(&built, "same size here...").unwrap();
        set_modified(&built, built_time + Duration::from_secs(60));
        launch_copy(&built, &play).unwrap();
        assert_eq!(
            std::fs::read_to_string(&copy).unwrap(),
            "same size here...",
            "a newer build of the same size is copied"
        );
        let leftovers: Vec<_> = std::fs::read_dir(&play)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, [OsString::from("game")]);
    }

    #[cfg(unix)]
    #[test]
    fn a_running_copy_survives_the_next_copy() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let built = dir.path().join("game");
        std::fs::write(&built, "#!/bin/sh\nsleep 5\n").unwrap();
        std::fs::set_permissions(&built, std::fs::Permissions::from_mode(0o755)).unwrap();
        let play = dir.path().join("play");
        let copy = launch_copy(&built, &play).unwrap();
        let mut running = Command::new(&copy).spawn().unwrap();

        std::fs::write(&built, "#!/bin/sh\nexit 0\n").unwrap();
        let replaced = launch_copy(&built, &play);

        let _ = running.kill();
        let _ = running.wait();
        assert_eq!(replaced.unwrap(), copy);
        assert_eq!(
            std::fs::read_to_string(&copy).unwrap(),
            "#!/bin/sh\nexit 0\n"
        );
    }

    #[test]
    fn play_runs_a_copy_and_keeps_the_built_folder_on_the_library_path() {
        let project = tempfile::tempdir().unwrap();
        let jackdaw_dir = project.path().join(".jackdaw");
        let built_dir = game_target_dir(&jackdaw_dir).join("debug");
        std::fs::create_dir_all(&built_dir).unwrap();
        let built = built_dir.join("game");
        std::fs::write(&built, "binary").unwrap();

        let command = game_command(&built, &jackdaw_dir);

        assert_eq!(
            Path::new(command.get_program()),
            game_run_dir(&jackdaw_dir).join("game")
        );
        let library_path = command
            .get_envs()
            .find(|(key, _)| *key == dynamic_library_path_var())
            .and_then(|(_, value)| value)
            .expect("the library path is set");
        assert_eq!(
            std::env::split_paths(library_path).next().as_deref(),
            Some(built_dir.as_path())
        );
    }

    fn library_path_of(command: &Command) -> Vec<PathBuf> {
        let value = command
            .get_envs()
            .find(|(key, _)| *key == dynamic_library_path_var())
            .and_then(|(_, value)| value)
            .expect("the library path is set");
        std::env::split_paths(value).collect()
    }

    #[test]
    fn a_games_libraries_stay_ahead_of_a_library_path_the_run_sets() {
        let project = tempfile::tempdir().unwrap();
        let jackdaw_dir = project.path().join(".jackdaw");
        let built_dir = game_target_dir(&jackdaw_dir).join("debug");
        std::fs::create_dir_all(&built_dir).unwrap();
        let built = built_dir.join("game");
        std::fs::write(&built, "binary").unwrap();
        let dirs = game_library_dirs(&built, Some(&project.path().join("target")), None);
        record_library_dirs(&built, &dirs).unwrap();

        let mut command = game_command(&built, &jackdaw_dir);
        command.env(dynamic_library_path_var(), "/user/lib");
        put_game_libraries_first(&mut command, &built);

        let mut expected = dirs.clone();
        expected.push(PathBuf::from("/user/lib"));
        assert_eq!(library_path_of(&command), expected);

        put_game_libraries_first(&mut command, &built);
        assert_eq!(
            library_path_of(&command),
            expected,
            "applied twice, listed once"
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_entry_the_search_path_cannot_hold_is_left_out_alone() {
        let joined = search_path_after(
            vec![
                PathBuf::from("/game/debug"),
                PathBuf::from("/odd:name/deps"),
            ],
            Some(OsString::from("/usr/lib")),
            Vec::new(),
        )
        .unwrap();
        assert_eq!(joined, OsString::from("/game/debug:/usr/lib"));
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_whose_path_is_not_unicode_is_still_recorded() {
        use std::os::unix::ffi::OsStrExt as _;
        let root = tempfile::tempdir().unwrap();
        let odd = root.path().join(OsStr::from_bytes(b"game-\xff"));
        let built_dir = odd.join("debug");
        std::fs::create_dir_all(&built_dir).unwrap();
        let built = built_dir.join("game");
        let broken = root.path().join("line\nbreak");
        let dirs = vec![built_dir.clone(), broken, built_dir.join("deps")];

        record_library_dirs(&built, &dirs).unwrap();

        assert_eq!(
            recorded_library_dirs(&built),
            Some(vec![built_dir.clone(), built_dir.join("deps")])
        );
    }

    #[test]
    fn a_game_that_cannot_be_copied_runs_in_place() {
        let project = tempfile::tempdir().unwrap();
        let missing = project.path().join("nothing-built");
        let command = game_command(&missing, &project.path().join(".jackdaw"));
        assert_eq!(Path::new(command.get_program()), missing);
    }

    /// A crate with no dependencies whose manifest carries the dependency
    /// profile, as a new project's does. Its own config names its build
    /// directory, which outranks any the user's cargo config sets.
    fn shared_fixture(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("jackdaw-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("Cargo.toml"),
            format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
                 [workspace]\n\n[profile.dev.package.\"*\"]\nopt-level = 2\n\
                 debug = \"line-tables-only\"\n\n[dependencies]\n"
            ),
        )
        .unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::create_dir_all(root.join(".cargo")).unwrap();
        std::fs::write(
            root.join(".cargo/config.toml"),
            "[build]\nbuild-dir = \"target\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join(".jackdaw")).unwrap();
        root
    }

    /// Whether the cargo that builds `root` takes `build.build-dir`, saying
    /// so when it does not.
    #[expect(clippy::print_stderr, reason = "a skipped test says why in its output")]
    fn cargo_shares_build_dirs(root: &Path) -> bool {
        let supported = crate::shared_build::supports_build_dir(
            crate::shared_build::project_cargo_version(root),
        );
        if !supported {
            eprintln!("skipped: the installed cargo is older than 1.91 and has no build.build-dir");
        }
        supported
    }

    fn spec_for(root: &Path, name: &str) -> ShimSpec {
        ShimSpec {
            package_name: name.to_string(),
            crate_name: name.replace('-', "_"),
            project_root: root.to_path_buf(),
            extension_type: None,
        }
    }

    /// Run a plain `cargo build` in `root`, as a developer does, and return
    /// whether each unit it produced was already built.
    fn developer_build(root: &Path) -> Vec<bool> {
        let mut command = user_toolchain_command("cargo");
        command
            .args(["build", "--message-format=json"])
            .current_dir(root)
            .stderr(Stdio::null());
        detach_from_host_build(&mut command);
        command.env_remove("CARGO_BUILD_BUILD_DIR");
        let output = command.output().unwrap();
        assert!(output.status.success());
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|value| value["reason"] == "compiler-artifact")
            .map(|value| value["fresh"] == true)
            .collect()
    }

    #[test]
    fn a_developer_build_after_the_editors_compiles_nothing() {
        let root = shared_fixture("shared-editor-first");
        if !cargo_shares_build_dirs(&root) {
            return;
        }
        let spec = spec_for(&root, "shared-editor-first");

        let build = build_project_binary(&spec, &root.join(".jackdaw"), &mut |_| {}).unwrap();

        assert!(
            build
                .binary
                .starts_with(game_target_dir(&root.join(".jackdaw")))
        );
        assert!(
            root.join("target/debug").is_dir(),
            "the editor's build put its intermediate files in the project's target"
        );
        let fresh = developer_build(&root);
        assert!(
            !fresh.is_empty() && fresh.iter().all(|fresh| *fresh),
            "{fresh:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_editor_build_after_the_developers_compiles_nothing() {
        let root = shared_fixture("shared-developer-first");
        if !cargo_shares_build_dirs(&root) {
            return;
        }
        let spec = spec_for(&root, "shared-developer-first");
        assert!(developer_build(&root).iter().any(|fresh| !fresh));

        let mut compiled = Vec::new();
        build_project_binary(&spec, &root.join(".jackdaw"), &mut |event| {
            if let BuildEvent::Compiled {
                crate_name, fresh, ..
            } = event
            {
                compiled.push((crate_name, fresh));
            }
        })
        .unwrap();

        assert!(!compiled.is_empty());
        assert!(
            compiled.iter().all(|(_, fresh)| *fresh),
            "every unit is reused: {compiled:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
