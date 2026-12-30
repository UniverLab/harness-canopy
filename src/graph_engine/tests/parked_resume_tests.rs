//! Resume of a decided parked item along its approval edge at the next item
//! boundary (`graph_engine::parked_resume`). The idea graph has the
//! `social-assembly` shape: Start, Assembler, Reviewer (appends one line to a
//! counter file), an approval node, a Finish check on `pass` and a Fix check
//! on `fail`. Every node writes a marker file, so a test can tell which node
//! ran and how often.
use super::super::*;
use super::fixtures_a::*;
use crate::db::graphs::ParkedFinish;
use crate::domain::graphs::{ApprovalMode, GraphIdea, GraphIdeaStatus};

struct Markers {
    reviews: std::path::PathBuf,
    finish: std::path::PathBuf,
    fix: std::path::PathBuf,
}

fn markers(dir: &std::path::Path) -> Markers {
    Markers {
        reviews: dir.join("reviews.txt"),
        finish: dir.join("finish.txt"),
        fix: dir.join("fix.txt"),
    }
}

fn line_count(path: &std::path::Path) -> usize {
    std::fs::read_to_string(path)
        .map(|text| text.lines().count())
        .unwrap_or(0)
}

fn social_graph_node(
    graph_id: &str,
    tag: &str,
    id: &str,
    name: &str,
    kind: GraphNodeKind,
    position: i64,
    config: serde_json::Value,
) -> GraphNode {
    GraphNode {
        id: format!("{tag}-{id}"),
        spec_id: None,
        graph_id: Some(graph_id.to_string()),
        name: name.to_string(),
        kind,
        config,
        position,
        created_at: chrono::Utc::now(),
    }
}

fn check_config(command: &str) -> serde_json::Value {
    serde_json::json!({ "command": command, "success_condition": "exit_code_0" })
}

fn social_edge(
    graph_id: &str,
    tag: &str,
    n: usize,
    from: &str,
    to: &str,
    condition: GraphEdgeCondition,
) -> GraphEdge {
    GraphEdge {
        id: format!("{tag}-edge-{n}"),
        spec_id: None,
        graph_id: Some(graph_id.to_string()),
        from_node: format!("{tag}-{from}"),
        to_node: format!("{tag}-{to}"),
        condition,
    }
}

/// Variations of the social-assembly idea graph.
#[derive(Clone)]
struct Shape {
    mode: ApprovalMode,
    pass_edge: bool,
    fail_edge: bool,
    /// The fail edge leads to a second approval node instead of `Fix`.
    recheck_on_fail: bool,
    /// The Assembler appends a line to this file and sleeps, so a test can
    /// decide an item while the next one is still running.
    slow_assembler: Option<std::path::PathBuf>,
}

impl Shape {
    fn queue() -> Self {
        Self {
            mode: ApprovalMode::Queue,
            pass_edge: true,
            fail_edge: true,
            recheck_on_fail: false,
            slow_assembler: None,
        }
    }
}

/// A queue-mode idea graph with the social-assembly shape.
fn social_graph(db: &Database, dir: &std::path::Path, tag: &str) -> (String, Markers) {
    social_graph_shaped(db, dir, tag, &Shape::queue())
}

