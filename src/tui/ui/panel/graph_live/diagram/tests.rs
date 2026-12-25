use super::*;
use crate::domain::graphs::{GraphEdge, GraphNode, GraphNodeKind, GraphRunStatus, GraphStatus};
use crate::tui::app::graph_live_state::{EnsembleLiveInfo, EnsembleMemberLiveInfo};
use chrono::Utc;
use serde_json::json;

pub(super) fn blank_state() -> GraphLiveState {
    GraphLiveState {
        graph_id: String::new(),
        graph_name: String::new(),
        graph_status: GraphStatus::Running,
        workdir: String::new(),
        trigger_type: "manual".to_string(),
        schedule_expr: None,
        watch_path: None,
        autorun_at: None,
        pause_waiting_for: Vec::new(),
        pending_approval: None,
        spec_queue: Vec::new(),
        done_count: 0,
        total_count: 0,
        current_spec_id: None,
        effective_nodes: Vec::new(),
        effective_edges: Vec::new(),
        ensembles: Vec::new(),
        router_taken_routes: HashMap::new(),
        current_node_id: None,
        current_node_status: None,
        current_node_started_at: None,
        current_node_iteration: None,
    }
}

pub(super) fn node(id: &str, position: i64) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: id.to_string(),
        kind: GraphNodeKind::Agent,
        config: json!({}),
        position,
        created_at: Utc::now(),
    }
}

pub(super) fn edge(id: &str, from: &str, to: &str, condition: GraphEdgeCondition) -> GraphEdge {
    GraphEdge {
        id: id.to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        from_node: from.to_string(),
        to_node: to.to_string(),
        condition,
    }
}

pub(super) fn line_strings(result: &GraphLinesResult<'_>) -> Vec<String> {
    result
        .lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect()
}

#[test]
fn linear_three_nodes_renders_column_with_vertical_connectors() {
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "b", "c", GraphEdgeCondition::Pass),
    ];
    let res = diagram_lines(
        &state,
        None,
        false,
        60,
        &Theme::classic(),
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .expect("linear-3 should fit in 60 cols");
    let rows = line_strings(&res);
    assert_eq!(rows.len(), 15);
    assert!(rows[1].contains("a"));
    assert!(rows[3].contains('│'));
    assert!(rows[5].contains('▼'));
    assert!(rows[7].contains("b"));
    assert!(rows[11].contains('▼'));
    assert!(rows[13].contains("c"));
}

#[test]
fn diamond_renders_side_by_side_and_fan_connectors() {
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2), node("d", 3)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "a", "c", GraphEdgeCondition::Pass),
        edge("e3", "b", "d", GraphEdgeCondition::Pass),
        edge("e4", "c", "d", GraphEdgeCondition::Pass),
    ];
    let res = diagram_lines(
        &state,
        None,
        false,
        80,
        &Theme::classic(),
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .expect("diamond should fit in 80 cols");
    let rows = line_strings(&res);
    // Rank 0 (0..3), gap (3..6), Rank 1 (6..9), gap (9..12), Rank 2 (12..15)
    assert_eq!(rows.len(), 15);
    assert!(rows[3].contains('│'));
    assert!(rows[4].contains('┴'));
    assert!(rows[5].contains('▼'));
    assert!(rows[7].contains("b") && rows[7].contains("c"));
    assert!(rows[11].contains('▼'));
    assert!(rows[13].contains("d"));
}

#[test]
fn ensemble_between_two_nodes_renders_collapsed_box() {
    let mut state = blank_state();
    state.effective_nodes = vec![
        node("start", 0),
        node("m0", 1),
        node("m1", 2),
        node("join", 3),
        node("end", 4),
    ];
    state.ensembles = vec![EnsembleLiveInfo {
        ensemble_id: "ens".to_string(),
        name: "Rev".to_string(),
        join_node_id: "join".to_string(),
        kind: crate::domain::graphs::EnsembleKind::Parallel,
        crew_name: None,
        members: vec![
            EnsembleMemberLiveInfo {
                node_id: "m0".to_string(),
                label: "r1".to_string(),
                status: Some(GraphRunStatus::Pass),
            },
            EnsembleMemberLiveInfo {
                node_id: "m1".to_string(),
                label: "r2".to_string(),
                status: Some(GraphRunStatus::Running),
            },
        ],
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
    }];
    state.effective_edges = vec![
        edge("e1", "start", "m0", GraphEdgeCondition::Pass),
        edge("e2", "start", "m1", GraphEdgeCondition::Pass),
        edge("e3", "m0", "join", GraphEdgeCondition::Pass),
        edge("e4", "m1", "join", GraphEdgeCondition::Pass),
        edge("e5", "join", "end", GraphEdgeCondition::Pass),
    ];
    let res = diagram_lines(
        &state,
        None,
        false,
        60,
        &Theme::classic(),
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .expect("ensemble between nodes should render");
    let rows = line_strings(&res);
    // start (3) + gap (3) + ensemble (5: top, header, summary, 1 active, bottom) + gap (3) + end (3) = 17
    assert_eq!(rows.len(), 17);
    assert!(rows[7].contains("Rev"));
    assert!(rows[7].contains("[ensemble]"));
    assert!(rows[8].contains("parallel · 2"));
    assert!(!rows[8].contains("r1"));
    assert!(rows[9].contains("r2 [running]"));
}

#[test]
fn retry_cycle_adds_back_edge_row_without_extra_connector() {
    let mut state = blank_state();
    state.effective_nodes = vec![node("impl", 0), node("check", 1)];
    state.effective_edges = vec![
        edge("e1", "impl", "check", GraphEdgeCondition::Pass),
        edge("e2", "check", "impl", GraphEdgeCondition::Fail),
    ];
    let res = diagram_lines(
        &state,
        None,
        false,
        60,
        &Theme::classic(),
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .expect("retry cycle should render");
    let rows = line_strings(&res);
    // impl (4 rows) + gap (3) + check (3) = 10
    assert_eq!(rows.len(), 10);
    assert!(rows[2].contains("↺ check"));
    assert!(rows[4].contains('│'));
    assert!(rows[6].contains('▼'));
}

#[test]
fn skip_level_edge_routes_through_the_gutter() {
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "b", "c", GraphEdgeCondition::Pass),
        edge("e3", "a", "c", GraphEdgeCondition::Pass),
    ];
    let result = diagram_lines(
        &state,
        None,
        false,
        80,
        &Theme::classic(),
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .expect("skip-level edge should remain in diagram mode");
    assert!(line_strings(&result).iter().any(|row| row.contains('▼')));
}

#[test]
fn fallbacks_for_narrow_width_and_many_boxes() {
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0)];
    assert!(diagram_lines(
        &state,
        None,
        false,
        19,
        &Theme::classic(),
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None
        }
    )
    .is_none());

    let mut too_many = blank_state();
    too_many.effective_nodes = (0..41).map(|i| node(&format!("n{i}"), i)).collect();
    assert!(diagram_lines(
        &too_many,
        None,
        false,
        1200,
        &Theme::classic(),
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None
        }
    )
    .is_none());
}

