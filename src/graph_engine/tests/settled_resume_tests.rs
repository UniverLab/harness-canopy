//! Settled resume: a paused spec whose last recorded run finished with a
//! verdict replays that verdict and continues along the edge it selects,
//! never running the finished node again. Interrupted rows, verdict-less
//! ensembles and member rows keep the rerun path; a non-resume start
//! ignores the history entirely.
use super::super::*;
use super::fixtures_a::*;
use std::fs;

const SPEC_ID: &str = "spec-test";
const GRAPH_ID: &str = "wf-test";
const BASE: i64 = 1_764_000_000;

fn node(id: &str, kind: GraphNodeKind, position: i64, config: serde_json::Value) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        spec_id: Some(SPEC_ID.to_string()),
        graph_id: None,
        name: id.to_string(),
        kind,
        config,
        position,
        created_at: chrono::Utc::now(),
    }
}

fn check(id: &str, position: i64, command: &str) -> GraphNode {
    node(
        id,
        GraphNodeKind::Check,
        position,
        serde_json::json!({ "command": command, "success_condition": "exit_code_0" }),
    )
}

fn agent(id: &str, position: i64) -> GraphNode {
    node(id, GraphNodeKind::Agent, position, serde_json::json!({}))
}

fn edge(id: &str, from: &str, to: &str, condition: GraphEdgeCondition) -> GraphEdge {
    GraphEdge {
        id: id.to_string(),
        spec_id: Some(SPEC_ID.to_string()),
        graph_id: None,
        from_node: from.to_string(),
        to_node: to.to_string(),
        condition,
    }
}

/// One run row at `BASE + started` seconds, iteration 1.
fn run(id: &str, node_id: &str, status: GraphRunStatus, started: i64) -> GraphNodeRun {
    let at = chrono::DateTime::from_timestamp(BASE + started, 0).unwrap();
    GraphNodeRun {
        id: id.to_string(),
        graph_id: GRAPH_ID.to_string(),
        spec_id: SPEC_ID.to_string(),
        node_id: node_id.to_string(),
        status,
        input: None,
        output: Some(serde_json::json!({ "from": node_id })),
        started_at: at,
        completed_at: Some(at),
        iteration: 1,
        pid: None,
        boot_id: None,
        session_id: None,
        executed_platform: None,
        executed_model: None,
    }
}

/// An ensemble `rigor` with member `m1` whose quorum join is `join`.
fn rigor_ensemble() -> EnsembleDetails {
    EnsembleDetails {
        ensemble: crate::domain::graphs::Ensemble {
            mutex: Vec::new(),
            commit_rights: false,
            read_only: false,
            id: "rigor".to_string(),
            spec_id: Some(SPEC_ID.to_string()),
            graph_id: None,
            name: "Rigor".to_string(),
            prompt_template: "{{spec_content}}".to_string(),
            join_node_id: "join".to_string(),
            entry_from_node: "entry".to_string(),
            entry_condition: GraphEdgeCondition::Always,
            min_pass: 1,
            straggler_timeout_minutes: None,
            quorum_grace_minutes: None,
            timeout_minutes: 30,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
            on_pass_to: "next".to_string(),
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
            node_id: "m1".to_string(),
            position: 0,
            platform: "opencode".to_string(),
            model: None,
            prompt_override: None,
            timeout_minutes: None,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
        }],
    }
}

/// `a -> b` on `Pass`, `a -> c` on `Fail`; `a` is the entry node.
fn plain_graph() -> (Vec<GraphNode>, Vec<GraphEdge>) {
    let nodes = vec![
        check("a", 0, "true"),
        check("b", 1, "true"),
        check("c", 2, "true"),
    ];
    let edges = vec![
        edge("e-ab", "a", "b", GraphEdgeCondition::Pass),
        edge("e-ac", "a", "c", GraphEdgeCondition::Fail),
    ];
    (nodes, edges)
}

/// The `settled_step` origin a resume would replay, if any.
fn settled_from(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    ensembles: &[EnsembleDetails],
    runs: &[GraphNodeRun],
) -> Option<String> {
    super::super::settled_resume::settled_resume_step(nodes, edges, ensembles, runs)
        .map(|settled| settled.from_node_id)
}