fn social_graph_shaped(
    db: &Database,
    dir: &std::path::Path,
    tag: &str,
    shape: &Shape,
) -> (String, Markers) {
    let markers = markers(dir);
    let graph_id = format!("parked-{tag}");
    db.insert_graph(&Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode: shape.mode,
        infra_node_id: None,
        require_spec_type: false,
        spec_review_mode: Default::default(),
        id: graph_id.clone(),
        name: format!("Social graph {tag}"),
        description: None,
        workdir: dir.to_string_lossy().to_string(),
        status: GraphStatus::Draft,
        trigger: None,
        created_at: chrono::Utc::now(),
        started_at: None,
        completed_at: None,
        autorun_at: None,
        auto_continue_at: None,
        auto_continue_action: None,
        active_run_queue_id: None,
        hooks: std::collections::BTreeMap::new(),
        enabled: true,
        enable_at: None,
        expires_at: None,
    })
    .unwrap();
    let node = |id, name, kind, position, config| {
        social_graph_node(&graph_id, tag, id, name, kind, position, config)
    };
    let assembler_command = match &shape.slow_assembler {
        Some(path) => format!("echo assembled >> '{}'; sleep 1", path.display()),
        None => "echo assembled".to_string(),
    };
    let mut nodes = vec![
        node(
            "start",
            "Start",
            GraphNodeKind::Check,
            0,
            check_config("true"),
        ),
        node(
            "assembler",
            "Assembler",
            GraphNodeKind::Check,
            1,
            check_config(&assembler_command),
        ),
        node(
            "reviewer",
            "Reviewer",
            GraphNodeKind::Check,
            2,
            check_config(&format!("echo review >> '{}'", markers.reviews.display())),
        ),
        node(
            "review",
            "Review",
            GraphNodeKind::Approval,
            3,
            serde_json::json!({ "prompt_template": "Review the idea." }),
        ),
        node(
            "finish",
            "Finish",
            GraphNodeKind::Check,
            4,
            check_config(&format!("echo finished >> '{}'", markers.finish.display())),
        ),
        node(
            "fix",
            "Fix",
            GraphNodeKind::Check,
            5,
            check_config(&format!("echo fixed >> '{}'", markers.fix.display())),
        ),
    ];
    if shape.recheck_on_fail {
        nodes.push(node(
            "recheck",
            "Recheck",
            GraphNodeKind::Approval,
            6,
            serde_json::json!({ "prompt_template": "Recheck the idea." }),
        ));
    }
    // A node without an incoming edge would be a second entry node.
    let fix_used = shape.fail_edge && !shape.recheck_on_fail;
    nodes.retain(|node| match node.name.as_str() {
        "Finish" => shape.pass_edge,
        "Fix" => fix_used,
        _ => true,
    });
    for node in &nodes {
        db.insert_graph_node(node).unwrap();
    }
    let mut edges = vec![
        ("start", "assembler", GraphEdgeCondition::Always),
        ("assembler", "reviewer", GraphEdgeCondition::Always),
        ("reviewer", "review", GraphEdgeCondition::Always),
    ];
    if shape.pass_edge {
        edges.push(("review", "finish", GraphEdgeCondition::Pass));
    }
    if shape.fail_edge {
        let target = if shape.recheck_on_fail {
            "recheck"
        } else {
            "fix"
        };
        edges.push(("review", target, GraphEdgeCondition::Fail));
    }
    for (n, (from, to, condition)) in edges.into_iter().enumerate() {
        db.insert_graph_edge(&social_edge(&graph_id, tag, n, from, to, condition))
            .unwrap();
    }
    (graph_id, markers)
}

async fn dispatch(engine: &GraphEngine, graph_id: &str, mode: DispatchMode) {
    engine
        .run_graph_dispatch(graph_id.to_string(), None, None, mode, None)
        .await
        .unwrap();
}

/// Pending approval run ids of the graph, oldest requested first.
fn pending_runs(db: &Database, graph_id: &str) -> Vec<String> {
    db.list_approvals(Some(graph_id), "pending", 10)
        .unwrap()
        .into_iter()
        .map(|item| item.approval_id)
        .collect()
}

/// Settles a run. Each decision waits a few milliseconds so that the
/// `completed_at` order of two decisions is never a clock tie.
fn decide(db: &Database, run_id: &str, approved: bool) {
    std::thread::sleep(std::time::Duration::from_millis(25));
    db.settle_approval_run(run_id, approved, None, chrono::Utc::now())
        .unwrap();
}

fn idea_named(db: &Database, graph_id: &str, text: &str) -> GraphIdea {
    db.list_graph_ideas(graph_id, None)
        .unwrap()
        .into_iter()
        .find(|idea| idea.idea == text)
        .unwrap()
}

fn graph_status(db: &Database, graph_id: &str) -> GraphStatus {
    db.get_graph(graph_id).unwrap().unwrap().status
}