#[test]
fn highlight_offset_and_span_match_placed_box() {
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "b", "a", GraphEdgeCondition::Fail),
    ];
    let res_a = diagram_lines(
        &state,
        Some("a"),
        true,
        60,
        &Theme::classic(),
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .unwrap();
    assert_eq!(res_a.highlighted_offset, Some(0));
    assert_eq!(res_a.highlighted_span, Some(4));

    let res_b = diagram_lines(
        &state,
        Some("b"),
        false,
        60,
        &Theme::classic(),
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .unwrap();
    assert_eq!(res_b.highlighted_offset, Some(7));
    assert_eq!(res_b.highlighted_span, Some(3));
}

#[test]
fn three_branch_graph_uses_diagram_at_60_and_90_columns() {
    let mut state = blank_state();
    state.effective_nodes = vec![
        node("start", 0),
        node("left", 1),
        node("middle", 2),
        node("right", 3),
        node("end", 4),
    ];
    state.effective_edges = vec![
        edge("a", "start", "left", GraphEdgeCondition::Pass),
        edge("b", "start", "middle", GraphEdgeCondition::Pass),
        edge("c", "start", "right", GraphEdgeCondition::Pass),
        edge("d", "left", "end", GraphEdgeCondition::Pass),
        edge("e", "middle", "end", GraphEdgeCondition::Pass),
        edge("f", "right", "end", GraphEdgeCondition::Pass),
    ];
    for width in [60, 90] {
        let result = diagram_lines(
            &state,
            None,
            false,
            width,
            &Theme::classic(),
            &DiagramAnim {
                hovered_key: None,
                running_node_id: None,
                tick: None,
            },
        );
        assert!(result.is_some(), "diagram should render at {width} columns");
        let rows = line_strings(&result.unwrap());
        assert!(rows
            .iter()
            .any(|row| row.contains("left") && row.contains("middle")));
        assert!(!rows.iter().any(|row| row.contains("■")));
    }
}

#[test]
fn four_node_rank_wraps_at_60_columns() {
    let mut state = blank_state();
    state.effective_nodes = (0..5).map(|i| node(&format!("n{i}"), i)).collect();
    state.effective_edges = (1..5)
        .map(|i| {
            edge(
                &format!("e{i}"),
                "n0",
                &format!("n{i}"),
                GraphEdgeCondition::Pass,
            )
        })
        .collect();
    let result = diagram_lines(
        &state,
        None,
        false,
        60,
        &Theme::classic(),
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .unwrap();
    let rows = line_strings(&result);
    let first_branch = rows.iter().position(|row| row.contains("n1")).unwrap();
    let last_first_row = rows.iter().position(|row| row.contains("n3")).unwrap();
    let wrapped_branch = rows.iter().position(|row| row.contains("n4")).unwrap();
    assert_eq!(first_branch, last_first_row);
    assert!(wrapped_branch > first_branch);
    assert!(rows[first_branch - 2].contains('▼'));
    assert!(rows[wrapped_branch - 2].contains('▼'));
}

#[test]
fn active_node_has_animated_border_and_arrowheads_render() {
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1)];
    state.effective_edges = vec![edge("e", "a", "b", GraphEdgeCondition::Pass)];
    let theme = Theme::classic();
    let result = diagram_lines(
        &state,
        Some("b"),
        true,
        60,
        &theme,
        &DiagramAnim {
            hovered_key: None,
            running_node_id: Some("b"),
            tick: Some(0),
        },
    )
    .unwrap();
    let rows = line_strings(&result);
    assert!(rows.iter().any(|row| row.contains('▼')));
    assert!(result.anim_drawn);
    assert!(result
        .lines
        .iter()
        .flat_map(|line| &line.spans)
        .any(|span| span.content.contains("● running")));
    let title_index = rows
        .iter()
        .position(|row| row.contains("b") && row.contains("[agent]"))
        .unwrap();
    let active_title = result.lines.get(title_index).unwrap();
    assert_eq!(
        active_title
            .spans
            .iter()
            .filter(|span| span.content == "│" && span.style.fg == Some(theme.status_running))
            .count(),
        2
    );
}

