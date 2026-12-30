//! Dotted return-lane routing for the live graph diagram.
//!
//! Split out of `connectors` to keep each file under the lab's 800-code-line
//! limit. Covers the last-rank side stub, the gap-gutter fallback, departure
//! and entry selection, and the dotted lane itself.

use super::{
    add_horizontal_segment, add_vertical_segment, arrival_span_free, ConnectorCtx, LaneAllocator,
    PlacedBox, SourceGeom, DIR_ARROW, DIR_DOTTED, DIR_DOWN, DIR_LEFT, DIR_RIGHT, DIR_UP,
};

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

/// True when no box covers column `x` on `row`.
fn column_clear_of_boxes(ctx: &ConnectorCtx<'_>, x: usize, row: usize) -> bool {
    ctx.placed
        .iter()
        .all(|p| row < p.y || row >= p.y + p.lines.len() || x < p.x || x >= p.x + ctx.box_width)
}

/// Gutter columns in the free gaps beside the source box, nearest first:
/// left gap outward, then right gap outward. A source the far-side stub
/// cannot reach — a middle box whose same-rank siblings cover every body
/// row beside it — still leaves through its neighbour gap (FR1).
fn gap_gutters(ctx: &ConnectorCtx<'_>, a: &PlacedBox, stub_row: usize) -> Vec<usize> {
    let left = (0..a.x)
        .rev()
        .filter(|&x| column_clear_of_boxes(ctx, x, stub_row));
    let right =
        ((a.x + ctx.box_width)..ctx.width).filter(|&x| column_clear_of_boxes(ctx, x, stub_row));
    left.chain(right).collect()
}

/// True when the grid cell has none of the `mask` bits (no run, no arrow).
fn cell_free_of(grid: &[Vec<u8>], x: usize, y: usize, mask: u8) -> bool {
    grid.get(y).and_then(|r| r.get(x)).copied().unwrap_or(0) & mask == 0
}

/// True when column `gutter` can carry a return's vertical shaft from the
/// stub row up to the arrival row: no box covers it on any row in between
/// and no drawn cell owns it, so two returns never share a collinear run
/// and no arrowhead is crossed.
fn gap_shaft_clear(
    ctx: &ConnectorCtx<'_>,
    grid: &[Vec<u8>],
    gutter: usize,
    arrival_y: usize,
    stub_row: usize,
) -> bool {
    (arrival_y..=stub_row).all(|y| {
        column_clear_of_boxes(ctx, gutter, y)
            && cell_free_of(grid, gutter, y, DIR_UP | DIR_DOWN | DIR_ARROW)
    })
}

/// Plans a gap-gutter return through `gutter`: the wall it leaves and the
/// entry it takes. `None` when the shaft, the stub span or the entry run
/// is blocked.
fn gap_plan(
    ctx: &ConnectorCtx<'_>,
    grid: &[Vec<u8>],
    a: &PlacedBox,
    b: &PlacedBox,
    arrival_y: usize,
    stub_row: usize,
    gutter: usize,
) -> Option<(usize, Entry)> {
    if !gap_shaft_clear(ctx, grid, gutter, arrival_y, stub_row) {
        return None;
    }
    let wall = if gutter < a.x {
        a.x - 1
    } else {
        a.x + ctx.box_width
    };
    let (side_col, from_right) = if gutter < b.x {
        (b.x - 1, false)
    } else if gutter > b.x + ctx.box_width {
        (b.x + ctx.box_width, true)
    } else {
        return None;
    };
    let (slo, shi) = (wall.min(gutter), wall.max(gutter));
    let stub_clear =
        (slo..=shi).all(|x| cell_free_of(grid, x, stub_row, DIR_ARROW | DIR_LEFT | DIR_RIGHT));
    let (elo, ehi) = if gutter < side_col {
        (gutter, side_col)
    } else {
        (side_col, gutter)
    };
    // The arrowhead needs two straight run cells after it, so a gutter
    // beside the wall is no entry: the edge keeps its `↺` line instead.
    if gutter.abs_diff(side_col) < 3
        || !stub_clear
        || !arrival_span_free(ctx.placed, grid, arrival_y, elo, ehi, ctx.box_width)
    {
        return None;
    }
    let entry = Entry {
        side_col,
        gutter_x: gutter,
        from_right,
    };
    Some((wall, entry))
}

