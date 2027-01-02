//! The pending removal notices: queued until acknowledged, queued by the
//! reaper whenever a revocation drains, sent to the room on the next join,
//! and never answered when the relay rejects them.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message as AxumMessage, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};
use tokio::sync::{Mutex, Notify};

use super::{ack, frame, pending, queue};
use crate::remote::connection::DevicePeers;
use crate::remote::hostkey::HostKey;
use crate::remote::pairing::PairingState;
use crate::remote::reaper::drain_queues;
use crate::remote::reaper::tests::{live_peer, scratch, test_config};
use crate::remote::relay::{
    connect_ws, queue_revocation, serve_socket, websocket_url, ConnectionRegistry, HostHeaders,
    RelayRuntime,
};

#[test]
fn a_queued_removal_waits_until_it_is_acknowledged() {
    let (_dir, db) = scratch();
    queue(&db, "gone-device");
    assert_eq!(pending(&db), vec!["gone-device".to_string()]);
    ack(&db, "gone-device");
    assert!(
        pending(&db).is_empty(),
        "an acknowledged removal is forgotten"
    );
}

#[test]
fn queueing_the_same_device_twice_keeps_one_notice() {
    let (_dir, db) = scratch();
    queue(&db, "twice-device");
    queue(&db, "twice-device");
    assert_eq!(pending(&db), vec!["twice-device".to_string()]);
}

#[test]
fn acknowledging_one_device_keeps_the_others_pending() {
    let (_dir, db) = scratch();
    queue(&db, "first-device");
    queue(&db, "second-device");
    ack(&db, "first-device");
    assert_eq!(pending(&db), vec!["second-device".to_string()]);
}

#[test]
fn the_frame_names_the_device_and_its_type() {
    assert_eq!(
        frame("laptop-7"),
        json!({"t": "device_removed", "device_id": "laptop-7"})
    );
}

#[test]
fn a_revocation_drain_queues_a_removal_notice_and_closes_the_peer() {
    let (_dir, db) = scratch();
    let peers = DevicePeers::default();
    let connections = ConnectionRegistry::default();
    let token = live_peer(&peers, "revoked-device");
    queue_revocation(&db, "revoked-device");
    assert_eq!(drain_queues(&db, &peers, &connections), 1);
    assert!(token.is_cancelled(), "the live peer closes at once");
    assert_eq!(pending(&db), vec!["revoked-device".to_string()]);
}

fn headers() -> HostHeaders {
    HostHeaders {
        token: "test-token".to_string(),
        host_id: "76805a63a6980c18".to_string(),
        label: "test-host".to_string(),
    }
}

fn test_runtime(dir: &tempfile::TempDir, db: &crate::db::Database) -> Arc<RelayRuntime> {
    let host = HostKey::load_or_create(dir.path()).expect("host key");
    Arc::new(RelayRuntime::new(
        host,
        db.clone(),
        "octocat".to_string(),
        PairingState::new(dir.path()),
        ConnectionRegistry::default(),
    ))
}

async fn serve_on(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

#[derive(Clone)]
struct RoomCapture {
    frames: Arc<Mutex<Vec<Value>>>,
    found: Arc<Notify>,
}

async fn capture_upgrade(
    State(state): State<RoomCapture>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    ws.on_upgrade(move |mut socket: WebSocket| async move {
        while let Some(Ok(AxumMessage::Text(text))) = socket.recv().await {
            let Ok(value) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            let is_removal = value.get("to").and_then(Value::as_str) == Some("room")
                && value
                    .get("body")
                    .and_then(|body| body.get("t"))
                    .and_then(Value::as_str)
                    == Some("device_removed");
            if is_removal {
                state.frames.lock().await.push(value);
                state.found.notify_one();
                return;
            }
        }
    })
}

/// A removal queued while the socket is down goes out to the room on the
/// next join, then the notice is forgotten. Without the join send the relay
/// would keep the removed device's TURN credentials forever.
#[tokio::test]
async fn the_join_sends_a_removal_queued_while_the_socket_was_down() {
    let (dir, db) = scratch();
    test_config(&dir, true);
    queue(&db, "gone-device");
    let state = RoomCapture {
        frames: Arc::new(Mutex::new(Vec::new())),
        found: Arc::new(Notify::new()),
    };
    let url = serve_on(
        Router::new()
            .route("/ws/host", get(capture_upgrade))
            .with_state(state.clone()),
    )
    .await;
    let socket = connect_ws(&websocket_url(&url), &headers())
        .await
        .expect("connect");
    let serving = tokio::spawn(serve_socket(
        socket,
        test_runtime(&dir, &db),
        dir.path().to_path_buf(),
    ));
    tokio::time::timeout(Duration::from_secs(10), state.found.notified())
        .await
        .expect("the join must send the queued notice");
    let frames = state.frames.lock().await;
    assert_eq!(frames.len(), 1, "one removal notice, got {frames:?}");
    assert_eq!(frames[0]["to"], "room");
    assert_eq!(
        frames[0]["body"],
        json!({"t": "device_removed", "device_id": "gone-device"})
    );
    drop(frames);
    assert!(pending(&db).is_empty(), "a sent notice is forgotten");
    serving.abort();
}

#[derive(Clone)]
struct ErrorProbe {
    frames: Arc<Mutex<Vec<Value>>>,
    done: Arc<Notify>,
}

async fn error_upgrade(State(state): State<ErrorProbe>, ws: WebSocketUpgrade) -> impl IntoResponse {
    ws.on_upgrade(move |mut socket: WebSocket| async move {
        let complaint = json!({"from": "relay", "body": {"t": "error", "reason": "bad_frame"}});
        if socket
            .send(AxumMessage::Text(complaint.to_string().into()))
            .await
            .is_err()
        {
            return;
        }
        let stop = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            let remaining = stop.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match tokio::time::timeout(remaining, socket.recv()).await {
                Ok(Some(Ok(AxumMessage::Text(text)))) => {
                    if let Ok(value) = serde_json::from_str::<Value>(&text) {
                        state.frames.lock().await.push(value);
                    }
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        state.done.notify_one();
    })
}

/// An older relay answers `device_removed` with a `bad_frame` error: the
/// host swallows it instead of echoing `unknown_type`, and the socket stays
/// up, so the connection and the removal work as today.
#[tokio::test]
async fn a_relay_error_is_swallowed_and_the_socket_stays_up() {
    let (dir, db) = scratch();
    test_config(&dir, true);
    let state = ErrorProbe {
        frames: Arc::new(Mutex::new(Vec::new())),
        done: Arc::new(Notify::new()),
    };
    let url = serve_on(
        Router::new()
            .route("/ws/host", get(error_upgrade))
            .with_state(state.clone()),
    )
    .await;
    let socket = connect_ws(&websocket_url(&url), &headers())
        .await
        .expect("connect");
    let serving = tokio::spawn(serve_socket(
        socket,
        test_runtime(&dir, &db),
        dir.path().to_path_buf(),
    ));
    tokio::time::timeout(Duration::from_secs(10), state.done.notified())
        .await
        .expect("the probe must finish");
    assert!(
        !serving.is_finished(),
        "a relay error must not end the socket"
    );
    let frames = state.frames.lock().await;
    assert!(
        !frames.iter().any(|frame| frame
            .get("body")
            .and_then(|body| body.get("t"))
            .and_then(Value::as_str)
            == Some("error")),
        "the host must not echo the relay's error, got {frames:?}"
    );
    drop(frames);
    serving.abort();
}