#[test]
fn router_role_colors_both_edges_and_pending_title_is_dim() {
    let mut state = blank_state();
    let mut router = node("router-node", 0);
    router.kind = GraphNodeKind::Router;
    state.effective_nodes.push(router);
    let theme = Theme::classic();
    let result = diagram_lines(
        &state,
        None,
        false,
        60,
        &theme,
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .unwrap();
    let rows = line_strings(&result);
    let title_index = rows
        .iter()
        .position(|row| row.contains("router-node"))
        .unwrap();
    let top = &result.lines[title_index - 1];
    let title = &result.lines[title_index];
    assert!(top
        .spans
        .iter()
        .any(|span| { span.content.contains('┌') && span.style.fg == Some(theme.kind_router) }));
    assert_eq!(
        title
            .spans
            .iter()
            .filter(|span| span.content == "│" && span.style.fg == Some(theme.kind_router))
            .count(),
        2
    );
    assert!(title
        .spans
        .iter()
        .any(|span| span.content.contains("router-node") && span.style.fg == Some(theme.dim_text)));
}

#[test]
fn completed_and_failed_current_nodes_show_status_badges() {
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0)];
    state.current_node_id = Some("a".to_string());
    for (status, badge) in [
        (GraphRunStatus::Pass, "✓ done"),
        (GraphRunStatus::Fail, "✗ failed"),
    ] {
        state.current_node_status = Some(status);
        let result = diagram_lines(
            &state,
            None,
            false,
            60,
            &Theme::classic(),
            &DiagramAnim {
                hovered_key: None,
                running_node_id: None,
                tick: None,
            },
        )
        .unwrap();
        assert!(result
            .lines
            .iter()
            .flat_map(|line| &line.spans)
            .any(|span| span.content.contains(badge)));
    }
}

#[test]
fn wide_panel_widens_single_column_box_up_to_44_without_truncating_30_char_name() {
    let mut state = blank_state();
    let long_name = "thirty_char_node_name_12345678";
    assert_eq!(long_name.len(), 30);
    let mut n = node("n0", 0);
    n.name = long_name.to_string();
    state.effective_nodes = vec![n];

    let result = diagram_lines(
        &state,
        None,
        false,
        100,
        &Theme::classic(),
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .expect("wide single-column diagram should render");
    let rows = line_strings(&result);
    let top_row = rows[0].trim();
    let box_width = top_row.chars().count();
    assert!(
        box_width > 24 && box_width <= 44,
        "expected box width in (24..=44], got {box_width} ({top_row:?})"
    );
    assert_eq!(box_width, 44);
    assert!(
        rows[1].contains(long_name),
        "expected full 30-char name without truncation, got: {:?}",
        rows[1]
    );
    assert!(
        !rows[1].contains('…'),
        "name must not be truncated with ellipsis: {:?}",
        rows[1]
    );
}

#[test]
fn wide_panel_long_edge_routes_adjacent_to_min_box_x_with_clean_bottom_corner() {
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "b", "c", GraphEdgeCondition::Pass),
        edge("e3", "a", "c", GraphEdgeCondition::Pass),
    ];
    let result = diagram_lines(
        &state,
        None,
        false,
        120,
        &Theme::classic(),
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .expect("wide skip-level diagram should render");
    let rows = line_strings(&result);
    // Single column at area_width = 120: box_width = 44, min_box_x = (120 - 44) / 2 = 38.
    // Lane 0 gutter_x = 38 - 4 = 34; center ax = bx = 38 + 22 = 60.
    // c also has the adjacent b->c edge, so the long arrival shifts to 58.
    assert!(
        rows.iter().all(|row| row.starts_with(' ')),
        "expected column 0 to stay unused on wide panel: {rows:#?}"
    );
    assert_eq!(rows[3].chars().nth(34), Some('┌'));
    assert_eq!(rows[6].chars().nth(34), Some('│'));
    assert_eq!(rows[11].chars().nth(34), Some('└'));
    assert_eq!(rows[11].chars().nth(58), Some('▼'));
    assert_eq!(rows[11].chars().nth(60), Some('▼'));
    assert!(
        !rows.iter().any(|row| row.contains('├')),
        "long edge corner must render as └ rather than ├: {rows:#?}"
    );
}

