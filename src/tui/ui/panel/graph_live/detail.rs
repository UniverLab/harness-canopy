//! Right-hand detail card, recovery summary line, and bottom event log
//! for the live graph view. Reads exclusively from `GraphLiveState`'s
//! `node_runs` and `GraphPath` — no second event store.

use chrono::Local;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use super::chrome::{run_status_span, waiting_for_text};
use super::draw::{format_duration, truncate_str_width};
use super::path::{condition_label, Collapsed, GraphPath};
use crate::domain::graphs::{GraphEdgeCondition, GraphNodeKind, GraphRunStatus};
use crate::tui::app::graph_live_state::{GraphLiveState, NodeRunInfo, NodeRunRecord};
use crate::tui::ui::theme::Theme;

/// Width reserved for the right detail card when the panel is wide enough
/// (`w >= 100`). Returns `None` below 100 columns.
pub(super) fn right_card_width(area_width: u16) -> Option<u16> {
    (area_width >= 100).then(|| (area_width / 3).clamp(32, 38))
}

/// Number of log rows to display at the bottom of the live graph view:
/// 5 at 40+ terminal rows, 3 at 24..40, and 0 below 24.
pub(super) fn log_row_count(area_height: u16) -> usize {
    if area_height >= 40 {
        5
    } else if area_height >= 24 {
        3
    } else {
        0
    }
}

/// Single `on error → <names>` line placed above the log when the graph has
/// one or more recovery nodes.
pub(super) fn recovery_line(
    path: &GraphPath,
    state: &GraphLiveState,
    width: usize,
    theme: &Theme,
) -> Option<Line<'static>> {
    if path.recovery_nodes.is_empty() || width == 0 {
        return None;
    }
    let names: Vec<String> = path
        .recovery_nodes
        .iter()
        .map(|key| display_name_for_key(state, key))
        .collect();
    let label = truncate_str_width(&format!("on error → {}", names.join(", ")), width);
    Some(Line::from(Span::styled(
        label,
        Style::default().fg(theme.status_fail),
    )))
}

/// Bottom event log showing the latest `rows` runs of the current spec,
/// oldest first: `<local time> <node> <result> <detail>`.
pub(super) fn event_log_lines(
    state: &GraphLiveState,
    rows: usize,
    width: usize,
    time_format: &str,
    theme: &Theme,
) -> Vec<Line<'static>> {
    if rows == 0 || width == 0 {
        return Vec::new();
    }
    if state.node_runs.is_empty() {
        return vec![Line::from(Span::styled(
            truncate_str_width("no runs yet", width),
            Style::default().fg(theme.dim_text),
        ))];
    }
    let start = state.node_runs.len().saturating_sub(rows);
    state.node_runs[start..]
        .iter()
        .map(|rec| format_log_row(state, rec, width, time_format, theme))
        .collect()
}

fn format_log_row(
    state: &GraphLiveState,
    rec: &NodeRunRecord,
    width: usize,
    time_format: &str,
    theme: &Theme,
) -> Line<'static> {
    let time_s = rec
        .started_at
        .with_timezone(&Local)
        .format(time_format)
        .to_string();
    let node_name = state
        .effective_nodes
        .iter()
        .find(|n| n.id == rec.node_id)
        .map(|n| n.name.as_str())
        .unwrap_or(rec.node_id.as_str());
    let status_span = run_status_span(Some(rec.status), theme);
    let status_text = short_status_word(rec.status);
    let detail = log_record_detail(rec);

    let prefix = format!("{time_s} ");
    let suffix = if detail.is_empty() {
        String::new()
    } else {
        format!(" {detail}")
    };
    let fixed_w = UnicodeWidthStr::width(prefix.as_str())
        + UnicodeWidthStr::width(status_text)
        + 1
        + UnicodeWidthStr::width(suffix.as_str());
    let name_budget = width.saturating_sub(fixed_w).max(4);
    let short_name = truncate_str_width(node_name, name_budget);

    let mut spans = vec![
        Span::styled(prefix, Style::default().fg(theme.dim_text)),
        Span::styled(short_name, Style::default().fg(theme.text_primary)),
        Span::raw(" "),
        Span::styled(status_text.to_string(), status_span.style),
    ];
    if !detail.is_empty() {
        let rem = width.saturating_sub(
            spans
                .iter()
                .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
                .sum::<usize>()
                + 1,
        );
        if rem > 0 {
            spans.push(Span::raw(" "));
            spans.push(Span::styled(
                truncate_str_width(&detail, rem),
                Style::default().fg(theme.dim_text),
            ));
        }
    }
    Line::from(spans)
}

