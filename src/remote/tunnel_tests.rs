//! Tunnel tests: allow rules, header rewrite, chunking, backpressure,
//! timeout, guest refusal, teardown, and a stub-server integration run.
//!
//! Pure checks call the rule helpers directly; bridge checks drive
//! `handle_text` like the owner-gate tests; the integration run pumps real
//! loopback HTTP through a stub TCP server.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::bridge::RemoteBridge;
use super::tunnel::{
    allow_req, is_allowed_method, loopback_listening, path_without_query, should_pause, timed_out,
    TunnelTable, BACKPRESSURE_BYTES, BODY_CHUNK_BYTES, MAX_BODY_BYTES, NO_BYTE_TIMEOUT,
};
use super::tunnel_http::{
    build_upstream_head, chunk_ranges, filter_response_headers, parse_response_head,
    pump_to_channel, PumpError,
};
use crate::db::Database;
use crate::remote::trust::Grant;
use crate::sessions::outbound::{channel, ConnRx};
use crate::sessions::protocol::parse_client_frame;
use crate::sessions::ws::{OutTx, SessionsState};

fn test_state() -> Arc<SessionsState> {
    let dir = tempfile::tempdir().expect("tempdir");
    // The hub holds its database handle past this call, so the temp dir is
    // held in thread-local storage until the test thread exits.
    let db = Arc::new(Database::new(&dir.path().join("test.db")).expect("test database"));
    let hub =
        crate::sessions::SessionHub::with_broadcast_capacity(db, "test-host".to_string(), 256);
    crate::test_support::hold(dir);
    SessionsState::for_test(hub, "token".to_string())
}

fn owner_bridge() -> (RemoteBridge, OutTx, ConnRx) {
    let (out, rx) = channel();
    let state = test_state();
    let mut bridge = RemoteBridge::with_grant(Arc::clone(&state), Grant::All { write: true }, true);
    bridge.set_owner(true);
    (bridge, out, rx)
}

fn guest_bridge() -> (RemoteBridge, OutTx, ConnRx) {
    let (out, rx) = channel();
    let state = test_state();
    let bridge = RemoteBridge::with_grant(Arc::clone(&state), Grant::All { write: true }, true);
    (bridge, out, rx)
}

async fn ask(bridge: &mut RemoteBridge, out: &OutTx, rx: &mut ConnRx, frame: &Value) -> Value {
    bridge.handle_text(&frame.to_string(), out).await;
    let reply = tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("an answer arrives")
        .expect("the channel stays open");
    serde_json::from_str(&reply).expect("frames are JSON")
}

async fn recv_frame(rx: &mut ConnRx) -> Value {
    let reply = tokio::time::timeout(Duration::from_secs(15), rx.recv())
        .await
        .expect("a frame arrives")
        .expect("the channel stays open");
    serde_json::from_str(&reply).expect("frames are JSON")
}

fn bind_loopback() -> (std::net::TcpListener, u16) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("local addr").port();
    (listener, port)
}

// ── Allow rules ──────────────────────────────────────────────────────────

/// The CLI forward table is process-wide: tests that touch it take turns.
fn lock_host_forwards() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[test]
fn port_below_1024_is_invalid() {
    let table = TunnelTable::new();
    for port in [0, 1, 80, 443, 1023] {
        assert!(table.check_open_rules(port).is_err(), "port {port}");
    }
    assert!(table.check_open_rules(1024).is_ok());
}

#[test]
fn fifth_forward_is_refused() {
    let mut table = TunnelTable::new();
    let now = Instant::now();
    for port in [8001, 8002, 8003, 8004] {
        table.check_open_rules(port).expect("room");
        table.insert(port, now);
    }
    assert_eq!(table.ports_sorted().len(), 4);
    assert_eq!(table.check_open_rules(8005).unwrap_err().code(), "too_many");
    assert!(table.check_open_rules(8001).is_ok(), "re-open fits");
}

#[test]
fn forward_lifetime_starts_at_open_and_ends_idle() {
    use super::tunnel::IDLE_TIMEOUT;

    let mut table = TunnelTable::new();
    let opened = Instant::now();
    table.insert(8001, opened);
    // A request just before the deadline keeps the forward listed.
    table.note_request(8001, opened + Duration::from_secs(60));
    assert!(table
        .reap_idle(opened + IDLE_TIMEOUT - Duration::from_secs(1))
        .is_empty());
    // Fifteen silent minutes later the forward drops exactly once.
    assert_eq!(
        table.reap_idle(opened + Duration::from_secs(60) + IDLE_TIMEOUT),
        vec![8001]
    );
    assert!(table.ports_sorted().is_empty());
}

