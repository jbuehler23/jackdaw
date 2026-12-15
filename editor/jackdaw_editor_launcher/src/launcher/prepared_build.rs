//! The prepared Bevy build in the launcher: where it stands, the build that
//! makes it, and when that build starts, pauses and resumes.
//!
//! The build starts by itself once the launcher has looked at the set and
//! the environment checks pass, unless the person paused it or the last
//! build for this editor and compiler failed. It stops while a project is
//! open or another build runs, and carries on in the launcher. It runs on a
//! thread of its own, so it never holds up the launcher's other work.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use bevy::prelude::*;
use jackdaw_editor_core::launcher_mode::PendingAutoOpen;
use jackdaw_editor_core::preflight::{CheckResult, CheckStatus};
use jackdaw_editor_core::sdk_setup::SdkSetup;
use jackdaw_project_build::BuildLoad;
use jackdaw_project_build::bootstrap::{ENV_SKIP_SETUP_CHECK, SetupProgress};
use jackdaw_project_build::warm::{self, WarmBuildError, WarmSet, WarmStatus};

use crate::project_select::PreflightState;

/// Turns off what the launcher does with the prepared Bevy build by itself,
/// looking at it on entering the page and starting it, when set to `0`,
/// `false` or empty. A build asked for with Resume or Retry still runs.
pub const ENV_PREPARED_BUILD: &str = "JACKDAW_PREPARED_BUILD";

/// How long closing the launcher or handing over to another editor waits
/// for a stopped build to let go. Every cargo the build runs stops within a
/// poll of the cancel flag. Scaffolding the project and looking for the
/// project's workspace cannot be interrupted, so a stop that lands in them
/// may outlast this wait, and the thread finishes them on its own.
const STOP_WAIT: Duration = Duration::from_secs(2);

/// How long a build waits before trying a set someone else holds again.
const BUSY_RETRY: Duration = Duration::from_secs(2);

const POLL: Duration = Duration::from_millis(50);

/// How many of a failure's last lines the launcher shows.
const ERROR_LINES: usize = 4;

/// The name of the file whose presence remembers a pause across launches.
const PAUSED_FILE: &str = "paused";

/// Whether [`ENV_PREPARED_BUILD`]'s value allows the prepared build. Absent
/// means yes.
fn env_allows(raw: Option<&str>) -> bool {
    !raw.is_some_and(|value| matches!(value.trim(), "" | "0" | "false"))
}

/// How the launcher finds, scaffolds and compiles the prepared Bevy build.
#[derive(Resource, Clone, Copy)]
pub struct PreparedBuildTools {
    /// The set this editor and the toolchain a new project builds with use.
    pub set: fn() -> Result<WarmSet, String>,
    /// Scaffolds the project the set compiles.
    pub prepare: fn(&Path) -> Result<(), String>,
    /// The cargo the set is built with.
    pub cargo: fn() -> Command,
}

/// Names a program the prepared build runs in place of cargo, for tests and
/// screenshots. Read only by debug builds, and only with `JACKDAW_CONFIG_DIR`
/// set.
pub const ENV_PREPARED_BUILD_CARGO: &str = "JACKDAW_PREPARED_BUILD_CARGO";

#[cfg(debug_assertions)]
static REPLACED_CARGO: std::sync::OnceLock<std::ffi::OsString> = std::sync::OnceLock::new();

#[cfg(debug_assertions)]
fn replaced_cargo() -> Command {
    match REPLACED_CARGO.get() {
        Some(program) => Command::new(program),
        None => warm::user_cargo(),
    }
}

/// A project folder with only a manifest, for a replaced cargo.
#[cfg(debug_assertions)]
fn manifest_only(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    let manifest = dir.join("Cargo.toml");
    if manifest.is_file() {
        return Ok(());
    }
    std::fs::write(
        manifest,
        format!("[package]\nname = \"{}\"\n", warm::WARM_PACKAGE),
    )
    .map_err(|error| error.to_string())
}

impl Default for PreparedBuildTools {
    fn default() -> Self {
        let tools = Self {
            set: WarmSet::current,
            prepare: jackdaw_scaffold::prepare_warm_project,
            cargo: warm::user_cargo,
        };
        #[cfg(debug_assertions)]
        {
            let scratch_config = std::env::var_os(jackdaw_env::paths::CONFIG_DIR_VAR)
                .is_some_and(|dir| !dir.is_empty());
            let replaced =
                std::env::var_os(ENV_PREPARED_BUILD_CARGO).filter(|value| !value.is_empty());
            if scratch_config && let Some(program) = replaced {
                let _ = REPLACED_CARGO.set(program);
                return Self {
                    prepare: manifest_only,
                    cargo: replaced_cargo,
                    ..tools
                };
            }
        }
        tools
    }
}

/// Where the prepared Bevy build stands, as the launcher shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PreparedBuildState {
    /// Not looked at yet, or switched off.
    #[default]
    Unknown,
    Missing,
    Building,
    /// Building, and waiting for someone else to let go of the set.
    Waiting,
    /// Started and stopped before it finished.
    Paused,
    Ready {
        size: u64,
    },
    /// The last build failed. It is not started again by itself.
    Failed {
        error: String,
        log: Option<PathBuf>,
    },
    /// One made for another compiler or editor is there.
    Stale {
        reason: String,
    },
    /// It finished, and cargo laid it out in a way new projects cannot be
    /// filled from.
    Unusable,
    /// This machine cannot make one.
    NotApplicable {
        reason: String,
    },
}

