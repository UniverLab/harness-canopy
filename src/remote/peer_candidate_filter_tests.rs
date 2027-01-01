//! Tests that unreachable ICE candidates never reach the device.
//!
//! Split from `peer_attempt_tests` for the file-size gate: the filter
//! (`candidate_excluded`), the trickle drop, the stripped answer SDP, and
//! the loopback constructor live here, while the attempt-diagnostic tests
//! stay in `peer_attempt_tests`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use super::peer::{self, dispatch_local_candidate, PeerEvent, EVENT_QUEUE};
use super::peer_attempt::{
    candidate_excluded, count_sendable_sdp_candidates, strip_excluded_sdp_candidates, AttemptStats,
};
use super::signaling::IceCandidate;

const SAMPLE_HOST_V4: &str =
    "candidate:1 1 udp 2122260223 192.168.44.77 54321 typ host generation 0 ufrag secretUfragVal pwd secretPwdVal";
const SAMPLE_RELAY_V6: &str =
    "a=candidate:3 1 udp 41885439 2001:db8::42 58000 typ relay raddr 198.51.100.7 rport 3478";

fn host_candidate(addr: &str) -> String {
    format!("candidate:1 1 udp 2122260223 {addr} 54321 typ host generation 0")
}

#[test]
fn unreachable_addresses_are_excluded_and_usable_ones_are_kept() {
    for addr in [
        "127.0.0.1",
        "127.45.67.89",
        "127.0.0.2",
        "::1",
        "169.254.10.20",
        "fe80::1",
        "FE80::abcd",
        "10.255.255.254",
        "::ffff:127.0.0.1",
        "::ffff:169.254.10.20",
        "::ffff:10.255.255.254",
    ] {
        assert!(
            candidate_excluded(&host_candidate(addr)),
            "{addr} must never reach the device"
        );
    }
    for candidate in [
        host_candidate("192.168.44.77"),
        host_candidate("10.0.0.5"),
        host_candidate("10.255.255.253"),
        host_candidate("::ffff:192.168.44.77"),
        "candidate:2 1 udp 1686052607 203.0.113.99 41234 typ srflx raddr 192.168.44.77 rport 54321"
            .to_string(),
        SAMPLE_RELAY_V6.to_string(),
        "candidate:9 1 udp 2122260223 edge.local 9999 typ host".to_string(),
    ] {
        assert!(
            !candidate_excluded(&candidate),
            "{candidate} must still reach the device"
        );
    }
}

#[test]
fn excluded_local_candidate_is_dropped_before_the_signal_channel() {
    let (tx, mut rx) = mpsc::channel::<PeerEvent>(EVENT_QUEUE);
    let stats = Mutex::new(AttemptStats::default());
    dispatch_local_candidate(&tx, &stats, host_candidate("127.0.0.1"));
    dispatch_local_candidate(&tx, &stats, host_candidate("169.254.10.20"));
    dispatch_local_candidate(&tx, &stats, host_candidate("10.255.255.254"));
    assert!(
        rx.try_recv().is_err(),
        "excluded candidates must never reach the signal channel"
    );
    {
        let guard = stats.lock().expect("stats lock");
        assert_eq!(
            guard.local.host_v4, 3,
            "excluded candidates are still classified"
        );
        assert_eq!(guard.local_dropped, 3);
    }

    dispatch_local_candidate(&tx, &stats, SAMPLE_HOST_V4.to_string());
    assert!(
        matches!(rx.try_recv(), Ok(PeerEvent::LocalCandidate(_))),
        "a LAN host candidate must still be sent"
    );
}

/// Excluded candidates never count toward answer readiness: only usable
/// server-reflexive and relay gathers unblock the answer.
#[test]
fn excluded_candidates_never_count_toward_answer_readiness() {
    let (tx, _rx) = mpsc::channel::<PeerEvent>(EVENT_QUEUE);
    let stats = Mutex::new(AttemptStats::default());
    dispatch_local_candidate(&tx, &stats, host_candidate("127.0.0.1"));
    dispatch_local_candidate(&tx, &stats, host_candidate("169.254.10.20"));
    {
        let guard = stats.lock().expect("stats lock");
        assert_eq!(guard.gathered_srflx, 0);
        assert_eq!(guard.gathered_relay, 0);
    }
    dispatch_local_candidate(
        &tx,
        &stats,
        "candidate:2 1 udp 1686052607 203.0.113.99 41234 typ srflx raddr 192.168.44.77 rport 54321"
            .to_string(),
    );
    dispatch_local_candidate(&tx, &stats, SAMPLE_RELAY_V6.to_string());
    {
        let guard = stats.lock().expect("stats lock");
        assert_eq!(guard.gathered_srflx, 1);
        assert_eq!(guard.gathered_relay, 1);
    }
}

#[test]
fn usable_sdp_count_skips_excluded_candidates() {
    let sdp = [
        "v=0",
        "a=candidate:1 1 udp 2122260223 192.168.44.77 54321 typ host generation 0",
        "a=candidate:2 1 udp 2122260223 127.0.0.1 54322 typ host generation 0",
        "a=candidate:3 1 udp 2122260223 169.254.10.20 54323 typ host generation 0",
        "a=candidate:4 1 udp 2122260223 10.255.255.254 54324 typ host generation 0",
        "a=candidate:5 1 udp 1686052607 203.0.113.99 41234 typ srflx raddr 192.168.44.77 rport 54321",
    ]
    .join("\r\n");
    assert_eq!(count_sendable_sdp_candidates(&sdp), 2);
}

