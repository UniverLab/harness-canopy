//! WebRTC transport for one paired device; the only module importing `webrtc`.
//!
//! The relay only carries signaling: the host and the device then speak over a
//! direct `SCTP` data channel, authenticated end to end by the DTLS fingerprint
//! inside the signed SDP. This module owns that half of the protocol:
//!
//! - [`servers_for_offer`] asks the relay for a short-lived TURN credential
//!   within a bounded wait, falling back to STUN when the relay has none in time.
//! - [`Peer::answer_offer`] is the host side: a device's offer goes in, the
//!   answer SDP comes out, and the accepted channel arrives through
//!   [`Peer::next`] as [`PeerEvent::Channel`].
//! - [`Peer::offer`] is the device side, used by tests to drive a real peer.
//!
//! Only the channel labelled `canopy-session-v1` is accepted; a device that
//! opens anything else has it closed without a reply.
//!
//! The connection's own callbacks cannot await the consumer, so they push into
//! a bounded queue with `try_send` and drop on overflow: a slow reader must
//! never stall the `webrtc` driver.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context as _, Result};
use tokio::sync::{mpsc, Mutex};
use webrtc::data_channel::{DataChannel, DataChannelEvent, RTCDataChannelInit};
use webrtc::peer_connection::{
    PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCConfigurationBuilder,
    RTCIceCandidateInit, RTCIceGatheringState, RTCIceServer, RTCPeerConnectionIceEvent,
    RTCPeerConnectionState, RTCSessionDescription, SettingEngineBuilder,
};

use super::peer_attempt::{classify, snapshot_ice, AttemptStats, EarlyIce};
/// Single-attempt fetch, for the fake relay in `connection_tests` only.
#[cfg(test)]
pub use super::peer_ice::fetch_ice_servers;
/// TURN servers for one offer, the wait bounded; see [`super::peer_ice_offer`].
/// Test-only: production answers through [`servers_for_offer_with_late`].
#[cfg(test)]
pub use super::peer_ice_offer::servers_for_offer;
/// The offer path that also hands back its late fetch, and the task that
/// injects that fetch into the live connection; see [`super::peer_ice_offer`].
pub(crate) use super::peer_ice_offer::{inject_when_ready, servers_for_offer_with_late};
/// The live half of a [`Peer`], kept for the late fetch; see [`super::peer_live`].
pub(crate) use super::peer_live::LivePeerHandle;
use super::signaling::IceCandidate;

/// The one data channel label this transport accepts.
pub const CHANNEL_LABEL: &str = "canopy-session-v1";

/// How long to wait for ICE gathering before answering with what we have.
const GATHERING_TIMEOUT: Duration = Duration::from_secs(10);

/// How long the host waits for candidates before answering an offer. Host
/// and server-reflexive candidates land well inside it; TURN allocations can
/// take the full [`GATHERING_TIMEOUT`] (or never finish), so whatever arrives
/// later is trickled as `ice` frames instead of holding the answer back.
pub(super) const ANSWER_GATHER_GRACE: Duration = Duration::from_millis(500);