/// How far the running or last build came.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreparedProgress {
    pub done: u32,
    pub total: Option<u32>,
    /// The step the build is on, such as `Fetching Bevy`.
    pub phase: Option<&'static str>,
    /// Whole minutes since the build started.
    pub minutes: u64,
}

impl PreparedProgress {
    /// The share done, from 0 to 1.
    pub fn fraction(&self) -> f32 {
        match self.total {
            Some(total) if total > 0 => (self.done as f32 / total as f32).clamp(0.0, 1.0),
            _ => 0.0,
        }
    }

    /// The count alone, such as `212 of 523`, once there is one.
    pub fn count(&self) -> Option<String> {
        match self.total {
            Some(total) => Some(format!("{} of {}", self.done, total.max(self.done))),
            None if self.done == 0 => None,
            None => Some(format!("{} built", self.done)),
        }
    }
}

/// The text beside the progress bar, such as `212 of 523, 4 min`, or the
/// step before any unit is built.
pub fn count_line(progress: &PreparedProgress) -> String {
    let Some(count) = progress.count() else {
        return progress.phase.unwrap_or("Starting").to_string();
    };
    if progress.minutes == 0 {
        count
    } else {
        format!("{count}, {} min", progress.minutes)
    }
}

/// What the build's thread reports.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Shared {
    done: u32,
    total: Option<u32>,
    phase: Option<&'static str>,
    waiting: bool,
}

fn record(shared: &Mutex<Shared>, event: SetupProgress) {
    let Ok(mut shared) = shared.lock() else {
        return;
    };
    match event {
        SetupProgress::Total(total) => shared.total = Some(total),
        SetupProgress::Compiled { done, .. } => {
            shared.done = done;
            shared.waiting = false;
        }
        SetupProgress::Phase(phase) => {
            shared.phase = Some(phase);
            shared.waiting = false;
        }
        SetupProgress::Log(_) => {}
    }
}

/// What a job ended with.
enum Outcome {
    Status {
        set: WarmSet,
        status: WarmStatus,
        size: u64,
    },
    Built {
        set: WarmSet,
        size: u64,
    },
    Stopped {
        set: WarmSet,
    },
    Failed {
        set: WarmSet,
        error: String,
    },
    /// A removal ran; `error` says why nothing was removed, if so.
    Cleared {
        set: WarmSet,
        status: WarmStatus,
        size: u64,
        error: Option<String>,
    },
    NoSet(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JobKind {
    Look,
    Build,
    Clear,
}

/// Sets `finished` when the job's thread is done with it.
struct FinishGuard(Arc<AtomicBool>);

impl Drop for FinishGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// A job on a thread of its own. Dropping it stops a build and waits up to
/// [`STOP_WAIT`] for cargo to go.
struct Job {
    kind: JobKind,
    outcome: Mutex<mpsc::Receiver<Outcome>>,
    cancel: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    shared: Arc<Mutex<Shared>>,
    started: Instant,
}

impl Job {
    fn spawn(kind: JobKind, tools: PreparedBuildTools) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (send, outcome) = mpsc::channel();
        let guard = FinishGuard(Arc::clone(&finished));
        let thread_cancel = Arc::clone(&cancel);
        let thread_shared = Arc::clone(&shared);
        let failed_send = send.clone();
        let spawned = std::thread::Builder::new()
            .name("prepared-bevy-build".to_string())
            .spawn(move || {
                let _guard = guard;
                let _ = send.send(run(kind, tools, &thread_cancel, &thread_shared));
            });
        if let Err(error) = spawned {
            finished.store(true, Ordering::Release);
            let _ = failed_send.send(Outcome::NoSet(format!(
                "no thread could be started for it: {error}"
            )));
        }
        Self {
            kind,
            outcome: Mutex::new(outcome),
            cancel,
            finished,
            shared,
            started: Instant::now(),
        }
    }

    fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.stop();
        let deadline = Instant::now() + STOP_WAIT;
        while !self.finished.load(Ordering::Acquire) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn run(
    kind: JobKind,
    tools: PreparedBuildTools,
    cancel: &AtomicBool,
    shared: &Mutex<Shared>,
) -> Outcome {
    let set = match (tools.set)() {
        Ok(set) => set,
        Err(reason) => return Outcome::NoSet(reason),
    };
    match kind {
        JobKind::Look => look(set),
        JobKind::Clear => {
            let error = set.clear().err();
            let status = set.status();
            let size = size_when_ready(&set, &status);
            Outcome::Cleared {
                set,
                status,
                size,
                error,
            }
        }
        JobKind::Build => build(set, tools, cancel, shared),
    }
}

fn size_when_ready(set: &WarmSet, status: &WarmStatus) -> u64 {
    if *status == WarmStatus::Ready {
        set.size()
    } else {
        0
    }
}

fn look(set: WarmSet) -> Outcome {
    let status = set.status();
    let size = size_when_ready(&set, &status);
    Outcome::Status { set, status, size }
}

/// Build the set, waiting while someone else holds it. A set someone else
/// finished meanwhile is taken as it is.
fn build(
    set: WarmSet,
    tools: PreparedBuildTools,
    cancel: &AtomicBool,
    shared: &Mutex<Shared>,
) -> Outcome {
    if matches!(set.status(), WarmStatus::Ready | WarmStatus::Unusable(_)) {
        return look(set);
    }
    let cargo = tools.cargo;
    loop {
        let result = set.build(
            &tools.prepare,
            &cargo,
            BuildLoad::Background,
            cancel,
            &mut |event| record(shared, event),
        );
        match result {
            Ok(_) => {
                let size = set.size();
                return Outcome::Built { set, size };
            }
            Err(WarmBuildError::Cancelled) => return Outcome::Stopped { set },
            Err(WarmBuildError::Busy) => {
                if let Ok(mut shared) = shared.lock() {
                    shared.waiting = true;
                }
                if !wait_unless_cancelled(cancel, BUSY_RETRY) {
                    return Outcome::Stopped { set };
                }
            }
            Err(WarmBuildError::Failed(error)) => {
                if let WarmStatus::Unusable(_) = set.status() {
                    return look(set);
                }
                return Outcome::Failed { set, error };
            }
        }
    }
}

/// Sleep for `wait`, or less when `cancel` is set. Returns whether it was
/// not.
fn wait_unless_cancelled(cancel: &AtomicBool, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        std::thread::sleep(POLL);
    }
    !cancel.load(Ordering::Relaxed)
}

/// The file that remembers a pause, beside the sets.
fn pause_marker() -> Option<PathBuf> {
    Some(warm::warm_root()?.join(PAUSED_FILE))
}

fn remember_pause(marker: Option<&Path>, paused: bool) {
    let Some(marker) = marker else {
        return;
    };
    let written = if paused {
        marker
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(marker, b""))
    } else if marker.exists() {
        std::fs::remove_file(marker)
    } else {
        Ok(())
    };
    if let Err(error) = written {
        warn!(
            "the prepared Bevy build's pause could not be remembered at {}: {error}",
            marker.display()
        );
    }
}

