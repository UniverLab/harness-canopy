//! Orthogonal connector grid construction and lane routing for the live
//! graph diagram.

use std::collections::{HashMap, HashSet};

use super::{PlacedBox, CONNECTOR_ROWS};

pub(super) const DIR_UP: u8 = 1 << 0;
pub(super) const DIR_DOWN: u8 = 1 << 1;
pub(super) const DIR_LEFT: u8 = 1 << 2;
pub(super) const DIR_RIGHT: u8 = 1 << 3;
pub(super) const DIR_ARROW: u8 = 1 << 4;

pub(super) type EdgePath = ((String, String, Option<String>), Vec<(usize, usize)>);

fn collect_adjacent_incoming(
    placed: &[PlacedBox],
    non_back_edges: &HashMap<String, Vec<(String, Option<String>)>>,
    by_key: &HashMap<&str, &PlacedBox>,
    rank_bottoms: &HashMap<usize, usize>,
) -> HashSet<String> {
    let mut adjacent_incoming = HashSet::new();
    for a in placed {
        let Some(targets) = non_back_edges.get(a.key.as_str()) else {
            continue;
        };
        let Some(&rank_bottom) = rank_bottoms.get(&a.y) else {
            continue;
        };
        for (target_key, _) in targets {
            let Some(b) = by_key.get(target_key.as_str()) else {
                continue;
            };
            if b.y == rank_bottom + CONNECTOR_ROWS {
                adjacent_incoming.insert(target_key.clone());
            }
        }
    }
    adjacent_incoming
}

pub(super) fn draw_connectors(
    placed: &[PlacedBox],
    non_back_edges: &HashMap<String, Vec<(String, Option<String>)>>,
    width: usize,
    total_height: usize,
    box_width: usize,
) -> (Vec<Vec<u8>>, Vec<EdgePath>) {
    let mut grid = vec![vec![0u8; width]; total_height];
    let mut edge_paths: Vec<EdgePath> = Vec::new();
    let by_key: HashMap<&str, &PlacedBox> = placed.iter().map(|b| (b.key.as_str(), b)).collect();
    let min_box_x = placed.iter().map(|b| b.x).min().unwrap_or(0);
    let mut long_lanes: HashMap<(String, String), usize> = HashMap::new();

    let mut rank_bottoms: HashMap<usize, usize> = HashMap::new();
    for b in placed {
        let bottom = b.y + b.lines.len();
        let entry = rank_bottoms.entry(b.y).or_insert(0);
        *entry = (*entry).max(bottom);
    }

    // Targets that also receive an edge from the rank directly above them.
    // A long-edge arrival into such a target shifts left so the two `▼`
    // arrows never share a column.
    let adjacent_incoming =
        collect_adjacent_incoming(placed, non_back_edges, &by_key, &rank_bottoms);

    for a in placed {
        let Some(targets) = non_back_edges.get(a.key.as_str()) else {
            continue;
        };
        let Some(&rank_bottom) = rank_bottoms.get(&a.y) else {
            continue;
        };
        // gap1: vertical stems and long-edge departures; gap2: horizontal
        // fan-out/fan-in routing; b.y - 1: dedicated `▼` arrival row.
        let gap1_y = rank_bottom;
        let gap2_y = rank_bottom + 1;
        if gap2_y >= total_height {
            continue;
        }
        let ax = a.x + box_width / 2;
        let a_below_y = a.y + a.lines.len();

        for (target_key, label) in targets {
            let Some(b) = by_key.get(target_key.as_str()) else {
                continue;
            };
            let bx = b.x + box_width / 2;
            let mut path = Vec::new();
            let is_long = b.y > gap2_y + 2;
            let stem_end = if is_long { gap1_y } else { gap1_y + 1 };
            for (y, row) in grid.iter_mut().enumerate().take(stem_end).skip(a_below_y) {
                row[ax] |= DIR_UP | DIR_DOWN;
                path.push((ax, y));
            }
            if is_long {
                // Long edge skipping at least one rank: its own left-gutter
                // lane keyed by the (source, target) pair, departing on gap1
                // so it never shares the next rank's `▼` row.
                let pair = (a.key.clone(), target_key.clone());
                let next_lane = long_lanes.len();
                let lane = *long_lanes.entry(pair).or_insert(next_lane);
                let gutter_x = min_box_x.saturating_sub(4 + lane * 4);
                let arrival_x = if adjacent_incoming.contains(target_key.as_str()) {
                    bx.saturating_sub(2).max(b.x + 1)
                } else {
                    bx
                };
                route_long_edge(
                    &mut grid,
                    &mut path,
                    ax,
                    arrival_x,
                    gutter_x,
                    gap1_y,
                    b.y - 1,
                );
            } else {
                if b.y > 0 {
                    grid[b.y - 1][bx] |= DIR_ARROW;
                }
                route_adjacent_edge(&mut grid, &mut path, ax, bx, gap2_y);
            }
            edge_paths.push(((a.key.clone(), target_key.clone(), label.clone()), path));
        }
    }

    (grid, edge_paths)
}

