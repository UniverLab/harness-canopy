//! Tests of the `approval` tool (`handler_approval_queue.rs`): list, get,
//! approve and reject by id, the not-found and already-decided texts, parity
//! with `graph_control approve`, the operator-only refusal, and the settle
//! race guard.
use super::*;
use crate::daemon::params::GraphApproveParams;
use crate::domain::graphs::{
    Graph, GraphNode, GraphNodeKind, GraphNodeRun, GraphRunStatus, GraphSpec, GraphSpecStatus,
    GraphStatus, SpecReviewState,
};
use crate::shared::sync_identity::{CANOPY_GRAPH_ID_HEADER, CANOPY_MCP_PROFILE_HEADER};

const NODE_REFUSAL: &str = "approvals belong to the operator; a node session cannot decide them.";

fn queue_graph(id: &str, name: &str, workdir: &str) -> Graph {
    Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode: crate::domain::graphs::ApprovalMode::Gate,
        infra_node_id: None,
        id: id.to_string(),
        name: name.to_string(),
        description: None,
        workdir: workdir.to_string(),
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
        require_spec_type: false,
        spec_review_mode: Default::default(),
        enabled: true,
        enable_at: None,
        expires_at: None,
    }
}

fn queue_spec(graph_id: &str, spec_id: &str) -> GraphSpec {
    GraphSpec {
        intent: None,
        id: spec_id.to_string(),
        graph_id: Some(graph_id.to_string()),
        name: format!("Spec {spec_id}"),
        description: Some("Objective:\n- test".to_string()),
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
        spec_code: None,
        spec_scope: None,
        spec_type: None,
        review_state: SpecReviewState::Approved,
        review_findings: None,
        created_by_session: None,
    }
}

