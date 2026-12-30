//! Cell-level checks for return edges: each return enters its target on
//! its own body row through one straight run that ends at the arrowhead,
//! and an edge with a `fail` condition to a later node stays forward.

use super::tests::{blank_state, edge, line_strings, node};
use super::*;

/// The rendered diagram as one char grid per row, so `grid[y][x]` is the
/// cell at column `x` of row `y`.
fn render_grid(state: &GraphLiveState, focused: &str, width: u16) -> Vec<Vec<char>> {
    let result = diagram_lines(
        state,
        Some(focused),
        false,
        width,
        &Theme::classic(),
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .expect("diagram should render");
    line_strings(&result)
        .iter()
        .map(|row| row.chars().collect())
        .collect()
}

/// Every side arrowhead as `(x, y)`.
pub(super) fn arrowheads(grid: &[Vec<char>]) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    for (y, row) in grid.iter().enumerate() {
        for (x, &ch) in row.iter().enumerate() {
            if ch == '▶' || ch == '◀' {
                found.push((x, y));
            }
        }
    }
    found
}

fn is_horizontal_run(ch: char) -> bool {
    matches!(ch, '┄' | '─' | '┼')
}

/// FR1 and FR3 for every arrowhead on the grid: it touches a box wall on
/// a body row (`│`, never a border), and at least two cells of the run
/// lead into it on that same row.
pub(super) fn assert_arrowheads_enter_cleanly(grid: &[Vec<char>]) {
    for (x, y) in arrowheads(grid) {
        let (wall_x, run) = if grid[y][x] == '▶' {
            (x + 1, [x.checked_sub(1), x.checked_sub(2)])
        } else {
            (x.wrapping_sub(1), [Some(x + 1), Some(x + 2)])
        };
        assert_eq!(
            grid.get(y).and_then(|r| r.get(wall_x)).copied(),
            Some('│'),
            "arrowhead at ({x},{y}) must touch a box wall: {grid:?}"
        );
        for col in run.into_iter().flatten() {
            assert!(
                is_horizontal_run(grid[y][col]),
                "arrowhead at ({x},{y}) needs a straight run of two cells: {grid:?}"
            );
        }
    }
}

/// a -> b -> c -> d with c -> b (`normal`) and d -> b (`fail`): both
/// returns target b.
fn two_returns_into_b() -> GraphLiveState {
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2), node("d", 3)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "b", "c", GraphEdgeCondition::Pass),
        edge("e3", "c", "d", GraphEdgeCondition::Pass),
        edge(
            "e4",
            "c",
            "b",
            GraphEdgeCondition::Route("normal".to_string()),
        ),
        edge("e5", "d", "b", GraphEdgeCondition::Fail),
    ];
    state
}

#[test]
fn returns_into_one_target_each_enter_on_their_own_body_row() {
    let state = two_returns_into_b();
    let grid = render_grid(&state, "b", 160);
    let arrows = arrowheads(&grid);
    assert_eq!(arrows.len(), 2, "one arrowhead per return: {grid:?}");
    assert_ne!(arrows[0].1, arrows[1].1, "returns share a row: {grid:?}");
    assert_arrowheads_enter_cleanly(&grid);
}

#[test]
fn return_entry_is_clean_at_every_width_and_focus() {
    let state = two_returns_into_b();
    for width in [80u16, 120, 160, 200] {
        for focused in ["a", "b", "c", "d"] {
            let grid = render_grid(&state, focused, width);
            assert_arrowheads_enter_cleanly(&grid);
        }
    }
}

#[test]
fn fail_edge_to_a_later_node_renders_forward() {
    // a -> b is a `fail` edge, but b comes later: it is not a return.
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Fail),
        edge("e2", "b", "c", GraphEdgeCondition::Pass),
        edge("e3", "a", "c", GraphEdgeCondition::Pass),
    ];
    let grid = render_grid(&state, "a", 120);
    let rows: Vec<String> = grid.iter().map(|r| r.iter().collect()).collect();
    assert!(arrowheads(&grid).is_empty(), "no side arrow: {rows:#?}");
    assert!(
        !grid.iter().flatten().any(|&ch| ch == '┆' || ch == '┄'),
        "no dotted return lane: {rows:#?}"
    );
    assert!(
        rows.iter().any(|r| r.contains("fail")),
        "the fail label stays on its edge: {rows:#?}"
    );
}

