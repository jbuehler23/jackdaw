//! The prepared Bevy build: the game template's dependencies compiled once
//! for an editor and a compiler, then copied into each new project's build
//! folder so its first build compiles only the game.
//!
//! A set lives in `<launcher_dir>/warm/<key>/`, holding `project/` (a game
//! scaffolded from the template with the default modules and features),
//! `stamp.json` and `warm.log`. `<key>.lock` beside it is held while the set
//! is built, removed or copied from.

use std::fs::File;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use jackdaw_env::process::{StderrCapture, run_captured};
use jackdaw_env::user_toolchain_command;
use serde::{Deserialize, Serialize};

use crate::binary::{BuildLoad, apply_load, detach_from_host_build, lines_on_a_thread};
use crate::bootstrap::{SetupProgress, error_summary, report_cargo_line};
use crate::shared_build::{build_dir_config, parse_cargo_version, supports_build_dir, toml_string};

/// The package name of the project a prepared Bevy build compiles.
pub const WARM_PACKAGE: &str = "prepared-bevy";

const STAMP_FILE: &str = "stamp.json";
const LOG_FILE: &str = "warm.log";
const PROJECT_DIR: &str = "project";
const PARTIAL_PROJECT_DIR: &str = "project.partial";
const STAGING_PREFIX: &str = ".build-filling-";

/// Room a fill leaves free beyond the bytes it copies.
const SPACE_MARGIN: u64 = 2_000_000_000;

/// The tag cargo writes into a target folder it creates, so backup tools
/// skip it.
const CACHEDIR_TAG: &str = "Signature: 8a477f597d28d172789f06886806bc55\n\
# This file is a cache directory tag created by cargo.\n\
# For information about cache directory tags see https://bford.info/cachedir/\n";

/// How often a running build checks whether it was cancelled.
pub(crate) const CANCEL_POLL: Duration = Duration::from_millis(50);

/// What a prepared Bevy build was made with. A game built with the same key
/// compiles its dependencies to the same units.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarmKey {
    /// The editor's build name: its version or nightly.
    pub editor: String,
    /// The Bevy commit the editor tracks, or its Bevy version for a release.
    pub bevy: String,
    /// `rustc -vV` of the toolchain a game build uses.
    pub rustc: String,
    /// `cargo -V` of the same toolchain.
    pub cargo: String,
    /// The target triple games build for.
    pub target: String,
}

impl WarmKey {
    /// The key for this editor and the toolchain a game build in `dir` uses:
    /// the toolchain file there or above it, otherwise the rustup default.
    pub fn probe(dir: &Path) -> Result<Self, String> {
        let rustc = tool_output(dir, "rustc", "-vV")?;
        let cargo = tool_output(dir, "cargo", "-V")?;
        Ok(Self::for_this_editor(rustc, cargo))
    }

    fn for_this_editor(rustc: String, cargo: String) -> Self {
        let target = rustc
            .lines()
            .find_map(|line| line.strip_prefix("host:"))
            .map_or_else(
                || jackdaw_env::HOST_TRIPLE.to_string(),
                |host| host.trim().to_string(),
            );
        Self {
            editor: crate::build_name().to_string(),
            bevy: crate::BEVY_REV.unwrap_or(crate::BEVY_VERSION).to_string(),
            rustc,
            cargo,
            target,
        }
    }

    /// The set's folder name: the editor's name, then a hash of the whole key.
    pub fn folder_name(&self) -> String {
        let editor: String = self
            .editor
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        format!("{editor}-{:016x}", self.hash())
    }

    /// The compiler's version line, such as `rustc 1.100.1 (20ddd0171 2026-11-25)`.
    pub fn compiler(&self) -> &str {
        self.rustc.lines().next().unwrap_or_default()
    }

    /// FNV-1a over every field, stable across platforms and releases.
    fn hash(&self) -> u64 {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for field in [
            &self.editor,
            &self.bevy,
            &self.rustc,
            &self.cargo,
            &self.target,
        ] {
            for byte in field.bytes().chain(std::iter::once(0)) {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0100_0000_01b3);
            }
        }
        hash
    }

    fn same_editor(&self, other: &Self) -> bool {
        self.editor == other.editor && self.bevy == other.bevy && self.target == other.target
    }

    fn same_compiler(&self, other: &Self) -> bool {
        self.rustc == other.rustc && self.cargo == other.cargo && self.target == other.target
    }
}

fn tool_output(dir: &Path, program: &str, arg: &str) -> Result<String, String> {
    let mut command = user_toolchain_command(program);
    command.arg(arg).current_dir(dir);
    detach_from_host_build(&mut command);
    let output = run_captured(&mut command)?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// What `stamp.json` records.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct WarmStamp {
    #[serde(flatten)]
    key: WarmKey,
    /// When the last build started, in seconds since the Unix epoch.
    started: u64,
    /// When it finished, when it did.
    finished: Option<u64>,
    complete: bool,
    /// Why a complete set cannot be copied from.
    #[serde(default)]
    unusable: Option<String>,
    /// What the last build reported when it failed. Cleared when the next
    /// build starts.
    #[serde(default)]
    failure: Option<String>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// Why a prepared Bevy build does not fit this editor and compiler.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StaleReason {
    /// One was made by this editor with another compiler.
    CompilerChanged {
        /// The compiler it was made with.
        made_with: String,
        /// The compiler a build uses now.
        now: String,
    },
    /// One was made with this compiler for another editor.
    EditorChanged {
        /// The editor it was made for.
        made_for: String,
    },
}

impl StaleReason {
    /// The reason as a phrase.
    pub fn describe(&self) -> String {
        match self {
            Self::CompilerChanged { made_with, now } => {
                format!("it was made with {made_with}, and {now} builds now")
            }
            Self::EditorChanged { made_for } => format!("it was made for editor {made_for}"),
        }
    }
}

/// Where a prepared Bevy build stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WarmStatus {
    /// None was started for this editor and compiler.
    Missing,
    /// One was started and has not finished: it is running, or it stopped,
    /// and building again resumes it.
    Building,
    /// It finished and fits this editor and compiler.
    Ready,
    /// It finished, and cannot be copied from for this reason.
    Unusable(String),
    /// The last build failed with this error and none ran since.
    Failed(String),
    /// None fits, and one made for something else is there.
    Stale(StaleReason),
}

impl WarmStatus {
    /// The status as a sentence about the prepared Bevy build.
    pub fn describe(&self) -> String {
        match self {
            Self::Missing => {
                "there is no prepared Bevy build for this editor and compiler yet".to_string()
            }
            Self::Building => "the prepared Bevy build has not finished".to_string(),
            Self::Ready => "the prepared Bevy build is ready".to_string(),
            Self::Unusable(reason) => format!("the prepared Bevy build cannot be used: {reason}"),
            Self::Failed(_) => "the last prepared Bevy build failed".to_string(),
            Self::Stale(reason) => {
                format!(
                    "the prepared Bevy build is out of date: {}",
                    reason.describe()
                )
            }
        }
    }
}

/// Why building a prepared Bevy build stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WarmBuildError {
    /// The cancel flag was set. Building again resumes.
    Cancelled,
    /// Another build, a removal or a fill holds the set. Building again once
    /// it is done goes ahead.
    Busy,
    /// A step failed, with what it reported.
    Failed(String),
}

impl std::fmt::Display for WarmBuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("the prepared Bevy build was stopped"),
            Self::Busy => f.write_str(BUSY),
            Self::Failed(detail) => write!(f, "the prepared Bevy build failed: {detail}"),
        }
    }
}

/// A finished build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WarmBuilt {
    /// Sets this editor made with another compiler, removed once this one
    /// finished.
    pub removed: Vec<PathBuf>,
}

/// The cargo a developer's plain `cargo build` runs, which a prepared Bevy
/// build is made with.
pub fn user_cargo() -> Command {
    user_toolchain_command("cargo")
}

/// The folder holding every prepared Bevy build.
pub fn warm_root() -> Option<PathBuf> {
    Some(jackdaw_env::paths::launcher_dir()?.join("warm"))
}

/// One set found in the folder holding them.
#[derive(Clone, Debug)]
pub struct WarmSetInfo {
    pub dir: PathBuf,
    pub key: WarmKey,
    pub complete: bool,
    pub unusable: Option<String>,
    /// The bytes its files take.
    pub size: u64,
    /// Whether it is the set for the key it was listed against.
    pub current: bool,
}

/// Every set directly under `root`, that is every folder holding a
/// `stamp.json`, by folder name.
pub fn list_sets(root: &Path, current: &WarmKey) -> Vec<WarmSetInfo> {
    set_dirs(root)
        .into_iter()
        .map(|(dir, stamp)| WarmSetInfo {
            size: folder_size(&dir),
            current: stamp.key == *current,
            dir,
            key: stamp.key,
            complete: stamp.complete,
            unusable: stamp.unusable,
        })
        .collect()
}

/// Remove every set under `root`. Returns the folders removed, or every
/// failure.
pub fn clear_all(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut removed = Vec::new();
    let mut failures = Vec::new();
    for (dir, _) in set_dirs(root) {
        match remove_set(&dir) {
            Ok(()) => removed.push(dir),
            Err(error) => failures.push(format!("{}: {error}", dir.display())),
        }
    }
    if failures.is_empty() {
        Ok(removed)
    } else {
        Err(failures.join("; "))
    }
}

fn set_dirs(root: &Path) -> Vec<(PathBuf, WarmStamp)> {
    let mut sets: Vec<(PathBuf, WarmStamp)> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| {
            let dir = entry.path();
            let stamp = read_stamp(&dir)?;
            Some((dir, stamp))
        })
        .collect();
    sets.sort_by(|a, b| a.0.cmp(&b.0));
    sets
}

/// The lock file beside the set folder `dir`.
fn lock_path(dir: &Path) -> PathBuf {
    let mut name = dir.file_name().unwrap_or_default().to_os_string();
    name.push(".lock");
    dir.with_file_name(name)
}

const BUSY: &str = "the prepared Bevy build is being built, removed or copied from right now";

/// Why a set's lock was not taken.
#[derive(Debug)]
enum LockError {
    /// Someone else holds it.
    Busy,
    Failed(String),
}

impl From<LockError> for String {
    fn from(error: LockError) -> Self {
        match error {
            LockError::Busy => BUSY.to_string(),
            LockError::Failed(detail) => detail,
        }
    }
}

/// The lock file of the set at `dir`, held exclusively or shared.
fn take_lock(dir: &Path, exclusive: bool) -> Result<File, LockError> {
    let path = lock_path(dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            LockError::Failed(format!("could not create {}: {error}", parent.display()))
        })?;
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|error| {
            LockError::Failed(format!("could not open {}: {error}", path.display()))
        })?;
    let taken = if exclusive {
        file.try_lock()
    } else {
        file.try_lock_shared()
    };
    match taken {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(LockError::Busy),
        Err(std::fs::TryLockError::Error(error)) => Err(LockError::Failed(format!(
            "could not lock {}: {error}",
            path.display()
        ))),
    }
}

