//! Headless command implementations used by the public `jd` executable.
//!
//! This remains an internal library so the public executable and release
//! tooling share the bevy-light
//! [`jackdaw_project_build`] pipeline, so it stays small.
//!
//! Commands:
//!
//! ```text
//! build [--project <path>]   Build the project so a running editor
//!                            picks up new or changed components.
//! run   [--project <path>]   Build, then launch the game standalone.
//! setup                      Build the SDK into the cache (one-time).
//! doctor                     Report SDK build prerequisites.
//! warm [--status | --clear [--all]]
//!                            Prepare Bevy once for new projects.
//! ```

#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "jd is a user-facing terminal tool; stdout/stderr is its output channel"
)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use jackdaw_project_build::bootstrap::{self, SetupProgress};
use jackdaw_project_build::build_tools::CheckStatus;
use jackdaw_project_build::{
    BuildEvent, build_project_binary, build_project_dylib, sdk_paths, warm,
};
use jackdaw_schema::{read_schema, schema_path};

pub mod package;

/// Dispatch the bevy-light subset of a `jd` invocation.
pub fn run_args(args: &[String]) -> ExitCode {
    match args.first().map(String::as_str) {
        Some("build") => cmd_build(&args[1..]),
        Some("run") => cmd_run(&args[1..]),
        Some("setup") => cmd_setup(),
        Some("doctor") => cmd_doctor(&args[1..]),
        Some("--version" | "-V" | "version") => {
            println!(
                "jd {} (targets bevy {})",
                jackdaw_project_build::build_name(),
                jackdaw_project_build::bevy_description()
            );
            ExitCode::SUCCESS
        }
        // Help and unknown commands belong to the `jd` executable,
        // which owns the real command list. A second usage string here
        // listed neither `new` nor `import`, and the fallthrough made it
        // the one users saw after a typo.
        other => {
            eprintln!(
                "jd: `{}` is not one of this library's commands; run `jd --help`",
                other.unwrap_or_default()
            );
            ExitCode::FAILURE
        }
    }
}

/// `jd warm [--status | --clear [--all]]`: build or resume the prepared Bevy
/// build that new projects are filled from, report on every set, or remove
/// sets. `prepare` scaffolds and pins the project it compiles.
pub fn run_warm(args: &[String], prepare: &dyn Fn(&Path) -> Result<(), String>) -> ExitCode {
    let set = match warm::WarmSet::current() {
        Ok(set) => set,
        Err(error) => {
            eprintln!("jd warm: {error}");
            return ExitCode::FAILURE;
        }
    };
    let cargo = || jackdaw_env::user_toolchain_command("cargo");
    run_warm_with(
        args,
        &set,
        prepare,
        &cargo,
        jackdaw_env::process::interrupt_flag(),
    )
}

/// [`run_warm`] for `set`, building with the cargo `cargo` returns and
/// stopping once `cancel` is set.
fn run_warm_with(
    args: &[String],
    set: &warm::WarmSet,
    prepare: &dyn Fn(&Path) -> Result<(), String>,
    cargo: &dyn Fn() -> std::process::Command,
    cancel: &std::sync::atomic::AtomicBool,
) -> ExitCode {
    if args.iter().any(|arg| arg == "--status") {
        print_warm_status(set);
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|arg| arg == "--clear") {
        return clear_warm(set, args.iter().any(|arg| arg == "--all"));
    }
    cmd_warm_build(set, prepare, cargo, cancel)
}

fn print_warm_status(set: &warm::WarmSet) {
    println!("jd warm: {}", set.status().describe());
    let sets = warm::list_sets(set.root(), set.key());
    if sets.is_empty() {
        println!("  run `jd warm` to make it");
        return;
    }
    println!("  sets in {}:", set.root().display());
    for info in sets {
        let state = match (info.complete, &info.unusable) {
            (true, Some(reason)) => format!("unusable ({reason})"),
            (true, None) => "complete".to_string(),
            (false, _) => "not finished".to_string(),
        };
        println!(
            "  {} {}: editor {}, {}, {}, {}",
            if info.current { "*" } else { "-" },
            info.dir.file_name().unwrap_or_default().to_string_lossy(),
            info.key.editor,
            info.key.compiler(),
            warm::human_bytes(info.size),
            state
        );
    }
    println!(
        "  * is the set this editor and compiler use; `jd warm --clear --all` removes every set"
    );
}

