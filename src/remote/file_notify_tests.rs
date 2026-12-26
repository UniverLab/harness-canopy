//! `file_received` batching and the graph notifications' storage: files
//! reaching one shelf within the window form one notification, a later file
//! starts another, and every graph outcome is stored even with no device.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::broadcast;

use crate::application::ports::StateRepository;
use crate::db::notifications::{NewNotification, NotificationRow};
use crate::db::Database;
use crate::remote::file_notify::{attach_events, FileBatcher, KIND_FILE_RECEIVED, PENDING_KEY};
use crate::remote::push_notify::{notification_payload, notify_graph, store_and_fan_out};
use crate::sessions::HubEvent;

const WINDOW: Duration = Duration::from_millis(80);
const SETTLE: Duration = Duration::from_millis(400);

struct Fixture {
    db: Arc<Database>,
    dir: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(Database::new(&dir.path().join("test.db")).expect("database"));
    Fixture { db, dir }
}

fn batcher(fx: &Fixture) -> Arc<FileBatcher> {
    FileBatcher::with_window(Arc::clone(&fx.db), fx.dir.path().to_path_buf(), WINDOW)
}

fn file_rows(db: &Database) -> Vec<NotificationRow> {
    db.list_notifications_page(None).expect("list").items
}

/// Three files on the host shelf inside one window: one notification,
/// titled "Canopy", counting three, carrying the last file's id.
#[test]
fn files_inside_one_window_form_one_notification() {
    let fx = fixture();
    let batcher = batcher(&fx);
    batcher.add(None, "a.txt", "file-1");
    batcher.add(None, "b.txt", "file-2");
    batcher.add(None, "c.txt", "file-3");
    assert_eq!(batcher.pending(), 1, "three files share one open batch");
    std::thread::sleep(SETTLE);
    let rows = file_rows(&fx.db);
    assert_eq!(rows.len(), 1, "one batch, one notification: {rows:?}");
    let row = &rows[0];
    assert_eq!(row.kind, KIND_FILE_RECEIVED);
    assert_eq!(row.title, "Canopy");
    assert_eq!(row.body, "Sent you 3 files");
    assert_eq!(row.file_id.as_deref(), Some("file-3"));
    assert_eq!(row.session_id, None);
}

/// One file names itself in the body.
#[test]
fn one_file_names_itself() {
    let fx = fixture();
    batcher(&fx).add(None, "report.pdf", "file-9");
    std::thread::sleep(SETTLE);
    let rows = file_rows(&fx.db);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].body, "Sent you report.pdf");
}

/// A file that arrives after the window starts another notification.
#[test]
fn a_file_after_the_window_starts_a_new_notification() {
    let fx = fixture();
    let batcher = batcher(&fx);
    batcher.add(None, "one.txt", "file-1");
    std::thread::sleep(SETTLE);
    batcher.add(None, "two.txt", "file-2");
    std::thread::sleep(SETTLE);
    let rows = file_rows(&fx.db);
    assert_eq!(rows.len(), 2, "two windows, two notifications: {rows:?}");
}

/// A file that lands after its shelf's window ended — before the flush
/// thread ran — closes the old batch itself and opens a new one, instead of
/// being swept into the old notification.
#[test]
fn a_file_after_the_window_closes_the_old_batch_first() {
    let fx = fixture();
    let batcher = batcher(&fx);
    // A batch whose window ended long ago, as a slow flush would leave it.
    let stale = serde_json::json!({
        "": {"count": 2, "first_name": "old.txt", "last_file_id": "file-old", "opened_ms": 0}
    });
    fx.db
        .set_state(PENDING_KEY, &stale.to_string())
        .expect("plant stale batch");
    batcher.add(None, "new.txt", "file-new");
    let rows = file_rows(&fx.db);
    assert_eq!(rows.len(), 1, "the stale batch raised at once: {rows:?}");
    assert_eq!(rows[0].body, "Sent you 2 files");
    assert_eq!(rows[0].file_id.as_deref(), Some("file-old"));
    std::thread::sleep(SETTLE);
    let rows = file_rows(&fx.db);
    assert_eq!(
        rows.len(),
        2,
        "the new file is its own notification: {rows:?}"
    );
    assert_eq!(rows[0].body, "Sent you new.txt");
    assert_eq!(rows[0].file_id.as_deref(), Some("file-new"));
}

