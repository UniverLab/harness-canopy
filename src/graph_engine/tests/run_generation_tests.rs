//! Run generations: a pause with `interrupt=true`, or an accepted newer start,
//! `continue` or reset, settles the graph's waiting runs at once (retry waits
//! and parked approvals), and a replaced run starts no further node.
//!
//! Every infra backoff here is 4 seconds. Each "at once" settle check polls
//! generously (the settle itself is synchronous, so this adds no time when
//! the machine is idle) and every negative assert waits until the backoff
//! window measured from the crash has fully elapsed, so a loaded machine
//! that starts the replacement `slow` node late cannot pass vacuously.
use super::super::*;
use super::fixtures_a::{graph_fixture, graph_fixture_with_mock, HomeGuard};
use crate::daemon::handler_run_directive::restart_at_node;
use rmcp::model::CallToolResult;
use std::sync::Arc;
use std::time::{Duration, Instant};

const SPEC: &str = "spec-test";
const GRAPH: &str = "wf-test";
const BACKOFF_SECS: u64 = 4;

fn write_script(dir: &std::path::Path, name: &str, body: &str) -> String {
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path.to_string_lossy().to_string()
}

/// A CLI that exits at once without a self-report: an infra crash to retry.
fn crash_script(dir: &std::path::Path, name: &str) -> String {
    write_script(dir, name, "exit 1")
}

fn ok_script(dir: &std::path::Path, name: &str) -> String {
    write_script(dir, name, "printf ok")
}

fn setup_clis(clis: &[(&str, &str)]) -> tempfile::TempDir {
    let fake_home = tempfile::tempdir().unwrap();
    let canopy_dir = fake_home.path().join(".canopy");
    std::fs::create_dir_all(&canopy_dir).unwrap();
    let config = crate::domain::canopy_config::CanopyConfig {
        configured_at: Some(chrono::Utc::now().to_rfc3339()),
        clis: clis
            .iter()
            .map(|(name, binary)| crate::domain::cli_config::CliConfig {
                name: (*name).to_string(),
                binary: (*binary).to_string(),
                headless_mode: String::new(),
                supports_working_dir: false,
                prompt_via_stdin: true,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    config.save_for_tests(&canopy_dir).unwrap();
    fake_home
}

fn now() -> chrono::DateTime<chrono::Utc> {
    chrono::Utc::now()
}

fn check(id: &str, position: i64, command: &str) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        spec_id: Some(SPEC.to_string()),
        graph_id: None,
        name: id.to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({ "command": command, "success_condition": "exit_code_0" }),
        position,
        created_at: now(),
    }
}

/// An agent node on `platform` whose infra backoff is `BACKOFF_SECS`.
fn agent(id: &str, platform: &str, position: i64) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        spec_id: Some(SPEC.to_string()),
        graph_id: None,
        name: id.to_string(),
        kind: GraphNodeKind::Agent,
        config: serde_json::json!({
            "platform": platform,
            "prompt_template": "ignored",
            "timeout_minutes": 5,
            "infra_retry_limit": 2,
            "infra_backoff_seconds": BACKOFF_SECS,
        }),
        position,
        created_at: now(),
    }
}

fn edge(from: &str, to: &str, condition: GraphEdgeCondition) -> GraphEdge {
    GraphEdge {
        id: format!("{from}->{to}"),
        spec_id: Some(SPEC.to_string()),
        graph_id: None,
        from_node: from.to_string(),
        to_node: to.to_string(),
        condition,
    }
}

