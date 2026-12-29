//! The per-session permission list the Remote tab opens with `p`: one row
//! per stored grant, the cursor row marked, and the key footer.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};
use ratatui::Frame;

use super::hub_remote::centered_box;
use crate::tui::app::hub_remote_permissions::entries as permission_entries;
use crate::tui::app::types::App;
use crate::tui::ui::theme::Theme;

/// The per-session permission list `p` opens: one `name  write|view` row
/// per stored entry, the cursor row marked, and the key footer.
pub(super) fn draw_permission_list(frame: &mut Frame, app: &App, theme: &Theme) {
    let Some(list) = app.hub.remote.permissions.as_ref() else {
        return;
    };
    let entries = permission_entries(&app.hub.remote.view, &list.login);
    let footer = "Up/Down move  Space toggle  Esc close";
    let labels: Vec<String> = if entries.is_empty() {
        vec!["No grants".to_string()]
    } else {
        entries
            .iter()
            .map(|(name, write)| {
                format!(
                    "{}  {}",
                    name.as_deref().unwrap_or("all sessions"),
                    if *write { "write" } else { "view" }
                )
            })
            .collect()
    };
    let content_width = labels
        .iter()
        .map(|label| label.chars().count() + 2)
        .max()
        .unwrap_or(0)
        .max(footer.len());
    let frame_area = frame.area();
    let width = ((content_width + 4) as u16).min(frame_area.width.saturating_sub(2));
    let height = ((labels.len() + 4) as u16).min(frame_area.height);
    if width < 10 || height < 4 {
        return;
    }
    let area = centered_box(width, height, frame_area);
    frame.render_widget(Clear, area);
    let block = Block::default()
        .title(format!(" Permissions: {} ", list.login))
        .borders(crate::tui::ui::dialog_borders_for(theme))
        .border_style(Style::default().fg(theme.header_color))
        .style(Style::default().bg(theme.dialog_bg));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let cursor = list.cursor.min(entries.len().saturating_sub(1));
    let mut rows: Vec<Line<'static>> = labels
        .into_iter()
        .enumerate()
        .map(|(index, label)| {
            let selected = index == cursor && !entries.is_empty();
            let style = if selected {
                Style::default()
                    .fg(theme.header_color)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.text_primary)
            };
            Line::from(Span::styled(
                format!("{} {label}", if selected { "▸" } else { " " }),
                style,
            ))
        })
        .collect();
    rows.push(Line::from(Span::styled(
        footer,
        Style::default().fg(theme.dim_text),
    )));
    frame.render_widget(Paragraph::new(rows), inner);
}
