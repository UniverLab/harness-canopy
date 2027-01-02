//! Renderer for the `workspace` approval modal (`W` on the home screen; see
//! `app::dialog::workspace_approval`).

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};
use ratatui::Frame;

use crate::tui::app::dialog::workspace_approval::{format_requested, WorkspaceApprovalRow};
use crate::tui::app::types::App;
use crate::tui::ui::theme::Theme;

/// Centered modal listing the pending `workspace` exec requests.
pub fn draw_workspace_approval_dialog(frame: &mut Frame, app: &App, theme: &Theme) {
    let Some(dialog) = &app.workspace_approval_dialog else {
        return;
    };
    let frame_area = frame.area();
    if frame_area.width < 4 || frame_area.height < 4 {
        return;
    }
    let area = modal_rect(frame_area);
    frame.render_widget(Clear, area);

    let block = Block::default()
        .title(format!(" Workspace approvals ({}) ", dialog.rows.len()))
        .borders(crate::tui::ui::dialog_borders_for(theme))
        .border_style(Style::default().fg(theme.warning))
        .style(Style::default().bg(theme.dialog_bg));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let mut lines: Vec<Line> = Vec::new();
    for (index, row) in dialog.rows.iter().enumerate() {
        lines.extend(row_lines(row, index == dialog.selected, theme));
        lines.push(Line::raw(""));
    }
    lines.push(Line::styled(
        "Up/Down select · a approve (runs once) · r reject · Esc close",
        Style::default().fg(theme.muted_text),
    ));
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn row_lines(row: &WorkspaceApprovalRow, selected: bool, theme: &Theme) -> Vec<Line<'static>> {
    let marker = if selected { "› " } else { "  " };
    let short_id: String = row.approval_id.chars().take(8).collect();
    let head_style = if selected {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    };
    vec![
        Line::styled(
            format!(
                "{marker}{short_id}  token: {}  project: {}  requested: {}",
                row.token_name,
                row.project_name,
                format_requested(row.requested_at)
            ),
            head_style,
        ),
        Line::from(vec![
            Span::raw("    $ "),
            Span::styled(row.command.clone(), Style::default().fg(theme.text_primary)),
        ]),
    ]
}

fn modal_rect(area: Rect) -> Rect {
    let width = (area.width * 72 / 100)
        .max(54)
        .min(area.width.saturating_sub(2))
        .max(1);
    let height = (area.height * 60 / 100)
        .max(10)
        .min(area.height.saturating_sub(2))
        .max(1);
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    Rect::new(x, y, width, height)
}
