//! Tests for one-line failed WebRTC attempt diagnostic logging.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tracing::instrument::WithSubscriber as _;
use tracing::Level;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::Layer;

use super::connection::{serve, Control, DevicePeers, PeerSession, WatchdogConfig};
use super::peer::{self, dispatch_local_candidate, PeerEvent, EVENT_QUEUE};
use super::peer_attempt::{
    classify, count_sendable_sdp_candidates, AddressFamily, AttemptStats, CandidateType,
    SelectedPair,
};
use super::relay::ConnectionRegistry;
use super::signaling::IceCandidate;
use super::trust::Grant;
use crate::db::Database;
use crate::sessions::ws::SessionsState;
use crate::sessions::SessionHub;

const SAMPLE_HOST_V4: &str =
    "candidate:1 1 udp 2122260223 192.168.44.77 54321 typ host generation 0 ufrag secretUfragVal pwd secretPwdVal";
const SAMPLE_SRFLX_V4: &str =
    "candidate:2 1 udp 1686052607 203.0.113.99 41234 typ srflx raddr 192.168.44.77 rport 54321 username turnUser credential turnCred";
const SAMPLE_RELAY_V6: &str =
    "a=candidate:3 1 udp 41885439 2001:db8::42 58000 typ relay raddr 198.51.100.7 rport 3478";

#[derive(Clone, Default)]
struct InfoCapture(Arc<Mutex<Vec<String>>>);

impl<S: tracing::Subscriber> Layer<S> for InfoCapture {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        if *event.metadata().level() != Level::INFO {
            return;
        }
        struct MsgVisitor(String);
        impl tracing::field::Visit for MsgVisitor {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    self.0 = format!("{value:?}");
                }
            }
            fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
                if field.name() == "message" {
                    self.0 = value.to_string();
                }
            }
        }
        let mut visitor = MsgVisitor(String::new());
        event.record(&mut visitor);
        if !visitor.0.is_empty() {
            if let Ok(mut guard) = self.0.lock() {
                guard.push(visitor.0);
            }
        }
    }
}

fn starts_with_ipv4(bytes: &[u8]) -> bool {
    let mut i = 0;
    for octet in 0..4 {
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == start || i - start > 3 {
            return false;
        }
        if octet < 3 {
            if bytes.get(i) != Some(&b'.') {
                return false;
            }
            i += 1;
        }
    }
    true
}

fn contains_ipv4(text: &str) -> bool {
    let bytes = text.as_bytes();
    (0..bytes.len()).any(|start| starts_with_ipv4(&bytes[start..]))
}

fn contains_colon_digits(text: &str) -> bool {
    text.as_bytes()
        .windows(2)
        .any(|w| w[0] == b':' && w[1].is_ascii_digit())
}

fn assert_redacted(line: &str) {
    assert!(!contains_ipv4(line), "line leaked an IPv4 address: {line}");
    assert!(
        !contains_colon_digits(line),
        "line leaked :port or IPv6: {line}"
    );
    assert!(!line.contains("::"), "line leaked IPv6 address: {line}");
    for forbidden in [
        "ufrag",
        "pwd",
        "username",
        "credential",
        "192.168",
        "203.0.113",
        "198.51.100",
        "2001:db8",
        "54321",
        "41234",
        "58000",
        "3478",
        "secretUfragVal",
        "secretPwdVal",
        "turnUser",
        "turnCred",
    ] {
        assert!(
            !line.contains(forbidden),
            "line leaked forbidden text `{forbidden}`: {line}"
        );
    }
}