/// What the automatic start looks at.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StartConditions {
    /// [`ENV_PREPARED_BUILD`] allows it.
    pub enabled: bool,
    /// `JACKDAW_SKIP_SETUP_CHECK` is set.
    pub setup_check_skipped: bool,
    /// The launcher is showing, not opening a project on its own.
    pub in_launcher: bool,
    /// The environment checks finished and none failed.
    pub checks_passed: bool,
    /// The person paused it.
    pub paused: bool,
    /// A job is running.
    pub running: bool,
    /// Something else compiles, such as the extension SDK.
    pub other_build: bool,
    /// The set is missing, out of date or unfinished.
    pub wants_build: bool,
}

/// Whether the launcher starts the build by itself.
pub fn should_start(conditions: &StartConditions) -> bool {
    conditions.enabled
        && !conditions.setup_check_skipped
        && conditions.in_launcher
        && conditions.checks_passed
        && !conditions.paused
        && !conditions.running
        && !conditions.other_build
        && conditions.wants_build
}

/// The first failed environment check, as a reason no build can start.
pub fn blocking_check(results: &[CheckResult]) -> Option<String> {
    results
        .iter()
        .find(|result| result.status == CheckStatus::Fail)
        .map(|result| format!("{}: {}", result.label, result.detail))
}

/// The prepared Bevy build's state and the job in flight, if any.
#[derive(Resource)]
pub struct PreparedBuild {
    state: PreparedBuildState,
    progress: PreparedProgress,
    /// Why the build runs again, when one made for something else is there.
    rebuild_reason: Option<String>,
    /// A failed environment check that holds the build.
    blocked: Option<String>,
    /// A line about the last removal, when it did not happen.
    notice: Option<String>,
    paused: bool,
    /// The file that remembers [`Self::paused`] across launches.
    marker: Option<PathBuf>,
    enabled: bool,
    setup_check_skipped: bool,
    set: Option<WarmSet>,
    job: Option<Job>,
}

impl Default for PreparedBuild {
    fn default() -> Self {
        Self::remembering_at(pause_marker())
    }
}

impl PreparedBuild {
    /// The state before anything is looked at, with a pause remembered in
    /// `marker`.
    fn remembering_at(marker: Option<PathBuf>) -> Self {
        Self {
            state: PreparedBuildState::Unknown,
            progress: PreparedProgress::default(),
            rebuild_reason: None,
            blocked: None,
            notice: None,
            paused: marker.as_deref().is_some_and(Path::exists),
            marker,
            enabled: env_allows(
                std::env::var_os(ENV_PREPARED_BUILD)
                    .and_then(|value| value.into_string().ok())
                    .as_deref(),
            ),
            setup_check_skipped: std::env::var_os(ENV_SKIP_SETUP_CHECK).is_some(),
            set: None,
            job: None,
        }
    }

    pub fn state(&self) -> &PreparedBuildState {
        &self.state
    }

    pub fn progress(&self) -> &PreparedProgress {
        &self.progress
    }

    /// Whether the person paused it.
    pub fn paused(&self) -> bool {
        self.paused
    }

    /// The failed environment check holding it, if any.
    pub fn blocked(&self) -> Option<&str> {
        self.blocked.as_deref()
    }

    pub fn rebuild_reason(&self) -> Option<&str> {
        self.rebuild_reason.as_deref()
    }

