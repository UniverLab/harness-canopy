//! Mouse handling for the unified Ctrl+N `NewAgentDialog`.
//!
//! Uses `app.last_new_agent_inner_rect` and `app.new_agent_hit_map` recorded by
//! `draw_new_agent_dialog` so hit-testing stays aligned with the rendered layout.

use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;

use super::new_agent_dialog::confirm_unified_launch;
use crate::tui::app::dialog::{LaunchMode, NewAgentDialog};
use crate::tui::app::types::App;
use crate::tui::ui::dialogs::new_agent_dialog::UnifiedHitMap;

/// Handle a mouse event while `Focus::NewAgentDialog` is active.
pub(crate) fn handle_new_agent_dialog_mouse(app: &mut App, mouse: &MouseEvent) {
    let Some(inner) = app.last_new_agent_inner_rect else {
        return;
    };
    if !rect_contains(inner, mouse.column, mouse.row) {
        return;
    }
    let rel_y = (mouse.row - inner.y) as usize;
    let rel_x = (mouse.column - inner.x) as usize;

    let is_edit = match app.new_agent_dialog.as_ref() {
        Some(d) => d.is_edit_mode(),
        None => return,
    };
    if is_edit {
        return;
    }

    let hit = app.new_agent_hit_map.clone();
    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => handle_click(app, &hit, rel_x, rel_y),
        MouseEventKind::ScrollUp => handle_scroll(app, &hit, rel_y, false),
        MouseEventKind::ScrollDown => handle_scroll(app, &hit, rel_y, true),
        _ => {}
    }
}

fn rect_contains(rect: Rect, col: u16, row: u16) -> bool {
    col >= rect.x
        && col < rect.x.saturating_add(rect.width)
        && row >= rect.y
        && row < rect.y.saturating_add(rect.height)
}

fn handle_click(app: &mut App, hit: &UnifiedHitMap, rel_x: usize, rel_y: usize) {
    enum ClickAction {
        None,
        Launch,
    }

    let action = {
        let Some(dialog) = app.new_agent_dialog.as_mut() else {
            return;
        };
        if hit.mode_row == Some(rel_y) {
            if handle_mode_row_click(dialog, hit, rel_x) {
                ClickAction::Launch
            } else {
                ClickAction::None
            }
        } else if handle_body_click(dialog, hit, rel_y) {
            ClickAction::Launch
        } else {
            ClickAction::None
        }
    };

    if matches!(action, ClickAction::Launch) {
        confirm_unified_launch(app);
    }
}

fn handle_mode_row_click(dialog: &mut NewAgentDialog, hit: &UnifiedHitMap, rel_x: usize) -> bool {
    dialog.field = 0;
    if hit
        .launch_btn
        .is_some_and(|(x0, x1)| rel_x >= x0 && rel_x < x1)
    {
        return true;
    }
    if let Some((_, _, mode)) = hit
        .mode_spans
        .iter()
        .find(|(x0, x1, _)| rel_x >= *x0 && rel_x < *x1)
    {
        dialog.set_launch_mode(*mode);
    }
    false
}

fn handle_body_click(dialog: &mut NewAgentDialog, hit: &UnifiedHitMap, rel_y: usize) -> bool {
    if hit.dir_row == Some(rel_y) {
        dialog.field = 1;
        return false;
    }
    if in_span(rel_y, hit.dir_entries_start_y, hit.dir_entries_count) {
        let start = hit.dir_entries_start_y.unwrap_or(0);
        click_dir_entry(dialog, rel_y - start, hit.dir_visible.max(1));
        return false;
    }
    if hit.harness_row == Some(rel_y) {
        dialog.field = 2;
        if !dialog.available_clis.is_empty() {
            let next = crate::tui::selection::move_index(
                dialog.cli_index,
                dialog.available_clis.len(),
                true,
            );
            dialog.set_cli_index(next);
        }
        return false;
    }
    if dialog.cli_picker_open && in_span(rel_y, hit.cli_picker_start_y, hit.cli_picker_count) {
        let start = hit.cli_picker_start_y.unwrap_or(0);
        click_cli_picker_entry(dialog, rel_y - start);
        return false;
    }
    if hit.yolo_row == Some(rel_y) {
        dialog.field = 3;
        if dialog.selected_yolo_flag().is_some() {
            dialog.yolo_mode = !dialog.yolo_mode;
        }
        return false;
    }
    if hit.sandbox_row == Some(rel_y) {
        dialog.field = 4;
        dialog.sandbox_mode = !dialog.sandbox_mode;
        return false;
    }
    if hit.shell_row == Some(rel_y) {
        dialog.field = 2;
        if !dialog.available_shells.is_empty() {
            dialog.shell_index = crate::tui::selection::move_index(
                dialog.shell_index,
                dialog.available_shells.len(),
                true,
            );
        }
        return false;
    }
    if in_span(rel_y, hit.sessions_start_y, hit.sessions_count) {
        let start = hit.sessions_start_y.unwrap_or(0);
        return click_inline_session(dialog, rel_y - start, hit.sessions_visible.max(1));
    }
    false
}

