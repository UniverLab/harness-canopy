//! Part 06 of `tests`: the first-prompt gate. A waiting spawn prompt is not
//! held by the delivery merge window, and ordinary sends to its session wait
//! behind it. Every pass runs at a fixed instant through `deliver_due_at`.
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use tempfile::TempDir;

use crate::db::scheduled_prompts::ScheduledPromptProvenance;
use crate::db::Database;
use crate::scheduler::cron_scheduler::held_sends::HeldTracker;
use crate::scheduler::cron_scheduler::scheduled_prompts::{deliver_due_at, DeliveryOptions};
use crate::sessions::{SessionHub, SessionKind, SpawnRequest};

/// The merge window the gate tests run with, in seconds.
const WINDOW_S: u64 = 60;

fn options(window_s: u64) -> DeliveryOptions {
    DeliveryOptions {
        window_s,
        max_hold_s: 0,
        pre_escape_quiet_s: 0,
    }
}

fn test_db() -> (Arc<Database>, TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::new(&dir.path().join("test.db")).expect("test database");
    (Arc::new(db), dir)
}

fn test_hub(db: &Arc<Database>) -> SessionHub {
    SessionHub::with_broadcast_capacity(Arc::clone(db), "test-host".to_string(), 256)
}

fn agent_spawn(cli: &str) -> SpawnRequest {
    SpawnRequest {
        kind: SessionKind::Agent,
        cli: cli.to_string(),
        model: None,
        workdir: "/tmp".to_string(),
        name: None,
        prompt: None,
        interactive_args: None,
        fallback_args: None,
        model_flag: None,
        id: None,
        harness_conversation_id: None,
        accent: None,
        yolo: false,
        preserve_args: false,
    }
}

/// Poll the session's parsed screen until `needle` shows up, failing the
/// test if it never does.
fn wait_for_output(session: &crate::sessions::HubSession, needle: &str) -> String {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let contents = session.test_contents().unwrap_or_default();
        if contents.contains(needle) {
            return contents;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "output never arrived: expected {needle:?} in {contents:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The child behind a fake named harness: echoes like `cat` so delivery is
/// observable on the screen, but ignores the extra argv the ambient registry
/// may inject for the named CLI.
fn stub_echo(dir: &TempDir) -> String {
    let stub = dir.path().join("stub-echo");
    std::fs::write(&stub, "#!/bin/sh\nexec cat\n").expect("write stub");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755))
            .expect("chmod stub");
    }
    stub.to_string_lossy().into_owned()
}

/// Spawn a session that keeps `cli` (so its declared startup patterns apply)
/// while the child is the echo stub; the screen is driven via `ingest_chunk`.
fn spawn_named_harness(
    db: &Arc<Database>,
    dir: &TempDir,
    cli: &str,
) -> (SessionHub, Arc<crate::sessions::HubSession>) {
    let hub = test_hub(db);
    hub.set_command_override(&stub_echo(dir));
    let session = hub.spawn(&agent_spawn(cli)).expect("spawn session");
    (hub, session)
}

fn quiet_at(now: DateTime<Utc>, secs_ago: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(now.timestamp() - secs_ago, 0).expect("whole-second timestamp")
}

fn due_send(db: &Database, id: &str, prompt: &str, session_id: &str, fire_at: DateTime<Utc>) {
    db.insert_scheduled_prompt(id, prompt, session_id, Some("/tmp"), fire_at, None, None)
        .expect("insert scheduled send");
}

/// Queue a waiting spawn prompt: a send with `first_prompt` provenance.
fn due_first_prompt(
    db: &Database,
    id: &str,
    prompt: &str,
    session_id: &str,
    fire_at: DateTime<Utc>,
) {
    db.insert_scheduled_prompt(
        id,
        prompt,
        session_id,
        Some("/tmp"),
        fire_at,
        None,
        Some(&ScheduledPromptProvenance::first_prompt()),
    )
    .expect("insert first prompt send");
}

