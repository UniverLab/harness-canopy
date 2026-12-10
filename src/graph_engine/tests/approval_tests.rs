//! FEAT-98: the `approval` node end to end — reaching the gate parks the
//! graph in `awaiting_approval` with a `waiting` run, rendered prompt,
//! artifacts, `approval_requested` event, `on_approval_requested` hook and
//! operator notification; `settle_graph_approval` then routes the recorded
//! verdict down the matching `pass`/`fail` edge (or terminates the spec on
//! it when no edge matches), and a duplicate decision is refused atomically.
use super::super::*;
use super::fixtures_a::*;
use std::sync::Arc;

const SPEC_ID: &str = "spec-test";

fn approval_node(config: serde_json::Value) -> GraphNode {
    GraphNode {
        id: "node-approval".to_string(),
        spec_id: Some(SPEC_ID.to_string()),
        graph_id: None,
        name: "Review".to_string(),
        kind: GraphNodeKind::Approval,
        config,
        position: 1,
        created_at: chrono::Utc::now(),
    }
}

fn check_node(id: &str, name: &str, position: i64, command: &str) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        spec_id: Some(SPEC_ID.to_string()),
        graph_id: None,
        name: name.to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({
            "command": command,
            "success_condition": "exit_code_0"
        }),
        position,
        created_at: chrono::Utc::now(),
    }
}

fn spec_edge(id: &str, from: &str, to: &str, condition: GraphEdgeCondition) -> GraphEdge {
    GraphEdge {
        id: id.to_string(),
        spec_id: Some(SPEC_ID.to_string()),
        graph_id: None,
        from_node: from.to_string(),
        to_node: to.to_string(),
        condition,
    }
}

/// The review prompt and artifact templates every seeded gate carries —
/// `park_at_approval` asserts on their rendered form.
fn approval_config() -> serde_json::Value {
    serde_json::json!({
        "prompt_template": "Review spec {{spec_name}} before continuing.",
        "artifacts": ["report.md", "{{spec_name}}.log"]
    })
}

/// Graph `approval -> pass-check` on `Pass`, `approval -> fail-check` on
/// `Fail`. Both checks just pass; their run rows prove which edge the
/// verdict took.
fn seed_routed_approval_graph(db: &Database) {
    db.insert_graph_node(&approval_node(approval_config()))
        .unwrap();
    db.insert_graph_node(&check_node("node-pass", "pass-check", 2, "printf PASS"))
        .unwrap();
    db.insert_graph_node(&check_node("node-fail", "fail-check", 3, "printf FAIL"))
        .unwrap();
    db.insert_graph_edge(&spec_edge(
        "edge-pass",
        "node-approval",
        "node-pass",
        GraphEdgeCondition::Pass,
    ))
    .unwrap();
    db.insert_graph_edge(&spec_edge(
        "edge-fail",
        "node-approval",
        "node-fail",
        GraphEdgeCondition::Fail,
    ))
    .unwrap();
}

async fn dispatch_fresh(engine: &GraphEngine, graph_id: &str) {
    engine
        .run_graph_dispatch(
            graph_id.to_string(),
            None,
            None,
            DispatchMode::fresh(),
            None,
            None,
        )
        .await
        .unwrap();
}

async fn dispatch_resume(engine: &GraphEngine, graph_id: &str) {
    engine
        .run_graph_dispatch(
            graph_id.to_string(),
            None,
            None,
            DispatchMode::resume(),
            None,
            None,
        )
        .await
        .unwrap();
}

fn graph_status(db: &Database, graph_id: &str) -> GraphStatus {
    db.get_graph(graph_id).unwrap().unwrap().status
}

fn spec_status(db: &Database) -> GraphSpecStatus {
    db.get_graph_spec(SPEC_ID).unwrap().unwrap().status
}

fn spec_runs(db: &Database) -> Vec<GraphNodeRun> {
    db.list_graph_runs_for_spec(SPEC_ID).unwrap()
}