/// FR6: the `fail` label of a return is whole, sits on free cells beside
/// its edge and touches no line, arrowhead or box.
#[test]
fn return_label_is_whole_and_on_free_cells() {
    let state = two_returns_into_b();
    for width in [120u16, 160, 200] {
        let grid = render_grid(&state, "d", width);
        let rows: Vec<String> = grid.iter().map(|r| r.iter().collect()).collect();
        let found = rows
            .iter()
            .enumerate()
            .find_map(|(y, r)| r.find("fail").map(|byte| (y, r[..byte].chars().count())));
        let (y, x) = found.unwrap_or_else(|| panic!("label `fail` must be whole: {rows:#?}"));
        for (col, &ch) in grid[y].iter().enumerate().take(x + 5).skip(x - 1) {
            if (x..x + 4).contains(&col) {
                assert!(
                    ch.is_alphabetic(),
                    "label cell {col} on row {y} is not text: {rows:#?}"
                );
            } else {
                assert!(
                    !matches!(
                        ch,
                        '▶' | '◀' | '│' | '─' | '┄' | '┆' | '┼' | '┌' | '┐' | '└' | '┘'
                    ),
                    "label touches a line at {col} on row {y}: {rows:#?}"
                );
            }
        }
    }
}

/// Route by tier with three implementer branches, a reviewer, an auditor
/// and gates; reviewer, auditor and gates return to implementer `i1`, and
/// `check` (the plan check) is entered again from reviewer and gates.
fn tiered_graph() -> GraphLiveState {
    let mut state = blank_state();
    state.effective_nodes = vec![
        node("plan", 0),
        node("check", 1),
        node("route", 2),
        node("i1", 3),
        node("i2", 3),
        node("i3", 3),
        node("reviewer", 4),
        node("auditor", 5),
        node("gates", 6),
    ];
    state.effective_edges = vec![
        edge("e1", "plan", "check", GraphEdgeCondition::Pass),
        edge("e2", "check", "route", GraphEdgeCondition::Pass),
        edge(
            "e3",
            "route",
            "i1",
            GraphEdgeCondition::Route("tier1".into()),
        ),
        edge(
            "e4",
            "route",
            "i2",
            GraphEdgeCondition::Route("tier2".into()),
        ),
        edge(
            "e5",
            "route",
            "i3",
            GraphEdgeCondition::Route("tier3".into()),
        ),
        edge("e6", "i1", "reviewer", GraphEdgeCondition::Pass),
        edge("e7", "i2", "reviewer", GraphEdgeCondition::Pass),
        edge("e8", "i3", "reviewer", GraphEdgeCondition::Pass),
        edge("e9", "reviewer", "auditor", GraphEdgeCondition::Pass),
        edge("e10", "auditor", "gates", GraphEdgeCondition::Pass),
        edge("e11", "reviewer", "i1", GraphEdgeCondition::Fail),
        edge("e12", "auditor", "i1", GraphEdgeCondition::Fail),
        edge("e13", "gates", "i1", GraphEdgeCondition::Fail),
        edge("e14", "reviewer", "check", GraphEdgeCondition::Fail),
        edge("e15", "gates", "check", GraphEdgeCondition::Fail),
    ];
    state
}

/// FR1 to FR6 cell by cell on the tiered graph, for every focused node at
/// widths 80, 120, 160 and 200.
#[test]
fn tiered_graph_entries_are_clean_for_every_focus_and_width() {
    let state = tiered_graph();
    for width in [80u16, 120, 160, 200] {
        for focused in [
            "plan", "check", "route", "i1", "i2", "i3", "reviewer", "auditor", "gates",
        ] {
            let grid = render_grid(&state, focused, width);
            assert_arrowheads_enter_cleanly(&grid);
        }
    }
}

