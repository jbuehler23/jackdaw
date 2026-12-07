//! The per-edge extern redirect plan and the lock alignment that
//! precedes it.
//!
//! An extension builds against the shipped SDK by having the rustc
//! wrapper rewrite `--extern` flags to the SDK's exact artifacts. The
//! decisions are per dependency edge: an edge redirects only when the
//! extension resolves that dependency at the byte-identical version the
//! SDK holds. Name-keyed redirection cannot work (the SDK closure
//! itself holds two hashbrown versions; user graphs hold private newer
//! copies of closure crates), so the plan is a `consumer:alias=artifact`
//! line per edge, consumed by `jackdaw-rustc-wrapper`.
//!
//! The plan also names the *shadow* crates: units cargo schedules whose
//! output every consumer redirects past, which the wrapper therefore
//! compiles untouched. That set is a walk over the same graph, not a
//! reading of the manifest, because a shadow may only depend on
//! shadows. See `shadow_names`.
//!
//! Before planning, the extension's lockfile is aligned: closure crates
//! resolved at a semver-compatible but different version get pinned to
//! the SDK's exact version. The lockfile in question is the generated
//! shim crate's, never the user's.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use jackdaw_env::sdk_toolchain_command;

use crate::sdk_paths::SdkPaths;
use crate::sdk_stage::StagedFiles;

#[derive(Debug)]
pub enum PlanError {
    Io(std::io::Error),
    Cargo(String),
    Parse(String),
    /// The SDK itself is not usable, whatever the extension asked for.
    Sdk(String),
}

impl std::fmt::Display for PlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "io error: {e}"),
            Self::Cargo(msg) => write!(f, "cargo failed: {msg}"),
            Self::Parse(msg) => write!(f, "could not parse: {msg}"),
            Self::Sdk(msg) => write!(f, "unusable SDK: {msg}"),
        }
    }
}

impl std::error::Error for PlanError {}

impl From<std::io::Error> for PlanError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// The SDK's runtime closure with the exact artifact each crate
/// compiled to: `(name, version) -> artifact path`. Loaded from the
/// shipped `manifest.txt` in installed layouts, generated from the
/// workspace build in dev.
pub struct SdkManifest {
    artifacts: BTreeMap<(String, String), String>,
    /// The features each artifact was compiled with, when the SDK
    /// recorded them. An SDK from before they were recorded has none.
    features: BTreeMap<(String, String), BTreeSet<String>>,
}

impl SdkManifest {
    /// Load `name version artifact` lines.
    pub fn load(path: &Path) -> Result<Self, PlanError> {
        let contents = std::fs::read_to_string(path)?;
        let mut artifacts = BTreeMap::new();
        for line in contents.lines() {
            let mut parts = line.splitn(3, ' ');
            let (Some(name), Some(version), Some(artifact)) =
                (parts.next(), parts.next(), parts.next())
            else {
                return Err(PlanError::Parse(format!("bad manifest line: {line}")));
            };
            artifacts.insert(
                (name.to_string(), version.to_string()),
                artifact.to_string(),
            );
        }
        let features = read_features(&features_path(path));
        Ok(Self {
            artifacts,
            features,
        })
    }

    /// Generate the manifest from a dev workspace: the SDK's runtime
    /// closure (`cargo tree -e normal,no-proc-macro`, which keeps
    /// proc-macro crates and their host-side support libraries out)
    /// joined with the workspace build's artifact list. Requires the
    /// SDK to have been built with `--features dylib --target <triple>`;
    /// the triple-dir filter is what separates target-side artifacts
    /// from host-side units of the same crate. The result is written to
    /// `sdk.manifest`, and the libraries staged beside it, so later opens
    /// skip the cargo runs.
    pub fn generate_dev(workspace_root: &Path, sdk: &SdkPaths) -> Result<Self, PlanError> {
        // Enumerate artifacts from the same profile the SDK was built at, so a
        // release SDK's manifest points at release rlibs (what extensions redirect
        // against) rather than debug ones from a stray earlier build.
        let mut args = vec!["-p", "jackdaw", "--features", "dylib"];
        let is_release = sdk
            .dylib
            .parent()
            .and_then(|p| p.file_name())
            .is_some_and(|name| name == "release");
        if is_release {
            args.push("--release");
        }
        Self::generate(workspace_root, sdk, &args)
    }

    /// Enumerate the SDK's runtime-closure artifacts by building
    /// `build_args` and reading cargo's JSON. The dev workspace builds the
    /// editor (`-p jackdaw --features dylib`); the bootstrap recipe, which
    /// has no editor package, builds the SDK crates directly
    /// (`-p jackdaw_sdk --release`). The SDK is already
    /// compiled, so this re-invocation just reports the (fresh) artifact
    /// filenames.
    ///
    /// `build_args` MUST name the same package set the SDK was built with.
    /// A narrower set resolves different features for shared dependencies
    /// (bevy) and turns this enumeration into a full second rebuild instead
    /// of a cache hit.
    pub fn generate(
        workspace_root: &Path,
        sdk: &SdkPaths,
        build_args: &[&str],
    ) -> Result<Self, PlanError> {
        // Capture stdout (the JSON artifact stream) and echo cargo's own
        // progress to the terminal, so this step never looks hung on a cold
        // cache, keeping it for the error if the build fails.
        let mut cargo = sdk_toolchain_command("cargo");
        let mut child = without_package_env(&mut cargo)
            .arg("build")
            .args(build_args)
            .args(["--target", &sdk.triple, "--message-format=json"])
            .current_dir(workspace_root)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()?;
        let stderr = jackdaw_env::process::StderrCapture::echoed(&mut child);
        let mut stdout = Vec::new();
        if let Some(mut pipe) = child.stdout.take() {
            std::io::Read::read_to_end(&mut pipe, &mut stdout)?;
        }
        if !child.wait()?.success() {
            return Err(PlanError::Cargo(format!(
                "SDK build for manifest generation failed:\n{}",
                stderr.finish().trim()
            )));
        }
        Self::from_build_messages(workspace_root, sdk, &String::from_utf8_lossy(&stdout))
    }

    /// Enumerate the SDK's runtime-closure artifacts from the JSON messages
    /// (`--message-format=json`) of a build that already ran, without
    /// building again. `messages` must come from a build of the same
    /// package set and target that produced `sdk`.
    ///
    /// The build's target-side libraries are staged into `sdk.deps` and
    /// its proc-macro dylibs into `sdk.host_deps`, and the manifest names
    /// the staged files.
    pub fn from_build_messages(
        workspace_root: &Path,
        sdk: &SdkPaths,
        messages: &str,
    ) -> Result<Self, PlanError> {
        let closure = sdk_runtime_closure(workspace_root, &sdk.triple)?;
        Self::from_closure_messages(sdk, &closure, messages)
    }

