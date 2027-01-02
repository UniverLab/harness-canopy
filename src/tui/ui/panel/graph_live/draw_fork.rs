//! Fork-column, indented-fork, and off-path (`Not taken` / `Unreachable`)
//! rendering helpers extracted from `draw.rs` to stay well under the file
//! line limit.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::draw::{
    append_right_exit, build_active_card, build_one_line_node, entry_name, is_active_card,
    is_highlighted, is_selected, push_active_connector_at, GraphDrawResult, RenderCtx,
};
use super::draw_arc::truncate_str_width;
use super::path::{condition_label, not_taken_group_key, ExitEdge};

fn fork_has_exits(ctx: &RenderCtx<'_>, branches: &[Vec<String>]) -> bool {
    branches.iter().flatten().any(|key| {
        ctx.path
            .exits
            .get(key.as_str())
            .is_some_and(|e| !e.is_empty())
    })
}

pub(super) fn draw_fork(ctx: &RenderCtx<'_>, branches: &[Vec<String>], out: &mut GraphDrawResult) {
    let n = branches.len();
    if n == 0 {
        return;
    }
    let reserve_right = if ctx.geom.exit_w > 0 && fork_has_exits(ctx, branches) {
        ctx.geom.exit_w + 2
    } else {
        0
    };
    let fork_avail = ctx
        .geom
        .area_w
        .saturating_sub(ctx.geom.left_pad + reserve_right);
    if n >= 2 && n * 14 + (n - 1) * 2 <= fork_avail {
        draw_fork_columns(ctx, branches, fork_avail, out);
    } else {
        draw_fork_indented(ctx, branches, out);
    }
}

fn draw_fork_columns(
    ctx: &RenderCtx<'_>,
    branches: &[Vec<String>],
    fork_avail: usize,
    out: &mut GraphDrawResult,
) {
    let n = branches.len();
    let gap = 2usize;
    let bw = ((fork_avail.saturating_sub((n - 1) * gap)) / n).min(36);
    let total_w = n * bw + (n - 1) * gap;
    let centers: Vec<usize> = (0..n).map(|i| i * (bw + gap) + bw / 2).collect();
    let pending_edge = Style::default().fg(ctx.opts.theme.graph_pending_edge);

    out.lines.push(fork_bar_line(
        ctx.geom.left_pad,
        total_w,
        &centers,
        true,
        pending_edge,
    ));
    out.lines.push(fork_arrow_line(
        ctx.geom.left_pad,
        total_w,
        &centers,
        pending_edge,
    ));

    let max_depth = branches.iter().map(Vec::len).max().unwrap_or(0);
    for depth in 0..max_depth {
        let row_exits = collect_fork_row_exits(ctx, branches, depth);
        let has_active = branches
            .iter()
            .filter_map(|b| b.get(depth))
            .any(|k| is_active_card(ctx, k));
        if has_active {
            push_fork_active_connectors(ctx, branches, depth, (bw, gap), pending_edge, out);
            draw_fork_active_row(
                ctx,
                branches,
                depth,
                (bw, gap, total_w),
                &row_exits,
                pending_edge,
                out,
            );
        } else {
            let y = out.lines.len();
            let mut spans = Vec::new();
            if ctx.geom.left_pad > 0 {
                spans.push(Span::raw(" ".repeat(ctx.geom.left_pad)));
            }
            for (i, branch) in branches.iter().enumerate() {
                if i > 0 {
                    spans.push(Span::raw(" ".repeat(gap)));
                }
                let x = ctx.geom.left_pad + i * (bw + gap);
                let cell_key = branch.get(depth).map(String::as_str);
                if push_fork_cell(ctx, cell_key, (x, y, bw), pending_edge, &mut spans, out) {
                    out.node_line_indices.push(y);
                }
            }
            let mut line = Line::from(spans);
            append_right_exit(&mut line, &row_exits, ctx, total_w);
            out.lines.push(line);
        }
    }

    out.lines.push(fork_bar_line(
        ctx.geom.left_pad,
        total_w,
        &centers,
        false,
        pending_edge,
    ));
}

