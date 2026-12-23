//! Raw scheduled-send delivery: `raw: true` sends deliver alone and
//! unbracketed, never entering a merge window or a merged message.

use crate::db::Database;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::db::scheduled_prompts::ScheduledPromptProvenance;
use crate::scheduler::cron_scheduler::held_sends::HeldTracker;
use crate::scheduler::cron_scheduler::scheduled_prompts::deliver_due_scheduled_prompts_with_window;
use crate::sessions::{SessionHub, SessionKind, SpawnRequest};

fn test_db() -> (Arc<Database>, tempfile::TempDir) {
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
fn raw_send_delivers_alone_while_normal_sends_merge_without_it() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&agent_spawn("cat")).expect("spawn cat session");

    due_send(
        &db,
        "ss-normal-1",
        "normal-first-AAA",
        &session.id,
        whole_seconds_ago(130),
        Some(&ScheduledPromptProvenance::agent("caller-1")),
    );
    due_send(
        &db,
        "ss-raw",
        "/compact",
        &session.id,
        whole_seconds_ago(120),
        Some(&ScheduledPromptProvenance::agent("caller-1").with_raw()),
    );
    due_send(
        &db,
        "ss-normal-2",
        "normal-second-BBB",
        &session.id,
        whole_seconds_ago(110),
        None,
    );

    deliver_due_scheduled_prompts_with_window(&db, &hub, &mut HeldTracker::new(), 60, 600);

    assert!(due_ids(&db).is_empty(), "all three sends are consumed");
    wait_for_output(&session, "--- delivery 2 of 2 ---");
    let all = session.test_all_text().unwrap_or_default();
    let compact_idx = all.find("/compact").expect("raw /compact echoed");
    let merged_idx = all
        .find("--- delivery 1 of 2 ---")
        .expect("merged header echoed");
    assert!(
        compact_idx < merged_idx,
        "raw send delivered separately before merged group: {all:?}"
    );
    // The live view mixes the PTY input echo with `cat` output, so one
    // snapshot can tear mid-line and `test_all_text` pages overlapping
    // windows (the gate saw `BBB/compact` at a seam). Asserting that no
    // `/compact` appears anywhere after the merged header is therefore
    // flaky: the second window's repeated raw send lands there. The
    // no-mixing proof is the part count below (`of 3` absent): had the raw
    // send merged, the group would be 3 parts. Bound the text check to the
    // first block, which never crosses a seam.
    let merged_tail = &all[merged_idx..];
    let second_header = merged_tail
        .find("--- delivery 2 of 2 ---")
        .expect("merged second header echoed");
    assert!(
        !merged_tail[..second_header].contains("/compact"),
        "merged first block must not contain /compact: {all:?}"
    );
    assert!(all.contains("--- delivery 2 of 2 ---"), "{all:?}");
    assert!(!all.contains("of 3 ---"), "{all:?}");
    assert!(all.contains("normal-first-AAA"), "{all:?}");
    assert!(all.contains("normal-second-BBB"), "{all:?}");
    let _ = hub.kill(&session.id);
}

#[test]
fn raw_send_stays_queued_while_session_composes_then_delivers_when_idle() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&agent_spawn("cat")).expect("spawn cat session");
    session.write_to_pty(b"abc").expect("type abc");
    due_send(
        &db,
        "ss-raw-held",
        "/compact",
        &session.id,
        whole_seconds_ago(120),
        Some(&ScheduledPromptProvenance::agent("caller-1").with_raw()),
    );

    let mut held = HeldTracker::new();
    deliver_due_scheduled_prompts_with_window(&db, &hub, &mut held, 60, 600);
    assert_eq!(
        due_ids(&db),
        vec!["ss-raw-held".to_string()],
        "composing keeps the raw send queued"
    );

    session.write_to_pty(b"\x15").expect("ctrl-u clears");
    std::thread::sleep(Duration::from_millis(2200));
    deliver_due_scheduled_prompts_with_window(&db, &hub, &mut held, 60, 600);

    assert!(due_ids(&db).is_empty(), "released raw send is consumed");
    let contents = wait_for_output(&session, "/compact");
    assert!(!contents.contains("--- delivery"), "{contents:?}");
    let _ = hub.kill(&session.id);
}

/// Drain echoed chunks until `needle` shows up, returning everything read.
fn collect_until(rx: &mut crate::sessions::OutputReceiver, needle: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut buf = String::new();
    while !buf.contains(needle) {
        assert!(
            Instant::now() < deadline,
            "echoed output never contained {needle:?}: {buf:?}"
        );
        if let Ok((_, chunk)) = rx.try_recv() {
            buf.push_str(&String::from_utf8_lossy(&chunk));
        } else {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    buf
}

/// Read until no new chunk arrives for 200 ms, discarding what was read, so the
/// next phase only sees its own output.
fn drain_until_quiet(rx: &mut crate::sessions::OutputReceiver) {
    let mut idle_since = Instant::now();
    while idle_since.elapsed() < Duration::from_millis(200) {
        match rx.try_recv() {
            Ok(_) => idle_since = Instant::now(),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

/// The bracketed-paste bypass itself: a raw send writes no paste envelope even
/// when the target enabled bracketed paste (the `/compact`-as-paste bug),
/// while a normal send on the same session still does.
#[test]
fn raw_send_writes_no_paste_envelope_when_target_enabled_bracketed_paste() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&agent_spawn("cat")).expect("spawn cat session");
    // Emulate the child negotiating bracketed paste, as the reader thread does
    // when the CLI emits mode 2004.
    session.ingest_chunk(b"\x1b[?2004h");
    assert!(
        session.bracketed_paste_enabled(),
        "fixture must have bracketed paste enabled"
    );
    let (_, mut rx) = session.attach().expect("attach");

    // Precondition: with bracketed paste on, the normal path wraps the text in
    // the markers, so the echo proves this fixture can observe them.
    session.prompt("probe-normal").expect("normal prompt");
    let probe = collect_until(&mut rx, "200~");
    assert!(
        probe.contains("200~"),
        "normal path must bracket-paste: {probe:?}"
    );
    drain_until_quiet(&mut rx);

    due_send(
        &db,
        "ss-raw-bracketed",
        "/compact",
        &session.id,
        whole_seconds_ago(2),
        Some(&ScheduledPromptProvenance::agent("caller-1").with_raw()),
    );
    deliver_due_scheduled_prompts_with_window(&db, &hub, &mut HeldTracker::new(), 60, 600);

    let echoed = collect_until(&mut rx, "/compact");
    assert!(
        !echoed.contains("200~"),
        "raw send must not bracket-paste: {echoed:?}"
    );
    assert!(
        !echoed.contains("201~"),
        "raw send must not bracket-paste: {echoed:?}"
    );
    let _ = hub.kill(&session.id);
}

#[test]
fn raw_send_does_not_wait_for_open_merge_window() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&agent_spawn("cat")).expect("spawn cat session");

    due_send(
        &db,
        "ss-raw-now",
        "/compact",
        &session.id,
        whole_seconds_ago(2),
        Some(&ScheduledPromptProvenance::agent("caller-1").with_raw()),
    );
    due_send(
        &db,
        "ss-normal-open",
        "waiting-in-window",
        &session.id,
        whole_seconds_ago(2),
        None,
    );

    deliver_due_scheduled_prompts_with_window(&db, &hub, &mut HeldTracker::new(), 60, 600);

    assert_eq!(
        due_ids(&db),
        vec!["ss-normal-open".to_string()],
        "raw send fires immediately while normal send waits for the 60s window"
    );
    wait_for_output(&session, "/compact");
    let _ = hub.kill(&session.id);
}
