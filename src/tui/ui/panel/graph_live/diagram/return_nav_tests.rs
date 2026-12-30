//! Return navigation: the active node's return lane stays drawn whether the
//! node is reached by mouse hover, by auto-follow on the running node or by
//! manual focus; forward long jumps into one destination share one gutter
//! lane; forward connectors stay dim beside an active return (FR1 to FR5).

use super::return_lanes_tests::{
    arrowheads, assert_arrowheads_enter_cleanly, box_with_text, boxes,
};
use super::tests::{blank_state, edge, line_strings, node};
use super::*;

/// The three ways the owner can point at a node.
#[derive(Clone, Copy, Debug)]
enum Nav {
    Mouse,
    AutoFollow,
    Manual,
}

/// Renders with `source` as the active node under one navigation mode.
fn render(state: &GraphLiveState, source: &str, nav: Nav, width: u16) -> GraphLinesResult<'static> {
    let (highlighted, running, hovered, follow) = match nav {
        Nav::Mouse => (None, None, Some(source), false),
        Nav::AutoFollow => (None, Some(source), None, true),
        Nav::Manual => (Some(source), None, None, false),
    };
    diagram_lines(
        state,
        highlighted,
        follow,
        width,
        &Theme::classic(),
        &DiagramAnim {
            hovered_key: hovered,
            running_node_id: running,
            tick: None,
        },
    )
    .expect("diagram should render")
}

fn grid_of(result: &GraphLinesResult<'_>) -> Vec<Vec<char>> {
    line_strings(result)
        .iter()
        .map(|row| row.chars().collect())
        .collect()
}

/// The foreground colour of the cell at column `x` of row `y`.
fn fg_at(result: &GraphLinesResult<'_>, x: usize, y: usize) -> Option<ratatui::style::Color> {
    let line = result.lines.get(y)?;
    let mut col = 0;
    for span in &line.spans {
        let width = span.content.chars().count();
        if (col..col + width).contains(&x) {
            return span.style.fg;
        }
        col += width;
    }
    None
}

/// plan -> build -> review -> ship, with `ship -> build` on `fail`: one
/// return from `ship` into `build`.
fn return_fixture() -> GraphLiveState {
    let mut state = blank_state();
    state.effective_nodes = vec![
        node("plan", 0),
        node("build", 1),
        node("review", 2),
        node("ship", 3),
    ];
    state.effective_edges = vec![
        edge("e1", "plan", "build", GraphEdgeCondition::Pass),
        edge("e2", "build", "review", GraphEdgeCondition::Pass),
        edge("e3", "review", "ship", GraphEdgeCondition::Pass),
        edge("e4", "ship", "build", GraphEdgeCondition::Fail),
    ];
    state
}

/// Asserts the return `source -> target` enters `target` on one of its body
/// rows through a clean side arrow, and leaves no `↺ source` text behind.
fn assert_return_drawn(grid: &[Vec<char>], source: &str, target: &str, context: &str) {
    let rows: Vec<String> = grid.iter().map(|r| r.iter().collect()).collect();
    let arrows = arrowheads(grid);
    assert_eq!(
        arrows.len(),
        1,
        "{context}: one side arrow for the return: {rows:#?}"
    );
    let (_, top, _, bottom) = box_with_text(grid, target)
        .unwrap_or_else(|| panic!("{context}: box `{target}` missing: {rows:#?}"));
    let (_, y) = arrows[0];
    assert!(
        y > top && y < bottom,
        "{context}: return must enter `{target}`'s body: {rows:#?}"
    );
    let marker = format!("↺ {source}");
    assert!(
        !rows.iter().any(|r| r.contains(&marker)),
        "{context}: no `{marker}` text when the lane fits: {rows:#?}"
    );
    assert_arrowheads_enter_cleanly(grid);
}

#[test]
fn mouse_hover_draws_the_return_lane_of_the_hovered_node() {
    let result = render(&return_fixture(), "ship", Nav::Mouse, 120);
    assert_return_drawn(&grid_of(&result), "ship", "build", "mouse");
}

#[test]
fn auto_follow_draws_the_return_lane_of_the_running_node() {
    let result = render(&return_fixture(), "ship", Nav::AutoFollow, 120);
    assert_return_drawn(&grid_of(&result), "ship", "build", "auto-follow");
}

#[test]
fn manual_focus_draws_the_return_lane_of_the_highlighted_node() {
    let result = render(&return_fixture(), "ship", Nav::Manual, 120);
    assert_return_drawn(&grid_of(&result), "ship", "build", "manual");
}

