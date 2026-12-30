//! Requirement 8 for watch triggers: a graph holding only parked items is
//! started by a watch event, while a classic `awaiting_approval` graph (a
//! `waiting` approval run of a live spec) still is not.
use super::*;
use crate::domain::graphs::{
    ApprovalMode, GraphNode, GraphNodeKind, GraphNodeRun, GraphRunStatus, GraphSpec,
    GraphSpecStatus, GraphStatus, SpecReviewState,
};

/// Insert an `awaiting_approval` queue graph whose approval run belongs to a
/// spec in `spec_status`.
fn awaiting_graph(db: &Database, graph_id: &str, spec_status: GraphSpecStatus) -> Graph {
    let workdir = std::env::temp_dir().to_string_lossy().to_string();
    let graph = Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode: ApprovalMode::Queue,
        infra_node_id: None,
        require_spec_type: false,
        spec_review_mode: Default::default(),
        id: graph_id.to_string(),
        name: format!("watch {graph_id}"),
        description: None,
        workdir,
        status: GraphStatus::AwaitingApproval,
        trigger: None,
        created_at: chrono::Utc::now(),
        started_at: None,
        completed_at: None,
        autorun_at: None,
        auto_continue_at: None,
        auto_continue_action: None,
        active_run_queue_id: None,
        hooks: std::collections::BTreeMap::new(),
        enabled: true,
        enable_at: None,
        expires_at: None,
    };
    db.insert_graph(&graph).unwrap();
    let spec_id = format!("spec-{graph_id}");
    db.insert_graph_spec(&GraphSpec {
        intent: None,
        id: spec_id.clone(),
        graph_id: Some(graph_id.to_string()),
        name: "Approve me".to_string(),
        description: None,
        position: 1,
        parallelizable: false,
        status: spec_status,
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
    let node_id = format!("node-{graph_id}");
    db.insert_graph_node(&GraphNode {
        id: node_id.clone(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: "Review".to_string(),
        kind: GraphNodeKind::Approval,
        config: serde_json::json!({ "prompt_template": "Review." }),
        position: 1,
        created_at: chrono::Utc::now(),
    })
    .unwrap();
    db.insert_graph_run(&GraphNodeRun {
        id: format!("run-{graph_id}"),
        graph_id: graph_id.to_string(),
        spec_id,
        node_id,
        status: GraphRunStatus::Waiting,
        input: None,
        output: Some(serde_json::json!({ "state": "pending" })),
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
    graph
}

fn fire(db: &Arc<Database>, graph_id: &str) -> bool {
    let engine = Arc::new(GraphEngine::new(
        Arc::clone(db),
        Arc::new(crate::application::notification_service::DefaultNotificationService),
    ));
    fire_watch_graph(
        graph_id.to_string(),
        db,
        engine,
        &Arc::new(AtomicBool::new(false)),
        "/tmp/parked.md",
        "modify",
    )
}

#[tokio::test]
async fn a_graph_holding_only_parked_items_is_started_by_a_watch_event() {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(Database::new(&dir.path().join("test.db")).unwrap());
    awaiting_graph(&db, "watch-parked", GraphSpecStatus::Parked);

    assert!(
        fire(&db, "watch-parked"),
        "a parked-only graph takes the watch event"
    );
}

#[tokio::test]
async fn a_classic_awaiting_approval_graph_still_skips_the_watch_event() {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(Database::new(&dir.path().join("test.db")).unwrap());
    awaiting_graph(&db, "watch-classic", GraphSpecStatus::Running);

    assert!(
        !fire(&db, "watch-classic"),
        "a waiting approval run of a live spec is in flight"
    );
}
