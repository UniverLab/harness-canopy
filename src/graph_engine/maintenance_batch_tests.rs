//! Batching, clipping and size-bound tests for the maintenance pipeline:
//! multi-batch runs, the prompt byte limit, clipped nodes, and the drop and
//! fit rules. Helpers come from `maintenance_tests`.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use anyhow::{anyhow, Result};

use super::maintenance::{run_maintenance, MaintenanceRunner, PLANNER_PROMPT};
use super::maintenance_batches::{
    fit_reviewer, plan_batches, render_planner_prompt, NODE_BODY_CLIP, NODE_TITLE_CLIP,
    PROMPT_BYTE_LIMIT,
};
use super::maintenance_tests::{
    archive_plan, lifecycle, mock_runner, put, put_body, statuses, test_db, APPROVED,
    LIFECYCLE_ACTIVE, PROJECT,
};
use crate::db::intelligence::maintenance::{
    MaintenanceRunRecord, RUN_PROPOSED, RUN_REJECTED_DRY_RUN,
};
use crate::db::intelligence::telemetry::{CoAccessPair, HitCount, TelemetryDigest};
use crate::db::intelligence::IntelligenceNodeInput;
use crate::db::Database;
use crate::domain::canopy_config::CanopyConfig;
use crate::domain::maintenance_plan::{MaintenanceOp, MaintenancePlan};

// ---- batching, clipping and size bounds ----------------------------------

const CLIP_SENTENCE: &str = "A node whose body ends with …[clipped] was shown cut; for it propose only archive, add_relation, or supersede with it as new_id, each with a rationale, and never use it in compact or as old_id of supersede.";

type Seen = Arc<std::sync::Mutex<Vec<String>>>;

/// A runner that records every prompt and answers it with `answer`.
fn recording_runner<F>(answer: F) -> (MaintenanceRunner, Seen)
where
    F: Fn(&str) -> Result<String> + Send + Sync + 'static,
{
    let seen: Seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let runner: MaintenanceRunner =
        Arc::new(move |_platform: String, _model: String, prompt: String| {
            let out = answer(&prompt);
            sink.lock().unwrap().push(prompt);
            Box::pin(async move { out }) as Pin<Box<dyn Future<Output = Result<String>> + Send>>
        });
    (runner, seen)
}

/// The id of the first node line of a planner prompt.
fn first_node_id(prompt: &str) -> String {
    let line = prompt
        .lines()
        .find(|l| l.starts_with("- ") && l.contains(" ["))
        .expect("a planner prompt lists nodes");
    line[2..].split(' ').next().unwrap().to_string()
}

/// Archives the first node of each planner prompt; approves every review.
fn archive_first(prompt: &str) -> Result<String> {
    if prompt.contains("adversarial reviewer") {
        return Ok(APPROVED.to_string());
    }
    Ok(archive_plan(&first_node_id(prompt)))
}

fn put_titled(db: &Database, id: &str, title: &str, body: &str) {
    db.upsert_intelligence_node(IntelligenceNodeInput {
        id: Some(id.to_string()),
        kind: Some("fact".to_string()),
        status: None,
        title: Some(title.to_string()),
        body: Some(body.to_string()),
        body_replace: None,
        metadata: None,
        project_hash: Some(Some(PROJECT.to_string())),
        session_id: None,
        relations: None,
    })
    .unwrap();
}

fn active_nodes(db: &Database) -> Vec<crate::db::intelligence::IntelligenceNodeRecord> {
    db.list_project_active_nodes(PROJECT).unwrap()
}

fn run_by_id(db: &Database, run_id: &str) -> MaintenanceRunRecord {
    db.list_maintenance_runs(PROJECT)
        .unwrap()
        .into_iter()
        .find(|run| run.id == run_id)
        .expect("the run is recorded")
}

