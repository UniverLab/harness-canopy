//! Key and mouse routing for the Hub (`F1`) Approvals tab.

use ratatui::crossterm::event::{KeyCode, MouseButton, MouseEvent, MouseEventKind};

use super::mouse::rect_contains_point;
use crate::tui::app::dialog::graph_approval::GraphApprovalDecision;
use crate::tui::app::hub_approvals::decision_for_key;
use crate::tui::app::types::App;

/// Keys on the Approvals tab: ↑↓ move, `Enter`/`a` approve, `R` reject.
pub(super) fn handle_hub_approvals_key(app: &mut App, code: KeyCode) {
    match code {
        KeyCode::Up => app.move_approvals_selection(false),
        KeyCode::Down => app.move_approvals_selection(true),
        _ => {
            if let Some(decision) = decision_for_key(code) {
                app.open_selected_approval(decision);
            }
        }
    }
}

/// A left click on a row selects it; a second click on the selected row opens
/// its decision dialog with Approve focused. True when the click was on a row.
pub(super) fn handle_hub_approvals_mouse(app: &mut App, mouse: &MouseEvent) -> bool {
    if !matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
        return false;
    }
    let hit = app
        .hub
        .approvals
        .row_rects
        .iter()
        .position(|rect| rect_contains_point(*rect, mouse.column, mouse.row));
    let Some(index) = hit else {
        return false;
    };
    if index == app.hub.approvals.selected {
        app.open_selected_approval(GraphApprovalDecision::Approve);
    } else {
        app.hub.approvals.selected = index;
    }
    true
}