/// `kickoff` fans out to each member of a cascade `ens1` (members run in
/// position order), which joins into `done-pass` / `done-fail`. `slow` hangs
/// off `kickoff`'s Fail edge and sleeps 8 seconds: the target of directed
/// restarts, so a run started from it stays live through the 5-second checks.
fn seed_cascade(db: &Database, members: &[(&str, &str)]) {
    db.insert_graph_node(&check("kickoff", 1, "printf ok"))
        .unwrap();
    let mut edges = Vec::new();
    for (node_id, _) in members {
        edges.push(edge("kickoff", node_id, GraphEdgeCondition::Always));
        edges.push(edge(node_id, "join1", GraphEdgeCondition::Always));
    }
    let join = GraphNode {
        id: "join1".to_string(),
        spec_id: Some(SPEC.to_string()),
        graph_id: None,
        name: "join".to_string(),
        kind: GraphNodeKind::Join,
        config: serde_json::json!({ "ensemble_id": "ens1" }),
        position: 50,
        created_at: now(),
    };
    for (i, (term, cond)) in [
        ("done-pass", GraphEdgeCondition::Pass),
        ("done-fail", GraphEdgeCondition::Fail),
    ]
    .into_iter()
    .enumerate()
    {
        db.insert_graph_node(&check(term, 100 + i as i64, "printf ok"))
            .unwrap();
        edges.push(edge("join1", term, cond));
    }
    let ensemble = crate::domain::graphs::Ensemble {
        mutex: Vec::new(),
        commit_rights: false,
        read_only: false,
        id: "ens1".to_string(),
        spec_id: Some(SPEC.to_string()),
        graph_id: None,
        name: "Run Generation Ensemble".to_string(),
        prompt_template: "ignored".to_string(),
        join_node_id: "join1".to_string(),
        entry_from_node: "kickoff".to_string(),
        entry_condition: GraphEdgeCondition::Always,
        min_pass: 1,
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
        timeout_minutes: 5,
        infra_retry_limit: Some(2),
        infra_crash_max_seconds: None,
        infra_backoff_seconds: Some(BACKOFF_SECS as i64),
        on_pass_to: "done-pass".to_string(),
        on_fail_to: Some("done-fail".to_string()),
        kind: EnsembleKind::Cascade,
        round_robin_index: None,
        created_at: now(),
        crew_id: None,
        crew_name: None,
        crew_version_applied: None,
    };
    let ensemble_members: Vec<EnsembleMember> = members
        .iter()
        .enumerate()
        .map(|(i, (node_id, platform))| EnsembleMember {
            ensemble_id: "ens1".to_string(),
            node_id: (*node_id).to_string(),
            position: i as i64,
            platform: (*platform).to_string(),
            model: None,
            prompt_override: None,
            timeout_minutes: None,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
        })
        .collect();
    let member_nodes: Vec<GraphNode> = members
        .iter()
        .enumerate()
        .map(|(i, (node_id, platform))| agent(node_id, platform, 2 + i as i64))
        .collect();
    db.insert_ensemble_unit(&ensemble, &ensemble_members, &member_nodes, &join, &edges)
        .unwrap();
    seed_slow(db, "kickoff");
}

/// The `slow` node, an 8-second check, reached from `from` on its Fail edge.
/// The edge gives `slow` an incoming edge (a second entry node would make the
/// spec invalid) and keeps the path to it off the ensemble, so a directed
/// restart at it is a valid spec step whatever the ensemble's state.
fn seed_slow(db: &Database, from: &str) {
    db.insert_graph_node(&check("slow", 200, "sleep 8"))
        .unwrap();
    db.insert_graph_edge(&edge(from, "slow", GraphEdgeCondition::Fail))
        .unwrap();
}

/// A single crashing plain agent node `p1` after a `kickoff` check, plus
/// `slow` off `kickoff`'s Fail edge for directed restarts.
fn seed_plain_crash(db: &Database, platform: &str) {
    db.insert_graph_node(&check("kickoff", 0, "printf ok"))
        .unwrap();
    db.insert_graph_node(&agent("p1", platform, 1)).unwrap();
    db.insert_graph_edge(&edge("kickoff", "p1", GraphEdgeCondition::Always))
        .unwrap();
    seed_slow(db, "kickoff");
}

fn spec(db: &Database) -> GraphSpec {
    db.get_graph_spec(SPEC).unwrap().unwrap()
}

