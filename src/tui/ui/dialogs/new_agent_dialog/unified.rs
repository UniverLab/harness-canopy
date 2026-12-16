//! Unified create-mode rendering for the Ctrl+N `NewAgentDialog`.
//!
//! Hub-style two-tab layout: a fixed pill tab bar (` Agent ` | ` Terminal `)
//! on top, compact single-line controls under it, and the directory browser
//! at the bottom filling the remaining height. Step 2 (`ResumeChoice`) is
//! rendered by the [`resume_step`](super::resume_step) child module.

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::fields::{append_directory_section, DirSection};
use super::resume_step::build_resume_lines;
use super::{
    focus_style, pickers::append_cli_picker_rows, push_spaced_row, PickerWindow,
    DIR_BROWSER_VISIBLE, MIN_DIR_BROWSER_VISIBLE,
};
use crate::tui::app::dialog::new_agent::{CreateStep, CreateTab, NewAgentDialog};
use crate::tui::ui::theme::Theme;

const CONFIGURE_FOOTER_AGENT: &str =
    "  Shift+←→ tabs · ↑↓/Tab fields · ◂▸ cycle · Space list · Enter next · Ctrl+Enter launch · Esc cancel";
const CONFIGURE_FOOTER_TERMINAL: &str =
    "  Shift+←→ tabs · ↑↓/Tab fields · ◂▸ shell · Enter launch · Esc cancel";

/// Row and column hit-boxes recorded while building the create-mode lines
/// so mouse clicks and wheel scrolls map directly to the visible layout.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct UnifiedHitMap {
    pub tab_row: Option<usize>,
    pub tab_spans: Vec<(usize, usize, CreateTab)>,
    pub dir_row: Option<usize>,
    pub dir_entries_start_y: Option<usize>,
    pub dir_entries_count: usize,
    pub dir_visible: usize,
    pub dir_rect_rows: Option<(usize, usize)>,
    pub harness_row: Option<usize>,
    pub yolo_row: Option<usize>,
    pub sandbox_row: Option<usize>,
    pub shell_row: Option<usize>,
    pub resume_start_y: Option<usize>,
    pub resume_count: usize,
    pub resume_visible: usize,
    pub resume_rect_rows: Option<(usize, usize)>,
    pub footer_row: Option<usize>,
}

/// Build the create-mode lines for the dialog's current tab and step,
/// shrinking the directory browser (never below `MIN_DIR_BROWSER_VISIBLE`)
/// when `frame_area` is short.
pub(super) fn build_unified_lines(
    dialog: &NewAgentDialog,
    theme: &Theme,
    frame_area: Rect,
) -> (Vec<Line<'static>>, UnifiedHitMap) {
    if dialog.step == CreateStep::ResumeChoice {
        return build_resume_lines(dialog, theme, frame_area);
    }

    let filtered_dirs = dialog.filtered_dir_entries();
    let mut dir_visible = if dialog.dir_entries.is_empty() || filtered_dirs.is_empty() {
        0
    } else {
        filtered_dirs.len().min(DIR_BROWSER_VISIBLE)
    };

    let (lines, hit_map) = build_configure_with(dialog, theme, dir_visible);

    let inner_height = frame_area.height.saturating_sub(2) as usize;
    if lines.len() <= inner_height {
        return (lines, hit_map);
    }

    let overflow = lines.len() - inner_height;
    if dir_visible > MIN_DIR_BROWSER_VISIBLE {
        let shrink = overflow.min(dir_visible - MIN_DIR_BROWSER_VISIBLE);
        dir_visible -= shrink;
    }

    build_configure_with(dialog, theme, dir_visible)
}

