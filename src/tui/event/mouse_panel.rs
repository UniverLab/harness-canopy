//! Panel chrome mouse handling: the activity panel's draggable left border
//! and the right-panel focus click.
//!
//! Split out of `mouse.rs` to keep every production file within the
//! file-size gate. Re-exported through `mouse.rs`, so existing paths such as
//! `crate::tui::event::mouse::handle_panel_mouse` keep working.

use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

use super::mouse::rect_contains_point;
use crate::tui::app::types::App;

/// Drag the activity panel's left border to size it: a left press exactly on
/// the panel's left border column starts the drag (ahead of panel focus and
/// selection), `Drag` moves the width clamped between the panel minimum and
/// the body minus 40 columns, and `Up` ends it with a single PTY resize —
/// never one per drag step. A drag never starts while a remote device owns
/// the selected session's size.
pub(crate) fn handle_panel_border_drag(app: &mut App, mouse: &MouseEvent) -> bool {
    if app.activity_panel_dragging {
        match mouse.kind {
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(sync) = app.last_sync_area {
                    let edge = sync.x.saturating_add(sync.width);
                    let width = edge.saturating_sub(mouse.column);
                    app.activity_panel_user_width = Some(app.clamp_activity_panel_drag(width));
                }
                return true;
            }
            MouseEventKind::Up(MouseButton::Left) => {
                app.activity_panel_dragging = false;
                app.apply_activity_panel_drag_size();
                app.resize_interactive_agents();
                if let Some(width) = app.activity_panel_user_width {
                    app.activity_panel_width_unsaved = true;
                    app.save_activity_panel_width(width);
                }
                return true;
            }
            _ => return false,
        }
    }
    if !matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
        return false;
    }
    let Some(sync) = app.last_sync_area else {
        return false;
    };
    if mouse.column != sync.x || !rect_contains_point(sync, mouse.column, mouse.row) {
        return false;
    }
    if app.selected_remote_size().is_some() {
        return false;
    }
    app.activity_panel_dragging = true;
    true
}

/// A left-click inside the right panel claims its focus (automatic switches
/// are dropped while focused); a left-click anywhere else releases it.
pub(crate) fn handle_panel_mouse(app: &mut App, mouse: &MouseEvent) -> bool {
    if !matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
        return false;
    }
    let Some(sync_area) = app.last_sync_area else {
        if app.panel_focused {
            app.on_panel_clicked(false);
        }
        return false;
    };
    if rect_contains_point(sync_area, mouse.column, mouse.row) {
        if crate::tui::app::graph_card_data::graph_card_click(app, mouse.row) {
            return true;
        }
        app.on_panel_clicked(true);
        return true;
    }
    if app.panel_focused {
        app.on_panel_clicked(false);
    }
    false
}
