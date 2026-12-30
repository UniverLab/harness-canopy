//! Requirement 8 for cron triggers: a graph holding only parked items is not
//! blocked by the in-flight lookup the tick uses, so a cron tick starts it;
//! a classic `awaiting_approval` graph (a `waiting` approval run of a live
//! spec) is in flight and is not.
use super::*;
use crate::domain::graphs::{
    ApprovalMode, Graph, GraphNode, GraphNodeKind, GraphNodeRun, GraphRunStatus, GraphSpec,
    GraphSpecStatus, GraphStatus, SpecReviewState,
};

fn test_scheduler_and_engine() -> (Arc<Database>, CronScheduler, Arc<GraphEngine>) {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(Database::new(&dir.path().join("test.db")).unwrap());
    crate::test_support::hold(dir);
    let executor = Arc::new(Executor::new(
        db.clone(),
        Arc::new(crate::application::notification_service::DefaultNotificationService),
    ));
    let graph_engine = Arc::new(GraphEngine::new(
        db.clone(),
        Arc::new(crate::application::notification_service::DefaultNotificationService),
    ));
    let scheduler = CronScheduler::with_graphs(db.clone(), executor, Arc::clone(&graph_engine));
    (db, scheduler, graph_engine)
}

fn awaiting_graph(db: &Database, graph_id: &str, spec_status: GraphSpecStatus) -> Graph {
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
        name: format!("cron {graph_id}"),
        description: None,
        workdir: std::env::temp_dir().to_string_lossy().to_string(),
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

#[test]
fn a_graph_holding_only_parked_items_is_startable_by_a_cron_tick() {
    let (db, scheduler, _engine) = test_scheduler_and_engine();
    let graph = awaiting_graph(&db, "cron-parked", GraphSpecStatus::Parked);

    assert!(find_in_flight_run(&db, &graph.id).unwrap().is_none());
    let lp = db.get_graph(&graph.id).unwrap().unwrap();
    assert!(
        !scheduler.skip_unfireable_graph(&lp).unwrap(),
        "a parked-only graph is not skipped by the cron tick"
    );
}

#[test]
fn a_classic_awaiting_approval_graph_is_in_flight_for_a_cron_tick() {
    let (db, _scheduler, _engine) = test_scheduler_and_engine();
    let graph = awaiting_graph(&db, "cron-classic", GraphSpecStatus::Running);

    assert!(
        find_in_flight_run(&db, &graph.id).unwrap().is_some(),
        "the classic gate's waiting run blocks the tick's launch"
    );
}