#[test]
fn two_long_edges_targeting_distinct_nodes_use_distinct_gutter_lanes() {
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2), node("d", 3)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "b", "c", GraphEdgeCondition::Pass),
        edge("e3", "c", "d", GraphEdgeCondition::Pass),
        edge("e4", "a", "c", GraphEdgeCondition::Pass),
        edge("e5", "a", "d", GraphEdgeCondition::Pass),
    ];
    let result = diagram_lines(
        &state,
        None,
        false,
        120,
        &Theme::classic(),
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .expect("multi-long-edge diagram should render");
    let rows = line_strings(&result);
    // min_box_x = 38 => lane 0 (pair a->c) at col 34, lane 1 (pair a->d) at col 30.
    assert!(rows[6].starts_with(' '));
    assert_eq!(rows[6].chars().nth(30), Some('│'));
    assert_eq!(rows[6].chars().nth(34), Some('│'));
    assert_eq!(rows[9].chars().nth(30), Some('│'));
    assert_eq!(rows[9].chars().nth(34), Some('│'));
    // (a->c) turns onto c's arrival row while (a->d) runs past it.
    assert_eq!(rows[11].chars().nth(30), Some('│'));
    assert_eq!(rows[11].chars().nth(34), Some('└'));
    assert_eq!(rows[11].chars().nth(58), Some('▼'));
    assert_eq!(rows[11].chars().nth(60), Some('▼'));
    assert_eq!(rows[14].chars().nth(30), Some('│'));
    assert_eq!(rows[17].chars().nth(30), Some('└'));
    assert_eq!(rows[17].chars().nth(58), Some('▼'));
    assert_eq!(rows[17].chars().nth(60), Some('▼'));
}

#[test]
fn two_long_edges_from_consecutive_ranks_use_distinct_gutters() {
    // T1: long edges (a->c) and (b->d) leave from consecutive ranks. Each
    // gets its own gutter lane, and each departs on its own rank's gap1 row
    // — above the next rank's `▼` arrival row.
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2), node("d", 3)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "b", "c", GraphEdgeCondition::Pass),
        edge("e3", "c", "d", GraphEdgeCondition::Pass),
        edge("e4", "a", "c", GraphEdgeCondition::Pass),
        edge("e5", "b", "d", GraphEdgeCondition::Pass),
    ];
    let result = diagram_lines(
        &state,
        None,
        false,
        120,
        &Theme::classic(),
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .expect("two-long-edge diagram should render");
    let rows = line_strings(&result);
    // Single column: box_width = 44, min_box_x = 38, ax = 60.
    // (a->c) is lane 0 (gutter 34), (b->d) is lane 1 (gutter 30).
    // a 0..3, gap 3..6, b 6..9, gap 9..12, c 12..15, gap 15..18, d 18..21.
    assert_eq!(rows[3].chars().nth(34), Some('┌'));
    assert_eq!(rows[9].chars().nth(30), Some('┌'));
    // Both rails run side by side through the gap without merging.
    assert_eq!(rows[10].chars().nth(30), Some('│'));
    assert_eq!(rows[10].chars().nth(34), Some('│'));
    // Each departure sits above the next rank's arrival row.
    assert!(rows[5].contains('▼'));
    assert!(rows[11].contains('▼'));
}

#[test]
fn straight_and_long_edges_into_one_target_render_two_arrival_columns() {
    // T2: c receives a straight-down edge (b->c) and a long edge (a->c).
    // Its arrival row carries two distinct `▼` columns.
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "b", "c", GraphEdgeCondition::Pass),
        edge("e3", "a", "c", GraphEdgeCondition::Pass),
    ];
    let result = diagram_lines(
        &state,
        None,
        false,
        80,
        &Theme::classic(),
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .expect("fan-in diagram should render");
    let rows = line_strings(&result);
    // Single column at width 80: box_width = 44, min_box_x = 18, ax = 40.
    // a 0..3, gap 3..6, b 6..9, gap 9..12, c 12..15; arrival row is 11.
    let arrival = &rows[11];
    let cells: Vec<char> = arrival.chars().collect();
    let arrows = cells.iter().filter(|&&c| c == '▼').count();
    assert_eq!(arrows, 2, "expected two arrival columns: {rows:#?}");
    let first = cells.iter().position(|&c| c == '▼').unwrap();
    let last = cells.iter().rposition(|&c| c == '▼').unwrap();
    assert_eq!((first, last), (38, 40), "rows: {rows:#?}");
}