fn build_configure_with(
    dialog: &NewAgentDialog,
    theme: &Theme,
    dir_visible: usize,
) -> (Vec<Line<'static>>, UnifiedHitMap) {
    let accent = theme.header_color;
    let mut hit = UnifiedHitMap {
        dir_visible,
        ..Default::default()
    };
    let mut lines = vec![Line::from("")];

    append_tab_bar(&mut lines, &mut hit, dialog, theme);
    lines.push(Line::from(""));

    match dialog.tab {
        CreateTab::Agent => {
            hit.harness_row = Some(lines.len());
            lines.push(harness_row(dialog, theme));
            if dialog.cli_picker_open {
                let filtered = dialog.filtered_cli_indices();
                append_cli_picker_rows(&mut lines, dialog, accent, &filtered, 0, theme);
            }
            lines.push(Line::from(""));
            hit.yolo_row = Some(lines.len());
            push_spaced_row(&mut lines, yolo_row(dialog, accent, theme));
            hit.sandbox_row = Some(lines.len());
            push_spaced_row(&mut lines, sandbox_row(dialog, accent, theme));
            append_configure_dir(
                &mut lines,
                &mut hit,
                &ConfigureDirCtx {
                    dialog,
                    accent,
                    theme,
                    dir_field: 3,
                    dir_visible,
                },
            );
        }
        CreateTab::Terminal => {
            hit.shell_row = Some(lines.len());
            push_spaced_row(&mut lines, shell_row(dialog, accent, theme));
            append_configure_dir(
                &mut lines,
                &mut hit,
                &ConfigureDirCtx {
                    dialog,
                    accent,
                    theme,
                    dir_field: 1,
                    dir_visible,
                },
            );
        }
    }

    let footer = match dialog.tab {
        CreateTab::Agent => CONFIGURE_FOOTER_AGENT,
        CreateTab::Terminal => CONFIGURE_FOOTER_TERMINAL,
    };
    hit.footer_row = Some(lines.len());
    lines.push(Line::from(Span::styled(
        footer,
        Style::default().fg(theme.dim_text),
    )));

    (lines, hit)
}

/// Fixed 1-line pill tab bar styled like the Hub `F1` tabs: the active pill
/// is `accent_fg` on `header_color` with `BOLD`, the inactive one is dim.
fn append_tab_bar(
    lines: &mut Vec<Line<'static>>,
    hit: &mut UnifiedHitMap,
    dialog: &NewAgentDialog,
    theme: &Theme,
) {
    let row_y = lines.len();
    hit.tab_row = Some(row_y);

    let prefix = "  ";
    let mut spans = vec![Span::styled(prefix, Style::default().fg(theme.dim_text))];
    let mut col = prefix.chars().count();

    for (idx, tab) in CreateTab::ALL.iter().enumerate() {
        if idx > 0 {
            let sep = " ";
            spans.push(Span::raw(sep));
            col += sep.chars().count();
        }
        let label = format!(" {} ", tab.label());
        let len = label.chars().count();
        hit.tab_spans.push((col, col + len, *tab));
        let style = if *tab == dialog.tab {
            Style::default()
                .fg(theme.accent_fg)
                .bg(theme.header_color)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.dim_text)
        };
        spans.push(Span::styled(label, style));
        col += len;
    }

    lines.push(Line::from(spans));
}

/// Single-line harness selector. The arrows never open a dropdown: `↑`/`↓`
/// move across fields, while `◂`/`▸` cycle; `Space` (or typing) opens the
/// filterable harness list below this row. The focused value keeps the
/// harness's own accent, as before.
fn harness_row(dialog: &NewAgentDialog, theme: &Theme) -> Line<'static> {
    let cli_accent = dialog.cli_accent_color(dialog.cli_index, theme);
    let focused = dialog.field == 0;
    let arrow_style = if focused {
        Style::default().fg(cli_accent)
    } else {
        Style::default().fg(theme.dim_text)
    };
    Line::from(vec![
        Span::styled("  Harness: ", Style::default().fg(theme.dim_text)),
        Span::styled("◂ ", arrow_style),
        Span::styled(
            format!(" {} ", dialog.cli_display_label(dialog.cli_index)),
            focus_style(dialog.field, 0, cli_accent),
        ),
        Span::styled(" ▸", arrow_style),
    ])
}

/// Single-line shell selector for the `Terminal` tab.
fn shell_row(dialog: &NewAgentDialog, accent: Color, theme: &Theme) -> Line<'static> {
    let focused = dialog.field == 0;
    let arrow_style = if focused {
        Style::default().fg(accent)
    } else {
        Style::default().fg(theme.dim_text)
    };
    Line::from(vec![
        Span::styled("  Shell:   ", Style::default().fg(theme.dim_text)),
        Span::styled("◂ ", arrow_style),
        Span::styled(
            format!(" {} ", dialog.selected_shell()),
            focus_style(dialog.field, 0, accent),
        ),
        Span::styled(" ▸", arrow_style),
    ])
}

