//! Mouse handling for the unified Ctrl+N `NewAgentDialog`.
//!
//! Uses `app.last_new_agent_inner_rect` and `app.new_agent_hit_map` recorded by
//! `draw_new_agent_dialog` so hit-testing stays aligned with the rendered layout.

use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;

use super::new_agent_dialog::create_flow::{launch_new_session, launch_resume_row};
use crate::tui::app::dialog::{CreateStep, CreateTab, NewAgentDialog};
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
    let action = {
        let Some(dialog) = app.new_agent_dialog.as_mut() else {
            return;
        };
        if dialog.step == CreateStep::ResumeChoice {
            if hit.tab_row == Some(rel_y) {
                ClickAction::None
            } else {
                click_resume(dialog, hit, rel_y)
            }
        } else if hit.tab_row == Some(rel_y) {
            click_tab(dialog, hit, rel_x)
        } else {
            click_configure(dialog, hit, rel_y)
        }
    };

    match action {
        ClickAction::None => {}
        ClickAction::LaunchNew => launch_new_session(app),
        ClickAction::LaunchResume => launch_resume_row(app),
    }
}

fn click_tab(dialog: &mut NewAgentDialog, hit: &UnifiedHitMap, rel_x: usize) -> ClickAction {
    if let Some((_, _, tab)) = hit
        .tab_spans
        .iter()
        .find(|(x0, x1, _)| rel_x >= *x0 && rel_x < *x1)
    {
        dialog.set_tab(*tab);
    }
    ClickAction::None
}

fn click_configure(dialog: &mut NewAgentDialog, hit: &UnifiedHitMap, rel_y: usize) -> ClickAction {
    let dir_field = match dialog.tab {
        CreateTab::Agent => 3,
        CreateTab::Terminal => 1,
    };
    if hit.dir_row == Some(rel_y) {
        dialog.field = dir_field;
        return ClickAction::None;
    }
    if in_span(rel_y, hit.dir_entries_start_y, hit.dir_entries_count) {
        let start = hit.dir_entries_start_y.unwrap_or(0);
        click_dir_entry(dialog, rel_y - start, hit.dir_visible.max(1), dir_field);
        return ClickAction::None;
    }
    if hit.harness_row == Some(rel_y) {
        dialog.field = 0;
        if !dialog.available_clis.is_empty() {
            let next = crate::tui::selection::move_index(
                dialog.cli_index,
                dialog.available_clis.len(),
                true,
            );
            dialog.set_cli_index(next);
        }
        return ClickAction::None;
    }
    if hit.yolo_row == Some(rel_y) {
        dialog.field = 1;
        if dialog.selected_yolo_flag().is_some() {
            dialog.yolo_mode = !dialog.yolo_mode;
        }
        return ClickAction::None;
    }
    if hit.sandbox_row == Some(rel_y) {
        dialog.field = 2;
        dialog.sandbox_mode = !dialog.sandbox_mode;
        return ClickAction::None;
    }
    if hit.shell_row == Some(rel_y) {
        dialog.field = 0;
        if !dialog.available_shells.is_empty() {
            dialog.shell_index = crate::tui::selection::move_index(
                dialog.shell_index,
                dialog.available_shells.len(),
                true,
            );
        }
        return ClickAction::None;
    }
    ClickAction::None
}

/// Click a `ResumeChoice` row: the first click selects it, clicking the
/// already-selected row confirms (launches).
fn click_resume(dialog: &mut NewAgentDialog, hit: &UnifiedHitMap, rel_y: usize) -> ClickAction {
    let Some(start) = hit.resume_start_y else {
        return ClickAction::None;
    };
    if rel_y < start || rel_y >= start + hit.resume_count {
        return ClickAction::None;
    }
    let visible = hit.resume_visible.max(1);
    let window_scroll = crate::tui::selection::clamp_scroll(
        dialog.resume_choice_index,
        0,
        resume_total(dialog),
        visible,
    );
    let idx = window_scroll + (rel_y - start);
    if idx >= resume_total(dialog) {
        return ClickAction::None;
    }
    if dialog.resume_choice_index == idx {
        if idx == 0 {
            ClickAction::LaunchNew
        } else {
            ClickAction::LaunchResume
        }
    } else {
        dialog.resume_choice_index = idx;
        ClickAction::None
    }
}

fn resume_total(dialog: &NewAgentDialog) -> usize {
    dialog.mode_candidates.len() + 1
}

enum ClickAction {
    None,
    LaunchNew,
    LaunchResume,
}

fn in_span(rel_y: usize, start: Option<usize>, count: usize) -> bool {
    start.is_some_and(|s| rel_y >= s && rel_y < s + count)
}

fn in_rows(rel_y: usize, bounds: Option<(usize, usize)>) -> bool {
    bounds.is_some_and(|(start, end)| rel_y >= start && rel_y < end)
}

fn click_dir_entry(
    dialog: &mut NewAgentDialog,
    row_offset: usize,
    visible: usize,
    dir_field: usize,
) {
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
    dialog.field = dir_field;
    if dialog.dir_selected == idx {
        dialog.navigate_to_selected();
    } else {
        dialog.dir_selected = idx;
        dialog.update_dir_preview();
    }
}

