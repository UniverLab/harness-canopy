//! Frame-size and ordering tests for the remote bridge's chunking.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use serde_json::Value;

use super::forward::{flush_coal, pump, split_out_frames, split_snapshot_frames};
use super::{RemoteBridge, CHUNK_BYTES, MAX_FRAME_BYTES};
use crate::db::Database;
use crate::remote::metrics::{
    clamp_interval, host_metrics_frame, spawn_metrics_watch, MetricsSource,
};
use crate::remote::trust::Grant;
use crate::sessions::hub::HubVt;
use crate::sessions::outbound::{self, ConnRx, PushOut, SessionCoal, BACKLOG_HOLD, SHELF_BUDGET};
use crate::sessions::protocol::{
    out_frame, parse_client_frame, ClientFrame, ERR_BUSY, ERR_FORBIDDEN, ERR_NOT_FOUND,
};
use crate::sessions::ws::SessionsState;
use crate::sessions::VT_SCROLLBACK_LINES;
use crate::sessions::{HubEvent, HubSession, SessionHub, SessionKind, SpawnRequest};
use crate::system::host_metrics::{GpuMetrics, HostMetrics, PowerMetrics};
use crate::system::{GpuInfo, PowerSource, SystemInfo};

fn json(frame: &str) -> Value {
    serde_json::from_str(frame).expect("frame is JSON")
}

fn data(frame: &Value) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(frame["data"].as_str().expect("data"))
        .expect("base64")
}

#[test]
fn a_hundred_kib_output_arrives_intact_in_order_and_within_the_frame_limit() {
    let payload: Vec<u8> = (0..100 * 1024).map(|index| (index % 251) as u8).collect();
    let frames = split_out_frames("s1", 42, &payload);
    assert!(frames.len() > 1, "100 KiB must be split");
    let mut rebuilt = Vec::new();
    for frame in &frames {
        assert!(
            frame.len() <= MAX_FRAME_BYTES,
            "frame of {} bytes exceeds {MAX_FRAME_BYTES}",
            frame.len()
        );
        let parsed = json(frame);
        assert_eq!(parsed["t"], "out");
        assert_eq!(parsed["id"], "s1");
        assert_eq!(parsed["seq"], 42, "every chunk keeps the source seq");
        let chunk = data(&parsed);
        assert!(chunk.len() <= CHUNK_BYTES);
        rebuilt.extend_from_slice(&chunk);
    }
    assert_eq!(rebuilt, payload, "nothing truncated, nothing reordered");
}

#[test]
fn a_small_output_is_one_frame_and_an_empty_one_still_gets_a_frame() {
    assert_eq!(split_out_frames("s1", 7, b"hi").len(), 1);
    let empty = split_out_frames("s1", 7, &[]);
    assert_eq!(empty.len(), 1);
    assert_eq!(json(&empty[0])["seq"], 7);
    assert!(data(&json(&empty[0])).is_empty());
}

#[test]
fn a_large_snapshot_keeps_its_geometry_in_the_first_frame_then_marks_the_last() {
    let payload = vec![b'x'; 100 * 1024];
    let frames = split_snapshot_frames("s1", 120, 40, 9, &payload, false);
    assert!(frames.len() > 1);
    let first = json(&frames[0]);
    assert_eq!(first["t"], "snapshot");
    assert_eq!(first["cols"], 120);
    assert_eq!(first["rows"], 40);
    assert_eq!(first["seq"], 9);
    let mut rebuilt = data(&first);
    for (index, frame) in frames.iter().enumerate().skip(1) {
        assert!(frame.len() <= MAX_FRAME_BYTES);
        let parsed = json(frame);
        assert_eq!(parsed["t"], "snapshot_more");
        assert_eq!(parsed["id"], "s1");
        assert_eq!(
            parsed["last"],
            index + 1 == frames.len(),
            "only the final continuation is last"
        );
        rebuilt.extend_from_slice(&data(&parsed));
    }
    assert_eq!(rebuilt, payload);
}

#[test]
fn a_snapshot_that_fits_is_one_snapshot_frame_closed_by_an_empty_last_part() {
    let frames = split_snapshot_frames("s1", 80, 24, 3, b"tiny", false);
    assert_eq!(frames.len(), 2);
    assert_eq!(json(&frames[0])["t"], "snapshot");
    assert_eq!(data(&json(&frames[0])), b"tiny");
    // The closing part is what tells the device the snapshot is whole.
    let last = json(&frames[1]);
    assert_eq!(last["t"], "snapshot_more");
    assert_eq!(last["last"], true);
    assert_eq!(data(&last), b"");
}

fn test_state() -> (Arc<SessionsState>, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(Database::new(&dir.path().join("test.db")).expect("test database"));
    let hub = SessionHub::with_broadcast_capacity(db, "test-host".to_string(), 256);
    (SessionsState::for_test(hub, "token".to_string()), dir)
}

fn fake_source(metrics: HostMetrics) -> MetricsSource {
    Arc::new(move || metrics.clone())
}

async fn recv_frame(rx: &mut ConnRx, what: &str) -> Value {
    let frame = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
        .expect("channel open");
    json(&frame)
}

#[test]
fn host_metrics_frame_keeps_all_eight_keys_present_as_null_when_absent() {
    let frame = json(&host_metrics_frame(Some("r1"), &HostMetrics::default()));
    assert_eq!(frame["t"], "host.metrics");
    assert_eq!(frame["req"], "r1");
    let metrics = &frame["metrics"];
    for key in [
        "cpu_usage",
        "cpu_temperature_c",
        "cpu_temp_source",
        "memory_used_mb",
        "memory_total_mb",
        "gpu",
        "power",
        "sampled_at",
    ] {
        assert!(metrics.get(key).is_some(), "key '{key}' is present");
        assert!(metrics[key].is_null(), "key '{key}' is null");
    }
}

