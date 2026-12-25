//! `W` on the home screen opens the workspace approval modal, or shows a
//! notice when nothing is pending.

use super::handle_preview_key;
use crate::db::workspace_approvals::WorkspaceApproval;
use crate::db::Database;
use crate::tui::app::types::App;
use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use std::sync::Arc;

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

fn press_w(app: &mut App) {
    handle_preview_key(app, KeyCode::Char('W'), KeyModifiers::SHIFT).unwrap();
}

#[test]
fn w_with_nothing_pending_opens_nothing_and_shows_a_notice() {
    let (mut app, _db, _dir) = app_with_db();
    press_w(&mut app);
    assert!(app.workspace_approval_dialog.is_none());
    let message = app.graph_action_message.as_ref().expect("notice shown");
    assert!(!message.is_error);
    assert!(message.text.contains("No workspace approvals"));
}

#[test]
fn w_with_a_pending_request_opens_the_modal() {
    let (mut app, db, _dir) = app_with_db();
    let approval = WorkspaceApproval {
        approval_id: "req-a".to_string(),
        token_id: "tok-1".to_string(),
        project_hash: "proj-1".to_string(),
        command: "ls".to_string(),
        status: "pending".to_string(),
    };
    db.insert_workspace_approval(&approval, 100).unwrap();
    press_w(&mut app);
    let dialog = app
        .workspace_approval_dialog
        .as_ref()
        .expect("W opens modal");
    assert_eq!(dialog.selected_id(), Some("req-a"));
}

/// The approval dialog names an OAuth caller by its client name, cleaned the
/// same way as `canopy remote mcp token list`: a stored right-to-left override
/// and a newline never reach the terminal. A CLI token keeps its label.
#[test]
fn the_approval_dialog_prints_an_oauth_client_name_clean() {
    use crate::db::remote_mcp_tokens::{RemoteMcpToken, ORIGIN_OAUTH};
    use crate::tui::app::dialog::workspace_approval::load_rows;
    let (_app, db, _dir) = app_with_db();
    let grant = RemoteMcpToken {
        token_id: "g-dirty".to_string(),
        label: "\u{202E}evil\n".to_string(),
        token_hash: String::new(),
        scopes: "read".to_string(),
        created_at: "2026-01-01T00:00:00Z".to_string(),
        expires_at: None,
        revoked_at: None,
        origin: ORIGIN_OAUTH.to_string(),
        client_name: Some("\u{202E}evil\n".to_string()),
    };
    db.insert_remote_mcp_token(&grant).unwrap();
    let approval = WorkspaceApproval {
        approval_id: "req-dirty".to_string(),
        token_id: "g-dirty".to_string(),
        project_hash: "proj-1".to_string(),
        command: "ls".to_string(),
        status: "pending".to_string(),
    };
    db.insert_workspace_approval(&approval, 100).unwrap();
    let rows = load_rows(&db).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].token_name, "evil");
}
