//! Tests for the owner-review message: batching, the 2-minute restart,
//! trimming, the setting, restart survival, the migration, origins and the
//! MCP refusals. A test here fails with the feature removed: every claim
//! below reads the behaviour back through the public paths.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::{
    build_message, due_messages, feedback_notice_on, flush_due_messages, format_m_ss, one_line,
    record_event, record_review_change, trim_read_events, ReviewEvent, BATCH_WINDOW_SECS,
    MAX_MESSAGE_CHARS,
};
use crate::db::Database;
use crate::sessions::ws::SessionsState;
use crate::sessions::SessionHub;

fn test_db() -> (tempfile::TempDir, Arc<Database>) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(Database::new(&dir.path().join("test.db")).expect("database"));
    (dir, db)
}

fn test_state(db: &Arc<Database>) -> Arc<SessionsState> {
    let hub = SessionHub::with_broadcast_capacity(Arc::clone(db), "test-host".to_string(), 256);
    SessionsState::for_test(hub, "token".to_string())
}

/// One shelf file for `session`, returned with its id.
fn insert_file(
    state: &Arc<SessionsState>,
    session: &str,
    name: &str,
) -> crate::sessions::protocol::ShelfItem {
    state
        .shelf
        .insert_bytes(
            format!("bytes of {name}").as_bytes(),
            name.to_string(),
            Some(session),
            None,
            "agent",
        )
        .expect("insert")
}

fn comment_event(file_id: &str, comment_id: i64) -> ReviewEvent {
    ReviewEvent::Comment {
        file_id: file_id.to_string(),
        comment_id,
    }
}

fn live(session: &str) -> HashSet<String> {
    HashSet::from([session.to_string()])
}

/// Several comments on two files arrive as one message, grouped by file
/// with names, ids, the decision and each comment's time mark.
#[test]
fn two_files_comments_arrive_as_one_message() {
    let (_dir, db) = test_db();
    let state = test_state(&db);
    let first = insert_file(&state, "sess", "a.png");
    let second = insert_file(&state, "sess", "b.mp4");
    let c1 = db
        .add_shelf_comment(&first.file_id, "looks good", None, "hub")
        .unwrap();
    let c2 = db
        .add_shelf_comment(&second.file_id, "trim here", Some(75), "phone")
        .unwrap();
    db.set_clear_shelf_decision(&second.file_id, Some("approved"), "hub")
        .unwrap();
    record_event(&db, Some("sess"), comment_event(&first.file_id, c1.id));
    record_event(&db, Some("sess"), comment_event(&second.file_id, c2.id));
    record_event(
        &db,
        Some("sess"),
        ReviewEvent::Decision {
            file_id: second.file_id.clone(),
            decision: Some("approved".to_string()),
        },
    );

    let message = build_message(&db, "sess").expect("one message");
    assert!(message.contains("a.png"), "{message}");
    assert!(message.contains(&first.file_id), "{message}");
    assert!(message.contains("b.mp4"), "{message}");
    assert!(message.contains(&second.file_id), "{message}");
    assert!(message.contains("approved"), "{message}");
    assert!(message.contains("\"looks good\""), "{message}");
    assert!(message.contains("\"trim here\" at 1:15"), "{message}");
    // The second file's comment sits under the second file's id, not mixed.
    assert!(message.find("a.png").unwrap() < message.find("b.mp4").unwrap());
}

/// Each new comment or decision restarts the 2 minutes: a batch with a
/// fresh event is not due, and the same batch is due once the window ends.
#[test]
fn new_event_restarts_the_two_minutes() {
    let (_dir, db) = test_db();
    let state = test_state(&db);
    let file = insert_file(&state, "sess", "a.png");
    let comment = db
        .add_shelf_comment(&file.file_id, "one", None, "hub")
        .unwrap();
    // The first event opens the batch; backdate it so it would be due …
    record_event(&db, Some("sess"), comment_event(&file.file_id, comment.id));
    let pending = db.shelf_feedback_pending("sess").unwrap().expect("pending");
    let old = chrono::Utc::now().timestamp_millis() - (BATCH_WINDOW_SECS + 5) * 1000;
    db.upsert_shelf_feedback_pending("sess", old, &pending.events_json)
        .unwrap();
    // … but a second event restarts the 2 minutes from itself.
    let second = db
        .add_shelf_comment(&file.file_id, "two", None, "hub")
        .unwrap();
    record_event(&db, Some("sess"), comment_event(&file.file_id, second.id));
    let restarted = chrono::Utc::now().timestamp_millis();
    assert!(due_messages(&db, old + (BATCH_WINDOW_SECS + 30) * 1000, &live("sess")).is_empty());
    let due = due_messages(
        &db,
        restarted + (BATCH_WINDOW_SECS + 1) * 1000,
        &live("sess"),
    );
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].0, "sess");
}

