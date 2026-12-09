use super::*;
use crate::domain::graphs::{GraphEdge, GraphNode, GraphNodeKind, GraphRunStatus, GraphStatus};
use crate::tui::app::graph_live_state::{EnsembleLiveInfo, EnsembleMemberLiveInfo};
use chrono::Utc;
use serde_json::json;

fn blank_state() -> GraphLiveState {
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

fn node(id: &str, position: i64) -> GraphNode {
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

fn edge(id: &str, from: &str, to: &str, condition: GraphEdgeCondition) -> GraphEdge {
    GraphEdge {
        id: id.to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        from_node: from.to_string(),
        to_node: to.to_string(),
        condition,
    }
}

fn line_strings(result: &GraphLinesResult<'_>) -> Vec<String> {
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
            running_node_id: None,
            tick: None,
        },
    )
    .expect("linear-3 should fit in 60 cols");
    let rows = line_strings(&res);
    assert_eq!(rows.len(), 13);
    assert!(rows[1].contains("a"));
    assert!(rows[3].contains('│'));
    assert!(rows[4].contains('▼'));
    assert!(rows[6].contains("b"));
    assert!(rows[9].contains('▼'));
    assert!(rows[11].contains("c"));
}

#[test]
fn diamond_renders_side_by_side_and_fan_connectors() {
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2), node("d", 3)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "a", "c", GraphEdgeCondition::Fail),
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
            running_node_id: None,
            tick: None,
        },
    )
    .expect("diamond should fit in 80 cols");
    let rows = line_strings(&res);
    // Rank 0 (0..3), gap (3..5), Rank 1 (5..8), gap (8..10), Rank 2 (10..13)
    assert_eq!(rows.len(), 13);
    assert!(rows[3].contains('│'));
    assert!(rows[4].contains('┴'));
    assert!(rows[4].contains('▼'));
    assert!(rows[6].contains("b") && rows[6].contains("c"));
    assert!(rows[9].contains('▼'));
    assert!(rows[11].contains("d"));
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
            running_node_id: None,
            tick: None,
        },
    )
    .expect("ensemble between nodes should render");
    let rows = line_strings(&res);
    // start (3) + gap (2) + ensemble (5: top, header, summary, 1 active, bottom) + gap (2) + end (3) = 15
    assert_eq!(rows.len(), 15);
    assert!(rows[6].contains("Rev"));
    assert!(rows[6].contains("[ensemble]"));
    assert!(rows[7].contains("parallel · 2"));
    assert!(!rows[7].contains("r1"));
    assert!(rows[8].contains("r2 [running]"));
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
            running_node_id: None,
            tick: None,
        },
    )
    .expect("retry cycle should render");
    let rows = line_strings(&res);
    // impl (4 rows) + gap (2) + check (3) = 9
    assert_eq!(rows.len(), 9);
    assert!(rows[2].contains("↺ check"));
    assert!(rows[4].contains('│'));
    assert!(rows[5].contains('▼'));
}

#[test]
fn skip_level_edge_routes_through_the_gutter() {
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", 0), node("b", 1), node("c", 2)];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "b", "c", GraphEdgeCondition::Pass),
        edge("e3", "a", "c", GraphEdgeCondition::Fail),
    ];
    let result = diagram_lines(
        &state,
        None,
        false,
        80,
        &Theme::classic(),
        &DiagramAnim {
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
            running_node_id: None,
            tick: None,
        },
    )
    .unwrap();
    assert_eq!(res_b.highlighted_offset, Some(6));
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
        edge("e3", "a", "c", GraphEdgeCondition::Fail),
    ];
    let result = diagram_lines(
        &state,
        None,
        false,
        120,
        &Theme::classic(),
        &DiagramAnim {
            running_node_id: None,
            tick: None,
        },
    )
    .expect("wide skip-level diagram should render");
    let rows = line_strings(&result);
    // Single column at area_width = 120: box_width = 44, min_box_x = (120 - 44) / 2 = 38.
    // Lane 0 gutter_x = 38 - 3 = 35; center ax = bx = 38 + 22 = 60.
    assert!(
        rows.iter().all(|row| row.starts_with(' ')),
        "expected column 0 to stay unused on wide panel: {rows:#?}"
    );
    assert_eq!(rows[4].chars().nth(35), Some('┌'));
    assert_eq!(rows[6].chars().nth(35), Some('│'));
    assert_eq!(rows[9].chars().nth(35), Some('└'));
    assert_eq!(rows[9].chars().nth(60), Some('▼'));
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
        edge("e4", "a", "c", GraphEdgeCondition::Fail),
        edge("e5", "a", "d", GraphEdgeCondition::Fail),
    ];
    let result = diagram_lines(
        &state,
        None,
        false,
        120,
        &Theme::classic(),
        &DiagramAnim {
            running_node_id: None,
            tick: None,
        },
    )
    .expect("multi-long-edge diagram should render");
    let rows = line_strings(&result);
    // min_box_x = 38 => lane 0 (target c) at col 35, lane 1 (target d) at col 33.
    assert!(rows[6].starts_with(' '));
    assert_eq!(rows[6].chars().nth(33), Some('│'));
    assert_eq!(rows[6].chars().nth(34), Some(' '));
    assert_eq!(rows[6].chars().nth(35), Some('│'));
    assert_eq!(rows[9].chars().nth(33), Some('│'));
    assert_eq!(rows[9].chars().nth(35), Some('└'));
    assert_eq!(rows[14].chars().nth(33), Some('└'));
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
