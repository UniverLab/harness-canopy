//! Trickled-candidate section tagging and no-TURN/unresolvable-host readiness:
//! two real `webrtc` peers in one process, one playing the paired device,
//! one serving the hub through [`super::PeerSession`]. Split out of
//! `connection_tests.rs` so both files stay under the 800-line limit.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use super::*;
use crate::remote::peer;
use crate::remote::peer::ANSWER_GATHER_GRACE;
use crate::remote::signaling;
use crate::sessions::ws::SessionsState;
use crate::sessions::SessionHub;

/// Device id the d4eb8558 device key (scalar 0x22) derives.
const DEVICE_ID: &str = "bfcba2b742a807bb";
/// Relay peer id the host addresses its trickle candidates to.
const FROM: &str = "d:loopback";

/// A device peer's trickled candidate carries the offer's data-section mid
/// and index, so a browser can add it without guessing the section.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn trickled_device_candidate_carries_offer_data_section() {
    let (offer_sdp, _device) = peer::device_side::DeviceSide::offer()
        .await
        .expect("the device offer");
    let (_answer_sdp, host_peer) =
        peer::Peer::answer_offer_for_loopback_tests(Vec::new(), &offer_sdp)
            .await
            .expect("the host answer");
    let (mid, mline) = signaling::offer_data_section(&offer_sdp);
    assert_eq!(
        (mid.as_str(), mline),
        ("0", 0),
        "the loopback datachannel offer section"
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(crate::db::Database::new(&dir.path().join("test.db")).expect("db"));
    let hub = SessionHub::with_broadcast_capacity(db, "test-host".to_string(), 64);
    let state = SessionsState::for_test(hub, "token".to_string());
    let peers = DevicePeers::default();
    let connections = crate::remote::relay::ConnectionRegistry::default();
    let token = connections.register(DEVICE_ID);
    let (control_tx, control_rx) = mpsc::unbounded_channel();
    assert!(peers.register(DEVICE_ID, FROM, token.clone(), control_tx));
    let (signal_tx, mut signal_rx) = mpsc::unbounded_channel();
    let stats = host_peer.attempt_stats();
    {
        let mut guard = stats.lock().expect("stats lock");
        guard.ice_mid = mid;
        guard.ice_mline = mline;
    }
    let session = PeerSession {
        peer: host_peer,
        device_id: DEVICE_ID.to_string(),
        state: Arc::clone(&state),
        peers,
        connections,
        token,
        control: control_rx,
        signal: signal_tx,
        from: FROM.to_string(),
        grant: crate::remote::trust::Grant::All { write: true },
        can_upload: true,
        owner: true,
        data_dir: dir.path().to_path_buf(),
        max_frame: MAX_CHANNEL_FRAME,
        stats,
    };
    let mut greeted = false;
    let mut bridge =
        crate::remote::bridge::RemoteBridge::with_grant(state, session.grant.clone(), true);
    let (out_tx, _out_rx) = crate::sessions::outbound::channel();
    on_peer_event(
        &session,
        Some(PeerEvent::LocalCandidate(
            "candidate:1 1 udp 2122260223 192.0.2.10 5000 typ host".to_string(),
        )),
        &mut greeted,
        &mut bridge,
        &out_tx,
    )
    .await
    .expect("trickle sends");
    let (_from, body) = tokio::time::timeout(Duration::from_secs(5), signal_rx.recv())
        .await
        .expect("trickle in time")
        .expect("the signal channel stays open");
    assert_eq!(body["t"], "ice");
    assert_eq!(body["candidate"]["sdpMid"], "0");
    assert_eq!(body["candidate"]["sdpMLineIndex"], 0);
    let guard = session.stats.lock().expect("stats lock");
    assert_eq!(guard.trickled_host, 1);
    assert_eq!(guard.local_sent, 1);
}

