//! Owner modal for the Remote MCP `workspace` tool's parked `exec` requests.
//!
//! `W` on the home screen lists every pending request. `a` approves the
//! selected one (it runs once, when the token retries), `r` rejects it, and
//! both go through `remote::workspace::approval::decide`, the same function
//! the CLI uses. Commands are redacted before they reach the screen.

use anyhow::Result;
use chrono::{DateTime, Local, Utc};
use ratatui::crossterm::event::KeyCode;

use crate::daemon::handler_seeds_skills::redact_secrets;
use crate::db::Database;
use crate::remote::mcp_client_name::clean_client_name;
use crate::remote::workspace::approval;
use crate::tui::app::dialog::graph_control::GraphActionMessage;
use crate::tui::app::types::App;

/// One pending request as the modal shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorkspaceApprovalRow {
    pub approval_id: String,
    pub token_name: String,
    pub project_name: String,
    /// The command with secret-shaped text already redacted.
    pub command: String,
    /// Unix seconds when the request was parked.
    pub requested_at: i64,
}

/// Modal state: the pending rows and the selected one.
#[derive(Debug, Clone)]
pub(crate) struct WorkspaceApprovalDialog {
    pub rows: Vec<WorkspaceApprovalRow>,
    pub selected: usize,
}

impl WorkspaceApprovalDialog {
    /// Move the selection by `delta` rows, staying inside the list.
    pub(crate) fn move_selection(&mut self, delta: isize) {
        if self.rows.is_empty() {
            self.selected = 0;
            return;
        }
        let last = self.rows.len() - 1;
        self.selected = if delta < 0 {
            self.selected.saturating_sub(delta.unsigned_abs())
        } else {
            self.selected.saturating_add(delta.unsigned_abs()).min(last)
        };
    }

    /// The approval id under the selection, if any row exists.
    pub(crate) fn selected_id(&self) -> Option<&str> {
        self.rows
            .get(self.selected)
            .map(|row| row.approval_id.as_str())
    }
}

/// Load every pending request with its token label and project name.
pub(crate) fn load_rows(db: &Database) -> Result<Vec<WorkspaceApprovalRow>> {
    let projects = db.list_projects()?;
    let mut rows = Vec::new();
    for pending in db.list_pending_workspace_approvals()? {
        let token_name = match db.get_remote_mcp_token(&pending.token_id)? {
            Some(token) => match token.client_name.as_deref() {
                Some(name) => clean_client_name(name),
                None => token.label,
            },
            None => pending.token_id.clone(),
        };
        let project_name = projects
            .iter()
            .find(|project| project.hash == pending.project_hash)
            .map_or_else(
                || pending.project_hash.clone(),
                |project| project.name.clone(),
            );
        rows.push(WorkspaceApprovalRow {
            approval_id: pending.approval_id,
            token_name,
            project_name,
            command: redact_secrets(&pending.command),
            requested_at: pending.created_at,
        });
    }
    Ok(rows)
}

/// Local `YYYY-MM-DD HH:MM` for a unix timestamp, or the raw number when it
/// is out of range.
pub(crate) fn format_requested(unix: i64) -> String {
    DateTime::<Utc>::from_timestamp(unix, 0).map_or_else(
        || unix.to_string(),
        |time| {
            time.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        },
    )
}

impl App {
    /// Open the modal on `W`. With nothing pending it shows a one-line notice
    /// instead and opens nothing.
    pub fn open_workspace_approval_dialog(&mut self) {
        match load_rows(&self.db) {
            Ok(rows) if rows.is_empty() => {
                self.set_workspace_notice(false, "No workspace approvals are waiting.");
            }
            Ok(rows) => {
                self.workspace_approval_dialog =
                    Some(WorkspaceApprovalDialog { rows, selected: 0 });
            }
            Err(err) => {
                self.set_workspace_notice(true, &format!("Failed to load approvals: {err}"));
            }
        }
    }

