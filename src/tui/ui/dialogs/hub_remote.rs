//! The hub's Remote tab — GitHub sign-in, the relay switch, relay status,
//! pairing and the device list — plus the pairing-code overlay.
//!
//! The four fixed rows render first, then a `Devices (n)` header and one row
//! per paired device; the selected row carries the `▸` marker on
//! `selected_bg` like the Shelf tab. The overlay shows the last fetched
//! code with its link, QR and countdown.

use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};
use ratatui::Frame;

use crate::tui::app::hub_remote::{remote_rows, LoginFlow, RemoteRow};
use crate::tui::app::hub_remote_trust::TrustField;
use crate::tui::app::types::App;
use crate::tui::ui::theme::Theme;

/// Fixed rows before the devices header.
const FIXED_ROWS: usize = 4;

pub(super) fn draw_remote_tab(frame: &mut Frame, app: &App, theme: &Theme, area: Rect) {
    let remote = &app.hub.remote;
    let foot_rows = usize::from(remote.revoke_confirm.is_some())
        + usize::from(remote.trust_remove_confirm.is_some())
        + usize::from(remote.message.is_some());
    let [main_area, foot_area] =
        Layout::vertical([Constraint::Min(0), Constraint::Length(foot_rows as u16)]).areas(area);

    let width = main_area.width as usize;
    let mut lines: Vec<Line> = Vec::new();
    for (index, row) in remote_rows(&remote.view)
        .iter()
        .enumerate()
        .take(FIXED_ROWS)
    {
        lines.push(remote_row_line(
            app,
            theme,
            *row,
            remote.row_idx == index,
            width,
        ));
    }
    lines.push(devices_header_line(app, theme, width));
    lines.extend(device_lines(app, theme, main_area, width));
    lines.push(trusted_header_line(app, theme, width));
    lines.extend(trusted_lines(app, theme, width));

    frame.render_widget(Paragraph::new(lines), main_area);

    let mut foot_y = foot_area.y;
    if let Some(device_id) = &remote.revoke_confirm {
        draw_revoke_confirm(
            frame,
            app,
            theme,
            Rect::new(foot_area.x, foot_y, foot_area.width, 1),
            device_id,
        );
        foot_y += 1;
    }
    if let Some(login) = &remote.trust_remove_confirm {
        draw_trust_remove_confirm(
            frame,
            theme,
            Rect::new(foot_area.x, foot_y, foot_area.width, 1),
            login,
        );
        foot_y += 1;
    }
    if let Some(message) = &remote.message {
        let style = if message.is_error {
            Style::default().fg(theme.error)
        } else {
            Style::default().fg(theme.success)
        };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!(" {}", truncate(&message.text, width)),
                style,
            ))),
            Rect::new(foot_area.x, foot_y, foot_area.width, 1),
        );
    }
}

/// The visible device rows, scrolled so the selected device shows.
fn device_lines(app: &App, theme: &Theme, main_area: Rect, width: usize) -> Vec<Line<'static>> {
    let remote = &app.hub.remote;
    let count = remote.view.devices.len();
    if count == 0 {
        return Vec::new();
    }
    let visible = (main_area.height as usize).saturating_sub(FIXED_ROWS + 1);
    let selected = remote.row_idx.saturating_sub(FIXED_ROWS).min(count - 1);
    let start = crate::tui::selection::clamp_scroll(selected, 0, count, visible.max(1));
    let end = (start + visible.max(1)).min(count);
    remote.view.devices[start..end]
        .iter()
        .enumerate()
        .map(|(offset, device)| {
            device_line(
                device,
                theme,
                remote.row_idx == FIXED_ROWS + start + offset,
                width,
            )
        })
        .collect()
}

/// One fixed row: the `▸` marker, a padded label and its value.
fn remote_row_line(
    app: &App,
    theme: &Theme,
    row: RemoteRow,
    selected: bool,
    width: usize,
) -> Line<'static> {
    let (label, value, dimmed) = remote_row_text(app, row);
    let mut spans = vec![Span::styled(
        if selected { "▸" } else { " " },
        marker_style(theme, selected),
    )];
    let label_style = if selected {
        // The pill pair (`accent_fg` on `header_color`): ink on the
        // accent; the row's `selected_bg` raise covers the rest of the
        // line, so the label never sits dark on dark.
        Style::default()
            .fg(theme.accent_fg)
            .bg(theme.header_color)
            .add_modifier(Modifier::BOLD)
    } else if dimmed {
        Style::default().fg(theme.dim_text)
    } else {
        Style::default().fg(theme.text_primary)
    };
    let value_style = if dimmed {
        Style::default().fg(theme.dim_text)
    } else {
        Style::default().fg(theme.text_primary)
    };
    let mut rest = width.saturating_sub(1);
    let head = truncate(&format!(" {label:<14} "), rest);
    rest -= head.chars().count();
    spans.push(Span::styled(head, label_style));
    spans.push(Span::styled(truncate(&value, rest), value_style));
    let line = Line::from(spans);
    if selected {
        line.style(Style::default().bg(theme.selected_bg))
    } else {
        line
    }
}

