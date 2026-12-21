//! Gardener trigger and pass tests: threshold crossing, interval floor,
//! custom values, manual fire on a zero counter, and a duplicate fixture
//! that reports without deleting.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use super::gardener::{
    find_proposals, next_pair, run_pass, should_pass, GardenerRunner, PassReport,
};
use crate::db::Database;
use crate::domain::canopy_config::GardenerConfig;
use crate::domain::crews::{CrewMember, CrewOverride};

fn test_cfg(threshold: u32, interval_days: u64) -> GardenerConfig {
    GardenerConfig {
        enabled: true,
        threshold,
        interval_days,
        crew: String::new(),
        platform: String::new(),
        model: String::new(),
        timeout_seconds: 300,
        crew_override: Default::default(),
    }
}

fn test_db() -> Database {
    let dir = tempfile::tempdir().unwrap();
    Database::new(&dir.path().join("test.db")).unwrap()
}

fn seed_node(db: &Database, id: &str, title: &str, body: &str) {
    db.upsert_intelligence_node(crate::db::intelligence::IntelligenceNodeInput {
        id: Some(id.to_string()),
        kind: Some("fact".to_string()),
        status: None,
        title: Some(title.to_string()),
        body: Some(body.to_string()),
        body_replace: None,
        project_hash: None,
        session_id: None,
        metadata: None,
        relations: None,
    })
    .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(2));
}

fn stub_runner(calls: Arc<Mutex<Vec<(String, String, String)>>>) -> GardenerRunner {
    Arc::new(move |platform: String, model: String, prompt: String| {
        let reply = format!("STUB-REVIEW:{prompt}");
        calls.lock().unwrap().push((platform, model, prompt));
        Box::pin(async move { Ok(reply) })
            as Pin<Box<dyn Future<Output = anyhow::Result<String>> + Send>>
    })
}

#[test]
fn threshold_crossing_fires() {
    let cfg = test_cfg(20, 7);
    let now = chrono::Utc::now().timestamp();
    assert!(should_pass(&cfg, 20, now, now));
    assert!(should_pass(&cfg, 21, now, now));
    assert!(!should_pass(&cfg, 19, now, now));
}

#[test]
fn interval_floor_fires() {
    let cfg = test_cfg(20, 7);
    let now = chrono::Utc::now().timestamp();
    assert!(should_pass(&cfg, 0, now, now - 8 * 86_400));
    assert!(should_pass(&cfg, 0, now, now - 7 * 86_400));
    assert!(!should_pass(&cfg, 0, now, now - 6 * 86_400));
}

#[test]
fn custom_values_are_honored() {
    let cfg = test_cfg(5, 1);
    let now = chrono::Utc::now().timestamp();
    assert!(should_pass(&cfg, 5, now, now));
    assert!(!should_pass(&cfg, 4, now, now));
    assert!(should_pass(&cfg, 0, now, now - 25 * 3_600));
    assert!(!should_pass(&cfg, 0, now, now - 23 * 3_600));
}

#[test]
fn inactive_without_crew_or_platform() {
    let mut cfg = test_cfg(20, 7);
    assert!(!cfg.is_active());
    cfg.crew = "adversarial".to_string();
    assert!(cfg.is_active());
    cfg.crew.clear();
    cfg.platform = "some-platform".to_string();
    assert!(cfg.is_active());
    cfg.enabled = false;
    assert!(!cfg.is_active());
}

#[test]
fn never_run_counts_floor_due() {
    let cfg = test_cfg(20, 7);
    let now = chrono::Utc::now().timestamp();
    assert!(should_pass(&cfg, 0, now, 0));
}

#[tokio::test]
async fn manual_run_fires_on_zero_counter() {
    let db = test_db();
    let cfg = test_cfg(20, 7);
    seed_node(&db, "m1", "Manual fire", "a body");
    let first = chrono::Utc::now().timestamp();
    let report: PassReport = run_pass(&db, &cfg, None, first).await.unwrap();
    assert_eq!(report.changed, 1);
    let state = db.get_gardener_state().unwrap();
    assert_eq!(state.last_pass_at, first);
    // No touches since: the counter reads zero, yet a manual pass still runs.
    assert_eq!(db.count_changed_since(state.seen_touched_at).unwrap(), 0);
    let second = first + 10;
    let again: PassReport = run_pass(&db, &cfg, None, second).await.unwrap();
    assert_eq!(again.changed, 0);
    let state = db.get_gardener_state().unwrap();
    assert_eq!(state.last_pass_at, second);
}