#[tokio::test]
async fn approving_the_first_parked_idea_resumes_it_along_pass_and_finishes_it() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let (graph_id, markers) = social_graph(&db, dir.path(), "approve-first");
    db.insert_graph_idea(&graph_id, "first idea", None).unwrap();
    db.insert_graph_idea(&graph_id, "second idea", None)
        .unwrap();
    dispatch(&engine, &graph_id, DispatchMode::fresh()).await;
    assert_eq!(graph_status(&db, &graph_id), GraphStatus::AwaitingApproval);

    let first = pending_runs(&db, &graph_id)[0].clone();
    decide(&db, &first, true);
    assert_eq!(graph_status(&db, &graph_id), GraphStatus::Paused);
    dispatch(&engine, &graph_id, DispatchMode::resume()).await;

    assert_eq!(
        idea_named(&db, &graph_id, "first idea").status,
        GraphIdeaStatus::Completed
    );
    assert_eq!(
        idea_named(&db, &graph_id, "second idea").status,
        GraphIdeaStatus::Parked
    );
    let notes = db
        .list_graph_events(&graph_id, None, None, Some(&["note".to_string()]), 10)
        .unwrap();
    assert!(
        notes
            .iter()
            .any(|event| event.message == "approval resumed: Review (first idea) after approved"),
        "resume note written: {notes:?}"
    );
    assert_eq!(line_count(&markers.finish), 1, "Finish ran once");
    assert_eq!(
        line_count(&markers.reviews),
        2,
        "Reviewer ran once per idea, never again for the resumed one"
    );
    assert_eq!(graph_status(&db, &graph_id), GraphStatus::AwaitingApproval);
}

#[tokio::test]
async fn rejecting_a_parked_idea_runs_fix_and_not_finish() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let (graph_id, markers) = social_graph(&db, dir.path(), "reject-one");
    db.insert_graph_idea(&graph_id, "only idea", None).unwrap();
    dispatch(&engine, &graph_id, DispatchMode::fresh()).await;

    let run = pending_runs(&db, &graph_id)[0].clone();
    decide(&db, &run, false);
    dispatch(&engine, &graph_id, DispatchMode::resume()).await;

    assert_eq!(line_count(&markers.fix), 1, "Fix ran on the fail edge");
    assert_eq!(line_count(&markers.finish), 0, "Finish did not run");
    assert_eq!(
        line_count(&markers.reviews),
        1,
        "Reviewer did not run again"
    );
}

#[tokio::test]
async fn deciding_the_only_parked_idea_resumes_an_awaiting_graph_to_completion() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let (graph_id, markers) = social_graph(&db, dir.path(), "only-one");
    db.insert_graph_idea(&graph_id, "lonely idea", None)
        .unwrap();
    dispatch(&engine, &graph_id, DispatchMode::fresh()).await;
    assert_eq!(graph_status(&db, &graph_id), GraphStatus::AwaitingApproval);

    let run = pending_runs(&db, &graph_id)[0].clone();
    decide(&db, &run, true);
    assert_eq!(graph_status(&db, &graph_id), GraphStatus::Paused);
    dispatch(&engine, &graph_id, DispatchMode::resume()).await;

    assert_eq!(graph_status(&db, &graph_id), GraphStatus::Completed);
    assert_eq!(
        idea_named(&db, &graph_id, "lonely idea").status,
        GraphIdeaStatus::Completed
    );
    assert_eq!(line_count(&markers.finish), 1, "Finish ran exactly once");
    assert_eq!(
        line_count(&markers.reviews),
        1,
        "no node before the gate re-ran"
    );
}