/// Resolve a resumed (or not) start over `runs` for an interrupted spec.
fn resolve(
    db: &Database,
    spec_id: &str,
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    ensembles: &[EnsembleDetails],
    runs: &[GraphNodeRun],
    is_resume: bool,
) -> super::super::approval::SpecStartResolution {
    let mut spec = db.get_graph_spec(spec_id).unwrap().unwrap();
    spec.status = GraphSpecStatus::Interrupted;
    super::super::approval::resolve_spec_start_with_approval(
        nodes, edges, &spec, runs, ensembles, is_resume, None,
    )
    .unwrap()
}

/// A `Pass` with a pass edge: the resume replays it, and the next node is
/// the one its verdict selects, not the passed node again.
#[test]
fn plain_pass_resumes_along_its_pass_edge() {
    let (nodes, edges) = plain_graph();
    let runs = vec![run("r-a", "a", GraphRunStatus::Pass, 0)];
    assert_eq!(
        settled_from(&nodes, &edges, &[], &runs).as_deref(),
        Some("a")
    );
    let next = super::super::routing::select_next_step(&edges, &[], "a", GraphRunStatus::Pass)
        .unwrap()
        .expect("the pass edge selects a successor");
    assert_eq!(next.cursor, SpecCursor::Node("b".to_string()));
}

/// An ensemble settles through its join: a `Pass` join row is the settled
/// step, while a member row after it means the ensemble never settled and
/// the resume reruns it at the ensemble cursor.
#[test]
fn ensemble_join_pass_settles_but_a_member_row_reruns() {
    let (_dir, db, _engine, _graph_id, spec_id) = graph_fixture().unwrap();
    let nodes = vec![agent("m1", 0), agent("join", 1), check("next", 2, "true")];
    let edges = vec![edge("e-join", "join", "next", GraphEdgeCondition::Pass)];
    let ensembles = vec![rigor_ensemble()];

    let joined = vec![
        run("r-m1", "m1", GraphRunStatus::Pass, 0),
        run("r-join", "join", GraphRunStatus::Pass, 1),
    ];
    assert_eq!(
        settled_from(&nodes, &edges, &ensembles, &joined).as_deref(),
        Some("join")
    );

    let member_last = vec![
        run("r-join", "join", GraphRunStatus::Pass, 0),
        run("r-m1", "m1", GraphRunStatus::Pass, 1),
    ];
    assert_eq!(settled_from(&nodes, &edges, &ensembles, &member_last), None);
    let start = resolve(
        &db,
        &spec_id,
        &nodes,
        &edges,
        &ensembles,
        &member_last,
        true,
    );
    assert!(start.settled_step.is_none());
    assert_eq!(start.cursor, SpecCursor::Ensemble("rigor".to_string()));
}

/// A `Fail` with a fail edge routes to the fail target.
#[test]
fn failed_node_with_fail_edge_resumes_at_fail_target() {
    let (nodes, edges) = plain_graph();
    let runs = vec![run("r-a", "a", GraphRunStatus::Fail, 0)];
    assert_eq!(
        settled_from(&nodes, &edges, &[], &runs).as_deref(),
        Some("a")
    );
    let next = super::super::routing::select_next_step(&edges, &[], "a", GraphRunStatus::Fail)
        .unwrap()
        .expect("the fail edge selects a target");
    assert_eq!(next.cursor, SpecCursor::Node("c".to_string()));
}

/// A `Fail` without any fail edge still settles, so the replay fails the
/// spec rather than running anything again.
#[test]
fn failed_node_without_fail_edge_settles_to_terminal() {
    let nodes = vec![check("a", 0, "true"), check("b", 1, "true")];
    let edges = vec![edge("e-ab", "a", "b", GraphEdgeCondition::Pass)];
    let runs = vec![run("r-a", "a", GraphRunStatus::Fail, 0)];
    assert_eq!(
        settled_from(&nodes, &edges, &[], &runs).as_deref(),
        Some("a")
    );
    assert!(
        super::super::routing::select_next_step(&edges, &[], "a", GraphRunStatus::Fail)
            .unwrap()
            .is_none()
    );
}