fn assert_has_all_fields(line: &str) {
    for field in [
        "offer_to_answer_ms=",
        "answer_to_close_ms=",
        "local=host(v4=",
        "srflx(v4=",
        "relay(v4=",
        "remote=host(v4=",
        "local_sent=",
        "local_dropped=",
        "remote_failed=",
        "pairs_tried=",
        "pair_changes=",
        "pair_selected=",
        "remote_early_kept=",
        "remote_early_lost=",
        "remote_after_close=",
        "local_in_grace=",
        "local_after_grace=",
        "in_answer=host(",
        "trickled=host(",
        "last_local_ms=",
        "reason=\"",
    ] {
        assert!(
            line.contains(field),
            "line missing required field `{field}`: {line}"
        );
    }
}

fn test_session(
    host_peer: peer::Peer,
    device_id: &str,
    from: &str,
) -> (
    PeerSession,
    mpsc::UnboundedSender<super::connection::Control>,
    mpsc::UnboundedReceiver<(String, serde_json::Value)>,
    tempfile::TempDir,
) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(Database::new(&dir.path().join("test.db")).expect("db"));
    let hub = SessionHub::with_broadcast_capacity(db, "test-host".to_string(), 64);
    let state = SessionsState::for_test(hub, "token".to_string());
    let peers = DevicePeers::default();
    let connections = ConnectionRegistry::default();
    let token = connections.register(device_id);
    let (control_tx, control_rx) = mpsc::unbounded_channel();
    assert!(peers.register(device_id, from, Arc::clone(&token), control_tx.clone()));
    let (signal_tx, signal_rx) = mpsc::unbounded_channel();
    let stats = host_peer.attempt_stats();
    let session = PeerSession {
        peer: host_peer,
        device_id: device_id.to_string(),
        state,
        peers,
        connections,
        token,
        control: control_rx,
        signal: signal_tx,
        from: from.to_string(),
        grant: Grant::All { write: true },
        can_upload: true,
        owner: true,
        data_dir: dir.path().to_path_buf(),
        max_frame: super::connection::MAX_CHANNEL_FRAME,
        stats,
    };
    (session, control_tx, signal_rx, dir)
}

#[test]
fn classify_parses_types_and_families_without_leaking_addresses() {
    assert_eq!(
        classify(SAMPLE_HOST_V4),
        (CandidateType::Host, AddressFamily::V4)
    );
    assert_eq!(
        classify(SAMPLE_SRFLX_V4),
        (CandidateType::Srflx, AddressFamily::V4)
    );
    assert_eq!(
        classify(SAMPLE_RELAY_V6),
        (CandidateType::Relay, AddressFamily::V6)
    );
    assert_eq!(
        classify("candidate:9 1 udp 2122260223 abcdef.local 9999 typ host"),
        (CandidateType::Host, AddressFamily::Unknown)
    );
    assert_eq!(
        classify("candidate:9 1 udp 100 10.0.0.1 9999 typ prflx"),
        (CandidateType::Other, AddressFamily::V4)
    );
    assert_eq!(
        classify("not a candidate"),
        (CandidateType::Other, AddressFamily::Unknown)
    );
}

