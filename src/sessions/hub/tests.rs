//! Unit tests of the session hub. Split from `hub.rs` for the file-size gate.

use super::*;

fn test_db() -> (Arc<Database>, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::new(&dir.path().join("test.db")).expect("test database");
    (Arc::new(db), dir)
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

/// A keystroke parked behind the writer lock must already count as
/// composing: `prompt_if_idle` checks under that same lock, so observing
/// after writing would let a delivery slip through ahead of the parked
/// keystroke and mix with the user's line.
#[test]
fn parked_keystroke_counts_as_composing_before_reaching_the_pty() {
    let (db, _dir) = test_db();
    let hub = SessionHub::with_broadcast_capacity(Arc::clone(&db), "test-host".to_string(), 256);
    let session = hub.spawn(&agent_spawn()).expect("spawn cat session");
    assert!(!session.user_is_composing());

    // Hold the writer so a concurrent keystroke parks before writing.
    let writer_guard = session.writer.lock().expect("writer lock");
    let parked = Arc::clone(&session);
    let handle = std::thread::spawn(move || parked.write_to_pty(b"x"));
    // The parked keystroke is observed before it reaches the PTY.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !session.user_is_composing() {
        assert!(
            std::time::Instant::now() < deadline,
            "parked keystroke never marked the session composing"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(writer_guard);
    handle
        .join()
        .expect("keystroke thread")
        .expect("write_to_pty");
    assert!(session.user_is_composing());
    let _ = hub.kill(&session.id);
}