#[test]
fn strip_excluded_sdp_candidates_drops_only_excluded_lines() {
    let lan = "a=candidate:1 1 udp 2122260223 192.168.44.77 54321 typ host generation 0";
    let srflx =
        "a=candidate:5 1 udp 1686052607 203.0.113.99 41234 typ srflx raddr 192.168.44.77 rport 54321";
    let mdns = "a=candidate:9 1 udp 2122260223 edge.local 9999 typ host";
    let sdp = [
        "v=0",
        lan,
        "a=candidate:2 1 udp 2122260223 127.0.0.1 54322 typ host generation 0",
        "a=candidate:3 1 udp 2122260223 ::1 54323 typ host generation 0",
        "a=candidate:4 1 udp 2122260223 169.254.10.20 54324 typ host generation 0",
        "a=candidate:6 1 udp 2122260223 fe80::1 54325 typ host generation 0",
        "a=candidate:7 1 udp 2122260223 10.255.255.254 54326 typ host generation 0",
        srflx,
        SAMPLE_RELAY_V6,
        mdns,
    ]
    .join("\r\n");
    let stripped = strip_excluded_sdp_candidates(&sdp);
    let lines: Vec<&str> = stripped.lines().collect();
    assert_eq!(lines, vec!["v=0", lan, srflx, SAMPLE_RELAY_V6, mdns]);
}

#[test]
fn answer_sdp_stats_count_only_sendable_candidates() {
    let sdp = [
        "v=0",
        "a=candidate:1 1 udp 2122260223 192.168.44.77 54321 typ host generation 0",
        "a=candidate:2 1 udp 2122260223 127.0.0.1 54322 typ host generation 0",
        "a=candidate:3 1 udp 2122260223 10.255.255.254 54323 typ host generation 0",
        SAMPLE_RELAY_V6,
    ]
    .join("\r\n");
    let mut sent = AttemptStats::default();
    sent.record_answer_sent_candidates(&sdp);
    assert_eq!(sent.local_sent, 2);
    let mut dropped = AttemptStats::default();
    dropped.record_answer_dropped_candidates(&sdp);
    assert_eq!(dropped.local_dropped, 2);
}

#[tokio::test]
async fn production_peer_sends_no_excluded_candidate() {
    let (offer_sdp, _device) = peer::device_side::DeviceSide::offer()
        .await
        .expect("device offer");
    let (answer_sdp, host_peer) = peer::Peer::answer_offer(Vec::new(), &offer_sdp)
        .await
        .expect("host answer");

    // Everything the production peer trickles must be reachable: excluded
    // addresses are dropped before the signal channel. The queue already
    // holds whatever gathered during the build; drain it bounded so a slow
    // gather cannot stall the test.
    let mut sent = 0u64;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, host_peer.next()).await {
            Ok(Some(PeerEvent::LocalCandidate(candidate))) => {
                assert!(
                    !candidate_excluded(&candidate),
                    "a production candidate must be reachable: {candidate}"
                );
                sent += 1;
            }
            Ok(Some(_)) | Ok(None) | Err(_) => break,
        }
    }
    assert!(sent >= 1, "a production peer still sends usable candidates");

    // The stripped answer SDP itself carries no excluded candidate lines:
    // nothing unusable (loopback, link-local, WSL internal) reaches the
    // device in the SDP either.
    for line in answer_sdp.lines() {
        let body = line.trim_start();
        let body = body.strip_prefix("a=").unwrap_or(body);
        if body.starts_with("candidate:") {
            assert!(
                !candidate_excluded(body),
                "a production answer SDP must not carry an excluded candidate: {line}"
            );
        }
    }

    // The answer send credits only the usable SDP candidates: any excluded
    // address the wildcard gathered never counts as sent to the device.
    host_peer.note_answer_delivery(&answer_sdp, true, Instant::now());
    let local_sent = host_peer.stats.lock().expect("stats lock").local_sent;
    assert_eq!(
        local_sent,
        count_sendable_sdp_candidates(&answer_sdp),
        "only usable SDP candidates count as sent"
    );
    host_peer.close().await;
}

#[tokio::test]
async fn loopback_ctor_pair_opens_its_channel() {
    let (offer_sdp, device) = peer::device_side::DeviceSide::offer()
        .await
        .expect("device offer");
    let (answer_sdp, host_peer) =
        peer::Peer::answer_offer_for_loopback_tests(Vec::new(), &offer_sdp)
            .await
            .expect("host answer");
    let device = Arc::new(device);
    device.accept(&answer_sdp).await.expect("accept answer");
    let host_peer = Arc::new(host_peer);

    // Trickle the device's queue into the host on a task; this task pumps
    // the host's queue into the device until the channel opens.
    let forward_device = Arc::clone(&device);
    let forward_host = Arc::clone(&host_peer);
    let device_to_host = tokio::spawn(async move {
        while let Some(event) = forward_device.next().await {
            if let peer::device_side::DeviceEvent::Candidate(candidate) = event {
                let _ = forward_host
                    .add_remote_candidate(&IceCandidate::bare(candidate), Instant::now())
                    .await;
            }
        }
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "the loopback pair never opened its channel"
        );
        match tokio::time::timeout(remaining, host_peer.next()).await {
            Ok(Some(PeerEvent::Open)) => break,
            Ok(Some(PeerEvent::LocalCandidate(candidate))) => {
                let _ = device.add_candidate(&candidate).await;
            }
            Ok(Some(event)) => panic!("the loopback pair ended before opening: {event:?}"),
            Ok(None) => panic!("the loopback pair ended before opening"),
            Err(_) => panic!("the loopback pair never opened its channel"),
        }
    }
    device_to_host.abort();
    host_peer.close().await;
}
