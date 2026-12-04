//! Unified create-mode rendering and hit-map construction for the Ctrl+N
//! `NewAgentDialog` (`New agent · Resume session · Terminal`).

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::fields::{
    append_directory_section, append_sandbox_section, append_yolo_section, terminal_shell_row,
    DirSection,
};
use super::pickers::append_cli_section;
use super::{
    centered_rect, focus_style, picker_detail_style, picker_item_style, push_spaced_row,
    truncate_str, PickerWindow, CLI_PICKER_VISIBLE, DIR_BROWSER_VISIBLE, MIN_DIR_BROWSER_VISIBLE,
    SESSION_RESUME_PICKER_VISIBLE,
};
use crate::tui::app::dialog::new_agent::{LaunchMode, NewAgentDialog};
use crate::tui::ui::theme::Theme;

const MIN_SESSIONS_VISIBLE: usize = 3;
const UNIFIED_FOOTER: &str =
    "  Tab/↑↓: fields · ◂▸/Space: select · (dirs: → enter ← up) · Enter: launch · Esc: cancel";

/// Row and column hit-boxes recorded while rendering [`build_unified_lines`]
/// so mouse clicks and wheel scrolls map directly to the visible layout.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct UnifiedHitMap {
    pub mode_row: Option<usize>,
    pub mode_spans: Vec<(usize, usize, LaunchMode)>,
    pub launch_btn: Option<(usize, usize)>,
    pub dir_row: Option<usize>,
    pub dir_entries_start_y: Option<usize>,
    pub dir_entries_count: usize,
    pub dir_visible: usize,
    pub dir_rect_rows: Option<(usize, usize)>,
    pub harness_row: Option<usize>,
    pub cli_picker_start_y: Option<usize>,
    pub cli_picker_count: usize,
    pub cli_picker_rect_rows: Option<(usize, usize)>,
    pub yolo_row: Option<usize>,
    pub sandbox_row: Option<usize>,
    pub shell_row: Option<usize>,
    pub sessions_start_y: Option<usize>,
    pub sessions_count: usize,
    pub sessions_visible: usize,
    pub sessions_rect_rows: Option<(usize, usize)>,
    pub footer_row: Option<usize>,
}

/// Build the unified create-mode lines and matching [`UnifiedHitMap`],
/// shrinking the directory browser (and, if needed, the inline sessions list)
/// down to 3 rows when `frame_area` is short.
pub(super) fn build_unified_lines(
    dialog: &NewAgentDialog,
    theme: &Theme,
    frame_area: Rect,
) -> (Vec<Line<'static>>, UnifiedHitMap) {
    let filtered_clis = dialog.filtered_cli_indices();
    let filtered_dirs = dialog.filtered_dir_entries();
    let mut dir_visible = if dialog.dir_entries.is_empty() || filtered_dirs.is_empty() {
        0
    } else {
        filtered_dirs.len().min(DIR_BROWSER_VISIBLE)
    };
    let total_sessions = inline_session_total(dialog);
    let mut sessions_visible = total_sessions.min(SESSION_RESUME_PICKER_VISIBLE);

    let (lines, hit_map) = build_with_windows(
        dialog,
        &filtered_clis,
        theme,
        frame_area,
        dir_visible,
        sessions_visible,
    );

    let inner_height = frame_area.height.saturating_sub(2) as usize;
    if lines.len() <= inner_height {
        return (lines, hit_map);
    }

    let mut overflow = lines.len() - inner_height;
    if dir_visible > MIN_DIR_BROWSER_VISIBLE {
        let shrink = overflow.min(dir_visible - MIN_DIR_BROWSER_VISIBLE);
        dir_visible -= shrink;
        overflow -= shrink;
    }
    if overflow > 0 && sessions_visible > MIN_SESSIONS_VISIBLE {
        let shrink = overflow.min(sessions_visible - MIN_SESSIONS_VISIBLE);
        sessions_visible -= shrink;
    }

    build_with_windows(
        dialog,
        &filtered_clis,
        theme,
        frame_area,
        dir_visible,
        sessions_visible,
    )
}

