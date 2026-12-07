//! Keeping every dependency on a registry release, apart from Bevy itself.
//!
//! Jackdaw's main branch tracks Bevy's: the bevy crates may come from
//! [`BEVY_GIT`] on its `main` branch, spelled the same way everywhere, and the
//! lockfiles pin that branch to one commit. The only other git sources are the
//! [`FORKS`] of crates with no release for Bevy main, each on its `bevy-main`
//! branch. A fork of a crate that is only depended on through other crates
//! comes in by `[patch.crates-io]`, and only in the workspaces it names. No
//! other manifest entry in the repository, `integrations/` included, may take
//! a dependency from git or patch one in, and no module may add one to a game.
//! An integration whose upstream has no release for the current Bevy is kept
//! and marked unavailable instead.

use std::path::{Path, PathBuf};
use std::process::Command;

use jackdaw_project_build::modules::ModuleCatalog;

/// The one repository a dependency may come from by git.
pub const BEVY_GIT: &str = "https://github.com/bevyengine/bevy";

/// The branch of [`BEVY_GIT`] the bevy crates track.
pub const BEVY_BRANCH: &str = "main";

/// A fork of a crate with no release for Bevy main.
pub struct Fork {
    /// The repository.
    pub git: &'static str,
    /// The branch that follows Bevy main.
    pub branch: &'static str,
    /// The crates taken from it.
    pub crates: &'static [&'static str],
    /// The workspace manifests that take the crates from it through
    /// `[patch.crates-io]` in place of their registry release. Empty for a
    /// fork that is depended on directly.
    pub patched_in: &'static [&'static str],
}

/// The forks a dependency may come from by git besides [`BEVY_GIT`].
pub const FORKS: [Fork; 5] = [
    Fork {
        git: "https://github.com/jbuehler23/avian",
        branch: "bevy-main",
        crates: &["avian2d", "avian3d", "avian_derive"],
        patched_in: &[],
    },
    Fork {
        git: "https://github.com/jbuehler23/bevy_heavy",
        branch: "bevy-main",
        crates: &["bevy_heavy"],
        patched_in: &[],
    },
    Fork {
        git: "https://github.com/jbuehler23/bevy_transform_interpolation",
        branch: "bevy-main",
        crates: &["bevy_transform_interpolation"],
        patched_in: &[],
    },
    Fork {
        git: "https://github.com/jbuehler23/glam_matrix_extras",
        branch: "bevy-main",
        crates: &["glam_matrix_extras"],
        patched_in: &[],
    },
    Fork {
        git: "https://github.com/jbuehler23/glamx",
        branch: "bevy-main",
        crates: &["glamx"],
        patched_in: &["integrations/physics/Cargo.toml"],
    },
];

/// The one of the [`FORKS`] the crate `name` from `git` on `branch` comes
/// from, if any.
pub fn fork(name: &str, git: Option<&str>, branch: Option<&str>) -> Option<&'static Fork> {
    FORKS.iter().find(|fork| {
        Some(fork.git) == git && Some(fork.branch) == branch && fork.crates.contains(&name)
    })
}

/// Whether the crate `name` from `git` on `branch` is one of the [`FORKS`]
/// that is depended on directly.
pub fn is_fork(name: &str, git: Option<&str>, branch: Option<&str>) -> bool {
    fork(name, git, branch).is_some_and(|fork| fork.patched_in.is_empty())
}

/// Check every tracked `Cargo.toml`, every tracked `Cargo.lock` and the
/// module catalog.
pub fn cmd() -> bool {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let (manifests, lockfiles) = match (
        tracked(&root, &["Cargo.toml", "**/Cargo.toml"]),
        tracked(&root, &["Cargo.lock", "**/Cargo.lock"]),
    ) {
        (Ok(manifests), Ok(lockfiles)) => (manifests, lockfiles),
        (Err(error), _) | (_, Err(error)) => {
            eprintln!("list manifests: {error}");
            return false;
        }
    };
    let mut ok = true;
    for manifest in &manifests {
        let Some(table) = read_toml(&root, manifest) else {
            ok = false;
            continue;
        };
        for problem in git_sources(&table, manifest) {
            eprintln!("{}: {problem}", manifest.display());
            ok = false;
        }
    }
    let mut pinned: Option<(String, PathBuf)> = None;
    for lockfile in &lockfiles {
        let Some(table) = read_toml(&root, lockfile) else {
            ok = false;
            continue;
        };
        match bevy_commit(&table) {
            Err(problem) => {
                eprintln!("{}: {problem}", lockfile.display());
                ok = false;
            }
            Ok(None) => {}
            Ok(Some(commit)) => match &pinned {
                Some((first, at)) if *first != commit => {
                    eprintln!(
                        "{} pins bevy to {commit}, {} to {first}",
                        lockfile.display(),
                        at.display()
                    );
                    ok = false;
                }
                Some(_) => {}
                None => pinned = Some((commit, lockfile.clone())),
            },
        }
    }
    for module in ModuleCatalog::builtin().modules() {
        for krate in module.crates.iter().filter(|krate| {
            krate.git.is_some()
                && (krate.rev.is_some()
                    || !is_fork(&krate.name, krate.git.as_deref(), krate.branch.as_deref()))
        }) {
            eprintln!("module {} adds {} to games from git", module.id, krate.name);
            ok = false;
        }
    }
    if ok {
        let at = pinned.map_or_else(String::new, |(commit, _)| format!(" at {commit}"));
        eprintln!(
            "{} manifests and the module catalog take nothing from git but bevy {BEVY_BRANCH}{at} and the bevy-main forks",
            manifests.len()
        );
    }
    ok
}

