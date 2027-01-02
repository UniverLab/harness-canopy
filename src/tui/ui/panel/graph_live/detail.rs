//! Right-hand detail card and compact inline detail lines for the live graph
//! view. Reads exclusively from `GraphLiveState` and `GraphPath` — no second
//! event store.

use std::collections::{HashMap, HashSet};

use chrono::Local;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::chrome::waiting_for_text;
use super::draw::{format_duration, truncate_str_width, BoxRect};
use super::draw_style::{exit_cond_color, exit_target_color, run_result_color};
use super::log::{display_name_for_key, ensemble_for_node, short_status_word};
use super::path::{
    collapse_key, collapse_nodes, condition_label, ensemble_index, not_taken_group_key, Collapsed,
    GraphPath,
};
use crate::domain::graphs::{GraphEdgeCondition, GraphNodeKind, GraphRunStatus};
use crate::tui::app::graph_live_state::{GraphLiveState, NodeRunInfo, NodeRunRecord};
use crate::tui::ui::theme::Theme;
use unicode_width::UnicodeWidthStr;

const LABEL_COL_W: usize = 10;

/// Width reserved for the right detail card from area width 100 upward:
/// `clamp(area_width - 66, 34, 44)`, leaving at least 64 columns for the
/// graph drawing plus a 2-column gap.
pub(super) fn right_card_width(area_width: u16) -> Option<u16> {
    if area_width >= 100 {
        Some(area_width.saturating_sub(66).clamp(34, 44))
    } else {
        None
    }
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
    pub(super) nodes: &'a HashMap<String, Collapsed<'a>>,
    pub(super) focused_id: Option<&'a str>,
    pub(super) node_info: &'a NodeRunInfo,
    pub(super) card_w: usize,
    pub(super) time_format: &'a str,
    pub(super) theme: &'a Theme,
    pub(super) expanded_not_taken: &'a HashSet<String>,
    pub(super) selected_not_taken: Option<&'a str>,
}

/// Render the right-hand detail card for `args.focused_id` plus `Not taken` and
/// `Unreachable` directly below it, returning `(lines, not_taken_rects)` in
/// card-local coordinates.
pub(super) fn right_card_lines(args: &CardArgs<'_>) -> (Vec<Line<'static>>, Vec<BoxRect>) {
    let inner_w = args.card_w.saturating_sub(4).max(1);
    let mut content: Vec<Line<'static>> = Vec::new();
    let title = match args.focused_id {
        Some(node_id) => push_focused_card_body(args, node_id, inner_w, &mut content),
        None => {
            content.push(Line::from(Span::styled(
                "(no node)",
                Style::default().fg(args.theme.graph_faint),
            )));
            String::new()
        }
    };

    let mut out = wrap_in_card_box(&title, content, args.card_w, args.theme);
    let mut not_taken_rects = Vec::new();
    push_off_path_below_card(args, &mut out, &mut not_taken_rects);
    (out, not_taken_rects)
}

fn labeled_line(label: &str, mut value_spans: Vec<Span<'static>>, theme: &Theme) -> Line<'static> {
    let mut spans = Vec::with_capacity(value_spans.len() + 1);
    spans.push(Span::styled(
        format!("{label:<LABEL_COL_W$}"),
        Style::default().fg(theme.graph_faint),
    ));
    spans.append(&mut value_spans);
    Line::from(spans)
}

fn node_crew_name<'a>(
    node: &'a crate::domain::graphs::GraphNode,
    ensemble: Option<&'a crate::tui::app::graph_live_state::EnsembleLiveInfo>,
) -> Option<&'a str> {
    ensemble.and_then(|e| e.crew_name.as_deref()).or_else(|| {
        node.config
            .get("crew")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    })
}

