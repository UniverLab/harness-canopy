//! Is the systemd user manager answering?
//!
//! `systemctl --user is-system-running` exits 1 whenever any unit has
//! failed (`degraded`), even though the manager is up and owns the units.
//! Availability is therefore decided from the printed word, not the exit
//! status: a manager that prints one of the "answering" words is available.

use std::process::Command;

/// Words `is-system-running` prints when the user manager is up. Any other
/// word (`offline`, `unknown`, `stopping`, empty output) means no usable
/// manager.
pub(crate) fn manager_answers(stdout: &str) -> bool {
    matches!(
        stdout.trim(),
        "running" | "degraded" | "starting" | "initializing" | "maintenance"
    )
}

/// Pure decision: the manager is available when the probe's output answers.
/// A probe that could not run at all (`None`) means no manager.
pub(crate) fn is_systemd_available_from(probe: &dyn Fn() -> Option<String>) -> bool {
    probe().is_some_and(|o| manager_answers(&o))
}

/// Run `systemctl --user is-system-running` and return its standard output.
/// The exit status is deliberately ignored: it is 1 for `degraded`. `None`
/// only when the command cannot be executed.
pub(crate) fn probe_user_manager() -> Option<String> {
    Command::new("systemctl")
        .args(["--user", "is-system-running"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answering_words_mean_available() {
        for word in [
            "running",
            "degraded",
            "starting",
            "initializing",
            "maintenance",
        ] {
            assert!(manager_answers(word), "{word} must count as available");
        }
        assert!(manager_answers("degraded\n"), "trailing newline is trimmed");
    }

    #[test]
    fn other_words_mean_unavailable() {
        for word in ["offline", "unknown", "stopping", "", "Running", "bogus"] {
            assert!(
                !manager_answers(word),
                "{word:?} must not count as available"
            );
        }
    }

    #[test]
    fn unrunnable_probe_means_unavailable() {
        assert!(!is_systemd_available_from(&|| None));
    }

    #[test]
    fn offline_probe_means_unavailable() {
        assert!(!is_systemd_available_from(&|| Some(
            "offline\n".to_string()
        )));
    }

    #[test]
    fn degraded_probe_means_available() {
        assert!(is_systemd_available_from(&|| Some(
            "degraded\n".to_string()
        )));
    }
}
