//! Return-arc selection, viewport-clipped overlay, and text-width helpers
//! for the main-path live graph renderer.

use std::collections::HashMap;

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::draw::GraphDrawResult;
use super::path::{condition_label, is_collapsed_highlighted, Collapsed, GraphPath, ReturnEdge};
use crate::domain::graphs::GraphEdgeCondition;
use crate::tui::ui::theme::Theme;

/// Truncate `s` to at most `max_width` display columns, appending `…` when cut.
pub(super) fn truncate_str_width(s: &str, max_width: usize) -> String {
    if UnicodeWidthStr::width(s) <= max_width {
        return s.to_string();
    }
    if max_width == 0 {
        return String::new();
    }
    let budget = max_width - 1;
    let mut out = String::new();
    let mut width = 0usize;
    for ch in s.chars() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if width + cw > budget {
            break;
        }
        out.push(ch);
        width += cw;
    }
    out.push('…');
    out
}

/// Fit left and right halves inside `inner_w` display columns without overlap.
pub(super) fn fit_two_halves(left: &str, right: &str, inner_w: usize) -> (String, String, usize) {
    if inner_w == 0 {
        return (String::new(), String::new(), 0);
    }
    let right_w = UnicodeWidthStr::width(right);
    if right_w >= inner_w {
        return (String::new(), truncate_str_width(right, inner_w), 0);
    }
    let max_left = inner_w.saturating_sub(right_w + 1);
    let left_t = truncate_str_width(left, max_left);
    let left_w = UnicodeWidthStr::width(left_t.as_str());
    let pad = inner_w.saturating_sub(left_w + right_w);
    (left_t, right.to_string(), pad)
}

/// Pick at most one **taken** return arc to draw: selected (when inspecting),
/// then hovered, then active (while following). Untaken returns are not drawn.
pub(super) fn pick_active_return<'a>(
    path: &'a GraphPath,
    nodes: &HashMap<String, Collapsed<'_>>,
    selected_id: Option<&str>,
    hovered_key: Option<&str>,
    active_key: Option<&str>,
    follow: bool,
) -> Option<&'a ReturnEdge> {
    if path.returns.is_empty() {
        return None;
    }
    let is_taken = |r: &&ReturnEdge| {
        path.taken_edges
            .contains(&(r.from.clone(), r.to.clone(), r.condition.clone()))
    };
    let find_for = |key: &str| {
        path.returns
            .iter()
            .filter(is_taken)
            .find(|r| r.from == key)
            .or_else(|| path.returns.iter().filter(is_taken).find(|r| r.to == key))
    };
    if !follow {
        if let Some(sel) = selected_id {
            if let Some(key) = nodes
                .keys()
                .find(|k| is_collapsed_highlighted(nodes, Some(sel), k))
            {
                if let Some(r) = find_for(key) {
                    return Some(r);
                }
            }
        }
    }
    if let Some(hk) = hovered_key {
        if let Some(r) = find_for(hk) {
            return Some(r);
        }
    }
    if follow {
        if let Some(ak) = active_key {
            if let Some(r) = find_for(ak) {
                return Some(r);
            }
        }
    }
    None
}

struct ArcBounds {
    from_y: usize,
    to_y: usize,
    from_is_card: bool,
    to_is_card: bool,
    top_row: usize,
    bot_row: usize,
    draw_top: usize,
    draw_bot: usize,
    vis_start: usize,
    vis_end: usize,
}

fn anchor_row(bounds: (usize, usize)) -> usize {
    if bounds.1 > bounds.0 + 1 {
        bounds.0 + 1
    } else {
        bounds.0
    }
}

fn arc_color(ret: &ReturnEdge, _draw: &GraphDrawResult, theme: &Theme) -> ratatui::style::Color {
    if matches!(
        ret.condition,
        GraphEdgeCondition::Fail | GraphEdgeCondition::Error
    ) {
        theme.graph_red
    } else {
        theme.graph_edge_agent
    }
}

