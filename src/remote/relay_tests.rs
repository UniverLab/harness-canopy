use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use base64::Engine as _;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message as AxumMessage, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, Mutex};

use super::*;
use crate::db::Database;
use crate::domain::canopy_config::CanopyConfig;
use crate::remote::devices::device_id;
use crate::remote::hostkey::HostKey;
use crate::remote::pairing::{derive_k_pair, mac_init, normalize_code};
use crate::remote::signaling::MAX_DEVICE_PEERS;

fn test_db() -> Database {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::new(&dir.path().join("test.db")).expect("database");
    crate::test_support::hold(dir);
    db
}

fn test_sessions(db: &Database) -> Arc<crate::sessions::ws::SessionsState> {
    let hub = crate::sessions::SessionHub::new(Arc::new(db.clone()), "test-host".to_string());
    crate::sessions::ws::SessionsState::for_test(hub, "test-token".to_string())
}

fn headers() -> HostHeaders {
    HostHeaders {
        token: "gho_test_token".to_string(),
        host_id: "76805a63a6980c18".to_string(),
        label: "test-host".to_string(),
    }
}

#[derive(Clone)]
struct PairingRelay {
    body: Value,
    sender: Arc<Mutex<Option<oneshot::Sender<Value>>>>,
}

async fn pairing_upgrade(
    State(state): State<PairingRelay>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| pairing_socket(socket, state))
}

async fn pairing_socket(mut socket: WebSocket, state: PairingRelay) {
    let envelope = json!({"from": "d:1", "body": state.body});
    if socket
        .send(AxumMessage::Text(envelope.to_string().into()))
        .await
        .is_err()
    {
        return;
    }
    // The host publishes its guest allowlist to the room on join, before any
    // answer; skip past it here and capture the pairing reply.
    while let Some(Ok(AxumMessage::Text(text))) = socket.recv().await {
        let Ok(reply) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if reply.get("to").and_then(Value::as_str) != Some("d:1") {
            continue;
        }
        if let Some(sender) = state.sender.lock().await.take() {
            let _ = sender.send(reply);
        }
        return;
    }
}

async fn start_pairing_relay(body: Value) -> (String, oneshot::Receiver<Value>) {
    let (sender, receiver) = oneshot::channel();
    let state = PairingRelay {
        body,
        sender: Arc::new(Mutex::new(Some(sender))),
    };
    let app = Router::new()
        .route("/ws/host", get(pairing_upgrade))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), receiver)
}

#[tokio::test]
async fn fake_relay_carries_a_full_pairing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    let mut config = CanopyConfig::default();
    config.remote.enabled = true;
    config.save_for_tests(dir.path()).expect("config");
    let host = HostKey::load_or_create(dir.path()).expect("host key");
    let device = HostKey::from_scalar_bytes(&[0x22; 32]).expect("device key");
    let state = crate::remote::pairing::PairingState::new(dir.path());
    let created = state
        .create(&host.host_id(), chrono::Utc::now().timestamp())
        .expect("code");
    let key = derive_k_pair(&normalize_code(&created.code), &host.host_id());
    let nonce_b = base64::engine::general_purpose::STANDARD.encode((0u8..16).collect::<Vec<_>>());
    let device_spki = device.spki_b64();
    let body = json!({
        "t": "pair_init",
        "device_spki": device_spki,
        "device_label": "test browser",
        "nonce_b": nonce_b,
        "mac": base64::engine::general_purpose::STANDARD
            .encode(mac_init(&key, &device.spki_b64(), &nonce_b)),
    });
    let (url, reply) = start_pairing_relay(body).await;
    let socket = connect_ws(&websocket_url(&url), &headers())
        .await
        .expect("connect");
    let runtime = Arc::new(RelayRuntime::new(
        host,
        db.clone(),
        "octocat".to_string(),
        crate::remote::pairing::PairingState::new(dir.path()),
        ConnectionRegistry::default(),
    ));
    let serving = tokio::spawn(serve_socket(
        socket,
        Arc::clone(&runtime),
        dir.path().to_path_buf(),
    ));
    let reply = tokio::time::timeout(Duration::from_secs(5), reply)
        .await
        .expect("relay reply timed out")
        .expect("relay reply");
    assert_eq!(reply["to"], "d:1");
    assert_eq!(reply["body"]["t"], "pair_ok");
    let stored = crate::remote::devices::RemoteDevices::new(db)
        .list()
        .expect("devices");
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].id, device_id(device.spki_der()));
    serving.abort();
}

#[tokio::test]
async fn http_401_waits_out_its_cooldown() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    let mut config = CanopyConfig::default();
    config.remote.enabled = true;
    let counter = Arc::new(AtomicUsize::new(0));
    let requests = Arc::clone(&counter);
    let app = Router::new().fallback(move || {
        let counter = Arc::clone(&requests);
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            axum::http::StatusCode::UNAUTHORIZED
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    config.remote.relay_url = format!("http://{addr}");
    config.save_for_tests(dir.path()).expect("config");
    crate::remote::auth::save_identity(
        dir.path(),
        &crate::remote::auth::GitHubIdentity {
            token: "gho_rejected".to_string(),
            login: "octocat".to_string(),
            id: 1,
        },
    )
    .expect("identity");
    let live = Arc::new(crate::remote::live::RemoteLive::new());
    let running = tokio::spawn(supervise(
        dir.path().to_path_buf(),
        db.clone(),
        test_sessions(&db),
        Arc::clone(&live),
        ConnectionRegistry::default(),
    ));
    // Longer than the slowest first backoff (1200 ms): a 401 misclassified
    // as transient would have retried by now.
    tokio::time::sleep(Duration::from_millis(2500)).await;
    running.abort();
    assert_eq!(
        counter.load(Ordering::SeqCst),
        1,
        "must not redial inside the cooldown"
    );
    assert_eq!(
        live.phase(),
        crate::remote::live::RelayPhase::TokenRejected,
        "a 401 leaves the token rejected until its slow retry"
    );
    let recorded = crate::application::ports::StateRepository::get_state(&db, REMOTE_ERROR_KEY)
        .expect("state")
        .unwrap_or_default();
    assert_eq!(recorded, "github token rejected: run canopy remote login");
}

async fn hold_open_upgrade(ws: WebSocketUpgrade) -> impl IntoResponse {
    ws.on_upgrade(|mut socket: WebSocket| async move {
        // Hold the socket open until the host goes away; the host side is
        // what the test watches.
        while socket.recv().await.is_some() {}
    })
}

#[tokio::test]
async fn remote_off_ends_a_live_socket() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    let mut config = CanopyConfig::default();
    config.remote.enabled = true;
    config.save_for_tests(dir.path()).expect("config");
    let host = HostKey::load_or_create(dir.path()).expect("host key");
    let runtime = Arc::new(RelayRuntime::new(
        host,
        db,
        "octocat".to_string(),
        crate::remote::pairing::PairingState::new(dir.path()),
        ConnectionRegistry::default(),
    ));

    let app = Router::new().route("/ws/host", get(hold_open_upgrade));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let socket = connect_ws(&websocket_url(&format!("http://{addr}")), &headers())
        .await
        .expect("connect");
    let serving = tokio::spawn(serve_socket(
        socket,
        Arc::clone(&runtime),
        dir.path().to_path_buf(),
    ));

    // The socket stays up while remote is enabled.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(
        !serving.is_finished(),
        "a live socket must stay up while remote is enabled"
    );

    // `canopy remote off` rewrites the file; the next 1 s tick ends the socket.
    config.remote.enabled = false;
    config.save_for_tests(dir.path()).expect("config off");
    tokio::time::timeout(Duration::from_secs(5), serving)
        .await
        .expect("off must end the live socket within seconds")
        .expect("serve task")
        .expect("clean shutdown");
}