/// Ids of the sends still due at `now`, in delivery order.
fn due_ids_at(db: &Database, now: DateTime<Utc>) -> Vec<String> {
    db.list_due_scheduled_prompts(now)
        .expect("list due")
        .iter()
        .map(|send| send.id.clone())
        .collect()
}

const STARTUP_QUESTION: &[u8] = b"Do you trust the contents of this project? [y/N]\r\n";
const CLEARED_SCREEN: &[u8] = b"\x1b[2J\x1b[H$ ";

/// A first prompt with a drawn, quiet, question-free harness goes out in the
/// first pass, even though its send was created inside the window.
#[test]
fn first_prompt_with_ready_harness_goes_out_in_first_pass() {
    let (db, dir) = test_db();
    let (hub, session) = spawn_named_harness(&db, &dir, "claude");
    let now = Utc::now();
    session.ingest_chunk(b"$ ");
    session.set_last_output_at_for_test(quiet_at(now, 3));
    due_first_prompt(&db, "fp-ready", "first task ready", &session.id, now);

    deliver_due_at(&db, &hub, &mut HeldTracker::new(), options(WINDOW_S), now);

    assert!(
        due_ids_at(&db, now).is_empty(),
        "a ready first prompt is consumed in the first pass"
    );
    wait_for_output(&session, "first task ready");
    let _ = hub.kill(&session.id);
}

/// A startup question holds the first prompt; the first pass after the
/// question is gone delivers it.
#[test]
fn first_prompt_waits_for_startup_question_then_goes_out_once_gone() {
    let (db, dir) = test_db();
    let (hub, session) = spawn_named_harness(&db, &dir, "claude");
    let now = Utc::now();
    due_first_prompt(&db, "fp-question", "first task question", &session.id, now);
    session.ingest_chunk(STARTUP_QUESTION);
    session.set_last_output_at_for_test(quiet_at(now, 60));
    let mut held = HeldTracker::new();

    deliver_due_at(&db, &hub, &mut held, options(WINDOW_S), now);

    assert_eq!(
        due_ids_at(&db, now),
        vec!["fp-question".to_string()],
        "the startup question holds the first prompt"
    );
    assert!(
        !session
            .test_contents()
            .unwrap_or_default()
            .contains("first task question"),
        "nothing is written while the startup question is on screen"
    );

    let later = now + chrono::Duration::seconds(1);
    session.ingest_chunk(CLEARED_SCREEN);
    session.set_last_output_at_for_test(quiet_at(later, 3));
    deliver_due_at(&db, &hub, &mut held, options(WINDOW_S), later);

    assert!(
        due_ids_at(&db, later).is_empty(),
        "the first pass after the question is gone delivers it"
    );
    wait_for_output(&session, "first task question");
    let _ = hub.kill(&session.id);
}

/// An undrawn screen holds the first prompt; the first pass after the screen
/// is drawn and quiet delivers it.
#[test]
fn first_prompt_waits_for_undrawn_screen_then_goes_out_once_drawn() {
    let (db, dir) = test_db();
    let (hub, session) = spawn_named_harness(&db, &dir, "claude");
    let now = Utc::now();
    due_first_prompt(&db, "fp-undrawn", "first task undrawn", &session.id, now);
    let mut held = HeldTracker::new();

    deliver_due_at(&db, &hub, &mut held, options(WINDOW_S), now);

    assert_eq!(
        due_ids_at(&db, now),
        vec!["fp-undrawn".to_string()],
        "an undrawn screen holds the first prompt"
    );

    let later = now + chrono::Duration::seconds(1);
    session.ingest_chunk(b"$ ");
    session.set_last_output_at_for_test(quiet_at(later, 3));
    deliver_due_at(&db, &hub, &mut held, options(WINDOW_S), later);

    assert!(
        due_ids_at(&db, later).is_empty(),
        "the first pass after the screen is drawn and quiet delivers it"
    );
    wait_for_output(&session, "first task undrawn");
    let _ = hub.kill(&session.id);
}

