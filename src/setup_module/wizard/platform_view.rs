//! First setup screen: the platform table and its detail panel.
//!
//! The table has a header and one aligned row per visible harness, using
//! every row the screen gives it and scrolling only when the rows do not
//! fit. The detail panel spells out the platform under the cursor. States
//! canopy cannot know are worded for a person ("can't check here", "not
//! recorded"), never as a bare `unknown` repeated on every row.

use super::harnesses::{format_row_install_hint, PickerState};
use crate::setup_module::harness_list::{free_tier_value, HarnessEntry, HarnessInstallStatus};
use crate::setup_module::install::{select_install_command, InstallAvail};
use crate::setup_module::login::LoginStatus;
use crate::setup_module::models::Platform;
use crate::tui::ui::theme::Theme;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, Paragraph, Wrap};
use ratatui::Frame;

/// Terminal width from which the detail panel sits beside the table.
const WIDE_MIN_WIDTH: u16 = 110;
/// Rows the table keeps when the detail panel is stacked below it.
const TABLE_MIN_ROWS: u16 = 4;
/// Column headers, in display order: cursor mark, checkbox, name,
/// installed state, free tier, sign-in state.
const HEADERS: [&str; 5] = ["Use", "Platform", "Installed", "Free tier", "Sign-in"];

/// Table cells of one platform, in `HEADERS` order.
type Cells = [String; 5];

/// Render the table and detail panel: side by side on a wide terminal,
/// stacked on a narrow one.
pub(super) fn render_platform_view(
    frame: &mut Frame,
    area: Rect,
    state: &PickerState,
    theme: &Theme,
) {
    if area.width >= WIDE_MIN_WIDTH {
        let [table, detail] =
            Layout::horizontal([Constraint::Percentage(60), Constraint::Percentage(40)])
                .areas(area);
        render_platform_table(frame, table, state, theme);
        render_platform_detail(frame, detail, state, theme);
    } else {
        let detail_height = detail_height(state, area);
        let [table, detail] = Layout::vertical([
            Constraint::Min(TABLE_MIN_ROWS),
            Constraint::Length(detail_height),
        ])
        .areas(area);
        render_platform_table(frame, table, state, theme);
        render_platform_detail(frame, detail, state, theme);
    }
}

/// Rows the stacked detail panel needs at this width, capped so the table
/// keeps its minimum rows. Kept over the Designer's half-height rule: at
/// 80x24 that rule hides the documentation link on the first screen.
fn detail_height(state: &PickerState, area: Rect) -> u16 {
    let needed = wrapped_height(detail_lines(state), area.width);
    needed.min(area.height.saturating_sub(TABLE_MIN_ROWS))
}

/// Header row plus one row per visible platform; when the platforms do not
/// fit, the last line shows how many remain above and below.
fn render_platform_table(frame: &mut Frame, area: Rect, state: &PickerState, theme: &Theme) {
    if area.height == 0 {
        return;
    }
    let [header_area, body_area] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(area);
    let rows = state.visible();
    let cells: Vec<Cells> = rows
        .iter()
        .map(|pos| platform_cells(state, &state.entries[*pos]))
        .collect();
    let widths = column_widths(&cells);
    frame.render_widget(
        Paragraph::new(format!(
            "  {}",
            format_line(&HEADERS.map(String::from), &widths, "  ")
        ))
        .style(
            Style::default()
                .fg(theme.dim_text)
                .add_modifier(Modifier::BOLD),
        ),
        header_area,
    );
    if cells.is_empty() {
        frame.render_widget(
            Paragraph::new("No platform matches the filter. Press Esc to clear it.")
                .style(Style::default().fg(theme.warning)),
            body_area,
        );
        return;
    }
    let fits = cells.len() <= body_area.height as usize;
    let list_height = if fits {
        body_area.height as usize
    } else {
        (body_area.height as usize).saturating_sub(1)
    };
    let scroll = window_start(state.scroll, state.cursor, cells.len(), list_height);
    let items: Vec<ListItem> = cells
        .iter()
        .enumerate()
        .skip(scroll)
        .take(list_height)
        .map(|(idx, row)| {
            let active = idx == state.cursor;
            let entry = &state.entries[rows[idx]];
            table_row_item(row, &widths, entry.status, active, theme)
        })
        .collect();
    let list_area = Rect {
        height: u16::try_from(list_height).unwrap_or(0),
        ..body_area
    };
    frame.render_widget(List::new(items), list_area);
    if !fits {
        let below = cells.len().saturating_sub(scroll + list_height);
        let indicator_area = Rect {
            y: body_area.y + u16::try_from(list_height).unwrap_or(0),
            height: 1,
            ..body_area
        };
        frame.render_widget(
            Paragraph::new(format!("▲ {scroll} above · ▼ {below} below"))
                .style(Style::default().fg(theme.dim_text)),
            indicator_area,
        );
    }
}

