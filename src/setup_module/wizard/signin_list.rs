//! Rows of the setup sign-in list: one per chosen harness, with its state,
//! its login command (approved or staged) and whether it can be picked.

use crate::setup_module::login::{check_all_parallel, signin_word, LoginStatus};
use crate::setup_module::models::Platform;
use crate::setup_module::registry_pending::{load_pending, PendingChange};
use std::fmt;
use std::path::Path;

/// The three states a harness can show in the sign-in list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SigninState {
    SignedIn,
    NotSignedIn,
    CannotCheck,
}

impl SigninState {
    /// The state in words, as the list and the summary print it.
    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::SignedIn => signin_word(LoginStatus::Authenticated),
            Self::NotSignedIn => signin_word(LoginStatus::NotAuthenticated),
            Self::CannotCheck => signin_word(LoginStatus::Unknown),
        }
    }
}

/// Map a check result onto the three states. Only a passing or failing check
/// says whether the harness is signed in; everything else cannot be checked.
pub(crate) fn state_of(status: LoginStatus) -> SigninState {
    match status {
        LoginStatus::Authenticated => SigninState::SignedIn,
        LoginStatus::NotAuthenticated => SigninState::NotSignedIn,
        LoginStatus::NotVerifiable | LoginStatus::NoCommand | LoginStatus::Unknown => {
            SigninState::CannotCheck
        }
    }
}

/// One harness in the sign-in list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SigninRow {
    pub(crate) name: String,
    pub(crate) state: SigninState,
    pub(crate) docs_url: Option<String>,
    /// The login command the registry lists for this harness.
    pub(crate) login_cmd: Option<String>,
    /// The login command waiting for registry approval, if any.
    pub(crate) staged_login: Option<String>,
}

impl SigninRow {
    /// A row can be picked when it is not signed in yet and has a login
    /// command to run.
    pub(crate) fn pickable(&self) -> bool {
        self.state != SigninState::SignedIn && self.login_cmd.is_some()
    }
}

impl fmt::Display for SigninRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.name, self.state.word())
    }
}

/// Build one row per harness: check each state, and read any login command
/// still waiting for registry approval.
pub(crate) fn build_rows(selected: &[&Platform], canopy_dir: &Path) -> Vec<SigninRow> {
    let owned: Vec<Platform> = selected.iter().map(|p| (*p).clone()).collect();
    let statuses = check_all_parallel(&owned, canopy_dir);
    let pending = load_pending(canopy_dir);
    owned
        .iter()
        .map(|p| {
            let state = statuses
                .iter()
                .find(|(n, _)| *n == p.name)
                .map_or(SigninState::CannotCheck, |(_, s)| state_of(*s));
            SigninRow {
                name: p.name.clone(),
                state,
                docs_url: p.docs_url.clone(),
                login_cmd: p.login_command.clone(),
                staged_login: staged_login_for(&pending, &p.name),
            }
        })
        .collect()
}

/// The login command of `name` that is still waiting for registry approval.
fn staged_login_for(pending: &[PendingChange], name: &str) -> Option<String> {
    pending
        .iter()
        .find(|c| c.cli == name && c.field == "login_command")
        .and_then(|c| c.new.as_str().map(str::to_string))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(state: SigninState, login: Option<&str>) -> SigninRow {
        SigninRow {
            name: "demo".to_string(),
            state,
            docs_url: None,
            login_cmd: login.map(str::to_string),
            staged_login: None,
        }
    }

    #[test]
    fn state_of_maps_the_three_states() {
        assert_eq!(state_of(LoginStatus::Authenticated), SigninState::SignedIn);
        assert_eq!(
            state_of(LoginStatus::NotAuthenticated),
            SigninState::NotSignedIn
        );
        for status in [
            LoginStatus::NotVerifiable,
            LoginStatus::NoCommand,
            LoginStatus::Unknown,
        ] {
            assert_eq!(state_of(status), SigninState::CannotCheck);
        }
    }

    #[test]
    fn signed_in_rows_cannot_be_picked() {
        assert!(!row(SigninState::SignedIn, Some("login")).pickable());
    }

    #[test]
    fn rows_without_a_login_command_cannot_be_picked() {
        assert!(!row(SigninState::NotSignedIn, None).pickable());
        assert!(!row(SigninState::CannotCheck, None).pickable());
    }

    #[test]
    fn unchecked_and_not_signed_in_rows_with_a_login_can_be_picked() {
        assert!(row(SigninState::NotSignedIn, Some("login")).pickable());
        assert!(row(SigninState::CannotCheck, Some("login")).pickable());
    }

    fn change(cli: &str, field: &str, new: &str) -> PendingChange {
        PendingChange {
            cli: cli.to_string(),
            field: field.to_string(),
            old: serde_json::json!(null),
            new: serde_json::json!(new),
            fetched_at: "t".to_string(),
        }
    }

    #[test]
    fn staged_login_is_found_only_for_its_own_harness_and_field() {
        let pending = vec![
            change("claude", "headless_mode", "--b"),
            change("codex", "login_command", "codex login"),
        ];
        assert_eq!(
            staged_login_for(&pending, "codex").as_deref(),
            Some("codex login")
        );
        assert_eq!(staged_login_for(&pending, "claude"), None);
        assert_eq!(staged_login_for(&[], "codex"), None);
    }

    #[test]
    fn display_names_the_harness_and_its_state() {
        let r = row(SigninState::NotSignedIn, Some("login"));
        assert_eq!(r.to_string(), "demo: not signed in");
    }
}