/// The notification centre stores each of the four graph outcomes, with no
/// device subscribed and no VAPID key created.
#[test]
fn every_graph_kind_is_stored_without_a_subscription() {
    let fx = fixture();
    for kind in [
        "graph_completed",
        "graph_failed",
        "graph_blocked",
        "graph_approval",
    ] {
        notify_graph(&fx.db, fx.dir.path(), kind, "g", "Done", "graph-1");
    }
    let rows = file_rows(&fx.db);
    assert_eq!(rows.len(), 4, "got {rows:?}");
    assert!(rows
        .iter()
        .all(|row| row.graph_id.as_deref() == Some("graph-1")));
    assert!(!fx.dir.path().join("remote").join("vapid_key").exists());
}

/// A failed store is logged and returns no row; the caller still goes on.
#[test]
fn a_store_failure_is_not_fatal() {
    let fx = fixture();
    let path = fx.dir.path().join("test.db");
    rusqlite::Connection::open(&path)
        .expect("second connection")
        .execute_batch("DROP TABLE notifications")
        .expect("drop");
    let new = NewNotification {
        kind: "graph_failed".to_string(),
        title: "g".to_string(),
        body: "Failed".to_string(),
        graph_id: Some("graph-1".to_string()),
        session_id: None,
        file_id: None,
    };
    let stored = store_and_fan_out(&fx.db, fx.dir.path(), &new);
    assert!(stored.is_none(), "no row when the store fails");
}

/// The encrypted file payload carries the ids and the version, never a path.
#[test]
fn the_file_payload_has_ids_and_no_path() {
    let new = NewNotification {
        kind: KIND_FILE_RECEIVED.to_string(),
        title: "Canopy".to_string(),
        body: "Sent you a.txt".to_string(),
        graph_id: None,
        session_id: None,
        file_id: Some("file-7".to_string()),
    };
    let value: serde_json::Value =
        serde_json::from_str(&notification_payload(&new, Some(12))).expect("JSON");
    assert_eq!(value["v"], 1);
    assert_eq!(value["kind"], "file_received");
    assert_eq!(value["file_id"], "file-7");
    assert_eq!(value["id"], 12);
    assert!(
        value.get("session_id").is_some(),
        "host shelf sends a null session"
    );
    assert!(value.get("path").is_none());
    assert!(value.get("content").is_none());
}

/// The `file_received` kind is a notification of its own, never a graph
/// kind: it does not fan out with the graph outcomes.
#[test]
fn file_received_is_not_a_graph_kind() {
    assert!(!crate::remote::push_notify::is_graph_kind(
        KIND_FILE_RECEIVED
    ));
}

/// A batch still open when the daemon stops is raised at the next start,
/// once, with the files it had collected.
#[test]
fn a_batch_open_at_a_stop_is_raised_at_the_next_start() {
    let fx = fixture();
    let before_stop = FileBatcher::with_window(
        Arc::clone(&fx.db),
        fx.dir.path().to_path_buf(),
        Duration::from_secs(3600),
    );
    before_stop.add(None, "late.txt", "file-5");
    drop(before_stop);
    assert!(
        file_rows(&fx.db).is_empty(),
        "nothing raised before the restart"
    );
    let after_start = batcher(&fx);
    after_start.raise_pending();
    let rows = file_rows(&fx.db);
    assert_eq!(rows.len(), 1, "got {rows:?}");
    assert_eq!(rows[0].body, "Sent you late.txt");
    assert_eq!(rows[0].file_id.as_deref(), Some("file-5"));
    assert_eq!(after_start.pending(), 0);
}

/// A stored graph notification reaches the hub's live bus as a
/// `notification` event, whether or not a device is subscribed.
#[test]
fn a_stored_graph_notification_is_published_to_the_hub_bus() {
    let fx = fixture();
    let (tx, mut rx) = broadcast::channel(64);
    attach_events(tx);
    notify_graph(
        &fx.db,
        fx.dir.path(),
        "graph_failed",
        "g",
        "Failed",
        "graph-9",
    );
    let mut published = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let HubEvent::Notification { item, unread } = event {
            if item.graph_id.as_deref() == Some("graph-9") {
                published.push(unread);
            }
        }
    }
    assert_eq!(published, vec![1], "one event, one unread");
}