fn marker_style(theme: &Theme, selected: bool) -> Style {
    if selected {
        Style::default()
            .fg(theme.header_color)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.dim_text)
    }
}

/// The label, value and dim flag of one fixed row.
fn remote_row_text(app: &App, row: RemoteRow) -> (&'static str, String, bool) {
    let remote = &app.hub.remote;
    let view = &remote.view;
    match row {
        RemoteRow::GitHub => ("GitHub", github_value(remote), false),
        RemoteRow::Control => {
            let value = if view.enabled { "on" } else { "off" }.to_string();
            ("Remote control", value, !view.signed_in)
        }
        RemoteRow::Relay => ("Relay", view.relay.clone(), false),
        RemoteRow::Pair => ("Pair a device", "Enter for a new code".to_string(), false),
        // Device and trusted rows render through their own line builders;
        // this match only feeds the four fixed rows above.
        RemoteRow::Device(_) | RemoteRow::Trusted(_) => ("", String::new(), false),
    }
}

/// The GitHub row's value: the login, the waiting code and URL, or the
/// signed-out prompt.
fn github_value(remote: &crate::tui::app::hub_remote::RemoteState) -> String {
    match &remote.login {
        LoginFlow::Waiting {
            code: Some(code), ..
        } => {
            // Compact: the code and the URL must both fit the 80-column hub.
            format!("{} @ https://github.com/login/device", code.user_code)
        }
        LoginFlow::Waiting { code: None, .. } => "waiting for GitHub…".to_string(),
        LoginFlow::Idle => match &remote.view.login {
            Some(login) => format!("signed in as {login}"),
            None => "not signed in — Enter to sign in".to_string(),
        },
    }
}

fn devices_header_line(app: &App, theme: &Theme, width: usize) -> Line<'static> {
    let count = app.hub.remote.view.devices.len();
    Line::from(Span::styled(
        truncate(&format!("  Devices ({count})"), width),
        Style::default()
            .fg(theme.header_color)
            .add_modifier(Modifier::BOLD),
    ))
}

/// One `label  id  paired …  last seen …  live` device row.
fn device_line(
    device: &crate::remote::panel::DeviceView,
    theme: &Theme,
    selected: bool,
    width: usize,
) -> Line<'static> {
    let mut spans = vec![Span::styled(
        if selected { "▸" } else { " " },
        marker_style(theme, selected),
    )];
    let name_style = if selected {
        // The pill pair (`accent_fg` on `header_color`): ink on the
        // accent; the row's `selected_bg` raise covers the rest of the
        // line, so the name never sits dark on dark.
        Style::default()
            .fg(theme.accent_fg)
            .bg(theme.header_color)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.text_primary)
    };
    let dim = Style::default().fg(theme.dim_text);
    let mut rest = width.saturating_sub(1);
    let mut push = |text: String, style: Style| {
        if rest == 0 {
            return;
        }
        let text = truncate(&text, rest);
        rest -= text.chars().count();
        spans.push(Span::styled(text, style));
    };
    push(" ".to_string(), Style::default());
    push(device.label.clone(), name_style);
    push("  ".to_string(), Style::default());
    push(device.id.clone(), dim);
    push("  paired ".to_string(), Style::default());
    // An old daemon's status JSON has no `paired_at` (serde default `""`):
    // `?` keeps the row aligned instead of a blank gap.
    push(
        if device.paired_at.is_empty() {
            "?".to_string()
        } else {
            super::hub_shelf::shelf_time(&device.paired_at)
        },
        dim,
    );
    push("  last seen ".to_string(), Style::default());
    push(
        device
            .last_seen
            .as_deref()
            .map(super::hub_shelf::shelf_time)
            .unwrap_or_else(|| "never".to_string()),
        dim,
    );
    if device.live {
        // A single space: the paired time widened the row past 80 columns,
        // and this one cell keeps the `live` badge visible there.
        push(" ".to_string(), Style::default());
        push("live".to_string(), Style::default().fg(theme.success));
    }
    let line = Line::from(spans);
    if selected {
        line.style(Style::default().bg(theme.selected_bg))
    } else {
        line
    }
}