/// Last-rank fallback: leaves through the nearest gap gutter beside the
/// source instead of the far gutter, so every active return into one target
/// gets its lane even when siblings block the far side (FR1). False when no
/// gap column reaches the arrival row clear.
fn draw_gap_return(
    ctx: &ConnectorCtx<'_>,
    lanes: &mut LaneAllocator,
    grid: &mut [Vec<u8>],
    path: &mut Vec<(usize, usize)>,
    a: &PlacedBox,
    b: &PlacedBox,
    arrival_y: usize,
) -> bool {
    let stub_row = a.y + 1;
    let gutters = gap_gutters(ctx, a, stub_row);
    let plan = |gutter: usize| gap_plan(ctx, grid, a, b, arrival_y, stub_row, gutter);
    let found = gutters
        .into_iter()
        .find_map(|g| plan(g).map(|(w, e)| (w, g, e)));
    let Some((wall, gutter, entry)) = found else {
        return false;
    };
    add_horizontal_segment(grid, path, stub_row, wall, gutter, DIR_DOTTED);
    grid[stub_row][wall] |= DIR_LEFT | DIR_RIGHT;
    add_vertical_segment(grid, path, gutter, stub_row, arrival_y, DIR_DOTTED);
    draw_entry(grid, path, &entry, arrival_y);
    lanes.commit_arrival(b.key.as_str());
    true
}

/// Draws the last-rank side stub: a dotted run from the far gutter to the
/// source's left wall and up to the arrival row. False when the stub has no
/// clear run (a same-rank sibling covers it) or the entry comes from the
/// right, which has no wall stub on the last rank.
fn draw_far_stub(
    ctx: &ConnectorCtx<'_>,
    grid: &mut [Vec<u8>],
    path: &mut Vec<(usize, usize)>,
    a: &PlacedBox,
    entry: Entry,
    arrival_y: usize,
) -> bool {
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
    true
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
pub(super) fn route_return_lane(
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
    let entry = pick_entry(ctx, grid, b, arrival_y, lane);
    if geom.gap2_y < ctx.total_height {
        // Normal departure: a short dotted stub below the source box, then
        // along a gap row into the gutter (see `departure_for`).
        let Some(entry) = entry else {
            return false;
        };
        let Some(departure) = departure_for(grid, geom, a, ctx.box_width, entry, arrival_y) else {
            return false;
        };
        draw_departure(grid, path, geom, departure, entry.gutter_x, arrival_y);
        draw_entry(grid, path, &entry, arrival_y);
        lanes.commit_arrival(b.key.as_str());
        true
    } else if let Some(entry) = entry.filter(|&e| draw_far_stub(ctx, grid, path, a, e, arrival_y)) {
        // Last rank: no connector row below the box, so the stub leaves
        // through the left wall on the first body row.
        draw_entry(grid, path, &entry, arrival_y);
        lanes.commit_arrival(b.key.as_str());
        true
    } else {
        // Same-rank siblings may cover the far stub's run; the return then
        // leaves through the gap beside its own box (FR1).
        draw_gap_return(ctx, lanes, grid, path, a, b, arrival_y)
    }
}

/// The entry: one straight run on the arrival row, stopping one cell short
/// of the arrowhead, which points into the target's wall.
fn draw_entry(
    grid: &mut [Vec<u8>],
    path: &mut Vec<(usize, usize)>,
    entry: &Entry,
    arrival_y: usize,
) {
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
}
