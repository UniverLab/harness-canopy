//! Idea-queue tests: FIFO draining of `graph_ideas` on spec-less graphs,
//! decoupled enqueue while running, resume of a `Running` item, failure
//! isolation, and graph-hook queueing onto a busy target.
use super::super::*;
use super::fixtures_a::*;
use std::sync::Arc;
use std::time::Duration;

/// A spec-less graph with one top-level check node. Every drained idea
/// appends its exact text (`$CANOPY_SPEC_FILE`) to `markers`, so execution
/// order is observable.
fn specless_graph(db: &Database, workdir: &str, tag: &str, command: &str) -> String {
    let graph_id = format!("idea-graph-{tag}");
    db.insert_graph(&Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        infra_node_id: None,
        require_spec_type: false,
        spec_review_mode: Default::default(),
        id: graph_id.clone(),
        name: format!("Idea graph {tag}"),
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
        id: format!("node-{tag}"),
        spec_id: None,
        graph_id: Some(graph_id.clone()),
        name: format!("node-{tag}"),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({
            "command": command,
            "success_condition": "exit_code_0",
        }),
        position: 1,
        created_at: chrono::Utc::now(),
    })
    .unwrap();
    graph_id
}

fn marker_command(markers: &std::path::Path) -> String {
    format!(
        "{{ cat \"$CANOPY_SPEC_FILE\"; echo; }} >> '{}'",
        markers.display()
    )
}

fn marker_lines(markers: &std::path::Path) -> Vec<String> {
    let text = std::fs::read_to_string(markers).unwrap_or_default();
    text.lines().map(str::to_string).collect()
}

fn completed_ideas(db: &Database, graph_id: &str) -> Vec<crate::domain::graphs::GraphIdea> {
    db.list_graph_ideas(graph_id, Some(GraphIdeaStatus::Completed))
        .unwrap()
}

async fn poll_until<F>(mut done: F)
where
    F: FnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while tokio::time::Instant::now() < deadline {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(done(), "timed out waiting for condition");
}

#[tokio::test]
async fn three_plain_ideas_drain_fifo_to_completed() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let workdir = dir.path().to_string_lossy().to_string();
    let markers = dir.path().join("markers");
    let graph_id = specless_graph(&db, &workdir, "fifo", &marker_command(&markers));
    for (idx, text) in ["first thought", "second thought", "third thought"]
        .iter()
        .enumerate()
    {
        let row = db.insert_graph_idea(&graph_id, text, None).unwrap();
        assert_eq!(row.position, idx as i64 + 1);
        assert_eq!(row.status, GraphIdeaStatus::Pending);
    }
    engine
        .run_graph(graph_id.clone(), None, None, None, None, None)
        .await
        .unwrap();
    let ideas = completed_ideas(&db, &graph_id);
    assert_eq!(ideas.len(), 3);
    assert!(ideas.iter().all(|idea| idea.started_at.is_some()));
    assert_eq!(
        marker_lines(&markers),
        vec!["first thought", "second thought", "third thought"]
    );
    let placeholder = db
        .list_graph_specs(&graph_id)
        .unwrap()
        .into_iter()
        .find(is_no_spec_placeholder)
        .expect("drained ideas keep a placeholder spec");
    assert_eq!(
        placeholder.review_state,
        crate::domain::graphs::SpecReviewState::Approved,
        "plain-text idea placeholders bypass spec_review"
    );
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    assert_eq!(lp.status, GraphStatus::Completed);
}

#[tokio::test]
async fn explicit_idea_runs_first_then_queue_drains() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let workdir = dir.path().to_string_lossy().to_string();
    let markers = dir.path().join("markers");
    let graph_id = specless_graph(&db, &workdir, "legacy", &marker_command(&markers));
    db.insert_graph_idea(&graph_id, "queued one", None).unwrap();
    db.insert_graph_idea(&graph_id, "queued two", None).unwrap();
    engine
        .run_graph(
            graph_id.clone(),
            None,
            None,
            Some("legacy manual idea".to_string()),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        marker_lines(&markers),
        vec!["legacy manual idea", "queued one", "queued two"]
    );
    assert_eq!(completed_ideas(&db, &graph_id).len(), 2);
}