#[tokio::test]
async fn finish_transaction_resumes_when_decided_and_holds_otherwise() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let (graph_id, _markers) = social_graph(&db, dir.path(), "finish-tx");
    db.insert_graph_idea(&graph_id, "first idea", None).unwrap();
    db.insert_graph_idea(&graph_id, "second idea", None)
        .unwrap();
    dispatch(&engine, &graph_id, DispatchMode::fresh()).await;

    assert_eq!(
        db.finish_dispatch_with_parked(&graph_id).unwrap(),
        ParkedFinish::AwaitingApproval
    );
    assert_eq!(graph_status(&db, &graph_id), GraphStatus::AwaitingApproval);

    let run = pending_runs(&db, &graph_id)[0].clone();
    decide(&db, &run, true);
    assert_eq!(
        db.finish_dispatch_with_parked(&graph_id).unwrap(),
        ParkedFinish::Resumable
    );
    assert_eq!(
        graph_status(&db, &graph_id),
        GraphStatus::Paused,
        "a Resumable finish leaves the status untouched"
    );
    assert_eq!(
        db.next_resumable_parked_item(&graph_id)
            .unwrap()
            .map(|item| item.approved),
        Some(true)
    );
}

fn wait_for_lines(path: &std::path::Path, lines: usize) {
    for _ in 0..600 {
        if line_count(path) >= lines {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("{} never reached {lines} lines", path.display());
}

#[tokio::test]
async fn decisions_resume_in_completed_at_order() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let (graph_id, markers) = social_graph(&db, dir.path(), "order");
    db.insert_graph_idea(&graph_id, "first idea", None).unwrap();
    db.insert_graph_idea(&graph_id, "second idea", None)
        .unwrap();
    dispatch(&engine, &graph_id, DispatchMode::fresh()).await;

    let runs = pending_runs(&db, &graph_id);
    decide(&db, &runs[1], true);
    decide(&db, &runs[0], true);
    dispatch(&engine, &graph_id, DispatchMode::resume()).await;

    let first = idea_named(&db, &graph_id, "first idea");
    let second = idea_named(&db, &graph_id, "second idea");
    assert_eq!(first.status, GraphIdeaStatus::Completed);
    assert_eq!(second.status, GraphIdeaStatus::Completed);
    assert!(
        second.completed_at.unwrap() <= first.completed_at.unwrap(),
        "the item decided first resumes and completes first"
    );
    assert_eq!(line_count(&markers.finish), 2);
    assert_eq!(line_count(&markers.reviews), 2);
}

#[tokio::test]
async fn decision_during_a_running_item_applies_before_the_next_pending_item() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let assembler = dir.path().join("assembler.txt");
    let shape = Shape {
        slow_assembler: Some(assembler.clone()),
        ..Shape::queue()
    };
    let (graph_id, markers) = social_graph_shaped(&db, dir.path(), "running", &shape);
    for idea in ["first idea", "second idea", "third idea"] {
        db.insert_graph_idea(&graph_id, idea, None).unwrap();
    }
    let decider = {
        let db = Arc::clone(&db);
        let graph_id = graph_id.clone();
        let assembler = assembler.clone();
        std::thread::spawn(move || {
            // The second idea is inside its slow Assembler: the graph is running.
            wait_for_lines(&assembler, 2);
            let run = pending_runs(&db, &graph_id)[0].clone();
            decide(&db, &run, true);
        })
    };
    dispatch(&engine, &graph_id, DispatchMode::fresh()).await;
    decider.join().unwrap();

    let first = idea_named(&db, &graph_id, "first idea");
    let third = idea_named(&db, &graph_id, "third idea");
    assert_eq!(first.status, GraphIdeaStatus::Completed);
    assert_eq!(
        idea_named(&db, &graph_id, "second idea").status,
        GraphIdeaStatus::Parked
    );
    assert!(
        third.started_at.unwrap() >= first.completed_at.unwrap(),
        "the decided item resumes and completes before the third idea starts"
    );
    assert_eq!(line_count(&markers.finish), 1);
    assert_eq!(line_count(&markers.reviews), 3);
}

