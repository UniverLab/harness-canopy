//! Publishing the host's active Remote MCP tokens to the relay room.
//!
//! The room needs each token's SHA-256 hash to admit a `mcp_req`. On every
//! join the daemon sends the full active set as `mcp_token_sync`; after that,
//! each tick sends again only when the set changed. A token revoked since it
//! was last published gets an `mcp_token_revoke` ahead of the new set. The
//! sync replaces what the room held for this host, so a missed revoke is
//! covered by the next join.

use chrono::{DateTime, Utc};
use serde_json::{json, Value};

use super::mcp_tunnel::is_expired;
use super::reaper::drain_queue;
use super::relay::queue_device_id;
use crate::db::remote_mcp_tokens::RemoteMcpToken;
use crate::db::Database;

/// The most tokens one host may hold active at once. `create` refuses the
/// one past this number, so a sync never grows without bound.
pub const MAX_ACTIVE_TOKENS: usize = 100;

/// One active token as the room is told about it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Published {
    token_id: String,
    hash: String,
    expires_at: Option<String>,
}

/// What this socket last told the room. A new socket starts empty, so its
/// join always publishes the full set.
#[derive(Debug, Default)]
pub struct TokenSync {
    last: Option<Vec<Published>>,
}

impl TokenSync {
    /// The room frames due now, in send order. `force` publishes the set even
    /// when unchanged (the join). An empty result means nothing to send.
    pub fn frames(&mut self, db: &Database, now: DateTime<Utc>, force: bool) -> Vec<Value> {
        let current = active_set(db, now);
        if !force && self.last.as_ref() == Some(&current) {
            return Vec::new();
        }
        let mut frames = Vec::new();
        if let Some(previous) = &self.last {
            for gone in previous {
                let still_active = current.iter().any(|token| token.token_id == gone.token_id);
                if !still_active && is_revoked(db, &gone.token_id) {
                    frames.push(json!({ "type": "mcp_token_revoke", "token_id": gone.token_id }));
                }
            }
        }
        frames.push(sync_frame(&current));
        self.last = Some(current);
        frames
    }
}

/// Every token that is neither revoked nor expired, sorted by id so two
/// reads of an unchanged store compare equal.
fn active_set(db: &Database, now: DateTime<Utc>) -> Vec<Published> {
    let mut active: Vec<Published> = db
        .list_remote_mcp_tokens()
        .unwrap_or_default()
        .iter()
        .filter(|token| token.revoked_at.is_none() && !is_expired(token, now))
        .map(publish)
        .collect();
    active.sort_by(|a, b| a.token_id.cmp(&b.token_id));
    active
}

fn publish(token: &RemoteMcpToken) -> Published {
    Published {
        token_id: token.token_id.clone(),
        hash: token.token_hash.clone(),
        expires_at: token.expires_at.clone(),
    }
}

/// Whether the row for `token_id` exists and is revoked.
fn is_revoked(db: &Database, token_id: &str) -> bool {
    db.get_remote_mcp_token(token_id)
        .ok()
        .flatten()
        .is_some_and(|token| token.revoked_at.is_some())
}

/// `daemon_state` key holding Remote MCP token ids revoked by a CLI process,
/// waiting for the running daemon to tell the relay.
pub const REMOTE_MCP_REVOKE_KEY: &str = "remote_mcp_revoke";

/// Queue token ids for the daemon's socket loop to send as `mcp_token_revoke`
/// on its next tick. Called by `token revoke` and `token revoke --all`.
pub fn queue_revocations(db: &Database, ids: &[String]) {
    for id in ids {
        queue_device_id(db, REMOTE_MCP_REVOKE_KEY, id);
    }
}

/// Take every queued token id, each once. The socket loop sends them before
/// the token set, so the relay drops a revoked token ahead of the new set.
pub fn take_pending_revocations(db: &Database) -> Vec<String> {
    drain_queue(db, REMOTE_MCP_REVOKE_KEY, |_| {})
}

/// Put ids back after a failed send, so the next socket delivers them.
pub fn requeue_revocations(db: &Database, ids: &[String]) {
    queue_revocations(db, ids);
}

/// One `mcp_token_revoke` frame per id, in the order given.
pub fn revoke_frames(ids: &[String]) -> Vec<Value> {
    ids.iter()
        .map(|id| json!({ "type": "mcp_token_revoke", "token_id": id }))
        .collect()
}

fn sync_frame(tokens: &[Published]) -> Value {
    let tokens: Vec<Value> = tokens
        .iter()
        .map(|token| {
            json!({
                "token_id": token.token_id,
                "hash": token.hash,
                "scopes": ["read"],
                "expires_at": token.expires_at,
            })
        })
        .collect();
    json!({ "type": "mcp_token_sync", "tokens": tokens })
}
