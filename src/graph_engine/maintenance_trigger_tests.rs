//! Trigger tests for `run_due_maintenance`: what counts as changed, the
//! seven-day floor, the no-model and per-project error paths, and the state a
//! run records. The pipeline itself is tested in `maintenance_tests`.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use anyhow::Result;

use super::maintenance::{run_due_maintenance, run_maintenance, MaintenanceRunner};
use super::maintenance_tests::{
    archive_plan, lifecycle, mock_runner, put, statuses, test_db, APPROVED, LIFECYCLE_ACTIVE,
    OTHER, PROJECT,
};
use crate::db::intelligence::maintenance::{RUN_APPLIED, RUN_PROPOSED, RUN_REJECTED_DRY_RUN};
use crate::domain::canopy_config::CanopyConfig;

const DAY_SECS: i64 = 86_400;
const EMPTY_PLAN: &str = r#"{"operations":[]}"#;

/// A config whose planner and reviewer both resolve to an active model.
fn configured() -> CanopyConfig {
    let mut cfg = CanopyConfig::default();
    cfg.internal_model.default.harness = "claude".to_string();
    cfg.internal_model.default.model = "test-model".to_string();
    cfg
}

/// Like [`mock_runner`] but counts every model call.
fn counting_runner(plan: &str, review: &str) -> (MaintenanceRunner, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let inner = mock_runner(plan.to_string(), review);
    let runner: MaintenanceRunner = Arc::new(move |platform, model, prompt| {
        counter.fetch_add(1, Ordering::SeqCst);
        inner(platform, model, prompt)
    });
    (runner, calls)
}

/// A runner whose every model call fails, counting the calls.
fn failing_runner(calls: &Arc<AtomicUsize>) -> MaintenanceRunner {
    let counter = Arc::clone(calls);
    Arc::new(move |_platform: String, _model: String, _prompt: String| {
        counter.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err(anyhow::anyhow!("model down")) })
            as Pin<Box<dyn Future<Output = Result<String>> + Send>>
    })
}

fn now_secs() -> i64 {
    chrono::Utc::now().timestamp()
}

#[tokio::test]
async fn unchanged_project_is_not_run_again() {
    let (_dir, db) = test_db();
    for i in 0..292 {
        put(&db, &format!("f{i}"), PROJECT, &[]);
    }
    let (runner, calls) = counting_runner(EMPTY_PLAN, APPROVED);
    let cfg = configured();
    run_due_maintenance(&db, &cfg, &runner).await.unwrap();
    let after_first = calls.load(Ordering::SeqCst);
    assert!(after_first > 0, "the first pass must run the project");
    run_due_maintenance(&db, &cfg, &runner).await.unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        after_first,
        "292 unchanged facts must not trigger another model call"
    );
}

#[tokio::test]
async fn twenty_changed_nodes_with_threshold_twenty_run() {
    let (_dir, db) = test_db();
    for i in 0..20 {
        put(&db, &format!("c{i}"), PROJECT, &[]);
    }
    let mut cfg = configured();
    cfg.maintenance.volume_threshold = 20;
    let (runner, calls) = counting_runner(EMPTY_PLAN, APPROVED);
    run_due_maintenance(&db, &cfg, &runner).await.unwrap();
    assert!(calls.load(Ordering::SeqCst) > 0);
}

#[tokio::test]
async fn one_change_runs_only_after_seven_days() {
    let (_dir, db) = test_db();
    put(&db, "c1", PROJECT, &[]);
    let (runner, calls) = counting_runner(EMPTY_PLAN, APPROVED);
    let cfg = configured();
    db.set_maintenance_state(PROJECT, now_secs() - 2 * DAY_SECS, 0)
        .unwrap();
    run_due_maintenance(&db, &cfg, &runner).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0, "2 days is below the floor");
    db.set_maintenance_state(PROJECT, now_secs() - 8 * DAY_SECS, 0)
        .unwrap();
    run_due_maintenance(&db, &cfg, &runner).await.unwrap();
    assert!(calls.load(Ordering::SeqCst) > 0, "8 days must run");
}

#[tokio::test]
async fn node_written_during_a_run_counts_for_the_next_run() {
    let (_dir, db) = test_db();
    put(&db, "a", PROJECT, &[]);
    let db = Arc::new(db);
    let writer = Arc::clone(&db);
    let runner: MaintenanceRunner = Arc::new(move |_platform, _model, prompt: String| {
        if !prompt.contains("adversarial reviewer") {
            put(&writer, "during", PROJECT, &[]);
        }
        Box::pin(async { Ok(EMPTY_PLAN.to_string()) })
            as Pin<Box<dyn Future<Output = Result<String>> + Send>>
    });
    run_maintenance(&db, &configured(), &runner, PROJECT, "manual")
        .await
        .unwrap();
    let state = db.get_maintenance_state(PROJECT).unwrap();
    assert_eq!(
        db.count_project_changed_since(PROJECT, state.seen_touched_at)
            .unwrap(),
        1,
        "the node written during the run must count as changed"
    );
}