/// Remove the set at `dir`, which must hold a `stamp.json`, under its lock.
fn remove_set(dir: &Path) -> Result<(), String> {
    if !dir.join(STAMP_FILE).is_file() {
        return Err(format!("{} holds no {STAMP_FILE}", dir.display()));
    }
    let lock = take_lock(dir, true)?;
    std::fs::remove_dir_all(dir)
        .map_err(|error| format!("could not remove {}: {error}", dir.display()))?;
    drop(lock);
    let _ = std::fs::remove_file(lock_path(dir));
    Ok(())
}

/// One prepared Bevy build: a key and the folder it lives in.
#[derive(Clone, Debug)]
pub struct WarmSet {
    root: PathBuf,
    key: WarmKey,
}

impl WarmSet {
    /// The set for `key` under `root`, the folder holding every set.
    pub fn new(root: &Path, key: WarmKey) -> Self {
        Self {
            root: root.to_path_buf(),
            key,
        }
    }

    /// The set for this editor and the toolchain a new project would build
    /// with, under [`warm_root`].
    pub fn current() -> Result<Self, String> {
        let root = warm_root().ok_or("there is no folder for the prepared Bevy build")?;
        let probe_dir = root
            .ancestors()
            .find(|dir| dir.is_dir())
            .ok_or("there is no folder for the prepared Bevy build")?;
        Ok(Self::new(&root, WarmKey::probe(probe_dir)?))
    }

    pub fn key(&self) -> &WarmKey {
        &self.key
    }

    /// The folder holding every set.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `<root>/<key>/`.
    pub fn dir(&self) -> PathBuf {
        self.root.join(self.key.folder_name())
    }

    /// The scaffolded game the set compiles.
    pub fn project_dir(&self) -> PathBuf {
        self.dir().join(PROJECT_DIR)
    }

    pub fn log_path(&self) -> PathBuf {
        self.dir().join(LOG_FILE)
    }

    fn read_stamp(&self) -> Option<WarmStamp> {
        read_stamp(&self.dir())
    }

    fn write_stamp(&self, stamp: &WarmStamp) -> Result<(), String> {
        let path = self.dir().join(STAMP_FILE);
        let json = serde_json::to_vec_pretty(stamp).map_err(|error| error.to_string())?;
        std::fs::write(&path, json)
            .map_err(|error| format!("could not write {}: {error}", path.display()))
    }

    /// Where this set stands. A set made for another key in the same root
    /// makes a missing one stale.
    pub fn status(&self) -> WarmStatus {
        if let Some(stamp) = self.read_stamp()
            && stamp.key == self.key
        {
            if stamp.complete {
                return match stamp.unusable {
                    Some(reason) => WarmStatus::Unusable(reason),
                    None => WarmStatus::Ready,
                };
            }
            return match stamp.failure {
                Some(failure) => WarmStatus::Failed(failure),
                None => WarmStatus::Building,
            };
        }
        let mut reason = None;
        for (dir, other) in set_dirs(&self.root) {
            if dir == self.dir() || !other.complete {
                continue;
            }
            match stale_reason(&self.key, &other.key) {
                Some(found @ StaleReason::CompilerChanged { .. }) => {
                    return WarmStatus::Stale(found);
                }
                Some(found @ StaleReason::EditorChanged { .. }) => reason = Some(found),
                None => {}
            }
        }
        reason.map_or(WarmStatus::Missing, WarmStatus::Stale)
    }

    /// The bytes the set's files take.
    pub fn size(&self) -> u64 {
        folder_size(&self.dir())
    }

    /// Remove the set, when it is there.
    pub fn clear(&self) -> Result<(), String> {
        let dir = self.dir();
        if !dir.exists() {
            return Ok(());
        }
        remove_set(&dir)
    }

    /// Build the set, or resume a build that stopped.
    ///
    /// `prepare` scaffolds the game into the folder it is given when there is
    /// none. `cargo` returns the cargo a developer's plain `cargo build` runs;
    /// it holds the project's Bevy at the editor's commit, then is run in the
    /// project with `build --message-format=json`, its target and build directories
    /// held at the project's `target`. Setting `cancel` stops cargo and every
    /// process it started. The stamp is marked complete only when cargo
    /// succeeds, and the set unusable when cargo laid its build folder out
    /// in a way a fill cannot copy. A finished build removes the sets this
    /// editor made with other compilers.
    pub fn build(
        &self,
        prepare: &dyn Fn(&Path) -> Result<(), String>,
        cargo: &dyn Fn() -> Command,
        load: BuildLoad,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(SetupProgress),
    ) -> Result<WarmBuilt, WarmBuildError> {
        let dir = self.dir();
        std::fs::create_dir_all(&dir).map_err(|error| {
            WarmBuildError::Failed(format!("could not create {}: {error}", dir.display()))
        })?;
        let lock = take_lock(&dir, true).map_err(|error| match error {
            LockError::Busy => WarmBuildError::Busy,
            LockError::Failed(detail) => WarmBuildError::Failed(detail),
        })?;
        if let Some(stamp) = self.read_stamp()
            && stamp.key == self.key
            && stamp.complete
        {
            return match stamp.unusable {
                None => Ok(WarmBuilt {
                    removed: Vec::new(),
                }),
                Some(reason) => Err(WarmBuildError::Failed(reason)),
            };
        }
        let started = now_secs();
        self.write_stamp(&WarmStamp {
            key: self.key.clone(),
            started,
            finished: None,
            complete: false,
            unusable: None,
            failure: None,
        })
        .map_err(WarmBuildError::Failed)?;
        let mut log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.log_path())
            .map_err(|error| {
                WarmBuildError::Failed(format!(
                    "could not open {}: {error}",
                    self.log_path().display()
                ))
            })?;
        let _ = writeln!(log, "build started at {started}");

        progress(SetupProgress::Phase("Preparing the project"));
        let failed = |error: String, log: &mut File| {
            let _ = writeln!(log, "{error}");
            let _ = self.write_stamp(&WarmStamp {
                key: self.key.clone(),
                started,
                finished: Some(now_secs()),
                complete: false,
                unusable: None,
                failure: Some(error.clone()),
            });
            WarmBuildError::Failed(error)
        };
        let project = match self.prepare_project(prepare) {
            Ok(project) => project,
            Err(error) => return Err(failed(error, &mut log)),
        };
        if cancel.load(Ordering::Relaxed) {
            return Err(WarmBuildError::Cancelled);
        }

        progress(SetupProgress::Phase("Fetching Bevy"));
        if let Err(error) = crate::bevy_source::pin_project_cancellable(&project, cargo, cancel) {
            if cancel.load(Ordering::Relaxed) {
                return Err(WarmBuildError::Cancelled);
            }
            return Err(failed(error.to_string(), &mut log));
        }
        if let Some(total) = estimate_units(&project, cargo, cancel)? {
            progress(SetupProgress::Total(total));
        }
        progress(SetupProgress::Phase("Building Bevy"));
        match run_build(&project, &self.key, cargo, load, cancel, &mut log, progress) {
            Ok(()) => {}
            Err(WarmBuildError::Failed(error)) => return Err(failed(error, &mut log)),
            Err(error) => {
                let _ = writeln!(log, "{error}");
                return Err(error);
            }
        }
        let unusable = check_layout(&project).err();
        self.write_stamp(&WarmStamp {
            key: self.key.clone(),
            started,
            finished: Some(now_secs()),
            complete: true,
            unusable: unusable.clone(),
            failure: None,
        })
        .map_err(WarmBuildError::Failed)?;
        drop(lock);
        if let Some(reason) = unusable {
            let _ = writeln!(log, "{reason}");
            return Err(WarmBuildError::Failed(reason));
        }
        let _ = writeln!(log, "build finished at {}", now_secs());
        let removed = self.remove_other_compilers(&mut log);
        progress(SetupProgress::Phase("The prepared Bevy build is ready"));
        Ok(WarmBuilt { removed })
    }

    /// The project, scaffolded into a folder of its own and moved into place
    /// once whole, so a crash never leaves half a project behind.
    fn prepare_project(
        &self,
        prepare: &dyn Fn(&Path) -> Result<(), String>,
    ) -> Result<PathBuf, String> {
        let project = self.project_dir();
        if project.exists() && !project.join("Cargo.toml").is_file() {
            std::fs::remove_dir_all(&project).map_err(|error| {
                format!(
                    "could not remove the unfinished project at {}: {error}",
                    project.display()
                )
            })?;
        }
        if project.exists() {
            prepare(&project)?;
            return Ok(project);
        }
        let partial = self.dir().join(PARTIAL_PROJECT_DIR);
        if partial.exists() {
            std::fs::remove_dir_all(&partial)
                .map_err(|error| format!("could not remove {}: {error}", partial.display()))?;
        }
        prepare(&partial)?;
        std::fs::rename(&partial, &project).map_err(|error| {
            format!(
                "could not move {} to {}: {error}",
                partial.display(),
                project.display()
            )
        })?;
        Ok(project)
    }

    fn remove_other_compilers(&self, log: &mut File) -> Vec<PathBuf> {
        let mut removed = Vec::new();
        for (dir, stamp) in set_dirs(&self.root) {
            if dir == self.dir()
                || !matches!(
                    stale_reason(&self.key, &stamp.key),
                    Some(StaleReason::CompilerChanged { .. })
                )
            {
                continue;
            }
            match remove_set(&dir) {
                Ok(()) => {
                    let _ = writeln!(
                        log,
                        "removed {}, made with {}",
                        dir.display(),
                        stamp.key.compiler()
                    );
                    removed.push(dir);
                }
                Err(error) => {
                    let _ = writeln!(log, "{error}");
                }
            }
        }
        removed
    }
}

fn read_stamp(dir: &Path) -> Option<WarmStamp> {
    serde_json::from_slice(&std::fs::read(dir.join(STAMP_FILE)).ok()?).ok()
}

/// Why `found` does not fit `wanted`, or `None` when it differs in more
/// than one of the editor and the compiler, or in neither.
fn stale_reason(wanted: &WarmKey, found: &WarmKey) -> Option<StaleReason> {
    match (wanted.same_editor(found), wanted.same_compiler(found)) {
        (true, false) => Some(StaleReason::CompilerChanged {
            made_with: found.compiler().to_string(),
            now: wanted.compiler().to_string(),
        }),
        (false, true) => Some(StaleReason::EditorChanged {
            made_for: found.editor.clone(),
        }),
        (true, true) | (false, false) => None,
    }
}

fn folder_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => folder_size(&entry.path()),
            Ok(_) => entry.metadata().map_or(0, |metadata| metadata.len()),
            Err(_) => 0,
        })
        .sum()
}

