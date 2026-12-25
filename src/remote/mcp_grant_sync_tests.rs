//! The relay's OAuth grant list, applied to this host's store. Each test
//! breaks when its branch regresses: a grant missing from a list left live,
//! a revoked grant brought back by a later list, a revoke not re-sent, an
//! expiry read as text, or more than the cap kept.

use chrono::{DateTime, Utc};
use serde_json::{json, Value};

use super::mcp_grant_sync::{apply, parse_grants, Grant, MAX_GRANTS};
use crate::db::remote_mcp_tokens::{RemoteMcpToken, ORIGIN_CLI, ORIGIN_OAUTH};
use crate::db::Database;

fn open_db(dir: &tempfile::TempDir) -> Database {
    Database::new(&dir.path().join("grants.db")).expect("database")
}

fn grant(id: &str, expires_at: Option<i64>) -> Grant {
    Grant {
        grant_id: id.to_string(),
        client_name: "claude-desktop".to_string(),
        scopes: vec!["read".to_string()],
        expires_at,
    }
}

/// The unix second 30 days after `now`.
fn thirty_days(now: DateTime<Utc>) -> i64 {
    now.timestamp() + 30 * 24 * 60 * 60
}

fn oauth_row(id: &str, revoked: bool) -> RemoteMcpToken {
    RemoteMcpToken {
        token_id: id.to_string(),
        label: "claude-desktop".to_string(),
        token_hash: String::new(),
        scopes: "read".to_string(),
        created_at: Utc::now().to_rfc3339(),
        expires_at: None,
        revoked_at: revoked.then(|| Utc::now().to_rfc3339()),
        origin: ORIGIN_OAUTH.to_string(),
        client_name: Some("claude-desktop".to_string()),
    }
}

fn live_ids(db: &Database) -> Vec<String> {
    let mut ids: Vec<String> = db
        .list_remote_mcp_tokens()
        .unwrap()
        .into_iter()
        .filter(|row| row.origin == ORIGIN_OAUTH && row.revoked_at.is_none())
        .map(|row| row.token_id)
        .collect();
    ids.sort();
    ids
}

/// One literal `mcp_grant_sync` frame, as the relay sends it. A change of the
/// wire breaks this test.
#[test]
fn the_grant_sync_frame_is_read_as_the_relay_sends_it() {
    let frame: Value = serde_json::from_str(
        r#"{"type":"mcp_grant_sync","grants":[
            {"grant_id":"g1","client_name":"claude-desktop","scopes":["read","orchestrate"],"expires_at":1798761600},
            {"grant_id":"g2","client_name":"other","scopes":["read"],"expires_at":null}
        ]}"#,
    )
    .unwrap();
    let grants = parse_grants(&frame);
    assert_eq!(grants.len(), 2);
    assert_eq!(grants[0].grant_id, "g1");
    assert_eq!(grants[0].scopes, vec!["read", "orchestrate"]);
    assert_eq!(grants[0].expires_at, Some(1_798_761_600));
    assert_eq!(grants[1].expires_at, None);
}

#[test]
fn an_expiry_given_as_text_or_a_grant_without_an_id_is_skipped() {
    let frame = json!({"grants": [
        {"grant_id": "bad", "client_name": "x", "scopes": ["read"], "expires_at": "2027-01-01T00:00:00Z"},
        {"client_name": "no id", "scopes": ["read"], "expires_at": null},
        {"grant_id": "ok", "client_name": "x", "scopes": ["read"], "expires_at": 5}
    ]});
    let grants = parse_grants(&frame);
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].grant_id, "ok");
}

#[test]
fn an_empty_list_revokes_every_live_grant_and_tells_the_room() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    let now = Utc::now();
    apply(&db, &[grant("g1", Some(thirty_days(now)))], now);
    assert_eq!(live_ids(&db), vec!["g1".to_string()]);
    let frames = apply(&db, &[], now);
    assert!(
        live_ids(&db).is_empty(),
        "a grant absent from the list is revoked"
    );
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0]["type"], "mcp_token_revoke");
    assert_eq!(frames[0]["token_id"], "g1");
    assert_eq!(frames[0]["origin"], "oauth");
}

#[test]
fn a_partial_list_keeps_the_named_grants_and_revokes_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    let now = Utc::now();
    apply(
        &db,
        &[grant("g1", None), grant("g2", None), grant("g3", None)],
        now,
    );
    let frames = apply(&db, &[grant("g2", None)], now);
    assert_eq!(live_ids(&db), vec!["g2".to_string()]);
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0]["token_id"], "g1");
    assert_eq!(frames[1]["token_id"], "g3");
}

