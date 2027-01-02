//! Right panel rendering — PTY output, brain automaton, banner, background_agent/watcher details, log.

use chrono::{Local, TimeZone};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Color;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Wrap};
use ratatui::Frame;

use super::theme::Theme;
use super::{truncate_str, truncate_str_keep_tail, STATUS_RUNNING};
use crate::tui::agent::ScreenSnapshot;
use crate::tui::app::types::{AgentEntry, App, Focus, ProjectTab, SidebarLayer};

mod log_panel;
pub(crate) use log_panel::panel_background_focus;
use log_panel::*;
mod project_tabs;
use project_tabs::*;
mod rag_view;
use rag_view::*;
mod playground;
use playground::*;
mod activity_sections;
mod crews;
mod graph_bar;
pub(crate) mod graph_cards;
mod subagent_cards;

pub mod background_agent;
pub mod details;
mod graph_live;
pub mod home;
pub mod log_fallback;
mod remote_window;
pub mod sync;
pub mod vt100;
use remote_window::draw_remote_held;
pub mod warp;

pub(crate) use background_agent::draw_background_agent_panel;
pub use details::draw_agent_details;
use graph_live::draw_graph_live_view;
pub(crate) use home::draw_brians_brain;
pub use log_fallback::draw_log_text;
pub(crate) use sync::draw_panel_face;
use vt100::render_vt_screen;
#[allow(unused_imports)]
pub use warp::compact_cwd;
pub use warp::{draw_warp_input_box, render_command_chips};

use home::draw_canopy_banner_animation;
use vt100::render_indicators;

fn render_panel_block<'a>(
    frame: &mut Frame,
    area: Rect,
    border_color: Color,
    title: Option<Span<'a>>,
    theme: &Theme,
) -> Rect {
    let mut block = Block::default()
        .borders(super::borders_for(theme))
        .border_style(Style::default().fg(border_color));

    if let Some(title) = title {
        block = block.title(title);
    }

    let inner = block.inner(area);
    frame.render_widget(block, area);
    inner
}

fn render_wrapped_paragraph<'a>(frame: &mut Frame, area: Rect, lines: Vec<Line<'a>>) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

fn format_unix_timestamp(timestamp: i64, fmt: &str) -> String {
    match Local.timestamp_opt(timestamp, 0).single() {
        Some(datetime) => datetime.format(fmt).to_string(),
        None => timestamp.to_string(),
    }
}

fn project_metadata_matches(
    metadata: Option<&str>,
    project: &crate::domain::project::Project,
) -> bool {
    let Some(metadata) = metadata else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(metadata) else {
        return false;
    };
    value.get("workdir").and_then(serde_json::Value::as_str) == Some(project.path.as_str())
}

fn recent_project_session_summaries(
    app: &App,
    project: &crate::domain::project::Project,
    limit: usize,
) -> Vec<(String, String)> {
    let Ok(nodes) = app
        .db
        .search_operational_sessions(&project.path, limit.saturating_mul(4))
    else {
        return Vec::new();
    };

    nodes
        .into_iter()
        .filter(|node| {
            node.project_hash.as_deref() == Some(project.hash.as_str())
                || project_metadata_matches(node.metadata.as_deref(), project)
        })
        .take(limit)
        .map(|node| {
            let summary = if node.body.trim().is_empty() {
                "No summary captured yet.".to_string()
            } else {
                truncate_str(node.body.trim(), 96)
            };
            (node.title, summary)
        })
        .collect()
}

fn set_cursor_from_snapshot(frame: &mut Frame, area: Rect, snap: &ScreenSnapshot) {
    if snap.scrolled || area.width == 0 || area.height == 0 {
        return;
    }

    let cx = area.x + snap.cursor_col.min(area.width.saturating_sub(1));
    let cy = area.y + snap.cursor_row.min(area.height.saturating_sub(1));
    frame.set_cursor_position((cx, cy));
}

fn render_snapshot(
    frame: &mut Frame,
    area: Rect,
    snap: &ScreenSnapshot,
    app: &App,
    _mask_cursor_line: bool,
    show_cursor: bool,
    selection: Option<vt100::PaneSelection>,
) {
    render_vt_screen(frame, area, snap, selection);
    if show_cursor {
        set_cursor_from_snapshot(frame, area, snap);
    }
    render_indicators(frame, area, snap, app);
}

/// The active mouse selection, if it belongs to the pane's agent.
fn pane_selection(app: &App, is_terminal: bool, idx: usize) -> Option<vt100::PaneSelection> {
    let sel = app.terminal_selection?;
    (sel.agent == (is_terminal, idx)).then(|| sel.normalized())
}

/// Splits the terminal-warp panel into the PTY output area and the input
/// box directly below it, with no gap. `input_text` is the current buffer
/// contents (used to size the input box for wrapped/multiline content); `cwd`
/// is the working directory the prompt shows.
fn split_warp_areas(area: Rect, input_text: &str, cwd: &str) -> (Rect, Rect) {
    let input_height = warp::box_height(input_text, area.width, cwd);
    let chunks =
        Layout::vertical([Constraint::Min(0), Constraint::Length(input_height)]).split(area);
    (chunks[0], chunks[1])
}

