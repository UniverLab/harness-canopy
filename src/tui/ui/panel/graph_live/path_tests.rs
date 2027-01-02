//! Unit tests for the main-path model (`path.rs`), with no `ratatui` usage.

use std::collections::{HashMap, HashSet};

use chrono::Utc;
use serde_json::json;

use super::path::{build_graph_path, ordered_path_keys, PathStep};
use crate::domain::graphs::{
    EnsembleKind, GraphEdge, GraphEdgeCondition, GraphNode, GraphNodeKind, GraphRunStatus,
    GraphStatus,
};
use crate::tui::app::graph_live_state::{
    EnsembleLiveInfo, EnsembleMemberLiveInfo, GraphLiveState, NodeRunSummary,
};

fn blank_state() -> GraphLiveState {
    GraphLiveState {
        graph_id: "g1".to_string(),
        graph_name: "demo".to_string(),
        graph_status: GraphStatus::Running,
        workdir: "/tmp".to_string(),
        trigger_type: "manual".to_string(),
        schedule_expr: None,
        watch_path: None,
        autorun_at: None,
        pause_waiting_for: Vec::new(),
        pending_approval: None,
        spec_queue: Vec::new(),
        done_count: 0,
        total_count: 0,
        current_spec_id: Some("s1".to_string()),
        effective_nodes: Vec::new(),
        effective_edges: Vec::new(),
        ensembles: Vec::new(),
        router_taken_routes: HashMap::new(),
        current_node_id: None,
        current_node_status: None,
        current_node_started_at: None,
        current_node_iteration: None,
        node_summaries: HashMap::new(),
        node_runs: Vec::new(),
    }
}

fn node(id: &str, kind: GraphNodeKind, pos: i64) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        spec_id: Some("s1".to_string()),
        graph_id: None,
        name: id.to_string(),
        kind,
        config: json!({}),
        position: pos,
        created_at: Utc::now(),
    }
}

fn edge(id: &str, from: &str, to: &str, condition: GraphEdgeCondition) -> GraphEdge {
    GraphEdge {
        id: id.to_string(),
        spec_id: Some("s1".to_string()),
        graph_id: None,
        from_node: from.to_string(),
        to_node: to.to_string(),
        condition,
    }
}

fn summary(
    status: GraphRunStatus,
    rounds: usize,
    duration_secs: i64,
    last_seq: usize,
) -> NodeRunSummary {
    NodeRunSummary {
        status: Some(status),
        rounds,
        duration_secs,
        started_at: Some(Utc::now()),
        executed_model: Some("test-model".to_string()),
        last_seq,
    }
}

fn main_node_keys(steps: &[PathStep]) -> Vec<String> {
    steps
        .iter()
        .filter_map(|s| match s {
            PathStep::Node(k) => Some(k.clone()),
            PathStep::Fork { .. } => None,
        })
        .collect()
}

#[test]
fn linear_graph_follows_all_nodes_in_order() {
    let mut state = blank_state();
    state.effective_nodes = vec![
        node("a", GraphNodeKind::Agent, 0),
        node("b", GraphNodeKind::Check, 1),
        node("c", GraphNodeKind::Agent, 2),
    ];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "b", "c", GraphEdgeCondition::Pass),
    ];
    let path = build_graph_path(&state);
    assert_eq!(main_node_keys(&path.steps), vec!["a", "b", "c"]);
    assert!(path.returns.is_empty());
    assert!(path.not_taken.is_empty());
    assert!(path.unreachable.is_empty());
}

