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

/// Incident topology for the social-direction (2) resume-after-approval
/// regression (2026-12-10): ensemble `RigorAuditor` (member `rigor-m1`,
/// join `rigor-join`) → `StoryForHuman` → `StoryApproval` →
/// `EnqueueProdPlan` on `pass`, `Remediate` on `fail`.
fn incident_nodes() -> (
    Vec<GraphNode>,
    Vec<GraphEdge>,
    Vec<crate::domain::graphs::EnsembleDetails>,
) {
    fn node(id: &str, name: &str, kind: GraphNodeKind, position: i64) -> GraphNode {
        GraphNode {
            id: id.to_string(),
            spec_id: Some(SPEC_ID.to_string()),
            graph_id: None,
            name: name.to_string(),
            kind,
            config: serde_json::json!({}),
            position,
            created_at: chrono::Utc::now(),
        }
    }
    let nodes = vec![
        node("rigor-m1", "RigorM1", GraphNodeKind::Agent, 0),
        node("rigor-join", "RigorJoin", GraphNodeKind::Agent, 1),
        node("human", "StoryForHuman", GraphNodeKind::Check, 2),
        node("approval", "StoryApproval", GraphNodeKind::Approval, 3),
        node("enqueue", "EnqueueProdPlan", GraphNodeKind::Check, 4),
        node("remediate", "Remediate", GraphNodeKind::Check, 5),
    ];
    let edges = vec![
        spec_edge(
            "e-join-human",
            "rigor-join",
            "human",
            GraphEdgeCondition::Pass,
        ),
        spec_edge(
            "e-human-approval",
            "human",
            "approval",
            GraphEdgeCondition::Pass,
        ),
        spec_edge(
            "e-approval-enqueue",
            "approval",
            "enqueue",
            GraphEdgeCondition::Pass,
        ),
        spec_edge(
            "e-approval-remediate",
            "approval",
            "remediate",
            GraphEdgeCondition::Fail,
        ),
    ];
    let ensembles = vec![crate::domain::graphs::EnsembleDetails {
        ensemble: crate::domain::graphs::Ensemble {
            mutex: Vec::new(),
            commit_rights: false,
            read_only: false,
            id: "rigor".to_string(),
            spec_id: Some(SPEC_ID.to_string()),
            graph_id: None,
            name: "RigorAuditor".to_string(),
            prompt_template: "{{spec_content}}".to_string(),
            join_node_id: "rigor-join".to_string(),
            entry_from_node: "entry".to_string(),
            entry_condition: GraphEdgeCondition::Always,
            min_pass: 1,
            straggler_timeout_minutes: None,
            quorum_grace_minutes: None,
            timeout_minutes: 30,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
            on_pass_to: "human".to_string(),
            on_fail_to: None,
            kind: crate::domain::graphs::EnsembleKind::Parallel,
            round_robin_index: None,
            created_at: chrono::Utc::now(),
            crew_id: None,
            crew_name: None,
            crew_version_applied: None,
        },
        members: vec![crate::domain::graphs::EnsembleMember {
            ensemble_id: "rigor".to_string(),
            node_id: "rigor-m1".to_string(),
            position: 0,
            platform: "opencode".to_string(),
            model: None,
            prompt_override: None,
            timeout_minutes: None,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
        }],
    }];
    (nodes, edges, ensembles)
}

/// One run row with explicit second-granularity timestamps, mirroring what
/// `list_graph_runs_for_spec` returns (ordered by `started_at`, `iteration`,
/// `rowid`).
fn incident_run(
    id: &str,
    node_id: &str,
    status: GraphRunStatus,
    iteration: i64,
    started: i64,
    completed: Option<i64>,
    output: Option<serde_json::Value>,
) -> GraphNodeRun {
    GraphNodeRun {
        id: id.to_string(),
        graph_id: "g".to_string(),
        spec_id: SPEC_ID.to_string(),
        node_id: node_id.to_string(),
        status,
        input: None,
        output,
        started_at: chrono::DateTime::from_timestamp(started, 0).unwrap(),
        completed_at: completed.map(|secs| chrono::DateTime::from_timestamp(secs, 0).unwrap()),
        iteration,
        pid: None,
        boot_id: None,
        session_id: None,
        executed_platform: None,
        executed_model: None,
    }
}

