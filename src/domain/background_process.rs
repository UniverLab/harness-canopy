//! Background helper processes started by the TUI.
//!
//! A helper that is not meant to take over the screen must never inherit the
//! terminal: `powershell.exe` launched with the terminal as standard input
//! competes with the TUI for every key the terminal sends. Every such helper
//! is built through [`background_command`], so the rule lives in one place.

use std::ffi::OsStr;
use std::process::{Command, Stdio};

/// Detach standard input, output and error from the terminal.
pub(crate) fn detach_stdio(cmd: &mut Command) -> &mut Command {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
}

/// A `Command` for a background helper with all three standard streams detached.
pub(crate) fn background_command(program: impl AsRef<OsStr>) -> Command {
    let mut cmd = Command::new(program);
    detach_stdio(&mut cmd);
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn detach_stdio_replaces_inherited_stdin_with_dev_null() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "readlink /proc/self/fd/0"])
            .stdin(Stdio::inherit());
        // Stdout is re-piped only so the test can read what the child reports.
        detach_stdio(&mut cmd).stdout(Stdio::piped());
        let output = cmd.output().expect("run sh");
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "/dev/null");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn background_command_starts_detached_from_the_terminal() {
        // Behavioural guard for the wiring: a helper built through
        // background_command must report /dev/null as its stdin, never the
        // terminal it inherited. Stdout is re-piped only so the test can
        // read what the child reports.
        let mut cmd = background_command("sh");
        cmd.args(["-c", "readlink /proc/self/fd/0"]);
        cmd.stdout(Stdio::piped());
        let output = cmd.output().expect("run sh");
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "/dev/null");
    }

    #[test]
    fn background_command_routes_through_detach_stdio() {
        // Structural pin for the same wiring: `Command` exposes no stdio
        // getter and the harness's own stdin may itself be /dev/null, so a
        // dropped detach call inside background_command could pass the
        // behavioural test above while silently reattaching every helper to
        // the terminal. This fails if that call ever goes missing.
        let source = include_str!("background_process.rs");
        let start = source
            .find("fn background_command")
            .expect("background_command definition");
        let body = &source[start..];
        let end = body.find("\n}\n").expect("end of background_command");
        assert!(
            body[..end].contains("detach_stdio"),
            "background_command must detach stdio via detach_stdio"
        );
    }

    #[test]
    fn helper_modules_never_build_a_command_directly() {
        let sources = [
            ("notification.rs", include_str!("notification.rs")),
            ("platform.rs", include_str!("../system/platform.rs")),
            ("clipboard.rs", include_str!("../tui/clipboard.rs")),
        ];
        for (name, source) in sources {
            assert!(
                !source.contains("Command::new("),
                "{name} starts a helper with Command::new; use background_command so the terminal is detached"
            );
        }
    }
}