#[tokio::test]
async fn large_project_runs_in_batches_that_each_fit_one_prompt() {
    let (_dir, db) = test_db();
    for i in 0..500 {
        put_body(&db, &format!("n-{i:03}"), &"x".repeat(1800));
    }
    let batches = plan_batches(&active_nodes(&db), &TelemetryDigest::default());
    assert!(
        batches.len() > 1,
        "500 nodes of 1800 bytes need several batches"
    );
    let mut ids: Vec<String> = batches.iter().flatten().map(|n| n.id.clone()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 500, "every node appears in exactly one batch");
    let (runner, seen) = recording_runner(archive_first);
    let outcomes = run_maintenance(&db, &CanopyConfig::default(), &runner, PROJECT, "manual")
        .await
        .unwrap();
    assert_eq!(outcomes.len(), batches.len(), "one run per batch");
    assert_eq!(statuses(&db, PROJECT).len(), batches.len());
    for prompt in seen.lock().unwrap().iter() {
        assert!(
            prompt.len() <= PROMPT_BYTE_LIMIT,
            "prompt too large: {}",
            prompt.len()
        );
    }
}

#[test]
fn a_batch_telemetry_names_only_its_own_ids() {
    let (_dir, db) = test_db();
    put(&db, "in-a", PROJECT, &[]);
    put(&db, "in-b", PROJECT, &[]);
    put(&db, "out-c", PROJECT, &[]);
    let batch: Vec<_> = active_nodes(&db)
        .into_iter()
        .filter(|node| node.id != "out-c")
        .collect();
    let digest = TelemetryDigest {
        project_hash: PROJECT.to_string(),
        top_queried: vec![
            HitCount {
                node_id: "in-a".to_string(),
                hits: 5,
            },
            HitCount {
                node_id: "out-c".to_string(),
                hits: 9,
            },
        ],
        co_access: vec![
            CoAccessPair {
                first: "in-a".to_string(),
                second: "in-b".to_string(),
                queries: 4,
            },
            CoAccessPair {
                first: "in-a".to_string(),
                second: "out-c".to_string(),
                queries: 7,
            },
        ],
        dead_nodes: vec!["in-b".to_string(), "out-c".to_string()],
        window_complete: true,
    };
    let prompt = render_planner_prompt(&batch, &digest);
    let telemetry = &prompt[prompt
        .find("Telemetry (read-only")
        .expect("the telemetry block is rendered")..];
    assert!(telemetry.contains("- in-a hits=5\n"), "{telemetry}");
    assert!(
        telemetry.contains("- in-a + in-b queries=4\n"),
        "{telemetry}"
    );
    assert!(telemetry.contains("- in-b\n"), "{telemetry}");
    assert!(
        !telemetry.contains("out-c"),
        "ids outside the batch stay out of its telemetry: {telemetry}"
    );
}

#[test]
fn telemetry_alone_splits_a_batch_over_the_limit() {
    let (_dir, db) = test_db();
    for i in 0..40 {
        put_body(&db, &format!("t-{i:02}"), &"x".repeat(2000));
    }
    let nodes = active_nodes(&db);
    assert_eq!(plan_batches(&nodes, &TelemetryDigest::default()).len(), 1);
    let co_access = (0..3000)
        .map(|i| {
            let first = i % 40;
            let second = (first + 1 + (i / 40) % 39) % 40;
            CoAccessPair {
                first: format!("t-{first:02}"),
                second: format!("t-{second:02}"),
                queries: 1,
            }
        })
        .collect();
    let digest = TelemetryDigest {
        project_hash: PROJECT.to_string(),
        co_access,
        window_complete: true,
        ..TelemetryDigest::default()
    };
    assert!(
        plan_batches(&nodes, &digest).len() > 1,
        "telemetry must count toward the limit"
    );
}