fn handle_scroll(app: &mut App, hit: &UnifiedHitMap, rel_y: usize, forward: bool) {
    let Some(dialog) = app.new_agent_dialog.as_mut() else {
        return;
    };
    if dialog.step == CreateStep::ResumeChoice {
        if in_rows(rel_y, hit.resume_rect_rows) {
            dialog.resume_choice_index = crate::tui::selection::move_index(
                dialog.resume_choice_index,
                resume_total(dialog),
                forward,
            );
        }
        return;
    }
    if in_rows(rel_y, hit.dir_rect_rows) {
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

    fn two_cli_dialog(dir: &str) -> NewAgentDialog {
        let mut d = NewAgentDialog::new(Some(dir));
        d.available_clis = vec![
            crate::domain::models::Cli::new("claude"),
            crate::domain::models::Cli::new("codex"),
        ];
        d.cli_configs = vec![None, None];
        d.working_dir = dir.to_string();
        d
    }

    #[test]
    fn mouse_clicks_switch_tabs_toggle_options_and_select_resume_rows() {
        let d = two_cli_dialog("/tmp/proj");
        let mut app = app_with_drawn_dialog(d);
        let inner = app.last_new_agent_inner_rect.unwrap();

        // Click Sandbox row in Agent tab
        let sandbox_y = inner.y + app.new_agent_hit_map.sandbox_row.unwrap() as u16;
        handle_new_agent_dialog_mouse(&mut app, &left_click(inner.x + 5, sandbox_y));
        assert!(app.new_agent_dialog.as_ref().unwrap().sandbox_mode);

        // Click Terminal tab pill
        let tab_y = inner.y + app.new_agent_hit_map.tab_row.unwrap() as u16;
        let term_x0 = app
            .new_agent_hit_map
            .tab_spans
            .iter()
            .find(|(_, _, t)| *t == CreateTab::Terminal)
            .unwrap()
            .0;
        handle_new_agent_dialog_mouse(&mut app, &left_click(inner.x + term_x0 as u16, tab_y));
        let dialog = app.new_agent_dialog.as_ref().unwrap();
        assert_eq!(dialog.tab, CreateTab::Terminal);
        assert_eq!(dialog.field, 0);
        assert_eq!(dialog.working_dir, "/tmp/proj");
        redraw(&mut app);

        // Click back on the Agent pill
        let inner = app.last_new_agent_inner_rect.unwrap();
        let tab_y = inner.y + app.new_agent_hit_map.tab_row.unwrap() as u16;
        let agent_x0 = app
            .new_agent_hit_map
            .tab_spans
            .iter()
            .find(|(_, _, t)| *t == CreateTab::Agent)
            .unwrap()
            .0;
        handle_new_agent_dialog_mouse(&mut app, &left_click(inner.x + agent_x0 as u16, tab_y));
        assert_eq!(app.new_agent_dialog.as_ref().unwrap().tab, CreateTab::Agent);
        redraw(&mut app);

        // Move to ResumeChoice and click the first session row (selects it)
        {
            let dialog = app.new_agent_dialog.as_mut().unwrap();
            dialog.set_resume_data(
                vec![
                    session("s1", "claude", "/tmp/proj"),
                    session("s2", "claude", "/tmp/proj"),
                ],
                HashSet::new(),
                None,
            );
            dialog.refresh_resume_candidates(true);
            dialog.step = CreateStep::ResumeChoice;
            dialog.resume_choice_index = 0;
        }
        redraw(&mut app);
        let inner = app.last_new_agent_inner_rect.unwrap();
        let resume_y = inner.y + app.new_agent_hit_map.resume_start_y.unwrap() as u16 + 1;
        handle_new_agent_dialog_mouse(&mut app, &left_click(inner.x + 6, resume_y));
        // First click only selects; the dialog stays open for confirmation.
        let dialog = app.new_agent_dialog.as_ref().unwrap();
        assert_eq!(dialog.resume_choice_index, 1);
        assert!(app.new_agent_dialog.is_some());
    }

    #[test]
    fn mouse_scrolls_dir_list_and_resume_choice() {
        let d = two_cli_dialog("/tmp/proj");
        let mut app = app_with_drawn_dialog(d);
        let inner = app.last_new_agent_inner_rect.unwrap();

        // Scroll down on the directory list does not change fields
        let dir_y = inner.y + app.new_agent_hit_map.dir_row.unwrap() as u16;
        let scroll = MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: inner.x + 5,
            row: dir_y + 3,
            modifiers: ratatui::crossterm::event::KeyModifiers::NONE,
        };
        handle_new_agent_dialog_mouse(&mut app, &scroll);
        assert_eq!(app.new_agent_dialog.as_ref().unwrap().field, 0);

        // Move to ResumeChoice and scroll the choice list
        {
            let dialog = app.new_agent_dialog.as_mut().unwrap();
            dialog.set_resume_data(
                vec![
                    session("s1", "claude", "/tmp/proj"),
                    session("s2", "claude", "/tmp/proj"),
                ],
                HashSet::new(),
                None,
            );
            dialog.refresh_resume_candidates(true);
            dialog.step = CreateStep::ResumeChoice;
            dialog.resume_choice_index = 0;
        }
        redraw(&mut app);
        let inner = app.last_new_agent_inner_rect.unwrap();
        let resume_y = inner.y + app.new_agent_hit_map.resume_start_y.unwrap() as u16;
        let scroll = MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: inner.x + 5,
            row: resume_y,
            modifiers: ratatui::crossterm::event::KeyModifiers::NONE,
        };
        handle_new_agent_dialog_mouse(&mut app, &scroll);
        assert_eq!(
            app.new_agent_dialog.as_ref().unwrap().resume_choice_index,
            1
        );
    }
}