    /// A line about the last removal, when it did not happen.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Whether a build is running or waiting for the set.
    pub fn building(&self) -> bool {
        self.job
            .as_ref()
            .is_some_and(|job| job.kind == JobKind::Build)
    }

    /// The log of the set, once it is known.
    pub fn log_path(&self) -> Option<PathBuf> {
        match &self.state {
            PreparedBuildState::Failed { log: Some(log), .. } => Some(log.clone()),
            _ => self.set.as_ref().map(WarmSet::log_path),
        }
    }

    fn wants_build(&self) -> bool {
        matches!(
            self.state,
            PreparedBuildState::Missing
                | PreparedBuildState::Paused
                | PreparedBuildState::Stale { .. }
        )
    }

    fn start(&mut self, kind: JobKind, tools: PreparedBuildTools) -> bool {
        if self.job.is_some() {
            return false;
        }
        self.notice = None;
        if kind == JobKind::Build {
            self.state = PreparedBuildState::Building;
            self.progress = PreparedProgress::default();
        }
        self.job = Some(Job::spawn(kind, tools));
        true
    }

    /// Look at the set on disk, unless a job is running.
    pub fn look(&mut self, tools: PreparedBuildTools) -> bool {
        self.start(JobKind::Look, tools)
    }

    /// Stop a running build and remember the pause. Returns whether one was
    /// running.
    pub fn pause(&mut self) -> bool {
        let Some(job) = self.job.as_ref().filter(|job| job.kind == JobKind::Build) else {
            return false;
        };
        job.stop();
        self.paused = true;
        remember_pause(self.marker.as_deref(), true);
        true
    }

    /// Forget a pause and build, when the set is missing, paused or out of
    /// date and no job is running. Returns whether a build started.
    pub fn resume(&mut self, tools: PreparedBuildTools) -> bool {
        self.forget_pause();
        if !matches!(
            self.state,
            PreparedBuildState::Missing
                | PreparedBuildState::Paused
                | PreparedBuildState::Stale { .. }
        ) {
            return false;
        }
        self.start(JobKind::Build, tools)
    }

    /// Build again after a failure, or once the reason none could be made
    /// may have gone. Returns whether a build started.
    pub fn retry(&mut self, tools: PreparedBuildTools) -> bool {
        if !matches!(
            self.state,
            PreparedBuildState::Failed { .. } | PreparedBuildState::NotApplicable { .. }
        ) {
            return false;
        }
        self.forget_pause();
        self.start(JobKind::Build, tools)
    }

    fn forget_pause(&mut self) {
        if self.paused {
            self.paused = false;
            remember_pause(self.marker.as_deref(), false);
        }
    }

    /// Remove this editor's set, and hold the build until it is resumed once
    /// it is gone. Returns whether the removal started.
    pub fn clear(&mut self, tools: PreparedBuildTools) -> bool {
        self.start(JobKind::Clear, tools)
    }

    /// Stop a running build without remembering a pause; the launcher
    /// carries it on.
    fn hold(&self) {
        if let Some(job) = self.job.as_ref().filter(|job| job.kind == JobKind::Build) {
            job.stop();
        }
    }

    /// Stop the job, waiting up to [`STOP_WAIT`] for cargo to go, and show a
    /// build it stopped as paused.
    fn stop_now(&mut self) {
        let Some(job) = self.job.take() else {
            return;
        };
        let was_building = job.kind == JobKind::Build;
        drop(job);
        if was_building {
            self.state = PreparedBuildState::Paused;
        }
    }

    /// Copy the job's progress and settle it when it ends. Returns whether
    /// anything shown changed.
    fn poll(&mut self) -> bool {
        let Some(job) = self.job.as_ref() else {
            return false;
        };
        let mut changed = false;
        if job.kind == JobKind::Build
            && let Ok(shared) = job.shared.lock()
        {
            let progress = PreparedProgress {
                done: shared.done,
                total: shared.total,
                phase: shared.phase,
                minutes: job.started.elapsed().as_secs() / 60,
            };
            let state = if shared.waiting {
                PreparedBuildState::Waiting
            } else {
                PreparedBuildState::Building
            };
            drop(shared);
            if self.progress != progress {
                self.progress = progress;
                changed = true;
            }
            if matches!(
                self.state,
                PreparedBuildState::Building | PreparedBuildState::Waiting
            ) && self.state != state
            {
                self.state = state;
                changed = true;
            }
        }
        let Some(job) = self.job.as_mut() else {
            return changed;
        };
        let receiver = job
            .outcome
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let outcome = match receiver.try_recv() {
            Ok(outcome) => outcome,
            Err(mpsc::TryRecvError::Empty) => return changed,
            Err(mpsc::TryRecvError::Disconnected) => {
                Outcome::NoSet("the build stopped without a word".to_string())
            }
        };
        self.job = None;
        self.settle(outcome);
        true
    }