#[tokio::test]
async fn stub_never_opens_logs_one_line_with_every_field_and_no_secrets() {
    let (offer_sdp, device) = peer::device_side::DeviceSide::offer()
        .await
        .expect("device offer");
    let (_answer_sdp, host_peer) =
        peer::Peer::answer_offer_for_loopback_tests(Vec::new(), &offer_sdp)
            .await
            .expect("host answer");
    drop(device);

    let now = Instant::now();
    host_peer.set_offer_at(now - Duration::from_millis(80));
    host_peer.mark_answer_sent(now - Duration::from_millis(20));
    if let Ok(mut guard) = host_peer.stats.lock() {
        let (typ, family) = classify(SAMPLE_RELAY_V6);
        guard.record_local_created(typ, family, now);
        guard.local_dropped = 2;
        guard.record_remote_attempt_at(SAMPLE_HOST_V4, true, now);
        guard.record_remote_attempt_at(SAMPLE_SRFLX_V4, false, now);
    }

    let (mut session, control_tx, _signal_rx, _dir) =
        test_session(host_peer, "dev-never-opens", "d:stub");
    let _ = control_tx.send(super::connection::Control::Ice(
        IceCandidate::bare(SAMPLE_HOST_V4.to_string()),
        Instant::now(),
    ));
    let capture = InfoCapture::default();
    let subscriber = tracing_subscriber::registry().with(capture.clone());
    let config = WatchdogConfig {
        tick: Duration::from_millis(50),
        disconnect_grace: Duration::from_millis(100),
        open_grace: Duration::from_millis(150),
    };
    serve(&mut session, config)
        .with_subscriber(subscriber)
        .await;

    let lines: Vec<String> = capture
        .0
        .lock()
        .expect("capture lock")
        .iter()
        .filter(|line| line.starts_with("remote: attempt failed "))
        .cloned()
        .collect();
    assert_eq!(lines.len(), 1, "expected exactly one line, got: {lines:?}");
    let line = &lines[0];
    assert_has_all_fields(line);
    assert_redacted(line);
    assert!(
        line.contains("local_dropped=2"),
        "expected dropped count in: {line}"
    );
    assert!(
        line.contains("remote_failed=1"),
        "expected failed count in: {line}"
    );
    assert!(
        line.contains("local_after_grace=1"),
        "expected late local count in: {line}"
    );
    assert!(
        line.contains("pair_selected=none"),
        "expected unselected pair in: {line}"
    );
    for timing in [
        "offer_to_answer_ms=",
        "answer_to_close_ms=",
        "last_local_ms=",
    ] {
        assert!(
            !line.contains(&format!("{timing}none")),
            "expected numeric {timing} in: {line}"
        );
    }
}

#[tokio::test]
async fn opened_peer_writes_no_attempt_failed_line() {
    let (offer_sdp, device) = peer::device_side::DeviceSide::offer()
        .await
        .expect("device offer");
    let (answer_sdp, host_peer) =
        peer::Peer::answer_offer_for_loopback_tests(Vec::new(), &offer_sdp)
            .await
            .expect("host answer");
    let device = Arc::new(device);
    device.accept(&answer_sdp).await.expect("accept answer");

    let (mut session, control_tx, mut signal_rx, _dir) =
        test_session(host_peer, "dev-opens", "d:open");
    let token = Arc::clone(&session.token);
    let trickle = {
        let device = Arc::clone(&device);
        tokio::spawn(async move {
            while let Some((_from, body)) = signal_rx.recv().await {
                if let Some(candidate) = super::signaling::ice_candidate(&body) {
                    let _ = device.add_candidate(&candidate.candidate).await;
                }
            }
        })
    };

    let capture = InfoCapture::default();
    let subscriber = tracing_subscriber::registry().with(capture.clone());
    let serve_task = tokio::spawn(
        async move {
            let config = WatchdogConfig {
                tick: Duration::from_millis(50),
                disconnect_grace: Duration::from_secs(5),
                open_grace: Duration::from_secs(10),
            };
            serve(&mut session, config).await;
        }
        .with_subscriber(subscriber),
    );

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut saw_hello = false;
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(200), device.next()).await {
            Ok(Some(peer::device_side::DeviceEvent::Frame(bytes)))
                if String::from_utf8_lossy(&bytes).contains("\"hello\"") =>
            {
                saw_hello = true;
                break;
            }
            Ok(Some(peer::device_side::DeviceEvent::Candidate(cand))) => {
                let _ = control_tx.send(super::connection::Control::Ice(
                    IceCandidate::bare(cand),
                    Instant::now(),
                ));
            }
            Ok(None) => break,
            _ => {}
        }
    }
    assert!(saw_hello, "loopback peer never opened and greeted");
    token.cancel();
    serve_task.await.expect("serve task");
    trickle.abort();

    let attempt_lines: Vec<String> = capture
        .0
        .lock()
        .expect("capture lock")
        .iter()
        .filter(|line| line.contains("attempt failed"))
        .cloned()
        .collect();
    assert!(
        attempt_lines.is_empty(),
        "opened peer must not emit attempt-failed line, got: {attempt_lines:?}"
    );
}