#[test]
fn pump_errors_name_their_wire_code() {
    assert_eq!(PumpError::Unreachable.code(), "unreachable");
    assert_eq!(PumpError::Timeout.code(), "timeout");
    assert_eq!(PumpError::BadResponse.code(), "bad_response");
}

#[test]
fn unknown_port_is_not_forwarded() {
    let table = TunnelTable::new();
    assert_eq!(
        allow_req(&table, 8001, "GET", 0, 0).unwrap_err().code(),
        "not_forwarded"
    );
}

#[test]
fn only_get_head_post_travel() {
    assert!(is_allowed_method("GET"));
    assert!(is_allowed_method("HEAD"));
    assert!(is_allowed_method("POST"));
    for method in ["PUT", "DELETE", "PATCH", "OPTIONS", "get", ""] {
        assert!(!is_allowed_method(method), "{method}");
    }
    let mut table = TunnelTable::new();
    table.insert(8001, Instant::now());
    assert_eq!(
        allow_req(&table, 8001, "DELETE", 0, 0).unwrap_err().code(),
        "bad_method"
    );
}

#[test]
fn body_cap_is_64kib() {
    let mut table = TunnelTable::new();
    table.insert(8001, Instant::now());
    assert!(allow_req(&table, 8001, "POST", MAX_BODY_BYTES, 0).is_ok());
    assert_eq!(
        allow_req(&table, 8001, "POST", MAX_BODY_BYTES + 1, 0)
            .unwrap_err()
            .code(),
        "too_large"
    );
}

#[test]
fn seventh_request_per_port_is_busy() {
    let mut table = TunnelTable::new();
    table.insert(8001, Instant::now());
    assert!(allow_req(&table, 8001, "GET", 0, 5).is_ok());
    assert_eq!(
        allow_req(&table, 8001, "GET", 0, 6).unwrap_err().code(),
        "busy"
    );
}

#[test]
fn loopback_probe_sees_a_bound_port() {
    let (listener, port) = bind_loopback();
    assert!(loopback_listening(port));
    drop(listener);
    assert!(!loopback_listening(port), "closed port answers unreachable");
}

#[test]
fn absolute_url_path_is_rejected() {
    let frame = json!({
        "t": "http_req", "id": "r1", "port": 8001,
        "method": "GET", "path": "http://evil.example/",
    });
    assert!(parse_client_frame(&frame.to_string()).is_err());
}

// ── Header rewrite ───────────────────────────────────────────────────────

