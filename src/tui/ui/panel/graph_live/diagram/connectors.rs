//! Orthogonal connector grid construction and lane routing for the live
//! graph diagram.
//!
//! Forward edges keep the solid rails: adjacent edges fan out on the gap
//! row below their rank and arrive through the top-centre `▼`, while edges
//! that skip ranks take a pair-keyed left-gutter lane. Return edges —
//! `fail`/`error` conditions and edges whose target sits on the same or an
//! earlier rank — are drawn dotted (`┆`/`┄`): every return edge into one
//! target shares a single target-keyed gutter lane and enters the target
//! box through a side arrow (`▶`/`◀`) on its first body row instead of the
//! top-centre `▼`.

use std::collections::{HashMap, HashSet};

use super::{PlacedBox, CONNECTOR_ROWS};

pub(super) const DIR_UP: u8 = 1 << 0;
pub(super) const DIR_DOWN: u8 = 1 << 1;
pub(super) const DIR_LEFT: u8 = 1 << 2;
pub(super) const DIR_RIGHT: u8 = 1 << 3;
pub(super) const DIR_ARROW: u8 = 1 << 4;
pub(super) const DIR_DOTTED: u8 = 1 << 5;

/// `(from, to, label)`, the routed cells, and whether the edge is a return
/// edge (dotted, side-entering).
pub(super) type EdgePath = ((String, String, Option<String>), Vec<(usize, usize)>, bool);

/// Collapsed forward-edge adjacency: source key ->
/// `(target key, edge label, is_fail_or_error)`.
pub(super) type NonBackEdges = HashMap<String, Vec<(String, Option<String>, bool)>>;

fn collect_adjacent_incoming(
    placed: &[PlacedBox],
    non_back_edges: &NonBackEdges,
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
        for (target_key, _, _) in targets {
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

/// A return edge is a `fail`/`error` edge or one whose target sits on the
/// same or an earlier rank — provided the target box leaves room for the
/// side entry (a row above it and a first body row inside the canvas) and
/// at least one side column exists beside the box.
fn is_return_edge(
    a: &PlacedBox,
    b: &PlacedBox,
    flag: bool,
    total_height: usize,
    box_width: usize,
    width: usize,
) -> bool {
    (flag || b.rank <= a.rank)
        && b.y >= 2
        && b.y + 1 < total_height
        && (b.x > 0 || b.x + box_width < width)
}

/// A side column is clear when its own cells are empty on the rows the
/// side segment crosses (`b.y - 1..=b.y + 1`) and no other box overlaps
/// the reserved `range` on those rows, so the arrow and its `fail` label
/// never collide with an adjacent node border.
fn side_col_clear(
    placed: &[PlacedBox],
    grid: &[Vec<u8>],
    b: &PlacedBox,
    col: usize,
    range: std::ops::RangeInclusive<usize>,
    box_width: usize,
) -> bool {
    let total = grid.len();
    let lo = b.y.saturating_sub(1);
    let hi = (b.y + 1).min(total.saturating_sub(1));
    for y in lo..=hi {
        if grid
            .get(y)
            .and_then(|row| row.get(col))
            .copied()
            .unwrap_or(0)
            != 0
        {
            return false;
        }
    }
    let (rs, re) = (*range.start(), *range.end());
    for p in placed {
        if p.key == b.key {
            continue;
        }
        let prow_lo = p.y;
        let prow_hi = p.y + p.lines.len().saturating_sub(1);
        if prow_hi < lo || prow_lo > hi {
            continue;
        }
        let p_lo = p.x;
        let p_hi = p.x + box_width;
        if p_lo <= re && p_hi >= rs {
            return false;
        }
    }
    true
}

/// The column just outside the target's left wall (`▶`) or right wall
/// (`◀`). The left column wins when it keeps two columns of clearance;
/// the right column is next when it keeps two; each falls back to a
/// single clear column. Returns `None` when the box spans the whole
/// canvas width.
fn pick_side_col(
    placed: &[PlacedBox],
    grid: &[Vec<u8>],
    b: &PlacedBox,
    box_width: usize,
    width: usize,
) -> Option<usize> {
    if b.x >= 3 {
        let left = b.x - 1;
        if side_col_clear(placed, grid, b, left, (left - 2)..=left, box_width) {
            return Some(left);
        }
    }
    let right = b.x + box_width;
    if right + 2 < width && side_col_clear(placed, grid, b, right, right..=(right + 2), box_width) {
        return Some(right);
    }
    if b.x > 0 {
        let left = b.x - 1;
        if side_col_clear(placed, grid, b, left, left..=left, box_width) {
            return Some(left);
        }
    }
    if right < width && side_col_clear(placed, grid, b, right, right..=right, box_width) {
        return Some(right);
    }
    None
}

/// Assigns gutter lane numbers from one counter shared by the forward
/// pair-keyed long-edge lanes and the return target-keyed lanes, so the
/// number of vertical lanes in the gutter never exceeds the number of
/// distinct edge targets.
#[derive(Default)]
struct LaneAllocator {
    count: usize,
    long: HashMap<(String, String), usize>,
    returns: HashMap<String, (usize, usize)>,
}

impl LaneAllocator {
    fn forward(&mut self, from: &str, to: &str) -> usize {
        let pair = (from.to_string(), to.to_string());
        match self.long.get(&pair) {
            Some(&lane) => lane,
            None => {
                let lane = self.count;
                self.count += 1;
                self.long.insert(pair, lane);
                lane
            }
        }
    }

    /// Lane and side column for one return target, assigned once and
    /// shared by every return edge into it.
    fn ret(
        &mut self,
        placed: &[PlacedBox],
        grid: &[Vec<u8>],
        target_key: &str,
        b: &PlacedBox,
        box_width: usize,
        width: usize,
    ) -> Option<(usize, usize)> {
        if let Some(&lane) = self.returns.get(target_key) {
            return Some(lane);
        }
        let side_col = pick_side_col(placed, grid, b, box_width, width)?;
        let lane = self.count;
        self.count += 1;
        self.returns
            .insert(target_key.to_string(), (lane, side_col));
        Some((lane, side_col))
    }
}

/// A return edge renders its dotted lane only when it touches the
/// focused node or a firing return; `None` hides every return gutter.
fn is_return_active(keys: Option<&HashSet<String>>, from: &str, to: &str) -> bool {
    keys.is_some_and(|k| k.contains(from) || k.contains(to))
}

/// Read-only context shared by every edge routed in one pass.
struct ConnectorCtx<'a> {
    placed: &'a [PlacedBox],
    by_key: &'a HashMap<&'a str, &'a PlacedBox>,
    non_back_edges: &'a NonBackEdges,
    back_edges: &'a NonBackEdges,
    adjacent_incoming: &'a HashSet<String>,
    solid_sources: &'a HashSet<&'a str>,
    rank_bottoms: &'a HashMap<usize, usize>,
    active_return_keys: Option<&'a HashSet<String>>,
    min_box_x: usize,
    width: usize,
    total_height: usize,
    box_width: usize,
}

/// One collapsed edge endpoint triple plus its DFS fail/error flag.
#[derive(Clone, Copy)]
struct EdgeRef<'a> {
    from: &'a str,
    target: &'a str,
    label: &'a Option<String>,
    flag: bool,
}