fn warp_input_text(app: &App, idx: usize) -> String {
    app.terminal_agents
        .get(idx)
        .map(|agent| {
            if agent.is_sensitive_input_active() {
                String::new()
            } else {
                agent
                    .input_buffer
                    .lock()
                    .map(|b| b.clone())
                    .unwrap_or_default()
            }
        })
        .unwrap_or_default()
}

fn labeled_value_line<'a>(label: &'static str, value: Span<'a>, theme: &Theme) -> Line<'a> {
    Line::from(vec![
        Span::styled(label, Style::default().fg(theme.dim_text)),
        value,
    ])
}

fn selected_row_style(selected: bool, theme: &Theme) -> (Style, &'static str) {
    if selected {
        (Style::default().bg(theme.selected_bg), "›")
    } else {
        (Style::default(), " ")
    }
}

fn selected_agent_accent(app: &App, theme: &Theme) -> Option<Color> {
    let selected = app.selected_agent()?;
    match selected {
        AgentEntry::Interactive(idx) => app
            .interactive_agents
            .get(*idx)
            .map(|agent| agent.accent_color),
        AgentEntry::Terminal(idx) => app
            .terminal_agents
            .get(*idx)
            .map(|agent| agent.accent_color),
        _ => Some(theme.header_color),
    }
}

/// Resolves (border color, label color) for the log panel given the current
/// focus and the selected agent's accent (if any). Pure so it's testable
/// without constructing a full `App`.
fn panel_focus_colors(focus: Focus, agent_accent: Option<Color>, theme: &Theme) -> (Color, Color) {
    let accent = agent_accent.unwrap_or(theme.border_color);
    match focus {
        // Full-border accent for real focus.
        Focus::Agent => (accent, accent),
        // Preview is quieter: normal border, accent only on the label.
        Focus::Preview => (theme.border_color, accent),
        _ => (theme.border_color, theme.border_color),
    }
}

fn log_panel_border_color(app: &App, theme: &Theme) -> Color {
    panel_focus_colors(
        panel_background_focus(app),
        selected_agent_accent(app, theme),
        theme,
    )
    .0
}

fn panel_mode_label_color(app: &App, theme: &Theme) -> Color {
    panel_focus_colors(
        panel_background_focus(app),
        selected_agent_accent(app, theme),
        theme,
    )
    .1
}

fn panel_mode_label(app: &App) -> Option<&'static str> {
    match panel_background_focus(app) {
        Focus::Preview => Some(" Preview "),
        Focus::Agent => Some(" Focus "),
        _ => None,
    }
}

fn graph_live_mode_label(app: &App) -> Option<&'static str> {
    if app.sidebar_layer == SidebarLayer::Automation
        && app.automation_kind == crate::tui::app::AutomationKind::Graph
        && app.graph_live_state.is_some()
    {
        if app.graph_live_follow {
            Some(" Auto-follow ")
        } else {
            Some(" Manual ")
        }
    } else {
        None
    }
}

const PILL_MARGIN: u16 = 1;

/// Right-aligned area for the Focus pill on the panel's first row, or `None`
/// when the pill would overlap the `reserved` leading columns (session name)
/// or does not fit at all. The pill is dropped, never the name.
fn focus_pill_area(inner: Rect, reserved: u16, pill_width: u16) -> Option<Rect> {
    if inner.width == 0 || pill_width == 0 {
        return None;
    }
    let right_edge = inner.right().saturating_sub(PILL_MARGIN);
    let x = right_edge.checked_sub(pill_width)?;
    let left_limit = inner
        .x
        .saturating_add(1)
        .saturating_add(reserved)
        .saturating_add(PILL_MARGIN);
    (x >= left_limit).then(|| Rect::new(x, inner.y, pill_width, 1))
}

/// Width of the first-row text the pill must not cover: the graph name (plus
/// its status icon) in graph live mode, else the selected session id (plus
/// its leading space in the title).
fn first_row_reserved_width(app: &App) -> u16 {
    let name_len = if graph_live_mode_label(app).is_some() {
        app.graph_live_state
            .as_ref()
            .map_or(0, |state| state.graph_name.chars().count())
    } else {
        app.selected_id().chars().count()
    };
    u16::try_from(name_len)
        .unwrap_or(u16::MAX)
        .saturating_add(2)
}

