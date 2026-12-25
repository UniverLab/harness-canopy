//! Settled resume after a daemon restart: a queue member that reconciliation
//! returned to `pending` resumes after the node its last run settled, and
//! never reruns it — for plain nodes and for ensemble joins. An interrupted
//! last node still reruns, an explicit `run_from_node` still starts at the
//! node it names, iterations and the recorded start head match a run that
//! never restarted, the cron auto-continue takes the same path, and a bound
//! spec resumes the same way.
use super::super::*;
use super::fixtures_a::*;
use crate::daemon::handler::handle_retry_current_node;
use crate::daemon::handler_run_directive::settle_stranded_queue_resume;
use crate::db::Database;
use crate::domain::spec_review::SpecReviewState;
use std::fs;

const QUEUE_SPEC_ID: &str = "spec-q";
const QUEUE_ID: &str = "queue-q";
const RECORDED_HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

fn queue_check(id: &str, position: i64, marker: &std::path::Path, letter: &str) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        spec_id: Some(QUEUE_SPEC_ID.to_string()),
        graph_id: None,
        name: id.to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({
            "command": format!("printf '{letter}\\n' >> {}", marker.display()),
            "success_condition": "exit_code_0",
        }),
        position,
        created_at: chrono::Utc::now(),
    }
}

fn queue_edge(id: &str, from: &str, to: &str, condition: GraphEdgeCondition) -> GraphEdge {
    GraphEdge {
        id: id.to_string(),
        spec_id: Some(QUEUE_SPEC_ID.to_string()),
        graph_id: None,
        from_node: from.to_string(),
        to_node: to.to_string(),
        condition,
    }
}

fn queue_run(id: &str, node_id: &str, status: GraphRunStatus, graph_id: &str) -> GraphNodeRun {
    queue_run_iter(id, node_id, status, graph_id, 1)
}

fn queue_run_iter(
    id: &str,
    node_id: &str,
    status: GraphRunStatus,
    graph_id: &str,
    iteration: i64,
) -> GraphNodeRun {
    let at = chrono::Utc::now();
    GraphNodeRun {
        id: id.to_string(),
        graph_id: graph_id.to_string(),
        spec_id: QUEUE_SPEC_ID.to_string(),
        node_id: node_id.to_string(),
        status,
        input: None,
        output: Some(serde_json::json!({ "from": node_id })),
        started_at: at,
        completed_at: Some(at),
        iteration,
        pid: None,
        boot_id: None,
        session_id: None,
        executed_platform: None,
        executed_model: None,
    }
}

/// A paused queue-driven graph whose queue member `spec-q` (nodes a → b)
/// was running, with the recorded start head set. The bound fixture spec is
/// completed so it cannot be picked.
fn paused_queue_fixture(marker: &std::path::Path) -> anyhow::Result<MockGraphFixture> {
    let (dir, db, engine, notifications, graph_id, bound_spec_id) = graph_fixture_with_mock()?;
    db.update_graph_spec_status(&bound_spec_id, GraphSpecStatus::Completed, None, None)?;
    let mut member = db
        .get_graph_spec(&bound_spec_id)?
        .expect("fixture spec exists");
    member.id = QUEUE_SPEC_ID.to_string();
    member.graph_id = None;
    member.position = 1;
    member.status = GraphSpecStatus::Running;
    member.review_state = SpecReviewState::Approved;
    member.spec_start_head = Some(RECORDED_HEAD.to_string());
    db.insert_graph_spec(&member)?;
    // The first start's own event: reconciliation clears the spec's column,
    // and the settled resume restores the head from this event.
    db.insert_graph_event(&crate::domain::activity::GraphEventRecord {
        graph_id: graph_id.clone(),
        spec_id: Some(QUEUE_SPEC_ID.to_string()),
        node_id: None,
        run_id: None,
        kind: crate::domain::activity::GraphEventKind::SpecStarted
            .as_str()
            .to_string(),
        message: "Spec started.".to_string(),
        payload: Some(
            serde_json::json!({ "spec_start_head": RECORDED_HEAD, "spec_start_dirty": 0 })
                .to_string(),
        ),
    })?;
    db.insert_queue(&crate::domain::queues::Queue {
        id: QUEUE_ID.to_string(),
        name: "Queue".to_string(),
        created_at: chrono::Utc::now(),
    })?;
    db.append_queue_member(QUEUE_ID, QUEUE_SPEC_ID, None)?;
    db.set_graph_active_run_queue(&graph_id, Some(QUEUE_ID))?;
    db.insert_graph_node(&queue_check("node-a", 1, marker, "A"))?;
    db.insert_graph_node(&queue_check("node-b", 2, marker, "B"))?;
    db.insert_graph_edge(&queue_edge(
        "edge-ab",
        "node-a",
        "node-b",
        GraphEdgeCondition::Pass,
    ))?;
    fs::write(marker, "")?;
    Ok((
        dir,
        db,
        engine,
        notifications,
        graph_id,
        QUEUE_SPEC_ID.to_string(),
    ))
}