/// FR1: every active return gets its own lane, even when six sources share
/// one rank and one target. The middle sources cannot reach the far gutter
/// past their siblings, so they leave through the gap beside their own box
/// and never fall back to the `↺` text.
#[test]
fn all_active_returns_into_one_target_route_their_own_lanes() {
    let mut state = blank_state();
    let mut nodes = vec![node("t", 0)];
    let mut edges = Vec::new();
    // t leads to each source, so each `fail` edge back into t is a return.
    for i in 0..6 {
        let name = format!("s{i}");
        nodes.push(node(&name, 1));
        edges.push(edge(
            &format!("out{i}"),
            "t",
            &name,
            GraphEdgeCondition::Pass,
        ));
        edges.push(edge(
            &format!("in{i}"),
            &name,
            "t",
            GraphEdgeCondition::Fail,
        ));
    }
    state.effective_nodes = nodes;
    state.effective_edges = edges;
    let grid = render_grid(&state, "t", 200);
    let rows: Vec<String> = grid.iter().map(|r| r.iter().collect()).collect();
    assert!(
        !rows.iter().any(|r| r.contains('↺')),
        "no active return may fall back to `↺`: {rows:#?}"
    );
    let arrows = arrowheads(&grid);
    assert_eq!(arrows.len(), 6, "one side arrow per return: {rows:#?}");
    let mut entry_rows: Vec<usize> = arrows.iter().map(|&(_, y)| y).collect();
    entry_rows.sort_unstable();
    entry_rows.dedup();
    assert_eq!(
        entry_rows.len(),
        6,
        "each return enters on its own body row: {rows:#?}"
    );
    assert_arrowheads_enter_cleanly(&grid);
}

/// FR3 and FR4: two returns that leave the same source to different
/// targets each get their own departure and lane, so neither falls back
/// to the `↺` text, and the forward edge keeps the source's centre column.
#[test]
fn two_returns_from_one_source_both_route_on_their_own_lanes() {
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2), node("d", 3)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "b", "c", GraphEdgeCondition::Pass),
        edge("e3", "c", "d", GraphEdgeCondition::Pass),
        edge("e4", "d", "b", GraphEdgeCondition::Fail),
        edge("e5", "d", "a", GraphEdgeCondition::Fail),
    ];
    for width in [120u16, 160, 200] {
        let grid = render_grid(&state, "d", width);
        let rows: Vec<String> = grid.iter().map(|r| r.iter().collect()).collect();
        assert!(
            !rows.iter().any(|r| r.contains("↺")),
            "no return may fall back at width {width}: {rows:#?}"
        );
        assert_eq!(
            arrowheads(&grid).len(),
            2,
            "one arrowhead per return at width {width}: {rows:#?}"
        );
        assert_arrowheads_enter_cleanly(&grid);
    }
}

/// A source with both a return and a long forward edge: the forward run
/// owns the shared gap row first, so the return must take a clear dotted
/// departure instead of being overwritten collinearly (FR3).
#[test]
fn return_departure_keeps_its_dotted_run_clear_of_the_forward_long_edge() {
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2), node("d", 3)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "b", "c", GraphEdgeCondition::Pass),
        edge("e3", "c", "d", GraphEdgeCondition::Pass),
        edge("e4", "b", "d", GraphEdgeCondition::Pass),
        edge("e5", "b", "a", GraphEdgeCondition::Fail),
    ];
    let grid = render_grid(&state, "b", 120);
    let b = box_with_text(&grid, "b").expect("source box `b` missing");
    let gap_rows = [b.3 + 1, b.3 + 2];
    assert!(
        gap_rows
            .iter()
            .any(|&y| grid.get(y).is_some_and(|row| row.contains(&'┄'))),
        "return must keep a dotted departure on a gap row: {grid:?}"
    );
    assert!(
        grid.get(b.3 + 1).is_some_and(|row| row.contains(&'─')),
        "the long forward edge keeps its solid run: {grid:?}"
    );
}

