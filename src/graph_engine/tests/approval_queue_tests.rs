//! `approval_mode = queue`: an idea that reaches an `approval` node is
//! parked and the graph takes its next idea; once nothing is pending the
//! graph waits at `awaiting_approval` with the parked items instead of
//! completing. A tracked-file change in the working tree falls back to
//! the classic gate, which holds the graph on the first idea.
use super::super::*;
use super::fixtures_a::*;
use crate::daemon::handler_run_exec::find_in_flight_run;
use crate::domain::graphs::{
    ApprovalMode, GraphIdea, GraphIdeaStatus, GraphResetOutcome, GraphRunStatus, GraphSpec,
    GraphSpecStatus, SpecReviewState,
};

fn queue_graph(db: &Database, workdir: &str, tag: &str) -> String {
    graph_with_mode(db, workdir, tag, ApprovalMode::Queue)
}

fn graph_with_mode(db: &Database, workdir: &str, tag: &str, approval_mode: ApprovalMode) -> String {
    let graph_id = format!("queue-graph-{tag}");
    db.insert_graph(&Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode,
        infra_node_id: None,
        require_spec_type: false,
        spec_review_mode: Default::default(),
        id: graph_id.clone(),
        name: format!("Queue graph {tag}"),
        description: None,
        workdir: workdir.to_string(),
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
    db.insert_graph_node(&GraphNode {
        id: format!("review-{tag}"),
        spec_id: None,
        graph_id: Some(graph_id.clone()),
        name: "Review".to_string(),
        kind: GraphNodeKind::Approval,
        config: serde_json::json!({ "prompt_template": "Review the idea." }),
        position: 1,
        created_at: chrono::Utc::now(),
    })
    .unwrap();
    graph_id
}

async fn dispatch_fresh(engine: &GraphEngine, graph_id: &str) {
    engine
        .run_graph_dispatch(
            graph_id.to_string(),
            None,
            None,
            DispatchMode::fresh(),
            None,
        )
        .await
        .unwrap();
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}

/// A git repo with one committed tracked file, so `git status` is meaningful.
fn git_workdir(dir: &std::path::Path) {
    git(dir, &["init", "-q"]);
    std::fs::write(dir.join("tracked.txt"), "one\n").unwrap();
    git(dir, &["add", "tracked.txt"]);
    git(dir, &["commit", "-q", "-m", "seed"]);
}

#[tokio::test]
async fn queue_mode_parks_each_idea_and_holds_the_graph_at_awaiting_approval() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let workdir = dir.path().to_string_lossy().to_string();
    let graph_id = queue_graph(&db, &workdir, "park-two");
    db.insert_graph_idea(&graph_id, "first idea", None).unwrap();
    db.insert_graph_idea(&graph_id, "second idea", None)
        .unwrap();

    dispatch_fresh(&engine, &graph_id).await;

    let graph = db.get_graph(&graph_id).unwrap().unwrap();
    assert_eq!(graph.status, GraphStatus::AwaitingApproval);
    assert_eq!(db.count_parked_items(&graph_id).unwrap(), 2);
    let ideas = ideas_of(&db, &graph_id);
    assert!(
        ideas
            .iter()
            .all(|idea| idea.status == GraphIdeaStatus::Parked),
        "both ideas parked: {ideas:?}"
    );
    let mut positions: Vec<i64> = db
        .list_graph_specs(&graph_id)
        .unwrap()
        .iter()
        .filter(|spec| spec.is_no_spec_placeholder())
        .map(|spec| spec.position)
        .collect();
    positions.sort_unstable();
    assert_eq!(positions, vec![0, 1], "second placeholder took position 1");
    let pending = db.list_approvals(Some(&graph_id), "pending", 10).unwrap();
    assert_eq!(
        pending.len(),
        2,
        "the approval tool lists both parked items as pending: {pending:?}"
    );
    let notes = db
        .list_graph_events(&graph_id, None, None, Some(&["note".to_string()]), 10)
        .unwrap();
    assert_eq!(
        notes
            .iter()
            .filter(|event| event.message.starts_with("approval parked: Review"))
            .count(),
        2,
        "one parked note per idea: {notes:?}"
    );
}

