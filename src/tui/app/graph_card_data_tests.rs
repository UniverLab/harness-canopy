//! DB-backed cases for `graph_card_fields`' node-level progress: the bar
//! counts distinct expected-path nodes with a passed run inside the running
//! spec, never `total` itself until every spec completed.

use super::graph_card_data::graph_card_fields;
use crate::db::Database;
use crate::domain::graphs::{
    Graph, GraphEdge, GraphEdgeCondition, GraphNode, GraphNodeKind, GraphNodeRun, GraphRunStatus,
    GraphSpec, GraphSpecStatus, GraphStatus, SpecReviewState,
};
use crate::graph_engine::NodeState::{Approval, Current, Passed, Pending};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::BTreeMap;

fn test_db() -> Database {
    let path = crate::test_support::temp_db_path();
    Database::new(&path).expect("create test db")
}

fn make_graph(id: &str) -> Graph {
    Graph {
        id: id.to_string(),
        name: "Grove".to_string(),
        description: None,
        workdir: "/tmp/grove".to_string(),
        status: GraphStatus::Running,
        trigger: None,
        trigger_prompt: None,
        created_at: Utc::now(),
        started_at: None,
        completed_at: None,
        autorun_at: None,
        auto_continue_at: None,
        auto_continue_action: None,
        active_run_queue_id: None,
        hooks: BTreeMap::new(),
        require_spec_type: false,
        spec_review_mode: Default::default(),
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode: crate::domain::graphs::ApprovalMode::Gate,
        infra_node_id: None,
        enabled: true,
        enable_at: None,
        expires_at: None,
    }
}

fn make_spec(id: &str, graph_id: &str, status: GraphSpecStatus, position: i64) -> GraphSpec {
    GraphSpec {
        id: id.to_string(),
        graph_id: Some(graph_id.to_string()),
        name: format!("spec {id}"),
        description: None,
        position,
        parallelizable: false,
        status,
        started_at: None,
        completed_at: None,
        spec_start_head: None,
        spec_start_dirty: None,
        spec_end_dirty: None,
        spec_end_dirty_paths: None,
        spec_committed_head: None,
        workdir: None,
        completed_via: None,
        completed_via_reason: None,
        completed_via_at: None,
        spec_code: None,
        spec_scope: None,
        spec_type: None,
        intent: None,
        review_state: SpecReviewState::Approved,
        review_findings: None,
        created_by_session: None,
    }
}

fn make_node(id: &str, graph_id: &str, position: i64) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        spec_id: None,
        graph_id: Some(graph_id.to_string()),
        name: id.to_string(),
        kind: GraphNodeKind::Agent,
        config: serde_json::json!({}),
        position,
        created_at: DateTime::<Utc>::from_timestamp(0, 0).expect("epoch"),
    }
}

fn make_edge(id: &str, graph_id: &str, from: &str, to: &str) -> GraphEdge {
    GraphEdge {
        id: id.to_string(),
        spec_id: None,
        graph_id: Some(graph_id.to_string()),
        from_node: from.to_string(),
        to_node: to.to_string(),
        condition: GraphEdgeCondition::Pass,
    }
}

fn make_run(
    graph_id: &str,
    spec_id: &str,
    node_id: &str,
    status: GraphRunStatus,
    output: Option<Value>,
) -> GraphNodeRun {
    GraphNodeRun {
        id: uuid::Uuid::new_v4().to_string(),
        graph_id: graph_id.to_string(),
        spec_id: spec_id.to_string(),
        node_id: node_id.to_string(),
        status,
        input: None,
        output,
        started_at: Utc::now(),
        completed_at: Some(Utc::now()),
        iteration: 1,
        pid: None,
        boot_id: None,
        session_id: None,
        executed_platform: None,
        executed_model: None,
    }
}

/// Graph `g1` with a three-node chain n1 → n2 → n3 and one spec in `status`.
fn seeded(status: GraphSpecStatus) -> (Database, Graph) {
    let db = test_db();
    let g = make_graph("g1");
    db.insert_graph(&g).unwrap();
    db.insert_graph_spec(&make_spec("s1", "g1", status, 0))
        .unwrap();
    for (i, id) in ["n1", "n2", "n3"].iter().enumerate() {
        db.insert_graph_node(&make_node(id, "g1", i as i64))
            .unwrap();
    }
    db.insert_graph_edge(&make_edge("e1", "g1", "n1", "n2"))
        .unwrap();
    db.insert_graph_edge(&make_edge("e2", "g1", "n2", "n3"))
        .unwrap();
    (db, g)
}

#[test]
fn running_spec_never_reads_done_above_total_minus_one() {
    let (db, g) = seeded(GraphSpecStatus::Running);
    // Every path node already passed but the spec is still running: the bar
    // holds at total - 1.
    for node in ["n1", "n2", "n3"] {
        db.insert_graph_run(&make_run("g1", "s1", node, GraphRunStatus::Pass, None))
            .unwrap();
    }
    let fields = graph_card_fields(&db, &g);
    assert_eq!(fields.node_total, 3);
    assert_eq!(fields.node_done, 2);
    assert_eq!(fields.specs_done, 0);
    assert_eq!(fields.specs_total, 1);
}