/// A comment deleted or a decision cleared before the message leaves is
/// not in it — and a message left empty is dropped, never sent.
#[test]
fn deleted_comment_and_cleared_decision_leave_no_message() {
    let (_dir, db) = test_db();
    let state = test_state(&db);
    let file = insert_file(&state, "sess", "a.png");
    let comment = db
        .add_shelf_comment(&file.file_id, "never mind", None, "hub")
        .unwrap();
    record_event(&db, Some("sess"), comment_event(&file.file_id, comment.id));
    record_event(
        &db,
        Some("sess"),
        ReviewEvent::Decision {
            file_id: file.file_id.clone(),
            decision: Some("approved".to_string()),
        },
    );
    assert!(build_message(&db, "sess").is_some());

    db.delete_shelf_comment(&file.file_id, comment.id).unwrap();
    record_event(
        &db,
        Some("sess"),
        ReviewEvent::CommentDelete {
            file_id: file.file_id.clone(),
            comment_id: comment.id,
        },
    );
    db.set_clear_shelf_decision(&file.file_id, None, "hub")
        .unwrap();
    record_event(
        &db,
        Some("sess"),
        ReviewEvent::Decision {
            file_id: file.file_id,
            decision: None,
        },
    );
    assert_eq!(build_message(&db, "sess"), None);
    // Due but empty: dropped, never delivered.
    let later = chrono::Utc::now().timestamp_millis() + (BATCH_WINDOW_SECS + 1) * 1000;
    assert!(due_messages(&db, later, &live("sess")).is_empty());
    assert!(db.shelf_feedback_pending("sess").unwrap().is_none());
}

/// Marking a file as seen sends no message.
#[test]
fn seen_mark_sends_no_message() {
    let (_dir, db) = test_db();
    let state = test_state(&db);
    let file = insert_file(&state, "sess", "a.png");
    state.shelf.mark_seen(&file.file_id).unwrap();
    assert!(db.shelf_feedback_pending("sess").unwrap().is_none());
    assert_eq!(build_message(&db, "sess"), None);
}

/// Past 4,000 characters the message lists the files with their number
/// of comments and names `shelf` with the action `feedback`.
#[test]
fn long_message_degrades_to_counts() {
    let (_dir, db) = test_db();
    let state = test_state(&db);
    let file = insert_file(&state, "sess", "a.png");
    for n in 0..30 {
        let body = format!(
            "comment number {n} with padding text to grow the message {}",
            "x".repeat(200)
        );
        let comment = db
            .add_shelf_comment(&file.file_id, &body, None, "hub")
            .unwrap();
        record_event(&db, Some("sess"), comment_event(&file.file_id, comment.id));
    }
    let full_len: usize = db
        .list_shelf_comments(&file.file_id)
        .unwrap()
        .iter()
        .map(|c| c.body.len())
        .sum();
    assert!(full_len > MAX_MESSAGE_CHARS, "test must overflow the cap");
    let message = build_message(&db, "sess").expect("digest message");
    assert!(message.contains("a.png"), "{message}");
    assert!(message.contains("30 comment(s)"), "{message}");
    assert!(message.contains("`shelf`"), "{message}");
    assert!(message.contains("`feedback`"), "{message}");
}

/// The pending message survives a restart of the daemon: reopening the
/// same database still builds it, and the startup flush delivers it whole.
#[test]
fn pending_message_survives_daemon_restart() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("test.db");
    let file_id = {
        let db = Arc::new(Database::new(&path).expect("database"));
        let state = test_state(&db);
        let file = insert_file(&state, "sess", "a.png");
        let comment = db
            .add_shelf_comment(&file.file_id, "after restart", None, "hub")
            .unwrap();
        record_event(&db, Some("sess"), comment_event(&file.file_id, comment.id));
        file.file_id
    };
    // Reopen: the pending row is still there, and the message is whole.
    let db = Arc::new(Database::new(&path).expect("reopen"));
    let message = build_message(&db, "sess").expect("message after restart");
    assert!(message.contains(&file_id), "{message}");
    assert!(message.contains("after restart"), "{message}");
    let later = chrono::Utc::now().timestamp_millis() + (BATCH_WINDOW_SECS + 60) * 1000;
    let due = due_messages(&db, later, &live("sess"));
    assert_eq!(due.len(), 1, "startup flush delivers it");
}