#[test]
fn route_prefers_taken_then_active_then_latest_then_longest_dag() {
    let mut state = blank_state();
    state.effective_nodes = vec![
        node("r", GraphNodeKind::Router, 0),
        node("short", GraphNodeKind::Agent, 1),
        node("long1", GraphNodeKind::Agent, 2),
        node("long2", GraphNodeKind::Agent, 3),
        node("long3", GraphNodeKind::Agent, 4),
    ];
    state.effective_edges = vec![
        edge(
            "e1",
            "r",
            "short",
            GraphEdgeCondition::Route("small".into()),
        ),
        edge("e2", "r", "long1", GraphEdgeCondition::Route("big".into())),
        edge("e3", "long1", "long2", GraphEdgeCondition::Pass),
        edge("e4", "long2", "long3", GraphEdgeCondition::Pass),
    ];

    // Never ran: longest DAG route ("big") wins.
    let p_dag = build_graph_path(&state);
    assert_eq!(
        main_node_keys(&p_dag.steps),
        vec!["r", "long1", "long2", "long3"]
    );
    assert_eq!(p_dag.not_taken.len(), 1);
    assert_eq!(p_dag.not_taken[0].exit_target, "short");

    // Latest run on "short" beats unrun "big".
    state
        .node_summaries
        .insert("short".into(), summary(GraphRunStatus::Pass, 1, 5, 3));
    state
        .node_summaries
        .insert("long1".into(), summary(GraphRunStatus::Pass, 1, 5, 1));
    let p_latest = build_graph_path(&state);
    assert_eq!(main_node_keys(&p_latest.steps), vec!["r", "short"]);

    // Active run on "long2" beats completed latest run on "short".
    state
        .node_summaries
        .insert("long2".into(), summary(GraphRunStatus::Running, 1, 0, 2));
    let p_active = build_graph_path(&state);
    assert_eq!(
        main_node_keys(&p_active.steps),
        vec!["r", "long1", "long2", "long3"]
    );

    // Taken route ("small") overrides everything else.
    state.router_taken_routes.insert("r".into(), "small".into());
    let p_taken = build_graph_path(&state);
    assert_eq!(main_node_keys(&p_taken.steps), vec!["r", "short"]);
    assert_eq!(p_taken.not_taken[0].nodes.len(), 3);
}

#[test]
fn return_edge_to_earlier_node_is_classified_not_followed() {
    let mut state = blank_state();
    state.effective_nodes = vec![
        node("start", GraphNodeKind::Agent, 0),
        node("impl", GraphNodeKind::Agent, 1),
        node("rev", GraphNodeKind::Agent, 2),
        node("done", GraphNodeKind::Check, 3),
    ];
    state.effective_edges = vec![
        edge("e1", "start", "impl", GraphEdgeCondition::Pass),
        edge("e2", "impl", "rev", GraphEdgeCondition::Pass),
        edge("e3", "rev", "impl", GraphEdgeCondition::Fail),
        edge("e4", "rev", "done", GraphEdgeCondition::Pass),
    ];
    let path = build_graph_path(&state);
    assert_eq!(
        main_node_keys(&path.steps),
        vec!["start", "impl", "rev", "done"]
    );
    assert_eq!(path.returns.len(), 1);
    assert_eq!(path.returns[0].from, "rev");
    assert_eq!(path.returns[0].to, "impl");
    assert_eq!(path.returns[0].condition, GraphEdgeCondition::Fail);
}

#[test]
fn fork_with_merge_creates_fork_step_and_resumes_at_merge() {
    let mut state = blank_state();
    state.effective_nodes = vec![
        node("plan", GraphNodeKind::Agent, 0),
        node("lint", GraphNodeKind::Check, 1),
        node("tests", GraphNodeKind::Check, 2),
        node("docs", GraphNodeKind::Agent, 3),
        node("join", GraphNodeKind::Join, 4),
        node("commit", GraphNodeKind::Agent, 5),
    ];
    state.effective_edges = vec![
        edge("e1", "plan", "lint", GraphEdgeCondition::Pass),
        edge("e2", "plan", "tests", GraphEdgeCondition::Pass),
        edge("e3", "plan", "docs", GraphEdgeCondition::Always),
        edge("e4", "lint", "join", GraphEdgeCondition::Pass),
        edge("e5", "tests", "join", GraphEdgeCondition::Pass),
        edge("e6", "docs", "join", GraphEdgeCondition::Pass),
        edge("e7", "join", "commit", GraphEdgeCondition::Pass),
    ];
    let path = build_graph_path(&state);
    assert_eq!(path.steps.len(), 4);
    assert_eq!(path.steps[0], PathStep::Node("plan".into()));
    match &path.steps[1] {
        PathStep::Fork {
            from,
            branches,
            merge,
        } => {
            assert_eq!(from, "plan");
            assert_eq!(
                branches,
                &vec![
                    vec!["lint".to_string()],
                    vec!["tests".to_string()],
                    vec!["docs".to_string()]
                ]
            );
            assert_eq!(merge.as_deref(), Some("join"));
        }
        other => panic!("expected fork step, got {other:?}"),
    }
    assert_eq!(path.steps[2], PathStep::Node("join".into()));
    assert_eq!(path.steps[3], PathStep::Node("commit".into()));
    assert!(path.not_taken.is_empty());
    assert!(path.unreachable.is_empty());
}

