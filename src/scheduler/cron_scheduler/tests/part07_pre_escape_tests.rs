//! Pre-escape delivery: a quiet agent session's first idle delivery in a
//! pass leads with a lone Escape byte, and only the first one does. Uses
//! the real hub with `cat` sessions and reads the raw PTY echo (what `cat`
//! copies back) off the session's broadcast channel, so the leading byte
//! is observed exactly as written.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::db::scheduled_prompts::ScheduledPromptProvenance;
use crate::db::Database;
use crate::scheduler::cron_scheduler::held_sends::HeldTracker;
use crate::scheduler::cron_scheduler::scheduled_prompts::{
    deliver_due_at, deliver_due_scheduled_prompts_with_options, DeliveryOptions,
};
use crate::sessions::{OutputReceiver, SessionHub, SessionKind, SpawnRequest};

fn test_db() -> (Arc<Database>, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::new(&dir.path().join("test.db")).expect("test database");
    (Arc::new(db), dir)
}

fn test_hub(db: &Arc<Database>) -> SessionHub {
    SessionHub::with_broadcast_capacity(Arc::clone(db), "test-host".to_string(), 256)
}

fn agent_spawn() -> SpawnRequest {
    SpawnRequest {
        kind: SessionKind::Agent,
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

fn terminal_spawn() -> SpawnRequest {
    SpawnRequest {
        kind: SessionKind::Terminal,
        ..agent_spawn()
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

fn options(pre_escape_quiet_s: u64, max_hold_s: u64) -> DeliveryOptions {
    DeliveryOptions {
        window_s: 60,
        max_hold_s,
        pre_escape_quiet_s,
    }
}

/// Drain raw PTY echo bytes until `needle` has arrived, failing on timeout.
fn collect_until(rx: &mut OutputReceiver, needle: &[u8], timeout: Duration) -> Vec<u8> {
    let mut buf = Vec::new();
    let deadline = Instant::now() + timeout;
    loop {
        if buf.len() >= needle.len() && buf.windows(needle.len()).any(|w| w == needle) {
            return buf;
        }
        assert!(
            Instant::now() < deadline,
            "echo {needle:?} never arrived in {buf:?}"
        );
        match rx.try_recv() {
            Ok((_, chunk)) => buf.extend_from_slice(&chunk),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty) => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => panic!("echo receiver failed: {error:?}"),
        }
    }
}

/// Assert the channel stays silent for `wait`: nothing was written.
fn assert_silent(rx: &mut OutputReceiver, wait: Duration) {
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline {
        match rx.try_recv() {
            Ok((_, chunk)) => panic!("expected silence, got echo {chunk:?}"),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty) => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => panic!("echo receiver failed: {error:?}"),
        }
    }
}

/// Bytes the PTY echoes for one Escape byte (`ECHOCTL` caret notation).
const ESC_ECHO: [u8; 2] = [0x5e, 0x5b];

/// Count Echo-d Escape markers: the hub writes a lone `0x1b`, which the
/// PTY line discipline echoes as `^[` ahead of the child's own output, so
/// the echo copy (which arrives first) carries the observable marker.
fn count_esc(buf: &[u8]) -> usize {
    if buf.len() < ESC_ECHO.len() {
        return 0;
    }
    buf.windows(ESC_ECHO.len())
        .filter(|w| *w == ESC_ECHO)
        .count()
}

#[test]
fn quiet_agent_single_send_leads_with_escape() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&agent_spawn()).expect("spawn cat session");
    super::ready_fixture(&session);
    session.set_last_output_at_for_test(whole_seconds_ago(60));
    let (_snapshot, mut rx) = session.attach().expect("attach");
    due_send(
        &db,
        "ss-pre-single",
        "pre-escape-single",
        &session.id,
        whole_seconds_ago(120),
        None,
    );

    deliver_due_scheduled_prompts_with_options(&db, &hub, &mut HeldTracker::new(), options(5, 600));

    assert!(due_ids(&db).is_empty(), "quiet idle send is consumed");
    let echoed = collect_until(&mut rx, b"pre-escape-single\r", Duration::from_secs(10));
    assert_eq!(
        &echoed[..2],
        &ESC_ECHO,
        "escape echo leads the prompt: {echoed:?}"
    );
    assert_eq!(count_esc(&echoed), 1, "exactly one escape: {echoed:?}");
    let _ = hub.kill(&session.id);
}