    /// [`from_build_messages`](Self::from_build_messages) for a runtime
    /// closure already resolved, as `(name, version)` pairs.
    fn from_closure_messages(
        sdk: &SdkPaths,
        closure: &BTreeSet<(String, String)>,
        messages: &str,
    ) -> Result<Self, PlanError> {
        // Cargo reports artifact paths with the platform's separator,
        // so matching only on `/` discarded every artifact on Windows
        // and produced an empty manifest. Nothing downstream can work
        // without it: the redirect plan has no edges, and an extension
        // silently compiles its own bevy instead of the SDK's.
        let in_triple_dir = |path: &str| {
            path.contains(&format!("/{}/", sdk.triple))
                || path.contains(&format!("\\{}\\", sdk.triple))
        };
        let roots = build_private_roots(sdk);
        let mut artifacts: BTreeMap<(String, String), String> = BTreeMap::new();
        let mut features = BTreeMap::new();
        let mut link_paths: BTreeSet<String> = BTreeSet::new();
        let mut macro_names: BTreeSet<String> = BTreeSet::new();
        let mut target_files = StagedFiles::default();
        let mut host_files = StagedFiles::default();
        for line in messages.lines() {
            let Ok(msg) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            // Native search paths a build script emitted. A crate that
            // ships its own import libraries (the `windows` crates ship
            // `windows.0.52.0.lib` and friends) is only findable through
            // these, and they exist solely in the SDK's build. A consumer
            // inherits the `#[link]` directives through crate metadata but
            // not the directories, so its link fails on a bare library
            // name.
            //
            // Only directories private to this build are recorded.
            // pkg-config emits system directories such as
            // `/usr/lib/x86_64-linux-gnu`, and those already exist on the
            // consumer's machine and are already on its default search
            // path. Recording one is worse than useless: the bundler
            // copies every archive it holds, so a static `libc.a` lands
            // ahead of the sysroot's `libc.so` and an extension dylib fails
            // to link on relocations that only a static executable
            // allows.
            if msg["reason"] == "build-script-executed" {
                for path in msg["linked_paths"].as_array().into_iter().flatten() {
                    let Some(path) = path.as_str() else { continue };
                    // Entries are `kind=path` or a bare path.
                    let bare = path.split_once('=').map_or(path, |(_, rest)| rest);
                    if !bare.is_empty() && private_to_this_build(Path::new(bare), &roots) {
                        link_paths.insert(bare.to_string());
                    }
                }
                continue;
            }
            if msg["reason"] != "compiler-artifact" {
                continue;
            }
            // Keyed on the package name, not the lib target's. The two
            // usually agree, and where they do not (`coreaudio-rs` builds
            // a lib called `coreaudio`) a target-name key matches nothing
            // in the closure, so the crate silently drops out of the
            // manifest. `write_plan` looks these up by package name too,
            // and an extension whose edge finds no entry compiles its own
            // copy instead of the SDK's, which is a type-identity
            // divergence nothing reports.
            let Some(pkg_id) = msg["package_id"].as_str() else {
                continue;
            };
            let (Some(name), Some(version)) = (package_id_name(pkg_id), package_id_version(pkg_id))
            else {
                continue;
            };
            let kinds = msg["target"]["kind"]
                .as_array()
                .map(|k| k.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>())
                .unwrap_or_default();
            // Proc-macro dylibs, recorded by exact path like the rlibs.
            // Staging used to scoop every dylib in the host deps dir,
            // and that dir accumulates generations from other package
            // selections: an SDK whose rlibs referenced one generation
            // shipped beside proc macros from another, and an extension
            // build failed with `metadata mismatch` on every candidate,
            // reported as `can't find crate` for whichever SDK crate
            // held the chain. Kept before the closure filter because the
            // closure is computed with `no-proc-macro`.
            if kinds.contains(&"proc-macro") {
                for file in msg["filenames"].as_array().into_iter().flatten() {
                    if let Some(file) = file.as_str()
                        && file.ends_with(std::env::consts::DLL_SUFFIX)
                    {
                        let file = Path::new(file);
                        host_files.add(file)?;
                        if let Some(name) = file.file_name() {
                            macro_names.insert(name.to_string_lossy().into_owned());
                        }
                    }
                }
                continue;
            }
            if kinds.contains(&"custom-build") {
                continue;
            }
            let Some(filenames) = msg["filenames"].as_array() else {
                continue;
            };
            // Every target-side library the build produced is staged, not
            // only the closure's: an SDK rlib's metadata names its own
            // dependencies by hash, and rustc finds those on the staged
            // directory's search path.
            for file in filenames.iter().filter_map(|f| f.as_str()) {
                if in_triple_dir(file) && is_library_file(file) {
                    target_files.add(Path::new(file))?;
                }
            }
            if !closure.contains(&(name.clone(), version.to_string())) {
                continue;
            }
            // Prefer the rlib: the final dylib link needs code, and
            // rustc dedupes a same-SVH crate already linked into the
            // SDK dylib instead of embedding the rlib a second time.
            // Only accept artifacts from the triple dir.
            let artifact = filenames
                .iter()
                .filter_map(|f| f.as_str())
                .filter(|f| in_triple_dir(f))
                .find(|f| f.ends_with(".rlib"))
                .or_else(|| {
                    filenames
                        .iter()
                        .filter_map(|f| f.as_str())
                        .filter(|f| in_triple_dir(f))
                        .find(|f| f.ends_with(".rmeta"))
                });
            if let Some(artifact) = artifact {
                let enabled: BTreeSet<String> = msg["features"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|feature| feature.as_str().map(str::to_string))
                    .collect();
                features.insert((name.clone(), version.to_string()), enabled);
                artifacts.insert((name, version.to_string()), artifact.to_string());
            }
        }

        // A crate the closure names and this build produced no artifact
        // for is not fatal on its own: `cargo tree -p jackdaw_sdk`
        // resolves features for a narrower package selection than the
        // build, so the two can legitimately differ. It is worth saying
        // out loud, because the manifest is what every extension redirects
        // against and a gap here becomes a missing artifact there.
        let uncovered: Vec<String> = closure
            .iter()
            .filter(|key| !artifacts.contains_key(*key))
            .map(|(name, version)| format!("{name} {version}"))
            .collect();
        // The SDK build runs from the bundler and from a CLI, neither of
        // which installs a tracing subscriber, so a `warn!` here would
        // go nowhere.
        #[expect(clippy::print_stderr, reason = "no subscriber is installed here")]
        if !uncovered.is_empty() {
            eprintln!(
                "jackdaw: the SDK build produced no {} artifact for {} of the {} crates in \
                 jackdaw_sdk's runtime closure: {}",
                sdk.triple,
                uncovered.len(),
                closure.len(),
                uncovered.join(", ")
            );
        }

        // The manifest names the staged files, so an extension's direct
        // externs and its `-L dependency=` search resolve to one copy.
        target_files.sync_into(&sdk.deps)?;
        host_files.sync_into(&sdk.host_deps)?;
        let deps_dir = std::path::absolute(&sdk.deps)?;
        let host_deps_dir = std::path::absolute(&sdk.host_deps)?;
        for artifact in artifacts.values_mut() {
            let Some(name) = Path::new(artifact.as_str()).file_name() else {
                return Err(PlanError::Parse(format!(
                    "artifact with no file name: {artifact}"
                )));
            };
            *artifact = deps_dir.join(name).to_string_lossy().into_owned();
        }
        let host_deps: BTreeSet<String> = macro_names
            .iter()
            .map(|name| host_deps_dir.join(name).to_string_lossy().into_owned())
            .collect();

        write_link_paths(&link_paths_path(&sdk.manifest), &link_paths)?;
        write_lines(&host_deps_path(&sdk.manifest), &host_deps)?;
        let manifest = Self {
            artifacts,
            features,
        };
        manifest.write(&sdk.manifest)?;
        Ok(manifest)
    }

    /// Write the manifest to `path` and the recorded features beside it.
    pub fn write(&self, path: &Path) -> Result<(), PlanError> {
        let mut file = std::fs::File::create(path)?;
        for ((name, version), artifact) in &self.artifacts {
            writeln!(file, "{name} {version} {artifact}")?;
        }
        let lines: BTreeSet<String> = self
            .features
            .iter()
            .map(|((name, version), features)| {
                let features: Vec<&str> = features.iter().map(String::as_str).collect();
                format!("{name} {version} {}", features.join(","))
            })
            .collect();
        write_lines(&features_path(path), &lines)
    }

    /// The features the SDK compiled `name` `version` with, if recorded.
    pub fn features(&self, name: &str, version: &str) -> Option<&BTreeSet<String>> {
        self.features.get(&(name.to_string(), version.to_string()))
    }

    pub fn len(&self) -> usize {
        self.artifacts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.artifacts.is_empty()
    }

    /// Manifest entries whose artifact is no longer on disk, as
    /// `name version` pairs, capped at `limit`.
    ///
    /// A manifest is a cache of one build's filenames. Cargo replaces
    /// those on every rebuild and prunes what it no longer needs, so
    /// entries rot without anything noticing until rustc is handed a
    /// path that does not resolve. Checking costs one stat per entry.
    /// Only meaningful for absolute paths: a shipped manifest stores
    /// basenames that are rebased onto the install at use time.
    pub fn missing_artifacts(&self, limit: usize) -> Vec<String> {
        self.artifacts
            .iter()
            .filter(|(_, artifact)| {
                let path = Path::new(artifact.as_str());
                path.is_absolute() && !path.exists()
            })
            .take(limit)
            .map(|((name, version), _)| format!("{name} {version}"))
            .collect()
    }

    pub fn artifact(&self, name: &str, version: &str) -> Option<&str> {
        self.artifacts
            .get(&(name.to_string(), version.to_string()))
            .map(String::as_str)
    }

    /// How many versions of a crate the SDK closure holds. A graph
    /// legitimately carries several majors of one crate (two `rand`s),
    /// each compiling to its own artifact, so this is what separates an
    /// expected pair of artifacts from a crate built twice over.
    pub fn version_count(&self, name: &str) -> usize {
        self.artifacts
            .keys()
            .filter(|(crate_name, _)| crate_name == name)
            .count()
    }

