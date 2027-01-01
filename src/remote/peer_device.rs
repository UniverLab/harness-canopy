//! Test-facing device end of the handshake: what a browser does — open the
//! session channel, offer, apply the answer — built directly on `webrtc`.
//!
//! [`super::Peer`]'s offer-side wiring is exercised through the host half in
//! the loopback tests; this end exists so two real peers can meet in one
//! process and the bridge can be driven end to end. `webrtc` stays imported
//! under `peer` only.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use webrtc::data_channel::{DataChannel, DataChannelEvent, RTCDataChannelInit};
use webrtc::peer_connection::{
    PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCIceCandidateInit,
    RTCIceGatheringState, RTCPeerConnectionState, RTCSessionDescription,
};

use super::{CallbackFuture, CHANNEL_LABEL, GATHERING_TIMEOUT, POLL_INTERVAL};

/// One event from the device end.
#[derive(Debug)]
pub enum DeviceEvent {
    /// A local ICE candidate to hand to the host verbatim.
    Candidate(String),
    /// One inbound frame on the session channel.
    Frame(Vec<u8>),
    /// The channel, or the connection, is gone.
    Closed,
}

struct Handler {
    events: tokio::sync::mpsc::Sender<DeviceEvent>,
    gathered: tokio::sync::mpsc::Sender<()>,
}

impl PeerConnectionEventHandler for Handler {
    fn on_ice_candidate<'a, 'b>(
        &'a self,
        event: webrtc::peer_connection::RTCPeerConnectionIceEvent,
    ) -> CallbackFuture<'b>
    where
        'a: 'b,
        Self: 'b,
    {
        Box::pin(async move {
            if let Ok(init) = event.candidate.to_json() {
                if !init.candidate.is_empty() {
                    let _ = self.events.try_send(DeviceEvent::Candidate(init.candidate));
                }
            }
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
            if matches!(
                state,
                RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed
            ) {
                let _ = self.events.try_send(DeviceEvent::Closed);
            }
        })
    }
}

/// The device half of one session: connection, channel, event queue.
pub struct DeviceSide {
    pc: Arc<dyn PeerConnection>,
    channel: Arc<dyn DataChannel>,
    events: tokio::sync::Mutex<tokio::sync::mpsc::Receiver<DeviceEvent>>,
    /// Fires when ICE gathering completes; kept so a restart can wait for
    /// its own gather after draining a stale signal.
    gathered: tokio::sync::Mutex<tokio::sync::mpsc::Receiver<()>>,
}

impl DeviceSide {
    /// Open the session channel, set the local offer, return the offer SDP.
    ///
    /// # Errors
    ///
    /// Returns an error when the connection or the channel cannot be built
    /// or the offer cannot be created and applied.
    pub async fn offer() -> Result<(String, Self)> {
        Self::offer_channel(CHANNEL_LABEL, true).await
    }

