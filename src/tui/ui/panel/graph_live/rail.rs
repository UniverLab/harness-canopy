//! Narrow left-rail renderer for the live graph view (`area_width < 80`,
//! including when the output tail pane narrows the graph area).
//! Consecutive node rows sit beside a left rail that carries the travelling
//! dot while running, inline return hints (`fail ↩ Target`), round counts
//! (`×3`) before right-aligned durations (cutting the name first), indented
//! parallel tracks, and 2–3 inline detail lines under the selected row when
//! inspecting. The last column is reserved for scroll marks (`▲`/`▼`).

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use super::detail::inline_detail_lines;
use super::draw::{entry_name, format_duration, truncate_str_width, BoxRect, GraphDrawResult};
use super::draw_arc::fit_two_halves;
use super::path::{
    build_graph_path, build_runtime_map, collapse_nodes, condition_label, ensemble_index,
    is_collapsed_highlighted, not_taken_group_key, Collapsed, GraphPath, KeyRuntime, PathStep,
};
use crate::domain::graphs::{GraphEdgeCondition, GraphNodeKind, GraphRunStatus, GraphStatus};
use crate::tui::app::graph_live_state::{GraphLiveState, NodeRunInfo};
use crate::tui::ui::theme::Theme;

pub(super) struct RailOptions<'a> {
    pub(super) highlighted_node_id: Option<&'a str>,
    pub(super) follow: bool,
    pub(super) running_node_id: Option<&'a str>,
    pub(super) anim_tick: Option<u32>,
    pub(super) node_info: &'a NodeRunInfo,
    pub(super) now: DateTime<Utc>,
    pub(super) area_width: u16,
    pub(super) term_height: u16,
    pub(super) time_format: &'a str,
    pub(super) theme: &'a Theme,
    /// When true (no right detail card), show 2–3 inline detail lines under
    /// the selected row while inspecting.
    pub(super) show_inline_details: bool,
    /// When false, omit `Not taken` / `Unreachable` here (rendered under the
    /// right detail card instead).
    pub(super) show_off_path: bool,
    pub(super) expanded_not_taken: &'a HashSet<String>,
    pub(super) selected_not_taken: Option<&'a str>,
}

struct RailCtx<'a> {
    state: &'a GraphLiveState,
    path: &'a GraphPath,
    nodes: &'a HashMap<String, Collapsed<'a>>,
    runtime: &'a HashMap<String, KeyRuntime>,
    names: &'a HashMap<String, String>,
    opts: &'a RailOptions<'a>,
    dot_row_key: Option<String>,
}

/// Render the narrow left-rail graph body.
pub(super) fn draw_rail_body(state: &GraphLiveState, opts: &RailOptions<'_>) -> GraphDrawResult {
    let mut out = GraphDrawResult {
        lines: Vec::new(),
        highlighted_offset: None,
        highlighted_span: None,
        anim_drawn: false,
        box_rects: Vec::new(),
        active_return: None,
        taken_edges: HashSet::new(),
        node_rows: HashMap::new(),
        node_names: HashMap::new(),
        left_pad: 2,
        node_line_indices: Vec::new(),
        not_taken_rects: Vec::new(),
    };
    if opts.area_width == 0 || state.effective_nodes.is_empty() {
        return out;
    }

    let path = build_graph_path(state);
    let index = ensemble_index(state);
    let (nodes, _pos) = collapse_nodes(state, &index);
    let runtime = build_runtime_map(state, &nodes);
    let names: HashMap<String, String> = nodes
        .iter()
        .map(|(k, e)| (k.clone(), entry_name(e)))
        .collect();

    let dot_row_key = if state.graph_status == GraphStatus::Running {
        opts.running_node_id
            .and_then(|id| {
                nodes
                    .keys()
                    .find(|k| is_collapsed_highlighted(&nodes, Some(id), k))
            })
            .cloned()
            .or_else(|| {
                runtime
                    .iter()
                    .filter(|(_, rt)| rt.is_active)
                    .max_by_key(|(k, rt)| (rt.last_seq.unwrap_or(0), k.as_str()))
                    .map(|(k, _)| k.clone())
            })
    } else {
        None
    };

    out.taken_edges = path.taken_edges.clone();
    let ctx = RailCtx {
        state,
        path: &path,
        nodes: &nodes,
        runtime: &runtime,
        names: &names,
        opts,
        dot_row_key,
    };

    for step in &path.steps {
        match step {
            PathStep::Node(key) => push_rail_node(&ctx, key, 0, &mut out),
            PathStep::Fork { branches, .. } => {
                for branch in branches {
                    for key in branch {
                        push_rail_node(&ctx, key, 2, &mut out);
                    }
                }
            }
        }
    }

    if ctx.opts.show_off_path {
        push_rail_off_path(&ctx, &mut out);
    }
    out.node_names = names;
    out
}

