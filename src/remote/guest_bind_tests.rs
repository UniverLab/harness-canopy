//! Secret-bound guest key redemption (audit finding F-04): the redeeming
//! offer proves its key with a MAC under the invite's binding secret, a
//! secret the relay never sees, and a keyless login without that proof is
//! refused.

use base64::Engine as _;
use serde_json::json;

use super::{
    bind_message_text, bind_verifies, redeeming_proof_ok, WORKED_BIND, WORKED_HOST_ID,
    WORKED_LOGIN, WORKED_PUBKEY, WORKED_SDP, WORKED_SECRET, WORKED_TS, WORKED_UID,
};
use crate::db::Database;
use crate::remote::guest::RELAY_FROM;
use crate::remote::hostkey::HostKey;
use crate::remote::pairing::PairingState;
use crate::remote::relay::{ConnectionRegistry, RelayRuntime, SignalTx};
use crate::remote::signaling::guest_offer_message_text;

type Inbox = tokio::sync::mpsc::UnboundedReceiver<(String, serde_json::Value)>;

/// The offer clock both sides of these tests agree on.
const NOW_TS: i64 = 1_800_000_000;

/// Deterministic guest key (scalar 0x33): signs offers, binds as `pubkey`.
fn guest_key() -> HostKey {
    HostKey::from_scalar_bytes(&[0x33; 32]).expect("guest key")
}

/// This runtime's host id: [`runtime`] builds its key from scalar 0x11.
fn host_id() -> String {
    HostKey::from_scalar_bytes(&[0x11; 32])
        .expect("host key")
        .host_id()
}

/// One guest offer body signed by `key`; `pubkey` rides only when `Some`.
fn signed_body(
    host: &str,
    login: &str,
    uid: u64,
    ts: i64,
    sdp: &str,
    key: &HostKey,
    pubkey: Option<&str>,
) -> serde_json::Value {
    let message = guest_offer_message_text(host, login, uid, &ts.to_string(), sdp);
    let sig = base64::engine::general_purpose::STANDARD.encode(key.sign(message.as_bytes()));
    let mut body = json!({
        "t": "offer", "login": login, "uid": uid, "ts": ts, "sdp": sdp, "sig": sig,
    });
    if let Some(spki) = pubkey {
        body["pubkey"] = json!(spki);
    }
    body
}

/// Standard-base64 HMAC-SHA256 of `message` under `secret`.
fn bind_for(secret: &str, message: &str) -> String {
    use hmac::{Hmac, KeyInit as _, Mac as _};

    let mut mac =
        Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC takes any key");
    mac.update(message.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes())
}

/// A redeeming offer: signed, carrying the key, MACed under the secret.
fn redeeming(
    host: &str,
    login: &str,
    uid: u64,
    ts: i64,
    sdp: &str,
    key: &HostKey,
    secret: &str,
) -> serde_json::Value {
    let pubkey = key.spki_b64();
    let message = bind_message_text(host, login, uid, &ts.to_string(), sdp, &pubkey);
    let mut body = signed_body(host, login, uid, ts, sdp, key, Some(&pubkey));
    body["bind"] = json!(bind_for(secret, &message));
    body
}

/// Track `d:<conn>` as the relay's guest connection for `login`/`uid`.
fn track_guest(runtime: &RelayRuntime, signal: &SignalTx, conn: &str, login: &str, uid: u64) {
    assert_eq!(
        runtime.route(
            &json!({"t": "device_identity", "conn": conn, "role": "guest",
                    "login": login, "uid": uid}),
            NOW_TS,
            RELAY_FROM,
            signal,
        ),
        None,
        "tracking answers nothing"
    );
}

/// Offer `body` on the tracked `conn` and read the verdict off the channel.
fn offer(
    runtime: &RelayRuntime,
    signal: &SignalTx,
    inbox: &mut Inbox,
    conn: &str,
    at: i64,
    body: &serde_json::Value,
) -> serde_json::Value {
    assert_eq!(
        runtime.route(body, at, conn, signal),
        None,
        "offers answer over the signal channel"
    );
    let (to, verdict) = inbox.try_recv().expect("a verdict on the signal channel");
    assert_eq!(to, conn);
    verdict
}

fn test_db() -> Database {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::new(&dir.path().join("test.db")).expect("database");
    crate::test_support::hold(dir);
    db
}

