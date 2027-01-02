//! One-line main-path renderer for the live graph view.
//!
//! Renders the [`GraphPath`] produced by [`super::path::build_graph_path`]:
//! one-line node rows, a two-line amber active card with a travelling dot,
//! side-by-side (or indented) fork columns, right-hand exit labels, at most
//! one dotted left-side return arc (via [`super::draw_arc`]), and the
//! `Not taken` / `Unreachable` sections below the main path.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use super::draw_arc::pick_active_return;
pub(super) use super::draw_arc::{overlay_return_arc, truncate_str_width};
pub(super) use super::draw_cards::build_active_card;
use super::draw_cards::{build_approval_card, build_failed_card};
use super::draw_fork::{draw_fork, draw_off_path};
use super::path::{
    build_graph_path, build_runtime_map, collapse_nodes, condition_label, ensemble_index,
    is_collapsed_highlighted, Collapsed, ExitEdge, GraphPath, KeyRuntime, PathStep, ReturnEdge,
};
use crate::domain::graphs::{GraphEdgeCondition, GraphNodeKind, GraphRunStatus, GraphStatus};
use crate::tui::app::graph_live_state::GraphLiveState;
use crate::tui::ui::theme::Theme;

/// A rendered node box in body-local coordinates: `(collapse key, x, y, w, h)`.
pub(super) type BoxRect = (String, usize, usize, usize, usize);

/// Geometry and arc metadata produced by [`draw_graph_body`] so `render.rs`
/// can overlay the single clipped return arc after vertical scrolling.
pub(super) struct GraphDrawResult {
    pub(super) lines: Vec<Line<'static>>,
    pub(super) highlighted_offset: Option<u16>,
    pub(super) highlighted_span: Option<u16>,
    pub(super) anim_drawn: bool,
    pub(super) box_rects: Vec<BoxRect>,
    pub(super) active_return: Option<ReturnEdge>,
    pub(super) taken_edges: std::collections::HashSet<(String, String, GraphEdgeCondition)>,
    pub(super) node_rows: HashMap<String, (usize, usize)>,
    pub(super) node_names: HashMap<String, String>,
    pub(super) left_pad: usize,
    /// Indices into `lines` that contain a node row (for edge counters).
    pub(super) node_line_indices: Vec<usize>,
    /// Body-local hit-test rects for `Not taken` group header rows.
    pub(super) not_taken_rects: Vec<BoxRect>,
}

/// Inputs for rendering the graph body.
pub(super) struct DrawOptions<'a> {
    pub(super) highlighted_node_id: Option<&'a str>,
    pub(super) follow: bool,
    pub(super) running_node_id: Option<&'a str>,
    pub(super) hovered_key: Option<&'a str>,
    pub(super) anim_tick: Option<u32>,
    pub(super) now: DateTime<Utc>,
    pub(super) area_width: u16,
    pub(super) theme: &'a Theme,
    /// When false, `Not taken` / `Unreachable` are omitted here (rendered
    /// under the right detail card instead).
    pub(super) show_off_path: bool,
    pub(super) expanded_not_taken: &'a std::collections::HashSet<String>,
    pub(super) selected_not_taken: Option<&'a str>,
}

/// Node-kind legend shown in the pinned header when it fits.
pub(super) fn legend_line(theme: &Theme) -> Line<'static> {
    Line::from(vec![
        Span::styled("▌", Style::default().fg(theme.success)),
        Span::styled(" agent ", Style::default().fg(theme.dim_text)),
        Span::styled("▌", Style::default().fg(theme.status_ok)),
        Span::styled(" check ", Style::default().fg(theme.dim_text)),
        Span::styled("▌", Style::default().fg(theme.kind_router)),
        Span::styled(" router ", Style::default().fg(theme.dim_text)),
        Span::styled("▌", Style::default().fg(theme.warning)),
        Span::styled(" approval ", Style::default().fg(theme.dim_text)),
        Span::styled("▌", Style::default().fg(theme.success)),
        Span::styled(" ensemble", Style::default().fg(theme.dim_text)),
    ])
}

/// Compact duration label (`42s`, `3m`, `12m05s`, `1h43m`).
pub(super) fn format_duration(secs: i64) -> String {
    let s = secs.max(0);
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        let (m, rem) = (s / 60, s % 60);
        if rem == 0 {
            format!("{m}m")
        } else {
            format!("{m}m{rem:02}s")
        }
    } else {
        format!("{}h{:02}m", s / 3600, (s % 3600) / 60)
    }
}