#[test]
fn retried_node_does_not_count_twice() {
    let (db, g) = seeded(GraphSpecStatus::Running);
    for _ in 0..2 {
        db.insert_graph_run(&make_run("g1", "s1", "n1", GraphRunStatus::Pass, None))
            .unwrap();
    }
    db.insert_graph_run(&make_run("g1", "s1", "n2", GraphRunStatus::Pass, None))
        .unwrap();
    db.insert_graph_run(&make_run("g1", "s1", "n3", GraphRunStatus::Fail, None))
        .unwrap();
    let fields = graph_card_fields(&db, &g);
    assert_eq!(fields.node_done, 2);
    assert_eq!(fields.node_total, 3);
}

#[test]
fn completed_spec_reads_full() {
    let (db, g) = seeded(GraphSpecStatus::Completed);
    let fields = graph_card_fields(&db, &g);
    assert_eq!(fields.node_done, 3);
    assert_eq!(fields.node_total, 3);
    assert_eq!(fields.specs_done, 1);
}

#[test]
fn idle_graph_shows_empty_bar_over_next_spec_path() {
    let (db, g) = seeded(GraphSpecStatus::Pending);
    let fields = graph_card_fields(&db, &g);
    assert_eq!(fields.node_done, 0);
    assert_eq!(fields.node_total, 3);
    assert_eq!(fields.specs_done, 0);
    assert_eq!(fields.specs_total, 1);
}

/// A run of `node` in `status` that started at `started_at`.
fn run_at(node: &str, status: GraphRunStatus, started_at: DateTime<Utc>) -> GraphNodeRun {
    GraphNodeRun {
        started_at,
        ..make_run("g1", "s1", node, status, None)
    }
}

/// The node states of the card bar for the graph `g` in its current status.
fn bar_states(db: &Database, g: &Graph) -> Vec<crate::graph_engine::NodeState> {
    graph_card_fields(db, g).node_states
}

#[test]
fn running_spec_marks_first_unpassed_node_current() {
    let (db, g) = seeded(GraphSpecStatus::Running);
    db.insert_graph_run(&make_run("g1", "s1", "n1", GraphRunStatus::Pass, None))
        .unwrap();
    assert_eq!(bar_states(&db, &g), [Passed, Current, Pending]);
}

#[test]
fn in_flight_node_is_current_even_after_an_earlier_pass() {
    let (db, g) = seeded(GraphSpecStatus::Running);
    db.insert_graph_run(&make_run("g1", "s1", "n1", GraphRunStatus::Pass, None))
        .unwrap();
    db.insert_graph_run(&run_at("n1", GraphRunStatus::Running, Utc::now()))
        .unwrap();
    // n1 passed earlier and runs again: it is the current node, not passed.
    assert_eq!(bar_states(&db, &g), [Current, Pending, Pending]);
}

#[test]
fn of_two_in_flight_nodes_the_latest_started_is_current() {
    let t0 = Utc::now() - chrono::Duration::seconds(60);
    let t1 = Utc::now();
    let (db, g) = seeded(GraphSpecStatus::Running);
    // n1 is the earlier node but started earlier; n2 started last.
    db.insert_graph_run(&run_at("n1", GraphRunStatus::Waiting, t0))
        .unwrap();
    db.insert_graph_run(&run_at("n2", GraphRunStatus::Running, t1))
        .unwrap();
    assert_eq!(bar_states(&db, &g), [Pending, Current, Pending]);
}

#[test]
fn tied_in_flight_nodes_give_the_later_node_current() {
    let now = Utc::now();
    let (db, g) = seeded(GraphSpecStatus::Running);
    db.insert_graph_run(&run_at("n1", GraphRunStatus::Running, now))
        .unwrap();
    db.insert_graph_run(&run_at("n2", GraphRunStatus::Running, now))
        .unwrap();
    assert_eq!(bar_states(&db, &g), [Pending, Current, Pending]);
}

#[test]
fn all_passed_while_running_keeps_last_node_current() {
    let (db, g) = seeded(GraphSpecStatus::Running);
    for node in ["n1", "n2", "n3"] {
        db.insert_graph_run(&make_run("g1", "s1", node, GraphRunStatus::Pass, None))
            .unwrap();
    }
    assert_eq!(bar_states(&db, &g), [Passed, Passed, Current]);
}

#[test]
fn paused_graph_has_no_current_node() {
    let (db, mut g) = seeded(GraphSpecStatus::Running);
    g.status = GraphStatus::Paused;
    db.insert_graph_run(&make_run("g1", "s1", "n1", GraphRunStatus::Pass, None))
        .unwrap();
    db.insert_graph_run(&run_at("n2", GraphRunStatus::Interrupted, Utc::now()))
        .unwrap();
    assert_eq!(bar_states(&db, &g), [Passed, Pending, Pending]);
}

#[test]
fn graph_awaiting_approval_marks_the_waiting_node_approval() {
    let (db, mut g) = seeded(GraphSpecStatus::Running);
    g.status = GraphStatus::AwaitingApproval;
    db.insert_graph_run(&make_run("g1", "s1", "n1", GraphRunStatus::Pass, None))
        .unwrap();
    db.insert_graph_run(&run_at("n2", GraphRunStatus::Waiting, Utc::now()))
        .unwrap();
    assert_eq!(bar_states(&db, &g), [Passed, Approval, Pending]);
}

#[test]
fn spec_not_started_is_all_pending_and_finished_queue_all_passed() {
    let (db, g) = seeded(GraphSpecStatus::Pending);
    assert_eq!(bar_states(&db, &g), [Pending, Pending, Pending]);

    let (db, g) = seeded(GraphSpecStatus::Completed);
    assert_eq!(bar_states(&db, &g), [Passed, Passed, Passed]);
}
