//! Sign-in step for setup: one list of the chosen harnesses with their state.
//! The user picks any of them to sign in to; nothing is preselected.
//!
//! Without a terminal (or in silent mode) the step asks nothing and prints
//! the same states.

use super::signin_list::{build_rows, state_of, SigninRow, SigninState};
use super::summary::build_summary;
use crate::setup_module::login::{
    resolve_login_platform, run_login_pty, status_for_platform, LoginRun, LOGIN_INSTRUCTION,
};
use crate::setup_module::mcp_overview::term_width;
use crate::setup_module::models::Platform;
use crate::setup_module::registry_cli::apply_pending;
use crate::setup_module::registry_pending::{load_pending, PendingChange};
use inquire::{Confirm, MultiSelect};
use std::io::Write;
use std::path::Path;

/// Outcome of the sign-in step: harness names grouped by state.
pub(crate) struct SigninOutcome {
    pub(crate) signed_in: Vec<String>,
    pub(crate) needs_sign_in: Vec<String>,
    pub(crate) cannot_check: Vec<String>,
}

/// Run the sign-in step over the chosen harnesses. Never prompts when
/// `is_tty` is false.
pub(crate) fn run_signin_step(
    selected: &[&Platform],
    canopy_dir: &Path,
    is_tty: bool,
) -> SigninOutcome {
    let mut rows = build_rows(selected, canopy_dir);
    if is_tty {
        run_signin_step_tty(selected, canopy_dir, &mut rows);
    } else {
        render_signin_quiet(&rows, &mut std::io::stdout());
    }
    outcome_of(&rows)
}

/// Silent mode: print the same states and summary as the interactive step,
/// asking nothing.
pub(crate) fn print_silent_signin_summary(selected: &[&Platform], canopy_dir: &Path) {
    let rows = build_rows(selected, canopy_dir);
    render_signin_quiet(&rows, &mut std::io::stdout());
    let outcome = outcome_of(&rows);
    print!(
        "{}",
        build_summary(
            &outcome.signed_in,
            &outcome.needs_sign_in,
            &outcome.cannot_check,
            canopy_dir,
            term_width(),
        )
    );
}

/// Group rows by state; each harness lands in exactly one group.
pub(crate) fn outcome_of(rows: &[SigninRow]) -> SigninOutcome {
    let mut outcome = SigninOutcome {
        signed_in: Vec::new(),
        needs_sign_in: Vec::new(),
        cannot_check: Vec::new(),
    };
    for row in rows {
        let group = match row.state {
            SigninState::SignedIn => &mut outcome.signed_in,
            SigninState::NotSignedIn => &mut outcome.needs_sign_in,
            SigninState::CannotCheck => &mut outcome.cannot_check,
        };
        group.push(row.name.clone());
    }
    outcome
}

/// Print each row's state; asks nothing.
pub(crate) fn render_signin_quiet(rows: &[SigninRow], out: &mut dyn Write) {
    let _ = writeln!(out);
    let _ = writeln!(out, "  Sign-in status:");
    for row in rows {
        let _ = writeln!(out, "  {row}");
    }
}

/// The login commands waiting for approval that belong to the picked rows.
pub(crate) fn staged_login_changes(
    pending: &[PendingChange],
    picks: &[SigninRow],
) -> Vec<PendingChange> {
    pending
        .iter()
        .filter(|c| {
            c.field == "login_command"
                && picks
                    .iter()
                    .any(|p| p.name == c.cli && p.staged_login.is_some())
        })
        .cloned()
        .collect()
}

/// Show the list, let the user pick any harnesses, then sign them in one by
/// one. Esc, or an empty pick, moves on.
fn run_signin_step_tty(selected: &[&Platform], canopy_dir: &Path, rows: &mut [SigninRow]) {
    println!();
    println!("  Sign in to your harnesses (Esc skips this step):");
    for row in rows.iter().filter(|r| !r.pickable()) {
        let reason = if row.state == SigninState::SignedIn {
            ""
        } else {
            " — no login command; sign in from its docs"
        };
        println!("  {row}{reason}");
    }
    let options: Vec<SigninRow> = rows.iter().filter(|r| r.pickable()).cloned().collect();
    if options.is_empty() {
        return;
    }
    let picks = MultiSelect::new(
        "Pick harnesses to sign in to (Space toggles, Enter starts):",
        options,
    )
    .prompt()
    .unwrap_or_default();
    if picks.is_empty() || !approve_staged(&picks, canopy_dir) {
        return;
    }
    for pick in &picks {
        let Some(platform) = selected.iter().find(|p| p.name == pick.name) else {
            continue;
        };
        let state = sign_in_one(platform, canopy_dir);
        set_state(rows, &pick.name, state);
    }
}

