//! Serving one connected relay socket.
//!
//! Frames are JSON envelopes; the [`super::relay::RelayRuntime`] answers
//! them. A half-open socket reads nothing forever, so the loop Pings every
//! [`RELAY_PING_INTERVAL`] and declares the socket dead past the idle
//! timeout, letting the supervisor reconnect it without the relay toggle
//! dance.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context as _, Result};
use futures::SinkExt as _;
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;

use super::mcp_grant_sync;
use super::mcp_token_sync::{
    requeue_revocations, revoke_frames, take_pending_revocations, TokenSync,
};
use super::relay::{RelayRuntime, SignalTx, WsStream};
use super::removal_notice;
use crate::db::Database;
use crate::domain::canopy_config::CanopyConfig;

/// Seconds without any inbound frame before the socket is declared dead and
/// the supervisor reconnects it.
pub const RELAY_IDLE_TIMEOUT: Duration = Duration::from_secs(45);

/// How often the serve loop sends a protocol Ping. Kept well under
/// [`RELAY_IDLE_TIMEOUT`] so a live relay answers long before the socket is
/// declared dead, and a dead one is noticed inside a minute.
pub const RELAY_PING_INTERVAL: Duration = Duration::from_secs(20);

/// Longest one outbound frame send (Ping, Pong, or JSON envelope) may wait
/// before the socket is declared dead and handed back to the supervisor to
/// retry.
pub const RELAY_SEND_TIMEOUT: Duration = Duration::from_secs(15);

/// Marker error for a send that exceeded [`RELAY_SEND_TIMEOUT`], distinct from
/// a cleanly closed socket.
#[derive(Debug)]
struct SendTimeout;

impl std::fmt::Display for SendTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "relay socket send timed out after {} s",
            RELAY_SEND_TIMEOUT.as_secs()
        )
    }
}

impl std::error::Error for SendTimeout {}

/// Write one WebSocket frame within [`RELAY_SEND_TIMEOUT`].
async fn send_frame(socket: &mut WsStream, message: Message) -> Result<()> {
    send_frame_with_timeout(socket, message, RELAY_SEND_TIMEOUT).await
}

/// Write one WebSocket frame within `limit`, returning [`SendTimeout`] if the
/// peer stops draining its socket.
async fn send_frame_with_timeout(
    socket: &mut WsStream,
    message: Message,
    limit: Duration,
) -> Result<()> {
    tokio::time::timeout(limit, socket.send(message))
        .await
        .map_err(|_| anyhow::Error::new(SendTimeout))?
        .context("relay socket send failed")
}

/// Serve one connected socket until it closes, fails, or neither
/// `remote.enabled` nor `remote.mcp_autoconnect` is on (`canopy remote off`
/// takes effect on the next tick).
pub async fn serve_socket(
    socket: WsStream,
    runtime: Arc<RelayRuntime>,
    data_dir: std::path::PathBuf,
) -> Result<()> {
    serve_socket_with_idle_timeout(socket, runtime, data_dir, RELAY_IDLE_TIMEOUT).await
}