fn push_rail_node(ctx: &RailCtx<'_>, key: &str, indent: usize, out: &mut GraphDrawResult) {
    let Some(entry) = ctx.nodes.get(key) else {
        return;
    };
    let rt = ctx.runtime.get(key);
    let selected = (!ctx.opts.follow || super::render::is_never_run(ctx.state))
        && is_collapsed_highlighted(ctx.nodes, ctx.opts.highlighted_node_id, key);
    let highlighted = is_collapsed_highlighted(ctx.nodes, ctx.opts.highlighted_node_id, key);
    // Reserve the last column for scroll marks (`▲`/`▼`).
    let width = ctx.opts.area_width.saturating_sub(1) as usize;
    let is_active_run =
        ctx.state.graph_status == GraphStatus::Running && rt.is_some_and(|r| r.is_active);
    let start_y = out.lines.len();

    if is_active_run && ctx.opts.term_height >= 24 && width >= 2 + indent + 6 {
        let card_lines = build_rail_active_card(
            ctx,
            key,
            entry,
            rt,
            (indent, width),
            selected,
            &mut out.anim_drawn,
        );
        out.lines.extend(card_lines);
        out.node_line_indices.push(start_y + 1);
    } else {
        let (rail_glyph, rail_fg) = rail_glyph_and_color(ctx, key, &mut out.anim_drawn);
        let line = build_rail_row_line(
            ctx,
            key,
            entry,
            rt,
            (indent, width),
            selected,
            (rail_glyph, rail_fg),
        );
        out.lines.push(line);
        out.node_line_indices.push(start_y);
    }

    push_rail_state_cues(ctx, key, entry, rt, (indent, width), out);
    if selected && ctx.opts.show_inline_details {
        push_rail_inline_details(ctx, indent, width, out);
    }

    let h = out.lines.len() - start_y;
    if highlighted && out.highlighted_offset.is_none() {
        out.highlighted_offset = Some(start_y as u16);
        out.highlighted_span = Some(h as u16);
    }
    out.node_rows
        .insert(key.to_string(), (start_y, start_y + h));
    out.box_rects.push((
        key.to_string(),
        2 + indent,
        start_y,
        width.saturating_sub(2 + indent),
        h,
    ) as BoxRect);
}

fn rail_active_card_rails(
    ctx: &RailCtx<'_>,
    key: &str,
    anim_drawn: &mut bool,
) -> ((&'static str, Color), (&'static str, Color)) {
    let theme = ctx.opts.theme;
    let amber = theme.status_interrupted;
    match (ctx.dot_row_key.as_deref() == Some(key), ctx.opts.anim_tick) {
        (false, _) => (("│", theme.dim_text), ("│", theme.dim_text)),
        (true, Some(t)) => {
            *anim_drawn = true;
            if (t / 3).is_multiple_of(2) {
                (("●", amber), ("│", theme.dim_text))
            } else {
                (("│", theme.dim_text), ("●", amber))
            }
        }
        (true, None) => (("│", theme.dim_text), ("●", amber)),
    }
}

fn rail_active_right_label(rt: Option<&KeyRuntime>, now: DateTime<Utc>) -> String {
    let state_word = if rt.and_then(|r| r.status) == Some(GraphRunStatus::Waiting) {
        "waiting"
    } else {
        "running"
    };
    let elapsed = rt
        .and_then(|r| r.started_at)
        .map(|s| format_duration((now - s).num_seconds().max(0)))
        .unwrap_or_default();
    let rounds = rt
        .filter(|r| r.rounds > 1)
        .map(|r| format!("×{}", r.rounds))
        .unwrap_or_default();
    let mut out = String::new();
    if !rounds.is_empty() {
        out.push_str(&rounds);
        out.push(' ');
    }
    out.push_str(state_word);
    if !elapsed.is_empty() {
        out.push(' ');
        out.push_str(&elapsed);
    }
    out
}