fn push_focused_card_body(
    args: &CardArgs<'_>,
    node_id: &str,
    inner_w: usize,
    out: &mut Vec<Line<'static>>,
) -> String {
    let state = args.state;
    let theme = args.theme;
    let Some(node) = state.effective_nodes.iter().find(|n| n.id == node_id) else {
        out.push(Line::from(Span::styled(
            "(node not found)",
            Style::default().fg(theme.graph_faint),
        )));
        return String::new();
    };
    let ensemble = ensemble_for_node(state, node_id);
    let display_name = ensemble.map_or(node.name.as_str(), |e| e.name.as_str());
    let kind_label = if node.kind == GraphNodeKind::Join && ensemble.is_some() {
        "quorum"
    } else {
        node.kind.display_str()
    };
    let crew = node_crew_name(node, ensemble);
    let val_w = inner_w.saturating_sub(LABEL_COL_W).max(1);
    let latest_rec = state.node_runs.iter().rev().find(|r| r.node_id == node_id);
    let is_running = latest_rec.is_some_and(|r| r.status == GraphRunStatus::Running)
        || (state.current_node_id.as_deref() == Some(node_id)
            && state.current_node_status == Some(GraphRunStatus::Running));

    if is_running {
        push_running_card_meta(args, latest_rec, crew, ensemble, (inner_w, val_w), out);
    } else {
        out.push(labeled_line(
            "kind",
            vec![Span::styled(
                truncate_str_width(kind_label, val_w),
                Style::default().fg(theme.text_primary),
            )],
            theme,
        ));
        if let Some(c) = crew {
            out.push(labeled_line(
                "crew",
                vec![Span::styled(
                    truncate_str_width(c, val_w),
                    Style::default().fg(theme.text_primary),
                )],
                theme,
            ));
        }
        push_rounds_section(
            state,
            node_id,
            (inner_w, val_w),
            args.time_format,
            theme,
            out,
        );
    }

    if !args.node_info.waiting_for.is_empty() {
        out.push(labeled_line(
            "waiting",
            vec![Span::styled(
                truncate_str_width(&waiting_for_text(&args.node_info.waiting_for), val_w),
                Style::default().fg(theme.warning),
            )],
            theme,
        ));
    }
    if let Some(route) = args.node_info.chosen_route.as_deref() {
        out.push(labeled_line(
            "route",
            vec![Span::styled(
                truncate_str_width(route, val_w),
                Style::default()
                    .fg(theme.status_ok)
                    .add_modifier(Modifier::BOLD),
            )],
            theme,
        ));
    }
    if let Some(pending) = state.pending_approval.as_ref() {
        if pending.node_id == node_id {
            push_approval_section(pending, inner_w, theme, out);
        }
    }
    push_exits_section(state, args.path, node_id, inner_w, theme, out);
    display_name.to_string()
}

fn push_running_card_meta(
    args: &CardArgs<'_>,
    latest_rec: Option<&NodeRunRecord>,
    crew: Option<&str>,
    ensemble: Option<&crate::tui::app::graph_live_state::EnsembleLiveInfo>,
    (inner_w, val_w): (usize, usize),
    out: &mut Vec<Line<'static>>,
) {
    let ts = latest_rec
        .map(|r| r.started_at)
        .or(args.state.current_node_started_at)
        .map(|dt| {
            dt.with_timezone(&Local)
                .format(args.time_format)
                .to_string()
        })
        .unwrap_or_else(|| "—".to_string());
    let started_val = match crew {
        Some(c) => format!("{ts} by {c}"),
        None => ts,
    };
    out.push(labeled_line(
        "started",
        vec![Span::styled(
            truncate_str_width(&started_val, val_w),
            Style::default().fg(args.theme.text_primary),
        )],
        args.theme,
    ));
    if let Some(ens) = ensemble {
        push_ensemble_section(ens, (inner_w, val_w), args.theme, out);
    }
}

fn push_rounds_section(
    state: &GraphLiveState,
    node_id: &str,
    (inner_w, val_w): (usize, usize),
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
        out.push(labeled_line(
            "rounds",
            vec![Span::styled(
                truncate_str_width("no runs yet", val_w),
                Style::default().fg(theme.graph_faint),
            )],
            theme,
        ));
        return;
    }
    out.push(labeled_line(
        "rounds",
        vec![Span::styled(
            format!("{}", rounds.len()),
            Style::default().fg(theme.text_primary),
        )],
        theme,
    ));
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
        let color = run_result_color(rec.status, theme);
        let text = format!(" {:<2} {status:<6} {dur:<7} {local}", rec.iteration.max(1));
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
                truncate_str_width(&format!("    {err}"), inner_w),
                Style::default().fg(theme.graph_red),
            )));
        }
    }
}