fn short_status_word(status: GraphRunStatus) -> &'static str {
    match status {
        GraphRunStatus::Running => "running",
        GraphRunStatus::Waiting => "waiting",
        GraphRunStatus::Pass => "pass",
        GraphRunStatus::Fail => "fail",
        GraphRunStatus::Error => "error",
        GraphRunStatus::Interrupted => "interrupted",
    }
}

fn log_record_detail(rec: &NodeRunRecord) -> String {
    if let Some(err) = rec.error_line.as_deref() {
        return err.to_string();
    }
    if let Some(route) = rec.chosen_route.as_deref() {
        return format!("→ {route}");
    }
    if rec.duration_secs > 0 {
        return format_duration(rec.duration_secs);
    }
    rec.executed_model.clone().unwrap_or_default()
}

/// Resolve which node the detail card should focus: selected when inspecting,
/// active/current when following, or the first node when never run.
pub(super) fn focused_node_id(
    state: &GraphLiveState,
    highlighted_node_id: Option<&str>,
    follow: bool,
) -> Option<String> {
    if !follow {
        if let Some(id) = highlighted_node_id {
            return Some(id.to_string());
        }
    }
    if let Some(id) = state.current_node_id.as_deref() {
        return Some(id.to_string());
    }
    if state.graph_status == crate::domain::graphs::GraphStatus::AwaitingApproval {
        if let Some(pending) = state.pending_approval.as_ref() {
            return Some(pending.node_id.clone());
        }
    }
    if let Some(id) = highlighted_node_id {
        return Some(id.to_string());
    }
    state.effective_nodes.first().map(|n| n.id.clone())
}

/// Inputs for rendering the right-hand detail card.
pub(super) struct CardArgs<'a> {
    pub(super) state: &'a GraphLiveState,
    pub(super) path: &'a GraphPath,
    pub(super) nodes: &'a std::collections::HashMap<String, Collapsed<'a>>,
    pub(super) focused_id: Option<&'a str>,
    pub(super) node_info: &'a NodeRunInfo,
    pub(super) card_w: usize,
    pub(super) time_format: &'a str,
    pub(super) theme: &'a Theme,
    pub(super) skip_active_header: bool,
}