#[tokio::test]
async fn enqueue_while_running_drains_without_double_run() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let workdir = dir.path().to_string_lossy().to_string();
    let markers = dir.path().join("markers");
    let slow = format!(
        "{{ cat \"$CANOPY_SPEC_FILE\"; echo; }} >> '{}'; sleep 2",
        markers.display()
    );
    let graph_id = specless_graph(&db, &workdir, "busy", &slow);
    db.insert_graph_idea(&graph_id, "idea one", None).unwrap();
    let engine = Arc::new(engine);
    let runner = Arc::clone(&engine);
    let run_id = graph_id.clone();
    let handle =
        tokio::spawn(async move { runner.run_graph(run_id, None, None, None, None, None).await });
    tokio::time::sleep(Duration::from_millis(500)).await;
    let live = db.get_graph(&graph_id).unwrap().unwrap();
    assert_eq!(live.status, GraphStatus::Running);
    db.insert_graph_idea(&graph_id, "idea two", None).unwrap();
    handle.await.unwrap().unwrap();
    // The per-iteration purge removes the prior placeholder spec (and its
    // run rows), so execution order is proven by the markers, not the run
    // table: each idea ran exactly once, in FIFO order.
    let markers = marker_lines(&markers);
    assert_eq!(markers, vec!["idea one", "idea two"]);
    assert_eq!(markers.iter().filter(|line| *line == "idea two").count(), 1);
    assert_eq!(completed_ideas(&db, &graph_id).len(), 2);
}

#[tokio::test]
async fn failed_idea_fails_graph_and_leaves_pending_untouched() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let workdir = dir.path().to_string_lossy().to_string();
    let graph_id = specless_graph(&db, &workdir, "fail", "exit 1");
    let first = db.insert_graph_idea(&graph_id, "doomed", None).unwrap();
    let second = db.insert_graph_idea(&graph_id, "later", None).unwrap();
    engine
        .run_graph(graph_id.clone(), None, None, None, None, None)
        .await
        .unwrap();
    let failed = db.get_graph_idea(&first.id).unwrap().unwrap();
    assert_eq!(failed.status, GraphIdeaStatus::Failed);
    assert!(failed.error.as_deref().is_some_and(|e| !e.is_empty()));
    let waiting = db.get_graph_idea(&second.id).unwrap().unwrap();
    assert_eq!(waiting.status, GraphIdeaStatus::Pending);
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    assert_eq!(lp.status, GraphStatus::Failed);
}

#[tokio::test]
async fn completed_graph_with_pending_drains_without_reset() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let workdir = dir.path().to_string_lossy().to_string();
    let markers = dir.path().join("markers");
    let graph_id = specless_graph(&db, &workdir, "again", &marker_command(&markers));
    db.insert_graph_idea(&graph_id, "round one", None).unwrap();
    engine
        .run_graph(graph_id.clone(), None, None, None, None, None)
        .await
        .unwrap();
    assert_eq!(
        db.get_graph(&graph_id).unwrap().unwrap().status,
        GraphStatus::Completed
    );
    db.insert_graph_idea(&graph_id, "round two", None).unwrap();
    engine
        .run_graph(graph_id.clone(), None, None, None, None, None)
        .await
        .unwrap();
    assert_eq!(marker_lines(&markers), vec!["round one", "round two"]);
    assert_eq!(completed_ideas(&db, &graph_id).len(), 2);
}

#[tokio::test]
async fn running_row_without_live_spec_is_picked_up() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let workdir = dir.path().to_string_lossy().to_string();
    let markers = dir.path().join("markers");
    let graph_id = specless_graph(&db, &workdir, "orphan", &marker_command(&markers));
    let row = db.insert_graph_idea(&graph_id, "orphaned", None).unwrap();
    db.update_graph_idea_status(
        &row.id,
        GraphIdeaStatus::Running,
        Some(chrono::Utc::now()),
        None,
        None,
    )
    .unwrap();
    engine
        .run_graph(graph_id.clone(), None, None, None, None, None)
        .await
        .unwrap();
    let done = db.get_graph_idea(&row.id).unwrap().unwrap();
    assert_eq!(done.status, GraphIdeaStatus::Completed);
    assert_eq!(marker_lines(&markers), vec!["orphaned"]);
}