/// T1: a daemon restart reopens the database as a new process does, reconciles
/// it at start, and the resume then skips the passed node: the next node runs
/// exactly once, the settle note names the settled node, and the recorded
/// start head is kept.
#[tokio::test]
async fn queue_resume_after_restart_skips_the_passed_node() {
    let dir_marker = tempfile::tempdir().unwrap();
    let marker = dir_marker.path().join("queue.marker");
    let (dir, db, engine, _n, graph_id, _spec) = paused_queue_fixture(&marker).unwrap();
    db.insert_graph_run(&queue_run(
        "run-a",
        "node-a",
        GraphRunStatus::Pass,
        &graph_id,
    ))
    .unwrap();
    db.update_graph_status(&graph_id, GraphStatus::Paused, None, None)
        .unwrap();
    drop(db);

    // The new daemon: a fresh handle on the same file, reconciled at start.
    let restarted = Database::new(&dir.path().join("test.db")).unwrap();
    restarted.reconcile_stranded_queue_specs().unwrap();
    assert_eq!(
        restarted
            .get_graph_spec(QUEUE_SPEC_ID)
            .unwrap()
            .unwrap()
            .status,
        GraphSpecStatus::Pending
    );

    let lp = restarted.get_graph(&graph_id).unwrap().unwrap();
    let note = settle_stranded_queue_resume(&restarted, &lp)
        .unwrap()
        .expect("a settled node must produce a note");
    assert!(
        note.contains("'node-a'"),
        "note names the settled node: {note}"
    );
    let spec = restarted.get_graph_spec(QUEUE_SPEC_ID).unwrap().unwrap();
    assert_eq!(spec.status, GraphSpecStatus::Interrupted);
    assert_eq!(spec.spec_start_head.as_deref(), Some(RECORDED_HEAD));

    engine
        .run_graph_dispatch(
            graph_id.clone(),
            Some(QUEUE_ID.to_string()),
            None,
            DispatchMode::resume(),
            None,
        )
        .await
        .unwrap();

    assert_eq!(fs::read_to_string(&marker).unwrap(), "B\n");
}

/// T2: when the last run was interrupted (no verdict), the resume reruns that
/// node instead of routing past it.
#[test]
fn queue_resume_after_restart_reruns_an_interrupted_node() {
    let dir_marker = tempfile::tempdir().unwrap();
    let marker = dir_marker.path().join("queue.marker");
    let (_dir, db, _engine, _n, graph_id, _spec) = paused_queue_fixture(&marker).unwrap();
    let interrupted = queue_run("run-a", "node-a", GraphRunStatus::Interrupted, &graph_id);
    db.insert_graph_run(&interrupted).unwrap();
    db.update_graph_status(&graph_id, GraphStatus::Paused, None, None)
        .unwrap();
    db.reconcile_stranded_queue_specs().unwrap();

    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let note = settle_stranded_queue_resume(&db, &lp).unwrap();
    assert!(
        note.is_none(),
        "an interrupted node has no verdict to replay"
    );
    assert_eq!(
        db.get_graph_spec(QUEUE_SPEC_ID).unwrap().unwrap().status,
        GraphSpecStatus::Pending
    );
}

