//! Outbound queue tests: the byte bound, the snapshot fallback, coalescing and
//! control-frame survival, all in-process (no daemon, no transport).

use super::{terminal_spawn, test_db, test_hub, KillGuard};
use crate::sessions::outbound::{
    self, PushOut, SessionCoal, BACKLOG_HOLD, HELD_MAX, MAX_BYTES, SHELF_BUDGET,
};
use crate::sessions::protocol::{error_frame, hello_frame, ok_frame, snapshot_frame, ERR_INTERNAL};
use crate::sessions::ws::{flush_coal, forward_recv};

fn json(frame: &str) -> serde_json::Value {
    serde_json::from_str(frame).expect("frame is JSON")
}

/// A slow consumer that never drains gets at most the byte bound plus one
/// fresh snapshot, never the whole 16 MiB burst.
#[test]
fn a_slow_consumer_gets_the_bound_plus_one_snapshot_not_the_whole_burst() {
    const BURST: usize = 16 * 1024 * 1024;
    let (tx, mut rx) = outbound::channel();
    let mut coal = SessionCoal::local();
    let chunk = vec![b'x'; 4096];
    let mut seq = 0u64;
    for _ in 0..(BURST / chunk.len()) {
        seq += 1;
        match coal.push_out(&tx, seq, &chunk) {
            PushOut::NeedSnapshot => {
                coal.mark_snapshot_sent();
                assert!(tx.push_control(snapshot_frame("s", 80, 24, seq, b"fresh")));
            }
            PushOut::Buffered => {
                flush_coal("s", &tx, &mut coal);
            }
            PushOut::Dropped => {}
        }
    }

    let mut out_bytes = 0;
    let mut snapshot_bytes = 0;
    let mut snapshots = 0;
    let mut out_seqs = Vec::new();
    while let Ok(frame) = rx.try_recv() {
        let value = json(&frame);
        match value["t"].as_str() {
            Some("out") => {
                out_bytes += frame.len();
                out_seqs.push(value["seq"].as_u64().expect("out seq"));
            }
            Some("snapshot") => {
                snapshot_bytes += frame.len();
                snapshots += 1;
            }
            other => panic!("unexpected frame before the snapshot: {other:?}"),
        }
    }

    assert_eq!(snapshots, 1, "one fallback snapshot, not one per chunk");
    assert!(
        out_bytes <= MAX_BYTES,
        "queued out bytes {out_bytes} exceed the {MAX_BYTES} bound"
    );
    assert!(
        out_bytes + snapshot_bytes < BURST / 4,
        "a slow consumer must not receive the burst ({out_bytes} + {snapshot_bytes} of {BURST})"
    );
    assert!(
        out_seqs.windows(2).all(|pair| pair[0] <= pair[1]),
        "out seq stays monotonic while the queue saturates"
    );
}

/// A queue that stops draining for longer than the stale window forces a
/// snapshot even though it is far below the byte bound: fresh, low-rate output
/// must not keep piling up behind a stalled link.
#[tokio::test]
async fn a_stalled_queue_falls_back_to_a_snapshot_after_half_a_second() {
    let (tx, _rx) = outbound::channel();
    let mut coal = SessionCoal::local();
    let chunk = vec![b'x'; 12 * 1024];
    assert_eq!(coal.push_out(&tx, 1, &chunk), PushOut::Buffered);
    assert!(flush_coal("s", &tx, &mut coal));
    assert!(tx.pending() > 0, "the flushed frame is still queued");
    tokio::time::sleep(std::time::Duration::from_millis(550)).await;
    assert_eq!(
        coal.push_out(&tx, 2, &chunk),
        PushOut::NeedSnapshot,
        "a queue that has not drained for 500 ms forces a snapshot"
    );
}

