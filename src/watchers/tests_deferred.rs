//! Deferred watch fire: an event skipped by an in-flight run launches the graph
//! once that run ends (one deferred event per graph), a disabled, deleted or
//! expired graph drops it with a `Note`, and a paused graph never defers.
//! The deferred task runs at a 20 ms interval in these tests.
use super::*;
use crate::domain::graphs::{GraphRunStatus, GraphSpec, GraphSpecStatus, SpecReviewState};

const TEST_INTERVAL: std::time::Duration = std::time::Duration::from_millis(20);
const FIRED: &str = "watch trigger fired: modify on /tmp/t.md (deferred)";

fn test_db() -> (tempfile::TempDir, Arc<Database>) {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(Database::new(&dir.path().join("test.db")).unwrap());
    (dir, db)
}

fn test_engine(db: &Arc<Database>) -> Arc<GraphEngine> {
    Arc::new(GraphEngine::new(
        Arc::clone(db),
        Arc::new(crate::application::notification_service::DefaultNotificationService),
    ))
}

fn test_graph(id: &str, status: GraphStatus) -> Graph {
    Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode: crate::domain::graphs::ApprovalMode::Gate,
        infra_node_id: None,
        id: id.to_string(),
        name: format!("{id} name"),
        description: None,
        workdir: "/tmp/deferred-test".to_string(),
        status,
        trigger: None,
        created_at: chrono::Utc::now(),
        started_at: None,
        completed_at: None,
        autorun_at: None,
        auto_continue_at: None,
        auto_continue_action: None,
        active_run_queue_id: None,
        hooks: std::collections::BTreeMap::new(),
        require_spec_type: false,
        spec_review_mode: Default::default(),
        enabled: true,
        enable_at: None,
        expires_at: None,
    }
}