#[tokio::test]
async fn revoke_deletes_the_row_and_closes_a_live_connection() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    let host = HostKey::load_or_create(dir.path()).expect("host key");
    let runtime = RelayRuntime::new(
        host,
        db.clone(),
        "octocat".to_string(),
        crate::remote::pairing::PairingState::new(dir.path()),
        ConnectionRegistry::default(),
    );
    let devices = crate::remote::devices::RemoteDevices::new(db.clone());
    let spki = HostKey::from_scalar_bytes(&[0x22; 32])
        .expect("device")
        .spki_der()
        .to_vec();
    let id = device_id(&spki);
    devices
        .pair(spki, "laptop", "octocat", "2026-01-01T00:00:00Z")
        .expect("pair");
    let token = runtime.connections().register(&id);
    assert!(!token.is_cancelled());

    // A live fake connection: it serves until its registry token is
    // cancelled, then reports the close.
    let (closed_tx, closed_rx) = oneshot::channel();
    let live_token = token.clone();
    let connection = tokio::spawn(async move {
        tokio::select! {
            _ = live_token.cancelled() => {}
            _ = tokio::time::sleep(Duration::from_secs(30)) => panic!("still open"),
        }
        let _ = closed_tx.send(());
    });
    assert!(runtime.revoke(&id).expect("revoke"));
    tokio::time::timeout(Duration::from_secs(5), closed_rx)
        .await
        .expect("revoke must close the live connection at once")
        .expect("close signal");
    connection.abort();
    assert!(token.is_cancelled());
    assert!(!devices.is_paired(&id).expect("is_paired"));

    // The CLI revokes from another process: the queue is drained by the
    // live runtime and closes that device's connection too.
    let other = HostKey::from_scalar_bytes(&[0x33; 32])
        .expect("other device")
        .spki_der()
        .to_vec();
    let other_id = device_id(&other);
    devices
        .pair(other, "phone", "octocat", "2026-01-01T00:00:00Z")
        .expect("pair other");
    let other_token = runtime.connections().register(&other_id);
    queue_revocation(&db, &other_id);
    runtime.drain_remote_revocations();
    assert!(other_token.is_cancelled());
    let queue = crate::application::ports::StateRepository::get_state(&db, REMOTE_REVOKE_KEY)
        .expect("queue state");
    assert!(
        queue.as_deref().unwrap_or_default().is_empty(),
        "drained ids must leave the queue, got {queue:?}"
    );
}

/// A disconnect closes only that device's live connection and peer: the
/// pairing stays, the queue drains, and the other peer is untouched and
/// unmarked.
#[tokio::test]
async fn disconnect_closes_only_that_peer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    let host = HostKey::load_or_create(dir.path()).expect("host key");
    let runtime = RelayRuntime::new(
        host,
        db.clone(),
        "octocat".to_string(),
        crate::remote::pairing::PairingState::new(dir.path()),
        ConnectionRegistry::default(),
    );
    let devices = crate::remote::devices::RemoteDevices::new(db.clone());
    let id_a = device_id(
        HostKey::from_scalar_bytes(&[0x22; 32])
            .expect("device a")
            .spki_der(),
    );
    let id_b = device_id(
        HostKey::from_scalar_bytes(&[0x33; 32])
            .expect("device b")
            .spki_der(),
    );
    for (scalar, label) in [(0x22u8, "laptop"), (0x33u8, "phone")] {
        devices
            .pair(
                HostKey::from_scalar_bytes(&[scalar; 32])
                    .expect("device key")
                    .spki_der()
                    .to_vec(),
                label,
                "octocat",
                "2026-01-01T00:00:00Z",
            )
            .expect("pair a device");
    }
    // Live connections with live peers, like the offer path registers them.
    let token_a = runtime.connections().register(&id_a);
    let (control_a, _rx_a) = mpsc::unbounded_channel();
    assert!(runtime
        .peers
        .register(&id_a, "d:a", token_a.clone(), control_a));
    let token_b = runtime.connections().register(&id_b);
    let (control_b, _rx_b) = mpsc::unbounded_channel();
    assert!(runtime
        .peers
        .register(&id_b, "d:b", token_b.clone(), control_b));

    queue_disconnect(&db, &id_a);
    runtime.drain_remote_revocations();

    assert!(token_a.is_cancelled(), "the disconnected peer closes");
    assert!(
        !token_b.is_cancelled(),
        "the other peer's token is untouched"
    );
    assert!(
        !runtime.peers.live_ids().contains(&id_a),
        "the disconnected peer is gone"
    );
    assert!(
        runtime.peers.live_ids().contains(&id_b),
        "the other peer is untouched"
    );
    assert!(
        !runtime.peers.take_revoked(&id_a),
        "a disconnect marks nothing revoked"
    );
    assert!(
        devices.is_paired(&id_a).expect("is_paired"),
        "the pairing stays"
    );
    let queue = crate::application::ports::StateRepository::get_state(&db, REMOTE_DISCONNECT_KEY)
        .expect("queue state");
    assert!(
        queue.as_deref().unwrap_or_default().is_empty(),
        "drained ids must leave the queue, got {queue:?}"
    );

    // Unknown ids drain silently.
    queue_disconnect(&db, "missingdevice0000");
    runtime.drain_remote_revocations();
    assert!(
        runtime.peers.live_ids().contains(&id_b),
        "an unknown id closes nothing"
    );
}

