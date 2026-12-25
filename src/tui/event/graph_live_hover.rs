//! Hover preview for the live graph diagram: while the mouse rests over a
//! node or ensemble box, that box's return edges are drawn and the box is
//! marked. The hover never changes the selection, the scroll or follow
//! mode; the pointer position is stored and the diagram re-derives the
//! hovered box from its own on-screen rects when it draws (FR3).

use ratatui::crossterm::event::{MouseEvent, MouseEventKind};
use ratatui::layout::Rect;

use crate::tui::app::types::{App, Focus, SidebarLayer};

/// Records a pointer move over the live graph view and picks the diagram
/// box under it from the rects of the last frame. Moves anywhere else, or
/// while another view holds the focus, clear the hover.
pub(super) fn handle_graph_hover_move(app: &mut App, mouse: &MouseEvent) {
    if mouse.kind != MouseEventKind::Moved {
        return;
    }
    if !graph_view_focused(app) {
        app.graph_hover_pos = None;
        app.graph_hover_key = None;
        return;
    }
    app.graph_hover_pos = Some((mouse.column, mouse.row));
    app.graph_hover_key = graph_box_key_at(&app.graph_box_rects, app.graph_hover_pos);
}

/// Whether the live graph view is the focused, visible panel (the same gate
/// the marker strip's mouse handling uses).
fn graph_view_focused(app: &App) -> bool {
    app.focus == Focus::Preview
        && app.sidebar_layer == SidebarLayer::Automation
        && app.automation_kind == crate::tui::app::AutomationKind::Graph
}

/// The collapse key of the first diagram box under the screen cell `pos`
/// (`column`, `row`), if any.
pub(crate) fn graph_box_key_at(
    rects: &[(String, Rect)],
    pos: Option<(u16, u16)>,
) -> Option<String> {
    let (column, row) = pos?;
    rects
        .iter()
        .find(|(_, rect)| {
            column >= rect.x && column < rect.right() && row >= rect.y && row < rect.bottom()
        })
        .map(|(key, _)| key.clone())
}

#[cfg(test)]
#[path = "graph_live_hover_tests.rs"]
mod tests;