#[test]
fn full_event_queue_counts_local_candidate_as_dropped() {
    let (tx, _rx) = mpsc::channel(EVENT_QUEUE);
    for _ in 0..EVENT_QUEUE {
        tx.try_send(PeerEvent::Open).expect("fill queue");
    }
    let stats = Mutex::new(AttemptStats::default());
    dispatch_local_candidate(&tx, &stats, SAMPLE_HOST_V4.to_string());
    let guard = stats.lock().expect("stats lock");
    assert_eq!(guard.local.host_v4, 1);
    assert_eq!(guard.local_dropped, 1);
    assert_eq!(guard.local_in_grace, 1);
}

#[test]
fn remote_candidate_before_remote_desc_counts_as_early() {
    let mut stats = AttemptStats::default();
    let now = Instant::now();
    stats.record_remote_attempt_at(SAMPLE_HOST_V4, true, now);
    stats.record_remote_attempt_at(SAMPLE_SRFLX_V4, false, now);
    assert_eq!(stats.remote_early_kept, 1);
    assert_eq!(stats.remote_early_lost, 1);
    assert_eq!(stats.remote_failed, 1);
    assert_eq!(stats.remote.host_v4, 1);
    assert_eq!(stats.remote.srflx_v4, 1);

    let peers = DevicePeers::default();
    assert!(!peers.route_ice("d:early", IceCandidate::bare(SAMPLE_SRFLX_V4.to_string())));
    let early = peers.take_early_ice("d:early");
    assert_eq!(early.lost, 1);
    assert_eq!(early.counts.srflx_v4, 1);
    stats.merge_early_ice(early);
    assert_eq!(stats.remote_early_lost, 2);
    assert_eq!(stats.remote.srflx_v4, 2);

    stats.closed = true;
    stats.record_remote_attempt_at(SAMPLE_RELAY_V6, false, Instant::now());
    assert_eq!(stats.remote_after_close, 1);
    assert_eq!(stats.remote.relay_v6, 1);
}

#[test]
fn local_candidate_after_grace_counts_as_late_with_elapsed_ms() {
    let now = Instant::now();
    let mut stats = AttemptStats::default();
    let (h_typ, h_fam) = classify(SAMPLE_HOST_V4);
    stats.record_local_created(h_typ, h_fam, now - Duration::from_millis(700));
    assert_eq!(stats.local_in_grace, 1);
    assert_eq!(stats.local_after_grace, 0);

    stats.answer_at = Some(now - Duration::from_millis(650));
    stats.answer_sealed = true;
    let (r_typ, r_fam) = classify(SAMPLE_RELAY_V6);
    stats.record_local_created(r_typ, r_fam, now);
    assert_eq!(stats.local_in_grace, 1);
    assert_eq!(stats.local_after_grace, 1);
    assert!(
        stats.last_local_ms_after_answer.is_some_and(|ms| ms >= 650),
        "expected >= 650 ms, got {:?}",
        stats.last_local_ms_after_answer
    );
    let line = stats.format_line();
    assert!(line.contains("local_in_grace=1"));
    assert!(line.contains("local_after_grace=1"));
    assert_redacted(&line);
}