#[tokio::test]
async fn decided_item_of_a_failed_graph_waits_for_continue_then_resumes_first() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let (graph_id, markers) = social_graph(&db, dir.path(), "failed-graph");
    db.insert_graph_idea(&graph_id, "first idea", None).unwrap();
    db.insert_graph_idea(&graph_id, "second idea", None)
        .unwrap();
    dispatch(&engine, &graph_id, DispatchMode::fresh()).await;
    db.update_graph_status(
        &graph_id,
        GraphStatus::Failed,
        None,
        Some(chrono::Utc::now()),
    )
    .unwrap();

    let run = pending_runs(&db, &graph_id)[0].clone();
    decide(&db, &run, true);
    assert_eq!(graph_status(&db, &graph_id), GraphStatus::Failed);
    assert_eq!(
        idea_named(&db, &graph_id, "first idea").status,
        GraphIdeaStatus::Parked,
        "the verdict is recorded, nothing starts"
    );
    assert_eq!(line_count(&markers.finish), 0);

    db.insert_graph_idea(&graph_id, "third idea", None).unwrap();
    // What `graph_control continue` does before its dispatch.
    db.update_graph_status(&graph_id, GraphStatus::Paused, None, None)
        .unwrap();
    dispatch(&engine, &graph_id, DispatchMode::resume()).await;

    let first = idea_named(&db, &graph_id, "first idea");
    let third = idea_named(&db, &graph_id, "third idea");
    assert_eq!(first.status, GraphIdeaStatus::Completed);
    assert!(
        third.started_at.unwrap() >= first.completed_at.unwrap(),
        "the decided item resumes before the pending one"
    );
    assert_eq!(line_count(&markers.finish), 1);
}

#[tokio::test]
async fn gate_mode_graph_keeps_the_classic_gate() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let shape = Shape {
        mode: ApprovalMode::Gate,
        ..Shape::queue()
    };
    let (graph_id, markers) = social_graph_shaped(&db, dir.path(), "gate", &shape);
    db.insert_graph_idea(&graph_id, "gated idea", None).unwrap();
    dispatch(&engine, &graph_id, DispatchMode::fresh()).await;
    assert_eq!(graph_status(&db, &graph_id), GraphStatus::AwaitingApproval);

    let run = pending_runs(&db, &graph_id)[0].clone();
    decide(&db, &run, true);
    assert_eq!(graph_status(&db, &graph_id), GraphStatus::Paused);
    dispatch(&engine, &graph_id, DispatchMode::resume()).await;

    assert_eq!(graph_status(&db, &graph_id), GraphStatus::Completed);
    assert_eq!(
        idea_named(&db, &graph_id, "gated idea").status,
        GraphIdeaStatus::Completed
    );
    assert_eq!(line_count(&markers.finish), 1);
    assert_eq!(line_count(&markers.reviews), 1);
}

#[tokio::test]
async fn approve_without_pass_edge_completes_and_reject_without_fail_edge_fails() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let shape = Shape {
        pass_edge: false,
        fail_edge: false,
        ..Shape::queue()
    };
    let (graph_id, markers) = social_graph_shaped(&db, dir.path(), "terminal", &shape);
    db.insert_graph_idea(&graph_id, "approved idea", None)
        .unwrap();
    db.insert_graph_idea(&graph_id, "rejected idea", None)
        .unwrap();
    dispatch(&engine, &graph_id, DispatchMode::fresh()).await;

    // One decision at a time, each resumed before the next: the terminal
    // edge behaviour is what is under test here, not the order of two items.
    let runs = pending_runs(&db, &graph_id);
    decide(&db, &runs[0], true);
    dispatch(&engine, &graph_id, DispatchMode::resume()).await;
    decide(&db, &pending_runs(&db, &graph_id)[0], false);
    dispatch(&engine, &graph_id, DispatchMode::resume()).await;

    let approved = idea_named(&db, &graph_id, "approved idea");
    let rejected = idea_named(&db, &graph_id, "rejected idea");
    assert_eq!(approved.status, GraphIdeaStatus::Completed);
    assert_eq!(rejected.status, GraphIdeaStatus::Failed);
    assert!(
        rejected
            .error
            .as_deref()
            .is_some_and(|error| error.contains("Approval 'Review' rejected")),
        "the terminal summary names the node: {:?}",
        rejected.error
    );
    assert_eq!(line_count(&markers.finish), 0);
    assert_eq!(line_count(&markers.fix), 0);
}