fn runtime(db: &Database, dir: &tempfile::TempDir) -> RelayRuntime {
    RelayRuntime::new(
        HostKey::from_scalar_bytes(&[0x11; 32]).expect("host key"),
        db.clone(),
        "owner".to_string(),
        PairingState::new(dir.path()),
        ConnectionRegistry::default(),
    )
}

#[test]
fn documented_worked_example_verifies_byte_for_byte() {
    let message = bind_message_text(
        WORKED_HOST_ID,
        WORKED_LOGIN,
        WORKED_UID,
        WORKED_TS,
        WORKED_SDP,
        WORKED_PUBKEY,
    );
    assert_eq!(
        message,
        "canopy-guest-bind-v1\n76805a63a6980c18\noctocat\n7\n1800000000\nv=0\nc3BpaS1leGFtcGxl"
    );
    assert!(
        bind_verifies(WORKED_SECRET, &message, WORKED_BIND),
        "the documented example must verify"
    );
    assert!(
        bind_verifies(&WORKED_SECRET.to_lowercase(), &message, WORKED_BIND),
        "the secret folds to its canonical uppercase"
    );
    assert!(
        !bind_verifies(
            WORKED_SECRET,
            &message,
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="
        ),
        "a wrong MAC never verifies"
    );
    assert!(
        !bind_verifies(WORKED_SECRET, "canopy-guest-bind-v1\ntampered", WORKED_BIND),
        "a wrong message never verifies"
    );
}

#[test]
fn valid_mac_binds_the_key_and_leaves_the_invite_live() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    db.upsert_trust("mallory", true).expect("trust");
    let issued = crate::remote::invite::issue(&db, "mallory", 42, NOW_TS, 7).expect("issue");
    assert_eq!(issued.secret.len(), 26);
    assert!(
        issued
            .secret
            .bytes()
            .all(|byte| crate::remote::pairing::ALPHABET.contains(&byte)),
        "the secret is 26 Crockford symbols"
    );
    let runtime = runtime(&db, &dir);
    let (signal, mut inbox) = tokio::sync::mpsc::unbounded_channel();
    track_guest(&runtime, &signal, "9", "mallory", 42);
    let host = host_id();
    let key = guest_key();
    let body = redeeming(&host, "mallory", 42, NOW_TS, "v=0", &key, &issued.secret);
    assert_eq!(
        offer(&runtime, &signal, &mut inbox, "d:9", NOW_TS, &body),
        json!({"t": "connect_fail", "reason": "busy"}),
        "a valid redeeming offer is accepted"
    );
    assert_eq!(
        db.get_trust("mallory")
            .expect("get")
            .expect("trusted")
            .guest_pubkey
            .as_deref(),
        Some(key.spki_b64()).as_deref(),
        "the MAC binds the key"
    );
    // Busy answers nothing, so the invite is not bound: it stays live with
    // its secret, and only a built answer binds it.
    assert_eq!(
        crate::remote::invite::live(&db, NOW_TS).len(),
        1,
        "a busy refusal leaves the invite live"
    );
    let row = &db.list_invites().expect("list")[0];
    assert!(!row.bound, "a busy refusal does not bind the invite");
    assert!(row.secret.is_some(), "a busy refusal keeps the secret");
}

#[test]
fn right_key_without_mac_is_refused_and_burns_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    db.upsert_trust("mallory", true).expect("trust");
    crate::remote::invite::issue(&db, "mallory", 42, NOW_TS, 7).expect("issue");
    let runtime = runtime(&db, &dir);
    let (signal, mut inbox) = tokio::sync::mpsc::unbounded_channel();
    track_guest(&runtime, &signal, "9", "mallory", 42);
    let host = host_id();
    let key = guest_key();
    // A valid possession signature under the right key, but no binding
    // MAC: the relay could have replayed exactly these bytes.
    let body = signed_body(
        &host,
        "mallory",
        42,
        NOW_TS,
        "v=0",
        &key,
        Some(&key.spki_b64()),
    );
    assert_eq!(
        offer(&runtime, &signal, &mut inbox, "d:9", NOW_TS, &body),
        json!({"t": "connect_fail", "reason": "bad_signature"})
    );
    assert!(
        db.get_trust("mallory")
            .expect("get")
            .expect("trusted")
            .guest_pubkey
            .is_none(),
        "no MAC, no bind"
    );
    assert_eq!(
        crate::remote::invite::live(&db, NOW_TS).len(),
        1,
        "a refused offer burns nothing"
    );
}