fn headers(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

#[test]
fn host_overridden_and_secrets_dropped() {
    let head = build_upstream_head(
        "GET",
        "/preview",
        8001,
        &headers(&[
            ("Host", "evil.example"),
            ("Cookie", "session=abc"),
            ("Authorization", "Bearer xyz"),
            ("Range", "bytes=2-3"),
            ("X-Custom", "kept"),
        ]),
        0,
    );
    let head = String::from_utf8(head).expect("head is text");
    assert!(head.contains("Host: 127.0.0.1:8001\r\n"), "{head}");
    assert!(!head.to_ascii_lowercase().contains("cookie"), "{head}");
    assert!(
        !head.to_ascii_lowercase().contains("authorization"),
        "{head}"
    );
    assert!(head.contains("Range: bytes=2-3\r\n"), "{head}");
    assert!(head.contains("X-Custom: kept\r\n"), "{head}");
}

#[test]
fn origin_rewritten_only_when_present() {
    let with = build_upstream_head(
        "GET",
        "/",
        8001,
        &headers(&[("Origin", "https://phone.example")]),
        0,
    );
    let with = String::from_utf8(with).expect("head is text");
    assert!(with.contains("Origin: http://127.0.0.1:8001\r\n"), "{with}");
    let without = build_upstream_head("GET", "/", 8001, &headers(&[]), 0);
    let without = String::from_utf8(without).expect("head is text");
    assert!(!without.contains("Origin:"), "{without}");
}

#[test]
fn response_allowlist_and_location() {
    let port = 8001;
    let kept = filter_response_headers(
        vec![
            ("Content-Type".to_string(), "text/html".to_string()),
            ("Content-Range".to_string(), "bytes 2-3/8".to_string()),
            ("Accept-Ranges".to_string(), "bytes".to_string()),
            ("ETag".to_string(), "\"v1\"".to_string()),
            (
                "Location".to_string(),
                "http://127.0.0.1:8001/next".to_string(),
            ),
            ("X-Facet-Token".to_string(), "secret".to_string()),
            ("Set-Cookie".to_string(), "a=b".to_string()),
        ],
        port,
    );
    let names: Vec<String> = kept.iter().map(|(name, _)| name.clone()).collect();
    for wanted in [
        "Content-Type",
        "Content-Range",
        "Accept-Ranges",
        "ETag",
        "Location",
    ] {
        assert!(names.contains(&wanted.to_string()), "{names:?}");
    }
    for dropped in ["X-Facet-Token", "Set-Cookie"] {
        assert!(!names.contains(&dropped.to_string()), "{names:?}");
    }
    let location = kept
        .iter()
        .find(|(name, _)| name == "Location")
        .expect("location");
    assert_eq!(location.1, "/next");
    let external = filter_response_headers(
        vec![("Location".to_string(), "https://evil.example/".to_string())],
        port,
    );
    assert!(external.is_empty(), "{external:?}");
    let relative =
        filter_response_headers(vec![("Location".to_string(), "/login".to_string())], port);
    assert_eq!(relative.len(), 1);
    assert_eq!(relative[0].1, "/login");
}

#[test]
fn journal_path_never_carries_the_query() {
    assert_eq!(
        path_without_query("/review.json?token=secret"),
        "/review.json"
    );
    assert_eq!(path_without_query("/a/b?x=1#frag"), "/a/b");
    assert_eq!(path_without_query("/plain"), "/plain");
}

// ── Chunking, backpressure, timeout ──────────────────────────────────────

#[test]
fn one_mebibyte_splits_into_12kib_pieces() {
    let total = 1024 * 1024;
    let ranges = chunk_ranges(total);
    assert!(ranges.len() > 80, "1 MiB must stream in many pieces");
    let mut covered = 0;
    for (offset, len) in &ranges {
        assert!(*offset == covered, "pieces tile the body exactly once");
        assert!(*len <= BODY_CHUNK_BYTES, "no piece exceeds the frame limit");
        covered += len;
    }
    assert_eq!(covered, total);
    assert_eq!(ranges.len(), total.max(1).div_ceil(BODY_CHUNK_BYTES));
}

/// A 1 MiB `Content-Length` body streams in 12 KiB pieces without ever
/// holding it whole: the stub sends half, pauses, then sends the rest, and
/// the pump must already have emitted body frames during the pause. A pump
/// that buffered the whole body would emit nothing until the end.
#[tokio::test]
async fn one_mebibyte_streams_without_holding_whole() {
    use tokio::io::AsyncWriteExt;

    const TOTAL: usize = 1024 * 1024;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("port").port();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            match socket.read(&mut byte).await {
                Ok(0) | Err(_) => return,
                Ok(_) => {
                    buf.push(byte[0]);
                    if buf.len() >= 4 && &buf[buf.len() - 4..] == b"\r\n\r\n" {
                        break;
                    }
                    if buf.len() > 16 * 1024 {
                        return;
                    }
                }
            }
        }
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {TOTAL}\r\nConnection: close\r\n\r\n"
        );
        socket.write_all(head.as_bytes()).await.expect("head");
        // Deterministic body bytes so the test can verify integrity.
        let first = vec![0xABu8; TOTAL / 2];
        let second = vec![0xCDu8; TOTAL - TOTAL / 2];
        socket.write_all(&first).await.expect("first half");
        tokio::time::sleep(Duration::from_millis(500)).await;
        socket.write_all(&second).await.expect("second half");
    });
    let head = build_upstream_head("GET", "/big", port, &headers(&[]), 0);
    let (out, rx) = channel();
    let frames = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let collector_frames = std::sync::Arc::clone(&frames);
    let mut rx = rx;
    let collector = tokio::spawn(async move {
        while let Some(frame) = rx.recv().await {
            let frame: Value = serde_json::from_str(&frame).expect("frames are JSON");
            collector_frames.lock().expect("frames").push(frame);
        }
    });
    let pump = tokio::spawn(async move {
        pump_to_channel(&out, "big1", port, "GET", &head, &[])
            .await
            .expect("pump answers")
    });
    // The server pauses mid-body: a streaming pump already emits pieces while
    // a drainer keeps the byte budget under the 256 KiB pause threshold.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let early_bodies = frames
        .lock()
        .expect("frames")
        .iter()
        .filter(|frame| frame["t"] == "http_body")
        .count();
    assert!(
        early_bodies > 0,
        "streaming emits body frames before the full 1 MiB arrives"
    );
    let (status, total) = pump.await.expect("pump joins");
    assert_eq!(status, 200);
    assert_eq!(total, TOTAL);
    server.abort();
    collector.await.expect("collector joins");
    let locked = frames.lock().expect("frames").clone();
    let mut pieces = 0usize;
    let mut bytes = 0usize;
    let mut saw_last = false;
    let mut saw_res = false;
    for frame in &locked {
        if frame["t"] == "http_res" {
            saw_res = true;
            assert_eq!(frame["status"], 200);
        }
        if frame["t"] == "http_body" {
            let chunk = decode_chunk(frame);
            assert!(chunk.len() <= BODY_CHUNK_BYTES, "no piece exceeds 12 KiB");
            bytes += chunk.len();
            pieces += 1;
            if frame["last"].as_bool() == Some(true) {
                saw_last = true;
            }
        }
    }
    assert!(saw_res, "the stream starts with a response head");
    assert!(saw_last, "the stream ends with a final piece");
    assert_eq!(bytes, TOTAL, "all 1 MiB bytes arrive");
    assert_eq!(
        pieces,
        TOTAL.div_ceil(BODY_CHUNK_BYTES),
        "1 MiB travels in many 12 KiB pieces"
    );
}