#[tokio::test]
async fn huge_title_and_body_are_clipped_inside_the_limit() {
    let (_dir, db) = test_db();
    put_titled(&db, "huge", &"T".repeat(150_000), &"B".repeat(50_000));
    let (runner, seen) = recording_runner(archive_first);
    run_maintenance(&db, &CanopyConfig::default(), &runner, PROJECT, "manual")
        .await
        .unwrap();
    let prompt = seen.lock().unwrap()[0].clone();
    assert!(prompt.len() <= PROMPT_BYTE_LIMIT);
    let title = format!("{}…", "T".repeat(NODE_TITLE_CLIP - 1));
    assert!(prompt.contains(&format!("- huge [fact] {title}: ")));
    assert!(!prompt.contains(&"T".repeat(NODE_TITLE_CLIP)));
    assert!(prompt.contains(&format!("{}…[clipped]", "B".repeat(NODE_BODY_CLIP))));
}

#[tokio::test]
async fn clipped_body_is_shown_cut_and_the_stored_node_is_unchanged() {
    let (_dir, db) = test_db();
    put_body(&db, "long", &"L".repeat(6000));
    let (runner, seen) = recording_runner(archive_first);
    run_maintenance(&db, &CanopyConfig::default(), &runner, PROJECT, "manual")
        .await
        .unwrap();
    let prompt = seen.lock().unwrap()[0].clone();
    assert!(prompt.contains(&format!("{}…[clipped]", "L".repeat(NODE_BODY_CLIP))));
    let stored = db.get_intelligence_node("long").unwrap().unwrap();
    assert_eq!(stored.body.len(), 6000);
}

/// Status and review notes of the single run of a plan on a project with a
/// clipped node `big` (6 000-character body) and a short node `small`.
async fn clipped_plan_outcome(plan: &str) -> (String, String) {
    let (_dir, db) = test_db();
    put_body(&db, "big", &"L".repeat(6000));
    put_body(&db, "small", "short body");
    let runner = mock_runner(plan.to_string(), APPROVED);
    let outcome = run_maintenance(&db, &CanopyConfig::default(), &runner, PROJECT, "manual")
        .await
        .unwrap()
        .remove(0);
    let run = run_by_id(&db, &outcome.run_id);
    (outcome.status, run.review_notes)
}

#[tokio::test]
async fn clipped_node_cannot_be_compacted_or_superseded_as_old_id() {
    let compact = r#"{"operations":[{"op":"compact","source_ids":["big","small"],"replacement":{"kind":"fact","title":"m","body":"merged"},"rationale":"merge"}]}"#;
    let (status, notes) = clipped_plan_outcome(compact).await;
    assert_eq!(status, RUN_REJECTED_DRY_RUN);
    assert!(
        notes.contains("'big'"),
        "the rejection names the node: {notes}"
    );
    let supersede_old = r#"{"operations":[{"op":"supersede","old_id":"big","new_id":"small","rationale":"newer"}]}"#;
    let (status, notes) = clipped_plan_outcome(supersede_old).await;
    assert_eq!(status, RUN_REJECTED_DRY_RUN);
    assert!(
        notes.contains("'big'"),
        "the rejection names the node: {notes}"
    );
}

#[tokio::test]
async fn clipped_node_may_be_new_id_archived_or_related() {
    let supersede_new = r#"{"operations":[{"op":"supersede","old_id":"small","new_id":"big","rationale":"newer"}]}"#;
    assert_eq!(clipped_plan_outcome(supersede_new).await.0, RUN_PROPOSED);
    let archive = r#"{"operations":[{"op":"archive","id":"big","rationale":"stale"}]}"#;
    assert_eq!(clipped_plan_outcome(archive).await.0, RUN_PROPOSED);
    let relate = r#"{"operations":[{"op":"add_relation","from_id":"big","to_id":"small","relation":"extends","rationale":"links"}]}"#;
    assert_eq!(clipped_plan_outcome(relate).await.0, RUN_PROPOSED);
}