/// An old peer's cleanup must not close the same device's newer registration.
#[test]
fn an_old_peers_release_leaves_the_reconnect_live() {
    let registry = ConnectionRegistry::default();
    let old = registry.register("device-a");
    let new = registry.register("device-a");
    registry.release("device-a", &old);
    assert!(
        !new.is_cancelled(),
        "the reconnect must survive the old cleanup"
    );
    registry.close("device-a");
    assert!(new.is_cancelled(), "the current registration still closes");
}

#[test]
fn live_connections_survive_a_reconnect() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    let host = HostKey::load_or_create(dir.path()).expect("host key");
    // One supervisor, two sockets: both runtimes share the supervisor's
    // registry, so a revoke after a reconnect still finds the connection.
    let connections = ConnectionRegistry::default();
    let before = RelayRuntime::new(
        HostKey::load_or_create(dir.path()).expect("host key"),
        db.clone(),
        "octocat".to_string(),
        crate::remote::pairing::PairingState::new(dir.path()),
        connections.clone(),
    );
    let after = RelayRuntime::new(
        host,
        db.clone(),
        "octocat".to_string(),
        crate::remote::pairing::PairingState::new(dir.path()),
        connections,
    );
    let id = device_id(
        HostKey::from_scalar_bytes(&[0x22; 32])
            .expect("device")
            .spki_der(),
    );
    let token = before.connections().register(&id);
    queue_revocation(&db, &id);
    after.drain_remote_revocations();
    assert!(token.is_cancelled());
}

#[test]
fn backoff_starts_at_one_second_and_caps_at_sixty() {
    for attempt in 0..8 {
        let delay = backoff_delay(attempt);
        let base = (1u64 << attempt.min(6)).min(60) as f64;
        let millis = delay.as_millis() as f64;
        assert!(
            millis >= base * 800.0 && millis <= base * 1200.0,
            "attempt {attempt}: {millis} ms outside ±20% of {base} s"
        );
    }
}

#[test]
fn pair_link_and_websocket_url_are_built_from_the_relay_url() {
    assert_eq!(
        pair_link("https://remote.example/", "7K3QH-M9P2X"),
        "https://remote.example/pair#7K3QH-M9P2X"
    );
    assert_eq!(
        websocket_url("https://remote.example"),
        "wss://remote.example/ws/host"
    );
    assert_eq!(
        websocket_url("http://127.0.0.1:9000"),
        "ws://127.0.0.1:9000/ws/host"
    );
}

#[tokio::test]
async fn connect_ws_classifies_401_separately_from_transient_failures() {
    // A real 401 handshake answer.
    let app = Router::new().fallback(|| async { axum::http::StatusCode::UNAUTHORIZED });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let rejected = connect_ws(&websocket_url(&format!("http://{addr}")), &headers())
        .await
        .expect_err("the server answered 401");
    assert!(matches!(rejected, ConnectError::Unauthorized));

    // A refused socket is transient: it may work on a later attempt.
    let dead = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let dead_addr = dead.local_addr().expect("addr");
    drop(dead);
    let refused = connect_ws(&websocket_url(&format!("http://{dead_addr}")), &headers())
        .await
        .expect_err("the port is closed");
    assert!(matches!(refused, ConnectError::Transient(_)));
}

/// The relay may accept the socket and never answer the upgrade: the dial
/// ends as transient, so the supervisor redials instead of waiting forever.
#[tokio::test(start_paused = true)]
async fn a_dial_the_relay_never_answers_ends_as_transient() {
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = silent.local_addr().expect("addr");
    let _open = tokio::spawn(async move {
        let _socket = silent.accept().await;
        std::future::pending::<()>().await;
    });
    let ended = tokio::time::timeout(
        crate::remote::relay::DIAL_TIMEOUT * 2,
        connect_ws(&websocket_url(&format!("http://{addr}")), &headers()),
    )
    .await
    .expect("the dial must end on its own");
    assert!(matches!(ended, Err(ConnectError::Transient(_))));
}

/// One offer body signed by `key` over the vector SDP, fresh at `ts`.
fn signed_offer(key: &HostKey, host_id: &str, ts: i64) -> Value {
    let sdp = "v=0\r\no=- 1 2 IN IP4 127.0.0.1\r\n";
    let message = crate::remote::signaling::offer_message(host_id, ts, sdp);
    let sig = base64::engine::general_purpose::STANDARD.encode(key.sign(message.as_bytes()));
    json!({
        "t": "offer", "device_id": device_id(key.spki_der()),
        "ts": ts, "sdp": sdp, "sig": sig,
    })
}

#[tokio::test]
async fn the_fifth_concurrent_offer_is_answered_busy() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    let host = HostKey::load_or_create(dir.path()).expect("host key");
    let host_id = host.host_id();
    let devices = crate::remote::devices::RemoteDevices::new(db.clone());
    for scalar in 0x22u8..=0x26 {
        devices
            .pair(
                HostKey::from_scalar_bytes(&[scalar; 32])
                    .expect("device key")
                    .spki_der()
                    .to_vec(),
                "browser",
                "octocat",
                "2026-01-01T00:00:00Z",
            )
            .expect("pair a device");
    }
    let mut runtime = RelayRuntime::new(
        host,
        db.clone(),
        "octocat".to_string(),
        crate::remote::pairing::PairingState::new(dir.path()),
        ConnectionRegistry::default(),
    );
    runtime.sessions = Some(test_sessions(&db));
    let (signal, mut inbox) = tokio::sync::mpsc::unbounded_channel();
    let ts = chrono::Utc::now().timestamp();

    // Four verified offers register four peers; no await between them, so the
    // spawned answer builds cannot finish first.
    for index in 0..MAX_DEVICE_PEERS {
        let key = HostKey::from_scalar_bytes(&[0x22u8 + index as u8; 32]).expect("device key");
        let body = signed_offer(&key, &host_id, ts);
        assert_eq!(
            runtime.route(&body, ts, &format!("d:{index}"), &signal),
            None
        );
    }
    assert_eq!(runtime.peers.len(), MAX_DEVICE_PEERS);

    // The fifth verified offer is refused `busy` before its peer is built.
    let fifth = HostKey::from_scalar_bytes(&[0x26; 32]).expect("fifth device key");
    assert_eq!(
        runtime.route(&signed_offer(&fifth, &host_id, ts), ts, "d:5", &signal),
        None
    );
    let (to, refusal) = inbox
        .try_recv()
        .expect("the fifth offer is refused at once");
    assert_eq!(to, "d:5");
    assert_eq!(refusal, json!({"t": "connect_fail", "reason": "busy"}));
}

