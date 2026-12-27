//! Tests for the internal-capability executor: rotation over a crew, the
//! ensemble fan-out, and the verdict join. Every runner is a scripted fake;
//! no CLI is spawned.
use super::*;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::domain::canopy_config::{
    CAP_GARDENER_REVIEW, CAP_HELP, CAP_SPEC_REVIEW, MODE_ENSEMBLE, MODE_ROTATE,
};
use crate::domain::crews::CrewMember;

type Reply = Result<&'static str, &'static str>;
type Log = Arc<Mutex<Vec<String>>>;

fn test_db() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::new(&dir.path().join("test.db")).unwrap();
    (dir, db)
}

fn member(platform: &str, position: i64) -> CrewMember {
    CrewMember {
        position,
        platform: platform.to_string(),
        model: None,
        model_ref: None,
        timeout_minutes: None,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
    }
}

/// A crew `team` of the first `size` members of `pa`, `pb`, `pc`, and a
/// config whose default target runs that crew in `mode`.
fn crew_config(db: &Database, size: usize, mode: &str) -> CanopyConfig {
    let names = ["pa", "pb", "pc"];
    let members: Vec<CrewMember> = names[..size]
        .iter()
        .enumerate()
        .map(|(i, name)| member(name, i as i64))
        .collect();
    db.crew_create("team", None, &members, &[]).unwrap();
    let mut cfg: CanopyConfig = toml::from_str("").expect("empty TOML parses");
    cfg.internal_model.default.crew = "team".to_string();
    cfg.internal_model.default.mode = mode.to_string();
    cfg
}

/// A runner that answers per platform, logs `start:` and `end:` around each
/// call, and sleeps `delay_ms` before replying.
fn scripted(replies: Vec<(&'static str, Reply)>, delay_ms: u64, log: Log) -> MaintenanceRunner {
    Arc::new(move |platform: String, _model: String, _prompt: String| {
        let reply = replies
            .iter()
            .find(|(name, _)| *name == platform)
            .map_or(Err("unscripted"), |(_, reply)| *reply);
        let log = Arc::clone(&log);
        Box::pin(async move {
            log.lock().unwrap().push(format!("start:{platform}"));
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            log.lock().unwrap().push(format!("end:{platform}"));
            reply.map(str::to_string).map_err(|e| anyhow::anyhow!(e))
        }) as Pin<Box<dyn Future<Output = anyhow::Result<String>> + Send>>
    })
}

fn new_log() -> Log {
    Arc::new(Mutex::new(Vec::new()))
}

/// The platforms the runner was called for, in call order.
fn called(log: &Log) -> Vec<String> {
    log.lock()
        .unwrap()
        .iter()
        .filter_map(|event| event.strip_prefix("start:").map(str::to_string))
        .collect()
}

/// Test verdict format: `approve`, or `reject:<severity>:<text>`.
fn parse_test(text: &str) -> Result<ParsedVerdict> {
    if text == "approve" {
        return Ok(ParsedVerdict {
            approved: true,
            findings: Vec::new(),
        });
    }
    match text
        .strip_prefix("reject:")
        .and_then(|rest| rest.split_once(':'))
    {
        Some((severity, body)) => Ok(ParsedVerdict {
            approved: false,
            findings: vec![(severity.to_string(), body.to_string())],
        }),
        None => Err(anyhow::anyhow!("unparsable verdict")),
    }
}

fn opinion(platform: &str, result: Reply) -> MemberOpinion {
    MemberOpinion {
        platform: platform.to_string(),
        model: "m".to_string(),
        result: result.map(str::to_string).map_err(|e| anyhow::anyhow!(e)),
    }
}

#[tokio::test]
async fn a_target_without_a_crew_runs_once_and_returns_single() {
    let (_dir, db) = test_db();
    let mut cfg: CanopyConfig = toml::from_str("").unwrap();
    cfg.internal_model.default.harness = "fake".to_string();
    let log = new_log();
    let runner = scripted(vec![("fake", Ok("solo"))], 0, Arc::clone(&log));
    let out = run_internal(&db, &cfg, CAP_HELP, "prompt".to_string(), &runner)
        .await
        .unwrap();
    assert!(matches!(out, InternalOutput::Single(ref t) if t == "solo"));
    assert_eq!(called(&log), vec!["fake"]);
}

#[tokio::test]
async fn crew_of_three_second_member_answers_after_first_fails() {
    let (_dir, db) = test_db();
    let cfg = crew_config(&db, 3, MODE_ROTATE);
    let log = new_log();
    let runner = scripted(
        vec![("pa", Err("quota on pa")), ("pb", Ok("answer from pb"))],
        0,
        Arc::clone(&log),
    );
    let out = run_internal(&db, &cfg, CAP_SPEC_REVIEW, "p".to_string(), &runner)
        .await
        .unwrap();
    assert!(matches!(out, InternalOutput::Single(ref t) if t == "answer from pb"));
    assert_eq!(called(&log), vec!["pa", "pb"]);
}

#[tokio::test]
async fn crew_where_every_member_fails_returns_the_last_error() {
    let (_dir, db) = test_db();
    let cfg = crew_config(&db, 3, MODE_ROTATE);
    let log = new_log();
    let runner = scripted(
        vec![
            ("pa", Err("first failure")),
            ("pb", Err("second failure")),
            ("pc", Err("last failure")),
        ],
        0,
        Arc::clone(&log),
    );
    let err = run_internal(&db, &cfg, CAP_SPEC_REVIEW, "p".to_string(), &runner)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("last failure"), "{err}");
    assert_eq!(called(&log), vec!["pa", "pb", "pc"]);
}