fn collect_fork_row_exits(
    ctx: &RenderCtx<'_>,
    branches: &[Vec<String>],
    depth: usize,
) -> Vec<ExitEdge> {
    let mut row_exits = Vec::new();
    for branch in branches {
        if let Some(k) = branch.get(depth) {
            if let Some(exits) = ctx.path.exits.get(k.as_str()) {
                row_exits.extend(exits.iter().cloned());
            }
        }
    }
    row_exits
}

fn push_fork_active_connectors(
    ctx: &RenderCtx<'_>,
    branches: &[Vec<String>],
    depth: usize,
    (bw, gap): (usize, usize),
    line_style: Style,
    out: &mut GraphDrawResult,
) {
    let dot_style = Style::default()
        .fg(ctx.opts.theme.status_interrupted)
        .add_modifier(Modifier::BOLD);
    let dot_top = match ctx.opts.anim_tick {
        Some(t) => {
            out.anim_drawn = true;
            (t / 3).is_multiple_of(2)
        }
        None => false,
    };
    let active_rows = if dot_top {
        [("●", dot_style), ("│", line_style)]
    } else {
        [("│", line_style), ("●", dot_style)]
    };
    for (glyph, a_style) in active_rows {
        let mut spans = Vec::new();
        if ctx.geom.left_pad > 0 {
            spans.push(Span::raw(" ".repeat(ctx.geom.left_pad)));
        }
        for (i, branch) in branches.iter().enumerate() {
            if i > 0 {
                spans.push(Span::raw(" ".repeat(gap)));
            }
            let c = bw / 2;
            let active = branch
                .get(depth)
                .is_some_and(|k| is_active_card(ctx, k.as_str()));
            let (g, style) = if active {
                (glyph, a_style)
            } else {
                ("│", line_style)
            };
            spans.push(Span::raw(" ".repeat(c)));
            spans.push(Span::styled(g, style));
            spans.push(Span::raw(" ".repeat(bw.saturating_sub(c + 1))));
        }
        out.lines.push(Line::from(spans));
    }
}

fn draw_fork_active_row(
    ctx: &RenderCtx<'_>,
    branches: &[Vec<String>],
    depth: usize,
    (bw, gap, total_w): (usize, usize, usize),
    row_exits: &[ExitEdge],
    dim: Style,
    out: &mut GraphDrawResult,
) {
    let start_y = out.lines.len();
    let cards: Vec<Option<Vec<Line<'static>>>> = branches
        .iter()
        .map(|branch| {
            let key = branch.get(depth)?.as_str();
            if !is_active_card(ctx, key) {
                return None;
            }
            let entry = ctx.nodes.get(key)?;
            Some(build_active_card(
                ctx,
                entry,
                ctx.runtime.get(key),
                0,
                bw,
                is_selected(ctx, key),
                ctx.opts.hovered_key == Some(key),
            ))
        })
        .collect();

    for row in 0..4usize {
        let y = start_y + row;
        let mut spans = Vec::new();
        if ctx.geom.left_pad > 0 {
            spans.push(Span::raw(" ".repeat(ctx.geom.left_pad)));
        }
        for (i, branch) in branches.iter().enumerate() {
            if i > 0 {
                spans.push(Span::raw(" ".repeat(gap)));
            }
            let x = ctx.geom.left_pad + i * (bw + gap);
            if let Some(card) = &cards[i] {
                spans.extend(card[row].spans.clone());
                if row == 0 {
                    record_fork_active_card(ctx, branch.get(depth), (x, start_y, bw), out);
                }
            } else if row == 1 {
                let cell_key = branch.get(depth).map(String::as_str);
                if push_fork_cell(ctx, cell_key, (x, y, bw), dim, &mut spans, out) {
                    out.node_line_indices.push(y);
                }
            } else {
                let c = bw / 2;
                spans.push(Span::raw(" ".repeat(c)));
                spans.push(Span::styled("│", dim));
                spans.push(Span::raw(" ".repeat(bw.saturating_sub(c + 1))));
            }
        }
        let mut line = Line::from(spans);
        if row == 1 {
            append_right_exit(&mut line, row_exits, ctx, total_w);
        }
        out.lines.push(line);
    }
}