#[tokio::test]
async fn running_row_with_completed_placeholder_is_reconciled_without_rerun() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let workdir = dir.path().to_string_lossy().to_string();
    let markers = dir.path().join("markers");
    let graph_id = specless_graph(&db, &workdir, "settled", &marker_command(&markers));
    let idea = db
        .insert_graph_idea(&graph_id, "already settled", None)
        .unwrap();
    db.update_graph_idea_status(
        &idea.id,
        GraphIdeaStatus::Running,
        Some(chrono::Utc::now()),
        None,
        None,
    )
    .unwrap();
    let completed_at = chrono::Utc::now();
    let mut placeholder = no_spec_placeholder(&graph_id);
    placeholder.description = Some(idea.idea.clone());
    placeholder.status = GraphSpecStatus::Completed;
    placeholder.completed_at = Some(completed_at);
    db.insert_graph_spec(&placeholder).unwrap();

    engine
        .run_graph(graph_id.clone(), None, None, None, None, None)
        .await
        .unwrap();

    assert!(marker_lines(&markers).is_empty());
    assert_eq!(
        db.get_graph_idea(&idea.id).unwrap().unwrap().status,
        GraphIdeaStatus::Completed
    );
}

#[tokio::test]
async fn running_row_ignores_an_old_placeholder_for_another_idea() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let workdir = dir.path().to_string_lossy().to_string();
    let markers = dir.path().join("markers");
    let graph_id = specless_graph(&db, &workdir, "stale", &marker_command(&markers));
    db.insert_graph_idea(&graph_id, "first", None).unwrap();
    engine
        .run_graph(graph_id.clone(), None, None, None, None, None)
        .await
        .unwrap();
    let next = db.insert_graph_idea(&graph_id, "second", None).unwrap();
    db.update_graph_idea_status(
        &next.id,
        GraphIdeaStatus::Running,
        Some(chrono::Utc::now()),
        None,
        None,
    )
    .unwrap();

    engine
        .run_graph(graph_id.clone(), None, None, None, None, None)
        .await
        .unwrap();

    assert_eq!(marker_lines(&markers), vec!["first", "second"]);
    assert_eq!(
        db.get_graph_idea(&next.id).unwrap().unwrap().status,
        GraphIdeaStatus::Completed
    );
}

#[tokio::test]
async fn pause_holds_running_idea_for_resume() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let workdir = dir.path().to_string_lossy().to_string();
    let markers = dir.path().join("markers");
    let slow = format!(
        "{{ cat \"$CANOPY_SPEC_FILE\"; echo; }} >> '{}'; sleep 3",
        markers.display()
    );
    let graph_id = specless_graph(&db, &workdir, "pausable", &slow);
    db.insert_graph_idea(&graph_id, "pausable one", None)
        .unwrap();
    db.insert_graph_idea(&graph_id, "pausable two", None)
        .unwrap();
    let engine = Arc::new(engine);
    let runner = Arc::clone(&engine);
    let run_id = graph_id.clone();
    let handle =
        tokio::spawn(async move { runner.run_graph(run_id, None, None, None, None, None).await });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(engine.request_pause(&graph_id, false).unwrap());
    handle.await.unwrap().unwrap();
    assert_eq!(
        db.get_graph(&graph_id).unwrap().unwrap().status,
        GraphStatus::Paused
    );
    let held = db.running_graph_idea(&graph_id).unwrap().unwrap();
    assert_eq!(held.idea, "pausable one");
    assert!(db.has_pending_graph_ideas(&graph_id).unwrap());
    Arc::clone(&engine).resume_background(graph_id.clone(), None);
    let db_poll = Arc::clone(&db);
    let poll_id = graph_id.clone();
    poll_until(move || completed_ideas(&db_poll, &poll_id).len() == 2).await;
    // Stock resume re-executes the paused cursor node, so "pausable one"
    // may appear twice; what must hold is that the held item completes on
    // the same row (not stranded `Running`) and the untouched queued item
    // runs exactly once, after it.
    let markers = marker_lines(&markers);
    assert_eq!(markers.first().unwrap(), "pausable one");
    assert_eq!(markers.last().unwrap(), "pausable two");
    assert_eq!(
        markers
            .iter()
            .filter(|line| *line == "pausable two")
            .count(),
        1
    );
}