/// Whether the project's `target/debug/build` holds units in the
/// `build/<package>/<hash>/fingerprint` layout a fill copies.
fn check_layout(project: &Path) -> Result<(), String> {
    let build = project.join("target").join("debug").join("build");
    let has_unit = std::fs::read_dir(&build)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|package| std::fs::read_dir(package.path()).ok())
        .flatten()
        .flatten()
        .any(|unit| unit.path().join("fingerprint").is_dir());
    if has_unit {
        Ok(())
    } else {
        Err(format!(
            "this cargo lays out its build folder differently: {} holds no \
             <package>/<hash>/fingerprint folders",
            build.display()
        ))
    }
}

/// The number of packages the project's build compiles, from `cargo tree`,
/// which also fetches what the project needs. Undercounts a little, since a
/// build script is a unit of its own. Runs in a process group of its own and
/// stops with it when `cancel` is set.
fn estimate_units(
    project: &Path,
    cargo: &dyn Fn() -> Command,
    cancel: &AtomicBool,
) -> Result<Option<u32>, WarmBuildError> {
    let mut command = cargo();
    command
        .args(["tree", "-e", "normal,build", "--prefix", "none"])
        .current_dir(project)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    detach_from_host_build(&mut command);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    let Ok(mut child) = command.spawn() else {
        return Ok(None);
    };
    let Some(stdout) = child.stdout.take() else {
        stop(&mut child);
        return Ok(None);
    };
    let lines = lines_on_a_thread(stdout);
    let mut units = std::collections::BTreeSet::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            stop(&mut child);
            return Err(WarmBuildError::Cancelled);
        }
        match lines.recv_timeout(CANCEL_POLL) {
            Ok(line) => {
                let mut parts = line.split_whitespace();
                if let (Some(name), Some(version)) = (parts.next(), parts.next())
                    && let Some(version) = version.strip_prefix('v')
                {
                    units.insert((name.to_string(), version.to_string()));
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    if !child.wait().is_ok_and(|status| status.success()) {
        return Ok(None);
    }
    Ok(u32::try_from(units.len()).ok().filter(|count| *count > 0))
}

/// The `cargo build` of the prepared project, its target and build
/// directories held at the project's `target` whatever the user's config
/// or environment says, in a process group of its own.
fn warm_build_command(project: &Path, key: &WarmKey, cargo: &dyn Fn() -> Command) -> Command {
    let target = project.join("target").to_string_lossy().into_owned();
    let mut command = cargo();
    command
        .args(["build", "--message-format=json", "--config"])
        .arg(format!("build.target-dir={}", toml_string(&target)));
    if supports_build_dir(parse_cargo_version(&key.cargo)) {
        command.arg("--config").arg(build_dir_config(&target));
    }
    command
        .current_dir(project)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    detach_from_host_build(&mut command);
    for variable in [
        "CARGO_TARGET_DIR",
        "CARGO_BUILD_TARGET_DIR",
        "CARGO_BUILD_BUILD_DIR",
    ] {
        command.env_remove(variable);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    command
}

/// Stop `child` and, on Unix, every process in its group.
pub(crate) fn stop(child: &mut std::process::Child) {
    #[cfg(unix)]
    if let Ok(group) = libc::pid_t::try_from(child.id()) {
        // SAFETY: signals the process group the child leads; no memory is touched.
        unsafe { libc::killpg(group, libc::SIGKILL) };
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn run_build(
    project: &Path,
    key: &WarmKey,
    cargo: &dyn Fn() -> Command,
    load: BuildLoad,
    cancel: &AtomicBool,
    log: &mut File,
    progress: &mut dyn FnMut(SetupProgress),
) -> Result<(), WarmBuildError> {
    let mut command = warm_build_command(project, key, cargo);
    apply_load(&mut command, load);
    let mut child = command
        .spawn()
        .map_err(|error| WarmBuildError::Failed(format!("could not run cargo: {error}")))?;
    let Some(stdout) = child.stdout.take() else {
        stop(&mut child);
        return Err(WarmBuildError::Failed(
            "cargo's output could not be read".to_string(),
        ));
    };
    let mut stderr_log = log.try_clone().ok();
    let stderr = StderrCapture::watched(&mut child, move |line| {
        if let Some(file) = &mut stderr_log {
            let _ = writeln!(file, "{line}");
        }
    });
    let lines = lines_on_a_thread(stdout);
    let mut done = 0u32;
    let mut forward = |event: SetupProgress| {
        if let SetupProgress::Log(line) = &event {
            let _ = writeln!(log, "{line}");
        }
        progress(event);
    };
    loop {
        if cancel.load(Ordering::Relaxed) {
            stop(&mut child);
            return Err(WarmBuildError::Cancelled);
        }
        match lines.recv_timeout(CANCEL_POLL) {
            Ok(line) => report_cargo_line(&line, &mut done, &mut forward),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let status = child
        .wait()
        .map_err(|error| WarmBuildError::Failed(format!("cargo: {error}")))?;
    if status.success() {
        return Ok(());
    }
    Err(WarmBuildError::Failed(error_summary(&stderr.finish())))
}

/// Whether a project with a lockfile keeps it when it is filled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockfileSeeding {
    /// Seed the lockfile only when the project has none.
    IfMissing,
    /// Replace the project's lockfile with the prepared one.
    Replace,
}

/// How far a fill has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FillProgress {
    pub files: u64,
    pub copied_bytes: u64,
    pub total_bytes: u64,
}

impl FillProgress {
    /// The share copied, from 0 to 100.
    pub fn percent(&self) -> u8 {
        if self.total_bytes == 0 {
            return 100;
        }
        let percent = u128::from(self.copied_bytes) * 100 / u128::from(self.total_bytes);
        u8::try_from(percent.min(100)).unwrap_or(100)
    }
}

/// What a fill copied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filled {
    pub files: u64,
    pub bytes: u64,
    pub elapsed: Duration,
    /// Whether the project's dependencies or features differ from the
    /// prepared project's, so some crates compile again.
    pub differs: bool,
}

/// What became of the project's `Cargo.lock`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LockfileSeed {
    /// It was written from the prepared project's.
    Seeded,
    /// The project had one, and kept it.
    KeptExisting,
    /// It was left as it was, for this reason.
    NotSeeded(String),
}

/// The outcome of [`fill`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FillReport {
    /// What was copied, or why nothing was.
    pub copy: Result<Filled, String>,
    /// What became of the lockfile, which is seeded only after a copy.
    pub lockfile: LockfileSeed,
    /// Whether making a prepared Bevy build would let the fill happen.
    pub build_would_help: bool,
}

impl FillReport {
    fn skipped(reason: impl Into<String>) -> Self {
        Self {
            copy: Err(reason.into()),
            lockfile: LockfileSeed::NotSeeded("nothing was copied".to_string()),
            build_would_help: false,
        }
    }

    /// One line saying what happened.
    pub fn summary(&self) -> String {
        let filled = match &self.copy {
            Ok(filled) => filled,
            Err(reason) => return format!("not filled from the prepared Bevy build: {reason}"),
        };
        let mut line = format!(
            "filled from the prepared Bevy build ({} in {:.0} s)",
            human_bytes(filled.bytes),
            filled.elapsed.as_secs_f64()
        );
        if filled.differs {
            line.push_str(
                "; the project's dependencies differ from it, so some crates compile again",
            );
        }
        match &self.lockfile {
            LockfileSeed::Seeded => line.push_str("; Cargo.lock taken from it"),
            LockfileSeed::NotSeeded(reason) => {
                line.push_str(&format!("; Cargo.lock left as it was: {reason}"));
            }
            LockfileSeed::KeptExisting => {}
        }
        line
    }

    /// A line on how to make the fill happen next time, when there is one.
    pub fn hint(&self) -> Option<&'static str> {
        self.build_would_help
            .then_some("run `jd warm` once, and new projects compile only their own code")
    }
}

/// `bytes` with a unit, such as `6.9 GB`.
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    if value < 1000.0 {
        return format!("{bytes} B");
    }
    let mut unit = "B";
    for next in UNITS {
        if value < 1000.0 {
            break;
        }
        value /= 1000.0;
        unit = next;
    }
    format!("{value:.1} {unit}")
}

/// Fill a new project's build folder from the prepared Bevy build that fits
/// it, then seed its `Cargo.lock`.
///
/// Copies `target/debug/build/` of the prepared project into the project's
/// build directory, keeping file times, so cargo finds those units fresh.
/// Nothing is copied when no prepared build fits the project's editor and
/// compiler, when the project's build directory is outside it, when the
/// project already has compiled units, or when the disk is short of space;
/// the report says why. A failed copy is removed, leaving the project as it
/// was.
pub fn fill(
    project_root: &Path,
    seeding: LockfileSeeding,
    progress: &mut dyn FnMut(FillProgress),
) -> FillReport {
    fill_with(
        warm_root(),
        project_root,
        seeding,
        &FillProbes {
            key: &WarmKey::probe,
            build_dir: &crate::shared_build::shared_build_dir,
            free_space: &available_space,
        },
        progress,
    )
}

/// What a fill asks of the machine, separate so tests can answer.
struct FillProbes<'a> {
    key: &'a dyn Fn(&Path) -> Result<WarmKey, String>,
    build_dir: &'a dyn Fn(&Path) -> Option<String>,
    free_space: &'a dyn Fn(&Path) -> Option<u64>,
}

fn fill_with(
    root: Option<PathBuf>,
    project_root: &Path,
    seeding: LockfileSeeding,
    probes: &FillProbes<'_>,
    progress: &mut dyn FnMut(FillProgress),
) -> FillReport {
    let Some(root) = root else {
        return FillReport::skipped("there is no folder for the prepared Bevy build");
    };
    if !set_dirs(&root).iter().any(|(_, stamp)| stamp.complete) {
        return FillReport {
            build_would_help: true,
            ..FillReport::skipped("there is no prepared Bevy build yet")
        };
    }
    let key = match (probes.key)(project_root) {
        Ok(key) => key,
        Err(error) => {
            return FillReport::skipped(format!(
                "the project's compiler could not be asked for its version: {error}"
            ));
        }
    };
    fill_from(
        &WarmSet::new(&root, key),
        project_root,
        seeding,
        probes,
        progress,
    )
}