/// FR4: a return and a forward edge that leave the same box leave its
/// bottom wall at different columns. The forward edge keeps the centre
/// column; the return departs from another column of the wall.
#[test]
fn return_and_forward_leave_the_same_box_at_different_columns() {
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2), node("d", 3)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "b", "c", GraphEdgeCondition::Pass),
        edge("e3", "c", "d", GraphEdgeCondition::Pass),
        edge("e4", "b", "d", GraphEdgeCondition::Pass),
        edge("e5", "b", "a", GraphEdgeCondition::Fail),
    ];
    let grid = render_grid(&state, "b", 120);
    let (x0, _, x1, y1) = box_with_text(&grid, "b").expect("source box `b` missing");
    let centre = x0 + (x1 - x0).div_ceil(2);
    let stub_row = y1 + 1;
    let leaving: Vec<usize> = (x0 + 1..x1)
        .filter(|&x| cell(&grid, x, stub_row) != ' ')
        .collect();
    assert!(
        leaving.contains(&centre),
        "the forward edge must keep the centre column {centre}: {grid:?}"
    );
    assert!(
        leaving.len() >= 2,
        "the return must leave the box at its own column: {leaving:?} {grid:?}"
    );
}

/// The rendered grid as text, one trimmed line per row, as the fixtures
/// under `diagram/fixtures/` store it for a person to read.
fn snapshot(grid: &[Vec<char>]) -> String {
    grid.iter()
        .map(|r| r.iter().collect::<String>().trim_end().to_string() + "\n")
        .collect()
}

fn two_returns_from_one_source() -> GraphLiveState {
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2), node("d", 3)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "b", "c", GraphEdgeCondition::Pass),
        edge("e3", "c", "d", GraphEdgeCondition::Pass),
        edge("e4", "d", "b", GraphEdgeCondition::Fail),
        edge("e5", "d", "a", GraphEdgeCondition::Fail),
    ];
    state
}

/// Readable snapshots of the two graphs, kept as fixtures so a person can
/// read the lanes. A change to the routing must update them on purpose.
#[test]
fn snapshot_fixtures_match_the_rendered_graphs() {
    assert_eq!(
        snapshot(&render_grid(&tiered_graph(), "reviewer", 160)),
        include_str!("fixtures/tiered_w160_reviewer.txt")
    );
    assert_eq!(
        snapshot(&render_grid(&tiered_graph(), "gates", 120)),
        include_str!("fixtures/tiered_w120_gates.txt")
    );
    assert_eq!(
        snapshot(&render_grid(&two_returns_from_one_source(), "d", 160)),
        include_str!("fixtures/two_returns_w160_d.txt")
    );
    assert_eq!(
        snapshot(&render_grid(&two_returns_into_b(), "d", 160)),
        include_str!("fixtures/two_returns_into_b_w160_d.txt")
    );
    assert_eq!(
        snapshot(&render_grid(&two_returns_into_b(), "c", 120)),
        include_str!("fixtures/two_returns_into_b_w120_c.txt")
    );
}

fn cell(grid: &[Vec<char>], x: usize, y: usize) -> char {
    grid.get(y).and_then(|r| r.get(x)).copied().unwrap_or(' ')
}

/// Every box on the grid as `(x0, y0, x1, y1)`, found from its top-left
/// corner to the matching top-right and bottom-left corners. Distant
/// connector corners can align into corner pairs with no walls between
/// them (forward fan-outs bracketing a rank); those are not boxes, so both
/// sides must read as walls on every row they span.
pub(super) fn boxes(grid: &[Vec<char>]) -> Vec<(usize, usize, usize, usize)> {
    let mut found = Vec::new();
    for (y, row) in grid.iter().enumerate() {
        for (x, &ch) in row.iter().enumerate() {
            if ch != '┌' {
                continue;
            }
            let x1 = (x + 1..row.len()).find(|&c| row[c] == '┐');
            let y1 = (y + 1..grid.len()).find(|&r| cell(grid, x, r) == '└');
            if let (Some(x1), Some(y1)) = (x1, y1) {
                let walled = (y..=y1).all(|r| {
                    matches!(cell(grid, x, r), '│' | '┌' | '└')
                        && matches!(cell(grid, x1, r), '│' | '┐' | '┘')
                });
                if walled {
                    found.push((x, y, x1, y1));
                }
            }
        }
    }
    found
}