/// Control frames (`hello`, `ok`, `error`) are queued even while output is
/// saturated and the snapshot fallback is in flight.
#[test]
fn control_frames_survive_a_saturated_output_queue() {
    let (tx, mut rx) = outbound::channel();
    let mut coal = SessionCoal::local();
    let chunk = vec![b'x'; 12 * 1024];
    let mut seq = 0u64;
    let mut saturated = false;
    for _ in 0..200 {
        seq += 1;
        match coal.push_out(&tx, seq, &chunk) {
            PushOut::NeedSnapshot => {
                coal.mark_snapshot_sent();
                saturated = true;
                break;
            }
            PushOut::Buffered | PushOut::Dropped => {
                flush_coal("s", &tx, &mut coal);
            }
        }
    }
    assert!(saturated, "output eventually saturates the connection");
    assert!(tx.pending() > 0, "frames are still queued");

    assert!(tx.push_control(hello_frame("host", &[], false)));
    assert!(tx.push_control(ok_frame("r1")));
    assert!(tx.push_control(error_frame(Some("r2"), ERR_INTERNAL, "boom")));

    // Simulate the forwarder's fallback, then the next chunk is dropped.
    seq += 1;
    let _ = coal.push_out(&tx, seq, &chunk);
    coal.mark_snapshot_sent();
    seq += 1;
    assert_eq!(
        coal.push_out(&tx, seq, &chunk),
        PushOut::Dropped,
        "output stays dropped while a snapshot is in flight"
    );

    let mut kinds = Vec::new();
    while let Ok(frame) = rx.try_recv() {
        kinds.push(json(&frame)["t"].as_str().unwrap_or("").to_string());
    }
    for kind in ["hello", "ok", "error"] {
        assert!(
            kinds.iter().any(|seen| seen == kind),
            "control frame '{kind}' was dropped under saturation: {kinds:?}"
        );
    }
}

/// The TUI hub's `forward_recv` path applies the same bound: a real hub
/// session fed faster than the consumer drains coalesces and falls back.
#[tokio::test]
async fn the_tui_hub_path_applies_the_same_output_bound() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let hub = test_hub(&db);
    let (session, _guard) = KillGuard::spawn(
        &hub,
        &terminal_spawn("cat", &workdir.path().to_string_lossy()),
    );

    let (tx, mut rx) = outbound::channel();
    let mut coal = SessionCoal::local();
    let mut next = 0u64;
    let chunk = vec![b'y'; 4096];
    for _ in 0..400 {
        let seq = next + 1;
        session.ingest_chunk(&chunk);
        assert!(forward_recv(
            &session,
            &mut next,
            Ok((seq, chunk.clone())),
            &tx,
            &mut coal
        ));
        flush_coal(&session.id, &tx, &mut coal);
    }
    // One more chunk, in case the fallback had not fired yet.
    let seq = next + 1;
    session.ingest_chunk(&chunk);
    assert!(forward_recv(
        &session,
        &mut next,
        Ok((seq, chunk)),
        &tx,
        &mut coal
    ));

    let mut out_bytes = 0;
    let mut snapshot_seq = None;
    let mut last_out_seq = 0;
    let mut snapshots = 0;
    while let Ok(frame) = rx.try_recv() {
        let value = json(&frame);
        match value["t"].as_str() {
            Some("out") => {
                out_bytes += frame.len();
                last_out_seq = value["seq"].as_u64().expect("out seq");
            }
            Some("snapshot") => {
                snapshots += 1;
                snapshot_seq = value["seq"].as_u64();
            }
            other => panic!("unexpected frame: {other:?}"),
        }
    }

    assert_eq!(snapshots, 1, "the hub connection falls back exactly once");
    assert!(
        out_bytes <= MAX_BYTES + 24 * 1024,
        "the hub connection queued {out_bytes} bytes past a {MAX_BYTES} bound"
    );
    let snapshot_seq = snapshot_seq.expect("a fallback snapshot");
    assert!(
        snapshot_seq >= last_out_seq,
        "the snapshot ({snapshot_seq}) resumes at or after the last out ({last_out_seq})"
    );
}

/// Drain every `out` frame's decoded payload.
fn out_payloads(rx: &mut outbound::ConnRx) -> Vec<Vec<u8>> {
    use base64::Engine as _;
    let mut payloads = Vec::new();
    while let Ok(frame) = rx.try_recv() {
        let value = json(&frame);
        assert_eq!(value["t"], "out", "only out frames expected: {frame}");
        let data = value["data"].as_str().expect("out data");
        payloads.push(
            base64::engine::general_purpose::STANDARD
                .decode(data)
                .expect("base64 data"),
        );
    }
    payloads
}