#[tokio::test]
async fn a_replayed_offer_is_refused_and_keeps_the_live_peer() {
    // The replay registry sits in `start_offer`: the same offer body routed
    // twice refuses the second as `bad_signature`, so a captured offer can
    // never replace the victim's live peer. Without the wiring the second
    // route would re-register the peer and send nothing.
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    let host = HostKey::load_or_create(dir.path()).expect("host key");
    let host_id = host.host_id();
    let key = HostKey::from_scalar_bytes(&[0x22; 32]).expect("device key");
    crate::remote::devices::RemoteDevices::new(db.clone())
        .pair(
            key.spki_der().to_vec(),
            "browser",
            "octocat",
            "2026-01-01T00:00:00Z",
        )
        .expect("pair a device");
    let mut runtime = RelayRuntime::new(
        host,
        db.clone(),
        "octocat".to_string(),
        crate::remote::pairing::PairingState::new(dir.path()),
        ConnectionRegistry::default(),
    );
    runtime.sessions = Some(test_sessions(&db));
    let (signal, mut inbox) = tokio::sync::mpsc::unbounded_channel();
    let ts = chrono::Utc::now().timestamp();

    let body = signed_offer(&key, &host_id, ts);
    assert_eq!(runtime.route(&body, ts, "d:1", &signal), None);
    assert_eq!(runtime.peers.len(), 1);

    // The replay arrives over another connection, as a captured offer would;
    // no await between the routes, so the spawned answer build cannot answer
    // first: the refusal below is the replay's, sent synchronously.
    assert_eq!(runtime.route(&body, ts, "d:9", &signal), None);
    let (to, refusal) = inbox.try_recv().expect("the replay is refused at once");
    assert_eq!(to, "d:9");
    assert_eq!(
        refusal,
        json!({"t": "connect_fail", "reason": "bad_signature"})
    );
    assert!(inbox.is_empty(), "the live peer's route sent nothing");
    assert_eq!(runtime.peers.len(), 1);
}

/// The contract's `ice{candidate}` and `bye` bodies carry no device id: the
/// relay envelope's `from` is the only address, so routing must not need one.
#[tokio::test]
async fn ice_and_bye_are_routed_by_the_relay_connection() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    let mut runtime = RelayRuntime::new(
        HostKey::load_or_create(dir.path()).expect("host key"),
        db,
        "octocat".to_string(),
        crate::remote::pairing::PairingState::new(dir.path()),
        ConnectionRegistry::default(),
    );
    let peers = crate::remote::connection::DevicePeers::default();
    let token = Arc::new(tokio_util::sync::CancellationToken::new());
    let (control, mut inbox) = tokio::sync::mpsc::unbounded_channel();
    assert!(peers.register("bfcba2b742a807bb", "d:7", Arc::clone(&token), control));
    runtime.peers = peers;
    let (signal, _signal_rx) = tokio::sync::mpsc::unbounded_channel();
    let now = chrono::Utc::now().timestamp();

    let ice = json!({
        "t": "ice",
        "candidate": "candidate:1 1 UDP 1694498815 127.0.0.1 5000 typ host",
    });
    assert_eq!(runtime.route(&ice, now, "d:7", &signal), None);
    match inbox.try_recv() {
        Ok(crate::remote::connection::Control::Ice(candidate, _)) => {
            assert!(
                candidate.candidate.contains("candidate:1"),
                "candidate: {}",
                candidate.candidate
            );
        }
        other => panic!("the ice body must reach the peer: {other:?}"),
    }

    // `bye` closes that peer; no device id in the body.
    assert_eq!(
        runtime.route(&json!({"t": "bye"}), now, "d:7", &signal),
        None
    );
    assert!(token.is_cancelled(), "bye must close the peer");
}

/// An object-form `ice` body routes with its mids intact: the browser's V1
/// `RTCIceCandidateInit` reaches the peer as parsed, never as a bare string.
#[tokio::test]
async fn ice_object_form_routes_with_its_mids() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    let mut runtime = RelayRuntime::new(
        HostKey::load_or_create(dir.path()).expect("host key"),
        db,
        "octocat".to_string(),
        crate::remote::pairing::PairingState::new(dir.path()),
        ConnectionRegistry::default(),
    );
    let peers = crate::remote::connection::DevicePeers::default();
    let token = Arc::new(tokio_util::sync::CancellationToken::new());
    let (control, mut inbox) = tokio::sync::mpsc::unbounded_channel();
    assert!(peers.register("bfcba2b742a807bb", "d:7", Arc::clone(&token), control));
    runtime.peers = peers;
    let (signal, _signal_rx) = tokio::sync::mpsc::unbounded_channel();
    let now = chrono::Utc::now().timestamp();

    let ice = json!({
        "t": "ice",
        "candidate": {
            "candidate": "candidate:1 1 UDP 1694498815 203.0.113.7 5000 typ host",
            "sdpMid": "0",
            "sdpMLineIndex": 0,
        },
    });
    assert_eq!(runtime.route(&ice, now, "d:7", &signal), None);
    match inbox.try_recv() {
        Ok(crate::remote::connection::Control::Ice(candidate, _)) => {
            assert_eq!(
                candidate.candidate,
                "candidate:1 1 UDP 1694498815 203.0.113.7 5000 typ host"
            );
            assert_eq!(candidate.sdp_mid.as_deref(), Some("0"));
            assert_eq!(candidate.sdp_mline_index, Some(0));
        }
        other => panic!("the ice body must reach the peer: {other:?}"),
    }
    assert!(!token.is_cancelled(), "ice must not close the peer");
}

/// Bodies without a usable candidate (V4 missing, V5 null) are ignored at
/// the relay: nothing routes, the peer stays up, and nothing panics. A
/// browser sends V5 as end-of-candidates, so this path runs on every call.
#[tokio::test]
async fn ice_without_a_candidate_is_ignored_and_keeps_the_peer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    let mut runtime = RelayRuntime::new(
        HostKey::load_or_create(dir.path()).expect("host key"),
        db,
        "octocat".to_string(),
        crate::remote::pairing::PairingState::new(dir.path()),
        ConnectionRegistry::default(),
    );
    let peers = crate::remote::connection::DevicePeers::default();
    let token = Arc::new(tokio_util::sync::CancellationToken::new());
    let (control, mut inbox) = tokio::sync::mpsc::unbounded_channel();
    assert!(peers.register("bfcba2b742a807bb", "d:7", Arc::clone(&token), control));
    runtime.peers = peers;
    let (signal, _signal_rx) = tokio::sync::mpsc::unbounded_channel();
    let now = chrono::Utc::now().timestamp();

    for body in [
        json!({"t": "ice"}),
        json!({"t": "ice", "candidate": serde_json::Value::Null}),
    ] {
        assert_eq!(runtime.route(&body, now, "d:7", &signal), None);
    }
    assert!(inbox.try_recv().is_err(), "nothing must route to the peer");
    assert!(
        !token.is_cancelled(),
        "an empty ice must not close the peer"
    );
}

