//! Tests for dotted return edges: one shared lane per target, side
//! arrows on the first body row, and grouped edge labels.

use super::tests::{blank_state, edge, line_strings, node};
use super::*;

fn render(state: &GraphLiveState, width: u16) -> GraphLinesResult<'static> {
    diagram_lines(
        state,
        None,
        false,
        width,
        &Theme::classic(),
        &DiagramAnim {
            running_node_id: None,
            tick: None,
        },
    )
    .expect("diagram should render")
}

/// Distinct columns that contain the dotted vertical glyph `┆`.
fn dotted_columns(rows: &[String]) -> Vec<usize> {
    let mut cols = Vec::new();
    for row in rows {
        for (x, ch) in row.chars().enumerate() {
            if ch == '┆' && !cols.contains(&x) {
                cols.push(x);
            }
        }
    }
    cols.sort_unstable();
    cols
}

/// Label text may not be glued to another label: every occurrence must be
/// separated from the surrounding diagram by a space or its side arrow.
fn assert_label_isolated(rows: &[String], needle: &str) {
    for row in rows {
        let mut from = 0;
        while let Some(pos) = row[from..].find(needle) {
            let start = from + pos;
            let end = start + needle.len();
            let before = row[..start].chars().next_back();
            let after = row[end..].chars().next();
            assert!(
                before.is_none_or(|c| c == ' '),
                "label {needle:?} is glued on the left: {row:?}"
            );
            assert!(
                after.is_none_or(|c| c == ' ' || c == '▶' || c == '◀'),
                "label {needle:?} is glued on the right: {row:?}"
            );
            from = end;
        }
    }
}

fn side_arrows(rows: &[String]) -> usize {
    rows.iter()
        .map(|r| r.chars().filter(|&c| c == '▶' || c == '◀').count())
        .sum()
}

fn down_arrows(rows: &[String]) -> usize {
    rows.iter()
        .map(|r| r.chars().filter(|&c| c == '▼').count())
        .sum()
}

#[test]
fn many_error_edges_and_one_fail_share_one_dotted_lane_and_grouped_label() {
    // p -> r -> u1 -> u2 -> r: the last edge is a DFS back edge with a
    // `Pass` condition, so it is a return edge by rank alone. t receives
    // eleven `error` and one `fail` edges. Two return targets -> two
    // dotted lanes.
    let mut state = blank_state();
    state.effective_nodes = vec![
        node("p", 0),
        node("t", 13),
        node("u1", 14),
        node("u2", 15),
        node("r", 16),
    ];
    for i in 0..12 {
        state
            .effective_nodes
            .push(node(&format!("s{i}"), (i + 1) as i64));
    }
    let mut edges = vec![
        edge("ep", "p", "r", GraphEdgeCondition::Pass),
        edge("eru", "r", "u1", GraphEdgeCondition::Pass),
        edge("euu", "u1", "u2", GraphEdgeCondition::Pass),
        edge("eback", "u2", "r", GraphEdgeCondition::Pass),
    ];
    for i in 0..11 {
        edges.push(edge(
            &format!("e{i}"),
            &format!("s{i}"),
            "t",
            GraphEdgeCondition::Error,
        ));
    }
    edges.push(edge("ef", "s11", "t", GraphEdgeCondition::Fail));
    state.effective_edges = edges;

    // Wide panel: the 44-column box clamp leaves a real left gutter for
    // the two return lanes.
    let result = render(&state, 800);
    let rows = line_strings(&result);

    // One dotted gutter lane per return target: `t` and `r` -> exactly
    // two lane columns in the left margin (x < 100), left of the rank-0
    // boxes which start near column 102.
    let margin_lanes: Vec<usize> = dotted_columns(&rows)
        .into_iter()
        .filter(|&c| c < 100)
        .collect();
    assert_eq!(
        margin_lanes.len(),
        2,
        "expected exactly one dotted lane per return target: {rows:#?}"
    );

    // One shared side arrow per return target on its first body row.
    assert_eq!(
        side_arrows(&rows),
        2,
        "one side arrow per return target: {rows:#?}"
    );

    // Only the three forward pass edges of the p -> r -> u1 -> u2 chain
    // keep the top-centre arrow; return edges never use `▼`.
    assert_eq!(
        down_arrows(&rows),
        3,
        "return edges must not use ▼: {rows:#?}"
    );

    // Grouped label: eleven error + one fail -> `error ×11 · fail`,
    // drawn once on t's side row.
    let label_rows: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.contains("error ×11 · fail"))
        .map(|(y, _)| y)
        .collect();
    assert_eq!(label_rows.len(), 1, "grouped label drawn once: {rows:#?}");
    assert!(
        !rows.iter().any(|r| r.contains("error ×11 · fail ·")),
        "label must not glue extra segments: {rows:#?}"
    );
    // No two labels may be adjacent: the grouped label stands on its own,
    // and no pair of conditions is concatenated without a separator.
    assert_label_isolated(&rows, "error ×11 · fail");
    for glued in ["errorerror", "errorfail", "failerror", "failfail"] {
        assert!(
            !rows.iter().any(|r| r.contains(glued)),
            "labels must not be glued ({glued}): {rows:#?}"
        );
    }
}

