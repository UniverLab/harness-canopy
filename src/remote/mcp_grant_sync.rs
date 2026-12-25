//! Applying the relay's `mcp_grant_sync`: every live OAuth grant bound to
//! this host, replacing the previous list.
//!
//! The relay creates a grant when a client finishes OAuth; this host keeps
//! a row per grant (origin `oauth`, no hash) and checks the grant on each
//! call against `remote.mcp_oauth`. A grant missing from the list is revoked
//! here and the relay is told. A grant revoked here stays revoked even when a
//! later list names it, and its revoke is sent again. Only the relay may send
//! this frame: see [`super::relay_socket`].

use chrono::{DateTime, Utc};
use serde_json::{json, Value};

use super::mcp_client_name::clean_client_name;
use super::mcp_token_sync::WIRE_OAUTH;
use crate::db::remote_mcp_tokens::{RemoteMcpToken, ORIGIN_OAUTH};
use crate::db::Database;

/// Most live grants kept from one list. The rest of a longer list is ignored
/// and logged; the relay itself allows far fewer per user.
pub const MAX_GRANTS: usize = 100;

/// One grant as the relay names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub grant_id: String,
    pub client_name: String,
    pub scopes: Vec<String>,
    /// Whole unix seconds when the grant's refresh token expires.
    pub expires_at: Option<i64>,
}

/// Read the grants of a `mcp_grant_sync` frame. An entry without a
/// `grant_id` or with a malformed field is skipped.
pub fn parse_grants(frame: &Value) -> Vec<Grant> {
    frame
        .get("grants")
        .and_then(Value::as_array)
        .map(|entries| entries.iter().filter_map(parse_grant).collect())
        .unwrap_or_default()
}

fn parse_grant(entry: &Value) -> Option<Grant> {
    let grant_id = entry.get("grant_id")?.as_str()?.to_string();
    let client_name = clean_client_name(
        entry
            .get("client_name")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    let scopes = entry
        .get("scopes")?
        .as_array()?
        .iter()
        .map(|scope| scope.as_str().map(str::to_string))
        .collect::<Option<Vec<String>>>()?;
    let expires_at = match entry.get("expires_at") {
        None | Some(Value::Null) => None,
        Some(value) => Some(value.as_i64()?),
    };
    Some(Grant {
        grant_id,
        client_name,
        scopes,
        expires_at,
    })
}

/// Apply one list to the store and return the `mcp_token_revoke` frames to
/// send to the room, in order: live grants missing from the list first, then
/// grants revoked here that the list names again.
pub fn apply(db: &Database, grants: &[Grant], now: DateTime<Utc>) -> Vec<Value> {
    if grants.len() > MAX_GRANTS {
        tracing::warn!(
            "remote: the relay sent {} OAuth grants; keeping the first {MAX_GRANTS}",
            grants.len()
        );
    }
    let kept = &grants[..grants.len().min(MAX_GRANTS)];
    let stamp = now.to_rfc3339();
    let mut revoke_ids = absent_live_grants(db, kept, &stamp);
    for grant in kept {
        match db.get_remote_mcp_token_by_origin(ORIGIN_OAUTH, &grant.grant_id) {
            Ok(Some(row)) if row.revoked_at.is_some() => revoke_ids.push(grant.grant_id.clone()),
            _ => store(db, grant, &stamp),
        }
    }
    revoke_ids
        .iter()
        .map(|id| json!({ "type": "mcp_token_revoke", "token_id": id, "origin": WIRE_OAUTH }))
        .collect()
}

/// Revoke every live OAuth row the list does not name; returns their ids.
fn absent_live_grants(db: &Database, kept: &[Grant], stamp: &str) -> Vec<String> {
    let named: Vec<&str> = kept.iter().map(|grant| grant.grant_id.as_str()).collect();
    let rows = db.list_remote_mcp_tokens().unwrap_or_default();
    let mut gone = Vec::new();
    for row in rows
        .iter()
        .filter(|row| row.origin == ORIGIN_OAUTH && row.revoked_at.is_none())
        .filter(|row| !named.contains(&row.token_id.as_str()))
    {
        if db
            .revoke_remote_mcp_token_by_origin(ORIGIN_OAUTH, &row.token_id, stamp)
            .unwrap_or(false)
        {
            gone.push(row.token_id.clone());
        }
    }
    gone
}

/// Create or refresh the row for one grant. A revoked row is never reached
/// here; the store keeps it as it is.
fn store(db: &Database, grant: &Grant, stamp: &str) {
    let row = RemoteMcpToken {
        token_id: grant.grant_id.clone(),
        label: grant.client_name.clone(),
        token_hash: String::new(),
        scopes: grant.scopes.join(","),
        created_at: stamp.to_string(),
        expires_at: grant
            .expires_at
            .and_then(|secs| DateTime::from_timestamp(secs, 0))
            .map(|at| at.to_rfc3339()),
        revoked_at: None,
        origin: ORIGIN_OAUTH.to_string(),
        client_name: Some(grant.client_name.clone()),
    };
    if let Err(error) = db.upsert_oauth_grant(&row) {
        tracing::warn!("remote: cannot store an OAuth grant: {error}");
    }
}