/// Drive a fresh dispatch into the approval gate and assert the parked
/// state: `awaiting_approval` graph, spec still `Running`, one `waiting`
/// run carrying the rendered prompt/artifacts, an `approval_requested`
/// event, the `on_approval_requested` command hook fired, and the
/// announcement notification recorded. Returns the waiting run row.
async fn park_at_approval(
    db: &Arc<Database>,
    engine: &GraphEngine,
    graph_id: &str,
    notifications: &Arc<MockNotificationService>,
) -> GraphNodeRun {
    dispatch_fresh(engine, graph_id).await;

    assert_eq!(graph_status(db, graph_id), GraphStatus::AwaitingApproval);
    assert_eq!(spec_status(db), GraphSpecStatus::Running);

    let runs = spec_runs(db);
    assert_eq!(runs.len(), 1, "only the approval gate ran: {runs:?}");
    let run = runs[0].clone();
    assert_eq!(run.node_id, "node-approval");
    assert_eq!(run.status, GraphRunStatus::Waiting);
    assert!(run.completed_at.is_none());
    let output = run.output.as_ref().expect("waiting run carries output");
    assert_eq!(output["kind"], "approval");
    assert_eq!(output["state"], "pending");
    let prompt = output["prompt"].as_str().unwrap();
    assert!(
        prompt.contains("Review spec Spec before continuing."),
        "prompt_template rendered with {{spec_name}}: {prompt}"
    );
    let artifacts = output["artifacts"].as_array().unwrap();
    assert_eq!(artifacts.len(), 2);
    assert_eq!(artifacts[0], "report.md");
    assert_eq!(artifacts[1], "Spec.log");
    assert!(output["requested_at"].as_str().is_some());

    let events = db
        .list_graph_events(
            graph_id,
            None,
            Some(SPEC_ID),
            Some(&["approval_requested".to_string()]),
            10,
        )
        .unwrap();
    assert_eq!(events.len(), 1, "one approval_requested event: {events:?}");
    assert!(events[0].message.contains("Review"));

    let announced = notifications.events().into_iter().any(|event| {
        matches!(
            event,
            RecordedNotification::Announcement { ref title, ref body }
                if title == "Approval required: Graph · Review"
                    && body == "Review spec Spec before continuing."
        )
    });
    assert!(announced, "no approval announcement notification recorded");

    run
}

/// Register an `on_approval_requested` command hook that touches
/// `marker` when it fires.
fn seed_approval_requested_hook(db: &Database, graph_id: &str, marker: &std::path::Path) {
    let mut hooks = std::collections::BTreeMap::new();
    hooks.insert(
        GraphHookEvent::OnApprovalRequested,
        vec![GraphCompletionHook {
            platform: None,
            crew: None,
            model: None,
            effort: None,
            prompt: None,
            command: Some(format!("touch {}", marker.display())),
            target_session_id: None,
            target_session_name: None,
            timeout_minutes: None,
            target_graph_id: None,
            queue_id: None,
            workdir_override: None,
            idea: None,
            spec_ids: None,
            raw: None,
        }],
    );
    db.update_graph_hooks(graph_id, &hooks).unwrap();
}

#[tokio::test]
async fn approval_gate_parks_graph_and_survives_reconcile() {
    let (dir, db, engine, notifications, graph_id, _spec_id) = graph_fixture_with_mock().unwrap();
    let hook_marker = dir.path().join("approval-hook-fired");
    seed_approval_requested_hook(&db, &graph_id, &hook_marker);
    seed_routed_approval_graph(&db);

    let run = park_at_approval(&db, &engine, &graph_id, &notifications).await;

    // The on_approval_requested command hook fired.
    assert!(
        hook_marker.exists(),
        "on_approval_requested hook did not run"
    );

    // Daemon-restart reconciliation only reclaims running/pausing graphs:
    // the parked approval and its waiting run must be untouched.
    db.reconcile_orphaned_graphs(dir.path(), 9).unwrap();
    assert_eq!(graph_status(&db, &graph_id), GraphStatus::AwaitingApproval);
    let after = db.get_graph_run(&run.id).unwrap().unwrap();
    assert_eq!(after.status, GraphRunStatus::Waiting);

    // The pending read surface sees the gate.
    let pending = db.pending_approval_for_graph(&graph_id).unwrap().unwrap();
    assert_eq!(pending.run_id, run.id);
    assert_eq!(pending.node_id, "node-approval");
    assert_eq!(pending.node_name, "Review");
    assert_eq!(pending.spec_id, SPEC_ID);
    assert!(pending.prompt.contains("Review spec Spec"));
    assert_eq!(
        pending.artifacts,
        vec!["report.md".to_string(), "Spec.log".to_string()]
    );
}

