//! The notification centre's pushes: a raised or read notification reaches
//! every connected owner browser as a frame, never a guest, and carries no
//! path or file content.

use std::sync::Arc;
use std::time::Duration;

use crate::db::notifications::NewNotification;
use crate::db::Database;
use crate::remote::bridge::RemoteBridge;
use crate::remote::trust::Grant;
use crate::sessions::outbound::ConnRx;
use crate::sessions::ws::{OutTx, SessionsState};
use crate::sessions::{HubEvent, SessionHub};

struct Fixture {
    state: Arc<SessionsState>,
    _dir: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(Database::new(&dir.path().join("test.db")).expect("database"));
    let hub = SessionHub::with_broadcast_capacity(db, "test-host".to_string(), 256);
    Fixture {
        state: SessionsState::for_test(hub, "token".to_string()),
        _dir: dir,
    }
}

fn bridge_for(fx: &Fixture, owner: bool) -> (RemoteBridge, OutTx, ConnRx) {
    let (out, rx) = crate::sessions::outbound::channel();
    let mut bridge =
        RemoteBridge::with_grant(Arc::clone(&fx.state), Grant::All { write: true }, true);
    bridge.set_owner(owner);
    (bridge, out, rx)
}

fn stored_file_row(fx: &Fixture) -> crate::db::notifications::NotificationRow {
    let new = NewNotification {
        kind: "file_received".to_string(),
        title: "Canopy".to_string(),
        body: "Sent you report.pdf".to_string(),
        graph_id: None,
        session_id: None,
        file_id: Some("file-abc".to_string()),
    };
    fx.state.hub.db().insert_notification(&new).expect("insert")
}

async fn next_frame(rx: &mut ConnRx) -> Option<serde_json::Value> {
    let reply = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await;
    reply
        .ok()
        .flatten()
        .map(|text| serde_json::from_str(&text).expect("JSON frame"))
}

/// Two owner browsers each get the `notification` frame; the frame carries
/// the stored item and the unread count, and no path.
#[tokio::test]
async fn both_owner_browsers_receive_the_notification_frame() {
    let fx = fixture();
    let row = stored_file_row(&fx);
    let event = HubEvent::Notification {
        item: Box::new(row.clone()),
        unread: 1,
    };
    let (mut first, first_out, mut first_rx) = bridge_for(&fx, true);
    let (mut second, second_out, mut second_rx) = bridge_for(&fx, true);
    first.handle_event(event.clone(), &first_out);
    second.handle_event(event, &second_out);
    for rx in [&mut first_rx, &mut second_rx] {
        let frame = next_frame(rx).await.expect("a notification frame");
        assert_eq!(frame["t"], "notification", "got {frame}");
        assert_eq!(frame["unread"], 1);
        assert_eq!(frame["item"]["id"], row.id);
        assert_eq!(frame["item"]["file_id"], "file-abc");
        assert_eq!(frame["item"]["kind"], "file_received");
        assert!(frame["item"].get("path").is_none(), "no path: {frame}");
    }
}

/// A guest browser hears nothing about notifications, raised or read.
#[tokio::test]
async fn a_guest_gets_no_notification_frames() {
    let fx = fixture();
    let row = stored_file_row(&fx);
    let (mut guest, out, mut rx) = bridge_for(&fx, false);
    guest.handle_event(
        HubEvent::Notification {
            item: Box::new(row),
            unread: 1,
        },
        &out,
    );
    guest.handle_event(
        HubEvent::NotificationsRead {
            ids: vec![1],
            all: false,
            unread: 0,
        },
        &out,
    );
    assert!(
        next_frame(&mut rx).await.is_none(),
        "a guest must hear nothing"
    );
}

/// Marking read reaches the owner as `notifications_state` with the ids,
/// the all flag and the unread count.
#[tokio::test]
async fn owner_hears_notifications_state_after_a_read() {
    let fx = fixture();
    let (mut owner, out, mut rx) = bridge_for(&fx, true);
    owner.handle_event(
        HubEvent::NotificationsRead {
            ids: vec![4, 5],
            all: false,
            unread: 3,
        },
        &out,
    );
    let frame = next_frame(&mut rx).await.expect("a state frame");
    assert_eq!(frame["t"], "notifications_state", "got {frame}");
    assert_eq!(frame["ids"], serde_json::json!([4, 5]));
    assert_eq!(frame["all"], false);
    assert_eq!(frame["unread"], 3);
}
