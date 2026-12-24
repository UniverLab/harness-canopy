use std::collections::{HashMap, HashSet};

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use super::{
    connectors::{connector_char, DIR_ARROW, DIR_DOTTED, DIR_DOWN, DIR_LEFT, DIR_RIGHT, DIR_UP},
    PlacedBox,
};
use crate::tui::ui::theme::Theme;

#[derive(Clone, Copy)]
pub(super) struct CanvasLayout<'a> {
    pub total_height: usize,
    pub box_width: usize,
    pub active_return_keys: Option<&'a HashSet<String>>,
    /// The selected/running return keys alone (without the hovered key):
    /// a hovered return that touches none of them is drawn in the primary
    /// text colour instead of the return accent.
    pub selected_return_keys: &'a HashSet<String>,
    /// Collapse key of the box under the mouse, if any.
    pub hovered_key: Option<&'a str>,
}

pub(super) fn bright_accent(c: Color) -> Color {
    match c {
        Color::Rgb(r, g, b) => Color::Rgb(
            r.saturating_add(60),
            g.saturating_add(60),
            b.saturating_add(60),
        ),
        _ => Color::White,
    }
}

pub(super) fn dim_accent(c: Color, dim: Color) -> Color {
    match c {
        Color::Rgb(r, g, b) => Color::Rgb(r / 2, g / 2, b / 2),
        _ => dim,
    }
}

pub(in super::super) fn legend_line(theme: &Theme) -> Line<'static> {
    Line::from(vec![
        Span::styled("■ agent ", Style::default().fg(theme.status_running)),
        Span::styled("■ check ", Style::default().fg(theme.status_ok)),
        Span::styled("■ router ", Style::default().fg(theme.kind_router)),
        Span::styled("■ join ", Style::default().fg(theme.success)),
        Span::styled("■ approval ", Style::default().fg(theme.warning)),
        Span::styled("■ ensemble", Style::default().fg(theme.success)),
        Span::styled("┄ return (focused) ", Style::default().fg(theme.dim_text)),
    ])
}

