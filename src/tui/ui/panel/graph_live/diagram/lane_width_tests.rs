//! Width fit for the live graph diagram: at every width the rendered body
//! stays inside the width, is not split by wrapping, and keeps each box
//! whole, so no connector lane takes a box column.
//!
//! Both graphs below have ranks that fill the whole row at the key widths:
//! a full row centers with left offset 0, which is exactly where the old
//! layout put the left gutter lane (column 0, over the box). The two-wide
//! graph fills 60 and 80; the three-wide graph fills 80, 94, 95 and 128.

use super::tests::{blank_state, edge, line_strings, node};
use super::*;

/// Glyphs a box wall or its corners are drawn with.
const BOX_WALLS: &[char] = &['┌', '┐', '└', '┘', '│', '─'];
/// Glyphs only connectors draw; none may land inside a box.
const CONNECTOR_ONLY: &[char] = &['▼', '▶', '◀', '┆', '┄', '┼'];

/// Ranks of two with a rank-skipping forward edge (`plan -> gates`) and
/// three returns, so the gutter lanes sit left of the leftmost box.
fn two_wide_graph() -> GraphLiveState {
    let mut state = blank_state();
    state.effective_nodes = ["plan", "lint", "check", "audit", "gates", "done"]
        .iter()
        .enumerate()
        .map(|(i, id)| node(id, i as i64))
        .collect();
    state.effective_edges = vec![
        edge("e1", "plan", "check", GraphEdgeCondition::Pass),
        edge("e2", "lint", "audit", GraphEdgeCondition::Pass),
        edge("e3", "check", "gates", GraphEdgeCondition::Pass),
        edge("e4", "audit", "done", GraphEdgeCondition::Pass),
        edge("e5", "plan", "gates", GraphEdgeCondition::Pass),
        edge("e6", "gates", "check", GraphEdgeCondition::Fail),
        edge("e7", "gates", "plan", GraphEdgeCondition::Fail),
        edge("e8", "audit", "lint", GraphEdgeCondition::Fail),
    ];
    state
}

/// Ranks of three with a rank-skipping forward edge (`plan -> gates`) and
/// three returns, so the gutter lanes sit left of the leftmost box.
fn three_wide_graph() -> GraphLiveState {
    let mut state = blank_state();
    state.effective_nodes = [
        "plan", "lint", "docs", "check", "audit", "review", "gates", "ops", "done",
    ]
    .iter()
    .enumerate()
    .map(|(i, id)| node(id, i as i64))
    .collect();
    state.effective_edges = vec![
        edge("e1", "plan", "check", GraphEdgeCondition::Pass),
        edge("e2", "lint", "audit", GraphEdgeCondition::Pass),
        edge("e3", "docs", "review", GraphEdgeCondition::Pass),
        edge("e4", "check", "gates", GraphEdgeCondition::Pass),
        edge("e5", "audit", "ops", GraphEdgeCondition::Pass),
        edge("e6", "review", "done", GraphEdgeCondition::Pass),
        edge("e7", "plan", "gates", GraphEdgeCondition::Pass),
        edge("e8", "gates", "check", GraphEdgeCondition::Fail),
        edge("e9", "gates", "plan", GraphEdgeCondition::Fail),
        edge("e10", "ops", "lint", GraphEdgeCondition::Fail),
    ];
    state
}

fn render(
    state: &GraphLiveState,
    focused: Option<&str>,
    width: u16,
) -> Option<GraphLinesResult<'static>> {
    diagram_lines(
        state,
        focused,
        false,
        width,
        &Theme::classic(),
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
}

fn cell(grid: &[Vec<char>], x: usize, y: usize) -> char {
    grid.get(y).and_then(|r| r.get(x)).copied().unwrap_or(' ')
}

/// Requirements 2 to 4 on a rendered diagram: every row fits the width,
/// the body has exactly as many rows as its boxes span (no wrap), and each
/// box's walls and interior hold no connector glyph.
fn assert_intact(result: &GraphLinesResult<'_>, width: u16) {
    let rows = line_strings(result);
    for (y, row) in rows.iter().enumerate() {
        let cols = row.chars().count();
        assert!(
            cols <= width as usize,
            "row {y} is {cols} columns wide at width {width}: {row:?}"
        );
    }
    let height = result
        .box_rects
        .iter()
        .map(|(_, _, y, _, h)| y + h)
        .max()
        .unwrap_or(0);
    assert_eq!(rows.len(), height, "diagram body wrapped at width {width}");

    let grid: Vec<Vec<char>> = rows.iter().map(|r| r.chars().collect()).collect();
    for (key, x, y, w, h) in &result.box_rects {
        for row in *y..y + h {
            let left = cell(&grid, *x, row);
            let right = cell(&grid, x + w - 1, row);
            assert!(
                BOX_WALLS.contains(&left) && BOX_WALLS.contains(&right),
                "box {key} has no wall at row {row}, width {width}"
            );
            for col in *x..x + w {
                let ch = cell(&grid, col, row);
                assert!(
                    !CONNECTOR_ONLY.contains(&ch),
                    "connector {ch:?} inside box {key} at ({col},{row}), width {width}"
                );
            }
        }
    }
}

/// Requirement 5: both graphs render intact at the six key widths, with no
/// focus and with each focus that routes returns.
#[test]
fn full_width_ranks_render_intact_at_key_widths() {
    let two = two_wide_graph();
    let three = three_wide_graph();
    for width in [60u16, 80, 94, 95, 128, 160] {
        for focused in [None, Some("plan"), Some("gates")] {
            for (name, state) in [("two-wide", &two), ("three-wide", &three)] {
                let result = render(state, focused, width)
                    .unwrap_or_else(|| panic!("{name} graph should render at width {width}"));
                assert_intact(&result, width);
            }
        }
    }
}

/// Requirement 1: the same guarantees hold at every width from the minimum
/// diagram width up. A width that falls back to the vertical list renders
/// no diagram, so it has nothing to check.
#[test]
fn full_width_ranks_stay_intact_at_every_width_from_the_minimum_up() {
    let two = two_wide_graph();
    let three = three_wide_graph();
    for width in MIN_DIAGRAM_WIDTH..=200 {
        for focused in [None, Some("plan"), Some("gates")] {
            for state in [&two, &three] {
                if let Some(result) = render(state, focused, width) {
                    assert_intact(&result, width);
                }
            }
        }
    }
}
