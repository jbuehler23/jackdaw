use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Command,
};

pub mod editor_endpoint;
pub mod extensions_config;
pub mod paths;
pub mod process;

/// Environment variable naming the project the editor should open,
/// set by `jd open <path>` on the process it spawns.
pub const ENV_OPEN_PROJECT: &str = "JACKDAW_OPEN_PROJECT";

/// The rustup toolchain that built this crate. The SDK and extensions build with
/// it, because a Rust dylib only loads into a process built by the same compiler.
pub const RUSTUP_TOOLCHAIN: &str = env!("JACKDAW_TOOLCHAIN");

/// The target triple this crate was compiled for. The editor runs natively,
/// so this is its host, known without running a toolchain that may be missing.
pub const HOST_TRIPLE: &str = env!("JACKDAW_HOST_TRIPLE");

/// A command run by [`RUSTUP_TOOLCHAIN`], the toolchain that built this editor.
///
/// Only for building the SDK and extensions and for reading what they built,
/// which must use this exact compiler. Anything that compiles, resolves or
/// runs the user's own project takes [`user_toolchain_command`]. Call
/// [`ensure_sdk_toolchain`] before a build, so a missing toolchain is
/// installed in the open instead of failing or downloading unannounced.
///
/// The compiler is [`sdk_toolchain_dir`]'s when there is one, otherwise
/// rustup's [`RUSTUP_TOOLCHAIN`].
pub fn sdk_toolchain_command<S: AsRef<OsStr>>(program: S) -> Command {
    let mut command = match sdk_toolchain_dir() {
        Some(dir) => toolchain_dir_command(&dir, program.as_ref()),
        None => {
            let mut command = Command::new(program);
            command.env("RUSTUP_TOOLCHAIN", RUSTUP_TOOLCHAIN);
            command
        }
    };
    without_console_window(&mut command);
    command
}

/// The toolchain directory, holding `bin/cargo` and `bin/rustc`, that the
/// SDK and extensions build with when rustup does not pick it. The first of:
///
/// 1. `toolchain/` beside the editor executable.
/// 2. The directory `JACKDAW_SDK_TOOLCHAIN_DIR` names.
/// 3. `None`: rustup picks [`RUSTUP_TOOLCHAIN`].
///
/// Either directory must hold the compiler that built the editor; nothing
/// checks it.
pub fn sdk_toolchain_dir() -> Option<PathBuf> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    resolve_sdk_toolchain_dir(
        exe_dir.as_deref(),
        std::env::var_os("JACKDAW_SDK_TOOLCHAIN_DIR").as_deref(),
    )
}

fn resolve_sdk_toolchain_dir(exe_dir: Option<&Path>, env: Option<&OsStr>) -> Option<PathBuf> {
    exe_dir
        .map(|dir| dir.join("toolchain"))
        .filter(|dir| dir.join("bin").is_dir())
        .or_else(|| env.filter(|dir| !dir.is_empty()).map(PathBuf::from))
}

/// `program` from `dir/bin`, with that directory first on `PATH` and `RUSTC`
/// naming its compiler, so a cargo started from it builds with its own rustc
/// rather than whichever one `PATH` finds first.
fn toolchain_dir_command(dir: &Path, program: &OsStr) -> Command {
    let bin = dir.join("bin");
    let mut command = Command::new(bin.join(program));
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path =
        std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(&path)))
            .unwrap_or(path);
    command
        .env("PATH", path)
        .env("RUSTC", bin.join("rustc"))
        .env_remove("RUSTUP_TOOLCHAIN");
    command
}

/// A command run by the user's own toolchain: the project's
/// `rust-toolchain.toml` when `current_dir` has one, otherwise the rustup
/// default.
///
/// For the user's project and game, and for rustup itself. An inherited
/// `RUSTUP_TOOLCHAIN`, which rustup sets on an editor started through cargo,
/// is removed so it cannot stand in for the project's choice.
pub fn user_toolchain_command<S: AsRef<OsStr>>(program: S) -> Command {
    let mut command = Command::new(program);
    command.env_remove("RUSTUP_TOOLCHAIN");
    without_console_window(&mut command);
    command
}

/// Whether rustup has [`RUSTUP_TOOLCHAIN`] installed, or `None` when rustup
/// cannot be run.
///
/// Asks rustup for its list rather than running the toolchain, which rustup
/// would otherwise download on the spot.
pub fn sdk_toolchain_installed() -> Option<bool> {
    if let Some(dir) = sdk_toolchain_dir() {
        return Some(dir.join("bin").is_dir());
    }
    toolchain_installed(RUSTUP_TOOLCHAIN)
}

/// Whether rustup has `toolchain` installed, or `None` when rustup cannot be
/// run. Asks for the list so nothing is downloaded.
pub fn toolchain_installed(toolchain: &str) -> Option<bool> {
    let output = user_toolchain_command("rustup")
        .args(["toolchain", "list"])
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    Some(lists_toolchain(
        &String::from_utf8_lossy(&output.stdout),
        toolchain,
        HOST_TRIPLE,
    ))
}

/// The `rust-toolchain.toml` or `rust-toolchain` that selects the toolchain
/// for `dir`, searching `dir` and its parents the way rustup does.
pub fn project_toolchain_file(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    dir.ancestors().find_map(|ancestor| {
        ["rust-toolchain.toml", "rust-toolchain"]
            .into_iter()
            .map(|name| ancestor.join(name))
            .find(|path| path.is_file())
    })
}

