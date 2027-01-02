//! Renomination loopback: the host follows the device onto a second path.
//!
//! Two real `webrtc` peers meet over loopback through two UDP proxies. The
//! offer points the host at proxy P1 and the answer points the device at P1,
//! so every check and the first selection travel the first path; a second
//! device candidate points at proxy P2 with the lowest priority, so it loses
//! the first selection. After the session opens, the test replays a real
//! device check with USE-CANDIDATE (re-signed with the host password) from
//! P2, kills P1, and asserts the host's nominated pair moved and a host
//! message still arrives on the same open channel.

use std::net::SocketAddr;

use anyhow::{Context as _, Result};
use rtc_ice::attributes::{
    control::AttrControlling, priority::PriorityAttr, use_candidate::UseCandidateAttr,
};
use stun::attributes::{ATTR_ICE_CONTROLLING, ATTR_PRIORITY, ATTR_USERNAME};
use stun::fingerprint::FINGERPRINT;
use stun::integrity::MessageIntegrity;
use stun::message::{Message, Setter, TransactionId, BINDING_REQUEST};
use stun::textattrs::Username;
use tokio::net::UdpSocket;
use webrtc::peer_connection::{RTCStatsReportEntry, StatsSelector};

use super::*;
use crate::remote::peer;
use crate::remote::peer::device_side::DeviceEvent;

/// First host message, proving the session opened on the first path.
const PING_ONE: &str = "renomination-ping-one";
/// Second host message, proving data still arrives after the switch.
const PING_TWO: &str = "renomination-ping-two";
/// How long the channel may take to open and one inbound frame to arrive.
const RENOMINATION_TIMEOUT: Duration = Duration::from_secs(15);
/// How long the host's nominated pair may take to move to the second path.
const SWITCH_TIMEOUT: Duration = Duration::from_secs(15);

/// The `(ufrag, pwd)` the SDP carries in its `a=ice-ufrag`/`a=ice-pwd` lines.
fn parse_ice_creds(sdp: &str) -> (String, String) {
    let mut ufrag = String::new();
    let mut pwd = String::new();
    for line in sdp.lines() {
        let line = line.trim();
        if let Some(value) = line.strip_prefix("a=ice-ufrag:") {
            ufrag = value.trim().to_string();
        } else if let Some(value) = line.strip_prefix("a=ice-pwd:") {
            pwd = value.trim().to_string();
        }
    }
    assert!(
        !ufrag.is_empty() && !pwd.is_empty(),
        "the SDP must carry ICE credentials"
    );
    (ufrag, pwd)
}

/// Port of the first loopback UDP host candidate in the SDP.
fn loopback_candidate_port(sdp: &str) -> Result<u16> {
    for line in sdp.lines() {
        let line = line.trim();
        let Some(body) = line.strip_prefix("a=candidate:") else {
            continue;
        };
        let tokens: Vec<&str> = body.split_whitespace().collect();
        if tokens.len() > 5 && tokens[2].eq_ignore_ascii_case("udp") && tokens[4] == "127.0.0.1" {
            return tokens[5].parse().context("candidate port");
        }
    }
    anyhow::bail!("no loopback UDP candidate in the SDP")
}

/// Rewrite one SDP candidate line with a new port.
fn with_port(line: &str, port: u16) -> String {
    let body = line.trim().strip_prefix("a=candidate:").unwrap_or(line);
    let mut tokens: Vec<String> = body.split_whitespace().map(str::to_string).collect();
    tokens[5] = port.to_string();
    format!("a=candidate:{}", tokens.join(" "))
}

/// Whether the SDP line is a loopback UDP host candidate.
fn is_loopback_udp_candidate(line: &str) -> bool {
    let Some(body) = line.trim().strip_prefix("a=candidate:") else {
        return false;
    };
    let tokens: Vec<&str> = body.split_whitespace().collect();
    tokens.len() > 5 && tokens[2].eq_ignore_ascii_case("udp") && tokens[4] == "127.0.0.1"
}