/// A `bye` body `device_id` is never honored: only the sender's own peer
/// closes, so one paired device cannot knock another one off.
#[test]
fn bye_naming_another_device_does_not_close_it() {
    let peers = crate::remote::connection::DevicePeers::default();
    let token_a = Arc::new(tokio_util::sync::CancellationToken::new());
    let (control_a, _rx_a) = tokio::sync::mpsc::unbounded_channel();
    assert!(peers.register("device-a", "d:a", Arc::clone(&token_a), control_a));
    let token_b = Arc::new(tokio_util::sync::CancellationToken::new());
    let (control_b, _rx_b) = tokio::sync::mpsc::unbounded_channel();
    assert!(peers.register("device-b", "d:b", Arc::clone(&token_b), control_b));

    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    let mut runtime = RelayRuntime::new(
        HostKey::load_or_create(dir.path()).expect("host key"),
        db,
        "octocat".to_string(),
        crate::remote::pairing::PairingState::new(dir.path()),
        ConnectionRegistry::default(),
    );
    runtime.peers = peers;
    let (signal, _signal_rx) = tokio::sync::mpsc::unbounded_channel();
    let now = chrono::Utc::now().timestamp();

    // From b's connection, naming a: only b closes.
    assert_eq!(
        runtime.route(
            &json!({"t": "bye", "device_id": "device-a"}),
            now,
            "d:b",
            &signal
        ),
        None
    );
    assert!(!token_a.is_cancelled(), "a's peer must survive b's bye");
    assert!(token_b.is_cancelled(), "bye closes the sender's own peer");
}

/// A verified offer over the real signaling path gets a signed answer and
/// refreshes `last_seen`: the offer half of FR2/FR4 through `route`, with a
/// live SDP (the vector stub is not an SDP any peer could parse) signed with
/// the contract's string `ts`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_verified_offer_gets_a_signed_answer_and_updates_last_seen() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    let host = HostKey::load_or_create(dir.path()).expect("host key");
    let host_id = host.host_id();
    let host_spki = host.spki_der().to_vec();
    let devices = crate::remote::devices::RemoteDevices::new(db.clone());
    let device_key = HostKey::from_scalar_bytes(&[0x22; 32]).expect("device key");
    let id = device_id(device_key.spki_der());
    devices
        .pair(
            device_key.spki_der().to_vec(),
            "browser",
            "octocat",
            "2026-01-01T00:00:00Z",
        )
        .expect("pair the device");
    assert!(
        devices
            .get(&id)
            .expect("get")
            .expect("row")
            .last_seen
            .is_none(),
        "unseen before the offer"
    );

    let mut runtime = RelayRuntime::new(
        host,
        db.clone(),
        "octocat".to_string(),
        crate::remote::pairing::PairingState::new(dir.path()),
        ConnectionRegistry::default(),
    );
    runtime.sessions = Some(test_sessions(&db));
    // `relay_url` stays empty: the `/turn` fetch fails and the peer falls
    // back to the compiled STUN server; host candidates alone carry loopback.
    let (signal, mut inbox) = tokio::sync::mpsc::unbounded_channel();

    let (offer_sdp, device) = crate::remote::peer::device_side::DeviceSide::offer()
        .await
        .expect("the device offer");
    let ts = chrono::Utc::now().timestamp();
    let message = format!("canopy-remote/v1/offer\n{host_id}\n{ts}\n{offer_sdp}");
    let sig = base64::engine::general_purpose::STANDARD.encode(device_key.sign(message.as_bytes()));
    let body = json!({
        "t": "offer", "device_id": id,
        "ts": ts.to_string(), "sdp": offer_sdp, "sig": sig,
    });
    assert_eq!(runtime.route(&body, ts, "d:9", &signal), None);

    let (to, answer) = tokio::time::timeout(Duration::from_secs(20), inbox.recv())
        .await
        .expect("the answer arrives in time")
        .expect("the answer");
    assert_eq!(to, "d:9");
    assert_eq!(answer["t"], "answer");
    let answer_sdp = answer["sdp"].as_str().expect("answer sdp");
    let answer_sig: Vec<u8> = base64::engine::general_purpose::STANDARD
        .decode(answer["sig"].as_str().expect("answer sig"))
        .expect("sig base64");
    assert_eq!(answer_sig.len(), 64, "P1363, not DER");
    let expected = crate::remote::signaling::answer_message(&id, &sig, answer_sdp);
    assert!(
        crate::remote::hostkey::verify_p1363(&host_spki, expected.as_bytes(), &answer_sig),
        "the answer must verify with the host key"
    );

    assert!(
        devices
            .get(&id)
            .expect("get")
            .expect("row")
            .last_seen
            .is_some(),
        "success refreshes last_seen"
    );

    runtime.peers.close(&id);
    drop(device);
}

#[tokio::test]
async fn supervise_reports_off_while_signed_out_or_disabled() {
    use crate::remote::live::{RelayPhase, RemoteLive};

    // Signed out: no identity stored, remote off by default.
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    let live = Arc::new(RemoteLive::new());
    live.set_phase(RelayPhase::Connecting);
    let running = tokio::spawn(supervise(
        dir.path().to_path_buf(),
        db.clone(),
        test_sessions(&db),
        Arc::clone(&live),
        ConnectionRegistry::default(),
    ));
    tokio::time::sleep(Duration::from_millis(300)).await;
    running.abort();
    assert_eq!(live.phase(), RelayPhase::Off);

    // Signed in but disabled: still off, and the supervisor serves the
    // live state's own peers.
    let dir = tempfile::tempdir().expect("tempdir");
    crate::remote::auth::save_identity(
        dir.path(),
        &crate::remote::auth::GitHubIdentity {
            token: "[REDACTED]".to_string(),
            login: "octocat".to_string(),
            id: 1,
        },
    )
    .expect("identity");
    let live = Arc::new(RemoteLive::new());
    live.set_phase(RelayPhase::Connecting);
    let running = tokio::spawn(supervise(
        dir.path().to_path_buf(),
        db.clone(),
        test_sessions(&db),
        Arc::clone(&live),
        ConnectionRegistry::default(),
    ));
    tokio::time::sleep(Duration::from_millis(300)).await;
    running.abort();
    assert_eq!(live.phase(), RelayPhase::Off);
    assert!(live.peers().is_empty());
}