/// When the session is not live the message waits; it is delivered as one
/// message when the session returns.
#[test]
fn offline_session_waits_for_its_return() {
    let (_dir, db) = test_db();
    let state = test_state(&db);
    let file = insert_file(&state, "sess", "a.png");
    let comment = db
        .add_shelf_comment(&file.file_id, "while away", None, "hub")
        .unwrap();
    record_event(&db, Some("sess"), comment_event(&file.file_id, comment.id));
    let later = chrono::Utc::now().timestamp_millis() + (BATCH_WINDOW_SECS + 1) * 1000;
    assert!(due_messages(&db, later, &HashSet::new()).is_empty());
    assert!(db.shelf_feedback_pending("sess").unwrap().is_some());
    let due = due_messages(&db, later, &live("sess"));
    assert_eq!(due.len(), 1);
    assert!(due[0].1.contains("while away"));
}

/// A file sent to the host shelf (no session) sends no message.
#[test]
fn host_shelf_sends_no_message() {
    let (_dir, db) = test_db();
    let state = test_state(&db);
    let file = state
        .shelf
        .insert_bytes(b"host bytes", "h.png".to_string(), None, None, "host")
        .expect("insert");
    let comment = db
        .add_shelf_comment(&file.file_id, "host note", None, "hub")
        .unwrap();
    record_event(&db, None, comment_event(&file.file_id, comment.id));
    assert!(db.all_shelf_feedback_pending().unwrap().is_empty());
}

/// With `shelf.feedback_notice` off no message is recorded — but the
/// review itself is kept and readable all the same.
#[test]
fn setting_off_skips_the_message_but_keeps_the_review() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("config.toml"),
        "[shelf]\nfeedback_notice = false\n",
    )
    .expect("config");
    let (_dbdir, db) = test_db();
    let state = test_state(&db);
    assert!(!feedback_notice_on(dir.path()));
    let file = insert_file(&state, "sess", "a.png");
    let comment = db
        .add_shelf_comment(&file.file_id, "kept review", None, "hub")
        .unwrap();
    record_review_change(
        &db,
        dir.path(),
        Some("sess"),
        comment_event(&file.file_id, comment.id),
    );
    assert!(db.shelf_feedback_pending("sess").unwrap().is_none());
    assert_eq!(db.comment_count(&file.file_id).unwrap(), 1);
}

/// What the sending session reads through `feedback` is taken out of its
/// pending message, and a message left empty is not sent.
#[test]
fn reading_trims_the_pending_message() {
    let (_dir, db) = test_db();
    let state = test_state(&db);
    let first = insert_file(&state, "sess", "a.png");
    let second = insert_file(&state, "sess", "b.png");
    let c1 = db
        .add_shelf_comment(&first.file_id, "first note", None, "hub")
        .unwrap();
    let c2 = db
        .add_shelf_comment(&second.file_id, "second note", None, "hub")
        .unwrap();
    record_event(&db, Some("sess"), comment_event(&first.file_id, c1.id));
    record_event(&db, Some("sess"), comment_event(&second.file_id, c2.id));
    // Reading the first file trims only its events.
    trim_read_events(&db, "sess", &first.file_id, c1.id, None, None);
    let message = build_message(&db, "sess").expect("second file still pending");
    assert!(!message.contains("a.png"), "{message}");
    assert!(message.contains("b.png"), "{message}");
    // Reading the second empties the message: it is never sent.
    trim_read_events(&db, "sess", &second.file_id, c2.id, None, None);
    assert_eq!(build_message(&db, "sess"), None);
}