    /// Route one key into the open modal: Up/Down select, `a` approves,
    /// `r` rejects, Esc closes.
    pub fn handle_workspace_approval_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc => self.workspace_approval_dialog = None,
            KeyCode::Up => self.move_workspace_selection(-1),
            KeyCode::Down => self.move_workspace_selection(1),
            KeyCode::Char('a') => self.decide_selected_workspace_approval(true),
            KeyCode::Char('r') => self.decide_selected_workspace_approval(false),
            _ => {}
        }
    }

    fn move_workspace_selection(&mut self, delta: isize) {
        if let Some(dialog) = self.workspace_approval_dialog.as_mut() {
            dialog.move_selection(delta);
        }
    }

    /// Decide the selected request, then reload the list: the decided row
    /// leaves it, and the modal closes once nothing is left.
    fn decide_selected_workspace_approval(&mut self, approve: bool) {
        let Some(id) = self
            .workspace_approval_dialog
            .as_ref()
            .and_then(|dialog| dialog.selected_id().map(str::to_string))
        else {
            return;
        };
        let now = Utc::now().timestamp();
        match approval::decide(&self.db, &id, approve, now) {
            Ok(true) => {}
            Ok(false) => self.set_workspace_notice(true, "That approval is no longer pending."),
            Err(err) => self.set_workspace_notice(true, &format!("Decision failed: {err}")),
        }
        self.refresh_workspace_approval_dialog();
    }

    fn refresh_workspace_approval_dialog(&mut self) {
        match load_rows(&self.db) {
            Ok(rows) if rows.is_empty() => self.workspace_approval_dialog = None,
            Ok(rows) => {
                if let Some(dialog) = self.workspace_approval_dialog.as_mut() {
                    dialog.rows = rows;
                    dialog.selected = dialog.selected.min(dialog.rows.len() - 1);
                }
            }
            Err(err) => {
                self.workspace_approval_dialog = None;
                self.set_workspace_notice(true, &format!("Failed to reload approvals: {err}"));
            }
        }
    }

    fn set_workspace_notice(&mut self, is_error: bool, text: &str) {
        self.graph_action_message = Some(GraphActionMessage {
            is_error,
            text: text.to_string(),
        });
        self.graph_action_message_at = std::time::Instant::now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::workspace_approvals::WorkspaceApproval;
    use crate::tui::ui::theme::Theme;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use std::sync::Arc;

    const SECRET: &str = "ghp_abcdefghijklmnopqrstuvwx";

    fn app_with_db() -> (App, Arc<Database>, tempfile::TempDir) {
        let path = crate::test_support::temp_db_path();
        let db = Arc::new(Database::new(&path).unwrap());
        let data_dir = tempfile::tempdir().unwrap();
        let app = App::new(
            db.clone(),
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .unwrap();
        (app, db, data_dir)
    }

    fn park(db: &Database, id: &str, command: &str, created_at: i64) {
        let approval = WorkspaceApproval {
            approval_id: id.to_string(),
            token_id: "tok-1".to_string(),
            project_hash: "proj-1".to_string(),
            command: command.to_string(),
            status: "pending".to_string(),
        };
        db.insert_workspace_approval(&approval, created_at).unwrap();
    }

    fn status(db: &Database, id: &str) -> String {
        db.get_workspace_approval(id).unwrap().unwrap().status
    }

    #[test]
    fn a_approves_the_selected_row_and_r_rejects_the_next() {
        let (mut app, db, _dir) = app_with_db();
        park(&db, "req-a", "cargo test", 100);
        park(&db, "req-b", "rm -rf build", 200);

        app.open_workspace_approval_dialog();
        assert_eq!(
            app.workspace_approval_dialog.as_ref().unwrap().rows.len(),
            2
        );
        app.handle_workspace_approval_key(KeyCode::Char('a'));
        assert_eq!(status(&db, "req-a"), "approved");
        assert_eq!(status(&db, "req-b"), "pending");

        let dialog = app
            .workspace_approval_dialog
            .as_ref()
            .expect("one row left");
        assert_eq!(dialog.rows.len(), 1);
        assert_eq!(dialog.selected_id(), Some("req-b"));

        app.handle_workspace_approval_key(KeyCode::Char('r'));
        assert_eq!(status(&db, "req-b"), "rejected");
        assert!(app.workspace_approval_dialog.is_none(), "closes when empty");
    }

    #[test]
    fn down_selects_the_second_row_before_deciding() {
        let (mut app, db, _dir) = app_with_db();
        park(&db, "req-a", "ls", 100);
        park(&db, "req-b", "pwd", 200);

        app.open_workspace_approval_dialog();
        app.handle_workspace_approval_key(KeyCode::Down);
        app.handle_workspace_approval_key(KeyCode::Down);
        assert_eq!(app.workspace_approval_dialog.as_ref().unwrap().selected, 1);
        app.handle_workspace_approval_key(KeyCode::Char('r'));
        assert_eq!(status(&db, "req-b"), "rejected");
        assert_eq!(status(&db, "req-a"), "pending");
    }

    #[test]
    fn render_shows_the_redacted_command_and_never_the_secret() {
        let (mut app, db, _dir) = app_with_db();
        park(&db, "req-a", &format!("export T={SECRET} && ls"), 100);
        app.open_workspace_approval_dialog();

        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let theme = Theme::modern();
        terminal
            .draw(|frame| {
                crate::tui::ui::dialogs::draw_workspace_approval_dialog(frame, &app, &theme);
            })
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(screen.contains("export T=[REDACTED] && ls"), "{screen}");
        assert!(!screen.contains(SECRET), "secret leaked to the screen");
        assert!(screen.contains("req-a"));
    }
}