fn build_with_windows(
    dialog: &NewAgentDialog,
    filtered_clis: &[usize],
    theme: &Theme,
    frame_area: Rect,
    dir_visible: usize,
    sessions_visible: usize,
) -> (Vec<Line<'static>>, UnifiedHitMap) {
    let accent = theme.header_color;
    let mut hit = UnifiedHitMap {
        dir_visible,
        sessions_visible,
        ..Default::default()
    };
    let mut lines = vec![Line::from("")];

    append_mode_row(&mut lines, &mut hit, dialog, accent, theme, frame_area);
    lines.push(Line::from(""));

    append_unified_dir_section(&mut lines, &mut hit, dialog, accent, theme, dir_visible);

    match dialog.launch_mode() {
        LaunchMode::NewAgent => {
            append_unified_cli_section(&mut lines, &mut hit, dialog, accent, filtered_clis, theme);
            hit.yolo_row = Some(lines.len());
            append_yolo_section(&mut lines, dialog, accent, 3, theme);
            hit.sandbox_row = Some(lines.len());
            append_sandbox_section(&mut lines, dialog, accent, 4, theme);
        }
        LaunchMode::ResumeSession => {
            append_unified_cli_section(&mut lines, &mut hit, dialog, accent, filtered_clis, theme);
            append_inline_sessions_section(
                &mut lines,
                &mut hit,
                dialog,
                accent,
                theme,
                sessions_visible,
            );
        }
        LaunchMode::Terminal => {
            hit.shell_row = Some(lines.len());
            push_spaced_row(&mut lines, terminal_shell_row(dialog, accent, theme));
        }
    }

    hit.footer_row = Some(lines.len());
    lines.push(Line::from(Span::styled(
        UNIFIED_FOOTER,
        Style::default().fg(theme.dim_text),
    )));

    (lines, hit)
}

fn append_mode_row(
    lines: &mut Vec<Line<'static>>,
    hit: &mut UnifiedHitMap,
    dialog: &NewAgentDialog,
    accent: Color,
    theme: &Theme,
    frame_area: Rect,
) {
    let active_mode = dialog.launch_mode();
    let row_y = lines.len();
    hit.mode_row = Some(row_y);

    let prefix = "  Mode: ";
    let mut spans = vec![Span::styled(prefix, Style::default().fg(theme.dim_text))];
    let mut col = prefix.chars().count();

    for (idx, mode) in LaunchMode::ALL.iter().enumerate() {
        if idx > 0 {
            let sep = " · ";
            spans.push(Span::styled(sep, Style::default().fg(theme.dim_text)));
            col += sep.chars().count();
        }
        let label = mode.label();
        let len = label.chars().count();
        hit.mode_spans.push((col, col + len, *mode));
        let style = mode_option_style(*mode == active_mode, dialog.field == 0, accent, theme);
        spans.push(Span::styled(label, style));
        col += len;
    }

    let action = "[ Launch → ]";
    let action_len = action.chars().count();
    let inner_width = centered_rect(65, 1, frame_area).width.saturating_sub(2) as usize;
    let pad = inner_width.saturating_sub(col + action_len).max(2);
    spans.push(Span::raw(" ".repeat(pad)));
    col += pad;
    hit.launch_btn = Some((col, col + action_len));

    let launch_disabled = active_mode == LaunchMode::ResumeSession && dialog.resume_list_is_empty();
    let btn_style = if launch_disabled {
        Style::default().fg(theme.dim_text)
    } else {
        Style::default().fg(accent).add_modifier(Modifier::BOLD)
    };
    spans.push(Span::styled(action, btn_style));

    lines.push(Line::from(spans));
}

fn mode_option_style(active: bool, focused: bool, accent: Color, theme: &Theme) -> Style {
    if active && focused {
        focus_style(0, 0, accent)
    } else if active {
        Style::default().fg(accent).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.dim_text)
    }
}