/// First visible index that keeps the cursor on screen, starting from the
/// picker's own scroll position and never leaving blank rows at the end.
fn window_start(scroll: usize, cursor: usize, total: usize, height: usize) -> usize {
    if height == 0 || total <= height {
        return 0;
    }
    let max_start = total - height;
    let mut start = scroll.min(max_start);
    if cursor < start {
        start = cursor;
    } else if cursor >= start + height {
        start = cursor + 1 - height;
    }
    start
}

/// Build one table row: cursor mark, then the aligned cells. The installed
/// cell is coloured by its state; the symbol and word carry the meaning.
fn table_row_item(
    row: &Cells,
    widths: &[usize; 5],
    status: HarnessInstallStatus,
    active: bool,
    theme: &Theme,
) -> ListItem<'static> {
    let base = if active {
        Style::default()
            .bg(theme.selected_bg)
            .fg(theme.header_color)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.text_primary)
    };
    let mut spans = vec![Span::styled(if active { "> " } else { "  " }, base)];
    for (idx, (cell, width)) in row.iter().zip(widths).enumerate() {
        let pad = width.saturating_sub(cell.chars().count());
        let style = if idx == 2 {
            base.fg(status_color(status, theme))
        } else {
            base
        };
        spans.push(Span::styled(format!("{cell}{}  ", " ".repeat(pad)), style));
    }
    ListItem::new(Line::from(spans))
}

/// Colour that reinforces an installed state; the symbol and word carry it.
fn status_color(status: HarnessInstallStatus, theme: &Theme) -> Color {
    match status {
        HarnessInstallStatus::Installed => theme.success,
        HarnessInstallStatus::InstalledNotResponding => theme.warning,
        HarnessInstallStatus::NotInstalled => theme.dim_text,
    }
}

/// Width of each column: the widest of its header and its cells.
fn column_widths(cells: &[Cells]) -> [usize; 5] {
    let mut widths = HEADERS.map(|h| h.chars().count());
    for row in cells {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    widths
}

/// Pad each cell to its column width and join them.
fn format_line(row: &[String; 5], widths: &[usize; 5], gap: &str) -> String {
    row.iter()
        .zip(widths)
        .map(|(cell, width)| {
            let pad = width.saturating_sub(cell.chars().count());
            format!("{cell}{}", " ".repeat(pad))
        })
        .collect::<Vec<_>>()
        .join(gap)
        .trim_end()
        .to_string()
}

/// The five table cells for one platform.
pub(super) fn platform_cells(state: &PickerState, entry: &HarnessEntry) -> Cells {
    let name = &entry.platform.name;
    let mark = if state.selected.contains(name) {
        "[x]"
    } else {
        "[ ]"
    };
    [
        mark.to_string(),
        name.clone(),
        installed_word(entry.status).to_string(),
        free_tier_word(&entry.platform).to_string(),
        sign_in_word(&entry.platform, state.login_status.get(name).copied()),
    ]
}

/// Installed state as a symbol and a word.
fn installed_word(status: HarnessInstallStatus) -> &'static str {
    match status {
        HarnessInstallStatus::Installed => "✔ installed",
        HarnessInstallStatus::InstalledNotResponding => "! not responding",
        HarnessInstallStatus::NotInstalled => "✘ not installed",
    }
}

/// Free tier in table form: a yes or no when recorded, else "not recorded".
fn free_tier_word(platform: &Platform) -> &'static str {
    match free_tier_value(platform) {
        "yes" => "yes",
        "no" => "no",
        _ => "not recorded",
    }
}

/// Sign-in state in table form. A platform without a login command, or
/// whose state canopy cannot read, is "can't check here".
pub(super) fn sign_in_word(platform: &Platform, status: Option<LoginStatus>) -> String {
    if platform.login_command.is_none() {
        return "– can't check here".to_string();
    }
    match status {
        Some(LoginStatus::Authenticated) => "✔ signed in".to_string(),
        Some(LoginStatus::NotAuthenticated) => "✘ not signed in".to_string(),
        Some(LoginStatus::NotVerifiable | LoginStatus::NoCommand) => {
            "– can't check here".to_string()
        }
        Some(LoginStatus::Unknown) | None => "? not checked".to_string(),
    }
}

/// Detail panel for the platform under the cursor. When its text is taller
/// than the area it scrolls (PgUp/PgDn) and the last row says how much is
/// above and below, so no line is silently clipped.
fn render_platform_detail(frame: &mut Frame, area: Rect, state: &PickerState, theme: &Theme) {
    let lines = detail_lines(state);
    let style = Style::default().fg(theme.text_primary);
    let total = wrapped_height(lines.clone(), area.width);
    if total <= area.height {
        frame.render_widget(
            Paragraph::new(lines)
                .style(style)
                .wrap(Wrap { trim: false }),
            area,
        );
        return;
    }
    let [text_area, hint_area] =
        Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(area);
    let offset = state.detail_scroll.min(total - text_area.height);
    let below = total - offset - text_area.height;
    frame.render_widget(
        Paragraph::new(lines)
            .style(style)
            .wrap(Wrap { trim: false })
            .scroll((offset, 0)),
        text_area,
    );
    frame.render_widget(
        Paragraph::new(format!(
            "▲ {offset} above · ▼ {below} below · PgUp/PgDn scroll"
        ))
        .style(Style::default().fg(theme.dim_text)),
        hint_area,
    );
}