fn push_ensemble_section(
    ens: &crate::tui::app::graph_live_state::EnsembleLiveInfo,
    (inner_w, val_w): (usize, usize),
    theme: &Theme,
    out: &mut Vec<Line<'static>>,
) {
    out.push(labeled_line(
        "members",
        vec![Span::styled(
            truncate_str_width(&format!("{}", ens.members.len()), val_w),
            Style::default().fg(theme.text_primary),
        )],
        theme,
    ));
    let state_col_w = 11usize;
    let model_w = inner_w.saturating_sub(4 + state_col_w + 1).max(4);
    for (idx, member) in ens.members.iter().enumerate() {
        let (word, color) = match member.status {
            Some(GraphRunStatus::Running) => ("running", theme.status_interrupted),
            Some(GraphRunStatus::Waiting) => ("waiting", theme.graph_faint),
            Some(GraphRunStatus::Pass) => ("pass", theme.status_ok),
            Some(GraphRunStatus::Fail) => ("fail", theme.graph_red),
            Some(GraphRunStatus::Error) => ("error", theme.graph_red),
            Some(GraphRunStatus::Interrupted) => ("interrupted", theme.status_interrupted),
            None => ("waiting", theme.graph_faint),
        };
        let label = truncate_str_width(&member.label, model_w);
        let pad = model_w.saturating_sub(UnicodeWidthStr::width(label.as_str()));
        let row = format!(" {:<2} {label}{} {word}", idx + 1, " ".repeat(pad));
        out.push(Line::from(Span::styled(
            truncate_str_width(&row, inner_w),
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
    let index = ensemble_index(state);
    let (collapsed, _) = collapse_nodes(state, &index);
    let from_key = collapse_key(node_id, &index, &collapsed).unwrap_or_else(|| node_id.to_string());
    let ran = state.node_runs.iter().any(|r| r.node_id == node_id)
        || state.node_summaries.contains_key(node_id);
    let mut seen: HashSet<(GraphEdgeCondition, String)> = HashSet::new();
    let mut exits: Vec<(String, GraphEdgeCondition, String)> = Vec::new();
    for edge in &state.effective_edges {
        if edge.from_node != node_id {
            continue;
        }
        let target_key =
            collapse_key(&edge.to_node, &index, &collapsed).unwrap_or_else(|| edge.to_node.clone());
        if !seen.insert((edge.condition.clone(), target_key.clone())) {
            continue;
        }
        let target_name = display_name_for_key(state, &target_key);
        exits.push((target_key, edge.condition.clone(), target_name));
    }
    if exits.is_empty() {
        return;
    }
    out.push(Line::from(""));
    for (target_key, cond_val, target_name) in exits {
        let cond_raw = condition_label(&cond_val).unwrap_or_else(|| "pass".to_string());
        let taken = path
            .taken_edges
            .contains(&(from_key.clone(), target_key, cond_val.clone()));
        let prefix = "if ";
        let prefix_w = UnicodeWidthStr::width(prefix);
        let max_cond_w = inner_w.saturating_sub(prefix_w + 2).max(1);
        let cond = truncate_str_width(&cond_raw, max_cond_w);
        let cond_fg = exit_cond_color(&cond_val, taken, ran, theme);
        let cond_style = if taken
            && matches!(
                cond_val,
                GraphEdgeCondition::Fail | GraphEdgeCondition::Error
            ) {
            Style::default().fg(cond_fg)
        } else {
            Style::default().fg(theme.graph_faint)
        };
        let label_len = prefix_w + UnicodeWidthStr::width(cond.as_str());
        let pad = LABEL_COL_W.saturating_sub(label_len);
        let target_w = inner_w.saturating_sub(label_len + pad.max(1));
        let gap = if pad > 0 {
            pad
        } else {
            usize::from(target_w > 0)
        };
        let target_fg = exit_target_color(taken, ran, theme);
        let mut spans = vec![
            Span::styled(prefix, Style::default().fg(theme.graph_faint)),
            Span::styled(cond, cond_style),
        ];
        if gap > 0 {
            spans.push(Span::raw(" ".repeat(gap)));
        }
        if target_w > 0 {
            spans.push(Span::styled(
                truncate_str_width(&target_name, target_w),
                Style::default().fg(target_fg),
            ));
        }
        out.push(Line::from(spans));
    }
}

fn wrap_in_card_box(
    title: &str,
    content: Vec<Line<'static>>,
    card_w: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let inner = card_w.saturating_sub(2);
    let inner_pad = inner.saturating_sub(2);
    let border = Style::default().fg(theme.graph_line);
    let title_style = Style::default()
        .fg(theme.dim_text)
        .add_modifier(Modifier::BOLD);
    let mut lines = Vec::with_capacity(content.len() + 4);
    if !title.is_empty() && inner >= 4 {
        let shown = truncate_str_width(title, inner.saturating_sub(4));
        let label = format!(" {shown} ");
        let lw = UnicodeWidthStr::width(label.as_str());
        let rem = inner.saturating_sub(1 + lw);
        lines.push(Line::from(vec![
            Span::styled("╭─", border),
            Span::styled(label, title_style),
            Span::styled(format!("{}╮", "─".repeat(rem)), border),
        ]));
    } else {
        lines.push(Line::from(Span::styled(
            format!("╭{}╮", "─".repeat(inner)),
            border,
        )));
    }
    let blank_row = Line::from(vec![
        Span::styled("│", border),
        Span::raw(" ".repeat(inner)),
        Span::styled("│", border),
    ]);
    lines.push(blank_row.clone());
    for line in content {
        let used = line.width();
        let pad = inner_pad.saturating_sub(used);
        let mut spans = vec![Span::styled("│", border), Span::raw(" ")];
        spans.extend(line.spans);
        spans.push(Span::raw(" ".repeat(pad + 1)));
        spans.push(Span::styled("│", border));
        lines.push(Line::from(spans));
    }
    lines.push(blank_row);
    lines.push(Line::from(Span::styled(
        format!("╰{}╯", "─".repeat(inner)),
        border,
    )));
    lines
}

fn push_off_path_below_card(
    args: &CardArgs<'_>,
    out: &mut Vec<Line<'static>>,
    not_taken_rects: &mut Vec<BoxRect>,
) {
    let faint = Style::default().fg(args.theme.graph_faint);
    if !args.path.not_taken.is_empty() {
        out.push(Line::from(""));
        out.push(Line::from(Span::styled("Not taken", faint)));
        for group in &args.path.not_taken {
            let group_key = not_taken_group_key(group);
            let expanded = args.expanded_not_taken.contains(&group_key);
            let selected = args.selected_not_taken == Some(group_key.as_str());
            let cond = condition_label(&group.condition).unwrap_or_else(|| "pass".to_string());
            let target = collapsed_name(args.nodes, &group.exit_target);
            let arrow = if expanded { "▾" } else { "▸" };
            let style = if selected {
                faint.add_modifier(Modifier::REVERSED)
            } else {
                faint
            };
            let y = out.len();
            out.push(Line::from(Span::styled(
                truncate_str_width(
                    &format!("{arrow} {cond} → {target} ({})", group.nodes.len()),
                    args.card_w,
                ),
                style,
            )));
            not_taken_rects.push((group_key, 0, y, args.card_w, 1));
            if expanded {
                for key in &group.nodes {
                    out.push(Line::from(Span::styled(
                        truncate_str_width(
                            &format!("  · {}", collapsed_name(args.nodes, key)),
                            args.card_w,
                        ),
                        faint,
                    )));
                }
            }
        }
    }
    if !args.path.unreachable.is_empty() {
        out.push(Line::from(""));
        out.push(Line::from(Span::styled(
            format!("Unreachable ({})", args.path.unreachable.len()),
            faint,
        )));
        for key in &args.path.unreachable {
            out.push(Line::from(Span::styled(
                truncate_str_width(
                    &format!("  · {}", collapsed_name(args.nodes, key)),
                    args.card_w,
                ),
                faint,
            )));
        }
    }
}

/// 2–3 compact inline detail lines rendered directly under the selected row
/// when inspecting without room for the right detail card (`w < 120`).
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
    } else {
        let path = super::path::build_graph_path(state);
        let index = ensemble_index(state);
        let (collapsed, _) = collapse_nodes(state, &index);
        let recovery: HashSet<&str> = path.recovery_nodes.iter().map(String::as_str).collect();
        let fk = collapse_key(node_id, &index, &collapsed).unwrap_or_else(|| node_id.to_string());
        if let Some((edge, tk)) = state
            .effective_edges
            .iter()
            .filter(|e| e.from_node == node_id)
            .find_map(|e| {
                let tk = collapse_key(&e.to_node, &index, &collapsed)
                    .unwrap_or_else(|| e.to_node.clone());
                if matches!(e.condition, GraphEdgeCondition::Error)
                    && recovery.contains(tk.as_str())
                {
                    None
                } else {
                    Some((e, tk))
                }
            })
        {
            let cond = condition_label(&edge.condition).unwrap_or_else(|| "pass".to_string());
            let target = display_name_for_key(state, &tk);
            lines.push(Line::from(Span::styled(
                truncate_str_width(&format!("if {cond} → {target}"), width),
                Style::default().fg(exit_line_color(&path, &fk, &tk, &edge.condition, theme)),
            )));
        }
    }
    lines.truncate(3);
    lines
}

fn exit_line_color(
    path: &GraphPath,
    from_key: &str,
    target_key: &str,
    cond: &GraphEdgeCondition,
    theme: &Theme,
) -> Color {
    let taken =
        path.taken_edges
            .contains(&(from_key.to_string(), target_key.to_string(), cond.clone()));
    if taken && matches!(cond, GraphEdgeCondition::Fail | GraphEdgeCondition::Error) {
        theme.graph_red
    } else {
        theme.dim_text
    }
}

fn collapsed_name(nodes: &HashMap<String, Collapsed<'_>>, key: &str) -> String {
    match nodes.get(key) {
        Some(Collapsed::Node(n)) => n.name.clone(),
        Some(Collapsed::Ensemble(e)) => e.name.clone(),
        None => key.to_string(),
    }
}