/// How often to re-check for a local description while ICE gathers.
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Longest one WebRTC negotiation step (building the connection, creating or
/// applying an offer/answer, or opening the data channel) may wait before
/// failing.
pub const NEGOTIATION_TIMEOUT: Duration = Duration::from_secs(10);

/// Longest one live data-channel or ICE operation (`add_ice_candidate`,
/// `send_text`, or `close`) may wait before failing instead of hanging the
/// peer task.
pub const CHANNEL_OP_TIMEOUT: Duration = Duration::from_secs(10);

/// Run one `webrtc` future within `limit`, turning expiry into an error that
/// names `step`.
pub(super) async fn bounded<T, F>(limit: Duration, step: &str, fut: F) -> Result<T>
where
    F: Future<Output = T>,
{
    tokio::time::timeout(limit, fut)
        .await
        .map_err(|_| anyhow!("{step} timed out after {} s", limit.as_secs()))
}

/// Depth of the queue between the `webrtc` callbacks and [`Peer::next`].
pub(crate) const EVENT_QUEUE: usize = 64;

/// One STUN/TURN server as the relay hands it out.
#[derive(Debug, Clone)]
pub struct IceServer {
    /// `stun:`/`turn:`/`turns:` URLs, in preference order.
    pub urls: Vec<String>,
    /// TURN username, absent for STUN servers.
    pub username: Option<String>,
    /// TURN credential, absent for STUN servers.
    pub credential: Option<String>,
}

impl IceServer {
    /// Converts to the `webrtc` form, which spells absent credentials as empty.
    pub(crate) fn into_webrtc(self) -> RTCIceServer {
        RTCIceServer {
            urls: self.urls,
            username: self.username.unwrap_or_default(),
            credential: self.credential.unwrap_or_default(),
        }
    }
}

/// What the serve watchdog sees of the transport's liveness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    /// New, connecting or connected: the link may still come up or is up.
    Up,
    /// The stack reports disconnected: transient, fatal past its grace.
    Disconnected,
    /// Failed or closed: terminal, the peer ends now.
    Down,
}

/// What a [`Peer`] reports as the session progresses.
#[derive(Debug)]
pub enum PeerEvent {
    /// The accepted data channel exists: frames can be sent.
    Open,
    /// A local ICE candidate to forward to the other side verbatim.
    LocalCandidate(String),
    /// Inbound bytes from the accepted data channel.
    Channel(Vec<u8>),
    /// The accepted channel, or the whole connection, is gone.
    Closed,
}

/// Boxed future returned by the callbacks of [`PeerConnectionEventHandler`].
///
/// `webrtc` declares those callbacks through `async-trait`, and this crate does
/// not depend on it, so the implementations below spell the desugared
/// signature out instead of using the attribute macro.
type CallbackFuture<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

/// The `webrtc` event handler, forwarding every event into the [`Peer`] queue.
struct Handler {
    /// Queue shared with [`Peer::next`].
    events: mpsc::Sender<PeerEvent>,
    /// Slot holding the accepted data channel, shared with [`Peer`].
    channel: Arc<Mutex<Option<Arc<dyn DataChannel>>>>,
    /// Fires once, when ICE gathering completes.
    gathered: mpsc::Sender<()>,
    /// Latest liveness, shared with [`Peer::link_state`].
    link: Arc<std::sync::Mutex<LinkState>>,
    /// Per-attempt counters, shared with [`Peer`] and its session.
    stats: Arc<std::sync::Mutex<AttemptStats>>,
}

/// Records one local candidate and pushes it to the bounded event queue.
///
/// Drops on a full or closed queue are counted in `stats.local_dropped`
/// without ever stalling the `webrtc` callback.
pub(crate) fn dispatch_local_candidate(
    events: &mpsc::Sender<PeerEvent>,
    stats: &std::sync::Mutex<AttemptStats>,
    candidate: String,
) {
    let (typ, family) = classify(&candidate);
    let now = Instant::now();
    if let Ok(mut guard) = stats.lock() {
        guard.record_local_created(typ, family, now);
    }
    if events
        .try_send(PeerEvent::LocalCandidate(candidate))
        .is_err()
    {
        if let Ok(mut guard) = stats.lock() {
            guard.local_dropped += 1;
        }
    }
}

