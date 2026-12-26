use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

use crate::db::Database;
use crate::domain::canopy_config::SpecReviewConfig;
use crate::domain::crews::CrewMember;
use crate::domain::graphs::{
    Graph, GraphSpec, GraphSpecStatus, GraphStatus, SpecReviewFinding, SpecReviewState, SpecType,
};
use crate::domain::queues::Queue;
use crate::graph_engine::spec_review;

struct HomeGuard(Option<String>);
impl HomeGuard {
    fn set(path: &std::path::Path) -> Self {
        let old = std::env::var("HOME").ok();
        std::env::set_var("HOME", path);
        Self(old)
    }
}
impl Drop for HomeGuard {
    fn drop(&mut self) {
        if let Some(v) = &self.0 {
            std::env::set_var("HOME", v);
        } else {
            std::env::remove_var("HOME");
        }
    }
}

fn test_db() -> (tempfile::TempDir, Arc<Database>) {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::new(&dir.path().join("test.db")).unwrap();
    (dir, Arc::new(db))
}

fn make_spec(id: &str, name: &str, intent: Option<&str>) -> GraphSpec {
    GraphSpec {
        id: id.to_string(),
        graph_id: None,
        name: name.to_string(),
        description: Some("objective\n# Functional requirements\n- r".to_string()),
        intent: intent.map(|s| s.to_string()),
        position: 0,
        parallelizable: false,
        status: GraphSpecStatus::Pending,
        started_at: None,
        completed_at: None,
        spec_start_head: None,
        spec_start_dirty: None,
        spec_end_dirty: None,
        spec_end_dirty_paths: None,
        spec_committed_head: None,
        workdir: None,
        completed_via: None,
        completed_via_reason: None,
        completed_via_at: None,
        spec_type: Some(SpecType::Feat),
        spec_scope: None,
        spec_code: None,
        review_state: SpecReviewState::Unreviewed,
        review_findings: None,
        created_by_session: None,
    }
}

fn write_config(home: &std::path::Path, enabled: bool, max_parallel: u32) {
    let dir = home.join(".canopy");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.toml"), format!(
        "[spec_review]\nenabled = {enabled}\nplatform = \"stub\"\nmodel = \"m\"\nmax_parallel = {max_parallel}\n"
    )).unwrap();
}

async fn process_all(db: &Arc<Database>) {
    let _ = db.requeue_in_review_specs();
    for _ in 0..50 {
        let Some(spec) = db.claim_next_unreviewed_spec().unwrap() else {
            break;
        };
        spec_review::review_one(Arc::clone(db), spec).await.unwrap();
    }
}