/// An ordinary send created at the same time as the first prompt waits for
/// its window and goes out only after the first prompt has been delivered.
#[test]
fn ordinary_send_waits_for_its_window_behind_the_first_prompt() {
    let (db, dir) = test_db();
    let (hub, session) = spawn_named_harness(&db, &dir, "claude");
    let now = Utc::now();
    session.ingest_chunk(b"$ ");
    session.set_last_output_at_for_test(quiet_at(now, 3));
    due_first_prompt(&db, "fp-behind", "first task behind", &session.id, now);
    due_send(&db, "ord-behind", "ordinary task behind", &session.id, now);

    deliver_due_at(&db, &hub, &mut HeldTracker::new(), options(WINDOW_S), now);

    assert_eq!(
        due_ids_at(&db, now),
        vec!["ord-behind".to_string()],
        "the first prompt goes out and the ordinary send stays queued"
    );
    let after_first = session.test_contents().unwrap_or_default();
    assert!(
        after_first.contains("first task behind"),
        "the first prompt is delivered in the first pass"
    );
    assert!(
        !after_first.contains("ordinary task behind"),
        "the ordinary send does not go out before its window closes"
    );

    let window_closed = now + chrono::Duration::seconds(61);
    deliver_due_at(
        &db,
        &hub,
        &mut HeldTracker::new(),
        options(WINDOW_S),
        window_closed,
    );

    assert!(
        due_ids_at(&db, window_closed).is_empty(),
        "the ordinary send is delivered once its window has closed"
    );
    let contents = wait_for_output(&session, "ordinary task behind");
    let first_at = contents.find("first task behind");
    let ordinary_at = contents.find("ordinary task behind");
    assert!(
        first_at.is_some() && first_at < ordinary_at,
        "the first prompt lands before the ordinary send: {contents:?}"
    );
    let _ = hub.kill(&session.id);
}

/// A window of 0 keeps sends separate: a ready first prompt goes out first
/// and the ordinary send after it waits for the session to be ready again,
/// then goes out in `fire_at` order.
#[test]
fn window_zero_keeps_first_prompt_and_ordinary_send_separate_in_fire_at_order() {
    let (db, dir) = test_db();
    let (hub, session) = spawn_named_harness(&db, &dir, "claude");
    let now = Utc::now();
    session.ingest_chunk(b"$ ");
    session.set_last_output_at_for_test(quiet_at(now, 3));
    due_first_prompt(
        &db,
        "fp-zero",
        "window zero first",
        &session.id,
        now - chrono::Duration::seconds(60),
    );
    due_send(
        &db,
        "ord-zero",
        "window zero ordinary",
        &session.id,
        now - chrono::Duration::seconds(30),
    );

    let mut held = HeldTracker::new();
    deliver_due_at(&db, &hub, &mut held, options(0), now);

    // The first prompt's write leaves the session busy: the ordinary send is
    // not merged into it and waits for readiness.
    assert_eq!(
        due_ids_at(&db, now),
        vec!["ord-zero".to_string()],
        "the ordinary send waits for the session to be ready again"
    );
    wait_for_output(&session, "window zero first");
    let later = now + chrono::Duration::seconds(1);
    // The child may still be echoing the first prompt, which marks the session
    // active again: age its last output until the pass finds it quiet.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !due_ids_at(&db, later).is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "both sends are consumed once the session is ready"
        );
        session.set_last_output_at_for_test(quiet_at(later, 3));
        deliver_due_at(&db, &hub, &mut held, options(0), later);
        std::thread::sleep(Duration::from_millis(20));
    }
    let contents = wait_for_output(&session, "window zero ordinary");
    assert!(
        contents.find("window zero first") < contents.find("window zero ordinary"),
        "sends go out in fire_at order: {contents:?}"
    );
    let _ = hub.kill(&session.id);
}

