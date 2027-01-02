//! Relay daemon-state queues: the keys and helpers the CLI, the relay
//! supervisor and the peer reaper share.
//!
//! The CLI (or another process) appends ids here; the daemon drains them on
//! its next tick. Extracted from `relay.rs` to keep that file under the
//! 800-code-line quality gate.

use crate::application::ports::StateRepository as _;
use crate::db::Database;
use crate::remote::trust;

/// `daemon_state` key carrying the last terminal relay error.
pub const REMOTE_ERROR_KEY: &str = "remote_error";
/// `daemon_state` key holding device ids revoked by another process.
pub const REMOTE_REVOKE_KEY: &str = "remote_revoke";
/// `daemon_state` key holding removed device ids the relay has not heard of yet.
pub const REMOTE_REMOVED_KEY: &str = "remote_removed";
/// `daemon_state` key holding device ids disconnected by another process.
pub const REMOTE_DISCONNECT_KEY: &str = "remote_disconnect";
/// `daemon_state` key holding guest logins whose trust narrowed or ended.
pub const REMOTE_TRUST_REVOKE_KEY: &str = "remote_trust_revoke";
/// `daemon_state` key holding guest logins whose trust changed: the reaper
/// rechecks their live peers on its next one-second pass.
pub const REMOTE_TRUST_RECHECK_KEY: &str = "remote_trust_recheck";
/// `daemon_state` key holding the instant of the last successful reconnect.
pub const REMOTE_RECONNECT_KEY: &str = "remote_reconnect";

/// Record the 401 message; the same token keeps retrying slowly.
pub fn record_token_rejected(db: &Database) {
    let message = "github token rejected: run canopy remote login";
    let _ = db.set_state(REMOTE_ERROR_KEY, message);
    tracing::error!("{message}");
}

/// Record a successful reconnect and clear the last relay error, so `remote
/// status` shows the reconnect instant without a stale error.
pub fn record_reconnect(db: &Database) {
    let _ = db.set_state(REMOTE_RECONNECT_KEY, &chrono::Utc::now().to_rfc3339());
    let _ = db.set_state(REMOTE_ERROR_KEY, "");
}

/// Append a revoked device id for the daemon to pick up.
pub fn queue_revocation(db: &Database, device_id: &str) {
    queue_device_id(db, REMOTE_REVOKE_KEY, device_id);
}

/// Append a disconnected device id for the daemon to pick up.
pub fn queue_disconnect(db: &Database, device_id: &str) {
    queue_device_id(db, REMOTE_DISCONNECT_KEY, device_id);
}

/// Append a guest login for the daemon to kick out of its live peers.
pub fn queue_trust_revocation(db: &Database, login: &str) {
    queue_device_id(db, REMOTE_TRUST_REVOKE_KEY, &trust::normalize_login(login));
}

/// Append a guest login whose trust changed, so the reaper rechecks its live
/// peers on its next pass: a narrowed grant shrinks the peer, a widened one
/// grows it, a withdrawn upload closes it.
pub fn queue_trust_recheck(db: &Database, login: &str) {
    queue_device_id(db, REMOTE_TRUST_RECHECK_KEY, &trust::normalize_login(login));
}

/// Append a device id to one daemon queue, once.
pub(super) fn queue_device_id(db: &Database, key: &str, device_id: &str) {
    let existing = db.get_state(key).ok().flatten();
    let mut ids: Vec<&str> = existing
        .as_deref()
        .unwrap_or_default()
        .split(',')
        .filter(|id| !id.is_empty())
        .collect();
    if !ids.contains(&device_id) {
        ids.push(device_id);
    }
    let _ = db.set_state(key, &ids.join(","));
}
