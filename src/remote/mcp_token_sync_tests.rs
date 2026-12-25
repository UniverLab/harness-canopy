//! The room's view of this host's Remote MCP tokens. Each test breaks when its
//! production branch regresses: a revoked or expired token published, a
//! revoke not sent before the new set, an unchanged set re-sent every tick, or
//! a secret leaving the host.

use chrono::{DateTime, Duration, Utc};
use serde_json::Value;

use super::mcp_token_sync::TokenSync;
use crate::db::remote_mcp_tokens::{hash_token, RemoteMcpToken, ORIGIN_CLI};
use crate::db::Database;

fn open_db(dir: &tempfile::TempDir) -> Database {
    Database::new(&dir.path().join("sync.db")).expect("database")
}

/// A stored row for `id` whose secret is `cnpy_42_<id>`.
fn row(id: &str, expires_at: Option<DateTime<Utc>>) -> RemoteMcpToken {
    RemoteMcpToken {
        token_id: id.to_string(),
        label: "test".to_string(),
        token_hash: hash_token(&format!("cnpy_42_{id}")),
        scopes: "read,orchestrate".to_string(),
        created_at: Utc::now().to_rfc3339(),
        expires_at: expires_at.map(|at| at.to_rfc3339()),
        revoked_at: None,
        origin: ORIGIN_CLI.to_string(),
        client_name: None,
    }
}

fn future() -> Option<DateTime<Utc>> {
    Some(Utc::now() + Duration::days(30))
}

fn ids_in(frame: &Value) -> Vec<String> {
    frame["tokens"]
        .as_array()
        .expect("tokens array")
        .iter()
        .map(|token| token["token_id"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn the_join_publishes_only_the_active_tokens_with_their_hashes() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&row("active", future()))
        .unwrap();
    db.insert_remote_mcp_token(&row("revoked", future()))
        .unwrap();
    db.insert_remote_mcp_token(&row("expired", Some(Utc::now() - Duration::days(1))))
        .unwrap();
    db.revoke_remote_mcp_token("revoked", &Utc::now().to_rfc3339())
        .unwrap();

    let frames = TokenSync::default().frames(&db, Utc::now(), true);
    assert_eq!(frames.len(), 1, "a join sends the set and nothing else");
    let sync = &frames[0];
    assert_eq!(sync["type"], "mcp_token_sync");
    assert_eq!(ids_in(sync), vec!["active".to_string()]);
    assert_eq!(sync["tokens"][0]["hash"], hash_token("cnpy_42_active"));
    // The token's real scopes, not the fixed `read` the sync sent before.
    assert_eq!(
        sync["tokens"][0]["scopes"],
        serde_json::json!(["read", "orchestrate"])
    );
    assert!(
        !sync.to_string().contains("cnpy_42_"),
        "the secret never reaches the room"
    );
}

#[test]
fn an_unchanged_set_is_sent_once_and_only_a_forced_join_repeats_it() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&row("a", future())).unwrap();
    let mut sync = TokenSync::default();
    assert_eq!(sync.frames(&db, Utc::now(), false).len(), 1);
    assert!(sync.frames(&db, Utc::now(), false).is_empty());
    assert_eq!(sync.frames(&db, Utc::now(), true).len(), 1);
}

#[test]
fn a_revoke_is_sent_ahead_of_the_new_set() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&row("a", future())).unwrap();
    db.insert_remote_mcp_token(&row("b", future())).unwrap();
    let mut sync = TokenSync::default();
    sync.frames(&db, Utc::now(), true);

    db.revoke_remote_mcp_token("a", &Utc::now().to_rfc3339())
        .unwrap();
    let frames = sync.frames(&db, Utc::now(), false);
    assert_eq!(frames.len(), 2, "{frames:?}");
    assert_eq!(frames[0]["type"], "mcp_token_revoke");
    assert_eq!(frames[0]["token_id"], "a");
    assert_eq!(frames[1]["type"], "mcp_token_sync");
    assert_eq!(ids_in(&frames[1]), vec!["b".to_string()]);
}

#[test]
fn an_expiry_drops_the_token_from_the_set_without_a_revoke() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    let soon = Utc::now() + Duration::days(1);
    db.insert_remote_mcp_token(&row("short", Some(soon)))
        .unwrap();
    let mut sync = TokenSync::default();
    sync.frames(&db, Utc::now(), true);

    let frames = sync.frames(&db, soon + Duration::seconds(1), false);
    assert_eq!(frames.len(), 1, "only the new set: {frames:?}");
    assert_eq!(frames[0]["type"], "mcp_token_sync");
    assert!(ids_in(&frames[0]).is_empty());
}

#[test]
fn a_new_socket_publishes_the_full_set_and_no_stale_revoke() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&row("a", future())).unwrap();
    db.revoke_remote_mcp_token("a", &Utc::now().to_rfc3339())
        .unwrap();
    db.insert_remote_mcp_token(&row("b", future())).unwrap();
    let frames = TokenSync::default().frames(&db, Utc::now(), true);
    assert_eq!(frames.len(), 1, "{frames:?}");
    assert_eq!(ids_in(&frames[0]), vec!["b".to_string()]);
}

/// One literal `mcp_token_sync` frame with a host token that has an expiry,
/// as the room receives it: real scopes, `expires_at` a whole unix second.
/// A change of the wire breaks this test.
#[test]
fn the_sync_frame_carries_real_scopes_and_a_numeric_expiry() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    let stamp = DateTime::from_timestamp(1_798_761_600, 0).unwrap();
    db.insert_remote_mcp_token(&row("a1", Some(stamp))).unwrap();
    let frames = TokenSync::default().frames(&db, Utc::now(), true);
    let expected = serde_json::json!({
        "type": "mcp_token_sync",
        "tokens": [{
            "token_id": "a1",
            "hash": hash_token("cnpy_42_a1"),
            "scopes": ["read", "orchestrate"],
            "expires_at": 1_798_761_600,
        }],
    });
    assert_eq!(frames, vec![expected]);
}

#[test]
fn a_token_without_expiry_is_sent_with_a_null_expiry() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&row("forever", None)).unwrap();
    let frames = TokenSync::default().frames(&db, Utc::now(), true);
    assert!(frames[0]["tokens"][0]["expires_at"].is_null());
}

#[test]
fn oauth_grants_are_never_published_and_a_host_revoke_names_its_origin() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&row("host1", future())).unwrap();
    let mut grant = row("grant1", future());
    grant.origin = "oauth".to_string();
    grant.token_hash = String::new();
    db.insert_remote_mcp_token(&grant).unwrap();
    let mut sync = TokenSync::default();
    let first = sync.frames(&db, Utc::now(), true);
    assert_eq!(ids_in(&first[0]), vec!["host1".to_string()]);
    db.revoke_remote_mcp_token("host1", &Utc::now().to_rfc3339())
        .unwrap();
    let second = sync.frames(&db, Utc::now(), false);
    assert_eq!(second[0]["type"], "mcp_token_revoke");
    assert_eq!(second[0]["token_id"], "host1");
    assert_eq!(second[0]["origin"], "host");
}