impl PeerConnectionEventHandler for Handler {
    fn on_ice_candidate<'a, 'b>(&'a self, event: RTCPeerConnectionIceEvent) -> CallbackFuture<'b>
    where
        'a: 'b,
        Self: 'b,
    {
        Box::pin(async move {
            // `webrtc` reports a parsed candidate here; the SDP attribute string
            // the other side has to add verbatim comes from its `to_json()`.
            let candidate = match event.candidate.to_json() {
                Ok(init) => init.candidate,
                Err(error) => {
                    if let Ok(mut guard) = self.stats.lock() {
                        guard.local_dropped += 1;
                    }
                    tracing::debug!("dropping an unsignallable ICE candidate: {error}");
                    return;
                }
            };
            // The end-of-candidates signal arrives as an empty string; there is
            // nothing for the other side to add in that case.
            if candidate.is_empty() {
                return;
            }
            dispatch_local_candidate(&self.events, &self.stats, candidate);
        })
    }

    fn on_ice_gathering_state_change<'a, 'b>(
        &'a self,
        state: RTCIceGatheringState,
    ) -> CallbackFuture<'b>
    where
        'a: 'b,
        Self: 'b,
    {
        Box::pin(async move {
            if state == RTCIceGatheringState::Complete {
                let _ = self.gathered.try_send(());
            }
        })
    }

    fn on_connection_state_change<'a, 'b>(
        &'a self,
        state: RTCPeerConnectionState,
    ) -> CallbackFuture<'b>
    where
        'a: 'b,
        Self: 'b,
    {
        Box::pin(async move {
            let link = match state {
                RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed => LinkState::Down,
                RTCPeerConnectionState::Disconnected => LinkState::Disconnected,
                _ => LinkState::Up,
            };
            let _ = self.link.lock().map(|mut guard| *guard = link);
            // `Disconnected` is often transient and recovers on its own; only
            // the terminal states end the session.
            if matches!(
                state,
                RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed
            ) {
                if let Ok(mut guard) = self.stats.lock() {
                    guard.closed = true;
                }
                let _ = self.events.try_send(PeerEvent::Closed);
            }
        })
    }

    fn on_data_channel<'a, 'b>(&'a self, data_channel: Arc<dyn DataChannel>) -> CallbackFuture<'b>
    where
        'a: 'b,
        Self: 'b,
    {
        Box::pin(async move {
            let label = data_channel.label().await.unwrap_or_default();
            let ordered = data_channel.ordered().await.unwrap_or(false);
            // Reliable means neither a retransmit cap nor a lifetime cap.
            // webrtc 0.21.1 derives `ordered` from the wire channel type but
            // hardcodes both caps to `None` for inbound channels, so this half
            // of the check is vacuous until the transport reports them; the
            // label and ordering are what actually exclude a wrong channel.
            let reliable = matches!(data_channel.max_retransmits().await, Ok(None))
                && matches!(data_channel.max_packet_life_time().await, Ok(None));
            if label != CHANNEL_LABEL || !ordered || !reliable {
                // A device may open whatever it likes; anything but one
                // ordered, reliable session channel is closed unanswered.
                let _ = data_channel.close().await;
                return;
            }
            attach_channel(&self.channel, &self.events, data_channel).await;
        })
    }
}

/// Publishes the first accepted channel and starts forwarding its inbound
/// messages. A later channel never replaces the one already in use.
async fn attach_channel(
    slot: &Arc<Mutex<Option<Arc<dyn DataChannel>>>>,
    events: &mpsc::Sender<PeerEvent>,
    data_channel: Arc<dyn DataChannel>,
) {
    let accepted = {
        let mut guard = slot.lock().await;
        if guard.is_some() {
            false
        } else {
            *guard = Some(data_channel.clone());
            true
        }
    };
    if !accepted {
        let _ = data_channel.close().await;
        return;
    }
    // Before this the host has nowhere to send: reporting the open channel
    // lets the connection greet the device without dropping that frame. One
    // task sends the report and then starts the pump, so `Open` always
    // precedes any `Channel` from the same channel (mpsc is FIFO per sender
    // ordering: the send completes before the pump can send), and the
    // driver never waits on a reader even when the queue is momentarily
    // full of trickled candidates.
    let events = events.clone();
    let slot = slot.clone();
    tokio::spawn(async move {
        if events.send(PeerEvent::Open).await.is_err() {
            return;
        }
        spawn_pump(data_channel, slot, events);
    });
}

/// Drains a data channel into `events` until it closes.
fn spawn_pump(
    data_channel: Arc<dyn DataChannel>,
    slot: Arc<Mutex<Option<Arc<dyn DataChannel>>>>,
    events: mpsc::Sender<PeerEvent>,
) {
    tokio::spawn(async move {
        while let Some(event) = data_channel.poll().await {
            match event {
                DataChannelEvent::OnMessage(message) => {
                    if events
                        .send(PeerEvent::Channel(message.data.to_vec()))
                        .await
                        .is_err()
                    {
                        // Nobody is reading any more; the peer is being dropped.
                        return;
                    }
                }
                DataChannelEvent::OnClose => break,
                _ => {}
            }
        }
        // Only the channel that is still in the slot reports the closure: a
        // replaced channel must not end the session that replaced it.
        let was_current = {
            let mut guard = slot.lock().await;
            let current = guard
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &data_channel));
            if current {
                *guard = None;
            }
            current
        };
        if was_current {
            let _ = events.send(PeerEvent::Closed).await;
        }
    });
}