/// Seed a graph parked at an approval gate with one waiting run whose
/// output carries `requested_at`, the prompt and the artifact list.
fn seed_queue_item(db: &Database, graph_id: &str, name: &str, run_id: &str, requested_at: &str) {
    let workdir = std::env::temp_dir().to_string_lossy().to_string();
    db.insert_graph(&queue_graph(graph_id, name, &workdir))
        .unwrap();
    let spec_id = format!("spec-{graph_id}");
    let node_id = format!("node-{graph_id}");
    db.insert_graph_spec(&queue_spec(graph_id, &spec_id))
        .unwrap();
    db.insert_graph_node(&GraphNode {
        id: node_id.clone(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: "Review".to_string(),
        kind: GraphNodeKind::Approval,
        config: serde_json::json!({
            "prompt_template": "Approve {{spec_name}}?",
            "artifacts": ["out.txt"]
        }),
        position: 1,
        created_at: chrono::Utc::now(),
    })
    .unwrap();
    db.insert_graph_run(&GraphNodeRun {
        id: run_id.to_string(),
        graph_id: graph_id.to_string(),
        spec_id,
        node_id,
        status: GraphRunStatus::Waiting,
        input: None,
        output: Some(serde_json::json!({
            "kind": "approval",
            "state": "pending",
            "prompt": format!("Approve {run_id}? Please review the change."),
            "artifacts": ["out.txt"],
            "requested_at": requested_at,
        })),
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

async fn call_approval(
    handler: &TaskTriggerHandler,
    parts: Option<axum::http::request::Parts>,
    args: serde_json::Value,
) -> Result<CallToolResult, rmcp::ErrorData> {
    let object = args.as_object().cloned().expect("object args");
    handler
        .approval(
            crate::daemon::params_extract::Parameters(
                crate::daemon::handler_approval_queue::ApprovalObject(
                    crate::daemon::actions::ActionObject(object),
                ),
            ),
            OptionalExtension(parts),
        )
        .await
}

async fn approval(handler: &TaskTriggerHandler, args: serde_json::Value) -> CallToolResult {
    call_approval(handler, None, args).await.unwrap()
}

fn parse(result: &CallToolResult) -> serde_json::Value {
    serde_json::from_str(&raw_text(result))
        .unwrap_or_else(|e| panic!("not JSON ({e}): {}", raw_text(result)))
}

fn request_parts(headers: &[(&str, &str)]) -> axum::http::request::Parts {
    let mut builder = axum::http::Request::builder();
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    builder.body(()).unwrap().into_parts().0
}

#[tokio::test]
async fn list_shows_waiting_approvals_oldest_first_and_filters_by_graph() {
    let (_dir, db, handler) = endpoint_test_handler();
    seed_queue_item(&db, "g-a", "Alpha", "run-a1", "2026-01-02T00:00:00+00:00");
    seed_queue_item(&db, "g-b", "Beta", "run-b1", "2026-01-01T00:00:00+00:00");

    let all = parse(&approval(&handler, serde_json::json!({"action": "list"})).await);
    let ids: Vec<&str> = all["approvals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["approval_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["run-b1", "run-a1"], "oldest requested_at first");
    let first = &all["approvals"][0];
    assert_eq!(first["graph_name"], "Beta");
    assert_eq!(first["status"], "pending");
    assert!(first["summary"]
        .as_str()
        .unwrap()
        .starts_with("Approve run-b1?"));
    assert!(
        first.get("prompt").is_none(),
        "list carries summary, not prompt"
    );

    let by_id = parse(
        &approval(
            &handler,
            serde_json::json!({"action": "list", "graph_id": "g-a"}),
        )
        .await,
    );
    assert_eq!(by_id["approvals"].as_array().unwrap().len(), 1);
    assert_eq!(by_id["approvals"][0]["approval_id"], "run-a1");

    let by_name = parse(
        &approval(
            &handler,
            serde_json::json!({"action": "list", "graph_id": "Beta"}),
        )
        .await,
    );
    assert_eq!(by_name["approvals"][0]["approval_id"], "run-b1");

    let approved = parse(
        &approval(
            &handler,
            serde_json::json!({"action": "list", "status": "approved"}),
        )
        .await,
    );
    assert_eq!(approved, serde_json::json!({"approvals": []}));
}

#[tokio::test]
async fn get_returns_the_full_prompt_and_artifacts() {
    let (_dir, db, handler) = endpoint_test_handler();
    seed_queue_item(&db, "g-a", "Alpha", "run-a1", "2026-01-02T00:00:00+00:00");

    let result = approval(
        &handler,
        serde_json::json!({"action": "get", "approval_id": "run-a1"}),
    )
    .await;
    assert!(!is_err(&result), "{}", raw_text(&result));
    let item = parse(&result);
    assert_eq!(item["approval_id"], "run-a1");
    assert_eq!(item["prompt"], "Approve run-a1? Please review the change.");
    assert_eq!(item["artifacts"], serde_json::json!(["out.txt"]));
    assert!(item["decided_at"].is_null());
}

#[tokio::test]
async fn approve_by_id_settles_pass_with_comment_and_reads_approved() {
    let (_dir, db, handler) = endpoint_test_handler();
    seed_queue_item(&db, "g-a", "Alpha", "run-a1", "2026-01-02T00:00:00+00:00");

    let result = approval(
        &handler,
        serde_json::json!({"action": "approve", "approval_id": "run-a1", "comment": " ship it "}),
    )
    .await;
    assert!(!is_err(&result), "{}", raw_text(&result));
    let run = db.get_graph_run("run-a1").unwrap().unwrap();
    assert_eq!(run.status, GraphRunStatus::Pass);
    assert_eq!(run.output.as_ref().unwrap()["state"], "approved");
    assert_eq!(
        db.get_graph("g-a").unwrap().unwrap().status,
        GraphStatus::Paused,
        "deciding the approval moves the graph off awaiting_approval"
    );

    let item = parse(
        &approval(
            &handler,
            serde_json::json!({"action": "get", "approval_id": "run-a1"}),
        )
        .await,
    );
    assert_eq!(item["status"], "approved");
    assert_eq!(item["comment"], "ship it");
    assert!(!item["decided_at"].is_null());
}

#[tokio::test]
async fn reject_by_id_settles_fail_and_a_second_decision_is_refused() {
    let (_dir, db, handler) = endpoint_test_handler();
    seed_queue_item(&db, "g-b", "Beta", "run-b1", "2026-01-01T00:00:00+00:00");

    let result = approval(
        &handler,
        serde_json::json!({"action": "reject", "approval_id": "run-b1"}),
    )
    .await;
    assert!(!is_err(&result), "{}", raw_text(&result));
    let run = db.get_graph_run("run-b1").unwrap().unwrap();
    assert_eq!(run.status, GraphRunStatus::Fail);
    assert_eq!(run.output.as_ref().unwrap()["state"], "rejected");
    assert!(
        run.output.as_ref().unwrap()["comment"].is_null(),
        "an absent comment is stored as null"
    );

    let again = approval(
        &handler,
        serde_json::json!({"action": "approve", "approval_id": "run-b1"}),
    )
    .await;
    assert!(is_err(&again));
    assert_eq!(raw_text(&again), "approval 'run-b1' is already rejected.");
}

#[tokio::test]
async fn unknown_id_returns_the_not_found_text() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let result = approval(
        &handler,
        serde_json::json!({"action": "approve", "approval_id": "run-missing"}),
    )
    .await;
    assert!(is_err(&result));
    assert_eq!(raw_text(&result), "approval 'run-missing' not found.");
    let got = approval(
        &handler,
        serde_json::json!({"action": "get", "approval_id": "run-missing"}),
    )
    .await;
    assert_eq!(raw_text(&got), "approval 'run-missing' not found.");
}

#[tokio::test]
async fn graph_control_approve_reads_as_approved_through_approval_get() {
    let (_dir, db, handler) = endpoint_test_handler();
    seed_queue_item(&db, "g-c", "Gamma", "run-c1", "2026-01-03T00:00:00+00:00");

    let result = call_graph_action(
        &handler,
        "graph_control",
        "approve",
        GraphApproveParams {
            graph_id: "g-c".to_string(),
            comment: Some("via graph".to_string()),
        },
    )
    .await
    .unwrap();
    assert!(!is_err(&result), "{}", raw_text(&result));

    let item = parse(
        &approval(
            &handler,
            serde_json::json!({"action": "get", "approval_id": "run-c1"}),
        )
        .await,
    );
    assert_eq!(item["status"], "approved");
    assert_eq!(item["comment"], "via graph");
}

#[tokio::test]
async fn node_bound_requests_are_refused_for_every_action() {
    let (_dir, db, handler) = endpoint_test_handler();
    seed_queue_item(&db, "g-a", "Alpha", "run-a1", "2026-01-02T00:00:00+00:00");
    let graph_header = request_parts(&[(CANOPY_GRAPH_ID_HEADER, "g-a")]);
    let profile_header = request_parts(&[(CANOPY_MCP_PROFILE_HEADER, "node")]);
    let actions = [
        serde_json::json!({"action": "list"}),
        serde_json::json!({"action": "get", "approval_id": "run-a1"}),
        serde_json::json!({"action": "approve", "approval_id": "run-a1"}),
        serde_json::json!({"action": "reject", "approval_id": "run-a1"}),
    ];
    for parts in [graph_header, profile_header] {
        for args in &actions {
            let result = call_approval(&handler, Some(parts.clone()), args.clone())
                .await
                .unwrap();
            assert!(is_err(&result), "{args}");
            assert_eq!(raw_text(&result), NODE_REFUSAL, "{args}");
        }
    }
    let run = db.get_graph_run("run-a1").unwrap().unwrap();
    assert_eq!(
        run.status,
        GraphRunStatus::Waiting,
        "a refused decision writes nothing"
    );
}

#[tokio::test]
async fn settle_refuses_when_the_graph_left_awaiting_approval() {
    let (_dir, db, _handler) = endpoint_test_handler();
    seed_queue_item(&db, "g-r", "Race", "run-r1", "2026-01-04T00:00:00+00:00");
    db.update_graph_status("g-r", GraphStatus::Paused, None, None)
        .unwrap();

    let outcome = db
        .settle_approval_run("run-r1", true, None, chrono::Utc::now())
        .unwrap();
    assert!(
        matches!(
            outcome,
            crate::db::graphs::ApprovalRunOutcome::NotAwaitingApproval { .. }
        ),
        "{outcome:?}"
    );
    let run = db.get_graph_run("run-r1").unwrap().unwrap();
    assert_eq!(run.status, GraphRunStatus::Waiting, "no row changed");
    assert_eq!(run.output.as_ref().unwrap()["state"], "pending");
}
