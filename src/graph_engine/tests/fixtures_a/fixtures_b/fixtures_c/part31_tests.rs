//! Part 31 of the graph-engine tests: refuse to resume a run whose working
//! copy is on a different branch than the one it started on. A fresh run
//! records the checked-out branch; every resume compares the recorded branch
//! with the branch of the working copy the run will actually use and, on a
//! mismatch, dispatches nothing, leaves the graph paused and stores a blocker
//! naming both branches and the way out.
use super::*;

/// Run `git` in `repo`, asserting success.
fn run_git(repo: &std::path::Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(repo)
        .status()
        .expect("git command failed to run");
    assert!(status.success(), "git {args:?} failed");
}

/// A graph-level check node whose command drops `marker` in the dispatch
/// workdir, so a test can tell whether the node was dispatched.
fn insert_marker_check(db: &Database, graph_id: &str, node_id: &str, marker: &std::path::Path) {
    db.insert_graph_node(&GraphNode {
        id: node_id.to_string(),
        spec_id: None,
        graph_id: Some(graph_id.to_string()),
        name: format!("Check {node_id}"),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({
            "command": format!("touch {} && printf ok", marker.display()),
            "success_condition": "exit_code_0"
        }),
        position: 1,
        created_at: chrono::Utc::now(),
    })
    .unwrap();
}

/// Bind a named pending spec to `graph_id` at `position`.
fn bind_spec(db: &Database, graph_id: &str, id: &str, position: i64) -> String {
    let mut spec = standalone_spec(id, position);
    spec.graph_id = Some(graph_id.to_string());
    db.insert_graph_spec(&spec).unwrap();
    spec.id
}

fn pause_graph(db: &Database, graph_id: &str) {
    db.update_graph_status(graph_id, GraphStatus::Paused, None, None)
        .unwrap();
}

fn run_count(db: &Database, spec_id: &str) -> usize {
    db.list_graph_runs_for_spec(spec_id).unwrap().len()
}

/// A paused graph whose first spec already completed on `repo`'s branch: the
/// fresh dispatch recorded the branch, a second spec is pending, and the
/// graph is paused exactly like an operator pausing between specs. Returns
/// the recorded branch and the second spec's id.
async fn paused_after_first_spec(
    db: &Database,
    engine: &GraphEngine,
    graph_id: &str,
    repo: &std::path::Path,
) -> (String, String) {
    let repo_str = repo.to_string_lossy().to_string();
    engine
        .run_graph_dispatch(
            graph_id.to_string(),
            None,
            Some(repo_str.clone()),
            DispatchMode::fresh(),
            None,
        )
        .await
        .unwrap();
    let recorded = db
        .graph_active_run_branch(graph_id)
        .unwrap()
        .expect("a fresh run on a git workdir must record the branch");
    let spec2 = bind_spec(db, graph_id, "spec-2", 2);
    pause_graph(db, graph_id);
    (recorded, spec2)
}

/// The branch the resumed run actually used must match the recorded one: a
/// same-branch resume dispatches the pending spec and completes the graph.
#[tokio::test]
async fn resume_on_matching_branch_runs() {
    let repo = tempdir().unwrap();
    init_git_repo(repo.path());
    let (_dir, db, engine, graph_id) = bare_graph_fixture().unwrap();
    bind_spec(&db, &graph_id, "spec-1", 1);
    let marker = repo.path().join("marker-a");
    insert_marker_check(&db, &graph_id, "node-check", &marker);

    let (recorded, spec2) = paused_after_first_spec(&db, &engine, &graph_id, repo.path()).await;
    assert!(
        !recorded.is_empty(),
        "the recorded branch must be a real branch name"
    );
    let runs_before = run_count(&db, &spec2);
    let repo_str = repo.path().to_string_lossy().to_string();

    engine
        .run_graph_dispatch(
            graph_id.clone(),
            None,
            Some(repo_str),
            DispatchMode::resume(),
            None,
        )
        .await
        .unwrap();

    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    assert_eq!(lp.status, GraphStatus::Completed);
    assert!(
        db.graph_blocker(&graph_id).unwrap().is_none(),
        "a matching branch must leave no blocker"
    );
    assert!(
        run_count(&db, &spec2) > runs_before,
        "the pending spec must have been dispatched on resume"
    );
}