#[test]
fn return_lane_is_the_same_under_every_navigation_mode_and_width() {
    for width in [120u16, 160] {
        for nav in [Nav::Mouse, Nav::AutoFollow, Nav::Manual] {
            let result = render(&return_fixture(), "ship", nav, width);
            let context = format!("{nav:?} at width {width}");
            assert_return_drawn(&grid_of(&result), "ship", "build", &context);
        }
    }
}

/// plan -> build -> review -> ship, plus two long jumps into `ship`:
/// `plan -> ship` and `build -> ship`, each skipping at least one rank.
fn long_jump_fixture() -> GraphLiveState {
    let mut state = blank_state();
    state.effective_nodes = vec![
        node("plan", 0),
        node("build", 1),
        node("review", 2),
        node("ship", 3),
    ];
    state.effective_edges = vec![
        edge("e1", "plan", "build", GraphEdgeCondition::Pass),
        edge("e2", "build", "review", GraphEdgeCondition::Pass),
        edge("e3", "review", "ship", GraphEdgeCondition::Pass),
        edge("e4", "plan", "ship", GraphEdgeCondition::Pass),
        edge("e5", "build", "ship", GraphEdgeCondition::Pass),
    ];
    state
}

/// FR3: the two long jumps into one destination share one gutter column
/// left of the boxes, instead of one column each.
#[test]
fn long_jumps_into_one_target_merge_into_one_gutter_lane() {
    for width in [120u16, 160] {
        let grid = grid_of(&render(&long_jump_fixture(), "ship", Nav::Manual, width));
        let rows: Vec<String> = grid.iter().map(|r| r.iter().collect()).collect();
        let left = boxes(&grid)
            .iter()
            .map(|b| b.0)
            .min()
            .expect("boxes must render");
        let lanes: Vec<usize> = (0..left)
            .filter(|&x| grid.iter().any(|row| matches!(row.get(x), Some('│' | '┆'))))
            .collect();
        assert_eq!(
            lanes.len(),
            1,
            "two jumps into `ship` must share one gutter lane at width {width}: {rows:#?}"
        );
    }
}

/// FR2: forward long jumps into three targets, plus one return from `e`
/// into `b`. Forward lanes give way, so the return keeps its lane.
fn crowded_gutter_fixture() -> GraphLiveState {
    let mut state = blank_state();
    state.effective_nodes = vec![
        node("alpha", 0),
        node("beta", 1),
        node("gamma", 2),
        node("delta", 3),
        node("omega", 4),
    ];
    state.effective_edges = vec![
        edge("e1", "alpha", "beta", GraphEdgeCondition::Pass),
        edge("e2", "beta", "gamma", GraphEdgeCondition::Pass),
        edge("e3", "gamma", "delta", GraphEdgeCondition::Pass),
        edge("e4", "delta", "omega", GraphEdgeCondition::Pass),
        edge("e5", "alpha", "gamma", GraphEdgeCondition::Pass),
        edge("e6", "beta", "delta", GraphEdgeCondition::Pass),
        edge("e7", "gamma", "omega", GraphEdgeCondition::Pass),
        edge("e8", "omega", "beta", GraphEdgeCondition::Fail),
    ];
    state
}

#[test]
fn active_return_keeps_its_lane_when_long_forward_edges_crowd_the_gutter() {
    for width in [120u16, 160, 200] {
        let result = render(&crowded_gutter_fixture(), "omega", Nav::Manual, width);
        let context = format!("crowded gutter at width {width}");
        assert_return_drawn(&grid_of(&result), "omega", "beta", &context);
    }
}

/// FR1 under every navigation mode: six returns into one target all keep
/// their lanes whether the target is hovered, followed or manually focused;
/// the middle sources leave through the gap beside their own box.
fn starvation_fixture() -> GraphLiveState {
    let mut state = blank_state();
    let mut nodes = vec![node("t", 0)];
    let mut edges = Vec::new();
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
    state
}

#[test]
fn every_return_into_a_crowded_target_routes_under_every_navigation_mode() {
    for nav in [Nav::Mouse, Nav::AutoFollow, Nav::Manual] {
        let result = render(&starvation_fixture(), "t", nav, 200);
        let grid = grid_of(&result);
        let rows: Vec<String> = grid.iter().map(|r| r.iter().collect()).collect();
        let context = format!("{nav:?} with six returns into `t`");
        assert!(
            !rows.iter().any(|r| r.contains('↺')),
            "{context}: no active return may fall back: {rows:#?}"
        );
        assert_eq!(
            arrowheads(&grid).len(),
            6,
            "{context}: one side arrow per return: {rows:#?}"
        );
        assert_arrowheads_enter_cleanly(&grid);
    }
}