fn kind_bar_color(entry: &Collapsed<'_>, theme: &Theme) -> Color {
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

pub(super) fn entry_name(entry: &Collapsed<'_>) -> String {
    match entry {
        Collapsed::Node(node) => node.name.clone(),
        Collapsed::Ensemble(ens) => ens.name.clone(),
    }
}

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
        Some(GraphRunStatus::Fail) => ("✗", theme.status_fail),
        Some(GraphRunStatus::Error) => ("!", theme.status_fail),
        Some(GraphRunStatus::Interrupted) => ("‖", theme.status_fail),
        None => ("○", theme.status_disabled),
    }
}

fn finished_bg(status: Option<GraphRunStatus>, theme: &Theme) -> Option<Color> {
    match status {
        Some(GraphRunStatus::Pass) => Some(theme.ok_bg),
        Some(GraphRunStatus::Fail | GraphRunStatus::Error | GraphRunStatus::Interrupted) => {
            Some(theme.error_bg)
        }
        _ => None,
    }
}

fn exit_color(
    exit: &ExitEdge,
    taken_edges: &std::collections::HashSet<(String, String, GraphEdgeCondition)>,
    theme: &Theme,
) -> Color {
    let taken = taken_edges.contains(&(exit.from.clone(), exit.to.clone(), exit.condition.clone()));
    if taken
        && matches!(
            exit.condition,
            GraphEdgeCondition::Fail | GraphEdgeCondition::Error
        )
    {
        theme.status_fail
    } else {
        theme.dim_text
    }
}

pub(super) struct LayoutGeom {
    pub(super) left_pad: usize,
    pub(super) col_w: usize,
    pub(super) exit_w: usize,
    pub(super) area_w: usize,
}

fn compute_geom(area_w: usize, has_arc: bool, has_exits: bool) -> LayoutGeom {
    let left_pad = if area_w >= 96 {
        14
    } else if area_w >= 80 {
        10
    } else if has_arc && area_w >= 40 {
        6
    } else if has_arc && area_w >= 20 {
        3
    } else {
        0
    };
    let avail = area_w.saturating_sub(left_pad);
    let (col_w, exit_w) = if has_exits && avail >= 56 {
        let right = (avail * 35 / 100).clamp(18, 36);
        let cw = avail.saturating_sub(right + 2).clamp(20, 48);
        (cw, avail.saturating_sub(cw + 2))
    } else if has_exits && avail >= 42 {
        let right = 14usize;
        (avail.saturating_sub(right + 2), right)
    } else if has_exits && avail >= 24 {
        let right = (avail / 3).clamp(10, 12);
        let cw = avail.saturating_sub(right + 2).max(12);
        (cw, avail.saturating_sub(cw + 2))
    } else {
        (avail.clamp(1, 56), 0)
    };
    LayoutGeom {
        left_pad,
        col_w,
        exit_w,
        area_w,
    }
}

pub(super) struct RenderCtx<'a> {
    pub(super) state: &'a GraphLiveState,
    pub(super) nodes: &'a HashMap<String, Collapsed<'a>>,
    pub(super) runtime: &'a HashMap<String, KeyRuntime>,
    pub(super) path: &'a GraphPath,
    pub(super) node_names: &'a HashMap<String, String>,
    pub(super) geom: LayoutGeom,
    active_key: Option<&'a str>,
    failed_key: Option<&'a str>,
    approval_key: Option<&'a str>,
    active_return: Option<&'a ReturnEdge>,
    pub(super) opts: &'a DrawOptions<'a>,
}