#[tokio::test]
async fn answer_sdp_candidates_count_as_sent() {
    let (offer_sdp, _device) = peer::device_side::DeviceSide::offer()
        .await
        .expect("device offer");
    let (answer_sdp, host_peer) =
        peer::Peer::answer_offer_for_loopback_tests(Vec::new(), &offer_sdp)
            .await
            .expect("host answer");
    let embedded = count_sendable_sdp_candidates(&answer_sdp);
    assert!(embedded >= 1, "loopback answer carries usable candidates");
    // The gather callbacks record each candidate asynchronously, so they
    // can lag the SDP read: wait until at least one is classified.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let (total, dropped) = {
            let guard = host_peer.stats.lock().expect("stats lock");
            let local = &guard.local;
            (
                local.host_v4
                    + local.host_v6
                    + local.host_other
                    + local.srflx_v4
                    + local.srflx_v6
                    + local.srflx_other
                    + local.relay_v4
                    + local.relay_v6
                    + local.relay_other
                    + local.other,
                guard.local_dropped,
            )
        };
        if total + dropped >= 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "gathered candidates were never classified"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Building the answer seals the grace window but credits nothing: the
    // SDP-embedded candidates count as sent only once the signaling send
    // succeeds.
    {
        let guard = host_peer.stats.lock().expect("stats lock");
        assert_eq!(guard.local_sent, 0, "answer build must not credit sends");
        assert!(guard.answer_sealed, "answer build seals the grace window");
        assert!(guard.answer_at.is_none(), "answer not sent yet");
    }
    host_peer.note_answer_delivery(&answer_sdp, true, Instant::now());
    // The failure line carries the SDP-embedded candidates as sent.
    let line = host_peer.finish_attempt("the channel never opened").await;
    assert!(
        line.contains(&format!("local_sent={embedded}")),
        "every candidate in the answer SDP counts as sent: {line}"
    );
    assert_redacted(&line);
    host_peer.close().await;
}

#[tokio::test]
async fn failed_answer_send_counts_candidates_as_dropped_not_sent() {
    let (offer_sdp, _device) = peer::device_side::DeviceSide::offer()
        .await
        .expect("device offer");
    let (answer_sdp, host_peer) =
        peer::Peer::answer_offer_for_loopback_tests(Vec::new(), &offer_sdp)
            .await
            .expect("host answer");
    let embedded = count_sendable_sdp_candidates(&answer_sdp);
    assert!(embedded >= 1, "loopback answer carries usable candidates");
    // A dropped signal send (closed receiver) must not inflate `local_sent`.
    // Baseline first: the loopback socket's filtered trickle candidates
    // already count as dropped before the SDP send is recorded.
    let baseline_dropped = {
        let guard = host_peer.stats.lock().expect("stats lock");
        guard.local_dropped
    };
    host_peer.note_answer_delivery(&answer_sdp, false, Instant::now());
    let (local_sent, local_dropped, answer_at) = {
        let guard = host_peer.stats.lock().expect("stats lock");
        (guard.local_sent, guard.local_dropped, guard.answer_at)
    };
    assert_eq!(local_sent, 0, "failed send must not credit local_sent");
    // Trickle callbacks can still filter excluded candidates asynchronously on
    // the loopback socket, so assert the failed send added at least the usable
    // SDP candidates without racing late drops.
    assert!(
        local_dropped >= baseline_dropped + embedded,
        "failed send drops at least the usable SDP candidates (baseline={baseline_dropped}, embedded={embedded}, got={local_dropped})"
    );
    assert!(answer_at.is_none(), "failed send stamps no answer time");
    let line = host_peer.finish_attempt("the channel never opened").await;
    assert!(
        line.contains("local_sent=0"),
        "no candidate was sent: {line}"
    );
    let logged_dropped: u64 = line
        .split_whitespace()
        .find_map(|tok| tok.strip_prefix("local_dropped="))
        .and_then(|val| val.parse().ok())
        .expect("local_dropped field in summary line");
    assert!(
        logged_dropped >= baseline_dropped + embedded,
        "failed answer counts as dropped (baseline={baseline_dropped}, embedded={embedded}): {line}"
    );
    assert_redacted(&line);
    host_peer.close().await;
}