#[tokio::test]
async fn approve_tierless_verdicts() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 2);
    let (_dir, db) = test_db();
    db.insert_graph_spec(&make_spec("s1", "a", Some("i")))
        .unwrap();
    db.insert_graph_spec(&make_spec("s2", "b", Some("i")))
        .unwrap();
    spec_review::set_review_runner_for_tests(Arc::new(|_, _, _| {
        Box::pin(async { Ok(r#"{"verdict":"approved","findings":[]}"#.into()) })
    }));
    process_all(&db).await;
    spec_review::clear_review_runner_for_tests();
    let a = db.get_graph_spec("s1").unwrap().unwrap();
    let b = db.get_graph_spec("s2").unwrap().unwrap();
    assert_eq!(a.review_state, SpecReviewState::Approved);
    assert_eq!(b.review_state, SpecReviewState::Approved);
    assert!(a.review_findings.unwrap().is_empty());
    assert!(b.review_findings.unwrap().is_empty());
}

#[tokio::test]
async fn reject_with_findings() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 2);
    let (_dir, db) = test_db();
    db.insert_graph_spec(&make_spec("s1", "a", Some("i")))
        .unwrap();
    spec_review::set_review_runner_for_tests(Arc::new(|_, _, _| {
        Box::pin(async {
            Ok(r#"{"verdict":"rejected","findings":[{"severity":"high","text":"bad"}]}"#.into())
        })
    }));
    process_all(&db).await;
    spec_review::clear_review_runner_for_tests();
    let s = db.get_graph_spec("s1").unwrap().unwrap();
    assert_eq!(s.review_state, SpecReviewState::Rejected);
    assert_eq!(s.review_findings.as_ref().unwrap()[0].text, "bad");
}

#[tokio::test]
async fn invalid_verdict_is_rejected() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 1);
    let (_dir, db) = test_db();
    db.insert_graph_spec(&make_spec("s1", "a", Some("i")))
        .unwrap();
    spec_review::set_review_runner_for_tests(Arc::new(|_, _, _| {
        Box::pin(async { Ok(r#"{"verdict":"approve","findings":[]}"#.into()) })
    }));

    process_all(&db).await;
    spec_review::clear_review_runner_for_tests();

    let spec = db.get_graph_spec("s1").unwrap().unwrap();
    assert_eq!(spec.review_state, SpecReviewState::ReviewError);
    assert!(spec.review_findings.unwrap()[0]
        .text
        .contains("invalid verdict"));
}

#[tokio::test]
async fn tier_field_is_rejected_by_the_review_contract() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 1);
    let (_dir, db) = test_db();
    db.insert_graph_spec(&make_spec("s1", "a", Some("i")))
        .unwrap();
    spec_review::set_review_runner_for_tests(Arc::new(|_, _, _| {
        Box::pin(async { Ok(r#"{"verdict":"approved","tier":"normal","findings":[]}"#.into()) })
    }));

    process_all(&db).await;
    spec_review::clear_review_runner_for_tests();

    let spec = db.get_graph_spec("s1").unwrap().unwrap();
    assert_eq!(spec.review_state, SpecReviewState::ReviewError);
}

#[test]
fn prompt_requests_only_verdict_and_findings() {
    let prompt = spec_review::SPEC_REVIEW_PROMPT;
    assert!(prompt.contains(r#"{"verdict":"approved"|"rejected","findings":"#));
    assert!(!prompt.contains("tier"));
}

#[tokio::test]
async fn unparsable_then_retry_then_review_error() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 2);
    let (_dir, db) = test_db();
    db.insert_graph_spec(&make_spec("s1", "a", Some("i")))
        .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let calls2 = calls.clone();
    spec_review::set_review_runner_for_tests(Arc::new(move |_, _, _| {
        let calls = calls2.clone();
        Box::pin(async move {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok("not json".into())
        })
    }));
    process_all(&db).await;
    spec_review::clear_review_runner_for_tests();
    let s = db.get_graph_spec("s1").unwrap().unwrap();
    assert_eq!(s.review_state, SpecReviewState::ReviewError);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn restart_recovery_requeues_in_review() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 2);
    let (_dir, db) = test_db();
    db.insert_graph_spec(&make_spec("s1", "a", Some("i")))
        .unwrap();
    db.claim_next_unreviewed_spec().unwrap();
    assert_eq!(db.count_in_review_specs().unwrap(), 1);
    db.requeue_in_review_specs().unwrap();
    assert_eq!(db.count_in_review_specs().unwrap(), 0);
    let s = db.get_graph_spec("s1").unwrap().unwrap();
    assert_eq!(s.review_state, SpecReviewState::Unreviewed);
}

#[tokio::test]
async fn concurrency_never_above_max_parallel() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 2);
    let (_dir, db) = test_db();
    for (id, name) in [("s1", "a"), ("s2", "b"), ("s3", "c")] {
        db.insert_graph_spec(&make_spec(id, name, Some("i")))
            .unwrap();
    }
    let active = Arc::new(AtomicUsize::new(0));
    let max_seen = Arc::new(AtomicUsize::new(0));
    let active2 = active.clone();
    let max2 = max_seen.clone();
    spec_review::set_review_runner_for_tests(Arc::new(move |_, _, _| {
        let active = active2.clone();
        let max_seen = max2.clone();
        Box::pin(async move {
            let cur = active.fetch_add(1, Ordering::SeqCst) + 1;
            loop {
                let prev = max_seen.load(Ordering::SeqCst);
                if cur <= prev {
                    break;
                }
                if max_seen
                    .compare_exchange(prev, cur, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
                {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            active.fetch_sub(1, Ordering::SeqCst);
            Ok(r#"{"verdict":"approved","findings":[]}"#.into())
        })
    }));
    // First pass claims/spawns up to max_parallel.
    spec_review::run_pending_reviews(Arc::clone(&db))
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    // Drain any remainder.
    for _ in 0..10 {
        spec_review::run_pending_reviews(Arc::clone(&db))
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        if db.count_in_review_specs().unwrap() == 0 {
            let next = db.claim_next_unreviewed_spec().unwrap();
            if let Some(s) = next {
                db.mark_spec_unreviewed(&s.id).unwrap();
            } else {
                break;
            }
        }
    }
    spec_review::clear_review_runner_for_tests();
    assert!(max_seen.load(Ordering::SeqCst) <= 2);
    for id in ["s1", "s2", "s3"] {
        let s = db.get_graph_spec(id).unwrap().unwrap();
        assert_eq!(s.review_state, SpecReviewState::Approved);
    }
}

#[tokio::test]
async fn update_spec_resetting_state_marks_unreviewed() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 2);
    let (_dir, db) = test_db();
    let mut spec = make_spec("s1", "a", Some("i"));
    spec.review_state = SpecReviewState::Approved;
    db.insert_graph_spec(&spec).unwrap();
    {
        let effective =
            crate::daemon::handler_specs_helpers::effective_spec_review_for_graph(&db, None)
                .unwrap();
        crate::daemon::handler_specs_helpers::mark_spec_dirty_for_effective_review(
            &db, "s1", effective,
        )
        .unwrap();
    }
    let s = db.get_graph_spec("s1").unwrap().unwrap();
    assert_eq!(s.review_state, SpecReviewState::Unreviewed);
    assert!(s.review_findings.is_none());
}

fn sample_graph(id: &str) -> Graph {
    Graph {
        id: id.to_string(),
        name: format!("g-{id}"),
        description: None,
        workdir: "/tmp".to_string(),
        status: GraphStatus::Draft,
        trigger: None,
        trigger_prompt: None,
        created_at: chrono::Utc::now(),
        started_at: None,
        completed_at: None,
        autorun_at: None,
        auto_continue_at: None,
        auto_continue_action: None,
        active_run_queue_id: None,
        hooks: std::collections::BTreeMap::new(),
        archived: false,
        paused_by_reconciliation: false,
        infra_node_id: None,
        allow_dirty_start: false,
        require_spec_type: false,
        spec_review_mode: Default::default(),
        enabled: true,
        enable_at: None,
        expires_at: None,
    }
}

#[tokio::test]
async fn attach_spec_null_intent_reviewed_and_refused_until_approved() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 2);
    let (_dir, db) = test_db();
    db.insert_graph(&sample_graph("g1")).unwrap();
    let mut spec = make_spec("s1", "bound", None);
    spec.graph_id = Some("g1".to_string());
    spec.review_state = SpecReviewState::Unreviewed;
    spec.intent = None;
    db.insert_graph_spec(&spec).unwrap();
    let stored = db.get_graph_spec("s1").unwrap().unwrap();
    assert_eq!(stored.intent, None);
    assert_eq!(stored.review_state, SpecReviewState::Unreviewed);

    let err = crate::daemon::handler_run_prepare::validate_specs_approved_for_run(&db, "g1", None)
        .unwrap_err();
    assert!(
        err.contains("spec 'bound' is unreviewed: review findings: []"),
        "{err}"
    );

    db.set_spec_review_result("s1", SpecReviewState::Approved, Some(&[]))
        .unwrap();
    crate::daemon::handler_run_prepare::validate_specs_approved_for_run(&db, "g1", None).unwrap();
}