#[test]
fn backpressure_counts_bytes_not_frames() {
    assert!(!should_pause(BACKPRESSURE_BYTES, 0));
    assert!(should_pause(BACKPRESSURE_BYTES + 1, 0));
    assert!(!should_pause(300 * 1024, 100 * 1024));
    assert!(should_pause(300 * 1024, 10 * 1024));
    assert!(!should_pause(0, 0));
}

#[test]
fn thirty_seconds_of_silence_times_out() {
    assert_eq!(NO_BYTE_TIMEOUT, Duration::from_secs(30));
    let at = Instant::now();
    assert!(!timed_out(at, at + Duration::from_secs(29)));
    assert!(timed_out(at, at + Duration::from_secs(30)));
}

#[test]
fn response_head_parses_status_and_headers() {
    let buf = b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 2-3/8\r\nContent-Length: 2\r\n\r\nCD";
    let (status, headers, start) = parse_response_head(buf).expect("parses");
    assert_eq!(status, 206);
    assert_eq!(
        start,
        buf.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4
    );
    assert!(headers
        .iter()
        .any(|(name, value)| name == "Content-Range" && value == "bytes 2-3/8"));
}

// ── Bridge: guests, open/close, teardown ────────────────────────────────

#[tokio::test]
async fn guest_tunnel_frames_are_forbidden() {
    let (mut bridge, out, mut rx) = guest_bridge();
    for frame in [
        json!({"t": "tunnel_ports", "req": "p1"}),
        json!({"t": "tunnel_open", "req": "o1", "port": 8001}),
        json!({"t": "tunnel_close", "req": "c1", "port": 8001}),
    ] {
        let answer = ask(&mut bridge, &out, &mut rx, &frame).await;
        assert_eq!(answer["t"], "error", "got {answer}");
        assert_eq!(answer["code"], "forbidden", "got {answer}");
    }
    for frame in [
        json!({"t": "http_req", "id": "r1", "port": 8001, "method": "GET", "path": "/"}),
        json!({"t": "http_cancel", "id": "r1"}),
    ] {
        let answer = ask(&mut bridge, &out, &mut rx, &frame).await;
        assert_eq!(answer["t"], "http_err", "got {answer}");
        assert_eq!(answer["code"], "forbidden", "got {answer}");
        assert_eq!(answer["id"], "r1", "got {answer}");
    }
    assert!(
        bridge.tunnel.ports_sorted().is_empty(),
        "refusals leave no forwards"
    );
}

#[tokio::test]
async fn owner_opens_lists_and_closes_a_loopback_port() {
    let (_listener, port) = bind_loopback();
    let (mut bridge, out, mut rx) = owner_bridge();
    let listed = ask(
        &mut bridge,
        &out,
        &mut rx,
        &json!({"t": "tunnel_ports", "req": "p1"}),
    )
    .await;
    assert_eq!(listed["t"], "tunnel_list", "got {listed}");
    assert_eq!(listed["ports"].as_array().expect("ports").len(), 0);
    let opened = ask(
        &mut bridge,
        &out,
        &mut rx,
        &json!({"t": "tunnel_open", "req": "o1", "port": port}),
    )
    .await;
    assert_eq!(opened["t"], "tunnel_list", "got {opened}");
    assert_eq!(opened["ports"][0]["port"].as_u64(), Some(u64::from(port)));
    assert_eq!(opened["ports"][0]["loopback"], true);
    let closed = ask(
        &mut bridge,
        &out,
        &mut rx,
        &json!({"t": "tunnel_close", "req": "c1", "port": port}),
    )
    .await;
    assert_eq!(closed["t"], "tunnel_closed", "got {closed}");
    assert_eq!(closed["port"].as_u64(), Some(u64::from(port)));
    let listed = recv_frame(&mut rx).await;
    assert_eq!(listed["t"], "tunnel_list", "got {listed}");
    assert_eq!(listed["ports"].as_array().expect("ports").len(), 0);
}