/// Insert a draft graph with one running spec and node, plus the in-flight
/// run `run-<tag>`. Spec and node ids are `spec-<graph id>` and `node-<graph id>`.
fn insert_graph_with_run(db: &Database, graph_id: &str, tag: &str) {
    db.insert_graph(&test_graph(graph_id, GraphStatus::Draft))
        .unwrap();
    let spec_id = format!("spec-{graph_id}");
    let node_id = format!("node-{graph_id}");
    db.insert_graph_spec(&GraphSpec {
        intent: None,
        id: spec_id.clone(),
        graph_id: Some(graph_id.to_string()),
        name: "Spec A".to_string(),
        description: None,
        position: 1,
        parallelizable: false,
        status: GraphSpecStatus::Running,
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
        spec_type: None,
        spec_scope: None,
        spec_code: None,
        review_state: SpecReviewState::Approved,
        review_findings: None,
        created_by_session: None,
    })
    .unwrap();
    db.insert_graph_node(&crate::domain::graphs::GraphNode {
        id: node_id.clone(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: "node".to_string(),
        kind: crate::domain::graphs::GraphNodeKind::Check,
        config: serde_json::json!({"command": "true", "success_condition": "exit_code_0"}),
        position: 1,
        created_at: chrono::Utc::now(),
    })
    .unwrap();
    insert_run(db, graph_id, &spec_id, &node_id, tag);
}

fn insert_run(db: &Database, graph_id: &str, spec_id: &str, node_id: &str, tag: &str) {
    db.insert_graph_run(&crate::domain::graphs::GraphNodeRun {
        id: format!("run-{tag}"),
        graph_id: graph_id.to_string(),
        spec_id: spec_id.to_string(),
        node_id: node_id.to_string(),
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
    .unwrap();
}

fn end_run(db: &Database, tag: &str) {
    db.update_graph_run_result(
        &format!("run-{tag}"),
        GraphRunStatus::Pass,
        None,
        Some(chrono::Utc::now()),
    )
    .unwrap();
}

fn note_messages(db: &Database, graph_id: &str) -> Vec<String> {
    db.list_graph_events(graph_id, None, None, Some(&["note".to_string()]), 200)
        .unwrap()
        .into_iter()
        .map(|row| row.message)
        .collect()
}

fn count_note(db: &Database, graph_id: &str, message: &str) -> usize {
    note_messages(db, graph_id)
        .iter()
        .filter(|m| m.as_str() == message)
        .count()
}

/// Start the deferred task as `fire_watch_graph` does after its first
/// in-flight skip, with the flag already set and a 20 ms interval.
fn start_deferred(db: &Arc<Database>, graph_id: &str, pending: &Arc<AtomicBool>) {
    pending.store(true, Ordering::SeqCst);
    spawn_deferred_fire(
        Arc::clone(db),
        test_engine(db),
        graph_id.to_string(),
        "/tmp/t.md".to_string(),
        "modify".to_string(),
        Arc::clone(pending),
        TEST_INTERVAL,
    );
}

async fn sleep_ms(ms: u64) {
    tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
}

/// Wait up to two seconds for the deferred task to clear the flag.
async fn wait_for_clear(pending: &AtomicBool) {
    wait_for_clear_timeout(pending, 200, 10).await;
}

/// Wait up to `rounds * millis` ms for the deferred task to clear the flag.
async fn wait_for_clear_timeout(pending: &AtomicBool, rounds: u32, millis: u64) {
    for _ in 0..rounds {
        if !pending.load(Ordering::SeqCst) {
            return;
        }
        sleep_ms(millis).await;
    }
    panic!("deferred flag was never cleared");
}

#[tokio::test]
async fn deferred_event_launches_once_after_run_ends() {
    let (_dir, db) = test_db();
    insert_graph_with_run(&db, "defer-a", "a");
    let pending = Arc::new(AtomicBool::new(false));
    start_deferred(&db, "defer-a", &pending);

    sleep_ms(100).await;
    assert!(
        pending.load(Ordering::SeqCst),
        "flag must stay set during the run"
    );
    assert_eq!(
        count_note(&db, "defer-a", FIRED),
        0,
        "no launch while in flight"
    );

    end_run(&db, "a");
    wait_for_clear(&pending).await;
    assert_eq!(count_note(&db, "defer-a", FIRED), 1);
}

#[tokio::test]
async fn three_events_during_one_run_launch_once() {
    let (_dir, db) = test_db();
    insert_graph_with_run(&db, "defer-b", "b");
    let engine = test_engine(&db);
    let pending = Arc::new(AtomicBool::new(false));
    // Every event goes through `fire_watch_graph`: the first in-flight
    // skip arms the deferred fire, the next two see the flag already set.
    for _ in 0..3 {
        assert!(!fire_watch_graph(
            "defer-b".to_string(),
            &db,
            Arc::clone(&engine),
            &pending,
            "/tmp/t.md",
            "modify",
        ));
    }
    assert!(
        pending.load(Ordering::SeqCst),
        "the first in-flight skip must arm the deferred fire"
    );
    assert_eq!(
        note_messages(&db, "defer-b")
            .iter()
            .filter(|m| m.contains("a run is already in flight"))
            .count(),
        3,
        "each in-flight event is recorded as skipped"
    );
    end_run(&db, "b");
    // The production deferred task ticks every 5 seconds, so allow 12.
    wait_for_clear_timeout(&pending, 120, 100).await;
    sleep_ms(50).await;
    assert_eq!(
        count_note(&db, "defer-b", FIRED),
        1,
        "one launch for three events"
    );
}

#[tokio::test]
async fn disabled_while_waiting_is_not_launched() {
    let (_dir, db) = test_db();
    insert_graph_with_run(&db, "defer-c", "c");
    let pending = Arc::new(AtomicBool::new(false));
    start_deferred(&db, "defer-c", &pending);
    sleep_ms(40).await;

    db.update_graph_lifecycle("defer-c", Some(false), None, None)
        .unwrap();
    end_run(&db, "c");
    wait_for_clear(&pending).await;
    sleep_ms(50).await;
    assert_eq!(
        count_note(&db, "defer-c", FIRED),
        0,
        "disabled graph must not launch"
    );
    assert_eq!(
        count_note(
            &db,
            "defer-c",
            "watch trigger deferred event dropped: graph is disabled (modify on /tmp/t.md)"
        ),
        1
    );
}

#[tokio::test]
async fn paused_graph_is_skipped_and_never_defers() {
    let (_dir, db) = test_db();
    db.insert_graph(&test_graph("defer-d", GraphStatus::Paused))
        .unwrap();
    let engine = test_engine(&db);
    let pending = Arc::new(AtomicBool::new(false));
    assert!(!fire_watch_graph(
        "defer-d".to_string(),
        &db,
        engine,
        &pending,
        "/tmp/d.md",
        "modify",
    ));
    assert!(
        !pending.load(Ordering::SeqCst),
        "a paused skip must not set the deferred flag"
    );
    assert_eq!(
        note_messages(&db, "defer-d"),
        vec!["watch trigger skipped: graph is paused (modify on /tmp/d.md)".to_string()]
    );
}

#[tokio::test]
async fn new_in_flight_skip_defers_again_after_a_launch() {
    let (_dir, db) = test_db();
    insert_graph_with_run(&db, "defer-e", "e1");
    let pending = Arc::new(AtomicBool::new(false));
    start_deferred(&db, "defer-e", &pending);
    end_run(&db, "e1");
    wait_for_clear(&pending).await;
    assert_eq!(count_note(&db, "defer-e", FIRED), 1);

    // A later run is in flight again: the next event defers again.
    insert_run(&db, "defer-e", "spec-defer-e", "node-defer-e", "e2");
    let engine = test_engine(&db);
    assert!(!fire_watch_graph(
        "defer-e".to_string(),
        &db,
        engine,
        &pending,
        "/tmp/t.md",
        "modify",
    ));
    assert!(
        pending.load(Ordering::SeqCst),
        "the in-flight skip after a launch must set the flag again"
    );
}

#[tokio::test]
async fn deleted_while_waiting_writes_dropped_note() {
    let (_dir, db) = test_db();
    insert_graph_with_run(&db, "defer-f", "f");
    let pending = Arc::new(AtomicBool::new(false));
    start_deferred(&db, "defer-f", &pending);
    sleep_ms(40).await;

    db.delete_graph("defer-f").unwrap();
    wait_for_clear(&pending).await;
    assert_eq!(
        count_note(
            &db,
            "defer-f",
            "watch trigger deferred event dropped: graph no longer exists (modify on /tmp/t.md)"
        ),
        1
    );
    assert_eq!(count_note(&db, "defer-f", FIRED), 0);
}