/// Render the full graph body into `lines`, returning hit-test boxes,
/// scroll-anchor bounds, and metadata for the clipped left return arc.
pub(super) fn draw_graph_body(state: &GraphLiveState, opts: &DrawOptions<'_>) -> GraphDrawResult {
    let area_w = opts.area_width as usize;
    if area_w == 0 || state.effective_nodes.is_empty() {
        return GraphDrawResult {
            lines: Vec::new(),
            highlighted_offset: None,
            highlighted_span: None,
            anim_drawn: false,
            box_rects: Vec::new(),
            active_return: None,
            taken_edges: std::collections::HashSet::new(),
            node_rows: HashMap::new(),
            node_names: HashMap::new(),
            left_pad: 0,
            node_line_indices: Vec::new(),
            not_taken_rects: Vec::new(),
        };
    }

    let path = build_graph_path(state);
    let index = ensemble_index(state);
    let (nodes, _positions) = collapse_nodes(state, &index);
    let runtime = build_runtime_map(state, &nodes);
    let node_names: HashMap<String, String> = nodes
        .iter()
        .map(|(k, entry)| (k.clone(), entry_name(entry)))
        .collect();

    let active_key = if state.graph_status == GraphStatus::Running {
        find_active_key(&nodes, &runtime, opts.running_node_id)
    } else {
        None
    };
    let failed_key = if state.graph_status == GraphStatus::Failed {
        find_failed_key(state, &nodes, &runtime)
    } else {
        None
    };
    let approval_key = if state.graph_status == GraphStatus::AwaitingApproval {
        find_approval_key(state, &nodes)
    } else {
        None
    };
    let active_return = pick_active_return(
        &path,
        &nodes,
        opts.highlighted_node_id,
        opts.hovered_key,
        active_key.as_deref(),
        opts.follow,
    )
    .cloned();
    let geom = compute_geom(area_w, active_return.is_some(), !path.exits.is_empty());

    let left_pad = geom.left_pad;
    let ctx = RenderCtx {
        state,
        nodes: &nodes,
        runtime: &runtime,
        path: &path,
        node_names: &node_names,
        geom,
        active_key: active_key.as_deref(),
        failed_key: failed_key.as_deref(),
        approval_key: approval_key.as_deref(),
        active_return: active_return.as_ref(),
        opts,
    };

    let mut out = GraphDrawResult {
        lines: Vec::new(),
        highlighted_offset: None,
        highlighted_span: None,
        anim_drawn: false,
        box_rects: Vec::new(),
        active_return: None,
        taken_edges: path.taken_edges.clone(),
        node_rows: HashMap::new(),
        node_names: HashMap::new(),
        left_pad,
        node_line_indices: Vec::new(),
        not_taken_rects: Vec::new(),
    };

    draw_main_steps(&ctx, &mut out);
    if opts.show_off_path {
        draw_off_path(&ctx, &mut out);
    }
    let _ = ctx;
    out.active_return = active_return;
    out.node_names = node_names;
    out
}

fn find_failed_key(
    state: &GraphLiveState,
    nodes: &HashMap<String, Collapsed<'_>>,
    runtime: &HashMap<String, KeyRuntime>,
) -> Option<String> {
    if let Some(id) = state.current_node_id.as_deref() {
        if let Some(key) = nodes
            .keys()
            .find(|k| is_collapsed_highlighted(nodes, Some(id), k))
        {
            if runtime.get(key).is_some_and(|r| {
                matches!(
                    r.status,
                    Some(
                        GraphRunStatus::Fail | GraphRunStatus::Error | GraphRunStatus::Interrupted
                    )
                )
            }) {
                return Some(key.clone());
            }
        }
    }
    runtime
        .iter()
        .filter(|(_, rt)| {
            matches!(
                rt.status,
                Some(GraphRunStatus::Fail | GraphRunStatus::Error | GraphRunStatus::Interrupted)
            )
        })
        .max_by_key(|(k, rt)| (rt.last_seq.unwrap_or(0), k.as_str()))
        .map(|(k, _)| k.clone())
}

fn find_approval_key(
    state: &GraphLiveState,
    nodes: &HashMap<String, Collapsed<'_>>,
) -> Option<String> {
    if let Some(pending) = state.pending_approval.as_ref() {
        if let Some(key) = nodes
            .keys()
            .find(|k| is_collapsed_highlighted(nodes, Some(pending.node_id.as_str()), k))
        {
            return Some(key.clone());
        }
    }
    if let Some(id) = state.current_node_id.as_deref() {
        if let Some(key) = nodes
            .keys()
            .find(|k| is_collapsed_highlighted(nodes, Some(id), k))
        {
            return Some(key.clone());
        }
    }
    nodes
        .iter()
        .find(|(_, entry)| matches!(entry, Collapsed::Node(n) if n.kind == GraphNodeKind::Approval))
        .map(|(k, _)| k.clone())
}

fn find_active_key(
    nodes: &HashMap<String, Collapsed<'_>>,
    runtime: &HashMap<String, KeyRuntime>,
    running_node_id: Option<&str>,
) -> Option<String> {
    if let Some(id) = running_node_id {
        if let Some(key) = nodes
            .keys()
            .find(|k| is_collapsed_highlighted(nodes, Some(id), k))
        {
            return Some(key.clone());
        }
    }
    runtime
        .iter()
        .filter(|(_, rt)| rt.is_active)
        .max_by_key(|(k, rt)| (rt.last_seq.unwrap_or(0), k.as_str()))
        .map(|(k, _)| k.clone())
}