/// A file replaced by a new version starts with no decision (and no seen
/// mark or comments): the review belongs to the exact file id.
#[test]
fn new_file_version_starts_undecided() {
    let (_dir, db) = test_db();
    let state = test_state(&db);
    let old = insert_file(&state, "sess", "a.png");
    state.shelf.mark_seen(&old.file_id).unwrap();
    db.add_shelf_comment(&old.file_id, "on the old one", None, "hub")
        .unwrap();
    db.set_clear_shelf_decision(&old.file_id, Some("approved"), "hub")
        .unwrap();
    let new = insert_file(&state, "sess", "a.png");
    assert_ne!(old.file_id, new.file_id);
    assert_eq!(db.shelf_review_meta(&new.file_id).unwrap(), (None, 0, None));
    assert!(db.list_shelf_comments(&new.file_id).unwrap().is_empty());
}

/// The comment text in the message is quoted, on one line, with control
/// characters removed; the time mark reads as m:ss.
#[test]
fn comment_text_is_quoted_one_line_and_marked_m_ss() {
    assert_eq!(format_m_ss(75), "1:15");
    assert_eq!(format_m_ss(5), "0:05");
    assert_eq!(format_m_ss(3600 + 60 + 7), "61:07");
    assert_eq!(one_line("a\nb\tc\x00d  e"), "abcd e");
    let (_dir, db) = test_db();
    let state = test_state(&db);
    let file = insert_file(&state, "sess", "b.mp4");
    let comment = db
        .add_shelf_comment(&file.file_id, "trim\nhere\t\u{7}", Some(65), "hub")
        .unwrap();
    record_event(&db, Some("sess"), comment_event(&file.file_id, comment.id));
    let message = build_message(&db, "sess").expect("message");
    assert!(message.contains("\"trimhere\" at 1:05"), "{message}");
}

/// Time marks belong to video and audio files only: a mark on any other
/// mime is refused, and so is a negative mark.
#[test]
fn time_marks_refused_outside_media_and_when_negative() {
    use crate::db::shelf::ShelfRow;
    use crate::sessions::shelf::ShelfStore;
    let row = |mime: &str| ShelfRow {
        file_id: "0000000000000001".to_string(),
        session_id: Some("sess".to_string()),
        name: "f".to_string(),
        mime: mime.to_string(),
        size: 10,
        sha256: "abc".to_string(),
        caption: None,
        from_label: "agent".to_string(),
        origin: "agent".to_string(),
        created_at: "2026-01-01T10:00:00Z".to_string(),
    };
    let image = row("image/png");
    assert!(ShelfStore::check_comment(&image, "body", Some(3)).is_err());
    assert!(ShelfStore::check_comment(&image, "body", Some(-1)).is_err());
    assert!(ShelfStore::check_comment(&image, "", None).is_err());
    assert!(ShelfStore::check_comment(&image, &"x".repeat(2001), None).is_err());
    assert!(ShelfStore::check_comment(&image, "fine", None).is_ok());
    assert!(ShelfStore::check_comment(&row("video/mp4"), "at a mark", Some(12)).is_ok());
    assert!(ShelfStore::check_comment(&row("audio/mpeg"), "at a mark", Some(0)).is_ok());
    assert!(ShelfStore::check_comment(&row("video/mp4"), "negative", Some(-1)).is_err());
    assert!(ShelfStore::check_comment(&row("application/pdf"), "no mark", Some(4)).is_err());
}

/// Origins: hub writes, device labels and the remote default are all
/// recorded on comments and decisions.
#[test]
fn origins_recorded_on_comments_and_decisions() {
    let (_dir, db) = test_db();
    let state = test_state(&db);
    let file = insert_file(&state, "sess", "a.png");
    let hub_comment = db
        .add_shelf_comment(&file.file_id, "hub note", None, "hub")
        .unwrap();
    let phone_comment = db
        .add_shelf_comment(&file.file_id, "phone note", None, "phone")
        .unwrap();
    assert_eq!(hub_comment.origin, "hub");
    assert_eq!(phone_comment.origin, "phone");
    db.set_clear_shelf_decision(&file.file_id, Some("approved"), "phone")
        .unwrap();
    let meta = db.shelf_decision_meta(&file.file_id).unwrap().unwrap();
    assert_eq!(meta.origin, "phone");
}

