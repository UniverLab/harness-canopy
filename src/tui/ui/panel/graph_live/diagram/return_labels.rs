use std::collections::HashMap;

use ratatui::style::Color;

use super::{
    compose::{box_columns, in_box_cols, label_candidates, ordered_segments, place_label_on_row},
    connectors::{DIR_ARROW, DIR_DOWN, DIR_LEFT, DIR_RIGHT, DIR_UP},
    PlacedBox,
};
use crate::tui::ui::theme::Theme;

/// A return edge's lane, read off its path: the vertical gutter it runs
/// in, the column of the target's wall where it arrives, and that arrival
/// row.
#[derive(Clone, Copy)]
struct ReturnLane {
    gutter_x: usize,
    side_col: usize,
    arrival_y: usize,
}

/// Reads the lane off a return's path. The path ends on the arrival cell;
/// the arrival row's run reaches the gutter at its far end. `None` when
/// that run has no length.
fn return_lane(path: &[(usize, usize)]) -> Option<ReturnLane> {
    let &(side_col, arrival_y) = path.last()?;
    let gutter_x = path
        .iter()
        .filter(|&&(_, y)| y == arrival_y)
        .map(|&(x, _)| x)
        .max_by_key(|&x| x.abs_diff(side_col))?;
    (gutter_x != side_col).then_some(ReturnLane {
        gutter_x,
        side_col,
        arrival_y,
    })
}

/// Rows of the lane's own column, other than the arrival row, bottom
/// first.
fn lane_rows(path: &[(usize, usize)], lane: ReturnLane) -> Vec<usize> {
    let mut rows: Vec<usize> = path
        .iter()
        .filter(|&&(x, y)| x == lane.gutter_x && y != lane.arrival_y)
        .map(|&(_, y)| y)
        .collect();
    rows.sort_unstable_by(|a, b| b.cmp(a));
    rows.dedup();
    rows
}

/// The cells a label of `len` needs on the lane's row, as `(first, last,
/// start)`: the inclusive span and the column where the text starts. On
/// the lane's left the label ends one free column short of the lane; on
/// its right it starts one free column past the lane.
fn lane_label_span(lane: ReturnLane, len: usize) -> Option<(usize, usize, usize)> {
    if lane.gutter_x < lane.side_col {
        let first = lane.gutter_x.checked_sub(len + 2)?;
        Some((first, lane.gutter_x - 1, first + 1))
    } else {
        Some((
            lane.gutter_x + 1,
            lane.gutter_x + 2 + len,
            lane.gutter_x + 2,
        ))
    }
}

/// Draws `cand` on `row` beside the lane when every cell of its span is
/// free: no line, no box and no other label. Returns `false` otherwise.
fn place_lane_label(
    out: &mut HashMap<(usize, usize), (char, Color)>,
    cand: &[(char, Color)],
    row: usize,
    lane: ReturnLane,
    grid: &[Vec<u8>],
    placed: &[PlacedBox],
    box_width: usize,
) -> bool {
    const LINE_BITS: u8 = DIR_UP | DIR_DOWN | DIR_LEFT | DIR_RIGHT | DIR_ARROW;
    let Some((first, last, start)) = lane_label_span(lane, cand.len()) else {
        return false;
    };
    let box_cols = box_columns(placed, row, box_width);
    let free = |col: usize| {
        grid[row]
            .get(col)
            .is_some_and(|&cell| (cell & LINE_BITS) == 0)
            && !in_box_cols(&box_cols, col)
            && !out.contains_key(&(col, row))
    };
    if !(first..=last).all(free) {
        return false;
    }
    for (i, &(ch, color)) in cand.iter().enumerate() {
        out.insert((start + i, row), (ch, color));
    }
    true
}

/// Whether a return leaves its source through the left wall on the first
/// body row (the last-rank stub). Such a source has no forward exit.
fn leaves_by_stub(src: &PlacedBox, path: &[(usize, usize)]) -> bool {
    path.contains(&(src.x.wrapping_sub(1), src.y + 1))
}

fn row_has_label(out: &HashMap<(usize, usize), (char, Color)>, row: usize) -> bool {
    out.keys().any(|&(_, y)| y == row)
}

/// Departure-row placement for a source with a forward exit, as the
/// drawing always had it. Refused when the row already holds a label.
fn try_departure_row(
    out: &mut HashMap<(usize, usize), (char, Color)>,
    candidates: &[Vec<(char, Color)>],
    src: &PlacedBox,
    path: &[(usize, usize)],
    placed: &[PlacedBox],
    grid: &[Vec<u8>],
    box_width: usize,
) -> bool {
    let Some(&(_, row)) = path.first() else {
        return false;
    };
    row < grid.len()
        && !row_has_label(out, row)
        && place_label_on_row(out, candidates, row, src, placed, grid, box_width)
}

/// Lane placement: the first row of the return's own lane with room.
fn place_on_lane(
    out: &mut HashMap<(usize, usize), (char, Color)>,
    cand: &[(char, Color)],
    path: &[(usize, usize)],
    placed: &[PlacedBox],
    grid: &[Vec<u8>],
    box_width: usize,
) {
    let Some(lane) = return_lane(path) else {
        return;
    };
    let rows: Vec<usize> = lane_rows(path, lane)
        .into_iter()
        .filter(|&row| row < grid.len() && !row_has_label(out, row))
        .collect();
    for row in rows {
        if place_lane_label(out, cand, row, lane, grid, placed, box_width) {
            break;
        }
    }
}

/// FR6: each return edge's label sits beside its own lane, on a row of
/// that lane. Two labels never share a row. A source with a forward exit
/// keeps its departure-row label where that row is free; otherwise the
/// label goes beside its lane, and a label that fits nowhere is left out:
/// the target's `↺` marker stays.
pub(super) fn place_return_labels(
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
        let mut counts = HashMap::new();
        counts.insert(text.to_string(), 1usize);
        // FR6: a return label is never cut, so only its full form is tried.
        let mut candidates = label_candidates(&ordered_segments(&counts), theme);
        candidates.truncate(1);
        let Some(cand) = candidates.first().filter(|c| !c.is_empty()) else {
            continue;
        };
        let forward_src = by_key
            .get(from.as_str())
            .filter(|src| !leaves_by_stub(src, path));
        let departed = forward_src.is_some_and(|src| {
            try_departure_row(out, &candidates, src, path, placed, grid, box_width)
        });
        if !departed {
            place_on_lane(out, cand, path, placed, grid, box_width);
        }
    }
}