pub(super) fn is_active_card(ctx: &RenderCtx<'_>, key: &str) -> bool {
    ctx.active_key == Some(key) && ctx.runtime.get(key).is_some_and(|rt| rt.is_active)
}

pub(super) fn is_selected(ctx: &RenderCtx<'_>, key: &str) -> bool {
    (!ctx.opts.follow || super::render::is_never_run(ctx.state))
        && is_collapsed_highlighted(ctx.nodes, ctx.opts.highlighted_node_id, key)
}

pub(super) fn is_highlighted(ctx: &RenderCtx<'_>, key: &str) -> bool {
    is_collapsed_highlighted(ctx.nodes, ctx.opts.highlighted_node_id, key)
}

fn draw_main_steps(ctx: &RenderCtx<'_>, out: &mut GraphDrawResult) {
    let mut prev_was_node = false;
    for step in &ctx.path.steps {
        match step {
            PathStep::Node(key) => {
                let active_card = is_active_card(ctx, key);
                if active_card {
                    let stem_x = ctx.geom.left_pad
                        + (ctx.geom.col_w / 2).min(ctx.geom.col_w.saturating_sub(1));
                    push_active_connector_at(ctx, stem_x, out);
                } else if prev_was_node {
                    push_plain_connector(ctx, out);
                }
                push_node_step(ctx, key, active_card, out);
                prev_was_node = true;
            }
            PathStep::Fork { branches, .. } => {
                draw_fork(ctx, branches, out);
                prev_was_node = false;
            }
        }
    }
}

fn push_plain_connector(ctx: &RenderCtx<'_>, out: &mut GraphDrawResult) {
    let stem_x = ctx.geom.left_pad + (ctx.geom.col_w / 2).min(ctx.geom.col_w.saturating_sub(1));
    out.lines.push(Line::from(vec![
        Span::raw(" ".repeat(stem_x)),
        Span::styled("│", Style::default().fg(ctx.opts.theme.dim_text)),
    ]));
}

pub(super) fn push_active_connector_at(
    ctx: &RenderCtx<'_>,
    stem_x: usize,
    out: &mut GraphDrawResult,
) {
    let pad = " ".repeat(stem_x);
    let amber = Style::default().fg(ctx.opts.theme.status_interrupted);
    let (top_glyph, bot_glyph) = match ctx.opts.anim_tick {
        Some(t) => {
            out.anim_drawn = true;
            if (t / 3).is_multiple_of(2) {
                ("●", "▼")
            } else {
                ("│", "●")
            }
        }
        None => ("│", "▼"),
    };
    out.lines.push(Line::from(vec![
        Span::raw(pad.clone()),
        Span::styled(top_glyph, amber),
    ]));
    out.lines.push(Line::from(vec![
        Span::raw(pad),
        Span::styled(bot_glyph, amber),
    ]));
}

fn push_node_step(ctx: &RenderCtx<'_>, key: &str, active_card: bool, out: &mut GraphDrawResult) {
    let Some(entry) = ctx.nodes.get(key) else {
        return;
    };
    let rt = ctx.runtime.get(key);
    let start_y = out.lines.len();
    let hl = is_highlighted(ctx, key);
    if hl && out.highlighted_offset.is_none() {
        out.highlighted_offset = Some(start_y as u16);
    }

    let sel = is_selected(ctx, key);
    let hovered = ctx.opts.hovered_key == Some(key);
    let exits = ctx.path.exits.get(key).map(Vec::as_slice).unwrap_or(&[]);

    if active_card {
        for (i, mut line) in build_active_card(
            ctx,
            entry,
            rt,
            ctx.geom.left_pad,
            ctx.geom.col_w,
            sel,
            hovered,
        )
        .into_iter()
        .enumerate()
        {
            if i == 1 {
                append_right_exit(&mut line, exits, ctx, ctx.geom.col_w);
            }
            out.lines.push(line);
        }
        out.node_line_indices.push(start_y + 1);
    } else if ctx.failed_key == Some(key) {
        for (i, mut line) in build_failed_card(
            ctx,
            key,
            entry,
            rt,
            (ctx.geom.left_pad, ctx.geom.col_w),
            sel,
            hovered,
        )
        .into_iter()
        .enumerate()
        {
            if i == 1 {
                append_right_exit(&mut line, exits, ctx, ctx.geom.col_w);
            }
            out.lines.push(line);
        }
        out.node_line_indices.push(start_y + 1);
    } else if ctx.approval_key == Some(key) {
        for (i, mut line) in build_approval_card(
            ctx,
            entry,
            rt,
            ctx.geom.left_pad,
            ctx.geom.col_w,
            sel,
            hovered,
        )
        .into_iter()
        .enumerate()
        {
            if i == 1 {
                append_right_exit(&mut line, exits, ctx, ctx.geom.col_w);
            }
            out.lines.push(line);
        }
        out.node_line_indices.push(start_y + 1);
    } else {
        let mut line = build_one_line_node(
            ctx,
            entry,
            rt,
            ctx.geom.left_pad,
            ctx.geom.col_w,
            sel,
            hovered,
        );
        append_right_exit(&mut line, exits, ctx, ctx.geom.col_w);
        out.lines.push(line);
        out.node_line_indices.push(start_y);
    }

    let h = out.lines.len() - start_y;
    if hl && out.highlighted_span.is_none() {
        out.highlighted_span = Some(h as u16);
    }
    out.node_rows
        .insert(key.to_string(), (start_y, start_y + h));
    out.box_rects.push((
        key.to_string(),
        ctx.geom.left_pad,
        start_y,
        ctx.geom.col_w,
        h,
    ));
}

