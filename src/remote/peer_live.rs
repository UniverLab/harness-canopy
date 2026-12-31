//! The live half of a [`Peer`](super::peer::Peer), kept for a late credential.
//!
//! Split from [`super::peer`] for the file-size gate: the late TURN fetch
//! outlives the offer's wait, and this handle lets it add the relay to the
//! connection the session is already serving.

use std::sync::Arc;

use webrtc::peer_connection::{PeerConnection, RTCConfigurationBuilder, RTCIceServer};

use super::peer::{IceServer, LinkState, Peer};

/// The live half of a [`Peer`] kept for a late TURN credential: the same
/// connection the session serves, so adding the relay here reaches the
/// connection the device is still negotiating or already on.
#[derive(Clone)]
pub struct LivePeerHandle {
    pc: Arc<dyn PeerConnection>,
    link: Arc<std::sync::Mutex<LinkState>>,
}

impl Peer {
    /// A handle to this connection that outlives the [`Peer`]: the late TURN
    /// fetch uses it to add the relay to the live connection after the
    /// answer, while the [`Peer`] itself moves into its session.
    pub fn live_handle(&self) -> LivePeerHandle {
        LivePeerHandle {
            pc: Arc::clone(&self.pc),
            link: Arc::clone(&self.link),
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
        let current = self.pc.get_configuration().await;
        let mut merged: Vec<RTCIceServer> = current.ice_servers().to_vec();
        for server in turn {
            let server = server.into_webrtc();
            if !merged.iter().any(|known| known.urls == server.urls) {
                merged.push(server);
            }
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