#[test]
fn nested_cycles_visit_every_node_once_and_are_deterministic() {
    let mut state = blank_state();
    state.effective_nodes = vec![
        node("a", GraphNodeKind::Agent, 0),
        node("b", GraphNodeKind::Agent, 1),
        node("c", GraphNodeKind::Agent, 2),
        node("d", GraphNodeKind::Agent, 3),
        node("orphan", GraphNodeKind::Agent, 4),
    ];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "b", "a", GraphEdgeCondition::Fail),
        edge("e3", "b", "c", GraphEdgeCondition::Pass),
        edge("e4", "c", "b", GraphEdgeCondition::Fail),
        edge("e5", "c", "d", GraphEdgeCondition::Pass),
        edge("e6", "d", "a", GraphEdgeCondition::Fail),
        edge("e7", "d", "d", GraphEdgeCondition::Error),
    ];
    let p1 = build_graph_path(&state);
    let p2 = build_graph_path(&state);
    assert_eq!(p1, p2);
    assert_eq!(main_node_keys(&p1.steps), vec!["a", "b", "c", "d"]);
    assert_eq!(p1.returns.len(), 4);
    assert_eq!(p1.unreachable, vec!["orphan"]);

    let all: Vec<String> = ordered_path_keys(&p1);
    let uniq: HashSet<&String> = all.iter().collect();
    assert_eq!(all.len(), 5);
    assert_eq!(uniq.len(), 5);
}

#[test]
fn ensemble_collapses_into_single_main_path_node() {
    let mut state = blank_state();
    state.effective_nodes = vec![
        node("start", GraphNodeKind::Agent, 0),
        node("m1", GraphNodeKind::Agent, 1),
        node("m2", GraphNodeKind::Agent, 2),
        node("j1", GraphNodeKind::Join, 3),
        node("end", GraphNodeKind::Check, 4),
    ];
    state.effective_edges = vec![
        edge("e1", "start", "m1", GraphEdgeCondition::Always),
        edge("e2", "start", "m2", GraphEdgeCondition::Always),
        edge("e3", "m1", "j1", GraphEdgeCondition::Always),
        edge("e4", "m2", "j1", GraphEdgeCondition::Always),
        edge("e5", "j1", "end", GraphEdgeCondition::Pass),
    ];
    state.ensembles = vec![EnsembleLiveInfo {
        ensemble_id: "ens1".into(),
        name: "Auditor".into(),
        join_node_id: "j1".into(),
        kind: EnsembleKind::Parallel,
        crew_name: None,
        members: vec![
            EnsembleMemberLiveInfo {
                node_id: "m1".into(),
                label: "model-a".into(),
                status: Some(GraphRunStatus::Pass),
            },
            EnsembleMemberLiveInfo {
                node_id: "m2".into(),
                label: "model-b".into(),
                status: Some(GraphRunStatus::Running),
            },
        ],
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
    }];
    let path = build_graph_path(&state);
    assert_eq!(main_node_keys(&path.steps), vec!["start", "ens1", "end"]);
    assert!(path.not_taken.is_empty());
    assert!(path.unreachable.is_empty());
}

#[test]
fn forty_node_graph_has_no_cap_and_keeps_all_nodes() {
    let mut state = blank_state();
    state.effective_nodes = (0..40)
        .map(|i| node(&format!("n{i}"), GraphNodeKind::Agent, i))
        .collect();
    state.effective_edges = (0..39)
        .map(|i| {
            edge(
                &format!("e{i}"),
                &format!("n{i}"),
                &format!("n{}", i + 1),
                GraphEdgeCondition::Pass,
            )
        })
        .collect();
    let path = build_graph_path(&state);
    assert_eq!(main_node_keys(&path.steps).len(), 40);
    assert!(path.not_taken.is_empty());
    assert!(path.unreachable.is_empty());
}

#[test]
fn never_ran_graph_builds_valid_path_and_follows_fail_only_when_sole_edge() {
    let mut state = blank_state();
    state.effective_nodes = vec![
        node("a", GraphNodeKind::Agent, 0),
        node("b", GraphNodeKind::Agent, 1),
        node("c", GraphNodeKind::Agent, 2),
    ];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Fail),
        edge("e2", "b", "c", GraphEdgeCondition::Error),
    ];
    let path = build_graph_path(&state);
    assert_eq!(main_node_keys(&path.steps), vec!["a", "b", "c"]);
    assert!(path.not_taken.is_empty());
    assert!(path.unreachable.is_empty());
}