/// A guest listing carries none of the review state; the owner's carries
/// it all.
#[test]
fn guest_listing_strips_review_fields() {
    let (_dir, db) = test_db();
    let state = test_state(&db);
    let file = insert_file(&state, "sess", "a.png");
    state.shelf.mark_seen(&file.file_id).unwrap();
    db.add_shelf_comment(&file.file_id, "note", None, "hub")
        .unwrap();
    db.set_clear_shelf_decision(&file.file_id, Some("approved"), "hub")
        .unwrap();
    let guest: Vec<serde_json::Value> =
        crate::sessions::shelf_path::list_values(&state.shelf, Some("sess"), false);
    assert_eq!(guest.len(), 1);
    assert_eq!(guest[0].get("seen"), Some(&serde_json::Value::Bool(false)));
    assert_eq!(guest[0].get("seen_at"), Some(&serde_json::Value::Null));
    assert_eq!(guest[0].get("comment_count"), Some(&serde_json::json!(0)));
    assert_eq!(guest[0].get("decision"), Some(&serde_json::Value::Null));
    let owner: Vec<serde_json::Value> =
        crate::sessions::shelf_path::list_values(&state.shelf, Some("sess"), true);
    assert_eq!(owner[0].get("seen"), Some(&serde_json::Value::Bool(true)));
    assert!(owner[0].get("seen_at").is_some_and(|v| v.is_string()));
    assert_eq!(owner[0].get("comment_count"), Some(&serde_json::json!(1)));
    assert_eq!(
        owner[0].get("decision"),
        Some(&serde_json::Value::String("approved".to_string()))
    );
}

/// Flushing delivers due messages for live sessions only, and clears what
/// it delivered.
#[test]
fn flush_delivers_to_live_sessions_only() {
    let (_dir, db) = test_db();
    let state = test_state(&db);
    for (session, name) in [("live-sess", "a.png"), ("gone-sess", "b.png")] {
        let file = insert_file(&state, session, name);
        let comment = db
            .add_shelf_comment(&file.file_id, "note", None, "hub")
            .unwrap();
        record_event(&db, Some(session), comment_event(&file.file_id, comment.id));
    }
    // Age both batches past the window.
    let old = chrono::Utc::now().timestamp_millis() - (BATCH_WINDOW_SECS + 5) * 1000;
    for session in ["live-sess", "gone-sess"] {
        let pending = db
            .shelf_feedback_pending(session)
            .unwrap()
            .expect("pending");
        db.upsert_shelf_feedback_pending(session, old, &pending.events_json)
            .unwrap();
    }
    let mut delivered: HashMap<String, String> = HashMap::new();
    let dir = tempfile::tempdir().expect("tempdir");
    flush_due_messages(
        &db,
        dir.path(),
        &live("live-sess"),
        |session, message, _| {
            delivered.insert(session.to_string(), message.to_string());
            true
        },
    );
    assert_eq!(delivered.len(), 1);
    assert!(delivered["live-sess"].contains("a.png"));
    assert!(db.shelf_feedback_pending("live-sess").unwrap().is_none());
    assert!(db.shelf_feedback_pending("gone-sess").unwrap().is_some());
}

/// A transient scheduled-prompt insert failure keeps the due batch for a
/// later retry instead of silently dropping the owner's feedback.
#[test]
fn failed_delivery_keeps_pending_message() {
    let (_dir, db) = test_db();
    let state = test_state(&db);
    let file = insert_file(&state, "sess", "a.png");
    let comment = db
        .add_shelf_comment(&file.file_id, "retry me", None, "hub")
        .unwrap();
    record_event(&db, Some("sess"), comment_event(&file.file_id, comment.id));
    let pending = db.shelf_feedback_pending("sess").unwrap().unwrap();
    db.upsert_shelf_feedback_pending(
        "sess",
        chrono::Utc::now().timestamp_millis() - (BATCH_WINDOW_SECS + 1) * 1000,
        &pending.events_json,
    )
    .unwrap();

    let config_dir = tempfile::tempdir().expect("config dir");
    flush_due_messages(&db, config_dir.path(), &live("sess"), |_, _, _| false);

    assert!(db.shelf_feedback_pending("sess").unwrap().is_some());
}