#[tokio::test]
async fn open_refuses_bad_ports() {
    let (mut bridge, out, mut rx) = owner_bridge();
    let answer = ask(
        &mut bridge,
        &out,
        &mut rx,
        &json!({"t": "tunnel_open", "req": "o1", "port": 80}),
    )
    .await;
    assert_eq!(answer["code"], "invalid_port", "got {answer}");
    // A high port with nothing listening answers unreachable.
    let closed = free_port();
    let answer = ask(
        &mut bridge,
        &out,
        &mut rx,
        &json!({"t": "tunnel_open", "req": "o2", "port": closed}),
    )
    .await;
    assert_eq!(answer["code"], "unreachable", "got {answer}");
}

fn free_port() -> u16 {
    let (_, port) = bind_loopback();
    port
}

#[tokio::test]
async fn fifth_open_is_refused_as_too_many() {
    let keepers: Vec<std::net::TcpListener> = (0..5).map(|_| bind_loopback().0).collect();
    let ports: Vec<u16> = keepers
        .iter()
        .map(|listener| listener.local_addr().expect("port").port())
        .collect();
    let (mut bridge, out, mut rx) = owner_bridge();
    for (index, port) in ports[..4].iter().enumerate() {
        let answer = ask(
            &mut bridge,
            &out,
            &mut rx,
            &json!({"t": "tunnel_open", "req": format!("o{index}"), "port": port}),
        )
        .await;
        assert_eq!(answer["t"], "tunnel_list", "got {answer}");
    }
    let answer = ask(
        &mut bridge,
        &out,
        &mut rx,
        &json!({"t": "tunnel_open", "req": "o5", "port": ports[4]}),
    )
    .await;
    assert_eq!(answer["code"], "too_many", "got {answer}");
}

#[tokio::test]
async fn unknown_port_request_answers_not_forwarded() {
    let (mut bridge, out, mut rx) = owner_bridge();
    let answer = ask(
        &mut bridge,
        &out,
        &mut rx,
        &json!({"t": "http_req", "id": "r1", "port": 8001, "method": "GET", "path": "/"}),
    )
    .await;
    assert_eq!(answer["t"], "http_err", "got {answer}");
    assert_eq!(answer["id"], "r1", "got {answer}");
    assert_eq!(answer["code"], "not_forwarded", "got {answer}");
}

/// A listener that accepts and then holds the socket silent: requests to it
/// stay in flight until cancelled.
async fn blackhole() -> (u16, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("port").port();
    let task = tokio::spawn(async move {
        loop {
            let Ok((socket, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let _socket = socket;
                tokio::time::sleep(Duration::from_secs(60)).await;
            });
        }
    });
    (port, task)
}

#[tokio::test]
async fn cancel_ends_an_in_flight_request() {
    let (port, server) = blackhole().await;
    let (mut bridge, out, mut rx) = owner_bridge();
    let opened = ask(
        &mut bridge,
        &out,
        &mut rx,
        &json!({"t": "tunnel_open", "req": "o1", "port": port}),
    )
    .await;
    assert_eq!(opened["t"], "tunnel_list", "got {opened}");
    bridge
        .handle_text(
            &json!({"t": "http_req", "id": "r1", "port": port, "method": "GET", "path": "/"})
                .to_string(),
            &out,
        )
        .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    bridge
        .handle_text(&json!({"t": "http_cancel", "id": "r1"}).to_string(), &out)
        .await;
    let answer = recv_frame(&mut rx).await;
    assert_eq!(answer["t"], "http_err", "got {answer}");
    assert_eq!(answer["id"], "r1", "got {answer}");
    assert_eq!(answer["code"], "cancelled", "got {answer}");
    assert!(bridge.tunnel.contains(port), "cancel keeps the forward");
    server.abort();
}

#[tokio::test]
async fn abort_ends_forwards_and_tasks() {
    let (port, server) = blackhole().await;
    let (mut bridge, out, mut rx) = owner_bridge();
    let opened = ask(
        &mut bridge,
        &out,
        &mut rx,
        &json!({"t": "tunnel_open", "req": "o1", "port": port}),
    )
    .await;
    assert_eq!(opened["t"], "tunnel_list", "got {opened}");
    bridge
        .handle_text(
            &json!({"t": "http_req", "id": "r1", "port": port, "method": "GET", "path": "/"})
                .to_string(),
            &out,
        )
        .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    bridge.abort();
    assert!(
        bridge.tunnel.ports_sorted().is_empty(),
        "abort drops every forward"
    );
    assert!(bridge.tunnel_tasks.is_empty(), "abort drops every pump");
    assert!(
        bridge.tunnel_pending.is_empty(),
        "abort drops pending bodies"
    );
    server.abort();
}

