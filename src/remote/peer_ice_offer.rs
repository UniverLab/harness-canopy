//! The offer's wait for TURN credentials.
//!
//! [`servers_for_offer`] answers an offer within [`OFFER_WAIT`]. Every caller
//! joins one shared fetch per relay identity, so the host never has more than
//! one `/turn` request in flight. The fetch runs as its own task: an offer
//! that stops waiting leaves it running, and its credential is still stored
//! for the next offer.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use futures::future::{BoxFuture, FutureExt, Shared};
use tokio::task::AbortHandle;

use super::peer::{IceServer, LivePeerHandle};
use super::peer_ice::{self, fallback_ice_servers, Credential};

/// The longest an offer waits for TURN credentials before it answers without
/// a fresh set.
pub(crate) const OFFER_WAIT: Duration = Duration::from_secs(3);

/// A fetch every waiter can await; `None` when all attempts failed.
pub(crate) type SharedFetch = Shared<BoxFuture<'static, Option<Credential>>>;

/// The fetch running now, tagged so that only its own task clears the slot.
/// The abort handle lets a newer identity or an invalidation stop the old
/// task, so the host never holds more than one `/turn` request at a time.
struct InFlight {
    id: u64,
    relay_url: String,
    token: String,
    fetch: SharedFetch,
    abort: AbortHandle,
}

/// The one fetch in flight, if any.
static IN_FLIGHT: Mutex<Option<InFlight>> = Mutex::new(None);

/// Source of [`InFlight::id`] values.
static NEXT_FETCH_ID: AtomicU64 = AtomicU64::new(0);

fn lock_in_flight() -> MutexGuard<'static, Option<InFlight>> {
    IN_FLIGHT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The TURN servers for one offer: a fresh cached set at once, else the
/// fetch's answer within [`OFFER_WAIT`]. On timeout, or when the fetch fails,
/// the last credential for this relay and identity (even if its lifetime has
/// passed) comes first, then the configured STUN server; with no credential
/// at all, the STUN server alone, or nothing when the setting is empty.
#[cfg(test)]
pub async fn servers_for_offer(
    relay_url: &str,
    token: &str,
    stun_fallback: &str,
) -> Vec<IceServer> {
    servers_for_offer_with_late(relay_url, token, stun_fallback)
        .await
        .0
}

/// The TURN servers for one offer, plus the fetch still running when the
/// offer did not wait for it: the caller hands that fetch to
/// [`inject_when_ready`], so the late credential still reaches the live
/// connection. A fresh cached set needs no fetch and returns `None`.
pub(crate) async fn servers_for_offer_with_late(
    relay_url: &str,
    token: &str,
    stun_fallback: &str,
) -> (Vec<IceServer>, Option<SharedFetch>) {
    peer_ice::bind_identity(relay_url, token);
    if let Some(servers) = peer_ice::fresh_turn_servers(relay_url, token) {
        return (servers, None);
    }
    let fetch = shared_fetch(relay_url, token);
    match tokio::time::timeout(OFFER_WAIT, fetch.clone()).await {
        Ok(Some(credential)) => (credential.servers, None),
        Ok(None) => {
            tracing::warn!("remote: TURN fetch failed; answering an offer without TURN");
            (fallback_servers(relay_url, token, stun_fallback), None)
        }
        Err(_) => {
            tracing::warn!("remote: answering an offer without a fresh TURN credential");
            (
                fallback_servers(relay_url, token, stun_fallback),
                Some(fetch),
            )
        }
    }
}

/// The last credential for this relay and identity (even past its lifetime)
/// plus the configured STUN server; the STUN server alone, or nothing, when
/// there is no credential at all.
fn fallback_servers(relay_url: &str, token: &str, stun_fallback: &str) -> Vec<IceServer> {
    let mut servers = peer_ice::last_turn_servers(relay_url, token).unwrap_or_default();
    servers.extend(fallback_ice_servers(stun_fallback));
    servers
}

/// Waits for the fetch the offer stopped waiting for and adds its relay to
/// the live connection. The fetch already stored the credential for the
/// next offer; this only gives the current connection its relay while it
/// can still use it, and does nothing when the fetch failed.
pub(crate) async fn inject_when_ready(peer: LivePeerHandle, late: SharedFetch) {
    if let Some(credential) = late.await {
        peer.inject_turn_servers(credential.servers).await;
    }
}

/// Joins the fetch already running for this relay and identity, or starts
/// one. A fetch for another relay or identity is stopped first, so at most
/// one `/turn` request is ever in flight. The fetch keeps its own attempts
/// and request timeout; the caller decides how long to wait for it.
pub(super) fn shared_fetch(relay_url: &str, token: &str) -> SharedFetch {
    let mut slot = lock_in_flight();
    if let Some(flight) = slot
        .as_ref()
        .filter(|flight| flight.relay_url == relay_url && flight.token == token)
    {
        return flight.fetch.clone();
    }
    if let Some(previous) = slot.take() {
        previous.abort.abort();
    }
    let id = NEXT_FETCH_ID.fetch_add(1, Ordering::Relaxed);
    let generation = peer_ice::turn_generation();
    let task = tokio::spawn(run_fetch(
        id,
        relay_url.to_string(),
        token.to_string(),
        generation,
    ));
    let abort = task.abort_handle();
    let fetch = async move { task.await.ok().flatten() }.boxed().shared();
    *slot = Some(InFlight {
        id,
        relay_url: relay_url.to_string(),
        token: token.to_string(),
        fetch: fetch.clone(),
        abort,
    });
    fetch
}

/// Drops the fetch in flight from the slot and stops its task, so the next
/// offer starts afresh. Called on invalidation; an aborted fetch stores
/// nothing, and a fetch that already finished cleared the slot by id.
pub(super) fn forget_in_flight() {
    if let Some(previous) = lock_in_flight().take() {
        previous.abort.abort();
    }
}

/// One fetch: store the answer for the next offers, then free the slot. The
/// store comes first so a request arriving in between joins the stored set
/// instead of asking again.
async fn run_fetch(
    id: u64,
    relay_url: String,
    token: String,
    generation: u64,
) -> Option<Credential> {
    let credential = peer_ice::fetch_with_attempts(&relay_url, &token).await;
    if let Some(credential) = &credential {
        peer_ice::store_credential(&relay_url, &token, generation, credential);
    }
    clear_in_flight(id);
    credential
}

fn clear_in_flight(id: u64) {
    let mut slot = lock_in_flight();
    if slot.as_ref().is_some_and(|flight| flight.id == id) {
        *slot = None;
    }
}