#[test]
fn a_full_list_stores_every_grant_with_its_scopes_name_and_expiry() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    let now = Utc::now();
    let stamp = thirty_days(now);
    let frames = apply(&db, &[grant("g1", Some(stamp)), grant("g2", None)], now);
    assert!(frames.is_empty(), "nothing to revoke on a fresh list");
    let row = db
        .get_remote_mcp_token_by_origin(ORIGIN_OAUTH, "g1")
        .unwrap()
        .expect("g1 stored");
    assert_eq!(row.origin, ORIGIN_OAUTH);
    assert_eq!(row.client_name.as_deref(), Some("claude-desktop"));
    assert_eq!(row.scopes, "read");
    assert_eq!(row.token_hash, "", "a grant has no hash on this host");
    let expires = DateTime::parse_from_rfc3339(row.expires_at.as_deref().unwrap()).unwrap();
    assert_eq!(
        expires.timestamp(),
        stamp,
        "expiry stored as the unix second"
    );
}

#[test]
fn a_grant_revoked_here_stays_revoked_and_its_revoke_is_sent_again() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    let now = Utc::now();
    apply(&db, &[grant("g1", None)], now);
    db.revoke_remote_mcp_token_by_origin(ORIGIN_OAUTH, "g1", &now.to_rfc3339())
        .unwrap();
    let frames = apply(&db, &[grant("g1", None)], now);
    assert_eq!(frames.len(), 1, "the revoke goes out again");
    assert_eq!(frames[0]["token_id"], "g1");
    assert_eq!(frames[0]["origin"], "oauth");
    let row = db
        .get_remote_mcp_token_by_origin(ORIGIN_OAUTH, "g1")
        .unwrap()
        .unwrap();
    assert!(
        row.revoked_at.is_some(),
        "still revoked after a list names it"
    );
}

#[test]
fn a_list_never_touches_a_host_token_with_the_same_id() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    let mut host = oauth_row("shared", false);
    host.origin = ORIGIN_CLI.to_string();
    host.token_hash = "abc".to_string();
    db.insert_remote_mcp_token(&host).unwrap();
    apply(&db, &[grant("shared", None)], Utc::now());
    let row = db
        .get_remote_mcp_token_by_origin(ORIGIN_CLI, "shared")
        .unwrap()
        .unwrap();
    assert_eq!(row.token_hash, "abc");
    assert!(row.revoked_at.is_none());
}

#[test]
fn at_most_one_hundred_grants_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    let grants: Vec<Grant> = (0..MAX_GRANTS + 1)
        .map(|index| grant(&format!("g{index}"), None))
        .collect();
    apply(&db, &grants, Utc::now());
    assert_eq!(live_ids(&db).len(), MAX_GRANTS);
    assert!(db
        .get_remote_mcp_token_by_origin(ORIGIN_OAUTH, &format!("g{MAX_GRANTS}"))
        .unwrap()
        .is_none());
}

/// A grant frame from a device or a guest is ignored at the dispatch: no
/// revoke goes out and the store keeps its grant. The relay's own frame
/// does take effect.
#[test]
fn a_grant_frame_from_a_device_or_a_guest_is_ignored_and_the_relays_is_applied() {
    use super::relay_socket::grant_sync_replies;
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    let now = Utc::now();
    apply(&db, &[grant("g1", None)], now);
    let empty = json!({ "type": "mcp_grant_sync", "grants": [] });
    for sender in ["device-1", "guest-7", "room"] {
        assert!(
            grant_sync_replies(&db, sender, &empty, now).is_empty(),
            "{sender}"
        );
        assert_eq!(
            live_ids(&db),
            vec!["g1".to_string()],
            "{sender} changed the store"
        );
    }
    let frames = grant_sync_replies(&db, "relay", &empty, now);
    assert_eq!(frames.len(), 1, "the relay's empty list revokes g1");
    assert!(live_ids(&db).is_empty());
}

/// A client name is cleaned when the grant is read, so a right-to-left
/// override and a trailing newline never reach the store.
#[test]
fn a_client_name_is_stored_without_control_or_direction_characters() {
    let frame = json!({ "grants": [{
        "grant_id": "g9", "client_name": "\u{202E}ab\n", "scopes": ["read"], "expires_at": null
    }] });
    let parsed = parse_grants(&frame);
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].client_name, "ab");
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    apply(&db, &parsed, Utc::now());
    let stored = db
        .get_remote_mcp_token_by_origin(ORIGIN_OAUTH, "g9")
        .unwrap()
        .unwrap();
    assert_eq!(stored.client_name.as_deref(), Some("ab"));
    assert_eq!(stored.label, "ab");
}