fn append_unified_dir_section(
    lines: &mut Vec<Line<'static>>,
    hit: &mut UnifiedHitMap,
    dialog: &NewAgentDialog,
    accent: Color,
    theme: &Theme,
    dir_visible: usize,
) {
    let dir_row = lines.len();
    hit.dir_row = Some(dir_row);
    append_directory_section(
        lines,
        dialog,
        accent,
        theme,
        DirSection {
            field: 1,
            hidden: false,
            browser_field: 1,
            visible: dir_visible,
        },
    );

    if dialog.dir_entries.is_empty() {
        return;
    }

    let filtered = dialog.filtered_dir_entries();
    let window = PickerWindow::new(dialog.dir_selected, filtered.len(), dir_visible);
    let section_start = dir_row + 2;
    hit.dir_entries_start_y = Some(section_start + 1);
    hit.dir_entries_count = if filtered.is_empty() {
        0
    } else {
        filtered
            .len()
            .saturating_sub(window.scroll)
            .min(dir_visible)
    };
    // Exclude the trailing blank line emitted by `dir_browser_lines`.
    hit.dir_rect_rows = Some((section_start, lines.len().saturating_sub(1)));
}

fn append_unified_cli_section(
    lines: &mut Vec<Line<'static>>,
    hit: &mut UnifiedHitMap,
    dialog: &NewAgentDialog,
    accent: Color,
    filtered_clis: &[usize],
    theme: &Theme,
) {
    let harness_row = lines.len();
    hit.harness_row = Some(harness_row);
    append_cli_section(lines, dialog, accent, filtered_clis, 2, theme);
    if !dialog.cli_picker_open {
        return;
    }
    let total_matches = filtered_clis.len();
    let window = PickerWindow::new(dialog.cli_picker_idx, total_matches, CLI_PICKER_VISIBLE);
    hit.cli_picker_start_y = Some(harness_row + 2);
    hit.cli_picker_count = if filtered_clis.is_empty() {
        0
    } else {
        total_matches
            .saturating_sub(window.scroll)
            .min(CLI_PICKER_VISIBLE)
    };
    hit.cli_picker_rect_rows = Some((harness_row + 1, lines.len().saturating_sub(1)));
}

fn inline_session_total(dialog: &NewAgentDialog) -> usize {
    if let Some(picker) = &dialog.session_resume_picker {
        picker.total_rows()
    } else if dialog.session_picker_open {
        dialog.session_entries.len()
    } else {
        0
    }
}

fn append_inline_sessions_section(
    lines: &mut Vec<Line<'static>>,
    hit: &mut UnifiedHitMap,
    dialog: &NewAgentDialog,
    accent: Color,
    theme: &Theme,
    sessions_visible: usize,
) {
    let focused = dialog.field == 3;
    let total = inline_session_total(dialog);

    if dialog.resume_list_is_empty() {
        lines.push(Line::from(vec![
            Span::styled("  Sessions: ", Style::default().fg(theme.dim_text)),
            Span::styled(
                format!(
                    "No sessions to resume for {} in {}",
                    dialog.selected_cli().as_str(),
                    dialog.working_dir
                ),
                if focused {
                    focus_style(3, 3, accent)
                } else {
                    Style::default().fg(theme.dim_text)
                },
            ),
        ]));
        lines.push(Line::from(""));
        return;
    }

    let label_style = if focused {
        focus_style(3, 3, accent)
    } else {
        Style::default().fg(theme.dim_text)
    };
    lines.push(Line::from(vec![
        Span::styled("  Sessions:", label_style),
        Span::styled(
            format!("  ({total} available)"),
            Style::default().fg(theme.dim_text),
        ),
    ]));

    let start_y = lines.len();
    hit.sessions_start_y = Some(start_y);

    if let Some(picker) = &dialog.session_resume_picker {
        hit.sessions_count =
            append_native_session_rows(lines, picker, focused, accent, theme, sessions_visible);
    } else if dialog.session_picker_open {
        hit.sessions_count =
            append_cli_session_rows(lines, dialog, focused, accent, theme, sessions_visible);
    }

    hit.sessions_rect_rows = Some((start_y, lines.len()));
    lines.push(Line::from(""));
}