fn route_adjacent_edge(
    grid: &mut [Vec<u8>],
    path: &mut Vec<(usize, usize)>,
    ax: usize,
    bx: usize,
    gap2_y: usize,
) {
    if ax == bx {
        grid[gap2_y][ax] |= DIR_UP | DIR_DOWN;
        path.push((ax, gap2_y));
        return;
    }
    let (min_x, max_x) = if ax < bx { (ax, bx) } else { (bx, ax) };
    grid[gap2_y][ax] |= DIR_UP;
    grid[gap2_y][bx] |= DIR_DOWN;
    grid[gap2_y][min_x] |= DIR_RIGHT;
    grid[gap2_y][max_x] |= DIR_LEFT;
    for cell in &mut grid[gap2_y][(min_x + 1)..max_x] {
        *cell |= DIR_LEFT | DIR_RIGHT;
    }
    if ax < bx {
        path.extend((ax..=bx).map(|x| (x, gap2_y)));
    } else {
        path.extend((bx..=ax).rev().map(|x| (x, gap2_y)));
    }
}

pub(super) fn route_long_edge(
    grid: &mut [Vec<u8>],
    path: &mut Vec<(usize, usize)>,
    ax: usize,
    bx: usize,
    gutter_x: usize,
    gap_y: usize,
    target_y: usize,
) {
    grid[gap_y][ax] |= DIR_UP;
    add_horizontal_segment(grid, path, gap_y, ax, gutter_x);
    grid[gap_y][gutter_x] |= DIR_DOWN;
    for (y, row) in grid.iter_mut().enumerate().take(target_y).skip(gap_y + 1) {
        row[gutter_x] |= DIR_UP | DIR_DOWN;
        path.push((gutter_x, y));
    }
    grid[target_y][gutter_x] |= DIR_UP;
    add_horizontal_segment(grid, path, target_y, gutter_x, bx);
    grid[target_y][bx] |= DIR_ARROW;
}

fn add_horizontal_segment(
    grid: &mut [Vec<u8>],
    path: &mut Vec<(usize, usize)>,
    y: usize,
    from: usize,
    to: usize,
) {
    if from == to {
        path.push((from, y));
        return;
    }
    let (start, end) = if from <= to { (from, to) } else { (to, from) };
    for (x, cell) in grid[y].iter_mut().enumerate().take(end + 1).skip(start) {
        *cell |= if x == start {
            DIR_RIGHT
        } else if x == end {
            DIR_LEFT
        } else {
            DIR_LEFT | DIR_RIGHT
        };
        path.push((x, y));
    }
}

pub(super) fn connector_char(bits: u8) -> char {
    if bits & DIR_ARROW != 0 {
        return '▼';
    }
    match bits {
        b if b == DIR_UP | DIR_DOWN => '│',
        b if b == DIR_LEFT | DIR_RIGHT => '─',
        b if b == DIR_DOWN | DIR_RIGHT => '┌',
        b if b == DIR_DOWN | DIR_LEFT => '┐',
        b if b == DIR_UP | DIR_RIGHT => '└',
        b if b == DIR_UP | DIR_LEFT => '┘',
        b if b == DIR_UP | DIR_DOWN | DIR_RIGHT => '├',
        b if b == DIR_UP | DIR_DOWN | DIR_LEFT => '┤',
        b if b == DIR_DOWN | DIR_LEFT | DIR_RIGHT => '┬',
        b if b == DIR_UP | DIR_LEFT | DIR_RIGHT => '┴',
        b if b == DIR_UP | DIR_DOWN | DIR_LEFT | DIR_RIGHT => '┼',
        _ => ' ',
    }
}