#[test]
fn fail_and_route_edges_show_labels_while_pass_edges_do_not() {
    // T3: non-pass conditions render their labels; pass edges emit none.
    let mut state = blank_state();
    let mut router = node("r", 0);
    router.kind = GraphNodeKind::Router;
    state.effective_nodes = vec![router, node("b", 1), node("c", 2), node("d", 3)];
    state.effective_edges = vec![
        edge(
            "e1",
            "r",
            "b",
            GraphEdgeCondition::Route("quick".to_string()),
        ),
        edge("e2", "r", "c", GraphEdgeCondition::Fail),
        edge("e3", "b", "d", GraphEdgeCondition::Pass),
        edge("e4", "c", "d", GraphEdgeCondition::Pass),
    ];
    let theme = Theme::classic();
    let result = diagram_lines(
        &state,
        Some("c"),
        false,
        120,
        &theme,
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .expect("labelled diamond should render");
    let rows = line_strings(&result);
    assert!(
        !rows[4].contains("quick") && !rows[4].contains("fail"),
        "labels must not sit centred over the split: {rows:#?}"
    );
    assert!(rows[5].contains("quick"), "route label missing: {rows:#?}");
    // r -> c goes to a later node, so `fail` is forward (FR8): labelled on
    // c's arrival row, not as a side-entering return.
    assert!(
        rows[5].contains("fail"),
        "fail label missing on arrival row: {rows:#?}"
    );
    assert!(
        !rows.iter().any(|r| r.contains('▶')),
        "forward edge must not side-enter: {rows:#?}"
    );
    let fail_line = result
        .lines
        .iter()
        .position(|line| {
            line.spans
                .iter()
                .any(|span| span.content.contains('f') && span.style.fg == Some(theme.status_fail))
        })
        .expect("fail label must use status_fail");
    assert_eq!(fail_line, 5, "fail label must sit on the arrival row");
    let route_styled = result
        .lines
        .iter()
        .flat_map(|line| &line.spans)
        .any(|span| span.content == "q" && span.style.fg == Some(theme.kind_router));
    assert!(route_styled, "route label must use kind_router");

    let mut plain = blank_state();
    plain.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2)];
    plain.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "b", "c", GraphEdgeCondition::Pass),
    ];
    let plain_result = diagram_lines(
        &plain,
        None,
        false,
        80,
        &theme,
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .expect("pass-only diagram should render");
    let plain_rows = line_strings(&plain_result);
    assert!(
        !plain_rows.iter().any(|row| row.contains("fail")),
        "pass edges must not emit labels: {plain_rows:#?}"
    );
    assert!(
        !plain_rows.iter().any(|row| row.contains("always")),
        "pass edges must not emit labels: {plain_rows:#?}"
    );
    assert!(
        !plain_result
            .lines
            .iter()
            .flat_map(|line| &line.spans)
            .any(|span| span.style.fg == Some(theme.status_fail)),
        "pass-only diagram must not use status_fail"
    );
}

#[test]
fn route_long_edge_handles_gutter_equal_to_endpoint_without_stray_horizontal_bits() {
    let mut grid_ax = vec![vec![0u8; 8]; 6];
    let mut path_ax = Vec::new();
    route_long_edge(&mut grid_ax, &mut path_ax, 2, 6, 2, 1, 4);
    assert_eq!(grid_ax[1][2], DIR_UP | DIR_DOWN);
    assert_eq!(connector_char(grid_ax[1][2]), '│');
    assert_eq!(grid_ax[4][2], DIR_UP | DIR_RIGHT);
    assert_eq!(connector_char(grid_ax[4][2]), '└');
    assert_eq!(grid_ax[4][6], DIR_LEFT | DIR_ARROW);
    assert_eq!(connector_char(grid_ax[4][6]), '▼');

    let mut grid_bx = vec![vec![0u8; 8]; 6];
    let mut path_bx = Vec::new();
    route_long_edge(&mut grid_bx, &mut path_bx, 6, 2, 2, 1, 4);
    assert_eq!(grid_bx[1][2], DIR_DOWN | DIR_RIGHT);
    assert_eq!(connector_char(grid_bx[1][2]), '┌');
    assert_eq!(grid_bx[4][2], DIR_UP | DIR_ARROW);
    assert_eq!(connector_char(grid_bx[4][2]), '▼');
}

#[test]
fn error_and_always_edges_use_interrupted_and_dim_styles() {
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2), node("d", 3)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Error),
        edge("e2", "a", "c", GraphEdgeCondition::Always),
        edge("e3", "b", "d", GraphEdgeCondition::Pass),
        edge("e4", "c", "d", GraphEdgeCondition::Pass),
    ];
    let theme = Theme::classic();
    let result = diagram_lines(
        &state,
        Some("b"),
        false,
        120,
        &theme,
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .expect("error/always diamond should render");
    let rows = line_strings(&result);
    assert!(
        !rows[4].contains("error") && !rows[4].contains("always"),
        "labels must not sit centred over the split: {rows:#?}"
    );
    // a -> b goes to a later node, so `error` is forward (FR8): both
    // labels sit on the arrival row.
    assert!(
        rows[5].contains("always"),
        "always label missing: {rows:#?}"
    );
    assert!(
        rows[5].contains("error"),
        "error label missing on arrival row: {rows:#?}"
    );
    let error_styled = result
        .lines
        .iter()
        .position(|line| {
            line.spans.iter().any(|span| {
                span.content.contains('e') && span.style.fg == Some(theme.status_interrupted)
            })
        })
        .expect("error label must use status_interrupted");
    assert_eq!(error_styled, 5, "error label must sit on the arrival row");
    let always_styled = result.lines[5]
        .spans
        .iter()
        .any(|span| span.content == "a" && span.style.fg == Some(theme.dim_text));
    assert!(always_styled, "always label must use dim_text");
}

#[test]
fn collapsed_duplicate_edges_preserve_first_non_pass_label() {
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "a", "b", GraphEdgeCondition::Fail),
        edge("e3", "a", "b", GraphEdgeCondition::Error),
    ];
    let theme = Theme::classic();
    let result = diagram_lines(
        &state,
        Some("b"),
        false,
        60,
        &theme,
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .expect("duplicate-edge graph should render");
    let rows = line_strings(&result);
    // a -> b goes to a later node, so the collapsed `fail` edge is forward
    // (FR8): its label sits on b's arrival row, next to the `▼` arrows.
    let label_row = rows
        .iter()
        .position(|r| r.contains("fail"))
        .expect("expected first non-Pass label 'fail'");
    assert!(
        rows[label_row].contains('▼'),
        "the forward label sits on the arrival row: {rows:#?}"
    );
    assert!(
        !rows[label_row].contains("error"),
        "subsequent non-Pass label must not override first: {rows:#?}"
    );
}

