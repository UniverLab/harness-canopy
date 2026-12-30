//! Per-graph `spec_review_mode`: the column migration and the review-queue
//! queries that honor it.

use super::*;
use crate::domain::graphs::GraphSpecReviewMode;

fn mode_graph(id: &str, mode: GraphSpecReviewMode) -> Graph {
    Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode: crate::domain::graphs::ApprovalMode::Gate,
        infra_node_id: None,
        require_spec_type: false,
        spec_review_mode: mode,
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
    }
}

fn pending_spec(id: &str, graph_id: Option<&str>) -> GraphSpec {
    pending_spec_at(id, graph_id, 1)
}

fn pending_spec_at(id: &str, graph_id: Option<&str>, position: i64) -> GraphSpec {
    GraphSpec {
        intent: None,
        id: id.to_string(),
        graph_id: graph_id.map(str::to_string),
        name: format!("Spec {id}"),
        description: Some("description".to_string()),
        position,
        parallelizable: false,
        status: GraphSpecStatus::Pending,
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
        spec_type: None,
        spec_scope: None,
        spec_code: None,
        review_state: crate::domain::graphs::SpecReviewState::Unreviewed,
        review_findings: None,
        created_by_session: None,
    }
}

/// A database created before `spec_review_mode` existed gains the column
/// with every row defaulting to `'inherit'`, and the migration is idempotent.
#[test]
fn spec_review_mode_migration_defaults_preexisting_rows_to_inherit() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE graphs (id TEXT PRIMARY KEY, name TEXT NOT NULL);
         INSERT INTO graphs VALUES ('g1', 'Old');",
    )
    .unwrap();

    Database::migrate_graph_spec_review_mode_column(&conn).unwrap();
    Database::migrate_graph_spec_review_mode_column(&conn).unwrap();

    let mode: String = conn
        .query_row(
            "SELECT spec_review_mode FROM graphs WHERE id = 'g1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(mode, "inherit");
}

/// Insert/get round-trips a non-`inherit` mode, and the dedicated updater
/// flips it.
#[test]
fn spec_review_mode_persists_and_updates() {
    let db = test_db();
    db.insert_graph(&mode_graph("g1", GraphSpecReviewMode::Disabled))
        .unwrap();
    assert_eq!(
        db.get_graph("g1").unwrap().unwrap().spec_review_mode,
        GraphSpecReviewMode::Disabled
    );
    assert!(db
        .update_graph_spec_review_mode("g1", GraphSpecReviewMode::Enabled)
        .unwrap());
    assert_eq!(
        db.get_graph("g1").unwrap().unwrap().spec_review_mode,
        GraphSpecReviewMode::Enabled
    );
    assert!(!db
        .update_graph_spec_review_mode("missing", GraphSpecReviewMode::Enabled)
        .unwrap());
    assert_eq!(
        db.get_graph("g1")
            .unwrap()
            .unwrap()
            .spec_review_mode
            .as_str(),
        "enabled"
    );
}

/// Turning the global switch off approves standalone and `inherit` specs
/// but leaves specs bound to `enabled` graphs untouched.
#[test]
fn global_toggle_off_keeps_enabled_graph_specs_queued() {
    let db = test_db();
    db.insert_graph(&mode_graph("g-inherit", GraphSpecReviewMode::Inherit))
        .unwrap();
    db.insert_graph(&mode_graph("g-enabled", GraphSpecReviewMode::Enabled))
        .unwrap();
    db.insert_graph(&mode_graph("g-disabled", GraphSpecReviewMode::Disabled))
        .unwrap();
    for (id, graph) in [
        ("s-standalone", None),
        ("s-inherit", Some("g-inherit")),
        ("s-enabled", Some("g-enabled")),
        ("s-disabled", Some("g-disabled")),
    ] {
        db.insert_graph_spec(&pending_spec(id, graph)).unwrap();
    }

    let approved = db.approve_pending_spec_reviews().unwrap();
    assert_eq!(approved, 3);
    let state = |id: &str| {
        db.get_graph_spec(id)
            .unwrap()
            .unwrap()
            .review_state
            .as_str()
            .to_string()
    };
    assert_eq!(state("s-standalone"), "approved");
    assert_eq!(state("s-inherit"), "approved");
    assert_eq!(state("s-enabled"), "unreviewed");
    assert_eq!(state("s-disabled"), "approved");
}