/// T3 (FR4): an explicit `run_from_node` still starts at the node it names,
/// even though that node has a recorded pass; the settled step never applies.
#[test]
fn explicit_run_from_node_still_reruns_the_named_node() {
    let dir_marker = tempfile::tempdir().unwrap();
    let marker = dir_marker.path().join("queue.marker");
    let (_dir, db, _engine, _n, graph_id, _spec) = paused_queue_fixture(&marker).unwrap();
    db.insert_graph_run(&queue_run(
        "run-a",
        "node-a",
        GraphRunStatus::Pass,
        &graph_id,
    ))
    .unwrap();
    db.update_graph_spec_status(QUEUE_SPEC_ID, GraphSpecStatus::Interrupted, None, None)
        .unwrap();

    let spec = db.get_graph_spec(QUEUE_SPEC_ID).unwrap().unwrap();
    let details = db.get_graph_spec_details(QUEUE_SPEC_ID).unwrap().unwrap();
    let runs = db.list_graph_runs_for_spec(QUEUE_SPEC_ID).unwrap();
    let directed = DirectedStart {
        spec_id: QUEUE_SPEC_ID.to_string(),
        node_arg: "node-a".to_string(),
    };
    let (cursor, _outputs, _previous, _iterations) = resolve_spec_start(
        &details.nodes,
        &details.edges,
        &spec,
        &runs,
        &[],
        true,
        Some(&directed),
    )
    .unwrap();
    assert_eq!(cursor, SpecCursor::Node("node-a".to_string()));
}

/// A paused queue member whose last recorded run is a cascade ensemble join
/// pass: entry check `node-a`, member `node-m1`, join `node-join`, then
/// `node-b` on pass.
fn paused_queue_ensemble_fixture(marker: &std::path::Path) -> anyhow::Result<MockGraphFixture> {
    let (dir, db, engine, notifications, graph_id, spec) = paused_queue_fixture(marker)?;
    let now = chrono::Utc::now();
    let member_node = GraphNode {
        id: "node-m1".to_string(),
        spec_id: Some(QUEUE_SPEC_ID.to_string()),
        graph_id: None,
        name: "node-m1".to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({"command": "true", "success_condition": "exit_code_0"}),
        position: 3,
        created_at: now,
    };
    let join_node = GraphNode {
        id: "node-join".to_string(),
        spec_id: Some(QUEUE_SPEC_ID.to_string()),
        graph_id: None,
        name: "node-join".to_string(),
        kind: GraphNodeKind::Join,
        config: serde_json::json!({"ensemble_id": "ens1"}),
        position: 4,
        created_at: now,
    };
    let edges = vec![
        queue_edge("edge-am", "node-a", "node-m1", GraphEdgeCondition::Always),
        queue_edge(
            "edge-mj",
            "node-m1",
            "node-join",
            GraphEdgeCondition::Always,
        ),
        queue_edge("edge-jb", "node-join", "node-b", GraphEdgeCondition::Pass),
    ];
    let ensemble = crate::domain::graphs::Ensemble {
        mutex: Vec::new(),
        commit_rights: false,
        read_only: false,
        id: "ens1".to_string(),
        spec_id: Some(QUEUE_SPEC_ID.to_string()),
        graph_id: None,
        name: "Ens".to_string(),
        prompt_template: "{{spec_content}}".to_string(),
        join_node_id: "node-join".to_string(),
        entry_from_node: "node-a".to_string(),
        entry_condition: GraphEdgeCondition::Always,
        min_pass: 1,
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
        timeout_minutes: 5,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
        on_pass_to: "node-b".to_string(),
        on_fail_to: None,
        kind: crate::domain::graphs::EnsembleKind::Cascade,
        round_robin_index: None,
        created_at: now,
        crew_id: None,
        crew_name: None,
        crew_version_applied: None,
    };
    let members = vec![crate::domain::graphs::EnsembleMember {
        ensemble_id: "ens1".to_string(),
        node_id: "node-m1".to_string(),
        position: 0,
        platform: "opencode".to_string(),
        model: None,
        prompt_override: None,
        timeout_minutes: None,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
    }];
    db.insert_ensemble_unit(&ensemble, &members, &[member_node], &join_node, &edges)?;
    Ok((dir, db, engine, notifications, graph_id, spec))
}