/// The first chunk after an idle spell is due at once: a keystroke echo is
/// never held back by the coalescing window, on either transport.
#[test]
fn the_first_chunk_after_idle_flushes_immediately() {
    for mut coal in [
        SessionCoal::local(),
        SessionCoal::remote(),
        SessionCoal::with_window(std::time::Duration::from_secs(60), None),
    ] {
        let (tx, mut rx) = outbound::channel();
        assert_eq!(coal.push_out(&tx, 1, b"k"), PushOut::Buffered);
        assert!(
            coal.next_deadline()
                .is_some_and(|at| at <= std::time::Instant::now()),
            "an idle coalescer's first chunk is due now"
        );
        assert!(flush_coal("s", &tx, &mut coal));
        assert_eq!(out_payloads(&mut rx), vec![b"k".to_vec()]);
    }
}

/// Output that follows a leading-edge send within the window is batched and
/// leaves together when the window closes.
#[tokio::test]
async fn output_after_a_leading_send_is_coalesced_for_the_window() {
    let window = std::time::Duration::from_millis(40);
    let (tx, mut rx) = outbound::channel();
    let mut coal = SessionCoal::with_window(window, None);
    assert_eq!(coal.push_out(&tx, 1, b"a"), PushOut::Buffered);
    assert!(flush_coal("s", &tx, &mut coal));
    assert_eq!(coal.push_out(&tx, 2, b"b"), PushOut::Buffered);
    assert_eq!(coal.push_out(&tx, 3, b"c"), PushOut::Buffered);
    assert!(flush_coal("s", &tx, &mut coal));
    assert_eq!(
        out_payloads(&mut rx),
        vec![b"a".to_vec()],
        "trailing output waits for the window"
    );

    tokio::time::sleep(window + std::time::Duration::from_millis(5)).await;
    assert!(flush_coal("s", &tx, &mut coal));
    assert_eq!(out_payloads(&mut rx), vec![b"bc".to_vec()]);

    // Quiet for a whole window again: the next chunk leads immediately.
    tokio::time::sleep(window + std::time::Duration::from_millis(5)).await;
    assert_eq!(coal.push_out(&tx, 4, b"d"), PushOut::Buffered);
    assert!(flush_coal("s", &tx, &mut coal));
    assert_eq!(out_payloads(&mut rx), vec![b"d".to_vec()]);
}

/// The remote rate cap still spaces frames, but the first frame after a lull
/// longer than the cap goes out at once instead of waiting a window.
#[tokio::test]
async fn the_remote_rate_cap_lets_the_first_frame_after_a_lull_through() {
    let (tx, mut rx) = outbound::channel();
    let mut coal = SessionCoal::remote();
    assert_eq!(coal.push_out(&tx, 1, b"x"), PushOut::Buffered);
    assert!(flush_coal("s", &tx, &mut coal));
    assert_eq!(coal.push_out(&tx, 2, b"y"), PushOut::Buffered);
    assert!(flush_coal("s", &tx, &mut coal));
    assert_eq!(
        out_payloads(&mut rx),
        vec![b"x".to_vec()],
        "a second frame right away is held by the rate cap"
    );
    let deadline = coal.next_deadline().expect("buffered output");
    assert!(
        deadline >= std::time::Instant::now() + std::time::Duration::from_millis(20),
        "the held frame waits for the rate cap"
    );

    tokio::time::sleep(outbound::REMOTE_MIN_INTERVAL + std::time::Duration::from_millis(5)).await;
    assert!(flush_coal("s", &tx, &mut coal));
    assert_eq!(out_payloads(&mut rx), vec![b"y".to_vec()]);

    tokio::time::sleep(outbound::REMOTE_MIN_INTERVAL + std::time::Duration::from_millis(5)).await;
    assert_eq!(coal.push_out(&tx, 3, b"z"), PushOut::Buffered);
    assert!(flush_coal("s", &tx, &mut coal));
    assert_eq!(out_payloads(&mut rx), vec![b"z".to_vec()]);
}

