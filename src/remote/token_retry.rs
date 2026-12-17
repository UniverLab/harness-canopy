//! Slow retry of a 401-refused GitHub token.
//!
//! The relay limits failed host checks per client address, so a refused
//! token waits [`TOKEN_RETRY_INTERVAL`] between attempts instead of
//! retrying every second. A different token (a fresh sign-in) dials at
//! once, and the stored error names the first refusal only.

use std::time::{Duration, Instant};

use crate::application::ports::StateRepository as _;
use crate::db::Database;

use super::relay::{record_token_rejected, REMOTE_ERROR_KEY};

/// How long a 401-refused token waits before the host tries it again: ten
/// minutes, far under the relay's per-address failed-check limit. Retries
/// are unlimited while remote stays enabled and the user stays signed in.
pub const TOKEN_RETRY_INTERVAL: Duration = Duration::from_secs(600);

/// A token the relay answered 401 to, with the next instant the same token
/// may be dialled again. A different token (a fresh sign-in) dials at once.
#[derive(Debug, Clone)]
pub struct RejectedToken {
    /// The refused token (never logged).
    pub token: String,
    /// Earliest instant the same token may be dialled again.
    pub next_retry: Instant,
}

/// Remember one 401 and start its retry cooldown. The stored error names
/// the first refusal only: later attempts leave it untouched, so the log
/// keeps one error instead of one per attempt.
pub(crate) fn note_token_rejected(
    db: &Database,
    rejected: &mut Option<RejectedToken>,
    token: String,
    now: Instant,
) {
    *rejected = Some(RejectedToken {
        token,
        next_retry: now + TOKEN_RETRY_INTERVAL,
    });
    let already = db.get_state(REMOTE_ERROR_KEY).ok().flatten();
    if already
        .as_deref()
        .unwrap_or_default()
        .contains("token rejected")
    {
        return;
    }
    record_token_rejected(db);
}
