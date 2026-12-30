//! The hub's Help tab: an organized, scannable shortcut reference drawn
//! from [`crate::tui::keymap_reference`], the one-line graph explanation,
//! and the "Reset hints" action (`r` or click) that brings dismissed hints
//! back. Scrolls with `↑`/`↓` (`j`/`k`, wheel) when the content is taller
//! than the tab body.

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::tui::app::types::App;
use crate::tui::ui::theme::Theme;

/// The one-line graph explanation the Help tab shows.
pub(crate) const GRAPH_ONE_LINER: &str =
    "A graph is a reusable workflow of agent, check, and gate nodes that automates multi-step tasks.";

/// Key column width: two-space indent plus the longest key below
/// (`Shift/Ctrl/Alt+Enter` at 20 cells, padded to 22).
const KEY_COL: usize = 24;

/// One section: a header plus its `key — action` rows. Keys match
/// [`crate::tui::keymap_reference::KEY_REFS`] spellings so the two never
/// drift.
const SECTIONS: &[(&str, &[(&str, &str)])] = &[
    (
        "Sessions & navigation",
        &[
            ("Ctrl+N / n", "new session: agent, resume, or terminal"),
            ("Shift+↑ / Shift+↓", "switch sessions from agent focus"),
            ("F2", "cycle sidebar layer (Live · Automation · Knowledge)"),
            ("Shift+← / Shift+→", "switch sidebar tabs"),
            ("F10", "leave agent focus and return to the sidebar"),
            (
                "r",
                "rename the focused Live session with an unused curated name",
            ),
            ("q", "quit (asks on Home)"),
        ],
    ),
    (
        "Prompting",
        &[
            ("F5", "ready-prompt menu for the focused session"),
            ("Ctrl+B", "Prompt Builder for the focused session"),
            ("Shift/Ctrl/Alt+Enter", "newline in the agent input"),
        ],
    ),
    (
        "Hub & tools",
        &[
            ("F1", "open / close the Hub (tip shows alongside)"),
            (
                "1–8",
                "switch tab: Settings · Keys · Missions & stats · Shelf · Remote · Calendar · Approvals · Help",
            ),
            ("p", "Remote: a trusted guest's per-session permissions"),
            (
                "Space",
                "Remote: flip the highlighted permission view ⇄ write",
            ),
            ("Esc", "close the Hub"),
            (
                "Graphs",
                "continue / run / reset from Home (c / r / x); progress in Missions & stats",
            ),
        ],
    ),
];

pub(super) fn draw_help_tab(frame: &mut Frame, app: &mut App, theme: &Theme, area: Rect) {
    let width = (area.width as usize).max(KEY_COL + 1);
    let mut lines: Vec<Line> = Vec::new();
    for (header, rows) in SECTIONS {
        lines.push(Line::from(Span::styled(
            *header,
            Style::default()
                .fg(theme.header_color)
                .add_modifier(Modifier::BOLD),
        )));
        for (key, action) in *rows {
            push_row(&mut lines, key, action, width, theme);
        }
        lines.push(Line::from(""));
    }
    push_wrapped(
        &mut lines,
        GRAPH_ONE_LINER,
        width,
        Style::default().fg(theme.dim_text),
    );
    lines.push(Line::from(""));
    let reset_row = lines.len();
    lines.push(Line::from(vec![
        Span::styled(
            "  Reset hints",
            Style::default()
                .fg(theme.text_primary)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("  (r or click)", Style::default().fg(theme.dim_text)),
    ]));

    app.hub.help_line_count = lines.len();
    let height = area.height as usize;
    let total = lines.len();
    let start = app.hub.help_scroll.min(total.saturating_sub(1));
    let end = (start + height).min(total);
    frame.render_widget(Paragraph::new(lines[start..end].to_vec()), area);
    app.hub.help_reset_rect = if reset_row >= start && reset_row < end {
        Some(Rect::new(
            area.x,
            area.y + (reset_row - start) as u16,
            area.width,
            1,
        ))
    } else {
        None
    };
}

/// A `key — action` row, wrapping the action under a hanging indent so the
/// tab stays readable on narrow frames.
fn push_row(lines: &mut Vec<Line>, key: &str, action: &str, width: usize, theme: &Theme) {
    let prefix = format!("  {key:<22}");
    let room = width.saturating_sub(KEY_COL).max(1);
    if action.chars().count() <= room {
        lines.push(key_action_line(&prefix, action, theme));
        return;
    }
    let mut chunk = String::new();
    let mut first = true;
    for word in action.split(' ') {
        let extra = if chunk.is_empty() { 0 } else { 1 };
        if chunk.chars().count() + extra + word.chars().count() > room && !chunk.is_empty() {
            lines.push(wrapped_action_line(first, &prefix, &chunk, theme));
            first = false;
            chunk.clear();
        }
        if !chunk.is_empty() {
            chunk.push(' ');
        }
        chunk.push_str(word);
    }
    if !chunk.is_empty() || first {
        lines.push(wrapped_action_line(first, &prefix, &chunk, theme));
    }
}

/// One action line: the key column on the first line, blank indent after.
fn wrapped_action_line(first: bool, prefix: &str, chunk: &str, theme: &Theme) -> Line<'static> {
    let pad: String = " ".repeat(KEY_COL);
    let head = if first { prefix.to_owned() } else { pad };
    key_action_line(&head, chunk, theme)
}

