//! Step-2 `ResumeChoice` rendering for the Ctrl+N create dialog.
//!
//! A clean summary header (chosen harness, yolo/sandbox flags, working
//! directory) plus a scrollable single-focus choice list: `+ Start new
//! session` at index `0`, then the filtered resumable sessions `1..=N`.

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::{
    picker_detail_style, picker_item_style, truncate_str, PickerWindow, UnifiedHitMap,
    SESSION_RESUME_PICKER_VISIBLE,
};
use crate::tui::app::dialog::new_agent::NewAgentDialog;
use crate::tui::app::session_resume::ResumableSession;
use crate::tui::ui::theme::Theme;

pub(super) const RESUME_CHOICE_FOOTER: &str = "  ↑↓ select · Enter launch · Esc back";
const MIN_RESUME_VISIBLE: usize = 3;

/// Choice rows after the header: `+ Start new session` plus one row per
/// filtered resumable session.
pub(super) fn resume_total(dialog: &NewAgentDialog) -> usize {
    dialog.mode_candidates.len() + 1
}

/// Build the Step-2 lines, shrinking the choice list (never below
/// `MIN_RESUME_VISIBLE` rows) when `frame_area` is short.
pub(super) fn build_resume_lines(
    dialog: &NewAgentDialog,
    theme: &Theme,
    frame_area: Rect,
) -> (Vec<Line<'static>>, UnifiedHitMap) {
    let mut visible = resume_total(dialog).min(SESSION_RESUME_PICKER_VISIBLE);
    let (lines, hit) = build_resume_with(dialog, theme, visible);

    let inner_height = frame_area.height.saturating_sub(2) as usize;
    if lines.len() <= inner_height {
        return (lines, hit);
    }

    let overflow = lines.len() - inner_height;
    if visible > MIN_RESUME_VISIBLE {
        visible -= overflow.min(visible - MIN_RESUME_VISIBLE);
    }

    build_resume_with(dialog, theme, visible)
}

fn build_resume_with(
    dialog: &NewAgentDialog,
    theme: &Theme,
    visible: usize,
) -> (Vec<Line<'static>>, UnifiedHitMap) {
    let accent = theme.header_color;
    let mut hit = UnifiedHitMap {
        resume_visible: visible,
        ..Default::default()
    };
    let mut lines = vec![Line::from("")];

    append_resume_header(&mut lines, dialog, theme);
    lines.push(Line::from(""));

    let total = resume_total(dialog);
    let window = PickerWindow::new(dialog.resume_choice_index, total, visible);
    let end = (window.scroll + visible).min(total);

    let start_y = lines.len();
    hit.resume_start_y = Some(start_y);
    for i in window.scroll..end {
        let selected = i == dialog.resume_choice_index;
        if i == 0 {
            push_new_session_row(&mut lines, accent, selected);
        } else if let Some(session) = dialog
            .mode_candidates
            .get(i - 1)
            .map(ResumableSession::from)
        {
            push_session_row(&mut lines, &session, accent, theme, selected);
        }
    }
    hit.resume_count = end.saturating_sub(window.scroll);
    hit.resume_rect_rows = Some((start_y, lines.len()));
    lines.push(Line::from(""));

    if total > visible {
        let up = if window.has_above { "↑ " } else { "  " };
        let down = if window.has_below { " ↓" } else { "  " };
        lines.push(Line::from(Span::styled(
            format!("    {up}{}/{total}{down}", dialog.resume_choice_index + 1),
            Style::default().fg(theme.dim_text),
        )));
    }

    hit.footer_row = Some(lines.len());
    lines.push(Line::from(Span::styled(
        RESUME_CHOICE_FOOTER,
        Style::default().fg(theme.dim_text),
    )));

    (lines, hit)
}

fn append_resume_header(lines: &mut Vec<Line<'static>>, dialog: &NewAgentDialog, theme: &Theme) {
    let dim = Style::default().fg(theme.dim_text);
    let yolo = if dialog.yolo_mode { "[x]" } else { "[ ]" };
    let sandbox = if dialog.sandbox_mode { "[x]" } else { "[ ]" };
    lines.push(Line::from(vec![
        Span::styled("  Resume in  ", dim),
        Span::styled(
            dialog.cli_display_label(dialog.cli_index),
            Style::default()
                .fg(Color::Black)
                .bg(theme.header_color)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("   Yolo {yolo}   Sandbox {sandbox}"), dim),
    ]));
    lines.push(Line::from(vec![
        Span::styled("  Dir:   ", dim),
        Span::styled(truncate_str(&dialog.working_dir, 52), dim),
    ]));
}