/// Serve one socket with an explicit idle timeout: production passes
/// [`RELAY_IDLE_TIMEOUT`], the reconnect tests shorten it so a silent relay
/// is noticed in seconds instead of a minute.
pub async fn serve_socket_with_idle_timeout(
    mut socket: WsStream,
    runtime: Arc<RelayRuntime>,
    data_dir: std::path::PathBuf,
    idle_timeout: Duration,
) -> Result<()> {
    use futures::StreamExt as _;
    let (signal_tx, mut signal_rx) = tokio::sync::mpsc::unbounded_channel::<(String, Value)>();
    let mut ticks = tokio::time::interval(Duration::from_secs(1));
    // A half-open socket reads nothing forever; the Ping below plus this
    // clock notice it without the relay toggle dance.
    //
    // Tests shorten the idle timeout to seconds; the Ping scales down with
    // it so the Ping→Pong path still runs (a fixed 20 s Ping would never
    // fire before a 2 s idle trips, and the healthy-link test would pass
    // with Pinging removed). Production keeps 20 s: min(20, 45/2).
    let ping_interval = RELAY_PING_INTERVAL.min(idle_timeout / 2);
    let mut last_ping = Instant::now();
    // The join publishes the guest allowlist first: the room admits only
    // hub-invited guests, and an empty list denies all (explicit beats
    // absent). A closed socket ends the serve; the reconnect re-publishes.
    // The room learns this host's active Remote MCP tokens the same way: the
    // full set on join, then changes on the tick.
    let mut token_sync = TokenSync::default();
    if !publish_on_join(&mut socket, &runtime, &mut token_sync).await? {
        return Ok(());
    }
    if !send_removal_notices(&mut socket, &runtime.db).await? {
        return Ok(());
    }
    // The join's uid lookups are host-side network, not relay silence: the
    // idle clock starts once the room heard the allowlist, so a slow GitHub
    // cannot trip the timeout on the first tick.
    let mut last_inbound = Instant::now();
    loop {
        tokio::select! {
            message = socket.next() => {
                let Some(message) = message else { return Ok(()) };
                let message = message.context("relay socket read failed")?;
                last_inbound = Instant::now();
                if !handle_message(&mut socket, &message, &runtime, &signal_tx).await? {
                    return Ok(());
                }
            }
            Some((to, body)) = signal_rx.recv() => {
                if !send_body(&mut socket, &to, &body).await? {
                    return Ok(());
                }
            }
            _ = ticks.tick() => {
                runtime.drain_remote_revocations();
                // A grant add/remove republishes the room's allowlist; an
                // unchanged store resolves to `None` without any network.
                if let Some(body) = runtime.maybe_guest_allow(false).await {
                    if !send_body(&mut socket, "room", &body).await? {
                        return Ok(());
                    }
                }
                if !send_removal_notices(&mut socket, &runtime.db).await? {
                    return Ok(());
                }
                if !send_revocations(&mut socket, &runtime.db).await? {
                    return Ok(());
                }
                if !send_token_frames(&mut socket, &mut token_sync, &runtime.db, false).await? {
                    return Ok(());
                }
                if !relay_wanted(&data_dir) {
                    return Ok(());
                }
                if last_inbound.elapsed() > idle_timeout {
                    bail!("relay socket idle past its timeout");
                }
                // End to end through proxies, where a TCP keepalive would
                // only prove the next hop is alive. One Ping every
                // `ping_interval`; the tick itself stays at one second so
                // `remote off` and the idle check react quickly.
                if last_ping.elapsed() >= ping_interval {
                    last_ping = Instant::now();
                    send_frame(&mut socket, Message::Ping(Vec::new().into()))
                        .await
                        .context("relay ping failed")?;
                }
            }
        }
    }
}

/// The join's publishes to the room, in order: the guest allowlist, then the
/// full Remote MCP token set. `false` when the socket is gone.
async fn publish_on_join(
    socket: &mut WsStream,
    runtime: &RelayRuntime,
    token_sync: &mut TokenSync,
) -> Result<bool> {
    if let Some(body) = runtime.maybe_guest_allow(true).await {
        if !send_body(socket, "room", &body).await? {
            tracing::warn!("remote: the relay room missed the guest allowlist on join");
            return Ok(false);
        }
    }
    send_token_frames(socket, token_sync, &runtime.db, true).await
}

/// Re-read the config: the socket stays up while `[remote] enabled` is on, or
/// while `mcp_autoconnect` keeps it dialed for Remote MCP without a QR session.
fn relay_wanted(data_dir: &Path) -> bool {
    let remote = CanopyConfig::load(data_dir).remote;
    remote.enabled || remote.mcp_autoconnect
}