fn build_rail_active_card(
    ctx: &RailCtx<'_>,
    key: &str,
    entry: &Collapsed<'_>,
    rt: Option<&KeyRuntime>,
    (indent, width): (usize, usize),
    selected: bool,
    anim_drawn: &mut bool,
) -> Vec<Line<'static>> {
    let theme = ctx.opts.theme;
    let amber = theme.status_interrupted;
    let bg = theme.ok_bg;
    let inner = width.saturating_sub(2 + indent).saturating_sub(2);
    let content_w = inner.saturating_sub(2);
    let indent_s = " ".repeat(indent);
    let (top_rail, mid_rail) = rail_active_card_rails(ctx, key, anim_drawn);

    let mut border = Style::default().fg(amber).bg(bg);
    if selected {
        border = border.add_modifier(Modifier::BOLD | Modifier::REVERSED);
    }
    let status = rt.and_then(|r| r.status);
    let is_approval = matches!(entry, Collapsed::Node(n) if n.kind == GraphNodeKind::Approval);
    let (mark_glyph, _) = rail_status_mark(status, is_approval, ctx.state.graph_status, theme);
    let shown_mark = if selected { "▸" } else { mark_glyph };
    let right1 = rail_active_right_label(rt, ctx.opts.now);
    let (l1, r1, pad1) = fit_two_halves(
        &format!("{shown_mark} {}", entry_name(entry)),
        &right1,
        content_w,
    );
    let (mark_s, rest_s) = match l1.strip_prefix(shown_mark) {
        Some(rest) => (shown_mark.to_string(), rest.to_string()),
        None => (String::new(), l1),
    };

    let model = rt
        .and_then(|r| r.executed_model.as_deref())
        .filter(|m| !m.trim().is_empty())
        .unwrap_or("");
    let (ret_hint, ret_color) = rail_return_hint(ctx, key);
    let model_lbl = if model.is_empty() {
        String::new()
    } else {
        format!("  {model}")
    };
    let (l2, r2, pad2) = fit_two_halves(&model_lbl, &ret_hint, content_w);

    let bg_space = Style::default().bg(bg);
    let name_style = Style::default()
        .fg(theme.text_primary)
        .bg(bg)
        .add_modifier(Modifier::BOLD);
    let state_style = Style::default().fg(amber).bg(bg);
    let meta_style = Style::default().fg(theme.dim_text).bg(bg);
    let ret_style = Style::default().fg(ret_color).bg(bg);
    let plain_rail = Style::default().fg(theme.dim_text);

    vec![
        Line::from(vec![
            Span::styled(format!("{} ", top_rail.0), Style::default().fg(top_rail.1)),
            Span::raw(indent_s.clone()),
            Span::styled(format!("┌{}┐", "─".repeat(inner)), border),
        ]),
        Line::from(vec![
            Span::styled(format!("{} ", mid_rail.0), Style::default().fg(mid_rail.1)),
            Span::raw(indent_s.clone()),
            Span::styled("│", border),
            Span::styled(" ", bg_space),
            Span::styled(mark_s, state_style.add_modifier(Modifier::BOLD)),
            Span::styled(rest_s, name_style),
            Span::styled(" ".repeat(pad1), bg_space),
            Span::styled(r1, state_style),
            Span::styled(" ", bg_space),
            Span::styled("│", border),
        ]),
        Line::from(vec![
            Span::styled("│ ", plain_rail),
            Span::raw(indent_s.clone()),
            Span::styled("│", border),
            Span::styled(" ", bg_space),
            Span::styled(l2, meta_style),
            Span::styled(" ".repeat(pad2), bg_space),
            Span::styled(r2, ret_style),
            Span::styled(" ", bg_space),
            Span::styled("│", border),
        ]),
        Line::from(vec![
            Span::styled("│ ", plain_rail),
            Span::raw(indent_s),
            Span::styled(format!("└{}┘", "─".repeat(inner)), border),
        ]),
    ]
}

fn rail_glyph_and_color(
    ctx: &RailCtx<'_>,
    key: &str,
    anim_drawn: &mut bool,
) -> (&'static str, Color) {
    if ctx.dot_row_key.as_deref() != Some(key) {
        return ("│", ctx.opts.theme.dim_text);
    }
    let Some(t) = ctx.opts.anim_tick else {
        return ("●", ctx.opts.theme.status_interrupted);
    };
    *anim_drawn = true;
    let glyph = if (t / 3).is_multiple_of(2) {
        "●"
    } else {
        "│"
    };
    (glyph, ctx.opts.theme.status_interrupted)
}

