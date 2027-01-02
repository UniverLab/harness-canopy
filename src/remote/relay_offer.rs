//! Answering offers: the device path and the guest path.
//!
//! Split from [`super::relay`] for the file-size gate: both handlers are
//! [`RelayRuntime`] methods (same crate, so the inherent impl can live
//! here) over the runtime's `pub(crate)` fields. Bodies moved verbatim —
//! this module changes no behavior, only the address.

use std::sync::Arc;
use std::time::Instant;

use serde_json::Value;

use super::connection::{self, PeerSession};
use super::connection_restart::{RestartReply, RestartRoute};
use super::guest::{GuestOffer, GuestVerify};
use super::peer;
use super::peer_attempt::EarlyIce;
use super::relay::{RelayRuntime, SignalTx};
use super::signaling::{self, Refusal};
use super::trust;

impl RelayRuntime {
    /// The replay registry, locked for one offer check: a poisoned mutex
    /// still yields its guard instead of refusing the offer.
    fn lock_seen_offers(&self) -> std::sync::MutexGuard<'_, signaling::SeenOffers> {
        self.seen_offers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Verify a device offer against the replay registry; refuses and returns
    /// `None` when the offer is stale, replayed, or badly signed.
    fn check_device_offer(
        &self,
        body: &Value,
        now: i64,
        from: &str,
        signal: &SignalTx,
    ) -> Option<signaling::Offer> {
        let host_id = self.host.host_id();
        let mut seen = self.lock_seen_offers();
        let offer =
            match signaling::verify_offer_seen(&self.devices, &host_id, body, now, &mut seen) {
                Ok(offer) => offer,
                Err(refusal) => {
                    let _ = signal.send((from.to_string(), signaling::connect_fail(refusal)));
                    return None;
                }
            };
        drop(seen);
        Some(offer)
    }

    /// Verify a guest offer against the relay-attested identity; refuses and
    /// returns `None` when the offer is stale, replayed, or unauthorized.
    fn check_guest_offer(
        &self,
        body: &Value,
        now: i64,
        from: &str,
        signal: &SignalTx,
        host_id: &str,
    ) -> Option<GuestOffer> {
        let mut seen = self.lock_seen_offers();
        let offer = match self.guests.verify_guest_offer(
            &self.db,
            &self.github_login,
            body,
            from,
            GuestVerify {
                host_id,
                now,
                seen: &mut seen,
            },
        ) {
            Ok(offer) => offer,
            Err(refusal) => {
                let _ = signal.send((from.to_string(), signaling::connect_fail(refusal)));
                return None;
            }
        };
        drop(seen);
        Some(offer)
    }

    /// Verify an offer, refuse it, or build the answer off the socket loop.
    pub(crate) fn start_offer(&self, body: &Value, now: i64, from: &str, signal: &SignalTx) {
        let offer_at = Instant::now();
        let Some(offer) = self.check_device_offer(body, now, from, signal) else {
            return;
        };
        // The hub is the enforcement point: a login without a grant never
        // gets a peer, so untrusted guests cannot even occupy a slot.
        let Some(grant) = trust::resolve_grant_at(
            &self.db,
            &self.github_login,
            &offer.device.github_login,
            now,
        ) else {
            let _ = signal.send((
                from.to_string(),
                signaling::connect_fail(Refusal::Forbidden),
            ));
            return;
        };
        let can_upload = trust::resolve_upload_at(
            &self.db,
            &self.github_login,
            &offer.device.github_login,
            now,
        );
        let owner = trust::is_owner_login(&self.github_login, &offer.device.github_login);
        let Some(sessions) = self.sessions.clone() else {
            let _ = signal.send((from.to_string(), signaling::connect_fail(Refusal::Busy)));
            return;
        };
        let device_id = offer.device.id.clone();
        // An ICE restart answers on the connection that already exists — no
        // new TURN grant, same channel — instead of building a new peer.
        if self.handle_device_restart(&offer, from, signal) {
            return;
        }
        let token = self.connections.register(&device_id);
        let (control_tx, control_rx) = tokio::sync::mpsc::unbounded_channel();
        if !self
            .peers
            .register(&device_id, from, Arc::clone(&token), control_tx)
        {
            self.connections.release(&device_id, &token);
            let _ = signal.send((from.to_string(), signaling::connect_fail(Refusal::Busy)));
            return;
        }
        let early_ice = self.peers.take_early_ice(from);
        self.peers.set_remote_creds(&device_id, &token, &offer.sdp);
        let host = Arc::clone(&self.host);
        let devices = self.devices.clone();
        let peers = self.peers.clone();
        let connections = self.connections.clone();
        // Read fresh per offer so a setting change applies to the next
        // connection; moved into the spawn below.
        let stun_fallback = crate::domain::canopy_config::CanopyConfig::load(&self.data_dir)
            .remote
            .stun_fallback;
        let relay_url = self.relay_url.clone();
        let bearer = self.bearer.clone();
        let signal = signal.clone();
        let from = from.to_string();
        let data_dir = self.data_dir.clone();
        tokio::spawn(async move {
            let (servers, late) =
                peer::servers_for_offer_with_late(&relay_url, &bearer, &stun_fallback).await;
            let answered = peer::Peer::answer_offer(servers, &offer.sdp).await;
            let Ok((sdp, peer)) = answered else {
                peers.remove(&device_id, &token);
                connections.release(&device_id, &token);
                let _ = signal.send((from, signaling::connect_fail(Refusal::BadSignature)));
                return;
            };
            prepare_answered_peer(&peer, offer_at, early_ice, late);
            let answer = signaling::answer_body(&host, &device_id, &offer.sig_b64, &sdp);
            let sent = signal.send((from.clone(), answer)).is_ok();
            peer.note_answer_delivery(&sdp, sent, Instant::now());
            let _ = devices.touch(&device_id);
            let stats = peer.attempt_stats();
            let (ice_mid, ice_mline) = signaling::offer_data_section(&offer.sdp);
            if let Ok(mut guard) = stats.lock() {
                guard.ice_mid = ice_mid;
                guard.ice_mline = ice_mline;
            }
            connection::spawn(PeerSession {
                peer,
                device_id,
                state: sessions,
                peers,
                connections,
                token,
                control: control_rx,
                signal,
                from,
                grant,
                can_upload,
                owner,
                data_dir,
                max_frame: connection::peer_frame_cap(&offer.sdp),
                stats,
            });
        });
    }