fn session_row_style(selected: bool, focused: bool, accent: Color) -> Style {
    if selected && focused {
        picker_item_style(accent, true)
    } else if selected {
        Style::default().fg(accent).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::White)
    }
}

fn append_native_session_rows(
    lines: &mut Vec<Line<'static>>,
    picker: &crate::tui::app::session_resume::SessionResumePicker,
    focused: bool,
    accent: Color,
    theme: &Theme,
    max_visible: usize,
) -> usize {
    let total = picker.total_rows();
    let window = PickerWindow::new(picker.index, total, max_visible);
    let end = (window.scroll + max_visible).min(total);
    let shown = end.saturating_sub(window.scroll);

    for i in window.scroll..end {
        let is_selected = i == picker.index;
        let style = session_row_style(is_selected, focused, accent);
        let detail_style = picker_detail_style(is_selected && focused, style, theme);
        let prefix = format!("    {} ", if is_selected { "›" } else { " " });

        if picker.allow_other && i == picker.sessions.len() {
            lines.push(Line::from(vec![
                Span::styled(prefix, style),
                Span::styled("other…", style),
                Span::styled("  (open harness resume picker)", detail_style),
            ]));
            continue;
        }

        let Some(session) = picker.sessions.get(i) else {
            continue;
        };
        let has_id = session
            .harness_conversation_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty());
        let marker = if has_id { "● " } else { "  " };
        lines.push(Line::from(vec![
            Span::styled(prefix, style),
            Span::styled(marker, style),
            Span::styled(truncate_str(&session.name, 22), style),
            Span::styled(
                format!("  {}", truncate_str(&session.last_active, 20)),
                detail_style,
            ),
        ]));
    }

    if total > max_visible {
        let up = if window.has_above { "↑ " } else { "  " };
        let down = if window.has_below { " ↓" } else { "  " };
        lines.push(Line::from(Span::styled(
            format!("    {up}{}/{total}{down}", picker.index + 1),
            Style::default().fg(theme.dim_text),
        )));
    }
    shown
}