/// T1b (FR1, ensemble): the spec's failing shape — an ensemble settled as
/// pass — resumes after the join on a reopened database: the join never
/// reruns, the note names it, and the next node runs exactly once.
#[tokio::test]
async fn queue_resume_after_restart_skips_a_settled_ensemble_join() {
    let dir_marker = tempfile::tempdir().unwrap();
    let marker = dir_marker.path().join("queue.marker");
    let (dir, db, engine, _n, graph_id, _spec) = paused_queue_ensemble_fixture(&marker).unwrap();
    for (id, node) in [
        ("run-a", "node-a"),
        ("run-m", "node-m1"),
        ("run-j", "node-join"),
    ] {
        db.insert_graph_run(&queue_run(id, node, GraphRunStatus::Pass, &graph_id))
            .unwrap();
    }
    db.update_graph_status(&graph_id, GraphStatus::Paused, None, None)
        .unwrap();
    drop(db);

    let restarted = Database::new(&dir.path().join("test.db")).unwrap();
    restarted.reconcile_stranded_queue_specs().unwrap();
    let lp = restarted.get_graph(&graph_id).unwrap().unwrap();
    let note = settle_stranded_queue_resume(&restarted, &lp)
        .unwrap()
        .expect("a settled join must produce a note");
    assert!(note.contains("'node-join'"), "note names the join: {note}");

    let ensembles = restarted.list_ensembles_for_spec(QUEUE_SPEC_ID).unwrap();
    let details = restarted
        .get_graph_spec_details(QUEUE_SPEC_ID)
        .unwrap()
        .unwrap();
    let runs = restarted.list_graph_runs_for_spec(QUEUE_SPEC_ID).unwrap();
    let spec = restarted.get_graph_spec(QUEUE_SPEC_ID).unwrap().unwrap();
    let start = super::super::approval::resolve_spec_start_with_approval(
        &details.nodes,
        &details.edges,
        &spec,
        &runs,
        &ensembles,
        true,
        None,
    )
    .unwrap();
    // The join is ensemble-owned, so the cursor names the ensemble — while
    // the attached settled step replays the join's verdict past it.
    assert_eq!(start.cursor, SpecCursor::Ensemble("ens1".to_string()));
    assert_eq!(
        start
            .settled_step
            .as_ref()
            .map(|step| step.from_node_id.clone()),
        Some("node-join".to_string())
    );

    engine
        .run_graph_dispatch(
            graph_id.clone(),
            Some(QUEUE_ID.to_string()),
            None,
            DispatchMode::resume(),
            None,
        )
        .await
        .unwrap();

    assert_eq!(fs::read_to_string(&marker).unwrap(), "B\n");
}

/// The resumed start for a queue member. The cursor still names the settled
/// node; the replay routes past it.
struct ResumedStart {
    cursor: SpecCursor,
    iterations: std::collections::HashMap<String, usize>,
    head: Option<String>,
    settled: Option<(String, GraphRunStatus)>,
}

fn resumed_start(db: &Database, spec_id: &str) -> ResumedStart {
    let spec = db.get_graph_spec(spec_id).unwrap().unwrap();
    let details = db.get_graph_spec_details(spec_id).unwrap().unwrap();
    let ensembles = db.list_ensembles_for_spec(spec_id).unwrap();
    let runs = db.list_graph_runs_for_spec(spec_id).unwrap();
    let start = super::super::approval::resolve_spec_start_with_approval(
        &details.nodes,
        &details.edges,
        &spec,
        &runs,
        &ensembles,
        true,
        None,
    )
    .unwrap();
    let settled = start
        .settled_step
        .as_ref()
        .map(|step| (step.from_node_id.clone(), step.run.status));
    ResumedStart {
        cursor: start.cursor,
        iterations: start.iterations,
        head: spec.spec_start_head,
        settled,
    }
}

