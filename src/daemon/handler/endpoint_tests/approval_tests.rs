//! FEAT-98 endpoint tests: `graph_control approve`/`reject` settle a graph
//! parked in `awaiting_approval`, lifecycle verbs refuse it with directions
//! to the decision verbs, and the read surfaces expose `pending_approval`.
use super::*;
use crate::daemon::params::{GraphApproveParams, GraphGetParams, GraphRejectParams};
use crate::domain::graphs::{
    Graph, GraphNode, GraphNodeKind, GraphNodeRun, GraphRunStatus, GraphSpec, GraphSpecStatus,
    GraphStatus, SpecReviewState,
};

const SPEC_ID: &str = "spec-appr";

fn approval_graph(id: &str, workdir: &str) -> Graph {
    Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode: crate::domain::graphs::ApprovalMode::Gate,
        infra_node_id: None,
        id: id.to_string(),
        name: format!("Graph {id}"),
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

fn approval_spec(graph_id: &str) -> GraphSpec {
    GraphSpec {
        intent: None,
        id: SPEC_ID.to_string(),
        graph_id: Some(graph_id.to_string()),
        name: "Spec".to_string(),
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

fn approval_node() -> GraphNode {
    GraphNode {
        id: "node-approval".to_string(),
        spec_id: Some(SPEC_ID.to_string()),
        graph_id: None,
        name: "Review".to_string(),
        kind: GraphNodeKind::Approval,
        config: serde_json::json!({
            "prompt_template": "Approve {{spec_name}}?",
            "artifacts": ["out.txt"]
        }),
        position: 1,
        created_at: chrono::Utc::now(),
    }
}

/// Seed a graph already parked at its approval gate: status
/// `awaiting_approval`, spec `Running`, one `waiting` approval run whose
/// output carries the rendered prompt and artifacts.
fn seed_parked_approval(db: &Database, graph_id: &str, workdir: &str) -> GraphNodeRun {
    db.insert_graph(&approval_graph(graph_id, workdir)).unwrap();
    db.insert_graph_spec(&approval_spec(graph_id)).unwrap();
    db.insert_graph_node(&approval_node()).unwrap();
    let run = GraphNodeRun {
        id: "run-approval".to_string(),
        graph_id: graph_id.to_string(),
        spec_id: SPEC_ID.to_string(),
        node_id: "node-approval".to_string(),
        status: GraphRunStatus::Waiting,
        input: None,
        output: Some(serde_json::json!({
            "kind": "approval",
            "state": "pending",
            "prompt": "Approve Spec?",
            "artifacts": ["out.txt"],
            "requested_at": chrono::Utc::now().to_rfc3339(),
        })),
        started_at: chrono::Utc::now(),
        completed_at: None,
        iteration: 1,
        pid: None,
        boot_id: None,
        session_id: None,
        executed_platform: None,
        executed_model: None,
    };
    db.insert_graph_run(&run).unwrap();
    run
}

#[tokio::test]
async fn graph_control_approve_settles_waiting_run_and_resumes() {
    let (dir, db, handler) = endpoint_test_handler();
    let workdir = dir.path().to_string_lossy().to_string();
    let graph_id = "g-approve".to_string();
    seed_parked_approval(&db, &graph_id, &workdir);

    let result = call_graph_action(
        &handler,
        "graph_control",
        "approve",
        params_id(GraphApproveParams {
            graph_id: graph_id.clone(),
            comment: Some("ship it".to_string()),
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&result), "{}", text(&result));
    let msg = text(&result);
    assert!(msg.contains("approved"), "{msg}");
    assert!(msg.contains("Review"), "{msg}");

    let run = db.get_graph_run("run-approval").unwrap().unwrap();
    assert_eq!(run.status, GraphRunStatus::Pass);
    let output = run.output.as_ref().unwrap();
    assert_eq!(output["state"], "approved");
    assert_eq!(output["decision"], "approved");
    assert_eq!(output["comment"], "ship it");
    assert!(run.completed_at.is_some());

    // The decision is on the graph's event log.
    let events = db
        .list_graph_events(
            &graph_id,
            None,
            None,
            Some(&["approval_decided".to_string()]),
            10,
        )
        .unwrap();
    assert_eq!(events.len(), 1, "{events:?}");
    assert!(events[0].message.contains("approved"));
}

#[tokio::test]
async fn graph_control_reject_settles_fail_with_comment() {
    let (dir, db, handler) = endpoint_test_handler();
    let workdir = dir.path().to_string_lossy().to_string();
    let graph_id = "g-reject".to_string();
    seed_parked_approval(&db, &graph_id, &workdir);

    let result = call_graph_action(
        &handler,
        "graph_control",
        "reject",
        params_id(GraphRejectParams {
            graph_id: graph_id.clone(),
            comment: Some("not yet".to_string()),
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&result), "{}", text(&result));
    assert!(text(&result).contains("rejected"));

    let run = db.get_graph_run("run-approval").unwrap().unwrap();
    assert_eq!(run.status, GraphRunStatus::Fail);
    let output = run.output.as_ref().unwrap();
    assert_eq!(output["state"], "rejected");
    assert_eq!(output["comment"], "not yet");
}

#[tokio::test]
async fn approve_and_reject_refuse_a_graph_not_awaiting_approval() {
    let (dir, db, handler) = endpoint_test_handler();
    let workdir = dir.path().to_string_lossy().to_string();
    let graph_id = "g-running".to_string();
    let mut graph = approval_graph(&graph_id, &workdir);
    graph.status = GraphStatus::Running;
    db.insert_graph(&graph).unwrap();

    for (action, params) in [
        (
            "approve",
            serde_json::json!({ "graph_id": graph_id, "comment": null }),
        ),
        (
            "reject",
            serde_json::json!({ "graph_id": graph_id, "comment": null }),
        ),
    ] {
        let result = call_graph_action_value(&handler, "graph_control", action, params)
            .await
            .unwrap();
        assert!(is_err(&result), "{action} should refuse: {}", text(&result));
        assert!(
            text(&result).contains("not awaiting approval"),
            "{action}: {}",
            text(&result)
        );
    }
}

#[tokio::test]
async fn lifecycle_verbs_refuse_awaiting_approval_with_decision_hint() {
    let (dir, db, handler) = endpoint_test_handler();
    let workdir = dir.path().to_string_lossy().to_string();
    let graph_id = "g-parked".to_string();
    seed_parked_approval(&db, &graph_id, &workdir);

    let cases: [(&str, serde_json::Value); 3] = [
        ("run", serde_json::json!({})),
        ("pause", serde_json::json!({})),
        (
            "continue",
            serde_json::json!({ "mode": "retry_current_node" }),
        ),
    ];
    for (action, extra) in cases {
        let mut params = serde_json::json!({ "graph_id": graph_id.clone() });
        params
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let result = call_graph_action_value(&handler, "graph_control", action, params)
            .await
            .unwrap();
        assert!(
            is_err(&result),
            "{action} should refuse an awaiting_approval graph: {}",
            text(&result)
        );
        let msg = text(&result);
        assert!(msg.contains("awaiting approval"), "{action}: {msg}");
        assert!(msg.contains("approve"), "{action}: {msg}");
    }
}

#[tokio::test]
async fn graph_get_and_list_expose_pending_approval() {
    let (dir, db, handler) = endpoint_test_handler();
    let workdir = dir.path().to_string_lossy().to_string();
    let graph_id = "g-read".to_string();
    seed_parked_approval(&db, &graph_id, &workdir);

    let got = call_graph_action(
        &handler,
        "graph",
        "get",
        params_id(GraphGetParams {
            graph_id: graph_id.clone(),
            compact: None,
            node_id: None,
            ensemble: None,
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&got), "{}", text(&got));
    let body: serde_json::Value = serde_json::from_str(&raw_text(&got)).unwrap();
    let pending = &body["pending_approval"];
    assert_eq!(pending["node_name"], "Review", "{body}");
    assert_eq!(pending["prompt"], "Approve Spec?", "{body}");
    assert_eq!(pending["artifacts"][0], "out.txt", "{body}");
    assert_eq!(pending["run_id"], "run-approval", "{body}");

    // After the decision the field clears back to null.
    db.settle_graph_approval(&graph_id, true, None, chrono::Utc::now())
        .unwrap();
    let got = call_graph_action(
        &handler,
        "graph",
        "get",
        params_id(GraphGetParams {
            graph_id,
            compact: None,
            node_id: None,
            ensemble: None,
        }),
    )
    .await
    .unwrap();
    let body: serde_json::Value = serde_json::from_str(&raw_text(&got)).unwrap();
    assert!(body["pending_approval"].is_null(), "{body}");
}

#[tokio::test]
async fn approval_node_config_validation_via_graph_node() {
    let (dir, db, handler) = endpoint_test_handler();
    let workdir = dir.path().to_string_lossy().to_string();
    let graph_id = "g-cfg".to_string();
    let mut graph = approval_graph(&graph_id, &workdir);
    graph.status = GraphStatus::Draft;
    db.insert_graph(&graph).unwrap();
    db.insert_graph_spec(&approval_spec(&graph_id)).unwrap();
    let spec_id = SPEC_ID.to_string();

    // An approval node whose prompt references an unbindable marker is refused.
    let bad = call_graph_action_value(
        &handler,
        "graph_node",
        "add",
        serde_json::json!({
            "spec_id": spec_id,
            "name": "gate",
            "kind": "approval",
            "config": { "prompt_template": "review {{bogus}}" },
        }),
    )
    .await
    .unwrap();
    assert!(is_err(&bad), "bad template accepted: {}", text(&bad));

    // A platform key is outside the approval allowlist.
    let bad_keys = call_graph_action_value(
        &handler,
        "graph_node",
        "add",
        serde_json::json!({
            "spec_id": spec_id,
            "name": "gate2",
            "kind": "approval",
            "config": { "platform": "claude" },
        }),
    )
    .await
    .unwrap();
    assert!(
        is_err(&bad_keys),
        "platform key accepted: {}",
        text(&bad_keys)
    );

    // A well-formed approval node round-trips.
    let good = call_graph_action_value(
        &handler,
        "graph_node",
        "add",
        serde_json::json!({
            "spec_id": spec_id,
            "name": "gate3",
            "kind": "approval",
            "config": {
                "prompt_template": "Review {{spec_name}}",
                "artifacts": ["diff.patch"]
            },
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&good), "{}", text(&good));
}

async fn add_graph_node_helper(
    handler: &TaskTriggerHandler,
    graph_id: &str,
    name: &str,
    kind: &str,
    config: serde_json::Map<String, serde_json::Value>,
) -> String {
    let added = call_graph_action(
        handler,
        "graph_node",
        "add",
        params_id(GraphAddNodeParams {
            spec_id: None,
            graph_id: Some(graph_id.to_string()),
            name: name.to_string(),
            kind: Some(kind.to_string()),
            config: Some(config),
            node: None,
            config_overrides: None,
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&added), "{}", text(&added));
    extract_id(&added, "node_id")
}

async fn seed_approval_export_graph(
    handler: &TaskTriggerHandler,
    workdir: &str,
    approval_cfg: &serde_json::Map<String, serde_json::Value>,
) -> String {
    let created = call_graph_action(
        handler,
        "graph_edit",
        "create",
        params_id(GraphCreateParams {
            name: "Approval Export Graph".to_string(),
            description: None,
            workdir: workdir.to_string(),
            trigger: None,
            trigger_prompt: None,
            infra_node_id: None,
            allow_dirty_start: false,
            approval_mode: None,
            require_spec_type: false,
            spec_review_mode: Default::default(),
            enabled: true,
            enable_at: None,
            expires_at: None,
        }),
    )
    .await
    .unwrap();
    let graph_id = extract_id(&created, "graph_id");
    let kickoff_id = add_graph_node_helper(
        handler,
        &graph_id,
        "kickoff",
        "check",
        check_node_config("true"),
    )
    .await;
    let gate_id = add_graph_node_helper(
        handler,
        &graph_id,
        "human-review",
        "approval",
        approval_cfg.clone(),
    )
    .await;
    let publish_id = add_graph_node_helper(
        handler,
        &graph_id,
        "publish",
        "check",
        check_node_config("true"),
    )
    .await;
    let rework_id = add_graph_node_helper(
        handler,
        &graph_id,
        "rework",
        "check",
        check_node_config("true"),
    )
    .await;

    for (from, to, condition) in [
        (&kickoff_id, &gate_id, "always"),
        (&gate_id, &publish_id, "pass"),
        (&gate_id, &rework_id, "fail"),
    ] {
        let wired = call_graph_action(
            handler,
            "graph_edge",
            "add",
            params_id(GraphAddEdgeParams {
                spec_id: None,
                graph_id: Some(graph_id.clone()),
                from_node: from.clone(),
                to_node: to.clone(),
                condition: condition.to_string(),
                route: None,
            }),
        )
        .await
        .unwrap();
        assert!(!is_err(&wired), "{}", text(&wired));
    }
    graph_id
}

#[tokio::test]
async fn graph_export_import_round_trip_preserves_approval_node() {
    let (dir, db, handler) = endpoint_test_handler();
    let workdir = dir.path().to_string_lossy().to_string();
    let approval_cfg: serde_json::Map<String, serde_json::Value> =
        serde_json::from_value(serde_json::json!({
            "prompt_template": "Review {{spec_name}} output {{output:kickoff}}",
            "artifacts": ["plan.md", "diff.patch"]
        }))
        .unwrap();
    let graph_id = seed_approval_export_graph(&handler, &workdir, &approval_cfg).await;

    let exported = call_graph_action(
        &handler,
        "graph",
        "export",
        params_id(GraphExportParams { graph_id }),
    )
    .await
    .unwrap();
    assert!(!is_err(&exported), "{}", text(&exported));
    let doc: serde_json::Value = serde_json::from_str(&raw_text(&exported)).unwrap();
    let exported_gate = doc["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["name"] == "human-review")
        .expect("exported approval node");
    assert_eq!(exported_gate["kind"], "approval");
    assert_eq!(
        exported_gate["config"],
        serde_json::Value::Object(approval_cfg.clone())
    );

    let imported = call_graph_action(
        &handler,
        "graph_edit",
        "import",
        params_id(GraphImportParams {
            document: doc.clone(),
            workdir,
            name: None,
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&imported), "{}", text(&imported));
    let new_graph_id = serde_json::from_str::<serde_json::Value>(&raw_text(&imported)).unwrap()
        ["graph_id"]
        .as_str()
        .unwrap()
        .to_string();

    let imported_nodes = db.list_graph_nodes_for_graph(&new_graph_id).unwrap();
    let imported_gate = imported_nodes
        .iter()
        .find(|n| n.name == "human-review")
        .expect("imported approval node");
    assert_eq!(imported_gate.kind, GraphNodeKind::Approval);
    assert_eq!(
        imported_gate.config,
        serde_json::Value::Object(approval_cfg)
    );

    let re_exported = call_graph_action(
        &handler,
        "graph",
        "export",
        params_id(GraphExportParams {
            graph_id: new_graph_id,
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&re_exported), "{}", text(&re_exported));
    let mut second_doc: serde_json::Value = serde_json::from_str(&raw_text(&re_exported)).unwrap();
    second_doc["name"] = doc["name"].clone();
    assert_eq!(doc, second_doc);
}

#[tokio::test]
async fn reset_and_archive_behavior_on_awaiting_approval_graph() {
    let (dir, db, handler) = endpoint_test_handler();
    let workdir = dir.path().to_string_lossy().to_string();
    let graph_id = "g-reset-arch".to_string();
    seed_parked_approval(&db, &graph_id, &workdir);

    // Archiving a graph parked on an approval gate is refused.
    let archived = call_graph_action_value(
        &handler,
        "graph_edit",
        "archive",
        serde_json::json!({ "graph_id": graph_id }),
    )
    .await
    .unwrap();
    assert!(
        is_err(&archived),
        "archive should refuse awaiting_approval: {}",
        text(&archived)
    );
    assert!(
        text(&archived).contains("awaiting approval"),
        "{}",
        text(&archived)
    );

    // Resetting an awaiting_approval graph interrupts the waiting run and resets cleanly.
    let reset = call_graph_action_value(
        &handler,
        "graph_control",
        "reset",
        serde_json::json!({ "graph_id": graph_id }),
    )
    .await
    .unwrap();
    assert!(!is_err(&reset), "reset failed: {}", text(&reset));
    let run = db.get_graph_run("run-approval").unwrap().unwrap();
    assert_eq!(run.status, GraphRunStatus::Interrupted);
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    assert_eq!(lp.status, GraphStatus::Draft);
}
