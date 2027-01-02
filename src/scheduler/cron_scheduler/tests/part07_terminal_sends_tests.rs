//! Scheduled sends to terminal sessions: forced onto the raw path, never
//! merged, held while the user types exactly like agent sends.

use crate::db::Database;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::db::scheduled_prompts::ScheduledPromptProvenance;
use crate::scheduler::cron_scheduler::held_sends::HeldTracker;
use crate::scheduler::cron_scheduler::scheduled_prompts::{deliver_due_at, DeliveryOptions};
use crate::sessions::{SessionHub, SessionKind, SpawnRequest};

fn test_db() -> (Arc<Database>, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::new(&dir.path().join("test.db")).expect("test database");
    (Arc::new(db), dir)
}

fn test_hub(db: &Arc<Database>) -> SessionHub {
    SessionHub::with_broadcast_capacity(Arc::clone(db), "test-host".to_string(), 256)
}

fn terminal_spawn() -> SpawnRequest {
    SpawnRequest {
        kind: SessionKind::Terminal,
        cli: "cat".to_string(),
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

fn whole_seconds_ago(secs: i64) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp(chrono::Utc::now().timestamp() - secs, 0)
        .expect("whole-second timestamp")
}

fn due_send(
    db: &Database,
    id: &str,
    prompt: &str,
    session_id: &str,
    fire_at: chrono::DateTime<chrono::Utc>,
    provenance: Option<&ScheduledPromptProvenance>,
) {
    db.insert_scheduled_prompt(
        id,
        prompt,
        session_id,
        Some("/tmp"),
        fire_at,
        None,
        provenance,
    )
    .expect("insert scheduled send");
}

fn due_ids(db: &Database) -> Vec<String> {
    db.list_due_scheduled_prompts(chrono::Utc::now())
        .expect("list due")
        .iter()
        .map(|send| send.id.clone())
        .collect()
}

fn wait_for_output(session: &crate::sessions::HubSession, needle: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let contents = session.test_contents().unwrap_or_default();
        if contents.contains(needle) {
            return contents;
        }
        assert!(
            Instant::now() < deadline,
            "output never arrived: expected {needle:?} in {contents:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn terminal_sends_deliver_raw_and_never_merge() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&terminal_spawn()).expect("spawn cat terminal");
    super::terminal_ready_fixture(&session);

    due_send(
        &db,
        "ss-term-1",
        "echo first",
        &session.id,
        whole_seconds_ago(130),
        Some(&ScheduledPromptProvenance::agent("caller-1")),
    );
    due_send(
        &db,
        "ss-term-2",
        "echo second",
        &session.id,
        whole_seconds_ago(110),
        Some(&ScheduledPromptProvenance::agent("caller-1")),
    );

    // Judge the pass past the readiness bound: terminal PTYs never go
    // quiet, so the wall clock alone cannot make them ready deterministically.
    let at = super::terminal_ready_at(&session);
    let opts = DeliveryOptions {
        window_s: 60,
        max_hold_s: 600,
        pre_escape_quiet_s: crate::domain::settings::default_int("scheduler.pre_escape_quiet_s")
            as u64,
    };
    deliver_due_at(&db, &hub, &mut HeldTracker::new(), opts, at);

    assert!(due_ids(&db).is_empty(), "both terminal sends are consumed");
    wait_for_output(&session, "echo second");
    let all = session.test_all_text().unwrap_or_default();
    assert!(all.contains("echo first"), "{all:?}");
    assert!(all.contains("echo second"), "{all:?}");
    assert!(!all.contains("--- delivery"), "{all:?}");
    assert!(!all.contains(" → "), "a shell is never stamped: {all:?}");
    assert!(!all.contains("\x1b[200~"), "{all:?}");
    assert!(!all.contains("\x1b[201~"), "{all:?}");
    let _ = hub.kill(&session.id);
}

#[test]
fn terminal_send_stays_queued_while_composing_then_delivers() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&terminal_spawn()).expect("spawn cat terminal");
    super::terminal_ready_fixture(&session);
    session.write_to_pty(b"abc").expect("type abc");
    due_send(
        &db,
        "ss-term-held",
        "echo held",
        &session.id,
        whole_seconds_ago(120),
        Some(&ScheduledPromptProvenance::agent("caller-1")),
    );

    // Both passes are judged past the readiness bound (see above): the hold
    // below must come from composing, and the release from the cleared line.
    let at = super::terminal_ready_at(&session);
    let opts = || DeliveryOptions {
        window_s: 60,
        max_hold_s: 600,
        pre_escape_quiet_s: crate::domain::settings::default_int("scheduler.pre_escape_quiet_s")
            as u64,
    };
    let mut held = HeldTracker::new();
    deliver_due_at(&db, &hub, &mut held, opts(), at);
    assert_eq!(
        due_ids(&db),
        vec!["ss-term-held".to_string()],
        "composing keeps the terminal send queued"
    );

    session.write_to_pty(b"\x15").expect("ctrl-u clears");
    std::thread::sleep(Duration::from_millis(2200));
    deliver_due_at(&db, &hub, &mut held, opts(), at);

    assert!(
        due_ids(&db).is_empty(),
        "released terminal send is consumed"
    );
    let contents = wait_for_output(&session, "echo held");
    assert!(!contents.contains("--- delivery"), "{contents:?}");
    let _ = hub.kill(&session.id);
}
