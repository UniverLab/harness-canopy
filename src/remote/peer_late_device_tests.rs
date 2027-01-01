//! A device that is slow to answer still finds the host looking for it.

use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::time::{timeout, Instant};

use super::peer::{device_side::DeviceSide, Peer};
use super::signaling::IceCandidate;

/// The host reaches the network through a NAT that only lets a device in after
/// the host has sent to it, so the host must still be probing when a phone on a
/// sleepy Wi-Fi gets the answer seconds later.
#[tokio::test]
async fn the_host_still_probes_a_device_that_has_been_silent_for_five_seconds() {
    let (offer, _device) = DeviceSide::offer().await.expect("device offer");
    let (_answer, host) = Peer::answer_offer_for_loopback_tests(Vec::new(), &offer)
        .await
        .expect("host answer");
    let silent = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
    let port = silent.local_addr().expect("local address").port();
    host.add_remote_candidate(
        &IceCandidate {
            candidate: format!("candidate:7 1 udp 2130706431 127.0.0.1 {port} typ host"),
            sdp_mid: Some("0".to_string()),
            sdp_mline_index: Some(0),
        },
        std::time::Instant::now(),
    )
    .await
    .expect("add the silent candidate");

    let mut packet = [0u8; 1500];
    timeout(Duration::from_secs(5), silent.recv_from(&mut packet))
        .await
        .expect("the host never probed the candidate")
        .expect("receive");
    let quiet_until = Instant::now() + Duration::from_secs(5);
    while timeout(
        quiet_until.saturating_duration_since(Instant::now()),
        silent.recv_from(&mut packet),
    )
    .await
    .is_ok()
    {}

    let late = timeout(Duration::from_secs(2), silent.recv_from(&mut packet)).await;
    host.close().await;
    assert!(late.is_ok(), "the host gave up on the device");
}