#[test]
fn long_edge_only_source_and_multiple_labels_render_cleanly() {
    let mut solo_long = blank_state();
    solo_long.effective_nodes = vec![node("root", 0), node("a", 1), node("b", 2), node("c", 3)];
    solo_long.effective_edges = vec![
        edge("e1", "root", "b", GraphEdgeCondition::Pass),
        edge("e2", "b", "c", GraphEdgeCondition::Pass),
        edge("e3", "a", "c", GraphEdgeCondition::Fail),
    ];
    let solo_res = diagram_lines(
        &solo_long,
        Some("c"),
        false,
        120,
        &Theme::classic(),
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .expect("solo long-edge source should render");
    let solo_rows = line_strings(&solo_res);
    // Node `a` is in rank 0 alongside `root` and has only a long edge to `c`.
    // Its departure corner on gap1 (row 3) must be `┘` rather than `┤`.
    assert!(
        solo_rows[3].contains('┘') && !solo_rows[3].contains('┤'),
        "solo long-edge departure should render ┘: {solo_rows:#?}"
    );

    let mut two_labels = blank_state();
    two_labels.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2), node("d", 3)];
    two_labels.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "b", "c", GraphEdgeCondition::Pass),
        edge("e3", "c", "d", GraphEdgeCondition::Pass),
        edge("e4", "a", "c", GraphEdgeCondition::Fail),
        edge("e5", "a", "d", GraphEdgeCondition::Error),
    ];
    let two_res = diagram_lines(
        &two_labels,
        Some("a"),
        false,
        120,
        &Theme::classic(),
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .expect("two long-edge labels should render");
    let two_rows = line_strings(&two_res);
    assert!(
        !two_rows[3].contains("fail") && !two_rows[3].contains("error"),
        "long-edge labels must not sit on the shared departure row: {two_rows:#?}"
    );
    // a -> c and a -> d go to later nodes, so both are forward long edges
    // (FR8): each label sits on its target's arrival row, by the `▼`.
    let fail_row = two_rows
        .iter()
        .position(|r| r.contains("fail"))
        .expect("forward fail label drawn");
    assert!(
        two_rows[fail_row].contains('▼'),
        "forward fail label must sit on c's arrival row: {two_rows:#?}"
    );
    let error_row = two_rows
        .iter()
        .position(|r| r.contains("error"))
        .expect("forward error label drawn");
    assert!(
        two_rows[error_row].contains('▼'),
        "forward error label must sit on d's arrival row: {two_rows:#?}"
    );
}

#[test]
fn active_edge_preserves_condition_label_and_pulse() {
    let mut state = blank_state();
    let mut router = node("r", 0);
    router.kind = GraphNodeKind::Router;
    state.effective_nodes = vec![router, node("b", 1), node("c", 2), node("d", 3)];
    state.effective_edges = vec![
        edge(
            "e1",
            "r",
            "b",
            GraphEdgeCondition::Route("quick".to_string()),
        ),
        edge("e2", "r", "c", GraphEdgeCondition::Fail),
        edge("e3", "b", "d", GraphEdgeCondition::Pass),
        edge("e4", "c", "d", GraphEdgeCondition::Pass),
    ];
    let theme = Theme::classic();
    let static_active = diagram_lines(
        &state,
        Some("b"),
        true,
        80,
        &theme,
        &DiagramAnim {
            hovered_key: None,
            running_node_id: Some("b"),
            tick: None,
        },
    )
    .expect("active labelled diagram should render");
    let rows = line_strings(&static_active);
    assert!(
        rows[5].contains("quick"),
        "active edge must not erase route label: {rows:#?}"
    );
    assert!(
        static_active.lines[5]
            .spans
            .iter()
            .any(|s| s.content == "q" && s.style.fg == Some(theme.kind_router)),
        "active route label must keep kind_router color"
    );

    let pulsed = diagram_lines(
        &state,
        Some("b"),
        true,
        80,
        &theme,
        &DiagramAnim {
            hovered_key: None,
            running_node_id: Some("b"),
            tick: Some(0),
        },
    )
    .expect("pulsed labelled diagram should render");
    assert!(pulsed.anim_drawn);
    assert!(
        line_strings(&pulsed).iter().any(|r| r.contains('•')),
        "animated pulse dot must still render on active edge"
    );
}

