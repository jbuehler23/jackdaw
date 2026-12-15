//! Running toolchain processes so that their failures reach the user.
//!
//! The editor has no terminal, so a child's inherited stderr is lost there.
//! These keep it and hand it back with the failure.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Output, Stdio};
use std::thread::JoinHandle;

/// Run `command` to completion with both pipes captured.
///
/// On a non-zero exit the error is the child's stderr, without cargo's
/// progress notes, or its exit status when it wrote nothing.
pub fn run_captured(command: &mut Command) -> Result<Output, String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let output = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| format!("could not run {program}: {error}"))?;
    if output.status.success() {
        return Ok(output);
    }
    let stderr = without_progress(&String::from_utf8_lossy(&output.stderr));
    Err(if stderr.trim().is_empty() {
        format!("{program} failed ({})", output.status)
    } else {
        stderr.trim().to_string()
    })
}

/// A child's stderr, read on its own thread while the caller reads stdout.
///
/// Draining both keeps either pipe from filling and stalling the child.
pub struct StderrCapture(Option<JoinHandle<Vec<u8>>>);

impl StderrCapture {
    /// Start collecting `child`'s stderr, which must have been piped.
    pub fn take(child: &mut Child) -> Self {
        Self::collect(child, None)
    }

    /// As [`StderrCapture::take`], also passing each line on to this
    /// process's stderr as it arrives, so a terminal still shows the child's
    /// progress.
    pub fn echoed(child: &mut Child) -> Self {
        Self::collect(
            child,
            Some(Box::new(|line: &[u8]| {
                let _ = std::io::stderr().write_all(line);
            })),
        )
    }

    /// As [`StderrCapture::take`], also handing each line to `on_line` as it
    /// arrives, without its line ending.
    pub fn watched(child: &mut Child, mut on_line: impl FnMut(&str) + Send + 'static) -> Self {
        Self::collect(
            child,
            Some(Box::new(move |line: &[u8]| {
                on_line(String::from_utf8_lossy(line).trim_end_matches(['\n', '\r']));
            })),
        )
    }

    fn collect(child: &mut Child, on_line: Option<Box<dyn FnMut(&[u8]) + Send>>) -> Self {
        Self(child.stderr.take().map(|pipe| {
            std::thread::spawn(move || {
                let mut reader = BufReader::new(pipe);
                let mut buffer = Vec::new();
                let Some(mut on_line) = on_line else {
                    let _ = reader.read_to_end(&mut buffer);
                    return buffer;
                };
                let mut line = Vec::new();
                while reader
                    .read_until(b'\n', &mut line)
                    .is_ok_and(|read| read > 0)
                {
                    on_line(&line);
                    buffer.append(&mut line);
                }
                buffer
            })
        }))
    }

    /// What the child wrote, without cargo's progress notes. Call after the
    /// child has exited.
    pub fn finish(self) -> String {
        let bytes = self
            .0
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default();
        without_progress(&String::from_utf8_lossy(&bytes))
    }
}

/// Whether `pid` names a live process. Where that cannot be asked, it is
/// taken to be alive.
pub fn is_alive(pid: u32) -> bool {
    crate::editor_endpoint::process::is_alive(pid)
}

static INTERRUPTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A flag set when this process is interrupted from the terminal, for a
/// command whose children run in a process group of their own and so do not
/// receive the interrupt themselves. Interrupting it again ends it at once.
/// Elsewhere than Unix the flag is never set.
pub fn interrupt_flag() -> &'static std::sync::atomic::AtomicBool {
    #[cfg(unix)]
    {
        static INSTALLED: std::sync::Once = std::sync::Once::new();
        INSTALLED.call_once(|| {
            extern "C" fn on_interrupt(_: libc::c_int) {
                if INTERRUPTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    // SAFETY: `_exit` is async-signal-safe.
                    unsafe { libc::_exit(130) };
                }
            }
            let handler: extern "C" fn(libc::c_int) = on_interrupt;
            // SAFETY: the handler only touches an atomic and calls `_exit`.
            unsafe { libc::signal(libc::SIGINT, handler as libc::sighandler_t) };
        });
    }
    &INTERRUPTED
}

/// Cargo's stderr without its per-crate progress notes, which say nothing
/// about why a build failed and would bury the lines that do.
fn without_progress(stderr: &str) -> String {
    const PROGRESS: [&str; 7] = [
        "Compiling ",
        "Checking ",
        "Downloading ",
        "Downloaded ",
        "Fresh ",
        "Updating ",
        "Locking ",
    ];
    stderr
        .lines()
        .filter(|line| {
            let line = line.trim_start();
            !PROGRESS.iter().any(|verb| line.starts_with(verb))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_leaves_out_cargos_progress_notes() {
        let stderr = "   Compiling bevy v0.19.1\n   Compiling my-game v0.1.0 (/p)\n\
                      error: could not compile `my-game` (lib) due to 1 previous error\n";

        assert_eq!(
            without_progress(stderr),
            "error: could not compile `my-game` (lib) due to 1 previous error"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_watched_stderr_hands_over_each_line_and_keeps_them_all() {
        let mut child = Command::new("sh")
            .args(["-c", "echo one >&2; echo two >&2"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (send, seen) = std::sync::mpsc::channel();
        let stderr = StderrCapture::watched(&mut child, move |line| {
            let _ = send.send(line.to_string());
        });
        child.wait().unwrap();
        assert_eq!(stderr.finish(), "one\ntwo");
        assert_eq!(seen.iter().collect::<Vec<_>>(), ["one", "two"]);
    }

    #[test]
    fn a_program_that_cannot_start_says_which_one() {
        let error = run_captured(&mut Command::new("jackdaw-no-such-program")).unwrap_err();
        assert!(error.contains("jackdaw-no-such-program"), "got {error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_command_returns_what_it_wrote_to_stderr() {
        let error =
            run_captured(Command::new("sh").args(["-c", "echo broken >&2; exit 3"])).unwrap_err();
        assert_eq!(error, "broken");
    }

    #[cfg(unix)]
    #[test]
    fn a_silent_failure_still_reports_its_exit_status() {
        let error = run_captured(Command::new("sh").args(["-c", "exit 3"])).unwrap_err();
        assert!(error.contains("sh failed"), "got {error}");
    }

    #[cfg(unix)]
    #[test]
    fn captured_stderr_is_returned_after_the_child_exits() {
        let mut child = Command::new("sh")
            .args(["-c", "echo '   Compiling x v1' >&2; echo 'error: nope' >&2"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stderr = StderrCapture::take(&mut child);
        child.wait().unwrap();
        assert_eq!(stderr.finish(), "error: nope");
    }
}
