//! Tests for the docs lane's optional synthesis: prompt rules and every
//! fallback to `None`. The runner is a fake; no CLI is spawned.
use super::*;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use tempfile::TempDir;

/// A throwaway database: the synthesis path only reads it for crews.
fn test_db() -> (TempDir, Database) {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::new(&dir.path().join("test.db")).unwrap();
    (dir, db)
}

fn active_cfg() -> CanopyConfig {
    let mut cfg: CanopyConfig = toml::from_str("").expect("empty TOML parses");
    cfg.internal_model.default.harness = "fake-harness".to_string();
    cfg
}

fn excerpts() -> Vec<Excerpt> {
    vec![Excerpt {
        source: "docs/graphs.md#nodes".to_string(),
        text: "## Nodes\nA node runs a prompt.".to_string(),
    }]
}

/// A runner that counts its calls, waits `delay_ms`, then replies.
fn fake_runner(reply: Result<&str, &str>, delay_ms: u64) -> (MaintenanceRunner, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let reply: Result<String, String> = reply.map(str::to_string).map_err(str::to_string);
    let runner: MaintenanceRunner = Arc::new(move |_platform, _model, _prompt| {
        counter.fetch_add(1, Ordering::SeqCst);
        let reply = reply.clone();
        Box::pin(async move {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            reply.map_err(|e| anyhow::anyhow!(e))
        }) as Pin<Box<dyn Future<Output = anyhow::Result<String>> + Send>>
    });
    (runner, calls)
}

#[tokio::test]
async fn a_successful_model_reply_is_trimmed_and_used() {
    let (_dir, db) = test_db();
    let (runner, calls) = fake_runner(Ok("  Un nodo ejecuta un prompt.\n"), 0);
    let answer = synthesize(&db, &active_cfg(), "¿Qué es un nodo?", &excerpts(), &runner).await;
    assert_eq!(answer.as_deref(), Some("Un nodo ejecuta un prompt."));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_crew_without_a_harness_is_a_target_for_help() {
    let (_dir, db) = test_db();
    let member = crate::domain::crews::CrewMember {
        position: 0,
        platform: "fake-harness".to_string(),
        model: None,
        model_ref: None,
        timeout_minutes: None,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
    };
    db.crew_create("help-crew", None, &[member], &[]).unwrap();
    let mut cfg: CanopyConfig = toml::from_str("").expect("empty TOML parses");
    cfg.internal_model.default.crew = "help-crew".to_string();
    let (runner, calls) = fake_runner(Ok("Un nodo ejecuta un prompt."), 0);
    let answer = synthesize(&db, &cfg, "¿Qué es un nodo?", &excerpts(), &runner).await;
    assert_eq!(answer.as_deref(), Some("Un nodo ejecuta un prompt."));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn an_inactive_help_role_never_calls_the_runner() {
    let (_dir, db) = test_db();
    let cfg: CanopyConfig = toml::from_str("").expect("empty TOML parses");
    let (runner, calls) = fake_runner(Ok("unused"), 0);
    assert!(
        synthesize(&db, &cfg, "¿Qué es un nodo?", &excerpts(), &runner)
            .await
            .is_none()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_runner_error_falls_back_to_none() {
    let (_dir, db) = test_db();
    let (runner, _calls) = fake_runner(Err("boom"), 0);
    assert!(
        synthesize(&db, &active_cfg(), "¿Qué es un nodo?", &excerpts(), &runner)
            .await
            .is_none()
    );
}

#[tokio::test]
async fn an_empty_reply_falls_back_to_none() {
    let (_dir, db) = test_db();
    let (runner, _calls) = fake_runner(Ok("   \n"), 0);
    assert!(
        synthesize(&db, &active_cfg(), "¿Qué es un nodo?", &excerpts(), &runner)
            .await
            .is_none()
    );
}

#[tokio::test]
async fn a_slow_model_times_out_to_none() {
    let (_dir, db) = test_db();
    let mut cfg = active_cfg();
    cfg.internal_model.default.timeout_secs = Some(1);
    let (runner, _calls) = fake_runner(Ok("too late"), 5_000);
    assert!(
        synthesize(&db, &cfg, "¿Qué es un nodo?", &excerpts(), &runner)
            .await
            .is_none()
    );
}

#[tokio::test]
async fn english_terms_is_empty_for_an_english_question_without_a_call() {
    let (_dir, db) = test_db();
    let (runner, calls) = fake_runner(Ok("schedule graph"), 0);
    let terms = english_terms(&db, &active_cfg(), "How do I pause a graph?", &runner).await;
    assert!(terms.is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_spanish_question_yields_the_models_english_words_in_one_call() {
    let (_dir, db) = test_db();
    let (runner, calls) = fake_runner(Ok("schedule graph every day"), 0);
    let terms = english_terms(&db, &active_cfg(), "¿Cómo programo un grafo?", &runner).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(terms, tokenize("schedule graph every day"));
}

#[tokio::test]
async fn an_inactive_help_role_never_translates() {
    let (_dir, db) = test_db();
    let cfg: CanopyConfig = toml::from_str("").expect("empty TOML parses");
    let (runner, calls) = fake_runner(Ok("schedule graph"), 0);
    let terms = english_terms(&db, &cfg, "¿Cómo programo un grafo?", &runner).await;
    assert!(terms.is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_failed_or_slow_translation_leaves_the_builtin_words() {
    let (_dir, db) = test_db();
    let (failing, _) = fake_runner(Err("boom"), 0);
    assert!(
        english_terms(&db, &active_cfg(), "¿Cómo programo un grafo?", &failing)
            .await
            .is_empty()
    );
    let mut cfg = active_cfg();
    cfg.internal_model.default.timeout_secs = Some(1);
    let (slow, _) = fake_runner(Ok("schedule graph"), 5_000);
    assert!(english_terms(&db, &cfg, "¿Cómo programo un grafo?", &slow)
        .await
        .is_empty());
}

#[test]
fn the_prompt_limits_the_model_to_excerpts_and_keeps_names_and_language() {
    let prompt = build_prompt("¿Qué es un nodo?", &excerpts());
    assert!(prompt.contains("SOLO los extractos"), "{prompt}");
    assert!(prompt.contains("mismo idioma"), "{prompt}");
    assert!(prompt.contains("No traduzcas"), "{prompt}");
    assert!(prompt.contains("[docs/graphs.md#nodes]"), "{prompt}");
    assert!(prompt.contains("¿Qué es un nodo?"), "{prompt}");
}
