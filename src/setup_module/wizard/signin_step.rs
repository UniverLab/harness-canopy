//! Sign-in step for setup: show each chosen harness as signed in, not
//! signed in, or unknown, and offer to start the sign-in of any of them.
//!
//! Without a terminal (or in silent mode) the step asks nothing: it prints
//! the statuses and the commands to sign in later.

use crate::setup_module::login::{
    check_all_parallel, resolve_login_platform, run_login_pty, signin_word, status_for_platform,
    LoginRun, LoginStatus,
};
use crate::setup_module::models::Platform;
use std::io::Write;
use std::path::Path;

/// Outcome of the sign-in step: harness names that are ready versus the
/// ones that still need a sign-in.
pub(crate) struct SigninOutcome {
    pub ready: Vec<String>,
    pub pending: Vec<String>,
}

/// Run the sign-in step over the chosen harnesses. Never prompts when
/// `is_tty` is false.
pub(crate) fn run_signin_step(
    selected: &[&Platform],
    canopy_dir: &Path,
    is_tty: bool,
) -> SigninOutcome {
    let owned: Vec<Platform> = selected.iter().map(|p| (*p).clone()).collect();
    let mut statuses = check_all_parallel(&owned, canopy_dir);
    if is_tty {
        run_signin_step_tty(selected, canopy_dir, &mut statuses);
        let (ready, pending) = partition_signin_statuses(&statuses);
        SigninOutcome { ready, pending }
    } else {
        let mut out = std::io::stdout();
        render_signin_quiet(&statuses, &mut out)
    }
}

/// Print statuses plus the sign-in-later hint; asks nothing. Returns the
/// same outcome [`run_signin_step`] would for these statuses.
pub(crate) fn render_signin_quiet(
    statuses: &[(String, LoginStatus)],
    out: &mut dyn Write,
) -> SigninOutcome {
    let _ = writeln!(out,);
    let _ = writeln!(out, "  Sign-in status:");
    for (name, status) in statuses {
        let _ = writeln!(out, "  {name}: {}", signin_word(*status));
    }
    let (ready, pending) = partition_signin_statuses(statuses);
    if !pending.is_empty() {
        for line in later_hint_lines() {
            let _ = writeln!(out, "{line}");
        }
    }
    SigninOutcome { ready, pending }
}

/// Commands to sign in after setup, printed whenever harnesses still need
/// one — including after the interactive step is skipped.
fn later_hint_lines() -> [&'static str; 2] {
    [
        "  Sign in later with `canopy setup --login <name>` for each harness,",
        "  then re-check with `canopy setup --check-logins`.",
    ]
}

/// Split statuses into ready (signed in) and pending (everything else).
fn partition_signin_statuses(statuses: &[(String, LoginStatus)]) -> (Vec<String>, Vec<String>) {
    let mut ready = Vec::new();
    let mut pending = Vec::new();
    for (name, status) in statuses {
        if *status == LoginStatus::Authenticated {
            ready.push(name.clone());
        } else {
            pending.push(name.clone());
        }
    }
    (ready, pending)
}

/// Look up one harness's status, defaulting to unknown.
fn status_of(statuses: &[(String, LoginStatus)], name: &str) -> LoginStatus {
    statuses
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, status)| *status)
        .unwrap_or(LoginStatus::Unknown)
}

/// Record one harness's refreshed status.
fn set_status(statuses: &mut [(String, LoginStatus)], name: &str, status: LoginStatus) {
    if let Some(entry) = statuses.iter_mut().find(|(n, _)| n == name) {
        entry.1 = status;
    }
}

/// Interactive pass: print each row and offer a sign-in for harnesses that
/// have a login command and are not signed in yet. Esc stops offering.
fn run_signin_step_tty(
    selected: &[&Platform],
    canopy_dir: &Path,
    statuses: &mut [(String, LoginStatus)],
) {
    println!();
    println!("  Sign in to your harnesses (Esc skips this step):");
    for platform in selected {
        println!(
            "  {}: {}",
            platform.name,
            signin_word(status_of(statuses, &platform.name))
        );
        if status_of(statuses, &platform.name) == LoginStatus::Authenticated {
            continue;
        }
        if platform.login_command.is_none() {
            continue;
        }
        if !offer_signin(platform, canopy_dir, statuses) {
            break;
        }
    }
    if statuses
        .iter()
        .any(|(_, status)| *status != LoginStatus::Authenticated)
    {
        for line in later_hint_lines() {
            println!("{line}");
        }
    }
}

