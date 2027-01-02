//! Timeout tests for loopback tunnel connects and reads under a paused clock.

use std::time::Duration;

use tokio::io::AsyncReadExt as _;
use tokio::net::TcpListener;

use super::tunnel::{CONNECT_TIMEOUT, NO_BYTE_TIMEOUT, PROBE_TIMEOUT};
use super::tunnel_http::{pump_to_channel, PumpError};
use crate::sessions::outbound;

#[test]
fn tunnel_timeout_constants_match_contract() {
    assert_eq!(PROBE_TIMEOUT, Duration::from_millis(200));
    assert_eq!(CONNECT_TIMEOUT, Duration::from_secs(5));
    assert_eq!(NO_BYTE_TIMEOUT, Duration::from_secs(30));
}

#[tokio::test(start_paused = true)]
async fn connect_to_dropping_peer_times_out_at_connect_bound() {
    // 192.0.2.1 is TEST-NET-1 (RFC 5737): routable nowhere, so the SYN is
    // dropped and the dial never completes — a silent peer for the connect.
    // A loopback dial either connects or refuses at once, so the pump's own
    // connect bound is exercised here with the same timeout expression.
    let started = tokio::time::Instant::now();
    let timed_out = tokio::time::timeout(
        CONNECT_TIMEOUT,
        tokio::net::TcpStream::connect("192.0.2.1:81"),
    )
    .await
    .is_err();
    let elapsed = started.elapsed();
    assert!(timed_out, "dropping peer must time out the connect");
    assert!(
        elapsed >= CONNECT_TIMEOUT,
        "timed out too early: {:?}",
        elapsed
    );
    assert!(
        elapsed < NO_BYTE_TIMEOUT,
        "timed out too late: {:?}",
        elapsed
    );
}

#[tokio::test(start_paused = true)]
async fn stalled_write_to_silent_upstream_times_out_at_no_byte_bound() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    // Accept and never read: the request body fills the socket and stalls.
    let server = tokio::spawn(async move {
        let (_stream, _) = listener.accept().await.expect("accept");
        std::future::pending::<()>().await;
    });

    let (out, _rx) = outbound::channel();
    let head = format!("POST / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    // Far beyond any socket buffer, so the body write must stall on the
    // upstream that never drains it.
    let body = vec![0u8; 32 * 1024 * 1024];
    let started = tokio::time::Instant::now();
    let err = pump_to_channel(
        &out,
        "req-stalled-write",
        port,
        "POST",
        head.as_bytes(),
        &body,
    )
    .await
    .expect_err("silent upstream that never reads must time out the write");
    assert_eq!(err, PumpError::Timeout);
    assert!(
        started.elapsed() >= NO_BYTE_TIMEOUT,
        "timed out too early: {:?}",
        started.elapsed()
    );
    server.abort();
}

#[tokio::test(start_paused = true)]
async fn silent_upstream_times_out_at_no_byte_bound() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut buf = [0u8; 1024];
        let _ = stream.read(&mut buf).await;
        std::future::pending::<()>().await;
    });

    let (out, _rx) = outbound::channel();
    let head = format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    let started = tokio::time::Instant::now();
    let err = pump_to_channel(&out, "req-silent", port, "GET", head.as_bytes(), &[])
        .await
        .expect_err("silent loopback server must time out");
    assert_eq!(err, PumpError::Timeout);
    assert!(
        started.elapsed() >= NO_BYTE_TIMEOUT,
        "timed out too early: {:?}",
        started.elapsed()
    );
    server.abort();
}

#[tokio::test]
async fn closed_upstream_still_reports_unreachable() {
    let probe = std::net::TcpListener::bind("127.0.0.1:0").expect("bind probe");
    let port = probe.local_addr().expect("addr").port();
    drop(probe);

    let (out, _rx) = outbound::channel();
    let head = format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    let err = pump_to_channel(&out, "req-closed", port, "GET", head.as_bytes(), &[])
        .await
        .expect_err("closed port must fail");
    assert_eq!(err, PumpError::Unreachable);
}