#[tokio::test]
async fn gate_mode_holds_the_graph_on_the_first_idea() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let workdir = dir.path().to_string_lossy().to_string();
    let graph_id = graph_with_mode(&db, &workdir, "gate-holds", ApprovalMode::Gate);
    db.insert_graph_idea(&graph_id, "first idea", None).unwrap();
    db.insert_graph_idea(&graph_id, "second idea", None)
        .unwrap();

    dispatch_fresh(&engine, &graph_id).await;

    assert_eq!(
        db.get_graph(&graph_id).unwrap().unwrap().status,
        GraphStatus::AwaitingApproval
    );
    assert_eq!(db.count_parked_items(&graph_id).unwrap(), 0);
    let mut statuses: Vec<GraphIdeaStatus> = ideas_of(&db, &graph_id)
        .into_iter()
        .map(|idea| idea.status)
        .collect();
    statuses.sort_by_key(|status| *status as u8);
    assert_eq!(
        statuses,
        vec![GraphIdeaStatus::Pending, GraphIdeaStatus::Running],
        "the first idea holds the graph; the second never starts"
    );
    assert_eq!(
        db.list_graph_runs_for_graph(&graph_id)
            .unwrap()
            .iter()
            .filter(|run| run.status == GraphRunStatus::Waiting)
            .count(),
        1,
        "only the first idea parks a waiting run"
    );
}

#[tokio::test]
async fn queue_mode_falls_back_to_the_classic_gate_on_a_dirty_tracked_tree() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let workdir = dir.path().to_string_lossy().to_string();
    git_workdir(dir.path());
    std::fs::write(dir.path().join("tracked.txt"), "two\n").unwrap();
    let graph_id = queue_graph(&db, &workdir, "dirty");
    db.insert_graph_idea(&graph_id, "only idea", None).unwrap();

    dispatch_fresh(&engine, &graph_id).await;

    assert_eq!(
        db.get_graph(&graph_id).unwrap().unwrap().status,
        GraphStatus::AwaitingApproval
    );
    assert_eq!(db.count_parked_items(&graph_id).unwrap(), 0);
    let notes = db
        .list_graph_events(&graph_id, None, None, Some(&["note".to_string()]), 10)
        .unwrap();
    assert!(
        notes.iter().any(|event| event.message
            == "approval gate: classic because the working tree has uncommitted changes to tracked files"),
        "fallback note written: {notes:?}"
    );
}

#[tokio::test]
async fn queue_mode_parks_when_only_untracked_files_exist() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let workdir = dir.path().to_string_lossy().to_string();
    git_workdir(dir.path());
    std::fs::write(dir.path().join("scratch.txt"), "untracked\n").unwrap();
    let graph_id = queue_graph(&db, &workdir, "untracked");
    db.insert_graph_idea(&graph_id, "only idea", None).unwrap();

    dispatch_fresh(&engine, &graph_id).await;

    assert_eq!(db.count_parked_items(&graph_id).unwrap(), 1);
    assert_eq!(
        db.get_graph(&graph_id).unwrap().unwrap().status,
        GraphStatus::AwaitingApproval
    );
}

fn ideas_of(db: &Database, graph_id: &str) -> Vec<GraphIdea> {
    db.list_graph_ideas(graph_id, None).unwrap()
}

#[tokio::test]
async fn reset_of_a_graph_with_parked_ideas_ends_them_and_their_waiting_runs() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let workdir = dir.path().to_string_lossy().to_string();
    let graph_id = queue_graph(&db, &workdir, "reset");
    db.insert_graph_idea(&graph_id, "first idea", None).unwrap();
    db.insert_graph_idea(&graph_id, "second idea", None)
        .unwrap();
    dispatch_fresh(&engine, &graph_id).await;
    assert_eq!(db.count_parked_items(&graph_id).unwrap(), 2);

    let outcome = db.reset_graph(&graph_id, None).unwrap();
    assert!(
        !matches!(outcome, GraphResetOutcome::InFlight { .. }),
        "parked waiting runs must not block a reset"
    );

    assert_eq!(db.count_parked_items(&graph_id).unwrap(), 0);
    let runs = db.list_graph_runs_for_graph(&graph_id).unwrap();
    assert!(
        runs.iter().all(|run| run.status != GraphRunStatus::Waiting),
        "no waiting run survives the reset: {runs:?}"
    );
    let ideas = ideas_of(&db, &graph_id);
    assert!(
        ideas
            .iter()
            .all(|idea| idea.status == GraphIdeaStatus::Skipped
                && idea.error.as_deref() == Some("ended by graph reset")),
        "parked ideas end as skipped: {ideas:?}"
    );
    assert!(
        db.list_graph_specs(&graph_id)
            .unwrap()
            .iter()
            .all(|spec| !spec.is_no_spec_placeholder() || spec.status != GraphSpecStatus::Parked),
        "parked placeholders are deleted"
    );
}

