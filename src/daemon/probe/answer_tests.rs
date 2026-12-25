//! Tests for the joined-answer rule: an echo of the prompt, or a usage-limit
//! error printed after it, is never reachable; the joined text is, on either
//! stream. Fake CLIs are small shell scripts, as in the probe tests.

use std::time::Duration;

use super::answer::ProbeAnswer;
use super::{probe_target, ProbeOutcome, ProbeReport, ProbeTarget};
use crate::domain::canopy_config::CanopyConfig;
use crate::domain::cli_config::CliConfig;

/// Shell expression that prints the joined answer found in the prompt
/// (`$1`): the `first=`/`second=` halves, concatenated.
const JOIN_ANSWER: &str =
    r#"$(printf '%s' "$1" | sed -n 's/.*first=\([A-Za-z0-9]*\) second=\([A-Za-z0-9]*\).*/\1\2/p')"#;

/// Writes `body` as an executable `/bin/sh` script and returns its path.
fn write_fake(dir: &tempfile::TempDir, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.path().join("fake-cli");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.to_string_lossy().into_owned()
}

/// Probes a platform whose fake CLI runs `body`, with no model requested.
async fn probe_fake(body: &str) -> ProbeReport {
    let dir = tempfile::tempdir().unwrap();
    let binary = write_fake(&dir, body);
    let config = CanopyConfig {
        clis: vec![CliConfig {
            name: "fake".to_string(),
            binary,
            ..Default::default()
        }],
        ..Default::default()
    };
    let target = ProbeTarget {
        platform: "fake".to_string(),
        model: None,
        effort: None,
    };
    probe_target(&config, &target, None, Duration::from_secs(5)).await
}

/// The fake CLI echoes its prompt to stderr, prints a usage-limit error and
/// exits 1: not reachable, and the report carries the platform's own error
/// line, never the prompt.
#[tokio::test]
async fn echoed_prompt_then_usage_limit_is_not_reachable() {
    let report =
        probe_fake("printf '%s\\n' \"$1\" >&2\necho \"You've hit your usage limit\" >&2\nexit 1")
            .await;
    assert_eq!(report.outcome, ProbeOutcome::Broken);
    assert!(!report.outcome.reachable());
    assert_eq!(report.error.as_deref(), Some("You've hit your usage limit"));
}

/// The same prompt echo with exit 0 and no error text: still not reachable,
/// and the error is the exit-status text, not the prompt line.
#[tokio::test]
async fn echoed_prompt_with_exit_zero_is_not_reachable() {
    let report = probe_fake("printf '%s\\n' \"$1\" >&2\nexit 0").await;
    assert_eq!(report.outcome, ProbeOutcome::Broken);
    assert!(!report.outcome.reachable());
    let error = report
        .error
        .expect("a non-reachable report carries an error");
    assert!(
        !error.contains("first="),
        "error must not be the prompt: {error}"
    );
    assert!(error.starts_with("exited 0"), "{error}");
}

/// The joined answer on stdout is reachable.
#[tokio::test]
async fn joined_answer_on_stdout_is_reachable() {
    let report = probe_fake(&format!("echo \"{JOIN_ANSWER}\"")).await;
    assert_eq!(report.outcome, ProbeOutcome::Reachable);
    assert!(report.error.is_none());
}

/// The joined answer on stderr is reachable too.
#[tokio::test]
async fn joined_answer_on_stderr_is_reachable() {
    let report = probe_fake(&format!("echo \"{JOIN_ANSWER}\" >&2")).await;
    assert_eq!(report.outcome, ProbeOutcome::Reachable);
    assert!(report.error.is_none());
}

/// The prompt names both halves but never the joined text, so an echo of
/// it can never contain the answer.
#[test]
fn prompt_never_contains_the_joined_answer() {
    let answer = ProbeAnswer::new();
    let joined = answer.joined();
    assert_eq!(joined.len(), 34);
    assert!(joined.chars().all(|c| c.is_ascii_alphanumeric()));
    let prompt = answer.prompt();
    assert!(!prompt.contains(&joined));
    assert!(prompt.contains("first=") && prompt.contains("second="));
}
