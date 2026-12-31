//! `error_detail` on session frames reaches the host owner's devices only: the
//! `sessions` list reply and `session_added` carry the first non-empty line of
//! a failed session's failure detail for the owner, omit it for healthy
//! sessions, and never carry it for a guest on any grant (including grant
//! changes).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use crate::remote::bridge::RemoteBridge;
use crate::remote::trust::Grant;
use crate::sessions::hub_command::failure_first_line;
use crate::sessions::outbound::{self, ConnRx};
use crate::sessions::protocol::SessionItem;
use crate::sessions::ws::SessionsState;
use crate::sessions::{HubEvent, HubSession, SessionHub, SessionKind, SessionStatus, SpawnRequest};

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

fn spawn_session(hub: &SessionHub, name: &str) -> Arc<HubSession> {
    let request = SpawnRequest {
        kind: SessionKind::Terminal,
        cli: "cat".to_string(),
        model: None,
        workdir: "/tmp".to_string(),
        name: Some(name.to_string()),
        prompt: None,
        interactive_args: None,
        fallback_args: None,
        model_flag: None,
        id: None,
        harness_conversation_id: None,
        accent: None,
        yolo: false,
        preserve_args: false,
    };
    hub.spawn(&request).expect("spawn session")
}

fn spawn_failed_session(hub: &SessionHub, name: &str, output: &[u8], code: i32) -> Arc<HubSession> {
    let session = spawn_session(hub, name);
    session.ingest_chunk(output);
    session.set_status_for_test(SessionStatus::Exited(code));
    session
}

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

fn guest_bridge(fixture: &Fixture, grant: Grant) -> RemoteBridge {
    RemoteBridge::with_grant(Arc::clone(&fixture.state), grant, false)
}

fn scoped_grant(name: &str, write: bool) -> Grant {
    Grant::Sessions(HashMap::from([(name.to_string(), write)]))
}

fn find_item<'a>(frame: &'a Value, id: &str) -> &'a Value {
    frame["items"]
        .as_array()
        .expect("items array")
        .iter()
        .find(|item| item["id"] == id)
        .expect("session item present")
}

const LIST_FRAME: &str = r#"{"t":"list","req":"r1"}"#;

#[tokio::test]
async fn owner_list_includes_error_detail_for_failed_and_omits_for_healthy() {
    let fixture = fixture();
    let failed = spawn_failed_session(
        &fixture.state.hub,
        "failed-sess",
        b"\n  first failure line  \nsecond line\n",
        1,
    );
    let running = spawn_session(&fixture.state.hub, "running-sess");
    let clean_exit = spawn_failed_session(&fixture.state.hub, "clean-sess", b"bye\n", 0);

    let mut owner = owner_bridge(&fixture);
    let (out_tx, mut out_rx) = outbound::channel();
    owner.handle_text(LIST_FRAME, &out_tx).await;
    let frame = next_frame(&mut out_rx).await;
    assert_eq!(frame["t"], "sessions");

    assert_eq!(
        find_item(&frame, &failed.id)["error_detail"].as_str(),
        Some("first failure line")
    );
    assert!(
        find_item(&frame, &running.id).get("error_detail").is_none(),
        "running session must omit error_detail"
    );
    assert!(
        find_item(&frame, &clean_exit.id)
            .get("error_detail")
            .is_none(),
        "exit-0 session must omit error_detail"
    );

    let _ = fixture.state.hub.kill(&failed.id);
    let _ = fixture.state.hub.kill(&running.id);
    let _ = fixture.state.hub.kill(&clean_exit.id);
}