#[test]
fn quiet_agent_merged_group_leads_with_escape_once() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&agent_spawn()).expect("spawn cat session");
    super::ready_fixture(&session);
    session.set_last_output_at_for_test(whole_seconds_ago(60));
    let (_snapshot, mut rx) = session.attach().expect("attach");
    due_send(
        &db,
        "ss-pre-m1",
        "pre-merge-first",
        &session.id,
        whole_seconds_ago(130),
        None,
    );
    due_send(
        &db,
        "ss-pre-m2",
        "pre-merge-second",
        &session.id,
        whole_seconds_ago(110),
        None,
    );

    deliver_due_scheduled_prompts_with_options(&db, &hub, &mut HeldTracker::new(), options(5, 600));

    assert!(due_ids(&db).is_empty(), "merged group is consumed");
    let echoed = collect_until(&mut rx, b"pre-merge-second", Duration::from_secs(10));
    assert_eq!(
        &echoed[..2],
        &ESC_ECHO,
        "escape echo leads the merged message: {echoed:?}"
    );
    assert_eq!(
        count_esc(&echoed),
        1,
        "one escape for the group: {echoed:?}"
    );
    let text = String::from_utf8_lossy(&echoed);
    assert!(text.contains("pre-merge-first"), "{text:?}");
    assert!(text.contains("--- delivery"), "{text:?}");
    let _ = hub.kill(&session.id);
}

#[test]
fn quiet_agent_raw_send_leads_with_escape() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&agent_spawn()).expect("spawn cat session");
    super::ready_fixture(&session);
    session.set_last_output_at_for_test(whole_seconds_ago(60));
    let (_snapshot, mut rx) = session.attach().expect("attach");
    let provenance = ScheduledPromptProvenance::agent("caller-9").with_raw();
    due_send(
        &db,
        "ss-pre-raw",
        "/compact",
        &session.id,
        whole_seconds_ago(120),
        Some(&provenance),
    );

    deliver_due_scheduled_prompts_with_options(&db, &hub, &mut HeldTracker::new(), options(5, 600));

    assert!(due_ids(&db).is_empty(), "quiet raw send is consumed");
    let echoed = collect_until(&mut rx, b"/compact\r", Duration::from_secs(10));
    assert_eq!(
        &echoed[..2],
        &ESC_ECHO,
        "escape echo leads the raw prompt: {echoed:?}"
    );
    assert_eq!(count_esc(&echoed), 1, "exactly one escape: {echoed:?}");
    let text = String::from_utf8_lossy(&echoed);
    assert!(
        !text.contains("[200~"),
        "raw send stays unbracketed: {text:?}"
    );
    let _ = hub.kill(&session.id);
}

#[test]
fn active_agent_receives_no_escape() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&agent_spawn()).expect("spawn cat session");
    super::ready_fixture(&session);
    let (_snapshot, mut rx) = session.attach().expect("attach");
    session.set_last_output_at_for_test(chrono::Utc::now() - chrono::Duration::seconds(3));
    due_send(
        &db,
        "ss-pre-active",
        "active-prompt",
        &session.id,
        whole_seconds_ago(120),
        None,
    );

    deliver_due_scheduled_prompts_with_options(&db, &hub, &mut HeldTracker::new(), options(5, 600));

    assert!(due_ids(&db).is_empty(), "active idle send is consumed");
    let echoed = collect_until(&mut rx, b"active-prompt\r", Duration::from_secs(10));
    assert_eq!(
        count_esc(&echoed),
        0,
        "recent output suppresses escape: {echoed:?}"
    );
    let text = String::from_utf8_lossy(&echoed);
    // The pty turns each newline into CRLF in the echo.
    let stamped = format!("you → {}\r\nactive-prompt", session.name());
    assert!(text.contains(&stamped), "header then body: {text:?}");
    let _ = hub.kill(&session.id);
}