/// Switching the working copy to another branch while paused blocks the
/// resume: the graph stays paused with a blocker naming both branches and
/// the remedy, no node is dispatched and nothing is committed.
#[tokio::test]
async fn resume_on_switched_branch_blocks_without_dispatch() {
    let repo = tempdir().unwrap();
    init_git_repo(repo.path());
    let (_dir, db, engine, graph_id) = bare_graph_fixture().unwrap();
    bind_spec(&db, &graph_id, "spec-1", 1);
    let marker = repo.path().join("marker-b");
    insert_marker_check(&db, &graph_id, "node-check", &marker);

    let (recorded, spec2) = paused_after_first_spec(&db, &engine, &graph_id, repo.path()).await;
    std::fs::remove_file(&marker).unwrap();
    run_git(repo.path(), &["checkout", "-qb", "other-branch"]);
    let head_before = git_head(repo.path());
    let runs_before = run_count(&db, &spec2);
    let repo_str = repo.path().to_string_lossy().to_string();

    engine
        .run_graph_dispatch(
            graph_id.clone(),
            None,
            Some(repo_str),
            DispatchMode::resume(),
            None,
        )
        .await
        .unwrap();

    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    assert_eq!(
        lp.status,
        GraphStatus::Paused,
        "a switched branch must leave the run paused"
    );
    let blocker = db
        .graph_blocker(&graph_id)
        .unwrap()
        .expect("a switched branch must store a blocker");
    assert!(
        blocker.contains(&recorded),
        "the blocker must name the recorded branch: {blocker}"
    );
    assert!(
        blocker.contains("other-branch"),
        "the blocker must name the current branch: {blocker}"
    );
    assert!(
        blocker.contains("graph_control continue"),
        "the blocker must say how to proceed: {blocker}"
    );
    assert_eq!(
        run_count(&db, &spec2),
        runs_before,
        "no node may be dispatched while blocked"
    );
    assert!(
        !marker.exists(),
        "the pending spec's node must not have run"
    );
    assert_eq!(
        git_head(repo.path()),
        head_before,
        "nothing may be committed while blocked"
    );
}