/// An attach snapshot larger than the whole byte budget must not make the
/// first output chunk ask for a second snapshot: the forwarder credits the
/// snapshot's wire bytes, so output queues behind it.
#[test]
fn an_attach_snapshot_over_budget_does_not_ask_for_another() {
    let (tx, _rx) = outbound::channel();
    let mut coal = SessionCoal::remote();
    // The measured fistulina attach: 771,888 wire bytes still queued.
    assert!(tx.push_control("s".repeat(771_888)));
    coal.allow_snapshot(771_888);
    assert_eq!(
        coal.push_out(&tx, 1, b"live output"),
        PushOut::Buffered,
        "output behind an over-budget snapshot queues, not snapshots again"
    );
}

/// The allowance excuses only the snapshot's own bytes: output that would
/// take the queue past the budget on top of them still falls back.
#[test]
fn output_over_budget_beyond_the_allowance_still_asks_for_a_snapshot() {
    let (tx, _rx) = outbound::channel();
    let mut coal = SessionCoal::remote();
    assert!(tx.push_control("s".repeat(600_000)));
    coal.allow_snapshot(100_000);
    let chunk = vec![b'x'; 300_000];
    assert_eq!(
        coal.push_out(&tx, 1, &chunk),
        PushOut::NeedSnapshot,
        "600,000 pending less a 100,000 allowance plus this chunk is over budget"
    );
}

/// The allowance tracks the queue down: once the snapshot has drained, the
/// stale-window fallback is armed again instead of staying disabled.
#[tokio::test]
async fn a_shrinking_queue_shrinks_the_allowance() {
    let (tx, mut rx) = outbound::channel();
    let mut coal = SessionCoal::remote();
    assert!(tx.push_control("s".repeat(600_000)));
    coal.allow_snapshot(600_000);
    assert_eq!(coal.push_out(&tx, 1, b"live"), PushOut::Buffered);

    // The snapshot drains; the next push pins the allowance at the empty
    // queue's size.
    while rx.try_recv().is_ok() {}
    assert_eq!(tx.pending(), 0);
    assert_eq!(coal.push_out(&tx, 2, b"next"), PushOut::Buffered);

    // A queue that now stalls past the stale window falls back again: had
    // the allowance stayed at 600,000 the stale check would still be off.
    assert!(tx.push_control("z".repeat(100)));
    tokio::time::sleep(std::time::Duration::from_millis(550)).await;
    assert_eq!(
        coal.push_out(&tx, 3, b"more"),
        PushOut::NeedSnapshot,
        "the allowance shrank with the queue, re-arming the stale fallback"
    );
}

/// While a snapshot is in flight, output is dropped only until the
/// transport's own backlog falls below half the budget — the gauge is what
/// the serve loop's refresh keeps honest.
#[test]
fn dropped_output_resumes_once_the_gauge_falls() {
    let (tx, _rx) = outbound::channel();
    let mut coal = SessionCoal::remote();
    assert!(tx.push_control("s".repeat(1_024)));
    tx.set_transport_backlog(578_916);
    coal.mark_snapshot_sent();
    assert_eq!(
        coal.push_out(&tx, 1, b"lost"),
        PushOut::Dropped,
        "the transport gauge keeps the queue over half the budget"
    );
    tx.set_transport_backlog(0);
    assert_eq!(
        coal.push_out(&tx, 2, b"live"),
        PushOut::NeedSnapshot,
        "the dropped chunk left a hole: resync once the gauge falls, not live output"
    );
    // The resync snapshot goes out and nothing else was dropped after it:
    // output queues behind it instead of asking for another snapshot.
    coal.mark_snapshot_sent();
    assert_eq!(
        coal.push_out(&tx, 3, b"live"),
        PushOut::Buffered,
        "after the resync no further snapshot is requested while draining"
    );
}

/// A shelf-download waiter parks while the queue holds its budget and wakes
/// on a single drain: backpressure without polling.
#[tokio::test]
async fn a_budget_waiter_parks_at_cap_and_wakes_on_one_recv() {
    let (tx, mut rx) = outbound::channel();
    assert!(tx.push_control("x".repeat(SHELF_BUDGET)));
    assert!(tx.pending() >= SHELF_BUDGET);
    let waiter = tokio::spawn({
        let tx = tx.clone();
        async move { tx.wait_for_budget(SHELF_BUDGET).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!waiter.is_finished(), "the waiter parks while over budget");
    rx.recv().await.expect("one queued frame");
    tokio::time::timeout(std::time::Duration::from_secs(5), waiter)
        .await
        .expect("the waiter wakes after one drain")
        .expect("waiter panicked");
    // Under budget the wait is a no-op.
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tx.wait_for_budget(SHELF_BUDGET),
    )
    .await
    .expect("no wait under budget");
    // A closed connection never parks, even over budget.
    let (closed_tx, closed_rx) = outbound::channel();
    assert!(closed_tx.push_control("y".repeat(SHELF_BUDGET)));
    drop(closed_rx);
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        closed_tx.wait_for_budget(SHELF_BUDGET),
    )
    .await
    .expect("a closed connection never parks");
}