#[test]
fn host_metrics_frame_carries_gpu_power_and_sampled_at() {
    let metrics = HostMetrics {
        cpu_usage: Some(12.5),
        cpu_temperature_c: Some(61.0),
        cpu_temp_source: Some("components".to_string()),
        memory_used_mb: Some(8192),
        memory_total_mb: Some(16384),
        gpu: Some(GpuMetrics {
            name: Some("RTX 4080".to_string()),
            usage: Some(33.0),
            temperature_c: Some(58.0),
            vram_used_mb: Some(4096),
            vram_total_mb: Some(16384),
        }),
        power: Some(PowerMetrics {
            watts: Some(120.5),
            limit_watts: Some(320.0),
            source: Some("gpu".to_string()),
        }),
        sampled_at: Some("2026-10-31T00:00:00Z".to_string()),
    };
    let frame = json(&host_metrics_frame(None, &metrics));
    assert_eq!(frame["t"], "host.metrics");
    assert!(frame.get("req").is_none(), "push frames carry no req");
    assert_eq!(frame["metrics"]["cpu_usage"], 12.5);
    assert_eq!(frame["metrics"]["memory_total_mb"], 16384);
    assert_eq!(frame["metrics"]["gpu"]["name"], "RTX 4080");
    assert_eq!(frame["metrics"]["gpu"]["vram_used_mb"], 4096);
    assert_eq!(frame["metrics"]["power"]["watts"], 120.5);
    assert_eq!(frame["metrics"]["power"]["source"], "gpu");
    assert_eq!(frame["metrics"]["sampled_at"], "2026-10-31T00:00:00Z");
}

#[test]
fn from_system_info_maps_memory_gpu_and_power() {
    let info = SystemInfo {
        cpu_usage: 42.0,
        cpu_temperature: Some(65.5),
        cpu_temp_source: Some("wmi".to_string()),
        memory_used: 8 * 1_048_576,
        memory_total: 16 * 1_048_576,
        gpu_info: Some(GpuInfo {
            name: "RTX".to_string(),
            vendor: "nvidia".to_string(),
            usage: Some(50.0),
            temperature: Some(70.0),
            vram_used: Some(2048),
            vram_total: Some(8192),
            power_watts: Some(150.0),
            power_limit_watts: Some(300.0),
        }),
        power_watts: Some(150.0),
        power_limit_watts: Some(300.0),
        power_source: Some(PowerSource::Gpu),
        ..SystemInfo::default()
    };
    let metrics = HostMetrics::from_system_info(&info);
    assert_eq!(metrics.cpu_usage, Some(42.0));
    assert_eq!(metrics.cpu_temp_source.as_deref(), Some("wmi"));
    assert_eq!(metrics.memory_used_mb, Some(8));
    assert_eq!(metrics.memory_total_mb, Some(16));
    let gpu = metrics.gpu.expect("gpu present");
    assert_eq!(gpu.name.as_deref(), Some("RTX"));
    assert_eq!(gpu.temperature_c, Some(70.0));
    assert_eq!(gpu.vram_used_mb, Some(2048));
    let power = metrics.power.expect("power present");
    assert_eq!(power.watts, Some(150.0));
    assert_eq!(power.source.as_deref(), Some("gpu"));
    assert!(
        metrics
            .sampled_at
            .as_deref()
            .is_some_and(|at| chrono::DateTime::parse_from_rfc3339(at).is_ok()),
        "sampled_at is RFC 3339"
    );

    let empty = HostMetrics::from_system_info(&SystemInfo::default());
    assert!(empty.memory_used_mb.is_none());
    assert!(empty.memory_total_mb.is_none());
    assert!(empty.gpu.is_none());
    assert!(empty.power.is_none());
}

#[test]
fn watch_interval_clamps_to_five_to_sixty_with_a_ten_second_default() {
    assert_eq!(clamp_interval(None), 10);
    assert_eq!(clamp_interval(Some(0)), 5);
    assert_eq!(clamp_interval(Some(4)), 5);
    assert_eq!(clamp_interval(Some(7)), 7);
    assert_eq!(clamp_interval(Some(600)), 60);
}