/// The block clears once the working copy is back on the recorded branch and
/// the operator continues: the pending spec runs and the blocker is gone.
#[tokio::test]
async fn block_clears_after_switching_back_and_continuing() {
    let repo = tempdir().unwrap();
    init_git_repo(repo.path());
    let (_dir, db, engine, graph_id) = bare_graph_fixture().unwrap();
    bind_spec(&db, &graph_id, "spec-1", 1);
    let marker = repo.path().join("marker-c");
    insert_marker_check(&db, &graph_id, "node-check", &marker);

    let (recorded, spec2) = paused_after_first_spec(&db, &engine, &graph_id, repo.path()).await;
    std::fs::remove_file(&marker).unwrap();
    run_git(repo.path(), &["checkout", "-qb", "other-branch"]);
    let repo_str = repo.path().to_string_lossy().to_string();
    engine
        .run_graph_dispatch(
            graph_id.clone(),
            None,
            Some(repo_str.clone()),
            DispatchMode::resume(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        db.get_graph(&graph_id).unwrap().unwrap().status,
        GraphStatus::Paused
    );

    run_git(repo.path(), &["checkout", "-q", &recorded]);
    engine
        .run_graph_dispatch(
            graph_id.clone(),
            None,
            Some(repo_str),
            DispatchMode::resume(),
            None,
        )
        .await
        .unwrap();

    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    assert_eq!(lp.status, GraphStatus::Completed);
    assert!(
        db.graph_blocker(&graph_id).unwrap().is_none(),
        "continuing on the recorded branch must clear the blocker"
    );
    assert!(
        run_count(&db, &spec2) > 0,
        "the pending spec must run after switching back"
    );
    assert!(marker.exists(), "the pending spec's node must have run");
}

/// A run recorded on a detached head resumes when the head has not moved:
/// the `detached@<sha>` form compares equal without errors.
#[tokio::test]
async fn resume_on_matching_detached_head_runs() {
    let repo = tempdir().unwrap();
    init_git_repo(repo.path());
    run_git(repo.path(), &["checkout", "-q", "--detach", "HEAD"]);
    let (_dir, db, engine, graph_id) = bare_graph_fixture().unwrap();
    bind_spec(&db, &graph_id, "spec-1", 1);
    let marker = repo.path().join("marker-d");
    insert_marker_check(&db, &graph_id, "node-check", &marker);

    let (recorded, spec2) = paused_after_first_spec(&db, &engine, &graph_id, repo.path()).await;
    assert!(
        recorded.starts_with("detached@"),
        "a detached head must record the detached form: {recorded}"
    );
    let runs_before = run_count(&db, &spec2);
    let repo_str = repo.path().to_string_lossy().to_string();

    engine
        .run_graph_dispatch(
            graph_id.clone(),
            None,
            Some(repo_str),
            DispatchMode::resume(),
            None,
        )
        .await
        .unwrap();

    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    assert_eq!(lp.status, GraphStatus::Completed);
    assert!(
        db.graph_blocker(&graph_id).unwrap().is_none(),
        "a matching detached head must leave no blocker"
    );
    assert!(
        run_count(&db, &spec2) > runs_before,
        "the pending spec must have been dispatched on resume"
    );
}

/// A working copy that is not a git repository records nothing and never
/// blocks: a resume there proceeds exactly like before.
#[tokio::test]
async fn resume_on_non_git_workdir_runs() {
    let plain = tempdir().unwrap();
    let (_dir, db, engine, graph_id) = bare_graph_fixture().unwrap();
    bind_spec(&db, &graph_id, "spec-1", 1);
    let marker = plain.path().join("marker-e");
    insert_marker_check(&db, &graph_id, "node-check", &marker);
    let plain_str = plain.path().to_string_lossy().to_string();

    engine
        .run_graph_dispatch(
            graph_id.clone(),
            None,
            Some(plain_str.clone()),
            DispatchMode::fresh(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        db.graph_active_run_branch(&graph_id).unwrap(),
        None,
        "a non-git workdir must record no branch"
    );
    let spec2 = bind_spec(&db, &graph_id, "spec-2", 2);
    pause_graph(&db, &graph_id);
    let runs_before = run_count(&db, &spec2);

    engine
        .run_graph_dispatch(
            graph_id.clone(),
            None,
            Some(plain_str),
            DispatchMode::resume(),
            None,
        )
        .await
        .unwrap();

    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    assert_eq!(lp.status, GraphStatus::Completed);
    assert!(
        db.graph_blocker(&graph_id).unwrap().is_none(),
        "a non-git workdir must never block"
    );
    assert!(
        run_count(&db, &spec2) > runs_before,
        "the pending spec must have been dispatched on resume"
    );
}

/// The comparison uses the working copy the run will actually use: resuming
/// with a workdir override pointing at a repo on another branch blocks and
/// names that branch — even though the stored workdir never moved.
#[tokio::test]
async fn resume_compares_the_override_workdir() {
    let repo_a = tempdir().unwrap();
    init_git_repo(repo_a.path());
    let repo_b = tempdir().unwrap();
    init_git_repo(repo_b.path());
    run_git(repo_b.path(), &["checkout", "-qb", "other-branch"]);
    let (_dir, db, engine, graph_id) = bare_graph_fixture().unwrap();
    bind_spec(&db, &graph_id, "spec-1", 1);
    // Relative to the dispatch workdir: the fresh run drops it in repo_a, a
    // resumed run would drop it in repo_b — so its absence in repo_b proves
    // the blocked resume dispatched nothing there.
    let marker = std::path::PathBuf::from("marker-f");
    insert_marker_check(&db, &graph_id, "node-check", &marker);
    let marker_in_b = repo_b.path().join("marker-f");
    let repo_a_str = repo_a.path().to_string_lossy().to_string();
    let repo_b_str = repo_b.path().to_string_lossy().to_string();

    engine
        .run_graph_dispatch(
            graph_id.clone(),
            None,
            Some(repo_a_str),
            DispatchMode::fresh(),
            None,
        )
        .await
        .unwrap();
    let recorded = db
        .graph_active_run_branch(&graph_id)
        .unwrap()
        .expect("a fresh run must record the override dir's branch");
    let spec2 = bind_spec(&db, &graph_id, "spec-2", 2);
    pause_graph(&db, &graph_id);
    let runs_before = run_count(&db, &spec2);

    engine
        .run_graph_dispatch(
            graph_id.clone(),
            None,
            Some(repo_b_str),
            DispatchMode::resume(),
            None,
        )
        .await
        .unwrap();

    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    assert_eq!(
        lp.status,
        GraphStatus::Paused,
        "an override dir on another branch must leave the run paused"
    );
    let blocker = db
        .graph_blocker(&graph_id)
        .unwrap()
        .expect("an override dir on another branch must store a blocker");
    assert!(
        blocker.contains(&recorded),
        "the blocker must name the recorded branch: {blocker}"
    );
    assert!(
        blocker.contains("other-branch"),
        "the blocker must name the override dir's branch: {blocker}"
    );
    assert!(
        blocker.contains("graph_control continue"),
        "the blocker must say how to proceed: {blocker}"
    );
    assert_eq!(
        run_count(&db, &spec2),
        runs_before,
        "no node may be dispatched while blocked"
    );
    assert!(
        !marker_in_b.exists(),
        "the pending spec's node must not have run in the override dir"
    );
}

/// A directed resume from a node on a switched branch blocks the same way:
/// no node is dispatched and the blocker names both branches.
#[tokio::test]
async fn directed_resume_on_switched_branch_blocks() {
    let repo = tempdir().unwrap();
    init_git_repo(repo.path());
    let (_dir, db, engine, graph_id) = bare_graph_fixture().unwrap();
    bind_spec(&db, &graph_id, "spec-1", 1);
    let marker_a = repo.path().join("marker-ga");
    let marker_b = repo.path().join("marker-gb");
    db.insert_graph_node(&GraphNode {
        id: "node-a".to_string(),
        spec_id: None,
        graph_id: Some(graph_id.clone()),
        name: "A".to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({
            "command": format!("touch {} && printf ok", marker_a.display()),
            "success_condition": "exit_code_0"
        }),
        position: 1,
        created_at: chrono::Utc::now(),
    })
    .unwrap();
    db.insert_graph_node(&GraphNode {
        id: "node-b".to_string(),
        spec_id: None,
        graph_id: Some(graph_id.clone()),
        name: "B".to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({
            "command": format!("touch {} && printf ok", marker_b.display()),
            "success_condition": "exit_code_0"
        }),
        position: 2,
        created_at: chrono::Utc::now(),
    })
    .unwrap();
    db.insert_graph_edge(&GraphEdge {
        id: "edge-a-b".to_string(),
        spec_id: None,
        graph_id: Some(graph_id.clone()),
        from_node: "node-a".to_string(),
        to_node: "node-b".to_string(),
        condition: GraphEdgeCondition::Pass,
    })
    .unwrap();
    let repo_str = repo.path().to_string_lossy().to_string();
    engine
        .run_graph_dispatch(
            graph_id.clone(),
            None,
            Some(repo_str.clone()),
            DispatchMode::fresh(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        db.get_graph(&graph_id).unwrap().unwrap().status,
        GraphStatus::Completed
    );
    let recorded = db
        .graph_active_run_branch(&graph_id)
        .unwrap()
        .expect("a fresh run must record the branch");

    pause_graph(&db, &graph_id);
    std::fs::remove_file(&marker_b).unwrap();
    run_git(repo.path(), &["checkout", "-qb", "other-branch"]);
    let runs_before: usize = db
        .list_graph_runs_for_spec("spec-1")
        .unwrap()
        .iter()
        .filter(|run| run.node_id == "node-b")
        .count();

    engine
        .run_graph_dispatch(
            graph_id.clone(),
            None,
            Some(repo_str),
            DispatchMode::resume_from(DirectedStart {
                spec_id: "spec-1".to_string(),
                node_arg: "B".to_string(),
            }),
            None,
        )
        .await
        .unwrap();

    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    assert_eq!(
        lp.status,
        GraphStatus::Paused,
        "a directed resume on a switched branch must leave the run paused"
    );
    let blocker = db
        .graph_blocker(&graph_id)
        .unwrap()
        .expect("a directed resume on a switched branch must store a blocker");
    assert!(
        blocker.contains(&recorded),
        "the blocker must name the recorded branch: {blocker}"
    );
    assert!(
        blocker.contains("other-branch"),
        "the blocker must name the current branch: {blocker}"
    );
    assert!(
        blocker.contains("graph_control continue"),
        "the blocker must say how to proceed: {blocker}"
    );
    let runs_after: usize = db
        .list_graph_runs_for_spec("spec-1")
        .unwrap()
        .iter()
        .filter(|run| run.node_id == "node-b")
        .count();
    assert_eq!(
        runs_after, runs_before,
        "the directed node must not have been dispatched while blocked"
    );
    assert!(!marker_b.exists(), "the directed node must not have run");
}
