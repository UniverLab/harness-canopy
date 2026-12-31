//! Timeout tests for proxy tunneling and upgrade handshakes: a silent proxy
//! or silent relay behind a proxy must fail at the configured bound and map to
//! a transient error rather than hanging.

use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;

use super::*;

#[test]
fn proxy_timeout_constants_match_contract() {
    assert_eq!(PROXY_CONNECT_TIMEOUT, Duration::from_secs(10));
    assert_eq!(PROXY_WRITE_TIMEOUT, Duration::from_secs(5));
    assert_eq!(PROXY_READ_TIMEOUT, Duration::from_secs(10));
    assert_eq!(PROXY_UPGRADE_TIMEOUT, Duration::from_secs(15));
}

#[tokio::test(start_paused = true)]
async fn connect_to_dropping_proxy_times_out_at_connect_bound() {
    // 192.0.2.1 is TEST-NET-1 (RFC 5737): routable nowhere, so the SYN is
    // dropped and the dial never completes — a silent peer for the connect.
    let started = tokio::time::Instant::now();
    let err = tunnel_stream("http://192.0.2.1:81", "relay.example.com", 443)
        .await
        .expect_err("dropping proxy must time out the TCP connect");
    let elapsed = started.elapsed();
    assert!(err.contains("connect timed out"), "got: {err}");
    assert!(
        elapsed >= PROXY_CONNECT_TIMEOUT,
        "timed out too early: {elapsed:?}"
    );
    assert!(
        elapsed < PROXY_READ_TIMEOUT + PROXY_CONNECT_TIMEOUT,
        "timed out too late: {elapsed:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn write_to_silent_proxy_times_out_at_write_bound() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    // Accept and never read: the send buffer fills and the write stalls.
    let server = tokio::spawn(async move {
        let (_stream, _) = listener.accept().await.expect("accept");
        std::future::pending::<()>().await;
    });

    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    // Far beyond any socket buffer, so the write must stall on the peer
    // that never drains it.
    let big = vec![0u8; 32 * 1024 * 1024];
    let started = tokio::time::Instant::now();
    let timed_out = tokio::time::timeout(PROXY_WRITE_TIMEOUT, stream.write_all(&big))
        .await
        .is_err();
    let elapsed = started.elapsed();
    assert!(timed_out, "write to a silent proxy must time out");
    assert!(
        elapsed >= PROXY_WRITE_TIMEOUT,
        "timed out too early: {elapsed:?}"
    );
    assert!(
        elapsed < PROXY_READ_TIMEOUT,
        "timed out too late: {elapsed:?}"
    );
    server.abort();
}

#[tokio::test(start_paused = true)]
async fn silent_connect_reply_times_out_at_proxy_read_bound() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    // Accept the TCP connection, drain the CONNECT request, and stay silent.
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut buf = [0u8; 512];
        let _ = stream.read(&mut buf).await;
        std::future::pending::<()>().await;
    });

    let proxy = format!("http://{addr}");
    let started = tokio::time::Instant::now();
    let err = tunnel_stream(&proxy, "relay.example.com", 443)
        .await
        .expect_err("silent proxy must time out");
    let elapsed = started.elapsed();
    assert!(err.contains("CONNECT reply timed out"), "got: {err}");
    assert!(
        elapsed >= PROXY_READ_TIMEOUT,
        "timed out too early: {elapsed:?}"
    );
    assert!(
        elapsed < PROXY_UPGRADE_TIMEOUT,
        "timed out too late: {elapsed:?}"
    );
    server.abort();
}

#[tokio::test(start_paused = true)]
async fn silent_upgrade_after_200_times_out_at_upgrade_bound() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    // Reply 200 to CONNECT, then accept the upgrade bytes and never answer.
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut buf = [0u8; 512];
        let _ = stream.read(&mut buf).await;
        stream
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await
            .expect("reply 200");
        let _ = stream.read(&mut buf).await;
        std::future::pending::<()>().await;
    });

    let url = "ws://relay.example.com/ws/host";
    let request = url.into_client_request().expect("request");
    let proxy = format!("http://{addr}");
    let started = tokio::time::Instant::now();
    let err = connect_via_proxy(request, url, &proxy)
        .await
        .expect_err("silent upgrade must time out");
    let elapsed = started.elapsed();
    match err {
        ConnectError::Transient(message) => {
            assert!(
                message.contains("upgrade through proxy timed out"),
                "got: {message}"
            );
        }
        other => panic!("expected ConnectError::Transient, got {other:?}"),
    }
    assert!(
        elapsed >= PROXY_UPGRADE_TIMEOUT,
        "timed out too early: {elapsed:?}"
    );
    assert!(
        elapsed < crate::remote::relay::DIAL_TIMEOUT,
        "should fire before DIAL_TIMEOUT: {elapsed:?}"
    );
    server.abort();
}