fn key_action_line(head: &str, action: &str, theme: &Theme) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            head.to_owned(),
            Style::default()
                .fg(theme.text_primary)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(action.to_owned(), Style::default().fg(theme.dim_text)),
    ])
}

/// Plain wrapped text (the graph one-liner) for narrow frames.
fn push_wrapped(lines: &mut Vec<Line>, text: &str, width: usize, style: Style) {
    let room = width.max(1);
    let mut chunk = String::new();
    for word in text.split(' ') {
        let extra = if chunk.is_empty() { 0 } else { 1 };
        if chunk.chars().count() + extra + word.chars().count() > room && !chunk.is_empty() {
            lines.push(Line::from(Span::styled(chunk.clone(), style)));
            chunk.clear();
        }
        if !chunk.is_empty() {
            chunk.push(' ');
        }
        chunk.push_str(word);
    }
    lines.push(Line::from(Span::styled(chunk, style)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use std::sync::Arc;

    fn test_app() -> App {
        let path = crate::test_support::temp_db_path();
        let db = Arc::new(Database::new(&path).unwrap());
        let data_dir = tempfile::tempdir().unwrap();
        let mut app = App::new(
            db,
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .unwrap();
        app.cli_usage = crate::domain::usage_stats::CliUsage::default();
        app.atmosphere_hidden = true;
        app
    }

    fn draw_help(app: &mut App, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        let theme = Theme::classic();
        terminal
            .draw(|frame| {
                draw_help_tab(frame, app, &theme, frame.area());
            })
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let mut text = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                text.push_str(buffer[(x, y)].symbol());
            }
            text.push('\n');
        }
        text
    }

    #[test]
    fn help_tab_shows_every_section_and_core_shortcut() {
        let mut app = test_app();
        let text = draw_help(&mut app, 100, 40);
        for section in ["Sessions & navigation", "Prompting", "Hub & tools"] {
            assert!(text.contains(section), "section {section}: {text}");
        }
        for key in ["Ctrl+N", "F2", "F5", "Ctrl+B", "F1", "F10", "1–8", "Esc"] {
            assert!(text.contains(key), "key {key}: {text}");
        }
        assert!(text.contains("rename"), "session rename: {text}");
        assert!(text.contains("Calendar"), "Calendar tab: {text}");
        assert!(text.contains("Approvals"), "Approvals tab: {text}");
        assert!(text.contains("Knowledge"), "Knowledge layer: {text}");
        assert!(text.contains("Graphs"), "Graphs row: {text}");
        assert!(
            text.contains("reusable workflow of agent, check, and gate nodes"),
            "graph one-liner: {text}"
        );
        assert!(text.contains("Reset hints"), "reset action: {text}");
        assert!(
            app.hub.help_reset_rect.is_some(),
            "reset row visible on a tall frame"
        );
    }

    #[test]
    fn help_tab_scrolls_when_content_exceeds_the_body() {
        let mut app = test_app();
        let tall = draw_help(&mut app, 100, 40);
        assert!(tall.contains("Reset hints"), "tall frame fits all: {tall}");
        let total = app.hub.help_line_count;
        assert!(total > 0, "draw records the line count");

        let mut app = test_app();
        let top = draw_help(&mut app, 100, 14);
        assert!(
            top.contains("Sessions & navigation"),
            "short frame starts at the top: {top}"
        );
        assert!(
            !top.contains("Reset hints"),
            "reset row is below the fold: {top}"
        );
        assert!(
            app.hub.help_reset_rect.is_none(),
            "off-screen reset has no click rect"
        );

        for _ in 0..total {
            crate::tui::hints::handle_help_key(&mut app, ratatui::crossterm::event::KeyCode::Down);
        }
        assert_eq!(
            app.hub.help_scroll,
            total.saturating_sub(1),
            "scroll clamps to the last line"
        );
        let bottom = draw_help(&mut app, 100, 14);
        assert!(
            !bottom.contains("Sessions & navigation"),
            "top scrolled away: {bottom}"
        );
        assert!(
            bottom.contains("Reset hints"),
            "reset row scrolls into view: {bottom}"
        );
        assert!(
            app.hub.help_reset_rect.is_some(),
            "visible reset has a click rect"
        );
    }

    #[test]
    fn help_tab_stays_readable_on_narrow_frames() {
        let mut app = test_app();
        let text = draw_help(&mut app, 60, 40);
        assert!(text.contains("F5"), "prompting survives wrap: {text}");
        assert!(text.contains("Calendar"), "tab list survives wrap: {text}");
        assert!(text.contains("Reset hints"), "reset survives wrap: {text}");
    }
}
