//! Header, footer, and status-formatting helpers for the live graph view.
//! Split out of `render.rs` to keep every production file within the
//! file-size gate.

use chrono::{DateTime, Local, Utc};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::db::mutex_store::MutexWaitDetail;
use crate::domain::graphs::{GraphRunStatus, GraphSpecStatus, GraphStatus};
use crate::tui::app::graph_live_state::{pausing_label, GraphLiveState, NodeRunInfo};
use crate::tui::ui::theme::Theme;
use unicode_width::UnicodeWidthStr;

use super::draw::truncate_str_width;
use super::draw_style::run_result_color;

pub(super) fn spec_counts_label(state: &GraphLiveState) -> String {
    let total = if state.spec_queue.is_empty() {
        state.total_count
    } else {
        state.spec_queue.len()
    };
    let mut done = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;
    let mut interrupted = 0usize;
    let mut parked = 0usize;
    if state.spec_queue.is_empty() {
        done = state.done_count;
    } else {
        for entry in &state.spec_queue {
            match entry.status {
                GraphSpecStatus::Completed => done += 1,
                GraphSpecStatus::Skipped => skipped += 1,
                GraphSpecStatus::Failed => failed += 1,
                GraphSpecStatus::Interrupted => interrupted += 1,
                GraphSpecStatus::Parked => parked += 1,
                GraphSpecStatus::Pending | GraphSpecStatus::Running => {}
            }
        }
    }
    let mut parts = vec![format!("{done}/{total} done")];
    if skipped > 0 {
        parts.push(format!("{skipped} skipped"));
    }
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    if interrupted > 0 {
        parts.push(format!("{interrupted} interrupted"));
    }
    if parked > 0 {
        parts.push(format!("{parked} parked"));
    }
    parts.join(" · ")
}

fn follow_badge_span(follow: bool, theme: &Theme) -> Span<'static> {
    if follow {
        Span::styled(
            " following ",
            Style::default()
                .fg(theme.accent_fg)
                .bg(theme.header_color)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(
            " inspecting ",
            Style::default()
                .fg(theme.accent_fg)
                .bg(theme.text_primary)
                .add_modifier(Modifier::BOLD),
        )
    }
}

pub(super) fn status_icon_and_label(
    state: &GraphLiveState,
    blocked: bool,
    theme: &Theme,
    time_format: &str,
) -> (&'static str, String, Color) {
    if let Some(at) = state.autorun_at {
        let local = at.with_timezone(&Local);
        return (
            "◷",
            format!("autorun {}", local.format(time_format)),
            theme.status_running,
        );
    }
    if blocked {
        return ("⊘", "blocked".to_string(), theme.status_fail);
    }
    match state.graph_status {
        GraphStatus::Running => ("▶", "running".to_string(), theme.status_running),
        GraphStatus::Pausing => ("‖", pausing_label(&state.pause_waiting_for), theme.warning),
        GraphStatus::Paused => ("‖", "paused · c retry · C skip".to_string(), theme.warning),
        GraphStatus::Completed => ("✓", "completed".to_string(), theme.status_ok),
        GraphStatus::Failed => ("✗", "failed".to_string(), theme.status_fail),
        GraphStatus::Draft => ("·", "draft".to_string(), theme.dim_text),
        GraphStatus::AwaitingApproval => ("?", "waiting for you".to_string(), theme.warning),
    }
}

/// Only show a text status label on the header row for states that need
/// operator attention (`autorun`, `blocked`, `paused`, `pausing`, approval).
pub(super) fn should_show_header_label(state: &GraphLiveState, blocked: bool) -> bool {
    state.autorun_at.is_some()
        || blocked
        || matches!(
            state.graph_status,
            GraphStatus::Paused | GraphStatus::Pausing | GraphStatus::AwaitingApproval
        )
}

