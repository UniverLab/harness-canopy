//! Maintenance pipeline tests with mocked planner and reviewer outputs:
//! the approved path, review rejection, and dry-run rejection (cross-project
//! id and replacement cycle). Rejections must leave zero graph mutations and
//! exactly one audit row carrying the right status.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use anyhow::Result;
use tempfile::TempDir;

use super::maintenance::{
    build_reviewer_prompt, run_maintenance, should_maintain, telemetry_block, MaintenanceRunner,
    PLANNER_PROMPT,
};
use super::maintenance_review::read_review;
use crate::db::intelligence::maintenance::{
    MaintenanceRunRecord, RUN_APPLIED, RUN_PROPOSED, RUN_REJECTED_DRY_RUN, RUN_REJECTED_REVIEW,
};
use crate::db::intelligence::telemetry::TelemetryDigest;
use crate::db::intelligence::IntelligenceNodeInput;
use crate::db::Database;
use crate::domain::canopy_config::CanopyConfig;
use crate::domain::maintenance_plan::{parse_plan, MaintenanceOp, MaintenancePlan};

pub(super) const PROJECT: &str = "proj-a";
pub(super) const LIFECYCLE_ACTIVE: &str = "active";
pub(super) const OTHER: &str = "proj-b";
pub(super) const APPROVED: &str = r#"{"verdict":"approved","findings":[]}"#;
const REJECTED: &str =
    r#"{"verdict":"rejected","findings":[{"severity":"high","text":"loses data"}]}"#;

pub(super) fn test_db() -> (TempDir, Database) {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::new(&dir.path().join("test.db")).unwrap();
    (dir, db)
}

pub(super) fn put(db: &Database, id: &str, project: &str, links: &[(&str, &str)]) {
    let relations = (!links.is_empty()).then(|| {
        links
            .iter()
            .map(
                |(to, relation)| crate::db::intelligence::IntelligenceRelationInput {
                    to_node_id: to.to_string(),
                    relation: relation.to_string(),
                    weight: None,
                },
            )
            .collect()
    });
    db.upsert_intelligence_node(IntelligenceNodeInput {
        id: Some(id.to_string()),
        kind: Some("fact".to_string()),
        status: None,
        title: Some(format!("node {id}")),
        body: Some(format!("body of {id}")),
        body_replace: None,
        metadata: None,
        project_hash: Some(Some(project.to_string())),
        session_id: None,
        relations,
    })
    .unwrap();
}

/// A node of `kind` with no relations, in `project`.
fn put_kind(db: &Database, id: &str, project: &str, kind: &str) {
    db.upsert_intelligence_node(IntelligenceNodeInput {
        id: Some(id.to_string()),
        kind: Some(kind.to_string()),
        status: None,
        title: Some(format!("node {id}")),
        body: Some(format!("body of {id}")),
        body_replace: None,
        metadata: None,
        project_hash: Some(Some(project.to_string())),
        session_id: None,
        relations: None,
    })
    .unwrap();
}

/// A runner that answers the planner prompt with `plan` and the reviewer
/// prompt with `review`, chosen by the role sentence in each prompt.
pub(super) fn mock_runner(plan: String, review: &str) -> MaintenanceRunner {
    let review = review.to_string();
    Arc::new(move |_platform: String, _model: String, prompt: String| {
        let out = if prompt.contains("adversarial reviewer") {
            review.clone()
        } else {
            plan.clone()
        };
        Box::pin(async move { Ok(out) }) as Pin<Box<dyn Future<Output = Result<String>> + Send>>
    })
}