    fn settle(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Status { set, status, size } => self.take_status(set, status, size),
            Outcome::Built { set, size } => {
                info!(
                    "The prepared Bevy build is ready at {}",
                    set.dir().display()
                );
                self.set = Some(set);
                self.rebuild_reason = None;
                self.state = PreparedBuildState::Ready { size };
            }
            Outcome::Stopped { set } => {
                self.set = Some(set);
                self.state = PreparedBuildState::Paused;
            }
            Outcome::Failed { set, error } => {
                warn!("Preparing Bevy failed: {error}");
                self.state = PreparedBuildState::Failed {
                    error,
                    log: Some(set.log_path()),
                };
                self.set = Some(set);
            }
            Outcome::Cleared {
                set,
                status,
                size,
                error,
            } => {
                match error {
                    None => {
                        self.paused = true;
                        remember_pause(self.marker.as_deref(), true);
                    }
                    Some(error) => {
                        warn!("The prepared Bevy build was not removed: {error}");
                        self.notice = Some(if error == WarmBuildError::Busy.to_string() {
                            "The prepared Bevy build is in use and was not removed.".to_string()
                        } else {
                            format!("The prepared Bevy build was not removed: {error}.")
                        });
                    }
                }
                self.take_status(set, status, size);
            }
            Outcome::NoSet(reason) => {
                self.state = PreparedBuildState::NotApplicable { reason };
            }
        }
    }

    fn take_status(&mut self, set: WarmSet, status: WarmStatus, size: u64) {
        self.rebuild_reason = match &status {
            WarmStatus::Stale(reason) => Some(reason.describe()),
            WarmStatus::Missing
            | WarmStatus::Building
            | WarmStatus::Ready
            | WarmStatus::Unusable(_)
            | WarmStatus::Failed(_) => None,
        };
        self.state = match status {
            WarmStatus::Missing => PreparedBuildState::Missing,
            WarmStatus::Building => PreparedBuildState::Paused,
            WarmStatus::Ready => PreparedBuildState::Ready { size },
            WarmStatus::Unusable(_) => PreparedBuildState::Unusable,
            WarmStatus::Failed(error) => PreparedBuildState::Failed {
                error,
                log: Some(set.log_path()),
            },
            WarmStatus::Stale(reason) => PreparedBuildState::Stale {
                reason: reason.describe(),
            },
        };
        self.set = Some(set);
    }

    /// The conditions [`should_start`] reads, with what only the caller
    /// knows.
    pub fn conditions(
        &self,
        in_launcher: bool,
        checks_passed: bool,
        other_build: bool,
    ) -> StartConditions {
        StartConditions {
            enabled: self.enabled,
            setup_check_skipped: self.setup_check_skipped,
            in_launcher,
            checks_passed,
            paused: self.paused,
            running: self.job.is_some(),
            other_build,
            wants_build: self.wants_build(),
        }
    }
}

/// The last lines of a failure.
pub fn last_lines(error: &str) -> Vec<String> {
    let lines: Vec<&str> = error
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .collect();
    let start = lines.len().saturating_sub(ERROR_LINES);
    lines[start..]
        .iter()
        .map(|line| (*line).to_string())
        .collect()
}

/// Copy the running job's progress into [`PreparedBuild`], and settle it when
/// it ends.
pub fn poll_prepared_build(mut prepared: ResMut<PreparedBuild>) {
    if prepared.job.is_none() {
        return;
    }
    if prepared.bypass_change_detection().poll() {
        prepared.set_changed();
    }
}

/// Look at the set each time the launcher opens.
pub fn look_at_prepared_build(
    mut prepared: ResMut<PreparedBuild>,
    tools: Res<PreparedBuildTools>,
    pending: Option<Res<PendingAutoOpen>>,
) {
    if pending.is_some() || prepared.job.is_some() || !prepared.enabled {
        return;
    }
    prepared.look(*tools);
}

/// Start the build once it is due, and stop it while something else
/// compiles.
pub fn drive_prepared_build(
    mut prepared: ResMut<PreparedBuild>,
    tools: Res<PreparedBuildTools>,
    preflight: Res<PreflightState>,
    sdk: Option<Res<SdkSetup>>,
    pending: Option<Res<PendingAutoOpen>>,
) {
    let blocked = blocking_check(&preflight.results);
    if prepared.blocked != blocked {
        prepared.blocked = blocked;
    }
    let other_build = sdk.is_some_and(|sdk| sdk.build_pending());
    if other_build {
        prepared.hold();
        return;
    }
    let checks_passed = !preflight.results.is_empty() && prepared.blocked.is_none();
    let conditions = prepared.conditions(pending.is_none(), checks_passed, other_build);
    if should_start(&conditions) {
        prepared.start(JobKind::Build, *tools);
    }
}

/// A project opened in this process: stop the build until the launcher
/// shows again.
pub fn hold_prepared_build(prepared: Res<PreparedBuild>) {
    prepared.hold();
}