// ── Integration: stub loopback HTTP ─────────────────────────────────────

/// Minimal stub origin: `GET /bytes` with `Range: bytes=2-3` answers 206,
/// `POST /review/add` echoes its 8 KiB body, anything else is 200 `hello`.
async fn stub_origin() -> (u16, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("port").port();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut byte = [0u8; 1];
                loop {
                    match socket.read(&mut byte).await {
                        Ok(0) | Err(_) => return,
                        Ok(_) => {
                            buf.push(byte[0]);
                            if buf.len() >= 4 && &buf[buf.len() - 4..] == b"\r\n\r\n" {
                                break;
                            }
                            if buf.len() > 16 * 1024 {
                                return;
                            }
                        }
                    }
                }
                let head = String::from_utf8_lossy(&buf).to_string();
                let mut content_length = 0usize;
                let mut range: Option<String> = None;
                for line in head.lines().skip(1) {
                    if line.is_empty() {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':') {
                        if name.eq_ignore_ascii_case("content-length") {
                            content_length = value.trim().parse().unwrap_or(0);
                        }
                        if name.eq_ignore_ascii_case("range") {
                            range = Some(value.trim().to_string());
                        }
                    }
                }
                let mut body = vec![0u8; content_length];
                if content_length > 0 && socket.read_exact(&mut body).await.is_err() {
                    return;
                }
                let first_line = head.lines().next().unwrap_or("").to_string();
                let reply = if first_line.starts_with("POST /review/add") {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .into_bytes()
                    .into_iter()
                    .chain(body)
                    .collect::<Vec<u8>>()
                } else if first_line.starts_with("GET /bytes") && range.is_some() {
                    b"HTTP/1.1 206 Partial Content\r\nContent-Type: text/plain\r\nContent-Range: bytes 2-3/8\r\nAccept-Ranges: bytes\r\nContent-Length: 2\r\nConnection: close\r\n\r\nCD".to_vec()
                } else {
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello".to_vec()
                };
                let _ = socket.write_all(&reply).await;
            });
        }
    });
    (port, task)
}

fn decode_chunk(frame: &Value) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(frame["chunk"].as_str().expect("chunk"))
        .expect("base64 chunk")
}

#[tokio::test]
async fn range_served_as_206_and_post_echoed() {
    let (port, server) = stub_origin().await;
    let (mut bridge, out, mut rx) = owner_bridge();
    let opened = ask(
        &mut bridge,
        &out,
        &mut rx,
        &json!({"t": "tunnel_open", "req": "o1", "port": port}),
    )
    .await;
    assert_eq!(opened["t"], "tunnel_list", "got {opened}");

    // Range: the stub answers 206 and the relay keeps it verbatim.
    bridge
        .handle_text(
            &json!({
                "t": "http_req", "id": "range1", "port": port,
                "method": "GET", "path": "/bytes",
                "headers": {"Range": "bytes=2-3"},
            })
            .to_string(),
            &out,
        )
        .await;
    let mut status = 0u16;
    let mut range_headers = HashMap::new();
    let mut ranged = Vec::new();
    loop {
        let frame = recv_frame(&mut rx).await;
        if frame["t"] == "http_err" {
            panic!("range request failed: {frame}");
        }
        if frame["t"] == "http_res" {
            status = frame["status"].as_u64().expect("status") as u16;
            for (name, value) in frame["headers"].as_object().expect("headers") {
                range_headers.insert(name.clone(), value.as_str().unwrap_or("").to_string());
            }
        }
        if frame["t"] == "http_body" {
            ranged.extend_from_slice(&decode_chunk(&frame));
            if frame["last"].as_bool() == Some(true) {
                break;
            }
        }
    }
    assert_eq!(status, 206, "Range passes through with its 206");
    assert_eq!(
        range_headers.get("Content-Range").map(String::as_str),
        Some("bytes 2-3/8")
    );
    assert_eq!(ranged, b"CD");

    // POST: 8 KiB echoed back through the tunnel.
    let posted: Vec<u8> = (0..8 * 1024).map(|index| (index % 251) as u8).collect();
    bridge
        .handle_text(
            &json!({
                "t": "http_req", "id": "post1", "port": port,
                "method": "POST", "path": "/review/add",
                "headers": {"Content-Type": "application/json"},
                "body_chunk": base64::engine::general_purpose::STANDARD.encode(&posted),
                "last": true,
            })
            .to_string(),
            &out,
        )
        .await;
    let mut echoed = Vec::new();
    let mut post_status = 0u16;
    loop {
        let frame = recv_frame(&mut rx).await;
        if frame["t"] == "http_err" {
            panic!("post failed: {frame}");
        }
        if frame["t"] == "http_res" {
            post_status = frame["status"].as_u64().expect("status") as u16;
        }
        if frame["t"] == "http_body" {
            echoed.extend_from_slice(&decode_chunk(&frame));
            if frame["last"].as_bool() == Some(true) {
                break;
            }
        }
    }
    assert_eq!(post_status, 200);
    assert_eq!(echoed, posted, "the 8 KiB body round-trips intact");
    server.abort();
}