#[test]
fn planner_prompt_carries_the_clipped_node_sentence() {
    assert!(PLANNER_PROMPT.contains(CLIP_SENTENCE));
}

#[tokio::test]
async fn empty_plan_after_the_drop_never_reaches_the_reviewer() {
    let (_dir, db) = test_db();
    for i in 0..500 {
        put_body(&db, &format!("n-{i:03}"), &"x".repeat(1800));
    }
    let batches = plan_batches(&active_nodes(&db), &TelemetryDigest::default());
    let target = batches[1][0].id.clone();
    let plan = archive_plan(&target);
    let (runner, seen) = recording_runner(move |prompt| {
        if prompt.contains("adversarial reviewer") {
            Ok(APPROVED.to_string())
        } else {
            Ok(plan.clone())
        }
    });
    let outcomes = run_maintenance(&db, &CanopyConfig::default(), &runner, PROJECT, "manual")
        .await
        .unwrap();
    let first = run_by_id(&db, &outcomes[0].run_id);
    assert_eq!(outcomes[0].status, RUN_REJECTED_DRY_RUN);
    assert_eq!(first.review_notes, format!("dropped operation 1: node '{target}' is outside this batch\nno operation left to review"));
    let reviewer_calls = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|p| p.contains("adversarial reviewer"))
        .count();
    assert_eq!(
        reviewer_calls, 1,
        "only the batch that holds the target is reviewed"
    );
}

#[tokio::test]
async fn operation_pairing_two_batches_is_dropped_and_noted() {
    let (_dir, db) = test_db();
    for i in 0..500 {
        put_body(&db, &format!("n-{i:03}"), &"x".repeat(1800));
    }
    let batches = plan_batches(&active_nodes(&db), &TelemetryDigest::default());
    let (from, to) = (batches[0][0].id.clone(), batches[1][0].id.clone());
    let plan = format!(
        r#"{{"operations":[{{"op":"add_relation","from_id":"{from}","to_id":"{to}","relation":"extends","rationale":"links"}}]}}"#
    );
    let runner = mock_runner(plan, APPROVED);
    let outcomes = run_maintenance(&db, &CanopyConfig::default(), &runner, PROJECT, "manual")
        .await
        .unwrap();
    let first = run_by_id(&db, &outcomes[0].run_id);
    assert_eq!(outcomes[0].status, RUN_REJECTED_DRY_RUN);
    assert!(first.review_notes.contains(&format!(
        "dropped operation 1: node '{to}' is outside this batch"
    )));
}

#[tokio::test]
async fn one_failing_batch_leaves_the_other_runs_recorded() {
    let (_dir, db) = test_db();
    for i in 0..500 {
        put_body(&db, &format!("n-{i:03}"), &"x".repeat(1800));
    }
    let batches = plan_batches(&active_nodes(&db), &TelemetryDigest::default());
    let failing = format!("- {} [", batches[0][0].id);
    let (runner, _seen) = recording_runner(move |prompt| {
        if prompt.contains(&failing) {
            Err(anyhow!("model down"))
        } else {
            archive_first(prompt)
        }
    });
    let outcomes = run_maintenance(&db, &CanopyConfig::default(), &runner, PROJECT, "manual")
        .await
        .unwrap();
    assert_eq!(outcomes.len(), batches.len());
    assert_eq!(outcomes[0].status, RUN_REJECTED_DRY_RUN);
    assert!(outcomes[1..].iter().all(|o| o.status == RUN_PROPOSED));
    assert_eq!(statuses(&db, PROJECT).len(), batches.len());
}