#[test]
fn standalone_join_renders_join_tag_with_success_border() {
    let mut state = blank_state();
    let mut join = node("converge", 0);
    join.kind = GraphNodeKind::Join;
    state.effective_nodes = vec![node("a", 0), join, node("z", 2)];
    // fix positions: node() uses given position; ensure order a, converge, z
    state.effective_nodes[0].position = 0;
    state.effective_nodes[1].position = 1;
    state.effective_nodes[2].position = 2;
    state.effective_edges = vec![
        edge("e1", "a", "converge", GraphEdgeCondition::Pass),
        edge("e2", "converge", "z", GraphEdgeCondition::Pass),
    ];
    let theme = Theme::classic();
    let result = diagram_lines(
        &state,
        None,
        false,
        60,
        &theme,
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .expect("join chain should render");
    let rows = line_strings(&result);
    assert!(
        rows.iter().any(|row| row.contains("[join]")),
        "standalone join must show [join]: {rows:#?}"
    );
    assert!(
        !rows.iter().any(|row| row.contains("[quorum]")),
        "standalone join must not show [quorum]: {rows:#?}"
    );
    let title_index = rows
        .iter()
        .position(|row| row.contains("converge"))
        .expect("join title row must exist");
    let top = &result.lines[title_index - 1];
    let title = &result.lines[title_index];
    assert!(
        top.spans
            .iter()
            .any(|span| span.content.contains('┌') && span.style.fg == Some(theme.success)),
        "join border must use theme.success"
    );
    assert!(
        title
            .spans
            .iter()
            .filter(|span| span.content == "│")
            .all(|span| span.style.fg == Some(theme.success)),
        "join vertical edges must use theme.success"
    );
}

#[test]
fn old_stored_join_with_quorum_policy_renders_join_tag() {
    // A join stored before the change carries the old quorum policy config;
    // storage is unchanged, only the display becomes [join].
    let mut state = blank_state();
    let mut join = node("converge", 1);
    join.kind = GraphNodeKind::Join;
    join.config = serde_json::json!({"policy": "quorum", "min_pass": 2});
    state.effective_nodes = vec![node("a", 0), join, node("z", 2)];
    state.effective_edges = vec![
        edge("e1", "a", "converge", GraphEdgeCondition::Pass),
        edge("e2", "converge", "z", GraphEdgeCondition::Pass),
    ];
    let result = diagram_lines(
        &state,
        None,
        false,
        60,
        &Theme::classic(),
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .expect("old join chain should render");
    let rows = line_strings(&result);
    assert!(
        rows.iter().any(|row| row.contains("[join]")),
        "old stored join must show [join]: {rows:#?}"
    );
    assert!(
        !rows.iter().any(|row| row.contains("[quorum]")),
        "old stored join must not show [quorum]: {rows:#?}"
    );
}

#[test]
fn approval_renders_approval_tag_with_warning_border_and_legend() {
    let mut state = blank_state();
    let mut approval = node("gate", 1);
    approval.kind = GraphNodeKind::Approval;
    state.effective_nodes = vec![node("a", 0), approval, node("z", 2)];
    state.effective_edges = vec![
        edge("e1", "a", "gate", GraphEdgeCondition::Pass),
        edge("e2", "gate", "z", GraphEdgeCondition::Pass),
    ];
    let theme = Theme::classic();
    let result = diagram_lines(
        &state,
        None,
        false,
        60,
        &theme,
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .expect("approval chain should render");
    let rows = line_strings(&result);
    assert!(
        rows.iter().any(|row| row.contains("[approval]")),
        "approval must show [approval]: {rows:#?}"
    );
    let title_index = rows
        .iter()
        .position(|row| row.contains("gate"))
        .expect("approval title row must exist");
    let top = &result.lines[title_index - 1];
    let title = &result.lines[title_index];
    assert!(
        top.spans
            .iter()
            .any(|span| span.content.contains('┌') && span.style.fg == Some(theme.warning)),
        "approval border must use theme.warning"
    );
    assert!(
        title
            .spans
            .iter()
            .filter(|span| span.content == "│")
            .all(|span| span.style.fg == Some(theme.warning)),
        "approval vertical edges must use theme.warning"
    );
    let legend = legend_line(&theme);
    let text: String = legend.spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(text.contains("join"), "legend must list join: {text:?}");
    assert!(
        text.contains("approval"),
        "legend must list approval: {text:?}"
    );
    assert!(
        text.contains("return (focused)"),
        "legend must document focused-only returns: {text:?}"
    );
    assert!(
        legend
            .spans
            .iter()
            .any(|span| span.content.contains("join") && span.style.fg == Some(theme.success)),
        "legend join must use theme.success"
    );
    assert!(
        legend
            .spans
            .iter()
            .any(|span| span.content.contains("approval") && span.style.fg == Some(theme.warning)),
        "legend approval must use theme.warning"
    );
}

#[test]
fn two_way_split_fail_edge_is_forward_with_label_on_arrival_row() {
    // a -> b (pass) and a -> c (fail): c comes later, so the fail edge is
    // forward (FR8). Both arrivals keep the top `▼` row and the label sits
    // beside c's arrow there, with no side-entering return.
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "a", "c", GraphEdgeCondition::Fail),
    ];
    let result = diagram_lines(
        &state,
        Some("c"),
        false,
        120,
        &Theme::classic(),
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .expect("split should render");
    let rows = line_strings(&result);
    let arrival = &rows[5];
    assert_eq!(
        arrival.chars().filter(|&ch| ch == '▼').count(),
        2,
        "both forward edges use the top arrow: {rows:#?}"
    );
    assert!(
        arrival.contains("fail"),
        "fail label sits on the arrival row: {rows:#?}"
    );
    assert!(
        !rows
            .iter()
            .any(|row| row.contains('◀') || row.contains('▶')),
        "a forward edge must not side-enter: {rows:#?}"
    );
}

#[test]
fn two_route_router_labels_sit_on_own_branches() {
    // Router with routes a/b to two checks: each label belongs on its own
    // branch arrival segment, and neither overwrites a fan-out corner.
    let mut state = blank_state();
    let mut router = node("r", 0);
    router.kind = GraphNodeKind::Router;
    state.effective_nodes = vec![router, node("x", 1), node("y", 2)];
    state.effective_edges = vec![
        edge("e1", "r", "x", GraphEdgeCondition::Route("a".to_string())),
        edge("e2", "r", "y", GraphEdgeCondition::Route("b".to_string())),
    ];
    let result = diagram_lines(
        &state,
        None,
        false,
        80,
        &Theme::classic(),
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .expect("two-route router should render");
    let rows = line_strings(&result);
    assert!(
        !rows[4].contains('a') && !rows[4].contains('b'),
        "route labels must not sit on the shared fan-out row: {rows:#?}"
    );
    // Neither route label may overwrite the fan-out corners.
    let fanout = &rows[4];
    let corners = fanout
        .chars()
        .filter(|ch| matches!(ch, '┌' | '┐' | '└' | '┘' | '├' | '┤' | '┬' | '┴' | '┼'))
        .count();
    assert!(
        corners > 0,
        "fan-out row must keep corner glyphs un-overwritten: {rows:#?}"
    );
    let arrival = &rows[5];
    assert!(
        arrival.contains('▼'),
        "arrival row must carry arrows: {rows:#?}"
    );
    // Both single-letter route labels share the arrival row, one per branch.
    let chars: Vec<char> = arrival.chars().collect();
    let arrows: Vec<usize> = chars
        .iter()
        .enumerate()
        .filter(|(_, ch)| **ch == '▼')
        .map(|(i, _)| i)
        .collect();
    assert_eq!(arrows.len(), 2, "expected two branch arrows: {rows:#?}");
    let a_pos = arrival.find('a').expect("route a must be present");
    let b_pos = arrival.find('b').expect("route b must be present");
    assert!(
        a_pos > arrows[0] && a_pos < arrows[1],
        "route a must sit near its own arrow: {rows:#?}"
    );
    assert!(
        b_pos > arrows[1],
        "route b must sit near its own arrow: {rows:#?}"
    );
}

#[test]
fn router_all_two_checks_join_approval_renders_cleanly() {
    let mut state = blank_state();
    let mut router = node("route", 0);
    router.kind = GraphNodeKind::Router;
    router.config = json!({"mode": "all"});
    let mut check_a = node("lint", 1);
    check_a.kind = GraphNodeKind::Check;
    let mut check_b = node("test", 2);
    check_b.kind = GraphNodeKind::Check;
    let mut join = node("converge", 3);
    join.kind = GraphNodeKind::Join;
    let mut approval = node("ship", 4);
    approval.kind = GraphNodeKind::Approval;
    state.effective_nodes = vec![router, check_a, check_b, join, approval];
    state.effective_edges = vec![
        edge(
            "e1",
            "route",
            "lint",
            GraphEdgeCondition::Route("a".to_string()),
        ),
        edge(
            "e2",
            "route",
            "test",
            GraphEdgeCondition::Route("b".to_string()),
        ),
        edge("e3", "lint", "converge", GraphEdgeCondition::Pass),
        edge("e4", "test", "converge", GraphEdgeCondition::Pass),
        edge("e5", "converge", "ship", GraphEdgeCondition::Pass),
    ];
    let theme = Theme::classic();
    let result = diagram_lines(
        &state,
        None,
        false,
        80,
        &theme,
        &DiagramAnim {
            hovered_key: None,
            running_node_id: None,
            tick: None,
        },
    )
    .expect("router -> checks -> join -> approval should render");
    let rows = line_strings(&result);
    for tag in ["[router]", "[check]", "[join]", "[approval]"] {
        assert!(
            rows.iter().any(|r| r.contains(tag)),
            "missing {tag} in:\n{rows:#?}"
        );
    }
    assert!(
        !rows.iter().any(|r| r.contains("[quorum]")),
        "standalone join must not show [quorum]: {rows:#?}"
    );
    for (name, expected_color, label) in [
        ("converge", theme.success, "join"),
        ("ship", theme.warning, "approval"),
    ] {
        let title_idx = rows
            .iter()
            .position(|r| r.contains(name))
            .expect("node title row must exist");
        assert!(
            result.lines[title_idx - 1]
                .spans
                .iter()
                .any(|s| s.content.contains('┌') && s.style.fg == Some(expected_color)),
            "{label} top border must match theme"
        );
        assert!(
            result.lines[title_idx]
                .spans
                .iter()
                .filter(|s| s.content == "│")
                .all(|s| s.style.fg == Some(expected_color)),
            "{label} vertical edges must match theme"
        );
    }
    let arrival = &rows[5];
    let arrows: Vec<usize> = arrival
        .chars()
        .enumerate()
        .filter(|(_, ch)| *ch == '▼')
        .map(|(i, _)| i)
        .collect();
    assert_eq!(arrows.len(), 2, "expected two branch arrows: {rows:#?}");
    let a_pos = arrival.find('a').expect("route a must be present");
    let b_pos = arrival.find('b').expect("route b must be present");
    assert!(
        a_pos > arrows[0] && a_pos < arrows[1],
        "route a must sit on branch 0: {rows:#?}"
    );
    assert!(b_pos > arrows[1], "route b must sit on branch 1: {rows:#?}");
}