pub(super) fn header_lines(
    state: &GraphLiveState,
    blocked: bool,
    follow: bool,
    area_width: u16,
    theme: &Theme,
    time_format: &str,
) -> Vec<Line<'static>> {
    let (icon, label, color) = status_icon_and_label(state, blocked, theme, time_format);
    let counts = spec_counts_label(state);
    let badge = follow_badge_span(follow, theme);
    let badge_w = UnicodeWidthStr::width(badge.content.as_ref());
    let width = area_width as usize;

    let mut left_spans = vec![
        Span::styled(icon, Style::default().fg(color)),
        Span::raw(" "),
        Span::styled(
            state.graph_name.clone(),
            Style::default()
                .fg(theme.header_color)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if should_show_header_label(state, blocked) {
        left_spans.push(Span::raw("  "));
        left_spans.push(Span::styled(label, Style::default().fg(color)));
    }
    left_spans.push(Span::raw("  "));
    left_spans.push(Span::styled(counts, Style::default().fg(theme.dim_text)));

    let left_w: usize = left_spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    let title_line = if left_w + 1 + badge_w <= width {
        let gap = width - left_w - badge_w;
        left_spans.push(Span::raw(" ".repeat(gap)));
        left_spans.push(badge);
        Line::from(left_spans)
    } else if width > badge_w + 4 {
        let max_left = width - badge_w - 1;
        let truncated = trim_spans_to_width(left_spans, max_left);
        let used: usize = truncated
            .iter()
            .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
            .sum();
        let mut out = truncated;
        if width > used + badge_w {
            out.push(Span::raw(" ".repeat(width - used - badge_w)));
        }
        out.push(badge);
        Line::from(out)
    } else {
        Line::from(trim_spans_to_width(left_spans, width))
    };

    vec![title_line]
}

fn trim_spans_to_width(spans: Vec<Span<'static>>, max_w: usize) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    let mut used = 0usize;
    for span in spans {
        let w = UnicodeWidthStr::width(span.content.as_ref());
        if used + w <= max_w {
            used += w;
            out.push(span);
        } else {
            let rem = max_w.saturating_sub(used);
            if rem > 0 {
                out.push(Span::styled(
                    truncate_str_width(span.content.as_ref(), rem),
                    span.style,
                ));
            }
            break;
        }
    }
    out
}

pub(super) fn format_elapsed(started_at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = (now - started_at).num_seconds().max(0);
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h{:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

pub(super) fn run_status_span(status: Option<GraphRunStatus>, theme: &Theme) -> Span<'static> {
    match status {
        Some(st) => {
            let word = match st {
                GraphRunStatus::Running => "running",
                GraphRunStatus::Waiting => "waiting",
                GraphRunStatus::Pass => "pass",
                GraphRunStatus::Fail => "fail",
                GraphRunStatus::Error => "error (no verdict)",
                GraphRunStatus::Interrupted => "interrupted",
            };
            Span::styled(word, Style::default().fg(run_result_color(st, theme)))
        }
        None => Span::styled("(no runs yet)", Style::default().fg(theme.graph_faint)),
    }
}

pub(super) fn footer_lines(
    state: &GraphLiveState,
    highlighted_node_id: Option<&str>,
    node_info: &NodeRunInfo,
    follow: bool,
    now: DateTime<Utc>,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let mut lines = node_detail_lines(state, highlighted_node_id, node_info, follow, now, theme);
    if let Some(pending) = state.pending_approval.as_ref() {
        push_pending_approval_lines(&mut lines, pending, theme);
    }
    lines
}

fn node_detail_lines(
    state: &GraphLiveState,
    highlighted_node_id: Option<&str>,
    node_info: &NodeRunInfo,
    follow: bool,
    now: DateTime<Utc>,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let Some(node_id) = highlighted_node_id else {
        return vec![Line::from(Span::styled(
            "(no node selected)",
            Style::default().fg(theme.dim_text),
        ))];
    };
    let Some(node) = state.effective_nodes.iter().find(|n| n.id == node_id) else {
        return vec![Line::from(Span::styled(
            "(node not found)",
            Style::default().fg(theme.dim_text),
        ))];
    };

    let mode_label = if follow { "auto-follow" } else { "manual" };
    let ensemble = state.ensembles.iter().find(|ensemble| {
        ensemble.join_node_id == node_id || ensemble.members.iter().any(|m| m.node_id == node_id)
    });
    let display_name = ensemble.map_or(node.name.as_str(), |e| e.name.as_str());
    let kind_label =
        if node.kind == crate::domain::graphs::GraphNodeKind::Join && ensemble.is_some() {
            "quorum"
        } else {
            node.kind.display_str()
        };
    let mut lines = vec![Line::from(vec![
        Span::styled(
            display_name.to_string(),
            Style::default()
                .fg(theme.header_color)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(
            format!("[{kind_label}]"),
            Style::default().fg(theme.dim_text),
        ),
        Span::raw("  "),
        Span::styled(
            format!("({mode_label})"),
            Style::default().fg(theme.dim_text),
        ),
    ])];

    let mut meta = vec![run_status_span(node_info.status, theme)];
    if let Some(started_at) = node_info.started_at {
        meta.push(Span::raw("  "));
        meta.push(Span::styled(
            format!("elapsed {}", format_elapsed(started_at, now)),
            Style::default().fg(theme.dim_text),
        ));
    }
    if let Some(iteration) = node_info.iteration {
        meta.push(Span::raw("  "));
        meta.push(Span::styled(
            format!("iter {iteration}"),
            Style::default().fg(theme.dim_text),
        ));
    }
    if let Some(route) = node_info.chosen_route.as_deref() {
        meta.push(Span::raw("  "));
        meta.push(Span::styled(
            format!("route → {route}"),
            Style::default()
                .fg(theme.status_ok)
                .add_modifier(Modifier::BOLD),
        ));
    }
    // CM24: when the highlighted node is ensemble-owned (a member or the
    // join), show the join's straggler/grace config side by side — the only
    // place the TUI surfaces ensemble quorum tuning.
    if let Some(ensemble) = ensemble {
        if let Some(straggler) = ensemble.straggler_timeout_minutes {
            meta.push(Span::raw("  "));
            meta.push(Span::styled(
                format!("straggler {straggler}m"),
                Style::default().fg(theme.dim_text),
            ));
        }
        if let Some(grace) = ensemble.quorum_grace_minutes {
            meta.push(Span::raw("  "));
            meta.push(Span::styled(
                if grace == 0 {
                    "grace immediate".to_string()
                } else {
                    format!("grace {grace}m")
                },
                Style::default().fg(theme.dim_text),
            ));
        }
    }
    lines.push(Line::from(meta));
    if !node_info.waiting_for.is_empty() {
        lines.push(Line::from(Span::styled(
            format!("waiting for: {}", waiting_for_text(&node_info.waiting_for)),
            Style::default().fg(theme.dim_text),
        )));
    }

    lines
}

fn push_pending_approval_lines(
    lines: &mut Vec<Line<'static>>,
    pending: &crate::db::graphs::PendingApproval,
    theme: &Theme,
) {
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled(
            format!("? Awaiting approval: {}", pending.node_name),
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled("(a review · R reject)", Style::default().fg(theme.dim_text)),
    ]));
    for prompt_line in pending.prompt.lines() {
        lines.push(Line::from(Span::styled(
            prompt_line.to_string(),
            Style::default().fg(theme.text_primary),
        )));
    }
    if !pending.artifacts.is_empty() {
        lines.push(Line::from(Span::styled(
            "Artifacts:",
            Style::default()
                .fg(theme.dim_text)
                .add_modifier(Modifier::BOLD),
        )));
        for path in &pending.artifacts {
            lines.push(Line::from(Span::styled(
                format!("  • {path}"),
                Style::default().fg(theme.text_primary),
            )));
        }
    }
}

/// One-line holder summary for a mutex-waiting run: each resource with who
/// holds it (`cpu (held by graph/node)`), or bare while the resource is free
/// but an earlier waiter is ahead in FIFO order.
pub(super) fn waiting_for_text(waiting_for: &[MutexWaitDetail]) -> String {
    waiting_for
        .iter()
        .map(|detail| match (&detail.holder_graph, &detail.holder_node) {
            (Some(graph), Some(holder)) => {
                format!("{} (held by {graph}/{holder})", detail.resource)
            }
            _ => detail.resource.clone(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}