#[tokio::test]
async fn queue_refusal_and_run_skip() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 2);
    let (_dir, db) = test_db();
    let mut spec = make_spec("s1", "qspec", Some("i"));
    spec.review_state = SpecReviewState::Rejected;
    spec.review_findings = Some(vec![SpecReviewFinding {
        severity: "high".to_string(),
        text: "bad".to_string(),
    }]);
    db.insert_graph_spec(&spec).unwrap();

    db.insert_queue(&Queue {
        id: "q1".to_string(),
        name: "q1".to_string(),
        created_at: chrono::Utc::now(),
    })
    .unwrap();
    // Force-insert member to simulate a queue run scenario for skip detection.
    db.append_queue_member("q1", "s1", None).unwrap();
    // Run skip detection: queue run skips non-approved pending members.
    let skipped = db.queue_unapproved_pending_members("q1").unwrap();
    assert_eq!(skipped.len(), 1);
    assert_eq!(skipped[0].id, "s1");

    // Queue run must not be refused at prelaunch for non-approved members; the
    // run proceeds and dispatch skips them (and logs each skip once).
    db.insert_graph(&sample_graph("gq")).unwrap();
    crate::daemon::handler_run_prepare::validate_specs_approved_for_run(&db, "gq", Some("q1"))
        .unwrap();
}

#[tokio::test]
async fn placeholder_never_queued() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 2);
    let (_dir, db) = test_db();
    db.insert_graph(&sample_graph("g1")).unwrap();
    let placeholder = crate::graph_engine::no_spec_placeholder("g1");
    assert_eq!(placeholder.review_state, SpecReviewState::Approved);
    assert!(crate::graph_engine::is_no_spec_placeholder(&placeholder));
    db.insert_graph_spec(&placeholder).unwrap();
    // Must not be picked up for review.
    let claimed = db.claim_next_unreviewed_spec().unwrap();
    assert!(claimed.is_none());
    let stored = db.get_graph_spec(&placeholder.id).unwrap().unwrap();
    assert_eq!(stored.review_state, SpecReviewState::Approved);
}

fn make_spec_for_session(id: &str, name: &str, intent: Option<&str>, session: &str) -> GraphSpec {
    let mut spec = make_spec(id, name, intent);
    spec.created_by_session = Some(session.to_string());
    spec
}

fn insert_session(db: &Database, id: &str, workdir: &str) {
    db.insert_interactive_session(id, id, "test", workdir, None, None, "interactive", None)
        .unwrap();
}

async fn process_all_sync(db: &Arc<Database>) {
    // Process sequentially so drains see a stable state per completion.
    let _ = db.requeue_in_review_specs();
    while let Some(spec) = db.claim_next_unreviewed_spec().unwrap() {
        spec_review::review_one(Arc::clone(db), spec).await.unwrap();
    }
}

#[tokio::test]
async fn three_parallel_specs_produce_one_message() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 3);
    let (_dir, db) = test_db();
    insert_session(&db, "sess-a", "/tmp/proj");
    for (id, name) in [("s1", "one"), ("s2", "two"), ("s3", "three")] {
        db.insert_graph_spec(&make_spec_for_session(id, name, Some("i"), "sess-a"))
            .unwrap();
    }
    // One rejection keeps the batch noisy so the failure-only drain still
    // sends its single batched message.
    spec_review::set_review_runner_for_tests(Arc::new(|_, _, prompt| {
        Box::pin(async move {
            if prompt.contains("Spec name: three") {
                Ok(
                    r#"{"verdict":"rejected","findings":[{"severity":"high","text":"nope"}]}"#
                        .into(),
                )
            } else {
                Ok(r#"{"verdict":"approved","findings":[]}"#.into())
            }
        })
    }));
    // Run all reviews concurrently via the worker path logic: claim+spawn
    // up to max_parallel, wait for completions, then drain remaining.
    for _ in 0..20 {
        spec_review::run_pending_reviews(Arc::clone(&db))
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        if db.count_in_review_specs().unwrap() == 0 {
            if db.claim_next_unreviewed_spec().unwrap().is_none() {
                break;
            } else {
                // shouldn't happen, but keep consistent
            }
        }
    }
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    spec_review::clear_review_runner_for_tests();
    let sends = db
        .list_pending_scheduled_prompts_for_session("sess-a")
        .unwrap();
    assert_eq!(
        sends.len(),
        1,
        "expected one batched message, got {sends:?}"
    );
    assert!(sends[0].prompt.contains("3 reviewed"));
    assert!(sends[0].prompt.contains("one -> approved"));
    assert!(sends[0].prompt.contains("two -> approved"));
    assert!(sends[0].prompt.contains("three -> rejected"));
}