/// The channel a toolchain file names, in either its TOML or its bare
/// one-line form.
pub fn toolchain_file_channel(contents: &str) -> Option<String> {
    let unquote = |value: &str| value.trim().trim_matches(['"', '\'']).to_string();
    let lines = || {
        contents
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
    };
    let channel = lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        (key.trim() == "channel").then(|| unquote(value))
    });
    channel
        .or_else(|| {
            let mut all = lines();
            let first = all.next()?;
            (!first.starts_with('[') && !first.contains('=')).then(|| unquote(first))
        })
        .filter(|channel| !channel.is_empty())
}

/// Whether `rustup toolchain list` output names `toolchain` for `host`.
fn lists_toolchain(list: &str, toolchain: &str, host: &str) -> bool {
    let qualified = format!("{toolchain}-{host}");
    list.lines()
        .filter_map(|line| line.split_whitespace().next())
        .any(|name| name == toolchain || name == qualified)
}

/// Install [`RUSTUP_TOOLCHAIN`] through rustup unless it is installed already.
///
/// Without rustup there is nothing to install, and this succeeds: the rustc
/// on `PATH` builds, and a mismatch surfaces as that build's own error.
pub fn ensure_sdk_toolchain() -> Result<(), String> {
    if sdk_toolchain_installed() != Some(false) {
        return Ok(());
    }
    process::run_captured(user_toolchain_command("rustup").args([
        "toolchain",
        "install",
        RUSTUP_TOOLCHAIN,
        "--profile",
        "minimal",
    ]))
    .map(drop)
    .map_err(|error| format!("could not install the {RUSTUP_TOOLCHAIN} toolchain: {error}"))
}

/// Stops a console program started from a process with no console, such as
/// the editor's release build on Windows, from opening a console window of its
/// own. Its output still reaches whatever handles it is given. Leaves the
/// command unchanged elsewhere and when this process writes to a terminal.
pub fn without_console_window(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::io::IsTerminal;
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if !std::io::stdout().is_terminal() && !std::io::stderr().is_terminal() {
            command.creation_flags(CREATE_NO_WINDOW);
        }
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_toolchain_beside_the_editor_wins_over_the_variable() {
        let install = tempfile::tempdir().unwrap();
        let bundled = install.path().join("toolchain");
        std::fs::create_dir_all(bundled.join("bin")).unwrap();
        assert_eq!(
            resolve_sdk_toolchain_dir(Some(install.path()), Some(OsStr::new("/elsewhere"))),
            Some(bundled)
        );
    }

    #[test]
    fn the_variable_is_used_when_nothing_ships_beside_the_editor() {
        let install = tempfile::tempdir().unwrap();
        assert_eq!(
            resolve_sdk_toolchain_dir(Some(install.path()), Some(OsStr::new("/elsewhere"))),
            Some(PathBuf::from("/elsewhere"))
        );
    }

    #[test]
    fn a_toolchain_dir_without_bin_is_not_a_toolchain() {
        let install = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(install.path().join("toolchain")).unwrap();
        assert_eq!(resolve_sdk_toolchain_dir(Some(install.path()), None), None);
    }

    #[test]
    fn rustup_is_left_to_choose_when_neither_is_there() {
        let install = tempfile::tempdir().unwrap();
        assert_eq!(resolve_sdk_toolchain_dir(Some(install.path()), None), None);
        assert_eq!(
            resolve_sdk_toolchain_dir(Some(install.path()), Some(OsStr::new(""))),
            None
        );
    }

    #[test]
    fn toolchain_file_channels_are_read_in_both_forms() {
        assert_eq!(
            toolchain_file_channel("[toolchain]\nchannel = \"1.97.1\"\ncomponents = []\n"),
            Some("1.97.1".to_string())
        );
        assert_eq!(
            toolchain_file_channel("# pinned\nnightly\n"),
            Some("nightly".to_string())
        );
        assert_eq!(toolchain_file_channel("[toolchain]\npath = \"/x\"\n"), None);
    }

    #[test]
    fn a_user_toolchain_command_drops_the_editors_toolchain() {
        let command = user_toolchain_command("cargo");
        assert!(
            command
                .get_envs()
                .any(|(key, value)| key == "RUSTUP_TOOLCHAIN" && value.is_none()),
            "the inherited toolchain must be removed, not only left unset"
        );
    }

    #[test]
    fn an_sdk_toolchain_command_uses_the_editors_toolchain() {
        let command = sdk_toolchain_command("cargo");
        assert!(
            command
                .get_envs()
                .any(|(key, value)| key == "RUSTUP_TOOLCHAIN"
                    && value == Some(OsStr::new(RUSTUP_TOOLCHAIN)))
        );
    }

    #[test]
    fn an_installed_toolchain_is_found_by_its_full_or_short_name() {
        let host = "x86_64-unknown-linux-gnu";
        let list = "stable-x86_64-unknown-linux-gnu (default)\n1.99.0-x86_64-unknown-linux-gnu\n";
        assert!(lists_toolchain(list, "1.99.0", host));
        assert!(lists_toolchain(list, "stable", host));
        assert!(!lists_toolchain(list, "1.99", host));
        assert!(!lists_toolchain(list, "1.98.0", host));
        assert!(lists_toolchain("my-local\n", "my-local", host));
    }
}