/// A falling transport gauge wakes the waiter too: that is the serve loop's
/// refresh path, for links whose receiver never drains in-process.
#[tokio::test]
async fn a_falling_transport_gauge_wakes_the_waiter() {
    let (tx, _rx) = outbound::channel();
    assert!(tx.push_control("q".repeat(SHELF_BUDGET - 1024)));
    tx.set_transport_backlog(2048);
    assert!(tx.pending() >= SHELF_BUDGET);
    let waiter = tokio::spawn({
        let tx = tx.clone();
        async move { tx.wait_for_budget(SHELF_BUDGET).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!waiter.is_finished(), "the gauge holds the waiter parked");
    // A rising gauge wakes nobody: the budget only grew.
    tx.set_transport_backlog(4096);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(
        !waiter.is_finished(),
        "a rising gauge must not wake the waiter"
    );
    tx.set_transport_backlog(0);
    tokio::time::timeout(std::time::Duration::from_secs(5), waiter)
        .await
        .expect("the falling gauge wakes the waiter")
        .expect("waiter panicked");
}

/// A slow link holds remote output off-queue while the transport backlog tops
/// the hold level: nothing is due, nothing flushes, nothing is even queued —
/// a keystroke echo waits behind nothing. The moment the gauge drains, the
/// next chunk releases the hold and everything leaves at once.
#[test]
fn slow_link_holds_remote_output_until_the_backlog_drains() {
    let (tx, mut rx) = outbound::channel();
    let mut coal = SessionCoal::remote();
    tx.set_transport_backlog(2 * BACKLOG_HOLD);
    assert_eq!(coal.push_out(&tx, 1, b"echo"), PushOut::Buffered);
    assert_eq!(coal.next_deadline(), None, "held output has no deadline");
    assert_eq!(coal.take_flush(), None, "held output never flushes");
    assert!(
        rx.try_recv().is_err(),
        "held output queues nothing behind the backlog"
    );

    tx.set_transport_backlog(0);
    assert_eq!(coal.push_out(&tx, 2, b"key"), PushOut::Buffered);
    let deadline = coal.next_deadline().expect("released output is due");
    assert!(
        deadline <= std::time::Instant::now(),
        "released output leaves at once, not after a window"
    );
    let (seq, data) = coal.take_flush().expect("released output flushes");
    assert_eq!(seq, 2, "the hold tracks the latest seq");
    assert_eq!(data, b"echokey".to_vec());
}

/// The local connection has no backlog gate: a high transport gauge never
/// holds its output, so loopback behaves exactly as before.
#[test]
fn local_output_ignores_the_transport_backlog() {
    let (tx, mut rx) = outbound::channel();
    let mut coal = SessionCoal::local();
    tx.set_transport_backlog(2 * BACKLOG_HOLD);
    assert_eq!(coal.push_out(&tx, 1, b"echo"), PushOut::Buffered);
    assert!(flush_coal("s", &tx, &mut coal));
    assert_eq!(out_payloads(&mut rx), vec![b"echo".to_vec()]);
}

/// Held output past the cap is replaced by a snapshot, and a snapshot already
/// in flight never draws a second one: more output holds until the drain.
#[tokio::test]
async fn held_output_past_the_cap_falls_back_to_a_snapshot() {
    let (tx, _rx) = outbound::channel();
    let mut coal = SessionCoal::remote();
    tx.set_transport_backlog(2 * BACKLOG_HOLD);
    let chunk = vec![b'x'; 8 * 1024];
    for seq in 1..=(HELD_MAX / chunk.len()) as u64 {
        assert_eq!(coal.push_out(&tx, seq, &chunk), PushOut::Buffered);
    }
    assert_eq!(
        coal.push_out(&tx, 99, &chunk),
        PushOut::NeedSnapshot,
        "past {HELD_MAX} held bytes the client resyncs from a snapshot"
    );

    coal.mark_snapshot_sent();
    assert_eq!(
        coal.push_out(&tx, 100, b"more"),
        PushOut::Buffered,
        "no second snapshot on top of the one in flight"
    );
    assert_eq!(coal.next_deadline(), None);

    tx.set_transport_backlog(0);
    assert_eq!(coal.push_out(&tx, 101, b"live"), PushOut::Buffered);
    let (seq, data) = coal.take_flush().expect("released output flushes");
    assert_eq!(seq, 101);
    assert_eq!(data, b"morelive".to_vec());
}

/// The remote pace follows the transport backlog: nothing on a clear link,
/// ~200 ms with the whole budget still unsent, monotonic between.
#[test]
fn remote_pace_follows_the_transport_backlog() {
    assert_eq!(
        SessionCoal::remote_pace(0),
        std::time::Duration::ZERO,
        "a fast link sends at once"
    );
    assert_eq!(
        SessionCoal::remote_pace(BACKLOG_HOLD),
        std::time::Duration::ZERO
    );
    assert_eq!(
        SessionCoal::remote_pace(MAX_BYTES),
        std::time::Duration::from_millis(200)
    );
    let mid = SessionCoal::remote_pace(MAX_BYTES / 2);
    assert!(
        mid > std::time::Duration::ZERO && mid < std::time::Duration::from_millis(200),
        "the pace scales with the backlog: {mid:?}"
    );
}

/// On a fast link the second frame waits only for the coalescing window, not
/// the old fixed 50 ms cap: it flushes well inside 50 ms of the first send.
#[tokio::test]
async fn fast_link_remote_output_waits_only_for_the_window() {
    let (tx, mut rx) = outbound::channel();
    let mut coal = SessionCoal::remote();
    assert_eq!(coal.push_out(&tx, 1, b"x"), PushOut::Buffered);
    assert!(flush_coal("s", &tx, &mut coal));
    assert_eq!(coal.push_out(&tx, 2, b"y"), PushOut::Buffered);
    assert!(flush_coal("s", &tx, &mut coal), "the window still batches");
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert!(flush_coal("s", &tx, &mut coal));
    assert_eq!(
        out_payloads(&mut rx),
        vec![b"x".to_vec(), b"y".to_vec()],
        "no 50 ms cap on a fast link"
    );
}

/// Output dropped while a snapshot drains leaves a hole the client can never
/// fill from live frames: once the queue drains, the next chunk must ask for
/// a fresh snapshot first — and while the connection stays slow, output stays
/// dropped instead of asking for snapshots again and again.
#[test]
fn dropped_output_forces_snapshot_before_live() {
    let (tx, mut rx) = outbound::channel();
    let mut coal = SessionCoal::remote();
    assert!(tx.push_control("s".repeat(1_024)));
    tx.set_transport_backlog(578_916);
    coal.mark_snapshot_sent();
    assert_eq!(
        coal.push_out(&tx, 1, b"lost"),
        PushOut::Dropped,
        "output arriving while the snapshot drains is dropped"
    );

    // The snapshot and the filler drain; the hole they leave behind must be
    // closed by a snapshot before any live output.
    tx.set_transport_backlog(0);
    while rx.try_recv().is_ok() {}
    assert_eq!(tx.pending(), 0);
    assert_eq!(
        coal.push_out(&tx, 2, b"live"),
        PushOut::NeedSnapshot,
        "after dropped output drained, the next chunk resyncs with a snapshot"
    );

    // The forwarder sends that snapshot and stays quiet while slow: dropped
    // output, never a second snapshot on top of the one in flight.
    coal.mark_snapshot_sent();
    assert!(tx.push_control("s".repeat(MAX_BYTES)));
    assert_eq!(
        coal.push_out(&tx, 3, b"later"),
        PushOut::Dropped,
        "while the fresh snapshot is in flight output is dropped, not snapshotted"
    );
    assert_eq!(
        coal.push_out(&tx, 4, b"later"),
        PushOut::Dropped,
        "no repeated snapshots while the connection stays slow"
    );
}
