//! The live half of a [`Peer`](super::peer::Peer), kept for a late credential
//! or an ICE restart.
//!
//! Split from [`super::peer`] for the file-size gate: the late TURN fetch
//! outlives the offer's wait, and this handle lets it add the relay to the
//! connection the session is already serving. An ICE restart answers through
//! the same handle, so it carries the gather signal, the restart lock and
//! the attempt counters too.

use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context as _, Result};
use tokio::sync::{mpsc, Mutex};
use webrtc::peer_connection::{
    PeerConnection, RTCConfigurationBuilder, RTCIceServer, RTCSessionDescription,
};

use super::peer::{
    bounded, local_sdp, IceServer, LinkState, Peer, ANSWER_GATHER_GRACE, NEGOTIATION_TIMEOUT,
};
use super::peer_attempt::{strip_excluded_sdp_candidates, AttemptStats};

/// The live half of a [`Peer`] kept for a late credential or a restart: the
/// same connection the session serves, so adding the relay — or answering a
/// restart offer — reaches the connection the device is still negotiating or
/// already on.
#[derive(Clone)]
pub struct LivePeerHandle {
    pc: Arc<dyn PeerConnection>,
    link: Arc<std::sync::Mutex<LinkState>>,
    /// Fires when ICE gathering completes; shared with the [`Peer`].
    gathered: Arc<Mutex<mpsc::Receiver<()>>>,
    /// Serializes restarts on this connection; shared with the [`Peer`].
    restart_lock: Arc<Mutex<()>>,
    /// Per-attempt counters shared with the [`Peer`] and its session.
    stats: Arc<std::sync::Mutex<AttemptStats>>,
}

impl Peer {
    /// A handle to this connection that outlives the [`Peer`]: the late TURN
    /// fetch uses it to add the relay to the live connection after the
    /// answer, while the [`Peer`] itself moves into its session.
    pub fn live_handle(&self) -> LivePeerHandle {
        LivePeerHandle {
            pc: Arc::clone(&self.pc),
            link: Arc::clone(&self.link),
            gathered: Arc::clone(&self.gathered),
            restart_lock: Arc::clone(&self.restart_lock),
            stats: Arc::clone(&self.stats),
        }
    }

    /// The `urls` of every server in the live configuration.
    /// Test-only: lets the offer tests watch a late credential land.
    #[cfg(test)]
    pub(crate) async fn configured_urls(&self) -> Vec<Vec<String>> {
        self.live_handle().configured_urls().await
    }
}

impl LivePeerHandle {
    /// Answers an ICE restart offer on this same connection: the remote
    /// description is replaced, fresh local credentials are gathered, and
    /// the DTLS/SCTP transport — with the data channel on it — stays as it
    /// is. The answer follows the same bounded waits as any answer, never
    /// longer than [`NEGOTIATION_TIMEOUT`] per step plus one gather grace.
    ///
    /// # Errors
    ///
    /// Returns an error when the transport is already down, or when any
    /// negotiation step fails or times out. The peer is left untouched.
    pub async fn answer_restart(&self, offer_sdp: &str) -> Result<String> {
        if self
            .link
            .lock()
            .is_ok_and(|guard| *guard == LinkState::Down)
        {
            anyhow::bail!("the connection is down");
        }
        let _restart = self.restart_lock.lock().await;
        let offer = RTCSessionDescription::offer(offer_sdp.to_string())
            .context("parse the restart offer SDP")?;
        bounded(
            NEGOTIATION_TIMEOUT,
            "set the remote restart offer",
            self.pc.set_remote_description(offer),
        )
        .await?
        .context("set the remote restart offer")?;
        let answer = bounded(
            NEGOTIATION_TIMEOUT,
            "create the restart answer",
            self.pc.create_answer(None),
        )
        .await?
        .context("create the restart answer")?;
        // A gather-complete from the previous negotiation may still sit in
        // the channel: drain it first, so the wait below ends on this
        // restart's own gather and not on a stale signal.
        {
            let mut gathered = self.gathered.lock().await;
            while gathered.try_recv().is_ok() {}
        }
        bounded(
            NEGOTIATION_TIMEOUT,
            "set the local restart answer",
            self.pc.set_local_description(answer),
        )
        .await?
        .context("set the local restart answer")?;
        // Bounded on purpose, like the first answer: whatever gathered so
        // far still travels in the SDP, and the rest trickles as usual.
        // Read back the resolved live configuration, counting only UDP
        // `turn:` URLs the driver actually allocates from.
        let configured: Vec<IceServer> = self
            .pc
            .get_configuration()
            .await
            .ice_servers()
            .iter()
            .map(|server| IceServer {
                urls: server.urls.clone(),
                username: None,
                credential: None,
            })
            .collect();
        let has_turn = super::peer_sdp::servers_have_turn(&configured);
        let deadline = tokio::time::Instant::now() + ANSWER_GATHER_GRACE;
        super::peer_sdp::wait_for_answer_ready(&self.stats, &self.gathered, has_turn, deadline)
            .await;
        local_sdp(&self.pc)
            .await
            .map(|sdp| strip_excluded_sdp_candidates(&sdp))
    }

    /// Record whether the restart answer reached the relay signal channel,
    /// mirroring [`Peer::note_answer_delivery`].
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

    /// Adds the late TURN servers to the live connection, if it can still
    /// use them. A connection that already failed or closed keeps nothing:
    /// the stored credential serves the next offer. Otherwise the servers
    /// merge into the live configuration, and the newly gathered relay
    /// candidates trickle to the device through the usual
    /// [`PeerEvent::LocalCandidate`](super::peer::PeerEvent) path — the same
    /// unconditional trickle the session already uses, since a remote that
    /// ignores them is unaffected. Best effort: a rejected update is
    /// logged and the next connection still uses the stored credential.
    pub async fn inject_turn_servers(&self, turn: Vec<IceServer>) {
        if self
            .link
            .lock()
            .is_ok_and(|guard| *guard == LinkState::Down)
        {
            return;
        }
        // Resolve hostnames before merging: literals compare equal to the
        // already-resolved configuration, so injecting the same server twice
        // never duplicates it and the driver never resolves again.
        let turn = super::peer_dns::resolve_ice_servers(turn).await;
        if turn.is_empty() {
            return;
        }
        let current = self.pc.get_configuration().await;
        let mut merged: Vec<RTCIceServer> = current.ice_servers().to_vec();
        let before = merged.len();
        for server in turn {
            let server = server.into_webrtc();
            if !merged.iter().any(|known| known.urls == server.urls) {
                merged.push(server);
            }
        }
        if merged.len() == before {
            return;
        }
        let configuration = RTCConfigurationBuilder::new()
            .with_ice_servers(merged)
            .with_ice_transport_policy(current.ice_transport_policy())
            .build();
        if let Err(error) = self.pc.set_configuration(configuration).await {
            tracing::debug!("remote: late TURN servers did not reach the live peer: {error:#}");
        }
    }

    /// The `urls` of every server in the live configuration.
    /// Test-only: lets the offer tests watch a late credential land.
    #[cfg(test)]
    pub(crate) async fn configured_urls(&self) -> Vec<Vec<String>> {
        self.pc
            .get_configuration()
            .await
            .ice_servers()
            .iter()
            .map(|server| server.urls.clone())
            .collect()
    }
}
