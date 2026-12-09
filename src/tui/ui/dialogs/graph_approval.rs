//! Renderer for the interactive Approval Review modal (`a` / `R` on a graph
//! parked in `awaiting_approval`; see `app::dialog::graph_approval`).

use chrono::Local;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};
use ratatui::Frame;

use crate::tui::app::dialog::{GraphApprovalDecision, GraphApprovalDialog};
use crate::tui::app::types::App;
use crate::tui::ui::theme::Theme;

/// Centered Approval Review modal for a graph parked in `awaiting_approval`.
pub fn draw_graph_approval_dialog(frame: &mut Frame, app: &App, theme: &Theme) {
    let Some(dialog) = &app.graph_approval_dialog else {
        return;
    };
    let frame_area = frame.area();
    if frame_area.width < 4 || frame_area.height < 4 {
        return;
    }

    let area = modal_rect(frame_area);
    frame.render_widget(Clear, area);

    let title = format!(
        " Approval Review: {} · {} ",
        dialog.graph_name, dialog.node_name
    );
    let block = Block::default()
        .title(title)
        .borders(crate::tui::ui::dialog_borders_for(theme))
        .border_style(Style::default().fg(theme.warning))
        .style(Style::default().bg(theme.dialog_bg));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let artifacts_h = if dialog.artifacts.is_empty() || inner.height < 9 {
        0
    } else {
        (dialog.artifacts.len().min(4) + 1) as u16
    };
    let header_h = u16::from(inner.height >= 8);
    let wrapped = wrap_comment_lines(&dialog.comment, inner.width);
    let label_h = u16::from(inner.height >= 6);
    let hint_h = u16::from(inner.height >= 7);
    // Rows left for the comment input after every other section keeps its row.
    let remaining_for_comment = inner
        .height
        .saturating_sub(header_h + artifacts_h + label_h + 1 + hint_h + 1);
    let max_input_rows = remaining_for_comment.clamp(1, 5);
    let input_rows = (wrapped.len().clamp(1, max_input_rows as usize)) as u16;
    let comment_h = label_h + input_rows;

    let [header_area, prompt_area, artifacts_area, comment_area, buttons_area, hint_area] =
        Layout::vertical([
            Constraint::Length(header_h),
            Constraint::Min(1),
            Constraint::Length(artifacts_h),
            Constraint::Length(comment_h),
            Constraint::Length(1),
            Constraint::Length(hint_h),
        ])
        .areas(inner);

    if header_h > 0 {
        draw_header(
            frame,
            header_area,
            dialog,
            &app.tui_settings.datetime_format,
            theme,
        );
    }
    draw_prompt(frame, prompt_area, dialog, theme);
    if artifacts_h > 0 {
        draw_artifacts(frame, artifacts_area, dialog, theme);
    }
    draw_comment(frame, comment_area, dialog, theme);
    draw_buttons(frame, buttons_area, dialog, theme);
    if hint_h > 0 {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "Tab switch · Enter confirm · Esc cancel",
                Style::default().fg(theme.dim_text),
            ))),
            hint_area,
        );
    }
}

fn modal_rect(area: Rect) -> Rect {
    let width = (area.width * 72 / 100)
        .max(54)
        .min(area.width.saturating_sub(2))
        .max(1);
    let height = (area.height * 75 / 100)
        .max(16)
        .min(area.height.saturating_sub(2))
        .max(1);
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    Rect::new(x, y, width, height)
}