/// Rows the lines take once wrapped to `width`.
fn wrapped_height(lines: Vec<Line<'static>>, width: u16) -> u16 {
    let wrapped = Paragraph::new(lines).wrap(Wrap { trim: false });
    u16::try_from(wrapped.line_count(width)).unwrap_or(u16::MAX)
}

/// Full wording for the platform under the cursor, one fact per line.
fn detail_lines(state: &PickerState) -> Vec<Line<'static>> {
    let rows = state.visible();
    let Some(entry) = rows
        .get(state.cursor)
        .and_then(|pos| state.entries.get(*pos))
    else {
        return vec![Line::from(
            "No platform matches the filter. Press Esc to clear it.",
        )];
    };
    let platform = &entry.platform;
    let login_status = state.login_status.get(&platform.name).copied();
    let mut lines = vec![
        labelled("Selected platform", super::format_platform_label(platform)),
        labelled(
            "What it is",
            format!(
                "a harness whose MCP settings canopy writes to {}",
                platform.config_path
            ),
        ),
        labelled("Installed", installed_detail(entry.status).to_string()),
        labelled("Free tier", free_tier_detail(platform)),
        labelled("Sign in", sign_in_detail(platform, login_status)),
    ];
    lines.extend(install_lines(state, entry));
    lines.push(labelled(
        "Docs",
        platform
            .docs_url
            .clone()
            .unwrap_or_else(|| "no documentation link recorded".to_string()),
    ));
    lines.push(labelled("Keys here", keys_line(state, entry, login_status)));
    lines
}

/// Free-tier fact in full words: yes or no with the date it was checked,
/// or a plain statement that nothing is recorded yet.
fn free_tier_detail(platform: &Platform) -> String {
    match free_tier_value(platform) {
        "yes" | "no" => {
            let value = free_tier_value(platform);
            match platform.free_tier_checked_at.as_deref() {
                Some(date) => format!("{value} (checked {date})"),
                None => format!("{value} (the registry has no check date)"),
            }
        }
        _ => "not recorded yet; the registry has no free-tier fact for this platform".to_string(),
    }
}

/// One labelled fact on its own line.
fn labelled(label: &str, value: String) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            format!("{label}: "),
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Span::raw(value),
    ])
}

/// Installed state in full words.
fn installed_detail(status: HarnessInstallStatus) -> &'static str {
    match status {
        HarnessInstallStatus::Installed => "installed and answers its identity check",
        HarnessInstallStatus::InstalledNotResponding => {
            "installed, but it does not answer its identity check"
        }
        HarnessInstallStatus::NotInstalled => "not installed on this machine",
    }
}

/// Sign-in state in full words, with the command to use when there is one.
fn sign_in_detail(platform: &Platform, status: Option<LoginStatus>) -> String {
    let Some(command) = platform.login_command.as_deref() else {
        return "no sign-in command recorded; see the documentation".to_string();
    };
    let state = match status {
        Some(LoginStatus::Authenticated) => "signed in",
        Some(LoginStatus::NotAuthenticated) => "not signed in yet",
        Some(LoginStatus::NotVerifiable | LoginStatus::NoCommand) => {
            "canopy cannot check this from here"
        }
        Some(LoginStatus::Unknown) | None => "not checked yet",
    };
    format!("{state} (command: {command})")
}

/// Install guidance: the hint the row shows, the command when one is
/// ready, and any note left by an install attempt.
fn install_lines(state: &PickerState, entry: &HarnessEntry) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if entry.status == HarnessInstallStatus::NotInstalled {
        let home = dirs::home_dir();
        let hint = format_row_install_hint(entry, home.as_deref())
            .unwrap_or_else(|| "install: not available".to_string());
        lines.push(labelled("Install", hint));
        if let InstallAvail::Ready(cmd) = select_install_command(&entry.platform) {
            lines.push(labelled("Install command", cmd.command));
        }
    } else {
        lines.push(labelled("Install", "already installed".to_string()));
    }
    // Notes from install and sign-in attempts both land here, for any state.
    if let Some(note) = state.install_notes.get(&entry.platform.name) {
        lines.push(labelled("Last attempt", note.clone()));
    }
    lines
}

/// Keys that apply to this platform right now.
fn keys_line(state: &PickerState, entry: &HarnessEntry, status: Option<LoginStatus>) -> String {
    let mut keys = vec!["↑↓ move"];
    if entry.status == HarnessInstallStatus::NotInstalled {
        keys.push("i install");
    } else {
        keys.push("Space toggle");
        if entry.platform.login_command.is_some() {
            keys.push(if status == Some(LoginStatus::NotAuthenticated) {
                "r retry sign-in"
            } else {
                "l login"
            });
        }
    }
    keys.push("f free-first");
    keys.push("/ filter");
    if state.filtering {
        keys.push("Esc clears");
    }
    keys.join("  ")
}