/// Stop the build, waiting up to [`STOP_WAIT`] for cargo to go, before this
/// process is replaced by another editor.
pub fn stop_for_handoff(world: &mut World) {
    if let Some(mut prepared) = world.get_resource_mut::<PreparedBuild>() {
        prepared.stop_now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_missing_stale_or_unfinished_sets_want_a_build() {
        let mut prepared = PreparedBuild::remembering_at(None);
        for (state, wants) in [
            (PreparedBuildState::Unknown, false),
            (PreparedBuildState::Missing, true),
            (PreparedBuildState::Paused, true),
            (
                PreparedBuildState::Stale {
                    reason: "it was made for editor 0.20".into(),
                },
                true,
            ),
            (PreparedBuildState::Ready { size: 1 }, false),
            (
                PreparedBuildState::Failed {
                    error: "error: boom".into(),
                    log: None,
                },
                false,
            ),
            (PreparedBuildState::Unusable, false),
            (
                PreparedBuildState::NotApplicable {
                    reason: "no rustc".into(),
                },
                false,
            ),
        ] {
            prepared.state = state.clone();
            assert_eq!(prepared.wants_build(), wants, "{state:?}");
        }
    }

    #[test]
    fn a_failed_check_names_itself_as_the_reason() {
        let results = vec![
            CheckResult {
                label: "Rust toolchain".into(),
                status: CheckStatus::Fail,
                detail: "rustc was not found".into(),
                fix: None,
            },
            CheckResult {
                label: "C compiler".into(),
                status: CheckStatus::Warn,
                detail: "old".into(),
                fix: None,
            },
        ];
        assert_eq!(
            blocking_check(&results).as_deref(),
            Some("Rust toolchain: rustc was not found")
        );
        assert_eq!(blocking_check(&results[1..]), None);
    }

    #[test]
    fn the_switch_reads_zero_false_and_empty_as_off() {
        assert!(env_allows(None));
        assert!(env_allows(Some("1")));
        for off in ["0", "false", "", " 0 "] {
            assert!(!env_allows(Some(off)), "{off:?}");
        }
    }

    #[test]
    fn the_count_reads_the_step_then_done_of_total_and_minutes() {
        let mut progress = PreparedProgress::default();
        assert_eq!(count_line(&progress), "Starting");
        progress.phase = Some("Fetching Bevy");
        assert_eq!(count_line(&progress), "Fetching Bevy");
        progress.done = 212;
        assert_eq!(count_line(&progress), "212 built");
        progress.total = Some(523);
        assert_eq!(count_line(&progress), "212 of 523");
        progress.minutes = 4;
        assert_eq!(count_line(&progress), "212 of 523, 4 min");
        progress.done = 530;
        assert_eq!(count_line(&progress), "530 of 530, 4 min");
        assert_eq!(progress.fraction(), 1.0);
    }

    #[test]
    fn a_failure_keeps_its_last_lines() {
        let error = "error: first\n\nline two\nline three\nline four\nline five\n";
        assert_eq!(
            last_lines(error),
            ["line two", "line three", "line four", "line five"]
        );
    }

    #[cfg(unix)]
    mod building {
        use super::*;
        use bevy::ecs::system::RunSystemOnce as _;

        /// A cargo that fails when `fail` is beside the project, otherwise
        /// reports two of three units, waits for `go`, then lays out one unit
        /// as cargo does.
        const FAKE_CARGO: &str = r#"
case "$1" in
locate-project)
  echo "$PWD/Cargo.toml" ;;
build)
  echo $$ > ../build.pid
  if [ -f ../fail ]; then echo "error: linking failed" >&2; exit 101; fi
  for n in 1 2; do echo "{\"reason\":\"compiler-artifact\",\"target\":{\"name\":\"unit$n\"},\"fresh\":false}"; done
  while [ ! -f ../go ]; do sleep 0.05; done
  mkdir -p target/debug/build/serde/0f1a/fingerprint ;;
tree)
  printf 'prepared-bevy v0.1.0\nbevy v0.19.0\nserde v1.0.0\n' ;;