#[tokio::test]
async fn empty_output_counts_as_a_failed_rotation_attempt() {
    let (_dir, db) = test_db();
    let cfg = crew_config(&db, 2, MODE_ROTATE);
    let log = new_log();
    let runner = scripted(
        vec![("pa", Ok("   ")), ("pb", Ok("real"))],
        0,
        Arc::clone(&log),
    );
    let out = run_internal(&db, &cfg, CAP_HELP, "p".to_string(), &runner)
        .await
        .unwrap();
    assert!(matches!(out, InternalOutput::Single(ref t) if t == "real"));
    assert_eq!(called(&log), vec!["pa", "pb"]);
}

#[tokio::test]
async fn help_in_ensemble_mode_is_called_one_member_at_a_time() {
    let (_dir, db) = test_db();
    let cfg = crew_config(&db, 3, MODE_ENSEMBLE);
    let log = new_log();
    let runner = scripted(
        vec![
            ("pa", Ok("first")),
            ("pb", Ok("second")),
            ("pc", Ok("third")),
        ],
        0,
        Arc::clone(&log),
    );
    let out = run_internal(&db, &cfg, CAP_HELP, "p".to_string(), &runner)
        .await
        .unwrap();
    assert!(matches!(out, InternalOutput::Single(ref t) if t == "first"));
    assert_eq!(called(&log), vec!["pa"]);
}

#[tokio::test]
async fn ensemble_members_all_start_before_any_finishes() {
    let (_dir, db) = test_db();
    let cfg = crew_config(&db, 3, MODE_ENSEMBLE);
    let log = new_log();
    let runner = scripted(
        vec![
            ("pa", Ok("approve")),
            ("pb", Ok("approve")),
            ("pc", Ok("approve")),
        ],
        50,
        Arc::clone(&log),
    );
    let out = run_internal(&db, &cfg, CAP_SPEC_REVIEW, "p".to_string(), &runner)
        .await
        .unwrap();
    let InternalOutput::Opinions(opinions) = out else {
        panic!("an ensemble returns opinions");
    };
    let platforms: Vec<&str> = opinions.iter().map(|o| o.platform.as_str()).collect();
    assert_eq!(platforms, vec!["pa", "pb", "pc"]);
    let events = log.lock().unwrap().clone();
    let first_end = events
        .iter()
        .position(|event| event.starts_with("end:"))
        .expect("a member finishes");
    let started_before = events[..first_end]
        .iter()
        .filter(|event| event.starts_with("start:"))
        .count();
    assert_eq!(started_before, 3, "{events:?}");
}