/// FR2: the active return reserves its lane before any forward edge
/// routes, so it takes the innermost gutter lane (lane 0, nearest the
/// boxes) while the solid forward jumps give way outward. Without the
/// reservation the return would take the last lane, farthest out: the
/// return is still drawn, but it no longer wins the lane race.
#[test]
fn active_return_takes_the_innermost_gutter_lane() {
    let grid = grid_of(&render(
        &crowded_gutter_fixture(),
        "omega",
        Nav::Manual,
        120,
    ));
    let rows: Vec<String> = grid.iter().map(|r| r.iter().collect()).collect();
    let at = |x: usize, y: usize| grid.get(y).and_then(|r| r.get(x)).copied().unwrap_or(' ');
    let (_, top, _, bottom) = box_with_text(&grid, "beta").expect("box `beta` must render");
    let arrows: Vec<(usize, usize)> = arrowheads(&grid)
        .into_iter()
        .filter(|&(_, y)| y > top && y < bottom)
        .collect();
    assert_eq!(arrows.len(), 1, "one return arrow into `beta`: {rows:#?}");
    let (ax, ay) = arrows[0];
    let glyph = at(ax, ay);
    assert!(
        glyph == '▶' || glyph == '◀',
        "the return must side-enter `beta`: {rows:#?}"
    );
    let left_entry = glyph == '▶';
    // Walk the entry run outward from the arrowhead to the vertical shaft.
    let mut x = ax;
    loop {
        let nx = if left_entry {
            x.checked_sub(1).expect("entry run must reach a shaft")
        } else {
            x + 1
        };
        if at(nx, ay) != '┄' {
            break;
        }
        x = nx;
    }
    let shaft_x = if left_entry {
        x.checked_sub(1).expect("entry run must reach a shaft")
    } else {
        x + 1
    };
    // Solid forward shafts on the same side: columns with a vertical run.
    let edge = if left_entry {
        boxes(&grid)
            .iter()
            .map(|b| b.0)
            .min()
            .expect("boxes must render")
    } else {
        boxes(&grid)
            .iter()
            .map(|b| b.2)
            .max()
            .expect("boxes must render")
    };
    let width = grid.iter().map(Vec::len).max().unwrap_or(0);
    let range = if left_entry { 0..edge } else { edge + 1..width };
    let forward: Vec<usize> = range
        .filter(|&x| {
            grid.iter()
                .filter(|r| r.get(x).copied().unwrap_or(' ') == '│')
                .count()
                >= 3
        })
        .collect();
    assert!(
        !forward.is_empty(),
        "forward gutter lanes must render: {rows:#?}"
    );
    if left_entry {
        let nearest = *forward.iter().max().expect("forward lanes render");
        assert!(
            shaft_x > nearest,
            "return shaft {shaft_x} must sit nearer the boxes than every forward shaft \
             ({forward:?}): {rows:#?}"
        );
    } else {
        let nearest = *forward.iter().min().expect("forward lanes render");
        assert!(
            shaft_x < nearest,
            "return shaft {shaft_x} must sit nearer the boxes than every forward shaft \
             ({forward:?}): {rows:#?}"
        );
    }
}

/// FR5 and FR4: while a return is active, every forward `▼` keeps the
/// dim connector colour, so the return's accent is the only bright line.
#[test]
fn forward_arrows_stay_dim_beside_an_active_return() {
    let state = return_fixture();
    let result = render(&state, "build", Nav::Manual, 120);
    let grid = grid_of(&result);
    assert!(
        !arrowheads(&grid).is_empty(),
        "the return into `build` must be active"
    );
    let dim = Theme::classic().dim_text;
    let mut checked = 0;
    for (y, row) in grid.iter().enumerate() {
        for (x, &ch) in row.iter().enumerate() {
            if ch == '▼' {
                checked += 1;
                assert_eq!(
                    fg_at(&result, x, y),
                    Some(dim),
                    "forward arrow at ({x},{y}) must stay dim"
                );
            }
        }
    }
    assert!(checked > 0, "the fixture has forward arrows to check");
}