/// The box whose interior rows contain `needle` (its title text).
pub(super) fn box_with_text(
    grid: &[Vec<char>],
    needle: &str,
) -> Option<(usize, usize, usize, usize)> {
    boxes(grid).into_iter().find(|&(x0, y0, x1, y1)| {
        (y0 + 1..y1).any(|y| {
            let row: String = grid[y][x0 + 1..x1].iter().collect();
            row.contains(needle)
        })
    })
}

/// Whether `text` appears inside the box interior, not on its borders.
fn box_has_text(grid: &[Vec<char>], b: (usize, usize, usize, usize), text: &str) -> bool {
    let (x0, y0, x1, y1) = b;
    (y0 + 1..y1).any(|y| {
        let row: String = grid[y][x0 + 1..x1].iter().collect();
        row.contains(text)
    })
}

/// FR1, FR2 and FR3 on the whole grid: no dotted run along the row above a
/// box, no dotted cell inside a box, and every crossing reads as two
/// continuous lines.
fn assert_connector_rules(grid: &[Vec<char>]) {
    let boxes = boxes(grid);
    for &(x0, y0, x1, _) in &boxes {
        for x in x0..=x1 {
            assert_ne!(
                cell(grid, x, y0.wrapping_sub(1)),
                '┄',
                "dotted run above the box at ({x0},{y0}): {grid:?}"
            );
        }
    }
    for (y, row) in grid.iter().enumerate() {
        for (x, &ch) in row.iter().enumerate() {
            if ch == '┆' || ch == '┄' {
                let inside = boxes
                    .iter()
                    .any(|&(x0, y0, x1, y1)| (x0..=x1).contains(&x) && (y0..=y1).contains(&y));
                assert!(!inside, "dotted cell ({x},{y}) inside a box: {grid:?}");
            }
            if ch == '┼' {
                assert!(
                    cell(grid, x.wrapping_sub(1), y) != ' ' && cell(grid, x + 1, y) != ' ',
                    "crossing ({x},{y}) lost its horizontal line: {grid:?}"
                );
                assert!(
                    cell(grid, x, y.wrapping_sub(1)) != ' ' && cell(grid, x, y + 1) != ' ',
                    "crossing ({x},{y}) lost its vertical line: {grid:?}"
                );
            }
        }
    }
}

/// FR6: every `fail` label is whole, its cells are text, and the cells on
/// either side touch no line, arrowhead or box.
fn assert_labels_free(grid: &[Vec<char>]) {
    for (y, row) in grid.iter().enumerate() {
        for x in 0..row.len().saturating_sub(3) {
            if row[x..x + 4] != ['f', 'a', 'i', 'l'] {
                continue;
            }
            assert!(
                row[x..x + 4].iter().all(|c| c.is_alphabetic()),
                "label at ({x},{y}) is not text: {grid:?}"
            );
            for side in [x.checked_sub(1), Some(x + 4)].into_iter().flatten() {
                assert!(
                    !matches!(
                        cell(grid, side, y),
                        '▶' | '◀' | '│' | '─' | '┄' | '┆' | '┼' | '┌' | '┐' | '└' | '┘'
                    ),
                    "label at ({x},{y}) touches a line at column {side}: {grid:?}"
                );
            }
        }
    }
}

/// FR1 to FR6 cell by cell: every node focused in turn, at widths 80, 120,
/// 160 and 200, on the tiered graph and on both two-return graphs.
#[test]
fn return_rules_hold_for_every_focus_and_width() {
    let tiered_nodes = [
        "plan", "check", "route", "i1", "i2", "i3", "reviewer", "auditor", "gates",
    ];
    let two_nodes = ["a", "b", "c", "d"];
    let cases = [
        (tiered_graph(), tiered_nodes.as_slice()),
        (two_returns_into_b(), two_nodes.as_slice()),
        (two_returns_from_one_source(), two_nodes.as_slice()),
    ];
    for (state, nodes) in &cases {
        for width in [80u16, 120, 160, 200] {
            for focused in nodes.iter() {
                let grid = render_grid(state, focused, width);
                assert_arrowheads_enter_cleanly(&grid);
                assert_connector_rules(&grid);
                assert_labels_free(&grid);
            }
        }
    }
}

