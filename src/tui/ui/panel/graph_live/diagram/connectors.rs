//! Orthogonal connector grid construction and lane routing for the live
//! graph diagram.
//!
//! Forward edges keep the solid rails: adjacent edges fan out on the gap
//! row below their rank and arrive through the top-centre `▼`, while edges
//! that skip ranks take a pair-keyed left-gutter lane. Return edges — edges
//! whose target sits on the same or an earlier rank — are drawn dotted
//! (`┆`/`┄`): each return owns a gutter lane and enters the target box on
//! its own body row through a side arrow (`▶`/`◀`) instead of the
//! top-centre `▼`. A `fail`/`error` condition only makes an edge a return
//! when its target is not later; otherwise it stays forward (FR8).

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

/// Collapsed forward-edge adjacency: source key -> `(target key, edge label)`.
pub(super) type NonBackEdges = HashMap<String, Vec<(String, Option<String>)>>;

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

/// A return edge is one whose target sits on the same or an earlier rank —
/// provided the target box leaves room for the side entry (a body row
/// inside the canvas) and a side column exists beside the box. The
/// `fail`/`error` condition alone never makes an edge a return (FR8).
fn is_return_edge(
    a: &PlacedBox,
    b: &PlacedBox,
    total_height: usize,
    box_width: usize,
    width: usize,
) -> bool {
    b.rank <= a.rank && b.y + 1 < total_height && (b.x > 0 || b.x + box_width < width)
}

/// True when every cell of `row` from `lo` to `hi` is free for a return
/// run: no box cell, no arrowhead and no other horizontal run.
fn arrival_span_free(
    placed: &[PlacedBox],
    grid: &[Vec<u8>],
    row: usize,
    lo: usize,
    hi: usize,
    box_width: usize,
) -> bool {
    let cells_free = (lo..=hi).all(|x| {
        grid.get(row).and_then(|r| r.get(x)).copied().unwrap_or(0)
            & (DIR_ARROW | DIR_LEFT | DIR_RIGHT)
            == 0
    });
    cells_free
        && placed
            .iter()
            .all(|p| row < p.y || row >= p.y + p.lines.len() || p.x > hi || p.x + box_width <= lo)
}

/// Assigns gutter lane numbers from one counter shared by the forward
/// pair-keyed long-edge lanes and the return target-keyed lanes, so the
/// number of vertical lanes in the gutter never exceeds the number of
/// distinct edge targets.
#[derive(Default)]
struct LaneAllocator {
    count: usize,
    long: HashMap<(String, String), usize>,
    /// Return gutter lane keyed by the (source, target) pair, so each
    /// return owns its own vertical run.
    returns: HashMap<(String, String), usize>,
    /// Number of returns already routed into each target; the next one
    /// arrives on the body row after them.
    arrivals: HashMap<String, usize>,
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

    /// Gutter lane for one return edge, keyed by its (source, target) pair.
    fn ret_lane(&mut self, from: &str, to: &str) -> usize {
        let pair = (from.to_string(), to.to_string());
        if let Some(&lane) = self.returns.get(&pair) {
            return lane;
        }
        let lane = self.count;
        self.count += 1;
        self.returns.insert(pair, lane);
        lane
    }

    /// Index of the next return to arrive at `target`: 0 for the first,
    /// 1 for the second, and so on. Committed only once routed.
    fn arrival_index(&self, target: &str) -> usize {
        self.arrivals.get(target).copied().unwrap_or(0)
    }

