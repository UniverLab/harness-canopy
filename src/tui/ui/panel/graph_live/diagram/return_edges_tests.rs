//! Tests for dotted return edges: one shared lane per target, side
//! arrows on the first body row, and grouped edge labels.

use super::tests::{blank_state, edge, line_strings, node};
use super::*;

fn render(state: &GraphLiveState, width: u16) -> GraphLinesResult<'static> {
    render_focused(state, None, None, width)
}

fn render_focused(
    state: &GraphLiveState,
    highlighted: Option<&str>,
    running: Option<&str>,
    width: u16,
) -> GraphLinesResult<'static> {
    diagram_lines(
        state,
        highlighted,
        false,
        width,
        &Theme::classic(),
        &DiagramAnim {
            running_node_id: running,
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

/// Label text may not be glued to another label or a box border: every
/// occurrence must be separated from the surrounding diagram by a space
/// or its side arrow, which a side label hugs directly by design.
fn assert_label_isolated(rows: &[String], needle: &str) {
    for row in rows {
        let mut from = 0;
        while let Some(pos) = row[from..].find(needle) {
            let start = from + pos;
            let end = start + needle.len();
            let before = row[..start].chars().next_back();
            let after = row[end..].chars().next();
            assert!(
                before.is_none_or(|c| c == ' ' || c == '▶' || c == '◀'),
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
    // the return lane. Focusing `t` illuminates only its own return
    // edges; the unfocused `u2 -> r` back edge stays hidden, and the
    // two-column clearance rule picks `t`'s right wall (`◀`) because its
    // rank neighbour `r` crowds the left side.
    let result = render_focused(&state, Some("t"), None, 800);
    let rows = line_strings(&result);

    // Exactly one dotted gutter lane in the left margin (x < 100) for the
    // focused target; the unfocused return target draws none.
    let margin_lanes: Vec<usize> = dotted_columns(&rows)
        .into_iter()
        .filter(|&c| c < 100)
        .collect();
    assert_eq!(
        margin_lanes.len(),
        1,
        "expected exactly one dotted lane for the focused target: {rows:#?}"
    );

    // One shared side arrow for the focused target on its first body row.
    assert_eq!(
        side_arrows(&rows),
        1,
        "one side arrow for the focused target: {rows:#?}"
    );
    assert!(
        rows.iter().any(|r| r.contains('◀')),
        "focused return must side-enter through the clear right wall: {rows:#?}"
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
    let result = render_focused(&state, Some("b"), None, 120);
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
    let rows = line_strings(&render_focused(&state, Some("b"), None, 120));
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

#[test]
fn resting_diagram_hides_all_return_gutters_but_keeps_forward_rails() {
    // a -> b -> c -> d with c -> b and d -> b (`fail`): both are return
    // edges, so at rest no dotted lanes, side arrows, or floating fail
    // labels may appear — while forward `▼` rails and the in-node `↺`
    // summaries stay intact.
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2), node("d", 3)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "b", "c", GraphEdgeCondition::Pass),
        edge("e3", "c", "d", GraphEdgeCondition::Pass),
        edge("e4", "c", "b", GraphEdgeCondition::Fail),
        edge("e5", "d", "b", GraphEdgeCondition::Fail),
    ];
    let rows = line_strings(&render(&state, 120));
    assert!(
        !rows.iter().any(|r| r.contains('┆') || r.contains('┄')),
        "resting diagram must draw no dotted return lanes: {rows:#?}"
    );
    assert_eq!(
        side_arrows(&rows),
        0,
        "resting diagram must draw no side arrows: {rows:#?}"
    );
    assert!(
        !rows.iter().any(|r| r.contains("fail")),
        "resting diagram must draw no floating fail labels: {rows:#?}"
    );
    assert_eq!(
        down_arrows(&rows),
        3,
        "forward ▼ rails must stay intact: {rows:#?}"
    );
    for summary in ["↺ c", "↺ d"] {
        assert!(
            rows.iter().any(|r| r.contains(summary)),
            "in-node {summary:?} summary must stay intact: {rows:#?}"
        );
    }
}

#[test]
fn focused_node_illuminates_only_its_return_edge_with_clearance() {
    // a -> b -> c -> d with d -> b (`fail`): focusing `b` draws only
    // that dotted return in bright accent, while the forward `▼` rails
    // keep their dim style and no box border crowds the side arrow.
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2), node("d", 3)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "b", "c", GraphEdgeCondition::Pass),
        edge("e3", "c", "d", GraphEdgeCondition::Pass),
        edge("e4", "d", "b", GraphEdgeCondition::Fail),
    ];
    let theme = Theme::classic();
    let result = render_focused(&state, Some("b"), None, 120);
    let rows = line_strings(&result);
    assert_eq!(
        side_arrows(&rows),
        1,
        "only the focused node's return edge may side-enter: {rows:#?}"
    );
    let expected = super::compose::bright_accent(theme.status_running);
    for line in &result.lines {
        for span in &line.spans {
            if span.style.fg == Some(expected) {
                // Dotted straight runs, side arrows, and junctions render
                // as connector glyphs; the last-rank stub's wall-touch
                // endpoint is a dotted cell that renders blank.
                assert!(
                    span.content
                        .chars()
                        .all(|c| c == ' ' || "┆┄▶◀│─┌┐└┘├┤┬┴┼".contains(c)),
                    "bright accent must mark only return connector cells: {span:?}"
                );
            }
        }
    }
    assert!(
        result
            .lines
            .iter()
            .flat_map(|l| &l.spans)
            .any(|s| (s.content.contains('▶') || s.content.contains('◀'))
                && s.style.fg == Some(expected)),
        "focused side arrow must use bright accent: {rows:#?}"
    );
    assert!(
        !result
            .lines
            .iter()
            .flat_map(|l| &l.spans)
            .any(|s| s.content.contains('▼') && s.style.fg == Some(expected)),
        "forward ▼ rails must not use the focused-return accent: {rows:#?}"
    );
    // At least two columns of horizontal clearance outside the side
    // arrow hold no adjacent node border (labels may hug the arrow).
    let arrow_row = rows
        .iter()
        .find(|r| r.contains('▶') || r.contains('◀'))
        .expect("side arrow row must exist");
    let cells: Vec<char> = arrow_row.chars().collect();
    let (pos, outboard) = match cells.iter().position(|&c| c == '▶') {
        Some(i) => (i, vec![i.saturating_sub(2), i.saturating_sub(1)]),
        None => {
            let i = cells.iter().position(|&c| c == '◀').unwrap();
            (i, vec![i + 1, i + 2])
        }
    };
    assert!(pos > 0, "arrow must not sit at the canvas edge");
    for col in outboard {
        let ch = cells[col];
        assert!(
            !"│┌┐└┘├┤┬┴┼─".contains(ch),
            "clearance column {col} must hold no node border, found {ch:?}: {arrow_row:?}"
        );
    }
}

#[test]
fn active_return_stays_visible_when_another_node_is_focused() {
    // a -> b -> c -> d with c -> b (`fail`). Highlighting unrelated `d`
    // hides the return — unless `c -> b` is actively firing, either as
    // the running node or as the failed current node of a running graph.
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2), node("d", 3)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "b", "c", GraphEdgeCondition::Pass),
        edge("e3", "c", "d", GraphEdgeCondition::Pass),
        edge("e4", "c", "b", GraphEdgeCondition::Fail),
    ];
    let hidden = line_strings(&render_focused(&state, Some("d"), None, 120));
    assert_eq!(
        side_arrows(&hidden),
        0,
        "unfocused, non-firing return must stay hidden: {hidden:#?}"
    );
    let firing = line_strings(&render_focused(&state, Some("d"), Some("c"), 120));
    assert_eq!(
        side_arrows(&firing),
        1,
        "running return must stay visible under another focus: {firing:#?}"
    );
    assert!(
        firing.iter().any(|r| r.contains("fail")),
        "firing return label must stay visible: {firing:#?}"
    );

    let mut failed = blank_state();
    failed.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2), node("d", 3)];
    failed.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "b", "c", GraphEdgeCondition::Pass),
        edge("e3", "c", "d", GraphEdgeCondition::Pass),
        edge("e4", "c", "b", GraphEdgeCondition::Fail),
    ];
    failed.current_node_id = Some("c".to_string());
    failed.current_node_status = Some(GraphRunStatus::Fail);
    let failed_rows = line_strings(&render_focused(&failed, Some("d"), None, 120));
    assert_eq!(
        side_arrows(&failed_rows),
        1,
        "failed current return must stay visible under another focus: {failed_rows:#?}"
    );
}

/// Golden output captured from the pre-change renderer: a forward-only
/// diamond must render byte-identical.
const EXPECTED_FORWARD_ONLY: &str = "                    ┌─────────────────────────────────────┐\n                    │  a                          [agent] │\n                    └─────────────────────────────────────┘\n                                       │\n                   ┌───────────────────┴────────────────────┐\n                   \u{25bc}                                        \u{25bc}\n┌─────────────────────────────────────┐  ┌─────────────────────────────────────┐\n│  b                          [agent] │  │  c                          [agent] │\n└─────────────────────────────────────┘  └─────────────────────────────────────┘\n                   │                                        │\n                   └───────────────────┬────────────────────┘\n                                       \u{25bc}\n                    ┌─────────────────────────────────────┐\n                    │  d                          [agent] │\n                    └─────────────────────────────────────┘";