fn render_focus_indicator(
    frame: &mut Frame,
    area: Rect,
    inner: Rect,
    app: &App,
    theme: &Theme,
    label: Option<&str>,
) {
    if theme.show_borders || area.width == 0 || area.height == 0 {
        return;
    }

    let rail_color = match panel_background_focus(app) {
        Focus::Agent => theme.header_color,
        Focus::Preview => theme.dim_text,
        _ => return,
    };
    let rail = Rect::new(area.x, area.y, 1, area.height);
    frame.render_widget(
        Paragraph::new("█".repeat(rail.height as usize))
            .style(Style::default().fg(rail_color).bg(rail_color)),
        rail,
    );

    let Some(label) = label else { return };
    let text = label.trim();
    if text.is_empty() || inner.height == 0 {
        return;
    }
    let pill_width = u16::try_from(text.chars().count())
        .unwrap_or(u16::MAX)
        .saturating_add(2);
    let Some(pill_area) = focus_pill_area(inner, first_row_reserved_width(app), pill_width) else {
        return;
    };
    let pill = Span::styled(
        format!(" {text} "),
        Style::default()
            .fg(theme.accent_fg)
            .bg(theme.header_color)
            .add_modifier(Modifier::BOLD),
    );
    frame.render_widget(Paragraph::new(Line::from(pill)), pill_area);
}

fn show_home_fallback(app: &App) -> bool {
    app.agents.is_empty()
        && app.projects.is_empty()
        && !matches!(
            app.focus,
            Focus::NewAgentDialog
                | Focus::LaunchpadDialog
                | Focus::ContextTransfer
                | Focus::RagTransfer
                | Focus::PromptTemplateDialog
                | Focus::GraphEditorDialog
                | Focus::GraphFormDialog
                | Focus::ProjectRelationDialog
        )
}

fn draw_home_panel(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    app.home_brain_rect = Some(area);
    if let Some(brain) = app.home_brain.as_ref() {
        draw_brians_brain(frame, area, brain, theme.panel_bg);
    }
    draw_canopy_banner_animation(frame, area, app);
    if matches!(
        crate::tui::hints::active_hint(app),
        Some(hint) if hint.anchor == crate::tui::hints::HintAnchor::HomeBanner
    ) {
        let total = crate::shared::banner::BANNER
            .trim_matches('\n')
            .lines()
            .count() as u16;
        let top_pad = if area.height > total {
            (area.height - total) / 2
        } else {
            0
        };
        let y = area.y + top_pad + total + 1;
        if y < area.y + area.height && area.width >= 3 {
            let x = area.x + area.width / 2 - 1;
            crate::tui::ui::hint_overlay::draw_marker(frame, app, theme, Rect::new(x, y, 3, 1));
        }
    }
}

/// Renders a corrupt agent row's detail panel: id and parse error, no
/// attempt to interpret the malformed data.
fn draw_corrupt_agent_panel(
    frame: &mut Frame,
    area: Rect,
    corrupt: &crate::domain::models::CorruptAgent,
) {
    let text = format!(
        "{} [corrupt config]\n\nThis agent's trigger_config failed to parse and has been \
         quarantined (disabled). It was not modified or reinterpreted.\n\nError: {}\n\nPress 'd' \
         to delete this row.",
        corrupt.id, corrupt.error
    );
    let paragraph = ratatui::widgets::Paragraph::new(text)
        .style(ratatui::style::Style::default().fg(ratatui::style::Color::Red))
        .wrap(ratatui::widgets::Wrap { trim: false });
    frame.render_widget(paragraph, area);
}

pub(super) fn draw_log_panel(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    app.quick_tab_click_map.clear();
    app.warp_input_rect = None;
    draw_log_panel_inner(frame, area, app, theme);
    if app.quick_tab_click_map.is_empty() {
        app.quick_tab_hover = None;
    }
}

fn draw_log_panel_inner(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let border_color = log_panel_border_color(app, theme);
    let label_color = panel_mode_label_color(app, theme);
    let graph_title = graph_live_mode_label(app);
    let indicator_label = graph_title.or_else(|| panel_mode_label(app));
    let title = if theme.show_borders {
        match (graph_title, panel_mode_label(app)) {
            (Some(lt), _) => Some(Span::styled(
                lt,
                Style::default()
                    .fg(label_color)
                    .add_modifier(Modifier::BOLD),
            )),
            (None, Some(bt)) => Some(Span::styled(
                bt,
                Style::default()
                    .fg(label_color)
                    .add_modifier(Modifier::BOLD),
            )),
            (None, None) => None,
        }
    } else {
        None
    };
    let inner = render_panel_block(frame, area, border_color, title, theme);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    app.last_panel_inner = (inner.width, inner.height);
    app.last_panel_x = inner.x;
    app.last_panel_y = inner.y;

    app.home_brain_rect = None;
    if show_home_fallback(app) {
        draw_home_panel(frame, inner, app, theme);
        render_focus_indicator(frame, area, inner, app, theme, indicator_label);
        return;
    }

    if draw_log_panel_focus(frame, inner, app, theme) {
        render_focus_indicator(frame, area, inner, app, theme, indicator_label);
        return;
    }

    draw_log_text(frame, area, inner, app);
    render_focus_indicator(frame, area, inner, app, theme, indicator_label);
}

#[cfg(test)]
mod remote_window_tests;
#[cfg(test)]
mod tests;
