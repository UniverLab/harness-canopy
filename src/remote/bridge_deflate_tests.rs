//! The `attach{accept:["deflate"]}` snapshot: compressed parts that join,
//! inflate and match the hub's raw snapshot, and the raw path for a client
//! that asked for nothing.

use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use flate2::read::DeflateDecoder;
use serde_json::Value;

use super::forward::split_snapshot_frames;
use super::RemoteBridge;
use crate::db::Database;
use crate::sessions::outbound::{self, ConnRx};
use crate::sessions::protocol::{attach_frame, attach_frame_accept};
use crate::sessions::ws::SessionsState;
use crate::sessions::{HubSession, SessionHub, SessionKind, SpawnRequest};

fn test_state() -> (Arc<SessionsState>, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(Database::new(&dir.path().join("test.db")).expect("test database"));
    let hub = SessionHub::with_broadcast_capacity(db, "test-host".to_string(), 256);
    (SessionsState::for_test(hub, "token".to_string()), dir)
}

fn spawn_cat(hub: &SessionHub, workdir: &str) -> Arc<HubSession> {
    let request = SpawnRequest {
        kind: SessionKind::Terminal,
        cli: "cat".to_string(),
        model: None,
        workdir: workdir.to_string(),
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
    };
    hub.spawn(&request).expect("spawn cat")
}

/// `count` identical log-like lines, as a terminal shows repetitive output.
fn feed_lines(session: &HubSession, count: usize) {
    let text: String = (0..count)
        .map(|_| "INFO worker: heartbeat ok, queue=0 retries=0\r\n")
        .collect();
    session.ingest_chunk(text.as_bytes());
}

/// Deterministic pseudo-random bytes (xorshift), which do not compress.
fn noise(len: usize) -> Vec<u8> {
    let mut state: u64 = 0x2545_F491_4F6C_DD1D;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

/// The hub's raw snapshot bytes for `session`, as the attach would send them.
fn raw_snapshot(session: &HubSession) -> Vec<u8> {
    session.fresh_snapshot().expect("snapshot").data
}

fn part_bytes(part: &Value) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(part["data"].as_str().expect("part data"))
        .expect("base64")
}

fn inflate(packed: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    DeflateDecoder::new(packed)
        .read_to_end(&mut out)
        .expect("valid raw deflate stream");
    out
}

async fn recv_frame(rx: &mut ConnRx) -> Value {
    let frame = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("a snapshot part arrives in time")
        .expect("channel open");
    serde_json::from_str(&frame).expect("JSON frame")
}

/// Attach `id` through a fresh bridge and collect the snapshot parts up to
/// the closing `last: true`. `accept` is sent only when given.
async fn snapshot_parts(
    state: &Arc<SessionsState>,
    id: &str,
    accept: Option<&[&str]>,
) -> Vec<Value> {
    let frame = match accept {
        Some(accept) => attach_frame_accept(id, accept),
        None => attach_frame(id),
    };
    let (out, mut rx) = outbound::channel();
    let mut bridge = RemoteBridge::new(Arc::clone(state));
    bridge.handle_text(&frame, &out).await;
    let mut parts = Vec::new();
    loop {
        let part = recv_frame(&mut rx).await;
        let kind = part["t"].as_str().unwrap_or_default().to_string();
        assert!(
            kind == "snapshot" || kind == "snapshot_more",
            "the snapshot ends with its closing part, got {part}"
        );
        let closing = kind == "snapshot_more" && part["last"] == true;
        parts.push(part);
        if closing {
            break;
        }
    }
    bridge.abort();
    parts
}

fn joined(parts: &[Value]) -> Vec<u8> {
    parts.iter().flat_map(part_bytes).collect()
}

/// Every part of a deflated snapshot names its encoding, and the joined
/// parts inflate to exactly the hub's raw snapshot.
async fn assert_deflate_round_trip(
    state: &Arc<SessionsState>,
    session: &HubSession,
    label: &str,
) -> usize {
    let raw = raw_snapshot(session);
    let parts = snapshot_parts(state, &session.id, Some(&["deflate"])).await;
    for part in &parts {
        assert_eq!(
            part["enc"], "deflate",
            "{label}: every part is enc deflate: {part}"
        );
    }
    assert_eq!(
        inflate(&joined(&parts)),
        raw,
        "{label}: the joined parts inflate to the raw snapshot"
    );
    raw.len()
}