fn trusted_header_line(app: &App, theme: &Theme, width: usize) -> Line<'static> {
    let count = app.hub.remote.view.trusted.len();
    Line::from(Span::styled(
        truncate(&format!("  Trusted ({count})"), width),
        Style::default()
            .fg(theme.header_color)
            .add_modifier(Modifier::BOLD),
    ))
}

/// Every trusted row, unscrollable: trust lists stay short, and the device
/// list above owns the scroll math.
fn trusted_lines(app: &App, theme: &Theme, width: usize) -> Vec<Line<'static>> {
    let remote = &app.hub.remote;
    let base = FIXED_ROWS + remote.view.devices.len();
    remote
        .view
        .trusted
        .iter()
        .enumerate()
        .map(|(index, profile)| trusted_line(profile, theme, remote.row_idx == base + index, width))
        .collect()
}

/// One `login  all sessions|name, …` trusted row.
pub(crate) fn trusted_line(
    profile: &crate::remote::panel::TrustedView,
    theme: &Theme,
    selected: bool,
    width: usize,
) -> Line<'static> {
    let mut spans = vec![Span::styled(
        if selected { "▸" } else { " " },
        marker_style(theme, selected),
    )];
    let name_style = if selected {
        // The pill pair (`accent_fg` on `header_color`): ink on the
        // accent; the row's `selected_bg` raise covers the rest of the
        // line, so the name never sits dark on dark.
        Style::default()
            .fg(theme.accent_fg)
            .bg(theme.header_color)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.text_primary)
    };
    let dim = Style::default().fg(theme.dim_text);
    let mut rest = width.saturating_sub(1);
    let mut push = |text: String, style: Style| {
        if rest == 0 {
            return;
        }
        let text = truncate(&text, rest);
        rest -= text.chars().count();
        spans.push(Span::styled(text, style));
    };
    push(" ".to_string(), Style::default());
    push(profile.login.clone(), name_style);
    push("  ".to_string(), Style::default());
    push(
        if profile.connected {
            "connected"
        } else {
            "offline"
        }
        .to_string(),
        dim,
    );
    push("  ".to_string(), Style::default());
    let grant = grant_text(profile);
    let grant_style = if profile.sessions.is_empty() && !profile.all_sessions {
        dim
    } else {
        Style::default()
    };
    push(grant, grant_style);
    if profile.upload {
        push(" · upload".to_string(), dim);
    }
    let line = Line::from(spans);
    if selected {
        line.style(Style::default().bg(theme.selected_bg))
    } else {
        line
    }
}

/// The grant part of a trusted row: `all sessions (write)` or
/// `all sessions (view)`, the named sessions as `name:w` / `name:v`, or
/// `no sessions`.
fn grant_text(profile: &crate::remote::panel::TrustedView) -> String {
    if profile.all_sessions {
        let mode = if profile.write_all { "write" } else { "view" };
        return format!("all sessions ({mode})");
    }
    if profile.sessions.is_empty() {
        return "no sessions".to_string();
    }
    profile
        .session_permissions
        .iter()
        .map(|(name, write)| format!("{name}:{}", if *write { "w" } else { "v" }))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The trust-remove confirmation pinned above the message line.
fn draw_trust_remove_confirm(frame: &mut Frame, theme: &Theme, area: Rect, login: &str) {
    let text = format!("Forget {login} and kick its guests?  y = confirm  n = cancel");
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            truncate(&text, area.width as usize),
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        ))),
        area,
    );
}

/// The revoke confirmation pinned above the message line.
fn draw_revoke_confirm(frame: &mut Frame, app: &App, theme: &Theme, area: Rect, device_id: &str) {
    let label = app
        .hub
        .remote
        .view
        .devices
        .iter()
        .find(|device| device.id == device_id)
        .map(|device| device.label.as_str())
        .unwrap_or(device_id);
    let text = format!("Revoke {label}?  y = confirm  n = cancel");
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            truncate(&text, area.width as usize),
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        ))),
        area,
    );
}