/// The incident's run history: the ensemble was interrupted, resumed with
/// `retry_current_node` to a pass, `StoryForHuman` passed, `StoryApproval`
/// parked and was settled (`approved`/`rejected`), and a stale
/// post-interrupt ensemble row lists after the settled approval — the
/// settle updates the waiting row in place, keeping its park-time
/// `started_at`, so list position no longer marks the latest result.
fn incident_runs(approved: bool) -> Vec<GraphNodeRun> {
    const BASE: i64 = 1_764_000_000;
    let (status, decision) = if approved {
        (GraphRunStatus::Pass, "approved")
    } else {
        (GraphRunStatus::Fail, "rejected")
    };
    vec![
        incident_run(
            "run-m1-interrupted",
            "rigor-m1",
            GraphRunStatus::Interrupted,
            2,
            BASE,
            Some(BASE + 60),
            None,
        ),
        incident_run(
            "run-m1-pass",
            "rigor-m1",
            GraphRunStatus::Pass,
            2,
            BASE + 120,
            Some(BASE + 180),
            Some(serde_json::json!({"m": "pass"})),
        ),
        incident_run(
            "run-join-pass",
            "rigor-join",
            GraphRunStatus::Pass,
            2,
            BASE + 120,
            Some(BASE + 181),
            Some(serde_json::json!({"j": "pass"})),
        ),
        incident_run(
            "run-human-pass",
            "human",
            GraphRunStatus::Pass,
            3,
            BASE + 200,
            Some(BASE + 240),
            Some(serde_json::json!({"h": "pass"})),
        ),
        incident_run(
            "run-approval-settled",
            "approval",
            status,
            3,
            BASE + 260,
            Some(BASE + 600),
            Some(serde_json::json!({"kind": "approval", "decision": decision})),
        ),
        incident_run(
            "run-m1-stale",
            "rigor-m1",
            GraphRunStatus::Interrupted,
            2,
            BASE + 610,
            Some(BASE + 611),
            None,
        ),
    ]
}

fn incident_spec(db: &Database, spec_id: &str) -> GraphSpec {
    let mut spec = db.get_graph_spec(spec_id).unwrap().unwrap();
    spec.status = GraphSpecStatus::Running;
    spec
}

/// After an interrupt + resume cycle, approving the parked gate must route
/// along its `pass` edge to `EnqueueProdPlan` — never back into the
/// `RigorAuditor` ensemble whose stale interrupted row lists last.
#[test]
fn approve_after_interrupt_resume_routes_along_pass_edge() {
    let (_dir, db, _engine, _graph_id, spec_id) = graph_fixture().unwrap();
    let (nodes, edges, ensembles) = incident_nodes();
    let spec = incident_spec(&db, &spec_id);
    let runs = incident_runs(true);

    let start = super::super::approval::resolve_spec_start_with_approval(
        &nodes, &edges, &spec, &runs, &ensembles, true, None,
    )
    .unwrap();
    assert_eq!(
        start.cursor,
        SpecCursor::Node("enqueue".to_string()),
        "the settled approval routes to EnqueueProdPlan, not back into RigorAuditor"
    );
}

/// The reject half of the same incident: after an interrupt + resume
/// cycle, rejecting the parked gate must route along its `fail` edge to
/// `Remediate`.
#[test]
fn reject_after_interrupt_resume_routes_along_fail_edge() {
    let (_dir, db, _engine, _graph_id, spec_id) = graph_fixture().unwrap();
    let (nodes, edges, ensembles) = incident_nodes();
    let spec = incident_spec(&db, &spec_id);
    let runs = incident_runs(false);

    let start = super::super::approval::resolve_spec_start_with_approval(
        &nodes, &edges, &spec, &runs, &ensembles, true, None,
    )
    .unwrap();
    assert_eq!(
        start.cursor,
        SpecCursor::Node("remediate".to_string()),
        "the settled rejection routes to Remediate, not back into RigorAuditor"
    );
}

/// Guard against rewinding: once the spec has moved past the gate — the
/// approval settled, `EnqueueProdPlan` passed, a later node was
/// interrupted — a resume must stand on the generic cursor (the
/// interrupted node), not route from the old verdict a second time.
#[test]
fn settled_approval_with_downstream_progress_does_not_rewind() {
    const BASE: i64 = 1_764_000_000;
    let (_dir, db, _engine, _graph_id, spec_id) = graph_fixture().unwrap();
    let (nodes, edges, ensembles) = incident_nodes();
    let spec = incident_spec(&db, &spec_id);
    let runs = vec![
        incident_run(
            "run-approval-settled",
            "approval",
            GraphRunStatus::Pass,
            3,
            BASE + 260,
            Some(BASE + 600),
            Some(serde_json::json!({"kind": "approval", "decision": "approved"})),
        ),
        incident_run(
            "run-enqueue-pass",
            "enqueue",
            GraphRunStatus::Pass,
            4,
            BASE + 700,
            Some(BASE + 720),
            Some(serde_json::json!({"e": "pass"})),
        ),
        incident_run(
            "run-remediate-interrupted",
            "remediate",
            GraphRunStatus::Interrupted,
            5,
            BASE + 800,
            Some(BASE + 810),
            None,
        ),
    ];

    let start = super::super::approval::resolve_spec_start_with_approval(
        &nodes, &edges, &spec, &runs, &ensembles, true, None,
    )
    .unwrap();
    assert_eq!(
        start.cursor,
        SpecCursor::Node("remediate".to_string()),
        "the spec already moved past the gate: resume the interrupted node, do not re-route from the old verdict"
    );
}