#[tokio::test]
async fn mid_drain_spec_joins_same_message() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 2);
    let (_dir, db) = test_db();
    insert_session(&db, "sess-a", "/tmp/proj");
    db.insert_graph_spec(&make_spec_for_session("s1", "first", Some("i"), "sess-a"))
        .unwrap();
    db.insert_graph_spec(&make_spec_for_session("s2", "second", Some("i"), "sess-a"))
        .unwrap();

    // Rejections keep the failure-only drain noisy for this batching test.
    spec_review::set_review_runner_for_tests(Arc::new(|_, _, _| {
        Box::pin(async {
            Ok(r#"{"verdict":"rejected","findings":[{"severity":"high","text":"bad"}]}"#.into())
        })
    }));

    // Complete s1 while s2 remains in_review: no drain fires because session
    // still has a pending review.
    let a = db.claim_next_unreviewed_spec().unwrap().unwrap();
    let b = db.claim_next_unreviewed_spec().unwrap().unwrap();
    spec_review::review_one(Arc::clone(&db), a).await.unwrap();
    assert!(db
        .list_pending_scheduled_prompts_for_session("sess-a")
        .unwrap()
        .is_empty());

    // Spec added while drain is pending joins the same eventual message.
    db.insert_graph_spec(&make_spec_for_session("s3", "third", Some("i"), "sess-a"))
        .unwrap();
    let c = db.claim_next_unreviewed_spec().unwrap().unwrap();
    spec_review::review_one(Arc::clone(&db), c).await.unwrap();
    assert!(db
        .list_pending_scheduled_prompts_for_session("sess-a")
        .unwrap()
        .is_empty());

    // Last pending spec completes -> one drain containing all three.
    spec_review::review_one(Arc::clone(&db), b).await.unwrap();
    spec_review::clear_review_runner_for_tests();
    let sends = db
        .list_pending_scheduled_prompts_for_session("sess-a")
        .unwrap();
    assert_eq!(
        sends.len(),
        1,
        "expected one batched message, got {sends:?}"
    );
    assert!(
        sends[0].prompt.contains("3 reviewed"),
        "{}",
        sends[0].prompt
    );
    assert!(sends[0].prompt.contains("first"), "{}", sends[0].prompt);
    assert!(sends[0].prompt.contains("second"), "{}", sends[0].prompt);
    assert!(sends[0].prompt.contains("third"), "{}", sends[0].prompt);
}

#[tokio::test]
async fn two_sessions_get_one_message_each() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 2);
    let (_dir, db) = test_db();
    insert_session(&db, "sess-a", "/tmp/a");
    insert_session(&db, "sess-b", "/tmp/b");
    db.insert_graph_spec(&make_spec_for_session("s1", "a1", Some("i"), "sess-a"))
        .unwrap();
    db.insert_graph_spec(&make_spec_for_session("s2", "b1", Some("i"), "sess-b"))
        .unwrap();
    spec_review::set_review_runner_for_tests(Arc::new(|_, _, _| {
        Box::pin(async {
            Ok(r#"{"verdict":"rejected","findings":[{"severity":"high","text":"bad"}]}"#.into())
        })
    }));
    process_all_sync(&db).await;
    spec_review::clear_review_runner_for_tests();
    let a = db
        .list_pending_scheduled_prompts_for_session("sess-a")
        .unwrap();
    let b = db
        .list_pending_scheduled_prompts_for_session("sess-b")
        .unwrap();
    assert_eq!(a.len(), 1);
    assert_eq!(b.len(), 1);
    assert!(a[0].prompt.contains("a1") && !a[0].prompt.contains("b1"));
    assert!(b[0].prompt.contains("b1") && !b[0].prompt.contains("a1"));
}

#[tokio::test]
async fn dead_session_preserves_message() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 1);
    let (_dir, db) = test_db();
    insert_session(&db, "sess-dead", "/tmp/dead");
    db.insert_graph_spec(&make_spec_for_session("s1", "gone", Some("i"), "sess-dead"))
        .unwrap();
    // Rejected so the failure-only drain still emits the dead-target send.
    // make session not live/dead by marking it finished/removed from active? delivery uses hub liveness;
    // simulate by removing session row so delivery treats as dead target? get_session_workdir may fail.
    // Keep row for workdir resolution but deliver against empty hub.
    spec_review::set_review_runner_for_tests(Arc::new(|_, _, _| {
        Box::pin(async {
            Ok(r#"{"verdict":"rejected","findings":[{"severity":"high","text":"bad"}]}"#.into())
        })
    }));
    process_all_sync(&db).await;
    spec_review::clear_review_runner_for_tests();
    let sends = db
        .list_pending_scheduled_prompts_for_session("sess-dead")
        .unwrap();
    assert_eq!(sends.len(), 1);
    // Deliver with no live sessions -> preserved as failed (dead-target path).
    let hub = crate::sessions::SessionHub::with_broadcast_capacity(Arc::clone(&db), "h".into(), 8);
    let mut held = crate::scheduler::cron_scheduler::held_sends::HeldTracker::new();
    crate::scheduler::cron_scheduler::scheduled_prompts::deliver_due_scheduled_prompts(
        &db, &hub, &mut held,
    );
    let failed = db
        .list_failed_scheduled_prompts_for_workdir("/tmp/dead")
        .unwrap();
    assert_eq!(failed.len(), 1);
    assert!(failed[0].prompt.contains("gone"));
}