fn rail_return_hint(ctx: &RailCtx<'_>, key: &str) -> (String, Color) {
    ctx.path
        .returns
        .iter()
        .find(|r| r.from == key)
        .map(|r| {
            let cond = condition_label(&r.condition).unwrap_or_else(|| "loop".to_string());
            let target = ctx
                .names
                .get(r.to.as_str())
                .map(String::as_str)
                .unwrap_or(r.to.as_str());
            let taken =
                ctx.path
                    .taken_edges
                    .contains(&(r.from.clone(), r.to.clone(), r.condition.clone()));
            let color = if taken
                && matches!(
                    r.condition,
                    GraphEdgeCondition::Fail | GraphEdgeCondition::Error
                ) {
                ctx.opts.theme.status_fail
            } else {
                ctx.opts.theme.dim_text
            };
            (format!("{cond} ↩ {target}"), color)
        })
        .unwrap_or_else(|| (String::new(), ctx.opts.theme.dim_text))
}

fn rail_row_suffix(rt: Option<&KeyRuntime>, now: DateTime<Utc>) -> (String, String, usize) {
    let rounds_text = rt
        .filter(|r| r.rounds > 1)
        .map(|r| format!("×{}", r.rounds))
        .unwrap_or_default();
    let dur = rt
        .filter(|r| r.duration_secs > 0)
        .map(|r| format_duration(r.duration_secs))
        .or_else(|| {
            rt.filter(|r| r.is_active)
                .and_then(|r| r.started_at)
                .map(|s| format_duration((now - s).num_seconds().max(0)))
        })
        .unwrap_or_default();
    let combined_len = match (rounds_text.is_empty(), dur.is_empty()) {
        (true, true) => 0,
        (false, true) => UnicodeWidthStr::width(rounds_text.as_str()) + 1,
        (true, false) => UnicodeWidthStr::width(dur.as_str()) + 1,
        (false, false) => {
            UnicodeWidthStr::width(rounds_text.as_str())
                + 1
                + UnicodeWidthStr::width(dur.as_str())
                + 1
        }
    };
    (rounds_text, dur, combined_len)
}

fn rail_row_bg(status: Option<GraphRunStatus>, is_approval: bool, theme: &Theme) -> Option<Color> {
    match status {
        Some(GraphRunStatus::Pass) => Some(theme.ok_bg),
        Some(GraphRunStatus::Fail | GraphRunStatus::Error | GraphRunStatus::Interrupted) => {
            Some(theme.error_bg)
        }
        Some(GraphRunStatus::Waiting) if is_approval => Some(theme.warn_bg),
        Some(GraphRunStatus::Running | GraphRunStatus::Waiting) => Some(theme.ok_bg),
        None => None,
    }
}