    /// Open a channel with a chosen label or ordering, so a test can play
    /// a device that asks for something the host must refuse.
    ///
    /// # Errors
    ///
    /// Same as [`offer`](Self::offer).
    pub async fn offer_channel(label: &str, ordered: bool) -> Result<(String, Self)> {
        let (events_tx, events) = tokio::sync::mpsc::channel(64);
        let (gathered_tx, gathered_rx) = tokio::sync::mpsc::channel(1);
        let gathered = tokio::sync::Mutex::new(gathered_rx);
        let pump_events = events_tx.clone();
        let handler = Arc::new(Handler {
            events: events_tx,
            gathered: gathered_tx,
        });
        let pc: Arc<dyn PeerConnection> = Arc::new(
            PeerConnectionBuilder::new()
                .with_handler(handler)
                .with_udp_addrs(vec!["127.0.0.1:0"])
                .build()
                .await
                .context("build the device peer connection")?,
        );
        let options = RTCDataChannelInit {
            ordered,
            ..Default::default()
        };
        let channel = pc
            .create_data_channel(label, Some(options))
            .await
            .context("create the session channel")?;
        let pump_channel = Arc::clone(&channel);
        tokio::spawn(async move {
            while let Some(event) = pump_channel.poll().await {
                match event {
                    DataChannelEvent::OnMessage(message) => {
                        if pump_events
                            .send(DeviceEvent::Frame(message.data.to_vec()))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    DataChannelEvent::OnClose => break,
                    _ => {}
                }
            }
            let _ = pump_events.send(DeviceEvent::Closed).await;
        });
        let offer = pc
            .create_offer(None)
            .await
            .context("create the device offer")?;
        pc.set_local_description(offer)
            .await
            .context("set the device local offer")?;
        let sdp = local_sdp_after_gather(&pc, &gathered).await?;
        Ok((
            sdp,
            Self {
                pc,
                channel,
                events: tokio::sync::Mutex::new(events),
                gathered,
            },
        ))
    }

    /// Offer new ICE credentials on this same connection: the host answers
    /// with a restart and the session channel stays as it is.
    ///
    /// # Errors
    ///
    /// Returns an error when the restart or the offer cannot be applied.
    pub async fn restart_offer(&self) -> Result<String> {
        self.pc
            .restart_ice()
            .await
            .context("restart ICE for the new offer")?;
        let offer = self
            .pc
            .create_offer(None)
            .await
            .context("create the restart offer")?;
        // A gather-complete from the previous negotiation may still sit in
        // the channel: drain it so the wait below ends on this offer's own
        // gather, with fresh credentials in the SDP.
        {
            let mut gathered = self.gathered.lock().await;
            while gathered.try_recv().is_ok() {}
        }
        self.pc
            .set_local_description(offer)
            .await
            .context("set the local restart offer")?;
        local_sdp_after_gather(&self.pc, &self.gathered).await
    }

    /// Apply the host's answer, completing the handshake.
    ///
    /// # Errors
    ///
    /// Returns an error when the answer does not parse or is rejected.
    pub async fn accept(&self, answer_sdp: &str) -> Result<()> {
        let answer = RTCSessionDescription::answer(answer_sdp.to_string())
            .context("parse the answer SDP")?;
        self.pc
            .set_remote_description(answer)
            .await
            .context("set the remote answer")
    }

    /// Next event from the device end, or `None` once it has ended.
    pub async fn next(&self) -> Option<DeviceEvent> {
        self.events.lock().await.recv().await
    }

    /// Add a host ICE candidate.
    ///
    /// # Errors
    ///
    /// Returns an error when the connection rejects the candidate.
    pub async fn add_candidate(&self, candidate: &str) -> Result<()> {
        let init = RTCIceCandidateInit {
            candidate: candidate.to_string(),
            ..Default::default()
        };
        self.pc
            .add_ice_candidate(init)
            .await
            .context("add a host ICE candidate")
    }

    /// Send one text frame on the session channel.
    ///
    /// # Errors
    ///
    /// Returns an error when the channel is no longer open.
    pub async fn send_text(&self, text: &str) -> Result<()> {
        self.channel
            .send_text(text)
            .await
            .context("send on the session channel")
    }
}

/// Waits for this offer's ICE gather and returns the local SDP carrying its
/// credentials, bounded by [`GATHERING_TIMEOUT`] twice: once for the gather
/// itself, once for the description to appear.
async fn local_sdp_after_gather(
    pc: &Arc<dyn PeerConnection>,
    gathered: &tokio::sync::Mutex<tokio::sync::mpsc::Receiver<()>>,
) -> Result<String> {
    let _ = tokio::time::timeout(GATHERING_TIMEOUT, async {
        gathered.lock().await.recv().await
    })
    .await;
    tokio::time::timeout(GATHERING_TIMEOUT, async {
        loop {
            if let Some(description) = pc.local_description().await {
                return description.sdp;
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("no local offer after ICE gathering"))
}
