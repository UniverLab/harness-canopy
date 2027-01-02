//! The trust form: add a trusted GitHub profile or edit one's grant.
//!
//! `t` on the Remote tab opens a blank form; `Enter` on a trusted row opens
//! it prefilled for that login. The form edits a username plus a
//! comma-separated session list, with all-sessions, upload and write
//! toggles and a writable-names field: `Tab` (or `↑`/`↓`) moves between
//! the six stops, typing edits the text stops, `a`/`u`/`w` or `Space`
//! flips the focused toggle, `Enter` submits through the daemon, `Esc`
//! closes without saving.

use crate::remote::panel::TrustedView;

/// Which stop of the trust form has the cursor.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum TrustField {
    /// The GitHub username.
    #[default]
    Login,
    /// The comma-separated session names.
    Sessions,
    /// The all-sessions toggle.
    All,
    /// The upload-permission toggle.
    Upload,
    /// The write-everywhere toggle.
    Write,
    /// The comma-separated writable session names.
    WriteSessions,
}

/// The add/edit form state, closed until opened.
#[derive(Debug, Default)]
pub struct TrustForm {
    /// Whether the overlay is up.
    pub open: bool,
    /// The username being trusted.
    pub login: String,
    /// The granted names as typed, comma-separated.
    pub sessions: String,
    /// Whether the grant covers every session.
    pub all: bool,
    /// Whether the grant allows uploads into those sessions.
    pub upload: bool,
    /// Whether the grant writes into every granted session.
    pub write: bool,
    /// The writable names as typed, comma-separated.
    pub write_sessions: String,
    /// The stop under the cursor.
    pub focus: TrustField,
}

impl TrustForm {
    /// Open a blank form for a new profile.
    pub fn open_new(&mut self) {
        *self = Self {
            open: true,
            ..Self::default()
        };
    }

    /// Open the form prefilled with one profile's grant.
    pub fn open_edit(&mut self, profile: &TrustedView) {
        let writable: Vec<String> = profile
            .session_permissions
            .iter()
            .filter(|(_, write)| *write)
            .map(|(name, _)| name.clone())
            .collect();
        *self = Self {
            open: true,
            login: profile.login.clone(),
            sessions: profile.sessions.join(", "),
            all: profile.all_sessions,
            upload: profile.upload,
            write: profile.write_all,
            write_sessions: writable.join(", "),
            focus: TrustField::default(),
        };
    }

    /// Hide the overlay; the draft is dropped.
    pub fn close(&mut self) {
        self.open = false;
    }

    /// Flip the all-sessions toggle.
    pub fn toggle_all(&mut self) {
        self.all = !self.all;
    }

    /// Flip the upload toggle.
    pub fn toggle_upload(&mut self) {
        self.upload = !self.upload;
    }

    /// Flip the write-everywhere toggle.
    pub fn toggle_write(&mut self) {
        self.write = !self.write;
    }

    /// Move the cursor between the six stops.
    pub fn cycle_focus(&mut self, forward: bool) {
        let order = [
            TrustField::Login,
            TrustField::Sessions,
            TrustField::All,
            TrustField::Upload,
            TrustField::Write,
            TrustField::WriteSessions,
        ];
        let at = order
            .iter()
            .position(|field| *field == self.focus)
            .unwrap_or(0);
        let next = if forward {
            (at + 1) % order.len()
        } else {
            (at + order.len() - 1) % order.len()
        };
        self.focus = order[next];
    }

    /// The granted names: trimmed, empties dropped, order kept.
    pub fn sessions_list(&self) -> Vec<String> {
        split_names(&self.sessions)
    }

    /// The writable names: trimmed, empties dropped, order kept.
    pub fn write_sessions_list(&self) -> Vec<String> {
        split_names(&self.write_sessions)
    }

    /// Type one character into the focused text stop (a no-op on the toggle).
    pub fn push_char(&mut self, c: char) {
        match self.focus {
            TrustField::Login => self.login.push(c),
            TrustField::Sessions => self.sessions.push(c),
            TrustField::WriteSessions => self.write_sessions.push(c),
            TrustField::All | TrustField::Upload | TrustField::Write => {}
        }
    }

    /// Delete one character from the focused text stop.
    pub fn pop_char(&mut self) {
        match self.focus {
            TrustField::Login => {
                self.login.pop();
            }
            TrustField::Sessions => {
                self.sessions.pop();
            }
            TrustField::WriteSessions => {
                self.write_sessions.pop();
            }
            TrustField::All | TrustField::Upload | TrustField::Write => {}
        }
    }
}

/// Split a comma-separated field: trimmed, empties dropped, order kept.
fn split_names(field: &str) -> Vec<String> {
    field
        .split(',')
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_new_resets_and_open_edit_prefills() {
        let mut form = TrustForm::default();
        form.open_new();
        assert!(form.open);
        assert!(form.login.is_empty());
        assert!(!form.all);

        form.login = "stale".to_string();
        form.open_edit(&TrustedView {
            write_all: false,
            session_permissions: vec![("alpha".to_string(), false), ("beta".to_string(), true)],
            login: "guest".to_string(),
            all_sessions: false,
            sessions: vec!["alpha".to_string(), "beta".to_string()],
            upload: true,
            connected: false,
        });
        assert!(form.open);
        assert_eq!(form.login, "guest");
        assert_eq!(form.sessions, "alpha, beta");
        assert!(!form.all);
        assert!(form.upload);
        assert!(!form.write);
        assert_eq!(form.write_sessions, "beta");
        assert_eq!(form.write_sessions_list(), vec!["beta"]);

        form.close();
        assert!(!form.open);
    }

    #[test]
    fn sessions_list_trims_and_drops_empties() {
        let form = TrustForm {
            sessions: " alpha,, beta , ".to_string(),
            ..TrustForm::default()
        };
        assert_eq!(form.sessions_list(), vec!["alpha", "beta"]);
    }

    #[test]
    fn focus_cycles_through_all_six_stops() {
        let mut form = TrustForm::default();
        assert_eq!(form.focus, TrustField::Login);
        form.cycle_focus(true);
        assert_eq!(form.focus, TrustField::Sessions);
        form.cycle_focus(true);
        assert_eq!(form.focus, TrustField::All);
        form.cycle_focus(true);
        assert_eq!(form.focus, TrustField::Upload);
        form.cycle_focus(true);
        assert_eq!(form.focus, TrustField::Write);
        form.cycle_focus(true);
        assert_eq!(form.focus, TrustField::WriteSessions);
        form.cycle_focus(true);
        assert_eq!(form.focus, TrustField::Login);
        form.cycle_focus(false);
        assert_eq!(form.focus, TrustField::WriteSessions);
    }

    #[test]
    fn typing_edits_text_stops_and_never_the_toggle() {
        let mut form = TrustForm::default();
        form.push_char('g');
        assert_eq!(form.login, "g");
        form.cycle_focus(true);
        form.push_char('a');
        assert_eq!(form.sessions, "a");
        form.pop_char();
        assert!(form.sessions.is_empty());
        form.cycle_focus(true);
        assert_eq!(form.focus, TrustField::All);
        form.push_char('a');
        form.pop_char();
        assert!(form.login == "g" && form.sessions.is_empty());
        form.toggle_all();
        assert!(form.all);
    }
}