/// Geometry derived from the source box once per source rank row.
struct SourceGeom {
    ax: usize,
    a_below_y: usize,
    gap1_y: usize,
    gap2_y: usize,
    dotted_stub: bool,
}

pub(super) fn draw_connectors(
    placed: &[PlacedBox],
    non_back_edges: &NonBackEdges,
    back_edges: &NonBackEdges,
    width: usize,
    total_height: usize,
    box_width: usize,
    active_return_keys: Option<&HashSet<String>>,
) -> (Vec<Vec<u8>>, Vec<EdgePath>) {
    let mut grid = vec![vec![0u8; width]; total_height];
    let mut edge_paths: Vec<EdgePath> = Vec::new();
    let by_key: HashMap<&str, &PlacedBox> = placed.iter().map(|b| (b.key.as_str(), b)).collect();
    let min_box_x = placed.iter().map(|b| b.x).min().unwrap_or(0);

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

    // A source that emits at least one forward edge keeps a solid stem
    // below its box; a source whose edges are all returns drops a dotted
    // stub into the shared lane instead.
    let mut solid_sources: HashSet<&str> = HashSet::new();
    for a in placed {
        let Some(targets) = non_back_edges.get(a.key.as_str()) else {
            continue;
        };
        for (target_key, _, flag) in targets {
            let Some(b) = by_key.get(target_key.as_str()) else {
                continue;
            };
            if !is_return_edge(a, b, *flag, total_height, box_width, width) {
                solid_sources.insert(a.key.as_str());
            }
        }
    }

    let ctx = ConnectorCtx {
        placed,
        by_key: &by_key,
        non_back_edges,
        back_edges,
        adjacent_incoming: &adjacent_incoming,
        solid_sources: &solid_sources,
        rank_bottoms: &rank_bottoms,
        active_return_keys,
        min_box_x,
        width,
        total_height,
        box_width,
    };
    let mut lanes = LaneAllocator::default();
    for a in placed {
        route_source(&ctx, &mut lanes, &mut grid, &mut edge_paths, a);
    }

    (grid, edge_paths)
}