/// [`fill`] from `set`, made with the project's key.
fn fill_from(
    set: &WarmSet,
    project_root: &Path,
    seeding: LockfileSeeding,
    probes: &FillProbes<'_>,
    progress: &mut dyn FnMut(FillProgress),
) -> FillReport {
    match set.status() {
        WarmStatus::Ready => {}
        WarmStatus::Stale(StaleReason::CompilerChanged { made_with, now }) => {
            return FillReport::skipped(format!(
                "the project builds with {now}, and the prepared Bevy build was made with \
                 {made_with}"
            ));
        }
        status @ (WarmStatus::Missing | WarmStatus::Stale(StaleReason::EditorChanged { .. })) => {
            return FillReport {
                build_would_help: true,
                ..FillReport::skipped(status.describe())
            };
        }
        status @ (WarmStatus::Building | WarmStatus::Unusable(_) | WarmStatus::Failed(_)) => {
            return FillReport::skipped(status.describe());
        }
    }
    let Ok(_lock) = take_lock(&set.dir(), false) else {
        return FillReport::skipped("the prepared Bevy build is being updated");
    };
    let warm_project = set.project_dir();
    match copy_build_folder(&warm_project, project_root, probes, progress) {
        Ok(filled) => FillReport {
            copy: Ok(filled),
            lockfile: seed_lockfile(&warm_project, project_root, seeding),
            build_would_help: false,
        },
        Err(reason) => FillReport::skipped(reason),
    }
}

fn copy_build_folder(
    warm_project: &Path,
    project_root: &Path,
    probes: &FillProbes<'_>,
    progress: &mut dyn FnMut(FillProgress),
) -> Result<Filled, String> {
    let source = warm_project.join("target").join("debug").join("build");
    if !source.is_dir() {
        return Err(format!("{} holds no compiled units", source.display()));
    }
    let build_dir =
        (probes.build_dir)(project_root).ok_or("the project's build directory is not known")?;
    let build_dir = inside_project(project_root, &build_dir).ok_or_else(|| {
        format!("the project's build directory {build_dir} is outside the project")
    })?;
    let debug = build_dir.join("debug");
    remove_abandoned_staging(&debug);
    let dest = debug.join("build");
    let dest_empty = match std::fs::read_dir(&dest) {
        Ok(mut entries) => entries.next().is_none(),
        Err(_) => true,
    };
    if !dest_empty {
        return Err("the project has compiled units of its own, which it keeps".to_string());
    }

    let started = Instant::now();
    let entries = collect_entries(&source)?;
    let total_bytes = entries.iter().map(|entry| entry.len).sum();
    if let Some(available) = (probes.free_space)(&build_dir) {
        enough_space(total_bytes, available)?;
    }
    let created_build_dir = !build_dir.exists();
    let staging = debug.join(format!("{STAGING_PREFIX}{}", std::process::id()));
    let copied = std::fs::create_dir_all(&debug)
        .and_then(|()| {
            if created_build_dir {
                write_cachedir_tag(warm_project, &build_dir)?;
            }
            copy_entries(&source, &staging, &dest, &entries, total_bytes, progress)
        })
        .and_then(|copied| {
            if dest.exists() {
                std::fs::remove_dir(&dest)?;
            }
            std::fs::rename(&staging, &dest)?;
            Ok(copied)
        });
    match copied {
        Ok((files, bytes)) => Ok(Filled {
            files,
            bytes,
            elapsed: started.elapsed(),
            differs: manifests_differ(warm_project, project_root),
        }),
        Err(error) => {
            let _ = std::fs::remove_dir_all(&staging);
            if created_build_dir {
                let _ = std::fs::remove_dir_all(&build_dir);
            }
            Err(format!("copying the prepared Bevy build failed: {error}"))
        }
    }
}

/// Whether `available` bytes leave room for a copy of `needed` and a margin.
fn enough_space(needed: u64, available: u64) -> Result<(), String> {
    if available >= needed.saturating_add(SPACE_MARGIN) {
        return Ok(());
    }
    Err(format!(
        "the copy needs {} and {} more to spare, and only {} is free",
        human_bytes(needed),
        human_bytes(SPACE_MARGIN),
        human_bytes(available)
    ))
}

