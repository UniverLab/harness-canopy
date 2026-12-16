//! One 6-row Activity card per uncollected, unexpired subagent run — the
//! same height and border style as the graph cards, rendered after them in
//! the same scrolling so `graph_face_total_lines` covers both. Subagent
//! cards are display-only: they never join `graph_card_click_map`.

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use ratatui::Frame;

use crate::db::SubagentCardInfo;
use crate::tui::ui::theme::Theme;
use crate::tui::ui::{borders_for, last_two_segments, truncate_str, ERROR_COLOR, STATUS_OK};

/// Compact `5s` / `3m` / `2h` / `1d` duration label for the card's row 3.
fn compact_duration(secs: i64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86400 {
        format!("{}h", secs / 3600)
    } else {
        format!("{}d", secs / 86400)
    }
}

fn parse_started(card: &SubagentCardInfo) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(&card.started_at)
        .ok()
        .map(|fixed| fixed.with_timezone(&chrono::Utc))
}

/// Row-3 label: elapsed since `started_at` while `running`, total duration
/// once `finished`/`failed`. `"-"` when the stored instants do not parse.
pub(super) fn subagent_elapsed_label(card: &SubagentCardInfo) -> String {
    let Some(started) = parse_started(card) else {
        return "-".to_string();
    };
    if card.status == "running" {
        let elapsed = chrono::Utc::now()
            .signed_duration_since(started)
            .num_seconds()
            .max(0);
        return compact_duration(elapsed);
    }
    let finished = card
        .finished_at
        .as_deref()
        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
        .map(|fixed| fixed.with_timezone(&chrono::Utc));
    match finished {
        Some(end) => compact_duration(end.signed_duration_since(started).num_seconds().max(0)),
        None => "-".to_string(),
    }
}

/// Status icon plus `subagent platform/model` header for a card's row 1.
/// Fully owned spans, so compact rows can reuse them.
pub(super) fn subagent_title_spans(card: &SubagentCardInfo, width: usize) -> Vec<Span<'static>> {
    let (icon, icon_color) = match card.status.as_str() {
        "running" => ("▶", STATUS_OK),
        "finished" => ("✓", Color::White),
        "failed" => ("✗", ERROR_COLOR),
        _ => ("○", Color::White),
    };
    let target = match card.model.as_deref() {
        Some(model) => format!("{}/{}", card.platform, model),
        None => card.platform.clone(),
    };
    let label = format!("subagent {target}");
    vec![
        Span::styled(icon, Style::default().fg(icon_color)),
        Span::raw(" "),
        Span::styled(
            truncate_str(&label, width.saturating_sub(2)),
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
    ]
}

/// One 6-row card for a subagent run: status/platform, workdir tail,
/// elapsed or total duration, and the prompt head.
pub(super) fn draw_one_subagent_card(
    frame: &mut Frame,
    area: Rect,
    card: &SubagentCardInfo,
    theme: &Theme,
) {
    let block = Block::default()
        .borders(borders_for(theme))
        .border_style(Style::default().fg(theme.border_color));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let w = inner.width as usize;
    let row1 = Line::from(subagent_title_spans(card, w));
    let row2 = Line::from(Span::styled(
        truncate_str(&last_two_segments(&card.workdir), w),
        Style::default().fg(theme.dim_text),
    ));
    let row3 = Line::from(Span::styled(
        truncate_str(&subagent_elapsed_label(card), w),
        Style::default().fg(theme.dim_text),
    ));
    let row4 = Line::from(Span::styled(
        truncate_str(&card.prompt_head, w),
        Style::default().fg(Color::White),
    ));

    frame.render_widget(Paragraph::new(vec![row1, row2, row3, row4]), inner);
}