#[tokio::test]
async fn owner_session_added_carries_error_detail_for_failed_session() {
    let fixture = fixture();
    let failed = spawn_failed_session(
        &fixture.state.hub,
        "failed-added",
        b"missing binary\nmore output\n",
        2,
    );
    let item = failed.item();
    assert_eq!(item.error_detail.as_deref(), Some("missing binary"));

    let mut owner = owner_bridge(&fixture);
    let (out_tx, mut out_rx) = outbound::channel();
    owner.handle_event(HubEvent::SessionAdded(Box::new(item)), &out_tx);
    let frame = next_frame(&mut out_rx).await;
    assert_eq!(frame["t"], "session_added");
    assert_eq!(
        frame["item"]["error_detail"].as_str(),
        Some("missing binary")
    );

    let _ = fixture.state.hub.kill(&failed.id);
}

#[tokio::test]
async fn guest_list_and_session_added_strip_error_detail_for_any_grant() {
    let fixture = fixture();
    let failed = spawn_failed_session(
        &fixture.state.hub,
        "secret-fail",
        b"token expired\nstack trace\n",
        1,
    );
    let item = failed.item();
    assert_eq!(item.error_detail.as_deref(), Some("token expired"));

    for grant in [
        Grant::All { write: true },
        Grant::All { write: false },
        scoped_grant("secret-fail", true),
        scoped_grant("secret-fail", false),
    ] {
        let mut guest = guest_bridge(&fixture, grant);
        let (out_tx, mut out_rx) = outbound::channel();
        guest.handle_text(LIST_FRAME, &out_tx).await;
        let list_frame = next_frame(&mut out_rx).await;
        assert_eq!(list_frame["t"], "sessions");
        let row = find_item(&list_frame, &failed.id);
        assert!(
            row.get("error_detail").is_none(),
            "guest list leaked detail"
        );

        guest.handle_event(HubEvent::SessionAdded(Box::new(item.clone())), &out_tx);
        let added_frame = next_frame(&mut out_rx).await;
        assert_eq!(added_frame["t"], "session_added");
        assert!(
            added_frame["item"].get("error_detail").is_none(),
            "guest session_added leaked detail"
        );
    }

    let _ = fixture.state.hub.kill(&failed.id);
}

#[tokio::test]
async fn guest_grant_change_session_added_strips_error_detail() {
    let fixture = fixture();
    let failed = spawn_failed_session(
        &fixture.state.hub,
        "newly-granted",
        b"private stderr\ndetail line\n",
        1,
    );
    assert_eq!(
        failed.item().error_detail.as_deref(),
        Some("private stderr")
    );

    let mut guest = guest_bridge(&fixture, Grant::Sessions(HashMap::new()));
    let (out_tx, mut out_rx) = outbound::channel();
    guest.replace_grant(scoped_grant("newly-granted", true), false, &out_tx);
    let added = next_frame(&mut out_rx).await;
    assert_eq!(added["t"], "session_added");
    assert_eq!(added["item"]["id"], failed.id);
    assert!(
        added["item"].get("error_detail").is_none(),
        "grant-change session_added leaked detail"
    );

    let _ = fixture.state.hub.kill(&failed.id);
}

#[test]
fn session_item_without_error_detail_parses_as_none() {
    let legacy = r#"{
        "id": "s1",
        "name": "alpha",
        "kind": "agent",
        "cli": "claude",
        "model": null,
        "workdir": "/tmp",
        "started_at": "2026-01-01T00:00:00Z",
        "pid": 123,
        "cols": 80,
        "rows": 24,
        "last_output_at": "2026-01-01T00:00:00Z",
        "status": "running",
        "exit_code": null
    }"#;
    let parsed: SessionItem = serde_json::from_str(legacy).expect("legacy SessionItem parses");
    assert_eq!(parsed.error_detail, None);
    let encoded = serde_json::to_value(&parsed).expect("serialize");
    assert!(encoded.get("error_detail").is_none());
}

#[test]
fn failure_first_line_trims_and_skips_blank_lines() {
    assert_eq!(
        failure_first_line("  \n\t first line  \nsecond line"),
        Some("first line".to_string())
    );
    assert_eq!(failure_first_line("   \n\t\n"), None);
    assert_eq!(failure_first_line(""), None);
}