/// One end of a paired session.
pub struct Peer {
    /// The connection that owns the sockets and the DTLS transport.
    pub(crate) pc: Arc<dyn PeerConnection>,
    /// Events the callbacks and the channel pump push into. Behind a mutex
    /// so `next` can borrow `&self` and run beside `send_text`.
    events: tokio::sync::Mutex<mpsc::Receiver<PeerEvent>>,
    /// The accepted (host) or locally created (device) channel, once there is one.
    channel: Arc<Mutex<Option<Arc<dyn DataChannel>>>>,
    /// Latest liveness the stack reported, written by the handler.
    pub(crate) link: Arc<std::sync::Mutex<LinkState>>,
    /// Per-attempt counters shared with the handler and the session.
    pub(crate) stats: Arc<std::sync::Mutex<AttemptStats>>,
    /// Fires when ICE gathering completes; shared with the live handle so a
    /// restart can drain a stale signal and wait for its own gather.
    pub(super) gathered: Arc<Mutex<mpsc::Receiver<()>>>,
    /// Serializes restarts on this connection: an answer in flight pins the
    /// remote description until its local description lands.
    pub(super) restart_lock: Arc<Mutex<()>>,
}

impl Peer {
    /// Host side: answers a device's offer and returns the answer SDP.
    ///
    /// The peer never creates a data channel of its own; it waits for the
    /// device's `canopy-session-v1` channel and reports it through
    /// [`next`](Self::next).
    ///
    /// # Errors
    ///
    /// Returns an error when the offer SDP does not parse, when the connection
    /// cannot be built, or when negotiation fails.
    pub async fn answer_offer(servers: Vec<IceServer>, offer_sdp: &str) -> Result<(String, Peer)> {
        let wiring = Wiring::build(servers).await?;
        let offer =
            RTCSessionDescription::offer(offer_sdp.to_string()).context("parse the offer SDP")?;
        bounded(
            NEGOTIATION_TIMEOUT,
            "set the remote offer",
            wiring.pc.set_remote_description(offer),
        )
        .await?
        .context("set the remote offer")?;
        if let Ok(mut guard) = wiring.stats.lock() {
            guard.remote_desc_at = Some(Instant::now());
        }
        let answer = bounded(
            NEGOTIATION_TIMEOUT,
            "create the answer",
            wiring.pc.create_answer(None),
        )
        .await?
        .context("create the answer")?;
        bounded(
            NEGOTIATION_TIMEOUT,
            "set the local answer",
            wiring.pc.set_local_description(answer),
        )
        .await?
        .context("set the local answer")?;
        answer_with_gathered_sdp(wiring, ANSWER_GATHER_GRACE).await
    }