/// FR5: at widths where a lane fits, an active return is drawn instead of
/// keeping its `↺` marker inside the target box. The check is scoped to
/// the target box: the same source can feed another target whose inactive
/// return rightly keeps its summary.
#[test]
fn active_returns_do_not_fall_back_to_the_marker_when_the_lane_fits() {
    let state = tiered_graph();
    let nodes = [
        "plan", "check", "route", "i1", "i2", "i3", "reviewer", "auditor", "gates",
    ];
    let cases: &[(u16, &[(&str, &str)])] = &[
        (160, &[("reviewer", "check"), ("gates", "check")]),
        (
            200,
            &[
                ("reviewer", "check"),
                ("gates", "check"),
                ("reviewer", "i1"),
                ("auditor", "i1"),
                ("gates", "i1"),
            ],
        ),
    ];
    for (width, returns) in cases {
        for focused in nodes {
            let grid = render_grid(&state, focused, *width);
            for (src, target) in *returns {
                if *src != focused && *target != focused {
                    continue;
                }
                let b = box_with_text(&grid, target)
                    .unwrap_or_else(|| panic!("target box `{target}` missing: {grid:?}"));
                let marker = format!("↺ {src}");
                assert!(
                    !box_has_text(&grid, b, &marker),
                    "`{marker}` fell back at width {width}, focus {focused}: {grid:?}"
                );
            }
        }
    }
}

/// Crossings where two dotted returns meet: a `┼` with dotted cells on
/// both sides and above and below it.
fn dotted_crossings(grid: &[Vec<char>]) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    for (y, row) in grid.iter().enumerate() {
        for (x, &ch) in row.iter().enumerate() {
            if ch != '┼' {
                continue;
            }
            let h = cell(grid, x.wrapping_sub(1), y) == '┄' && cell(grid, x + 1, y) == '┄';
            let v = cell(grid, x, y.wrapping_sub(1)) == '┆' && cell(grid, x, y + 1) == '┆';
            if h && v {
                found.push((x, y));
            }
        }
    }
    found
}

/// FR3: `n4→n0` and `n4→n1` leave the same source and cross at a right
/// angle. The crossing is drawn with `┼`, and both lines continue on each
/// side of it, with both arrowheads still entering their targets.
#[test]
fn two_returns_that_cross_read_as_two_continuous_lines() {
    let mut state = blank_state();
    state.effective_nodes = (0..5).map(|i| node(&format!("n{i}"), i as i64)).collect();
    let mut edges: Vec<_> = (0..4)
        .map(|i| {
            edge(
                &format!("c{i}"),
                &format!("n{i}"),
                &format!("n{}", i + 1),
                GraphEdgeCondition::Pass,
            )
        })
        .collect();
    edges.push(edge("r0", "n4", "n0", GraphEdgeCondition::Fail));
    edges.push(edge("r1", "n4", "n1", GraphEdgeCondition::Fail));
    state.effective_edges = edges;
    for width in [120u16, 160, 200] {
        let grid = render_grid(&state, "n4", width);
        assert_eq!(
            arrowheads(&grid).len(),
            2,
            "both returns enter at width {width}: {grid:?}"
        );
        assert!(
            !dotted_crossings(&grid).is_empty(),
            "the returns must cross at width {width}: {grid:?}"
        );
        assert_connector_rules(&grid);
    }
}

/// A hovered box draws its returns the way a selected one does: the same
/// arrowheads, with the selection elsewhere (FR1, FR2).
#[test]
fn hovered_box_draws_its_returns_like_a_selected_one() {
    let state = two_returns_into_b();
    let hovered = diagram_lines(
        &state,
        Some("a"),
        false,
        160,
        &Theme::classic(),
        &DiagramAnim {
            running_node_id: None,
            tick: None,
            hovered_key: Some("b"),
        },
    )
    .expect("diagram should render");
    let hovered_grid: Vec<Vec<char>> = line_strings(&hovered)
        .iter()
        .map(|row| row.chars().collect())
        .collect();
    let selected_grid = render_grid(&state, "b", 160);
    assert_eq!(
        arrowheads(&hovered_grid).len(),
        2,
        "hovered returns must route: {hovered_grid:?}"
    );
    assert_eq!(arrowheads(&hovered_grid), arrowheads(&selected_grid));
}