fn build_rail_row_line(
    ctx: &RailCtx<'_>,
    key: &str,
    entry: &Collapsed<'_>,
    rt: Option<&KeyRuntime>,
    (indent, width): (usize, usize),
    selected: bool,
    (rail_glyph, rail_fg): (&'static str, Color),
) -> Line<'static> {
    let status = rt.and_then(|r| r.status);
    let is_approval =
        matches!(entry, Collapsed::Node(n) if n.kind == GraphNodeKind::Approval)
            || ctx.state.pending_approval.as_ref().is_some_and(|p| {
                is_collapsed_highlighted(ctx.nodes, Some(p.node_id.as_str()), key)
            });
    let (mark_glyph, mark_fg) =
        rail_status_mark(status, is_approval, ctx.state.graph_status, ctx.opts.theme);
    let bar_fg = rail_kind_color(entry, ctx.opts.theme);
    let shown_mark = if selected { "▸" } else { mark_glyph };
    let shown_mark_fg = if selected { bar_fg } else { mark_fg };

    let (rounds_text, dur, suffix_w) = rail_row_suffix(rt, ctx.opts.now);
    let (ret_hint, ret_color) = rail_return_hint(ctx, key);
    let prefix_w = 2 + indent + 4;
    let avail_after_prefix = width.saturating_sub(prefix_w + suffix_w);
    let ret_display = if !ret_hint.is_empty() && avail_after_prefix >= 12 {
        let max_ret = (avail_after_prefix / 2).min(UnicodeWidthStr::width(ret_hint.as_str()));
        format!(" {}", truncate_str_width(&ret_hint, max_ret))
    } else {
        String::new()
    };
    let ret_w = UnicodeWidthStr::width(ret_display.as_str());
    let name = truncate_str_width(&entry_name(entry), avail_after_prefix.saturating_sub(ret_w));
    let gap =
        width.saturating_sub(prefix_w + UnicodeWidthStr::width(name.as_str()) + ret_w + suffix_w);

    let base_fg = if status.is_none() {
        ctx.opts.theme.status_disabled
    } else {
        ctx.opts.theme.text_primary
    };
    let bg = rail_row_bg(status, is_approval, ctx.opts.theme);
    let opt_rev = |fg: Color| {
        let mut s = Style::default().fg(fg);
        if let Some(bg_col) = bg {
            s = s.bg(bg_col);
        }
        if selected {
            s = s.add_modifier(Modifier::REVERSED);
        }
        s
    };
    let base_style = opt_rev(base_fg);
    let dur_fg = if matches!(status, Some(GraphRunStatus::Running)) {
        ctx.opts.theme.status_interrupted
    } else {
        ctx.opts.theme.dim_text
    };

    let mut spans = vec![Span::styled(
        format!("{rail_glyph} "),
        Style::default().fg(rail_fg),
    )];
    if indent > 0 {
        spans.push(Span::raw(" ".repeat(indent)));
    }
    spans.push(Span::styled("▌", opt_rev(bar_fg)));
    spans.push(Span::styled(" ", base_style));
    spans.push(Span::styled(shown_mark, opt_rev(shown_mark_fg)));
    spans.push(Span::styled(" ", base_style));
    spans.push(Span::styled(name, base_style));
    if !ret_display.is_empty() {
        spans.push(Span::styled(ret_display, opt_rev(ret_color)));
    }
    if gap > 0 {
        spans.push(Span::styled(" ".repeat(gap), base_style));
    }
    if suffix_w > 0 {
        spans.push(Span::styled(" ", base_style));
        if !rounds_text.is_empty() {
            spans.push(Span::styled(rounds_text, opt_rev(ctx.opts.theme.dim_text)));
            if !dur.is_empty() {
                spans.push(Span::styled(" ", base_style));
            }
        }
        if !dur.is_empty() {
            spans.push(Span::styled(dur, opt_rev(dur_fg)));
        }
    }
    Line::from(spans)
}

fn push_rail_state_cues(
    ctx: &RailCtx<'_>,
    key: &str,
    entry: &Collapsed<'_>,
    rt: Option<&KeyRuntime>,
    (indent, width): (usize, usize),
    out: &mut GraphDrawResult,
) {
    let status = rt.and_then(|r| r.status);
    let is_approval = matches!(entry, Collapsed::Node(n) if n.kind == GraphNodeKind::Approval);
    let max_w = width.saturating_sub(2 + indent + 2);
    if ctx.state.graph_status == GraphStatus::Failed
        && matches!(
            status,
            Some(GraphRunStatus::Fail | GraphRunStatus::Error | GraphRunStatus::Interrupted)
        )
    {
        let round = rt.map_or(1, |r| r.rounds.max(1));
        let err = ctx
            .state
            .node_runs
            .iter()
            .rev()
            .find(|r| is_collapsed_highlighted(ctx.nodes, Some(r.node_id.as_str()), key))
            .and_then(|r| r.error_line.as_deref())
            .unwrap_or("failed");
        let msg = truncate_str_width(&format!("✗ r{round} {err} · t output"), max_w);
        out.lines.push(Line::from(vec![
            Span::styled("│ ", Style::default().fg(ctx.opts.theme.dim_text)),
            Span::raw(" ".repeat(indent + 2)),
            Span::styled(msg, Style::default().fg(ctx.opts.theme.status_fail)),
        ]));
    } else if ctx.state.graph_status == GraphStatus::AwaitingApproval
        && (is_approval
            || ctx.state.pending_approval.as_ref().is_some_and(|p| {
                is_collapsed_highlighted(ctx.nodes, Some(p.node_id.as_str()), key)
            }))
    {
        let wait = ctx
            .state
            .pending_approval
            .as_ref()
            .map(|p| format_duration((ctx.opts.now - p.requested_at).num_seconds().max(0)))
            .or_else(|| {
                rt.and_then(|r| r.started_at)
                    .map(|s| format_duration((ctx.opts.now - s).num_seconds().max(0)))
            })
            .unwrap_or_default();
        let msg = truncate_str_width(&format!("? waiting {wait} · a approve · R reject"), max_w);
        out.lines.push(Line::from(vec![
            Span::styled("│ ", Style::default().fg(ctx.opts.theme.dim_text)),
            Span::raw(" ".repeat(indent + 2)),
            Span::styled(msg, Style::default().fg(ctx.opts.theme.warning)),
        ]));
    }
}

