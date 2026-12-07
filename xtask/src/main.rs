//! Test-harness orchestrator. `cargo xtask <tier>` runs a tier through nextest.
use std::process::{Command, ExitCode};

mod bundle_modules;
mod bundle_smoke;
mod core_deps;
mod git_deps;
mod perf;
mod release;

/// Target triple for the heavy tier's SDK build. Reads the host from
/// `rustc -vV` so the tier runs on any host; `JACKDAW_TRIPLE` overrides it.
fn triple() -> String {
    if let Ok(explicit) = std::env::var("JACKDAW_TRIPLE") {
        return explicit;
    }
    let output = Command::new("rustc")
        .arg("-vV")
        .output()
        .expect("run `rustc -vV` to resolve the host triple");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .expect("`rustc -vV` reports a host triple")
        .to_string()
}

fn sh(program: &str, args: &[&str]) -> bool {
    eprintln!("+ {program} {}", args.join(" "));
    Command::new(program)
        .args(args)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn fast() -> bool {
    sh("cargo", &["fmt", "--all", "--check"])
        && core_deps::cmd()
        && git_deps::cmd()
        && sh(
            "cargo",
            &[
                "clippy",
                "--workspace",
                "--all-targets",
                "--features",
                "dylib",
                "--",
                "--deny",
                "warnings",
            ],
        )
        && sh(
            "cargo",
            &[
                "nextest",
                "run",
                "--profile",
                "ci",
                "--workspace",
                "--lib",
                "--features",
                "dylib",
            ],
        )
}

/// Integration binaries that need a built SDK or a game build; they run in
/// `heavy()` or the onboarding workflow instead.
const SDK_BINARIES: &str = "binary(bsn_game_run) | binary(editor_journey) \
    | binary(stress_reload) | binary(scaffold_e2e) \
    | binary(reflect_auto_register) \
    | binary(component_shape_refresh) | binary(dylib_linkage_identity) \
    | binary(extern_redirect_ecosystem) | binary(mcp_smoke)";

/// Where [`archive`] gathers the Rust dylibs and cdylibs the test binaries
/// load. nextest archives the binaries and the standard library but not the
/// libraries cargo builds beside them, so they travel as one extra directory.
const ARCHIVED_DYLIBS: &str = "target/debug/archived-dylibs";

/// The editor crates build at opt-level 0 here: its build takes about half as
/// long, which outweighs the slower test run.
const ARCHIVE_BUILD: &[&str] = &[
    "--locked",
    "--workspace",
    "--features",
    "dylib",
    "--tests",
    "--config",
    "profile.dev.package.jackdaw.opt-level=0",
    "--config",
    "profile.dev.package.jackdaw_editor_core.opt-level=0",
    "--config",
    "profile.dev.package.jackdaw_editor_tile.opt-level=0",
    "--config",
    "profile.dev.package.jackdaw_editor_terrain.opt-level=0",
    "--config",
    "profile.dev.package.jackdaw_editor_modelling.opt-level=0",
    "--config",
    "profile.dev.package.jackdaw_editor_remote.opt-level=0",
    "--config",
    "profile.dev.package.jackdaw_editor_animation.opt-level=0",
    "--config",
    "profile.dev.package.jackdaw_editor_launcher.opt-level=0",
];

/// Build every test binary the integration tier runs, including library unit
/// tests, into one nextest archive at `file`. The [`SDK_BINARIES`] are built
/// but left out, since the integration tier never runs them.
fn archive(file: &str) -> bool {
    let mut build = vec![
        "test",
        "--no-run",
        "--message-format=json-render-diagnostics",
    ];
    build.extend(ARCHIVE_BUILD);
    let Some(libraries) = built_shared_libraries(&build) else {
        return false;
    };
    if !gather_dylibs(&libraries) {
        return false;
    }
    let filter = format!("not ({SDK_BINARIES})");
    let mut args = vec!["nextest", "archive", "--archive-file", file];
    args.extend(ARCHIVE_BUILD);
    args.extend(["-E", filter.as_str(), "--zstd-level", "1"]);
    sh("cargo", &args)
}

/// Run `cargo <args>` with JSON messages on stdout and return the shared
/// libraries it reports for `dylib` and `cdylib` targets. `None` when the
/// build fails.
fn built_shared_libraries(args: &[&str]) -> Option<Vec<std::path::PathBuf>> {
    use std::io::BufRead;

    eprintln!("+ cargo {}", args.join(" "));
    let mut child = Command::new("cargo")
        .args(args)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let mut libraries = Vec::new();
    for line in std::io::BufReader::new(stdout).lines() {
        let Ok(line) = line else {
            break;
        };
        let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if message["reason"] != "compiler-artifact" {
            continue;
        }
        let shared = message["target"]["kind"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|kind| kind == "dylib" || kind == "cdylib");
        if !shared {
            continue;
        }
        for file in message["filenames"].as_array().into_iter().flatten() {
            if let Some(file) = file.as_str()
                && file.ends_with(std::env::consts::DLL_SUFFIX)
            {
                libraries.push(std::path::PathBuf::from(file));
            }
        }
    }
    let succeeded = child.wait().is_ok_and(|status| status.success());
    succeeded.then_some(libraries)
}

fn gather_dylibs(libraries: &[std::path::PathBuf]) -> bool {
    let dest = std::path::Path::new(ARCHIVED_DYLIBS);
    let _ = std::fs::remove_dir_all(dest);
    if let Err(error) = std::fs::create_dir_all(dest) {
        eprintln!("create {}: {error}", dest.display());
        return false;
    }
    if libraries.is_empty() {
        eprintln!("the build reported no shared libraries to gather");
        return false;
    }
    for path in libraries {
        let Some(name) = path.file_name() else {
            continue;
        };
        if let Err(error) = std::fs::copy(path, dest.join(name)) {
            eprintln!("copy {}: {error}", path.display());
            return false;
        }
    }
    true
}

/// Every crate's library and integration tests that are not SDK/dylib-gated.
/// `shard` is an `N/M` slice of the run for CI to spread over `M` runners.
/// With `archive`, the binaries come from [`archive`] and are unpacked into
/// the workspace's `target/`, where the tests expect them.
fn integration(shard: Option<&str>, archive: Option<&str>) -> bool {
    let filter = format!("not ({SDK_BINARIES})");
    let mut args = vec!["nextest", "run", "--profile", "ci"];
    match archive {
        Some(file) => args.extend([
            "--archive-file",
            file,
            "--workspace-remap",
            ".",
            "--extract-to",
            ".",
            "--extract-overwrite",
        ]),
        None => args.extend(["--workspace", "--features", "dylib", "--tests"]),
    }
    args.extend(["-E", filter.as_str()]);
    let partition = shard.map(|shard| format!("slice:{shard}"));
    if let Some(partition) = &partition {
        args.extend(["--partition", partition.as_str()]);
    }
    if archive.is_none() {
        return sh("cargo", &args);
    }
    let dylibs = std::env::current_dir()
        .expect("the working directory")
        .join(ARCHIVED_DYLIBS);
    let mut search = std::ffi::OsString::from(dylibs);
    if let Some(inherited) = std::env::var_os("LD_LIBRARY_PATH") {
        search.push(":");
        search.push(inherited);
    }
    eprintln!(
        "+ LD_LIBRARY_PATH={} cargo {}",
        search.display(),
        args.join(" ")
    );
    Command::new("cargo")
        .args(&args)
        .env("LD_LIBRARY_PATH", search)
        .status()
        .is_ok_and(|status| status.success())
}

fn heavy() -> bool {
    let triple = triple();
    let triple = triple.as_str();
    // Same feature set as the test step below; a different one recompiles the
    // whole editor between the two.
    sh(
        "cargo",
        &[
            "build",
            "-p",
            "jackdaw",
            "--features",
            "dylib",
            "--target",
            triple,
        ],
    ) && sh("cargo", &["build", "-p", "jackdaw_rustc_wrapper"])
        // `mcp_smoke` runs `jd mcp`, which executes `jd-mcp` from beside
        // `jd`. Both live in other packages, so nothing else in this tier
        // builds them. Without them `mcp_smoke` has no binary to drive and
        // skips.
        && sh(
            "cargo",
            &[
                "build",
                "-p",
                "jd",
                "-p",
                "jackdaw_mcp",
                "--bins",
                "--target",
                triple,
            ],
        )
        && sh(
            "cargo",
            &[
                "nextest",
                "run",
                "--profile",
                "heavy",
                // The SDK and wrapper above use Cargo's dev profile.
                // Keep the test harnesses on that profile too: SDK manifest
                // generation performs a nested dev build, and Rust dylibs from
                // different profiles have incompatible symbol identities even
                // though Cargo writes them to the same unhashed filename.
                "--cargo-profile",
                "dev",
                "-p",
                "jackdaw",
                "--features",
                "dylib",
                "--target",
                triple,
                // `--test` rather than an `-E` filter: `-E` selects what runs but
                // cargo still builds every test target in the package.
                //
                // mcp_smoke belongs here rather than in `integration`: it
                // launches a windowed editor process and waits minutes on it,
                // which is what this tier's deadlines and thread budget are
                // sized for.
                "--test",
                "bsn_game_run",
                "--test",
                "editor_journey",
                "--test",
                "mcp_smoke",
            ],
        )
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let tier = args.first().map(String::as_str).unwrap_or_default();
    let ok = match tier {
        "fast" => fast(),
        "archive" => archive(args.get(1).map_or("target/tests.tar.zst", String::as_str)),
        "integration" => {
            let mut shard = None;
            let mut archive = None;
            let mut rest = args[1..].iter().map(String::as_str);
            while let Some(arg) = rest.next() {
                match arg {
                    "--archive" => archive = rest.next(),
                    _ => shard = Some(arg),
                }
            }
            integration(shard, archive)
        }
        "heavy" => heavy(),
        "release-gate" => fast() && integration(None, None) && heavy(),
        "package-sdk" => {
            return jackdaw_cli_internal::package::cmd_package_sdk(&args[1..]);
        }
        "bundle" => {
            return jackdaw_cli_internal::package::cmd_bundle(&args[1..]);
        }
        "bundle-modules" => bundle_modules::cmd(&args[1..]),
        "bundle-smoke" => bundle_smoke::cmd(&args[1..]),
        "core-deps" => core_deps::cmd(),
        "git-deps" => git_deps::cmd(),
        "perf" => perf::cmd(&args[1..]),
        "package" => match args.get(1) {
            Some(out) => release::package(
                std::path::Path::new(out),
                args[2..].iter().any(|arg| arg == "--check"),
            ),
            None => {
                eprintln!("usage: cargo xtask package <DIR> [--check]");
                false
            }
        },
        "publish" => release::publish(args[1..].iter().any(|arg| arg == "--dry-run")),
        other => {
            eprintln!(
                "usage: cargo xtask <fast|archive [FILE]|integration [N/M] [--archive FILE]|heavy|\
                 release-gate|package-sdk|bundle|bundle-modules|bundle-smoke|core-deps|git-deps|\
                 package DIR [--check]|publish [--dry-run]|perf --project DIR> \
                 (got {other:?})"
            );
            false
        }
    };
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
