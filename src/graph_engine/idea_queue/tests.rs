//! Idea-queue dispatch-order tests: the placeholder insert must precede the
//! `running` mark so a failed insert leaves the idea `pending`, and
//! `reset_graph` must leave no-spec placeholders alone so the next idea's
//! placeholder never collides on the (graph_id, position) unique index.
use super::*;
use crate::domain::graphs::GraphResetOutcome;
use crate::graph_engine::tests::{graph_fixture, TEST_DB_FILENAME};

/// A spec-less graph with one top-level check node. Every drained idea
/// appends its exact text (`$CANOPY_SPEC_FILE`) to `markers`, so execution
/// order is observable. Mirrors `tests::idea_queue_tests::specless_graph`.
fn specless_graph(db: &Database, workdir: &str, tag: &str, command: &str) -> String {
    let graph_id = format!("idea-graph-{tag}");
    db.insert_graph(&Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode: crate::domain::graphs::ApprovalMode::Gate,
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

fn queue_ctx<'a>(
    lp: &'a Graph,
    graph_id: &'a str,
    workdir: &'a str,
    claimed_at: chrono::DateTime<chrono::Utc>,
) -> DispatchCtx<'a> {
    DispatchCtx {
        lp,
        graph_id,
        workdir,
        is_resume: false,
        directed: None,
        claimed_at,
        idle_run: false,
        run_activity: RunActivity::default(),
        daemon_trigger: None,
        watch_fire: None,
    }
}

/// A `failed` idea whose `failed` no-spec placeholder survived a reset must
/// not block the next pending idea: the drain purges the terminal
/// placeholder, inserts a fresh one, and runs the survivor to completion.
#[tokio::test]
async fn reset_then_queue_run_starts_next_idea_despite_failed_placeholder() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let workdir = dir.path().to_string_lossy().to_string();
    let markers = dir.path().join("markers");
    let graph_id = specless_graph(&db, &workdir, "reset-rerun", &marker_command(&markers));
    let doomed = db.insert_graph_idea(&graph_id, "doomed", None).unwrap();
    let survivor = db.insert_graph_idea(&graph_id, "survivor", None).unwrap();
    db.update_graph_idea_status(
        &doomed.id,
        GraphIdeaStatus::Failed,
        None,
        Some(chrono::Utc::now()),
        Some("boom"),
    )
    .unwrap();
    let mut placeholder = no_spec_placeholder(&graph_id, 0);
    placeholder.description = Some(doomed.idea.clone());
    placeholder.status = GraphSpecStatus::Failed;
    db.insert_graph_spec(&placeholder).unwrap();

    let outcome = db.reset_graph(&graph_id, None).unwrap();
    assert_eq!(
        outcome,
        GraphResetOutcome::Reset {
            spec_count: 0,
            skipped_count: 0
        }
    );

    let claimed_at = chrono::Utc::now();
    assert!(db.claim_graph_for_run(&graph_id, claimed_at).unwrap());
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let ctx = queue_ctx(&lp, &graph_id, &workdir, claimed_at);
    let mut completed_specs = Vec::new();
    engine
        .run_idea_queue_loop(&ctx, &graph_id, &mut completed_specs)
        .await
        .unwrap();

    assert_eq!(
        db.get_graph_idea(&survivor.id).unwrap().unwrap().status,
        GraphIdeaStatus::Completed
    );
    assert_eq!(
        db.get_graph_idea(&doomed.id).unwrap().unwrap().status,
        GraphIdeaStatus::Failed
    );
    let placeholders: Vec<GraphSpec> = db
        .list_graph_specs(&graph_id)
        .unwrap()
        .into_iter()
        .filter(|spec| spec.is_no_spec_placeholder())
        .collect();
    assert_eq!(
        placeholders.len(),
        1,
        "exactly one live placeholder remains"
    );
    assert_eq!(marker_lines(&markers), vec!["survivor"]);
}

/// A rival writer takes the slot the placeholder computes (max position + 1)
/// between that read and the insert. A trigger installed on a second
/// connection makes the rival row land first, so the placeholder insert fails
/// on the unique index. Because the insert precedes the `running` mark, the
/// error propagates with the idea still `pending`.
#[tokio::test]
async fn queue_run_surfaces_unique_conflict_and_keeps_idea_pending() {
    let (dir, db, engine, ..) = graph_fixture().unwrap();
    let workdir = dir.path().to_string_lossy().to_string();
    let graph_id = specless_graph(&db, &workdir, "unique-clash", "true");
    let idea = db.insert_graph_idea(&graph_id, "queued", None).unwrap();
    let mut real = no_spec_placeholder(&graph_id, 0);
    real.name = "Real spec".to_string();
    real.position = 0;
    db.insert_graph_spec(&real).unwrap();
    let rival = rusqlite::Connection::open(dir.path().join(TEST_DB_FILENAME)).unwrap();
    rival
        .execute_batch(
            "CREATE TRIGGER rival_takes_slot BEFORE INSERT ON graph_specs
             WHEN NEW.name = '' BEGIN
                 INSERT INTO graph_specs (id, graph_id, name, position, parallelizable, status)
                 VALUES ('rival', NEW.graph_id, 'Rival', NEW.position, 0, 'pending');
             END;",
        )
        .unwrap();

    let claimed_at = chrono::Utc::now();
    assert!(db.claim_graph_for_run(&graph_id, claimed_at).unwrap());
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let ctx = queue_ctx(&lp, &graph_id, &workdir, claimed_at);
    let mut completed_specs = Vec::new();
    let result = engine
        .run_idea_queue_loop(&ctx, &graph_id, &mut completed_specs)
        .await;
    let Err(error) = result else {
        panic!("the unique-index conflict must propagate as an error")
    };
    assert!(
        format!("{error:#}").contains("UNIQUE"),
        "expected the unique-index error, got: {error:#}"
    );
    assert_eq!(
        db.get_graph_idea(&idea.id).unwrap().unwrap().status,
        GraphIdeaStatus::Pending
    );
}
