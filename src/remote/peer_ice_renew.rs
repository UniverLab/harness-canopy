//! Background renewal of the TURN credential.
//!
//! A credential with a stated lifetime is renewed at two thirds of that
//! lifetime, so an offer normally finds a valid set in the cache. The renewal
//! asks through the same shared fetch as the offers, and a failed renewal is
//! retried with a delay that doubles up to one minute. It stops when the
//! cache is invalidated (logout, remote off, relay or identity change).

use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use tokio::task::JoinHandle;

use super::peer_ice::turn_generation;
use super::peer_ice_offer::shared_fetch;

/// The first retry delay after a failed renewal.
const RENEW_RETRY_FIRST: Duration = Duration::from_secs(1);

/// The longest delay between renewal retries.
const RENEW_RETRY_CAP: Duration = Duration::from_secs(60);

/// The one renewal task, if any. A new credential replaces it.
static RENEWAL: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

fn lock_renewal() -> MutexGuard<'static, Option<JoinHandle<()>>> {
    RENEWAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// How long after the credential was stored its renewal starts: two thirds
/// of its lifetime.
pub(super) fn renewal_delay(ttl: Duration) -> Duration {
    ttl * 2 / 3
}

/// Starts the renewal for a credential stored under `generation`, replacing
/// the renewal task that was running. Must run inside the tokio runtime.
pub(super) fn schedule(relay_url: &str, token: &str, ttl: Duration, generation: u64) {
    let task = tokio::spawn(renew(
        relay_url.to_string(),
        token.to_string(),
        ttl,
        generation,
    ));
    if let Some(previous) = lock_renewal().replace(task) {
        previous.abort();
    }
}

/// Stops the renewal task, if any.
pub(super) fn cancel() {
    if let Some(task) = lock_renewal().take() {
        task.abort();
    }
}

/// Waits out the renewal delay, then fetches. A success stores the new
/// credential, which schedules the next renewal and replaces this task; the
/// task then returns at once. A failure waits and tries again, unless the
/// cache was invalidated meanwhile.
async fn renew(relay_url: String, token: String, ttl: Duration, generation: u64) {
    tokio::time::sleep(renewal_delay(ttl)).await;
    let mut retry = RENEW_RETRY_FIRST;
    loop {
        if turn_generation() != generation {
            return;
        }
        if shared_fetch(&relay_url, &token).await.is_some() {
            return;
        }
        tokio::time::sleep(retry).await;
        retry = (retry * 2).min(RENEW_RETRY_CAP);
    }
}