#[tokio::test]
async fn ensemble_member_that_fails_is_an_opinion_with_its_error() {
    let (_dir, db) = test_db();
    let cfg = crew_config(&db, 2, MODE_ENSEMBLE);
    let log = new_log();
    let runner = scripted(
        vec![("pa", Err("quota")), ("pb", Ok("approve"))],
        0,
        Arc::clone(&log),
    );
    let out = run_internal(&db, &cfg, CAP_GARDENER_REVIEW, "p".to_string(), &runner)
        .await
        .unwrap();
    let InternalOutput::Opinions(opinions) = out else {
        panic!("an ensemble returns opinions");
    };
    assert!(opinions[0].result.is_err());
    assert_eq!(opinions[1].result.as_deref().ok(), Some("approve"));
}

#[test]
fn ensemble_default_min_pass_approves_and_keeps_the_rejecting_findings() {
    let opinions = vec![
        opinion("pa", Ok("approve")),
        opinion("pb", Ok("approve")),
        opinion("pc", Ok("reject:high:missing rollback")),
    ];
    let joined = join_verdicts(&opinions, None, parse_test).unwrap();
    assert!(joined.approved);
    assert_eq!(
        joined.findings,
        vec![("high".to_string(), "pc/m: missing rollback".to_string())]
    );
}

#[test]
fn min_pass_three_rejects_when_one_member_rejects() {
    let opinions = vec![
        opinion("pa", Ok("approve")),
        opinion("pb", Ok("approve")),
        opinion("pc", Ok("reject:medium:unclear scope")),
    ];
    let joined = join_verdicts(&opinions, Some(3), parse_test).unwrap();
    assert!(!joined.approved);
    assert_eq!(
        joined.findings,
        vec![("medium".to_string(), "pc/m: unclear scope".to_string())]
    );
}

#[test]
fn min_pass_three_with_a_failed_member_reaches_no_verdict() {
    let opinions = vec![
        opinion("pa", Ok("approve")),
        opinion("pb", Ok("approve")),
        opinion("pc", Err("timeout")),
    ];
    let err = join_verdicts(&opinions, Some(3), parse_test).unwrap_err();
    assert_eq!(err.to_string(), "2 of 3 members gave a verdict");
}

#[test]
fn min_pass_two_with_two_failed_members_reaches_no_verdict() {
    let opinions = vec![
        opinion("pa", Err("quota")),
        opinion("pb", Err("quota")),
        opinion("pc", Ok("approve")),
    ];
    let err = join_verdicts(&opinions, Some(2), parse_test).unwrap_err();
    assert_eq!(err.to_string(), "1 of 3 members gave a verdict");
}

#[test]
fn unparsable_text_counts_as_neither_approve_nor_reject() {
    let opinions = vec![
        opinion("pa", Ok("approve")),
        opinion("pb", Ok("¯\\_(ツ)_/¯")),
        opinion("pc", Ok("approve")),
    ];
    let joined = join_verdicts(&opinions, None, parse_test).unwrap();
    assert!(joined.approved);
    let err = join_verdicts(&opinions, Some(3), parse_test).unwrap_err();
    assert_eq!(err.to_string(), "2 of 3 members gave a verdict");
}

#[test]
fn min_pass_is_clamped_into_one_to_m() {
    let two_approve_one_reject = vec![
        opinion("pa", Ok("approve")),
        opinion("pb", Ok("approve")),
        opinion("pc", Ok("reject:low:nit")),
    ];
    // min_pass 0 clamps to 1: one approval is enough.
    let low = join_verdicts(&two_approve_one_reject, Some(0), parse_test).unwrap();
    assert!(low.approved);
    // min_pass 9 clamps to 3: one rejection of three rejects the verdict.
    let high = join_verdicts(&two_approve_one_reject, Some(9), parse_test).unwrap();
    assert!(!high.approved);
}

#[test]
fn join_of_no_members_is_an_error() {
    let err = join_verdicts(&[], None, parse_test).unwrap_err();
    assert!(err.to_string().contains("no ensemble members"), "{err}");
}

#[test]
fn single_output_has_text_and_an_ensemble_has_none() {
    assert_eq!(
        InternalOutput::Single("t".to_string()).into_text().unwrap(),
        "t"
    );
    assert!(InternalOutput::Opinions(Vec::new()).into_text().is_err());
}