fn runs_for(db: &Database, node_id: &str) -> Vec<GraphNodeRun> {
    db.list_graph_runs_for_spec(SPEC)
        .unwrap()
        .into_iter()
        .filter(|run| run.node_id == node_id)
        .collect()
}

fn live_runs(db: &Database) -> usize {
    db.list_graph_runs_for_spec(SPEC)
        .unwrap()
        .iter()
        .filter(|run| run.status == GraphRunStatus::Running)
        .count()
}

fn any_status(db: &Database, node_id: &str, status: GraphRunStatus) -> bool {
    runs_for(db, node_id).iter().any(|run| run.status == status)
}

/// Poll `cond` every 10 ms until it holds or `secs` pass.
async fn wait_until(secs: f64, cond: impl Fn() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed().as_secs_f64() < secs {
        if cond() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    cond()
}

/// Start the graph on a background task, returning its join handle.
fn spawn_run(engine: &Arc<GraphEngine>) -> tokio::task::JoinHandle<Result<()>> {
    let engine = Arc::clone(engine);
    tokio::spawn(async move {
        engine
            .run_graph(GRAPH.to_string(), None, None, None, None)
            .await
    })
}

/// Directed restart at `slow` through the same path `continue run_from_node`
/// takes; the graph must not be running a node (the caller ensures that).
fn restart_at_slow(engine: &Arc<GraphEngine>, db: &Database) -> CallToolResult {
    let spec = spec(db);
    restart_at_node(engine, db, GRAPH, &spec, "slow".to_string(), None).unwrap()
}

/// `restart_at_slow` for a request the engine must accept.
fn accepted_restart_at_slow(engine: &Arc<GraphEngine>, db: &Database) {
    let result = restart_at_slow(engine, db);
    assert_ne!(
        result.is_error,
        Some(true),
        "restart refused: {:?}",
        result.content
    );
}

/// Let the crashed attempt's wait register (its row is stamped `fail` first).
/// Returns the moment the crash was observed: the retry backoff starts here,
/// so callers anchor their retry-window waits to it.
async fn wait_for_crashed_attempt(db: &Database, node_id: &str) -> Instant {
    assert!(
        wait_until(10.0, || any_status(db, node_id, GraphRunStatus::Fail)).await,
        "{node_id} never crashed"
    );
    let crashed_at = Instant::now();
    tokio::time::sleep(Duration::from_millis(200)).await;
    crashed_at
}

/// Wait for the replacement dispatch's `slow` node to start, then wait until
/// the crashed node's retry backoff window (measured from the crash) has
/// fully elapsed. A fixed sleep from the restart is too short when a loaded
/// machine starts `slow` late, and exact-count asserts taken before the
/// backoff could have fired would pass vacuously.
async fn wait_for_retry_window_and_slow_start(db: &Database, crashed_at: Instant) {
    assert!(
        wait_until(15.0, || any_status(db, "slow", GraphRunStatus::Running)).await,
        "the replacement run never started slow"
    );
    let cover_until = crashed_at + Duration::from_secs(BACKOFF_SECS + 2);
    let now = Instant::now();
    if now < cover_until {
        tokio::time::sleep(cover_until - now).await;
    }
}

/// Shared setup for the cascade cases: `m0` always crashes, `m1` passes.
fn cascade_home(dir: &tempfile::TempDir) -> tempfile::TempDir {
    let crash = crash_script(dir.path(), "crash.sh");
    let ok = ok_script(dir.path(), "ok.sh");
    setup_clis(&[("cli-m0", &crash), ("cli-m1", &ok)])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cascade_retry_wait_settles_on_pause_interrupt() {
    let (dir, db, engine, _g, _s) = graph_fixture().unwrap();
    let home = cascade_home(&dir);
    seed_cascade(&db, &[("m0", "cli-m0"), ("m1", "cli-m1")]);
    let _home = HomeGuard::set(home.path());
    let engine = Arc::new(engine);
    let task = spawn_run(&engine);

    let crashed_at = wait_for_crashed_attempt(&db, "m0").await;
    let m0_before = runs_for(&db, "m0").len();
    assert!(engine.request_pause(GRAPH, true).unwrap());
    assert!(
        wait_until(10.0, || any_status(&db, "m0", GraphRunStatus::Interrupted)).await,
        "the waiting cascade member was not settled at once"
    );

    accepted_restart_at_slow(&engine, &db);
    wait_for_retry_window_and_slow_start(&db, crashed_at).await;
    assert_eq!(
        runs_for(&db, "m0").len(),
        m0_before,
        "the old run must create no member run"
    );
    assert!(runs_for(&db, "m1").is_empty(), "the old run started m1");
    assert_eq!(live_runs(&db), 1, "exactly one live run");
    engine.request_pause(GRAPH, true).unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(15), task).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plain_node_retry_wait_settles_on_pause_interrupt() {
    let (dir, db, engine, _g, _s) = graph_fixture().unwrap();
    let crash = crash_script(dir.path(), "crash.sh");
    let home = setup_clis(&[("cli-p", &crash)]);
    seed_plain_crash(&db, "cli-p");
    let _home = HomeGuard::set(home.path());
    let engine = Arc::new(engine);
    let task = spawn_run(&engine);

    let crashed_at = wait_for_crashed_attempt(&db, "p1").await;
    let p1_before = runs_for(&db, "p1").len();
    assert!(engine.request_pause(GRAPH, true).unwrap());
    assert!(
        wait_until(10.0, || any_status(&db, "p1", GraphRunStatus::Interrupted)).await,
        "the waiting plain node was not settled at once"
    );

    accepted_restart_at_slow(&engine, &db);
    wait_for_retry_window_and_slow_start(&db, crashed_at).await;
    assert_eq!(runs_for(&db, "p1").len(), p1_before, "no retry row created");
    assert_eq!(live_runs(&db), 1, "exactly one live run");
    engine.request_pause(GRAPH, true).unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(15), task).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cascade_retry_wait_settles_on_newer_start_without_pause() {
    let (dir, db, engine, _g, _s) = graph_fixture().unwrap();
    let home = cascade_home(&dir);
    seed_cascade(&db, &[("m0", "cli-m0"), ("m1", "cli-m1")]);
    let _home = HomeGuard::set(home.path());
    let engine = Arc::new(engine);
    let task = spawn_run(&engine);

    let crashed_at = wait_for_crashed_attempt(&db, "m0").await;
    let m0_before = runs_for(&db, "m0").len();
    accepted_restart_at_slow(&engine, &db);
    assert!(
        wait_until(10.0, || any_status(&db, "m0", GraphRunStatus::Interrupted)).await,
        "the old cascade run was not settled at once by the newer start"
    );

    wait_for_retry_window_and_slow_start(&db, crashed_at).await;
    assert_eq!(runs_for(&db, "m0").len(), m0_before, "old run retried");
    assert!(runs_for(&db, "m1").is_empty(), "replaced run started m1");
    assert_eq!(
        live_runs(&db),
        1,
        "exactly one live run: graph {:?}, runs {:?}",
        db.get_graph(GRAPH).unwrap().map(|g| g.status),
        db.list_graph_runs_for_spec(SPEC).unwrap()
    );
    engine.request_pause(GRAPH, true).unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(15), task).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn running_node_is_interrupted_and_starts_no_next_node() {
    let (_dir, db, engine, _g, _s) = graph_fixture().unwrap();
    let home = setup_clis(&[]);
    let _home = HomeGuard::set(home.path());
    db.insert_graph_node(&check("slow1", 1, "sleep 3")).unwrap();
    db.insert_graph_node(&check("after", 2, "printf ok"))
        .unwrap();
    db.insert_graph_edge(&edge("slow1", "after", GraphEdgeCondition::Always))
        .unwrap();
    let engine = Arc::new(engine);
    let task = spawn_run(&engine);

    assert!(
        wait_until(10.0, || any_status(&db, "slow1", GraphRunStatus::Running)).await,
        "slow1 never started: graph {:?}, runs {:?}",
        db.get_graph(GRAPH).unwrap().map(|g| g.status),
        db.list_graph_runs_for_spec(SPEC).unwrap()
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(engine.request_pause(GRAPH, true).unwrap());
    assert!(
        wait_until(1.0, || any_status(
            &db,
            "slow1",
            GraphRunStatus::Interrupted
        ))
        .await,
        "the running node was not interrupted"
    );
    let _ = tokio::time::timeout(Duration::from_secs(15), task).await;
    assert!(
        runs_for(&db, "after").is_empty(),
        "an interrupted run started a next node"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn continue_while_node_running_is_refused_and_keeps_generation() {
    let (_dir, db, engine, _g, _s) = graph_fixture().unwrap();
    let home = setup_clis(&[]);
    let _home = HomeGuard::set(home.path());
    db.insert_graph_node(&check("slow1", 1, "sleep 3")).unwrap();
    seed_slow(&db, "slow1");
    let engine = Arc::new(engine);
    let task = spawn_run(&engine);

    assert!(
        wait_until(10.0, || any_status(&db, "slow1", GraphRunStatus::Running)).await,
        "slow1 never started: graph {:?}, runs {:?}",
        db.get_graph(GRAPH).unwrap().map(|g| g.status),
        db.list_graph_runs_for_spec(SPEC).unwrap()
    );
    let generation_before = engine.runs.current(GRAPH);
    let refused = restart_at_slow(&engine, &db);
    assert_eq!(
        refused.is_error,
        Some(true),
        "a continue while running must be refused"
    );
    assert_eq!(
        engine.runs.current(GRAPH),
        generation_before,
        "a refused continue must not change the generation"
    );
    assert!(
        any_status(&db, "slow1", GraphRunStatus::Running),
        "the refused continue must leave the running node alone"
    );
    let _ = tokio::time::timeout(Duration::from_secs(15), task).await;
}

/// Approval fixture: `node-approval` parks the graph; `node-pass` runs only
/// after an approve.
fn seed_approval(db: &Database) {
    let approval = GraphNode {
        id: "node-approval".to_string(),
        spec_id: Some(SPEC.to_string()),
        graph_id: None,
        name: "Review".to_string(),
        kind: GraphNodeKind::Approval,
        config: serde_json::json!({
            "prompt_template": "Review spec {{spec_name}} before continuing.",
            "artifacts": ["report.md"]
        }),
        position: 1,
        created_at: now(),
    };
    db.insert_graph_node(&approval).unwrap();
    db.insert_graph_node(&check("node-pass", 2, "printf PASS"))
        .unwrap();
    db.insert_graph_edge(&edge(
        "node-approval",
        "node-pass",
        GraphEdgeCondition::Pass,
    ))
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parked_approval_closes_on_pause_interrupt_and_late_decision_starts_nothing() {
    let (_dir, db, engine, _notifications, graph_id, _spec_id) = graph_fixture_with_mock().unwrap();
    seed_approval(&db);
    engine
        .run_graph_dispatch(graph_id.clone(), None, None, DispatchMode::fresh(), None)
        .await
        .unwrap();
    assert_eq!(
        db.get_graph(&graph_id).unwrap().unwrap().status,
        GraphStatus::AwaitingApproval
    );
    assert!(db.pending_approval_for_graph(&graph_id).unwrap().is_some());

    assert!(engine.request_pause(&graph_id, true).unwrap());
    assert!(
        wait_until(1.0, || any_status(
            &db,
            "node-approval",
            GraphRunStatus::Interrupted
        ))
        .await,
        "the parked approval run was not interrupted at once"
    );
    assert!(
        db.pending_approval_for_graph(&graph_id).unwrap().is_none(),
        "the parked approval must be closed"
    );

    let before = db.list_graph_runs_for_spec(SPEC).unwrap().len();
    let late = db
        .settle_graph_approval(&graph_id, true, None, chrono::Utc::now())
        .unwrap();
    assert!(
        !matches!(late, crate::db::graphs::ApprovalSettleOutcome::Settled(_)),
        "a late approval for an interrupted run must not settle"
    );
    assert_eq!(
        db.list_graph_runs_for_spec(SPEC).unwrap().len(),
        before,
        "a late approval starts no node"
    );
    assert!(runs_for(&db, "node-pass").is_empty());
}

/// A `TaskTriggerHandler` over the fixture's database and engine, so the
/// approve tool runs the same path an operator's `graph_control approve` does.
fn handler_over(
    dir: &tempfile::TempDir,
    db: &Arc<Database>,
    engine: &Arc<GraphEngine>,
) -> crate::daemon::handler::TaskTriggerHandler {
    use crate::application::notification_service::{
        DefaultNotificationService, NotificationService,
    };
    use crate::daemon::handler::{HandlerDeps, TaskTriggerHandler};
    use crate::executor::Executor;
    use crate::rag::ingestion::IngestionManager;
    use crate::watchers::WatcherEngine;
    let notif: Arc<dyn NotificationService> = Arc::new(DefaultNotificationService);
    let executor = Arc::new(Executor::new(Arc::clone(db), Arc::clone(&notif)));
    let watcher_engine = Arc::new(WatcherEngine::new(
        Arc::clone(db),
        Arc::clone(&executor),
        Arc::clone(engine),
    ));
    let ingestion = Arc::new(IngestionManager::new(
        Arc::clone(db),
        dir.path().to_path_buf(),
    ));
    let dynamic_skills = Arc::new(crate::dynamic_skills::SkillStore::new(
        dir.path().join("skills"),
        Vec::new(),
        15,
    ));
    TaskTriggerHandler::with_deps(HandlerDeps {
        db: Arc::clone(db),
        executor,
        watcher_engine,
        scheduler_notify: Arc::new(tokio::sync::Notify::new()),
        scheduled_prompt_notify: Arc::new(tokio::sync::Notify::new()),
        graph_engine: Arc::clone(engine),
        notification_service: notif,
        ingestion,
        dynamic_skills,
        shelf: crate::sessions::shelf::ShelfStore::for_test(db),
        hub: None,
        held_sends: None,
        start_time: Instant::now(),
        port: 0,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_approve_tool_after_pause_interrupt_starts_nothing() {
    let (dir, db, engine, _notifications, graph_id, _spec_id) = graph_fixture_with_mock().unwrap();
    seed_approval(&db);
    engine
        .run_graph_dispatch(graph_id.clone(), None, None, DispatchMode::fresh(), None)
        .await
        .unwrap();
    assert!(engine.request_pause(&graph_id, true).unwrap());
    assert!(
        wait_until(1.0, || any_status(
            &db,
            "node-approval",
            GraphRunStatus::Interrupted
        ))
        .await,
        "the parked approval run was not interrupted at once"
    );

    let handler = handler_over(&dir, &db, &Arc::new(engine));
    let before = db.list_graph_runs_for_spec(SPEC).unwrap().len();
    let reply = handler
        .graph_approve_impl(crate::daemon::params::GraphApproveParams {
            graph_id: graph_id.clone(),
            comment: None,
        })
        .await
        .unwrap();
    assert_eq!(
        reply.is_error,
        Some(true),
        "approve on an interrupted graph must be refused: {:?}",
        reply.content
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(db.list_graph_runs_for_spec(SPEC).unwrap().len(), before);
    assert!(runs_for(&db, "node-pass").is_empty());
    assert_eq!(live_runs(&db), 0);
}

#[test]
fn replaced_generation_is_refused_by_every_guard() {
    let (_dir, db, _engine, _notifications, graph_id, _spec_id) =
        graph_fixture_with_mock().unwrap();
    let runs = RunGenerations::default();
    let old = runs.current(&graph_id);
    assert_eq!(old, 0, "a fresh daemon starts every graph at generation 0");
    assert!(runs
        .register_wait_if_current(&graph_id, old, "run-w")
        .is_some());

    // An accepted newer request bumps the generation and settles waits.
    assert_eq!(runs.accept(&db, &graph_id, "test"), 1);
    assert!(
        runs.register_wait_if_current(&graph_id, old, "run-late")
            .is_none(),
        "a stale run must not register a retry wait"
    );
    assert!(runs.is_stale(&graph_id, old), "a replaced run is stale");
    assert!(
        !runs.is_stale(&graph_id, runs.current(&graph_id)),
        "the current run is not stale"
    );
    let mut inserted = false;
    let stale = runs
        .insert_if_current(&graph_id, old, || {
            inserted = true;
            Ok(())
        })
        .unwrap();
    assert!(stale.is_none(), "a stale run must not insert a node run");
    assert!(!inserted, "the insert closure must not run for a stale run");

    let fresh = runs
        .insert_if_current(&graph_id, runs.current(&graph_id), || Ok(7))
        .unwrap();
    assert_eq!(fresh, Some(7), "the current generation still inserts");
}

/// A replaced dispatch that winds down while its replacement claims the graph
/// must not pause it: the claim and its holder record are one step.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replaced_claim_released_during_a_new_claim_leaves_the_graph_running() {
    let (_dir, db, engine, _notifications, graph_id, _spec_id) = graph_fixture_with_mock().unwrap();
    let engine = Arc::new(engine);
    for round in 0..300 {
        db.update_graph_status(&graph_id, GraphStatus::Paused, None, None)
            .unwrap();
        let old = engine
            .claim_for_dispatch(&graph_id, now(), None)
            .await
            .unwrap()
            .expect("the first dispatch claims the graph");
        engine.accept_run_request(&graph_id, "test");
        db.update_graph_status(&graph_id, GraphStatus::Paused, None, None)
            .unwrap();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let (other, gate, id) = (Arc::clone(&engine), Arc::clone(&barrier), graph_id.clone());
        let task = tokio::spawn(async move {
            gate.wait();
            let new = other.claim_for_dispatch(&id, now(), None).await.unwrap();
            assert!(new.is_some(), "round {round}: the replacement was refused");
            // Leave the graph as claimed: the check below reads its status.
            std::mem::forget(new);
        });
        barrier.wait();
        drop(old);
        task.await.unwrap();
        assert_eq!(
            db.get_graph(&graph_id).unwrap().unwrap().status,
            GraphStatus::Running,
            "round {round}: the replaced dispatch paused its replacement"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn approval_resume_pinned_to_a_replaced_generation_starts_nothing() {
    let (_dir, db, engine, _notifications, graph_id, _spec_id) = graph_fixture_with_mock().unwrap();
    seed_approval(&db);
    engine
        .run_graph_dispatch(graph_id.clone(), None, None, DispatchMode::fresh(), None)
        .await
        .unwrap();
    // The decision is made under the generation read before it settles.
    let decided = engine.run_generation(&graph_id);
    let settled = db
        .settle_graph_approval(&graph_id, true, None, chrono::Utc::now())
        .unwrap();
    assert!(
        matches!(
            settled,
            crate::db::graphs::ApprovalSettleOutcome::Settled(_)
        ),
        "the decision must settle the parked approval"
    );
    // A newer request replaces that generation before the resume claims.
    engine.accept_run_request(&graph_id, "test");

    engine
        .run_graph_dispatch(
            graph_id.clone(),
            None,
            None,
            DispatchMode::resume().pinned_to_generation(decided),
            None,
        )
        .await
        .unwrap();
    assert!(
        runs_for(&db, "node-pass").is_empty(),
        "a resume pinned to a replaced generation must start no node"
    );
    assert_eq!(live_runs(&db), 0);
}
