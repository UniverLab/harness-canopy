//! Telling the relay that a device lost access.
//!
//! Removing a device closes its peer on the host, but the relay issues the
//! TURN credentials and must learn about the removal to revoke them. The
//! pending ids live in `daemon_state`, so a removal made while the relay
//! socket is down waits there and goes out on the next join or tick.

use serde_json::{json, Value};

use crate::application::ports::StateRepository as _;
use crate::db::Database;
use crate::remote::relay::{queue_device_id, REMOTE_REMOVED_KEY};

/// Remember that `device_id` was removed until the relay acknowledges it.
pub fn queue(db: &Database, device_id: &str) {
    queue_device_id(db, REMOTE_REMOVED_KEY, device_id);
}

/// Device ids still waiting for the relay, in the order they were queued.
pub fn pending(db: &Database) -> Vec<String> {
    db.get_state(REMOTE_REMOVED_KEY)
        .ok()
        .flatten()
        .unwrap_or_default()
        .split(',')
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .collect()
}

/// Forget `device_id` once the relay has been sent its notice.
pub fn ack(db: &Database, device_id: &str) {
    let remaining: Vec<String> = pending(db)
        .into_iter()
        .filter(|id| id != device_id)
        .collect();
    let _ = db.set_state(REMOTE_REMOVED_KEY, &remaining.join(","));
}

/// The room frame that tells the relay a device lost access.
pub fn frame(device_id: &str) -> Value {
    json!({"t": "device_removed", "device_id": device_id})
}

#[cfg(test)]
#[path = "removal_notice_tests.rs"]
mod tests;