#[tokio::test]
async fn null_session_produces_no_message_but_spec_readable() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 1);
    let (_dir, db) = test_db();
    db.insert_graph_spec(&make_spec("s1", "anon", Some("i")))
        .unwrap();
    spec_review::set_review_runner_for_tests(Arc::new(|_, _, _| {
        Box::pin(async { Ok(r#"{"verdict":"approved","findings":[]}"#.into()) })
    }));
    process_all_sync(&db).await;
    spec_review::clear_review_runner_for_tests();
    // No scheduled prompts at all.
    let due = db
        .list_due_scheduled_prompts(chrono::Utc::now() + chrono::Duration::hours(1))
        .unwrap();
    assert!(due.is_empty());
    let spec = db.get_graph_spec("s1").unwrap().unwrap();
    assert_eq!(spec.review_state, SpecReviewState::Approved);
    assert_eq!(spec.name, "anon");
}

#[tokio::test]
async fn reupdate_after_drain_opens_new_set_without_resending_old() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 1);
    let (_dir, db) = test_db();
    insert_session(&db, "sess-a", "/tmp/proj");
    db.insert_graph_spec(&make_spec_for_session("s1", "first", Some("i"), "sess-a"))
        .unwrap();
    spec_review::set_review_runner_for_tests(Arc::new(|_, _, _| {
        Box::pin(async {
            Ok(r#"{"verdict":"rejected","findings":[{"severity":"high","text":"bad"}]}"#.into())
        })
    }));
    process_all_sync(&db).await;
    let sends = db
        .list_pending_scheduled_prompts_for_session("sess-a")
        .unwrap();
    assert_eq!(sends.len(), 1);
    // consume first send
    for s in &sends {
        db.delete_scheduled_prompt(&s.id).unwrap();
    }

    // re-update triggers re-review: mark unreviewed as handler would
    {
        let effective =
            crate::daemon::handler_specs_helpers::effective_spec_review_for_graph(&db, None)
                .unwrap();
        crate::daemon::handler_specs_helpers::mark_spec_dirty_for_effective_review(
            &db, "s1", effective,
        )
        .unwrap();
    }
    process_all_sync(&db).await;
    spec_review::clear_review_runner_for_tests();
    let sends2 = db
        .list_pending_scheduled_prompts_for_session("sess-a")
        .unwrap();
    assert_eq!(sends2.len(), 1, "only new drain, old set never resent");
    assert!(sends2[0].prompt.contains("1 reviewed"));
}

/// The drain send carries the reviewed specs' graph id, so a merged delivery
/// can name it in the `spec review` header of a merged delivery.
#[tokio::test]
async fn drain_send_carries_the_specs_graph_id() {
    let (_dir, db) = test_db();
    insert_session(&db, "sess-g", "/tmp/proj");
    db.insert_graph(&sample_graph("g-9")).unwrap();
    let mut spec = make_spec_for_session("s9", "ninth", Some("i"), "sess-g");
    spec.graph_id = Some("g-9".to_string());
    // Rejected: the failure-only drain stays silent on all-approved batches.
    spec.review_state = SpecReviewState::Rejected;
    db.insert_graph_spec(&spec).unwrap();

    crate::graph_engine::spec_review_drain::drain_if_ready(&db, Some("sess-g"), None).unwrap();

    let sends = db
        .list_pending_scheduled_prompts_for_session("sess-g")
        .unwrap();
    assert_eq!(sends.len(), 1);
    let provenance = sends[0]
        .provenance
        .as_ref()
        .expect("drain send carries provenance");
    assert_eq!(provenance.kind, "spec_review");
    assert_eq!(provenance.graph_id, "g-9");
}

fn reviewed_spec(id: &str, state: SpecReviewState) -> GraphSpec {
    let mut spec = make_spec(id, id, Some("i"));
    spec.review_state = state;
    spec
}

fn finding(severity: &str, text: &str) -> SpecReviewFinding {
    SpecReviewFinding {
        severity: severity.to_string(),
        text: text.to_string(),
    }
}

/// The drain message pins verdict counts, block ordering, and finding lines.
#[test]
fn format_message_orders_blocks_without_tiers() {
    use crate::graph_engine::spec_review_drain::format_review_message;
    let mut rejected = reviewed_spec("s-rej", SpecReviewState::Rejected);
    rejected.review_findings = Some(vec![finding("high", "contradicts intent")]);
    let mut errored = reviewed_spec("s-err", SpecReviewState::ReviewError);
    errored.review_findings = Some(vec![finding("high", "boom")]);
    let mut big = reviewed_spec("s-big", SpecReviewState::Approved);
    big.review_findings = Some(vec![finding("low", "nit"), finding("medium", "smell")]);
    let tiny = reviewed_spec("s-tiny", SpecReviewState::Approved);

    let msg = format_review_message(&[tiny, big, errored, rejected]);
    let expected = "Spec review finished: 4 reviewed, 2 approved, 1 rejected, 1 errors.\n\
        s-rej -> rejected\n  [high] contradicts intent\n\
        s-err -> review_error\n  [high] boom\n\
        s-big -> approved\n  [low] nit\n  [medium] smell\n\
        s-tiny -> approved";
    assert_eq!(msg, expected);
    assert!(!msg.contains("tier"));
}

/// Over-cap messages drop low-severity findings first and end with the
/// recall suffix instead of silently truncating.
#[test]
fn format_message_caps_at_6000_chars_dropping_low_first() {
    use crate::graph_engine::spec_review_drain::format_review_message;
    let mut noisy = reviewed_spec("s-big", SpecReviewState::Approved);
    let mut findings = vec![finding("medium", "keep me")];
    for i in 0..200 {
        findings.push(finding("low", &format!("nit number {i} with padding text")));
    }
    noisy.review_findings = Some(findings);

    let msg = format_review_message(&[noisy]);
    assert!(msg.chars().count() <= 6000, "len {}", msg.chars().count());
    assert!(
        msg.contains("  [medium] keep me"),
        "medium findings survive a low-severity trim:\n{msg}"
    );
    assert!(
        !msg.contains("[low]"),
        "low findings are dropped first:\n{msg}"
    );
    assert!(
        msg.ends_with("(+200 more findings: read them with the spec tool)"),
        "capped message ends with the recall suffix:\n{msg}"
    );
}

/// The reviewer's timeout comes from `spec_review.timeout_seconds`, not from
/// the probe timeout: raising the probe setting must not move it.
#[test]
fn review_timeout_uses_the_review_key() {
    use crate::domain::canopy_config::CanopyConfig;

    let cfg = CanopyConfig::default();
    assert_eq!(
        spec_review::review_timeout_secs(&cfg),
        300,
        "default review timeout is 300 s"
    );

    let mut cfg = CanopyConfig::default();
    cfg.spec_review.timeout_seconds = 600;
    cfg.agents.probe_timeout_seconds = 45;
    assert_eq!(
        spec_review::review_timeout_secs(&cfg),
        600,
        "the review key wins over the probe timeout"
    );
}

/// A timed-out review names the limit it hit and the key to raise.
#[test]
fn timeout_error_names_the_limit_and_key() {
    assert_eq!(
        spec_review::timeout_error(300),
        "spec review timed out after 300 s; raise spec_review.timeout_seconds"
    );
}

/// A `disabled` graph runs bound specs without the unapproved-spec refusal,
/// while an `inherit` graph still bails while the global switch is on.
#[tokio::test]
async fn disabled_graph_skips_unapproved_refusal() {
    use crate::domain::graphs::GraphSpecReviewMode;

    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 2);
    let (_dir, db) = test_db();
    let mut disabled = sample_graph("gd");
    disabled.spec_review_mode = GraphSpecReviewMode::Disabled;
    db.insert_graph(&disabled).unwrap();
    db.insert_graph(&sample_graph("gi")).unwrap();
    for (id, graph_id) in [("s1", "gd"), ("s2", "gi")] {
        let mut spec = make_spec(id, "bound", None);
        spec.graph_id = Some(graph_id.to_string());
        spec.review_state = SpecReviewState::Unreviewed;
        db.insert_graph_spec(&spec).unwrap();
    }
    spec_review::bail_if_unqueued_specs_unapproved(&db, "gd").unwrap();
    assert!(
        spec_review::bail_if_unqueued_specs_unapproved(&db, "gi").is_err(),
        "inherit graph with an unapproved spec must still bail while review is on"
    );
}