fn draw_header(
    frame: &mut Frame,
    area: Rect,
    dialog: &GraphApprovalDialog,
    datetime_format: &str,
    theme: &Theme,
) {
    let local_time = dialog
        .requested_at
        .with_timezone(&Local)
        .format(datetime_format);
    let line = Line::from(vec![
        Span::styled(
            dialog.node_name.as_str(),
            Style::default()
                .fg(theme.header_color)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("  ·  requested {local_time}"),
            Style::default().fg(theme.dim_text),
        ),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn draw_prompt(frame: &mut Frame, area: Rect, dialog: &GraphApprovalDialog, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let body = if dialog.prompt.trim().is_empty() {
        Line::from(Span::styled(
            "(no summary prompt)",
            Style::default().fg(theme.dim_text),
        ))
        .into()
    } else {
        ratatui::text::Text::from(dialog.prompt.as_str())
    };
    let para = Paragraph::new(body)
        .style(Style::default().fg(theme.text_primary).bg(theme.stage_bg))
        .wrap(Wrap { trim: false });
    let total_lines = para.line_count(area.width);
    let max_scroll = total_lines.saturating_sub(area.height as usize);
    let scroll = dialog.scroll_offset.min(max_scroll).min(u16::MAX as usize) as u16;
    frame.render_widget(para.scroll((scroll, 0)), area);
}

fn draw_artifacts(frame: &mut Frame, area: Rect, dialog: &GraphApprovalDialog, theme: &Theme) {
    let mut lines = vec![Line::from(Span::styled(
        "Artifacts:",
        Style::default()
            .fg(theme.dim_text)
            .add_modifier(Modifier::BOLD),
    ))];
    for path in dialog
        .artifacts
        .iter()
        .take(area.height.saturating_sub(1) as usize)
    {
        lines.push(Line::from(Span::styled(
            format!("  • {path}"),
            Style::default().fg(theme.text_primary),
        )));
    }
    frame.render_widget(Paragraph::new(lines), area);
}

/// Wrap `comment` into visual lines fitting `inner_width`.
///
/// `content_width` leaves 2 columns for the `"▸ "` / `"  "` prefix and
/// reserves 1 more column for the trailing `"▏"` cursor so a full line
/// wraps instead of clipping at the right border.
fn wrap_comment_lines(comment: &str, inner_width: u16) -> Vec<String> {
    use unicode_width::UnicodeWidthChar;
    let content_width = usize::from(inner_width.saturating_sub(2).max(1));
    let usable = content_width.saturating_sub(1).max(1);
    if comment.is_empty() {
        return vec![String::new()];
    }
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut current_width = 0usize;
    for c in comment.chars() {
        if c == '\n' {
            lines.push(std::mem::take(&mut current));
            current_width = 0;
            continue;
        }
        let w = c.width().unwrap_or(0);
        if current_width + w > usable && !current.is_empty() {
            lines.push(std::mem::take(&mut current));
            current_width = 0;
        }
        current.push(c);
        current_width += w;
    }
    lines.push(current);
    lines
}

fn draw_comment(frame: &mut Frame, area: Rect, dialog: &GraphApprovalDialog, theme: &Theme) {
    let label_h = u16::from(area.height >= 2);
    let input_rows = area.height.saturating_sub(label_h).max(1);
    if label_h == 1 {
        let label_area = Rect::new(area.x, area.y, area.width, 1);
        let input_area = Rect::new(area.x, area.y + 1, area.width, input_rows);
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "Comment (optional):",
                Style::default().fg(theme.dim_text),
            ))),
            label_area,
        );
        draw_comment_input(frame, input_area, dialog, theme, input_rows);
    } else {
        draw_comment_input(frame, area, dialog, theme, input_rows);
    }
}

fn draw_comment_input(
    frame: &mut Frame,
    area: Rect,
    dialog: &GraphApprovalDialog,
    theme: &Theme,
    input_rows: u16,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let wrapped = wrap_comment_lines(&dialog.comment, area.width);
    let visible = input_rows.max(1) as usize;
    let scroll = wrapped.len().saturating_sub(visible);
    let lines: Vec<Line<'static>> = wrapped
        .iter()
        .enumerate()
        .skip(scroll)
        .take(visible)
        .map(|(idx, text)| {
            let prefix = if idx == 0 { "▸ " } else { "  " };
            let mut spans = vec![
                Span::styled(prefix, Style::default().fg(theme.header_color)),
                Span::styled(text.clone(), Style::default().fg(theme.text_primary)),
            ];
            if idx + 1 == wrapped.len() {
                spans.push(Span::styled("▏", Style::default().fg(theme.header_color)));
            }
            Line::from(spans)
        })
        .collect();
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(theme.field_bg_focused)),
        area,
    );
}