fn in_span(rel_y: usize, start: Option<usize>, count: usize) -> bool {
    start.is_some_and(|s| rel_y >= s && rel_y < s + count)
}

fn in_rows(rel_y: usize, bounds: Option<(usize, usize)>) -> bool {
    bounds.is_some_and(|(start, end)| rel_y >= start && rel_y < end)
}

fn click_dir_entry(dialog: &mut NewAgentDialog, row_offset: usize, visible: usize) {
    let filtered = dialog.filtered_dir_entries();
    if filtered.is_empty() {
        return;
    }
    let window_scroll =
        crate::tui::selection::clamp_scroll(dialog.dir_selected, 0, filtered.len(), visible);
    let idx = window_scroll + row_offset;
    if idx >= filtered.len() {
        return;
    }
    dialog.field = 1;
    if dialog.dir_selected == idx {
        dialog.navigate_to_selected();
    } else {
        dialog.dir_selected = idx;
        dialog.update_dir_preview();
    }
}

fn click_cli_picker_entry(dialog: &mut NewAgentDialog, row_offset: usize) {
    let filtered = dialog.filtered_cli_indices();
    if filtered.is_empty() {
        return;
    }
    let window_scroll =
        crate::tui::selection::clamp_scroll(dialog.cli_picker_idx, 0, filtered.len(), 6);
    let idx = window_scroll + row_offset;
    if let Some(&cli_idx) = filtered.get(idx) {
        dialog.set_cli_index(cli_idx);
        dialog.close_cli_picker();
    }
}

fn click_inline_session(dialog: &mut NewAgentDialog, row_offset: usize, visible: usize) -> bool {
    dialog.field = 3;
    if let Some(picker) = dialog.session_resume_picker.as_mut() {
        let total = picker.total_rows();
        let scroll = crate::tui::selection::clamp_scroll(picker.index, 0, total, visible);
        let idx = scroll + row_offset;
        if idx >= total {
            return false;
        }
        picker.index = idx;
        return true;
    }
    if dialog.session_picker_open {
        let total = dialog.session_entries.len();
        let scroll =
            crate::tui::selection::clamp_scroll(dialog.session_picker_idx, 0, total, visible);
        let idx = scroll + row_offset;
        if idx >= total {
            return false;
        }
        dialog.session_picker_idx = idx;
        return true;
    }
    false
}