/// The failed-attempt line breaks sent candidates into answer versus
/// trickled by type, with exact counts and no addresses or credentials.
#[test]
fn format_line_reports_answer_and_trickled_counts_by_type() {
    let sdp = [
        "v=0",
        "m=application 9 UDP/DTLS/SCTP webrtc-datachannel",
        "a=mid:0",
        "a=candidate:1 1 udp 2122260223 192.0.2.10 5000 typ host generation 0",
        "a=candidate:2 1 udp 2122260223 192.0.2.11 5001 typ host generation 0",
        "a=candidate:3 1 udp 1686052607 203.0.113.5 5002 typ srflx raddr 192.0.2.10 rport 5000",
        "a=candidate:4 1 udp 41885439 198.51.100.9 5003 typ relay raddr 203.0.113.5 rport 5002",
        "a=candidate:5 1 udp 2122260223 127.0.0.1 5004 typ host generation 0",
        "a=candidate:6 1 udp 2122260223 192.0.2.12 5005 typ prflx raddr 192.0.2.10 rport 5000",
    ]
    .join("\r\n");
    let mut stats = AttemptStats::default();
    stats.record_answer_sent_candidates(&sdp);
    assert_eq!(
        stats.local_sent, 4,
        "excluded and prflx never count as sent"
    );
    stats.record_trickled(CandidateType::Host);
    stats.record_trickled(CandidateType::Srflx);
    stats.record_trickled(CandidateType::Srflx);
    stats.record_trickled(CandidateType::Other);
    let line = stats.format_line();
    assert!(
        line.contains("in_answer=host(2),srflx(1),relay(1)"),
        "exact answer breakdown: {line}"
    );
    assert!(
        line.contains("trickled=host(1),srflx(2),relay(0)"),
        "exact trickled breakdown: {line}"
    );
    assert_has_all_fields(&line);
    assert_redacted(&line);
}

#[tokio::test]
async fn routed_candidate_before_remote_desc_counts_early() {
    let (offer_sdp, _device) = peer::device_side::DeviceSide::offer()
        .await
        .expect("device offer");
    // Register first: the relay routes into the live handle while the
    // answer (and its remote description) does not exist yet.
    let peers = DevicePeers::default();
    let connections = ConnectionRegistry::default();
    let token = connections.register("dev-early");
    let (control_tx, mut control_rx) = mpsc::unbounded_channel();
    assert!(peers.register("dev-early", "d:early", Arc::clone(&token), control_tx));
    assert!(peers.route_ice("d:early", IceCandidate::bare(SAMPLE_HOST_V4.to_string())));
    // The serve loop has not drained the queue: the description lands after
    // the arrival the route stamped.
    let (_answer_sdp, host_peer) =
        peer::Peer::answer_offer_for_loopback_tests(Vec::new(), &offer_sdp)
            .await
            .expect("host answer");
    let desc_at = host_peer
        .stats
        .lock()
        .expect("stats lock")
        .remote_desc_at
        .expect("remote description stamped");
    let (candidate, arrived_at) = match control_rx.try_recv().expect("queued ice") {
        Control::Ice(candidate, arrived_at) => (candidate, arrived_at),
        other => panic!("queued control must be ice, got: {other:?}"),
    };
    assert!(
        arrived_at < desc_at,
        "the route predates the remote description"
    );
    let _ = host_peer.add_remote_candidate(&candidate, arrived_at).await;
    let (early, after_close) = {
        let guard = host_peer.stats.lock().expect("stats lock");
        (
            guard.remote_early_kept + guard.remote_early_lost,
            guard.remote_after_close,
        )
    };
    assert_eq!(early, 1);
    assert_eq!(after_close, 0);
    host_peer.close().await;
}

#[test]
fn route_ice_with_dropped_control_rx_does_not_record_early_ice() {
    let peers = DevicePeers::default();
    let connections = ConnectionRegistry::default();
    let token = connections.register("dev-closed");
    let (control_tx, control_rx) = mpsc::unbounded_channel();
    assert!(peers.register("dev-closed", "d:closed", token, control_tx));
    drop(control_rx);
    assert!(!peers.route_ice("d:closed", IceCandidate::bare(SAMPLE_HOST_V4.to_string())));
    let early = peers.take_early_ice("d:closed");
    assert_eq!(early.lost, 0, "closed peer must not pollute early_ice");
}