fn route_source(
    ctx: &ConnectorCtx<'_>,
    lanes: &mut LaneAllocator,
    grid: &mut [Vec<u8>],
    edge_paths: &mut Vec<EdgePath>,
    a: &PlacedBox,
) {
    let forward = ctx.non_back_edges.get(a.key.as_str());
    let back = ctx.back_edges.get(a.key.as_str());
    if forward.is_none() && back.is_none() {
        return;
    }
    let Some(&rank_bottom) = ctx.rank_bottoms.get(&a.y) else {
        return;
    };
    // gap1: vertical stems and long-edge departures; gap2: horizontal
    // fan-out/fan-in routing; b.y - 1: dedicated `▼` arrival row. The
    // last rank has no connector rows below its boxes, so forward edges
    // cannot depart there — return edges still can, through a side stub.
    let gap1_y = rank_bottom;
    let gap2_y = rank_bottom + 1;
    let geom = SourceGeom {
        ax: a.x + ctx.box_width / 2,
        a_below_y: a.y + a.lines.len(),
        gap1_y,
        gap2_y,
        dotted_stub: !ctx.solid_sources.contains(a.key.as_str()),
    };
    // Returns route before solid forwards: a forward run drawn afterwards
    // overlaps the return's departure row and clears its dotted marks, so a
    // shared cell can never render half-dotted.
    if let Some(targets) = back {
        for (target, label, flag) in targets {
            route_back_edge(
                ctx,
                lanes,
                grid,
                edge_paths,
                a,
                EdgeRef {
                    from: a.key.as_str(),
                    target,
                    label,
                    flag: *flag,
                },
                &geom,
            );
        }
    }
    if gap2_y < ctx.total_height {
        if let Some(targets) = forward {
            let mut returns = Vec::new();
            let mut forwards = Vec::new();
            for (target, label, flag) in targets {
                let edge = EdgeRef {
                    from: a.key.as_str(),
                    target,
                    label,
                    flag: *flag,
                };
                let is_return = ctx.by_key.get(target.as_str()).is_some_and(|&b| {
                    is_return_edge(a, b, *flag, ctx.total_height, ctx.box_width, ctx.width)
                });
                if is_return {
                    returns.push(edge);
                } else {
                    forwards.push(edge);
                }
            }
            for edge in returns.into_iter().chain(forwards) {
                route_edge(ctx, lanes, grid, edge_paths, a, edge, &geom);
            }
        }
    }
}

/// A DFS back edge always points at an earlier rank, so it is a return
/// edge: it shares the target's dotted lane and side arrow. When the
/// target leaves no room for a side entry the edge keeps the old
/// rendering — the `↺` line inside the target box and no connector —
/// rather than dropping a solid `▼` into a box above it.
fn route_back_edge(
    ctx: &ConnectorCtx<'_>,
    lanes: &mut LaneAllocator,
    grid: &mut [Vec<u8>],
    edge_paths: &mut Vec<EdgePath>,
    a: &PlacedBox,
    edge: EdgeRef<'_>,
    geom: &SourceGeom,
) {
    let Some(b) = ctx.by_key.get(edge.target) else {
        return;
    };
    if !is_return_edge(a, b, edge.flag, ctx.total_height, ctx.box_width, ctx.width) {
        return;
    }
    if !is_return_active(ctx.active_return_keys, a.key.as_str(), edge.target) {
        return;
    }
    let mut path = Vec::new();
    if route_return_lane(ctx, lanes, grid, &mut path, a, b, geom) {
        edge_paths.push((
            (a.key.clone(), edge.target.to_string(), edge.label.clone()),
            path,
            true,
        ));
    }
}

fn route_edge(
    ctx: &ConnectorCtx<'_>,
    lanes: &mut LaneAllocator,
    grid: &mut [Vec<u8>],
    edge_paths: &mut Vec<EdgePath>,
    a: &PlacedBox,
    edge: EdgeRef<'_>,
    geom: &SourceGeom,
) {
    let Some(b) = ctx.by_key.get(edge.target) else {
        return;
    };
    let mut path = Vec::new();
    let is_return = is_return_edge(a, b, edge.flag, ctx.total_height, ctx.box_width, ctx.width);
    if is_return && !is_return_active(ctx.active_return_keys, a.key.as_str(), edge.target) {
        return;
    }
    if is_return && route_return_lane(ctx, lanes, grid, &mut path, a, b, geom) {
        edge_paths.push((
            (a.key.clone(), edge.target.to_string(), edge.label.clone()),
            path,
            true,
        ));
        return;
    }
    route_forward(ctx, lanes, grid, &mut path, b, edge, geom);
    edge_paths.push((
        (a.key.clone(), edge.target.to_string(), edge.label.clone()),
        path,
        false,
    ));
}