/// The bytes free to this user on the disk holding `path`, or `None` when
/// that cannot be asked.
#[cfg(unix)]
fn available_space(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt as _;
    let dir = path.ancestors().find(|dir| dir.exists())?;
    let name = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: `name` is a valid C string and `stat` is writable for one struct.
    if unsafe { libc::statvfs(name.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: `statvfs` succeeded, so it filled the struct.
    let stat = unsafe { stat.assume_init() };
    let bytes = (stat.f_bavail as u128) * (stat.f_frsize as u128);
    Some(u64::try_from(bytes).unwrap_or(u64::MAX))
}

#[cfg(not(unix))]
fn available_space(_path: &Path) -> Option<u64> {
    None
}

/// Write the cache directory tag cargo puts in a target folder it creates:
/// the prepared project's own, or cargo's standard one.
fn write_cachedir_tag(warm_project: &Path, build_dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(build_dir)?;
    let tag = std::fs::read(warm_project.join("target").join("CACHEDIR.TAG"))
        .unwrap_or_else(|_| CACHEDIR_TAG.as_bytes().to_vec());
    std::fs::write(build_dir.join("CACHEDIR.TAG"), tag)
}

/// Remove copies left in `debug` by fills whose process is gone.
fn remove_abandoned_staging(debug: &Path) {
    let Ok(entries) = std::fs::read_dir(debug) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|name| name.strip_prefix(STAGING_PREFIX))
            .and_then(|pid| pid.parse::<u32>().ok())
        else {
            continue;
        };
        if pid != std::process::id() && !jackdaw_env::process::is_alive(pid) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// `build_dir` resolved, when it is inside `project_root`.
fn inside_project(project_root: &Path, build_dir: &str) -> Option<PathBuf> {
    if build_dir.contains('{') {
        return None;
    }
    let root = dunce::canonicalize(project_root).ok()?;
    let path = Path::new(build_dir);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        project_root.join(path)
    };
    let existing = path.ancestors().find(|dir| dir.exists())?;
    let rest = path.strip_prefix(existing).ok()?;
    let resolved = dunce::canonicalize(existing).ok()?.join(rest);
    resolved.starts_with(&root).then_some(resolved)
}

/// What one entry of a fill is.
enum EntryKind {
    Dir,
    File,
    /// A link whose target stays inside the copied folder: written as it was
    /// when relative, or at the same place inside the copy when absolute.
    Link {
        relative_target: Option<PathBuf>,
        inside_target: PathBuf,
        to_dir: bool,
    },
}

/// One entry to copy, relative to the folder copied.
struct Entry {
    relative: PathBuf,
    kind: EntryKind,
    len: u64,
}

/// Everything under `source` that a fill copies: all of it but the prepared
/// project's own package, `incremental` folders and cargo's lock files.
/// Fails on a link that leads outside `source`.
fn collect_entries(source: &Path) -> Result<Vec<Entry>, String> {
    let unreadable = |error: std::io::Error| {
        format!(
            "could not read the prepared Bevy build at {}: {error}",
            source.display()
        )
    };
    let mut entries = Vec::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(relative) = pending.pop() {
        for entry in std::fs::read_dir(source.join(&relative)).map_err(unreadable)? {
            let entry = entry.map_err(unreadable)?;
            let name = entry.file_name();
            let kind = entry.file_type().map_err(unreadable)?;
            if relative.as_os_str().is_empty() && name == WARM_PACKAGE {
                continue;
            }
            let path = relative.join(&name);
            if kind.is_symlink() {
                entries.push(Entry {
                    kind: link_entry(source, &path)?,
                    relative: path,
                    len: 0,
                });
            } else if kind.is_dir() {
                if name == "incremental" {
                    continue;
                }
                entries.push(Entry {
                    relative: path.clone(),
                    kind: EntryKind::Dir,
                    len: 0,
                });
                pending.push(path);
            } else if kind.is_file() {
                if is_cargo_lock(&name.to_string_lossy()) {
                    continue;
                }
                entries.push(Entry {
                    relative: path,
                    kind: EntryKind::File,
                    len: entry.metadata().map_err(unreadable)?.len(),
                });
            } else {
                return Err(format!(
                    "{} is neither a file, a folder nor a link",
                    source.join(path).display()
                ));
            }
        }
    }
    Ok(entries)
}

fn link_entry(source: &Path, relative: &Path) -> Result<EntryKind, String> {
    let link = source.join(relative);
    let target = std::fs::read_link(&link)
        .map_err(|error| format!("could not read the link {}: {error}", link.display()))?;
    let joined = match link.parent() {
        Some(parent) if target.is_relative() => parent.join(&target),
        _ => target.clone(),
    };
    let inside = normalized(&joined)
        .strip_prefix(normalized(source))
        .map(Path::to_path_buf)
        .map_err(|_| {
            format!(
                "{} links to {}, outside the prepared Bevy build",
                link.display(),
                target.display()
            )
        })?;
    Ok(EntryKind::Link {
        relative_target: target.is_relative().then_some(target),
        inside_target: inside,
        to_dir: std::fs::metadata(&link).is_ok_and(|metadata| metadata.is_dir()),
    })
}

/// `path` with `.` and `..` folded away, without asking the file system.
fn normalized(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Cargo's own lock files: `.cargo-lock`, `.cargo-build-lock` and the like.
fn is_cargo_lock(name: &str) -> bool {
    name.starts_with(".cargo-") && name.ends_with("lock")
}

/// Copy `entries` from `source` into `staging`. Absolute links are written
/// to point into `final_dest`, where `staging` is moved afterwards.
fn copy_entries(
    source: &Path,
    staging: &Path,
    final_dest: &Path,
    entries: &[Entry],
    total_bytes: u64,
    progress: &mut dyn FnMut(FillProgress),
) -> std::io::Result<(u64, u64)> {
    std::fs::create_dir_all(staging)?;
    let mut files = 0;
    let mut copied_bytes = 0;
    for entry in entries {
        let to = staging.join(&entry.relative);
        match &entry.kind {
            EntryKind::Dir => std::fs::create_dir_all(&to)?,
            EntryKind::File => {
                copied_bytes += copy_keeping_time(&source.join(&entry.relative), &to)?;
                files += 1;
                progress(FillProgress {
                    files,
                    copied_bytes,
                    total_bytes,
                });
            }
            EntryKind::Link {
                relative_target,
                inside_target,
                to_dir,
            } => {
                let target = relative_target
                    .clone()
                    .unwrap_or_else(|| final_dest.join(inside_target));
                if let Some(parent) = to.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                make_link(&target, &to, *to_dir)?;
            }
        }
    }
    Ok((files, copied_bytes))
}

#[cfg(unix)]
fn make_link(target: &Path, link: &Path, _to_dir: bool) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn make_link(target: &Path, link: &Path, to_dir: bool) -> std::io::Result<()> {
    if to_dir {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    }
}

#[cfg(not(any(unix, windows)))]
fn make_link(_target: &Path, link: &Path, _to_dir: bool) -> std::io::Result<()> {
    Err(std::io::Error::other(format!(
        "links cannot be made here: {}",
        link.display()
    )))
}

/// Copy `from` to `to` and give the copy `from`'s modification time, which
/// cargo compares to decide whether a unit is fresh. Works on a read-only
/// file.
fn copy_keeping_time(from: &Path, to: &Path) -> std::io::Result<u64> {
    let modified = std::fs::metadata(from)?.modified()?;
    let len = std::fs::copy(from, to)?;
    open_for_times(to)?.set_modified(modified)?;
    Ok(len)
}

/// `path` opened with the right to set its times and no more, which a
/// read-only file allows its owner.
#[cfg(unix)]
fn open_for_times(path: &Path) -> std::io::Result<File> {
    File::open(path)
}

#[cfg(windows)]
fn open_for_times(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt as _;
    const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
    File::options()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .open(path)
}

#[cfg(not(any(unix, windows)))]
fn open_for_times(path: &Path) -> std::io::Result<File> {
    File::options().write(true).open(path)
}

/// Whether the project's dependencies, features or profiles differ from the
/// prepared project's.
fn manifests_differ(warm_project: &Path, project_root: &Path) -> bool {
    let tables = |dir: &Path| {
        let manifest = crate::binary::read_toml(&dir.join("Cargo.toml"))?;
        Some(["dependencies", "features", "profile"].map(|table| manifest.get(table).cloned()))
    };
    match (tables(warm_project), tables(project_root)) {
        (Some(warm), Some(project)) => warm != project,
        _ => true,
    }
}

/// The name of the package in `project_root`'s manifest.
fn package_name(project_root: &Path) -> Option<String> {
    crate::binary::read_toml(&project_root.join("Cargo.toml"))?
        .get("package")?
        .get("name")?
        .as_str()
        .map(str::to_string)
}

fn seed_lockfile(
    warm_project: &Path,
    project_root: &Path,
    seeding: LockfileSeeding,
) -> LockfileSeed {
    let dest = project_root.join("Cargo.lock");
    if seeding == LockfileSeeding::IfMissing && dest.exists() {
        return LockfileSeed::KeptExisting;
    }
    let Some(name) = package_name(project_root) else {
        return LockfileSeed::NotSeeded("the project's Cargo.toml names no package".to_string());
    };
    let Ok(text) = std::fs::read_to_string(warm_project.join("Cargo.lock")) else {
        return LockfileSeed::NotSeeded("the prepared Bevy build has no Cargo.lock".to_string());
    };
    let Some(seeded) = renamed_lockfile(&text, WARM_PACKAGE, &name) else {
        return LockfileSeed::NotSeeded(format!(
            "the prepared Cargo.lock cannot name the project `{name}`"
        ));
    };
    match std::fs::write(&dest, seeded) {
        Ok(()) => LockfileSeed::Seeded,
        Err(error) => {
            LockfileSeed::NotSeeded(format!("could not write {}: {error}", dest.display()))
        }
    }
}

/// The package name a `[[package]]` block of a lockfile states.
fn block_name(block: &str) -> Option<&str> {
    block
        .lines()
        .find_map(|line| line.strip_prefix("name = \""))
        .and_then(|rest| rest.strip_suffix('"'))
}

/// `lockfile` with its local package `from` named `to` and moved to where
/// cargo sorts it, so cargo has no reason to write the file again. `None`
/// when the result would not parse or would not name `to` as its one local
/// package.
fn renamed_lockfile(lockfile: &str, from: &str, to: &str) -> Option<String> {
    let from_line = format!("name = {}", toml_string(from));
    let to_line = format!("name = {}", toml_string(to));
    let mut blocks: Vec<String> = lockfile
        .trim_end_matches('\n')
        .split("\n\n")
        .map(str::to_string)
        .collect();
    let is_package = |block: &str| block.starts_with("[[package]]");
    let root = blocks.iter().position(|block| {
        is_package(block)
            && block.lines().any(|line| line == from_line)
            && !block.lines().any(|line| line.starts_with("source = "))
    })?;
    let renamed = blocks
        .remove(root)
        .lines()
        .map(|line| {
            if line == from_line {
                to_line.as_str()
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let first_package = blocks.iter().position(|block| is_package(block));
    let position = blocks
        .iter()
        .position(|block| is_package(block) && block_name(block).is_some_and(|name| name > to))
        .or_else(|| {
            blocks
                .iter()
                .rposition(|block| is_package(block))
                .map(|last| last + 1)
        })
        .or(first_package)
        .unwrap_or(blocks.len());
    blocks.insert(position, renamed);
    let text = blocks.join("\n\n") + "\n";

    let parsed: toml::Table = toml::from_str(&text).ok()?;
    let packages = parsed.get("package")?.as_array()?;
    let named = |wanted: &str| {
        packages
            .iter()
            .filter(|package| package.get("name").and_then(toml::Value::as_str) == Some(wanted))
            .count()
    };
    let local_named_to = packages
        .iter()
        .filter(|package| {
            package.get("name").and_then(toml::Value::as_str) == Some(to)
                && package.get("source").is_none()
        })
        .count();
    (local_named_to == 1 && named(to) == 1 && (from == to || named(from) == 0)).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(editor: &str, rustc: &str) -> WarmKey {
        WarmKey {
            editor: editor.to_string(),
            bevy: "3bd7fa05".to_string(),
            rustc: rustc.to_string(),
            cargo: "cargo 1.100.0".to_string(),
            target: "x86_64-unknown-linux-gnu".to_string(),
        }
    }

    fn stamp(set: &WarmSet, complete: bool) {
        std::fs::create_dir_all(set.dir()).unwrap();
        set.write_stamp(&WarmStamp {
            key: set.key.clone(),
            started: 1,
            finished: complete.then_some(2),
            complete,
            unusable: None,
            failure: None,
        })
        .unwrap();
    }

    #[test]
    fn a_stamp_without_a_failure_field_reads_as_no_failure() {
        let stamp: WarmStamp = serde_json::from_str(
            r#"{"editor":"0.20.0","bevy":"0.19","rustc":"rustc 1.100.1","cargo":"cargo 1.100.0","target":"x86_64-unknown-linux-gnu","started":1,"finished":2,"complete":true}"#,
        )
        .unwrap();
        assert!(stamp.complete);
        assert_eq!(stamp.failure, None);
        assert_eq!(stamp.unusable, None);
    }

    #[test]
    fn a_key_names_its_folder_after_the_editor_and_a_stable_hash() {
        let first = key("0.21.0-dev", "rustc 1.100.1");
        assert_eq!(first.folder_name(), "0.21.0-dev-40ca0df84611d740");
        let mut other = first.clone();
        other.rustc = "rustc 1.100.0".to_string();
        assert_ne!(other.folder_name(), first.folder_name());
        other = first.clone();
        other.target = "aarch64-apple-darwin".to_string();
        assert_ne!(other.folder_name(), first.folder_name());
        assert!(
            key("nightly/2026 12", "r")
                .folder_name()
                .starts_with("nightly_2026_12-")
        );
    }

    #[test]
    fn a_key_takes_its_target_from_the_compiler() {
        let key = WarmKey::for_this_editor(
            "rustc 1.100.1 (abc 2026-11-25)\nbinary: rustc\nhost: aarch64-apple-darwin\n"
                .to_string(),
            "cargo 1.100.1".to_string(),
        );
        assert_eq!(key.target, "aarch64-apple-darwin");
        assert_eq!(key.compiler(), "rustc 1.100.1 (abc 2026-11-25)");
        assert_eq!(key.editor, crate::build_name());
    }

    #[test]
    fn status_moves_from_missing_through_building_to_ready() {
        let root = tempfile::tempdir().unwrap();
        let set = WarmSet::new(root.path(), key("0.21", "rustc 1.100.1"));
        assert_eq!(set.status(), WarmStatus::Missing);
        stamp(&set, false);
        assert_eq!(set.status(), WarmStatus::Building);
        stamp(&set, true);
        assert_eq!(set.status(), WarmStatus::Ready);
    }

    #[test]
    fn a_set_for_another_compiler_or_editor_makes_a_missing_one_stale() {
        let root = tempfile::tempdir().unwrap();
        let wanted = WarmSet::new(root.path(), key("0.21", "rustc 1.100.1"));

        let other_editor = WarmSet::new(root.path(), key("0.20", "rustc 1.100.1"));
        stamp(&other_editor, true);
        assert_eq!(
            wanted.status(),
            WarmStatus::Stale(StaleReason::EditorChanged {
                made_for: "0.20".to_string()
            })
        );

        let old_compiler = WarmSet::new(root.path(), key("0.21", "rustc 1.99.0"));
        stamp(&old_compiler, true);
        let status = wanted.status();
        assert_eq!(
            status,
            WarmStatus::Stale(StaleReason::CompilerChanged {
                made_with: "rustc 1.99.0".to_string(),
                now: "rustc 1.100.1".to_string(),
            })
        );
        assert!(status.describe().contains("rustc 1.99.0"));

        stamp(&wanted, true);
        assert_eq!(wanted.status(), WarmStatus::Ready);
    }

    #[test]
    fn an_unfinished_or_unrelated_set_does_not_make_one_stale() {
        let root = tempfile::tempdir().unwrap();
        let wanted = WarmSet::new(root.path(), key("0.21", "rustc 1.100.1"));
        stamp(
            &WarmSet::new(root.path(), key("0.21", "rustc 1.99.0")),
            false,
        );
        stamp(
            &WarmSet::new(root.path(), key("0.20", "rustc 1.99.0")),
            true,
        );
        assert_eq!(wanted.status(), WarmStatus::Missing);
    }

    #[test]
    fn every_set_is_listed_and_only_stamped_folders_are_removed() {
        let root = tempfile::tempdir().unwrap();
        let current = WarmSet::new(root.path(), key("0.21", "rustc 1.100.1"));
        let older = WarmSet::new(root.path(), key("0.21", "rustc 1.99.0"));
        stamp(&current, true);
        stamp(&older, false);
        std::fs::write(older.dir().join("data"), "12345").unwrap();
        let stranger = root.path().join("not-a-set");
        std::fs::create_dir_all(&stranger).unwrap();

        let listed = list_sets(root.path(), current.key());
        assert_eq!(listed.len(), 2);
        let older_info = listed.iter().find(|set| set.dir == older.dir()).unwrap();
        assert!(!older_info.current);
        assert!(!older_info.complete);
        assert!(older_info.size >= 5);
        assert!(listed.iter().any(|set| set.current && set.complete));

        current.clear().unwrap();
        assert!(!current.dir().exists());
        assert!(older.dir().exists());

        let removed = clear_all(root.path()).unwrap();
        assert_eq!(removed, [older.dir()]);
        assert!(stranger.exists());
        assert!(!lock_path(&older.dir()).exists());
    }

    #[test]
    fn a_set_in_use_is_not_removed() {
        let root = tempfile::tempdir().unwrap();
        let set = WarmSet::new(root.path(), key("0.21", "rustc 1.100.1"));
        stamp(&set, true);
        let held = take_lock(&set.dir(), false).unwrap();
        assert!(set.clear().is_err());
        assert!(set.dir().exists());
        drop(held);
        set.clear().unwrap();
        assert!(!set.dir().exists());
    }

    #[test]
    fn the_build_holds_its_folders_in_the_project_whatever_the_environment_says() {
        let project = Path::new("/warm/project");
        let command = warm_build_command(project, &key("0.21", "rustc 1.100.1"), &|| {
            let mut command = user_toolchain_command("cargo");
            command.env("CARGO_TARGET_DIR", "/elsewhere");
            command
        });
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let target = project.join("target").to_string_lossy().into_owned();
        assert!(args.contains(&format!("build.target-dir={}", toml_string(&target))));
        assert!(args.contains(&build_dir_config(&target)));
        for variable in [
            "CARGO_TARGET_DIR",
            "CARGO_BUILD_TARGET_DIR",
            "CARGO_BUILD_BUILD_DIR",
        ] {
            assert!(
                command
                    .get_envs()
                    .any(|(name, value)| name == variable && value.is_none()),
                "{variable}"
            );
        }
    }

    #[test]
    fn a_cargo_without_a_build_directory_setting_is_not_given_one() {
        let mut old = key("0.21", "rustc 1.80.0");
        old.cargo = "cargo 1.80.0 (abc 2024-07-01)".to_string();
        let command =
            warm_build_command(Path::new("/p"), &old, &|| user_toolchain_command("cargo"));
        assert!(
            !command
                .get_args()
                .any(|arg| arg.to_string_lossy().starts_with("build.build-dir"))
        );
    }

    #[test]
    fn a_build_folder_in_cargos_unit_layout_passes_the_check() {
        let project = tempfile::tempdir().unwrap();
        assert!(check_layout(project.path()).is_err());
        std::fs::create_dir_all(project.path().join("target/debug/build/serde/0f1a/out")).unwrap();
        assert!(check_layout(project.path()).is_err());
        std::fs::create_dir_all(
            project
                .path()
                .join("target/debug/build/serde/0f1a/fingerprint"),
        )
        .unwrap();
        assert_eq!(check_layout(project.path()), Ok(()));
    }

    #[cfg(unix)]
    mod building {
        use super::*;

        const FAKE_CARGO: &str = r#"
case "$1" in
locate-project)
  echo "$PWD/Cargo.toml" ;;
build)
  if [ -f target/resume ]; then
    for n in 1 2 3; do echo "{\"reason\":\"compiler-artifact\",\"target\":{\"name\":\"unit$n\"},\"fresh\":true}"; done
    echo "   Compiling the rest" >&2
    if [ ! -f flat ]; then mkdir -p target/debug/build/serde/0f1a/fingerprint; fi
    exit 0
  fi
  if [ -f fail ]; then echo "error: boom" >&2; exit 101; fi
  mkdir -p target && touch target/resume
  sleep 30 &
  echo $! > child.pid
  for n in 1 2 3; do echo "{\"reason\":\"compiler-artifact\",\"target\":{\"name\":\"unit$n\"},\"fresh\":false}"; done
  wait ;;
tree)
  if [ -f slow_tree ]; then sleep 30 & echo $! > tree.pid; wait; fi
  printf 'prepared-bevy v0.1.0\nbevy v0.19.0\nserde v1.0.0\nserde v1.0.0\n' ;;
esac
"#;

        pub(super) fn fake_cargo() -> Command {
            let mut command = Command::new("sh");
            command.args(["-c", FAKE_CARGO, "sh"]);
            command
        }

        pub(super) fn prepare(dir: &Path) -> Result<(), String> {
            std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
            if !dir.join("Cargo.toml").exists() {
                std::fs::write(
                    dir.join("Cargo.toml"),
                    "[package]\nname = \"prepared-bevy\"\n",
                )
                .map_err(|error| error.to_string())?;
            }
            Ok(())
        }

        #[test]
        fn a_cancelled_build_stops_its_children_resumes_and_completes_only_on_success() {
            let root = tempfile::tempdir().unwrap();
            let set = WarmSet::new(root.path(), key("0.21", "rustc 1.100.1"));
            let cancel = AtomicBool::new(false);
            let mut events = Vec::new();
            let first = set.build(
                &prepare,
                &fake_cargo,
                BuildLoad::Background,
                &cancel,
                &mut |event| match event {
                    SetupProgress::Compiled { done, .. } => {
                        events.push(format!("compiled {done}"));
                        if done == 3 {
                            cancel.store(true, Ordering::Relaxed);
                        }
                    }
                    SetupProgress::Total(total) => events.push(format!("total {total}")),
                    SetupProgress::Phase(_) | SetupProgress::Log(_) => {}
                },
            );
            assert_eq!(first, Err(WarmBuildError::Cancelled));
            assert_eq!(
                events,
                ["total 3", "compiled 1", "compiled 2", "compiled 3"]
            );
            assert_eq!(set.status(), WarmStatus::Building);
            assert!(set.project_dir().join("target/resume").exists());
            let child: u32 = std::fs::read_to_string(set.project_dir().join("child.pid"))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while jackdaw_env::process::is_alive(child) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(
                !jackdaw_env::process::is_alive(child),
                "cargo's own children stop with it"
            );

            let mut compiled = 0;
            let resumed = set.build(
                &prepare,
                &fake_cargo,
                BuildLoad::Background,
                &AtomicBool::new(false),
                &mut |event| {
                    if let SetupProgress::Compiled { done, .. } = event {
                        compiled = done;
                    }
                },
            );
            assert_eq!(
                resumed,
                Ok(WarmBuilt {
                    removed: Vec::new()
                })
            );
            assert_eq!(compiled, 3);
            assert_eq!(set.status(), WarmStatus::Ready);
            let log = std::fs::read_to_string(set.log_path()).unwrap();
            assert!(log.contains("Compiling the rest"), "{log}");
        }

        #[test]
        fn a_finished_build_removes_sets_this_editor_made_with_other_compilers() {
            let root = tempfile::tempdir().unwrap();
            let set = WarmSet::new(root.path(), key("0.21", "rustc 1.100.1"));
            let older = WarmSet::new(root.path(), key("0.21", "rustc 1.99.0"));
            let other_editor = WarmSet::new(root.path(), key("0.20", "rustc 1.99.0"));
            stamp(&older, true);
            stamp(&other_editor, true);
            prepare(&set.project_dir()).unwrap();
            std::fs::create_dir_all(set.project_dir().join("target")).unwrap();
            std::fs::write(set.project_dir().join("target/resume"), "").unwrap();
            let built = set
                .build(
                    &prepare,
                    &fake_cargo,
                    BuildLoad::Foreground,
                    &AtomicBool::new(false),
                    &mut |_| {},
                )
                .unwrap();
            assert_eq!(built.removed, [older.dir()]);
            assert!(other_editor.dir().exists());
        }

        #[test]
        fn a_build_folder_in_another_layout_marks_the_set_unusable() {
            let root = tempfile::tempdir().unwrap();
            let set = WarmSet::new(root.path(), key("0.21", "rustc 1.100.1"));
            prepare(&set.project_dir()).unwrap();
            std::fs::create_dir_all(set.project_dir().join("target")).unwrap();
            std::fs::write(set.project_dir().join("target/resume"), "").unwrap();
            std::fs::write(set.project_dir().join("flat"), "").unwrap();
            let result = set.build(
                &prepare,
                &fake_cargo,
                BuildLoad::Foreground,
                &AtomicBool::new(false),
                &mut |_| {},
            );
            assert!(matches!(result, Err(WarmBuildError::Failed(_))));
            assert!(matches!(set.status(), WarmStatus::Unusable(_)));
        }

        #[test]
        fn a_failed_build_is_remembered_until_the_next_build_starts() {
            let root = tempfile::tempdir().unwrap();
            let set = WarmSet::new(root.path(), key("0.21", "rustc 1.100.1"));
            prepare(&set.project_dir()).unwrap();
            std::fs::write(set.project_dir().join("fail"), "").unwrap();
            let result = set.build(
                &prepare,
                &fake_cargo,
                BuildLoad::Foreground,
                &AtomicBool::new(false),
                &mut |_| {},
            );
            match result {
                Err(WarmBuildError::Failed(detail)) => {
                    assert!(detail.contains("boom"), "{detail}");
                }
                other => panic!("expected a failure, got {other:?}"),
            }
            match set.status() {
                WarmStatus::Failed(detail) => assert!(detail.contains("boom"), "{detail}"),
                other => panic!("the failure is remembered, got {other:?}"),
            }

            let stopped = set.build(
                &prepare,
                &fake_cargo,
                BuildLoad::Foreground,
                &AtomicBool::new(true),
                &mut |_| {},
            );
            assert_eq!(stopped, Err(WarmBuildError::Cancelled));
            assert_eq!(
                set.status(),
                WarmStatus::Building,
                "the next build forgets the failure"
            );
        }

        #[test]
        fn a_set_finished_while_a_build_waited_is_not_built_again() {
            let root = tempfile::tempdir().unwrap();
            let set = WarmSet::new(root.path(), key("0.21", "rustc 1.100.1"));
            stamp(&set, true);
            let result = set.build(
                &|_: &Path| Err("not scaffolded again".to_string()),
                &fake_cargo,
                BuildLoad::Foreground,
                &AtomicBool::new(false),
                &mut |_| {},
            );
            assert_eq!(
                result,
                Ok(WarmBuilt {
                    removed: Vec::new()
                })
            );
            assert_eq!(set.status(), WarmStatus::Ready);
            assert!(!set.log_path().exists(), "nothing ran");
        }

        #[test]
        fn cancelling_while_the_dependencies_are_fetched_stops_cargo_tree() {
            let root = tempfile::tempdir().unwrap();
            let set = WarmSet::new(root.path(), key("0.21", "rustc 1.100.1"));
            prepare(&set.project_dir()).unwrap();
            std::fs::write(set.project_dir().join("slow_tree"), "").unwrap();
            let cancel = AtomicBool::new(false);
            let pid_file = set.project_dir().join("tree.pid");
            let started = Instant::now();
            let result = std::thread::scope(|scope| {
                scope.spawn(|| {
                    let deadline = Instant::now() + Duration::from_secs(10);
                    let written = || {
                        std::fs::read_to_string(&pid_file).is_ok_and(|text| !text.trim().is_empty())
                    };
                    while !written() && Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    cancel.store(true, Ordering::Relaxed);
                });
                let mut phases = Vec::new();
                let result = set.build(
                    &prepare,
                    &fake_cargo,
                    BuildLoad::Foreground,
                    &cancel,
                    &mut |event| {
                        if let SetupProgress::Phase(phase) = event {
                            phases.push(phase);
                        }
                    },
                );
                assert_eq!(phases, ["Preparing the project", "Fetching Bevy"]);
                result
            });
            assert_eq!(result, Err(WarmBuildError::Cancelled));
            assert!(started.elapsed() < Duration::from_secs(20));
            let child: u32 = std::fs::read_to_string(&pid_file)
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while jackdaw_env::process::is_alive(child) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(
                !jackdaw_env::process::is_alive(child),
                "cargo tree's children stop with it"
            );
        }

        #[test]
        fn a_half_scaffolded_project_is_scaffolded_again() {
            let root = tempfile::tempdir().unwrap();
            let set = WarmSet::new(root.path(), key("0.21", "rustc 1.100.1"));
            let partial = set.dir().join(PARTIAL_PROJECT_DIR);
            std::fs::create_dir_all(&partial).unwrap();
            std::fs::write(partial.join("Cargo.toml"), "half").unwrap();
            let refuses_non_empty = |dir: &Path| {
                if dir.exists() {
                    return Err(format!("{} already exists", dir.display()));
                }
                prepare(dir)
            };
            let result = set.build(
                &refuses_non_empty,
                &fake_cargo,
                BuildLoad::Foreground,
                &AtomicBool::new(true),
                &mut |_| {},
            );
            assert_eq!(result, Err(WarmBuildError::Cancelled));
            let manifest = std::fs::read_to_string(set.project_dir().join("Cargo.toml")).unwrap();
            assert!(manifest.contains("prepared-bevy"));
            assert!(!partial.exists());
        }

        #[test]
        fn a_project_that_failed_to_scaffold_is_not_moved_into_place() {
            let root = tempfile::tempdir().unwrap();
            let set = WarmSet::new(root.path(), key("0.21", "rustc 1.100.1"));
            let fails = |dir: &Path| {
                std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
                std::fs::write(dir.join("Cargo.toml"), "half")
                    .map_err(|error| error.to_string())?;
                Err("no network".to_string())
            };
            let result = set.build(
                &fails,
                &fake_cargo,
                BuildLoad::Foreground,
                &AtomicBool::new(false),
                &mut |_| {},
            );
            assert_eq!(
                result,
                Err(WarmBuildError::Failed("no network".to_string()))
            );
            assert!(!set.project_dir().exists());
        }

        #[test]
        fn a_build_does_not_start_while_a_fill_reads_the_set() {
            let root = tempfile::tempdir().unwrap();
            let set = WarmSet::new(root.path(), key("0.21", "rustc 1.100.1"));
            stamp(&set, true);
            let reading = take_lock(&set.dir(), false).unwrap();
            let result = set.build(
                &prepare,
                &fake_cargo,
                BuildLoad::Foreground,
                &AtomicBool::new(false),
                &mut |_| {},
            );
            assert_eq!(result, Err(WarmBuildError::Busy));
            assert_eq!(set.status(), WarmStatus::Ready, "the stamp was left alone");
            drop(reading);
        }
    }

    const PROJECT_MANIFEST: &str = "[package]\nname = \"my-game\"\nversion = \"0.1.0\"\n\n\
                                    [dependencies]\nbevy = \"0.19\"\n";

    fn write(path: &Path, contents: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    fn old_time() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_700_000_000)
    }

    /// A ready set whose project has a build folder, and a new project.
    fn ready_set_and_project(root: &Path) -> (WarmSet, PathBuf) {
        let set = WarmSet::new(&root.join("warm"), key("0.21", "rustc 1.100.1"));
        stamp(&set, true);
        let warm = set.project_dir();
        write(
            &warm.join("Cargo.toml"),
            &PROJECT_MANIFEST.replace("my-game", WARM_PACKAGE),
        );
        let debug = warm.join("target/debug");
        for file in [
            "build/serde/0f1a/out/libserde-0f1a.rlib",
            "build/serde/0f1a/fingerprint/lib-serde.json",
            "build/serde/77aa/run/out/generated.rs",
            "build/prepared-bevy/5b5b/out/libprepared_bevy.rlib",
            "build/bevy/1c1c/incremental/session/query",
            "build/.cargo-lock",
            "build/recipe/9d9d/out/Cargo.lock",
            "incremental/prepared_bevy-1/s-1/query",
            "examples/demo",
            "prepared-bevy",
            ".cargo-build-lock",
        ] {
            let path = debug.join(file);
            write(&path, file);
            File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(old_time())
                .unwrap();
        }
        let project = root.join("my-game");
        write(&project.join("Cargo.toml"), PROJECT_MANIFEST);
        (set, project)
    }

    fn in_target(project: &Path) -> Option<String> {
        Some(project.join("target").to_string_lossy().into_owned())
    }

    fn plenty(_: &Path) -> Option<u64> {
        Some(u64::MAX)
    }

    const PROBES: FillProbes<'static> = FillProbes {
        key: &|_| Ok(key_for_fill()),
        build_dir: &in_target,
        free_space: &plenty,
    };

    fn key_for_fill() -> WarmKey {
        WarmKey {
            editor: "0.21".to_string(),
            bevy: "3bd7fa05".to_string(),
            rustc: "rustc 1.100.1".to_string(),
            cargo: "cargo 1.100.0".to_string(),
            target: "x86_64-unknown-linux-gnu".to_string(),
        }
    }

    fn fill_project(set: &WarmSet, project: &Path) -> FillReport {
        fill_from(
            set,
            project,
            LockfileSeeding::IfMissing,
            &PROBES,
            &mut |_| {},
        )
    }

    #[test]
    fn a_fill_copies_the_build_folder_with_its_times_and_leaves_out_the_rest() {
        let root = tempfile::tempdir().unwrap();
        let (set, project) = ready_set_and_project(root.path());
        let mut last = None;
        let report = fill_from(
            &set,
            &project,
            LockfileSeeding::IfMissing,
            &PROBES,
            &mut |p| last = Some(p),
        );
        let filled = report.copy.clone().unwrap();
        assert_eq!(filled.files, 4);
        assert!(!filled.differs);
        let last = last.unwrap();
        assert_eq!(last.copied_bytes, last.total_bytes);
        assert_eq!(last.percent(), 100);

        let debug = project.join("target/debug");
        for kept in [
            "build/serde/0f1a/out/libserde-0f1a.rlib",
            "build/serde/0f1a/fingerprint/lib-serde.json",
            "build/serde/77aa/run/out/generated.rs",
            "build/recipe/9d9d/out/Cargo.lock",
        ] {
            let modified = std::fs::metadata(debug.join(kept))
                .unwrap()
                .modified()
                .unwrap();
            assert_eq!(modified, old_time(), "{kept}");
        }
        for left_out in [
            "build/prepared-bevy",
            "build/bevy/1c1c/incremental",
            "build/.cargo-lock",
            "incremental",
            "examples",
            "prepared-bevy",
            ".cargo-build-lock",
        ] {
            assert!(!debug.join(left_out).exists(), "{left_out}");
        }
        let leftovers: Vec<_> = std::fs::read_dir(&debug)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name())
            .collect();
        assert_eq!(leftovers, ["build"]);
        assert_eq!(
            std::fs::read_to_string(project.join("target/CACHEDIR.TAG")).unwrap(),
            CACHEDIR_TAG
        );
        assert!(
            report
                .summary()
                .starts_with("filled from the prepared Bevy build (")
        );
    }

    #[test]
    fn a_fill_copies_the_prepared_projects_own_cache_tag() {
        let root = tempfile::tempdir().unwrap();
        let (set, project) = ready_set_and_project(root.path());
        write(
            &set.project_dir().join("target/CACHEDIR.TAG"),
            "Signature: own\n",
        );
        fill_project(&set, &project).copy.unwrap();
        assert_eq!(
            std::fs::read_to_string(project.join("target/CACHEDIR.TAG")).unwrap(),
            "Signature: own\n"
        );
    }

    #[test]
    fn an_existing_target_folder_gets_no_tag() {
        let root = tempfile::tempdir().unwrap();
        let (set, project) = ready_set_and_project(root.path());
        std::fs::create_dir_all(project.join("target")).unwrap();
        fill_project(&set, &project).copy.unwrap();
        assert!(!project.join("target/CACHEDIR.TAG").exists());
    }

    #[test]
    fn a_read_only_file_keeps_its_time() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from");
        std::fs::write(&from, "x").unwrap();
        File::options()
            .write(true)
            .open(&from)
            .unwrap()
            .set_modified(old_time())
            .unwrap();
        let mut permissions = std::fs::metadata(&from).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&from, permissions).unwrap();
        let to = dir.path().join("to");
        copy_keeping_time(&from, &to).unwrap();
        assert_eq!(
            std::fs::metadata(&to).unwrap().modified().unwrap(),
            old_time()
        );
        assert!(std::fs::metadata(&to).unwrap().permissions().readonly());
    }

    #[test]
    fn a_project_that_built_before_keeps_its_own_units() {
        let root = tempfile::tempdir().unwrap();
        let (set, project) = ready_set_and_project(root.path());
        let own = project.join("target/debug/build/my-game/1/out/lib.rlib");
        write(&own, "mine");
        let report = fill_project(&set, &project);
        assert!(report.copy.unwrap_err().contains("keeps"));
        assert_eq!(std::fs::read_to_string(&own).unwrap(), "mine");
        assert!(!project.join("target/debug/build/serde").exists());
        assert!(!project.join("Cargo.lock").exists());
    }

    #[test]
    fn an_empty_build_folder_is_filled() {
        let root = tempfile::tempdir().unwrap();
        let (set, project) = ready_set_and_project(root.path());
        std::fs::create_dir_all(project.join("target/debug/build")).unwrap();
        assert_eq!(fill_project(&set, &project).copy.unwrap().files, 4);
    }

    #[test]
    fn a_copy_left_by_a_fill_that_died_is_removed() {
        let root = tempfile::tempdir().unwrap();
        let (set, project) = ready_set_and_project(root.path());
        let gone = u32::MAX - 1;
        let abandoned = project.join(format!("target/debug/{STAGING_PREFIX}{gone}"));
        write(&abandoned.join("serde/x"), "x");
        let mine = project.join(format!(
            "target/debug/{STAGING_PREFIX}{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&mine).unwrap();
        remove_abandoned_staging(&project.join("target/debug"));
        assert!(!abandoned.exists());
        assert!(mine.exists());
        std::fs::remove_dir_all(&mine).unwrap();
        fill_project(&set, &project).copy.unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_copy_is_removed() {
        use std::os::unix::fs::PermissionsExt as _;
        // SAFETY: `geteuid` has no preconditions.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let (set, project) = ready_set_and_project(root.path());
        let unreadable = set
            .project_dir()
            .join("target/debug/build/serde/0f1a/fingerprint/lib-serde.json");
        std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o000)).unwrap();
        let report = fill_project(&set, &project);
        assert!(report.copy.is_err());
        assert!(!project.join("target").exists());
        assert!(!project.join("Cargo.lock").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_inside_the_prepared_build_is_copied_as_a_link() {
        let root = tempfile::tempdir().unwrap();
        let (set, project) = ready_set_and_project(root.path());
        let out = set
            .project_dir()
            .join("target/debug/build/serde/77aa/run/out");
        std::os::unix::fs::symlink("generated.rs", out.join("relative.rs")).unwrap();
        std::os::unix::fs::symlink(out.join("generated.rs"), out.join("absolute.rs")).unwrap();
        fill_project(&set, &project).copy.unwrap();
        let copied = project.join("target/debug/build/serde/77aa/run/out");
        assert_eq!(
            std::fs::read_link(copied.join("relative.rs")).unwrap(),
            Path::new("generated.rs")
        );
        assert_eq!(
            dunce::canonicalize(copied.join("absolute.rs")).unwrap(),
            dunce::canonicalize(copied.join("generated.rs")).unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_link_leading_out_of_the_prepared_build_stops_the_fill() {
        let root = tempfile::tempdir().unwrap();
        let (set, project) = ready_set_and_project(root.path());
        std::os::unix::fs::symlink(
            "/usr/lib",
            set.project_dir()
                .join("target/debug/build/serde/0f1a/out/link"),
        )
        .unwrap();
        let report = fill_project(&set, &project);
        assert!(
            report
                .copy
                .unwrap_err()
                .contains("outside the prepared Bevy build")
        );
        assert!(!project.join("target").exists());
    }

    #[test]
    fn a_build_directory_outside_the_project_is_not_filled_and_keeps_no_lockfile() {
        let root = tempfile::tempdir().unwrap();
        let (set, project) = ready_set_and_project(root.path());
        write(&set.project_dir().join("Cargo.lock"), WARM_LOCKFILE);
        let elsewhere = root.path().join("shared").to_string_lossy().into_owned();
        for build_dir in [
            Some(elsewhere.clone()),
            Some("{cargo-cache-home}/build".to_string()),
            None,
        ] {
            let probes = FillProbes {
                build_dir: &|_| build_dir.clone(),
                ..PROBES
            };
            let report = fill_from(
                &set,
                &project,
                LockfileSeeding::IfMissing,
                &probes,
                &mut |_| {},
            );
            assert!(report.copy.is_err(), "{build_dir:?}");
            assert!(
                !report.summary().contains("Cargo.lock"),
                "{}",
                report.summary()
            );
        }
        assert!(!Path::new(&elsewhere).exists());
        assert!(!project.join("target").exists());
        assert!(!project.join("Cargo.lock").exists());
    }

    #[test]
    fn a_disk_short_of_room_is_not_filled() {
        let root = tempfile::tempdir().unwrap();
        let (set, project) = ready_set_and_project(root.path());
        let probes = FillProbes {
            free_space: &|_| Some(1_000),
            ..PROBES
        };
        let report = fill_from(
            &set,
            &project,
            LockfileSeeding::IfMissing,
            &probes,
            &mut |_| {},
        );
        assert!(report.copy.unwrap_err().contains("is free"));
        assert!(!project.join("target").exists());
        assert!(enough_space(1_000, 3_000_000_000).is_ok());
        assert!(enough_space(1_000, 1_999_999_999).is_err());
    }

    #[test]
    fn a_set_being_updated_is_not_copied_from() {
        let root = tempfile::tempdir().unwrap();
        let (set, project) = ready_set_and_project(root.path());
        let building = take_lock(&set.dir(), true).unwrap();
        let report = fill_project(&set, &project);
        assert_eq!(
            report.copy,
            Err("the prepared Bevy build is being updated".to_string())
        );
        drop(building);
        assert!(fill_project(&set, &project).copy.is_ok());
    }

    #[test]
    fn a_project_on_another_compiler_names_both() {
        let root = tempfile::tempdir().unwrap();
        let (set, project) = ready_set_and_project(root.path());
        let other = WarmSet::new(set.root(), key("0.21", "rustc 1.101.0"));
        let report = fill_project(&other, &project);
        assert_eq!(
            report.copy,
            Err(
                "the project builds with rustc 1.101.0, and the prepared Bevy build was made \
                 with rustc 1.100.1"
                    .to_string()
            )
        );
        assert!(report.hint().is_none());
        assert!(!project.join("Cargo.lock").exists());
        assert!(!project.join("target").exists());
    }

    #[test]
    fn a_differing_manifest_is_said_to_compile_some_crates_again() {
        let root = tempfile::tempdir().unwrap();
        let (set, project) = ready_set_and_project(root.path());
        write(
            &project.join("Cargo.toml"),
            &format!("{PROJECT_MANIFEST}rand = \"0.9\"\n"),
        );
        let report = fill_project(&set, &project);
        assert!(report.copy.as_ref().unwrap().differs);
        assert!(
            report.summary().contains("compile again"),
            "{}",
            report.summary()
        );
    }

    #[test]
    fn a_fill_end_to_end_probes_the_project_and_finds_its_set() {
        let root = tempfile::tempdir().unwrap();
        let (set, project) = ready_set_and_project(root.path());
        write(&set.project_dir().join("Cargo.lock"), WARM_LOCKFILE);
        let report = fill_with(
            Some(set.root().to_path_buf()),
            &project,
            LockfileSeeding::IfMissing,
            &PROBES,
            &mut |_| {},
        );
        assert_eq!(report.copy.as_ref().unwrap().files, 4);
        assert_eq!(report.lockfile, LockfileSeed::Seeded);

        let empty = tempfile::tempdir().unwrap();
        let none = fill_with(
            Some(empty.path().to_path_buf()),
            &project,
            LockfileSeeding::IfMissing,
            &FillProbes {
                key: &|_| panic!("nothing is probed without a set"),
                ..PROBES
            },
            &mut |_| {},
        );
        assert_eq!(
            none.summary(),
            "not filled from the prepared Bevy build: there is no prepared Bevy build yet"
        );
        assert!(none.hint().is_some_and(|hint| hint.contains("jd warm")));

        let failing = fill_with(
            Some(set.root().to_path_buf()),
            &project,
            LockfileSeeding::IfMissing,
            &FillProbes {
                key: &|_| Err("no rustc".to_string()),
                ..PROBES
            },
            &mut |_| {},
        );
        assert!(failing.copy.unwrap_err().contains("no rustc"));
    }

    const WARM_LOCKFILE: &str = "# This file is automatically @generated by Cargo.\n\
        # It is not intended for manual editing.\nversion = 4\n\n\
        [[package]]\nname = \"bevy\"\nversion = \"0.19.0\"\n\
        source = \"git+https://github.com/bevyengine/bevy?branch=main#3bd7fa05\"\n\n\
        [[package]]\nname = \"prepared-bevy\"\nversion = \"0.1.0\"\ndependencies = [\n \"bevy\",\n \"serde\",\n]\n\n\
        [[package]]\nname = \"serde\"\nversion = \"1.0.0\"\n\
        source = \"registry+https://github.com/rust-lang/crates.io-index\"\n";

    fn package_order(lockfile: &str) -> Vec<String> {
        lockfile
            .split("\n\n")
            .filter_map(block_name)
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn a_new_project_takes_the_prepared_lockfile_under_its_own_name() {
        let root = tempfile::tempdir().unwrap();
        let (set, project) = ready_set_and_project(root.path());
        write(&set.project_dir().join("Cargo.lock"), WARM_LOCKFILE);
        let report = fill_project(&set, &project);
        assert_eq!(report.lockfile, LockfileSeed::Seeded);
        let seeded = std::fs::read_to_string(project.join("Cargo.lock")).unwrap();
        assert_eq!(package_order(&seeded), ["bevy", "my-game", "serde"]);
        assert!(seeded.starts_with("# This file is automatically @generated by Cargo."));
        assert!(seeded.ends_with("crates.io-index\"\n"));
        assert!(report.summary().ends_with("; Cargo.lock taken from it"));
    }

    #[test]
    fn a_seeded_lockfile_puts_the_project_where_cargo_sorts_it() {
        let after = renamed_lockfile(WARM_LOCKFILE, WARM_PACKAGE, "zebra").unwrap();
        assert_eq!(package_order(&after), ["bevy", "serde", "zebra"]);
        let before = renamed_lockfile(WARM_LOCKFILE, WARM_PACKAGE, "alpha").unwrap();
        assert_eq!(package_order(&before), ["alpha", "bevy", "serde"]);
        assert!(
            before.contains("[[package]]\nname = \"alpha\"\nversion = \"0.1.0\"\ndependencies")
        );
    }

    #[test]
    fn a_project_named_like_a_dependency_keeps_no_seeded_lockfile() {
        assert_eq!(renamed_lockfile(WARM_LOCKFILE, WARM_PACKAGE, "serde"), None);
        assert_eq!(
            renamed_lockfile("version = 4\n", WARM_PACKAGE, "my-game"),
            None
        );
        assert_eq!(
            renamed_lockfile("not toml [", WARM_PACKAGE, "my-game"),
            None
        );
    }

    #[test]
    fn an_existing_lockfile_is_kept_unless_the_caller_replaces_it() {
        let root = tempfile::tempdir().unwrap();
        let (set, project) = ready_set_and_project(root.path());
        write(&set.project_dir().join("Cargo.lock"), WARM_LOCKFILE);
        write(&project.join("Cargo.lock"), "version = 4\n");
        let kept = seed_lockfile(&set.project_dir(), &project, LockfileSeeding::IfMissing);
        assert_eq!(kept, LockfileSeed::KeptExisting);
        assert_eq!(
            std::fs::read_to_string(project.join("Cargo.lock")).unwrap(),
            "version = 4\n"
        );
        let replaced = seed_lockfile(&set.project_dir(), &project, LockfileSeeding::Replace);
        assert_eq!(replaced, LockfileSeed::Seeded);
        assert!(
            std::fs::read_to_string(project.join("Cargo.lock"))
                .unwrap()
                .contains("my-game")
        );
    }

    #[test]
    fn sizes_read_in_the_nearest_unit() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(6_900_000_000), "6.9 GB");
        assert_eq!(human_bytes(1_500_000), "1.5 MB");
    }

    #[test]
    fn progress_reads_as_a_percentage() {
        let progress = |copied_bytes, total_bytes| FillProgress {
            files: 1,
            copied_bytes,
            total_bytes,
        };
        assert_eq!(progress(42, 100).percent(), 42);
        assert_eq!(progress(0, 0).percent(), 100);
        assert_eq!(progress(u64::MAX, u64::MAX).percent(), 100);
    }

    #[cfg(unix)]
    #[test]
    fn the_free_space_of_an_existing_folder_can_be_asked() {
        let dir = tempfile::tempdir().unwrap();
        assert!(available_space(&dir.path().join("not/yet")).is_some_and(|bytes| bytes > 0));
    }
}
