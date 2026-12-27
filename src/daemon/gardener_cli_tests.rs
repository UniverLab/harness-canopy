//! Tests for `canopy gardener`: `run` covers every project through the
//! maintenance pipeline, and `confirm` is retired.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use anyhow::Result;

use super::gardener_cli::{confirm_retired, run_all_projects};
use crate::db::intelligence::maintenance::RUN_PROPOSED;
use crate::db::intelligence::IntelligenceNodeInput;
use crate::db::Database;
use crate::domain::canopy_config::CanopyConfig;
use crate::graph_engine::maintenance::MaintenanceRunner;

fn seed(db: &Database, id: &str, project: &str) {
    db.upsert_intelligence_node(IntelligenceNodeInput {
        id: Some(id.to_string()),
        kind: Some("fact".to_string()),
        status: None,
        title: Some(format!("Title {id}")),
        body: Some(format!("Body of {id}")),
        body_replace: None,
        metadata: None,
        project_hash: Some(Some(project.to_string())),
        session_id: None,
        relations: None,
    })
    .unwrap();
}

/// A runner that counts every model call and answers with an empty plan.
fn counting_runner() -> (MaintenanceRunner, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let runner: MaintenanceRunner = Arc::new(move |_: String, _: String, _: String| {
        counter.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(String::new()) })
            as Pin<Box<dyn Future<Output = Result<String>> + Send>>
    });
    (runner, calls)
}

#[tokio::test]
async fn run_covers_every_project_with_active_nodes() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::new(&dir.path().join("test.db")).unwrap();
    seed(&db, "a", "proj-a");
    seed(&db, "b", "proj-b");
    let (runner, calls) = counting_runner();

    let runs = run_all_projects(&db, &CanopyConfig::default(), &runner)
        .await
        .unwrap();

    let projects: Vec<&str> = runs.iter().map(|(project, _)| project.as_str()).collect();
    assert_eq!(projects, ["proj-a", "proj-b"]);
    assert!(
        calls.load(Ordering::SeqCst) >= 2,
        "each project must reach the model"
    );
}

#[tokio::test]
async fn run_ignores_the_retired_gardener_switch() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::new(&dir.path().join("test.db")).unwrap();
    seed(&db, "a", "proj-a");
    let mut cfg = CanopyConfig::default();
    cfg.gardener.enabled = false;
    let (runner, calls) = counting_runner();

    let runs = run_all_projects(&db, &cfg, &runner).await.unwrap();

    assert_eq!(runs.len(), 1, "a manual run ignores gardener.enabled");
    assert!(calls.load(Ordering::SeqCst) >= 1);
}

#[test]
fn confirm_is_retired_and_names_the_maintenance_path() {
    let err = confirm_retired(1).unwrap_err().to_string();
    assert!(err.contains("retired"), "{err}");
    assert!(
        err.contains("canopy intelligence proposals")
            && err.contains("canopy intelligence confirm"),
        "{err}"
    );
}

const APPROVED: &str = r#"{"verdict":"approved","findings":[]}"#;

fn archive_plan(id: &str) -> String {
    format!(r#"{{"operations":[{{"op":"archive","id":"{id}","rationale":"stale"}}]}}"#)
}

/// A planner that archives the node of whichever project it is asked about,
/// and a reviewer that approves, so every project's run is proposed.
fn proposing_runner() -> MaintenanceRunner {
    Arc::new(move |_: String, _: String, prompt: String| {
        let out = if prompt.contains("adversarial reviewer") {
            APPROVED.to_string()
        } else if prompt.contains("node-alpha") {
            archive_plan("node-alpha")
        } else {
            archive_plan("node-beta")
        };
        Box::pin(async move { Ok(out) }) as Pin<Box<dyn Future<Output = Result<String>> + Send>>
    })
}

#[tokio::test]
async fn run_produces_proposals_for_two_projects() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::new(&dir.path().join("test.db")).unwrap();
    seed(&db, "node-alpha", "proj-a");
    seed(&db, "node-beta", "proj-b");

    let runs = run_all_projects(&db, &CanopyConfig::default(), &proposing_runner())
        .await
        .unwrap();

    assert_eq!(runs.len(), 2);
    for (project, outcomes) in &runs {
        assert!(
            outcomes.iter().any(|o| o.status == RUN_PROPOSED),
            "{project} must get a proposal: {outcomes:?}"
        );
    }
}
