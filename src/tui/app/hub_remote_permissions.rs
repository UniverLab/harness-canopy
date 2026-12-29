//! The per-session permission list of a trusted guest on the Remote tab.
//!
//! `p` on a trusted row opens that guest's grants: each named session with
//! its stored write permission, or the one all-sessions entry. `Space`
//! flips the selected entry between view and write through the admin
//! surface's `trust_set_permission`. The list always shows what the view
//! stores, so a refused toggle never shows as applied, and it reads the
//! view afresh on every draw, so a change made from the phone shows here
//! after the next status refresh.

use ratatui::crossterm::event::KeyCode;

use super::hub_remote::{RemoteRow, RemoteWriteResult};
use super::types::App;
use crate::remote::admin_client::admin_remote_post;
use crate::remote::panel::RemoteView;

/// The open permission list: the guest it belongs to and the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PermissionList {
    /// The trusted login whose grants the list shows.
    pub login: String,
    /// The highlighted entry.
    pub cursor: usize,
}

/// One entry of the list: the session name (`None` for the all-sessions
/// grant) and its stored write permission.
pub(crate) type PermissionEntry = (Option<String>, bool);

/// The entries the list shows for `login`, as the view stores them now.
pub(crate) fn entries(view: &RemoteView, login: &str) -> Vec<PermissionEntry> {
    let Some(profile) = view.trusted.iter().find(|profile| profile.login == login) else {
        return Vec::new();
    };
    if profile.all_sessions {
        return vec![(None, profile.write_all)];
    }
    profile
        .session_permissions
        .iter()
        .map(|(name, write)| (Some(name.clone()), *write))
        .collect()
}

/// The `trust_set_permission` body: the `session` key only for a named
/// session, so an absent key changes the all-sessions permission.
pub(crate) fn permission_body(
    login: &str,
    session: Option<&str>,
    write: bool,
) -> serde_json::Value {
    let mut body = serde_json::json!({
        "action": "trust_set_permission",
        "login": login,
        "write": write,
        "confirm": true,
    });
    if let Some(name) = session {
        body["session"] = serde_json::Value::from(name);
    }
    body
}

/// Send one permission change and report its outcome.
fn set_permission(
    port: &str,
    login: &str,
    session: Option<&str>,
    write: bool,
) -> RemoteWriteResult {
    let result = admin_remote_post(port, &permission_body(login, session, write)).map(|_| {
        format!(
            "{login}: {} now {}",
            session.unwrap_or("all sessions"),
            if write { "write" } else { "view" }
        )
    });
    RemoteWriteResult::Permission(result)
}

impl App {
    /// `p` on a trusted row: open its permission list with the cursor on
    /// the first entry. Any other row is a no-op.
    pub(crate) fn open_permission_list(&mut self) {
        let Some(RemoteRow::Trusted(index)) = self.selected_remote_row() else {
            return;
        };
        let Some(profile) = self.hub.remote.view.trusted.get(index) else {
            return;
        };
        self.hub.remote.permissions = Some(PermissionList {
            login: profile.login.clone(),
            cursor: 0,
        });
    }

    /// Route one key to the open list: `Up`/`Down` move, `Space` toggles
    /// the highlighted entry, `Esc` closes the list.
    pub(crate) fn permission_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Up => self.move_permission_cursor(false),
            KeyCode::Down => self.move_permission_cursor(true),
            KeyCode::Char(' ') => self.toggle_permission(),
            KeyCode::Esc => self.hub.remote.permissions = None,
            _ => {}
        }
    }

    /// Move the cursor one entry, clamped to the entries the view holds.
    fn move_permission_cursor(&mut self, forward: bool) {
        let Some(list) = self.hub.remote.permissions.as_mut() else {
            return;
        };
        let count = entries(&self.hub.remote.view, &list.login).len();
        list.cursor = if forward {
            (list.cursor + 1).min(count.saturating_sub(1))
        } else {
            list.cursor.saturating_sub(1)
        };
    }

    /// `Space`: send the highlighted entry's opposite permission at once.
    /// The stored mark stays until the next status refresh shows the
    /// daemon's answer.
    fn toggle_permission(&mut self) {
        let Some(list) = self.hub.remote.permissions.as_ref() else {
            return;
        };
        let login = list.login.clone();
        let Some((session, write)) = entries(&self.hub.remote.view, &login)
            .get(list.cursor)
            .cloned()
        else {
            return;
        };
        self.spawn_remote_write(move |port| {
            set_permission(&port, &login, session.as_deref(), !write)
        });
    }
}

#[cfg(test)]
#[path = "hub_remote_permissions_tests.rs"]
mod tests;