/// A guest peer's trickle takes the same arm: a non-default offer section
/// still tags every candidate, including one gathered after the answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn trickled_guest_candidate_carries_offer_data_section() {
    let (offer_sdp, _device) = peer::device_side::DeviceSide::offer()
        .await
        .expect("the device offer");
    let (_answer_sdp, host_peer) =
        peer::Peer::answer_offer_for_loopback_tests(Vec::new(), &offer_sdp)
            .await
            .expect("the host answer");
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(crate::db::Database::new(&dir.path().join("test.db")).expect("db"));
    let hub = SessionHub::with_broadcast_capacity(db, "test-host".to_string(), 64);
    let state = SessionsState::for_test(hub, "token".to_string());
    let peers = DevicePeers::default();
    let connections = crate::remote::relay::ConnectionRegistry::default();
    let token = connections.register("guest-7");
    let (control_tx, control_rx) = mpsc::unbounded_channel();
    assert!(peers.register("guest-7", FROM, token.clone(), control_tx));
    let (signal_tx, mut signal_rx) = mpsc::unbounded_channel();
    let stats = host_peer.attempt_stats();
    // A non-default offer section: the data channel is the second m=
    // section with its own mid, so the tag differs from section zero.
    let section_sdp = [
        "v=0",
        "m=audio 9 UDP/TLS/RTP/SAVPF 111",
        "a=mid:audio",
        "m=application 9 UDP/DTLS/SCTP webrtc-datachannel",
        "a=mid:chat",
    ]
    .join("\r\n");
    let (section_mid, section_mline) = signaling::offer_data_section(&section_sdp);
    assert_eq!((section_mid.as_str(), section_mline), ("chat", 1));
    {
        let mut guard = stats.lock().expect("stats lock");
        guard.ice_mid = section_mid;
        guard.ice_mline = section_mline;
    }
    let session = PeerSession {
        peer: host_peer,
        device_id: "guest-7".to_string(),
        state: Arc::clone(&state),
        peers,
        connections,
        token,
        control: control_rx,
        signal: signal_tx,
        from: FROM.to_string(),
        grant: crate::remote::trust::Grant::All { write: true },
        can_upload: true,
        owner: false,
        data_dir: dir.path().to_path_buf(),
        max_frame: MAX_CHANNEL_FRAME,
        stats,
    };
    let mut greeted = false;
    let mut bridge =
        crate::remote::bridge::RemoteBridge::with_grant(state, session.grant.clone(), true);
    let (out_tx, _out_rx) = crate::sessions::outbound::channel();
    on_peer_event(
        &session,
        Some(PeerEvent::LocalCandidate(
            "candidate:2 1 udp 1686052607 203.0.113.5 5002 typ srflx raddr 192.0.2.10 rport 5000"
                .to_string(),
        )),
        &mut greeted,
        &mut bridge,
        &out_tx,
    )
    .await
    .expect("trickle sends");
    let (_from, body) = tokio::time::timeout(Duration::from_secs(5), signal_rx.recv())
        .await
        .expect("trickle in time")
        .expect("the signal channel stays open");
    assert_eq!(body["t"], "ice");
    assert_eq!(body["candidate"]["sdpMid"], "chat");
    assert_eq!(body["candidate"]["sdpMLineIndex"], 1);
    let guard = session.stats.lock().expect("stats lock");
    assert_eq!(guard.trickled_srflx, 1);
    assert_eq!(guard.local_sent, 1);
}