/// Ask once for approval of the staged login commands of the picks, then
/// apply only those. Returns false when nothing may run.
fn approve_staged(picks: &[SigninRow], canopy_dir: &Path) -> bool {
    let changes = staged_login_changes(&load_pending(canopy_dir), picks);
    if changes.is_empty() {
        return true;
    }
    println!("  These login commands are waiting for registry approval:");
    for pick in picks.iter().filter(|p| p.staged_login.is_some()) {
        println!(
            "  {}: {}",
            pick.name,
            pick.staged_login.as_deref().unwrap_or_default()
        );
    }
    let approved = Confirm::new("Approve these login commands and start the sign-ins?")
        .with_default(false)
        .prompt()
        .unwrap_or(false);
    if !approved {
        println!("  Declined: no login command applied, no sign-in started.");
        return false;
    }
    apply_changes(canopy_dir, &changes)
}

/// Apply the approved login commands through the registry's own apply path.
fn apply_changes(canopy_dir: &Path, changes: &[PendingChange]) -> bool {
    let Some(home) = canopy_dir.parent() else {
        println!("  could not apply the login commands: no home directory");
        return false;
    };
    match apply_pending(home, changes) {
        Ok(outcome) => {
            for line in &outcome.skipped {
                println!("  {line}");
            }
            true
        }
        Err(err) => {
            println!("  could not apply the login commands: {err}");
            false
        }
    }
}

/// Run one harness's sign-in and return its resulting state.
fn sign_in_one(platform: &Platform, canopy_dir: &Path) -> SigninState {
    println!();
    println!("  {}", platform.name);
    if let Some(url) = platform.docs_url.as_deref() {
        println!("  Docs: {url}");
    }
    match resolve_login_platform(canopy_dir, platform) {
        Ok(approved) => run_login(&approved),
        Err(msg) => println!("  {msg}"),
    }
    let state = state_of(status_for_platform(platform, canopy_dir));
    println!("  {}: {}", platform.name, state.word());
    state
}

/// Run an approved login command in a PTY and report how it ended.
fn run_login(platform: &Platform) {
    let Some(cmd) = platform.login_command.as_deref() else {
        return;
    };
    println!("  {LOGIN_INSTRUCTION}");
    match run_login_pty(cmd) {
        LoginRun::Cancelled => println!("  login cancelled"),
        LoginRun::Failed(msg) => println!("  login failed: {msg}"),
        LoginRun::Exited(0) => {}
        LoginRun::Exited(code) => println!("  login command exited with code {code}"),
    }
}

/// Record one harness's refreshed state.
fn set_state(rows: &mut [SigninRow], name: &str, state: SigninState) {
    if let Some(row) = rows.iter_mut().find(|r| r.name == name) {
        row.state = state;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, state: SigninState, login: Option<&str>) -> SigninRow {
        SigninRow {
            name: name.to_string(),
            state,
            docs_url: None,
            login_cmd: login.map(str::to_string),
            staged_login: None,
        }
    }

    fn rows() -> Vec<SigninRow> {
        vec![
            row("opencode", SigninState::SignedIn, Some("login")),
            row("claude", SigninState::NotSignedIn, Some("login")),
            row("mystery", SigninState::CannotCheck, None),
        ]
    }

    #[test]
    fn outcome_groups_each_harness_by_its_state() {
        let outcome = outcome_of(&rows());
        assert_eq!(outcome.signed_in, vec!["opencode".to_string()]);
        assert_eq!(outcome.needs_sign_in, vec!["claude".to_string()]);
        assert_eq!(outcome.cannot_check, vec!["mystery".to_string()]);
    }

    #[test]
    fn quiet_prints_each_state_and_asks_nothing() {
        let mut buf = Vec::new();
        render_signin_quiet(&rows(), &mut buf);
        let out = String::from_utf8(buf).unwrap();
        assert!(out.contains("opencode: signed in"), "rows:\n{out}");
        assert!(out.contains("claude: not signed in"), "rows:\n{out}");
        assert!(out.contains("mystery: cannot be checked"), "rows:\n{out}");
    }

    #[test]
    fn staged_changes_keep_only_picked_login_commands() {
        let change = |cli: &str, field: &str| PendingChange {
            cli: cli.to_string(),
            field: field.to_string(),
            old: serde_json::json!(null),
            new: serde_json::json!("new"),
            fetched_at: "t".to_string(),
        };
        let pending = vec![
            change("claude", "login_command"),
            change("claude", "headless_mode"),
            change("codex", "login_command"),
        ];
        let mut picked = row("claude", SigninState::NotSignedIn, Some("new"));
        picked.staged_login = Some("new".to_string());
        let changes = staged_login_changes(&pending, &[picked]);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].cli, "claude");
        assert_eq!(changes[0].field, "login_command");
    }

    #[test]
    fn non_tty_step_with_no_harnesses_asks_nothing() {
        let dir = tempfile::TempDir::new().unwrap();
        let outcome = run_signin_step(&[], dir.path(), false);
        assert!(outcome.signed_in.is_empty());
        assert!(outcome.needs_sign_in.is_empty());
        assert!(outcome.cannot_check.is_empty());
    }
}
