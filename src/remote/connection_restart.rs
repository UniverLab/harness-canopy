//! ICE restarts on a live connection: answer again, keep everything else.
//!
//! Split from [`super::connection`] for the file-size gate: when an offer
//! arrives for a connection that already exists and its ICE username
//! fragment and password both differ from the ones the host holds, the host
//! answers on the same peer connection with fresh local credentials. The
//! data channel, the session state and the attached streams stay as they
//! are, and no new TURN grant is fetched: the restart reuses the credential
//! the connection was built with.

use std::sync::Arc;
use std::time::Instant;

use super::connection::{Control, DevicePeers};
use super::hostkey::HostKey;
use super::peer::LivePeerHandle;
use super::relay::SignalTx;
use super::signaling::{self, is_ice_restart_creds, MAX_ICE_RESTARTS};

/// One verified ICE restart routed into a live peer.
pub struct RestartRequest {
    /// The restart offer SDP verbatim.
    pub sdp: String,
    /// Host key signing the restart answer.
    pub host: Arc<HostKey>,
    /// Who the restart answer is bound to.
    pub reply: RestartReply,
    /// Where the restart answer goes.
    pub signal: SignalTx,
}

impl std::fmt::Debug for Control {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ice(candidate, at) => formatter
                .debug_tuple("Ice")
                .field(candidate)
                .field(at)
                .finish(),
            Self::Grant { grant, upload } => formatter
                .debug_struct("Grant")
                .field("grant", grant)
                .field("upload", upload)
                .finish(),
            Self::Restart(request) => formatter
                .debug_struct("Restart")
                .field("sdp", &request.sdp)
                .field("reply", &request.reply)
                .finish(),
        }
    }
}

/// Who a restart answer is bound to: the paired device, or the guest key.
#[derive(Debug, Clone)]
pub enum RestartReply {
    /// A paired device: the answer binds to its id and offer signature.
    Device {
        /// The paired device the restart offer verified against.
        device_id: String,
        /// The restart offer's signature, echoed in the signed payload.
        sig_b64: String,
    },
    /// A guest peer: the answer binds to its `guest-{uid}` key.
    Guest {
        /// The guest peer key the restart offer verified against.
        guest_key: String,
    },
}

/// What one verified offer means for the live peer it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartRoute {
    /// Not a restart: no live peer, another connection, or the same
    /// credentials — the offer walks the normal answer path.
    NotRestart,
    /// A restart within budget: the live peer answers, the caller returns.
    Accepted,
    /// A restart past [`MAX_ICE_RESTARTS`]: the caller refuses it, and the
    /// connection continues as it was.
    LimitReached,
}

impl DevicePeers {
    /// Stamp the ICE credentials one offer connected with, so a later offer
    /// can be told apart from a restart of this connection. Only the peer
    /// generation that registered under `token` is stamped: a stale
    /// generation must never overwrite its replacement's credentials.
    pub fn set_remote_creds(
        &self,
        key: &str,
        token: &Arc<tokio_util::sync::CancellationToken>,
        sdp: &str,
    ) {
        let Ok(mut map) = self.inner.lock() else {
            return;
        };
        if let Some(handle) = map.get_mut(key) {
            if Arc::ptr_eq(&handle.token, token) {
                handle.remote_creds = signaling::ice_credentials(sdp);
            }
        }
    }

    /// Route one verified offer to the live peer it may restart: same relay
    /// connection, known credentials, and both halves changed. Within
    /// budget the live peer is sent the restart and the caller returns;
    /// past it the caller refuses. Anything else is not a restart — no
    /// registered peer, another connection, missing credentials, or the
    /// same credentials — and the offer walks the normal answer path.
    ///
    /// A restart never touches the relay's credential endpoint: answering
    /// reuses the connection's own credential.
    pub fn try_ice_restart(
        &self,
        key: &str,
        from: &str,
        sdp: &str,
        host: &Arc<HostKey>,
        reply: RestartReply,
        signal: &SignalTx,
    ) -> RestartRoute {
        let Some(next) = signaling::ice_credentials(sdp) else {
            return RestartRoute::NotRestart;
        };
        let Ok(mut map) = self.inner.lock() else {
            return RestartRoute::NotRestart;
        };
        let Some(handle) = map.get_mut(key) else {
            return RestartRoute::NotRestart;
        };
        if handle.from != from {
            return RestartRoute::NotRestart;
        }
        let Some(prev) = handle.remote_creds.clone() else {
            return RestartRoute::NotRestart;
        };
        if !is_ice_restart_creds(&prev, &next) {
            return RestartRoute::NotRestart;
        }
        if handle.restarts >= MAX_ICE_RESTARTS {
            return RestartRoute::LimitReached;
        }
        let restart = Control::Restart(RestartRequest {
            sdp: sdp.to_string(),
            host: Arc::clone(host),
            reply,
            signal: signal.clone(),
        });
        if handle.control.send(restart).is_err() {
            return RestartRoute::NotRestart;
        }
        handle.restarts += 1;
        handle.remote_creds = Some(next);
        RestartRoute::Accepted
    }
}

/// Answer one restart on the live peer: the answer goes out over `signal`
/// like any answer, and a failed answer is refused while the peer — its
/// channel, bridge and streams — continues as it was.
pub fn spawn_restart_answer(peer: LivePeerHandle, from: String, request: RestartRequest) {
    tokio::spawn(async move {
        match peer.answer_restart(&request.sdp).await {
            Ok(answer_sdp) => {
                let body = match &request.reply {
                    RestartReply::Device { device_id, sig_b64 } => {
                        signaling::answer_body(&request.host, device_id, sig_b64, &answer_sdp)
                    }
                    RestartReply::Guest { guest_key } => {
                        signaling::guest_answer_body(&request.host, guest_key, &answer_sdp)
                    }
                };
                let sent = request.signal.send((from, body)).is_ok();
                peer.note_answer_delivery(&answer_sdp, sent, Instant::now());
            }
            Err(error) => {
                tracing::warn!("remote: the ICE restart answer failed: {error:#}");
                let _ = request.signal.send((
                    from,
                    signaling::connect_fail(signaling::Refusal::BadSignature),
                ));
            }
        }
    });
}