    fn commit_arrival(&mut self, target: &str) {
        *self.arrivals.entry(target.to_string()).or_insert(0) += 1;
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

/// One collapsed edge endpoint: source, target and the edge label.
#[derive(Clone, Copy)]
struct EdgeRef<'a> {
    from: &'a str,
    target: &'a str,
    label: &'a Option<String>,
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
) -> (Vec<Vec<u8>>, Vec<EdgePath>, usize) {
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
        for (target_key, _) in targets {
            let Some(b) = by_key.get(target_key.as_str()) else {
                continue;
            };
            if !is_return_edge(a, b, total_height, box_width, width) {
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

    (grid, edge_paths, lanes.count)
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
    // Solid forwards route before returns: a return departure must see the
    // cells forwards already own and take another departure or fall back,
    // so two edges never share a collinear run (FR3).
    let mut pending_returns = Vec::new();
    if geom.gap2_y < ctx.total_height {
        if let Some(targets) = forward {
            for (target, label) in targets {
                let edge = EdgeRef {
                    from: a.key.as_str(),
                    target,
                    label,
                };
                let is_return = ctx.by_key.get(target.as_str()).is_some_and(|&b| {
                    is_return_edge(a, b, ctx.total_height, ctx.box_width, ctx.width)
                });
                if is_return {
                    pending_returns.push(edge);
                } else {
                    route_edge(ctx, lanes, grid, edge_paths, a, edge, &geom);
                }
            }
        }
    }
    if let Some(targets) = back {
        for (target, label) in targets {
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
                },
                &geom,
            );
        }
    }
    for edge in pending_returns {
        route_edge(ctx, lanes, grid, edge_paths, a, edge, &geom);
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
    if !is_return_edge(a, b, ctx.total_height, ctx.box_width, ctx.width) {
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
    let is_return = is_return_edge(a, b, ctx.total_height, ctx.box_width, ctx.width);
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

/// Where one return's entry run comes from: the arrowhead column beside
/// the target's wall, the gutter column the run leaves from, and whether
/// that gutter lies right of the boxes.
#[derive(Clone, Copy)]
struct Entry {
    side_col: usize,
    gutter_x: usize,
    from_right: bool,
}

/// The entry for one return on `arrival_y`: the left wall when its run is
/// clear, otherwise the right wall (FR5). `None` when neither side is.
fn pick_entry(
    ctx: &ConnectorCtx<'_>,
    grid: &[Vec<u8>],
    b: &PlacedBox,
    arrival_y: usize,
    lane: usize,
) -> Option<Entry> {
    let bw = ctx.box_width;
    if b.x >= 1 {
        if let Some(gutter_x) = ctx.min_box_x.checked_sub(4 + lane * 4) {
            let side_col = b.x - 1;
            if arrival_span_free(ctx.placed, grid, arrival_y, gutter_x, side_col, bw) {
                return Some(Entry {
                    side_col,
                    gutter_x,
                    from_right: false,
                });
            }
        }
    }
    let side_col = b.x + bw;
    let right_edge = ctx.placed.iter().map(|p| p.x + bw).max().unwrap_or(0);
    let gutter_x = right_edge + 3 + lane * 4;
    let fits = side_col < ctx.width && gutter_x < ctx.width;
    (fits && arrival_span_free(ctx.placed, grid, arrival_y, side_col, gutter_x, bw)).then_some(
        Entry {
            side_col,
            gutter_x,
            from_right: true,
        },
    )
}

/// True when a return's departure stub, its gap-row run and its gutter run
/// touch no cell another edge already drew. A second return from the same
/// source would otherwise share its departure column or lay a collinear
/// run over the first, merging two edges (FR3); it falls back instead.
fn departure_clear(
    grid: &[Vec<u8>],
    geom: &SourceGeom,
    (dep_x, run_y): (usize, usize),
    gutter_x: usize,
    arrival_y: usize,
) -> bool {
    let stub_free = (geom.a_below_y..run_y).all(|y| grid[y][dep_x] & (DIR_UP | DIR_DOWN) == 0);
    let (lo, hi) = if dep_x < gutter_x {
        (dep_x, gutter_x)
    } else {
        (gutter_x, dep_x)
    };
    let run_free = (lo..=hi).all(|x| grid[run_y][x] & (DIR_LEFT | DIR_RIGHT) == 0);
    let gutter_free = (arrival_y..run_y).all(|y| grid[y][gutter_x] & (DIR_UP | DIR_DOWN) == 0);
    stub_free && run_free && gutter_free
}

/// Where a return leaves its source, as `(column, run row)`. The first
/// return takes the inner corner column on the gap row under the box; a
/// later return from the same source takes another interior column (never
/// the forward centre column, FR4) and runs along the next gap row, so its
/// run never lies over the first one's. `None` when no departure is clear.
fn departure_for(
    grid: &[Vec<u8>],
    geom: &SourceGeom,
    a: &PlacedBox,
    box_width: usize,
    entry: Entry,
    arrival_y: usize,
) -> Option<(usize, usize)> {
    let default = if entry.from_right {
        a.x + box_width - 2
    } else {
        a.x + 1
    };
    if departure_clear(
        grid,
        geom,
        (default, geom.gap1_y),
        entry.gutter_x,
        arrival_y,
    ) {
        return Some((default, geom.gap1_y));
    }
    (a.x + 1..a.x + box_width - 1)
        .filter(|&x| x != geom.ax && x != default)
        .find(|&x| departure_clear(grid, geom, (x, geom.gap2_y), entry.gutter_x, arrival_y))
        .map(|x| (x, geom.gap2_y))
}

/// Draws a return's departure: a dotted stub from below the source box down
/// to `run_y`, then one run along `run_y` to the gutter and up the gutter
/// to the arrival row.
fn draw_departure(
    grid: &mut [Vec<u8>],
    path: &mut Vec<(usize, usize)>,
    geom: &SourceGeom,
    (dep_x, run_y): (usize, usize),
    gutter_x: usize,
    arrival_y: usize,
) {
    let dotted_stub = if geom.dotted_stub { DIR_DOTTED } else { 0 };
    for (y, row) in grid.iter_mut().enumerate().take(run_y).skip(geom.a_below_y) {
        row[dep_x] |= DIR_UP | DIR_DOWN | dotted_stub;
        path.push((dep_x, y));
    }
    grid[run_y][dep_x] |= DIR_UP | DIR_DOTTED;
    add_horizontal_segment(grid, path, run_y, dep_x, gutter_x, DIR_DOTTED);
    add_vertical_segment(grid, path, gutter_x, run_y, arrival_y, DIR_DOTTED);
}

/// Dotted return route: it leaves the source through its own gutter lane
/// and enters the target on its own body row with one straight run that
/// ends at the arrowhead touching the target's wall. Returns `false` when
/// the target has no body row left for this return or no entry run is
/// clear; the caller then falls back (forward routing, or the `↺` line
/// for back edges).
fn route_return_lane(
    ctx: &ConnectorCtx<'_>,
    lanes: &mut LaneAllocator,
    grid: &mut [Vec<u8>],
    path: &mut Vec<(usize, usize)>,
    a: &PlacedBox,
    b: &PlacedBox,
    geom: &SourceGeom,
) -> bool {
    // Body rows of the target are `b.y + 1 ..= b.y + lines.len() - 2`.
    let k = lanes.arrival_index(b.key.as_str());
    if k + 2 >= b.lines.len() {
        return false;
    }
    let arrival_y = b.y + 1 + k;
    let lane = lanes.ret_lane(a.key.as_str(), b.key.as_str());
    let Some(entry) = pick_entry(ctx, grid, b, arrival_y, lane) else {
        return false;
    };
    if geom.gap2_y < ctx.total_height {
        // Normal departure: a short dotted stub below the source box, then
        // along a gap row into the gutter (see `departure_for`).
        let Some(departure) = departure_for(grid, geom, a, ctx.box_width, entry, arrival_y) else {
            return false;
        };
        draw_departure(grid, path, geom, departure, entry.gutter_x, arrival_y);
    } else {
        // Last rank: no connector row below the box, so the stub leaves
        // through the left wall on the first body row. Only the leftmost
        // box covering that row has a clear run to the gutter.
        let stub_row = a.y + 1;
        let src_side = a.x.wrapping_sub(1);
        if entry.from_right
            || a.x == 0
            || !side_stub_clear(ctx, grid, a, stub_row, entry.gutter_x, src_side)
        {
            return false;
        }
        add_horizontal_segment(grid, path, stub_row, entry.gutter_x, src_side, DIR_DOTTED);
        // The stub's end cell touches the wall, so the lane reaches the box
        // with no gap (the label then sits beside the lane, see compose.rs).
        grid[stub_row][src_side] |= DIR_LEFT | DIR_RIGHT;
        add_vertical_segment(grid, path, entry.gutter_x, stub_row, arrival_y, DIR_DOTTED);
    }
    // The entry: one straight run on the arrival row, stopping one cell
    // short of the arrowhead, which points into the target's wall.
    let (run_lo, run_hi, arrow_dir) = if entry.from_right {
        (entry.side_col, entry.gutter_x, DIR_LEFT)
    } else {
        (entry.gutter_x, entry.side_col, DIR_RIGHT)
    };
    add_horizontal_segment(grid, path, arrival_y, run_lo, run_hi, DIR_DOTTED);
    // The arrowhead cell carries only its own direction, so it reads as
    // `▶` on a left wall and `◀` on a right one.
    grid[arrival_y][entry.side_col] = DIR_ARROW | arrow_dir | DIR_UP | DIR_DOWN | DIR_DOTTED;
    path.push((entry.side_col, arrival_y));
    lanes.commit_arrival(b.key.as_str());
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