fn node_row_style(base: Color, bg: Option<Color>, selected: bool, hovered: bool) -> Style {
    let mut style = Style::default().fg(base);
    if let Some(bg_col) = bg {
        style = style.bg(bg_col);
    }
    if selected {
        style = style.add_modifier(Modifier::REVERSED);
    } else if hovered {
        style = style.add_modifier(Modifier::BOLD);
    }
    style
}

fn fit_node_suffix(rt: Option<&KeyRuntime>, inner: usize) -> (String, String) {
    let dur_text = rt
        .filter(|r| r.duration_secs > 0)
        .map(|r| format_duration(r.duration_secs));
    let rounds_text = rt
        .filter(|r| r.rounds > 1)
        .map(|r| format!("×{}", r.rounds));
    let dur_w = dur_text.as_deref().map_or(0, UnicodeWidthStr::width);
    let keep_dur = dur_text.is_some() && dur_w <= inner;
    let rem = if keep_dur {
        inner.saturating_sub(dur_w + usize::from(inner > dur_w))
    } else {
        inner
    };
    let rw = rounds_text.as_deref().map_or(0, UnicodeWidthStr::width);
    let keep_rounds = rounds_text.is_some() && rw <= rem;
    (
        if keep_rounds {
            rounds_text.unwrap_or_default()
        } else {
            String::new()
        },
        if keep_dur {
            dur_text.unwrap_or_default()
        } else {
            String::new()
        },
    )
}

pub(super) fn build_one_line_node(
    ctx: &RenderCtx<'_>,
    entry: &Collapsed<'_>,
    rt: Option<&KeyRuntime>,
    left_pad: usize,
    width: usize,
    selected: bool,
    hovered: bool,
) -> Line<'static> {
    let theme = ctx.opts.theme;
    let status = rt.and_then(|r| r.status);
    let is_approval = matches!(entry, Collapsed::Node(n) if n.kind == GraphNodeKind::Approval);
    let bar_fg = kind_bar_color(entry, theme);
    let (mark_glyph, mark_fg) = status_mark(status, is_approval, ctx.state.graph_status, theme);
    let bg = finished_bg(status, theme);
    let base_fg = if status.is_none() {
        theme.status_disabled
    } else {
        theme.text_primary
    };
    let base_style = node_row_style(base_fg, bg, selected, hovered);

    let mut spans = Vec::new();
    if left_pad > 0 {
        spans.push(Span::raw(" ".repeat(left_pad)));
    }
    if width == 0 {
        return Line::from(spans);
    }

    let prefix_w = 4.min(width);
    let trail_pad = usize::from(width >= 12);
    let inner = width.saturating_sub(prefix_w + trail_pad);
    let (suffix_rounds, suffix_dur) = fit_node_suffix(rt, inner);
    let s_rnd_w = UnicodeWidthStr::width(suffix_rounds.as_str());
    let s_dur_w = UnicodeWidthStr::width(suffix_dur.as_str());
    let suffix_total = s_rnd_w + usize::from(s_rnd_w > 0 && s_dur_w > 0) + s_dur_w;
    let name_budget = inner.saturating_sub(suffix_total + usize::from(suffix_total > 0));
    let name = truncate_str_width(&entry_name(entry), name_budget);
    let gap = inner.saturating_sub(UnicodeWidthStr::width(name.as_str()) + suffix_total);

    spans.push(Span::styled(
        "▌",
        node_row_style(bar_fg, bg, selected, false),
    ));
    if width >= 2 {
        spans.push(Span::styled(" ", base_style));
    }
    if width >= 3 {
        let shown = if selected { "▸" } else { mark_glyph };
        let fg = if selected { bar_fg } else { mark_fg };
        spans.push(Span::styled(shown, node_row_style(fg, bg, selected, false)));
    }
    if width >= 4 {
        spans.push(Span::styled(" ", base_style));
    }
    if !name.is_empty() {
        spans.push(Span::styled(name, base_style));
    }
    if gap > 0 {
        spans.push(Span::styled(" ".repeat(gap), base_style));
    }
    if !suffix_rounds.is_empty() {
        spans.push(Span::styled(
            suffix_rounds,
            node_row_style(theme.dim_text, bg, selected, false),
        ));
    }
    if s_rnd_w > 0 && s_dur_w > 0 {
        spans.push(Span::styled(" ", base_style));
    }
    if !suffix_dur.is_empty() {
        spans.push(Span::styled(
            suffix_dur,
            node_row_style(theme.dim_text, bg, selected, false),
        ));
    }
    if trail_pad > 0 {
        spans.push(Span::styled(" ", base_style));
    }
    Line::from(spans)
}