/// Handle one frame. `Ok(false)` means the socket should close.
async fn handle_message(
    socket: &mut WsStream,
    message: &Message,
    runtime: &Arc<RelayRuntime>,
    signal: &SignalTx,
) -> Result<bool> {
    match message {
        Message::Text(text) => answer_text(socket, text.as_str(), runtime, signal).await,
        Message::Ping(payload) => {
            send_frame(socket, Message::Pong(payload.clone())).await?;
            Ok(true)
        }
        Message::Close(_) => Ok(false),
        // The relay's answer to the tick Ping, like any other unexpected
        // frame: the serve loop already counted it as inbound, so a healthy
        // link never idles out.
        Message::Pong(_) | Message::Binary(_) | Message::Frame(_) => Ok(true),
    }
}

async fn answer_text(
    socket: &mut WsStream,
    text: &str,
    runtime: &Arc<RelayRuntime>,
    signal: &SignalTx,
) -> Result<bool> {
    let Ok(envelope) = serde_json::from_str::<Value>(text) else {
        return Ok(true);
    };
    // The relay's login/uid siblings, not the client's bytes, are the
    // identity a device or guest body carries from here on.
    let (Some(from), Some(body)) = (
        envelope.get("from").and_then(Value::as_str),
        super::guest::attested_body(&envelope),
    ) else {
        return Ok(true);
    };
    // The relay's own error (an older relay answers `device_removed` with
    // `bad_frame`) is an answer, not a request: no echo, and the socket stays.
    if from == RELAY_SENDER && body.get("t").and_then(Value::as_str) == Some("error") {
        return Ok(true);
    }
    if body.get("type").and_then(Value::as_str) == Some("mcp_grant_sync") {
        return apply_grant_sync(socket, runtime, from, &body).await;
    }
    if body.get("type").and_then(Value::as_str) == Some("mcp_req") {
        // Only the relay may tunnel a Remote MCP call. A device or guest can
        // send this body too, knowing only a token id: it is dropped unanswered.
        if !mcp_req_admitted(from) {
            return Ok(true);
        }
        // Spawned so a slow local call (up to 30 s) never stalls the socket;
        // the reply rejoins the serve loop through the signal channel, to the room.
        let db = runtime.db.clone();
        let data_dir = runtime.data_dir.clone();
        let signal = signal.clone();
        tokio::spawn(async move {
            let reply = super::mcp_tunnel::answer(&db, &data_dir, &body).await;
            let _ = signal.send((ROOM.to_string(), reply));
        });
        return Ok(true);
    }
    if let Some(reply) = runtime.route(&body, chrono::Utc::now().timestamp(), from, signal) {
        if !send_body(socket, from, &reply).await? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Apply the relay's list of OAuth grants, then send the revokes it causes.
/// Only the relay may send it: a device or guest body is dropped unanswered.
async fn apply_grant_sync(
    socket: &mut WsStream,
    runtime: &Arc<RelayRuntime>,
    from: &str,
    body: &Value,
) -> Result<bool> {
    for frame in grant_sync_replies(&runtime.db, from, body, chrono::Utc::now()) {
        if !send_body(socket, ROOM, &frame).await? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The room frames one `mcp_grant_sync` from `from` causes. A sender other
/// than the relay causes nothing and leaves the store untouched.
pub(crate) fn grant_sync_replies(
    db: &Database,
    from: &str,
    body: &Value,
    now: chrono::DateTime<chrono::Utc>,
) -> Vec<Value> {
    if !mcp_req_admitted(from) {
        return Vec::new();
    }
    mcp_grant_sync::apply(db, &mcp_grant_sync::parse_grants(body), now)
}

/// Send each pending removal notice to the room, acknowledging it once the
/// socket took it. `false` when the socket is gone; the notice stays queued.
async fn send_removal_notices(socket: &mut WsStream, db: &Database) -> Result<bool> {
    for id in removal_notice::pending(db) {
        if !send_body(socket, "room", &removal_notice::frame(&id)).await? {
            return Ok(false);
        }
        removal_notice::ack(db, &id);
    }
    Ok(true)
}

/// The envelope sender a Remote MCP call must carry: the relay itself.
const RELAY_SENDER: &str = "relay";
/// The room address every reply and sync frame goes to.
const ROOM: &str = "room";

/// Whether a `mcp_req` from `from` may reach the tunnel: only the relay's own.
pub(crate) fn mcp_req_admitted(from: &str) -> bool {
    from == RELAY_SENDER
}

/// Send the `mcp_token_revoke` frames queued by `token revoke`, once each. A
/// failed send puts the ids back so the next socket delivers them.
async fn send_revocations(socket: &mut WsStream, db: &Database) -> Result<bool> {
    let ids = take_pending_revocations(db);
    for frame in revoke_frames(db, &ids) {
        let sent = send_body(socket, ROOM, &frame).await;
        if !matches!(sent, Ok(true)) {
            requeue_revocations(db, &ids);
            return sent;
        }
    }
    Ok(true)
}

/// Send the token frames due now to the room; `false` when the socket is gone.
async fn send_token_frames(
    socket: &mut WsStream,
    sync: &mut TokenSync,
    db: &Database,
    force: bool,
) -> Result<bool> {
    for frame in sync.frames(db, chrono::Utc::now(), force) {
        if !send_body(socket, ROOM, &frame).await? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Write one `{to, body}` envelope; `false` when the socket is gone, `Err`
/// when the send times out so the supervisor records the drop and retries.
async fn send_body(socket: &mut WsStream, to: &str, body: &Value) -> Result<bool> {
    let outbound = json!({"to": to, "body": body});
    match send_frame(socket, Message::Text(outbound.to_string().into())).await {
        Ok(()) => Ok(true),
        Err(error) if error.is::<SendTimeout>() => Err(error),
        Err(_) => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::relay::backoff_delay;

    #[test]
    fn the_ping_fires_well_before_the_idle_timeout() {
        assert_eq!(RELAY_PING_INTERVAL, Duration::from_secs(20));
        assert_eq!(RELAY_IDLE_TIMEOUT, Duration::from_secs(45));
        assert!(
            RELAY_PING_INTERVAL < RELAY_IDLE_TIMEOUT,
            "a Ping must reach the relay before the socket is declared dead"
        );
    }

    #[test]
    fn a_dead_socket_is_redialled_within_the_minute() {
        // Worst case: the drop lands just after a Ping, so the idle timeout
        // runs to its full 45 s, then the floored backoff adds at most 1.2 s.
        let worst = RELAY_IDLE_TIMEOUT + backoff_delay(0);
        assert!(worst <= Duration::from_secs(60), "{worst:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn send_frame_times_out_when_the_peer_stops_reading() {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;

        assert_eq!(RELAY_SEND_TIMEOUT, Duration::from_secs(15));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        // Accept the WebSocket upgrade, then hold the stream open without
        // ever reading from it so the client's send buffer fills up.
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.expect("accept");
            let _ws = tokio_tungstenite::accept_async(tcp).await.expect("upgrade");
            std::future::pending::<()>().await;
        });

        let request = format!("ws://{addr}/ws/host")
            .into_client_request()
            .expect("request");
        let (mut socket, _) = tokio_tungstenite::connect_async(request)
            .await
            .expect("connect");
        let payload = "x".repeat(256 * 1024);
        let started = tokio::time::Instant::now();
        let mut timed_out = None;
        for _ in 0..256 {
            let err = send_frame(&mut socket, Message::Text(payload.clone().into())).await;
            if let Err(error) = err {
                timed_out = Some(error);
                break;
            }
        }
        let error = timed_out.expect("stalled peer must trip RELAY_SEND_TIMEOUT");
        assert!(error.is::<SendTimeout>(), "unexpected error: {error:#}");
        assert!(
            started.elapsed() >= RELAY_SEND_TIMEOUT,
            "timeout fired too early: {:?}",
            started.elapsed()
        );
        server.abort();
    }
}