fn clear_warm(set: &warm::WarmSet, all: bool) -> ExitCode {
    let sets = warm::list_sets(set.root(), set.key());
    let size: u64 = sets
        .iter()
        .filter(|info| all || info.current)
        .map(|info| info.size)
        .sum();
    let cleared = if all {
        warm::clear_all(set.root()).map(|removed| removed.len())
    } else {
        set.clear()
            .map(|()| usize::from(sets.iter().any(|info| info.current)))
    };
    match cleared {
        Ok(0) => {
            println!("jd warm: there was no prepared Bevy build to remove");
            ExitCode::SUCCESS
        }
        Ok(count) => {
            println!(
                "jd warm: removed {count} prepared Bevy build{} ({})",
                if count == 1 { "" } else { "s" },
                warm::human_bytes(size)
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("jd warm: {error}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_warm_build(
    set: &warm::WarmSet,
    prepare: &dyn Fn(&Path) -> Result<(), String>,
    cargo: &dyn Fn() -> std::process::Command,
    cancel: &std::sync::atomic::AtomicBool,
) -> ExitCode {
    match set.status() {
        warm::WarmStatus::Ready => {
            println!("jd warm: {}", warm::WarmStatus::Ready.describe());
            return ExitCode::SUCCESS;
        }
        status @ warm::WarmStatus::Unusable(_) => {
            eprintln!("jd warm: {}", status.describe());
            return ExitCode::FAILURE;
        }
        warm::WarmStatus::Missing
        | warm::WarmStatus::Building
        | warm::WarmStatus::Failed(_)
        | warm::WarmStatus::Stale(_) => {}
    }
    println!(
        "jd warm: preparing Bevy once for this editor and compiler; new projects then compile \
         only their own code. This usually takes 10 to 15 minutes."
    );
    println!("  log: {}", set.log_path().display());
    let started = std::time::Instant::now();
    let mut total = None;
    let mut printing_error = false;
    let mut report = |event: SetupProgress| match event {
        SetupProgress::Phase(phase) => println!("jd warm: {phase}"),
        SetupProgress::Total(units) => total = Some(units),
        SetupProgress::Compiled { done, .. } => {
            if done % 25 == 0 {
                match total {
                    Some(total) => println!("  {done} of about {total} units"),
                    None => println!("  {done} units"),
                }
            }
        }
        SetupProgress::Log(line) => {
            if line.starts_with("error") {
                printing_error = true;
            } else if line.starts_with("warning") {
                printing_error = false;
            }
            if printing_error {
                eprintln!("{line}");
            }
        }
    };
    let result = set.build(
        prepare,
        cargo,
        jackdaw_project_build::BuildLoad::Background,
        cancel,
        &mut report,
    );
    match result {
        Ok(built) => {
            for removed in &built.removed {
                println!(
                    "jd warm: removed {}, made with another compiler",
                    removed.display()
                );
            }
            println!(
                "jd warm: done in {:.0} s, {} at {}",
                started.elapsed().as_secs_f64(),
                warm::human_bytes(set.size()),
                set.dir().display()
            );
            ExitCode::SUCCESS
        }
        Err(warm::WarmBuildError::Cancelled) => {
            eprintln!("jd warm: stopped; run `jd warm` again to carry on where it left off");
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("jd warm: {error}");
            eprintln!(
                "  the whole cargo output is in {}",
                set.log_path().display()
            );
            ExitCode::FAILURE
        }
    }
}

/// `jd setup`: build the SDK into `~/.jackdaw/sdk/...` so builds
/// work without a jackdaw source checkout. Requires a binary built with
/// the `embed-recipe` feature (packaged releases).
fn cmd_setup() -> ExitCode {
    if bootstrap::needs_setup() {
        println!(
            "jd setup: building the extension SDK once; this usually takes {}",
            bootstrap::SDK_BUILD_ESTIMATE
        );
    }
    // Print phase headers; cargo's own progress is echoed to the terminal,
    // so per-crate events are left for the editor's bar.
    let report = |event: SetupProgress| {
        if let SetupProgress::Phase(phase) = event {
            println!("jd setup: {phase}");
        }
    };
    match bootstrap::ensure_sdk(report) {
        Ok(cache) => {
            println!("jd setup: SDK ready at {}", cache.display());
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("jd setup: {err}");
            ExitCode::FAILURE
        }
    }
}

/// How `jd doctor` grades the SDK.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SdkGrade {
    Ok,
    /// Missing or unusable, which matters only to an extension.
    Info,
    Fail,
}

fn grade_sdk(usable: bool, project_is_extension: bool) -> SdkGrade {
    match (usable, project_is_extension) {
        (true, _) => SdkGrade::Ok,
        (false, false) => SdkGrade::Info,
        (false, true) => SdkGrade::Fail,
    }
}

/// Report which of the three install paths supplied the SDK, and
/// whether it is usable. Only editor extensions build against it, so a
/// missing or broken one fails the report only for an extension project.
fn report_sdk(project_is_extension: bool) -> bool {
    let sdk = resolve_sdk(dev_workspace().as_deref());
    let problems = sdk.problems();
    let usable = problems.is_empty() && sdk.manifest.is_file();
    let grade = grade_sdk(usable, project_is_extension);
    let tag = match grade {
        SdkGrade::Ok => "[ ok ]",
        SdkGrade::Info => "[info]",
        SdkGrade::Fail => "[fail]",
    };
    if usable {
        println!(
            "  {tag} SDK: {} ({})",
            sdk.origin.describe(),
            sdk.dylib.display()
        );
    } else if problems.is_empty() {
        let scope = if project_is_extension {
            "this extension builds against it"
        } else {
            "only editor extensions need it"
        };
        println!("  {tag} SDK: not built; {scope}");
        println!(
            "         build it with: jd setup (usually {})",
            bootstrap::SDK_BUILD_ESTIMATE
        );
    } else {
        println!(
            "  {tag} SDK: {} at {} is not usable",
            sdk.origin.describe(),
            sdk.dylib.display()
        );
        for problem in problems {
            println!("         {problem}");
        }
        println!("         fix: {}", jackdaw_project_build::sdk_remedy(&sdk));
    }
    grade != SdkGrade::Fail
}

/// `jd doctor [--project <path>]`: report the tools an SDK build needs,
/// so a prerequisite gap is visible before a long compile rather than
/// after, followed by the state of a project when one is in scope. The
/// single "why is my project not working" command.
fn cmd_doctor(args: &[String]) -> ExitCode {
    let mut ok = true;

    println!("environment");
    for check in &bootstrap::check_prerequisites() {
        let tag = match check.status {
            CheckStatus::Ok => "[ ok ]",
            CheckStatus::Warn => "[warn]",
            CheckStatus::Fail => "[fail]",
        };
        ok &= check.status != CheckStatus::Fail;
        println!("  {tag} {}: {}", check.name, check.detail);
        if let Some(fix) = &check.fix {
            println!("         fix: {fix}");
        }
    }

    // A project is in scope when asked for explicitly, or when the
    // working directory is one. Running `jd doctor` anywhere else stays
    // a pure environment report.
    let requested = parse_project_arg(args);
    let explicit = requested.is_some();
    let root = requested
        .or_else(|| std::env::current_dir().ok())
        .and_then(|dir| dunce::canonicalize(dir).ok())
        .filter(|dir| explicit || dir.join("Cargo.toml").is_file());
    // The SDK belongs in the environment section, not the project one:
    // it is a property of the install and the same for every project.
    // Whether its absence is a failure depends on the project in scope.
    ok &= report_sdk(root.as_deref().is_some_and(bootstrap::project_needs_sdk));
    match root {
        Some(root) => {
            println!("\nproject: {}", root.display());
            ok &= report_project(&root);
        }
        // Say so, rather than leaving "all checks passed" to imply the
        // project was inspected and found healthy.
        None => println!(
            "\nproject: none here. Run this inside a project, or pass --project <path>, to \
             check one."
        ),
    }

    if ok {
        println!("\njd doctor: all checks passed");
        ExitCode::SUCCESS
    } else {
        eprintln!("\njd doctor: some checks failed (see above)");
        ExitCode::FAILURE
    }
}

/// Report whether a project is set up, what jackdaw resolved from it,
/// and whether its extracted type schema is current. Returns whether
/// everything that would block a build is in place.
fn report_project(root: &Path) -> bool {
    use jackdaw_project_build::project_manifest::{self, PinStatus};

    let mut ok = true;
    let pass = |detail: String| println!("  [ ok ] {detail}");

    if !root.join("Cargo.toml").is_file() {
        println!("  [fail] no Cargo.toml here");
        println!("         fix: run `jd new <name>` to create a project");
        return false;
    }

    let manifest = match project_manifest::ProjectManifest::read_checked(root) {
        Ok(manifest) if !project_manifest::ProjectManifest::exists(root) => {
            ok = false;
            println!("  [fail] jackdaw.toml: missing, this project is not set up yet");
            println!("         fix: jd import --apply {}", root.display());
            manifest
        }
        Ok(manifest) => {
            pass("jackdaw.toml: present".to_string());
            manifest
        }
        Err(detail) => {
            // A file that does not parse reads downstream as "no
            // overrides set", so without this the user gets a healthy
            // report while their plugin and package keys are ignored.
            ok = false;
            println!("  [fail] jackdaw.toml: does not parse: {detail}");
            println!("         fix: correct the file, or delete it and run `jd import --apply`");
            project_manifest::ProjectManifest::default()
        }
    };

    let package = jackdaw_project_build::cargo_meta::resolve_project_package(
        root,
        manifest.package.as_deref(),
    );
    match &package {
        Ok(package) => {
            pass(format!(
                "package: {} (crate `{}`)",
                package.name, package.crate_name
            ));
            if package.has_lib {
                pass("library target: present".to_string());
            } else {
                ok = false;
                println!("  [fail] library target: missing");
                println!(
                    "         fix: the editor only sees components in a library; \
                     run `jd import --apply` to add one"
                );
            }
            let extension = jackdaw_project_build::detect::detect_extension(&package.dir);
            // Check any configured plugin against what the crate really
            // declares. Echoing the key back would certify a name that
            // only fails later in doctor re-runs or setup notes.
            let found = jackdaw_project_build::detect::plugin_paths(&package.dir);
            let configured = manifest.plugin.as_deref();
            // A candidate not reachable from the crate root is not a
            // usable plugin name, so requiring a `crate_path` here keeps
            // doctor from blessing a key that cannot be referenced.
            let resolved = configured.and_then(|name| {
                found.iter().find(|candidate| {
                    candidate.crate_path.is_some()
                        && (candidate.type_name == name
                            || candidate.crate_path.as_deref() == Some(name))
                })
            });
            let detected =
                jackdaw_project_build::detect::detect_plugin(&package.dir, &package.crate_name)
                    .and_then(|path| path.split_once("::").map(|(_, name)| name.to_string()));
            if extension.is_none() {
                ok &= report_runtime_wiring(root, &package.dir);
            }
            match (&extension, configured, &resolved) {
                (Some((_, name)), ..) => pass(format!("editor extension: {name}")),
                (None, Some(name), None) => {
                    ok = false;
                    let unreachable = found.iter().any(|candidate| {
                        candidate.type_name == name && candidate.crate_path.is_none()
                    });
                    if unreachable {
                        println!(
                            "  [fail] game plugin: `{name}` is declared but not reachable from \
                             outside the crate"
                        );
                        println!(
                            "         fix: make its module `pub mod`, or re-export it from \
                             lib.rs with `pub use`"
                        );
                    } else {
                        println!(
                            "  [fail] game plugin: jackdaw.toml names `{name}`, which {} does \
                             not declare",
                            package.crate_name
                        );
                        let usable: Vec<&str> = found
                            .iter()
                            .filter(|candidate| candidate.crate_path.is_some())
                            .map(|candidate| candidate.type_name.as_str())
                            .collect();
                        if usable.is_empty() {
                            println!(
                                "         fix: this crate declares no reachable \
                                 `impl Plugin for ...`; add one, or remove the `plugin` key"
                            );
                        } else {
                            println!(
                                "         fix: set `plugin` to one of {}, or remove the key",
                                usable.join(", ")
                            );
                        }
                    }
                }
                (None, Some(_), Some(candidate)) => {
                    pass(format!("game plugin: {}", candidate.type_name));
                }
                (None, None, _) => match detected {
                    Some(name) => pass(format!("game plugin: {name}")),
                    None => println!(
                        "  [warn] game plugin: none declared; the editor still reads this \
                         crate's components. Play launches your cargo binary, so add a Bevy \
                         Plugin in the library and wire it from `main.rs` when you want \
                         gameplay under Play"
                    ),
                },
            }
        }
        Err(error) => {
            ok = false;
            println!("  [fail] package: {error}");
        }
    }

    match project_manifest::compare_project(root, &manifest) {
        PinStatus::Match => pass(format!(
            "versions: jackdaw {} / bevy {}",
            jackdaw_project_build::VERSION,
            jackdaw_project_build::BEVY_VERSION
        )),
        PinStatus::Unpinned => println!(
            "  [warn] versions: this project records none; it will be pinned on the next setup"
        ),
        PinStatus::JackdawDiffers { pinned, running } => println!(
            "  [warn] versions: set up with jackdaw {pinned}, running {running} (same bevy, so \
             builds still work)"
        ),
        PinStatus::BevyDiffers { pinned, running } => {
            ok = false;
            println!("  [fail] versions: set up for bevy {pinned}, this jackdaw targets {running}");
            println!(
                "         fix: install the jackdaw release for bevy {pinned}, or migrate the \
                 project to bevy {running}"
            );
        }
    }

    let jackdaw_dir = root.join(".jackdaw");
    match read_schema(&jackdaw_dir) {
        Some(schema) => pass(format!(
            "project types: {} components known ({})",
            schema.components.len(),
            schema_path(&jackdaw_dir).display()
        )),
        None => println!(
            "  [warn] project types: not built yet; run `jd build` so the editor sees your \
             components"
        ),
    }

    // A project whose requirements cannot resolve never reaches a
    // compiler, so every other check above can pass while nothing
    // builds. This is the one check that exercises the manifest a
    // scaffold or import actually produced.
    match jackdaw_project_build::cargo_meta::resolve_dependencies(root) {
        Ok(()) => pass("dependencies: resolve".to_string()),
        Err(detail) => {
            ok = false;
            println!("  [fail] dependencies: {detail}");
            // Which jackdaw wrote the manifest decides what its jackdaw
            // dependency can be reached through at all, and a project set
            // up by an unreleased build names something no registry has.
            // Nothing in the manifest says so, so say it here.
            if let Some(note) =
                jackdaw_project_build::build_source::build_source().resolution_note()
            {
                println!("         note: {note}");
            }
            println!(
                "         fix: check the versions in Cargo.toml; `cargo update` refreshes the \
                 index if a release is newer than your cached copy"
            );
        }
    }

    ok
}

/// Report the four pieces of runtime wiring component discovery and Play
/// depend on. Returns whether nothing that blocks them is missing.
fn report_runtime_wiring(root: &Path, package_dir: &Path) -> bool {
    use jackdaw_project_build::runtime_wiring::{RuntimeDependency, RuntimeWiring};

    let wiring = RuntimeWiring::inspect(package_dir);
    let import_fix = format!("jd import --apply {}", root.display());
    let fail = |problem: &str, fix: &str| {
        println!("  [fail] {problem}");
        println!("         fix: {fix}");
    };
    let mut ok = true;
    match wiring.dependency {
        RuntimeDependency::Plain => println!("  [ ok ] runtime dependency: jackdaw_runtime"),
        RuntimeDependency::Missing => {
            ok = false;
            fail(
                "runtime dependency: Cargo.toml does not depend on jackdaw_runtime, so the \
                 editor cannot read this game's components",
                &import_fix,
            );
        }
        RuntimeDependency::Unsupported(form) => {
            ok = false;
            fail(
                &format!(
                    "runtime dependency: jackdaw_runtime is declared as {form}, so a default \
                     build may not link it"
                ),
                "make it a plain [dependencies] entry, then run `jd import --apply`",
            );
        }
    }
    if let Some(line) = pie_report(&wiring) {
        println!("  [ ok ] {line}");
    } else {
        ok = false;
        let (problem, fix) = pie_problem(&wiring, &import_fix);
        fail(&problem, &fix);
    }
    match shipping_warning(&wiring) {
        Some(warning) => println!("  [warn] {warning}"),
        None if wiring.pie_via_feature => println!(
            "  [ ok ] builds to ship: `cargo build --release --no-default-features` leaves \
             Play's connection out"
        ),
        None => {}
    }
    if let Some(warning) = windows_linking_warning(&wiring, std::env::consts::OS) {
        println!("  [warn] {warning}");
    }
    for removed in removed_feature_problems(root, package_dir) {
        ok = false;
        fail(&removed.problem, &removed.fix);
        if let Some(note) = removed.note {
            println!("         note: {note}");
        }
    }
    if wiring.plugin {
        println!("  [ ok ] runtime plugin: JackdawPlugin added");
    } else {
        ok = false;
        fail(
            "runtime plugin: nothing adds JackdawPlugin, so component discovery and Play time out",
            &import_fix,
        );
    }
    if wiring.windowless {
        println!("  [ ok ] embedded Play: DefaultPlugins pass through maybe_windowless");
    } else if !wiring.has_main {
        println!(
            "  [warn] embedded Play: not checked, no src/main.rs in this package; pass \
             DefaultPlugins through jackdaw_runtime::maybe_windowless where the game builds its App"
        );
    } else {
        ok = false;
        fail(
            "embedded Play: main.rs does not pass DefaultPlugins through maybe_windowless, so \
             Play cannot show the game in the editor",
            &import_fix,
        );
    }
    ok
}

/// What `jd doctor` reports for a game whose dependency enables `pie`, or
/// whose own feature such as `dev` does. `None` when neither does.
fn pie_report(
    wiring: &jackdaw_project_build::runtime_wiring::RuntimeWiring,
) -> Option<&'static str> {
    if wiring.pie_feature {
        Some("runtime feature: pie enabled")
    } else if wiring.pie_via_feature {
        Some("runtime feature: pie enabled by the game's own features")
    } else {
        None
    }
}

/// Why `jd doctor` fails a game without `pie`, and the fix.
fn pie_problem(
    wiring: &jackdaw_project_build::runtime_wiring::RuntimeWiring,
    import_fix: &str,
) -> (String, String) {
    match &wiring.pie_off_by_default {
        Some(feature) => (
            format!(
                "runtime feature: only the feature `{feature}` turns on `pie`, and the editor \
                 builds the game with its default features, so Play cannot reach the game"
            ),
            format!("add \"{feature}\" to `default` under [features] in Cargo.toml"),
        ),
        None => (
            "runtime feature: jackdaw_runtime is missing the `pie` feature, so Play cannot \
             reach the game"
                .to_string(),
            import_fix.to_string(),
        ),
    }
}

/// The warning for a game whose `jackdaw_runtime` dependency lists `pie`
/// itself, which a build to ship cannot leave out.
fn shipping_warning(
    wiring: &jackdaw_project_build::runtime_wiring::RuntimeWiring,
) -> Option<&'static str> {
    wiring.pie_feature.then_some(
        "builds to ship: jackdaw_runtime lists `pie` itself, so `cargo build --release \
         --no-default-features` still compiles in Play's connection; move it into a default \
         `dev` feature as \"jackdaw_runtime/pie\"",
    )
}

/// The warning for a game on `os` whose default features link Bevy as a
/// shared library, which does not link on Windows without extra settings.
fn windows_linking_warning(
    wiring: &jackdaw_project_build::runtime_wiring::RuntimeWiring,
    os: &str,
) -> Option<String> {
    let feature = wiring.dynamic_linking_by_default.as_ref()?;
    (os == "windows").then(|| {
        format!(
            "dynamic linking: the feature `{feature}` links Bevy as a shared library, which on \
             Windows fails to link with LNK1189 (more than 65535 exported symbols); remove \
             \"bevy/dynamic_linking\" from `{feature}` under [features] in Cargo.toml"
        )
    })
}

/// A failed project check, with the command that fixes it.
struct Problem {
    problem: String,
    fix: String,
    note: Option<String>,
}

/// The `jackdaw_runtime` features the game asks for that no longer exist.
/// Upgrading drops them and records the module that replaced each.
fn removed_feature_problems(root: &Path, package_dir: &Path) -> Vec<Problem> {
    use jackdaw_project_build::modules::{GameDependencies, ModuleCatalog};
    use jackdaw_project_build::project_manifest::ProjectManifest;

    let game = GameDependencies::read(package_dir, root);
    let command = if ProjectManifest::exists(root) {
        "upgrade"
    } else {
        "import"
    };
    ModuleCatalog::builtin()
        .removed_runtime_features(&game)
        .into_iter()
        .map(|(feature, module)| Problem {
            problem: format!(
                "runtime feature: jackdaw_runtime no longer has `{feature}`, so the game does not \
                 build; the {} module replaces it",
                module.name
            ),
            fix: format!("jd {command} --apply {}", root.display()),
            note: module.unavailable.as_ref().map(|reason| {
                format!(
                    "{} is not compatible with this editor line yet: {reason}",
                    module.name
                )
            }),
        })
        .collect()
}

/// `jd build [--project <path>]`: run the same pipeline the editor runs.
/// A game persists `.jackdaw/schema.json`, which a running editor watches
/// and reloads; a project that is only an extension builds its library
/// against the SDK for `jd extension pack`. Defaults to the current
/// directory.
fn cmd_build(args: &[String]) -> ExitCode {
    let root = match resolve_root(args) {
        Ok(root) => root,
        Err(code) => return code,
    };
    match build_project(&root, SchemaNeed::Required) {
        Ok(_) => ExitCode::SUCCESS,
        Err(code) => code,
    }
}

/// `jd run [--project <path>]`: build the game (refreshing the schema a
/// running editor reloads), then launch the binary that build produced,
/// the way the editor's Play does. A build failure aborts before running.
fn cmd_run(args: &[String]) -> ExitCode {
    let root = match resolve_root(args) {
        Ok(root) => root,
        Err(code) => return code,
    };
    let binary = match build_project(&root, SchemaNeed::Optional) {
        Ok(Some(binary)) => binary,
        Ok(None) => {
            eprintln!(
                "jackdaw run: {} is an editor extension with no game to run",
                root.display()
            );
            return ExitCode::FAILURE;
        }
        Err(code) => return code,
    };
    println!("jackdaw run: launching {}", root.display());
    let mut command = jackdaw_project_build::game_command(&binary, &root.join(".jackdaw"));
    match command
        .current_dir(&root)
        .env("BEVY_ASSET_ROOT", &root)
        .status()
    {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(status) => ExitCode::from(u8::try_from(status.code().unwrap_or(1)).unwrap_or(1)),
        Err(err) => {
            eprintln!("jackdaw run: failed to launch the game: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Resolve and canonicalize the target project directory from
/// `--project`/`-p` or a bare path, defaulting to the current directory.
fn resolve_root(args: &[String]) -> Result<PathBuf, ExitCode> {
    let root =
        parse_project_arg(args).unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    dunce::canonicalize(&root).map_err(|err| {
        eprintln!("jd: cannot resolve project path {}: {err}", root.display());
        ExitCode::FAILURE
    })
}

/// Whether a build that produced a binary but no schema counts as a failure.
#[derive(Clone, Copy)]
enum SchemaNeed {
    Required,
    Optional,
}

/// Build the project at `root`: a game as its own binary, with its schema
/// persisted when the game reports one, a project that is only an extension
/// against the SDK. Returns the game's binary, or `None` for an extension.
fn build_project(root: &Path, schema: SchemaNeed) -> Result<Option<PathBuf>, ExitCode> {
    let spec = match jackdaw_project_build::shim_spec_for_project(root) {
        Ok(spec) => spec,
        Err(error) => {
            eprintln!("jackdaw build: {error}");
            return Err(ExitCode::FAILURE);
        }
    };

    let jackdaw_dir = root.join(".jackdaw");
    if bootstrap::project_needs_sdk(root) {
        return match build_extension(root, &spec, &jackdaw_dir) {
            ExitCode::SUCCESS => Ok(None),
            code => Err(code),
        };
    }

    println!("jackdaw build: building {}", root.display());
    // Both accounts of the build reach the reporter: rustc's diagnostics
    // parsed out of the JSON stream, and cargo's own stderr on a failure.
    let mut report = |event: BuildEvent| {
        if let BuildEvent::Log(line) | BuildEvent::WaitingForBuildLock(line) = event {
            eprintln!("{line}");
        }
    };
    match build_project_binary(&spec, &jackdaw_dir, &mut report) {
        Ok(build) => {
            let Some(reported) = &build.schema else {
                return match schema {
                    SchemaNeed::Required => {
                        eprintln!(
                            "jackdaw build: failed: the game was built at {} but did not report its types",
                            build.binary.display()
                        );
                        Err(ExitCode::FAILURE)
                    }
                    SchemaNeed::Optional => Ok(Some(build.binary)),
                };
            };
            let components = reported.components.len();
            println!(
                "jackdaw build: ok ({components} components); binary at {}, schema at {}",
                build.binary.display(),
                schema_path(&jackdaw_dir).display()
            );
            Ok(Some(build.binary))
        }
        Err(err) => {
            eprintln!("jackdaw build: failed: {err}");
            Err(ExitCode::FAILURE)
        }
    }
}

/// Build an extension's library against the SDK, building the SDK first
/// when this install has not yet.
fn build_extension(
    root: &Path,
    spec: &jackdaw_project_build::shim::ShimSpec,
    jackdaw_dir: &Path,
) -> ExitCode {
    if bootstrap::needs_setup() {
        println!(
            "jackdaw build: building the extension SDK first; this usually takes {}",
            bootstrap::SDK_BUILD_ESTIMATE
        );
        let report = |event: SetupProgress| {
            if let SetupProgress::Phase(phase) = event {
                println!("jackdaw build: {phase}");
            }
        };
        if let Err(err) = bootstrap::ensure_sdk(report) {
            eprintln!("jackdaw build: SDK setup failed: {err}");
            return ExitCode::FAILURE;
        }
    }
    let dev_workspace = dev_workspace();
    let sdk = resolve_sdk(dev_workspace.as_deref());

    println!("jackdaw build: building extension {}", root.display());
    let mut report = |event: BuildEvent| {
        if let BuildEvent::Log(line) = event {
            eprintln!("{line}");
        }
    };
    match build_project_dylib(
        spec,
        jackdaw_dir,
        &sdk,
        dev_workspace.as_deref(),
        &mut report,
    ) {
        Ok(build) => {
            println!(
                "jackdaw build: ok; extension library at {}",
                build.dylib.display()
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("jackdaw build: failed: {err}");
            ExitCode::FAILURE
        }
    }
}

/// The jackdaw workspace this CLI was built from, two levels up from
/// the crate. Present in a dev checkout (even after `cargo install`,
/// the baked path still points at the real source tree); absent on a
/// machine that only has a packaged install.
fn dev_workspace() -> Option<PathBuf> {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .map(PathBuf::from)
        .filter(|p| p.exists())
}

/// Resolve the SDK the build pipeline needs.
///
/// The ordinary resolution runs first, so `jd doctor` reports the SDK
/// the editor would actually use. Taking the workspace scan first
/// instead made the two disagree: the scan has no view of whether a
/// checkout's SDK is current, so `doctor` would report one SDK as fine
/// while the editor built against another.
///
/// The scan remains as a fallback, for an installed `jd` on `PATH`
/// whose own directory holds nothing: the exe-relative default cannot
/// find a checkout it does not live in.
fn resolve_sdk(dev_workspace: Option<&Path>) -> sdk_paths::SdkPaths {
    let computed = sdk_paths::SdkPaths::compute();
    if computed.dylib_exists() {
        return computed;
    }
    if let Some(workspace) = dev_workspace
        && let Some(sdk) = sdk_paths::SdkPaths::for_workspace_detect(workspace)
    {
        return sdk;
    }
    computed
}

fn parse_project_arg(args: &[String]) -> Option<PathBuf> {
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--project" | "-p" => return it.next().map(PathBuf::from),
            other if !other.starts_with('-') => return Some(PathBuf::from(other)),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{
        SdkGrade, grade_sdk, pie_problem, pie_report, removed_feature_problems, shipping_warning,
        windows_linking_warning,
    };
    use jackdaw_project_build::runtime_wiring::RuntimeWiring;

    #[cfg(unix)]
    mod warm_command {
        use std::path::Path;
        use std::process::{Command, ExitCode};
        use std::sync::atomic::AtomicBool;

        use jackdaw_project_build::warm::{WarmKey, WarmSet, WarmStatus, list_sets};

        const FAKE_CARGO: &str = r#"
case "$1" in
locate-project)
  echo "$PWD/Cargo.toml" ;;
build)
  mkdir -p target/debug/build/serde/0f1a/fingerprint
  if [ -f fail ]; then echo "error: boom" >&2; exit 101; fi
  echo '{"reason":"compiler-artifact","target":{"name":"serde"},"fresh":false}' ;;
esac
"#;

        fn fake_cargo() -> Command {
            let mut command = Command::new("sh");
            command.args(["-c", FAKE_CARGO, "sh"]);
            command
        }

        fn prepare(dir: &Path) -> Result<(), String> {
            std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
            std::fs::write(
                dir.join("Cargo.toml"),
                "[package]\nname = \"prepared-bevy\"\n",
            )
            .map_err(|error| error.to_string())
        }

        fn key(rustc: &str) -> WarmKey {
            WarmKey {
                editor: "0.21".to_string(),
                bevy: "3bd7fa05".to_string(),
                rustc: rustc.to_string(),
                cargo: "cargo 1.100.0".to_string(),
                target: "x86_64-unknown-linux-gnu".to_string(),
            }
        }

        fn run(args: &[&str], set: &WarmSet) -> ExitCode {
            let args: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
            super::super::run_warm_with(&args, set, &prepare, &fake_cargo, &AtomicBool::new(false))
        }

        #[test]
        fn jd_warm_builds_reports_and_clears_its_sets() {
            let root =
                std::env::temp_dir().join(format!("jackdaw_cli_warm_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let set = WarmSet::new(&root, key("rustc 1.100.1"));
            let other = WarmSet::new(&root, key("rustc 1.99.0"));

            assert_eq!(run(&[], &other), ExitCode::SUCCESS);
            assert_eq!(run(&[], &set), ExitCode::SUCCESS);
            assert_eq!(set.status(), WarmStatus::Ready);
            assert!(
                !other.dir().exists(),
                "a set for another compiler goes once this one is ready"
            );
            assert_eq!(run(&["--status"], &set), ExitCode::SUCCESS);

            let older_editor = WarmSet::new(
                &root,
                WarmKey {
                    editor: "0.20".to_string(),
                    ..key("rustc 1.100.1")
                },
            );
            assert_eq!(run(&[], &older_editor), ExitCode::SUCCESS);
            assert!(
                set.dir().exists(),
                "another editor's build leaves this set alone"
            );
            assert_eq!(run(&["--clear"], &set), ExitCode::SUCCESS);
            assert!(!set.dir().exists());
            assert_eq!(list_sets(&root, set.key()).len(), 1);
            assert_eq!(run(&["--clear", "--all"], &set), ExitCode::SUCCESS);
            assert!(list_sets(&root, set.key()).is_empty());

            std::fs::create_dir_all(set.project_dir()).unwrap();
            prepare(&set.project_dir()).unwrap();
            std::fs::write(set.project_dir().join("fail"), "").unwrap();
            assert_eq!(run(&[], &set), ExitCode::FAILURE);
            assert!(matches!(set.status(), WarmStatus::Failed(_)));
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    fn game_with_runtime(name: &str, features: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("jackdaw_cli_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("Cargo.toml"),
            format!(
                "[package]\nname = \"g\"\nversion = \"0.1.0\"\n\n[dependencies]\n\
                 jackdaw_runtime = {{ version = \"0.19\", features = [{features}] }}\n"
            ),
        )
        .unwrap();
        root
    }

    #[test]
    fn a_removed_runtime_feature_fails_with_the_upgrade_that_drops_it() {
        let root = game_with_runtime("removed-feature", "\"physics\", \"pie\"");
        std::fs::write(root.join("jackdaw.toml"), "").unwrap();
        let problems = removed_feature_problems(&root, &root);
        assert_eq!(problems.len(), 1);
        assert!(problems[0].problem.contains("`physics`"));
        assert!(problems[0].problem.contains("Physics module"));
        assert_eq!(
            problems[0].fix,
            format!("jd upgrade --apply {}", root.display())
        );
        assert!(problems[0].note.is_some());
    }

    #[test]
    fn a_removed_runtime_feature_in_a_project_not_set_up_is_fixed_by_import() {
        let root = game_with_runtime("removed-feature-unset", "\"physics\"");
        let problems = removed_feature_problems(&root, &root);
        assert_eq!(
            problems[0].fix,
            format!("jd import --apply {}", root.display())
        );
    }

    #[test]
    fn current_runtime_features_are_no_problem() {
        let root = game_with_runtime("current-features", "\"navmesh\", \"pie\"");
        assert!(removed_feature_problems(&root, &root).is_empty());
    }

    #[test]
    fn pie_on_the_dependency_or_through_a_dev_feature_both_pass() {
        let on_dependency = RuntimeWiring {
            pie_feature: true,
            ..RuntimeWiring::default()
        };
        let through_dev = RuntimeWiring {
            pie_via_feature: true,
            ..RuntimeWiring::default()
        };
        assert!(pie_report(&on_dependency).is_some());
        assert!(pie_report(&through_dev).is_some());
        assert_eq!(pie_report(&RuntimeWiring::default()), None);
        assert!(shipping_warning(&on_dependency).is_some());
        assert_eq!(shipping_warning(&through_dev), None);
    }

    #[test]
    fn pie_only_in_a_feature_off_by_default_fails_with_the_feature_to_turn_on() {
        let wiring = RuntimeWiring {
            pie_off_by_default: Some("editor".to_string()),
            ..RuntimeWiring::default()
        };
        assert_eq!(pie_report(&wiring), None);
        let (problem, fix) = pie_problem(&wiring, "jd import --apply .");
        assert!(problem.contains("`editor`"), "{problem}");
        assert_eq!(
            fix,
            "add \"editor\" to `default` under [features] in Cargo.toml"
        );
    }

    #[test]
    fn dynamic_linking_by_default_is_warned_about_on_windows_only() {
        let wiring = RuntimeWiring {
            dynamic_linking_by_default: Some("dev".to_string()),
            ..RuntimeWiring::default()
        };
        let warning = windows_linking_warning(&wiring, "windows").unwrap();
        assert!(
            warning.contains("LNK1189") && warning.contains("`dev`"),
            "{warning}"
        );
        assert_eq!(windows_linking_warning(&wiring, "linux"), None);
        assert_eq!(
            windows_linking_warning(&RuntimeWiring::default(), "windows"),
            None
        );
    }

    #[test]
    fn a_missing_sdk_is_information_for_a_game_and_a_failure_for_an_extension() {
        assert_eq!(grade_sdk(false, false), SdkGrade::Info);
        assert_eq!(grade_sdk(false, true), SdkGrade::Fail);
    }

    #[test]
    fn a_usable_sdk_passes_for_every_project() {
        assert_eq!(grade_sdk(true, false), SdkGrade::Ok);
        assert_eq!(grade_sdk(true, true), SdkGrade::Ok);
    }
}
