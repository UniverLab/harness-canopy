//! The operator's optional pause `reason`: an interrupting pause writes it
//! into the interrupted run and the activity, a blank reason is absent, and
//! the wait-for-completion pause narrates it.
use super::super::*;
use super::fixtures_a::graph_fixture;
use crate::domain::graphs::{GraphNode, GraphNodeKind, GraphNodeRun, GraphRunStatus};
use std::sync::Arc;

type Fixture = (
    tempfile::TempDir,
    Arc<Database>,
    GraphEngine,
    String,
    String,
);

/// A graph in `running` with one node run in flight.
fn running_graph() -> Fixture {
    let (dir, db, engine, graph_id, spec_id) = graph_fixture().expect("graph fixture");
    db.update_graph_status(&graph_id, GraphStatus::Running, None, None)
        .expect("mark running");
    insert_in_flight_run(&db, &graph_id, &spec_id);
    (dir, db, engine, graph_id, spec_id)
}

fn insert_in_flight_run(db: &Database, graph_id: &str, spec_id: &str) {
    db.insert_graph_node(&GraphNode {
        id: "node-a".to_string(),
        spec_id: None,
        graph_id: Some(graph_id.to_string()),
        name: "Node a".to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({}),
        position: 1,
        created_at: chrono::Utc::now(),
    })
    .expect("insert node");
    db.insert_graph_run(&GraphNodeRun {
        id: "run-in-flight".to_string(),
        graph_id: graph_id.to_string(),
        spec_id: spec_id.to_string(),
        node_id: "node-a".to_string(),
        status: GraphRunStatus::Running,
        input: None,
        output: None,
        started_at: chrono::Utc::now(),
        completed_at: None,
        iteration: 1,
        pid: None,
        boot_id: None,
        session_id: None,
        executed_platform: None,
        executed_model: None,
    })
    .expect("insert running run");
}

fn activity_messages(db: &Database, workdir: &str) -> Vec<String> {
    db.list_activity_log_entries(workdir, 50)
        .expect("list activity")
        .into_iter()
        .map(|entry| entry.message)
        .collect()
}

fn run_output_reason(db: &Database, spec_id: &str) -> Option<String> {
    let runs = db.list_graph_runs_for_spec(spec_id).expect("list runs");
    assert_eq!(runs.len(), 1, "exactly the in-flight run");
    runs[0]
        .output
        .as_ref()
        .and_then(|output| output.get("reason"))
        .and_then(|reason| reason.as_str())
        .map(str::to_string)
}

#[test]
fn interrupt_with_reason_writes_it_into_the_interrupted_run() {
    let (_dir, db, engine, graph_id, spec_id) = running_graph();
    let reason = normalize_pause_reason(Some("  shift ended  ")).expect("valid reason");

    assert!(engine
        .request_pause_with_reason(&graph_id, true, reason.as_deref())
        .unwrap());

    assert_eq!(
        db.get_graph(&graph_id).unwrap().unwrap().status,
        GraphStatus::Paused
    );
    assert_eq!(
        run_output_reason(&db, &spec_id).as_deref(),
        Some("operator requested interrupt: shift ended"),
    );
}

#[test]
fn interrupt_reason_reaches_runs_settled_by_accept_run_request() {
    let (_dir, db, engine, graph_id, spec_id) = running_graph();
    let generation = engine.run_generation(&graph_id);
    assert!(engine
        .runs
        .register_wait_if_current(&graph_id, generation, "run-in-flight")
        .is_some());

    assert!(engine
        .request_pause_with_reason(&graph_id, true, Some("shift ended"))
        .unwrap());

    assert_eq!(
        run_output_reason(&db, &spec_id).as_deref(),
        Some("operator requested interrupt: shift ended"),
    );
}

#[test]
fn interrupt_without_reason_keeps_the_fixed_text() {
    let (_dir, db, engine, graph_id, spec_id) = running_graph();
    let blank = normalize_pause_reason(Some("   ")).expect("blank is valid");
    assert!(blank.is_none(), "a blank reason counts as absent");

    assert!(engine
        .request_pause_with_reason(&graph_id, true, blank.as_deref())
        .unwrap());

    assert_eq!(
        run_output_reason(&db, &spec_id).as_deref(),
        Some("operator requested interrupt"),
    );
}

#[test]
fn normalize_refuses_501_characters_and_accepts_500() {
    let at_limit = "x".repeat(500);
    assert_eq!(
        normalize_pause_reason(Some(at_limit.as_str()))
            .unwrap()
            .as_deref(),
        Some(at_limit.as_str()),
    );
    let over = "x".repeat(501);
    assert_eq!(
        normalize_pause_reason(Some(over.as_str())),
        Err("reason must be at most 500 characters."),
    );
    assert_eq!(normalize_pause_reason(None), Ok(None));
}

#[test]
fn wait_pause_narrates_the_reason_with_the_waited_for_nodes() {
    let (dir, db, engine, graph_id, _spec_id) = running_graph();
    let workdir = dir.path().to_string_lossy().to_string();

    assert!(engine
        .request_pause_with_reason(&graph_id, false, Some("lunch"))
        .unwrap());

    let messages = activity_messages(&db, &workdir);
    assert!(
        messages.contains(
            &"Pause requested; waiting for 'Node a' to finish. Reason: lunch".to_string()
        ),
        "messages: {messages:?}"
    );
}

#[test]
fn wait_pause_without_reason_keeps_the_existing_message() {
    let (dir, db, engine, graph_id, _spec_id) = running_graph();
    let workdir = dir.path().to_string_lossy().to_string();

    assert!(engine.request_pause(&graph_id, false).unwrap());

    let messages = activity_messages(&db, &workdir);
    assert!(
        messages.contains(&"Pause requested; waiting for 'Node a' to finish.".to_string()),
        "messages: {messages:?}"
    );
}

#[test]
fn immediate_pause_with_nothing_in_flight_narrates_the_reason() {
    let (dir, db, engine, graph_id, _spec_id) = running_graph();
    let workdir = dir.path().to_string_lossy().to_string();
    db.interrupt_graph_run("run-in-flight", "setup")
        .expect("settle the run");

    assert!(engine
        .request_pause_with_reason(&graph_id, false, Some("lunch"))
        .unwrap());

    let messages = activity_messages(&db, &workdir);
    assert!(
        messages.contains(&"Paused. Reason: lunch".to_string()),
        "messages: {messages:?}"
    );
}