/// The bottom-rank side stub leaves through the source's left wall on
/// its first body row: clear when no other box covering that row sits
/// left of `a` and no side arrow already occupies the span.
fn side_stub_clear(
    ctx: &ConnectorCtx<'_>,
    grid: &[Vec<u8>],
    a: &PlacedBox,
    row: usize,
    lo: usize,
    hi: usize,
) -> bool {
    let boxes_clear = ctx
        .placed
        .iter()
        .all(|p| p.key == a.key || row < p.y || row >= p.y + p.lines.len() || p.x >= a.x);
    let arrows_clear = (lo..=hi).all(|x| grid[row].get(x).copied().unwrap_or(0) & DIR_ARROW == 0);
    boxes_clear && arrows_clear
}

/// Dotted return route into the target's shared lane; returns `false`
/// when the target has no usable side column and the edge must fall back
/// to forward routing, or when a last-rank source has no clear side stub.
fn route_return_lane(
    ctx: &ConnectorCtx<'_>,
    lanes: &mut LaneAllocator,
    grid: &mut [Vec<u8>],
    path: &mut Vec<(usize, usize)>,
    a: &PlacedBox,
    b: &PlacedBox,
    geom: &SourceGeom,
) -> bool {
    let Some((lane, side_col)) = lanes.ret(
        ctx.placed,
        grid,
        b.key.as_str(),
        b,
        ctx.box_width,
        ctx.width,
    ) else {
        return false;
    };
    let gutter_x = ctx.min_box_x.saturating_sub(4 + lane * 4);
    let arrive_y = b.y - 1;
    let arrow_y = b.y + 1;
    if geom.gap2_y < ctx.total_height {
        // Normal departure: a short dotted stub below the source box
        // into the shared gutter lane.
        let stub = if geom.dotted_stub { DIR_DOTTED } else { 0 };
        for (y, row) in grid
            .iter_mut()
            .enumerate()
            .take(geom.gap1_y)
            .skip(geom.a_below_y)
        {
            row[geom.ax] |= DIR_UP | DIR_DOWN | stub;
            path.push((geom.ax, y));
        }
        grid[geom.gap1_y][geom.ax] |= DIR_UP | DIR_DOTTED;
        add_horizontal_segment(grid, path, geom.gap1_y, geom.ax, gutter_x, DIR_DOTTED);
        add_vertical_segment(grid, path, gutter_x, geom.gap1_y, arrive_y, DIR_DOTTED);
    } else {
        // Last rank: no connector row below the box, so the stub leaves
        // through the left wall on the first body row. Only the leftmost
        // box covering that row has a clear run to the gutter.
        let stub_row = a.y + 1;
        let src_side = a.x.wrapping_sub(1);
        if a.x == 0 || !side_stub_clear(ctx, grid, a, stub_row, gutter_x, src_side) {
            return false;
        }
        add_horizontal_segment(grid, path, stub_row, gutter_x, src_side, DIR_DOTTED);
        add_vertical_segment(grid, path, gutter_x, stub_row, arrive_y, DIR_DOTTED);
    }
    add_horizontal_segment(grid, path, arrive_y, gutter_x, side_col, DIR_DOTTED);
    add_vertical_segment(grid, path, side_col, arrive_y, arrow_y, DIR_DOTTED);
    let arrow = if side_col < b.x {
        DIR_ARROW | DIR_RIGHT
    } else {
        DIR_ARROW | DIR_LEFT
    };
    grid[arrow_y][side_col] |= arrow | DIR_UP | DIR_DOWN | DIR_DOTTED;
    path.push((side_col, arrow_y));
    true
}