esac
"#;

        /// The folder the tests' sets live in, one per test process. The
        /// set functions the tools hold are plain functions, so they cannot
        /// take a folder of their own.
        fn root() -> PathBuf {
            std::env::temp_dir().join(format!(
                "jackdaw-prepared-build-tests-{}",
                std::process::id()
            ))
        }

        /// Removes a test's folders when dropped, and the shared folder once
        /// the last test is done with it.
        struct Cleaned(&'static str);

        impl Cleaned {
            fn new(editor: &'static str) -> Self {
                let cleaned = Self(editor);
                cleaned.remove();
                std::fs::create_dir_all(marker_dir(editor)).unwrap();
                cleaned
            }

            fn remove(&self) {
                let _ = std::fs::remove_dir_all(root().join(self.0));
                let _ = std::fs::remove_dir_all(marker_dir(self.0));
                let _ = std::fs::remove_dir(root());
            }
        }

        impl Drop for Cleaned {
            fn drop(&mut self) {
                self.remove();
            }
        }

        /// The folder a test's pause marker lives in, beside its set's root.
        fn marker_dir(editor: &str) -> PathBuf {
            root().join(format!("{editor}-launcher"))
        }

        /// A set under its own root, so the other tests' sets never read
        /// as an older build of it.
        fn set_for(editor: &str) -> WarmSet {
            WarmSet::new(
                &root().join(editor),
                warm::WarmKey {
                    editor: editor.into(),
                    bevy: "0.19".into(),
                    rustc: "rustc 1.100.1".into(),
                    cargo: "cargo 1.100.0".into(),
                    target: "x86_64-unknown-linux-gnu".into(),
                },
            )
        }

        fn fake_prepare(dir: &Path) -> Result<(), String> {
            std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
            std::fs::write(
                dir.join("Cargo.toml"),
                "[package]\nname = \"prepared-bevy\"\n",
            )
            .map_err(|error| error.to_string())
        }

        fn fake_cargo() -> Command {
            let mut command = Command::new("sh");
            command.args(["-c", FAKE_CARGO, "sh"]);
            command
        }

        fn tools(set: fn() -> Result<WarmSet, String>) -> PreparedBuildTools {
            PreparedBuildTools {
                set,
                prepare: fake_prepare,
                cargo: fake_cargo,
            }
        }

        /// A launcher's state with the build switched on, whatever the
        /// environment of the test says, remembering a pause in `marker`.
        fn enabled_at(marker: Option<PathBuf>) -> PreparedBuild {
            let mut prepared = PreparedBuild::remembering_at(marker);
            prepared.enabled = true;
            prepared.setup_check_skipped = false;
            prepared
        }

        fn enabled() -> PreparedBuild {
            enabled_at(None)
        }

        /// [`enabled`] once a look found no set.
        fn missing() -> PreparedBuild {
            let mut prepared = enabled();
            prepared.state = PreparedBuildState::Missing;
            prepared
        }

        fn poll_until(
            prepared: &mut PreparedBuild,
            what: &str,
            done: impl Fn(&PreparedBuild) -> bool,
        ) {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !done(prepared) {
                assert!(Instant::now() < deadline, "timed out waiting for {what}");
                prepared.poll();
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        fn release(set: &WarmSet) {
            std::fs::create_dir_all(set.dir()).unwrap();
            std::fs::write(set.dir().join("go"), b"").unwrap();
        }

        fn build_pid(set: &WarmSet) -> u32 {
            std::fs::read_to_string(set.dir().join("build.pid"))
                .unwrap()
                .trim()
                .parse()
                .unwrap()
        }

        fn gone_soon(pid: u32) -> bool {
            let deadline = Instant::now() + Duration::from_secs(10);
            while jackdaw_env::process::is_alive(pid) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            !jackdaw_env::process::is_alive(pid)
        }

        /// Build `set` on a thread of the test's own until its cargo is
        /// released, holding the set's lock meanwhile.
        fn hold_set(set: WarmSet) -> std::thread::JoinHandle<()> {
            std::thread::spawn(move || {
                let _ = set.build(
                    &fake_prepare,
                    &fake_cargo,
                    BuildLoad::Foreground,
                    &AtomicBool::new(false),
                    &mut |_| {},
                );
            })
        }

        fn wait_for_file(path: &Path) {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !path.exists() {
                assert!(
                    Instant::now() < deadline,
                    "{} never appeared",
                    path.display()
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        fn lifecycle_set() -> Result<WarmSet, String> {
            Ok(set_for("lifecycle"))
        }

        #[test]
        fn pause_resume_and_clear_move_the_state_and_remember_the_pause() {
            let _cleaned = Cleaned::new("lifecycle");
            let marker = marker_dir("lifecycle").join(PAUSED_FILE);
            let set = set_for("lifecycle");
            let mut prepared = PreparedBuild::remembering_at(Some(marker.clone()));
            assert!(!prepared.paused());
            assert!(
                !prepared.resume(tools(lifecycle_set)),
                "nothing is built before the set is looked at"
            );
            prepared.state = PreparedBuildState::Missing;

            assert!(prepared.resume(tools(lifecycle_set)));
            assert!(
                !prepared.resume(tools(lifecycle_set)),
                "a second build never starts"
            );
            poll_until(&mut prepared, "two units", |prepared| {
                prepared.progress().done == 2
            });
            assert_eq!(prepared.state(), &PreparedBuildState::Building);
            assert_eq!(prepared.progress().total, Some(3));

            assert!(prepared.pause());
            assert!(marker.exists(), "the pause is remembered");
            poll_until(&mut prepared, "the pause", |prepared| {
                prepared.job.is_none()
            });
            assert_eq!(prepared.state(), &PreparedBuildState::Paused);
            assert!(PreparedBuild::remembering_at(Some(marker.clone())).paused());
            assert!(!should_start(&prepared.conditions(true, true, false)));

            assert!(
                !prepared.retry(tools(lifecycle_set)),
                "only a failure is retried"
            );
            assert!(prepared.resume(tools(lifecycle_set)));
            assert!(!marker.exists(), "resuming forgets the pause");
            release(&set);
            poll_until(&mut prepared, "the finished build", |prepared| {
                matches!(prepared.state(), PreparedBuildState::Ready { .. })
            });
            assert!(
                !prepared.resume(tools(lifecycle_set)),
                "a ready build is not built again"
            );

            assert!(prepared.clear(tools(lifecycle_set)));
            poll_until(&mut prepared, "the removal", |prepared| {
                prepared.job.is_none()
            });
            assert_eq!(prepared.state(), &PreparedBuildState::Missing);
            assert!(prepared.paused(), "a removed build waits to be resumed");
            assert!(marker.exists());
            assert_eq!(prepared.notice(), None);
            assert!(!set.dir().exists());
        }

        fn automatic_set() -> Result<WarmSet, String> {
            Ok(set_for("automatic"))
        }

        #[test]
        fn the_launcher_starts_a_missing_build_once_the_checks_pass() {
            let _cleaned = Cleaned::new("automatic");
            let marker = marker_dir("automatic").join(PAUSED_FILE);
            let mut world = World::new();
            let mut prepared = enabled_at(Some(marker.clone()));
            assert!(prepared.look(tools(automatic_set)));
            poll_until(&mut prepared, "the first look", |prepared| {
                prepared.job.is_none()
            });
            assert_eq!(prepared.state(), &PreparedBuildState::Missing);
            world.insert_resource(prepared);
            world.insert_resource(tools(automatic_set));
            world.insert_resource(PreflightState::default());

            world.run_system_once(drive_prepared_build).unwrap();
            assert!(
                !world.resource::<PreparedBuild>().building(),
                "not before the checks have run"
            );
            world.resource_mut::<PreflightState>().results = vec![CheckResult {
                label: "Rust toolchain".into(),
                status: CheckStatus::Ok,
                detail: "rustc 1.100.1".into(),
                fix: None,
            }];
            world.run_system_once(drive_prepared_build).unwrap();
            assert!(world.resource::<PreparedBuild>().building());

            let mut prepared = world.remove_resource::<PreparedBuild>().unwrap();
            poll_until(&mut prepared, "two units", |prepared| {
                prepared.progress().done == 2
            });
            let pid = build_pid(&set_for("automatic"));
            world.insert_resource(prepared);
            stop_for_handoff(&mut world);
            let prepared = world.resource::<PreparedBuild>();
            assert_eq!(prepared.state(), &PreparedBuildState::Paused);
            assert!(!prepared.building());
            assert!(gone_soon(pid), "handing over stops cargo");
            assert!(!prepared.paused());
            assert!(!marker.exists(), "handing over remembers no pause");
            assert!(
                should_start(&prepared.conditions(true, true, false)),
                "the next launcher carries the build on"
            );
        }

        fn failing_set() -> Result<WarmSet, String> {
            Ok(set_for("failing"))
        }

        #[test]
        fn a_failure_is_shown_again_after_a_relaunch_and_not_rebuilt_by_itself() {
            let _cleaned = Cleaned::new("failing");
            let set = set_for("failing");
            std::fs::create_dir_all(set.dir()).unwrap();
            std::fs::write(set.dir().join("fail"), b"").unwrap();
            let mut prepared = missing();
            assert!(prepared.resume(tools(failing_set)));
            poll_until(&mut prepared, "the failure", |prepared| {
                prepared.job.is_none()
            });
            assert!(
                matches!(prepared.state(), PreparedBuildState::Failed { error, .. } if error.contains("linking failed")),
                "{:?}",
                prepared.state()
            );

            let mut relaunched = enabled();
            assert!(relaunched.look(tools(failing_set)));
            poll_until(&mut relaunched, "the look", |prepared| {
                prepared.job.is_none()
            });
            assert!(
                matches!(relaunched.state(), PreparedBuildState::Failed { error, log: Some(_) } if error.contains("linking failed")),
                "{:?}",
                relaunched.state()
            );
            assert!(!should_start(&relaunched.conditions(true, true, false)));
            assert!(
                !relaunched.resume(tools(failing_set)),
                "only Retry builds after a failure"
            );

            std::fs::remove_file(set.dir().join("fail")).unwrap();
            assert!(relaunched.retry(tools(failing_set)));
            release(&set);
            poll_until(&mut relaunched, "the retried build", |prepared| {
                matches!(prepared.state(), PreparedBuildState::Ready { .. })
            });
        }

        fn shared_set() -> Result<WarmSet, String> {
            Ok(set_for("shared"))
        }

        #[test]
        fn a_build_that_waited_takes_the_set_someone_else_finished() {
            let _cleaned = Cleaned::new("shared");
            let set = set_for("shared");
            let holder = hold_set(set.clone());
            wait_for_file(&set.dir().join("build.pid"));
            let mut prepared = missing();
            assert!(prepared.resume(tools(shared_set)));
            poll_until(&mut prepared, "the wait", |prepared| {
                prepared.state() == &PreparedBuildState::Waiting
            });
            release(&set);
            holder.join().unwrap();
            let first_pid = build_pid(&set);
            poll_until(&mut prepared, "the finished set", |prepared| {
                matches!(prepared.state(), PreparedBuildState::Ready { .. })
            });
            assert_eq!(
                build_pid(&set),
                first_pid,
                "cargo did not run again for a finished set"
            );
        }

        fn in_use_set() -> Result<WarmSet, String> {
            Ok(set_for("in-use"))
        }

        #[test]
        fn a_set_in_use_is_not_removed_and_nothing_is_paused() {
            let _cleaned = Cleaned::new("in-use");
            let marker = marker_dir("in-use").join(PAUSED_FILE);
            let set = set_for("in-use");
            let holder = hold_set(set.clone());
            wait_for_file(&set.dir().join("build.pid"));
            let mut prepared = PreparedBuild::remembering_at(Some(marker.clone()));
            assert!(prepared.clear(tools(in_use_set)));
            poll_until(&mut prepared, "the removal", |prepared| {
                prepared.job.is_none()
            });
            assert_eq!(
                prepared.notice(),
                Some("The prepared Bevy build is in use and was not removed.")
            );
            assert!(!prepared.paused());
            assert!(!marker.exists());
            assert!(set.dir().exists());
            release(&set);
            holder.join().unwrap();
        }

        fn closing_set() -> Result<WarmSet, String> {
            Ok(set_for("closing"))
        }

        #[test]
        fn closing_the_launcher_stops_cargo() {
            let _cleaned = Cleaned::new("closing");
            let mut prepared = missing();
            assert!(prepared.resume(tools(closing_set)));
            poll_until(&mut prepared, "two units", |prepared| {
                prepared.progress().done == 2
            });
            let pid = build_pid(&set_for("closing"));
            drop(prepared);
            assert!(gone_soon(pid), "closing stops cargo");
        }
    }
}