#[tokio::test]
async fn parked_items_survive_a_daemon_restart_without_running_again() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let workdir = dir.path().to_string_lossy().to_string();
    let graph_id = queue_graph(&db, &workdir, "restart");
    db.insert_graph_idea(&graph_id, "first idea", None).unwrap();
    db.insert_graph_idea(&graph_id, "second idea", None)
        .unwrap();
    dispatch_fresh(&engine, &graph_id).await;
    let runs_before = db.list_graph_runs_for_graph(&graph_id).unwrap().len();

    // A restart finds the graph still marked running, with no live process.
    db.update_graph_status(&graph_id, GraphStatus::Running, None, None)
        .unwrap();
    let data_dir = tempfile::tempdir().unwrap();
    db.reconcile_orphaned_graphs(data_dir.path(), 1).unwrap();

    assert_eq!(db.count_parked_items(&graph_id).unwrap(), 2);
    assert_eq!(
        db.get_graph(&graph_id).unwrap().unwrap().status,
        GraphStatus::AwaitingApproval
    );
    let runs = db.list_graph_runs_for_graph(&graph_id).unwrap();
    assert_eq!(runs.len(), runs_before, "no node run is started again");
    assert!(
        runs.iter()
            .all(|run| run.status != GraphRunStatus::Interrupted),
        "parked waiting runs are not interrupted: {runs:?}"
    );
}

#[tokio::test]
async fn parked_items_do_not_block_a_trigger_but_a_classic_gate_does() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let workdir = dir.path().to_string_lossy().to_string();
    let parked_id = queue_graph(&db, &workdir, "trigger-parked");
    db.insert_graph_idea(&parked_id, "only idea", None).unwrap();
    dispatch_fresh(&engine, &parked_id).await;
    assert!(find_in_flight_run(&db, &parked_id).unwrap().is_none());

    let classic_id = graph_with_mode(&db, &workdir, "trigger-classic", ApprovalMode::Gate);
    db.insert_graph_idea(&classic_id, "only idea", None)
        .unwrap();
    dispatch_fresh(&engine, &classic_id).await;
    assert_eq!(
        db.get_graph(&classic_id).unwrap().unwrap().status,
        GraphStatus::AwaitingApproval
    );
    assert!(find_in_flight_run(&db, &classic_id).unwrap().is_some());
}

fn bound_spec(graph_id: &str, id: &str, position: i64, status: GraphSpecStatus) -> GraphSpec {
    GraphSpec {
        intent: None,
        id: id.to_string(),
        graph_id: Some(graph_id.to_string()),
        name: format!("spec {id}"),
        description: None,
        position,
        parallelizable: false,
        status,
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

/// Requirement 2: the bound-spec advance skips a parked spec, so a later
/// dispatch (a cron or watch start) takes the next pending spec instead of
/// re-running the parked one.
#[test]
fn bound_advance_skips_a_parked_spec_and_takes_the_next_pending_one() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let workdir = dir.path().to_string_lossy().to_string();
    let graph_id = queue_graph(&db, &workdir, "bound-parked");
    db.insert_graph_spec(&bound_spec(
        &graph_id,
        "spec-parked",
        1,
        GraphSpecStatus::Parked,
    ))
    .unwrap();
    db.insert_graph_spec(&bound_spec(
        &graph_id,
        "spec-next",
        2,
        GraphSpecStatus::Pending,
    ))
    .unwrap();

    let specs = db.list_graph_specs(&graph_id).unwrap();
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let claimed_at = chrono::Utc::now();
    let ctx = DispatchCtx {
        lp: &lp,
        graph_id: &graph_id,
        workdir: &workdir,
        is_resume: false,
        directed: None,
        claimed_at,
        idle_run: false,
        run_activity: RunActivity::default(),
        daemon_trigger: None,
        watch_fire: None,
    };
    let mut reached_directed = false;
    let mut settled = Vec::new();
    let picked = engine
        .pick_next_bound_spec(&ctx, &specs, &mut reached_directed, &mut settled)
        .unwrap();

    assert_eq!(picked.map(|spec| spec.id), Some("spec-next".to_string()));
    assert!(
        !settled.contains(&"spec-parked".to_string()),
        "a parked spec is passed over, not announced as settled"
    );
    assert_eq!(
        db.list_graph_specs(&graph_id)
            .unwrap()
            .into_iter()
            .find(|spec| spec.id == "spec-parked")
            .unwrap()
            .status,
        GraphSpecStatus::Parked,
        "the parked spec stays parked"
    );
}