#[tokio::test]
async fn failed_attempt_pairs_come_from_ice_stats() {
    let (offer_sdp, device) = peer::device_side::DeviceSide::offer()
        .await
        .expect("device offer");
    let (_answer_sdp, host_peer) =
        peer::Peer::answer_offer_for_loopback_tests(Vec::new(), &offer_sdp)
            .await
            .expect("host answer");
    drop(device);
    let line = host_peer.finish_attempt("the channel never opened").await;
    assert_has_all_fields(&line);
    assert_redacted(&line);
    assert!(
        line.contains("pairs_tried=0"),
        "no pair was ever probed, so the count comes from ICE stats, not a candidate product: {line}"
    );
    assert!(
        line.contains("pair_selected=none"),
        "no pair was selected: {line}"
    );
    host_peer.close().await;
}

#[test]
fn format_line_includes_selected_pair_type_and_sanitizes_values() {
    let mut stats = AttemptStats::default();
    stats.set_ice_summary(4, Some(("relay", "srflx")));
    let line = stats.format_line();
    assert!(line.contains("pairs_tried=4"));
    assert!(line.contains("pair_selected=relay/srflx"));
    assert_redacted(&line);

    stats.set_ice_summary(2, Some(("192.168.1.1:1234", "unknown")));
    let line = stats.format_line();
    assert!(line.contains("pairs_tried=2"));
    assert!(line.contains("pair_selected=other/other"));
    assert_redacted(&line);
}

/// Identity, not type labels, drives the change counter: two distinct pairs
/// with the same types count, a repeated pair does not, and `None` is
/// ignored. Only ids and sanitized labels are retained, never addresses.
#[test]
fn record_selected_counts_exact_pairs_not_type_labels() {
    fn pair(local_id: &str, remote_id: &str) -> SelectedPair {
        SelectedPair {
            id: (local_id.to_string(), remote_id.to_string()),
            types: ("host".to_string(), "host".to_string()),
        }
    }
    let mut stats = AttemptStats::default();
    stats.record_selected(None);
    assert_eq!(stats.pair_changes, 0);
    assert_eq!(stats.pair_selected, "none");

    stats.record_selected(Some(&pair("local-a", "remote-a")));
    assert_eq!(stats.pair_changes, 0);
    assert_eq!(stats.pair_selected, "host/host");

    stats.record_selected(Some(&pair("local-a", "remote-a")));
    assert_eq!(
        stats.pair_changes, 0,
        "a repeat of the selected pair changes nothing"
    );

    stats.record_selected(Some(&pair("local-a", "remote-b")));
    assert_eq!(
        stats.pair_changes, 1,
        "a different pair with identical types still counts"
    );
    assert_eq!(stats.pair_selected, "host/host");

    stats.record_selected(None);
    assert_eq!(stats.pair_changes, 1, "a missing sample moves nothing");
    assert_eq!(
        stats.last_selected,
        Some(("local-a".to_string(), "remote-b".to_string()))
    );

    // Final snapshot records a transport switch that happened after the last
    // periodic poll and preserves fallback behavior when transport is empty.
    let final_snap = super::peer_attempt::IceSnapshot {
        pairs_tried: 3,
        transport_selected: Some(SelectedPair {
            id: ("local-b".to_string(), "remote-b".to_string()),
            types: ("host".to_string(), "srflx".to_string()),
        }),
        fallback_selected: None,
    };
    stats.record_selected(final_snap.transport_selected.as_ref());
    stats.set_ice_summary(final_snap.pairs_tried, final_snap.selected_types());
    assert_eq!(stats.pair_changes, 2);
    assert_eq!(stats.pair_selected, "host/srflx");
    assert_eq!(stats.pairs_tried, 3);
}