/// The pairing overlay: code, link, QR, countdown and the Esc hint,
/// centered on the frame over the hub. A refusal shows its fix text
/// instead of a code.
pub(super) fn draw_pair_overlay(frame: &mut Frame, app: &mut App, theme: &Theme) {
    let remote = &app.hub.remote;
    if !remote.pair_open {
        return;
    }
    if let Some(error) = remote.pair_error.as_deref() {
        draw_pair_refusal(frame, theme, error);
        return;
    }
    let Some(pair) = remote.pair.as_ref() else {
        return;
    };
    let qr_lines: Vec<&str> = pair.qr.lines().collect();
    let code_line = format!("Pairing code: {}", pair.code);
    let countdown = pair_countdown(pair.expires_at, chrono::Utc::now().timestamp());
    let content_width = code_line
        .chars()
        .count()
        .max(pair.link.chars().count())
        .max(qr_width(&qr_lines))
        .max(countdown.chars().count());
    let frame_area = frame.area();
    let width = ((content_width + 4) as u16).min(frame_area.width.saturating_sub(2));
    let height = (qr_lines.len() as u16 + 6).min(frame_area.height);
    if width < 10 || height < 8 {
        return;
    }
    let area = centered_box(width, height, frame_area);
    frame.render_widget(Clear, area);
    let block = Block::default()
        .title(" Pair a device ")
        .borders(crate::tui::ui::dialog_borders_for(theme))
        .border_style(Style::default().fg(theme.header_color))
        .style(Style::default().bg(theme.dialog_bg));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(qr_lines.len() as u16),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(inner);
    let inner_width = inner.width as usize;
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            truncate(&code_line, inner_width),
            // The pill pair (`accent_fg` on `header_color`): the code is
            // ink on the accent, never dark on the overlay's `dialog_bg`.
            Style::default()
                .fg(theme.accent_fg)
                .bg(theme.header_color)
                .add_modifier(Modifier::BOLD),
        )))
        .alignment(Alignment::Center),
        rows[0],
    );
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            truncate(&pair.link, inner_width),
            Style::default().fg(theme.text_primary),
        )))
        .alignment(Alignment::Center),
        rows[1],
    );
    let spanish = crate::tui::announcement_panel::system_language_is_spanish();
    app.link_targets.register(rows[0], &pair.code);
    app.link_targets.register(rows[1], &pair.link);
    app.link_targets.draw_mark(frame, rows[0], spanish);
    app.link_targets.draw_mark(frame, rows[1], spanish);
    let qr: Vec<Line> = qr_lines
        .iter()
        .map(|line| {
            Line::from(Span::styled(
                line.to_string(),
                Style::default().fg(theme.text_primary),
            ))
        })
        .collect();
    frame.render_widget(Paragraph::new(qr).alignment(Alignment::Center), rows[2]);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            truncate(&countdown, inner_width),
            Style::default().fg(theme.dim_text),
        )))
        .alignment(Alignment::Center),
        rows[3],
    );
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "Esc hide — the code stays valid",
            Style::default().fg(theme.dim_text),
        )))
        .alignment(Alignment::Center),
        rows[4],
    );
}

/// The pairing refusal: why no code was minted and how to fix it, with
/// the Esc hint, centered on the frame over the hub. The fix text wraps
/// instead of truncating, so the longest refusal (the relay one) keeps its
/// `canopy remote status` pointer visible on an 80-column terminal.
fn draw_pair_refusal(frame: &mut Frame, theme: &Theme, error: &str) {
    use ratatui::widgets::Wrap;
    let hint = "Esc hide";
    let frame_area = frame.area();
    let width = ((error.chars().count().max(hint.chars().count()) + 4) as u16)
        .min(frame_area.width.saturating_sub(2));
    if width < 10 {
        return;
    }
    // Two border columns flank the text; wrap to what remains.
    let wrap_width = width.saturating_sub(4).max(8) as usize;
    let lines = wrap_refusal(error, wrap_width);
    // Wrapped lines, the hint row, and the top/bottom borders.
    let height = (lines.len() as u16 + 1 + 2).min(frame_area.height);
    if height < 4 {
        return;
    }
    let area = centered_box(width, height, frame_area);
    frame.render_widget(Clear, area);
    let block = Block::default()
        .title(" Pair a device ")
        .borders(crate::tui::ui::dialog_borders_for(theme))
        .border_style(Style::default().fg(theme.header_color))
        .style(Style::default().bg(theme.dialog_bg));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut constraints = vec![Constraint::Length(1); lines.len() + 1];
    // The rows the frame can actually show (a short frame clips the tail).
    constraints.truncate(inner.height as usize);
    if constraints.is_empty() {
        return;
    }
    let rows = Layout::vertical(constraints).split(inner);
    for (line, row) in lines.iter().zip(rows.iter()) {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                line.clone(),
                Style::default().fg(theme.error),
            )))
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: true }),
            *row,
        );
    }
    if let Some(hint_row) = rows.get(lines.len()) {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                hint,
                Style::default().fg(theme.dim_text),
            )))
            .alignment(Alignment::Center),
            *hint_row,
        );
    }
}