    /// The artifact for a crate by name, ignoring version. The SDK closure
    /// holds a single bevy and `jackdaw_api`, so this uniquely resolves the
    /// rlibs the static wrapper points the bevy facade and the `jackdaw_api`
    /// injection at.
    /// Every `(name, version)` key in the manifest.
    pub fn names(&self) -> impl Iterator<Item = &(String, String)> {
        self.artifacts.keys()
    }

    pub fn artifact_for(&self, name: &str) -> Option<&str> {
        self.artifacts
            .iter()
            .find(|((n, _), _)| n == name)
            .map(|(_, artifact)| artifact.as_str())
    }
}

/// Resolve a manifest artifact reference to an absolute path the rustc
/// wrapper can hand to `--extern`. Dev and bootstrap manifests store
/// absolute paths (used verbatim); a shipped SDK's manifest stores bare
/// basenames, which the loader has no fixed root for, so they are joined
/// with the install's `deps/` dir here. Keeping the shipped form
/// location-independent is what lets a downloaded SDK build projects
/// wherever it is unpacked, without rewriting the manifest on install.
///
/// The result is absolute even when `deps_dir` is not. rustc runs from
/// the generated shim's directory, not from wherever the SDK was
/// resolved, so a relative `--extern` path points at nothing there and
/// the compile fails with `can't find crate` naming whichever crate
/// held the edge. `cargo xtask bundle --workspace .` is enough to
/// produce a relative `deps_dir`.
fn resolve_artifact(artifact: &str, deps_dir: &Path) -> String {
    let path = Path::new(artifact);
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        deps_dir.join(artifact)
    };
    absolute(&joined).to_string_lossy().into_owned()
}

/// Write the per-edge redirect plan for the build root's resolve
/// graph: `consumer:alias=artifact` lines, one per dependency edge
/// whose resolved version is byte-identical to the SDK's. Consumed by
/// the rustc wrapper via `JACKDAW_SDK_EXTERN_MAP`. `deps_dir` is the
/// SDK's `deps/` directory, used to resolve basename-only artifacts in a
/// shipped manifest. Returns the number of edges written.
pub fn write_plan(
    build_root: &Path,
    manifest: &SdkManifest,
    deps_dir: &Path,
    out_path: &Path,
) -> Result<usize, PlanError> {
    let metadata = cargo_metadata(build_root)?;
    let (contents, edges) = plan_contents(&metadata, manifest, deps_dir)?;
    if std::fs::read(out_path).ok().as_deref() != Some(contents.as_slice()) {
        std::fs::write(out_path, contents)?;
    }
    Ok(edges)
}

/// The plan's bytes for one `cargo metadata` document, and the edge
/// count. Separated from the file handling so the classification can be
/// exercised against a hand-built graph.
fn plan_contents(
    metadata: &serde_json::Value,
    manifest: &SdkManifest,
    deps_dir: &Path,
) -> Result<(Vec<u8>, usize), PlanError> {
    let mut contents = Vec::new();
    let mut edges = 0;
    let mut absent: BTreeSet<String> = BTreeSet::new();
    let local = built_locally(metadata, manifest);
    let empty = Vec::new();
    for node in metadata["resolve"]["nodes"].as_array().unwrap_or(&empty) {
        let Some(consumer_id) = node["id"].as_str() else {
            continue;
        };
        let (Some(consumer), Some(consumer_version)) = (
            package_id_name(consumer_id),
            package_id_version(consumer_id),
        ) else {
            continue;
        };
        for dep in node["deps"].as_array().unwrap_or(&empty) {
            let Some(alias) = dep["name"].as_str() else {
                continue;
            };
            let Some(pkg_id) = dep["pkg"].as_str() else {
                continue;
            };
            let (Some(dep_name), Some(dep_version)) =
                (package_id_name(pkg_id), package_id_version(pkg_id))
            else {
                continue;
            };
            if local.contains(pkg_id) {
                continue;
            }
            if let Some(artifact) = manifest.artifact(&dep_name, dep_version) {
                // Key the edge on the consumer's exact version: a graph
                // can hold two versions of one crate (two `rand`s), each
                // wanting a different version of the same dependency, so
                // the name alone cannot pick the right redirect.
                let resolved = resolve_artifact(artifact, deps_dir);
                if !Path::new(&resolved).exists() {
                    absent.insert(format!("{dep_name} {dep_version} ({resolved})"));
                    continue;
                }
                writeln!(contents, "{consumer}@{consumer_version}:{alias}={resolved}")?;
                edges += 1;
            }
        }
    }
    // An SDK whose manifest names an artifact it does not hold is
    // broken, and every project built against it fails. Left to the
    // compile, rustc reports it as `can't find crate` against a `use` in
    // whichever third-party crate happened to hold the edge, pointing
    // nowhere near the SDK. Said here it costs seconds instead of a
    // whole build, and names the crate.
    if !absent.is_empty() {
        return Err(PlanError::Sdk(format!(
            "its manifest names {} artifact(s) that are not on disk, so nothing can be built \
             against it. Missing: {}",
            absent.len(),
            absent.into_iter().collect::<Vec<_>>().join(", ")
        )));
    }
    // The shadow set, by PACKAGE name, so the wrapper can recognise a
    // shadow's own compile. Deriving it from the edge aliases is wrong
    // for renamed dependencies: rustix consumes `errno` as `libc_errno`,
    // so an alias-keyed set sent rustix's shadow unit vanilla while
    // errno's stayed rewritten, and the two disagreed about which `libc`
    // the universe contains. rustc reported it as a bare "can't find
    // crate for errno" on both platforms.
    for name in shadow_names(metadata, manifest) {
        writeln!(contents, "replaced:{name}")?;
    }
    Ok((contents, edges))
}

/// The repository every crate of Bevy itself names.
const BEVY_REPOSITORY: &str = "https://github.com/bevyengine/bevy";

/// The packages the project builds itself instead of taking the SDK's
/// copy, by package id.
///
/// The SDK holds each crate with the features the editor needed. A
/// project can ask one for more: rapier asks `profiling` for
/// `procmacros`, so a redirect hands it an SDK `profiling` without
/// `#[profiling::function]` and the compile fails inside rapier. Such a
/// crate is left to the project's own build, which has the features,
/// and its consumers link that.
///
/// Only where that cannot split a type in two. A Bevy or jackdaw crate
/// always comes from the SDK, since the editor shares its types with the
/// game. Any other crate stays redirected when a redirected consumer
/// that links it also links an SDK crate built on it: that consumer
/// would see two copies, and the SDK's lacking a feature is the smaller
/// problem. Shadow consumers compile against the project's copies of
/// everything, so they see one. An SDK that recorded no features
/// redirects as before.
fn built_locally(metadata: &serde_json::Value, manifest: &SdkManifest) -> BTreeSet<String> {
    let empty = Vec::new();
    let shared = |package: &serde_json::Value| {
        package["repository"]
            .as_str()
            .is_some_and(|repository| repository.trim_end_matches('/') == BEVY_REPOSITORY)
            || package["name"]
                .as_str()
                .is_some_and(|name| name.starts_with("jackdaw"))
    };
    let mut host_only: BTreeSet<&str> = BTreeSet::new();
    let mut never_local: BTreeSet<&str> = BTreeSet::new();
    for package in metadata["packages"].as_array().unwrap_or(&empty) {
        let Some(id) = package["id"].as_str() else {
            continue;
        };
        if shared(package) {
            never_local.insert(id);
        }
        let proc_macro = package["targets"]
            .as_array()
            .unwrap_or(&empty)
            .iter()
            .any(|target| {
                target["kind"]
                    .as_array()
                    .unwrap_or(&empty)
                    .iter()
                    .any(|kind| kind == "proc-macro")
            });
        if proc_macro {
            host_only.insert(id);
        }
    }
    let covered = |id: &str| {
        package_id_name(id)
            .zip(package_id_version(id))
            .is_some_and(|(name, version)| manifest.artifact(&name, version).is_some())
    };

    let mut links: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut candidates: Vec<&str> = Vec::new();
    for node in metadata["resolve"]["nodes"].as_array().unwrap_or(&empty) {
        let Some(id) = node["id"].as_str() else {
            continue;
        };
        let linked = links.entry(id).or_default();
        for dep in node["deps"].as_array().unwrap_or(&empty) {
            let target_side = dep["dep_kinds"]
                .as_array()
                .unwrap_or(&empty)
                .iter()
                .any(|kind| kind["kind"].is_null());
            if let Some(pkg) = dep["pkg"].as_str()
                && target_side
                && !host_only.contains(pkg)
            {
                linked.push(pkg);
            }
        }
        let (Some(name), Some(version)) = (package_id_name(id), package_id_version(id)) else {
            continue;
        };
        let Some(sdk_features) = manifest.features(&name, version) else {
            continue;
        };
        let wanted_more = node["features"]
            .as_array()
            .unwrap_or(&empty)
            .iter()
            .filter_map(serde_json::Value::as_str)
            .any(|feature| !sdk_features.contains(feature));
        if wanted_more && !never_local.contains(id) {
            candidates.push(id);
        }
    }

    let reaches = |from: &str, to: &str| {
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut pending = vec![from];
        while let Some(id) = pending.pop() {
            if id == to {
                return true;
            }
            if seen.insert(id) {
                pending.extend(links.get(id).into_iter().flatten().copied());
            }
        }
        false
    };
    let shadows = shadow_names(metadata, manifest);
    candidates
        .into_iter()
        .filter(|candidate| {
            !links.iter().any(|(consumer, linked)| {
                package_id_name(consumer).is_none_or(|name| !shadows.contains(&name))
                    && linked.contains(candidate)
                    && linked.iter().any(|other| {
                        other != candidate && covered(other) && reaches(other, candidate)
                    })
            })
        })
        .map(str::to_string)
        .collect()
}