#[test]
fn phase_mappings_are_pure_and_total() {
    use crate::remote::live::RelayPhase;

    assert_eq!(wait_phase(&Wait::SignedOut), RelayPhase::Off);
    assert_eq!(wait_phase(&Wait::Disabled), RelayPhase::Off);
    assert_eq!(wait_phase(&Wait::Rejected), RelayPhase::TokenRejected);
    assert_eq!(wait_phase(&Wait::LabelRejected), RelayPhase::RelayRejected);
    assert_eq!(after_phase(&After::Served), RelayPhase::Connected);
    assert_eq!(
        after_phase(&After::Rejected("t".to_string())),
        RelayPhase::TokenRejected
    );
    assert_eq!(
        after_phase(&After::RejectedLabel("l".to_string())),
        RelayPhase::RelayRejected
    );
    assert_eq!(
        after_phase(&After::Retry(Duration::from_secs(1))),
        RelayPhase::Connecting
    );
}

#[tokio::test]
async fn a_held_open_socket_reports_connected_while_it_serves() {
    use crate::remote::live::{RelayPhase, RemoteLive};

    // A relay that accepts the upgrade and holds the socket open: the
    // phase must read `connected` for as long as the socket serves, not
    // only in the pause after it closes.
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    let mut config = CanopyConfig::default();
    config.remote.enabled = true;
    let app = Router::new().route("/ws/host", get(hold_open_upgrade));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    config.remote.relay_url = format!("http://{addr}");
    config.save_for_tests(dir.path()).expect("config");
    crate::remote::auth::save_identity(
        dir.path(),
        &crate::remote::auth::GitHubIdentity {
            token: "gho_live".to_string(),
            login: "octocat".to_string(),
            id: 1,
        },
    )
    .expect("identity");
    let live = Arc::new(RemoteLive::new());
    let running = tokio::spawn(supervise(
        dir.path().to_path_buf(),
        db.clone(),
        test_sessions(&db),
        Arc::clone(&live),
        ConnectionRegistry::default(),
    ));
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(
        live.phase(),
        RelayPhase::Connected,
        "the panel must read connected while the socket is actually serving"
    );
    running.abort();
}