fn append_cli_session_rows(
    lines: &mut Vec<Line<'static>>,
    dialog: &NewAgentDialog,
    focused: bool,
    accent: Color,
    theme: &Theme,
    max_visible: usize,
) -> usize {
    let total = dialog.session_entries.len();
    let window = PickerWindow::new(dialog.session_picker_idx, total, max_visible);
    let end = (window.scroll + max_visible).min(total);
    let shown = end.saturating_sub(window.scroll);

    for (i, (id, label)) in dialog
        .session_entries
        .iter()
        .enumerate()
        .skip(window.scroll)
        .take(max_visible)
    {
        let is_selected = i == dialog.session_picker_idx;
        let style = session_row_style(is_selected, focused, accent);
        let detail_style = picker_detail_style(is_selected && focused, style, theme);
        lines.push(Line::from(vec![
            Span::styled(
                format!("    {} ", if is_selected { "›" } else { " " }),
                style,
            ),
            Span::styled(truncate_str(id, 18), style),
            Span::styled(format!("  {}", truncate_str(label, 36)), detail_style),
        ]));
    }

    if total > max_visible {
        let up = if window.has_above { "↑ " } else { "  " };
        let down = if window.has_below { " ↓" } else { "  " };
        lines.push(Line::from(Span::styled(
            format!("    {up}{}/{total}{down}", dialog.session_picker_idx + 1),
            Style::default().fg(theme.dim_text),
        )));
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::session::InteractiveSession;
    use std::collections::HashSet;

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
    fn unified_renders_all_three_modes_without_background() {
        let mut d = NewAgentDialog::new(Some("/tmp"));
        d.available_clis = vec![crate::domain::models::Cli::new("claude")];
        d.cli_configs = vec![None];
        let theme = Theme::classic();
        let frame = Rect::new(0, 0, 120, 40);

        let (lines, hit) = build_unified_lines(&d, &theme, frame);
        let text = lines_text(&lines);
        assert!(text.contains("New agent"));
        assert!(text.contains("Resume session"));
        assert!(text.contains("Terminal"));
        assert!(!text.contains("Background"));
        assert!(text.contains("Harness:"));
        assert!(text.contains("Yolo:"));
        assert!(text.contains("Sandbox:"));
        assert!(hit.yolo_row.is_some());
        assert!(hit.sandbox_row.is_some());
        assert!(hit.shell_row.is_none());

        d.set_launch_mode(LaunchMode::Terminal);
        let (term_lines, term_hit) = build_unified_lines(&d, &theme, frame);
        let term_text = lines_text(&term_lines);
        assert!(term_text.contains("Shell:"));
        assert!(!term_text.contains("Harness:"));
        assert!(term_hit.shell_row.is_some());
        assert!(term_hit.harness_row.is_none());

        d.set_launch_mode(LaunchMode::ResumeSession);
        d.set_resume_data(vec![session("s1", "claude", "/tmp")], HashSet::new(), None);
        let (res_lines, res_hit) = build_unified_lines(&d, &theme, frame);
        let res_text = lines_text(&res_lines);
        assert!(res_text.contains("Sessions:"));
        assert!(res_text.contains("session-s1"));
        assert!(!res_text.contains("Yolo:"));
        assert!(!res_text.contains("Sandbox:"));
        assert!(res_hit.sessions_start_y.is_some());
        assert_eq!(res_hit.sessions_count, 1);
    }

    #[test]
    fn resume_mode_renders_empty_message_naming_harness_and_dir() {
        let mut d = NewAgentDialog::new(Some("/tmp/proj"));
        d.available_clis = vec![crate::domain::models::Cli::new("claude")];
        d.cli_configs = vec![None];
        d.working_dir = "/tmp/proj".to_string();
        d.set_launch_mode(LaunchMode::ResumeSession);
        d.set_resume_data(vec![], HashSet::new(), None);

        let (lines, hit) = build_unified_lines(&d, &Theme::classic(), Rect::new(0, 0, 120, 40));
        let text = lines_text(&lines);
        assert!(
            text.contains("No sessions to resume for claude in /tmp/proj"),
            "{text}"
        );
        assert!(hit.sessions_start_y.is_none());
    }

    #[test]
    fn short_frame_shrinks_dir_and_session_lists_to_fit() {
        let root = tempfile::tempdir().unwrap();
        for i in 0..12 {
            std::fs::create_dir(root.path().join(format!("dir{i:02}"))).unwrap();
        }
        let workdir = root.path().to_string_lossy().to_string();
        let mut d = NewAgentDialog::new(Some(&workdir));
        d.available_clis = vec![crate::domain::models::Cli::new("claude")];
        d.cli_configs = vec![None];
        d.set_launch_mode(LaunchMode::ResumeSession);
        let sessions: Vec<_> = (0..10)
            .map(|i| session(&format!("s{i:02}"), "claude", &workdir))
            .collect();
        d.set_resume_data(sessions, HashSet::new(), None);

        let frame = Rect::new(0, 0, 120, 22);
        let (lines, hit) = build_unified_lines(&d, &Theme::classic(), frame);
        assert!(
            lines.len() <= 20,
            "content lines ({}) must fit inside 22-row frame",
            lines.len()
        );
        assert!(hit.dir_visible >= MIN_DIR_BROWSER_VISIBLE);
        assert!(hit.sessions_visible >= MIN_SESSIONS_VISIBLE);
    }
}