#[test]
fn mac_under_another_secret_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    db.upsert_trust("mallory", true).expect("trust");
    crate::remote::invite::issue(&db, "mallory", 42, NOW_TS, 7).expect("issue");
    crate::remote::invite::issue(&db, "mallory", 42, NOW_TS, 7).expect("issue");
    let runtime = runtime(&db, &dir);
    let (signal, mut inbox) = tokio::sync::mpsc::unbounded_channel();
    track_guest(&runtime, &signal, "9", "mallory", 42);
    let host = host_id();
    let key = guest_key();
    // MACed under a live-looking secret that is not this invite's: the
    // proof is for another code.
    let body = redeeming(
        &host,
        "mallory",
        42,
        NOW_TS,
        "v=0",
        &key,
        "AAAAAAAAAAAAAAAAAAAAAAAAAA",
    );
    assert_eq!(
        offer(&runtime, &signal, &mut inbox, "d:9", NOW_TS, &body),
        json!({"t": "connect_fail", "reason": "bad_signature"})
    );
    assert!(
        db.get_trust("mallory")
            .expect("get")
            .expect("trusted")
            .guest_pubkey
            .is_none(),
        "another secret binds nothing"
    );
    assert_eq!(
        crate::remote::invite::live(&db, NOW_TS).len(),
        2,
        "a refused offer burns nothing"
    );
}

#[test]
fn door_part_alone_cannot_bind() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    db.upsert_trust("mallory", true).expect("trust");
    let issued = crate::remote::invite::issue(&db, "mallory", 42, NOW_TS, 7).expect("issue");
    // An old link carries the door only: nothing to MAC with.
    let door = issued.code.split('.').next().expect("dotted code");
    let parsed = crate::remote::invite::parse_code_input(door).expect("door parses");
    assert_eq!(parsed.door, door);
    assert!(parsed.secret.is_none(), "a bare door carries no secret");
    let host = host_id();
    let key = guest_key();
    // Possession proven, but no MAC at all: the door alone opens nothing.
    let body = signed_body(
        &host,
        "mallory",
        42,
        NOW_TS,
        "v=0",
        &key,
        Some(&key.spki_b64()),
    );
    assert!(
        !redeeming_proof_ok(&db, &host, "mallory", 42, &body, NOW_TS),
        "without the secret no proof verifies"
    );
    let runtime = runtime(&db, &dir);
    let (signal, mut inbox) = tokio::sync::mpsc::unbounded_channel();
    track_guest(&runtime, &signal, "9", "mallory", 42);
    assert_eq!(
        offer(&runtime, &signal, &mut inbox, "d:9", NOW_TS, &body),
        json!({"t": "connect_fail", "reason": "bad_signature"})
    );
    assert!(db
        .get_trust("mallory")
        .expect("get")
        .expect("trusted")
        .guest_pubkey
        .is_none());
}

#[test]
fn keyless_login_with_unsigned_offer_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    db.upsert_trust("mallory", true).expect("trust");
    crate::remote::invite::issue(&db, "mallory", 42, NOW_TS, 7).expect("issue");
    let runtime = runtime(&db, &dir);
    let (signal, mut inbox) = tokio::sync::mpsc::unbounded_channel();
    track_guest(&runtime, &signal, "9", "mallory", 42);
    let body = json!({"t": "offer", "login": "mallory", "uid": 42, "sdp": "v=0"});
    assert_eq!(
        offer(&runtime, &signal, &mut inbox, "d:9", NOW_TS, &body),
        json!({"t": "connect_fail", "reason": "bad_signature"}),
        "the relay's word alone no longer opens a session"
    );
    assert_eq!(
        crate::remote::invite::live(&db, NOW_TS).len(),
        1,
        "a refused offer burns nothing"
    );
}