#[test]
fn fail_and_route_back_edges_merge_into_one_grouped_label() {
    // a -> b -> c -> d with c -> b (route `normal`) and d -> b (`fail`):
    // both are DFS back edges into b, so both labels merge into
    // `fail · normal` on b's single shared side row.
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
    let result = render(&state, 120);
    let rows = line_strings(&result);
    let merged: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.contains("fail · normal"))
        .map(|(y, _)| y)
        .collect();
    assert_eq!(merged.len(), 1, "merged label drawn once: {rows:#?}");
    // Both back edges share one lane and one side arrow.
    assert_eq!(side_arrows(&rows), 1, "one shared side arrow: {rows:#?}");
    // Neither condition may appear glued separately anywhere.
    assert!(
        !rows
            .iter()
            .any(|r| r.contains("failnormal") || r.contains("normalfail")),
        "labels must be joined by ` · `, not glued: {rows:#?}"
    );
}

#[test]
fn forward_long_edge_stays_solid_where_return_run_overlaps() {
    // a -> b (`fail`, return) and a -> c (`pass`, long forward skipping
    // rank 1) leave the same rank-0 gap row: the return run is drawn first
    // and the forward run overlaps it collinearly. The shared cells must
    // stay solid `─`, never turn into the dotted `┄`.
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Fail),
        edge("e2", "b", "c", GraphEdgeCondition::Pass),
        edge("e3", "a", "c", GraphEdgeCondition::Pass),
    ];
    let rows = line_strings(&render(&state, 120));
    // Rank 0 is a single 3-line box, so row 3 is its shared departure row.
    let departure = &rows[3];
    assert!(
        departure.contains('─'),
        "forward long edge must keep its solid run: {rows:#?}"
    );
    assert!(
        !departure.contains('┄') && !departure.contains('┆'),
        "forward edge must not be dotted by the overlapping return run: {rows:#?}"
    );
}

#[test]
fn forward_only_graph_renders_byte_identical_to_before() {
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2), node("d", 3)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "a", "c", GraphEdgeCondition::Pass),
        edge("e3", "b", "d", GraphEdgeCondition::Pass),
        edge("e4", "c", "d", GraphEdgeCondition::Pass),
    ];
    let rows = line_strings(&render(&state, 80));
    let rendered = rows.join("\n");
    assert_eq!(rendered, EXPECTED_FORWARD_ONLY);
}

/// Golden output captured from the pre-change renderer: a forward-only
/// diamond must render byte-identical.
const EXPECTED_FORWARD_ONLY: &str = "                    ┌─────────────────────────────────────┐\n                    │  a                          [agent] │\n                    └─────────────────────────────────────┘\n                                       │\n                   ┌───────────────────┴────────────────────┐\n                   \u{25bc}                                        \u{25bc}\n┌─────────────────────────────────────┐  ┌─────────────────────────────────────┐\n│  b                          [agent] │  │  c                          [agent] │\n└─────────────────────────────────────┘  └─────────────────────────────────────┘\n                   │                                        │\n                   └───────────────────┬────────────────────┘\n                                       \u{25bc}\n                    ┌─────────────────────────────────────┐\n                    │  d                          [agent] │\n                    └─────────────────────────────────────┘";