#[tokio::test]
async fn pump_streams_the_body_in_12kib_pieces() {
    let (port, server) = stub_origin().await;
    let head = build_upstream_head("GET", "/", port, &headers(&[]), 0);
    let (out, mut rx) = channel();
    let (status, total) = pump_to_channel(&out, "t1", port, "GET", &head, &[])
        .await
        .expect("the stub answers");
    assert_eq!((status, total), (200, 5));
    let mut pieces = 0usize;
    let mut bytes = Vec::new();
    loop {
        let frame = recv_frame(&mut rx).await;
        if frame["t"] == "http_res" {
            assert_eq!(frame["status"], 200);
            continue;
        }
        assert_eq!(frame["t"], "http_body", "got {frame}");
        let chunk = decode_chunk(&frame);
        assert!(chunk.len() <= BODY_CHUNK_BYTES, "no piece exceeds 12 KiB");
        pieces += 1;
        bytes.extend_from_slice(&chunk);
        if frame["last"].as_bool() == Some(true) {
            break;
        }
    }
    assert_eq!(pieces, 1);
    assert_eq!(bytes, b"hello");
    server.abort();
}

#[test]
fn host_cli_forwards_enter_list_and_close() {
    let _host = lock_host_forwards();
    use super::tunnel::{
        host_forward_close, host_forward_count, host_forward_list, host_forward_open,
        host_forward_reset_for_test, host_note_request, host_reap_idle, IDLE_TIMEOUT,
    };
    host_forward_reset_for_test();
    let now = Instant::now();
    assert!(host_forward_open(18211, true, now).is_ok());
    assert!(host_forward_open(18212, true, now).is_ok());
    assert_eq!(host_forward_list(), vec![18211, 18212]);
    assert_eq!(host_forward_count(), 2);
    host_note_request(18211, now);
    assert!(host_forward_close(18211));
    assert!(!host_forward_close(18211));
    assert_eq!(host_forward_list(), vec![18212]);
    let later = now + IDLE_TIMEOUT + Duration::from_secs(1);
    assert_eq!(host_reap_idle(later), vec![18212]);
    assert!(host_forward_list().is_empty());
    host_forward_reset_for_test();
}

#[test]
fn host_cli_forwards_refuse_bad_ports_and_a_fifth() {
    let _host = lock_host_forwards();
    use super::tunnel::{host_forward_open, host_forward_reset_for_test, MAX_FORWARDS};
    host_forward_reset_for_test();
    let now = Instant::now();
    assert_eq!(
        host_forward_open(80, true, now).unwrap_err().code(),
        "invalid_port"
    );
    assert_eq!(
        host_forward_open(18301, false, now).unwrap_err().code(),
        "unreachable"
    );
    for index in 0..MAX_FORWARDS {
        let port = 18311 + index as u16;
        host_forward_open(port, true, now).expect("within the cap");
    }
    assert_eq!(
        host_forward_open(18499, true, now).unwrap_err().code(),
        "too_many"
    );
    // Re-opening a listed port refreshes it instead of counting twice.
    assert!(host_forward_open(18311, true, now).is_ok());
    host_forward_reset_for_test();
}

// ── Frame parsing guards the upstream request line ────────────────────