/// Greedy word-wrap for the refusal overlay: fill each row without breaking
/// words, splitting only a word longer than the row itself.
fn wrap_refusal(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for word in text.split(' ') {
        if word.chars().count() > width {
            if !current.is_empty() {
                lines.push(std::mem::take(&mut current));
            }
            // `cut` is a char-boundary prefix of `rest`, so its byte length
            // is the split point.
            let mut rest = word;
            while rest.chars().count() > width {
                let cut: String = rest.chars().take(width).collect();
                let taken = cut.len();
                lines.push(cut);
                rest = &rest[taken..];
            }
            current = rest.to_string();
            continue;
        }
        let extra = if current.is_empty() { 0 } else { 1 } + word.chars().count();
        if current.chars().count() + extra > width {
            lines.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    if !current.is_empty() {
        lines.push(std::mem::take(&mut current));
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// The trust overlay: username, comma-separated sessions, the
/// all-sessions toggle and the key hints, centered on the frame.
pub(super) fn draw_trust_overlay(frame: &mut Frame, app: &App, theme: &Theme) {
    let form = &app.hub.remote.trust;
    if !form.open {
        return;
    }
    let login = if form.login.is_empty() {
        "(username)".to_string()
    } else {
        form.login.clone()
    };
    let sessions = if form.sessions.is_empty() {
        "(comma, separated, names)".to_string()
    } else {
        form.sessions.clone()
    };
    let toggle = if form.all { "[x]" } else { "[ ]" };
    let upload_toggle = if form.upload { "[x]" } else { "[ ]" };
    let write_toggle = if form.write { "[x]" } else { "[ ]" };
    let write_sessions = if form.write_sessions.is_empty() {
        "(comma, separated, names)".to_string()
    } else {
        form.write_sessions.clone()
    };
    let rows = [
        (TrustField::Login, "User", login),
        (TrustField::Sessions, "Sessions", sessions),
        (
            TrustField::All,
            "All sessions",
            format!("{toggle} (a toggles)"),
        ),
        (
            TrustField::Upload,
            "Upload",
            format!("{upload_toggle} (u toggles)"),
        ),
        (
            TrustField::Write,
            "Write",
            format!("{write_toggle} (w toggles)"),
        ),
        (TrustField::WriteSessions, "Write sessions", write_sessions),
    ];
    let content_width = rows
        .iter()
        .map(|(_, label, value)| label.len() + value.chars().count() + 3)
        .max()
        .unwrap_or(0)
        .max("Tab move · Enter save · Esc cancel".len());
    let frame_area = frame.area();
    let width = ((content_width + 4) as u16).min(frame_area.width.saturating_sub(2));
    let height = 9u16.min(frame_area.height);
    if width < 10 || height < 9 {
        return;
    }
    let area = centered_box(width, height, frame_area);
    frame.render_widget(Clear, area);
    let block = Block::default()
        .title(" Trust a GitHub profile ")
        .borders(crate::tui::ui::dialog_borders_for(theme))
        .border_style(Style::default().fg(theme.header_color))
        .style(Style::default().bg(theme.dialog_bg));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let layout = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(inner);
    let inner_width = inner.width as usize;
    for (index, (field, label, value)) in rows.iter().enumerate() {
        let focused = *field == form.focus;
        let style = if focused {
            Style::default()
                .fg(theme.accent_fg)
                .bg(theme.header_color)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.text_primary)
        };
        let text = format!("{label}: {value}");
        let line = Line::from(Span::styled(truncate(&text, inner_width), style));
        let line = if focused {
            line.style(Style::default().bg(theme.selected_bg))
        } else {
            line
        };
        frame.render_widget(Paragraph::new(line), layout[index]);
    }
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "Tab move · Enter save · Esc cancel",
            Style::default().fg(theme.dim_text),
        ))),
        layout[6],
    );
}

fn qr_width(lines: &[&str]) -> usize {
    lines
        .iter()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0)
}

/// A `width`×`height` box centered on `area` (absolute cells, unlike
/// `centered_rect`'s horizontal percentage).
pub(super) fn centered_box(width: u16, height: u16, area: Rect) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect::new(
        area.x + area.width.saturating_sub(width) / 2,
        area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    )
}

/// `Expires in M:SS`, or the expired hint.
fn pair_countdown(expires_at: i64, now: i64) -> String {
    let remaining = expires_at.saturating_sub(now);
    if remaining <= 0 {
        return "Expired — Enter on Pair a device for a new code".to_string();
    }
    format!("Expires in {}:{:02}", remaining / 60, remaining % 60)
}

fn truncate(text: &str, width: usize) -> String {
    crate::tui::ui::truncate_str(text, width)
}

#[cfg(test)]
#[path = "hub_remote_tests.rs"]
mod tests;
