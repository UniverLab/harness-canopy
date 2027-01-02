//! The cron auto-continue of a paused queue member that a daemon restart
//! returned to `pending`: it settles the member first, so the retry check
//! accepts it and the resume starts after the settled node.
use super::*;
use crate::domain::graphs::{
    Graph, GraphEdge, GraphEdgeCondition, GraphNode, GraphNodeKind, GraphNodeRun, GraphRunStatus,
    GraphSpec, GraphSpecStatus, GraphStatus,
};
use crate::domain::queues::Queue;
use crate::domain::spec_review::SpecReviewState;

#[tokio::test]
async fn cron_auto_continue_settles_a_stranded_queue_member_before_resuming() {
    let (db, scheduler) = test_scheduler_with_graphs();
    let workdir = tempfile::tempdir().unwrap();
    let graph_id = "cron-settled-queue".to_string();
    db.insert_graph(&Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode: crate::domain::graphs::ApprovalMode::Gate,
        infra_node_id: None,
        id: graph_id.clone(),
        name: "Cron settled queue".to_string(),
        description: None,
        workdir: workdir.path().to_string_lossy().to_string(),
        status: GraphStatus::Paused,
        trigger: None,
        created_at: Utc::now(),
        started_at: None,
        completed_at: None,
        autorun_at: None,
        auto_continue_at: None,
        auto_continue_action: None,
        active_run_queue_id: Some("queue-cron".to_string()),
        hooks: std::collections::BTreeMap::new(),
        require_spec_type: false,
        spec_review_mode: Default::default(),
        enabled: true,
        enable_at: None,
        expires_at: None,
    })
    .unwrap();
    db.insert_graph_spec(&GraphSpec {
        intent: None,
        id: "spec-cron-q".to_string(),
        graph_id: None,
        name: "spec-cron-q".to_string(),
        description: None,
        position: 1,
        parallelizable: false,
        status: GraphSpecStatus::Pending,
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
        review_state: SpecReviewState::Approved,
        review_findings: None,
        created_by_session: None,
    })
    .unwrap();
    db.insert_queue(&Queue {
        id: "queue-cron".to_string(),
        name: "queue-cron".to_string(),
        created_at: Utc::now(),
    })
    .unwrap();
    db.append_queue_member("queue-cron", "spec-cron-q", None)
        .unwrap();
    for (id, position) in [("cron-node-a", 1), ("cron-node-b", 2)] {
        db.insert_graph_node(&GraphNode {
            id: id.to_string(),
            spec_id: Some("spec-cron-q".to_string()),
            graph_id: None,
            name: id.to_string(),
            kind: GraphNodeKind::Check,
            config: serde_json::json!({"command": "true", "success_condition": "exit_code_0"}),
            position,
            created_at: Utc::now(),
        })
        .unwrap();
    }
    db.insert_graph_edge(&GraphEdge {
        id: "cron-edge-ab".to_string(),
        spec_id: Some("spec-cron-q".to_string()),
        graph_id: None,
        from_node: "cron-node-a".to_string(),
        to_node: "cron-node-b".to_string(),
        condition: GraphEdgeCondition::Pass,
    })
    .unwrap();
    let at = Utc::now();
    db.insert_graph_run(&GraphNodeRun {
        id: "cron-run-a".to_string(),
        graph_id: graph_id.clone(),
        spec_id: "spec-cron-q".to_string(),
        node_id: "cron-node-a".to_string(),
        status: GraphRunStatus::Pass,
        input: None,
        output: Some(serde_json::json!({"from": "cron-node-a"})),
        started_at: at,
        completed_at: Some(at),
        iteration: 1,
        pid: None,
        boot_id: None,
        session_id: None,
        executed_platform: None,
        executed_model: None,
    })
    .unwrap();
    db.schedule_graph_auto_continue(&graph_id, Utc::now() - chrono::Duration::minutes(1), None)
        .unwrap();

    scheduler.fire_due_auto_continue_graphs(Utc::now()).unwrap();

    // Without the settle step the pending member fails the retry check and
    // stays pending; with it the member is resumed (interrupted or beyond).
    let spec = db.get_graph_spec("spec-cron-q").unwrap().unwrap();
    assert_ne!(
        spec.status,
        GraphSpecStatus::Pending,
        "auto-continue must resume the member"
    );
    assert!(db
        .get_graph(&graph_id)
        .unwrap()
        .unwrap()
        .auto_continue_at
        .is_none());
}
