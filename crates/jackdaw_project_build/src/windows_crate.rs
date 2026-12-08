//! Keeps `gpu-allocator` on the `windows` crate release `wgpu-hal` uses.
//!
//! `wgpu-hal`'s D3D12 backend passes `windows` types to `gpu-allocator`, so a
//! lockfile that gives them different releases fails to compile on Windows.
//! Cargo can settle `gpu-allocator`'s `windows` range on an older release that
//! another crate in the graph holds.

use std::path::Path;
use std::process::Stdio;

use jackdaw_env::user_toolchain_command;

/// One `[[package]]` entry of a lockfile.
struct LockedPackage {
    name: String,
    version: String,
    dependencies: Vec<String>,
}

fn locked_packages(lockfile: &str) -> Option<Vec<LockedPackage>> {
    let table: toml::Table = toml::from_str(lockfile).ok()?;
    let packages = table
        .get("package")?
        .as_array()?
        .iter()
        .filter_map(toml::Value::as_table)
        .filter_map(|package| {
            let name = package.get("name")?.as_str()?.to_string();
            let version = package.get("version")?.as_str()?.to_string();
            let dependencies = match package.get("dependencies").and_then(toml::Value::as_array) {
                Some(entries) => entries
                    .iter()
                    .filter_map(toml::Value::as_str)
                    .map(str::to_string)
                    .collect(),
                None => Vec::new(),
            };
            Some(LockedPackage {
                name,
                version,
                dependencies,
            })
        })
        .collect();
    Some(packages)
}

/// The version of `name` that `package` depends on. A lockfile writes a bare
/// name when it holds a single version of that package.
fn dependency_version(
    packages: &[LockedPackage],
    package: &LockedPackage,
    name: &str,
) -> Option<String> {
    let entry = package
        .dependencies
        .iter()
        .find(|entry| entry.split(' ').next() == Some(name))?;
    match entry.split(' ').nth(1) {
        Some(version) => Some(version.to_string()),
        None => packages
            .iter()
            .find(|candidate| candidate.name == name)
            .map(|candidate| candidate.version.clone()),
    }
}

/// The versions of `gpu-allocator` in `lockfile` that resolve `windows` to
/// another release than the `wgpu-hal` depending on them.
pub fn split_gpu_allocators(lockfile: &str) -> Vec<String> {
    let Some(packages) = locked_packages(lockfile) else {
        return Vec::new();
    };
    let mut split = Vec::new();
    for hal in packages.iter().filter(|package| package.name == "wgpu-hal") {
        let Some(allocator_version) = dependency_version(&packages, hal, "gpu-allocator") else {
            continue;
        };
        let Some(allocator) = packages.iter().find(|package| {
            package.name == "gpu-allocator" && package.version == allocator_version
        }) else {
            continue;
        };
        let (Some(hal_windows), Some(allocator_windows)) = (
            dependency_version(&packages, hal, "windows"),
            dependency_version(&packages, allocator, "windows"),
        ) else {
            continue;
        };
        if hal_windows != allocator_windows && !split.contains(&allocator.version) {
            split.push(allocator.version.clone());
        }
    }
    split
}

/// Move every `gpu-allocator` in the lockfile of the project at `root` onto
/// the `windows` release its `wgpu-hal` uses, generating the lockfile first
/// when there is none. Returns what it did, for the build log; `Ok(None)`
/// when the lockfile already agrees.
pub fn align_project(root: &Path) -> Result<Option<String>, String> {
    let lockfile = crate::bevy_source::workspace_lockfile(root)?;
    if !lockfile.is_file() {
        run_cargo(root, &["generate-lockfile"])?;
    }
    let read = |path: &Path| {
        std::fs::read_to_string(path)
            .map_err(|error| format!("could not read {}: {error}", path.display()))
    };
    let split = split_gpu_allocators(&read(&lockfile)?);
    if split.is_empty() {
        return Ok(None);
    }
    for version in &split {
        let package = format!("gpu-allocator@{version}");
        let update = ["update", "--package", &package, "--precise", version];
        let offline = [&update[..], &["--offline"]].concat();
        if run_cargo(root, &offline).is_err() {
            run_cargo(root, &update).map_err(|error| unresolved(&lockfile, &split, &error))?;
        }
    }
    if !split_gpu_allocators(&read(&lockfile)?).is_empty() {
        return Err(unresolved(&lockfile, &split, "the lockfile did not change"));
    }
    Ok(Some(
        "moved gpu-allocator onto the windows crate release wgpu-hal uses".to_string(),
    ))
}

