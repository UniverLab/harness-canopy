//! Timeout tests for WebRTC peer operations under a paused tokio clock: the
//! waiting side is always a real peer that accepted and stays silent.

use tokio::io::AsyncReadExt as _;
use tokio::net::TcpListener;

use super::*;

#[test]
fn peer_timeout_constants_match_contract() {
    assert_eq!(GATHERING_TIMEOUT, Duration::from_secs(10));
    assert_eq!(ANSWER_GATHER_GRACE, Duration::from_millis(500));
    assert_eq!(NEGOTIATION_TIMEOUT, Duration::from_secs(10));
    assert_eq!(CHANNEL_OP_TIMEOUT, Duration::from_secs(10));
}

/// A loopback peer that accepts one connection and stays silent forever.
async fn silent_peer() -> (tokio::net::TcpStream, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let (_stream, _) = listener.accept().await.expect("accept");
        std::future::pending::<()>().await;
    });
    let stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    (stream, server)
}

/// One byte from a peer that never sends: stands in for a negotiation or
/// channel step waiting on a silent remote.
async fn read_from_silent_peer() {
    let (mut stream, _server) = silent_peer().await;
    let mut byte = [0u8; 1];
    let _ = stream.read_exact(&mut byte).await;
}

#[tokio::test(start_paused = true)]
async fn silent_peer_times_out_negotiation_step_at_negotiation_bound() {
    let started = tokio::time::Instant::now();
    let err = bounded(
        NEGOTIATION_TIMEOUT,
        "create the offer",
        read_from_silent_peer(),
    )
    .await
    .expect_err("silent peer must time out the negotiation step");
    assert_eq!(started.elapsed(), NEGOTIATION_TIMEOUT);
    assert!(
        err.to_string().contains("create the offer timed out"),
        "unexpected error: {err}"
    );
}

#[tokio::test(start_paused = true)]
async fn silent_peer_times_out_channel_op_at_channel_bound() {
    let started = tokio::time::Instant::now();
    let err = bounded(
        CHANNEL_OP_TIMEOUT,
        "send on the data channel",
        read_from_silent_peer(),
    )
    .await
    .expect_err("silent peer must time out the channel op");
    assert_eq!(started.elapsed(), CHANNEL_OP_TIMEOUT);
    assert!(
        err.to_string()
            .contains("send on the data channel timed out"),
        "unexpected error: {err}"
    );
}

#[tokio::test(start_paused = true)]
async fn bounded_returns_value_when_ready_before_deadline() {
    let value = bounded(NEGOTIATION_TIMEOUT, "fast step", async { 42 })
        .await
        .expect("ready future succeeds");
    assert_eq!(value, 42);
}