fn yolo_row(dialog: &NewAgentDialog, accent: Color, theme: &Theme) -> Line<'static> {
    let checkbox = if dialog.yolo_mode { "[x]" } else { "[ ]" };
    let mut spans = vec![
        Span::styled("  Yolo:    ", Style::default().fg(theme.dim_text)),
        Span::styled(
            format!("{checkbox} Autonomous mode"),
            focus_style(dialog.field, 1, accent),
        ),
    ];
    if dialog.selected_yolo_flag().is_none() {
        spans.push(Span::styled(
            "  (not supported by this harness)",
            Style::default().fg(theme.dim_text),
        ));
    } else if dialog.yolo_mode {
        spans.push(Span::styled(
            "  ⚠ agent acts without approval",
            Style::default().fg(Color::Yellow),
        ));
    }
    Line::from(spans)
}

fn sandbox_row(dialog: &NewAgentDialog, accent: Color, theme: &Theme) -> Line<'static> {
    let checkbox = if dialog.sandbox_mode { "[x]" } else { "[ ]" };
    let mut spans = vec![
        Span::styled("  Sandbox: ", Style::default().fg(theme.dim_text)),
        Span::styled(
            format!("{checkbox} Isolated worktree"),
            focus_style(dialog.field, 2, accent),
        ),
    ];
    if dialog.sandbox_mode {
        spans.push(Span::styled(
            "  no protocol file in repo",
            Style::default().fg(Color::Cyan),
        ));
    }
    Line::from(spans)
}

/// Inputs for [`append_configure_dir`] bundled so the helper stays small.
struct ConfigureDirCtx<'a> {
    dialog: &'a NewAgentDialog,
    accent: Color,
    theme: &'a Theme,
    dir_field: usize,
    dir_visible: usize,
}

