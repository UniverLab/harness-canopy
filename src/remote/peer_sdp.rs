//! Answer SDP timing: the data-section locator and the readiness waiter.
//!
//! Split from [`super::peer`] for the file-size gate: the answer path waits
//! for usable candidates instead of a fixed sleep, so late server-reflexive
//! and relay candidates still make the answer while a slow TURN server never
//! holds it past the cap.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, Mutex};
use tokio::time::Instant;

use super::peer::IceServer;
use crate::remote::peer_attempt::AttemptStats;

/// How often the answer waiter re-checks gathered candidates.
const READINESS_POLL: Duration = Duration::from_millis(50);

/// Whether any configured server needs a TURN allocation: a `turn:` URL over
/// UDP — no `transport=` parameter, or `transport=udp` — since the driver
/// ignores `turns:` and `transport=tcp` URLs. Comparisons are case-insensitive.
pub fn servers_have_turn(servers: &[IceServer]) -> bool {
    servers
        .iter()
        .flat_map(|server| &server.urls)
        .any(|url| url_needs_turn_relay(url))
}

/// Whether one ICE server URL allocates a TURN relay the answer must wait
/// for: scheme `turn:` with either no `transport=` parameter or
/// `transport=udp`. `turns:`, `stun:`, and `transport=tcp` never count.
fn url_needs_turn_relay(url: &str) -> bool {
    let (scheme, rest) = url.split_once(':').unwrap_or((url, ""));
    if !scheme.eq_ignore_ascii_case("turn") {
        return false;
    }
    let Some(query) = rest.split_once('?').map(|(_, query)| query) else {
        return true;
    };
    for param in query.split(['&', ';']) {
        let (name, value) = param.split_once('=').unwrap_or((param, ""));
        if name.eq_ignore_ascii_case("transport") && !value.eq_ignore_ascii_case("udp") {
            return false;
        }
    }
    true
}

/// Wait until the answer can go out: at least one usable server-reflexive
/// candidate — plus one relay candidate when TURN is configured — or ICE
/// gathering completes, or `deadline` passes, whichever comes first.
///
/// Only candidates gathered after this call count: restarts reuse the same
/// counters, so the baseline is snapshotted on entry. Candidates that arrive
/// after the SDP is read keep trickling as `ice` frames.
pub async fn wait_for_answer_ready(
    stats: &Arc<std::sync::Mutex<AttemptStats>>,
    gathered: &Mutex<mpsc::Receiver<()>>,
    has_turn: bool,
    deadline: Instant,
) {
    let (base_srflx, base_relay) = gathered_sendable(stats);
    loop {
        let (srflx, relay) = gathered_sendable(stats);
        let srflx_ready = srflx.saturating_sub(base_srflx) >= 1;
        let relay_ready = !has_turn || relay.saturating_sub(base_relay) >= 1;
        if srflx_ready && relay_ready {
            return;
        }
        if gathered
            .try_lock()
            .is_ok_and(|mut guard| guard.try_recv().is_ok())
        {
            return;
        }
        if Instant::now() >= deadline {
            return;
        }
        tokio::time::sleep_until(deadline.min(Instant::now() + READINESS_POLL)).await;
    }
}