/// T4 (FR5): iterations and the recorded start head after a restart equal a
/// run that never restarted — a fail then a pass on the same node.
#[test]
fn restarted_iterations_and_head_equal_unrestarted_run() {
    let dir_marker = tempfile::tempdir().unwrap();
    let marker = dir_marker.path().join("queue.marker");
    let (dir, db, _e, _n, graph_id, _s) = paused_queue_fixture(&marker).unwrap();
    db.insert_graph_run(&queue_run_iter(
        "run-a1",
        "node-a",
        GraphRunStatus::Fail,
        &graph_id,
        1,
    ))
    .unwrap();
    db.insert_graph_run(&queue_run_iter(
        "run-a2",
        "node-a",
        GraphRunStatus::Pass,
        &graph_id,
        2,
    ))
    .unwrap();
    db.update_graph_status(&graph_id, GraphStatus::Paused, None, None)
        .unwrap();
    drop(db);
    let restarted = Database::new(&dir.path().join("test.db")).unwrap();
    restarted.reconcile_stranded_queue_specs().unwrap();
    let lp = restarted.get_graph(&graph_id).unwrap().unwrap();
    settle_stranded_queue_resume(&restarted, &lp)
        .unwrap()
        .expect("a settled node must produce a note");
    let after_restart = resumed_start(&restarted, QUEUE_SPEC_ID);

    let dir_marker2 = tempfile::tempdir().unwrap();
    let marker2 = dir_marker2.path().join("queue.marker");
    let (_d2, control, _e2, _n2, graph_id2, _s2) = paused_queue_fixture(&marker2).unwrap();
    control
        .insert_graph_run(&queue_run_iter(
            "run-a1",
            "node-a",
            GraphRunStatus::Fail,
            &graph_id2,
            1,
        ))
        .unwrap();
    control
        .insert_graph_run(&queue_run_iter(
            "run-a2",
            "node-a",
            GraphRunStatus::Pass,
            &graph_id2,
            2,
        ))
        .unwrap();
    control
        .update_graph_spec_status(QUEUE_SPEC_ID, GraphSpecStatus::Interrupted, None, None)
        .unwrap();
    let never_restarted = resumed_start(&control, QUEUE_SPEC_ID);

    assert_eq!(after_restart.cursor, SpecCursor::Node("node-a".to_string()));
    assert_eq!(after_restart.cursor, never_restarted.cursor);
    assert_eq!(after_restart.iterations, never_restarted.iterations);
    assert_eq!(after_restart.iterations.get("node-a"), Some(&2));
    assert_eq!(after_restart.head.as_deref(), Some(RECORDED_HEAD));
    assert_eq!(after_restart.head, never_restarted.head);
    assert_eq!(
        after_restart.settled,
        Some(("node-a".to_string(), GraphRunStatus::Pass))
    );
    assert_eq!(after_restart.settled, never_restarted.settled);
}