fn record_fork_active_card(
    ctx: &RenderCtx<'_>,
    key: Option<&String>,
    (x, start_y, bw): (usize, usize, usize),
    out: &mut GraphDrawResult,
) {
    let Some(key) = key else {
        return;
    };
    if is_highlighted(ctx, key) && out.highlighted_offset.is_none() {
        out.highlighted_offset = Some(start_y as u16);
        out.highlighted_span = Some(4);
    }
    out.node_line_indices.push(start_y + 1);
    out.node_rows.insert(key.clone(), (start_y, start_y + 4));
    out.box_rects.push((key.clone(), x, start_y, bw, 4));
}

fn push_fork_cell(
    ctx: &RenderCtx<'_>,
    key: Option<&str>,
    (x, y, bw): (usize, usize, usize),
    dim: Style,
    spans: &mut Vec<Span<'static>>,
    out: &mut GraphDrawResult,
) -> bool {
    let Some(key) = key else {
        let c = bw / 2;
        spans.push(Span::raw(" ".repeat(c)));
        spans.push(Span::styled("│", dim));
        spans.push(Span::raw(" ".repeat(bw.saturating_sub(c + 1))));
        return false;
    };
    let Some(entry) = ctx.nodes.get(key) else {
        spans.push(Span::raw(" ".repeat(bw)));
        return false;
    };
    if is_highlighted(ctx, key) && out.highlighted_offset.is_none() {
        out.highlighted_offset = Some(y as u16);
        out.highlighted_span = Some(1);
    }
    let line = build_one_line_node(
        ctx,
        entry,
        ctx.runtime.get(key),
        0,
        bw,
        is_selected(ctx, key),
        ctx.opts.hovered_key == Some(key),
    );
    spans.extend(line.spans);
    out.node_rows.insert(key.to_string(), (y, y + 1));
    out.box_rects.push((key.to_string(), x, y, bw, 1));
    true
}

fn fork_bar_line(
    left_pad: usize,
    total_w: usize,
    centers: &[usize],
    is_split: bool,
    style: Style,
) -> Line<'static> {
    let first = *centers.first().unwrap_or(&0);
    let last = *centers.last().unwrap_or(&0);
    let mid = (first + last) / 2;
    let mut row = vec![' '; total_w];
    for cell in row.iter_mut().take((last + 1).min(total_w)).skip(first) {
        *cell = '─';
    }
    for &c in centers {
        if c < total_w {
            row[c] = if c == first {
                if is_split {
                    '┌'
                } else {
                    '└'
                }
            } else if c == last {
                if is_split {
                    '┐'
                } else {
                    '┘'
                }
            } else if c == mid {
                '┼'
            } else if is_split {
                '┬'
            } else {
                '┴'
            };
        }
    }
    if mid < total_w && !centers.contains(&mid) {
        row[mid] = if is_split { '┴' } else { '┬' };
    }
    Line::from(vec![
        Span::raw(" ".repeat(left_pad)),
        Span::styled(row.into_iter().collect::<String>(), style),
    ])
}

fn fork_arrow_line(
    left_pad: usize,
    total_w: usize,
    centers: &[usize],
    style: Style,
) -> Line<'static> {
    let mut row = vec![' '; total_w];
    for &c in centers {
        if c < total_w {
            row[c] = '▼';
        }
    }
    Line::from(vec![
        Span::raw(" ".repeat(left_pad)),
        Span::styled(row.into_iter().collect::<String>(), style),
    ])
}

fn draw_fork_indented(ctx: &RenderCtx<'_>, branches: &[Vec<String>], out: &mut GraphDrawResult) {
    let indent = 2usize;
    let bw = ctx.geom.col_w.saturating_sub(indent).max(1);
    let left_pad = ctx.geom.left_pad + indent;
    for branch in branches {
        for key in branch {
            push_indented_node(ctx, key.as_str(), left_pad, bw, out);
        }
    }
}