fn push_new_session_row(lines: &mut Vec<Line<'static>>, accent: Color, selected: bool) {
    let style = picker_item_style(accent, selected);
    let prefix = format!("    {} ", if selected { "›" } else { " " });
    lines.push(Line::from(vec![
        Span::styled(prefix, style),
        Span::styled("+ Start new session", style),
    ]));
}

fn push_session_row(
    lines: &mut Vec<Line<'static>>,
    session: &ResumableSession,
    accent: Color,
    theme: &Theme,
    selected: bool,
) {
    let style = picker_item_style(accent, selected);
    let detail_style = picker_detail_style(selected, style, theme);
    let prefix = format!("    {} ", if selected { "›" } else { " " });
    let has_id = session
        .harness_conversation_id
        .as_deref()
        .is_some_and(|id| !id.trim().is_empty());
    let marker = if has_id { "● " } else { "  " };
    let mut spans = vec![
        Span::styled(prefix, style),
        Span::styled(marker, style),
        Span::styled(truncate_str(&session.name, 22), style),
        Span::styled(
            format!("  {}", truncate_str(&session.last_active, 20)),
            detail_style,
        ),
    ];
    if let Some(conv_id) = session
        .harness_conversation_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        spans.push(Span::styled(
            format!("  {}", truncate_str(conv_id, 8)),
            detail_style,
        ));
    }
    lines.push(Line::from(spans));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::session::InteractiveSession;

    fn lines_text(lines: &[Line<'static>]) -> String {
        lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn candidate(id: &str, started_at: &str) -> InteractiveSession {
        InteractiveSession {
            id: id.to_string(),
            name: format!("session-{id}"),
            cli: "claude".to_string(),
            working_dir: "/tmp/proj".to_string(),
            args: None,
            started_at: started_at.to_string(),
            status: "completed".to_string(),
            session_type: "interactive".to_string(),
            pid: None,
            boot_id: None,
            harness_conversation_id: None,
        }
    }

    fn resume_dialog() -> NewAgentDialog {
        let mut d = NewAgentDialog::new(Some("/tmp/proj"));
        d.available_clis = vec![crate::domain::models::Cli::new("claude")];
        d.cli_configs = vec![None];
        d.working_dir = "/tmp/proj".to_string();
        d.mode_candidates = vec![
            candidate("s1", "2026-10-01T10:00:00Z"),
            candidate("s2", "2026-10-01T09:00:00Z"),
        ];
        d.step = crate::tui::app::dialog::new_agent::CreateStep::ResumeChoice;
        d.resume_choice_index = 0;
        d
    }

    #[test]
    fn resume_choice_lists_start_new_first_then_sessions() {
        let d = resume_dialog();
        let (lines, hit) = build_resume_lines(&d, &Theme::classic(), Rect::new(0, 0, 120, 40));
        let text = lines_text(&lines);
        let start = text.find("+ Start new session").expect("start row");
        let first = text.find("session-s1").expect("first session");
        let second = text.find("session-s2").expect("second session");
        assert!(start < first && first < second);
        assert!(
            text.contains("↑↓ select · Enter launch · Esc back"),
            "{text}"
        );
        assert!(text.contains("Resume in"), "{text}");
        assert!(text.contains("/tmp/proj"), "{text}");
        assert_eq!(hit.resume_count, 3);
        assert!(hit.resume_start_y.is_some());
    }

    #[test]
    fn resume_choice_with_no_sessions_still_offers_start_new() {
        let mut d = resume_dialog();
        d.mode_candidates.clear();
        let (lines, hit) = build_resume_lines(&d, &Theme::classic(), Rect::new(0, 0, 120, 40));
        let text = lines_text(&lines);
        assert!(text.contains("+ Start new session"), "{text}");
        assert_eq!(hit.resume_count, 1);
    }
}