pub(super) fn archive_plan(id: &str) -> String {
    format!(r#"{{"operations":[{{"op":"archive","id":"{id}","rationale":"stale"}}]}}"#)
}

pub(super) fn lifecycle(db: &Database, id: &str) -> String {
    db.get_intelligence_node(id).unwrap().unwrap().lifecycle
}

fn edges(db: &Database) -> i64 {
    db.intelligence_edge_count_for_tests()
}

/// Confirm a proposed run, as the operator does.
pub(super) fn confirm(db: &Database, run_id: &str) {
    db.maintenance_confirm(run_id, chrono::Utc::now().timestamp())
        .unwrap();
}

pub(super) fn statuses(db: &Database, project: &str) -> Vec<String> {
    db.list_maintenance_runs(project)
        .unwrap()
        .into_iter()
        .map(|run| run.status)
        .collect()
}

#[tokio::test]
async fn approved_plan_is_applied_and_logged() {
    let (_dir, db) = test_db();
    put(&db, "a", PROJECT, &[]);
    let runner = mock_runner(archive_plan("a"), APPROVED);
    let outcome = run_maintenance(&db, &CanopyConfig::default(), &runner, PROJECT, "volume")
        .await
        .unwrap()
        .remove(0);
    assert_eq!(outcome.status, RUN_PROPOSED);
    assert_eq!(
        lifecycle(&db, "a"),
        LIFECYCLE_ACTIVE,
        "a proposal changes no node"
    );
    assert_eq!(statuses(&db, PROJECT), vec![RUN_PROPOSED.to_string()]);
    confirm(&db, &outcome.run_id);
    assert_eq!(lifecycle(&db, "a"), "archived");
    assert_eq!(statuses(&db, PROJECT), vec![RUN_APPLIED.to_string()]);
    let run = &db.list_maintenance_runs(PROJECT).unwrap()[0];
    assert!(run.pre_image_json.contains(LIFECYCLE_ACTIVE));
    assert!(run.diff_json.contains("archive: a"));
}

#[tokio::test]
async fn review_rejection_leaves_zero_mutations() {
    let (_dir, db) = test_db();
    put(&db, "a", PROJECT, &[]);
    let runner = mock_runner(archive_plan("a"), REJECTED);
    let outcome = run_maintenance(&db, &CanopyConfig::default(), &runner, PROJECT, "volume")
        .await
        .unwrap()
        .remove(0);
    assert_eq!(outcome.status, RUN_REJECTED_REVIEW);
    assert_eq!(lifecycle(&db, "a"), LIFECYCLE_ACTIVE);
    assert_eq!(edges(&db), 0);
    assert_eq!(
        statuses(&db, PROJECT),
        vec![RUN_REJECTED_REVIEW.to_string()]
    );
    let run = &db.list_maintenance_runs(PROJECT).unwrap()[0];
    assert_eq!(run.verdict, "rejected");
    assert!(run.review_notes.contains("loses data"));
}

#[tokio::test]
async fn cross_project_id_rejected_with_zero_mutations() {
    let (_dir, db) = test_db();
    put(&db, "a", PROJECT, &[]);
    put(&db, "x", OTHER, &[]);
    let plan = r#"{"operations":[{"op":"archive","id":"a","rationale":"stale"},{"op":"archive","id":"x","rationale":"stale"}]}"#;
    let runner = mock_runner(plan.to_string(), APPROVED);
    let outcome = run_maintenance(&db, &CanopyConfig::default(), &runner, PROJECT, "manual")
        .await
        .unwrap()
        .remove(0);
    assert_eq!(outcome.status, RUN_REJECTED_DRY_RUN);
    assert_eq!(lifecycle(&db, "a"), LIFECYCLE_ACTIVE);
    assert_eq!(lifecycle(&db, "x"), LIFECYCLE_ACTIVE);
    assert_eq!(edges(&db), 0);
    assert_eq!(
        statuses(&db, PROJECT),
        vec![RUN_REJECTED_DRY_RUN.to_string()]
    );
}

#[tokio::test]
async fn replacement_cycle_rejected_with_zero_mutations() {
    let (_dir, db) = test_db();
    put(&db, "a", PROJECT, &[]);
    put(&db, "b", PROJECT, &[]);
    db.supersede_intelligence_node("a", "b").unwrap();
    let edges_before = edges(&db);
    let plan =
        r#"{"operations":[{"op":"supersede","old_id":"b","new_id":"a","rationale":"swap"}]}"#;
    let runner = mock_runner(plan.to_string(), APPROVED);
    let outcome = run_maintenance(&db, &CanopyConfig::default(), &runner, PROJECT, "manual")
        .await
        .unwrap()
        .remove(0);
    assert_eq!(outcome.status, RUN_REJECTED_DRY_RUN);
    assert_eq!(lifecycle(&db, "b"), LIFECYCLE_ACTIVE);
    assert_eq!(edges(&db), edges_before);
    assert_eq!(
        statuses(&db, PROJECT),
        vec![RUN_REJECTED_DRY_RUN.to_string()]
    );
}

#[tokio::test]
async fn compact_is_applied_with_provenance_and_pre_image() {
    let (_dir, db) = test_db();
    put(&db, "a", PROJECT, &[]);
    put(&db, "b", PROJECT, &[]);
    let plan = r#"{"operations":[{"op":"compact","source_ids":["a","b"],"replacement":{"kind":"fact","title":"merged","body":"merged body"},"rationale":"merge"}]}"#;
    let runner = mock_runner(plan.to_string(), APPROVED);
    let outcome = run_maintenance(&db, &CanopyConfig::default(), &runner, PROJECT, "volume")
        .await
        .unwrap()
        .remove(0);
    assert_eq!(outcome.status, RUN_PROPOSED);
    confirm(&db, &outcome.run_id);
    assert_eq!(lifecycle(&db, "a"), "archived");
    assert_eq!(lifecycle(&db, "b"), "archived");
    assert_eq!(edges(&db), 2);
    let run = &db.list_maintenance_runs(PROJECT).unwrap()[0];
    assert!(run.diff_json.contains("compact:"));
    // The pre-image names everything a rollback needs: both lifecycles,
    // the created node and both provenance edges.
    let pre: serde_json::Value = serde_json::from_str(&run.pre_image_json).unwrap();
    assert_eq!(pre["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(pre["added_edges"].as_array().unwrap().len(), 2);
    assert_eq!(pre["created_nodes"].as_array().unwrap().len(), 1);
    assert!(run.pre_image_json.contains("evidence_for"));
}

#[tokio::test]
async fn supersede_is_applied_and_pre_image_names_the_edge() {
    let (_dir, db) = test_db();
    put(&db, "a", PROJECT, &[]);
    put(&db, "b", PROJECT, &[]);
    let plan = r#"{"operations":[{"op":"supersede","old_id":"a","new_id":"b","rationale":"b replaces a"}]}"#;
    let runner = mock_runner(plan.to_string(), APPROVED);
    let outcome = run_maintenance(&db, &CanopyConfig::default(), &runner, PROJECT, "manual")
        .await
        .unwrap()
        .remove(0);
    assert_eq!(outcome.status, RUN_PROPOSED);
    confirm(&db, &outcome.run_id);
    assert_eq!(lifecycle(&db, "a"), "superseded");
    assert_eq!(edges(&db), 1);
    let run = &db.list_maintenance_runs(PROJECT).unwrap()[0];
    assert!(run.pre_image_json.contains("superseded_by"));
}

#[test]
fn dry_run_rejects_a_relation_outside_the_plan_vocabulary() {
    let (_dir, db) = test_db();
    put(&db, "a", PROJECT, &[]);
    put(&db, "b", PROJECT, &[]);
    // Built by hand to bypass the planner-output parser: only `supersede`
    // may create a `superseded_by` edge.
    let plan = MaintenancePlan {
        operations: vec![MaintenanceOp::AddRelation {
            from_id: "a".to_string(),
            to_id: "b".to_string(),
            relation: "superseded_by".to_string(),
            rationale: "x".to_string(),
        }],
    };
    assert!(db.maintenance_dry_run(PROJECT, &plan).is_err());
    assert_eq!(edges(&db), 0);
    assert!(statuses(&db, PROJECT).is_empty());
}

/// The planner prompt carries the telemetry digest as read-only input: the
/// test fails when the digest is no longer passed to the planner.
#[tokio::test]
async fn planner_prompt_carries_read_only_telemetry() {
    let (_dir, db) = test_db();
    put(&db, "tele-a", PROJECT, &[]);
    put(&db, "tele-b", PROJECT, &[]);
    let now = chrono::Utc::now().timestamp();
    for _ in 0..3 {
        db.record_query_event(&hit_event(&["tele-a"]), now).unwrap();
    }
    let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let runner = capturing_runner(archive_plan("tele-b"), APPROVED, &seen);
    let outcome = run_maintenance(&db, &CanopyConfig::default(), &runner, PROJECT, "volume")
        .await
        .unwrap()
        .remove(0);
    assert_eq!(outcome.status, RUN_PROPOSED);
    confirm(&db, &outcome.run_id);
    let prompt = seen.lock().unwrap().clone();
    assert!(
        prompt.contains("Telemetry (read-only"),
        "the planner must see the telemetry block"
    );
    assert!(
        prompt.contains("- tele-a hits=3"),
        "the digest must rank the queried node: {prompt}"
    );
}

/// An applied run re-pins the light snapshot. `snap-c` is archived by the
/// plan while new hits favour `snap-b`: without the post-run refresh the
/// stored order would still put `snap-a` first.
#[tokio::test]
async fn applied_run_refreshes_light_snapshot() {
    let (_dir, db) = test_db();
    put(&db, "snap-a", PROJECT, &[]);
    put(&db, "snap-b", PROJECT, &[]);
    put(&db, "snap-c", PROJECT, &[]);
    let now = chrono::Utc::now().timestamp();
    for _ in 0..3 {
        db.record_query_event(&hit_event(&["snap-a"]), now).unwrap();
    }
    db.refresh_light_snapshot(PROJECT, now).unwrap();
    assert_eq!(pinned_ids(&db, now)[0], "snap-a");

    for _ in 0..5 {
        db.record_query_event(&hit_event(&["snap-b"]), now).unwrap();
    }
    let runner = mock_runner(archive_plan("snap-c"), APPROVED);
    let outcome = run_maintenance(&db, &CanopyConfig::default(), &runner, PROJECT, "volume")
        .await
        .unwrap()
        .remove(0);
    assert_eq!(outcome.status, RUN_PROPOSED);
    confirm(&db, &outcome.run_id);
    assert_eq!(
        pinned_ids(&db, now),
        vec!["snap-b".to_string(), "snap-a".to_string()],
        "an applied run must re-pin the snapshot"
    );
}

/// One hit event for `ids`, stamped by the caller.
fn hit_event(ids: &[&str]) -> crate::db::intelligence::telemetry::QueryEvent {
    crate::db::intelligence::telemetry::QueryEvent {
        project_hash: PROJECT.to_string(),
        tool: "intelligence_search".to_string(),
        query_text: "q".to_string(),
        seed_nodes: Vec::new(),
        visited_nodes: ids.iter().map(|id| id.to_string()).collect(),
        traversed_edges: Vec::new(),
        hit_count: ids.len(),
    }
}

/// Pinned light ids for the project, in stored order.
fn pinned_ids(db: &Database, now: i64) -> Vec<String> {
    db.list_pinned_light_knowledge(PROJECT, 10, now)
        .unwrap()
        .into_iter()
        .map(|node| node.id)
        .collect()
}

/// Like [`mock_runner`] but records the planner prompt for assertions.
fn capturing_runner(
    plan: String,
    review: &str,
    seen: &std::sync::Arc<std::sync::Mutex<String>>,
) -> MaintenanceRunner {
    let review = review.to_string();
    let seen = std::sync::Arc::clone(seen);
    std::sync::Arc::new(move |_platform: String, _model: String, prompt: String| {
        let out = if prompt.contains("adversarial reviewer") {
            review.clone()
        } else {
            *seen.lock().unwrap() = prompt;
            plan.clone()
        };
        Box::pin(async move { Ok(out) }) as Pin<Box<dyn Future<Output = Result<String>> + Send>>
    })
}

#[test]
fn should_maintain_table() {
    const DAY: i64 = 86_400;
    let now = 1_000_000_000_i64;
    // (changed, threshold, now, last_run_at, expected)
    let cases: [(u64, u32, i64, i64, bool); 8] = [
        (4, 5, now, 0, false),
        (5, 5, now, 0, true),
        (0, 0, now, 0, false),
        (1, 0, now, 0, true),
        (1, 50, now, 0, false),
        (1, 50, now, now - 8 * DAY, true),
        (1, 50, now, now - 2 * DAY, false),
        (0, 50, now, now - 8 * DAY, false),
    ];
    for (changed, threshold, now_secs, last, want) in cases {
        assert_eq!(
            should_maintain(changed, threshold, now_secs, last),
            want,
            "changed {changed}, threshold {threshold}, last run {last}"
        );
    }
}

#[test]
fn reviewer_only_approves_the_exact_verdict() {
    assert!(read_review(APPROVED).approved);
    assert!(!read_review(REJECTED).approved);
    assert!(!read_review(r#"{"verdict":"Approved"}"#).approved);
    assert_eq!(read_review("not json").verdict, "invalid");
}

#[test]
fn plan_schema_has_no_delete_and_no_unknown_fields() {
    assert!(parse_plan(r#"{"operations":[{"op":"delete","id":"a","rationale":"x"}]}"#).is_err());
    assert!(
        parse_plan(r#"{"operations":[{"op":"archive","id":"a","rationale":"x","extra":1}]}"#)
            .is_err()
    );
    assert!(parse_plan(r#"{"operations":[{"op":"archive","id":"a","rationale":""}]}"#).is_err());
    assert!(parse_plan(&archive_plan("a")).is_ok());
}

#[test]
fn project_nodes_ignore_newer_nodes_of_other_projects() {
    let (_dir, db) = test_db();
    for i in 0..40 {
        put(&db, &format!("m{i}"), "mine", &[]);
    }
    for i in 0..600 {
        put(&db, &format!("o{i}"), "other", &[]);
    }
    let nodes = db.list_project_active_nodes("mine").unwrap();
    assert_eq!(nodes.len(), 40);
    assert!(nodes
        .iter()
        .all(|node| node.project_hash.as_deref() == Some("mine")));
}

#[test]
fn archived_nodes_of_project_are_not_returned() {
    let (_dir, db) = test_db();
    put(&db, "a1", "mine", &[]);
    put(&db, "a2", "mine", &[]);
    assert!(db.archive_intelligence_node("a1").unwrap());
    let ids: Vec<String> = db
        .list_project_active_nodes("mine")
        .unwrap()
        .into_iter()
        .map(|node| node.id)
        .collect();
    assert_eq!(ids, vec!["a2".to_string()]);
}

#[test]
fn project_without_nodes_returns_empty() {
    let (_dir, db) = test_db();
    put(&db, "o1", "other", &[]);
    assert!(db.list_project_active_nodes("none").unwrap().is_empty());
}

/// A node whose body is `body` exactly, so prompt checks match its token.
pub(super) fn put_body(db: &Database, id: &str, body: &str) {
    db.upsert_intelligence_node(IntelligenceNodeInput {
        id: Some(id.to_string()),
        kind: Some("fact".to_string()),
        status: None,
        title: Some(format!("node {id}")),
        body: Some(body.to_string()),
        body_replace: None,
        metadata: None,
        project_hash: Some(Some(PROJECT.to_string())),
        session_id: None,
        relations: None,
    })
    .unwrap();
}

/// The reviewer prompt built for `plan_json` over the project's nodes.
async fn reviewer_prompt(db: &Database, plan_json: &str) -> String {
    let seen = Arc::new(std::sync::Mutex::new(String::new()));
    let sink = Arc::clone(&seen);
    let plan = plan_json.to_string();
    let runner: MaintenanceRunner =
        Arc::new(move |_platform: String, _model: String, prompt: String| {
            let out = if prompt.contains("adversarial reviewer") {
                *sink.lock().unwrap() = prompt;
                APPROVED.to_string()
            } else {
                plan.clone()
            };
            Box::pin(async move { Ok(out) }) as Pin<Box<dyn Future<Output = Result<String>> + Send>>
        });
    run_maintenance(db, &CanopyConfig::default(), &runner, PROJECT, "volume")
        .await
        .unwrap();
    let prompt = seen.lock().unwrap().clone();
    prompt
}

#[tokio::test]
async fn reviewer_prompt_names_only_the_plan_nodes() {
    let (_dir, db) = test_db();
    for i in 0..30 {
        put_body(&db, &format!("n-{i:02}"), &format!("BODY-{i:02}-ZQX"));
    }
    let plan = r#"{"operations":[{"op":"compact","source_ids":["n-00","n-01"],"replacement":{"kind":"fact","title":"T","body":"PROPOSED-ZQX"},"rationale":"merge"},{"op":"supersede","old_id":"n-02","new_id":"n-03","rationale":"newer"},{"op":"archive","id":"n-04","rationale":"stale"},{"op":"add_relation","from_id":"n-05","to_id":"n-06","relation":"extends","rationale":"links"}]}"#;
    let prompt = reviewer_prompt(&db, plan).await;
    for i in 0..7 {
        assert!(
            prompt.contains(&format!("BODY-{i:02}-ZQX")),
            "named node {i} must show its body: {prompt}"
        );
    }
    for i in 7..30 {
        assert!(
            !prompt.contains(&format!("BODY-{i:02}-ZQX")),
            "unnamed node {i} must not be printed: {prompt}"
        );
    }
    for (n, tag) in ["compact", "supersede", "archive", "add_relation"]
        .iter()
        .enumerate()
    {
        assert!(
            prompt.contains(&format!("Operation {} ({tag}):", n + 1)),
            "operation {} must be headed: {prompt}",
            n + 1
        );
    }
}

#[test]
fn reviewer_prompt_flags_an_unknown_id() {
    let (_dir, db) = test_db();
    put_body(&db, "known", "BODY-KNOWN-ZQX");
    let plan = r#"{"operations":[{"op":"archive","id":"ghost-1","rationale":"stale"}]}"#;
    let plan = parse_plan(plan).unwrap();
    let nodes = db.list_project_active_nodes(PROJECT).unwrap();
    let prompt = build_reviewer_prompt(&plan, &nodes);
    assert!(
        prompt.contains("  Node ghost-1: not found in this project"),
        "an unknown id must be flagged: {prompt}"
    );
    assert!(!prompt.contains("BODY-KNOWN-ZQX"));
}

#[tokio::test]
async fn unknown_id_is_rejected_by_the_dry_run_before_the_reviewer() {
    let (_dir, db) = test_db();
    put_body(&db, "known", "BODY-KNOWN-ZQX");
    let plan = r#"{"operations":[{"op":"archive","id":"ghost-1","rationale":"stale"}]}"#;
    let run = dry_run_rejection(&db, plan).await;
    assert!(
        run.review_notes.contains("ghost-1"),
        "the dry run must name the unknown id: {}",
        run.review_notes
    );
    assert_eq!(run.verdict, "");
}

#[tokio::test]
async fn reviewer_prompt_prints_the_compact_replacement() {
    let (_dir, db) = test_db();
    put_body(&db, "s-1", "BODY-S1-ZQX");
    put_body(&db, "s-2", "BODY-S2-ZQX");
    let plan = r#"{"operations":[{"op":"compact","source_ids":["s-1","s-2"],"replacement":{"kind":"fact","title":"T-ZQX","body":"NEW-BODY-ZQX"},"rationale":"merge"}]}"#;
    let prompt = reviewer_prompt(&db, plan).await;
    assert!(
        prompt.contains("  Proposed new node [fact] T-ZQX\n  Body: NEW-BODY-ZQX\n"),
        "a compact must print its proposed node: {prompt}"
    );
}

#[tokio::test]
async fn reviewer_prompt_prints_an_empty_body_as_empty() {
    let (_dir, db) = test_db();
    put_body(&db, "blank", "");
    let plan = r#"{"operations":[{"op":"archive","id":"blank","rationale":"stale"}]}"#;
    let prompt = reviewer_prompt(&db, plan).await;
    assert!(
        prompt.contains("  - blank [fact] node blank: (empty)\n"),
        "an empty body must print as (empty): {prompt}"
    );
}

const EVIDENCE_LINE: &str = "No dead-node evidence yet: telemetry covers less than 30 days.";

fn digest_with_dead(window_complete: bool, dead: &[&str]) -> TelemetryDigest {
    TelemetryDigest {
        project_hash: PROJECT.to_string(),
        dead_nodes: dead.iter().map(|id| id.to_string()).collect(),
        window_complete,
        ..TelemetryDigest::default()
    }
}

#[test]
fn dead_block_states_no_evidence_while_the_window_is_incomplete() {
    let block = telemetry_block(&digest_with_dead(false, &[]));
    assert!(
        block.contains(&format!(
            "Dead nodes (no hit in 30 days):\n{EVIDENCE_LINE}\n"
        )),
        "an incomplete window must say so under the dead-node header: {block}"
    );
}

#[test]
fn dead_block_lists_ids_when_the_window_is_complete() {
    let block = telemetry_block(&digest_with_dead(true, &["old-a", "old-b"]));
    assert!(
        block.ends_with("Dead nodes (no hit in 30 days):\n- old-a\n- old-b\n"),
        "complete telemetry lists the dead ids: {block}"
    );
    assert!(!block.contains(EVIDENCE_LINE));
}

#[test]
fn dead_block_is_empty_under_the_header_when_complete_and_nothing_is_dead() {
    let block = telemetry_block(&digest_with_dead(true, &[]));
    assert!(
        block.ends_with("Dead nodes (no hit in 30 days):\n"),
        "nothing follows the header: {block}"
    );
    assert!(!block.contains(EVIDENCE_LINE));
}

#[test]
fn planner_prompt_tells_the_planner_to_archive_only_named_dead_nodes() {
    assert!(PLANNER_PROMPT
        .contains("Archive a node as dead only when the Dead nodes list below names it."));
}

/// Plans a dry run must refuse: the run is recorded as `rejected_dry_run`,
/// the caller gets that status back, and this returns the audit row.
async fn dry_run_rejection(db: &Database, plan: &str) -> MaintenanceRunRecord {
    let runner = mock_runner(plan.to_string(), APPROVED);
    let outcome = run_maintenance(db, &CanopyConfig::default(), &runner, PROJECT, "manual")
        .await
        .unwrap()
        .remove(0);
    assert_eq!(outcome.status, RUN_REJECTED_DRY_RUN);
    db.list_maintenance_runs(PROJECT).unwrap().remove(0)
}

#[tokio::test]
async fn compact_of_project_nodes_of_two_projects_is_rejected() {
    let (_dir, db) = test_db();
    put_kind(&db, "pa", PROJECT, "project");
    put_kind(&db, "pb", OTHER, "project");
    let plan = r#"{"operations":[{"op":"compact","source_ids":["pa","pb"],"replacement":{"kind":"fact","title":"merged","body":"merged body"},"rationale":"merge"}]}"#;
    let run = dry_run_rejection(&db, plan).await;
    assert_eq!(run.status, RUN_REJECTED_DRY_RUN);
    assert!(
        run.review_notes.contains("project node 'pa'"),
        "the rejection must name the project node: {}",
        run.review_notes
    );
    assert_eq!(lifecycle(&db, "pa"), LIFECYCLE_ACTIVE);
    assert_eq!(lifecycle(&db, "pb"), LIFECYCLE_ACTIVE);
    assert_eq!(edges(&db), 0);
    assert_eq!(
        statuses(&db, PROJECT),
        vec![RUN_REJECTED_DRY_RUN.to_string()]
    );
}

#[tokio::test]
async fn supersede_of_a_node_of_another_project_is_rejected() {
    let (_dir, db) = test_db();
    put(&db, "a", PROJECT, &[]);
    put(&db, "x", OTHER, &[]);
    let plan =
        r#"{"operations":[{"op":"supersede","old_id":"a","new_id":"x","rationale":"replace"}]}"#;
    let run = dry_run_rejection(&db, plan).await;
    assert!(
        run.review_notes.contains("node 'x' from another project"),
        "the rejection must name the foreign node: {}",
        run.review_notes
    );
    assert_eq!(lifecycle(&db, "a"), LIFECYCLE_ACTIVE);
    assert_eq!(lifecycle(&db, "x"), LIFECYCLE_ACTIVE);
    assert_eq!(edges(&db), 0);
    assert_eq!(
        statuses(&db, PROJECT),
        vec![RUN_REJECTED_DRY_RUN.to_string()]
    );
}

#[tokio::test]
async fn add_relation_to_a_node_of_another_project_is_rejected() {
    let (_dir, db) = test_db();
    put(&db, "a", PROJECT, &[]);
    put(&db, "x", OTHER, &[]);
    let plan = r#"{"operations":[{"op":"add_relation","from_id":"a","to_id":"x","relation":"extends","rationale":"link"}]}"#;
    let run = dry_run_rejection(&db, plan).await;
    assert!(
        run.review_notes.contains("node 'x' from another project"),
        "the rejection must name the foreign node: {}",
        run.review_notes
    );
    assert_eq!(edges(&db), 0);
    assert_eq!(lifecycle(&db, "a"), LIFECYCLE_ACTIVE);
    assert_eq!(
        statuses(&db, PROJECT),
        vec![RUN_REJECTED_DRY_RUN.to_string()]
    );
}

#[tokio::test]
async fn archive_of_a_project_node_is_rejected() {
    let (_dir, db) = test_db();
    put_kind(&db, "root", PROJECT, "project");
    let run = dry_run_rejection(&db, &archive_plan("root")).await;
    assert!(
        run.review_notes.contains("project node 'root'"),
        "the rejection must name the project node: {}",
        run.review_notes
    );
    assert_eq!(lifecycle(&db, "root"), LIFECYCLE_ACTIVE);
    assert_eq!(edges(&db), 0);
    assert_eq!(
        statuses(&db, PROJECT),
        vec![RUN_REJECTED_DRY_RUN.to_string()]
    );
}

#[tokio::test]
async fn plan_naming_a_missing_id_is_rejected() {
    let (_dir, db) = test_db();
    put(&db, "a", PROJECT, &[]);
    let run = dry_run_rejection(&db, &archive_plan("ghost")).await;
    assert!(
        run.review_notes.contains("missing node 'ghost'"),
        "the rejection must name the missing id: {}",
        run.review_notes
    );
    assert_eq!(lifecycle(&db, "a"), LIFECYCLE_ACTIVE);
    assert_eq!(edges(&db), 0);
    assert_eq!(
        statuses(&db, PROJECT),
        vec![RUN_REJECTED_DRY_RUN.to_string()]
    );
}

#[tokio::test]
async fn planner_prompt_omits_project_nodes() {
    let (_dir, db) = test_db();
    put_kind(&db, "root-PROJ-ZQX", PROJECT, "project");
    put(&db, "a", PROJECT, &[]);
    let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let runner = capturing_runner(archive_plan("a"), APPROVED, &seen);
    let outcome = run_maintenance(&db, &CanopyConfig::default(), &runner, PROJECT, "volume")
        .await
        .unwrap()
        .remove(0);
    assert_eq!(outcome.status, RUN_PROPOSED);
    confirm(&db, &outcome.run_id);
    let prompt = seen.lock().unwrap().clone();
    assert!(
        prompt.contains("- a [fact]"),
        "the fact must be listed: {prompt}"
    );
    assert!(
        !prompt.contains("root-PROJ-ZQX"),
        "the planner prompt must not carry a project node: {prompt}"
    );
}

#[tokio::test]
async fn compact_of_three_facts_of_the_project_is_applied() {
    let (_dir, db) = test_db();
    put(&db, "f1", PROJECT, &[]);
    put(&db, "f2", PROJECT, &[]);
    put(&db, "f3", PROJECT, &[]);
    let plan = r#"{"operations":[{"op":"compact","source_ids":["f1","f2","f3"],"replacement":{"kind":"fact","title":"merged","body":"merged body"},"rationale":"merge"}]}"#;
    let runner = mock_runner(plan.to_string(), APPROVED);
    let outcome = run_maintenance(&db, &CanopyConfig::default(), &runner, PROJECT, "volume")
        .await
        .unwrap()
        .remove(0);
    assert_eq!(outcome.status, RUN_PROPOSED);
    confirm(&db, &outcome.run_id);
    for id in ["f1", "f2", "f3"] {
        assert_eq!(lifecycle(&db, id), "archived");
    }
    assert_eq!(statuses(&db, PROJECT), vec![RUN_APPLIED.to_string()]);
}