fn read_toml(root: &Path, path: &Path) -> Option<toml::Table> {
    let text = std::fs::read_to_string(root.join(path))
        .map_err(|error| eprintln!("{}: {error}", path.display()))
        .ok()?;
    toml::from_str(&text)
        .map_err(|error| eprintln!("{}: {error}", path.display()))
        .ok()
}

fn tracked(root: &Path, patterns: &[&str]) -> Result<Vec<PathBuf>, String> {
    let output = Command::new("git")
        .args(["ls-files", "-z", "--"])
        .args(patterns)
        .current_dir(root)
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    Ok(output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(String::from_utf8_lossy(path).into_owned()))
        .collect())
}

/// What is wrong with the git sources in `manifest`, read from `path`
/// relative to the repository root: each dependency taken from git other than
/// a bevy crate on [`BEVY_GIT`] `main` or a fork, and every crate it patches
/// other than a fork patched in at `path`.
pub fn git_sources(manifest: &toml::Table, path: &Path) -> Vec<String> {
    const SECTIONS: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];
    let mut tables: Vec<&toml::Table> = SECTIONS
        .iter()
        .filter_map(|section| manifest.get(*section)?.as_table())
        .collect();
    if let Some(workspace) = manifest.get("workspace").and_then(toml::Value::as_table)
        && let Some(dependencies) = workspace
            .get("dependencies")
            .and_then(toml::Value::as_table)
    {
        tables.push(dependencies);
    }
    for target in manifest
        .get("target")
        .and_then(toml::Value::as_table)
        .into_iter()
        .flat_map(toml::Table::values)
        .filter_map(toml::Value::as_table)
    {
        tables.extend(
            SECTIONS
                .iter()
                .filter_map(|section| target.get(*section)?.as_table()),
        );
    }
    let mut problems: Vec<String> = tables
        .into_iter()
        .flatten()
        .filter_map(|(name, spec)| {
            let spec = spec.as_table().filter(|spec| spec.contains_key("git"))?;
            (!is_tracked_bevy(name, spec) && !is_tracked_fork(name, spec)).then(|| {
                if name.starts_with("bevy") && spec.get("git").and_then(toml::Value::as_str) == Some(BEVY_GIT) {
                    format!("{name} must track bevy as {{ git = \"{BEVY_GIT}\", branch = \"{BEVY_BRANCH}\" }}")
                } else {
                    format!("{name} comes from git")
                }
            })
        })
        .collect();
    for (registry, entries) in manifest
        .get("patch")
        .and_then(toml::Value::as_table)
        .into_iter()
        .flatten()
    {
        let Some(entries) = entries.as_table() else {
            continue;
        };
        for (name, spec) in entries {
            let allowed = registry == "crates-io"
                && spec
                    .as_table()
                    .is_some_and(|spec| is_patched_fork(name, spec, path));
            if !allowed {
                problems.push(format!("{name} is patched"));
            }
        }
    }
    problems.sort();
    problems.dedup();
    problems
}

/// Whether `spec` takes the bevy crate `name` from [`BEVY_GIT`] on
/// [`BEVY_BRANCH`], with nothing else pinning or renaming it.
fn is_tracked_bevy(name: &str, spec: &toml::Table) -> bool {
    name.starts_with("bevy")
        && spec.get("git").and_then(toml::Value::as_str) == Some(BEVY_GIT)
        && spec.get("branch").and_then(toml::Value::as_str) == Some(BEVY_BRANCH)
        && !["rev", "tag", "package", "version"]
            .iter()
            .any(|key| spec.contains_key(*key))
}