/// Usable gathered candidates by type: server-reflexive and relay.
fn gathered_sendable(stats: &Arc<std::sync::Mutex<AttemptStats>>) -> (u64, u64) {
    stats
        .lock()
        .map(|guard| (guard.gathered_srflx, guard.gathered_relay))
        .unwrap_or((0, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats_with(srflx: u64, relay: u64) -> Arc<std::sync::Mutex<AttemptStats>> {
        let stats = Arc::new(std::sync::Mutex::new(AttemptStats::default()));
        if let Ok(mut guard) = stats.lock() {
            guard.gathered_srflx = srflx;
            guard.gathered_relay = relay;
        }
        stats
    }

    fn empty_gathered() -> Mutex<mpsc::Receiver<()>> {
        let (_tx, rx) = mpsc::channel(1);
        Mutex::new(rx)
    }

    /// Without TURN the answer goes out on the first usable srflx candidate,
    /// without waiting for a relay that will never come.
    #[tokio::test(start_paused = true)]
    async fn ready_without_turn_on_first_srflx() {
        let stats = stats_with(0, 0);
        let gathered = empty_gathered();
        let setter = {
            let stats = Arc::clone(&stats);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                if let Ok(mut guard) = stats.lock() {
                    guard.gathered_srflx = 1;
                }
            })
        };
        let started = Instant::now();
        wait_for_answer_ready(
            &stats,
            &gathered,
            false,
            Instant::now() + Duration::from_secs(2),
        )
        .await;
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(100) && elapsed <= Duration::from_millis(150),
            "a 100 ms srflx answers at ~100 ms, not the cap: {elapsed:?}"
        );
        setter.await.expect("setter joins");
    }

    /// With TURN the answer waits for both — and a relay landing at 600 ms
    /// answers then, not at the 2 s cap — with the relay in the answer SDP.
    #[tokio::test(start_paused = true)]
    async fn ready_with_turn_when_late_relay_lands() {
        let stats = stats_with(0, 0);
        let gathered = empty_gathered();
        let setter = {
            let stats = Arc::clone(&stats);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                if let Ok(mut guard) = stats.lock() {
                    guard.gathered_srflx = 1;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
                if let Ok(mut guard) = stats.lock() {
                    guard.gathered_relay = 1;
                }
            })
        };
        let started = Instant::now();
        wait_for_answer_ready(
            &stats,
            &gathered,
            true,
            Instant::now() + Duration::from_secs(2),
        )
        .await;
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(600) && elapsed <= Duration::from_millis(650),
            "a 600 ms relay answers at ~600 ms, not the cap: {elapsed:?}"
        );
        setter.await.expect("setter joins");
        // What `local_sdp` returns once both are gathered carries both, so
        // the sent answer credits the late relay to `in_answer`, not trickle.
        let sdp = [
            "v=0",
            "m=application 9 UDP/DTLS/SCTP webrtc-datachannel",
            "a=candidate:1 1 udp 1686052607 203.0.113.5 5002 typ srflx raddr 192.0.2.10 rport 5000",
            "a=candidate:2 1 udp 41885439 198.51.100.9 5003 typ relay raddr 203.0.113.5 rport 5002",
        ]
        .join("\r\n");
        let (host, srflx, relay) =
            crate::remote::peer_attempt::count_sendable_sdp_candidates_by_type(&sdp);
        assert_eq!((host, srflx, relay), (0, 1, 1));
        {
            let mut guard = stats.lock().expect("stats lock");
            guard.record_answer_sent_candidates(&sdp);
            assert_eq!((guard.answer_srflx, guard.answer_relay), (1, 1));
            assert_eq!(guard.trickled_relay, 0);
        }
    }

    /// A relay that never arrives holds the TURN answer until the 2 s cap;
    /// a relay gathered after the cap trickles with its data section.
    #[tokio::test(start_paused = true)]
    async fn missing_relay_holds_until_the_cap() {
        let stats = stats_with(1, 0);
        let gathered = empty_gathered();
        let started = Instant::now();
        wait_for_answer_ready(
            &stats,
            &gathered,
            true,
            Instant::now() + Duration::from_secs(2),
        )
        .await;
        assert_eq!(started.elapsed(), Duration::from_secs(2));
        // Past the cap the answer is gone, so the late relay leaves as one
        // `ice` frame tagged with the offer's data section.
        let candidate = crate::remote::signaling::IceCandidate::with_section(
            "candidate:2 1 udp 41885439 198.51.100.9 5003 typ relay raddr 203.0.113.5 rport 5002"
                .to_string(),
            "0".to_string(),
            0,
        );
        let body = crate::remote::signaling::ice_body(&candidate);
        assert_eq!(body["t"], "ice");
        assert_eq!(body["candidate"]["sdpMid"], "0");
        assert_eq!(body["candidate"]["sdpMLineIndex"], 0);
        {
            let mut guard = stats.lock().expect("stats lock");
            guard.record_trickled(crate::remote::peer_attempt::CandidateType::Relay);
            assert_eq!(guard.answer_relay, 0);
            assert_eq!(guard.trickled_relay, 1);
            assert!(guard
                .format_line()
                .contains("trickled=host(0),srflx(0),relay(1)"));
        }
    }

    fn udp_turn(url: &str) -> IceServer {
        IceServer {
            urls: vec![url.to_string()],
            username: None,
            credential: None,
        }
    }

    /// Only UDP `turn:` URLs need a relay: omitted `transport` or
    /// `transport=udp` counts, while `turns:`, `transport=tcp`, `stun:`,
    /// and an empty list do not.
    #[test]
    fn servers_have_turn_counts_only_udp_turn() {
        for url in [
            "turn:relay.example:3478",
            "turn:relay.example:3478?transport=udp",
            "TURN:relay.example:3478?TRANSPORT=UDP",
            "turn:relay.example:3478?foo=1&transport=udp",
        ] {
            assert!(
                servers_have_turn(&[udp_turn(url)]),
                "{url} allocates a relay"
            );
        }
        for url in [
            "turns:relay.example:5349",
            "turn:relay.example:3478?transport=tcp",
            "TURN:relay.example:3478?TRANSPORT=TCP",
            "stun:stun.example:3478",
        ] {
            assert!(
                !servers_have_turn(&[udp_turn(url)]),
                "{url} allocates no relay"
            );
        }
        assert!(!servers_have_turn(&[]), "no servers allocate no relay");
        assert!(
            !servers_have_turn(&[udp_turn("stun:stun.example:3478")]),
            "stun alone allocates no relay"
        );
    }

    /// A deadline anchored before DNS bounds the combined DNS + gather wait
    /// to the grace: 1.5 s of resolution leaves only 0.5 s of gathering.
    #[tokio::test(start_paused = true)]
    async fn dns_and_gather_share_one_grace_budget() {
        let stats = stats_with(0, 0);
        let gathered = empty_gathered();
        let started = Instant::now();
        let deadline = Instant::now() + Duration::from_secs(2);
        tokio::time::sleep(Duration::from_millis(1500)).await;
        wait_for_answer_ready(&stats, &gathered, false, deadline).await;
        assert_eq!(
            started.elapsed(),
            Duration::from_secs(2),
            "a pre-DNS deadline caps DNS + gather together"
        );
    }

    /// Gathering done unblocks a TURN answer with no usable candidates.
    #[tokio::test(start_paused = true)]
    async fn gather_complete_unblocks_without_candidates() {
        let stats = stats_with(0, 0);
        let (tx, rx) = mpsc::channel(1);
        tx.try_send(()).expect("pre-sealed gather signal");
        let gathered = Mutex::new(rx);
        let started = Instant::now();
        wait_for_answer_ready(
            &stats,
            &gathered,
            true,
            Instant::now() + Duration::from_secs(2),
        )
        .await;
        assert_eq!(started.elapsed(), Duration::ZERO);
    }
}