#[tokio::test]
async fn fixture_dup_reports_without_delete() {
    let db = test_db();
    let cfg = test_cfg(20, 7);
    seed_node(&db, "d1", "Same Title", "shared body");
    seed_node(&db, "d2", "Same Title", "shared body");
    seed_node(&db, "d3", "Same Title", "a different body");
    let now = chrono::Utc::now().timestamp();
    let report = run_pass(&db, &cfg, None, now).await.unwrap();
    assert_eq!(report.proposals, 2);
    assert!(!report.crew_reviewed);
    // Nothing deleted: all three nodes are still there.
    assert_eq!(db.list_gardener_nodes().unwrap().len(), 3);
    // Both proposals recorded, kinds split duplicate/merge, none confirmed.
    let pending = db.list_unconfirmed_proposals().unwrap();
    assert_eq!(pending.len(), 2);
    let mut kinds: Vec<String> = pending.iter().map(|p| p.kind.clone()).collect();
    kinds.sort();
    assert_eq!(kinds, vec!["duplicate".to_string(), "merge".to_string()]);
    assert!(pending.iter().all(|p| !p.confirmed));
    assert!(pending.iter().all(|p| p.created_at == now));
    assert!(pending.iter().all(|p| !p.rationale.is_empty()));
    let dup = pending.iter().find(|p| p.kind == "duplicate").unwrap();
    assert_eq!(dup.node_ids, vec!["d1".to_string(), "d2".to_string()]);
    let merge = pending.iter().find(|p| p.kind == "merge").unwrap();
    assert_eq!(merge.node_ids, vec!["d1".to_string(), "d3".to_string()]);
    // Confirmation is recorded explicitly, one row at a time.
    assert!(db.confirm_gardener_proposal(pending[0].id).unwrap());
    assert!(!db.confirm_gardener_proposal(pending[0].id).unwrap());
    assert_eq!(db.list_unconfirmed_proposals().unwrap().len(), 1);
}

#[tokio::test]
async fn crew_runner_sees_the_pass_summary() {
    let db = test_db();
    let mut cfg = test_cfg(20, 7);
    cfg.platform = "test-platform".to_string();
    cfg.model = "test-model".to_string();
    seed_node(&db, "c1", "Crew Title", "crew body");
    let calls: Arc<Mutex<Vec<(String, String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let now = chrono::Utc::now().timestamp();
    let report = run_pass(&db, &cfg, Some(stub_runner(Arc::clone(&calls))), now)
        .await
        .unwrap();
    assert!(report.crew_reviewed);
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "test-platform");
    assert_eq!(calls[0].1, "test-model");
    assert!(calls[0].2.contains("Changed since last pass"));
    assert_eq!(
        report.crew_output.unwrap(),
        format!("STUB-REVIEW:{}", calls[0].2)
    );
}

/// The gardener consumer's override reaches the pair: a model swap on the
/// base crew changes what the pass runs with, without copying the crew.
#[test]
fn crew_override_model_swap_reaches_next_pair() {
    let db = test_db();
    db.crew_create(
        "gardeners",
        None,
        &[CrewMember {
            position: 0,
            platform: "gp".to_string(),
            model: Some("weak".to_string()),
            model_ref: None,
            timeout_minutes: None,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
        }],
        &[],
    )
    .unwrap();
    let mut gardener = test_cfg(20, 7);
    gardener.crew = "gardeners".to_string();
    gardener.crew_override = CrewOverride {
        model: "strong".to_string(),
        ..CrewOverride::default()
    };
    let mut cfg = crate::domain::canopy_config::CanopyConfig {
        gardener,
        ..Default::default()
    };
    let pair = next_pair(&db, &cfg, "gardeners", &mut None).unwrap();
    assert_eq!(
        pair,
        Some(("gp".to_string(), "strong".to_string())),
        "the override model replaces the base model"
    );
    cfg.gardener.crew_override = CrewOverride::default();
    let pair = next_pair(&db, &cfg, "gardeners", &mut None).unwrap();
    assert_eq!(
        pair,
        Some(("gp".to_string(), "weak".to_string())),
        "an empty override keeps the base pair"
    );
}

#[test]
fn repair_flags_empty_title_or_body() {
    let nodes = vec![
        ("r1".to_string(), "".to_string(), "has body".to_string()),
        ("r2".to_string(), "Has Title".to_string(), "".to_string()),
        (
            "r3".to_string(),
            "Fine".to_string(),
            "fine body".to_string(),
        ),
    ];
    let found = find_proposals(&nodes);
    assert_eq!(found.len(), 2);
    assert!(found.iter().all(|p| p.kind == "repair"));
}

#[test]
fn changed_counter_uses_touch_not_updated() {
    let db = test_db();
    seed_node(&db, "t1", "Touch", "v1");
    let high = db.max_content_touched().unwrap();
    assert_eq!(db.count_changed_since(high).unwrap(), 0);
    // Three rapid touches land inside one `updated_at` second but on
    // distinct `content_touched_at` millis: a seconds-based counter would
    // read 0 here.
    seed_node(&db, "t2", "Touch Two", "v1");
    seed_node(&db, "t3", "Touch Three", "v1");
    seed_node(&db, "t4", "Touch Four", "v1");
    assert_eq!(db.count_changed_since(high).unwrap(), 3);
}