/// Point the offer's loopback candidate at P1 and append a second device
/// candidate for P2 with the lowest priority, so the first pair wins until
/// its path is killed.
fn redirect_offer(offer: &str, p1_port: u16, p2_port: u16) -> String {
    let mut out = Vec::new();
    let mut inserted = false;
    for line in offer.lines() {
        if !inserted && is_loopback_udp_candidate(line) {
            let first = with_port(line, p1_port);
            // A distinct foundation and the lowest priority: a plain
            // backup the controlling side never nominates on its own.
            let body = first.trim().strip_prefix("a=candidate:").unwrap_or(&first);
            let mut tokens: Vec<String> = body.split_whitespace().map(str::to_string).collect();
            tokens[0] = "2".to_string();
            tokens[3] = "1".to_string();
            tokens[5] = p2_port.to_string();
            out.push(first);
            out.push(format!("a=candidate:{}", tokens.join(" ")));
            inserted = true;
        } else {
            out.push(line.to_string());
        }
    }
    assert!(inserted, "the offer must carry a loopback candidate");
    out.join("\r\n")
}

/// The host's loopback socket port, read from its live local description:
/// the answer SDP the test hands out has loopback candidates stripped (they
/// travel by trickle in production), but the socket is bound and reachable.
async fn host_loopback_port(host: &peer::Peer) -> u16 {
    let description = host
        .pc
        .local_description()
        .await
        .expect("the host has a local description");
    loopback_candidate_port(&description.sdp).expect("host loopback port")
}

/// Build the answer the device sees: drop every non-loopback candidate, so
/// the device has exactly one path family, and hand it the host's loopback
/// socket through P1. The fabricated line carries a plain host priority;
/// only its address steers the device.
fn device_answer_for_proxy(answer: &str, p1_port: u16) -> String {
    let extra = format!("a=candidate:1 1 udp 2122260223 127.0.0.1 {p1_port} typ host generation 0");
    let mut out = Vec::new();
    let mut inserted = false;
    for line in answer.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("a=candidate:") {
            if !is_loopback_udp_candidate(line) {
                continue;
            }
            out.push(with_port(line, p1_port));
            inserted = true;
            continue;
        }
        if !inserted && trimmed == "a=end-of-candidates" {
            out.push(extra.clone());
            inserted = true;
        }
        out.push(line.to_string());
    }
    if !inserted {
        out.push(extra);
    }
    out.join("\r\n")
}

/// Whether the datagram is a STUN binding request: class `0x000` and the
/// magic cookie, so responses and data never count as checks.
fn is_binding_request(packet: &[u8]) -> bool {
    packet.len() >= 20
        && packet[0] == 0x00
        && packet[1] == 0x01
        && packet[4..8] == [0x21, 0x12, 0xA4, 0x42]
}

/// Forward every datagram between the device and the host socket: traffic
/// the device sends arrives from its socket and leaves for the host, and
/// the other way around. The latest device check is kept so the test can
/// replay it with USE-CANDIDATE from this proxy's own port.
async fn run_proxy(
    socket: Arc<UdpSocket>,
    device: SocketAddr,
    host: SocketAddr,
    captured: Arc<Mutex<Option<Vec<u8>>>>,
) {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let Ok((len, from)) = socket.recv_from(&mut buf).await else {
            return;
        };
        let packet = &buf[..len];
        if from == device {
            if is_binding_request(packet) {
                *captured.lock().expect("capture lock") = Some(packet.to_vec());
            }
            let _ = socket.send_to(packet, host).await;
        } else {
            let _ = socket.send_to(packet, device).await;
        }
    }
}