    /// Verify a guest offer, refuse it, or build the answer off the socket
    /// loop. The guest path needs no device row: relay-attested identity
    /// plus a live grant, and — without a valid binding proof for a live
    /// invite — a signature over the offer checked against the registered
    /// key and the replay registry. A keyless login without such a proof
    /// is refused. The peer is keyed `guest-{uid}` and skips the
    /// `last_seen` touch, which belongs to the device registry. A refused
    /// offer changes nothing. An accepted redeeming offer registers the
    /// guest's key, and once its answer is built binds the invite to that
    /// device: the invite is bound, not spent, so it keeps opening the door
    /// for the same device after a cut or a reload until it expires or the
    /// owner revokes it. An offer whose answer fails leaves the invite
    /// unbound.
    pub(crate) fn start_guest_offer(&self, body: &Value, now: i64, from: &str, signal: &SignalTx) {
        let offer_at = Instant::now();
        let host_id = self.host.host_id();
        let Some(offer) = self.check_guest_offer(body, now, from, signal, &host_id) else {
            return;
        };
        let guest_key = format!("guest-{}", offer.uid);
        // An ICE restart answers on the connection that already exists — no
        // new TURN grant, same channel — instead of building a new peer. A
        // refused offer above or here registers nothing; the invite binds
        // later, once the answer exists. This check precedes the key
        // registration and the sessions check on purpose: a verified offer
        // that is not a restart still registers its key even when no
        // sessions are attached to answer it.
        if self.handle_guest_restart(&guest_key, &offer.sdp, from, signal) {
            return;
        }
        self.register_guest_key(&host_id, &offer, body, now);
        let Some(sessions) = self.sessions.clone() else {
            let _ = signal.send((from.to_string(), signaling::connect_fail(Refusal::Busy)));
            return;
        };
        let token = self.connections.register(&guest_key);
        let (control_tx, control_rx) = tokio::sync::mpsc::unbounded_channel();
        if !self.peers.register_guest(
            &guest_key,
            from,
            Arc::clone(&token),
            control_tx,
            connection::GuestMeta {
                login: offer.login.clone(),
                grant: offer.grant.clone(),
                upload: offer.upload,
            },
        ) {
            self.connections.release(&guest_key, &token);
            let _ = signal.send((from.to_string(), signaling::connect_fail(Refusal::Busy)));
            return;
        }
        let early_ice = self.peers.take_early_ice(from);
        self.peers.set_remote_creds(&guest_key, &token, &offer.sdp);
        let host = Arc::clone(&self.host);
        let peers = self.peers.clone();
        let connections = self.connections.clone();
        // Read fresh per offer so a setting change applies to the next
        // connection; moved into the spawn below.
        let stun_fallback = crate::domain::canopy_config::CanopyConfig::load(&self.data_dir)
            .remote
            .stun_fallback;
        let relay_url = self.relay_url.clone();
        let bearer = self.bearer.clone();
        let signal = signal.clone();
        let from = from.to_string();
        let data_dir = self.data_dir.clone();
        let db = self.db.clone();
        let uid = offer.uid;
        tokio::spawn(async move {
            let (servers, late) =
                peer::servers_for_offer_with_late(&relay_url, &bearer, &stun_fallback).await;
            let answered = peer::Peer::answer_offer(servers, &offer.sdp).await;
            let Ok((sdp, peer)) = answered else {
                peers.remove(&guest_key, &token);
                connections.release(&guest_key, &token);
                let _ = signal.send((from, signaling::connect_fail(Refusal::BadSignature)));
                return;
            };
            prepare_answered_peer(&peer, offer_at, early_ice, late);
            // The invite binds only once its answer exists: a failed answer
            // above leaves the invitation unbound and usable.
            let _ = db.bind_invites_for_uid(uid, now);
            let answer = signaling::guest_answer_body(&host, &guest_key, &sdp);
            let sent = signal.send((from.clone(), answer)).is_ok();
            peer.note_answer_delivery(&sdp, sent, Instant::now());
            let stats = peer.attempt_stats();
            let (ice_mid, ice_mline) = signaling::offer_data_section(&offer.sdp);
            if let Ok(mut guard) = stats.lock() {
                guard.ice_mid = ice_mid;
                guard.ice_mline = ice_mline;
            }
            connection::spawn(PeerSession {
                peer,
                device_id: guest_key,
                state: sessions,
                peers,
                connections,
                token,
                control: control_rx,
                signal,
                from,
                grant: offer.grant,
                can_upload: offer.upload,
                // A guest offer is never the owner's paired device.
                owner: false,
                data_dir,
                max_frame: connection::peer_frame_cap(&offer.sdp),
                stats,
            });
        });
    }