#[tokio::test]
async fn approve_settles_pass_and_routes_pass_edge_with_comment() {
    let (_dir, db, engine, notifications, graph_id, _spec_id) = graph_fixture_with_mock().unwrap();
    seed_routed_approval_graph(&db);
    park_at_approval(&db, &engine, &graph_id, &notifications).await;

    let outcome = db
        .settle_graph_approval(&graph_id, true, Some("looks good"), chrono::Utc::now())
        .unwrap();
    let pending = match outcome {
        crate::db::graphs::ApprovalSettleOutcome::Settled(pending) => pending,
        other => panic!("expected Settled, got {other:?}"),
    };
    assert_eq!(pending.node_name, "Review");
    // Settle parks the graph at `paused` so resume_background can claim it.
    assert_eq!(graph_status(&db, &graph_id), GraphStatus::Paused);

    // A duplicate decision is refused atomically — the status moved on.
    let dup = db
        .settle_graph_approval(&graph_id, true, None, chrono::Utc::now())
        .unwrap();
    assert!(matches!(
        dup,
        crate::db::graphs::ApprovalSettleOutcome::NotAwaitingApproval(GraphStatus::Paused)
    ));

    dispatch_resume(&engine, &graph_id).await;

    let runs = spec_runs(&db);
    let approval = runs.iter().find(|r| r.node_id == "node-approval").unwrap();
    assert_eq!(approval.status, GraphRunStatus::Pass);
    let output = approval.output.as_ref().unwrap();
    assert_eq!(output["kind"], "approval");
    assert_eq!(output["state"], "approved");
    assert_eq!(output["decision"], "approved");
    assert_eq!(output["comment"], "looks good");
    assert!(output["decided_at"].as_str().is_some());

    // The pass edge ran; the fail edge did not.
    assert!(runs.iter().any(|r| r.node_id == "node-pass"));
    assert!(!runs.iter().any(|r| r.node_id == "node-fail"));
    assert_eq!(spec_status(&db), GraphSpecStatus::Completed);
    assert_eq!(graph_status(&db, &graph_id), GraphStatus::Completed);
}

#[tokio::test]
async fn reject_settles_fail_and_routes_fail_edge() {
    let (_dir, db, engine, notifications, graph_id, _spec_id) = graph_fixture_with_mock().unwrap();
    seed_routed_approval_graph(&db);
    park_at_approval(&db, &engine, &graph_id, &notifications).await;

    db.settle_graph_approval(
        &graph_id,
        false,
        Some("needs another pass"),
        chrono::Utc::now(),
    )
    .unwrap();
    dispatch_resume(&engine, &graph_id).await;

    let runs = spec_runs(&db);
    let approval = runs.iter().find(|r| r.node_id == "node-approval").unwrap();
    assert_eq!(approval.status, GraphRunStatus::Fail);
    assert_eq!(approval.output.as_ref().unwrap()["state"], "rejected");
    assert_eq!(
        approval.output.as_ref().unwrap()["comment"],
        "needs another pass"
    );

    assert!(runs.iter().any(|r| r.node_id == "node-fail"));
    assert!(!runs.iter().any(|r| r.node_id == "node-pass"));
    assert_eq!(spec_status(&db), GraphSpecStatus::Completed);
}

#[tokio::test]
async fn reject_without_fail_edge_fails_spec_without_running_downstream() {
    let (_dir, db, engine, notifications, graph_id, _spec_id) = graph_fixture_with_mock().unwrap();
    // Only a pass edge exists: a rejection has nowhere to route.
    db.insert_graph_node(&approval_node(approval_config()))
        .unwrap();
    db.insert_graph_node(&check_node("node-pass", "pass-check", 2, "printf PASS"))
        .unwrap();
    db.insert_graph_edge(&spec_edge(
        "edge-pass",
        "node-approval",
        "node-pass",
        GraphEdgeCondition::Pass,
    ))
    .unwrap();

    park_at_approval(&db, &engine, &graph_id, &notifications).await;
    db.settle_graph_approval(&graph_id, false, Some("denied"), chrono::Utc::now())
        .unwrap();
    dispatch_resume(&engine, &graph_id).await;

    let runs = spec_runs(&db);
    assert_eq!(runs.len(), 1, "no downstream node ran: {runs:?}");
    assert_eq!(runs[0].status, GraphRunStatus::Fail);
    assert_eq!(spec_status(&db), GraphSpecStatus::Failed);
    assert_eq!(graph_status(&db, &graph_id), GraphStatus::Failed);
}

