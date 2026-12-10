use std::collections::HashMap;

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use super::{connector_char, PlacedBox};
use crate::tui::ui::theme::Theme;

#[derive(Clone, Copy)]
pub(super) struct CanvasLayout {
    pub total_height: usize,
    pub box_width: usize,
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
    running_key: Option<&str>,
    tick: Option<u32>,
    theme: &Theme,
) -> HashMap<(usize, usize), (Option<char>, Color)> {
    let mut map: HashMap<(usize, usize), (Option<char>, Color)> = HashMap::new();
    let Some(rk) = running_key else {
        return map;
    };
    let accent = theme.status_running;
    let dim = dim_accent(accent, theme.dim_text);
    for ((from, to, _), path) in edge_paths {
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
    map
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

/// Cell positions for every non-`pass` edge label: each label is drawn on
/// its own branch's arrival row (`to.y - 1`), starting two columns right of
/// that branch's `▼` arrow, so it sits on the segment it belongs to instead
/// of centred over the split. Arrival rows carry only `▼` arrows (and, for
/// long edges, the horizontal run that ends at the arrow), never the corner
/// glyphs of the fan-out row, so labels here cannot overwrite a corner.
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
    for ((_, to, label), _) in edge_paths {
        let Some(text) = label.as_deref() else {
            continue;
        };
        let Some(b) = by_key.get(to.as_str()) else {
            continue;
        };
        if b.y == 0 {
            continue;
        }
        let row = b.y - 1;
        if row >= total_height || row >= grid.len() {
            continue;
        }
        let bx = b.x + box_width / 2;
        let len = text.chars().count();
        let width = grid[row].len();
        let mut start = bx.saturating_add(2);
        if start + len > width {
            if bx >= len + 3 {
                start = bx - len - 2;
            } else {
                continue;
            }
        }
        while start + len <= width && (start..start + len).any(|c| out.contains_key(&(c, row))) {
            start += 1;
        }
        if start + len > width {
            continue;
        }
        let color = label_style(text, theme);
        for (col, ch) in (start..).zip(text.chars()) {
            if col >= width {
                break;
            }
            let is_arrow = grid[row][col] & super::DIR_ARROW != 0;
            let is_corner_or_vert = grid[row][col] & (super::DIR_UP | super::DIR_DOWN) != 0;
            let in_box = by_key.values().any(|p| {
                row >= p.y && row < p.y + p.lines.len() && col >= p.x && col < p.x + box_width
            });
            if !is_arrow && !is_corner_or_vert && !in_box && !out.contains_key(&(col, row)) {
                out.insert((col, row), (ch, color));
            }
        }
    }
    out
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

    let active = active_path_cells(edge_paths, running_key, tick, theme);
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