/// Deleting a comment over the hub socket answers the remaining comments
/// and records the deletion under the hub origin.
#[test]
fn hub_socket_delete_answers_remainder() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    rt.block_on(async {
        let (_dir, db) = test_db();
        let state = test_state(&db);
        let file = insert_file(&state, "sess", "a.png");
        let comment = db
            .add_shelf_comment(&file.file_id, "hub note", None, "hub")
            .unwrap();
        let (out_tx, mut out_rx) = crate::sessions::outbound::channel();
        crate::sessions::ws::handle_shelf_comment_delete(
            &state,
            &out_tx,
            "r1".to_string(),
            file.file_id.clone(),
            comment.id,
        );
        let frame = tokio::time::timeout(std::time::Duration::from_secs(5), out_rx.recv())
            .await
            .expect("answer arrives")
            .expect("channel open");
        let answer: serde_json::Value = serde_json::from_str(&frame).expect("frames are JSON");
        assert_eq!(
            answer.get("t"),
            Some(&serde_json::Value::String("shelf_comments".to_string())),
            "{answer}"
        );
        assert!(db.list_shelf_comments(&file.file_id).unwrap().is_empty());
    });
}

/// The `shelf` tool no longer offers `seen`, `comment` or `decide`: only
/// the owner's surfaces write the review. `feedback` is the read path.
#[test]
fn mcp_tool_refuses_review_writes_and_offers_feedback() {
    use crate::daemon::handler_session_tool::SHELF;
    let call = |action: &str| serde_json::json!({"action": action, "file_id": "x"});
    assert!(SHELF.validate(&call("seen")).is_err());
    assert!(SHELF.validate(&call("comment")).is_err());
    assert!(SHELF.validate(&call("decide")).is_err());
    assert!(SHELF.validate(&call("feedback")).is_ok());
    assert!(SHELF
        .validate(&serde_json::json!({"action": "list"}))
        .is_ok());
}

/// The migration keeps every existing file, marks it as not seen, maps
/// the old `changes` decision to `changes_requested`, and clips over-long
/// comments to 2,000 characters with origin `hub`.
#[test]
fn migration_keeps_files_as_unseen_and_upgrades_review_tables() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("old.db");
    {
        let conn = rusqlite::Connection::open(&path).expect("open");
        conn.execute_batch(
            "CREATE TABLE shelf_files (
                file_id TEXT PRIMARY KEY, session_id TEXT, name TEXT NOT NULL,
                mime TEXT NOT NULL, size INTEGER NOT NULL, sha256 TEXT NOT NULL,
                caption TEXT, from_label TEXT NOT NULL, created_at TEXT NOT NULL);
            CREATE TABLE shelf_seen (file_id TEXT PRIMARY KEY);
            CREATE TABLE shelf_comments (
                id INTEGER PRIMARY KEY AUTOINCREMENT, file_id TEXT NOT NULL,
                body TEXT NOT NULL, media_sec INTEGER, created_at TEXT NOT NULL);
            CREATE TABLE shelf_decision (
                file_id TEXT PRIMARY KEY,
                decision TEXT NOT NULL CHECK (decision IN ('approved', 'changes')));",
        )
        .expect("old schema");
        conn.execute(
            "INSERT INTO shelf_files
                (file_id, session_id, name, mime, size, sha256, from_label, created_at)
             VALUES ('0000000000000001', 'sess', 'a.png', 'image/png', 10, 'abc', 'agent', '2026-01-01T10:00:00Z')",
            [],
        )
        .expect("old file");
        conn.execute(
            "INSERT INTO shelf_seen (file_id) VALUES ('0000000000000001')",
            [],
        )
        .expect("old seen");
        let long_body = "y".repeat(2500);
        conn.execute(
            "INSERT INTO shelf_comments (file_id, body, media_sec, created_at)
             VALUES ('0000000000000001', ?1, NULL, '2026-01-01T11:00:00Z')",
            rusqlite::params![long_body],
        )
        .expect("old comment");
        conn.execute(
            "INSERT INTO shelf_decision (file_id, decision) VALUES ('0000000000000001', 'changes')",
            [],
        )
        .expect("old decision");
    }
    let db = Database::new(&path).expect("migrated open");
    // The file survives, but as not seen.
    assert!(db.get_shelf_file("0000000000000001").unwrap().is_some());
    assert_eq!(db.shelf_seen_at("0000000000000001").unwrap(), None);
    // The old decision maps to `changes_requested`.
    assert_eq!(
        db.shelf_decision("0000000000000001").unwrap().as_deref(),
        Some("changes_requested")
    );
    // The over-long comment is clipped, never dropped, with hub origin.
    let comments = db.list_shelf_comments("0000000000000001").unwrap();
    assert_eq!(comments.len(), 1);
    assert_eq!(comments[0].body.chars().count(), 2000);
    assert_eq!(comments[0].origin, "hub");
    // New writes use the new shape.
    db.mark_shelf_seen_at("0000000000000001", "2026-01-02T10:00:00Z")
        .unwrap();
    assert!(db.shelf_seen_at("0000000000000001").unwrap().is_some());
    // A daemon restart keeps the seen mark: reopening the database must not
    // wipe `shelf_seen`.
    drop(db);
    let db = Database::new(&path).expect("reopened");
    assert!(db.shelf_seen_at("0000000000000001").unwrap().is_some());
}