/// FR1: the labels of two return lanes never share a row, whatever their
/// text: no row holds `fail` twice or `fail` beside `normal`, at 120 and 160
/// columns.
#[test]
fn return_labels_never_share_a_row() {
    let cases = [
        (tiered_graph(), "reviewer"),
        (two_returns_from_one_source(), "d"),
        (two_returns_into_b(), "d"),
        (two_returns_into_b(), "c"),
    ];
    for (state, focused) in cases {
        for width in [120u16, 160] {
            let grid = render_grid(&state, focused, width);
            for (y, row) in grid.iter().enumerate() {
                let text: String = row.iter().collect();
                assert!(
                    text.matches("fail").count() <= 1,
                    "two `fail` labels share row {y} at width {width}: {grid:?}"
                );
                assert!(
                    !(text.contains("fail") && text.contains("normal")),
                    "`fail` and `normal` share row {y} at width {width}: {grid:?}"
                );
            }
        }
    }
}

/// FR2: the lane leaving a last node reaches its box wall with no gap.
#[test]
fn last_node_return_lane_meets_its_wall_with_no_gap() {
    for width in [120u16, 160] {
        let grid = render_grid(&two_returns_into_b(), "d", width);
        let (x0, y0, _, _) = box_with_text(&grid, "› d").expect("box d must render");
        assert_eq!(
            cell(&grid, x0 - 1, y0 + 1),
            '┄',
            "gap between the return lane and d at width {width}: {grid:?}"
        );
    }
}

/// FR3: the label of that lane sits on the lane's side of the box, on the
/// lane's own row, with a free column before the lane.
#[test]
fn last_node_return_label_sits_on_the_lane_side() {
    for width in [120u16, 160] {
        let grid = render_grid(&two_returns_into_b(), "d", width);
        let (x0, y0, _, _) = box_with_text(&grid, "› d").expect("box d must render");
        let row = &grid[y0 + 1];
        let start = (0..row.len().saturating_sub(3))
            .find(|&x| row[x..x + 4] == ['f', 'a', 'i', 'l'])
            .unwrap_or_else(|| {
                panic!("`fail` must sit on d's lane row at width {width}: {grid:?}")
            });
        assert!(
            start + 4 + 2 <= x0,
            "`fail` must end two cells left of d's wall at width {width}: {grid:?}"
        );
    }
}

/// FR4: a return label that fits on no free row of its lane is left out,
/// the lane stays drawn, and the target keeps its `↺` marker. `normal`
/// from c to b at focus d has no room beside its lane (the `fail` lane
/// runs alongside it), so it is absent, at 120 columns.
#[test]
fn return_label_that_fits_nowhere_is_left_out() {
    let grid = render_grid(&two_returns_into_b(), "d", 120);
    let rows: Vec<String> = grid.iter().map(|r| r.iter().collect()).collect();
    assert!(
        !rows.iter().any(|r| r.contains("normal")),
        "no label may touch a line or box: {rows:#?}"
    );
    assert!(
        grid.iter().flatten().any(|&ch| ch == '┆'),
        "the lane must stay drawn without its label: {rows:#?}"
    );
    let b = box_with_text(&grid, "b").expect("box b must render");
    assert!(
        box_has_text(&grid, b, "↺ c"),
        "the target keeps its `↺` marker: {rows:#?}"
    );
}

/// FR4 at 160 columns: of two `fail` returns leaving d, the one with no room
/// beside its lane is left out, so only one `fail` is drawn.
#[test]
fn second_return_label_with_no_room_is_left_out_at_160() {
    let grid = render_grid(&two_returns_from_one_source(), "d", 160);
    let rows: Vec<String> = grid.iter().map(|r| r.iter().collect()).collect();
    let drawn = rows.iter().filter(|r| r.contains("fail")).count();
    assert_eq!(drawn, 1, "one `fail` label has no room: {rows:#?}");
}