/// Overlay at most one dotted return arc into the visible slice of `lines`.
/// Clips off-screen ends at the top/bottom edge with `↑ <target>` / `↓ <target>`.
pub(super) fn overlay_return_arc(
    lines: &mut [Line<'static>],
    draw: &GraphDrawResult,
    vis_start: usize,
    vis_end: usize,
    theme: &Theme,
) {
    let Some(ret) = draw.active_return.as_ref() else {
        return;
    };
    if draw.left_pad < 2 || vis_end <= vis_start || lines.is_empty() {
        return;
    }
    let (Some(&from_bounds), Some(&to_bounds)) = (
        draw.node_rows.get(ret.from.as_str()),
        draw.node_rows.get(ret.to.as_str()),
    ) else {
        return;
    };
    let from_y = anchor_row(from_bounds);
    let to_y = anchor_row(to_bounds);
    let style = Style::default().fg(arc_color(ret, draw, theme));

    if ret.from == ret.to {
        let from_end = if from_bounds.1 > from_bounds.0 + 1 && draw.left_pad >= 2 {
            draw.left_pad - 2
        } else {
            draw.left_pad
        };
        draw_self_loop(
            lines,
            draw,
            ret,
            (from_y, from_end),
            vis_start,
            vis_end,
            style,
        );
        return;
    }
    let top_row = to_y.min(from_y);
    let bot_row = to_y.max(from_y);
    if bot_row < vis_start || top_row >= vis_end {
        return;
    }
    let bounds = ArcBounds {
        from_y,
        to_y,
        from_is_card: from_bounds.1 > from_bounds.0 + 1,
        to_is_card: to_bounds.1 > to_bounds.0 + 1,
        top_row,
        bot_row,
        draw_top: top_row.max(vis_start),
        draw_bot: bot_row.min(vis_end.saturating_sub(1)).min(lines.len() - 1),
        vis_start,
        vis_end,
    };
    draw_arc_span(lines, draw, ret, &bounds, style);
    draw_arc_clips(lines, draw, ret, &bounds, style);
}

fn draw_self_loop(
    lines: &mut [Line<'static>],
    _draw: &GraphDrawResult,
    ret: &ReturnEdge,
    (from_y, effective_pad): (usize, usize),
    vis_start: usize,
    vis_end: usize,
    style: Style,
) {
    if from_y >= vis_start && from_y < vis_end && from_y < lines.len() {
        let label = condition_label(&ret.condition).unwrap_or_else(|| "loop".to_string());
        let txt = truncate_str_width(&format!("{label} ↺"), effective_pad);
        patch_prefix(&mut lines[from_y], 0, &txt, effective_pad, style);
    }
}

fn draw_arc_span(
    lines: &mut [Line<'static>],
    draw: &GraphDrawResult,
    ret: &ReturnEdge,
    b: &ArcBounds,
    style: Style,
) {
    let arc_x = if draw.left_pad >= 11 {
        draw.left_pad - 6
    } else if draw.left_pad >= 6 {
        draw.left_pad - 4
    } else {
        draw.left_pad.saturating_sub(3)
    };
    let label_row = (b.draw_top + b.draw_bot) / 2;
    let cond = condition_label(&ret.condition).unwrap_or_default();
    let to_end = if b.to_is_card && draw.left_pad >= 2 {
        draw.left_pad - 2
    } else {
        draw.left_pad
    };
    let from_end = if b.from_is_card && draw.left_pad >= 2 {
        draw.left_pad - 2
    } else {
        draw.left_pad
    };
    let bold_style = style.add_modifier(Modifier::BOLD);
    for (y, line) in lines
        .iter_mut()
        .enumerate()
        .take(b.draw_bot + 1)
        .skip(b.draw_top)
    {
        if (y == b.vis_start && b.top_row < b.vis_start)
            || (y == b.draw_bot && b.bot_row >= b.vis_end)
        {
            continue;
        }
        if y == b.to_y && b.to_y >= b.vis_start && b.to_y < b.vis_end {
            let span_w = to_end.saturating_sub(arc_x);
            let arrow = if span_w >= 3 {
                format!("╭{}▶", "╌".repeat(span_w - 2))
            } else if span_w == 2 {
                "╭▶".to_string()
            } else {
                "▶".to_string()
            };
            patch_prefix(line, arc_x, &arrow, to_end, style);
        } else if y == b.from_y && b.from_y >= b.vis_start && b.from_y < b.vis_end {
            let span_w = from_end.saturating_sub(arc_x);
            let stub = if span_w >= 2 {
                format!("╰{}", "╌".repeat(span_w - 1))
            } else {
                "╰".to_string()
            };
            patch_prefix(line, arc_x, &stub, from_end, style);
        } else if y == label_row && !cond.is_empty() && arc_x >= 2 {
            let avail_lbl = arc_x.saturating_sub(1);
            let lbl = truncate_str_width(&cond, avail_lbl);
            let lw = UnicodeWidthStr::width(lbl.as_str());
            let lbl_start = avail_lbl.saturating_sub(lw);
            patch_prefix(line, arc_x, "┆", draw.left_pad, style);
            patch_prefix_at(line, lbl_start, &lbl, bold_style);
        } else {
            patch_prefix(line, arc_x, "┆", draw.left_pad, style);
        }
    }
}

/// Replace `[start, start + width(text))` in a line whose leading space
/// prefix has already been patched by [`patch_prefix`].
fn patch_prefix_at(line: &mut Line<'static>, start: usize, text: &str, style: Style) {
    let text_w = UnicodeWidthStr::width(text);
    if text_w == 0 {
        return;
    }
    let Some(first) = line.spans.first() else {
        return;
    };
    let first_w = UnicodeWidthStr::width(first.content.as_ref());
    if first_w < start + text_w {
        return;
    }
    let mut new_spans = Vec::with_capacity(line.spans.len() + 3);
    if start > 0 {
        new_spans.push(Span::raw(" ".repeat(start)));
    }
    new_spans.push(Span::styled(text.to_string(), style));
    let tail = first_w.saturating_sub(start + text_w);
    if tail > 0 {
        new_spans.push(Span::raw(" ".repeat(tail)));
    }
    new_spans.extend(line.spans.drain(1..));
    line.spans = new_spans;
}

fn draw_arc_clips(
    lines: &mut [Line<'static>],
    draw: &GraphDrawResult,
    ret: &ReturnEdge,
    b: &ArcBounds,
    style: Style,
) {
    let max_lbl = draw.left_pad.saturating_sub(1).max(2);
    if b.top_row < b.vis_start && b.vis_start < lines.len() {
        let name = draw
            .node_names
            .get(ret.to.as_str())
            .map(String::as_str)
            .unwrap_or(ret.to.as_str());
        let txt = truncate_str_width(&format!("↑ {name}"), max_lbl);
        patch_prefix(&mut lines[b.vis_start], 0, &txt, draw.left_pad, style);
    }
    if b.bot_row >= b.vis_end && b.draw_bot < lines.len() {
        let off_key = if b.from_y >= b.vis_end {
            ret.from.as_str()
        } else {
            ret.to.as_str()
        };
        let name = draw
            .node_names
            .get(off_key)
            .map(String::as_str)
            .unwrap_or(off_key);
        let txt = truncate_str_width(&format!("↓ {name}"), max_lbl);
        patch_prefix(&mut lines[b.draw_bot], 0, &txt, draw.left_pad, style);
    }
}

/// Replace columns `[start, start + width(text))` within the reserved left
/// padding `[0, left_pad)` without disturbing the node bar at column `left_pad`.
fn patch_prefix(line: &mut Line<'static>, start: usize, text: &str, left_pad: usize, style: Style) {
    let text_w = UnicodeWidthStr::width(text);
    if start >= left_pad || text_w == 0 {
        return;
    }
    let clipped = truncate_str_width(text, left_pad - start);
    let clipped_w = UnicodeWidthStr::width(clipped.as_str());

    let Some(first) = line.spans.first() else {
        return;
    };
    let first_w = UnicodeWidthStr::width(first.content.as_ref());
    if first_w < left_pad {
        return;
    }
    let rest_len = first_w.saturating_sub(left_pad);
    let mut new_spans = Vec::with_capacity(line.spans.len() + 3);
    if start > 0 {
        new_spans.push(Span::raw(" ".repeat(start)));
    }
    new_spans.push(Span::styled(clipped, style));
    let tail = left_pad.saturating_sub(start + clipped_w) + rest_len;
    if tail > 0 {
        new_spans.push(Span::raw(" ".repeat(tail)));
    }
    new_spans.extend(line.spans.drain(1..));
    line.spans = new_spans;
}
