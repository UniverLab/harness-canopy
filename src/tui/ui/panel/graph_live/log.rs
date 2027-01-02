//! Bottom event log and recovery summary line for the live graph view.
//! Extracted from `detail.rs` to stay well under the file-size gate.

use chrono::Local;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use super::draw::{format_duration, truncate_str_width};
use super::draw_style::run_result_color;
use super::path::GraphPath;
use crate::domain::graphs::{GraphEdgeCondition, GraphRunStatus};
use crate::tui::app::graph_live_state::{EnsembleLiveInfo, GraphLiveState, NodeRunRecord};
use crate::tui::ui::theme::Theme;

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

/// Display name for a raw node id or collapsed ensemble key: always returns
/// the ensemble's bare name (`Implementer`) instead of a member/join label.
pub(super) fn display_name_for_key(state: &GraphLiveState, key: &str) -> String {
    if let Some(ens) = ensemble_for_node(state, key) {
        return ens.name.clone();
    }
    if let Some(e) = state.ensembles.iter().find(|e| e.ensemble_id == key) {
        return e.name.clone();
    }
    if let Some(n) = state.effective_nodes.iter().find(|n| n.id == key) {
        return n.name.clone();
    }
    key.to_string()
}

/// Find the ensemble that owns `node_id` (as its join or one of its members).
pub(super) fn ensemble_for_node<'a>(
    state: &'a GraphLiveState,
    node_id: &str,
) -> Option<&'a EnsembleLiveInfo> {
    state
        .ensembles
        .iter()
        .find(|e| e.join_node_id == node_id || e.members.iter().any(|m| m.node_id == node_id))
}

/// Single `on error → <names>` line placed above the log when the graph has
/// one or more recovery nodes. Turns red only when an `Error` edge to a
/// recovery node was taken in the current run.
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
    let any_error_taken = path.taken_edges.iter().any(|(_, to, cond)| {
        matches!(cond, GraphEdgeCondition::Error) && path.recovery_nodes.iter().any(|rec| rec == to)
    });
    let color = if any_error_taken {
        theme.graph_red
    } else {
        theme.graph_faint
    };
    let label = truncate_str_width(&format!("on error → {}", names.join(", ")), width);
    Some(Line::from(Span::styled(label, Style::default().fg(color))))
}

fn log_rule_line(width: usize, theme: &Theme) -> Line<'static> {
    let line_style = Style::default().fg(theme.graph_line);
    let faint = Style::default().fg(theme.graph_faint);
    if width < 7 {
        return Line::from(Span::styled("─".repeat(width), line_style));
    }
    Line::from(vec![
        Span::styled("──", line_style),
        Span::styled(" log ", faint),
        Span::styled("─".repeat(width - 7), line_style),
    ])
}

/// Bottom event log showing the `── log ───` rule plus the latest `rows` runs
/// of the current spec, oldest first. Quorum join events are hidden when their
/// status matches the last member run of the same ensemble and iteration.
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
    let rule = log_rule_line(width, theme);
    if state.node_runs.is_empty() {
        return vec![
            rule,
            Line::from(Span::styled(
                truncate_str_width("no runs yet", width),
                Style::default().fg(theme.graph_faint),
            )),
        ];
    }
    let mut visible: Vec<Line<'static>> = Vec::new();
    for (idx, rec) in state.node_runs.iter().enumerate() {
        if let Some(ens) = state
            .ensembles
            .iter()
            .find(|e| e.join_node_id == rec.node_id)
        {
            if quorum_matches_last_member(&state.node_runs, idx, ens, rec) {
                continue;
            }
            visible.push(format_quorum_log_row(ens, rec, width, time_format, theme));
        } else {
            visible.push(format_log_row(state, rec, width, time_format, theme));
        }
    }
    if visible.is_empty() {
        return vec![
            rule,
            Line::from(Span::styled(
                truncate_str_width("no runs yet", width),
                Style::default().fg(theme.graph_faint),
            )),
        ];
    }
    let start = visible.len().saturating_sub(rows);
    let mut out = Vec::with_capacity(1 + visible.len().saturating_sub(start));
    out.push(rule);
    out.extend(visible.into_iter().skip(start));
    out
}