// ── crew reviewer, smart default, auto-enqueue, failure-only drain ──

/// The review is inactive until a reviewer is configured: a fresh install
/// (default `enabled = true`, no crew/platform) never blocks, and an
/// explicit `enabled = false` always opts out.
#[test]
fn review_is_inactive_until_a_reviewer_is_configured() {
    assert!(
        !SpecReviewConfig::default().is_active(),
        "fresh default must not block"
    );
    let crew_only = SpecReviewConfig {
        crew: "team".to_string(),
        ..SpecReviewConfig::default()
    };
    assert!(crew_only.is_active());
    let platform_only = SpecReviewConfig {
        platform: "stub".to_string(),
        ..SpecReviewConfig::default()
    };
    assert!(platform_only.is_active());
    let opted_out = SpecReviewConfig {
        platform: "stub".to_string(),
        enabled: false,
        ..SpecReviewConfig::default()
    };
    assert!(!opted_out.is_active(), "enabled = false always opts out");
}

fn write_crew_config(home: &std::path::Path, crew: &str) {
    let dir = home.join(".canopy");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.toml"),
        format!("[spec_review]\nenabled = true\ncrew = \"{crew}\"\nmax_parallel = 1\n"),
    )
    .unwrap();
}

fn crew_member(platform: &str) -> CrewMember {
    CrewMember {
        position: 0,
        platform: platform.to_string(),
        model: None,
        model_ref: None,
        timeout_minutes: None,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
    }
}

fn make_queue(db: &Database, id: &str) {
    db.insert_queue(&Queue {
        id: id.to_string(),
        name: id.to_string(),
        created_at: chrono::Utc::now(),
    })
    .unwrap();
}

/// A crew reviewer resolves its pair per attempt and rotates to the next
/// member when an attempt fails: the first runner failure on `pa` must be
/// followed by a success on `pb`.
#[tokio::test]
async fn crew_reviewer_rotates_across_members_on_failure() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_crew_config(home.path(), "team");
    let (_dir, db) = test_db();
    db.crew_create("team", None, &[crew_member("pa"), crew_member("pb")], &[])
        .unwrap();
    db.insert_graph_spec(&make_spec("s1", "a", Some("i")))
        .unwrap();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen2 = Arc::clone(&seen);
    spec_review::set_review_runner_for_tests(Arc::new(move |platform, _model, _prompt| {
        let seen = seen2.clone();
        Box::pin(async move {
            seen.lock().unwrap().push(platform.clone());
            if platform == "pa" {
                Err(anyhow::Error::msg("quota on pa"))
            } else {
                Ok(r#"{"verdict":"approved","findings":[]}"#.to_string())
            }
        })
    }));
    let spec = db.get_graph_spec("s1").unwrap().unwrap();
    spec_review::review_one(Arc::clone(&db), spec)
        .await
        .unwrap();
    spec_review::clear_review_runner_for_tests();
    assert_eq!(*seen.lock().unwrap(), vec!["pa", "pb"]);
    assert_eq!(
        db.get_graph_spec("s1").unwrap().unwrap().review_state,
        SpecReviewState::Approved
    );
}