    /// Bind the guest's key on its redeeming offer only: when the body
    /// carries a `pubkey` whose binding MAC verifies against a live
    /// invite's secret and whose proof of possession verifies, store it,
    /// replacing any registered key. A `pubkey` without a valid `bind`
    /// binds nothing; any other `pubkey` field is ignored. Failures log the
    /// login only, never the secret, the MAC, the signature or the key.
    fn register_guest_key(&self, host_id: &str, offer: &GuestOffer, body: &Value, now: i64) {
        let Some(pubkey) = body.get("pubkey").and_then(Value::as_str) else {
            return;
        };
        if !super::guest_bind::redeeming_proof_ok(
            &self.db,
            host_id,
            &offer.login,
            offer.uid,
            body,
            now,
        ) {
            return;
        }
        if self.db.set_guest_pubkey(&offer.login, pubkey).is_ok() {
            tracing::info!("remote: guest key registered for {}", offer.login);
        }
    }

    /// Answer a device ICE restart on its live connection, or refuse past
    /// the budget. `true` means the offer was a restart and is fully
    /// handled; `false` walks the normal answer path.
    fn handle_device_restart(
        &self,
        offer: &signaling::Offer,
        from: &str,
        signal: &SignalTx,
    ) -> bool {
        let reply = RestartReply::Device {
            device_id: offer.device.id.clone(),
            sig_b64: offer.sig_b64.clone(),
        };
        self.answer_restart(&offer.device.id, from, &offer.sdp, reply, signal)
    }

    /// Answer a guest ICE restart on its live connection, or refuse past
    /// the budget. `true` means the offer was a restart and is fully
    /// handled; `false` walks the normal answer path.
    fn handle_guest_restart(
        &self,
        guest_key: &str,
        sdp: &str,
        from: &str,
        signal: &SignalTx,
    ) -> bool {
        let reply = RestartReply::Guest {
            guest_key: guest_key.to_string(),
        };
        self.answer_restart(guest_key, from, sdp, reply, signal)
    }

    /// Answer an ICE restart when `sdp` restarts the live peer `key` names,
    /// or refuse past the budget. `true` means the offer was a restart and
    /// is fully handled; `false` walks the normal answer path.
    fn answer_restart(
        &self,
        key: &str,
        from: &str,
        sdp: &str,
        reply: RestartReply,
        signal: &SignalTx,
    ) -> bool {
        match self
            .peers
            .try_ice_restart(key, from, sdp, &self.host, reply, signal)
        {
            RestartRoute::Accepted => true,
            RestartRoute::LimitReached => {
                let _ = signal.send((
                    from.to_string(),
                    signaling::connect_fail(Refusal::RestartLimit),
                ));
                true
            }
            RestartRoute::NotRestart => false,
        }
    }
}

/// Stamp attempt metadata on a newly answered peer and spawn late TURN injection.
fn prepare_answered_peer(
    peer: &peer::Peer,
    offer_at: Instant,
    early_ice: EarlyIce,
    late: Option<super::peer_ice_offer::SharedFetch>,
) {
    peer.set_offer_at(offer_at);
    peer.merge_early_ice(early_ice);
    // The fetch the offer stopped waiting for keeps running: its credential
    // still joins the live connection while it negotiates.
    if let Some(late) = late {
        let live = peer.live_handle();
        tokio::spawn(peer::inject_when_ready(live, late));
    }
}