#[test]
fn composing_agent_held_then_forced_without_escape() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&agent_spawn()).expect("spawn cat session");
    super::ready_fixture(&session);
    let (_snapshot, mut rx) = session.attach().expect("attach");
    session.write_to_pty(b"abc").expect("type abc");
    collect_until(&mut rx, b"abc", Duration::from_secs(10));
    // The child's echo re-stamps the PTY clock on arrival, which makes the
    // 2-second quiet threshold racy under load: pin it back so the hold below
    // comes from composing alone.
    session.set_last_output_at_for_test(whole_seconds_ago(60));
    due_send(
        &db,
        "ss-pre-held",
        "held-prompt",
        &session.id,
        whole_seconds_ago(120),
        None,
    );

    let mut held = HeldTracker::new();
    deliver_due_scheduled_prompts_with_options(&db, &hub, &mut held, options(5, 600));
    assert_eq!(
        due_ids(&db),
        vec!["ss-pre-held".to_string()],
        "composing holds the send"
    );
    assert_silent(&mut rx, Duration::from_millis(300));

    std::thread::sleep(Duration::from_millis(2200));
    deliver_due_scheduled_prompts_with_options(&db, &hub, &mut held, options(5, 1));
    assert!(due_ids(&db).is_empty(), "max_hold_s forces a dirty line");
    let echoed = collect_until(&mut rx, b"held-prompt\r", Duration::from_secs(10));
    assert_eq!(
        count_esc(&echoed),
        0,
        "forced delivery never escapes: {echoed:?}"
    );
    let _ = hub.kill(&session.id);
}

#[test]
fn zero_quiet_window_disables_pre_escape() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&agent_spawn()).expect("spawn cat session");
    super::ready_fixture(&session);
    session.set_last_output_at_for_test(whole_seconds_ago(3_600));
    let (_snapshot, mut rx) = session.attach().expect("attach");
    due_send(
        &db,
        "ss-pre-zero",
        "zero-prompt",
        &session.id,
        whole_seconds_ago(120),
        None,
    );

    deliver_due_scheduled_prompts_with_options(&db, &hub, &mut HeldTracker::new(), options(0, 600));

    assert!(
        due_ids(&db).is_empty(),
        "send still delivers with pre-escape off"
    );
    let echoed = collect_until(&mut rx, b"zero-prompt\r", Duration::from_secs(10));
    assert_eq!(
        count_esc(&echoed),
        0,
        "zero window disables escape: {echoed:?}"
    );
    let _ = hub.kill(&session.id);
}

#[test]
fn two_sends_in_one_pass_emit_a_single_escape() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&agent_spawn()).expect("spawn cat session");
    super::ready_fixture(&session);
    session.set_last_output_at_for_test(whole_seconds_ago(60));
    let (_snapshot, mut rx) = session.attach().expect("attach");
    let first = ScheduledPromptProvenance::agent("caller-9").with_raw();
    let second = ScheduledPromptProvenance::agent("caller-9").with_raw();
    due_send(
        &db,
        "ss-pre-2a",
        "two-first",
        &session.id,
        whole_seconds_ago(130),
        Some(&first),
    );
    due_send(
        &db,
        "ss-pre-2b",
        "two-second",
        &session.id,
        whole_seconds_ago(110),
        Some(&second),
    );

    deliver_due_scheduled_prompts_with_options(&db, &hub, &mut HeldTracker::new(), options(5, 600));

    // The first raw send's echo leaves the session busy: the second waits
    // for a later pass, so this pass escapes once, for the first send.
    assert_eq!(due_ids(&db), vec!["ss-pre-2b".to_string()], "second waits");
    let echoed = collect_until(&mut rx, b"two-first\r", Duration::from_secs(10));
    assert!(
        String::from_utf8_lossy(&echoed).contains("two-first"),
        "{echoed:?}"
    );
    assert_eq!(
        count_esc(&echoed),
        1,
        "one escape per session per pass: {echoed:?}"
    );
    assert_eq!(
        &echoed[..2],
        &ESC_ECHO,
        "escape echo leads the first send: {echoed:?}"
    );
    let _ = hub.kill(&session.id);
}

#[test]
fn quiet_terminal_session_receives_no_escape() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&terminal_spawn()).expect("spawn cat terminal");
    super::terminal_ready_fixture(&session);
    session.set_last_output_at_for_test(whole_seconds_ago(3_600));
    let (_snapshot, mut rx) = session.attach().expect("attach");
    due_send(
        &db,
        "ss-pre-term",
        "terminal-prompt",
        &session.id,
        whole_seconds_ago(120),
        None,
    );

    // Judge the pass past the readiness bound: terminal PTYs never go
    // quiet, so the wall clock alone cannot make them ready deterministically.
    deliver_due_at(
        &db,
        &hub,
        &mut HeldTracker::new(),
        options(5, 600),
        super::terminal_ready_at(&session),
    );

    assert!(due_ids(&db).is_empty(), "terminal send is consumed");
    let echoed = collect_until(&mut rx, b"terminal-prompt\r", Duration::from_secs(10));
    assert_eq!(
        count_esc(&echoed),
        0,
        "terminal sessions never escape: {echoed:?}"
    );
    let _ = hub.kill(&session.id);
}