fn quorum_matches_last_member(
    runs: &[NodeRunRecord],
    join_idx: usize,
    ens: &EnsembleLiveInfo,
    join_rec: &NodeRunRecord,
) -> bool {
    let last_member = runs[..join_idx]
        .iter()
        .enumerate()
        .filter(|(_, prev)| {
            prev.iteration == join_rec.iteration
                && ens.members.iter().any(|m| m.node_id == prev.node_id)
        })
        .max_by_key(|(idx, prev)| (prev.completed_at.unwrap_or(prev.started_at), *idx))
        .map(|(_, prev)| prev);
    last_member.is_some_and(|member| member.status == join_rec.status)
}

fn aligned_log_row(
    time_s: &str,
    node_name: &str,
    status: GraphRunStatus,
    detail: &str,
    width: usize,
    theme: &Theme,
) -> Line<'static> {
    let result_word = log_status_word(status);
    let result_style = Style::default().fg(run_result_color(status, theme));
    let time_col = format!(" {time_s:<6} ");
    let short_node = truncate_str_width(node_name, 12);
    let node_pad = 12usize.saturating_sub(UnicodeWidthStr::width(short_node.as_str()));
    let node_col = format!("{short_node}{} ", " ".repeat(node_pad));
    let res_pad = 8usize.saturating_sub(UnicodeWidthStr::width(result_word));
    let res_tail = format!("{} ", " ".repeat(res_pad));

    let mut spans = vec![
        Span::styled(time_col, Style::default().fg(theme.graph_faint)),
        Span::styled(node_col, Style::default().fg(theme.text_primary)),
        Span::styled(result_word, result_style),
    ];
    let used_before_detail: usize = spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum::<usize>()
        + UnicodeWidthStr::width(res_tail.as_str());
    if !detail.is_empty() && used_before_detail < width {
        spans.push(Span::raw(res_tail));
        spans.push(Span::styled(
            truncate_str_width(detail, width - used_before_detail),
            Style::default().fg(theme.dim_text),
        ));
    }
    Line::from(spans)
}

fn format_quorum_log_row(
    ens: &EnsembleLiveInfo,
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
    aligned_log_row(&time_s, &ens.name, rec.status, "decision", width, theme)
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
    let ens_member = state.ensembles.iter().find_map(|ens| {
        ens.members
            .iter()
            .find(|m| m.node_id == rec.node_id)
            .map(|m| (ens, m))
    });
    let node_name = match ens_member {
        Some((ens, _)) => ens.name.as_str(),
        None => state
            .effective_nodes
            .iter()
            .find(|n| n.id == rec.node_id)
            .map(|n| n.name.as_str())
            .unwrap_or(rec.node_id.as_str()),
    };
    let detail = match ens_member {
        Some((_, member)) => {
            let model = rec
                .executed_model
                .as_deref()
                .filter(|m| !m.trim().is_empty())
                .unwrap_or(member.label.as_str());
            if let Some(err) = rec.error_line.as_deref() {
                format!("{model} · {err}")
            } else {
                model.to_string()
            }
        }
        None => log_record_detail(rec),
    };
    aligned_log_row(&time_s, node_name, rec.status, &detail, width, theme)
}

fn log_status_word(status: GraphRunStatus) -> &'static str {
    match status {
        GraphRunStatus::Running => "started",
        GraphRunStatus::Waiting => "waiting",
        GraphRunStatus::Pass => "pass",
        GraphRunStatus::Fail => "fail",
        GraphRunStatus::Error => "error",
        GraphRunStatus::Interrupted => "interrupted",
    }
}

pub(super) fn short_status_word(status: GraphRunStatus) -> &'static str {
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
