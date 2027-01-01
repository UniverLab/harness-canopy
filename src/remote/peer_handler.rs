//! The `webrtc` connection event handler for one paired device.
//!
//! Split from [`super::peer`] for the file-size gate: the callbacks that
//! forward connection events into the [`Peer`](super::peer::Peer) queue live
//! here, while the handshake and session API stay in [`super::peer`].

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

use tokio::sync::{mpsc, Mutex};
use webrtc::data_channel::{DataChannel, DataChannelEvent};
use webrtc::peer_connection::{
    PeerConnectionEventHandler, RTCIceGatheringState, RTCPeerConnectionIceEvent,
    RTCPeerConnectionState,
};

use super::peer::{LinkState, PeerEvent, CHANNEL_LABEL};
use super::peer_attempt::{candidate_excluded, classify, AttemptStats};

/// Boxed future returned by the callbacks of [`PeerConnectionEventHandler`].
///
/// `webrtc` declares those callbacks through `async-trait`, and this crate does
/// not depend on it, so the implementations below spell the desugared
/// signature out instead of using the attribute macro.
pub(crate) type CallbackFuture<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

/// The `webrtc` event handler, forwarding every event into the [`Peer`](super::peer::Peer) queue.
pub(crate) struct Handler {
    /// Queue shared with [`Peer::next`](super::peer::Peer::next).
    pub(crate) events: mpsc::Sender<PeerEvent>,
    /// Slot holding the accepted data channel, shared with [`Peer`](super::peer::Peer).
    pub(crate) channel: Arc<Mutex<Option<Arc<dyn DataChannel>>>>,
    /// Fires once, when ICE gathering completes.
    pub(crate) gathered: mpsc::Sender<()>,
    /// Latest liveness, shared with [`Peer::link_state`](super::peer::Peer::link_state).
    pub(crate) link: Arc<std::sync::Mutex<LinkState>>,
    /// Per-attempt counters, shared with [`Peer`](super::peer::Peer) and its session.
    pub(crate) stats: Arc<std::sync::Mutex<AttemptStats>>,
}

/// Records one local candidate and pushes it to the bounded event queue.
///
/// Unreachable addresses (see [`candidate_excluded`]) and drops on a full or
/// closed queue are counted in `stats.local_dropped` without ever stalling the
/// `webrtc` callback.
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
    // Unreachable addresses never leave the host: count them dropped here,
    // before the signal channel, so the device never sees them.
    if candidate_excluded(&candidate) {
        if let Ok(mut guard) = stats.lock() {
            guard.local_dropped += 1;
        }
        return;
    }
    if let Ok(mut guard) = stats.lock() {
        guard.record_gathered_sendable(typ);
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
pub(crate) async fn attach_channel(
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