fn draw_buttons(frame: &mut Frame, area: Rect, dialog: &GraphApprovalDialog, theme: &Theme) {
    let approve_active = dialog.decision == GraphApprovalDecision::Approve;
    let approve_style = if approve_active {
        Style::default()
            .fg(theme.accent_fg)
            .bg(theme.success)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.dim_text)
    };
    let reject_style = if !approve_active {
        Style::default()
            .fg(theme.accent_fg)
            .bg(theme.error)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.dim_text)
    };
    let line = Line::from(vec![
        Span::styled(" [Approve] ", approve_style),
        Span::raw("  "),
        Span::styled(" [Reject] ", reject_style),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::graphs::PendingApproval;
    use crate::db::Database;
    use chrono::Utc;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use std::sync::Arc;

    fn test_app() -> (App, tempfile::TempDir) {
        let path = crate::test_support::temp_db_path();
        let db = Arc::new(Database::new(&path).unwrap());
        let data_dir = tempfile::tempdir().unwrap();
        let app = App::new(
            db,
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .unwrap();
        (app, data_dir)
    }

    fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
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

    fn sample_dialog(artifacts: Vec<String>) -> GraphApprovalDialog {
        GraphApprovalDialog::from_pending(
            "g1".to_string(),
            "Deploy Pipeline".to_string(),
            PendingApproval {
                run_id: "r1".to_string(),
                node_id: "n1".to_string(),
                node_name: "Release Gate".to_string(),
                spec_id: "s1".to_string(),
                prompt: "All 42 checks passed.\nReady to ship v2?".to_string(),
                artifacts,
                requested_at: Utc::now(),
            },
            GraphApprovalDecision::Approve,
        )
    }

    #[test]
    fn renders_title_prompt_artifacts_comment_and_buttons() {
        let (mut app, _dir) = test_app();
        let mut dialog = sample_dialog(vec![
            "docs/release.md".to_string(),
            "coverage.txt".to_string(),
        ]);
        dialog.comment = "ship it".to_string();
        app.graph_approval_dialog = Some(dialog);

        let theme = Theme::classic();
        let backend = TestBackend::new(90, 26);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| draw_graph_approval_dialog(frame, &app, &theme))
            .unwrap();

        let text = buffer_text(&terminal);
        assert!(text.contains("Deploy Pipeline"), "{text}");
        assert!(text.contains("Release Gate"), "{text}");
        assert!(text.contains("All 42 checks passed."), "{text}");
        assert!(text.contains("Artifacts:"), "{text}");
        assert!(text.contains("docs/release.md"), "{text}");
        assert!(text.contains("ship it"), "{text}");
        assert!(text.contains("[Approve]"), "{text}");
        assert!(text.contains("[Reject]"), "{text}");
        assert!(text.contains("Tab switch"), "{text}");
    }

    #[test]
    fn omits_artifacts_section_when_empty() {
        let (mut app, _dir) = test_app();
        app.graph_approval_dialog = Some(sample_dialog(Vec::new()));

        let theme = Theme::classic();
        let backend = TestBackend::new(90, 26);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| draw_graph_approval_dialog(frame, &app, &theme))
            .unwrap();

        let text = buffer_text(&terminal);
        assert!(!text.contains("Artifacts:"), "{text}");
    }

    #[test]
    fn comment_wraps_and_grows() {
        let (mut app, _dir) = test_app();
        let mut dialog = sample_dialog(Vec::new());
        // ~2x the inner width at 90x26 so it must wrap onto several lines.
        dialog.comment =
            "ship it ship it ship it ship it ship it ship it ship it ship it ship it ship it end"
                .to_string();
        app.graph_approval_dialog = Some(dialog);

        let theme = Theme::classic();
        let backend = TestBackend::new(90, 26);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| draw_graph_approval_dialog(frame, &app, &theme))
            .unwrap();

        let text = buffer_text(&terminal);
        assert!(text.contains("Comment (optional):"), "{text}");
        assert!(text.contains("▏"), "{text}");
        // Wrapped: the tail of the comment stays visible with the cursor.
        assert!(text.contains("end"), "{text}");
        // More than one visual comment row: first chars and tail on rows.
        assert!(text.contains("ship it"), "{text}");
        let wrapped = wrap_comment_lines(
            "ship it ship it ship it ship it ship it ship it ship it ship it ship it ship it end",
            60,
        );
        assert!(wrapped.len() > 1, "{wrapped:?}");
    }

    #[test]
    fn comment_caps_at_five_rows_and_scrolls() {
        let (mut app, _dir) = test_app();
        let mut dialog = sample_dialog(Vec::new());
        // Long comment: wraps well past 5 visual lines at 90x26 inner width.
        dialog.comment = format!("HEADMARKER {} tail-end", "filler-word ".repeat(50));
        app.graph_approval_dialog = Some(dialog);

        let theme = Theme::classic();
        let backend = TestBackend::new(90, 26);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| draw_graph_approval_dialog(frame, &app, &theme))
            .unwrap();

        let text = buffer_text(&terminal);
        // Buttons and prompt stay visible despite the cap.
        assert!(text.contains("[Approve]"), "{text}");
        assert!(text.contains("[Reject]"), "{text}");
        assert!(text.contains("All 42 checks passed."), "{text}");
        // Scrolled: the head is off-screen, the tail and cursor visible.
        assert!(!text.contains("HEADMARKER"), "{text}");
        assert!(text.contains("tail-end"), "{text}");
        assert!(text.contains("▏"), "{text}");
    }

    #[test]
    fn long_comment_narrow_terminal_no_panic() {
        let (mut app, _dir) = test_app();
        let mut dialog = sample_dialog(Vec::new());
        dialog.comment = "abcdefghij ".repeat(30).trim_end().to_string() + " tail-zz";
        app.graph_approval_dialog = Some(dialog);

        let theme = Theme::classic();
        let backend = TestBackend::new(40, 16);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| draw_graph_approval_dialog(frame, &app, &theme))
            .unwrap();

        let text = buffer_text(&terminal);
        assert!(text.contains("tail-zz"), "{text}");
        assert!(text.contains("▏"), "{text}");
    }

    #[test]
    fn renders_on_narrow_and_tiny_terminals_without_panicking() {
        let (mut app, _dir) = test_app();
        app.graph_approval_dialog = Some(sample_dialog(vec!["artifact.log".to_string()]));
        let theme = Theme::classic();

        for (w, h) in [(24, 10), (20, 8), (10, 5), (3, 3)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal
                .draw(|frame| draw_graph_approval_dialog(frame, &app, &theme))
                .unwrap();
        }
    }
}