/// A relay gathered after the 2 s cap leaves through the live session as a
/// trickled `ice` frame tagged with the offer's data section.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_relay_after_cap_trickles_with_section() {
    let (offer_sdp, _device) = peer::device_side::DeviceSide::offer()
        .await
        .expect("the device offer");
    let (_answer_sdp, host_peer) =
        peer::Peer::answer_offer_for_loopback_tests(Vec::new(), &offer_sdp)
            .await
            .expect("the host answer");
    let (mid, mline) = signaling::offer_data_section(&offer_sdp);
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(crate::db::Database::new(&dir.path().join("test.db")).expect("db"));
    let hub = SessionHub::with_broadcast_capacity(db, "test-host".to_string(), 64);
    let state = SessionsState::for_test(hub, "token".to_string());
    let peers = DevicePeers::default();
    let connections = crate::remote::relay::ConnectionRegistry::default();
    let token = connections.register(DEVICE_ID);
    let (control_tx, control_rx) = mpsc::unbounded_channel();
    assert!(peers.register(DEVICE_ID, FROM, token.clone(), control_tx));
    let (signal_tx, mut signal_rx) = mpsc::unbounded_channel();
    let stats = host_peer.attempt_stats();
    {
        let mut guard = stats.lock().expect("stats lock");
        guard.ice_mid = mid.clone();
        guard.ice_mline = mline;
    }
    let session = PeerSession {
        peer: host_peer,
        device_id: DEVICE_ID.to_string(),
        state: Arc::clone(&state),
        peers,
        connections,
        token,
        control: control_rx,
        signal: signal_tx,
        from: FROM.to_string(),
        grant: crate::remote::trust::Grant::All { write: true },
        can_upload: true,
        owner: true,
        data_dir: dir.path().to_path_buf(),
        max_frame: MAX_CHANNEL_FRAME,
        stats,
    };
    let mut greeted = false;
    let mut bridge =
        crate::remote::bridge::RemoteBridge::with_grant(state, session.grant.clone(), true);
    let (out_tx, _out_rx) = crate::sessions::outbound::channel();
    on_peer_event(
        &session,
        Some(PeerEvent::LocalCandidate(
            "candidate:3 1 udp 41885439 198.51.100.9 5003 typ relay raddr 203.0.113.5 rport 5002"
                .to_string(),
        )),
        &mut greeted,
        &mut bridge,
        &out_tx,
    )
    .await
    .expect("trickle sends");
    let (_from, body) = tokio::time::timeout(Duration::from_secs(5), signal_rx.recv())
        .await
        .expect("trickle in time")
        .expect("the signal channel stays open");
    assert_eq!(body["t"], "ice");
    assert_eq!(body["candidate"]["sdpMid"], mid.as_str());
    assert_eq!(body["candidate"]["sdpMLineIndex"], mline);
    let guard = session.stats.lock().expect("stats lock");
    assert_eq!(guard.trickled_relay, 1);
    assert_eq!(guard.local_sent, 1);
}

/// Without TURN the answer goes out on gathered host candidates without
/// waiting the full grace for a relay that will never come.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answer_without_turn_does_not_wait_for_relay() {
    let (offer_sdp, _device) = peer::device_side::DeviceSide::offer()
        .await
        .expect("the device offer");
    let started = Instant::now();
    let (_answer_sdp, host_peer) =
        peer::Peer::answer_offer_for_loopback_tests(Vec::new(), &offer_sdp)
            .await
            .expect("the host answer");
    assert!(
        started.elapsed() < ANSWER_GATHER_GRACE,
        "no-TURN answer returns before the cap: {:?}",
        started.elapsed()
    );
    host_peer.close().await;
}

/// An unresolvable TURN hostname never blocks the answer: resolution is
/// bounded and the bad name is dropped before the driver starts, so
/// gathering still completes on the reachable candidates.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unresolvable_turn_hostname_does_not_block_the_answer() {
    let (offer_sdp, _device) = peer::device_side::DeviceSide::offer()
        .await
        .expect("the device offer");
    let servers = vec![peer::IceServer {
        urls: vec!["turn:invalid.invalid:3478".to_string()],
        username: Some("user".to_string()),
        credential: Some("pass".to_string()),
    }];
    let started = Instant::now();
    let (_answer_sdp, host_peer) = peer::Peer::answer_offer_for_loopback_tests(servers, &offer_sdp)
        .await
        .expect("the host answers despite the bad TURN hostname");
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "a bad hostname never stalls negotiation: {:?}",
        started.elapsed()
    );
    host_peer.close().await;
}