#[test]
fn empty_launch_check_defers_to_queued_ideas() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let workdir = dir.path().to_string_lossy().to_string();
    let graph_id = specless_graph(&db, &workdir, "launch", "true");
    assert!(engine
        .empty_launch_check(&graph_id, None, None)
        .unwrap()
        .is_some());
    assert!(engine
        .empty_launch_check(&graph_id, None, Some("   "))
        .unwrap()
        .is_some());
    db.insert_graph_idea(&graph_id, "queued", None).unwrap();
    assert!(engine
        .empty_launch_check(&graph_id, None, None)
        .unwrap()
        .is_none());
}

fn hook_fixture_hook(target_id: &str) -> GraphCompletionHook {
    GraphCompletionHook {
        platform: None,
        crew: None,
        model: None,
        effort: None,
        prompt: None,
        command: None,
        target_session_id: None,
        target_session_name: None,
        timeout_minutes: None,
        target_graph_id: Some(target_id.to_string()),
        queue_id: None,
        workdir_override: None,
        idea: Some("hooked idea".to_string()),
        spec_ids: None,
        raw: None,
    }
}

fn hook_ctx<'a>() -> HookContext<'a> {
    HookContext {
        graph_name: "source",
        workdir: "/tmp",
        completed_specs: &[],
        spec_name: None,
        spec_id: None,
        spec_type: None,
        spec_scope: None,
        spec_code: None,
        spec_commit_message: None,
        blocker: None,
        node_name: None,
    }
}

#[tokio::test]
async fn hook_enqueues_onto_busy_target_instead_of_failing() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let workdir = dir.path().to_string_lossy().to_string();
    let source = specless_graph(&db, &workdir, "src", "true");
    let target = specless_graph(&db, &workdir, "dst", "true");
    db.update_graph_status(&target, GraphStatus::Running, None, None)
        .unwrap();
    let lp = db.get_graph(&source).unwrap().unwrap();
    let hook = hook_fixture_hook(&target);
    let event = GraphHookEvent::OnCompleted;
    let ctx = hook_ctx();
    let exec = engine.execute_graph_hook(&lp, &hook, &event, &ctx).await;
    assert_eq!(exec.status, GraphRunStatus::Pass);
    assert_eq!(exec.output["started"], serde_json::json!(false));
    assert!(db.has_pending_graph_ideas(&target).unwrap());
}

#[tokio::test]
async fn hook_launches_idle_target_to_drain() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let workdir = dir.path().to_string_lossy().to_string();
    let markers = dir.path().join("markers");
    let source = specless_graph(&db, &workdir, "src2", "true");
    let target = specless_graph(&db, &workdir, "dst2", &marker_command(&markers));
    db.update_graph_status(&target, GraphStatus::Completed, None, None)
        .unwrap();
    let lp = db.get_graph(&source).unwrap().unwrap();
    let hook = hook_fixture_hook(&target);
    let event = GraphHookEvent::OnCompleted;
    let ctx = hook_ctx();
    let exec = engine.execute_graph_hook(&lp, &hook, &event, &ctx).await;
    assert_eq!(exec.status, GraphRunStatus::Pass);
    assert_eq!(exec.output["started"], serde_json::json!(true));
    poll_until(move || marker_lines(&markers) == vec!["hooked idea".to_string()]).await;
}