    /// Device side: opens the `label` data channel and returns the offer SDP.
    ///
    /// The channel is ordered and reliable, matching what the host accepts.
    ///
    /// # Errors
    ///
    /// Returns an error when the connection cannot be built or when the offer
    /// cannot be created and applied.
    #[allow(dead_code)]
    pub async fn offer(servers: Vec<IceServer>, label: &str) -> Result<(String, Peer)> {
        let wiring = Wiring::build(servers).await?;
        let options = RTCDataChannelInit {
            ordered: true,
            ..Default::default()
        };
        let data_channel = bounded(
            NEGOTIATION_TIMEOUT,
            "create the data channel",
            wiring.pc.create_data_channel(label, Some(options)),
        )
        .await?
        .context("create the data channel")?;
        // The device owns the channel it opened, so its pump is started here
        // rather than from `on_data_channel`, which only sees remote channels.
        attach_channel(&wiring.channel, &wiring.events_tx, data_channel).await;
        let offer = bounded(
            NEGOTIATION_TIMEOUT,
            "create the offer",
            wiring.pc.create_offer(None),
        )
        .await?
        .context("create the offer")?;
        bounded(
            NEGOTIATION_TIMEOUT,
            "set the local offer",
            wiring.pc.set_local_description(offer),
        )
        .await?
        .context("set the local offer")?;
        answer_with_gathered_sdp(wiring, GATHERING_TIMEOUT).await
    }

    /// Device side: applies the host's answer SDP, completing the handshake.
    ///
    /// A browser device does this itself; a peer built by [`offer`](Self::offer)
    /// needs it, so it is test-facing like `offer` is.
    ///
    /// # Errors
    ///
    /// Returns an error when the answer SDP does not parse or the connection
    /// rejects it as the remote description.
    #[allow(dead_code)]
    pub async fn accept_answer(&self, answer_sdp: &str) -> Result<()> {
        let answer = RTCSessionDescription::answer(answer_sdp.to_string())
            .context("parse the answer SDP")?;
        bounded(
            NEGOTIATION_TIMEOUT,
            "set the remote answer",
            self.pc.set_remote_description(answer),
        )
        .await?
        .context("set the remote answer")
    }

    /// Next event from the connection, or `None` once it has been dropped.
    pub async fn next(&self) -> Option<PeerEvent> {
        self.events.lock().await.recv().await
    }

    /// The transport liveness most recently reported by the stack: `Up`
    /// until the first state change, then whatever the handler saw last. A
    /// poisoned lock fails open to `Up`.
    pub fn link_state(&self) -> LinkState {
        self.link.lock().map_or(LinkState::Up, |guard| *guard)
    }

    /// Shared diagnostic counters for this attempt.
    pub(crate) fn attempt_stats(&self) -> Arc<std::sync::Mutex<AttemptStats>> {
        Arc::clone(&self.stats)
    }

    /// Stamp when the offer arrived and verified.
    pub(crate) fn set_offer_at(&self, at: Instant) {
        if let Ok(mut guard) = self.stats.lock() {
            guard.offer_at = Some(at);
        }
    }