pub(super) fn recolor_all(line: Line<'static>, fg: Color) -> Line<'static> {
    let spans: Vec<Span<'static>> = line
        .spans
        .into_iter()
        .map(|s| Span::styled(s.content, s.style.fg(fg)))
        .collect();
    Line::from(spans)
}

pub(super) fn recolor_vertical_edges(line: Line<'static>, fg: Color) -> Line<'static> {
    let mut spans = line.spans;
    if let Some(first) = spans.first() {
        if let Some(rest) = first.content.as_ref().strip_prefix('│') {
            let style = first.style;
            let mut replacement = vec![Span::styled("│", Style::default().fg(fg))];
            if !rest.is_empty() {
                replacement.push(Span::styled(rest.to_owned(), style));
            }
            spans.splice(0..1, replacement);
        }
    }
    if let Some(last) = spans.last() {
        if let Some(rest) = last.content.as_ref().strip_suffix('│') {
            let style = last.style;
            let mut replacement = Vec::new();
            if !rest.is_empty() {
                replacement.push(Span::styled(rest.to_owned(), style));
            }
            replacement.push(Span::styled("│", Style::default().fg(fg)));
            let start = spans.len() - 1;
            spans.splice(start.., replacement);
        }
    }
    Line::from(spans)
}

pub(super) fn dim_content_line(line: Line<'static>, fg: Color) -> Line<'static> {
    Line::from(
        line.spans
            .into_iter()
            .map(|span| Span::styled(span.content, span.style.fg(fg)))
            .collect::<Vec<_>>(),
    )
}

fn running_badge_line(width: usize, color: Color) -> Line<'static> {
    status_badge_line(width, "●", "running", color)
}

pub(super) fn status_badge_line(
    width: usize,
    glyph: &str,
    label: &str,
    color: Color,
) -> Line<'static> {
    let badge = format!(" {glyph} {label} ");
    let fill = width.saturating_sub(2 + badge.chars().count());
    let left = fill / 2;
    let right = fill.saturating_sub(left);
    Line::from(Span::styled(
        format!("└{}{}{}┘", "─".repeat(left), badge, "─".repeat(right)),
        Style::default().fg(color),
    ))
}

fn active_path_cells(
    edge_paths: &[super::EdgePath],
    grid: &[Vec<u8>],
    running_key: Option<&str>,
    layout: &CanvasLayout,
    tick: Option<u32>,
    theme: &Theme,
) -> HashMap<(usize, usize), (Option<char>, Color)> {
    let active_return_keys = layout.active_return_keys;
    let mut map: HashMap<(usize, usize), (Option<char>, Color)> = HashMap::new();
    let accent = theme.status_running;
    let dim = dim_accent(accent, theme.dim_text);
    if let Some(rk) = running_key {
        for ((from, to, _), path, _) in edge_paths {
            if (to != rk && from != rk) || path.is_empty() {
                continue;
            }
            for &cell in path {
                map.entry(cell).or_insert((None, accent));
            }
            if let Some(t) = tick {
                let n = path.len();
                let dot_idx = (t / 3) as usize % n;
                map.insert(path[dot_idx], (Some('•'), accent));
                if dot_idx >= 1 {
                    map.insert(path[dot_idx - 1], (Some('·'), dim));
                }
                if dot_idx >= 2 {
                    map.insert(path[dot_idx - 2], (Some('·'), dim));
                }
            }
        }
    }
    if let Some(keys) = active_return_keys {
        let return_accent = bright_accent(theme.status_running);
        for ((from, to, _), path, is_return) in edge_paths {
            if !is_return
                || path.is_empty()
                || (!keys.contains(from.as_str()) && !keys.contains(to.as_str()))
            {
                continue;
            }
            let color = hover_only_color(from, to, layout, theme).unwrap_or(return_accent);
            for &cell in path {
                let (x, y) = cell;
                let bits = grid.get(y).and_then(|row| row.get(x)).copied().unwrap_or(0);
                // Only dotted cells that render a connector glyph take the
                // accent: stub cells with no direction bits render as a
                // blank, and accenting a blank leaks the highlight onto a
                // non-connector cell.
                if bits & DIR_DOTTED != 0 && connector_char(bits) != ' ' {
                    map.entry(cell).or_insert((None, color));
                }
            }
        }
    }
    map
}

/// The hover preview's colour for a return that touches the hovered box and
/// none of the selected or running boxes; `None` leaves the accent alone.
fn hover_only_color(from: &str, to: &str, layout: &CanvasLayout, theme: &Theme) -> Option<Color> {
    let hovered = layout.hovered_key?;
    let touches_hovered = from == hovered || to == hovered;
    let touches_selected =
        layout.selected_return_keys.contains(from) || layout.selected_return_keys.contains(to);
    (touches_hovered && !touches_selected).then_some(theme.text_primary)
}

fn push_plain_run(
    grid: &[Vec<u8>],
    y: usize,
    mut x: usize,
    active: &HashMap<(usize, usize), (Option<char>, Color)>,
    labels: &HashMap<(usize, usize), (char, Color)>,
    conn_style: Style,
    spans: &mut Vec<Span<'static>>,
) -> usize {
    let mut text = String::new();
    while x < grid[y].len()
        && grid[y][x] != 0
        && !active.contains_key(&(x, y))
        && !labels.contains_key(&(x, y))
    {
        text.push(connector_char(grid[y][x]));
        x += 1;
    }
    if !text.is_empty() {
        spans.push(Span::styled(text, conn_style));
    }
    x
}

/// Style for an edge condition label: `fail` uses the failure color,
/// `error` the interruption color, route names the router color, and
/// `always` the dim color.
fn label_style(label: &str, theme: &Theme) -> Color {
    match label {
        "fail" => theme.status_fail,
        "error" => theme.status_interrupted,
        "always" => theme.dim_text,
        _ => theme.kind_router,
    }
}

/// Fixed ordering for grouped label segments: `error`, `fail`, route
/// names alphabetically, then `always`.
fn segment_rank(name: &str) -> u8 {
    match name {
        "error" => 0,
        "fail" => 1,
        "always" => 3,
        _ => 2,
    }
}

fn ordered_segments(counts: &HashMap<String, usize>) -> Vec<(String, usize)> {
    let mut segs: Vec<(String, usize)> =
        counts.iter().map(|(name, n)| (name.clone(), *n)).collect();
    segs.sort_by(|a, b| {
        segment_rank(&a.0)
            .cmp(&segment_rank(&b.0))
            .then_with(|| a.0.cmp(&b.0))
    });
    segs
}

fn push_dim(chars: &mut Vec<(char, Color)>, text: &str, theme: &Theme) {
    for ch in text.chars() {
        chars.push((ch, theme.dim_text));
    }
}

fn grouped_chars(segments: &[(String, usize)], keep: usize, theme: &Theme) -> Vec<(char, Color)> {
    let mut chars = Vec::new();
    if keep == 0 {
        chars.push(('…', theme.dim_text));
        return chars;
    }
    for (i, (name, n)) in segments[..keep].iter().enumerate() {
        if i > 0 {
            push_dim(&mut chars, " · ", theme);
        }
        for ch in name.chars() {
            chars.push((ch, label_style(name, theme)));
        }
        if *n > 1 {
            push_dim(&mut chars, &format!(" ×{n}"), theme);
        }
    }
    if keep < segments.len() {
        push_dim(&mut chars, " · …", theme);
    }
    chars
}

/// Label candidates, longest first: the full grouped label, then the
/// leading segments that still fit followed by `…` (a lone `…` last).
/// Each entry is the label's characters with their colors: the condition
/// name in its `label_style` color, ` ×N` counts and separators dim.
fn label_candidates(segments: &[(String, usize)], theme: &Theme) -> Vec<Vec<(char, Color)>> {
    (0..=segments.len())
        .rev()
        .map(|keep| grouped_chars(segments, keep, theme))
        .collect()
}

/// X-ranges of every placed box covering `row`, used to keep labels out
/// of box interiors.
fn box_columns(placed: &[PlacedBox], row: usize, box_width: usize) -> Vec<(usize, usize)> {
    placed
        .iter()
        .filter(|p| row >= p.y && row < p.y + p.lines.len())
        .map(|p| (p.x, p.x + box_width))
        .collect()
}

fn in_box_cols(box_cols: &[(usize, usize)], col: usize) -> bool {
    box_cols.iter().any(|&(x0, x1)| col >= x0 && col < x1)
}

/// A label may not sit directly against another label: one free column
/// of margin is required on both sides.
fn label_conflict(
    out: &HashMap<(usize, usize), (char, Color)>,
    row: usize,
    start: usize,
    len: usize,
) -> bool {
    (start.saturating_sub(1)..=start + len).any(|c| out.contains_key(&(c, row)))
}

/// Forward (top-arriving) grouped label: drawn once on the target's
/// arrival row (`b.y - 1`), starting two columns right of the centre `▼`
/// — or mirrored left when that would overflow — then shifted right
/// until it neither overlaps nor touches another label.
fn place_top_label(
    out: &mut HashMap<(usize, usize), (char, Color)>,
    candidates: &[Vec<(char, Color)>],
    b: &PlacedBox,
    placed: &[PlacedBox],
    grid: &[Vec<u8>],
    total_height: usize,
    box_width: usize,
) {
    if b.y == 0 {
        return;
    }
    let row = b.y - 1;
    if row >= total_height || row >= grid.len() {
        return;
    }
    let width = grid[row].len();
    let bx = b.x + box_width / 2;
    let box_cols = box_columns(placed, row, box_width);
    for cand in candidates {
        let len = cand.len();
        if len == 0 {
            continue;
        }
        let mut start = bx + 2;
        if start + len > width {
            if bx >= len + 3 {
                start = bx - len - 2;
            } else {
                continue;
            }
        }
        while start + len <= width && label_conflict(out, row, start, len) {
            start += 1;
        }
        if start + len > width {
            continue;
        }
        for (i, &(ch, color)) in cand.iter().enumerate() {
            let col = start + i;
            if col >= width {
                break;
            }
            let is_arrow = grid[row][col] & DIR_ARROW != 0;
            let is_corner_or_vert = grid[row][col] & (DIR_UP | DIR_DOWN) != 0;
            if !is_arrow
                && !is_corner_or_vert
                && !in_box_cols(&box_cols, col)
                && !out.contains_key(&(col, row))
            {
                out.insert((col, row), (ch, color));
            }
        }
        return;
    }
}

/// Shrink a free run `(s, e)` away from any adjacent non-arrow obstacle
/// (a box wall or a vertical connector) so a side label never glues onto
/// `│` or `┆` while still hugging `▶` / `◀` arrows directly.
fn trim_side_run(
    grid: &[Vec<u8>],
    box_cols: &[(usize, usize)],
    row: usize,
    s: usize,
    e: usize,
) -> (usize, usize) {
    let width = grid[row].len();
    let is_non_arrow_obstacle = |col: usize| {
        grid[row][col] & DIR_ARROW == 0
            && (in_box_cols(box_cols, col) || grid[row][col] & (DIR_UP | DIR_DOWN) != 0)
    };
    let trimmed_s = if s > 0 && is_non_arrow_obstacle(s - 1) {
        s + 1
    } else {
        s
    };
    let trimmed_e = if e < width && is_non_arrow_obstacle(e) {
        e.saturating_sub(1)
    } else {
        e
    };
    (trimmed_s, trimmed_e)
}

/// Draws a label on `row` beside the box `b`: the nearest free run on that
/// row that fits the label, trimmed away from any line it would touch. The
/// full label is tried first, then shorter truncations.
fn place_label_on_row(
    out: &mut HashMap<(usize, usize), (char, Color)>,
    candidates: &[Vec<(char, Color)>],
    row: usize,
    b: &PlacedBox,
    placed: &[PlacedBox],
    grid: &[Vec<u8>],
    box_width: usize,
) {
    let width = grid[row].len();
    let box_cols = box_columns(placed, row, box_width);
    // Which wall the shared side arrow sits on, so the label hugs the
    // same side: `▶` left of the box, `◀` right of it.
    let arrow_left = {
        let lo = b.x.saturating_sub(2);
        let hi = (b.x + box_width + 2).min(width);
        (lo..hi).find_map(|c| (grid[row][c] & DIR_ARROW != 0).then(|| c < b.x + box_width / 2))
    };
    // Reserve one free column on each side of an existing label so two
    // labels never end up adjacent.
    let label_blocked = |col: usize| {
        out.contains_key(&(col.saturating_sub(1), row))
            || out.contains_key(&(col, row))
            || out.contains_key(&(col + 1, row))
    };
    let cell_free = |col: usize| {
        !in_box_cols(&box_cols, col)
            && grid[row][col] & (DIR_UP | DIR_DOWN | DIR_LEFT | DIR_RIGHT | DIR_ARROW) == 0
            && !label_blocked(col)
    };
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut col = 0usize;
    while col < width {
        if !cell_free(col) {
            col += 1;
            continue;
        }
        let start = col;
        while col < width && cell_free(col) {
            col += 1;
        }
        let (ts, te) = trim_side_run(grid, &box_cols, row, start, col);
        if te > ts {
            runs.push((ts, te));
        }
    }
    for cand in candidates {
        let len = cand.len();
        if len == 0 {
            continue;
        }
        // Nearest free run that fits the candidate; ties go to the
        // leftmost run, and runs on the arrow's side of the box win over
        // equidistant runs on the far side. The label hugs the box side
        // of its run.
        let mut best: Option<(usize, usize)> = None;
        for &(s, e) in &runs {
            if e - s < len {
                continue;
            }
            let (dist, start, run_left) = if e <= b.x {
                (b.x - e, e - len, true)
            } else {
                (s.saturating_sub(b.x + box_width), s, false)
            };
            let dist = match arrow_left {
                Some(want_left) if want_left != run_left => dist + width,
                _ => dist,
            };
            if best.is_none_or(|(d, _)| dist < d) {
                best = Some((dist, start));
            }
        }
        let Some((_, start)) = best else {
            continue;
        };
        for (i, &(ch, color)) in cand.iter().enumerate() {
            out.insert((start + i, row), (ch, color));
        }
        return;
    }
}

/// Labels arriving at one target, grouped per arrival side: `top`
/// collects the forward edges entering through the `▼` row, `side` the
/// return edges entering through the box wall.
#[derive(Default)]
struct LabelGroup {
    top: HashMap<String, usize>,
}

/// Cell positions for edge labels: the labels of all edges arriving at
/// one target are merged into a single grouped label — the distinct
/// conditions in the fixed order `error`, `fail`, route names
/// alphabetically, `always`, each ` ×N` when N > 1 edges carry it, joined
/// by ` · `. The group is drawn once on the target's arrival row
/// (`b.y - 1`) next to the `▼` arrows. Return edges are labelled one by
/// one on their departure row. When a label does not fit it is shortened
/// to its leading segments plus `…`.
fn collect_edge_labels(
    placed: &[PlacedBox],
    edge_paths: &[super::EdgePath],
    grid: &[Vec<u8>],
    total_height: usize,
    box_width: usize,
    theme: &Theme,
) -> HashMap<(usize, usize), (char, Color)> {
    let mut out = HashMap::new();
    let by_key: HashMap<&str, &PlacedBox> = placed.iter().map(|b| (b.key.as_str(), b)).collect();
    let mut groups: HashMap<&str, LabelGroup> = HashMap::new();
    for ((_, to, label), _, is_return) in edge_paths {
        if *is_return {
            continue;
        }
        let group = groups.entry(to.as_str()).or_default();
        if let Some(text) = label.as_deref() {
            *group.top.entry(text.to_string()).or_default() += 1;
        }
    }
    let mut ordered: Vec<(&str, LabelGroup)> = groups.into_iter().collect();
    ordered.sort_by(|a, b| a.0.cmp(b.0));
    for (to, group) in ordered {
        let Some(b) = by_key.get(to) else {
            continue;
        };
        if !group.top.is_empty() {
            let segments = ordered_segments(&group.top);
            let candidates = label_candidates(&segments, theme);
            place_top_label(
                &mut out,
                &candidates,
                b,
                placed,
                grid,
                total_height,
                box_width,
            );
        }
    }
    place_return_labels(&mut out, placed, edge_paths, grid, box_width, theme);
    out
}

/// FR6: each return edge's label sits on its own edge, beside the cell
/// where the edge leaves its source (the first cell of its path).
fn place_return_labels(
    out: &mut HashMap<(usize, usize), (char, Color)>,
    placed: &[PlacedBox],
    edge_paths: &[super::EdgePath],
    grid: &[Vec<u8>],
    box_width: usize,
    theme: &Theme,
) {
    let by_key: HashMap<&str, &PlacedBox> = placed.iter().map(|b| (b.key.as_str(), b)).collect();
    for ((from, _, label), path, is_return) in edge_paths {
        let (Some(text), true) = (label.as_deref(), *is_return) else {
            continue;
        };
        let (Some(src), Some(&(_, row))) = (by_key.get(from.as_str()), path.first()) else {
            continue;
        };
        if row >= grid.len() {
            continue;
        }
        let mut counts = HashMap::new();
        counts.insert(text.to_string(), 1usize);
        // FR6: a return label is never cut, so only its full form is tried;
        // when it does not fit on free cells it is not drawn at all.
        let mut candidates = label_candidates(&ordered_segments(&counts), theme);
        candidates.truncate(1);
        place_label_on_row(out, &candidates, row, src, placed, grid, box_width);
    }
}
pub(super) fn compose_canvas(
    placed: Vec<PlacedBox>,
    grid: &[Vec<u8>],
    edge_paths: &[super::EdgePath],
    layout: CanvasLayout,
    theme: &Theme,
    running_key: Option<&str>,
    tick: Option<u32>,
) -> (Vec<Line<'static>>, bool) {
    let CanvasLayout {
        total_height,
        box_width,
        ..
    } = layout;
    let edge_labels =
        collect_edge_labels(&placed, edge_paths, grid, total_height, box_width, theme);
    let mut row_boxes: Vec<Vec<(usize, Line<'static>)>> = vec![Vec::new(); total_height];
    for b in placed {
        let is_running = running_key == Some(b.key.as_str());
        let box_h = b.lines.len();
        let pulse_fg = if tick.is_some_and(|t| (t / 8) % 2 == 0) {
            theme.status_running
        } else {
            bright_accent(theme.status_running)
        };
        let solid_fg = bright_accent(theme.status_running);
        for (dy, line) in b.lines.into_iter().enumerate() {
            let line = if is_running && dy + 1 == box_h {
                running_badge_line(box_width, pulse_fg)
            } else {
                line
            };
            let line = if is_running && (dy == 0 || dy + 1 == box_h) {
                recolor_all(line, if tick.is_some() { pulse_fg } else { solid_fg })
            } else if is_running {
                recolor_vertical_edges(line, if tick.is_some() { pulse_fg } else { solid_fg })
            } else {
                line
            };
            row_boxes[b.y + dy].push((b.x, line));
        }
    }

    let active = active_path_cells(edge_paths, grid, running_key, &layout, tick, theme);
    let labels = edge_labels;
    let conn_style = Style::default().fg(theme.dim_text);
    let mut out = Vec::with_capacity(total_height);

    for y in 0..total_height {
        let mut items: Vec<(usize, usize, Vec<Span<'static>>)> = Vec::new();
        for (x, line) in std::mem::take(&mut row_boxes[y]) {
            items.push((x, box_width, line.spans));
        }
        let mut x = 0usize;
        while x < grid[y].len() {
            if grid[y][x] == 0 && !labels.contains_key(&(x, y)) {
                x += 1;
                continue;
            }
            let start = x;
            let mut spans = Vec::new();
            while x < grid[y].len() && (grid[y][x] != 0 || labels.contains_key(&(x, y))) {
                if let Some((Some(ch), color)) = active.get(&(x, y)) {
                    spans.push(Span::styled(ch.to_string(), Style::default().fg(*color)));
                    x += 1;
                } else if let Some((ch, color)) = labels.get(&(x, y)) {
                    spans.push(Span::styled(ch.to_string(), Style::default().fg(*color)));
                    x += 1;
                } else if let Some((_, color)) = active.get(&(x, y)) {
                    let glyph = connector_char(grid[y][x]);
                    spans.push(Span::styled(glyph.to_string(), Style::default().fg(*color)));
                    x += 1;
                } else {
                    x = push_plain_run(grid, y, x, &active, &labels, conn_style, &mut spans);
                }
            }
            items.push((start, x - start, spans));
        }
        items.sort_by_key(|(col, _, _)| *col);

        let mut spans = Vec::new();
        let mut cur_col = 0usize;
        for (col, width, item_spans) in items {
            if col > cur_col {
                spans.push(Span::raw(" ".repeat(col - cur_col)));
            }
            spans.extend(item_spans);
            cur_col = col + width;
        }
        out.push(Line::from(spans));
    }

    let anim_drawn = running_key.is_some() && tick.is_some();
    (out, anim_drawn)
}