/// Render the right-hand detail card for `args.focused_id` plus `Not taken` and
/// `Unreachable` directly below it.
pub(super) fn right_card_lines(args: &CardArgs<'_>) -> Vec<Line<'static>> {
    let inner_w = args.card_w.saturating_sub(4).max(1);
    let mut content: Vec<Line<'static>> = Vec::new();
    match args.focused_id {
        Some(node_id) => push_focused_card_body(args, node_id, inner_w, &mut content),
        None => content.push(Line::from(Span::styled(
            "(no node)",
            Style::default().fg(args.theme.dim_text),
        ))),
    }

    let mut out = wrap_in_card_box(content, args.card_w, args.theme);
    push_off_path_below_card(args.path, args.nodes, args.card_w, args.theme, &mut out);
    out
}

fn push_focused_card_body(
    args: &CardArgs<'_>,
    node_id: &str,
    inner_w: usize,
    out: &mut Vec<Line<'static>>,
) {
    let state = args.state;
    let theme = args.theme;
    let Some(node) = state.effective_nodes.iter().find(|n| n.id == node_id) else {
        out.push(Line::from(Span::styled(
            "(node not found)",
            Style::default().fg(theme.dim_text),
        )));
        return;
    };
    let ensemble = state
        .ensembles
        .iter()
        .find(|e| e.join_node_id == node_id || e.members.iter().any(|m| m.node_id == node_id));
    let kind_label = if node.kind == GraphNodeKind::Join && ensemble.is_some() {
        "quorum"
    } else {
        node.kind.display_str()
    };

    if !args.skip_active_header {
        out.push(Line::from(Span::styled(
            truncate_str_width(&node.name, inner_w),
            Style::default()
                .fg(theme.header_color)
                .add_modifier(Modifier::BOLD),
        )));
    }
    out.push(Line::from(Span::styled(
        truncate_str_width(&format!("kind: {kind_label}"), inner_w),
        Style::default().fg(theme.dim_text),
    )));

    push_rounds_section(state, node_id, inner_w, args.time_format, theme, out);

    if let Some(ens) = ensemble {
        push_ensemble_section(ens, inner_w, theme, out);
    }
    if !args.node_info.waiting_for.is_empty() {
        out.push(Line::from(Span::styled(
            truncate_str_width(
                &format!("waiting: {}", waiting_for_text(&args.node_info.waiting_for)),
                inner_w,
            ),
            Style::default().fg(theme.warning),
        )));
    }
    if let Some(route) = args.node_info.chosen_route.as_deref() {
        out.push(Line::from(Span::styled(
            truncate_str_width(&format!("route → {route}"), inner_w),
            Style::default()
                .fg(theme.status_ok)
                .add_modifier(Modifier::BOLD),
        )));
    }
    if let Some(pending) = state.pending_approval.as_ref() {
        if pending.node_id == node_id {
            push_approval_section(pending, inner_w, theme, out);
        }
    }
    push_exits_section(state, args.path, node_id, inner_w, theme, out);
}

fn push_rounds_section(
    state: &GraphLiveState,
    node_id: &str,
    inner_w: usize,
    time_format: &str,
    theme: &Theme,
    out: &mut Vec<Line<'static>>,
) {
    let rounds: Vec<&NodeRunRecord> = state
        .node_runs
        .iter()
        .filter(|r| r.node_id == node_id)
        .collect();
    if rounds.is_empty() {
        out.push(Line::from(Span::styled(
            "no runs yet",
            Style::default().fg(theme.dim_text),
        )));
        return;
    }
    out.push(Line::from(Span::styled(
        "rounds",
        Style::default()
            .fg(theme.dim_text)
            .add_modifier(Modifier::BOLD),
    )));
    for rec in rounds {
        let local = rec
            .started_at
            .with_timezone(&Local)
            .format(time_format)
            .to_string();
        let dur = if rec.duration_secs > 0 {
            format_duration(rec.duration_secs)
        } else {
            "—".to_string()
        };
        let status = short_status_word(rec.status);
        let color = match rec.status {
            GraphRunStatus::Pass => theme.status_ok,
            GraphRunStatus::Fail | GraphRunStatus::Error | GraphRunStatus::Interrupted => {
                theme.status_fail
            }
            GraphRunStatus::Running | GraphRunStatus::Waiting => theme.status_interrupted,
        };
        let text = format!("r{} {status} {dur} {local}", rec.iteration.max(1));
        out.push(Line::from(Span::styled(
            truncate_str_width(&text, inner_w),
            Style::default().fg(color),
        )));
        if let Some(err) = rec.error_line.as_deref().filter(|_| {
            matches!(
                rec.status,
                GraphRunStatus::Fail | GraphRunStatus::Error | GraphRunStatus::Interrupted
            )
        }) {
            out.push(Line::from(Span::styled(
                truncate_str_width(&format!("  {err}"), inner_w),
                Style::default().fg(theme.status_fail),
            )));
        }
    }
}

fn push_ensemble_section(
    ens: &crate::tui::app::graph_live_state::EnsembleLiveInfo,
    inner_w: usize,
    theme: &Theme,
    out: &mut Vec<Line<'static>>,
) {
    out.push(Line::from(Span::styled(
        truncate_str_width(
            &format!("ensemble: {} ({})", ens.name, ens.kind.as_str()),
            inner_w,
        ),
        Style::default()
            .fg(theme.dim_text)
            .add_modifier(Modifier::BOLD),
    )));
    for member in &ens.members {
        let (mark, word, color) = match member.status {
            Some(GraphRunStatus::Running) => ("●", "running", theme.status_interrupted),
            Some(GraphRunStatus::Waiting) => ("◷", "waiting", theme.status_interrupted),
            Some(GraphRunStatus::Pass) => ("✓", "pass", theme.status_ok),
            Some(GraphRunStatus::Fail) => ("✗", "fail", theme.status_fail),
            Some(GraphRunStatus::Error) => ("!", "error", theme.status_fail),
            Some(GraphRunStatus::Interrupted) => ("‖", "interrupted", theme.status_fail),
            None => ("○", "pending", theme.status_disabled),
        };
        out.push(Line::from(Span::styled(
            truncate_str_width(&format!("  {mark} {} {word}", member.label), inner_w),
            Style::default().fg(color),
        )));
    }
}

fn push_approval_section(
    pending: &crate::db::graphs::PendingApproval,
    inner_w: usize,
    theme: &Theme,
    out: &mut Vec<Line<'static>>,
) {
    out.push(Line::from(Span::styled(
        truncate_str_width("approval prompt", inner_w),
        Style::default()
            .fg(theme.warning)
            .add_modifier(Modifier::BOLD),
    )));
    for line in pending.prompt.lines().take(4) {
        out.push(Line::from(Span::styled(
            truncate_str_width(line, inner_w),
            Style::default().fg(theme.text_primary),
        )));
    }
    if !pending.artifacts.is_empty() {
        for path in pending.artifacts.iter().take(3) {
            out.push(Line::from(Span::styled(
                truncate_str_width(&format!("• {path}"), inner_w),
                Style::default().fg(theme.dim_text),
            )));
        }
    }
}

fn push_exits_section(
    state: &GraphLiveState,
    path: &GraphPath,
    node_id: &str,
    inner_w: usize,
    theme: &Theme,
    out: &mut Vec<Line<'static>>,
) {
    let recovery: std::collections::HashSet<&str> =
        path.recovery_nodes.iter().map(String::as_str).collect();
    let exits: Vec<_> = state
        .effective_edges
        .iter()
        .filter(|e| e.from_node == node_id)
        .filter(|e| {
            !(matches!(e.condition, GraphEdgeCondition::Error)
                && recovery.contains(e.to_node.as_str()))
        })
        .collect();
    if exits.is_empty() {
        return;
    }
    out.push(Line::from(Span::styled(
        "exits",
        Style::default()
            .fg(theme.dim_text)
            .add_modifier(Modifier::BOLD),
    )));
    for edge in exits {
        let cond = condition_label(&edge.condition).unwrap_or_else(|| "pass".to_string());
        let target = state
            .effective_nodes
            .iter()
            .find(|n| n.id == edge.to_node)
            .map(|n| n.name.as_str())
            .unwrap_or(edge.to_node.as_str());
        let color = match edge.condition {
            GraphEdgeCondition::Fail | GraphEdgeCondition::Error => theme.status_fail,
            GraphEdgeCondition::Route(_) => theme.kind_router,
            _ => theme.dim_text,
        };
        out.push(Line::from(Span::styled(
            truncate_str_width(&format!("if {cond} → {target}"), inner_w),
            Style::default().fg(color),
        )));
    }
}

fn wrap_in_card_box(
    content: Vec<Line<'static>>,
    card_w: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let inner = card_w.saturating_sub(2);
    let inner_pad = inner.saturating_sub(2);
    let bg = theme.panel_bg;
    let border = Style::default().fg(theme.border_color).bg(bg);
    let bg_sp = Style::default().bg(bg);
    let mut lines = Vec::with_capacity(content.len() + 2);
    lines.push(Line::from(Span::styled(
        format!("┌{}┐", "─".repeat(inner)),
        border,
    )));
    for line in content {
        let used = line.width();
        let pad = inner_pad.saturating_sub(used);
        let mut spans = vec![Span::styled("│", border), Span::styled(" ", bg_sp)];
        for sp in line.spans {
            let fg = sp.style.fg.unwrap_or(theme.text_primary);
            spans.push(Span::styled(sp.content, sp.style.fg(fg).bg(bg)));
        }
        spans.push(Span::styled(" ".repeat(pad + 1), bg_sp));
        spans.push(Span::styled("│", border));
        lines.push(Line::from(spans));
    }
    lines.push(Line::from(Span::styled(
        format!("└{}┘", "─".repeat(inner)),
        border,
    )));
    lines
}

fn push_off_path_below_card(
    path: &GraphPath,
    nodes: &std::collections::HashMap<String, Collapsed<'_>>,
    card_w: usize,
    theme: &Theme,
    out: &mut Vec<Line<'static>>,
) {
    let dim = Style::default().fg(theme.dim_text);
    if !path.not_taken.is_empty() {
        out.push(Line::from(""));
        out.push(Line::from(Span::styled("Not taken", dim)));
        for group in &path.not_taken {
            let cond = condition_label(&group.condition).unwrap_or_else(|| "pass".to_string());
            let target = collapsed_name(nodes, &group.exit_target);
            out.push(Line::from(Span::styled(
                truncate_str_width(
                    &format!("▸ {cond} → {target} ({})", group.nodes.len()),
                    card_w,
                ),
                dim,
            )));
            for key in &group.nodes {
                out.push(Line::from(Span::styled(
                    truncate_str_width(&format!("  · {}", collapsed_name(nodes, key)), card_w),
                    Style::default().fg(theme.status_disabled),
                )));
            }
        }
    }
    if !path.unreachable.is_empty() {
        out.push(Line::from(""));
        out.push(Line::from(Span::styled(
            format!("Unreachable ({})", path.unreachable.len()),
            dim,
        )));
        for key in &path.unreachable {
            out.push(Line::from(Span::styled(
                truncate_str_width(&format!("  · {}", collapsed_name(nodes, key)), card_w),
                Style::default().fg(theme.status_disabled),
            )));
        }
    }
}

/// 2–3 compact inline detail lines rendered directly under the selected row
/// when inspecting without room for the right detail card (`w < 100`).
pub(super) fn inline_detail_lines(
    state: &GraphLiveState,
    node_id: &str,
    node_info: &NodeRunInfo,
    width: usize,
    time_format: &str,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let Some(node) = state.effective_nodes.iter().find(|n| n.id == node_id) else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    let status_text = node_info.status.map(short_status_word).unwrap_or("pending");
    let round = node_info.iteration.unwrap_or(0);
    let mut head = format!("{} · {status_text}", node.kind.display_str());
    if round > 0 {
        head.push_str(&format!(" · r{round}"));
    }
    if let Some(summary) = state.node_summaries.get(node_id) {
        if summary.duration_secs > 0 {
            head.push_str(&format!(" · {}", format_duration(summary.duration_secs)));
        }
    }
    lines.push(Line::from(Span::styled(
        truncate_str_width(&head, width),
        Style::default().fg(theme.dim_text),
    )));

    let latest = state.node_runs.iter().rev().find(|r| r.node_id == node_id);
    if let Some(err) = latest
        .filter(|r| {
            matches!(
                r.status,
                GraphRunStatus::Fail | GraphRunStatus::Error | GraphRunStatus::Interrupted
            )
        })
        .and_then(|r| r.error_line.as_deref())
    {
        lines.push(Line::from(Span::styled(
            truncate_str_width(&format!("err: {err}"), width),
            Style::default().fg(theme.status_fail),
        )));
    } else if !node_info.waiting_for.is_empty() {
        lines.push(Line::from(Span::styled(
            truncate_str_width(
                &format!("waiting: {}", waiting_for_text(&node_info.waiting_for)),
                width,
            ),
            Style::default().fg(theme.warning),
        )));
    } else if let Some(rec) = latest {
        let ts = rec
            .started_at
            .with_timezone(&Local)
            .format(time_format)
            .to_string();
        lines.push(Line::from(Span::styled(
            truncate_str_width(&format!("last run {ts}"), width),
            Style::default().fg(theme.dim_text),
        )));
    } else {
        lines.push(Line::from(Span::styled(
            truncate_str_width("no runs yet", width),
            Style::default().fg(theme.dim_text),
        )));
    }

    if let Some(pending) = state.pending_approval.as_ref() {
        if pending.node_id == node_id {
            if let Some(first) = pending.prompt.lines().next() {
                lines.push(Line::from(Span::styled(
                    truncate_str_width(&format!("? {first}"), width),
                    Style::default().fg(theme.warning),
                )));
            }
        }
    } else if let Some(edge) = state
        .effective_edges
        .iter()
        .find(|e| e.from_node == node_id)
    {
        let cond = condition_label(&edge.condition).unwrap_or_else(|| "pass".to_string());
        let target = state
            .effective_nodes
            .iter()
            .find(|n| n.id == edge.to_node)
            .map(|n| n.name.as_str())
            .unwrap_or(edge.to_node.as_str());
        lines.push(Line::from(Span::styled(
            truncate_str_width(&format!("if {cond} → {target}"), width),
            Style::default().fg(exit_line_color(&edge.condition, theme)),
        )));
    }
    lines.truncate(3);
    lines
}

fn exit_line_color(cond: &GraphEdgeCondition, theme: &Theme) -> Color {
    match cond {
        GraphEdgeCondition::Fail | GraphEdgeCondition::Error => theme.status_fail,
        GraphEdgeCondition::Route(_) => theme.kind_router,
        _ => theme.dim_text,
    }
}

fn collapsed_name(nodes: &std::collections::HashMap<String, Collapsed<'_>>, key: &str) -> String {
    match nodes.get(key) {
        Some(Collapsed::Node(n)) => n.name.clone(),
        Some(Collapsed::Ensemble(e)) => e.name.clone(),
        None => key.to_string(),
    }
}

fn display_name_for_key(state: &GraphLiveState, key: &str) -> String {
    if let Some(n) = state.effective_nodes.iter().find(|n| n.id == key) {
        return n.name.clone();
    }
    if let Some(e) = state.ensembles.iter().find(|e| e.ensemble_id == key) {
        return e.name.clone();
    }
    key.to_string()
}