/// Offer one sign-in. Returns false when the user cancels out of the rest.
fn offer_signin(
    platform: &Platform,
    canopy_dir: &Path,
    statuses: &mut [(String, LoginStatus)],
) -> bool {
    let answer = inquire::Confirm::new(&format!("Sign in to {} now?", platform.name))
        .with_default(false)
        .prompt();
    match answer {
        Ok(true) => {
            sign_in_once(platform, canopy_dir, statuses);
            true
        }
        Ok(false) => true,
        Err(_) => false,
    }
}

/// Run one harness's login command, then refresh and print its status.
fn sign_in_once(platform: &Platform, canopy_dir: &Path, statuses: &mut [(String, LoginStatus)]) {
    let approved = match resolve_login_platform(canopy_dir, platform) {
        Ok(resolved) => resolved,
        Err(msg) => {
            println!("  {msg}");
            return;
        }
    };
    let Some(login_cmd) = approved.login_command.as_deref() else {
        return;
    };
    println!("  {}", crate::setup_module::login::LOGIN_INSTRUCTION);
    match run_login_pty(login_cmd) {
        LoginRun::Cancelled => println!("  login cancelled"),
        LoginRun::Failed(msg) => println!("  login failed: {msg}"),
        LoginRun::Exited(code) => {
            if code != 0 {
                println!("  login command exited with code {code}");
            }
        }
    }
    let status = status_for_platform(&approved, canopy_dir);
    set_status(statuses, &platform.name, status);
    println!("  {}: {}", platform.name, signin_word(status));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn statuses() -> Vec<(String, LoginStatus)> {
        vec![
            ("opencode".to_string(), LoginStatus::Authenticated),
            ("claude".to_string(), LoginStatus::NotAuthenticated),
            ("mystery".to_string(), LoginStatus::NoCommand),
        ]
    }

    #[test]
    fn quiet_partitions_ready_and_pending() {
        let mut buf = Vec::new();
        let outcome = render_signin_quiet(&statuses(), &mut buf);
        assert_eq!(outcome.ready, vec!["opencode".to_string()]);
        assert_eq!(
            outcome.pending,
            vec!["claude".to_string(), "mystery".to_string()]
        );
    }

    #[test]
    fn quiet_prints_rows_and_later_hint_without_asking() {
        let mut buf = Vec::new();
        render_signin_quiet(&statuses(), &mut buf);
        let out = String::from_utf8(buf).unwrap();
        assert!(out.contains("opencode: signed in"), "rows:\n{out}");
        assert!(out.contains("claude: not signed in"), "rows:\n{out}");
        assert!(out.contains("mystery: unknown"), "rows:\n{out}");
        assert!(
            out.contains("canopy setup --login <name>"),
            "later hint:\n{out}"
        );
        assert!(
            out.contains("canopy setup --check-logins"),
            "re-check hint:\n{out}"
        );
    }

    #[test]
    fn quiet_without_pending_prints_no_hint() {
        let only_ready = vec![("opencode".to_string(), LoginStatus::Authenticated)];
        let mut buf = Vec::new();
        render_signin_quiet(&only_ready, &mut buf);
        let out = String::from_utf8(buf).unwrap();
        assert!(
            !out.contains("--login"),
            "no hint when nothing pending:\n{out}"
        );
    }

    #[test]
    fn later_hint_names_both_later_commands() {
        let lines = later_hint_lines().join("\n");
        assert!(lines.contains("canopy setup --login <name>"), "{lines}");
        assert!(lines.contains("canopy setup --check-logins"), "{lines}");
    }

    #[test]
    fn non_tty_step_with_no_harnesses_asks_nothing() {
        let dir = tempfile::TempDir::new().unwrap();
        let outcome = run_signin_step(&[], dir.path(), false);
        assert!(outcome.ready.is_empty());
        assert!(outcome.pending.is_empty());
    }
}
