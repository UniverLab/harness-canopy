//! Maintenance proposals: an approved plan waits as `proposed` until an
//! operator confirms it. Covers refused and repeated confirms, the staleness
//! and archived-node rejections, dismiss, rollback after confirm and the
//! listing that shows node titles.

use super::maintenance::run_maintenance;
use super::maintenance_proposals::proposals_for;
use super::maintenance_tests::{
    archive_plan, confirm, lifecycle, mock_runner, put, statuses, test_db, APPROVED,
    LIFECYCLE_ACTIVE, PROJECT,
};
use crate::db::intelligence::maintenance::{
    RUN_APPLIED, RUN_DISMISSED, RUN_PROPOSED, RUN_REJECTED_DRY_RUN, RUN_ROLLED_BACK,
};
use crate::db::Database;
use crate::domain::canopy_config::CanopyConfig;

/// Propose an archive of `id` through the pipeline and return the run id.
async fn propose_archive(db: &Database, id: &str) -> String {
    let runner = mock_runner(archive_plan(id), APPROVED);
    run_maintenance(db, &CanopyConfig::default(), &runner, PROJECT, "volume")
        .await
        .unwrap()
        .remove(0)
        .run_id
}

fn run_status(db: &Database, run_id: &str) -> String {
    db.list_maintenance_runs(PROJECT)
        .unwrap()
        .into_iter()
        .find(|run| run.id == run_id)
        .unwrap()
        .status
}

#[tokio::test]
async fn proposal_changes_no_node_until_confirmed() {
    let (_dir, db) = test_db();
    put(&db, "a", PROJECT, &[]);
    let run_id = propose_archive(&db, "a").await;
    assert_eq!(run_status(&db, &run_id), RUN_PROPOSED);
    assert_eq!(lifecycle(&db, "a"), LIFECYCLE_ACTIVE);
    confirm(&db, &run_id);
    assert_eq!(lifecycle(&db, "a"), "archived");
    assert_eq!(run_status(&db, &run_id), RUN_APPLIED);
}

#[tokio::test]
async fn confirming_a_dismissed_run_is_refused() {
    let (_dir, db) = test_db();
    put(&db, "a", PROJECT, &[]);
    let run_id = propose_archive(&db, "a").await;
    db.maintenance_dismiss(&run_id).unwrap();
    let err = db
        .maintenance_confirm(&run_id, chrono::Utc::now().timestamp())
        .unwrap_err();
    assert!(
        err.to_string().contains("is dismissed, not proposed"),
        "{err}"
    );
    assert_eq!(lifecycle(&db, "a"), LIFECYCLE_ACTIVE);
}

#[tokio::test]
async fn second_confirm_of_the_same_run_is_refused() {
    let (_dir, db) = test_db();
    put(&db, "a", PROJECT, &[]);
    let run_id = propose_archive(&db, "a").await;
    confirm(&db, &run_id);
    let err = db
        .maintenance_confirm(&run_id, chrono::Utc::now().timestamp())
        .unwrap_err();
    assert!(
        err.to_string().contains("is applied, not proposed"),
        "{err}"
    );
    assert_eq!(statuses(&db, PROJECT), vec![RUN_APPLIED.to_string()]);
}

#[tokio::test]
async fn confirm_after_a_named_node_was_archived_is_rejected_and_changes_nothing() {
    let (_dir, db) = test_db();
    put(&db, "a", PROJECT, &[]);
    let run_id = propose_archive(&db, "a").await;
    let edges_before = db.intelligence_edge_count_for_tests();
    db.archive_intelligence_node("a").unwrap();
    let err = db
        .maintenance_confirm(&run_id, chrono::Utc::now().timestamp())
        .unwrap_err();
    assert!(err.to_string().contains("'a'"), "{err}");
    assert_eq!(run_status(&db, &run_id), RUN_REJECTED_DRY_RUN);
    assert_eq!(lifecycle(&db, "a"), "archived");
    assert_eq!(db.intelligence_edge_count_for_tests(), edges_before);
}

#[tokio::test]
async fn confirm_after_a_named_node_was_edited_is_rejected() {
    let (_dir, db) = test_db();
    put(&db, "a", PROJECT, &[]);
    let run_id = propose_archive(&db, "a").await;
    let created_at = db
        .list_maintenance_runs(PROJECT)
        .unwrap()
        .into_iter()
        .find(|run| run.id == run_id)
        .unwrap()
        .created_at;
    // `content_touched_at` is in millis: the first millisecond of the second
    // after the proposal counts as an edit made after the review.
    db.set_content_touched_at_for_tests("a", (created_at + 1) * 1000);
    let err = db
        .maintenance_confirm(&run_id, chrono::Utc::now().timestamp())
        .unwrap_err();
    assert!(
        err.to_string().contains("changed after the review"),
        "{err}"
    );
    assert_eq!(run_status(&db, &run_id), RUN_REJECTED_DRY_RUN);
    assert_eq!(lifecycle(&db, "a"), LIFECYCLE_ACTIVE);
}

#[tokio::test]
async fn dismiss_only_works_on_a_proposed_run() {
    let (_dir, db) = test_db();
    put(&db, "a", PROJECT, &[]);
    let run_id = propose_archive(&db, "a").await;
    db.maintenance_dismiss(&run_id).unwrap();
    assert_eq!(run_status(&db, &run_id), RUN_DISMISSED);
    let err = db.maintenance_dismiss(&run_id).unwrap_err();
    assert!(
        err.to_string().contains("is dismissed, not proposed"),
        "{err}"
    );
    assert_eq!(lifecycle(&db, "a"), LIFECYCLE_ACTIVE);
}

#[tokio::test]
async fn rollback_after_confirm_restores_the_pre_image() {
    let (_dir, db) = test_db();
    put(&db, "a", PROJECT, &[]);
    let run_id = propose_archive(&db, "a").await;
    confirm(&db, &run_id);
    assert_eq!(lifecycle(&db, "a"), "archived");
    db.maintenance_rollback(&run_id, chrono::Utc::now().timestamp())
        .unwrap();
    assert_eq!(lifecycle(&db, "a"), LIFECYCLE_ACTIVE);
    assert_eq!(run_status(&db, &run_id), RUN_ROLLED_BACK);
}

#[tokio::test]
async fn proposals_listing_shows_node_titles_and_rationale() {
    let (_dir, db) = test_db();
    put(&db, "a", PROJECT, &[]);
    let run_id = propose_archive(&db, "a").await;
    let listed = proposals_for(&db, PROJECT).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].run_id, run_id);
    assert!(!listed[0].created_at.is_empty());
    let op = &listed[0].operations[0];
    assert_eq!(op.kind, "archive");
    assert_eq!(op.titles, vec!["node a".to_string()]);
    assert_eq!(op.rationale, "stale");
    confirm(&db, &run_id);
    assert!(proposals_for(&db, PROJECT).unwrap().is_empty());
}

/// The CLI's `proposals` output carries the run id, the operation kind, the
/// node titles and the rationale.
#[tokio::test]
async fn cli_proposal_text_shows_node_titles() {
    let (_dir, db) = test_db();
    put(&db, "a", PROJECT, &[]);
    let run_id = propose_archive(&db, "a").await;
    let listed = proposals_for(&db, PROJECT).unwrap();
    let text = crate::daemon::maintenance_cli::format_proposal(&listed[0]);
    assert!(text.contains(&run_id), "{text}");
    assert!(text.contains("archive: node a -- stale"), "{text}");
}