/// The no-gate queue pick returns an unapproved member the gated pick
/// skips — the two halves of a `disabled` graph's queue dispatch.
#[test]
fn queue_pick_without_gate_returns_unapproved_members() {
    use crate::domain::queues::Queue;

    let db = test_db();
    db.insert_graph(&mode_graph("g", GraphSpecReviewMode::Disabled))
        .unwrap();
    db.insert_graph_spec(&pending_spec("s1", Some("g")))
        .unwrap();
    db.insert_queue(&Queue {
        id: "q1".to_string(),
        name: "q1".to_string(),
        created_at: Utc::now(),
    })
    .unwrap();
    db.append_queue_member("q1", "s1", None).unwrap();
    assert_eq!(db.queue_next_pending_spec_id("q1").unwrap(), None);
    assert_eq!(
        db.queue_next_pending_spec_id_without_review_gate("q1")
            .unwrap(),
        Some("s1".to_string())
    );
}

/// Approving one graph's pending specs leaves every other graph's alone.
#[test]
fn approve_for_graph_is_scoped_to_that_graph() {
    let db = test_db();
    db.insert_graph(&mode_graph("g1", GraphSpecReviewMode::Enabled))
        .unwrap();
    db.insert_graph(&mode_graph("g2", GraphSpecReviewMode::Enabled))
        .unwrap();
    db.insert_graph_spec(&pending_spec("s1", Some("g1")))
        .unwrap();
    db.insert_graph_spec(&pending_spec("s2", Some("g2")))
        .unwrap();

    assert_eq!(db.approve_pending_spec_reviews_for_graph("g1").unwrap(), 1);
    assert_eq!(
        db.get_graph_spec("s1")
            .unwrap()
            .unwrap()
            .review_state
            .as_str(),
        "approved"
    );
    assert_eq!(
        db.get_graph_spec("s2")
            .unwrap()
            .unwrap()
            .review_state
            .as_str(),
        "unreviewed"
    );
}

/// The eligible claim skips `disabled`-bound specs while the global switch
/// is on, and claims only `enabled`-bound specs while it is off.
#[test]
fn eligible_claim_honors_graph_modes() {
    let db = test_db();
    db.insert_graph(&mode_graph("g-inherit", GraphSpecReviewMode::Inherit))
        .unwrap();
    db.insert_graph(&mode_graph("g-enabled", GraphSpecReviewMode::Enabled))
        .unwrap();
    db.insert_graph(&mode_graph("g-disabled", GraphSpecReviewMode::Disabled))
        .unwrap();
    db.insert_graph_spec(&pending_spec("s-standalone", None))
        .unwrap();
    db.insert_graph_spec(&pending_spec("s-inherit", Some("g-inherit")))
        .unwrap();
    db.insert_graph_spec(&pending_spec("s-enabled", Some("g-enabled")))
        .unwrap();
    db.insert_graph_spec(&pending_spec("s-disabled", Some("g-disabled")))
        .unwrap();

    // Global on: every unreviewed spec except the disabled-bound one is
    // claimable.
    let mut claimed = Vec::new();
    while let Some(spec) = db.claim_next_eligible_unreviewed_spec(true).unwrap() {
        claimed.push(spec.id.clone());
        db.mark_spec_review_approved(&spec.id).unwrap();
    }
    claimed.sort();
    assert_eq!(claimed, vec!["s-enabled", "s-inherit", "s-standalone"]);

    // Global off: only the enabled-bound spec is claimable.
    for (n, (id, graph)) in [
        ("t-standalone", None),
        ("t-inherit", Some("g-inherit")),
        ("t-enabled", Some("g-enabled")),
        ("t-disabled", Some("g-disabled")),
    ]
    .into_iter()
    .enumerate()
    {
        db.insert_graph_spec(&pending_spec_at(id, graph, n as i64 + 10))
            .unwrap();
    }
    let only = db.claim_next_eligible_unreviewed_spec(false).unwrap();
    assert_eq!(only.map(|spec| spec.id), Some("t-enabled".to_string()));
}