/// T5 (guideline + cron): the auto-continue order — settle first, then the
/// retry check — resumes after the settled node on a reopened database.
#[tokio::test]
async fn cron_auto_continue_resumes_after_settled_node() {
    let dir_marker = tempfile::tempdir().unwrap();
    let marker = dir_marker.path().join("queue.marker");
    let (dir, db, engine, _n, graph_id, _spec) = paused_queue_fixture(&marker).unwrap();
    db.insert_graph_run(&queue_run(
        "run-a",
        "node-a",
        GraphRunStatus::Pass,
        &graph_id,
    ))
    .unwrap();
    db.update_graph_status(&graph_id, GraphStatus::Paused, None, None)
        .unwrap();
    drop(db);

    let restarted = Database::new(&dir.path().join("test.db")).unwrap();
    restarted.reconcile_stranded_queue_specs().unwrap();
    // The retry check alone refuses while the member is still pending, which
    // is why the auto-continue settles the stranded member first.
    assert!(handle_retry_current_node(&restarted, &graph_id).is_err());
    let lp = restarted.get_graph(&graph_id).unwrap().unwrap();
    let note = settle_stranded_queue_resume(&restarted, &lp)
        .unwrap()
        .expect("a settled node must produce a note");
    handle_retry_current_node(&restarted, &graph_id).unwrap();

    engine
        .run_graph_dispatch(
            graph_id.clone(),
            Some(QUEUE_ID.to_string()),
            None,
            DispatchMode::resume(),
            None,
        )
        .await
        .unwrap();

    assert!(
        note.contains("'node-a'"),
        "note names the settled node: {note}"
    );
    assert_eq!(fs::read_to_string(&marker).unwrap(), "B\n");
}

fn bound_check(id: &str, position: i64, marker: &std::path::Path, letter: &str) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        spec_id: Some("spec-test".to_string()),
        graph_id: None,
        name: id.to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({
            "command": format!("printf '{letter}\\n' >> {}", marker.display()),
            "success_condition": "exit_code_0",
        }),
        position,
        created_at: chrono::Utc::now(),
    }
}

fn bound_edge(id: &str, from: &str, to: &str, condition: GraphEdgeCondition) -> GraphEdge {
    GraphEdge {
        id: id.to_string(),
        spec_id: Some("spec-test".to_string()),
        graph_id: None,
        from_node: from.to_string(),
        to_node: to.to_string(),
        condition,
    }
}

/// T6 (FR1, bound spec): a paused bound spec whose last run passed resumes
/// after it on a reopened database — reconciliation leaves it alone and the
/// settled step routes to the next node without rerunning it.
#[tokio::test]
async fn bound_spec_resume_after_restart_skips_passed_node() {
    let (dir, db, engine, _n, graph_id, _spec) = graph_fixture_with_mock().unwrap();
    let marker_a = dir.path().join("a.marker");
    let marker_b = dir.path().join("b.marker");
    fs::write(&marker_a, "A\n").unwrap();
    fs::write(&marker_b, "").unwrap();
    db.insert_graph_node(&bound_check("node-a", 1, &marker_a, "A"))
        .unwrap();
    db.insert_graph_node(&bound_check("node-b", 2, &marker_b, "B"))
        .unwrap();
    db.insert_graph_edge(&bound_edge(
        "edge-ab",
        "node-a",
        "node-b",
        GraphEdgeCondition::Pass,
    ))
    .unwrap();
    let at = chrono::Utc::now();
    db.insert_graph_run(&GraphNodeRun {
        id: "run-a".to_string(),
        graph_id: graph_id.clone(),
        spec_id: "spec-test".to_string(),
        node_id: "node-a".to_string(),
        status: GraphRunStatus::Pass,
        input: None,
        output: Some(serde_json::json!({ "from": "node-a" })),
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
    db.update_graph_spec_status("spec-test", GraphSpecStatus::Interrupted, None, None)
        .unwrap();
    db.update_graph_status(&graph_id, GraphStatus::Paused, None, None)
        .unwrap();
    drop(db);

    let restarted = Database::new(&dir.path().join("test.db")).unwrap();
    assert_eq!(restarted.reconcile_stranded_queue_specs().unwrap(), 0);
    assert_eq!(
        restarted
            .get_graph_spec("spec-test")
            .unwrap()
            .unwrap()
            .status,
        GraphSpecStatus::Interrupted
    );

    engine
        .run_graph_dispatch(graph_id.clone(), None, None, DispatchMode::resume(), None)
        .await
        .unwrap();

    assert_eq!(fs::read_to_string(&marker_a).unwrap(), "A\n");
    assert_eq!(fs::read_to_string(&marker_b).unwrap(), "B\n");
}