/// The `shelf` `feedback` answer carries `by: owner`, the file's `sha256`,
/// the seen time, the decision with its time and origin, and the comments
/// with their origins; `new_only` returns only unread rows, and what the
/// sending session reads is taken out of its own pending message. The
/// `list` review meta carries the same `seen_at`.
#[test]
fn feedback_answer_carries_by_sha_seen_decision_comments_and_trims() {
    use crate::daemon::handler_shelf::feedback_file_json;

    let (_dir, db) = test_db();
    let state = test_state(&db);
    let item = insert_file(&state, "sess", "a.png");
    state.shelf.mark_seen(&item.file_id).unwrap();
    let seen_at = db.shelf_seen_at(&item.file_id).unwrap().expect("seen");
    let row = db
        .get_shelf_file(&item.file_id)
        .unwrap()
        .expect("row survives");
    let comment = db
        .add_shelf_comment(&item.file_id, "phone note", None, "phone")
        .unwrap();
    db.set_clear_shelf_decision(&item.file_id, Some("approved"), "phone")
        .unwrap();
    record_event(&db, Some("sess"), comment_event(&item.file_id, comment.id));
    record_event(
        &db,
        Some("sess"),
        ReviewEvent::Decision {
            file_id: item.file_id.clone(),
            decision: Some("approved".to_string()),
        },
    );
    assert!(db.shelf_feedback_pending("sess").unwrap().is_some());

    let full = feedback_file_json(&db, "sess", Some("sess"), &row, false);
    assert_eq!(
        full.get("file_id").and_then(|v| v.as_str()),
        Some(item.file_id.as_str())
    );
    assert_eq!(
        full.get("sha256").and_then(|v| v.as_str()),
        Some(row.sha256.as_str())
    );
    assert_eq!(
        full.get("seen_at").and_then(|v| v.as_str()),
        Some(seen_at.as_str())
    );
    let decision = full.get("decision").expect("decision object");
    assert_eq!(
        decision.get("decision").and_then(|v| v.as_str()),
        Some("approved")
    );
    assert_eq!(decision.get("by").and_then(|v| v.as_str()), Some("owner"));
    assert_eq!(
        decision.get("origin").and_then(|v| v.as_str()),
        Some("phone")
    );
    assert!(decision
        .get("decided_at")
        .and_then(|v| v.as_str())
        .is_some());
    let comments = full
        .get("comments")
        .and_then(|v| v.as_array())
        .expect("comments");
    assert_eq!(comments.len(), 1);
    assert_eq!(
        comments[0].get("by").and_then(|v| v.as_str()),
        Some("owner")
    );
    assert_eq!(
        comments[0].get("origin").and_then(|v| v.as_str()),
        Some("phone")
    );
    assert_eq!(
        comments[0].get("body").and_then(|v| v.as_str()),
        Some("phone note")
    );

    // Reading through `feedback` empties the sending session's pending
    // message: the second read with `new_only` sees nothing new.
    assert!(db.shelf_feedback_pending("sess").unwrap().is_none());
    assert_eq!(build_message(&db, "sess"), None);
    let fresh_row = db
        .get_shelf_file(&item.file_id)
        .unwrap()
        .expect("row survives");
    let again = feedback_file_json(&db, "sess", Some("sess"), &fresh_row, true);
    assert!(again
        .get("comments")
        .and_then(|v| v.as_array())
        .expect("comments")
        .is_empty());
    assert!(again.get("decision").is_none_or(|v| v.is_null()));

    // The `list` review meta carries the same `seen_at`.
    let (meta_seen, count, decision) = db.shelf_review_meta(&item.file_id).unwrap();
    assert_eq!(meta_seen.as_deref(), Some(seen_at.as_str()));
    assert_eq!(count, 1);
    assert_eq!(decision.as_deref(), Some("approved"));
}