/// The latest device check the proxy saw, waiting up to the timeout.
async fn poll_captured(captured: &Arc<Mutex<Option<Vec<u8>>>>) -> Vec<u8> {
    let deadline = Instant::now() + RENOMINATION_TIMEOUT;
    loop {
        if let Some(packet) = captured.lock().expect("capture lock").clone() {
            return packet;
        }
        assert!(
            Instant::now() < deadline,
            "the device must send checks through the proxy"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Replay a captured device check with USE-CANDIDATE added, re-signed with
/// the host password, so the host reads it as the controlling side's
/// renomination arriving on the second pair.
fn forge_nomination(captured: &[u8], host_pwd: &str) -> Result<Vec<u8>> {
    let mut parsed = Message::new();
    parsed.raw = captured.to_vec();
    parsed.decode().context("decode the captured check")?;

    let provider = crypto::default_provider().expect("a crypto provider for MESSAGE-INTEGRITY");
    let mut setters: Vec<Box<dyn Setter>> = Vec::new();
    setters.push(Box::new(BINDING_REQUEST));
    setters.push(Box::new(TransactionId(parsed.transaction_id.0)));
    let user = String::from_utf8(parsed.get(ATTR_USERNAME).context("username")?)
        .context("username text")?;
    setters.push(Box::new(Username::new(ATTR_USERNAME, user)));
    if let Ok(controlling) = parsed.get(ATTR_ICE_CONTROLLING) {
        let bytes: [u8; 8] = controlling
            .try_into()
            .map_err(|_| anyhow::anyhow!("controlling length"))?;
        setters.push(Box::new(AttrControlling(u64::from_be_bytes(bytes))));
    }
    if let Ok(priority) = parsed.get(ATTR_PRIORITY) {
        let bytes: [u8; 4] = priority
            .try_into()
            .map_err(|_| anyhow::anyhow!("priority length"))?;
        setters.push(Box::new(PriorityAttr(u32::from_be_bytes(bytes))));
    }
    setters.push(Box::new(UseCandidateAttr::new()));
    setters.push(Box::new(
        MessageIntegrity::new_short_term_integrity_with_provider(
            host_pwd.to_string(),
            provider.crypto(),
        ),
    ));
    setters.push(Box::new(FINGERPRINT));
    let mut forged = Message::new();
    forged.build(&setters).context("rebuild the nomination")?;
    Ok(forged.raw.clone())
}

/// The remote ids of the host's nominated pairs, straight from its
/// `get_stats` report. The flag is sticky: a pair stays nominated after a
/// later pair replaces it, so a move shows up as a new id joining the set.
/// Only ids leave this function; addresses never do.
async fn nominated_remote_ids(host: &peer::Peer) -> Vec<String> {
    let report = host.pc.get_stats(Instant::now(), StatsSelector::None).await;
    let mut ids: Vec<String> = report
        .iter()
        .filter_map(|entry| match entry {
            RTCStatsReportEntry::IceCandidatePair(pair) if pair.nominated => {
                Some(pair.remote_candidate_id.clone())
            }
            _ => None,
        })
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// Wait for the host to report the session channel open, failing past the
/// deadline. Local-candidate events carry nothing this test needs.
async fn wait_channel_open(host: &peer::Peer) {
    let deadline = Instant::now() + RENOMINATION_TIMEOUT;
    loop {
        let next = tokio::time::timeout(RENOMINATION_TIMEOUT, host.next()).await;
        match next {
            Ok(Some(peer::PeerEvent::Open)) => return,
            Ok(Some(_)) => {}
            Ok(None) => panic!("the host peer ended before its channel opened"),
            Err(_) => panic!("timed out waiting for the channel to open"),
        }
        assert!(
            Instant::now() < deadline,
            "the data channel must open on the first path"
        );
    }
}

/// The next device frame, failing when the peer ends first or goes quiet.
async fn next_device_frame(device: &peer::device_side::DeviceSide) -> Vec<u8> {
    loop {
        let next = tokio::time::timeout(RENOMINATION_TIMEOUT, device.next()).await;
        match next {
            Ok(Some(DeviceEvent::Frame(bytes))) => return bytes,
            Ok(Some(DeviceEvent::Candidate(_))) => {}
            Ok(Some(DeviceEvent::Closed)) | Ok(None) => {
                panic!("the device peer ended while waiting for a frame")
            }
            Err(_) => panic!("timed out waiting for a device frame"),
        }
    }
}

/// Resend the forged renomination until the host's `get_stats` report shows
/// a new nominated pair beside the first one, failing past the deadline.
/// Returns the first pair's id and the new one's.
async fn wait_for_switch(
    host: &peer::Peer,
    p2: &Arc<UdpSocket>,
    host_addr: SocketAddr,
    forged: &[u8],
) -> (String, String) {
    let before = nominated_remote_ids(host).await;
    assert!(
        !before.is_empty(),
        "the first pair must be nominated before the switch"
    );
    let deadline = Instant::now() + SWITCH_TIMEOUT;
    loop {
        p2.send_to(forged, host_addr)
            .await
            .expect("send the forged nomination");
        let now = nominated_remote_ids(host).await;
        if let Some(moved) = now.iter().find(|id| !before.contains(id)) {
            return (before.first().cloned().unwrap_or_default(), moved.clone());
        }
        assert!(
            Instant::now() < deadline,
            "the host must nominate the second pair"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// The host follows a renomination onto a second path: after the session
/// opens on the first proxy pair, a forged USE-CANDIDATE from the second
/// proxy moves the host's nominated pair, and killing the first proxy does
/// not stop host messages arriving on the same open channel.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn host_follows_device_renomination_to_second_path() {
    let (offer, device) = peer::device_side::DeviceSide::offer()
        .await
        .expect("the device offer");
    let device_addr: SocketAddr = format!(
        "127.0.0.1:{}",
        loopback_candidate_port(&offer).expect("device port")
    )
    .parse()
    .expect("device addr");

    // Both proxies bind before the handshake so the SDPs can point at them.
    let p1 = Arc::new(
        UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind the first proxy"),
    );
    let p2 = Arc::new(
        UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind the second proxy"),
    );
    let p1_port = p1.local_addr().expect("first proxy port").port();
    let p2_port = p2.local_addr().expect("second proxy port").port();
    assert_ne!(p1_port, p2_port, "the proxies need distinct ports");

    let (answer, host) = peer::Peer::answer_offer_for_loopback_tests(
        Vec::new(),
        &redirect_offer(&offer, p1_port, p2_port),
    )
    .await
    .expect("the host answer");
    let (_, host_pwd) = parse_ice_creds(&answer);
    let host_addr: SocketAddr = format!("127.0.0.1:{}", host_loopback_port(&host).await)
        .parse()
        .expect("host addr");
    device
        .accept(&device_answer_for_proxy(&answer, p1_port))
        .await
        .expect("the device accepts");

    let captured = Arc::new(Mutex::new(None));
    let p1_task = tokio::spawn(run_proxy(
        Arc::clone(&p1),
        device_addr,
        host_addr,
        Arc::clone(&captured),
    ));
    let p2_task = tokio::spawn(run_proxy(
        Arc::clone(&p2),
        device_addr,
        host_addr,
        Arc::new(Mutex::new(None)),
    ));

    // The session opens on the first pair: the first ping proves it.
    wait_channel_open(&host).await;
    // Baseline the selected-pair counter on the first path, before the
    // renomination arrives.
    host.sample_selected_pair().await;
    host.send_text(PING_ONE)
        .await
        .expect("send on the open channel");
    assert_eq!(next_device_frame(&device).await, PING_ONE.as_bytes());

    // Replay a real device check with USE-CANDIDATE from the second proxy
    // until the host's nominated pair moves to it.
    let request = poll_captured(&captured).await;
    let forged = forge_nomination(&request, &host_pwd).expect("forge the nomination");
    let (first_id, second_id) = wait_for_switch(&host, &p2, host_addr, &forged).await;
    assert_ne!(
        first_id, second_id,
        "the nominated pair must move to the second path"
    );
    let selected = crate::remote::peer_attempt::transport_selected_pair(&host.pc).await;
    assert_eq!(
        selected
            .as_ref()
            .map(|pair| (pair.types.0.as_str(), pair.types.1.as_str())),
        Some(("host", "host")),
        "the switch stays on host pairs"
    );
    // Both paths are host pairs, so only an exact-pair counter sees the
    // move: the second sample must count one change and report host/host.
    host.sample_selected_pair().await;
    let (pair_changes, pair_selected) = host.attempt_stats().lock().map_or_else(
        |_| (0, "none".to_string()),
        |guard| (guard.pair_changes, guard.pair_selected.clone()),
    );
    assert_eq!(
        pair_changes, 1,
        "the same-type switch must count exactly one selected-pair change"
    );
    assert_eq!(
        pair_selected, "host/host",
        "the reported pair follows the switch"
    );

    // Killing the first path must not stop the same open channel: the
    // second ping travels the second pair with no re-handshake.
    p1_task.abort();
    drop(p1);
    host.send_text(PING_TWO)
        .await
        .expect("send after the first path dies");
    assert_eq!(next_device_frame(&device).await, PING_TWO.as_bytes());
    p2_task.abort();
}
