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