/// An ordinary send to a resumed session whose startup question is still up
/// is held: nothing is written and the row stays queued, not recorded.
#[test]
fn resumed_session_not_ready_holds_ordinary_send() {
    let (db, dir) = test_db();
    let (hub, session) = spawn_named_harness(&db, &dir, "claude");
    let now = Utc::now();
    session.ingest_chunk(STARTUP_QUESTION);
    session.set_last_output_at_for_test(quiet_at(now, 60));
    due_send(&db, "ordinary-held", "ordinary held text", &session.id, now);

    deliver_due_at(&db, &hub, &mut HeldTracker::new(), options(WINDOW_S), now);

    assert_eq!(
        due_ids_at(&db, now),
        vec!["ordinary-held".to_string()],
        "an unready session keeps the ordinary send queued"
    );
    assert!(
        !session
            .test_contents()
            .unwrap_or_default()
            .contains("ordinary held text"),
        "nothing is written while the startup question is on screen"
    );
    let _ = hub.kill(&session.id);
}

/// The same resumed session, once its startup question is gone and its
/// screen is drawn and quiet, takes the ordinary send with Enter and
/// consumes the row.
#[test]
fn resumed_session_once_ready_writes_ordinary_send_and_consumes_it() {
    let (db, dir) = test_db();
    let (hub, session) = spawn_named_harness(&db, &dir, "claude");
    let now = Utc::now();
    session.ingest_chunk(STARTUP_QUESTION);
    session.set_last_output_at_for_test(quiet_at(now, 60));
    // Fired a minute ago, so its merge window has closed by the second pass.
    due_send(
        &db,
        "ordinary-ready",
        "ordinary ready text",
        &session.id,
        now - chrono::Duration::seconds(60),
    );
    let mut held = HeldTracker::new();
    deliver_due_at(&db, &hub, &mut held, options(WINDOW_S), now);
    assert_eq!(due_ids_at(&db, now).len(), 1, "held while not ready");

    let later = now + chrono::Duration::seconds(1);
    session.ingest_chunk(CLEARED_SCREEN);
    session.set_last_output_at_for_test(quiet_at(later, 3));
    deliver_due_at(&db, &hub, &mut held, options(WINDOW_S), later);

    assert!(
        due_ids_at(&db, later).is_empty(),
        "once ready, the ordinary send is written and its row consumed"
    );
    // The echo stub only shows the text once Enter has been written to it.
    wait_for_output(&session, "ordinary ready text");
    let _ = hub.kill(&session.id);
}

/// A session that never becomes ready fails its ordinary send past the fail
/// limit: nothing is written and the prompt is listed among the failed sends.
#[test]
fn never_ready_session_fails_ordinary_send_past_the_limit() {
    let (db, dir) = test_db();
    let (hub, session) = spawn_named_harness(&db, &dir, "claude");
    session.ingest_chunk(STARTUP_QUESTION);
    session.set_last_output_at_for_test(session.started_at);
    due_send(
        &db,
        "never-ready",
        "never ready text",
        &session.id,
        session.started_at,
    );
    let later = session.started_at + chrono::Duration::seconds(601);

    deliver_due_at(&db, &hub, &mut HeldTracker::new(), options(WINDOW_S), later);

    assert!(
        due_ids_at(&db, later).is_empty(),
        "the failed row is consumed"
    );
    assert!(
        !session
            .test_contents()
            .unwrap_or_default()
            .contains("never ready text"),
        "a never-ready session is never written to"
    );
    let failed = db
        .list_failed_scheduled_prompts_for_workdir("/tmp")
        .expect("list failed");
    assert!(
        failed.iter().any(|send| send.prompt == "never ready text"),
        "the send is listed among the failed sends: {failed:?}"
    );
    let _ = hub.kill(&session.id);
}