/// The build-log message for a lockfile that could not be repaired.
fn unresolved(lockfile: &Path, versions: &[String], cause: &str) -> String {
    let folder = match lockfile.parent() {
        Some(parent) => parent.display().to_string(),
        None => ".".to_string(),
    };
    let commands: Vec<String> = versions
        .iter()
        .map(|version| format!("cargo update -p gpu-allocator@{version} --precise {version}"))
        .collect();
    let cause = cause.lines().last().unwrap_or(cause).trim();
    format!(
        "wgpu-hal and gpu-allocator use different versions of the windows crate, which fails \
         to compile on Windows. Run `{}` in {folder} ({cause})",
        commands.join(" && ")
    )
}

fn run_cargo(root: &Path, args: &[&str]) -> Result<(), String> {
    let mut command = user_toolchain_command("cargo");
    command
        .args(args)
        .current_dir(root)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    crate::detach_from_host_build(&mut command);
    let output = command
        .output()
        .map_err(|error| format!("could not run cargo: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lockfile(allocator_windows: &str) -> String {
        format!(
            "version = 4\n\n\
             [[package]]\nname = \"gpu-allocator\"\nversion = \"0.28.0\"\n\
             dependencies = [\"log\", \"{allocator_windows}\"]\n\n\
             [[package]]\nname = \"ipc-channel\"\nversion = \"0.22.0\"\n\
             dependencies = [\"windows 0.61.3\"]\n\n\
             [[package]]\nname = \"wgpu-hal\"\nversion = \"30.0.2\"\n\
             dependencies = [\"gpu-allocator\", \"windows 0.62.2\"]\n\n\
             [[package]]\nname = \"windows\"\nversion = \"0.61.3\"\n\n\
             [[package]]\nname = \"windows\"\nversion = \"0.62.2\"\n"
        )
    }

    #[test]
    fn an_allocator_on_an_older_windows_than_wgpu_hal_is_split() {
        assert_eq!(
            split_gpu_allocators(&lockfile("windows 0.61.3")),
            ["0.28.0"]
        );
    }

    #[test]
    fn an_allocator_on_the_windows_wgpu_hal_uses_is_not_split() {
        assert!(split_gpu_allocators(&lockfile("windows 0.62.2")).is_empty());
    }

    #[test]
    fn a_lockfile_with_one_windows_release_is_not_split() {
        let lockfile = "version = 4\n\n\
             [[package]]\nname = \"gpu-allocator\"\nversion = \"0.28.0\"\n\
             dependencies = [\"windows\"]\n\n\
             [[package]]\nname = \"wgpu-hal\"\nversion = \"30.0.2\"\n\
             dependencies = [\"gpu-allocator\", \"windows\"]\n\n\
             [[package]]\nname = \"windows\"\nversion = \"0.62.2\"\n";
        assert!(split_gpu_allocators(lockfile).is_empty());
    }

    #[test]
    fn a_lockfile_without_wgpu_hal_is_not_split() {
        let lockfile = "version = 4\n\n\
             [[package]]\nname = \"gpu-allocator\"\nversion = \"0.28.0\"\n\
             dependencies = [\"windows 0.61.3\"]\n";
        assert!(split_gpu_allocators(lockfile).is_empty());
    }

    /// The editor, its SDK and extension builds resolve from this lockfile.
    #[test]
    fn the_workspace_lockfile_keeps_gpu_allocator_on_wgpu_hals_windows() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock");
        let Ok(lockfile) = std::fs::read_to_string(&path) else {
            return;
        };
        assert!(
            split_gpu_allocators(&lockfile).is_empty(),
            "run `cargo update --package gpu-allocator --precise <its version>` in the workspace"
        );
    }
}
