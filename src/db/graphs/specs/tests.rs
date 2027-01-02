//! `reset_graph` tests: no-spec placeholders are engine bookkeeping and are
//! excluded from every reset path, while real bound specs reset exactly as
//! before.
use super::*;
use crate::domain::graphs::{GraphIdeaStatus, SpecReviewState};
use tempfile::tempdir;

fn test_db() -> Database {
    let dir = tempdir().unwrap();
    Database::new(&dir.path().join("test.db")).unwrap()
}

fn seed_graph(db: &Database, id: &str) {
    db.insert_graph(&Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode: crate::domain::graphs::ApprovalMode::Gate,
        infra_node_id: None,
        require_spec_type: false,
        spec_review_mode: Default::default(),
        id: id.to_string(),
        name: format!("Graph {id}"),
        description: None,
        workdir: "/tmp/test".to_string(),
        status: GraphStatus::Draft,
        trigger: None,
        created_at: Utc::now(),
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
}

fn spec(id: &str, graph_id: &str, name: &str, position: i64, status: GraphSpecStatus) -> GraphSpec {
    GraphSpec {
        intent: None,
        id: id.to_string(),
        graph_id: Some(graph_id.to_string()),
        name: name.to_string(),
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

fn placeholder(id: &str, graph_id: &str, idea: &str, status: GraphSpecStatus) -> GraphSpec {
    let mut spec = spec(id, graph_id, "", 0, status);
    spec.description = Some(idea.to_string());
    spec
}

/// A spec-less graph whose failed idea left a `failed` placeholder: the
/// blanket reset reports `0 spec(s) reset`, leaves the placeholder `failed`
/// (so the next run's purge removes it instead of colliding on position 0),
/// and leaves the failed idea `failed`. Naming the placeholder explicitly
/// is accepted — it is a real spec of the graph — but ignored.
#[test]
fn reset_leaves_failed_placeholder_and_failed_idea_alone() {
    let db = test_db();
    seed_graph(&db, "g1");
    let doomed = db.insert_graph_idea("g1", "doomed", None).unwrap();
    let survivor = db.insert_graph_idea("g1", "survivor", None).unwrap();
    db.update_graph_idea_status(
        &doomed.id,
        GraphIdeaStatus::Failed,
        None,
        Some(Utc::now()),
        Some("boom"),
    )
    .unwrap();
    db.insert_graph_spec(&placeholder(
        "ph-1",
        "g1",
        "doomed",
        GraphSpecStatus::Failed,
    ))
    .unwrap();

    let outcome = db.reset_graph("g1", None).unwrap();
    assert_eq!(
        outcome,
        GraphResetOutcome::Reset {
            spec_count: 0,
            skipped_count: 0
        }
    );
    assert_eq!(
        db.get_graph_spec("ph-1").unwrap().unwrap().status,
        GraphSpecStatus::Failed
    );
    assert_eq!(
        db.get_graph_idea(&doomed.id).unwrap().unwrap().status,
        GraphIdeaStatus::Failed
    );
    assert_eq!(
        db.get_graph_idea(&survivor.id).unwrap().unwrap().status,
        GraphIdeaStatus::Pending
    );

    let explicit = db.reset_graph("g1", Some(&["ph-1".to_string()])).unwrap();
    assert_eq!(
        explicit,
        GraphResetOutcome::Reset {
            spec_count: 0,
            skipped_count: 0
        }
    );
    assert_eq!(
        db.get_graph_spec("ph-1").unwrap().unwrap().status,
        GraphSpecStatus::Failed
    );
}

/// A graph with real bound specs resets exactly as before: the named spec
/// goes back to `pending` and counts toward `spec_count`, while a
/// placeholder on the same graph is still left alone.
#[test]
fn reset_of_bound_specs_is_unchanged() {
    let db = test_db();
    seed_graph(&db, "g1");
    db.insert_graph_spec(&spec("real-1", "g1", "Real", 1, GraphSpecStatus::Failed))
        .unwrap();
    db.insert_graph_spec(&placeholder("ph-1", "g1", "idea", GraphSpecStatus::Failed))
        .unwrap();

    let outcome = db.reset_graph("g1", None).unwrap();
    assert_eq!(
        outcome,
        GraphResetOutcome::Reset {
            spec_count: 1,
            skipped_count: 0
        }
    );
    assert_eq!(
        db.get_graph_spec("real-1").unwrap().unwrap().status,
        GraphSpecStatus::Pending
    );
    assert_eq!(
        db.get_graph_spec("ph-1").unwrap().unwrap().status,
        GraphSpecStatus::Failed
    );

    // The explicit form still resets a named real spec — even one already
    // completed — and counts it; only placeholders are filtered out.
    db.update_graph_spec_status("real-1", GraphSpecStatus::Completed, None, Some(Utc::now()))
        .unwrap();
    let explicit = db.reset_graph("g1", Some(&["real-1".to_string()])).unwrap();
    assert_eq!(
        explicit,
        GraphResetOutcome::Reset {
            spec_count: 1,
            skipped_count: 0
        }
    );
    assert_eq!(
        db.get_graph_spec("real-1").unwrap().unwrap().status,
        GraphSpecStatus::Pending
    );
}