/// The review consumer's override reaches the runner: a model swap on the
/// base crew changes the pair the review runs with, without copying the
/// crew.
#[tokio::test]
async fn crew_override_model_swap_reaches_the_runner() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    let dir = home.path().join(".canopy");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.toml"),
        "[spec_review]\nenabled = true\ncrew = \"team\"\nmax_parallel = 1\n\
         [spec_review.crew_override]\nmodel = \"strong\"\n",
    )
    .unwrap();
    let (_dir, db) = test_db();
    db.crew_create(
        "team",
        None,
        &[CrewMember {
            position: 0,
            platform: "pa".to_string(),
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
    db.insert_graph_spec(&make_spec("s1", "a", Some("i")))
        .unwrap();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen2 = Arc::clone(&seen);
    spec_review::set_review_runner_for_tests(Arc::new(move |platform, model, _prompt| {
        let seen = seen2.clone();
        Box::pin(async move {
            seen.lock().unwrap().push((platform.clone(), model.clone()));
            Ok(r#"{"verdict":"approved","findings":[]}"#.to_string())
        })
    }));
    let spec = db.get_graph_spec("s1").unwrap().unwrap();
    spec_review::review_one(Arc::clone(&db), spec)
        .await
        .unwrap();
    spec_review::clear_review_runner_for_tests();
    assert_eq!(
        *seen.lock().unwrap(),
        vec![("pa".to_string(), "strong".to_string())]
    );
    assert_eq!(
        db.get_graph_spec("s1").unwrap().unwrap().review_state,
        SpecReviewState::Approved
    );
}

/// A missing crew cannot resolve a pair: the spec lands in `review_error`
/// naming the crew instead of hanging.
#[tokio::test]
async fn missing_crew_records_a_review_error() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_crew_config(home.path(), "ghost");
    let (_dir, db) = test_db();
    db.insert_graph_spec(&make_spec("s1", "a", Some("i")))
        .unwrap();
    spec_review::set_review_runner_for_tests(Arc::new(|_, _, _| {
        Box::pin(async { Ok(r#"{"verdict":"approved","findings":[]}"#.into()) })
    }));
    let spec = db.get_graph_spec("s1").unwrap().unwrap();
    spec_review::review_one(Arc::clone(&db), spec)
        .await
        .unwrap();
    spec_review::clear_review_runner_for_tests();
    let stored = db.get_graph_spec("s1").unwrap().unwrap();
    assert_eq!(stored.review_state, SpecReviewState::ReviewError);
    let text = serde_json::to_string(&stored.review_findings).unwrap();
    assert!(text.contains("ghost"), "{text}");
}

/// The stored auto-enqueue target round-trips and clears on take.
#[test]
fn review_queue_target_roundtrips_and_clears() {
    let (_dir, db) = test_db();
    db.insert_graph_spec(&make_spec("s1", "a", Some("i")))
        .unwrap();
    assert_eq!(db.take_spec_review_queue("s1").unwrap(), None);
    db.set_spec_review_queue("s1", "q1").unwrap();
    assert_eq!(
        db.take_spec_review_queue("s1").unwrap(),
        Some("q1".to_string())
    );
    assert_eq!(db.take_spec_review_queue("s1").unwrap(), None);
}

/// An approved spec with a stored queue target joins that queue.
#[tokio::test]
async fn approved_spec_with_queue_target_joins_queue() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 1);
    let (_dir, db) = test_db();
    make_queue(&db, "q1");
    db.insert_graph_spec(&make_spec("s1", "a", Some("i")))
        .unwrap();
    db.set_spec_review_queue("s1", "q1").unwrap();
    spec_review::set_review_runner_for_tests(Arc::new(|_, _, _| {
        Box::pin(async { Ok(r#"{"verdict":"approved","findings":[]}"#.into()) })
    }));
    process_all_sync(&db).await;
    spec_review::clear_review_runner_for_tests();
    let stored = db.get_graph_spec("s1").unwrap().unwrap();
    assert_eq!(stored.review_state, SpecReviewState::Approved);
    assert!(db.queue_has_member("q1", "s1").unwrap());
    assert_eq!(db.take_spec_review_queue("s1").unwrap(), None);
}

/// A rejected spec with a stored queue target stays out of the queue.
#[tokio::test]
async fn rejected_spec_with_queue_target_stays_out() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 1);
    let (_dir, db) = test_db();
    make_queue(&db, "q1");
    db.insert_graph_spec(&make_spec("s1", "a", Some("i")))
        .unwrap();
    db.set_spec_review_queue("s1", "q1").unwrap();
    spec_review::set_review_runner_for_tests(Arc::new(|_, _, _| {
        Box::pin(async {
            Ok(r#"{"verdict":"rejected","findings":[{"severity":"high","text":"bad"}]}"#.into())
        })
    }));
    process_all_sync(&db).await;
    spec_review::clear_review_runner_for_tests();
    let stored = db.get_graph_spec("s1").unwrap().unwrap();
    assert_eq!(stored.review_state, SpecReviewState::Rejected);
    assert!(!db.queue_has_member("q1", "s1").unwrap());
}

/// An all-approved batch drains silently: routine approval noise never
/// pages the session.
#[tokio::test]
async fn all_approved_batch_stays_silent() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 2);
    let (_dir, db) = test_db();
    insert_session(&db, "sess-quiet", "/tmp/quiet");
    for id in ["s1", "s2"] {
        db.insert_graph_spec(&make_spec_for_session(id, id, Some("i"), "sess-quiet"))
            .unwrap();
    }
    spec_review::set_review_runner_for_tests(Arc::new(|_, _, _| {
        Box::pin(async { Ok(r#"{"verdict":"approved","findings":[]}"#.into()) })
    }));
    process_all_sync(&db).await;
    spec_review::clear_review_runner_for_tests();
    assert!(
        db.list_pending_scheduled_prompts_for_session("sess-quiet")
            .unwrap()
            .is_empty(),
        "all-approved batches send nothing"
    );
}

/// A batch with a review error still pages the session.
#[tokio::test]
async fn review_error_batch_sends() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 1);
    let (_dir, db) = test_db();
    insert_session(&db, "sess-err", "/tmp/err");
    db.insert_graph_spec(&make_spec_for_session("s1", "bad", Some("i"), "sess-err"))
        .unwrap();
    spec_review::set_review_runner_for_tests(Arc::new(|_, _, _| {
        Box::pin(async move { Err(anyhow::Error::msg("reviewer down")) })
    }));
    process_all_sync(&db).await;
    spec_review::clear_review_runner_for_tests();
    let stored = db.get_graph_spec("s1").unwrap().unwrap();
    assert_eq!(stored.review_state, SpecReviewState::ReviewError);
    let sends = db
        .list_pending_scheduled_prompts_for_session("sess-err")
        .unwrap();
    assert_eq!(sends.len(), 1);
    assert!(sends[0].prompt.contains("1 errors"), "{}", sends[0].prompt);
}

/// A verdict that lands after the operator override must not overwrite it:
/// the conditional write finds `review_state` no longer `in_review`, takes
/// no queue id and enqueues nothing.
#[tokio::test]
async fn rejected_verdict_after_operator_override_changes_nothing() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 2);
    let (_dir, db) = test_db();
    db.insert_graph_spec(&make_spec("s1", "a", Some("i")))
        .unwrap();
    db.insert_queue(&Queue {
        id: "q1".to_string(),
        name: "q1".to_string(),
        created_at: chrono::Utc::now(),
    })
    .unwrap();

    // The review claims the spec, then the operator override lands while
    // the verdict is still in flight.
    let spec = db.claim_next_unreviewed_spec().unwrap().unwrap();
    assert_eq!(spec.review_state, SpecReviewState::InReview);
    db.set_spec_review_queue("s1", "q1").unwrap();
    let overridden = db
        .approve_spec_review_by_operator("s1", "five rounds, wording only")
        .unwrap();
    assert_eq!(overridden, Some(Some("q1".to_string())));

    spec_review::set_review_runner_for_tests(Arc::new(|_, _, _| {
        Box::pin(async {
            Ok(r#"{"verdict":"rejected","findings":[{"severity":"high","text":"bad"}]}"#.into())
        })
    }));
    spec_review::review_one(Arc::clone(&db), spec)
        .await
        .unwrap();
    spec_review::clear_review_runner_for_tests();

    let stored = db.get_graph_spec("s1").unwrap().unwrap();
    assert_eq!(stored.review_state, SpecReviewState::Approved);
    let findings = stored.review_findings.unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].severity, "info");
    assert_eq!(
        findings[0].text,
        "approved by operator: five rounds, wording only"
    );
    assert!(!db.queue_has_member("q1", "s1").unwrap());
}

// ── spec review vs Intelligence decisions ──

fn seed_decision(
    db: &Database,
    id: &str,
    status: &str,
    title: &str,
    body: &str,
    project_hash: &str,
) {
    db.upsert_intelligence_node(crate::db::intelligence::IntelligenceNodeInput {
        id: Some(id.to_string()),
        kind: Some("decision".to_string()),
        status: Some(status.to_string()),
        title: Some(title.to_string()),
        body: Some(body.to_string()),
        body_replace: None,
        project_hash: Some(Some(project_hash.to_string())),
        session_id: None,
        metadata: None,
        relations: None,
    })
    .unwrap();
}

#[test]
fn prompt_contrasts_specs_against_decisions() {
    assert!(spec_review::SPEC_REVIEW_PROMPT.contains("(d)"));
    assert!(spec_review::SPEC_REVIEW_PROMPT.contains("decisions"));
    assert!(spec_review::SPEC_REVIEW_PROMPT.contains("id and title"));
}

#[tokio::test]
async fn contradicting_spec_is_rejected_citing_node() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 1);
    let (_dir, db) = test_db();
    let hash = crate::domain::project::workdir_hash("/tmp/proj");
    seed_decision(
        &db,
        "dec-1",
        "noted",
        "SQLite for metadata",
        "Store metadata in SQLite.",
        &hash,
    );
    seed_decision(
        &db,
        "dec-old",
        "deprecated",
        "Legacy flat files",
        "Store metadata in flat files.",
        &hash,
    );
    let mut spec = make_spec("s1", "store metadata in flat files", Some("i"));
    spec.workdir = Some("/tmp/proj".to_string());
    db.insert_graph_spec(&spec).unwrap();
    let seen = Arc::new(std::sync::Mutex::new(String::new()));
    let seen2 = Arc::clone(&seen);
    spec_review::set_review_runner_for_tests(Arc::new(move |_, _, prompt| {
        let seen = seen2.clone();
        Box::pin(async move {
            *seen.lock().unwrap() = prompt;
            Ok(r#"{"verdict":"rejected","findings":[{"severity":"high","text":"contradicts [dec-1] SQLite for metadata"}]}"#.into())
        })
    }));
    process_all_sync(&db).await;
    spec_review::clear_review_runner_for_tests();
    let prompt = seen.lock().unwrap().clone();
    assert!(prompt.contains("Active project decisions"), "{prompt}");
    assert!(prompt.contains("dec-1"), "{prompt}");
    assert!(prompt.contains("SQLite for metadata"), "{prompt}");
    assert!(!prompt.contains("dec-old"), "{prompt}");
    let stored = db.get_graph_spec("s1").unwrap().unwrap();
    assert_eq!(stored.review_state, SpecReviewState::Rejected);
    let findings = stored.review_findings.unwrap();
    assert!(findings[0].text.contains("dec-1"), "{}", findings[0].text);
    assert!(
        findings[0].text.contains("SQLite for metadata"),
        "{}",
        findings[0].text
    );
}