fn push_rail_inline_details(
    ctx: &RailCtx<'_>,
    indent: usize,
    width: usize,
    out: &mut GraphDrawResult,
) {
    let Some(detail_id) = ctx.opts.highlighted_node_id else {
        return;
    };
    for detail_line in inline_detail_lines(
        ctx.state,
        detail_id,
        ctx.opts.node_info,
        width.saturating_sub(2 + indent + 2),
        ctx.opts.time_format,
        ctx.opts.theme,
    ) {
        let mut row_spans = vec![
            Span::styled("│ ", Style::default().fg(ctx.opts.theme.dim_text)),
            Span::raw(" ".repeat(indent + 2)),
        ];
        row_spans.extend(detail_line.spans);
        out.lines.push(Line::from(row_spans));
    }
}

fn push_rail_off_path(ctx: &RailCtx<'_>, out: &mut GraphDrawResult) {
    let dim = Style::default().fg(ctx.opts.theme.dim_text);
    let width = ctx.opts.area_width.saturating_sub(1) as usize;
    if !ctx.path.not_taken.is_empty() {
        out.lines.push(Line::from(Span::styled("Not taken", dim)));
        for group in &ctx.path.not_taken {
            let group_key = not_taken_group_key(group);
            let expanded = ctx.opts.expanded_not_taken.contains(&group_key);
            let selected = ctx.opts.selected_not_taken == Some(group_key.as_str());
            let cond = condition_label(&group.condition).unwrap_or_else(|| "pass".to_string());
            let target = ctx
                .names
                .get(group.exit_target.as_str())
                .map(String::as_str)
                .unwrap_or(group.exit_target.as_str());
            let arrow = if expanded { "▾" } else { "▸" };
            let style = if selected {
                dim.add_modifier(Modifier::REVERSED)
            } else {
                dim
            };
            let y = out.lines.len();
            out.lines.push(Line::from(Span::styled(
                truncate_str_width(
                    &format!("  {arrow} {cond} → {target} ({})", group.nodes.len()),
                    width,
                ),
                style,
            )));
            out.not_taken_rects.push((group_key, 0, y, width, 1));
            if expanded {
                for key in &group.nodes {
                    let name = ctx
                        .names
                        .get(key.as_str())
                        .map(String::as_str)
                        .unwrap_or(key.as_str());
                    out.lines.push(Line::from(Span::styled(
                        truncate_str_width(&format!("    · {name}"), width),
                        Style::default().fg(ctx.opts.theme.status_disabled),
                    )));
                }
            }
        }
    }
    if !ctx.path.unreachable.is_empty() {
        out.lines.push(Line::from(Span::styled(
            format!("Unreachable ({})", ctx.path.unreachable.len()),
            dim,
        )));
        for key in &ctx.path.unreachable {
            let name = ctx
                .names
                .get(key.as_str())
                .map(String::as_str)
                .unwrap_or(key.as_str());
            out.lines.push(Line::from(Span::styled(
                truncate_str_width(&format!("  · {name}"), width),
                Style::default().fg(ctx.opts.theme.status_disabled),
            )));
        }
    }
}

fn rail_status_mark(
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
        Some(GraphRunStatus::Waiting) if is_approval => ("?", theme.warning),
        Some(GraphRunStatus::Waiting) => ("◷", theme.status_interrupted),
        Some(GraphRunStatus::Pass) => ("✓", theme.status_ok),
        Some(GraphRunStatus::Fail) => ("✗", theme.status_fail),
        Some(GraphRunStatus::Error) => ("!", theme.status_fail),
        Some(GraphRunStatus::Interrupted) => ("‖", theme.status_fail),
        None => ("○", theme.status_disabled),
    }
}

fn rail_kind_color(entry: &Collapsed<'_>, theme: &Theme) -> Color {
    match entry {
        Collapsed::Ensemble(_) => theme.success,
        Collapsed::Node(node) => match node.kind {
            GraphNodeKind::Agent | GraphNodeKind::Join => theme.success,
            GraphNodeKind::Check | GraphNodeKind::Gate => theme.status_ok,
            GraphNodeKind::Router | GraphNodeKind::Deliver => theme.kind_router,
            GraphNodeKind::Approval => theme.warning,
        },
    }
}
