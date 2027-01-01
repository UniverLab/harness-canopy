//! Mouse hit-testing for the Hub (`F1`) Shelf tab.

use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

use super::mouse::rect_contains_point;
use crate::tui::app::hub_shelf_review::ShelfMouseAction;
use crate::tui::app::types::App;

/// Handle left clicks on Shelf tab rows, filter chips, action controls,
/// confirmation controls, and comment box controls.
pub(super) fn handle_hub_shelf_mouse(app: &mut App, mouse: &MouseEvent) -> bool {
    if !matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
        return false;
    }
    let modal = app.hub.shelf.comment_box.is_some()
        || app.hub.shelf.approve_confirm
        || app.hub.shelf.delete_confirm;

    if let Some((_, action)) = app
        .hub
        .shelf
        .action_rects
        .iter()
        .find(|(_, rect)| rect_contains_point(*rect, mouse.column, mouse.row))
        .map(|(a, r)| (*r, *a))
    {
        return dispatch_action(app, action, modal);
    }
    if modal {
        return true;
    }
    if let Some(filter) = app
        .hub
        .shelf
        .filter_rects
        .iter()
        .find(|(_, rect)| rect_contains_point(*rect, mouse.column, mouse.row))
        .map(|(f, _)| *f)
    {
        app.set_shelf_filter(filter);
        return true;
    }
    let hit = app
        .hub
        .shelf
        .row_rects
        .iter()
        .find(|(_, rect)| rect_contains_point(*rect, mouse.column, mouse.row))
        .map(|(idx, _)| *idx);
    let Some(index) = hit else {
        return false;
    };
    if index == app.hub.shelf.sel {
        app.open_shelf_selection();
    } else {
        app.select_shelf_index(index);
    }
    true
}

fn dispatch_action(app: &mut App, action: ShelfMouseAction, modal: bool) -> bool {
    match action {
        ShelfMouseAction::ConfirmYes => {
            if app.hub.shelf.approve_confirm {
                app.confirm_shelf_approve();
            } else if app.hub.shelf.delete_confirm {
                app.delete_shelf_selection();
            }
        }
        ShelfMouseAction::ConfirmNo => {
            app.hub.shelf.approve_confirm = false;
            app.hub.shelf.delete_confirm = false;
        }
        ShelfMouseAction::CommentSend => app.submit_shelf_comment(),
        ShelfMouseAction::CommentCancel => app.close_shelf_comment_box(),
        ShelfMouseAction::CommentBody => {
            if let Some(cbox) = app.hub.shelf.comment_box.as_mut() {
                cbox.focus_time = false;
            }
        }
        ShelfMouseAction::CommentTime => {
            if let Some(cbox) = app.hub.shelf.comment_box.as_mut() {
                cbox.focus_time = true;
            }
        }
        _ if modal => {}
        ShelfMouseAction::Open => app.open_shelf_selection(),
        ShelfMouseAction::Approve => app.press_shelf_approve(),
        ShelfMouseAction::Changes => app.press_shelf_changes(),
        ShelfMouseAction::Comment => app.open_shelf_comment_box(false),
        ShelfMouseAction::Mark => app.toggle_shelf_mark(),
        ShelfMouseAction::MarkSession => app.mark_shelf_session(),
        ShelfMouseAction::Delete => {
            if app.selected_shelf_item().is_some() {
                app.hub.shelf.delete_confirm = true;
            }
        }
        ShelfMouseAction::CopyPath => app.copy_shelf_selection_path(),
    }
    true
}