#[tokio::test]
async fn approve_without_pass_edge_completes_spec_terminally() {
    let (_dir, db, engine, notifications, graph_id, _spec_id) = graph_fixture_with_mock().unwrap();
    // A lone approval node: approval is itself the terminal verdict.
    db.insert_graph_node(&approval_node(approval_config()))
        .unwrap();

    park_at_approval(&db, &engine, &graph_id, &notifications).await;
    db.settle_graph_approval(&graph_id, true, None, chrono::Utc::now())
        .unwrap();
    dispatch_resume(&engine, &graph_id).await;

    assert_eq!(spec_status(&db), GraphSpecStatus::Completed);
    assert_eq!(graph_status(&db, &graph_id), GraphStatus::Completed);
}

#[tokio::test]
async fn duplicate_settle_is_refused_atomically() {
    let (_dir, db, engine, notifications, graph_id, _spec_id) = graph_fixture_with_mock().unwrap();
    seed_routed_approval_graph(&db);
    park_at_approval(&db, &engine, &graph_id, &notifications).await;

    db.settle_graph_approval(&graph_id, true, None, chrono::Utc::now())
        .unwrap();
    // Second decision — reject after approve — must not move anything.
    let second = db
        .settle_graph_approval(&graph_id, false, Some("too late"), chrono::Utc::now())
        .unwrap();
    assert!(matches!(
        second,
        crate::db::graphs::ApprovalSettleOutcome::NotAwaitingApproval(_)
    ));
    let run = spec_runs(&db)
        .into_iter()
        .find(|r| r.node_id == "node-approval")
        .unwrap();
    assert_eq!(run.status, GraphRunStatus::Pass, "first decision stands");
}

/// `{{output:<Name>}}` renders through `readable_text`: indented
/// `key: value` lines with no JSON punctuation.
#[test]
fn render_approval_templates_output_ref_is_readable_text() {
    let (_dir, db, _engine, graph_id, spec_id) = graph_fixture().unwrap();
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    let node = approval_node(serde_json::json!({
        "prompt_template": "Review this output:\n{{output:Meet}}",
        "artifacts": [],
    }));
    let mut node_outputs = std::collections::HashMap::new();
    node_outputs.insert(
        "Meet".to_string(),
        serde_json::json!({"verdict": "pass", "score": 9}),
    );
    let nodes_by_id: std::collections::HashMap<&str, &GraphNode> = std::collections::HashMap::new();
    let edges: Vec<GraphEdge> = Vec::new();
    let ensembles: Vec<EnsembleDetails> = Vec::new();
    let names = vec!["Meet".to_string(), "Review".to_string()];
    let run_activity = RunActivity::default();
    let ctx = SpecStepCtx {
        lp: &lp,
        spec: &spec,
        workdir: "/tmp",
        queue_id: None,
        enforce_commit_rights: false,
        edges: &edges,
        ensembles: &ensembles,
        nodes_by_id: &nodes_by_id,
        all_node_names: &names,
        spec_start_head: None,
        spec_group: None,
        idle_run: false,
        run_activity: &run_activity,
        fire: FireCtx::default(),
    };
    let rendered =
        GraphEngine::render_approval_templates(&ctx, &node, None, &node_outputs).unwrap();
    for banned in ['{', '}', '"'] {
        assert!(
            !rendered.prompt.contains(banned),
            "stored prompt carries no {banned:?}:\n{}",
            rendered.prompt
        );
    }
    assert!(
        rendered.prompt.contains("verdict: pass"),
        "prompt:\n{}",
        rendered.prompt
    );
    assert!(
        rendered.prompt.contains("score: 9"),
        "prompt:\n{}",
        rendered.prompt
    );
}
