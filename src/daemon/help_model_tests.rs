//! Tests for the docs lane's optional synthesis: prompt rules and every
//! fallback to `None`. The runner is a fake; no CLI is spawned.
use super::*;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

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
    let (runner, calls) = fake_runner(Ok("  Un nodo ejecuta un prompt.\n"), 0);
    let answer = synthesize(&active_cfg(), "¿Qué es un nodo?", &excerpts(), &runner).await;
    assert_eq!(answer.as_deref(), Some("Un nodo ejecuta un prompt."));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn an_inactive_help_role_never_calls_the_runner() {
    let cfg: CanopyConfig = toml::from_str("").expect("empty TOML parses");
    let (runner, calls) = fake_runner(Ok("unused"), 0);
    assert!(synthesize(&cfg, "¿Qué es un nodo?", &excerpts(), &runner)
        .await
        .is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_runner_error_falls_back_to_none() {
    let (runner, _calls) = fake_runner(Err("boom"), 0);
    assert!(
        synthesize(&active_cfg(), "¿Qué es un nodo?", &excerpts(), &runner)
            .await
            .is_none()
    );
}

#[tokio::test]
async fn an_empty_reply_falls_back_to_none() {
    let (runner, _calls) = fake_runner(Ok("   \n"), 0);
    assert!(
        synthesize(&active_cfg(), "¿Qué es un nodo?", &excerpts(), &runner)
            .await
            .is_none()
    );
}

#[tokio::test]
async fn a_slow_model_times_out_to_none() {
    let mut cfg = active_cfg();
    cfg.internal_model.default.timeout_secs = Some(1);
    let (runner, _calls) = fake_runner(Ok("too late"), 5_000);
    assert!(synthesize(&cfg, "¿Qué es un nodo?", &excerpts(), &runner)
        .await
        .is_none());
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
