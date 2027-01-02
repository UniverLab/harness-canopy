//! Timeout tests for stalled shelf downloads under a paused tokio clock.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use super::*;
use crate::sessions::outbound;
use crate::sessions::ws::SessionsState;
use crate::sessions::SessionHub;

#[test]
fn shelf_send_stall_timeout_matches_contract() {
    assert_eq!(SHELF_SEND_STALL_TIMEOUT, Duration::from_secs(30));
}

#[tokio::test(start_paused = true)]
async fn wait_for_shelf_send_returns_false_when_stalled() {
    let (out, _rx) = outbound::channel();
    out.set_transport_backlog(BACKLOG_HOLD + 1);
    let started = tokio::time::Instant::now();
    let ready = wait_for_shelf_send(&out).await;
    assert!(!ready, "stalled backlog must time out");
    assert!(
        started.elapsed() >= SHELF_SEND_STALL_TIMEOUT,
        "timed out too early: {:?}",
        started.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn wait_for_shelf_send_returns_true_when_backlog_drains() {
    let (out, _rx) = outbound::channel();
    out.set_transport_backlog(BACKLOG_HOLD + 1);
    let releaser = out.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(1)).await;
        releaser.set_transport_backlog(0);
    });
    let ready = wait_for_shelf_send(&out).await;
    assert!(ready, "drained backlog must let the transfer proceed");
}

#[tokio::test(start_paused = true)]
async fn stalled_shelf_get_sends_internal_error_and_frees_permit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(crate::db::Database::new(&dir.path().join("test.db")).expect("db"));
    let hub = SessionHub::with_broadcast_capacity(Arc::clone(&db), "test-host".to_string(), 64);
    let state = SessionsState::for_test(hub, "token".to_string());
    let src = dir.path().join("sample.txt");
    std::fs::write(&src, b"hello stalled shelf").expect("write source");
    let item = state
        .shelf
        .insert(&src, None, None, "host")
        .expect("insert shelf item");

    let mut bridge = RemoteBridge::new(Arc::clone(&state));
    bridge.set_owner(true);
    let permits_before = bridge.transfers.available_permits();
    let (out, mut rx) = outbound::channel();
    out.set_transport_backlog(BACKLOG_HOLD + 1);

    bridge.handle_shelf_get("req-stall".to_string(), item.file_id.clone(), None, &out);
    let task = bridge.shelf_tasks.pop().expect("spawned shelf task");
    task.await.expect("task joins cleanly");

    assert_eq!(
        bridge.transfers.available_permits(),
        permits_before,
        "stalled download must release its transfer permit"
    );
    let raw = rx.try_recv().expect("error frame emitted");
    let frame: Value = serde_json::from_str(&raw).expect("valid JSON");
    assert_eq!(frame["t"], "error");
    assert_eq!(frame["req"], "req-stall");
    assert_eq!(frame["code"], ERR_INTERNAL);
}

#[tokio::test]
async fn damaged_shelf_get_sends_damaged_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(crate::db::Database::new(&dir.path().join("test.db")).expect("db"));
    let hub = SessionHub::with_broadcast_capacity(Arc::clone(&db), "test-host".to_string(), 64);
    let state = SessionsState::for_test(hub, "token".to_string());
    let src = dir.path().join("sample.txt");
    std::fs::write(&src, b"hello damaged shelf").expect("write source");
    let item = state
        .shelf
        .insert(&src, None, None, "host")
        .expect("insert shelf item");

    let stored = state.shelf.dir().join(&item.file_id);
    let mut bytes = std::fs::read(&stored).expect("read stored");
    bytes.extend_from_slice(b"extra");
    std::fs::write(&stored, &bytes).expect("damage the stored file");

    let mut bridge = RemoteBridge::new(Arc::clone(&state));
    bridge.set_owner(true);
    let (out, mut rx) = outbound::channel();

    bridge.handle_shelf_get("req-damaged".to_string(), item.file_id.clone(), None, &out);
    let task = bridge.shelf_tasks.pop().expect("spawned shelf task");
    task.await.expect("task joins cleanly");

    let raw = rx.try_recv().expect("error frame emitted");
    let frame: Value = serde_json::from_str(&raw).expect("valid JSON");
    assert_eq!(frame["t"], "error");
    assert_eq!(frame["req"], "req-damaged");
    assert_eq!(frame["code"], "damaged");
    assert!(
        frame["message"]
            .as_str()
            .unwrap_or_default()
            .contains("expected"),
        "the error names the size gap: {frame}"
    );
}