    /// Stamp when the answer was sent to the relay.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn mark_answer_sent(&self, at: Instant) {
        if let Ok(mut guard) = self.stats.lock() {
            guard.answer_at = Some(at);
            guard.answer_sealed = true;
        }
    }

    /// Record whether the answer SDP reached the relay signal channel.
    ///
    /// A successful send credits the SDP-embedded candidates to
    /// `local_sent` and stamps `answer_at`; a failed send counts them as
    /// dropped so `local_sent` only counts candidates sent to the device.
    pub(crate) fn note_answer_delivery(&self, sdp: &str, sent: bool, at: Instant) {
        if let Ok(mut guard) = self.stats.lock() {
            if sent {
                guard.record_answer_sent_candidates(sdp);
                guard.answer_at = Some(at);
                guard.answer_sealed = true;
            } else {
                guard.record_answer_dropped_candidates(sdp);
            }
        }
    }

    /// Fold any remote candidates that arrived before this peer registered.
    pub(crate) fn merge_early_ice(&self, early: EarlyIce) {
        if let Ok(mut guard) = self.stats.lock() {
            guard.merge_early_ice(early);
        }
    }

    /// Snapshot ICE statistics and format the single failed-attempt log line.
    ///
    /// Called only when the peer closes before its data channel opens, and
    /// before [`Self::close`] tears down the ICE transport.
    pub(crate) async fn finish_attempt(&self, reason: &'static str) -> String {
        let (pairs_tried, selected) = snapshot_ice(&self.pc).await;
        let close_at = Instant::now();
        let Ok(mut guard) = self.stats.lock() else {
            return format!("remote: attempt failed reason=\"{reason}\"");
        };
        guard.closed = true;
        guard.close_at = Some(close_at);
        guard.close_reason = reason;
        guard.set_ice_summary(
            pairs_tried,
            selected.as_ref().map(|(l, r)| (l.as_str(), r.as_str())),
        );
        guard.format_line()
    }

    /// Adds a candidate received from the other side.
    ///
    /// An empty candidate is the end-of-candidates marker and is ignored.
    /// `arrived_at` is when the relay routed the candidate: a candidate that
    /// arrived before the remote description still counts as early even
    /// though the serve loop only adds it now.
    ///
    /// # Errors
    ///
    /// Returns an error when the connection rejects the candidate.
    pub async fn add_remote_candidate(
        &self,
        candidate: &IceCandidate,
        arrived_at: Instant,
    ) -> Result<()> {
        if candidate.candidate.trim().is_empty() {
            return Ok(());
        }
        let init = RTCIceCandidateInit {
            candidate: candidate.candidate.clone(),
            sdp_mid: candidate.sdp_mid.clone(),
            sdp_mline_index: candidate.sdp_mline_index,
            ..Default::default()
        };
        let result = bounded(
            CHANNEL_OP_TIMEOUT,
            "add a remote ICE candidate",
            self.pc.add_ice_candidate(init),
        )
        .await
        .and_then(|inner| inner.context("add a remote ICE candidate"));
        if let Ok(mut guard) = self.stats.lock() {
            guard.record_remote_attempt_at(&candidate.candidate, result.is_ok(), arrived_at);
        }
        result
    }

    /// Sends one text frame on the accepted channel.
    ///
    /// A frame that arrives before the device opens `canopy-session-v1` is
    /// dropped: there is nowhere to put it yet, and a hub event in that window
    /// must never end the peer. The device resynchronises with `list` and
    /// `attach` once its channel is open.
    ///
    /// # Errors
    ///
    /// Returns an error only when the channel exists and no longer accepts
    /// writes.
    pub async fn send_text(&self, text: &str) -> Result<()> {
        let Some(data_channel) = self.channel.lock().await.clone() else {
            return Ok(());
        };
        bounded(
            CHANNEL_OP_TIMEOUT,
            "send on the data channel",
            data_channel.send_text(text),
        )
        .await?
        .context("send on the data channel")
    }

    /// Bytes the data channel has queued but not yet handed to the network:
    /// part of the connection's outbound budget while a send is in flight.
    pub async fn buffered_amount(&self) -> usize {
        let Some(data_channel) = self.channel.lock().await.clone() else {
            return 0;
        };
        data_channel.outstanding_bytes().await.unwrap_or(0)
    }

    /// Closes the channel and the connection; safe to call more than once.
    pub async fn close(&self) {
        if let Ok(mut guard) = self.stats.lock() {
            guard.closed = true;
        }
        let data_channel = self.channel.lock().await.clone();
        if let Some(data_channel) = data_channel {
            let _ = bounded(
                CHANNEL_OP_TIMEOUT,
                "close the data channel",
                data_channel.close(),
            )
            .await;
        }
        let _ = bounded(
            CHANNEL_OP_TIMEOUT,
            "close the peer connection",
            self.pc.close(),
        )
        .await;
    }
}

/// The pieces [`Peer`] is assembled from, kept separate so ICE gathering can
/// borrow them before the `Peer` exists.
struct Wiring {
    /// The connection.
    pc: Arc<dyn PeerConnection>,
    /// Receiver handed to the finished [`Peer`].
    events: mpsc::Receiver<PeerEvent>,
    /// Sender clone used to start channel pumps after the handler owns one.
    events_tx: mpsc::Sender<PeerEvent>,
    /// Channel slot shared with the handler.
    channel: Arc<Mutex<Option<Arc<dyn DataChannel>>>>,
    /// Fires when ICE gathering completes.
    gathered: mpsc::Receiver<()>,
    /// Liveness cell shared with the handler.
    link: Arc<std::sync::Mutex<LinkState>>,
    /// Per-attempt diagnostic counters shared with the handler.
    stats: Arc<std::sync::Mutex<AttemptStats>>,
}