fn route_forward(
    ctx: &ConnectorCtx<'_>,
    lanes: &mut LaneAllocator,
    grid: &mut [Vec<u8>],
    path: &mut Vec<(usize, usize)>,
    b: &PlacedBox,
    edge: EdgeRef<'_>,
    geom: &SourceGeom,
) {
    let bx = b.x + ctx.box_width / 2;
    let is_long = b.y > geom.gap2_y + 2;
    let stem_end = if is_long { geom.gap1_y } else { geom.gap2_y };
    for (y, row) in grid
        .iter_mut()
        .enumerate()
        .take(stem_end)
        .skip(geom.a_below_y)
    {
        row[geom.ax] |= DIR_UP | DIR_DOWN;
        path.push((geom.ax, y));
    }
    if is_long {
        // Long edge skipping at least one rank: its own left-gutter
        // lane keyed by the (source, target) pair, departing on gap1
        // so it never shares the next rank's `▼` row.
        let lane = lanes.forward(edge.from, edge.target);
        let gutter_x = ctx.min_box_x.saturating_sub(4 + lane * 4);
        let arrival_x = if ctx.adjacent_incoming.contains(edge.target) {
            bx.saturating_sub(2).max(b.x + 1)
        } else {
            bx
        };
        route_long_edge(
            grid,
            path,
            geom.ax,
            arrival_x,
            gutter_x,
            geom.gap1_y,
            b.y - 1,
        );
    } else {
        if b.y > 0 {
            grid[b.y - 1][bx] |= DIR_ARROW;
        }
        route_adjacent_edge(grid, path, geom.ax, bx, geom.gap2_y);
    }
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
    add_horizontal_segment(grid, path, gap_y, ax, gutter_x, 0);
    grid[gap_y][gutter_x] |= DIR_DOWN;
    for (y, row) in grid.iter_mut().enumerate().take(target_y).skip(gap_y + 1) {
        row[gutter_x] |= DIR_UP | DIR_DOWN;
        path.push((gutter_x, y));
    }
    grid[target_y][gutter_x] |= DIR_UP;
    add_horizontal_segment(grid, path, target_y, gutter_x, bx, 0);
    grid[target_y][bx] |= DIR_ARROW;
}

fn add_horizontal_segment(
    grid: &mut [Vec<u8>],
    path: &mut Vec<(usize, usize)>,
    y: usize,
    from: usize,
    to: usize,
    dotted: u8,
) {
    if from == to {
        path.push((from, y));
        return;
    }
    let (start, end) = if from <= to { (from, to) } else { (to, from) };
    for (x, cell) in grid[y].iter_mut().enumerate().take(end + 1).skip(start) {
        let dirs = if x == start {
            DIR_RIGHT
        } else if x == end {
            DIR_LEFT
        } else {
            DIR_LEFT | DIR_RIGHT
        };
        if dotted == 0 {
            // Solid runs keep shared cells solid: a forward horizontal must
            // not inherit the dotted mark a return run left on the same row.
            *cell &= !DIR_DOTTED;
        } else if *cell & (DIR_LEFT | DIR_RIGHT) == DIR_LEFT | DIR_RIGHT && *cell & DIR_DOTTED == 0
        {
            // A solid horizontal already owns this cell; keep it solid so
            // forward edges stay unchanged where the two runs overlap.
            *cell |= dirs;
            path.push((x, y));
            continue;
        }
        *cell |= dirs | dotted;
        path.push((x, y));
    }
}

fn add_vertical_segment(
    grid: &mut [Vec<u8>],
    path: &mut Vec<(usize, usize)>,
    x: usize,
    y_from: usize,
    y_to: usize,
    dotted: u8,
) {
    if y_from == y_to {
        return;
    }
    let (lo, hi) = if y_from < y_to {
        (y_from, y_to)
    } else {
        (y_to, y_from)
    };
    grid[y_from][x] |= (if y_to > y_from { DIR_DOWN } else { DIR_UP }) | dotted;
    grid[y_to][x] |= (if y_to > y_from { DIR_UP } else { DIR_DOWN }) | dotted;
    for (y, row) in grid.iter_mut().enumerate().take(hi).skip(lo + 1) {
        row[x] |= DIR_UP | DIR_DOWN | dotted;
        path.push((x, y));
    }
}

pub(super) fn connector_char(bits: u8) -> char {
    if bits & DIR_ARROW != 0 {
        // Side arrows carry the vertical bits of the dotted lane; a plain
        // `▼` never does, so stray horizontal bits cannot turn it into a
        // side arrow.
        if bits & (DIR_UP | DIR_DOWN) != 0 {
            if bits & DIR_RIGHT != 0 {
                return '▶';
            }
            if bits & DIR_LEFT != 0 {
                return '◀';
            }
        }
        return '▼';
    }
    let dirs = bits & (DIR_UP | DIR_DOWN | DIR_LEFT | DIR_RIGHT);
    if bits & DIR_DOTTED != 0 {
        match dirs {
            d if d == DIR_UP | DIR_DOWN => return '┆',
            d if d == DIR_LEFT | DIR_RIGHT => return '┄',
            _ => {}
        }
    }
    match dirs {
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