/// Poll `check` every 100 ms until it holds, panicking with `what` once
/// `within` has passed.
async fn wait_until(within: Duration, what: &str, mut check: impl FnMut() -> bool) {
    let until = tokio::time::Instant::now() + within;
    while !check() {
        assert!(
            tokio::time::Instant::now() < until,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// One `daemon_state` value as text, empty when absent.
fn state(db: &Database, key: &str) -> String {
    crate::application::ports::StateRepository::get_state(db, key)
        .expect("state")
        .unwrap_or_default()
}

/// A relay that counts connections and then goes silent: no reads, no Pongs,
/// no Close — the shape of a dead link the host must notice by itself.
#[derive(Clone)]
struct SilentCountingRelay {
    connections: Arc<AtomicUsize>,
}

async fn silent_counting_upgrade(
    State(state): State<SilentCountingRelay>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket: WebSocket| async move {
        state.connections.fetch_add(1, Ordering::SeqCst);
        let _held = socket;
        tokio::time::sleep(Duration::from_secs(300)).await;
    })
}

/// The FR3 kill-the-socket test: the relay accepts, then drops every packet
/// (never reads, never Pongs). The host must notice inside a minute, redial,
/// clear the drop and leave the reconnect instant on `remote status`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_killed_relay_socket_reconnects_within_the_minute_and_status_shows_it() {
    use crate::remote::live::RemoteLive;

    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    let counter = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route("/ws/host", get(silent_counting_upgrade))
        .with_state(SilentCountingRelay {
            connections: Arc::clone(&counter),
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let mut config = CanopyConfig::default();
    config.remote.enabled = true;
    config.remote.relay_url = format!("http://{addr}");
    config.save_for_tests(dir.path()).expect("config");
    crate::remote::auth::save_identity(
        dir.path(),
        &crate::remote::auth::GitHubIdentity {
            token: "gho_killed".to_string(),
            login: "octocat".to_string(),
            id: 1,
        },
    )
    .expect("identity");
    let live = Arc::new(RemoteLive::new());
    let running = tokio::spawn(supervise(
        dir.path().to_path_buf(),
        db.clone(),
        test_sessions(&db),
        Arc::clone(&live),
        ConnectionRegistry::default(),
    ));

    wait_until(Duration::from_secs(10), "the first connection", || {
        counter.load(Ordering::SeqCst) >= 1
    })
    .await;

    // The first dial already records a reconnect instant; clear it so the
    // wait below proves the *reconnect* records, not the first dial.
    crate::application::ports::StateRepository::set_state(&db, REMOTE_RECONNECT_KEY, "")
        .expect("clear the first reconnect instant");

    // The relay is silent from here on: only the host's own Ping + idle
    // timeout can bring the socket back, and the whole cycle must fit in a
    // minute.
    wait_until(
        Duration::from_secs(60),
        "a reconnect within the minute",
        || counter.load(Ordering::SeqCst) >= 2,
    )
    .await;
    wait_until(Duration::from_secs(5), "the recorded reconnect", || {
        !state(&db, REMOTE_RECONNECT_KEY).is_empty()
    })
    .await;
    wait_until(Duration::from_secs(5), "the cleared drop error", || {
        state(&db, REMOTE_ERROR_KEY).is_empty()
    })
    .await;
    running.abort();

    let error = state(&db, REMOTE_ERROR_KEY);
    assert!(
        error.is_empty(),
        "a successful reconnect clears the dead-socket drop, got {error:?}"
    );
    let reconnect = state(&db, REMOTE_RECONNECT_KEY);
    assert!(
        !reconnect.is_empty(),
        "status must surface the reconnect instant"
    );
}

/// A relay that counts connections and holds each one open, answering
/// nothing beyond the WebSocket handshake.
#[derive(Clone)]
struct CountingHoldOpen {
    connections: Arc<AtomicUsize>,
}

async fn counting_hold_open_upgrade(
    State(state): State<CountingHoldOpen>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    ws.on_upgrade(move |mut socket: WebSocket| async move {
        state.connections.fetch_add(1, Ordering::SeqCst);
        while socket.recv().await.is_some() {}
    })
}

/// `canopy remote off` stays quiet: the served socket ends on its next tick,
/// the supervisor reports `off`, and no reconnect storm follows.
#[tokio::test]
async fn disabled_stays_quiet_without_a_reconnect_storm() {
    use crate::remote::live::{RelayPhase, RemoteLive};

    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    let counter = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route("/ws/host", get(counting_hold_open_upgrade))
        .with_state(CountingHoldOpen {
            connections: Arc::clone(&counter),
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let mut config = CanopyConfig::default();
    config.remote.enabled = true;
    config.remote.relay_url = format!("http://{addr}");
    config.save_for_tests(dir.path()).expect("config");
    crate::remote::auth::save_identity(
        dir.path(),
        &crate::remote::auth::GitHubIdentity {
            token: "gho_quiet".to_string(),
            login: "octocat".to_string(),
            id: 1,
        },
    )
    .expect("identity");
    let live = Arc::new(RemoteLive::new());
    let running = tokio::spawn(supervise(
        dir.path().to_path_buf(),
        db.clone(),
        test_sessions(&db),
        Arc::clone(&live),
        ConnectionRegistry::default(),
    ));
    wait_until(Duration::from_secs(10), "the first connection", || {
        counter.load(Ordering::SeqCst) >= 1
    })
    .await;

    // `canopy remote off` while the socket serves: the serve loop returns on
    // its next tick and the supervisor waits instead of dialling again.
    config.remote.enabled = false;
    config.save_for_tests(dir.path()).expect("config off");
    tokio::time::sleep(Duration::from_secs(4)).await;
    running.abort();

    assert_eq!(
        counter.load(Ordering::SeqCst),
        1,
        "a disabled remote must not redial"
    );
    assert_eq!(
        live.phase(),
        RelayPhase::Off,
        "a disabled remote reports off, never a reconnect loop"
    );
}

#[test]
fn handshake_header_percent_encodes_a_non_ascii_label() {
    let mut head = headers();
    head.label = "caf\u{e9}-\u{df}".to_string();
    let request = request_for("ws://127.0.0.1:9/ws/host", &head).expect("request");
    let sent = request.headers()["X-Canopy-Host-Label"]
        .to_str()
        .expect("the encoded label is ASCII")
        .to_string();
    assert_eq!(sent, "caf%C3%A9-%C3%9F");
}

#[test]
fn an_overlong_label_arrives_truncated_to_64_characters() {
    let mut config = CanopyConfig::default();
    config.remote.host_label = "a".repeat(100);
    assert_eq!(host_label(&config), "a".repeat(64));

    // Truncation counts characters, not bytes: 100 two-byte letters still
    // leave 64 letters.
    config.remote.host_label = "\u{e9}".repeat(100);
    let truncated = host_label(&config);
    assert_eq!(truncated.chars().count(), 64);
    assert_eq!(truncated, "\u{e9}".repeat(64));

    // The header then carries the truncated label encoded.
    let mut head = headers();
    head.label = truncated;
    let request = request_for("ws://127.0.0.1:9/ws/host", &head).expect("request");
    let sent = request.headers()["X-Canopy-Host-Label"]
        .to_str()
        .expect("the encoded label is ASCII")
        .to_string();
    assert_eq!(sent, "%C3%A9".repeat(64));
}

#[tokio::test]
async fn http_400_records_the_reason_without_reconnecting() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    let mut config = CanopyConfig::default();
    config.remote.enabled = true;
    let counter = Arc::new(AtomicUsize::new(0));
    let requests = Arc::clone(&counter);
    let app = Router::new().fallback(move || {
        let counter = Arc::clone(&requests);
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            (
                axum::http::StatusCode::BAD_REQUEST,
                "bad_label: label is not header-safe",
            )
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    config.remote.relay_url = format!("http://{addr}");
    config.save_for_tests(dir.path()).expect("config");
    crate::remote::auth::save_identity(
        dir.path(),
        &crate::remote::auth::GitHubIdentity {
            token: "[REDACTED]".to_string(),
            login: "octocat".to_string(),
            id: 1,
        },
    )
    .expect("identity");
    let live = Arc::new(crate::remote::live::RemoteLive::new());
    let running = tokio::spawn(supervise(
        dir.path().to_path_buf(),
        db.clone(),
        test_sessions(&db),
        Arc::clone(&live),
        ConnectionRegistry::default(),
    ));
    // Longer than the slowest first backoff (1200 ms): a 400 misclassified
    // as transient would have retried by now.
    tokio::time::sleep(Duration::from_millis(2500)).await;
    running.abort();
    assert_eq!(counter.load(Ordering::SeqCst), 1, "must not retry a 400");
    assert_eq!(
        live.phase(),
        crate::remote::live::RelayPhase::RelayRejected,
        "a 400 parks the label as rejected, never retried"
    );
    let recorded = state(&db, REMOTE_ERROR_KEY);
    assert!(
        recorded.starts_with("relay rejected the handshake: HTTP 400"),
        "status must surface the 400 with its code, got {recorded:?}"
    );
    assert!(
        recorded.contains("bad_label"),
        "status must surface the 400 reason, got {recorded:?}"
    );
}

/// What the mock `CONNECT` proxy saw: the request head plus the flag.
struct MockProxy {
    addr: std::net::SocketAddr,
    observed: Arc<AtomicBool>,
    head: Arc<Mutex<String>>,
}

/// A minimal HTTP `CONNECT` proxy in front of `target`: it records the
/// `CONNECT` head, answers 200, then splices the tunnel. Assertions stay in
/// the test body: a panic here would only surface as a closed socket.
async fn start_mock_proxy(target: std::net::SocketAddr) -> MockProxy {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind proxy");
    let addr = listener.local_addr().expect("proxy addr");
    let observed = Arc::new(AtomicBool::new(false));
    let head = Arc::new(Mutex::new(String::new()));
    let seen = Arc::clone(&observed);
    let text = Arc::clone(&head);
    tokio::spawn(async move {
        let Ok((mut client, _)) = listener.accept().await else {
            return;
        };
        let mut raw = Vec::new();
        let mut chunk = [0u8; 512];
        loop {
            let Ok(size) = client.read(&mut chunk).await else {
                return;
            };
            if size == 0 {
                return;
            }
            raw.extend_from_slice(&chunk[..size]);
            if raw.windows(4).any(|word| word == b"\r\n\r\n") {
                break;
            }
        }
        *text.lock().await = String::from_utf8_lossy(&raw).to_string();
        let Ok(mut upstream) = tokio::net::TcpStream::connect(target).await else {
            return;
        };
        if client
            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .await
            .is_err()
        {
            return;
        }
        seen.store(true, Ordering::SeqCst);
        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    });
    MockProxy {
        addr,
        observed,
        head,
    }
}

#[tokio::test]
async fn proxied_connect_tunnels_and_auths() {
    let (relay_url, _reply) = start_pairing_relay(json!({"t": "noop"})).await;
    let target: std::net::SocketAddr = relay_url
        .strip_prefix("http://")
        .expect("relay addr")
        .parse()
        .expect("relay socket addr");
    let tunnel = start_mock_proxy(target).await;
    let via = format!("http://user:pass@{}", tunnel.addr);
    let socket = connect_ws_with_proxy(&websocket_url(&relay_url), &headers(), Some(&via))
        .await
        .expect("proxied connect");
    drop(socket);
    assert!(
        tunnel.observed.load(Ordering::SeqCst),
        "the proxy must see a CONNECT it answers 200"
    );
    let head = tunnel.head.lock().await.clone();
    let connect = head.lines().next().unwrap_or_default().to_string();
    assert!(
        connect.starts_with("CONNECT "),
        "the proxy must see a CONNECT request, got {connect:?}"
    );
    assert!(
        connect.contains(&target.to_string()),
        "the CONNECT must name the relay {target}, got {connect:?}"
    );
    assert!(
        head.contains("Proxy-Authorization: Basic dXNlcjpwYXNz"),
        "the proxy must see the userinfo auth, got {head:?}"
    );
}

#[tokio::test]
async fn direct_connect_without_proxy_unchanged() {
    let (relay_url, _reply) = start_pairing_relay(json!({"t": "noop"})).await;
    let socket = connect_ws_with_proxy(&websocket_url(&relay_url), &headers(), None)
        .await
        .expect("direct connect");
    drop(socket);
}

#[test]
fn proxy_url_precedence() {
    use std::collections::HashMap;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect();
        move |key: &str| map.get(key).cloned()
    }

    let dest = "wss://relay.example.com/ws/host";
    let env = lookup(&[
        ("HTTPS_PROXY", "http://https-proxy:8080"),
        ("https_proxy", "http://lower-proxy:8080"),
        ("ALL_PROXY", "http://all-proxy:8080"),
    ]);
    assert_eq!(
        crate::remote::proxy::proxy_url_for(dest, &env),
        Some("http://https-proxy:8080".to_string()),
        "uppercase scheme proxy wins over lowercase and ALL_PROXY"
    );
    let env = lookup(&[("HTTPS_PROXY", ""), ("ALL_PROXY", "http://all-proxy:8080")]);
    assert_eq!(
        crate::remote::proxy::proxy_url_for(dest, &env),
        Some("http://all-proxy:8080".to_string()),
        "empty counts as unset"
    );
    let env = lookup(&[("https_proxy", "http://lower-proxy:8080")]);
    assert_eq!(
        crate::remote::proxy::proxy_url_for(dest, &env),
        Some("http://lower-proxy:8080".to_string()),
        "lowercase scheme proxy is used when uppercase is unset"
    );
}

#[test]
fn stored_invalid_relay_url_blocks_connect_and_records_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    let mut config = CanopyConfig::default();
    config.remote.enabled = true;
    config.remote.relay_url = "http://evil.example".to_string();
    config.save_for_tests(dir.path()).expect("config");
    crate::remote::auth::save_identity(
        dir.path(),
        &crate::remote::auth::GitHubIdentity {
            token: "gho_test".to_string(),
            login: "octocat".to_string(),
            id: 1,
        },
    )
    .expect("identity");
    let live = crate::remote::live::RemoteLive::new();
    let next = next_action(&Decision {
        data_dir: dir.path(),
        db: &db,
        rejected: None,
        rejected_label: None,
        connections: &ConnectionRegistry::default(),
        sessions: &test_sessions(&db),
        peers: live.peers(),
        now: std::time::Instant::now(),
    });
    assert!(matches!(next, Next::Wait(Wait::InvalidRelayUrl)));
    let recorded = crate::application::ports::StateRepository::get_state(&db, REMOTE_ERROR_KEY)
        .expect("state")
        .unwrap_or_default();
    assert_eq!(
        recorded,
        "remote.relay_url must use https; plain http is allowed only for localhost"
    );
    assert_eq!(
        websocket_url("http://localhost:8787"),
        "ws://localhost:8787/ws/host"
    );
    assert_eq!(websocket_url("ws://127.0.0.1"), "ws://127.0.0.1/ws/host");
    assert_eq!(
        websocket_url("wss://relay.example.com/"),
        "wss://relay.example.com/ws/host"
    );
}

/// One dropped socket through `serve_dropped`; returns the redial delay.
fn drop_delay(db: &Database, served: Duration, attempt: &mut u32) -> Duration {
    let err = anyhow::anyhow!("dropped");
    match serve_dropped(db, &err, served, attempt) {
        After::Retry(delay) => delay,
        _ => panic!("a dropped socket must retry"),
    }
}

#[test]
fn healthy_drop_resets_attempt_and_redials_from_floor() {
    let db = test_db();
    let mut attempt = 4;
    let delay = drop_delay(&db, Duration::from_secs(11), &mut attempt);
    assert_eq!(attempt, 0);
    assert!(
        (Duration::from_millis(800)..=Duration::from_millis(1200)).contains(&delay),
        "delay was {delay:?}"
    );
}

#[test]
fn repeated_healthy_drops_never_back_off() {
    let db = test_db();
    let mut attempt = 0;
    for _ in 0..20 {
        let delay = drop_delay(&db, Duration::from_secs(11), &mut attempt);
        assert!(delay <= Duration::from_millis(1200), "delay was {delay:?}");
        attempt += 1;
    }
}

#[test]
fn instant_drops_back_off_to_the_cap() {
    let db = test_db();
    let mut attempt = 0;
    let mut delays = Vec::new();
    for _ in 0..20 {
        delays.push(drop_delay(&db, Duration::ZERO, &mut attempt));
        attempt += 1;
    }
    // The seventh drop is the first to see the capped 60 s base, ±20%.
    assert!(
        (Duration::from_secs(48)..=Duration::from_secs(72)).contains(&delays[6]),
        "seventh delay was {:?}",
        delays[6]
    );
    assert!(
        delays.iter().all(|d| *d <= Duration::from_secs(72)),
        "delays were {delays:?}"
    );
}

#[test]
fn drop_at_the_threshold_counts_as_healthy() {
    let db = test_db();
    let mut attempt = 3;
    drop_delay(&db, HEALTHY_SERVE, &mut attempt);
    assert_eq!(attempt, 0);

    let mut attempt = 3;
    drop_delay(&db, Duration::from_millis(4900), &mut attempt);
    assert_eq!(attempt, 3);
}
