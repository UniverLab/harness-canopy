//! `graph_control continue` (`retry_current_node`) on a paused queue member
//! that a daemon restart returned to `pending`: the reply names the settled
//! node it resumes after, so the endpoint wiring is covered, not only the
//! helper it calls.
use super::*;
use crate::domain::graphs::{
    GraphEdge, GraphEdgeCondition, GraphNode, GraphNodeKind, GraphNodeRun, GraphRunStatus,
    GraphSpec, GraphSpecStatus,
};
use crate::domain::queues::Queue;

fn check_node(id: &str, spec_id: &str, position: i64) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        spec_id: Some(spec_id.to_string()),
        graph_id: None,
        name: id.to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({"command": "true", "success_condition": "exit_code_0"}),
        position,
        created_at: chrono::Utc::now(),
    }
}

#[tokio::test]
async fn continue_after_restart_reply_names_the_settled_node() {
    let (dir, db, handler) = endpoint_test_handler();
    let lp = insert_test_graph(&db, dir.path());
    // A queue member: no graph binding, pending after reconciliation.
    let member = GraphSpec {
        intent: None,
        id: "spec-endpoint-q".to_string(),
        graph_id: None,
        name: "Queue member".to_string(),
        description: Some(valid_spec_description()),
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
        spec_type: None,
        spec_scope: None,
        spec_code: None,
        review_state: crate::domain::graphs::SpecReviewState::Approved,
        review_findings: None,
        created_by_session: None,
    };
    db.insert_graph_spec(&member).unwrap();
    db.insert_queue(&Queue {
        id: "queue-endpoint".to_string(),
        name: "Queue".to_string(),
        created_at: chrono::Utc::now(),
    })
    .unwrap();
    db.append_queue_member("queue-endpoint", &member.id, None)
        .unwrap();
    db.set_graph_active_run_queue(&lp.id, Some("queue-endpoint"))
        .unwrap();
    db.insert_graph_node(&check_node("node-a", &member.id, 1))
        .unwrap();
    db.insert_graph_node(&check_node("node-b", &member.id, 2))
        .unwrap();
    db.insert_graph_edge(&GraphEdge {
        id: "edge-ab".to_string(),
        spec_id: Some(member.id.clone()),
        graph_id: None,
        from_node: "node-a".to_string(),
        to_node: "node-b".to_string(),
        condition: GraphEdgeCondition::Pass,
    })
    .unwrap();
    let at = chrono::Utc::now();
    db.insert_graph_run(&GraphNodeRun {
        id: "run-a".to_string(),
        graph_id: lp.id.clone(),
        spec_id: member.id.clone(),
        node_id: "node-a".to_string(),
        status: GraphRunStatus::Pass,
        input: None,
        output: Some(serde_json::json!({"from": "node-a"})),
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
    db.update_graph_status(&lp.id, GraphStatus::Paused, None, None)
        .unwrap();

    let result = call_graph_action(
        &handler,
        "graph_control",
        "continue",
        params_id(GraphContinueParams {
            graph_id: lp.id.clone(),
            mode: "retry_current_node".to_string(),
            node_id: None,
            spec_id: None,
            workdir: None,
        }),
    )
    .await
    .unwrap();

    assert!(!is_err(&result), "{}", text(&result));
    assert!(
        text(&result).contains("Resumes after settled node 'node-a'"),
        "reply names the settled node: {}",
        text(&result)
    );
}