fn handle_scroll(app: &mut App, hit: &UnifiedHitMap, rel_y: usize, forward: bool) {
    let Some(dialog) = app.new_agent_dialog.as_mut() else {
        return;
    };
    if dialog.cli_picker_open && in_rows(rel_y, hit.cli_picker_rect_rows) {
        if forward {
            dialog.move_cli_picker_next();
        } else {
            dialog.move_cli_picker_prev();
        }
        return;
    }
    if in_rows(rel_y, hit.sessions_rect_rows) {
        let visible = hit.sessions_visible.max(1);
        if let Some(picker) = dialog.session_resume_picker.as_mut() {
            picker.move_selection(forward, visible);
        } else if dialog.session_picker_open && !dialog.session_entries.is_empty() {
            dialog.session_picker_idx = crate::tui::selection::move_index(
                dialog.session_picker_idx,
                dialog.session_entries.len(),
                forward,
            );
        }
        return;
    }
    if in_rows(rel_y, hit.dir_rect_rows) || dialog.launch_mode() != LaunchMode::ResumeSession {
        let len = dialog.filtered_dir_entries().len();
        if len > 0 {
            dialog.dir_selected =
                crate::tui::selection::move_index(dialog.dir_selected, len, forward);
            dialog.update_dir_preview();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::session::InteractiveSession;
    use crate::tui::app::dialog::NewAgentDialog;
    use crate::tui::ui::dialogs::new_agent_dialog::draw_new_agent_dialog;
    use crate::tui::ui::theme::Theme;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use std::collections::HashSet;

    fn app_with_drawn_dialog(dialog: NewAgentDialog) -> App {
        let path = crate::test_support::temp_db_path();
        let db = std::sync::Arc::new(crate::db::Database::new(&path).unwrap());
        let data_dir = tempfile::tempdir().unwrap();
        let mut app = App::new(
            db,
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .unwrap();
        app.new_agent_dialog = Some(dialog);
        redraw(&mut app);
        app
    }

    fn redraw(app: &mut App) {
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).unwrap();
        let theme = Theme::classic();
        terminal
            .draw(|frame| draw_new_agent_dialog(frame, app, &theme))
            .unwrap();
    }

    fn left_click(col: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: col,
            row,
            modifiers: ratatui::crossterm::event::KeyModifiers::NONE,
        }
    }

    fn session(id: &str, cli: &str, dir: &str) -> InteractiveSession {
        InteractiveSession {
            id: id.to_string(),
            name: format!("session-{id}"),
            cli: cli.to_string(),
            working_dir: dir.to_string(),
            args: None,
            started_at: "2026-10-01T09:00:00Z".to_string(),
            status: "completed".to_string(),
            session_type: "interactive".to_string(),
            pid: None,
            boot_id: None,
            harness_conversation_id: None,
        }
    }

    #[test]
    fn mouse_switches_modes_toggles_options_and_scrolls_inline_sessions() {
        let mut d = NewAgentDialog::new(Some("/tmp/proj"));
        d.available_clis = vec![
            crate::domain::models::Cli::new("claude"),
            crate::domain::models::Cli::new("codex"),
        ];
        d.cli_configs = vec![None, None];
        d.working_dir = "/tmp/proj".to_string();
        d.set_resume_data(
            vec![
                session("s1", "claude", "/tmp/proj"),
                session("s2", "claude", "/tmp/proj"),
            ],
            HashSet::new(),
            None,
        );
        let mut app = app_with_drawn_dialog(d);
        let inner = app.last_new_agent_inner_rect.unwrap();

        // Click Sandbox row in NewAgent mode
        let sandbox_y = inner.y + app.new_agent_hit_map.sandbox_row.unwrap() as u16;
        handle_new_agent_dialog_mouse(&mut app, &left_click(inner.x + 5, sandbox_y));
        assert!(app.new_agent_dialog.as_ref().unwrap().sandbox_mode);

        // Click Terminal mode chip on Mode row
        let mode_y = inner.y + app.new_agent_hit_map.mode_row.unwrap() as u16;
        let term_x0 = app
            .new_agent_hit_map
            .mode_spans
            .iter()
            .find(|(_, _, m)| *m == LaunchMode::Terminal)
            .unwrap()
            .0;
        handle_new_agent_dialog_mouse(&mut app, &left_click(inner.x + term_x0 as u16, mode_y));
        assert_eq!(
            app.new_agent_dialog.as_ref().unwrap().launch_mode(),
            LaunchMode::Terminal
        );
        redraw(&mut app);

        // Click Resume session mode chip on Mode row
        let inner = app.last_new_agent_inner_rect.unwrap();
        let mode_y = inner.y + app.new_agent_hit_map.mode_row.unwrap() as u16;
        let res_x0 = app
            .new_agent_hit_map
            .mode_spans
            .iter()
            .find(|(_, _, m)| *m == LaunchMode::ResumeSession)
            .unwrap()
            .0;
        handle_new_agent_dialog_mouse(&mut app, &left_click(inner.x + res_x0 as u16, mode_y));
        assert_eq!(
            app.new_agent_dialog.as_ref().unwrap().launch_mode(),
            LaunchMode::ResumeSession
        );
        redraw(&mut app);
        let inner = app.last_new_agent_inner_rect.unwrap();

        // Scroll down on inline sessions list
        let sess_y = inner.y + app.new_agent_hit_map.sessions_start_y.unwrap() as u16;
        let scroll = MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: inner.x + 5,
            row: sess_y,
            modifiers: ratatui::crossterm::event::KeyModifiers::NONE,
        };
        handle_new_agent_dialog_mouse(&mut app, &scroll);
        assert_eq!(
            app.new_agent_dialog
                .as_ref()
                .unwrap()
                .session_resume_picker
                .as_ref()
                .unwrap()
                .index,
            1
        );
    }

    #[test]
    fn mouse_click_on_launch_button_is_noop_when_resume_list_empty() {
        let mut d = NewAgentDialog::new(Some("/tmp/proj"));
        d.available_clis = vec![crate::domain::models::Cli::new("claude")];
        d.cli_configs = vec![None];
        d.working_dir = "/tmp/proj".to_string();
        d.set_launch_mode(LaunchMode::ResumeSession);
        d.set_resume_data(vec![], HashSet::new(), None);
        let mut app = app_with_drawn_dialog(d);
        let inner = app.last_new_agent_inner_rect.unwrap();
        let mode_y = inner.y + app.new_agent_hit_map.mode_row.unwrap() as u16;
        let btn_x = inner.x + app.new_agent_hit_map.launch_btn.unwrap().0 as u16;

        handle_new_agent_dialog_mouse(&mut app, &left_click(btn_x, mode_y));
        assert!(app.new_agent_dialog.is_some());
    }
}
