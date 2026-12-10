//! Mouse ownership for the Approval Review modal: while
//! `app.graph_approval_dialog` is open it owns the mouse — the wheel
//! scrolls the body and every other mouse event is swallowed so nothing
//! reaches the panels or PTY underneath.
use ratatui::crossterm::event::{MouseEvent, MouseEventKind};

use crate::tui::app::types::App;

/// Route one mouse event into the open Approval Review dialog.
/// Returns `true` when the dialog was open (the event is consumed and
/// must not reach the panels or PTY underneath), `false` otherwise.
/// The wheel scrolls the body by 3 lines; every other mouse event is
/// swallowed unchanged.
pub(crate) fn handle_approval_dialog_mouse(app: &mut App, mouse: &MouseEvent) -> bool {
    let Some(dialog) = app.graph_approval_dialog.as_mut() else {
        return false;
    };
    match mouse.kind {
        MouseEventKind::ScrollUp => dialog.scroll_by(-3),
        MouseEventKind::ScrollDown => dialog.scroll_by(3),
        _ => {}
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;
    use crate::tui::app::dialog::{GraphApprovalDecision, GraphApprovalDialog};
    use chrono::Utc;
    use ratatui::crossterm::event::{KeyModifiers, MouseButton};
    use std::sync::Arc;

    fn mouse_app_with_dialog() -> (App, tempfile::TempDir) {
        let path = crate::test_support::temp_db_path();
        let db = Arc::new(Database::new(&path).unwrap());
        let data_dir = tempfile::tempdir().unwrap();
        let mut app = App::new(
            db,
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .unwrap();
        let dialog = GraphApprovalDialog::from_pending(
            "g1".to_string(),
            "Deploy".to_string(),
            crate::db::graphs::PendingApproval {
                run_id: "r1".to_string(),
                node_id: "n1".to_string(),
                node_name: "Gate".to_string(),
                spec_id: "s1".to_string(),
                prompt: "prompt".to_string(),
                artifacts: Vec::new(),
                requested_at: Utc::now(),
            },
            GraphApprovalDecision::Approve,
        );
        dialog.view_max_scroll.set(50);
        app.graph_approval_dialog = Some(dialog);
        (app, data_dir)
    }

    fn wheel(kind: MouseEventKind) -> MouseEvent {
        MouseEvent {
            kind,
            column: 10,
            row: 10,
            modifiers: KeyModifiers::NONE,
        }
    }

    #[test]
    fn wheel_inside_dialog_scrolls_body_by_three_lines() {
        let (mut app, _dir) = mouse_app_with_dialog();

        assert!(handle_approval_dialog_mouse(
            &mut app,
            &wheel(MouseEventKind::ScrollDown)
        ));
        assert_eq!(app.graph_approval_dialog.as_ref().unwrap().scroll_offset, 3);

        assert!(handle_approval_dialog_mouse(
            &mut app,
            &wheel(MouseEventKind::ScrollUp)
        ));
        assert_eq!(app.graph_approval_dialog.as_ref().unwrap().scroll_offset, 0);
    }

    #[test]
    fn other_mouse_events_are_swallowed_without_scrolling() {
        let (mut app, _dir) = mouse_app_with_dialog();

        let click = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 10,
            row: 10,
            modifiers: KeyModifiers::NONE,
        };
        assert!(handle_approval_dialog_mouse(&mut app, &click));
        assert_eq!(app.graph_approval_dialog.as_ref().unwrap().scroll_offset, 0);
        assert!(app.graph_approval_dialog.is_some());
    }

    #[test]
    fn closed_dialog_consumes_nothing() {
        let path = crate::test_support::temp_db_path();
        let db = Arc::new(Database::new(&path).unwrap());
        let data_dir = tempfile::tempdir().unwrap();
        let mut app = App::new(
            db,
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .unwrap();
        assert!(app.graph_approval_dialog.is_none());
        assert!(!handle_approval_dialog_mouse(
            &mut app,
            &wheel(MouseEventKind::ScrollDown)
        ));
    }

    #[test]
    fn dialog_wheel_through_handle_mouse_scrolls_and_stops() {
        let (mut app, _dir) = mouse_app_with_dialog();

        super::super::mouse::handle_mouse(&mut app, wheel(MouseEventKind::ScrollDown)).unwrap();
        assert_eq!(
            app.graph_approval_dialog.as_ref().unwrap().scroll_offset,
            3,
            "wheel scrolled the dialog body through handle_mouse"
        );
        // The panel click handler only answers left presses; the wheel
        // the dialog owns is not one, so it never fires on the way out.
        assert!(!super::super::mouse::handle_panel_mouse(
            &mut app,
            &wheel(MouseEventKind::ScrollDown)
        ));
    }
}
