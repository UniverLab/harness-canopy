//! The host `path` on shelf frames reaches the host owner's devices only: the
//! `shelf` list reply and the `shelf_added` broadcast carry it for the owner,
//! and neither carries it for a guest, whatever the grant.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use crate::remote::bridge::RemoteBridge;
use crate::remote::trust::Grant;
use crate::sessions::outbound::{self, ConnRx};
use crate::sessions::protocol::ShelfItem;
use crate::sessions::ws::SessionsState;
use crate::sessions::{HubEvent, SessionHub};

struct Fixture {
    _dir: tempfile::TempDir,
    state: Arc<SessionsState>,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(crate::db::Database::new(&dir.path().join("test.db")).expect("database"));
    let hub = SessionHub::with_broadcast_capacity(Arc::clone(&db), "test-host".to_string(), 256);
    let state = SessionsState::for_test(hub, "token".to_string());
    Fixture { _dir: dir, state }
}

/// Bytes that sniff as PNG.
fn png_bytes() -> Vec<u8> {
    let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    bytes.extend_from_slice(b"tail");
    bytes
}

/// Store one `photo.png` on the host shelf and return its item.
fn insert_photo(fixture: &Fixture, scratch: &Path) -> ShelfItem {
    let src: PathBuf = scratch.join("photo.png");
    std::fs::write(&src, png_bytes()).expect("write source");
    fixture
        .state
        .shelf
        .insert(&src, None, None, "host")
        .expect("insert")
}

/// The next frame the bridge sent, parsed.
async fn next_frame(out_rx: &mut ConnRx) -> Value {
    let frame = tokio::time::timeout(Duration::from_secs(5), out_rx.recv())
        .await
        .expect("a frame arrives")
        .expect("channel open");
    serde_json::from_str(&frame).expect("frames are JSON")
}

fn owner_bridge(fixture: &Fixture) -> RemoteBridge {
    let mut bridge = RemoteBridge::new(Arc::clone(&fixture.state));
    bridge.set_owner(true);
    bridge
}

fn guest_bridge(fixture: &Fixture) -> RemoteBridge {
    RemoteBridge::with_grant(
        Arc::clone(&fixture.state),
        Grant::All { write: true },
        false,
    )
}

const LIST_HOST_SHELF: &str = r#"{"t":"shelf_list","req":"r1","id":null}"#;

#[tokio::test]
async fn owner_shelf_list_carries_a_path_and_a_guest_list_does_not() {
    let fixture = fixture();
    let scratch = tempfile::tempdir().expect("scratch");
    insert_photo(&fixture, scratch.path());

    let mut owner = owner_bridge(&fixture);
    let (out_tx, mut out_rx) = outbound::channel();
    owner.handle_text(LIST_HOST_SHELF, &out_tx).await;
    let frame = next_frame(&mut out_rx).await;
    let path = frame["items"][0]["path"].as_str().expect("owner path");
    assert!(path.ends_with("photo.png"));
    assert_eq!(std::fs::read(path).expect("readable"), png_bytes());

    let mut guest = guest_bridge(&fixture);
    let (out_tx, mut out_rx) = outbound::channel();
    guest.handle_text(LIST_HOST_SHELF, &out_tx).await;
    let frame = next_frame(&mut out_rx).await;
    assert_eq!(frame["items"][0]["name"], "photo.png");
    assert!(frame["items"][0].get("path").is_none());
}

#[tokio::test]
async fn shelf_added_carries_the_path_for_the_owner_only() {
    let fixture = fixture();
    let scratch = tempfile::tempdir().expect("scratch");
    let item = insert_photo(&fixture, scratch.path());

    let (out_tx, mut out_rx) = outbound::channel();
    let mut owner = owner_bridge(&fixture);
    owner.handle_event(HubEvent::ShelfAdded(Box::new(item.clone())), &out_tx);
    let frame = next_frame(&mut out_rx).await;
    assert_eq!(frame["t"], "shelf_added");
    assert!(frame["item"]["path"]
        .as_str()
        .is_some_and(|p| p.ends_with("photo.png")));

    let (out_tx, mut out_rx) = outbound::channel();
    let mut guest = guest_bridge(&fixture);
    guest.handle_event(HubEvent::ShelfAdded(Box::new(item)), &out_tx);
    let frame = next_frame(&mut out_rx).await;
    assert_eq!(frame["t"], "shelf_added");
    assert!(frame["item"].get("path").is_none());
}
