//! Shared color, mark, and legend helpers for the live graph drawing,
//! detail card, log, and narrow rail.

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use super::path::Collapsed;
use crate::domain::graphs::{GraphEdgeCondition, GraphNodeKind, GraphRunStatus, GraphStatus};
use crate::tui::ui::theme::Theme;

/// Left-edge `▌` color for a node kind (ensembles share the agent color).
pub(super) fn kind_edge_color(entry: &Collapsed<'_>, theme: &Theme) -> Color {
    match entry {
        Collapsed::Ensemble(_) => theme.graph_edge_agent,
        Collapsed::Node(node) => match node.kind {
            GraphNodeKind::Agent | GraphNodeKind::Join => theme.graph_edge_agent,
            GraphNodeKind::Check | GraphNodeKind::Gate => theme.graph_edge_check,
            GraphNodeKind::Router | GraphNodeKind::Deliver => theme.graph_edge_router,
            GraphNodeKind::Approval => theme.graph_edge_approval,
        },
    }
}

/// Full-bar background color for a node: neutral pending ground before it runs,
/// kind-tinted ground once it has run (ensembles share the agent ground).
pub(super) fn node_bar_bg(
    entry: &Collapsed<'_>,
    status: Option<GraphRunStatus>,
    theme: &Theme,
) -> Color {
    if status.is_none() {
        return theme.graph_bg_pending;
    }
    match entry {
        Collapsed::Ensemble(_) => theme.graph_bg_agent,
        Collapsed::Node(node) => match node.kind {
            GraphNodeKind::Agent | GraphNodeKind::Join => theme.graph_bg_agent,
            GraphNodeKind::Check | GraphNodeKind::Gate => theme.graph_bg_check,
            GraphNodeKind::Router | GraphNodeKind::Deliver => theme.graph_bg_router,
            GraphNodeKind::Approval => theme.graph_bg_approval,
        },
    }
}

/// Status glyph and color shared by the main path, cards, and narrow rail.
pub(super) fn status_mark(
    status: Option<GraphRunStatus>,
    is_approval: bool,
    graph_status: GraphStatus,
    theme: &Theme,
) -> (&'static str, Color) {
    match status {
        Some(GraphRunStatus::Running)
            if matches!(graph_status, GraphStatus::Paused | GraphStatus::Pausing) =>
        {
            ("‖", theme.warning)
        }
        Some(GraphRunStatus::Running) => ("●", theme.status_interrupted),
        Some(GraphRunStatus::Waiting) if is_approval => ("?", theme.status_interrupted),
        Some(GraphRunStatus::Waiting) => ("◷", theme.status_interrupted),
        Some(GraphRunStatus::Pass) => ("✓", theme.status_ok),
        Some(GraphRunStatus::Fail) => ("✗", theme.graph_red),
        Some(GraphRunStatus::Error) => ("!", theme.graph_red),
        Some(GraphRunStatus::Interrupted) => ("‖", theme.status_interrupted),
        None => ("○", theme.graph_pending_edge),
    }
}

/// Status word color used in the event log and detail card rounds/members.
pub(super) fn run_result_color(status: GraphRunStatus, theme: &Theme) -> Color {
    match status {
        GraphRunStatus::Pass => theme.status_ok,
        GraphRunStatus::Fail | GraphRunStatus::Error => theme.graph_red,
        GraphRunStatus::Running | GraphRunStatus::Waiting | GraphRunStatus::Interrupted => {
            theme.status_interrupted
        }
    }
}

/// Foreground color for an exit's target text (FR5).
pub(super) fn exit_target_color(taken: bool, ran: bool, theme: &Theme) -> Color {
    if taken {
        theme.text_primary
    } else if ran {
        theme.dim_text
    } else {
        theme.graph_faint
    }
}

/// Foreground color for an exit's condition word (FR5): only a taken `fail`
/// or `error` word is red.
pub(super) fn exit_cond_color(
    cond: &GraphEdgeCondition,
    taken: bool,
    ran: bool,
    theme: &Theme,
) -> Color {
    if taken && matches!(cond, GraphEdgeCondition::Fail | GraphEdgeCondition::Error) {
        theme.graph_red
    } else {
        exit_target_color(taken, ran, theme)
    }
}

/// Compact 4-kind legend shown on the right of the spec title row at width >= 100.
pub(super) fn legend_line(theme: &Theme) -> Line<'static> {
    let faint = Style::default().fg(theme.graph_faint);
    Line::from(vec![
        Span::styled("▌", Style::default().fg(theme.graph_edge_agent)),
        Span::styled("agent ", faint),
        Span::styled("▌", Style::default().fg(theme.graph_edge_check)),
        Span::styled("check ", faint),
        Span::styled("▌", Style::default().fg(theme.graph_edge_router)),
        Span::styled("router ", faint),
        Span::styled("▌", Style::default().fg(theme.graph_edge_approval)),
        Span::styled("approval", faint),
    ])
}

/// Color for a node's rounds/duration suffix: amber at 3+ rounds, dim otherwise.
pub(super) fn suffix_color(rounds: usize, theme: &Theme) -> Color {
    if rounds >= 3 {
        theme.status_interrupted
    } else {
        theme.dim_text
    }
}