#[test]
fn reviewer_prompt_over_the_limit_loses_operations_from_the_end() {
    let (_dir, db) = test_db();
    put_body(&db, "big", &"x".repeat(5000));
    let nodes = active_nodes(&db);
    let plan = MaintenancePlan {
        operations: vec![
            MaintenanceOp::Archive {
                id: "big".to_string(),
                rationale: "stale".to_string(),
            };
            40
        ],
    };
    let fitted = fit_reviewer(&plan, &nodes).expect("the plan fits after drops");
    assert!(fitted.prompt.len() <= PROMPT_BYTE_LIMIT);
    let kept = fitted.plan.operations.len();
    assert!(
        kept > 1 && kept < 40,
        "some operations were dropped: kept {kept}"
    );
    assert_eq!(
        fitted.notes.len(),
        40 - kept,
        "each dropped operation is noted"
    );
}

#[tokio::test]
async fn single_operation_over_the_limit_is_recorded_as_too_large() {
    let (_dir, db) = test_db();
    put_body(&db, "s-1", "one");
    put_body(&db, "s-2", "two");
    let body = "P".repeat(120_000);
    let plan = format!(
        r#"{{"operations":[{{"op":"compact","source_ids":["s-1","s-2"],"replacement":{{"kind":"fact","title":"m","body":"{body}"}},"rationale":"merge"}}]}}"#
    );
    let (runner, seen) = recording_runner(move |prompt| {
        if prompt.contains("adversarial reviewer") {
            Ok(APPROVED.to_string())
        } else {
            Ok(plan.clone())
        }
    });
    let outcome = run_maintenance(&db, &CanopyConfig::default(), &runner, PROJECT, "manual")
        .await
        .unwrap()
        .remove(0);
    assert_eq!(outcome.status, RUN_REJECTED_DRY_RUN);
    assert_eq!(
        run_by_id(&db, &outcome.run_id).review_notes,
        "operation too large to review"
    );
    assert!(seen
        .lock()
        .unwrap()
        .iter()
        .all(|p| !p.contains("adversarial reviewer")));
    assert_eq!(lifecycle(&db, "s-1"), LIFECYCLE_ACTIVE);
}

#[tokio::test]
async fn project_without_nodes_returns_no_outcome_and_records_no_run() {
    let (_dir, db) = test_db();
    let (runner, seen) = recording_runner(archive_first);
    let outcomes = run_maintenance(&db, &CanopyConfig::default(), &runner, PROJECT, "manual")
        .await
        .unwrap();
    assert!(outcomes.is_empty());
    assert!(
        seen.lock().unwrap().is_empty(),
        "no model call without a node"
    );
    assert!(statuses(&db, PROJECT).is_empty());
}

#[tokio::test]
async fn small_project_is_one_batch_and_one_run() {
    let (_dir, db) = test_db();
    put(&db, "a", PROJECT, &[]);
    put(&db, "b", PROJECT, &[]);
    put(&db, "c", PROJECT, &[]);
    assert_eq!(
        plan_batches(&active_nodes(&db), &TelemetryDigest::default()).len(),
        1
    );
    let (runner, _seen) = recording_runner(archive_first);
    let outcomes = run_maintenance(&db, &CanopyConfig::default(), &runner, PROJECT, "manual")
        .await
        .unwrap();
    assert_eq!(outcomes.len(), 1);
}

#[tokio::test]
async fn zero_operation_plan_is_rejected_without_the_reviewer() {
    let (_dir, db) = test_db();
    put(&db, "a", PROJECT, &[]);
    let (runner, seen) = recording_runner(|prompt| {
        if prompt.contains("adversarial reviewer") {
            Ok(APPROVED.to_string())
        } else {
            Ok(r#"{"operations":[]}"#.to_string())
        }
    });
    let outcome = run_maintenance(&db, &CanopyConfig::default(), &runner, PROJECT, "manual")
        .await
        .unwrap()
        .remove(0);
    assert_eq!(outcome.status, RUN_REJECTED_DRY_RUN);
    assert_eq!(
        run_by_id(&db, &outcome.run_id).review_notes,
        "no operation left to review"
    );
    assert!(seen
        .lock()
        .unwrap()
        .iter()
        .all(|p| !p.contains("adversarial reviewer")));
}