#[test]
fn smuggled_crlf_never_reaches_the_request_line() {
    for frame in [
        json!({
            "t": "http_req", "id": "r1", "port": 8001,
            "method": "GET", "path": "/a\r\nX-Evil: 1",
        }),
        json!({
            "t": "http_req", "id": "r2", "port": 8001,
            "method": "GET", "path": "/a b",
            "headers": {"X-Custom": "kept"},
        }),
        json!({
            "t": "http_req", "id": "r3", "port": 8001,
            "method": "GET", "path": "/ok",
            "headers": {"X-Custom": "a\r\nX-Evil: 1"},
        }),
        json!({
            "t": "http_req", "id": "r4", "port": 8001,
            "method": "GET", "path": "/ok",
            "headers": {"X:Evil": "1"},
        }),
    ] {
        assert!(parse_client_frame(&frame.to_string()).is_err(), "{frame}");
    }
    let clean = json!({
        "t": "http_req", "id": "r5", "port": 8001,
        "method": "GET", "path": "/review.json?token=secret",
        "headers": {"Range": "bytes=0-99"},
    });
    assert!(parse_client_frame(&clean.to_string()).is_ok());
}

#[test]
fn upstream_head_skips_unsanitary_headers() {
    let head = build_upstream_head(
        "GET",
        "/ok",
        8001,
        &headers(&[("X-Evil", "a\r\nInjected: 1"), ("X-Custom", "kept")]),
        0,
    );
    let head = String::from_utf8(head).expect("head is text");
    assert!(!head.contains("Injected"), "{head}");
    assert!(head.contains("X-Custom: kept\r\n"), "{head}");
}

// ── Multi-frame bodies assemble under the first frame's routing ──────

/// A body split across two non-final pieces and one final frame pumps as
/// one request: the pieces append instead of replacing each other, and the
/// final frame completes instead of answering `busy`.
#[tokio::test]
async fn split_body_assembles_across_three_frames() {
    let (port, server) = stub_origin().await;
    let (mut bridge, out, mut rx) = owner_bridge();
    let opened = ask(
        &mut bridge,
        &out,
        &mut rx,
        &json!({"t": "tunnel_open", "req": "o1", "port": port}),
    )
    .await;
    assert_eq!(opened["t"], "tunnel_list", "got {opened}");
    let first: Vec<u8> = (0..1024).map(|index| (index % 251) as u8).collect();
    let second: Vec<u8> = (0..1024).map(|index| (255 - index % 251) as u8).collect();
    for (last, part) in [(false, &first), (false, &second)] {
        bridge
            .handle_text(
                &json!({
                    "t": "http_req", "id": "split1", "port": port,
                    "method": "POST", "path": "/review/add",
                    "headers": {"Content-Type": "application/json"},
                    "body_chunk": base64::engine::general_purpose::STANDARD.encode(part),
                    "last": last,
                })
                .to_string(),
                &out,
            )
            .await;
    }
    bridge
        .handle_text(
            &json!({
                "t": "http_req", "id": "split1", "port": port,
                "method": "POST", "path": "/review/add",
                "body_chunk": base64::engine::general_purpose::STANDARD.encode(&second),
                "last": true,
            })
            .to_string(),
            &out,
        )
        .await;
    let mut echoed = Vec::new();
    loop {
        let frame = recv_frame(&mut rx).await;
        if frame["t"] == "http_err" {
            panic!("split post failed: {frame}");
        }
        if frame["t"] == "http_body" {
            echoed.extend_from_slice(&decode_chunk(&frame));
            if frame["last"].as_bool() == Some(true) {
                break;
            }
        }
    }
    let mut expected = first.clone();
    expected.extend_from_slice(&second);
    expected.extend_from_slice(&second);
    assert_eq!(echoed, expected, "all three pieces arrive in order");
    server.abort();
}

/// Two innocent-looking pieces still hit the 64 KiB cap once combined.
#[tokio::test]
async fn split_body_hits_the_cap_on_its_total() {
    let (_listener, port) = bind_loopback();
    let (mut bridge, out, mut rx) = owner_bridge();
    let opened = ask(
        &mut bridge,
        &out,
        &mut rx,
        &json!({"t": "tunnel_open", "req": "o1", "port": port}),
    )
    .await;
    assert_eq!(opened["t"], "tunnel_list", "got {opened}");
    let piece = vec![0xABu8; 40 * 1024];
    let encoded = base64::engine::general_purpose::STANDARD.encode(&piece);
    bridge
        .handle_text(
            &json!({
                "t": "http_req", "id": "big", "port": port,
                "method": "POST", "path": "/review/add", "body_chunk": encoded.clone(), "last": false,
            })
            .to_string(),
            &out,
        )
        .await;
    bridge
        .handle_text(
            &json!({
                "t": "http_req", "id": "big", "port": port,
                "method": "POST", "path": "/review/add", "body_chunk": encoded, "last": false,
            })
            .to_string(),
            &out,
        )
        .await;
    let answer = recv_frame(&mut rx).await;
    assert_eq!(answer["t"], "http_err", "got {answer}");
    assert_eq!(answer["code"], "too_large", "got {answer}");
}