fn format_exit_parts(exits: &[ExitEdge], ctx: &RenderCtx<'_>) -> Vec<(String, Color)> {
    exits
        .iter()
        .map(|exit| {
            let dimmed = ctx.active_return.is_some_and(|r| {
                r.from == exit.from && r.to == exit.to && r.condition == exit.condition
            });
            let cond = condition_label(&exit.condition).unwrap_or_else(|| "pass".to_string());
            let target = ctx
                .node_names
                .get(exit.to.as_str())
                .map(String::as_str)
                .unwrap_or(exit.to.as_str());
            let color = if dimmed {
                ctx.opts.theme.dim_text
            } else {
                exit_color(exit, &ctx.path.taken_edges, ctx.opts.theme)
            };
            (format!("{cond} → {target}"), color)
        })
        .collect()
}

pub(super) fn append_right_exit(
    line: &mut Line<'static>,
    exits: &[ExitEdge],
    ctx: &RenderCtx<'_>,
    col_w: usize,
) {
    let target_col = ctx.geom.left_pad + col_w + 2;
    let avail_w = ctx.geom.area_w.saturating_sub(target_col);
    if avail_w == 0 || ctx.geom.exit_w == 0 || exits.is_empty() {
        return;
    }
    let parts = format_exit_parts(exits, ctx);
    let current_w = line.width();
    if current_w < target_col {
        line.spans
            .push(Span::raw(" ".repeat(target_col - current_w)));
    }
    let sep = " · ";
    let sep_w = UnicodeWidthStr::width(sep);
    let total_w: usize = parts
        .iter()
        .map(|(t, _)| UnicodeWidthStr::width(t.as_str()))
        .sum::<usize>()
        + sep_w * parts.len().saturating_sub(1);
    let dim_style = Style::default().fg(ctx.opts.theme.dim_text);
    let max_w = avail_w.min(ctx.geom.exit_w);

    if total_w <= max_w {
        for (i, (text, color)) in parts.into_iter().enumerate() {
            if i > 0 {
                line.spans.push(Span::styled(sep, dim_style));
            }
            line.spans
                .push(Span::styled(text, Style::default().fg(color)));
        }
        return;
    }

    let mut rem = max_w;
    for (i, (text, color)) in parts.iter().enumerate() {
        let left = parts.len() - i;
        if i > 0 {
            if rem <= sep_w {
                if rem > 0 {
                    line.spans
                        .push(Span::styled(truncate_str_width("…", rem), dim_style));
                }
                break;
            }
            line.spans.push(Span::styled(sep, dim_style));
            rem -= sep_w;
        }
        let reserved_seps = sep_w * (left - 1);
        let budget = if left == 1 {
            rem
        } else {
            (rem.saturating_sub(reserved_seps) / left).max(1)
        };
        let shown = truncate_str_width(text, budget.min(rem));
        rem = rem.saturating_sub(UnicodeWidthStr::width(shown.as_str()));
        line.spans
            .push(Span::styled(shown, Style::default().fg(*color)));
    }
}