#[tokio::test]
async fn resumed_item_whose_fail_edge_reaches_an_approval_node_parks_again() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let shape = Shape {
        recheck_on_fail: true,
        ..Shape::queue()
    };
    let (graph_id, markers) = social_graph_shaped(&db, dir.path(), "recheck", &shape);
    db.insert_graph_idea(&graph_id, "looping idea", None)
        .unwrap();
    dispatch(&engine, &graph_id, DispatchMode::fresh()).await;

    let first_run = pending_runs(&db, &graph_id)[0].clone();
    decide(&db, &first_run, false);
    dispatch(&engine, &graph_id, DispatchMode::resume()).await;

    let again = pending_runs(&db, &graph_id);
    assert_eq!(again.len(), 1, "the Recheck node parks the item again");
    assert_ne!(
        again[0], first_run,
        "a new waiting run, not the decided one"
    );
    assert_eq!(
        idea_named(&db, &graph_id, "looping idea").status,
        GraphIdeaStatus::Parked
    );
    assert_eq!(graph_status(&db, &graph_id), GraphStatus::AwaitingApproval);
    assert_eq!(line_count(&markers.fix), 0, "Fix is not on the taken edge");
    assert_eq!(line_count(&markers.reviews), 1, "Reviewer never re-ran");
}

#[tokio::test]
async fn decision_recorded_while_daemon_was_down_is_resumed_by_recovery() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let (graph_id, markers) = social_graph(&db, dir.path(), "recovery");
    db.insert_graph_idea(&graph_id, "lonely idea", None)
        .unwrap();
    dispatch(&engine, &graph_id, DispatchMode::fresh()).await;

    let run = pending_runs(&db, &graph_id)[0].clone();
    decide(&db, &run, true);
    // The daemon died before resume_background ran: the graph still reads awaiting.
    db.update_graph_status(&graph_id, GraphStatus::AwaitingApproval, None, None)
        .unwrap();
    db.reconcile_orphaned_graphs(dir.path(), 0).unwrap();
    assert_eq!(graph_status(&db, &graph_id), GraphStatus::Paused);

    dispatch(&engine, &graph_id, DispatchMode::resume()).await;
    assert_eq!(graph_status(&db, &graph_id), GraphStatus::Completed);
    assert_eq!(
        idea_named(&db, &graph_id, "lonely idea").status,
        GraphIdeaStatus::Completed
    );
    assert_eq!(line_count(&markers.finish), 1);
    assert_eq!(line_count(&markers.reviews), 1);
}

/// Bound-spec variant (case j): the social-assembly nodes hang off each spec.
fn bound_nodes(spec_id: &str, markers: &Markers) -> Vec<GraphNode> {
    let node =
        |name: &str, kind: GraphNodeKind, position: i64, config: serde_json::Value| GraphNode {
            id: format!("{spec_id}-{}", name.to_lowercase()),
            spec_id: Some(spec_id.to_string()),
            graph_id: None,
            name: name.to_string(),
            kind,
            config,
            position,
            created_at: chrono::Utc::now(),
        };
    vec![
        node("Start", GraphNodeKind::Check, 0, check_config("true")),
        node(
            "Assembler",
            GraphNodeKind::Check,
            1,
            check_config("echo assembled"),
        ),
        node(
            "Reviewer",
            GraphNodeKind::Check,
            2,
            check_config(&format!("echo review >> '{}'", markers.reviews.display())),
        ),
        node(
            "Review",
            GraphNodeKind::Approval,
            3,
            serde_json::json!({ "prompt_template": "Review the spec." }),
        ),
        node(
            "Finish",
            GraphNodeKind::Check,
            4,
            check_config(&format!("echo finished >> '{}'", markers.finish.display())),
        ),
        node(
            "Fix",
            GraphNodeKind::Check,
            5,
            check_config(&format!("echo fixed >> '{}'", markers.fix.display())),
        ),
    ]
}

