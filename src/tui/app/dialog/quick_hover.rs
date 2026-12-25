//! Hover tooltip for ready-prompt tiles.
//!
//! Renders a single-row label beside the hovered tile, opening to the left of
//! the tile column, clamped inside the terminal area and above any warp input
//! box. Never steals focus or keystrokes from the session.

use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use super::quick_menu::QuickHover;
use crate::domain::quick_prompts::{self, QuickItem};
use crate::tui::app::types::App;
use crate::tui::ui::theme::Theme;

/// Draw the hover tooltip for `app.quick_tab_hover` when its tile is present
/// in `app.quick_tab_click_map` and room exists on screen. Clears
/// `quick_tab_hover` if the hovered tile is no longer in the click map.
pub fn draw_quick_hover(frame: &mut Frame, app: &mut App, items: &[QuickItem], theme: &Theme) {
    let Some(hover) = app.quick_tab_hover else {
        return;
    };
    let Some(hit) = app
        .quick_tab_click_map
        .iter()
        .copied()
        .find(|h| match hover {
            QuickHover::Item(i) => h.index == Some(i),
            QuickHover::Overflow => h.index.is_none(),
        })
    else {
        app.quick_tab_hover = None;
        return;
    };

    let raw_text = match hover {
        QuickHover::Item(i) => match items.get(i) {
            Some(item) => format!("{} — {}", item.name(), item.description()),
            None => {
                app.quick_tab_hover = None;
                return;
            }
        },
        QuickHover::Overflow => "more prompts".to_string(),
    };

    let scr = frame.area();
    let rx = hit.x0.min(scr.right());
    let avail = rx.saturating_sub(scr.x);
    if avail < 3 {
        return;
    }
    let label = quick_prompts::truncate_preview(&raw_text, avail as usize - 2);
    let w = (label.chars().count() as u16 + 2).min(avail);
    let x = rx - w;
    let max_b = app
        .warp_input_rect
        .map_or(scr.bottom(), |r| scr.bottom().min(r.y));
    if max_b <= scr.y {
        return;
    }
    let y = hit.row.clamp(scr.y, max_b - 1);
    let rect = Rect::new(x, y, w, 1);

    frame.render_widget(Clear, rect);
    let line = Line::from(vec![Span::styled(
        format!(" {label} "),
        Style::default().fg(theme.text_primary).bg(theme.dialog_bg),
    )]);
    frame.render_widget(
        Paragraph::new(line).style(Style::default().bg(theme.dialog_bg)),
        rect,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::app::dialog::quick_menu::{draw_quick_tiles, handle_quick_menu_mouse};
    use crate::tui::app::types::{AgentEntry, Focus};
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use ratatui::Terminal;
    use std::sync::{Arc, Mutex};

    fn test_app() -> (App, tempfile::TempDir) {
        let path = crate::test_support::temp_db_path();
        let db = Arc::new(crate::db::Database::new(&path).expect("create test db"));
        let data_dir = tempfile::tempdir().expect("create data dir");
        let app = App::new(
            db,
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .expect("create app");
        (app, data_dir)
    }

    fn attach_cat_session(app: &mut App) -> tokio::sync::mpsc::UnboundedReceiver<String> {
        let workdir = app.current_workdir().to_string_lossy().to_string();
        let agent = crate::tui::agent::InteractiveAgent::spawn_terminal(
            "cat",
            &workdir,
            80,
            24,
            Some("hover-test"),
            &[],
            ratatui::style::Color::Reset,
        )
        .expect("spawn cat");
        app.interactive_agents.push(agent);
        app.agents.push(AgentEntry::Interactive(0));
        app.selected = 0;
        app.focus = Focus::Agent;
        app.interactive_agents[0].test_sink = Some(Arc::new(Mutex::new(Vec::new())));
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        app.interactive_agents[0].stream =
            crate::sessions::client::SessionSend::detached("hover-test", tx);
        rx
    }

    fn draw_tiles(app: &mut App, outer: Rect, width: u16, height: u16) -> ratatui::buffer::Buffer {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        let theme = Theme::classic();
        terminal
            .draw(|frame| draw_quick_tiles(frame, outer, app, &theme))
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn row_text(buffer: &ratatui::buffer::Buffer, row: u16, x0: u16, x1: u16) -> String {
        (x0..x1).map(|x| buffer[(x, row)].symbol()).collect()
    }

    fn mouse_move(column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind: MouseEventKind::Moved,
            column,
            row,
            modifiers: KeyModifiers::empty(),
        }
    }

    #[test]
    fn hover_renders_left_of_tile_and_keeps_focus_and_pty_intact() {
        let (mut app, _data) = test_app();
        attach_cat_session(&mut app);
        let outer = Rect::new(0, 1, 60, 10);
        draw_tiles(&mut app, outer, 80, 24);

        let hit = app.quick_tab_click_map[1];
        assert_eq!(hit.index, Some(1));
        assert!(handle_quick_menu_mouse(
            &mut app,
            &mouse_move(hit.x0, hit.row)
        ));
        assert_eq!(app.quick_tab_hover, Some(QuickHover::Item(1)));
        assert!(app.focus == Focus::Agent);
        assert_eq!(app.selected, 0);
        let sink = app.interactive_agents[0]
            .test_sink
            .as_ref()
            .unwrap()
            .lock()
            .unwrap();
        assert!(sink.is_empty(), "hover must not write to PTY");
        drop(sink);

        let buffer = draw_tiles(&mut app, outer, 80, 24);
        let left = row_text(&buffer, hit.row, 0, hit.x0);
        assert!(
            left.contains("schedule — Schedule a reminder or follow-up"),
            "expected tooltip left of x0={}, got: {left:?}",
            hit.x0
        );
        assert_eq!(buffer[(hit.x0, hit.row)].symbol(), "S");
    }

    #[test]
    fn leaving_tile_clears_hover_and_tooltip() {
        let (mut app, _data) = test_app();
        let outer = Rect::new(0, 1, 60, 10);
        draw_tiles(&mut app, outer, 80, 24);

        let hit = app.quick_tab_click_map[0];
        assert!(handle_quick_menu_mouse(
            &mut app,
            &mouse_move(hit.x0, hit.row)
        ));
        assert_eq!(app.quick_tab_hover, Some(QuickHover::Item(0)));

        assert!(!handle_quick_menu_mouse(&mut app, &mouse_move(0, 0)));
        assert_eq!(app.quick_tab_hover, None);

        let buffer = draw_tiles(&mut app, outer, 80, 24);
        let left = row_text(&buffer, hit.row, 0, hit.x0);
        assert!(!left.contains("context"));
    }

    #[test]
    fn overflow_tile_hover_shows_more_prompts() {
        let (mut app, _data) = test_app();
        let outer = Rect::new(0, 1, 60, 5);
        draw_tiles(&mut app, outer, 80, 24);

        let overflow = *app.quick_tab_click_map.last().unwrap();
        assert_eq!(overflow.index, None);
        assert!(handle_quick_menu_mouse(
            &mut app,
            &mouse_move(overflow.x0, overflow.row)
        ));
        assert_eq!(app.quick_tab_hover, Some(QuickHover::Overflow));

        let buffer = draw_tiles(&mut app, outer, 80, 24);
        let left = row_text(&buffer, overflow.row, 0, overflow.x0);
        assert!(
            left.contains("more prompts"),
            "expected 'more prompts', got: {left:?}"
        );
        assert_eq!(buffer[(overflow.x0, overflow.row)].symbol(), "+");
    }

    #[test]
    fn hover_clamps_above_warp_input_rect() {
        let (mut app, _data) = test_app();
        let outer = Rect::new(0, 1, 60, 6);
        app.warp_input_rect = Some(Rect::new(0, 4, 60, 3));
        draw_tiles(&mut app, outer, 80, 24);

        let hit = app.quick_tab_click_map[4];
        assert_eq!(hit.row, 5);
        assert!(handle_quick_menu_mouse(
            &mut app,
            &mouse_move(hit.x0, hit.row)
        ));

        let buffer = draw_tiles(&mut app, outer, 80, 24);
        let clamped_row = row_text(&buffer, 3, 0, hit.x0);
        let input_row = row_text(&buffer, 4, 0, hit.x0);
        assert!(
            clamped_row.contains("tutor —"),
            "tooltip must clamp above warp_input_rect.y=4: {clamped_row:?}"
        );
        assert!(
            !input_row.contains("tutor —"),
            "tooltip must not cover warp_input_rect row"
        );
    }

    #[test]
    fn hover_clamps_on_narrow_viewport_without_panic() {
        let (mut app, _data) = test_app();
        let outer = Rect::new(0, 0, 12, 5);
        draw_tiles(&mut app, outer, 20, 8);
        let hit = app.quick_tab_click_map[1];
        assert!(handle_quick_menu_mouse(
            &mut app,
            &mouse_move(hit.x0, hit.row)
        ));
        let buffer = draw_tiles(&mut app, outer, 20, 8);
        let left = row_text(&buffer, hit.row, 0, hit.x0);
        assert!(
            left.contains('…'),
            "narrow viewport truncates label with ellipsis: {left:?}"
        );

        // Extremely narrow (<3 cols left of tile) skips cleanly.
        let tiny = Rect::new(0, 0, 2, 5);
        draw_tiles(&mut app, tiny, 10, 8);
        let tiny_hit = app.quick_tab_click_map[1];
        assert!(handle_quick_menu_mouse(
            &mut app,
            &mouse_move(tiny_hit.x0, tiny_hit.row)
        ));
        let _ = draw_tiles(&mut app, tiny, 10, 8);
    }

    #[test]
    fn clicking_hovered_tile_sends_prompt_as_one_message() {
        let (mut app, _data) = test_app();
        let mut rx = attach_cat_session(&mut app);
        let outer = Rect::new(0, 0, 60, 10);
        draw_tiles(&mut app, outer, 80, 24);

        let hit = app.quick_tab_click_map[1];
        assert!(handle_quick_menu_mouse(
            &mut app,
            &mouse_move(hit.x0, hit.row)
        ));
        assert!(app.quick_tab_hover.is_some());

        let click = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: hit.x0,
            row: hit.row,
            modifiers: KeyModifiers::empty(),
        };
        assert!(handle_quick_menu_mouse(&mut app, &click));
        assert_eq!(app.quick_tab_hover, None);
        let frames: Vec<serde_json::Value> = std::iter::from_fn(|| rx.try_recv().ok())
            .map(|frame| serde_json::from_str(&frame).unwrap())
            .collect();
        assert_eq!(frames.len(), 1, "one quick_prompt frame: {frames:?}");
        assert_eq!(frames[0]["t"], "quick_prompt");
        assert_eq!(frames[0]["id"], "hover-test");
        assert!(!frames[0]["text"].as_str().unwrap().is_empty());
    }
}
