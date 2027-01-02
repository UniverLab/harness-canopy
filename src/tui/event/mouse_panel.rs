//! Panel chrome mouse handling: the activity panel's draggable left border
//! and the right-panel focus click.
//!
//! Split out of `mouse.rs` to keep every production file within the
//! file-size gate. Re-exported through `mouse.rs`, so existing paths such as
//! `crate::tui::event::mouse::handle_panel_mouse` keep working.

use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

use super::mouse::rect_contains_point;
use super::scroll::clamp_sidebar_scroll;
use crate::tui::app::types::{App, Focus, SidebarLayer};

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

/// Handle a mouse event landing on the live graph view's spec marker strip —
/// reuses the click-map-populated-during-draw pattern from the sidebar and
/// project panel rather than a second hit-testing mechanism. A left-click on
/// a chip selects that spec (entering manual selection, same as arrow-key
/// navigation); the scroll wheel over the chip row pages a truncated strip.
/// Returns `true` if consumed.
pub(super) fn handle_graph_live_panel_mouse(app: &mut App, mouse: &MouseEvent) -> bool {
    if app.focus != Focus::Preview
        || app.sidebar_layer != SidebarLayer::Automation
        || app.automation_kind != crate::tui::app::AutomationKind::Graph
    {
        return false;
    }
    let (panel_w, panel_h) = app.last_panel_inner;
    let panel_rect =
        ratatui::layout::Rect::new(app.last_panel_x, app.last_panel_y, panel_w, panel_h);
    if !rect_contains_point(panel_rect, mouse.column, mouse.row) {
        return false;
    }

    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            if let Some(spec_id) = graph_spec_strip_at(app, mouse.row, mouse.column) {
                app.graph_spec_strip_select(spec_id);
                return true;
            }
            if let Some(group_key) = super::graph_live_hover::graph_box_key_at(
                &app.graph_not_taken_rects,
                Some((mouse.column, mouse.row)),
            ) {
                if !app.graph_expanded_not_taken.remove(&group_key) {
                    app.graph_expanded_not_taken.insert(group_key.clone());
                }
                app.graph_live_selected_not_taken = Some(group_key);
                app.graph_live_selected_node = None;
                app.graph_live_follow = false;
                app.graph_live_focus = crate::tui::app::types::GraphLiveFocus::Graph;
                return true;
            }
            let Some(key) = super::graph_live_hover::graph_box_key_at(
                &app.graph_box_rects,
                Some((mouse.column, mouse.row)),
            ) else {
                return false;
            };
            let node_id = app
                .graph_live_state
                .as_ref()
                .and_then(|s| {
                    s.ensembles
                        .iter()
                        .find(|e| e.ensemble_id == key)
                        .and_then(|e| e.members.first().map(|m| m.node_id.clone()))
                })
                .unwrap_or(key);
            app.graph_live_selected_node = Some(node_id);
            app.graph_live_selected_not_taken = None;
            app.graph_live_follow = false;
            app.graph_live_focus = crate::tui::app::types::GraphLiveFocus::Graph;
            true
        }
        MouseEventKind::ScrollUp
            if graph_spec_strip_row_range(app)
                .is_some_and(|(lo, hi)| mouse.row >= lo && mouse.row <= hi) =>
        {
            scroll_graph_spec_strip(app, 1);
            true
        }
        MouseEventKind::ScrollDown
            if graph_spec_strip_row_range(app)
                .is_some_and(|(lo, hi)| mouse.row >= lo && mouse.row <= hi) =>
        {
            scroll_graph_spec_strip(app, -1);
            true
        }
        MouseEventKind::ScrollUp => {
            app.graph_live_view_scroll_step(-3);
            app.graph_live_follow = false;
            true
        }
        MouseEventKind::ScrollDown => {
            app.graph_live_view_scroll_step(3);
            app.graph_live_follow = false;
            true
        }
        _ => false,
    }
}

/// Map a graph-live-panel (row, col) to the spec id whose marker chip is
/// rendered there, via the click map populated during draw.
fn graph_spec_strip_at(app: &App, row: u16, col: u16) -> Option<String> {
    app.graph_spec_strip_click_map
        .iter()
        .find(|&&(_, chip_row, start, end)| row == chip_row && col >= start && col < end)
        .map(|(id, _, _, _)| id.clone())
}

/// The screen row range the marker strip's chips are rendered on, if any are
/// currently visible (empty when there's no spec queue to show).
fn graph_spec_strip_row_range(app: &App) -> Option<(u16, u16)> {
    if app.graph_spec_strip_click_map.is_empty() {
        return None;
    }
    let min_row = app
        .graph_spec_strip_click_map
        .iter()
        .map(|&(_, r, _, _)| r)
        .min()?;
    let max_row = app
        .graph_spec_strip_click_map
        .iter()
        .map(|&(_, r, _, _)| r)
        .max()?;
    Some((min_row, max_row))
}

fn scroll_graph_spec_strip(app: &mut App, dir: i32) {
    let total = app
        .graph_live_state
        .as_ref()
        .map_or(0, |state| state.spec_queue.len());
    let capacity = app.graph_spec_strip_capacity.max(1);
    app.graph_spec_strip_scroll =
        clamp_sidebar_scroll(app.graph_spec_strip_scroll, total, capacity, dir);
}