/// Whether `spec` takes the crate `name` from one of the [`FORKS`] on its
/// branch, with nothing else pinning or renaming it.
fn is_tracked_fork(name: &str, spec: &toml::Table) -> bool {
    let key = |key: &str| spec.get(key).and_then(toml::Value::as_str);
    is_fork(name, key("git"), key("branch"))
        && !["rev", "tag", "package"]
            .iter()
            .any(|key| spec.contains_key(*key))
}

/// Whether `spec` patches in the crate `name` from one of the [`FORKS`] on its
/// branch, in a manifest at `path` that the fork names, with nothing else
/// pinning or renaming it.
fn is_patched_fork(name: &str, spec: &toml::Table, path: &Path) -> bool {
    let key = |key: &str| spec.get(key).and_then(toml::Value::as_str);
    fork(name, key("git"), key("branch")).is_some_and(|fork| {
        fork.patched_in
            .iter()
            .any(|patched_in| Path::new(patched_in) == path)
    }) && !["rev", "tag", "package"]
        .iter()
        .any(|key| spec.contains_key(*key))
}

/// The commit a lockfile pins the bevy crates to, `None` when it has no
/// bevy from git, or what is wrong: a git source other than bevy and the
/// [`FORKS`], or bevy crates split across commits or branches.
pub fn bevy_commit(lockfile: &toml::Table) -> Result<Option<String>, String> {
    let expected = format!("git+{BEVY_GIT}?branch={BEVY_BRANCH}#");
    let mut commit: Option<String> = None;
    for package in lockfile
        .get("package")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(toml::Value::as_table)
    {
        let Some(source) = package.get("source").and_then(toml::Value::as_str) else {
            continue;
        };
        if !source.starts_with("git+") {
            continue;
        }
        let name = package
            .get("name")
            .and_then(toml::Value::as_str)
            .unwrap_or_default();
        let Some(rev) = source.strip_prefix(&expected) else {
            let from_fork = source
                .strip_prefix("git+")
                .and_then(|source| source.split_once('#'))
                .and_then(|(url, _)| url.split_once("?branch="))
                .is_some_and(|(git, branch)| fork(name, Some(git), Some(branch)).is_some());
            if from_fork {
                continue;
            }
            return Err(format!("{name} resolves from {source}"));
        };
        match &commit {
            Some(first) if first != rev => {
                return Err(format!("{name} is at {rev}, other bevy crates at {first}"));
            }
            Some(_) => {}
            None => commit = Some(rev.to_string()),
        }
    }
    Ok(commit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_and_patched_dependencies_are_found_in_every_section() {
        let manifest: toml::Table = toml::from_str(
            r#"
            [dependencies]
            bevy = { git = "https://github.com/bevyengine/bevy", branch = "main" }
            forked = { git = "https://example.com/forked" }
            local = { path = "../local" }

            [dev-dependencies]
            helper = { version = "1", git = "https://example.com/helper", rev = "abc" }

            [workspace.dependencies]
            shared = { git = "https://example.com/shared", branch = "main" }

            [target.'cfg(unix)'.build-dependencies]
            unix_only = { git = "https://example.com/unix" }

            [patch.crates-io]
            patched = { path = "../patched" }
            "#,
        )
        .unwrap();
        assert_eq!(
            git_sources(&manifest, Path::new("Cargo.toml")),
            [
                "forked comes from git",
                "helper comes from git",
                "patched is patched",
                "shared comes from git",
                "unix_only comes from git",
            ]
        );
    }

    #[test]
    fn registry_path_and_bevy_main_dependencies_pass() {
        let manifest: toml::Table = toml::from_str(
            r#"
            [dependencies]
            bevy = { git = "https://github.com/bevyengine/bevy", branch = "main", default-features = false }
            bevy_reflect = { git = "https://github.com/bevyengine/bevy", branch = "main" }
            glam = "0.33"
            local = { path = "../local" }
            "#,
        )
        .unwrap();
        assert!(git_sources(&manifest, Path::new("Cargo.toml")).is_empty());
    }

    #[test]
    fn the_bevy_main_forks_pass_on_their_branch_only() {
        let manifest: toml::Table = toml::from_str(
            r#"
            [dependencies]
            avian2d = { git = "https://github.com/jbuehler23/avian", branch = "bevy-main" }
            avian3d = { version = "0.8", git = "https://github.com/jbuehler23/avian", branch = "bevy-main", features = ["3d"] }

            [dev-dependencies]
            bevy_heavy = { git = "https://github.com/jbuehler23/bevy_heavy", branch = "main" }
            avian_derive = { git = "https://github.com/jbuehler23/avian", rev = "abc" }
            parry3d = { git = "https://github.com/jbuehler23/avian", branch = "bevy-main" }
            "#,
        )
        .unwrap();
        assert_eq!(
            git_sources(&manifest, Path::new("Cargo.toml")),
            [
                "avian_derive comes from git",
                "bevy_heavy comes from git",
                "parry3d comes from git",
            ]
        );
    }

    #[test]
    fn a_patched_in_fork_passes_only_where_it_is_patched_in() {
        let manifest: toml::Table = toml::from_str(
            r#"
            [patch.crates-io]
            glamx = { git = "https://github.com/jbuehler23/glamx", branch = "bevy-main" }
            "#,
        )
        .unwrap();
        assert!(git_sources(&manifest, Path::new("integrations/physics/Cargo.toml")).is_empty());
        assert_eq!(
            git_sources(&manifest, Path::new("Cargo.toml")),
            ["glamx is patched"]
        );

        let pinned: toml::Table = toml::from_str(
            r#"
            [dependencies]
            glamx = { git = "https://github.com/jbuehler23/glamx", branch = "bevy-main" }

            [patch.crates-io]
            glamx = { git = "https://github.com/jbuehler23/glamx", rev = "abc" }
            bevy_heavy = { git = "https://github.com/jbuehler23/bevy_heavy", branch = "bevy-main" }

            [patch."https://github.com/dimforge/glamx"]
            glamx = { git = "https://github.com/jbuehler23/glamx", branch = "bevy-main" }
            "#,
        )
        .unwrap();
        assert_eq!(
            git_sources(&pinned, Path::new("integrations/physics/Cargo.toml")),
            [
                "bevy_heavy is patched",
                "glamx comes from git",
                "glamx is patched",
            ]
        );
    }

    #[test]
    fn bevy_pinned_any_other_way_is_rejected() {
        let manifest: toml::Table = toml::from_str(
            r#"
            [dependencies]
            bevy = { git = "https://github.com/bevyengine/bevy", rev = "abc" }
            bevy_math = { git = "https://github.com/bevyengine/bevy", branch = "release-0.20" }
            bevy_ecs = { git = "https://github.com/someone/bevy", branch = "main" }
            "#,
        )
        .unwrap();
        let problems = git_sources(&manifest, Path::new("Cargo.toml"));
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert!(problems[0].starts_with("bevy must track bevy"));
        assert_eq!(problems[1], "bevy_ecs comes from git");
        assert!(problems[2].starts_with("bevy_math must track bevy"));
    }

    fn lockfile(sources: &[(&str, &str)]) -> toml::Table {
        let packages: String = sources
            .iter()
            .map(|(name, source)| {
                format!(
                    "[[package]]\nname = \"{name}\"\nversion = \"0.1.0\"\nsource = \"{source}\"\n\n"
                )
            })
            .collect();
        toml::from_str(&format!("version = 4\n\n{packages}")).unwrap()
    }

    #[test]
    fn a_lockfile_pins_every_bevy_crate_to_one_commit() {
        let main = "git+https://github.com/bevyengine/bevy?branch=main#";
        let lock = lockfile(&[
            ("bevy", &format!("{main}aaaa")),
            ("bevy_ecs", &format!("{main}aaaa")),
            (
                "glam",
                "registry+https://github.com/rust-lang/crates.io-index",
            ),
        ]);
        assert_eq!(bevy_commit(&lock), Ok(Some("aaaa".to_string())));

        let split = lockfile(&[
            ("bevy", &format!("{main}aaaa")),
            ("bevy_ecs", &format!("{main}bbbb")),
        ]);
        assert!(bevy_commit(&split).is_err());

        let other = lockfile(&[("forked", "git+https://example.com/forked#cccc")]);
        assert!(bevy_commit(&other).is_err());

        let forks = lockfile(&[
            ("bevy", &format!("{main}aaaa")),
            (
                "avian3d",
                "git+https://github.com/jbuehler23/avian?branch=bevy-main#dddd",
            ),
            (
                "bevy_heavy",
                "git+https://github.com/jbuehler23/bevy_heavy?branch=bevy-main#eeee",
            ),
        ]);
        assert_eq!(bevy_commit(&forks), Ok(Some("aaaa".to_string())));

        let patched = lockfile(&[(
            "glamx",
            "git+https://github.com/jbuehler23/glamx?branch=bevy-main#ffff",
        )]);
        assert_eq!(bevy_commit(&patched), Ok(None));

        let wrong_branch = lockfile(&[(
            "avian3d",
            "git+https://github.com/jbuehler23/avian?branch=main#dddd",
        )]);
        assert!(bevy_commit(&wrong_branch).is_err());

        let registry = lockfile(&[(
            "glam",
            "registry+https://github.com/rust-lang/crates.io-index",
        )]);
        assert_eq!(bevy_commit(&registry), Ok(None));
    }
}
