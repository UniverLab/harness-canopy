//! `intelligence_admin` maintenance actions: a node session's confirm and
//! dismiss are refused before anything runs, and the operator's confirm
//! applies the proposal.

use super::part30_tests::{parts_with_headers, CanopyEnv};
use super::*;
use crate::daemon::handler::IntelligenceAdminObject;
use crate::db::intelligence::maintenance::{MaintenanceRunRecord, RUN_APPLIED, RUN_PROPOSED};
use crate::db::intelligence::IntelligenceNodeInput;
use crate::shared::sync_identity::{
    CANOPY_GRAPH_ID_HEADER, CANOPY_NODE_ID_HEADER, CANOPY_NODE_RUN_ID_HEADER,
};

const PROJECT: &str = "proj-admin";
const NODE_REFUSAL: &str =
    "maintenance proposals belong to the operator; a node session cannot confirm or dismiss one.";
const NODE_HEADERS: [(&str, &str); 3] = [
    (CANOPY_GRAPH_ID_HEADER, "graph-1"),
    (CANOPY_NODE_ID_HEADER, "node-1"),
    (CANOPY_NODE_RUN_ID_HEADER, "run-1"),
];

/// One active node and a `proposed` run that archives it.
fn insert_proposal(db: &Database, run_id: &str) {
    db.upsert_intelligence_node(IntelligenceNodeInput {
        id: Some("n-1".to_string()),
        kind: Some("fact".to_string()),
        status: None,
        title: Some("node one".to_string()),
        body: Some("body".to_string()),
        body_replace: None,
        metadata: None,
        project_hash: Some(Some(PROJECT.to_string())),
        session_id: None,
        relations: None,
    })
    .unwrap();
    let plan = r#"{"operations":[{"op":"archive","id":"n-1","rationale":"stale"}]}"#;
    db.record_maintenance_run(&MaintenanceRunRecord {
        id: run_id.to_string(),
        project_hash: PROJECT.to_string(),
        trigger_reason: "test".to_string(),
        status: RUN_PROPOSED.to_string(),
        plan_json: plan.to_string(),
        verdict: "approved".to_string(),
        review_notes: String::new(),
        diff_json: "[]".to_string(),
        pre_image_json: "[]".to_string(),
        created_at: chrono::Utc::now().timestamp(),
        rolled_back_at: None,
    })
    .unwrap();
}

fn run_status(db: &Database, run_id: &str) -> String {
    db.list_maintenance_runs(PROJECT)
        .unwrap()
        .into_iter()
        .find(|run| run.id == run_id)
        .unwrap()
        .status
}

/// `intelligence_admin` with the given JSON arguments, carrying request parts.
async fn admin_json(
    handler: &TaskTriggerHandler,
    value: serde_json::Value,
    parts: Option<axum::http::request::Parts>,
) -> CallToolResult {
    let object = crate::daemon::actions::ActionObject(value.as_object().cloned().unwrap());
    handler
        .intelligence_admin(
            Parameters(IntelligenceAdminObject(object)),
            OptionalExtension(parts),
        )
        .await
        .unwrap()
}

/// `intelligence_admin` with `action` and `run_id`, carrying request parts.
async fn admin(
    handler: &TaskTriggerHandler,
    action: &str,
    run_id: &str,
    parts: Option<axum::http::request::Parts>,
) -> CallToolResult {
    let value = serde_json::json!({ "action": action, "run_id": run_id });
    admin_json(handler, value, parts).await
}

#[tokio::test]
async fn maintenance_proposals_action_lists_node_titles_and_rationale() {
    let (_dir, db, handler) = endpoint_test_handler();
    insert_proposal(&db, "run-list");
    let _env = CanopyEnv::operator();
    let value = serde_json::json!({ "action": "maintenance_proposals", "project_hash": PROJECT });
    let listed = admin_json(&handler, value, None).await;
    assert!(!is_err(&listed), "{}", text(&listed));
    let body = text(&listed);
    assert!(body.contains("run-list"), "{body}");
    assert!(body.contains("node one"), "{body}");
    assert!(body.contains("stale"), "{body}");
    assert_eq!(run_status(&db, "run-list"), RUN_PROPOSED);
}

#[tokio::test]
async fn node_session_cannot_confirm_or_dismiss_a_proposal() {
    let (_dir, db, handler) = endpoint_test_handler();
    insert_proposal(&db, "run-node");
    let _env = CanopyEnv::operator();
    for action in ["maintenance_confirm", "maintenance_dismiss"] {
        let refused = admin(
            &handler,
            action,
            "run-node",
            Some(parts_with_headers(&NODE_HEADERS)),
        )
        .await;
        assert!(is_err(&refused), "{action}: {}", text(&refused));
        assert!(text(&refused).contains(NODE_REFUSAL), "{}", text(&refused));
    }
    assert_eq!(run_status(&db, "run-node"), RUN_PROPOSED);
    assert_eq!(
        db.get_intelligence_node("n-1").unwrap().unwrap().lifecycle,
        "active"
    );
}

#[tokio::test]
async fn operator_session_confirms_the_proposal() {
    let (_dir, db, handler) = endpoint_test_handler();
    insert_proposal(&db, "run-op");
    let _env = CanopyEnv::operator();
    let applied = admin(&handler, "maintenance_confirm", "run-op", None).await;
    assert!(!is_err(&applied), "{}", text(&applied));
    assert_eq!(run_status(&db, "run-op"), RUN_APPLIED);
    assert_eq!(
        db.get_intelligence_node("n-1").unwrap().unwrap().lifecycle,
        "archived"
    );
}