#[tokio::test]
async fn failed_model_call_sets_state_and_is_not_retried() {
    let (_dir, db) = test_db();
    for i in 0..3 {
        put(&db, &format!("f{i}"), PROJECT, &[]);
    }
    let mut cfg = configured();
    cfg.maintenance.volume_threshold = 3;
    let calls = Arc::new(AtomicUsize::new(0));
    let runner = failing_runner(&calls);
    run_due_maintenance(&db, &cfg, &runner).await.unwrap();
    let after_first = calls.load(Ordering::SeqCst);
    assert!(after_first > 0);
    assert!(db.get_maintenance_state(PROJECT).unwrap().last_run_at != 0);
    run_due_maintenance(&db, &cfg, &runner).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), after_first);
}

#[tokio::test]
async fn without_a_configured_model_nothing_is_recorded() {
    let (_dir, db) = test_db();
    for i in 0..3 {
        put(&db, &format!("f{i}"), PROJECT, &[]);
    }
    let mut cfg = CanopyConfig::default();
    cfg.maintenance.volume_threshold = 1;
    let (runner, calls) = counting_runner(EMPTY_PLAN, APPROVED);
    let outcomes = run_due_maintenance(&db, &cfg, &runner).await.unwrap();
    assert!(outcomes.is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        db.get_maintenance_state(PROJECT).unwrap(),
        Default::default()
    );
    assert!(statuses(&db, PROJECT).is_empty());
}

#[tokio::test]
async fn failing_project_does_not_stop_the_next_one() {
    let (_dir, db) = test_db();
    for i in 0..3 {
        put(&db, &format!("a{i}"), PROJECT, &[]);
        put(&db, &format!("b{i}"), OTHER, &[]);
    }
    db.refuse_maintenance_runs_for_tests(PROJECT);
    let mut cfg = configured();
    cfg.maintenance.volume_threshold = 3;
    let (runner, _calls) = counting_runner(EMPTY_PLAN, APPROVED);
    let outcomes = run_due_maintenance(&db, &cfg, &runner).await.unwrap();
    assert_eq!(
        outcomes.len(),
        1,
        "only the second project's run is returned"
    );
    assert_eq!(statuses(&db, OTHER), vec![RUN_REJECTED_DRY_RUN.to_string()]);
    assert!(
        db.get_maintenance_state(PROJECT).unwrap().last_run_at != 0,
        "a failed run still records its state"
    );
}

#[tokio::test]
async fn manual_run_sets_the_project_state() {
    let (_dir, db) = test_db();
    put(&db, "a", PROJECT, &[]);
    let before = db.project_max_touched(PROJECT).unwrap();
    let (runner, _calls) = counting_runner(&archive_plan("a"), APPROVED);
    run_maintenance(&db, &configured(), &runner, PROJECT, "manual")
        .await
        .unwrap();
    let state = db.get_maintenance_state(PROJECT).unwrap();
    assert!(state.last_run_at > 0);
    assert_eq!(
        state.seen_touched_at, before,
        "the run records the watermark it read before its first model call"
    );
}

/// The automatic trigger proposes and never applies: the planner's archive is
/// recorded as `proposed` and the named node stays active.
#[tokio::test]
async fn run_due_proposes_and_applies_nothing() {
    let (_dir, db) = test_db();
    for i in 0..20 {
        put(&db, &format!("c{i}"), PROJECT, &[]);
    }
    let mut cfg = configured();
    cfg.maintenance.volume_threshold = 20;
    let (runner, _calls) = counting_runner(&archive_plan("c0"), APPROVED);
    let outcomes = run_due_maintenance(&db, &cfg, &runner).await.unwrap();
    assert!(outcomes.iter().any(|o| o.status == RUN_PROPOSED));
    assert_eq!(lifecycle(&db, "c0"), LIFECYCLE_ACTIVE);
    let logged = statuses(&db, PROJECT);
    assert!(logged.contains(&RUN_PROPOSED.to_string()));
    assert!(!logged.contains(&RUN_APPLIED.to_string()));
}

/// Loads `text` as `config.toml` and configures the planner and reviewer.
fn loaded(text: &str) -> (tempfile::TempDir, CanopyConfig) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.toml"), text).unwrap();
    let mut cfg = crate::domain::config_cache::refresh(dir.path());
    cfg.internal_model.default.harness = "claude".to_string();
    cfg.internal_model.default.model = "test-model".to_string();
    (dir, cfg)
}

/// Model calls made by one due-pass over a project with one changed node.
async fn due_pass_calls(text: &str) -> usize {
    let (_dir, db) = test_db();
    put(&db, "f1", PROJECT, &[]);
    let (_cfg_dir, cfg) = loaded(text);
    let (runner, calls) = counting_runner(EMPTY_PLAN, APPROVED);
    run_due_maintenance(&db, &cfg, &runner).await.unwrap();
    calls.load(Ordering::SeqCst)
}

#[tokio::test]
async fn retired_gardener_switch_only_counts_while_maintenance_is_unwritten() {
    let unwritten = "[maintenance]\nvolume_threshold = 1\n";
    let gardener_off = format!("[gardener]\nenabled = false\n{unwritten}");
    assert_eq!(due_pass_calls(&gardener_off).await, 0);
    let maintenance_on =
        "[gardener]\nenabled = false\n[maintenance]\nenabled = true\nvolume_threshold = 1\n";
    assert!(due_pass_calls(maintenance_on).await > 0);
    let maintenance_off =
        "[gardener]\nenabled = true\n[maintenance]\nenabled = false\nvolume_threshold = 1\n";
    assert_eq!(due_pass_calls(maintenance_off).await, 0);
    assert!(due_pass_calls(unwritten).await > 0);
}