/// An interrupted last row is not settled: the resume reruns that node.
#[test]
fn interrupted_last_node_reruns_at_its_cursor() {
    let (_dir, db, _engine, _graph_id, spec_id) = graph_fixture().unwrap();
    let (nodes, edges) = plain_graph();
    let runs = vec![
        run("r-a", "a", GraphRunStatus::Pass, 0),
        run("r-b", "b", GraphRunStatus::Interrupted, 1),
    ];
    assert_eq!(settled_from(&nodes, &edges, &[], &runs), None);
    let start = resolve(&db, &spec_id, &nodes, &edges, &[], &runs, true);
    assert!(start.settled_step.is_none());
    assert_eq!(start.cursor, SpecCursor::Node("b".to_string()));
}

/// A run the daemon cut short (reconciled to `Fail` with the `interrupted`
/// marker) never settled a verdict: the resume reruns it, it is not replayed.
#[test]
fn out_of_band_interrupted_fail_reruns_at_its_cursor() {
    let (_dir, db, _engine, _graph_id, spec_id) = graph_fixture().unwrap();
    let (nodes, edges) = plain_graph();
    let mut cut_short = run("r-a", "a", GraphRunStatus::Fail, 0);
    cut_short.output = Some(serde_json::json!({
        "interrupted": true,
        "reason": "daemon restarted while this node was running"
    }));
    let runs = vec![cut_short];
    assert_eq!(settled_from(&nodes, &edges, &[], &runs), None);
    let start = resolve(&db, &spec_id, &nodes, &edges, &[], &runs, true);
    assert!(start.settled_step.is_none());
    assert_eq!(start.cursor, SpecCursor::Node("a".to_string()));
}

/// A non-resume start (`loop_run`) ignores the history and starts at the
/// entry node, even when the last row passed.
#[test]
fn non_resume_start_ignores_settled_history() {
    let (_dir, db, _engine, _graph_id, spec_id) = graph_fixture().unwrap();
    let (nodes, edges) = plain_graph();
    let runs = vec![run("r-b", "b", GraphRunStatus::Pass, 0)];
    let start = resolve(&db, &spec_id, &nodes, &edges, &[], &runs, false);
    assert!(start.settled_step.is_none());
    assert_eq!(start.cursor, SpecCursor::Node("a".to_string()));
}

/// A resumed `Pass` replays on the real dispatch: the passed node's marker
/// keeps its single line, and the next node runs exactly once.
#[tokio::test]
async fn dispatch_resume_does_not_rerun_a_passed_node() {
    let (dir, db, engine, _notifications, graph_id, _spec_id) = graph_fixture_with_mock().unwrap();
    let marker_a = dir.path().join("a.marker");
    let marker_b = dir.path().join("b.marker");
    fs::write(&marker_a, "A\n").unwrap();
    db.insert_graph_node(&check(
        "node-a",
        1,
        &format!("printf 'A\\n' >> {}", marker_a.display()),
    ))
    .unwrap();
    db.insert_graph_node(&check(
        "node-b",
        2,
        &format!("printf 'B\\n' >> {}", marker_b.display()),
    ))
    .unwrap();
    db.insert_graph_edge(&edge(
        "edge-ab",
        "node-a",
        "node-b",
        GraphEdgeCondition::Pass,
    ))
    .unwrap();
    db.insert_graph_run(&run("run-a", "node-a", GraphRunStatus::Pass, 0))
        .unwrap();
    db.update_graph_spec_status(SPEC_ID, GraphSpecStatus::Interrupted, None, None)
        .unwrap();
    db.update_graph_status(&graph_id, GraphStatus::Paused, None, None)
        .unwrap();

    engine
        .run_graph_dispatch(graph_id.clone(), None, None, DispatchMode::resume(), None)
        .await
        .unwrap();

    assert_eq!(fs::read_to_string(&marker_a).unwrap(), "A\n");
    assert_eq!(fs::read_to_string(&marker_b).unwrap(), "B\n");
}