#[test]
fn keyed_login_path_is_unchanged() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    db.upsert_trust("mallory", true).expect("trust");
    let key = guest_key();
    db.set_guest_pubkey("mallory", &key.spki_b64())
        .expect("key");
    crate::remote::invite::issue(&db, "mallory", 42, NOW_TS, 7).expect("issue");
    // A keyed login opens the door only through a bound invite.
    db.bind_invites_for_uid(42, NOW_TS).expect("bind");
    let runtime = runtime(&db, &dir);
    let (signal, mut inbox) = tokio::sync::mpsc::unbounded_channel();
    track_guest(&runtime, &signal, "9", "mallory", 42);
    let host = host_id();
    // A signed offer with no bind still verifies: the MAC is the
    // redeeming path only, not the keyed path.
    let body = signed_body(&host, "mallory", 42, NOW_TS, "v=0", &key, None);
    assert_eq!(
        offer(&runtime, &signal, &mut inbox, "d:9", NOW_TS, &body),
        json!({"t": "connect_fail", "reason": "busy"}),
        "a valid signed offer is accepted"
    );
    // An unsigned offer is still refused on a keyed login.
    let unsigned = json!({"t": "offer", "login": "mallory", "uid": 42, "sdp": "v=1"});
    assert_eq!(
        offer(&runtime, &signal, &mut inbox, "d:9", NOW_TS, &unsigned),
        json!({"t": "connect_fail", "reason": "bad_signature"})
    );
    // The identical signed bytes again: the signature is spent.
    assert_eq!(
        offer(&runtime, &signal, &mut inbox, "d:9", NOW_TS, &body),
        json!({"t": "connect_fail", "reason": "bad_signature"}),
        "a replayed signature is refused"
    );
}

#[test]
fn expiry_removes_the_secret() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db();
    db.upsert_trust("mallory", true).expect("trust");
    let issued = crate::remote::invite::issue(&db, "mallory", 42, NOW_TS, 7).expect("issue");
    assert!(
        db.live_invites_for_login("mallory", NOW_TS).expect("list")[0]
            .secret
            .is_some(),
        "a live invite carries its secret"
    );
    // A day past expiry the publish is empty and the secret is gone, while
    // the row stays to report its `expired` state.
    assert!(
        crate::remote::invite::live(&db, NOW_TS + 8 * 86_400).is_empty(),
        "expired invites leave the publish"
    );
    let rows = db.list_invites().expect("list");
    assert_eq!(rows.len(), 1);
    assert!(rows[0].secret.is_none(), "expiry forgets the secret");
    // The expired secret cannot redeem: the invite is not live anymore.
    let host = host_id();
    let key = guest_key();
    let runtime = runtime(&db, &dir);
    let (signal, mut inbox) = tokio::sync::mpsc::unbounded_channel();
    track_guest(&runtime, &signal, "9", "mallory", 42);
    let late = NOW_TS + 8 * 86_400;
    let body = redeeming(&host, "mallory", 42, late, "v=0", &key, &issued.secret);
    assert_eq!(
        offer(&runtime, &signal, &mut inbox, "d:9", late, &body),
        json!({"t": "connect_fail", "reason": "bad_signature"}),
        "an expired invite redeems nothing"
    );
    assert!(db
        .get_trust("mallory")
        .expect("get")
        .expect("trusted")
        .guest_pubkey
        .is_none());
}

#[test]
fn migration_adds_bind_secret_column_to_old_databases() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("old.db");
    {
        let conn = rusqlite::Connection::open(&path).expect("raw open");
        conn.execute_batch(
            "CREATE TABLE remote_trust_users (
                 login TEXT PRIMARY KEY,
                 all_sessions INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE remote_trust_grants (
                 login TEXT NOT NULL REFERENCES remote_trust_users(login) ON DELETE CASCADE,
                 session_name TEXT NOT NULL,
                 PRIMARY KEY (login, session_name)
             );
             CREATE TABLE remote_invites (
                 code_hash TEXT PRIMARY KEY,
                 login TEXT NOT NULL,
                 uid INTEGER NOT NULL,
                 expires_at INTEGER NOT NULL,
                 used INTEGER NOT NULL DEFAULT 0
             );
             INSERT INTO remote_trust_users (login, all_sessions) VALUES ('mallory', 1);",
        )
        .expect("old schema");
    }
    let db = Database::new(&path).expect("open migrates");
    db.insert_invite(
        "hash",
        "mallory",
        42,
        NOW_TS + 86_400,
        "AAAAAAAAAAAAAAAAAAAAAAAAAA",
    )
    .expect("insert with secret");
    let rows = db.list_invites().expect("list");
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].secret.as_deref(),
        Some("AAAAAAAAAAAAAAAAAAAAAAAAAA"),
        "the migrated column stores secrets"
    );
    assert_eq!(
        db.live_invites_for_login("mallory", NOW_TS)
            .expect("list")
            .len(),
        1
    );
    assert_eq!(
        db.purge_expired_invite_secrets(NOW_TS + 2 * 86_400)
            .expect("purge"),
        1,
        "one expired secret forgotten"
    );
    assert!(
        db.list_invites().expect("list")[0].secret.is_none(),
        "expiry forgets the secret on migrated rows too"
    );
}