fn push_indented_node(
    ctx: &RenderCtx<'_>,
    key: &str,
    left_pad: usize,
    bw: usize,
    out: &mut GraphDrawResult,
) {
    let Some(entry) = ctx.nodes.get(key) else {
        return;
    };
    let active_card = is_active_card(ctx, key);
    if active_card {
        let stem_x = left_pad + (bw / 2).min(bw.saturating_sub(1));
        push_active_connector_at(ctx, stem_x, out);
    }
    let start_y = out.lines.len();
    let exits = ctx.path.exits.get(key).map(Vec::as_slice).unwrap_or(&[]);
    let sel = is_selected(ctx, key);
    let hovered = ctx.opts.hovered_key == Some(key);
    let rt = ctx.runtime.get(key);
    if active_card {
        for (i, mut line) in build_active_card(ctx, entry, rt, left_pad, bw, sel, hovered)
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
        let mut line = build_one_line_node(ctx, entry, rt, left_pad, bw, sel, hovered);
        append_right_exit(&mut line, exits, ctx, ctx.geom.col_w);
        out.lines.push(line);
        out.node_line_indices.push(start_y);
    }
    let h = out.lines.len() - start_y;
    if is_highlighted(ctx, key) && out.highlighted_offset.is_none() {
        out.highlighted_offset = Some(start_y as u16);
        out.highlighted_span = Some(h as u16);
    }
    out.node_rows
        .insert(key.to_string(), (start_y, start_y + h));
    out.box_rects
        .push((key.to_string(), left_pad, start_y, bw, h));
}

pub(super) fn draw_off_path(ctx: &RenderCtx<'_>, out: &mut GraphDrawResult) {
    let faint = Style::default().fg(ctx.opts.theme.graph_faint);
    let pad = " ".repeat(ctx.geom.left_pad);

    if !ctx.path.not_taken.is_empty() {
        out.lines.push(Line::from(""));
        out.lines.push(Line::from(vec![
            Span::raw(pad.clone()),
            Span::styled("Not taken", faint),
        ]));
        for group in &ctx.path.not_taken {
            let group_key = not_taken_group_key(group);
            let expanded = ctx.opts.expanded_not_taken.contains(&group_key);
            let selected = ctx.opts.selected_not_taken == Some(group_key.as_str());
            let cond = condition_label(&group.condition).unwrap_or_else(|| "pass".to_string());
            let target = ctx
                .node_names
                .get(group.exit_target.as_str())
                .map(String::as_str)
                .unwrap_or(group.exit_target.as_str());
            let arrow = if expanded { "▾" } else { "▸" };
            let header = truncate_str_width(
                &format!("{arrow} {cond} → {target} ({})", group.nodes.len()),
                ctx.geom.col_w,
            );
            let header_style = if selected {
                faint.add_modifier(Modifier::REVERSED)
            } else {
                faint
            };
            let y = out.lines.len();
            out.lines.push(Line::from(vec![
                Span::raw(pad.clone()),
                Span::styled(header, header_style),
            ]));
            out.not_taken_rects
                .push((group_key, ctx.geom.left_pad, y, ctx.geom.col_w, 1));
            if expanded {
                for key in &group.nodes {
                    push_listed_node(ctx, key, 2, out);
                }
            }
        }
    }

    if !ctx.path.unreachable.is_empty() {
        out.lines.push(Line::from(""));
        out.lines.push(Line::from(vec![
            Span::raw(pad),
            Span::styled(
                format!("Unreachable ({})", ctx.path.unreachable.len()),
                faint,
            ),
        ]));
        for key in &ctx.path.unreachable {
            push_listed_node(ctx, key, 2, out);
        }
    }
}

fn push_listed_node(ctx: &RenderCtx<'_>, key: &str, indent: usize, out: &mut GraphDrawResult) {
    let Some(entry) = ctx.nodes.get(key) else {
        return;
    };
    let y = out.lines.len();
    let sel = is_selected(ctx, key);
    if is_highlighted(ctx, key) && out.highlighted_offset.is_none() {
        out.highlighted_offset = Some(y as u16);
        out.highlighted_span = Some(1);
    }
    let name = truncate_str_width(
        &entry_name(entry),
        ctx.geom.col_w.saturating_sub(indent + 2),
    );
    let marker = if sel { "▸" } else { "·" };
    let mut style = Style::default().fg(ctx.opts.theme.graph_faint);
    if sel {
        style = style.add_modifier(Modifier::REVERSED);
    }
    out.lines.push(Line::from(vec![
        Span::raw(" ".repeat(ctx.geom.left_pad + indent)),
        Span::styled(format!("{marker} {name}"), style),
    ]));
    out.node_line_indices.push(y);
    out.node_rows.insert(key.to_string(), (y, y + 1));
    out.box_rects.push((
        key.to_string(),
        ctx.geom.left_pad + indent,
        y,
        ctx.geom.col_w.saturating_sub(indent),
        1,
    ));
}