#[tokio::test]
async fn compatible_spec_passes_with_decisions_listed() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path(), true, 1);
    let (_dir, db) = test_db();
    let hash = crate::domain::project::workdir_hash("/tmp/proj");
    seed_decision(
        &db,
        "dec-1",
        "noted",
        "SQLite for metadata",
        "Store metadata in SQLite.",
        &hash,
    );
    let mut spec = make_spec("s1", "use sqlite", Some("i"));
    spec.workdir = Some("/tmp/proj".to_string());
    db.insert_graph_spec(&spec).unwrap();
    let seen = Arc::new(std::sync::Mutex::new(String::new()));
    let seen2 = Arc::clone(&seen);
    spec_review::set_review_runner_for_tests(Arc::new(move |_, _, prompt| {
        let seen = seen2.clone();
        Box::pin(async move {
            *seen.lock().unwrap() = prompt;
            Ok(r#"{"verdict":"approved","findings":[]}"#.into())
        })
    }));
    process_all_sync(&db).await;
    spec_review::clear_review_runner_for_tests();
    let prompt = seen.lock().unwrap().clone();
    assert!(prompt.contains("dec-1"), "{prompt}");
    let stored = db.get_graph_spec("s1").unwrap().unwrap();
    assert_eq!(stored.review_state, SpecReviewState::Approved);
}