fn append_configure_dir(
    lines: &mut Vec<Line<'static>>,
    hit: &mut UnifiedHitMap,
    ctx: &ConfigureDirCtx<'_>,
) {
    let ConfigureDirCtx {
        dialog,
        accent,
        theme,
        dir_field,
        dir_visible,
    } = *ctx;
    let dir_row = lines.len();
    hit.dir_row = Some(dir_row);
    append_directory_section(
        lines,
        dialog,
        accent,
        theme,
        DirSection {
            field: dir_field,
            hidden: false,
            browser_field: dir_field,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::app::dialog::new_agent::CreateTab;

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

    fn agent_dialog(dir: &str) -> NewAgentDialog {
        let mut d = NewAgentDialog::new(Some(dir));
        d.available_clis = vec![crate::domain::models::Cli::new("claude")];
        d.cli_configs = vec![None];
        d.working_dir = dir.to_string();
        d
    }

    #[test]
    fn configure_renders_pill_tabs_and_agent_fields_in_order() {
        let d = agent_dialog("/tmp");
        let theme = Theme::classic();
        let frame = Rect::new(0, 0, 120, 40);

        let (lines, hit) = build_unified_lines(&d, &theme, frame);
        let text = lines_text(&lines);
        assert!(text.contains(" Agent "), "{text}");
        assert!(text.contains(" Terminal "), "{text}");
        assert!(!text.contains("Resume session"), "{text}");
        assert!(!text.contains("Background"), "{text}");

        let harness = text.find("Harness:").expect("harness row");
        let yolo = text.find("Yolo:").expect("yolo row");
        let sandbox = text.find("Sandbox:").expect("sandbox row");
        let dir = text.find("Dir:").expect("dir row");
        assert!(harness < yolo && yolo < sandbox && sandbox < dir);

        // The closed harness row is a single-line ◂ ▸ control; the footer
        // names the `Space` list instead of claiming `Space` selects.
        assert!(text.contains("◂"), "{text}");
        assert!(text.contains("▸"), "{text}");
        assert!(text.contains("Space list"), "{text}");
        assert!(!text.contains("Space select"), "{text}");
        assert!(hit.harness_row.is_some());
        assert!(hit.yolo_row.is_some());
        assert!(hit.sandbox_row.is_some());
        assert!(hit.shell_row.is_none());
        assert!(hit.tab_spans.len() == CreateTab::ALL.len());
    }

    #[test]
    fn open_harness_picker_renders_filter_row_and_entries() {
        let mut d = agent_dialog("/tmp");
        d.available_clis = vec![
            crate::domain::models::Cli::new("claude"),
            crate::domain::models::Cli::new("codex"),
        ];
        d.cli_configs = vec![None, None];
        d.open_cli_picker();
        let theme = Theme::classic();
        let (lines, hit) = build_unified_lines(&d, &theme, Rect::new(0, 0, 120, 40));
        let text = lines_text(&lines);
        assert!(text.contains("filter:"), "{text}");
        assert!(text.contains("claude"), "{text}");
        assert!(text.contains("codex"), "{text}");
        assert!(text.contains("2/2 harnesses"), "{text}");
        // The closed row stays a single-line ◂ ▸ control above the list,
        // with `filter:` immediately below it and a blank line before Yolo.
        let harness_y = hit.harness_row.unwrap();
        let yolo_y = hit.yolo_row.unwrap();
        assert!(lines[harness_y + 1].to_string().contains("filter:"));
        assert!(lines[yolo_y - 1].to_string().is_empty());
        assert!(text.contains("◂"), "{text}");
        assert!(text.contains("▸"), "{text}");
    }

    #[test]
    fn active_tab_pill_uses_the_hub_accent_style() {
        let d = agent_dialog("/tmp");
        let theme = Theme::classic();
        let (lines, _) = build_unified_lines(&d, &theme, Rect::new(0, 0, 120, 40));
        let tab_line = lines
            .iter()
            .find(|l| l.spans.iter().any(|s| s.content.as_ref().contains("Agent")))
            .expect("tab bar row");
        let agent_span = tab_line
            .spans
            .iter()
            .find(|s| s.content.as_ref().contains("Agent"))
            .unwrap();
        assert_eq!(agent_span.style.fg, Some(theme.accent_fg));
        assert_eq!(agent_span.style.bg, Some(theme.header_color));
        assert!(agent_span.style.add_modifier.contains(Modifier::BOLD));
        let term_span = tab_line
            .spans
            .iter()
            .find(|s| s.content.as_ref().contains("Terminal"))
            .unwrap();
        assert_eq!(term_span.style.fg, Some(theme.dim_text));
    }

    #[test]
    fn terminal_tab_renders_shell_then_directory() {
        let mut d = agent_dialog("/tmp");
        d.set_tab(CreateTab::Terminal);
        let (lines, hit) = build_unified_lines(&d, &Theme::classic(), Rect::new(0, 0, 120, 40));
        let text = lines_text(&lines);
        assert!(text.contains("Shell:"), "{text}");
        assert!(!text.contains("Harness:"), "{text}");
        assert!(!text.contains("Yolo:"), "{text}");
        assert!(!text.contains("Sandbox:"), "{text}");
        let shell = text.find("Shell:").expect("shell row");
        let dir = text.find("Dir:").expect("dir row");
        assert!(shell < dir);
        assert!(hit.shell_row.is_some());
        assert!(hit.harness_row.is_none());
    }

    #[test]
    fn short_frame_clamps_dir_browser_to_the_minimum() {
        let root = tempfile::tempdir().unwrap();
        for i in 0..12 {
            std::fs::create_dir(root.path().join(format!("dir{i:02}"))).unwrap();
        }
        let workdir = root.path().to_string_lossy().to_string();
        let d = agent_dialog(&workdir);

        let frame = Rect::new(0, 0, 120, 22);
        let (lines, hit) = build_unified_lines(&d, &Theme::classic(), frame);
        assert!(
            lines.len() <= 20,
            "content lines ({}) must fit inside a 22-row frame",
            lines.len()
        );
        assert!(hit.dir_visible >= MIN_DIR_BROWSER_VISIBLE);
    }
}