impl Wiring {
    /// Builds the connection and its handler.
    async fn build(servers: Vec<IceServer>) -> Result<Self> {
        let (events_tx, events) = mpsc::channel(EVENT_QUEUE);
        let (gathered, gathered_rx) = mpsc::channel(1);
        let channel = Arc::new(Mutex::new(None));
        let link = Arc::new(std::sync::Mutex::new(LinkState::Up));
        let stats = Arc::new(std::sync::Mutex::new(AttemptStats::default()));
        let handler = Arc::new(Handler {
            events: events_tx.clone(),
            channel: channel.clone(),
            gathered,
            link: Arc::clone(&link),
            stats: Arc::clone(&stats),
        });
        let configuration = RTCConfigurationBuilder::new()
            .with_ice_servers(servers.into_iter().map(IceServer::into_webrtc).collect())
            .build();
        // The wildcard binds every interface *except* loopback and link-local;
        // the explicit loopback socket is what lets a device on this host —
        // including the loopback tests — reach the peer.
        let pc: Arc<dyn PeerConnection> = Arc::new(
            bounded(
                NEGOTIATION_TIMEOUT,
                "build the peer connection",
                PeerConnectionBuilder::new()
                    .with_configuration(configuration)
                    .with_handler(handler)
                    .with_setting_engine(
                        SettingEngineBuilder::new()
                            .with_ice_connection_attempts(None, Some(super::peer_ice::ICE_PROBES))
                            .build(),
                    )
                    .with_udp_addrs(vec!["0.0.0.0:0", "127.0.0.1:0"])
                    .build(),
            )
            .await?
            .context("build the peer connection")?,
        );
        Ok(Self {
            pc,
            events,
            events_tx,
            channel,
            gathered: gathered_rx,
            link,
            stats,
        })
    }

    /// Splits into the returned SDP and the finished [`Peer`].
    fn into_peer(self) -> Peer {
        Peer {
            pc: self.pc,
            events: tokio::sync::Mutex::new(self.events),
            channel: self.channel,
            link: self.link,
            stats: self.stats,
            gathered: Arc::new(Mutex::new(self.gathered)),
            restart_lock: Arc::new(Mutex::new(())),
        }
    }
}

/// Waits for ICE gathering (at most `wait`) and returns the local SDP plus
/// the peer.
async fn answer_with_gathered_sdp(mut wiring: Wiring, wait: Duration) -> Result<(String, Peer)> {
    // Bounded on purpose: a peer that never finishes gathering (a TURN server
    // that stays silent, say) must not hang the pairing, and the candidates
    // gathered so far still travel in the SDP.
    let _ = tokio::time::timeout(wait, wiring.gathered.recv()).await;
    let sdp = local_sdp(&wiring.pc).await?;
    // Seal the grace window now that the SDP is read, but do not credit
    // `local_sent` yet: the candidates only count once the signaling send
    // in `relay_offer` succeeds (see `note_answer_delivery`).
    if let Ok(mut guard) = wiring.stats.lock() {
        guard.answer_sealed = true;
    }
    Ok((sdp, wiring.into_peer()))
}

/// Waits until the local description is available, bounded by
/// [`GATHERING_TIMEOUT`].
pub(super) async fn local_sdp(pc: &Arc<dyn PeerConnection>) -> Result<String> {
    let wait = async {
        loop {
            if let Some(description) = pc.local_description().await {
                return description.sdp;
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    };
    tokio::time::timeout(GATHERING_TIMEOUT, wait)
        .await
        .map_err(|_| anyhow!("no local description after ICE gathering"))
}

/// Test-facing device end of the handshake, split into `peer_device.rs` to
/// keep this file under the size gate.
#[cfg(test)]
#[path = "peer_device.rs"]
pub mod device_side;

#[cfg(test)]
#[path = "peer_timeout_tests.rs"]
mod timeout_tests;
