//! Rendering for the Hub (`F1`) Approvals tab: one row per pending approval
//! of every graph, with a status line above when the last list failed.

use chrono::Utc;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::tui::app::hub_approvals::{age_label, ApprovalItem};
use crate::tui::app::types::App;
use crate::tui::ui::theme::Theme;

/// Draw the Approvals tab body inside `area`.
pub fn draw_approvals_tab(frame: &mut Frame, app: &mut App, theme: &Theme, area: Rect) {
    app.hub.approvals.row_rects.clear();
    let bottom = area.y + area.height;
    let mut y = area.y;
    if let Some(error) = app.approvals_error.clone() {
        let style = Style::default().fg(theme.error);
        draw_line(frame, area, y, Line::from(Span::styled(error, style)));
        y += 1;
    }
    let title = format!("Approvals ({} pending)", app.approvals.len());
    let title_style = Style::default()
        .fg(theme.text_primary)
        .add_modifier(Modifier::BOLD);
    if y < bottom {
        draw_line(frame, area, y, Line::from(Span::styled(title, title_style)));
    }
    y += 1;
    if app.approvals.is_empty() {
        if y < bottom {
            let text = "No approvals waiting.";
            draw_line(
                frame,
                area,
                y,
                Line::from(Span::styled(text, Style::default().fg(theme.dim_text))),
            );
        }
        return;
    }
    let now = Utc::now();
    let selected = app.hub.approvals.selected;
    for (index, item) in app.approvals.iter().enumerate() {
        if y >= bottom {
            break;
        }
        let row = Rect::new(area.x, y, area.width, 1);
        let line = row_line(item, now, theme, index == selected);
        frame.render_widget(Paragraph::new(line), row);
        app.hub.approvals.row_rects.push(row);
        y += 1;
    }
}

fn draw_line(frame: &mut Frame, area: Rect, y: u16, line: Line<'_>) {
    let row = Rect::new(area.x, y, area.width, 1);
    frame.render_widget(Paragraph::new(line), row);
}

/// One row: the marker, graph, item, node and age. The selected row is
/// drawn on the selection background.
fn row_line(
    item: &ApprovalItem,
    now: chrono::DateTime<Utc>,
    theme: &Theme,
    selected: bool,
) -> Line<'static> {
    let base = if selected {
        Style::default()
            .fg(theme.text_primary)
            .bg(theme.selected_bg)
    } else {
        Style::default().fg(theme.text_primary)
    };
    let age = age_label(item.requested_at, now);
    Line::from(vec![
        Span::styled("● ", Style::default().fg(theme.warning)),
        Span::styled(
            format!("{}  ", item.graph_name),
            base.add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("{}  ", item.item_name), base),
        Span::styled(
            format!("{}  ", item.node_name),
            Style::default().fg(theme.dim_text),
        ),
        Span::styled(age, Style::default().fg(theme.dim_text)),
    ])
}