/// The packages the wrapper compiles untouched: the crates every
/// consumer's edge redirects past, and everything those crates link.
///
/// A shadow unit is compiled with nothing rewritten and without
/// `-L dependency=$JACKDAW_SDK_DEPS`, so the only artifacts it can
/// resolve are the project's own. That holds together for exactly as
/// long as the set is closed downward: a shadow may only link shadows.
/// It was not closed. The set was the SDK manifest's names, and the
/// manifest records a crate as the SDK's own build of it resolved -
/// this project asked `tokio` for `net` and `signal`, features the
/// editor never needed, so the project's tokio gained `socket2` and
/// `signal-hook-registry`, which no manifest entry names. Those two
/// compiled with their `libc` edge redirected onto the SDK's while
/// tokio's own shadow compiled against the project's, and tokio's
/// single rustc invocation needed both. E0460 and E0463, against
/// crates the user never mentioned.
///
/// Closing the set downward, rather than dropping tokio out of it, is
/// what ends that failure. Only a shadow is blind to the SDK's deps
/// dir, so a dependency of a shadow that got redirected is a candidate
/// nothing can replace and rustc reports a flat `can't find crate`.
/// Growing the set cannot produce one of those; dropping names does,
/// which is how the first attempt at this took `glam` and
/// `bevy_platform` down over `approx` and `hashbrown`.
///
/// Growth is not free, though, and the residual has a name: a
/// **redirected-consumer straddle**. Adding a crate here also takes it
/// off the SDK's resolution of its own dependencies, so a redirected
/// unit that links it now sees the project's copy of every covered
/// crate underneath it as well as the SDK's. Two instances of one
/// crate, reported as a trait or type mismatch rather than a missing
/// one, because a redirected unit carries both deps dirs and can find
/// both. `insta` already fails this way over `toml_edit` and
/// `serde_core`; this walk adds fourteen more sites of that shape to
/// one real project's graph, five of them reachable on the host it was
/// resolved for and the rest waiting on the platform they belong to.
///
/// Neither direction is safe, and this is only the safer one: a
/// straddling crate made redirected instead just moves the failure
/// onto its shadow consumers, where it is fatal rather than
/// conditional. What actually retires the class is not letting a
/// manifest name resolve at two versions in the first place. Do not
/// simplify this walk on the belief that growth is proven harmless.
///
/// Only target-side edges are followed. Build dependencies and
/// proc-macro crates compile as host units, which the wrapper passes
/// through untouched whatever the plan says.
fn shadow_names(metadata: &serde_json::Value, manifest: &SdkManifest) -> BTreeSet<String> {
    let empty = Vec::new();
    let host_only: BTreeSet<&str> = metadata["packages"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .filter(|package| {
            package["targets"]
                .as_array()
                .unwrap_or(&empty)
                .iter()
                .any(|target| {
                    target["kind"]
                        .as_array()
                        .unwrap_or(&empty)
                        .iter()
                        .any(|kind| kind == "proc-macro")
                })
        })
        .filter_map(|package| package["id"].as_str())
        .collect();

    // Keyed by name, not by package: the wrapper only learns the name of
    // the crate it is compiling, so a name held at two versions answers
    // once, and both versions' dependencies have to be in the set for
    // that one answer to be safe.
    let mut links: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for node in metadata["resolve"]["nodes"].as_array().unwrap_or(&empty) {
        let Some(consumer) = node["id"].as_str().and_then(package_id_name) else {
            continue;
        };
        let linked = links.entry(consumer).or_default();
        for dep in node["deps"].as_array().unwrap_or(&empty) {
            let target_side = dep["dep_kinds"]
                .as_array()
                .unwrap_or(&empty)
                .iter()
                .any(|kind| kind["kind"].is_null());
            let Some(pkg) = dep["pkg"].as_str() else {
                continue;
            };
            if !target_side || host_only.contains(pkg) {
                continue;
            }
            if let Some(name) = package_id_name(pkg) {
                linked.insert(name);
            }
        }
    }

    let mut names: BTreeSet<String> = BTreeSet::new();
    let mut pending: Vec<String> = manifest.names().map(|(name, _)| name.clone()).collect();
    while let Some(name) = pending.pop() {
        let linked = links.get(&name);
        if !names.insert(name) {
            continue;
        }
        pending.extend(linked.into_iter().flatten().cloned());
    }
    names
}

/// Clear the variables cargo sets for the package running this process
/// (`cargo run`, `cargo test`, a build script). A nested cargo reads them as
/// its own environment, and a build script that tracks one with
/// `rerun-if-env-changed` reruns: `ring` tracks `CARGO_PKG_NAME` and
/// `CARGO_MANIFEST_DIR`, so a build that was fresh at the top level
/// rebuilt `ring` and every crate above it, the editor included.
fn without_package_env(command: &mut std::process::Command) -> &mut std::process::Command {
    for (key, _) in std::env::vars_os() {
        let Some(name) = key.to_str() else {
            continue;
        };
        let set_by_cargo = ["CARGO_PKG_", "CARGO_MANIFEST_", "CARGO_BIN_"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
            || matches!(
                name,
                "CARGO_CRATE_NAME" | "CARGO_PRIMARY_PACKAGE" | "CARGO_TARGET_TMPDIR" | "OUT_DIR"
            );
        if set_by_cargo {
            command.env_remove(&key);
        }
    }
    command
}

/// The SDK dylib's runtime dependency closure: `(name, version)`
/// pairs from `cargo tree`. Dev-checkout only.
///
/// Resolved for `triple`, not the host: platform-conditional
/// dependencies differ (52 crates separate a Linux graph from a macOS
/// one), and the closure is compared against artifacts from a
/// `--target triple` build. Taking the host's answer while
/// cross-compiling would name crates the target build never has.
fn sdk_runtime_closure(
    workspace_root: &Path,
    triple: &str,
) -> Result<BTreeSet<(String, String)>, PlanError> {
    let output = sdk_toolchain_command("cargo")
        .args([
            "tree",
            "-p",
            "jackdaw_sdk",
            "-e",
            "normal,no-proc-macro",
            "--prefix",
            "none",
            "--target",
            triple,
        ])
        .current_dir(workspace_root)
        .output()?;
    if !output.status.success() {
        return Err(PlanError::Cargo("cargo tree failed".into()));
    }
    let mut closure = BTreeSet::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let mut parts = line.split_whitespace();
        let (Some(name), Some(version)) = (parts.next(), parts.next()) else {
            continue;
        };
        let Some(version) = version.strip_prefix('v') else {
            continue;
        };
        closure.insert((name.replace('-', "_"), version.to_string()));
    }
    Ok(closure)
}

fn cargo_metadata(dir: &Path) -> Result<serde_json::Value, PlanError> {
    let output = sdk_toolchain_command("cargo")
        .args(["metadata", "--format-version", "1"])
        .current_dir(dir)
        .output()?;
    if !output.status.success() {
        return Err(PlanError::Cargo(format!(
            "cargo metadata failed in {}",
            dir.display()
        )));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|e| PlanError::Parse(format!("cargo metadata output: {e}")))
}

/// The version embedded in a cargo package id
/// (`registry+https://...#glam@0.32.1` or `path+file:///...#0.1.0`).
fn package_id_version(id: &str) -> Option<&str> {
    let fragment = id.rsplit_once('#')?.1;
    Some(match fragment.rsplit_once('@') {
        Some((_, version)) => version,
        None => fragment,
    })
}

/// The package name embedded in a cargo package id, normalized to
/// underscores. Registry ids carry it in the fragment; path and git ids
/// whose name matches the last URL segment carry only a version there, so
/// the name is that segment without a git query.
fn package_id_name(id: &str) -> Option<String> {
    package_id_raw_name(id).map(|n| n.replace('-', "_"))
}

/// The package name exactly as cargo spells it (`cargo update -p`
/// rejects normalized names).
fn package_id_raw_name(id: &str) -> Option<String> {
    let (base, fragment) = id.rsplit_once('#')?;
    let name = match fragment.rsplit_once('@') {
        Some((name, _)) => name,
        None => {
            let segment = base.rsplit('/').next()?;
            segment.split_once('?').map_or(segment, |(name, _)| name)
        }
    };
    Some(name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_ids_parse() {
        let reg = "registry+https://github.com/rust-lang/crates.io-index#glam@0.32.1";
        assert_eq!(package_id_version(reg), Some("0.32.1"));
        assert_eq!(package_id_name(reg).as_deref(), Some("glam"));
        let path = "path+file:///home/u/my-game#0.1.0";
        assert_eq!(package_id_version(path), Some("0.1.0"));
        assert_eq!(package_id_name(path).as_deref(), Some("my_game"));
        assert_eq!(package_id_raw_name(path).as_deref(), Some("my-game"));
        let git = "git+https://github.com/o/bevy_enhanced_input?rev=cb50e459#0.26.0";
        assert_eq!(package_id_version(git), Some("0.26.0"));
        assert_eq!(package_id_name(git).as_deref(), Some("bevy_enhanced_input"));
        let named = "git+https://github.com/o/avian?rev=252aac49#avian3d@0.8.0-dev";
        assert_eq!(package_id_name(named).as_deref(), Some("avian3d"));
    }

    #[test]
    fn manifest_round_trips() {
        let dir = std::env::temp_dir().join("jackdaw_manifest_test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("manifest.txt");
        let mut artifacts = BTreeMap::new();
        artifacts.insert(
            ("glam".to_string(), "0.32.1".to_string()),
            "/sdk/deps/libglam-abc.rlib".to_string(),
        );
        let features = BTreeMap::from([(
            ("glam".to_string(), "0.32.1".to_string()),
            BTreeSet::from(["std".to_string(), "serde".to_string()]),
        )]);
        let manifest = SdkManifest {
            artifacts,
            features,
        };
        manifest.write(&path).unwrap();
        let back = SdkManifest::load(&path).unwrap();
        assert_eq!(
            back.features("glam", "0.32.1"),
            Some(&BTreeSet::from(["serde".to_string(), "std".to_string()]))
        );
        assert_eq!(
            back.artifact("glam", "0.32.1"),
            Some("/sdk/deps/libglam-abc.rlib")
        );
    }

    #[test]
    fn resolve_artifact_absolute_passthrough_basename_rebases() {
        let root = std::env::temp_dir().join("jackdaw_resolve_artifact");
        let deps = root.join("sdk/x86_64/deps");
        let built = root.join("target/x86_64/release/deps/libglam-abc.rlib");
        // Dev/bootstrap manifests store absolute paths: used verbatim.
        assert_eq!(
            PathBuf::from(resolve_artifact(&built.to_string_lossy(), &deps)),
            built
        );
        // A shipped manifest stores basenames, rebased onto the install deps.
        assert_eq!(
            PathBuf::from(resolve_artifact("libglam-abc.rlib", &deps)),
            deps.join("libglam-abc.rlib")
        );
    }

    fn package_id(spec: &str) -> String {
        format!("registry+https://github.com/rust-lang/crates.io-index#{spec}")
    }

    /// A `cargo metadata` document over `nodes`, each `("name@version",
    /// deps)` with deps spelled the same way. The first node is the
    /// workspace member, as the generated shim is of its own workspace.
    /// A name in `proc_macros` is reported the way cargo reports a
    /// proc-macro package.
    fn metadata(nodes: &[(&str, &[&str])], proc_macros: &[&str]) -> serde_json::Value {
        let packages: Vec<_> = nodes
            .iter()
            .map(|(spec, _)| {
                let name = spec.split('@').next().unwrap_or(spec);
                let kind = if proc_macros.contains(&name) {
                    "proc-macro"
                } else {
                    "lib"
                };
                serde_json::json!({ "id": package_id(spec), "targets": [{ "kind": [kind] }] })
            })
            .collect();
        let resolved: Vec<_> = nodes
            .iter()
            .map(|(spec, deps)| {
                let deps: Vec<_> = deps
                    .iter()
                    .map(|dep| {
                        serde_json::json!({
                            "name": dep.split('@').next().unwrap_or(dep).replace('-', "_"),
                            "pkg": package_id(dep),
                            "dep_kinds": [{ "kind": null, "target": null }],
                        })
                    })
                    .collect();
                serde_json::json!({ "id": package_id(spec), "deps": deps })
            })
            .collect();
        serde_json::json!({
            "packages": packages,
            "workspace_members": [package_id(nodes[0].0)],
            "resolve": { "nodes": resolved, "root": package_id(nodes[0].0) },
        })
    }

    fn sdk_manifest(entries: &[&str]) -> SdkManifest {
        let artifacts = entries
            .iter()
            .map(|spec| {
                let (name, version) = spec.split_once('@').expect("name@version");
                (
                    (name.to_string(), version.to_string()),
                    format!("lib{name}-abc.rlib"),
                )
            })
            .collect();
        SdkManifest {
            artifacts,
            features: BTreeMap::new(),
        }
    }

    fn shadows(metadata: &serde_json::Value, manifest: &SdkManifest) -> Vec<String> {
        shadow_names(metadata, manifest).into_iter().collect()
    }

    /// The E0460/E0463 failure this walk exists to prevent, in the shape
    /// it was reported in: the SDK holds `tokio`, but the project asks
    /// tokio for `net` and `signal`, so tokio pulls two crates the SDK's
    /// narrower tokio never had. Left out of the shadow set, those two
    /// compile with their `libc` edge redirected onto the SDK's while
    /// tokio's own shadow compiles against the project's, and tokio's
    /// single rustc invocation needs both.
    #[test]
    fn a_shadow_crates_uncovered_dependencies_are_shadows_too() {
        let graph = metadata(
            &[
                ("shim@0.0.0", &["tokio@1.52.0"]),
                (
                    "tokio@1.52.0",
                    &[
                        "libc@0.2.185",
                        "signal-hook-registry@1.4.8",
                        "socket2@0.6.4",
                    ],
                ),
                ("signal-hook-registry@1.4.8", &["libc@0.2.185"]),
                ("socket2@0.6.4", &["libc@0.2.185"]),
                ("libc@0.2.185", &[]),
            ],
            &[],
        );
        let manifest = sdk_manifest(&["tokio@1.52.0", "libc@0.2.185"]);
        assert_eq!(
            shadows(&graph, &manifest),
            ["libc", "signal_hook_registry", "socket2", "tokio"],
            "a shadow's own dependencies have to be shadows for its compile to resolve"
        );
    }

    /// The wrapper knows only the name of the crate it is compiling, so
    /// a manifest entry speaks for every version of that name in the
    /// graph, including one the SDK does not hold. That is survivable -
    /// a consumer of the unheld version redirects nowhere and links the
    /// vanilla artifact - but only if the closing walk follows that
    /// version's dependencies too.
    #[test]
    fn a_version_the_sdk_does_not_hold_still_brings_its_dependencies_in() {
        let graph = metadata(
            &[
                ("shim@0.0.0", &["my-game@0.1.0"]),
                ("my-game@0.1.0", &["tokio@1.53.1"]),
                ("tokio@1.53.1", &["libc@0.2.185", "socket2@0.6.4"]),
                ("socket2@0.6.4", &["libc@0.2.185"]),
                ("libc@0.2.185", &[]),
            ],
            &[],
        );
        let manifest = sdk_manifest(&["tokio@1.52.0", "libc@0.2.185"]);
        assert_eq!(shadows(&graph, &manifest), ["libc", "socket2", "tokio"]);
    }

    /// The SDK's whole closure has to stay shared, and a closure that is
    /// entirely covered adds nothing to the set. A fix that narrowed it
    /// instead would take bevy out, and every crate that redirects onto
    /// the SDK's bevy today would compile its own.
    #[test]
    fn the_sdks_own_closure_stays_shadowed() {
        let graph = metadata(
            &[
                ("shim@0.0.0", &["bevy@0.19.0", "my-game@0.1.0"]),
                ("my-game@0.1.0", &["bevy@0.19.0"]),
                ("bevy@0.19.0", &["bevy_ecs@0.19.0", "glam@0.32.1"]),
                ("bevy_ecs@0.19.0", &["glam@0.32.1"]),
                ("glam@0.32.1", &[]),
            ],
            &[],
        );
        let manifest = sdk_manifest(&["bevy@0.19.0", "bevy_ecs@0.19.0", "glam@0.32.1"]);
        assert_eq!(shadows(&graph, &manifest), ["bevy", "bevy_ecs", "glam"]);
    }

    /// A crate the project links directly and a shadow links too has to
    /// be a shadow. The redirected consumer can still resolve it - its
    /// search path holds the project's deps dir as well as the SDK's -
    /// where the shadow consumer has no way to reach a redirected
    /// artifact at all, and reports it as `can't find crate`.
    #[test]
    fn a_crate_both_worlds_link_is_left_to_the_shadow_side() {
        let graph = metadata(
            &[
                ("shim@0.0.0", &["my-game@0.1.0"]),
                ("my-game@0.1.0", &["socket2@0.6.4", "tokio@1.52.0"]),
                ("tokio@1.52.0", &["socket2@0.6.4"]),
                ("socket2@0.6.4", &["libc@0.2.185"]),
                ("libc@0.2.185", &[]),
            ],
            &[],
        );
        let manifest = sdk_manifest(&["tokio@1.52.0", "libc@0.2.185"]);
        assert_eq!(shadows(&graph, &manifest), ["libc", "socket2", "tokio"]);
    }

    /// Proc-macro crates and build dependencies compile as host units,
    /// which the wrapper passes through whatever the plan says. Walking
    /// into them would grow the set by a chain of crates whose answer
    /// cannot matter.
    #[test]
    fn host_side_edges_are_not_followed() {
        let mut graph = metadata(
            &[
                ("shim@0.0.0", &["my-game@0.1.0"]),
                ("my-game@0.1.0", &["serde@1.0.228"]),
                ("serde@1.0.228", &["serde_derive@1.0.228"]),
                ("serde_derive@1.0.228", &["syn@2.0.117"]),
                ("syn@2.0.117", &[]),
                ("cc@1.2.60", &[]),
            ],
            &["serde_derive"],
        );
        // serde builds `cc`, and derives through a proc macro.
        graph["resolve"]["nodes"][2]["deps"] = serde_json::json!([
            { "name": "serde_derive", "pkg": package_id("serde_derive@1.0.228"),
              "dep_kinds": [{ "kind": null, "target": null }] },
            { "name": "cc", "pkg": package_id("cc@1.2.60"),
              "dep_kinds": [{ "kind": "build", "target": null }] },
        ]);
        let manifest = sdk_manifest(&["serde@1.0.228"]);
        assert_eq!(shadows(&graph, &manifest), ["serde"]);
    }

    /// Both halves of the plan, over one graph: an edge line per covered
    /// dependency edge and the shadow set under it. The `replaced:`
    /// lines were once one per manifest entry regardless of the graph,
    /// which is what let a crate the SDK does not hold be treated as
    /// one.
    #[test]
    fn the_plan_pairs_covered_edges_with_the_shadow_set() {
        let deps_dir = std::env::temp_dir().join(format!("jackdaw_plan_{}", std::process::id()));
        std::fs::create_dir_all(&deps_dir).unwrap();
        std::fs::write(deps_dir.join("libglam-abc.rlib"), b"rlib").unwrap();

        let graph = metadata(
            &[
                ("shim@0.0.0", &["my-game@0.1.0"]),
                ("my-game@0.1.0", &["glam@0.32.1"]),
                ("glam@0.32.1", &[]),
            ],
            &[],
        );
        let manifest = sdk_manifest(&["glam@0.32.1"]);
        let (contents, edges) = plan_contents(&graph, &manifest, &deps_dir).unwrap();
        let contents = String::from_utf8(contents).unwrap();

        assert_eq!(edges, 1, "{contents}");
        let resolved = resolve_artifact("libglam-abc.rlib", &deps_dir);
        assert!(
            contents.contains(&format!("my_game@0.1.0:glam={resolved}\n")),
            "{contents}"
        );
        assert!(contents.contains("replaced:glam\n"), "{contents}");
        assert!(!contents.contains("replaced:my_game"), "{contents}");
        assert!(!contents.contains("replaced:shim"), "{contents}");

        let _ = std::fs::remove_dir_all(&deps_dir);
    }

    /// Resolve `features` for package `spec` in `graph`.
    fn with_features(graph: &mut serde_json::Value, spec: &str, features: &[&str]) {
        let id = package_id(spec);
        for node in graph["resolve"]["nodes"].as_array_mut().unwrap() {
            if node["id"] == id.as_str() {
                node["features"] = serde_json::json!(features);
            }
        }
    }

    fn sdk_features(manifest: &mut SdkManifest, spec: &str, features: &[&str]) {
        let (name, version) = spec.split_once('@').unwrap();
        manifest.features.insert(
            (name.to_string(), version.to_string()),
            features.iter().map(ToString::to_string).collect(),
        );
    }

    fn local(graph: &serde_json::Value, manifest: &SdkManifest) -> Vec<String> {
        built_locally(graph, manifest)
            .iter()
            .filter_map(|id| package_id_name(id))
            .collect()
    }

    /// rapier asks `profiling` for `procmacros`, which the SDK's build
    /// of it lacks, so rapier links the project's own `profiling`. wgpu
    /// links it beside `wgpu_core`, which is built on it, but wgpu is a
    /// shadow and compiles against the project's copies of both.
    #[test]
    fn a_crate_wanting_features_the_sdk_lacks_is_built_locally() {
        let mut graph = metadata(
            &[
                ("shim@0.0.0", &["rapier3d@0.36.1", "wgpu@30.0.1"]),
                ("rapier3d@0.36.1", &["profiling@1.0.18", "log@0.4.28"]),
                ("wgpu@30.0.1", &["profiling@1.0.18", "wgpu-core@30.0.1"]),
                ("wgpu-core@30.0.1", &["profiling@1.0.18"]),
                ("profiling@1.0.18", &[]),
                ("log@0.4.28", &[]),
            ],
            &[],
        );
        with_features(&mut graph, "profiling@1.0.18", &["default", "procmacros"]);
        with_features(&mut graph, "log@0.4.28", &["std"]);
        let mut manifest = sdk_manifest(&[
            "profiling@1.0.18",
            "log@0.4.28",
            "wgpu@30.0.1",
            "wgpu_core@30.0.1",
        ]);
        sdk_features(&mut manifest, "profiling@1.0.18", &[]);
        sdk_features(&mut manifest, "log@0.4.28", &["std"]);
        assert_eq!(local(&graph, &manifest), ["profiling"]);

        let deps_dir =
            std::env::temp_dir().join(format!("jackdaw_plan_local_{}", std::process::id()));
        std::fs::create_dir_all(&deps_dir).unwrap();
        for name in ["profiling", "log", "wgpu", "wgpu_core"] {
            std::fs::write(deps_dir.join(format!("lib{name}-abc.rlib")), b"rlib").unwrap();
        }
        let (contents, _) = plan_contents(&graph, &manifest, &deps_dir).unwrap();
        let contents = String::from_utf8(contents).unwrap();
        let _ = std::fs::remove_dir_all(&deps_dir);
        assert!(contents.contains("rapier3d@0.36.1:log="), "{contents}");
        assert!(!contents.contains(":profiling="), "{contents}");
        assert!(contents.contains("replaced:profiling\n"), "{contents}");
    }

    /// A consumer that links the crate and an SDK crate built on it
    /// would see two copies, so the crate stays redirected.
    #[test]
    fn a_crate_an_sdk_crate_hands_to_the_same_consumer_stays_redirected() {
        let mut graph = metadata(
            &[
                ("shim@0.0.0", &["my-game@0.1.0"]),
                ("my-game@0.1.0", &["glam@0.33.0", "bevy_math@0.20.0"]),
                ("bevy_math@0.20.0", &["glam@0.33.0"]),
                ("glam@0.33.0", &[]),
            ],
            &[],
        );
        with_features(&mut graph, "glam@0.33.0", &["std", "mint"]);
        let mut manifest = sdk_manifest(&["glam@0.33.0", "bevy_math@0.20.0"]);
        sdk_features(&mut manifest, "glam@0.33.0", &["std"]);
        assert!(local(&graph, &manifest).is_empty());
    }

    /// The editor shares Bevy's types with the game, so a Bevy crate
    /// always comes from the SDK, whatever features the game asks for.
    #[test]
    fn a_bevy_crate_always_comes_from_the_sdk() {
        let mut graph = metadata(
            &[
                ("shim@0.0.0", &["my-game@0.1.0"]),
                ("my-game@0.1.0", &["bevy@0.20.0"]),
                ("bevy@0.20.0", &[]),
            ],
            &[],
        );
        with_features(&mut graph, "bevy@0.20.0", &["std", "bevy_audio"]);
        graph["packages"][2]["repository"] = serde_json::json!(BEVY_REPOSITORY);
        let mut manifest = sdk_manifest(&["bevy@0.20.0"]);
        sdk_features(&mut manifest, "bevy@0.20.0", &["std"]);
        assert!(local(&graph, &manifest).is_empty());
    }

    /// An SDK from before features were recorded redirects every covered
    /// edge, as it always did.
    #[test]
    fn an_sdk_without_recorded_features_redirects_as_before() {
        let mut graph = metadata(
            &[
                ("shim@0.0.0", &["rapier3d@0.36.1"]),
                ("rapier3d@0.36.1", &["profiling@1.0.18"]),
                ("profiling@1.0.18", &[]),
            ],
            &[],
        );
        with_features(&mut graph, "profiling@1.0.18", &["procmacros"]);
        let manifest = sdk_manifest(&["profiling@1.0.18"]);
        assert!(local(&graph, &manifest).is_empty());
    }

    /// rustc runs from the shim's directory, so a relative result would
    /// name a file that is not there and fail the compile against a
    /// crate the user never mentioned.
    #[test]
    fn a_relative_deps_dir_still_resolves_to_an_absolute_artifact() {
        let resolved = resolve_artifact("libglam-abc.rlib", Path::new("./target/sdk/deps"));
        assert!(
            Path::new(&resolved).is_absolute(),
            "{resolved} has to be absolute"
        );
        assert!(resolved.ends_with("libglam-abc.rlib"), "{resolved}");
    }
}

/// The directory trees whose contents exist only because this build ran:
/// the target directory (where build scripts compile native code into
/// their `OUT_DIR`) and the cargo home (where crates such as the
/// `windows` family ship prebuilt import libraries). A link search path
/// under either travels with the SDK; anything else belongs to the
/// machine and is already on the consumer's default search path.
/// Roots are absolutised because the paths they are matched against
/// are: cargo reports an absolute `linked_paths`, while the SDK's own
/// dirs are only as absolute as the caller made them. `cargo xtask
/// bundle --workspace .` gives a relative root, and a relative root
/// matches no absolute path at all, so the filter would silently drop
/// every entry and the SDK would ship without the search paths a
/// consumer's link needs.
fn build_private_roots(sdk: &SdkPaths) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    // The SDK dylib sits in `<target>/<triple>/<profile>`, which holds the
    // build directories under `build/`.
    if let Some(profile_dir) = sdk.dylib.parent() {
        roots.push(absolute(profile_dir));
    }
    let cargo_home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|home| PathBuf::from(home).join(".cargo"))
        })
        .map(|home| absolute(&home));
    roots.extend(cargo_home);
    roots
}