fn bound_edges(spec_id: &str) -> Vec<GraphEdge> {
    let edge = |n: usize, from: &str, to: &str, condition: GraphEdgeCondition| GraphEdge {
        id: format!("{spec_id}-edge-{n}"),
        spec_id: Some(spec_id.to_string()),
        graph_id: None,
        from_node: format!("{spec_id}-{from}"),
        to_node: format!("{spec_id}-{to}"),
        condition,
    };
    vec![
        edge(0, "start", "assembler", GraphEdgeCondition::Always),
        edge(1, "assembler", "reviewer", GraphEdgeCondition::Always),
        edge(2, "reviewer", "review", GraphEdgeCondition::Always),
        edge(3, "review", "finish", GraphEdgeCondition::Pass),
        edge(4, "review", "fix", GraphEdgeCondition::Fail),
    ]
}

/// A queue-mode graph holding two bound specs; `template` is copied for each.
fn bound_queue_graph(
    db: &Database,
    dir: &std::path::Path,
    template: &str,
    tag: &str,
) -> (String, Markers) {
    let markers = markers(dir);
    let graph_id = format!("parked-{tag}");
    db.insert_graph(&Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode: ApprovalMode::Queue,
        infra_node_id: None,
        require_spec_type: false,
        spec_review_mode: Default::default(),
        id: graph_id.clone(),
        name: format!("Bound graph {tag}"),
        description: None,
        workdir: dir.to_string_lossy().to_string(),
        status: GraphStatus::Draft,
        trigger: None,
        created_at: chrono::Utc::now(),
        started_at: None,
        completed_at: None,
        autorun_at: None,
        auto_continue_at: None,
        auto_continue_action: None,
        active_run_queue_id: None,
        hooks: std::collections::BTreeMap::new(),
        enabled: true,
        enable_at: None,
        expires_at: None,
    })
    .unwrap();
    for (position, name) in [(1, "bound-one"), (2, "bound-two")] {
        let mut spec = db.get_graph_spec(template).unwrap().unwrap();
        spec.id = format!("{tag}-{name}");
        spec.graph_id = Some(graph_id.clone());
        spec.name = name.to_string();
        spec.position = position;
        spec.status = GraphSpecStatus::Pending;
        db.insert_graph_spec(&spec).unwrap();
        for node in bound_nodes(&spec.id, &markers) {
            db.insert_graph_node(&node).unwrap();
        }
        for edge in bound_edges(&spec.id) {
            db.insert_graph_edge(&edge).unwrap();
        }
    }
    (graph_id, markers)
}

fn spec_state(db: &Database, spec_id: &str) -> GraphSpecStatus {
    db.get_graph_spec(spec_id).unwrap().unwrap().status
}

#[tokio::test]
async fn bound_spec_approved_while_parked_resumes_along_pass_and_finishes() {
    let (dir, db, engine, _wf, template) = graph_fixture().unwrap();
    let (graph_id, markers) = bound_queue_graph(&db, dir.path(), &template, "bound");
    dispatch(&engine, &graph_id, DispatchMode::fresh()).await;
    assert_eq!(graph_status(&db, &graph_id), GraphStatus::AwaitingApproval);

    let first = pending_runs(&db, &graph_id)[0].clone();
    decide(&db, &first, true);
    assert_eq!(graph_status(&db, &graph_id), GraphStatus::Paused);
    dispatch(&engine, &graph_id, DispatchMode::resume()).await;

    assert_eq!(
        spec_state(&db, "bound-bound-one"),
        GraphSpecStatus::Completed
    );
    assert_eq!(spec_state(&db, "bound-bound-two"), GraphSpecStatus::Parked);
    assert_eq!(line_count(&markers.finish), 1, "Finish ran once");
    assert_eq!(
        line_count(&markers.reviews),
        2,
        "Reviewer ran once per spec, never again for the resumed one"
    );
    assert_eq!(graph_status(&db, &graph_id), GraphStatus::AwaitingApproval);
}