#[test]
fn client_frames_parse_host_metrics_requests() {
    match parse_client_frame(r#"{"t":"host.metrics","req":"m1"}"#) {
        Ok(ClientFrame::HostMetrics { req }) => assert_eq!(req, "m1"),
        other => panic!("unexpected parse of host.metrics: {other:?}"),
    }
    match parse_client_frame(r#"{"t":"host.metrics.watch"}"#) {
        Ok(ClientFrame::HostMetricsWatch { interval_s }) => assert_eq!(interval_s, None),
        other => panic!("unexpected parse of host.metrics.watch: {other:?}"),
    }
    match parse_client_frame(r#"{"t":"host.metrics.watch","interval_s":7}"#) {
        Ok(ClientFrame::HostMetricsWatch { interval_s }) => assert_eq!(interval_s, Some(7)),
        other => panic!("unexpected parse of host.metrics.watch with interval: {other:?}"),
    }
    assert!(matches!(
        parse_client_frame(r#"{"t":"host.metrics.unwatch"}"#),
        Ok(ClientFrame::HostMetricsUnwatch)
    ));
    let bad = parse_client_frame(r#"{"t":"host.metrics.watch","interval_s":"x"}"#)
        .expect_err("a string interval_s is rejected");
    assert!(bad.message.contains("interval_s"), "{}", bad.message);
    let missing = parse_client_frame(r#"{"t":"host.metrics"}"#).expect_err("req is required");
    assert!(missing.message.contains("'req'"), "{}", missing.message);
}

#[tokio::test]
async fn metrics_watch_pushes_until_dropped() {
    let metrics = HostMetrics {
        cpu_usage: Some(1.0),
        ..HostMetrics::default()
    };
    let (out, mut rx) = outbound::channel();
    let watch = spawn_metrics_watch(fake_source(metrics), out, Duration::from_millis(20));
    for _ in 0..2 {
        let frame = recv_frame(&mut rx, "metrics push").await;
        assert_eq!(frame["t"], "host.metrics");
        assert!(frame.get("req").is_none(), "pushes carry no req");
        assert_eq!(frame["metrics"]["cpu_usage"], 1.0);
    }
    drop(watch);
    while rx.try_recv().is_ok() {}
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(rx.try_recv().is_err(), "no frames after drop");
}

#[tokio::test]
async fn metrics_watch_ends_when_the_channel_closes() {
    let (out, rx) = outbound::channel();
    let watch = spawn_metrics_watch(
        fake_source(HostMetrics::default()),
        out,
        Duration::from_millis(10),
    );
    drop(rx);
    tokio::time::timeout(Duration::from_millis(500), async {
        while !watch.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the watch task ends after close");
}

#[tokio::test]
async fn bridge_answers_host_metrics_with_req() {
    let (state, _dir) = test_state();
    let metrics = HostMetrics {
        cpu_usage: Some(9.0),
        ..HostMetrics::default()
    };
    let mut bridge = RemoteBridge::with_metrics(state, fake_source(metrics));
    bridge.set_owner(true);
    let (out, mut rx) = outbound::channel();
    bridge
        .handle_text(r#"{"t":"host.metrics","req":"m1"}"#, &out)
        .await;
    let frame = recv_frame(&mut rx, "host.metrics answer").await;
    assert_eq!(frame["t"], "host.metrics");
    assert_eq!(frame["req"], "m1");
    assert_eq!(frame["metrics"]["cpu_usage"], 9.0);
}

#[tokio::test]
async fn bridge_watch_registers_and_unwatch_clears() {
    let (state, _dir) = test_state();
    let mut bridge = RemoteBridge::with_metrics(state, fake_source(HostMetrics::default()));
    bridge.set_owner(true);
    let (out, mut rx) = outbound::channel();
    assert!(bridge.metrics_watch.is_none());
    bridge
        .handle_text(r#"{"t":"host.metrics.watch","interval_s":5}"#, &out)
        .await;
    assert!(bridge.metrics_watch.is_some());
    let first = recv_frame(&mut rx, "first push").await;
    assert_eq!(first["t"], "host.metrics");
    bridge
        .handle_text(r#"{"t":"host.metrics.unwatch"}"#, &out)
        .await;
    assert!(bridge.metrics_watch.is_none());
    assert!(rx.try_recv().is_err(), "unwatch answers nothing");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(rx.try_recv().is_err(), "no frames after unwatch");

    bridge
        .handle_text(r#"{"t":"host.metrics.watch"}"#, &out)
        .await;
    assert!(bridge.metrics_watch.is_some());
    bridge.abort();
    assert!(bridge.metrics_watch.is_none(), "abort clears the watch");
    while rx.try_recv().is_ok() {}
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(rx.try_recv().is_err(), "no frames after abort");
}

#[tokio::test]
async fn bridge_second_watch_replaces_the_first() {
    let (state, _dir) = test_state();
    let mut bridge = RemoteBridge::with_metrics(state, fake_source(HostMetrics::default()));
    bridge.set_owner(true);
    let (out, mut rx) = outbound::channel();
    bridge
        .handle_text(r#"{"t":"host.metrics.watch","interval_s":5}"#, &out)
        .await;
    let first = recv_frame(&mut rx, "first watch push").await;
    assert_eq!(first["t"], "host.metrics");
    bridge
        .handle_text(r#"{"t":"host.metrics.watch","interval_s":5}"#, &out)
        .await;
    assert!(bridge.metrics_watch.is_some(), "one watcher per channel");
    let second = recv_frame(&mut rx, "second watch push").await;
    assert_eq!(second["t"], "host.metrics");
    assert!(
        second.get("req").is_none(),
        "replacement pushes carry no req"
    );
}

#[tokio::test]
async fn bridge_watch_clamps_a_zero_interval_instead_of_panicking() {
    let (state, _dir) = test_state();
    let mut bridge = RemoteBridge::with_metrics(state, fake_source(HostMetrics::default()));
    bridge.set_owner(true);
    let (out, mut rx) = outbound::channel();
    bridge
        .handle_text(r#"{"t":"host.metrics.watch","interval_s":0}"#, &out)
        .await;
    let frame = recv_frame(&mut rx, "clamped watch push").await;
    assert_eq!(frame["t"], "host.metrics");
}

#[tokio::test]
async fn guest_host_metrics_and_watch_are_forbidden() {
    let (state, _dir) = test_state();
    let mut guest = RemoteBridge::with_metrics(state, fake_source(HostMetrics::default()));
    guest.set_owner(false);
    let (out, mut rx) = outbound::channel();

    guest
        .handle_text(r#"{"t":"host.metrics","req":"m1"}"#, &out)
        .await;
    let frame = recv_frame(&mut rx, "forbidden host.metrics").await;
    assert_eq!(frame["t"], "error");
    assert_eq!(frame["code"], ERR_FORBIDDEN);
    assert_eq!(frame["req"], "m1");

    guest
        .handle_text(r#"{"t":"host.metrics.watch","interval_s":1}"#, &out)
        .await;
    let watch_frame = recv_frame(&mut rx, "forbidden host.metrics.watch").await;
    assert_eq!(watch_frame["t"], "error");
    assert_eq!(watch_frame["code"], ERR_FORBIDDEN);
    assert!(
        guest.metrics_watch.is_none(),
        "guest must not subscribe to periodic metrics"
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(rx.try_recv().is_err(), "no periodic frames for guest");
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

/// A 50 Hz spinner on a fast link batches by the coalescing window only: the
/// old 20 frames/s cap is gone, but chunks still leave together and the final
/// frame carries the latest seq.
#[tokio::test]
async fn a_fifty_hertz_spinner_on_a_fast_link_batches_by_window_only() {
    let (tx, mut rx) = outbound::channel();
    let mut coal = SessionCoal::remote();
    let chunk = vec![b'.'; 100];
    let mut seq = 0u64;
    let mut frames: Vec<String> = Vec::new();
    let start = tokio::time::Instant::now();
    while start.elapsed() < Duration::from_secs(1) {
        tokio::time::sleep(Duration::from_millis(20)).await;
        seq += 1;
        assert_eq!(coal.push_out(&tx, seq, &chunk), PushOut::Buffered);
        flush_coal("s", &tx, &mut coal);
        // A real device drains as it goes; a stalled one would fall back to a
        // snapshot instead of being measured for frame rate.
        while let Ok(frame) = rx.try_recv() {
            frames.push(frame);
        }
    }
    // Let the last buffered frame leave under the rate cap.
    tokio::time::sleep(Duration::from_millis(60)).await;
    flush_coal("s", &tx, &mut coal);
    while let Ok(frame) = rx.try_recv() {
        frames.push(frame);
    }

    let count = frames.len();
    let mut last_seq = 0;
    let mut largest = 0;
    for frame in &frames {
        let value = json(frame);
        assert_eq!(value["t"], "out");
        last_seq = value["seq"].as_u64().expect("out seq");
        largest = largest.max(data(&value).len());
    }
    assert!(
        count < 50,
        "the window still coalesces a 50 Hz spinner: {count} out frames"
    );
    assert!(count >= 1, "the spinner does produce output");
    assert_eq!(last_seq, seq, "the final frame carries the latest seq");
    assert!(
        largest > chunk.len(),
        "chunks are coalesced into a single frame (largest {largest})"
    );
}

/// After a lagged broadcast (or a bound fallback) the forwarder sends a fresh
/// snapshot, then resumes live output at or after the snapshot's seq.
#[tokio::test]
async fn a_lagged_forwarder_resumes_live_output_after_the_snapshot_seq() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(Database::new(&dir.path().join("test.db")).expect("test database"));
    let workdir = tempfile::tempdir().expect("workdir");
    let hub = SessionHub::with_broadcast_capacity(db, "test-host".to_string(), 8);
    let session = spawn_cat(&hub, &workdir.path().to_string_lossy());
    session.ingest_chunk(b"before\r\n");

    let (tx, mut rx) = outbound::channel();
    let mut coal = SessionCoal::remote();
    let mut next = 0u64;
    assert!(pump(
        &session,
        &mut next,
        Err(tokio::sync::broadcast::error::RecvError::Lagged(1)),
        &tx,
        &mut coal,
        false
    ));
    let snapshot_seq = next;
    assert_eq!(snapshot_seq, 1, "the snapshot covers ingested output");

    session.ingest_chunk(b"after\r\n");
    assert!(pump(
        &session,
        &mut next,
        Ok((2, b"after\r\n".to_vec())),
        &tx,
        &mut coal,
        false
    ));
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(flush_coal(&session.id, &tx, &mut coal));

    let mut saw_snapshot = false;
    let mut live_seq = None;
    while let Ok(frame) = rx.try_recv() {
        let value = json(&frame);
        match value["t"].as_str() {
            Some("snapshot") => {
                assert_eq!(value["seq"].as_u64(), Some(snapshot_seq));
                saw_snapshot = true;
            }
            Some("out") => live_seq = value["seq"].as_u64(),
            Some("snapshot_more") => {}
            other => panic!("unexpected frame: {other:?}"),
        }
    }
    assert!(saw_snapshot, "the lagged forwarder sends a snapshot");
    let live_seq = live_seq.expect("live output resumes after the snapshot");
    assert!(
        live_seq > snapshot_seq,
        "live seq {live_seq} must advance past the snapshot seq {snapshot_seq}"
    );
    let _ = hub.kill(&session.id);
}

fn release_frame(id: &str) -> String {
    serde_json::json!({"t": "resize_release", "id": id}).to_string()
}

/// A guest may never release a size: `forbidden` for a session it can see
/// (narrow or full grant alike), `not_found` outside its grant.
#[tokio::test]
async fn guest_resize_release_is_refused() {
    let (state, _dir) = test_state();
    let session = spawn_cat(&state.hub, "/tmp");
    let frame = release_frame(&session.id);

    let narrow = Grant::Sessions(std::collections::HashMap::from([(session.name(), true)]));
    let (out_tx, mut out_rx) = outbound::channel();
    let mut guest = RemoteBridge::with_grant(Arc::clone(&state), narrow, true);
    guest.handle_text(&frame, &out_tx).await;
    assert_eq!(
        recv_frame(&mut out_rx, "refusal").await["code"],
        ERR_FORBIDDEN
    );
    guest
        .handle_text(&release_frame("no-such-session"), &out_tx)
        .await;
    assert_eq!(
        recv_frame(&mut out_rx, "refusal").await["code"],
        ERR_NOT_FOUND
    );
    assert!(
        guest.resize_gates.is_empty(),
        "a refused release registers no throttle"
    );
    guest.abort();

    let (out_tx, mut out_rx) = outbound::channel();
    let mut full = RemoteBridge::with_grant(Arc::clone(&state), Grant::All { write: true }, true);
    full.handle_text(&frame, &out_tx).await;
    assert_eq!(
        recv_frame(&mut out_rx, "refusal").await["code"],
        ERR_FORBIDDEN
    );
    full.abort();

    let _ = state.hub.kill(&session.id);
}

/// An owner release answers nothing and announces `SizeReleased`; an abort
/// announces one release per session the device sized.
#[tokio::test]
async fn owner_release_and_abort_emit_size_released() {
    let (state, _dir) = test_state();
    let first = spawn_cat(&state.hub, "/tmp");
    let second = spawn_cat(&state.hub, "/tmp");
    let mut events = state.hub.subscribe_events();

    let (out_tx, mut out_rx) = outbound::channel();
    let mut owner = RemoteBridge::with_grant(Arc::clone(&state), Grant::All { write: true }, true);
    owner.set_owner(true);
    for session in [&first, &second] {
        let sized = serde_json::json!({
            "t": "resize", "id": session.id, "cols": 100, "rows": 30,
        })
        .to_string();
        owner.handle_text(&sized, &out_tx).await;
    }
    assert_eq!(owner.resize_gates.len(), 2);

    owner.handle_text(&release_frame(&first.id), &out_tx).await;
    assert!(
        out_rx.try_recv().is_err(),
        "a release answers nothing, like a resize"
    );
    assert!(
        !owner.resize_gates.contains_key(&first.id),
        "a release clears the session's throttle"
    );
    recv_released(&mut events, &first.id).await;

    owner.abort();
    recv_released(&mut events, &second.id).await;

    let _ = state.hub.kill(&first.id);
    let _ = state.hub.kill(&second.id);
}

/// An owner release keeps the session's size; only a local keystroke hands
/// it back to the local minimum. The release is still announced.
#[tokio::test]
async fn owner_release_keeps_the_size_until_a_local_keystroke() {
    let (state, _dir) = test_state();
    let workdir = tempfile::tempdir().expect("workdir");
    let session = spawn_cat(&state.hub, &workdir.path().to_string_lossy());
    state.hub.resize_session(&session, "tui", true, 100, 30);
    assert_eq!((session.item().cols, session.item().rows), (100, 30));
    let mut events = state.hub.subscribe_events();

    let (out_tx, _out_rx) = outbound::channel();
    let mut owner = RemoteBridge::with_grant(Arc::clone(&state), Grant::All { write: true }, true);
    owner.set_owner(true);
    let sized = serde_json::json!({
        "t": "resize", "id": session.id, "cols": 200, "rows": 50,
    })
    .to_string();
    owner.handle_text(&sized, &out_tx).await;
    assert_eq!(
        (session.item().cols, session.item().rows),
        (200, 50),
        "the owner device owns the size while active"
    );

    owner
        .handle_text(&release_frame(&session.id), &out_tx)
        .await;
    assert_eq!(
        (session.item().cols, session.item().rows),
        (200, 50),
        "the release keeps the size until a local action"
    );
    recv_released(&mut events, &session.id).await;
    owner.abort();

    state.hub.note_local_input(&session);
    assert_eq!(
        (session.item().cols, session.item().rows),
        (100, 30),
        "a local keystroke hands the size back"
    );

    let _ = state.hub.kill(&session.id);
}

/// An attach snapshot larger than the connection's byte budget must not make
/// the forwarder ask for a second snapshot: the snapshot's wire bytes are
/// credited to the coalescer, so output produced while it travels arrives as
/// ordinary `out` frames behind it.
#[tokio::test]
async fn attach_passes_the_snapshot_size_to_the_forwarder() {
    let (state, _dir) = test_state();
    let workdir = tempfile::tempdir().expect("workdir");
    let session = spawn_cat(&state.hub, &workdir.path().to_string_lossy());
    // A wide screen plus a full scrollback puts the snapshot well past
    // MAX_BYTES on the wire (5000 rows of 200 columns).
    session.resize(200, 24);
    let mut flood = String::new();
    for _ in 0..6_000 {
        flood.push_str(&"x".repeat(200));
        flood.push_str("\r\n");
    }
    session.ingest_chunk(flood.as_bytes());

    let (out, mut rx) = outbound::channel();
    let mut bridge = RemoteBridge::new(Arc::clone(&state));
    bridge
        .handle_text(
            &serde_json::json!({"t": "attach", "id": session.id}).to_string(),
            &out,
        )
        .await;

    session.ingest_chunk(b"after the snapshot\r\n");

    let mut snapshots = 0;
    let mut saw_out = false;
    for _ in 0..400 {
        if saw_out {
            break;
        }
        let frame = recv_frame(&mut rx, "snapshot or out").await;
        match frame["t"].as_str() {
            Some("snapshot") => snapshots += 1,
            Some("out") => saw_out = true,
            _ => {}
        }
    }
    assert!(saw_out, "output produced during the snapshot still arrives");
    assert_eq!(
        snapshots, 1,
        "exactly one snapshot: the attach snapshot never asks for another"
    );
    bridge.abort();
    let _ = state.hub.kill(&session.id);
}

/// Output dropped while a snapshot drains must not leave a hole: once the
/// queue drains, the forwarder resyncs with a fresh snapshot before live
/// output resumes, so replaying what the client received ends with the hub's
/// screen instead of a gap where the dropped chunks were.
#[tokio::test]
async fn drain_drop_resyncs_client() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(Database::new(&dir.path().join("test.db")).expect("test database"));
    let workdir = tempfile::tempdir().expect("workdir");
    let hub = SessionHub::with_broadcast_capacity(db, "test-host".to_string(), 8);
    let session = spawn_cat(&hub, &workdir.path().to_string_lossy());

    let (tx, mut rx) = outbound::channel();
    let mut coal = SessionCoal::remote();
    let mut next = 0u64;

    // Saturate the connection so the first chunk falls back to a snapshot.
    assert!(tx.push_control("s".repeat(600_000)));
    session.ingest_chunk(b"one\r\n");
    assert!(pump(
        &session,
        &mut next,
        Ok((1, b"one\r\n".to_vec())),
        &tx,
        &mut coal,
        false
    ));
    assert_eq!(next, 1, "the fallback snapshot resumes at the ingested seq");

    // Output arriving while that snapshot drains is dropped but still counted
    // as seen: the hole it leaves must be resynced, never replayed.
    session.ingest_chunk(b"two\r\n");
    assert!(pump(
        &session,
        &mut next,
        Ok((2, b"two\r\n".to_vec())),
        &tx,
        &mut coal,
        false
    ));
    session.ingest_chunk(b"three\r\n");
    assert!(pump(
        &session,
        &mut next,
        Ok((3, b"three\r\n".to_vec())),
        &tx,
        &mut coal,
        false
    ));
    assert_eq!(next, 3, "dropped chunks still advance the forwarder");

    // Drain everything the client received, then keep producing: the next
    // chunk must resync before any live output. The saturation filler is a
    // raw control frame, not JSON: only wire frames count.
    let mut frames: Vec<Value> = Vec::new();
    while let Ok(frame) = rx.try_recv() {
        if frame.starts_with('{') {
            frames.push(json(&frame));
        }
    }
    assert!(
        frames.iter().any(|frame| frame["t"] == "snapshot"),
        "the saturated forwarder sends a snapshot, not the burst"
    );
    assert_eq!(tx.pending(), 0, "the drain empties the queue");

    session.ingest_chunk(b"four\r\n");
    assert!(pump(
        &session,
        &mut next,
        Ok((4, b"four\r\n".to_vec())),
        &tx,
        &mut coal,
        false
    ));
    session.ingest_chunk(b"five\r\n");
    assert!(pump(
        &session,
        &mut next,
        Ok((5, b"five\r\n".to_vec())),
        &tx,
        &mut coal,
        false
    ));
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(flush_coal(&session.id, &tx, &mut coal));
    while let Ok(frame) = rx.try_recv() {
        if frame.starts_with('{') {
            frames.push(json(&frame));
        }
    }

    // The resync snapshot arrives before any later live output.
    let resync = frames
        .iter()
        .rposition(|frame| frame["t"] == "snapshot")
        .expect("a resync snapshot after the drain");
    assert_eq!(
        frames[resync]["seq"], 4,
        "the resync covers everything through the dropped chunks"
    );
    assert!(
        frames[..resync].iter().all(|frame| frame["t"] != "out"),
        "no live output slips out ahead of the resync snapshot"
    );
    assert!(
        frames[resync..].iter().any(|frame| frame["t"] == "out"),
        "live output still resumes after the resync"
    );

    // Replay what the client received into a fresh parser: snapshot, then
    // every out after it. The client must end with the hub's screen.
    let mut snapshot_bytes = Vec::new();
    let mut outs: Vec<Vec<u8>> = Vec::new();
    let mut in_snapshot = false;
    for frame in &frames[resync..] {
        match frame["t"].as_str() {
            Some("snapshot") => in_snapshot = true,
            Some("snapshot_more") => {}
            Some("out") => {
                in_snapshot = false;
                outs.push(data(frame));
                continue;
            }
            other => panic!("unexpected frame after the drain: {other:?}"),
        }
        if in_snapshot {
            snapshot_bytes.extend_from_slice(&data(frame));
            if frame["t"] == "snapshot_more" && frame["last"] == true {
                in_snapshot = false;
            }
        }
    }
    let mut client = HubVt::new_with_callbacks(24, 80, VT_SCROLLBACK_LINES, ());
    client.process(&snapshot_bytes);
    for chunk in &outs {
        client.process(chunk);
    }
    assert_eq!(
        client.screen().contents(),
        session.test_contents().expect("hub contents"),
        "the resynced client ends with the hub's screen, not a hole"
    );
    let _ = hub.kill(&session.id);
}

/// The send pace follows the transport backlog instead of the old fixed
/// 50 ms: a clear link serves a buffered batch at the window, while the same
/// batch with the budget still unsent waits out the backlog-scaled pace.
#[tokio::test]
async fn paced_interval_grows_with_transport_backlog() {
    let (tx, mut rx) = outbound::channel();
    let mut coal = SessionCoal::remote();
    assert_eq!(coal.push_out(&tx, 1, b"x"), PushOut::Buffered);
    assert!(flush_coal("s", &tx, &mut coal));
    assert_eq!(coal.push_out(&tx, 2, b"y"), PushOut::Buffered);
    let clear = coal.next_deadline().expect("buffered output is due");

    // Congestion appears before anything new arrives: the buffered batch
    // waits out the backlog-scaled pace, not the old fixed 50 ms.
    tx.set_transport_backlog(16 * BACKLOG_HOLD);
    coal.note_backlog(tx.transport_backlog());
    let congested = coal.next_deadline().expect("still buffered");
    assert!(
        congested > clear + Duration::from_millis(50),
        "pace {congested:?} must exceed the clear-link deadline {clear:?} by more than the old cap"
    );

    // The link drains: the same batch is due at the window again, then sent.
    tx.set_transport_backlog(0);
    coal.note_backlog(tx.transport_backlog());
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(flush_coal("s", &tx, &mut coal));
    assert_eq!(recv_frame(&mut rx, "leading frame").await["t"], "out");
    let second = recv_frame(&mut rx, "paced frame").await;
    assert_eq!(second["t"], "out");
    assert_eq!(second["seq"], 2, "nothing dropped, nothing resequenced");
}

/// Terminal output during a 4xSHELF_BUDGET download still flushes: the shelf
/// loop parks on the transport gauge instead of feeding a slow link, so the
/// A resume still answers `busy` when both transfer slots are full: the
/// transfer limit runs before any byte is read.
#[tokio::test]
async fn resume_from_part_answers_busy_when_transfers_are_full() {
    let (state, _dir) = test_state();
    let scratch = tempfile::tempdir().expect("scratch");
    let path = scratch.path().join("photo.png");
    std::fs::write(&path, vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        .expect("write source");
    let item = state
        .shelf
        .insert(&path, None, None, "host")
        .expect("shelf insert");

    let mut bridge = RemoteBridge::with_grant(Arc::clone(&state), Grant::All { write: true }, true);
    bridge.set_owner(true);
    let _first = bridge
        .transfers
        .clone()
        .try_acquire_owned()
        .expect("first slot");
    let _second = bridge
        .transfers
        .clone()
        .try_acquire_owned()
        .expect("second slot");
    let (out, mut rx) = outbound::channel();
    bridge.handle_shelf_get("g9".to_string(), item.file_id.clone(), Some(1), &out);
    let refused = recv_frame(&mut rx, "the busy refusal").await;
    assert_eq!(refused["t"], "error");
    assert_eq!(refused["req"], "g9");
    assert_eq!(
        refused["code"], ERR_BUSY,
        "a resume counts against the transfer limit: {refused}"
    );
    bridge.abort();
}

/// terminal is never held for the whole transfer and the bytes reassemble.
#[tokio::test]
async fn terminal_output_flushes_during_a_large_download() {
    let (state, _dir) = test_state();
    // Four times the shelf budget, so the transfer must park mid-file.
    let bytes: Vec<u8> = (0..4 * SHELF_BUDGET)
        .map(|index| (index % 251) as u8)
        .collect();
    let scratch = tempfile::tempdir().expect("scratch");
    let path = scratch.path().join("big.bin");
    std::fs::write(&path, &bytes).expect("write source");
    let item = state
        .shelf
        .insert(&path, None, None, "host")
        .expect("shelf insert");

    let mut bridge = RemoteBridge::with_grant(Arc::clone(&state), Grant::All { write: true }, true);
    bridge.set_owner(true);
    let (out, mut rx) = outbound::channel();
    // The link is already slow when the transfer starts: the shelf task parks
    // at once instead of queueing the whole file behind the backlog.
    out.set_transport_backlog(2 * BACKLOG_HOLD);
    bridge.handle_shelf_get("g1".to_string(), item.file_id.clone(), None, &out);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        out.pending() < SHELF_BUDGET,
        "the shelf parks on the transport gauge, not at the queue budget: {}",
        out.pending()
    );

    // Terminal output arrives mid-download: held while the link is slow, not
    // dropped and never a second snapshot on its own.
    let mut coal = SessionCoal::remote();
    assert_eq!(coal.push_out(&out, 1, b"live terminal"), PushOut::Buffered);
    assert_eq!(coal.next_deadline(), None, "held output has no deadline");
    assert_eq!(coal.take_flush(), None, "held output never flushes");

    // The gauge drains: the hold releases and the terminal frame jumps ahead
    // of the file parts still to come.
    out.set_transport_backlog(0);
    assert_eq!(coal.push_out(&out, 2, b"more"), PushOut::Buffered);
    assert!(flush_coal("s", &out, &mut coal));

    // Drain everything: the terminal frame and every file part arrive, and
    // the parts reassemble byte-for-byte.
    let mut saw_terminal = false;
    let mut saw_last = false;
    let mut parts: Vec<(u32, Vec<u8>)> = Vec::new();
    while !(saw_terminal && saw_last) {
        let frame = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("a frame arrives while draining")
            .expect("channel open");
        let value = json(&frame);
        match value["t"].as_str() {
            Some("file") => {
                assert_eq!(value["req"], "g1");
                if value["last"].as_bool().expect("last flag") {
                    saw_last = true;
                }
                parts.push((
                    value["part"].as_u64().expect("part index") as u32,
                    data(&value),
                ));
            }
            Some("out") => {
                assert_eq!(data(&value), b"live terminalmore");
                saw_terminal = true;
            }
            other => panic!("a download sends file parts, never {other:?}"),
        }
    }
    parts.sort_by_key(|(part, _)| *part);
    for (index, (part, _)) in parts.iter().enumerate() {
        assert_eq!(*part, index as u32, "parts arrive in order with no gaps");
    }
    let reassembled: Vec<u8> = parts.into_iter().flat_map(|(_, chunk)| chunk).collect();
    assert_eq!(reassembled, bytes, "parts reassemble byte-for-byte");
    bridge.abort();
}

/// A download on a slow link neither drops terminal output nor forces a
/// snapshot by itself: file parts park at the shelf budget, an `out` frame
/// injected mid-download jumps ahead of the later parts, and the bytes
/// reassemble.
#[tokio::test]
async fn slow_consumer_terminal_jumps_ahead_of_download() {
    let (state, _dir) = test_state();
    // Four times the shelf budget, so the transfer must park mid-file.
    let bytes: Vec<u8> = (0..4 * SHELF_BUDGET)
        .map(|index| (index % 251) as u8)
        .collect();
    let scratch = tempfile::tempdir().expect("scratch");
    let path = scratch.path().join("big.bin");
    std::fs::write(&path, &bytes).expect("write source");
    let item = state
        .shelf
        .insert(&path, None, None, "host")
        .expect("shelf insert");

    let mut bridge = RemoteBridge::with_grant(Arc::clone(&state), Grant::All { write: true }, true);
    bridge.set_owner(true);
    let (out, mut rx) = outbound::channel();
    bridge.handle_shelf_get("g1".to_string(), item.file_id.clone(), None, &out);

    // The receiver stalls: the transfer fills the budget, then parks instead
    // of queueing the whole file ahead of terminal output.
    tokio::time::timeout(Duration::from_secs(5), async {
        while out.pending() < SHELF_BUDGET {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the download fills the budget while stalled");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        out.pending() <= SHELF_BUDGET + MAX_FRAME_BYTES,
        "parts park at the budget plus one part, not the whole file: {}",
        out.pending()
    );

    // Terminal output arrives mid-download and queues at once: the file task
    // waits, the forwarder never does.
    out.send(out_frame("term", 1, b"live terminal"))
        .expect("terminal output queues during a download");

    // A slow consumer drains one frame at a time; the transfer resumes as
    // the backlog falls.
    let mut order: Vec<&str> = Vec::new();
    let mut parts: Vec<(u32, Vec<u8>)> = Vec::new();
    let mut saw_terminal = false;
    let mut saw_last = false;
    while !(saw_terminal && saw_last) {
        let frame = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("a frame arrives while draining")
            .expect("channel open");
        let value = json(&frame);
        match value["t"].as_str() {
            Some("file") => {
                assert_eq!(value["req"], "g1");
                assert_eq!(value["file_id"], item.file_id.as_str());
                if value["last"].as_bool().expect("last flag") {
                    saw_last = true;
                }
                parts.push((
                    value["part"].as_u64().expect("part index") as u32,
                    data(&value),
                ));
                order.push("file");
            }
            Some("out") => {
                assert_eq!(data(&value), b"live terminal");
                saw_terminal = true;
                order.push("out");
            }
            other => panic!("a download sends file parts, never {other:?}"),
        }
    }
    let term_pos = order
        .iter()
        .position(|kind| *kind == "out")
        .expect("terminal frame");
    assert!(
        term_pos > 0,
        "earlier file parts queued before the injection"
    );
    assert!(
        term_pos < order.len() - 1,
        "later file parts queued after the terminal frame"
    );
    parts.sort_by_key(|(part, _)| *part);
    for (index, (part, _)) in parts.iter().enumerate() {
        assert_eq!(*part, index as u32, "parts arrive in order with no gaps");
    }
    let reassembled: Vec<u8> = parts.into_iter().flat_map(|(_, chunk)| chunk).collect();
    assert_eq!(reassembled, bytes, "parts reassemble byte-for-byte");
    bridge.abort();
}

async fn recv_released(events: &mut tokio::sync::broadcast::Receiver<HubEvent>, id: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(HubEvent::SizeReleased { id: got }) = events.recv().await {
                if got == id {
                    return;
                }
            }
        }
    })
    .await
    .expect("the hub announces the release");
}

fn named_quick_prompt_frame(req: &str, id: &str, name: &str) -> String {
    serde_json::json!({"t": "quick_prompt", "req": req, "id": id, "name": name}).to_string()
}

/// Collect the output a session produces within `window`.
fn drain_output(
    rx: &mut tokio::sync::broadcast::Receiver<(u64, Vec<u8>)>,
    window: Duration,
) -> Vec<u8> {
    let mut seen = Vec::new();
    let deadline = std::time::Instant::now() + window;
    while std::time::Instant::now() < deadline {
        match rx.try_recv() {
            Ok((_, chunk)) => seen.extend_from_slice(&chunk),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    seen
}

fn has_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[tokio::test]
async fn quick_prompts_list_names_and_descriptions_never_bodies() {
    let (state, _dir) = test_state();
    let mut bridge = RemoteBridge::new(state);
    let (out, mut rx) = outbound::channel();

    bridge
        .handle_text(r#"{"t":"quick_prompts","req":"q1"}"#, &out)
        .await;
    let frame = recv_frame(&mut rx, "quick_prompts").await;
    assert_eq!(frame["t"], "quick_prompts");
    assert_eq!(frame["req"], "q1");
    let items = frame["items"].as_array().expect("items is an array");
    let names: Vec<&str> = items.iter().filter_map(|i| i["name"].as_str()).collect();
    assert_eq!(
        &names[..7],
        ["context", "schedule", "save", "graph", "tutor", "recap", "handoff"],
        "built-ins lead, in F5 order"
    );
    for item in items {
        assert!(
            item["description"].is_string(),
            "each item has a description"
        );
        assert!(
            item.get("body").is_none(),
            "bodies stay on the host: {item}"
        );
    }
}

#[tokio::test]
async fn named_quick_prompt_delivers_the_body_and_answers_ok() {
    let (state, _dir) = test_state();
    let session = spawn_cat(&state.hub, "/tmp");
    let (_snapshot, mut output) = session.attach().expect("attach");
    let mut bridge = RemoteBridge::new(Arc::clone(&state));
    let (out, mut rx) = outbound::channel();

    bridge
        .handle_text(&named_quick_prompt_frame("n1", &session.id, "recap"), &out)
        .await;
    let answer = recv_frame(&mut rx, "ok").await;
    assert_eq!(answer["t"], "ok");
    assert_eq!(answer["req"], "n1");
    let echoed = drain_output(&mut output, Duration::from_secs(3));
    assert!(
        has_bytes(&echoed, b"Deliver a recap of this session"),
        "the host delivers the body it read: {echoed:?}"
    );
    let _ = state.hub.kill(&session.id);
}

#[tokio::test]
async fn named_quick_prompt_is_composing_and_writes_nothing_while_input_is_unsent() {
    let (state, _dir) = test_state();
    let session = spawn_cat(&state.hub, "/tmp");
    let (_snapshot, mut output) = session.attach().expect("attach");
    session.write_to_pty(b"typed").expect("type");
    drain_output(&mut output, Duration::from_millis(500));
    let mut bridge = RemoteBridge::new(Arc::clone(&state));
    let (out, mut rx) = outbound::channel();

    bridge
        .handle_text(&named_quick_prompt_frame("n2", &session.id, "recap"), &out)
        .await;
    let refusal = recv_frame(&mut rx, "composing").await;
    assert_eq!(refusal["code"], "composing");
    assert_eq!(refusal["req"], "n2");
    let after = drain_output(&mut output, Duration::from_millis(800));
    assert!(
        !has_bytes(&after, b"Deliver a recap"),
        "a refused quick prompt writes nothing: {after:?}"
    );
    let _ = state.hub.kill(&session.id);
}

#[tokio::test]
async fn named_quick_prompt_unknown_or_missing_is_not_found() {
    let (state, _dir) = test_state();
    let session = spawn_cat(&state.hub, "/tmp");
    let mut bridge = RemoteBridge::new(Arc::clone(&state));
    let (out, mut rx) = outbound::channel();

    bridge
        .handle_text(
            &named_quick_prompt_frame("u1", &session.id, "no-such-prompt"),
            &out,
        )
        .await;
    assert_eq!(recv_frame(&mut rx, "unknown").await["code"], ERR_NOT_FOUND);

    bridge
        .handle_text(
            &named_quick_prompt_frame("m1", "no-such-session", "recap"),
            &out,
        )
        .await;
    let missing = recv_frame(&mut rx, "missing").await;
    assert_eq!(missing["code"], ERR_NOT_FOUND);
    assert_eq!(missing["req"], "m1");
    let _ = state.hub.kill(&session.id);
}

#[tokio::test]
async fn named_quick_prompt_to_an_exited_session_is_forbidden() {
    let (state, _dir) = test_state();
    let session = spawn_cat(&state.hub, "/tmp");
    session.mark_exited_for_test(0);
    let mut bridge = RemoteBridge::new(Arc::clone(&state));
    let (out, mut rx) = outbound::channel();

    bridge
        .handle_text(&named_quick_prompt_frame("e1", &session.id, "recap"), &out)
        .await;
    let refusal = recv_frame(&mut rx, "forbidden").await;
    assert_eq!(refusal["code"], ERR_FORBIDDEN);
    assert_eq!(refusal["message"], "session has exited");
}

#[tokio::test]
async fn guest_outside_its_grant_cannot_send_a_named_quick_prompt() {
    let (state, _dir) = test_state();
    let session = spawn_cat(&state.hub, "/tmp");
    let (_snapshot, mut output) = session.attach().expect("attach");
    let grant = Grant::Sessions(std::collections::HashMap::from([(
        "elsewhere".to_string(),
        true,
    )]));
    let mut guest = RemoteBridge::with_grant(Arc::clone(&state), grant, true);
    let (out, mut rx) = outbound::channel();

    guest
        .handle_text(&named_quick_prompt_frame("g1", &session.id, "recap"), &out)
        .await;
    let refusal = recv_frame(&mut rx, "not_found").await;
    assert_eq!(refusal["code"], ERR_NOT_FOUND);
    let written = drain_output(&mut output, Duration::from_millis(500));
    assert!(
        !has_bytes(&written, b"Deliver a recap"),
        "nothing written: {written:?}"
    );
    let _ = state.hub.kill(&session.id);
}