/// `path` resolved against the current directory, with symlinks
/// followed where it exists. Falls back to the path as given rather
/// than failing: a root that cannot be resolved still matches whatever
/// it literally prefixes.
fn absolute(path: &Path) -> PathBuf {
    std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf())
}

fn private_to_this_build(path: &Path, roots: &[PathBuf]) -> bool {
    let resolved = absolute(path);
    roots
        .iter()
        .any(|root| resolved.starts_with(root) || path.starts_with(root))
}

/// Whether a reported build output is a library a consumer's compile
/// can load: an rlib, its metadata, or a shared library.
fn is_library_file(path: &str) -> bool {
    path.ends_with(".rlib")
        || path.ends_with(".rmeta")
        || path.ends_with(std::env::consts::DLL_SUFFIX)
}

/// Where the proc-macro dylib list sits, beside the manifest it was
/// captured with.
pub fn host_deps_path(manifest: &Path) -> PathBuf {
    manifest.with_file_name("jackdaw_sdk_host_deps.txt")
}

/// The exact proc-macro dylibs the SDK build produced, if recorded.
/// Absent means an SDK from before this was captured; the caller falls
/// back to staging the whole host deps directory.
pub fn read_host_deps(manifest: &Path) -> Vec<String> {
    std::fs::read_to_string(host_deps_path(manifest))
        .map(|text| {
            text.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn write_lines(path: &Path, lines: &BTreeSet<String>) -> Result<(), PlanError> {
    let contents: String = lines.iter().map(|l| format!("{l}\n")).collect();
    if std::fs::read_to_string(path).ok().as_deref() != Some(contents.as_str()) {
        std::fs::write(path, contents)?;
    }
    Ok(())
}

/// Where the native link search paths sit, beside the manifest they were
/// captured with.
pub fn link_paths_path(manifest: &Path) -> PathBuf {
    manifest.with_file_name("jackdaw_sdk_link_paths.txt")
}

/// Record the directories a consumer's linker needs on its search path,
/// one per line. Written even when empty, so a stale file from an
/// earlier SDK never outlives the build that produced it.
fn write_link_paths(path: &Path, paths: &BTreeSet<String>) -> Result<(), PlanError> {
    let contents: String = paths.iter().map(|p| format!("{p}\n")).collect();
    if std::fs::read_to_string(path).ok().as_deref() != Some(contents.as_str()) {
        std::fs::write(path, contents)?;
    }
    Ok(())
}

/// The native search paths recorded for this SDK, if any. Absent or
/// unreadable means none, which is the correct answer for an SDK built
/// before this was captured.
pub fn read_link_paths(manifest: &Path) -> Vec<String> {
    std::fs::read_to_string(link_paths_path(manifest))
        .map(|text| {
            text.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Where the features each SDK artifact was compiled with sit, beside
/// the manifest.
pub fn features_path(manifest: &Path) -> PathBuf {
    manifest.with_file_name("jackdaw_sdk_features.txt")
}

/// `name version feature,feature` lines, keyed by name and version.
/// Absent means an SDK from before features were recorded.
fn read_features(path: &Path) -> BTreeMap<(String, String), BTreeSet<String>> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    text.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, ' ');
            let (name, version) = (parts.next()?, parts.next()?);
            let features = parts
                .next()
                .unwrap_or_default()
                .split(',')
                .filter(|feature| !feature.is_empty())
                .map(str::to_string)
                .collect();
            Some(((name.to_string(), version.to_string()), features))
        })
        .collect()
}

#[cfg(test)]
mod link_path_tests {
    use super::*;

    /// Cargo reports these as `kind=path`, and a consumer needs the bare
    /// directory. An SDK built before this was captured has no file, and
    /// must read as "none" rather than failing.
    #[test]
    fn link_paths_round_trip_and_tolerate_absence() {
        let dir = std::env::temp_dir().join(format!("jackdaw_linkpaths_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = dir.join("jackdaw_sdk_manifest.txt");

        assert!(
            read_link_paths(&manifest).is_empty(),
            "an SDK with no recorded paths reports none"
        );

        let mut paths = BTreeSet::new();
        paths.insert("/sdk/windows_x86_64_msvc/lib".to_string());
        paths.insert("/sdk/other/lib".to_string());
        write_link_paths(&link_paths_path(&manifest), &paths).unwrap();

        let read = read_link_paths(&manifest);
        assert_eq!(read.len(), 2, "{read:?}");
        assert!(read.contains(&"/sdk/windows_x86_64_msvc/lib".to_string()));

        // Rewriting with none clears it, so a stale list cannot outlive
        // the build that produced it.
        write_link_paths(&link_paths_path(&manifest), &BTreeSet::new()).unwrap();
        assert!(read_link_paths(&manifest).is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A build script that ran pkg-config emits system directories, and
    /// the bundler copies every archive in a directory it is given. Left
    /// unfiltered, `/usr/lib/x86_64-linux-gnu/libc.a` ships in the SDK
    /// and shadows the sysroot's shared libc, which fails a project's
    /// dylib link on `R_X86_64_TPOFF32` relocations.
    #[test]
    fn only_directories_this_build_created_are_recorded() {
        let roots = vec![
            PathBuf::from("/work/target/x86_64-unknown-linux-gnu/release"),
            PathBuf::from("/home/user/.cargo"),
        ];
        for private in [
            "/work/target/x86_64-unknown-linux-gnu/release/build/blake3-abc/out",
            "/home/user/.cargo/registry/src/index.crates.io-1/windows_x86_64_msvc-0.52.6/lib",
        ] {
            assert!(
                private_to_this_build(Path::new(private), &roots),
                "{private} exists only where this build ran"
            );
        }
        for system in [
            "/usr/lib/x86_64-linux-gnu",
            "/usr/local/lib",
            "/opt/homebrew/lib",
        ] {
            assert!(
                !private_to_this_build(Path::new(system), &roots),
                "{system} belongs to the machine, not the SDK"
            );
        }
    }

    /// `cargo xtask bundle --workspace .` resolves the SDK under a
    /// relative root while cargo reports `linked_paths` absolute. Left
    /// literal, the two never match and every path is dropped, which
    /// costs a consumer the search paths its link needs and shows up
    /// only as a bare library name the linker cannot find.
    #[test]
    fn a_relative_root_still_matches_the_absolute_path_cargo_reports() {
        let cwd = std::env::current_dir().expect("a current dir");
        let roots =
            build_private_roots(&SdkPaths::for_workspace_profile(Path::new("."), "release"));
        let out_dir = cwd
            .join("target")
            .join(crate::sdk_paths::host_triple())
            .join("release/build/blake3-abc/out");
        assert!(
            private_to_this_build(&out_dir, &roots),
            "{} is under the relative root {:?}",
            out_dir.display(),
            roots
        );
        assert!(
            !private_to_this_build(Path::new("/usr/lib"), &roots),
            "a system dir is still not this build's"
        );
    }

    /// The file sits beside the manifest so both travel together, in a
    /// bundle or a cache.
    #[test]
    fn the_link_path_file_sits_beside_the_manifest() {
        let manifest = Path::new("/sdk/x86_64/jackdaw_sdk_manifest.txt");
        assert_eq!(
            link_paths_path(manifest),
            Path::new("/sdk/x86_64/jackdaw_sdk_link_paths.txt")
        );
    }
}

#[cfg(test)]
mod triple_dir_tests {
    /// Cargo emits artifact paths with the platform's own separator.
    /// Matching only forward slashes discarded every artifact on
    /// Windows, so the manifest came out empty and the redirect plan had
    /// nothing to redirect.
    #[test]
    fn the_triple_dir_matches_either_separator() {
        let triple = "x86_64-pc-windows-msvc";
        let matches = |path: &str| {
            path.contains(&format!("/{triple}/")) || path.contains(&format!("\\{triple}\\"))
        };

        assert!(matches(
            "D:\\a\\jackdaw\\target\\x86_64-pc-windows-msvc\\debug\\deps\\libbevy.rlib"
        ));
        assert!(matches(
            "/home/joe/jackdaw/target/x86_64-pc-windows-msvc/debug/deps/libbevy.rlib"
        ));
        // A host-side unit is not in the triple dir and must stay out.
        assert!(!matches(
            "D:\\a\\jackdaw\\target\\debug\\deps\\libbevy.rlib"
        ));
        assert!(!matches("/home/joe/jackdaw/target/debug/deps/libbevy.rlib"));
    }
}

#[cfg(test)]
mod staging_tests {
    use super::*;
    use crate::sdk_paths::host_triple;

    fn touch(path: &Path) -> String {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, path.to_string_lossy().as_bytes()).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn artifact(package_id: &str, kind: &str, files: &[&str]) -> String {
        serde_json::json!({
            "reason": "compiler-artifact",
            "package_id": package_id,
            "target": { "kind": [kind] },
            "features": [],
            "filenames": files,
        })
        .to_string()
    }

    fn dylib(name: &str) -> String {
        format!(
            "{}{name}{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        )
    }

    /// The SDK's libraries, spread across one directory per unit, end up
    /// in the SDK's two flat directories, and the manifest and macro list
    /// name the staged copies. Host-side libraries, binaries and files an
    /// earlier build left behind stay out.
    #[test]
    fn a_build_is_staged_into_the_sdks_library_directories() {
        let root = tempfile::tempdir().unwrap();
        let sdk = SdkPaths::for_workspace_profile(root.path(), "debug");
        let target_side = root.path().join("target").join(host_triple()).join("debug");
        let host_side = root.path().join("target").join("debug");

        let glam_old = touch(&target_side.join("build/glam/aaa/out/libglam-aaa.rlib"));
        let glam_old_meta = touch(&target_side.join("build/glam/aaa/out/libglam-aaa.rmeta"));
        let glam_new = touch(&target_side.join("build/glam/bbb/out/libglam-bbb.rlib"));
        let editor_only =
            touch(&target_side.join("build/editor_only/ccc/out/libeditor_only-ccc.rlib"));
        let runtime = touch(&target_side.join(dylib("bevy_dylib")));
        let binary = touch(&target_side.join("jackdaw"));
        let host_lib = touch(&host_side.join("build/syn/ddd/out/libsyn-ddd.rlib"));
        let proc_macro = touch(&host_side.join("build/pm/eee/out").join(dylib("pm-eee")));
        touch(&sdk.deps.join("libstale-fff.rlib"));

        let registry = "registry+https://github.com/rust-lang/crates.io-index";
        let messages = [
            artifact(
                &format!("{registry}#glam@0.33.0"),
                "lib",
                &[&glam_old, &glam_old_meta],
            ),
            artifact(&format!("{registry}#glam@0.34.0"), "lib", &[&glam_new]),
            artifact("path+file:///w/editor_only#0.1.0", "lib", &[&editor_only]),
            artifact(
                &format!("{registry}#bevy_dylib@0.19.0"),
                "dylib",
                &[&runtime],
            ),
            artifact("path+file:///w/jackdaw#0.1.0", "bin", &[&binary]),
            artifact(&format!("{registry}#syn@2.0.0"), "lib", &[&host_lib]),
            artifact("path+file:///w/pm#0.1.0", "proc-macro", &[&proc_macro]),
        ]
        .join("\n");
        let closure: BTreeSet<(String, String)> = [("glam", "0.33.0"), ("glam", "0.34.0")]
            .into_iter()
            .map(|(name, version)| (name.to_string(), version.to_string()))
            .collect();

        let manifest = SdkManifest::from_closure_messages(&sdk, &closure, &messages).unwrap();

        let staged: BTreeSet<String> = std::fs::read_dir(&sdk.deps)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        let expected: BTreeSet<String> = [
            "libglam-aaa.rlib".to_string(),
            "libglam-aaa.rmeta".to_string(),
            "libglam-bbb.rlib".to_string(),
            "libeditor_only-ccc.rlib".to_string(),
            dylib("bevy_dylib"),
        ]
        .into_iter()
        .collect();
        assert_eq!(staged, expected);
        assert!(sdk.host_deps.join(dylib("pm-eee")).is_file());

        let deps = std::path::absolute(&sdk.deps).unwrap();
        assert_eq!(
            manifest.artifact("glam", "0.33.0").map(PathBuf::from),
            Some(deps.join("libglam-aaa.rlib"))
        );
        assert_eq!(
            manifest.artifact("glam", "0.34.0").map(PathBuf::from),
            Some(deps.join("libglam-bbb.rlib"))
        );
        assert!(manifest.missing_artifacts(10).is_empty());
        let host_deps = std::path::absolute(&sdk.host_deps).unwrap();
        assert_eq!(
            read_host_deps(&sdk.manifest),
            [host_deps
                .join(dylib("pm-eee"))
                .to_string_lossy()
                .into_owned()]
        );
    }
}