#[tokio::test]
async fn attach_without_accept_sends_raw_parts_with_no_enc() {
    let (state, _dir) = test_state();
    let workdir = tempfile::tempdir().expect("workdir");
    let session = spawn_cat(&state.hub, &workdir.path().to_string_lossy());
    feed_lines(&session, 1000);

    let raw = raw_snapshot(&session);
    let parts = snapshot_parts(&state, &session.id, None).await;
    for part in &parts {
        assert!(
            part.get("enc").is_none(),
            "no accept means no enc field: {part}"
        );
    }
    assert_eq!(
        joined(&parts),
        raw,
        "the raw bytes travel as they always did"
    );

    let empty_accept = snapshot_parts(&state, &session.id, Some(&[])).await;
    assert!(empty_accept.iter().all(|part| part.get("enc").is_none()));
    assert_eq!(joined(&empty_accept), raw);

    let unknown_accept = snapshot_parts(&state, &session.id, Some(&["gzip"])).await;
    assert!(
        unknown_accept.iter().all(|part| part.get("enc").is_none()),
        "an accept list without deflate stays raw"
    );
    assert_eq!(joined(&unknown_accept), raw);
    let _ = state.hub.kill(&session.id);
}

#[tokio::test]
async fn deflate_parts_inflate_to_the_raw_snapshot_for_a_short_session() {
    let (state, _dir) = test_state();
    let workdir = tempfile::tempdir().expect("workdir");
    let session = spawn_cat(&state.hub, &workdir.path().to_string_lossy());
    feed_lines(&session, 40);

    let raw_len = assert_deflate_round_trip(&state, &session, "short").await;
    assert!(raw_len > 0);
    let _ = state.hub.kill(&session.id);
}

#[tokio::test]
async fn deflate_parts_inflate_to_the_raw_snapshot_for_a_thousand_lines() {
    let (state, _dir) = test_state();
    let workdir = tempfile::tempdir().expect("workdir");
    let session = spawn_cat(&state.hub, &workdir.path().to_string_lossy());
    feed_lines(&session, 1000);

    let raw = raw_snapshot(&session);
    let parts = snapshot_parts(&state, &session.id, Some(&["deflate"])).await;
    let packed_len: usize = parts.iter().map(|part| part_bytes(part).len()).sum();
    assert!(
        packed_len < raw.len() / 4,
        "1000 repeated lines: {packed_len} wire bytes, raw {}",
        raw.len()
    );
    assert_deflate_round_trip(&state, &session, "1000 lines").await;
    let _ = state.hub.kill(&session.id);
}

#[tokio::test]
async fn deflate_parts_inflate_to_the_raw_snapshot_on_the_alternate_screen() {
    let (state, _dir) = test_state();
    let workdir = tempfile::tempdir().expect("workdir");
    let session = spawn_cat(&state.hub, &workdir.path().to_string_lossy());
    feed_lines(&session, 20);
    session.ingest_chunk(b"\x1b[?1049h\x1b[H");
    feed_lines(&session, 30);

    assert_deflate_round_trip(&state, &session, "alternate screen").await;
    let _ = state.hub.kill(&session.id);
}

#[test]
fn incompressible_snapshot_parts_are_sent_raw_without_enc() {
    let payload = noise(64 * 1024);
    let frames = split_snapshot_frames("s1", 80, 24, 5, &payload, true);
    for frame in &frames {
        let parsed: Value = serde_json::from_str(frame).expect("JSON frame");
        assert!(
            parsed.get("enc").is_none(),
            "raw when not smaller: {parsed}"
        );
    }
    let mut rebuilt = Vec::new();
    for frame in &frames {
        let parsed: Value = serde_json::from_str(frame).expect("JSON frame");
        rebuilt.extend_from_slice(&part_bytes(&parsed));
    }
    assert_eq!(rebuilt, payload);
}

#[test]
fn deflated_split_marks_every_part_and_keeps_the_closing_part() {
    let payload = "repeated line of terminal text\r\n"
        .repeat(4000)
        .into_bytes();
    let frames = split_snapshot_frames("s1", 80, 24, 5, &payload, true);
    assert!(frames.len() >= 2);
    let last: Value = serde_json::from_str(frames.last().expect("frames")).expect("JSON");
    assert_eq!(last["t"], "snapshot_more");
    assert_eq!(last["last"], true);
    for frame in &frames {
        let parsed: Value = serde_json::from_str(frame).expect("JSON frame");
        assert_eq!(parsed["enc"], "deflate", "every part: {parsed}");
    }
    let mut joined_parts = Vec::new();
    for frame in &frames {
        let parsed: Value = serde_json::from_str(frame).expect("JSON frame");
        joined_parts.extend_from_slice(&part_bytes(&parsed));
    }
    assert_eq!(inflate(&joined_parts), payload);
}
