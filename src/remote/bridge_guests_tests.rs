//! The owner's guest management over the remote bridge: a non-owner peer is
//! refused all three frames with nothing changed; `guests` lists connected
//! and disconnected logins with their grants; `guest_permission` and
//! `guest_sessions` change the stored grants and answer `not_found` for
//! anything outside them; a connected guest follows a change within one
//! reaper pass; the local socket refuses the frames.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::RemoteBridge;
use crate::db::Database;
use crate::remote::connection::{Control, DevicePeers, GuestMeta};
use crate::remote::panel::{self, WriteSpec};
use crate::remote::reaper::drain_trust_rechecks;
use crate::remote::reaper::tests::{scratch, test_identity};
use crate::remote::relay::ConnectionRegistry;
use crate::remote::trust::Grant;
use crate::sessions::outbound::{self, ConnRx};
use crate::sessions::protocol::{ERR_BAD_REQUEST, ERR_FORBIDDEN, ERR_NOT_FOUND};
use crate::sessions::ws::SessionsState;
use crate::sessions::SessionHub;

const OWNER_ONLY: &str = "is only available to the host owner's devices";

/// A hub over a fresh database; the trust rows the bridge reads and writes
/// live in `db`, the same one the state's hub holds.
struct Fixture {
    _dir: tempfile::TempDir,
    state: Arc<SessionsState>,
    db: Arc<Database>,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(Database::new(&dir.path().join("test.db")).expect("database"));
    let hub = SessionHub::with_broadcast_capacity(Arc::clone(&db), "test-host".to_string(), 256);
    let state = SessionsState::for_test(hub, "token".to_string());
    Fixture {
        _dir: dir,
        state,
        db,
    }
}

/// Two trusted logins: `alice` with every session writable, `bob` with
/// `alpha` view-only and `beta` writable.
fn seed_trust(db: &Database) {
    let all_writable = WriteSpec {
        all: true,
        sessions: Vec::new(),
    };
    panel::trust_add(db, "alice", true, &[], false, Some(&all_writable)).expect("alice");
    let bob_writes = WriteSpec {
        all: false,
        sessions: vec!["beta".to_string()],
    };
    panel::trust_add(
        db,
        "bob",
        false,
        &["alpha".to_string(), "beta".to_string()],
        false,
        Some(&bob_writes),
    )
    .expect("bob");
    // Both grants carry a time limit six days out, so the seeded state
    // already obeys the write rule the bridge enforces.
    let limit = chrono::Utc::now().timestamp() + 6 * 86400;
    db.set_expires_at("alice", Some(limit))
        .expect("alice expiry");
    db.set_expires_at("bob", Some(limit)).expect("bob expiry");
}

fn owner_bridge(fixture: &Fixture, peers: &DevicePeers) -> RemoteBridge {
    let mut bridge = RemoteBridge::new(Arc::clone(&fixture.state));
    bridge.set_owner(true);
    bridge.set_peers(peers.clone());
    bridge
}

fn guest_bridge(fixture: &Fixture) -> RemoteBridge {
    RemoteBridge::with_grant(
        Arc::clone(&fixture.state),
        Grant::All { write: true },
        false,
    )
}

/// Send one frame and return every frame the bridge answered with, parsed.
async fn ask(bridge: &mut RemoteBridge, wire: &str) -> Vec<Value> {
    let (out_tx, mut out_rx) = outbound::channel();
    bridge.handle_text(wire, &out_tx).await;
    drain(&mut out_rx)
}

fn drain(out_rx: &mut ConnRx) -> Vec<Value> {
    let mut parsed = Vec::new();
    while let Ok(frame) = out_rx.try_recv() {
        parsed.push(serde_json::from_str(&frame).expect("frames are JSON"));
    }
    parsed
}

fn only(frames: &[Value]) -> &Value {
    assert_eq!(frames.len(), 1, "exactly one answer: {frames:?}");
    &frames[0]
}

/// Register a live guest peer of `login` with `grant`; its inbox receives
/// the control messages the reaper's recheck sends it.
fn live_guest(
    peers: &DevicePeers,
    key: &str,
    login: &str,
    grant: Grant,
) -> (Arc<CancellationToken>, mpsc::UnboundedReceiver<Control>) {
    let token = Arc::new(CancellationToken::new());
    let (control, inbox) = mpsc::unbounded_channel();
    assert!(
        peers.register_guest(
            key,
            &format!("d:{key}"),
            Arc::clone(&token),
            control,
            GuestMeta {
                login: login.to_string(),
                grant,
                upload: false,
            },
        ),
        "a fresh guest peer registers"
    );
    (token, inbox)
}

fn bob_grant(alpha_write: bool, beta_write: bool) -> Grant {
    Grant::Sessions(HashMap::from([
        ("alpha".to_string(), alpha_write),
        ("beta".to_string(), beta_write),
    ]))
}

#[tokio::test]
async fn a_non_owner_peer_is_refused_all_three_frames_and_nothing_changes() {
    let fixture = fixture();
    seed_trust(&fixture.db);
    let before = fixture.db.list_trust().expect("trust before");
    let mut bridge = guest_bridge(&fixture);

    let wires = [
        r#"{"t":"guests","req":"r1"}"#,
        r#"{"t":"guest_permission","req":"r2","login":"bob","session":"alpha","write":true}"#,
        r#"{"t":"guest_sessions","req":"r3","login":"bob","all":true,"sessions":[]}"#,
    ];
    for (wire, req) in wires.iter().zip(["r1", "r2", "r3"]) {
        let answer = only(&ask(&mut bridge, wire).await).clone();
        assert_eq!(answer["t"], "error");
        assert_eq!(answer["code"], ERR_FORBIDDEN);
        assert_eq!(answer["req"], req);
        assert!(answer["message"]
            .as_str()
            .is_some_and(|m| m.contains(OWNER_ONLY)));
    }
    assert_eq!(
        fixture.db.list_trust().expect("trust after"),
        before,
        "a refused frame changes no grant"
    );
}

#[tokio::test]
async fn guests_lists_a_connected_and_a_disconnected_login_with_their_grants() {
    let fixture = fixture();
    seed_trust(&fixture.db);
    let peers = DevicePeers::default();
    let (_token, _inbox) = live_guest(&peers, "guest-bob", "bob", bob_grant(false, true));
    let mut bridge = owner_bridge(&fixture, &peers);

    let answer = only(&ask(&mut bridge, r#"{"t":"guests","req":"g1"}"#).await).clone();
    assert_eq!(answer["t"], "guests_list");
    assert_eq!(answer["req"], "g1");
    let guests = answer["guests"].as_array().expect("guests array");
    assert_eq!(guests.len(), 2);
    assert_eq!(guests[0]["login"], "alice", "ordered by login");
    assert_eq!(guests[0]["connected"], false);
    assert_eq!(guests[0]["all_sessions"], true);
    assert_eq!(guests[0]["write_all"], true);
    assert_eq!(guests[1]["login"], "bob");
    assert_eq!(guests[1]["connected"], true);
    assert_eq!(guests[1]["all_sessions"], false);
    assert_eq!(
        guests[1]["sessions"],
        serde_json::json!([
            {"name": "alpha", "write": false},
            {"name": "beta", "write": true}
        ])
    );
}

#[tokio::test]
async fn guest_permission_changes_one_session_and_leaves_the_others() {
    let fixture = fixture();
    seed_trust(&fixture.db);
    let peers = DevicePeers::default();
    let mut bridge = owner_bridge(&fixture, &peers);

    let wire =
        r#"{"t":"guest_permission","req":"p1","login":"bob","session":"alpha","write":true}"#;
    let answer = only(&ask(&mut bridge, wire).await).clone();
    assert_eq!(answer["t"], "guest_permission_ok");
    assert_eq!(answer["login"], "bob");
    assert_eq!(answer["session"], "alpha");
    assert_eq!(answer["write"], true);

    let bob = fixture.db.get_trust("bob").expect("read").expect("bob");
    assert_eq!(
        bob.session_permissions,
        vec![("alpha".to_string(), true), ("beta".to_string(), true)],
        "alpha changed, beta keeps its writable permission"
    );
}

#[tokio::test]
async fn guest_permission_without_a_session_sets_the_all_sessions_grant() {
    let fixture = fixture();
    seed_trust(&fixture.db);
    let peers = DevicePeers::default();
    let mut bridge = owner_bridge(&fixture, &peers);

    let off = r#"{"t":"guest_permission","req":"a1","login":"alice","write":false}"#;
    let answer = only(&ask(&mut bridge, off).await).clone();
    assert_eq!(answer["t"], "guest_permission_ok");
    assert_eq!(
        answer["session"], "",
        "an all-sessions change echoes no session"
    );
    let alice = fixture.db.get_trust("alice").expect("read").expect("alice");
    assert!(!alice.write_all, "the all-sessions write is off");
    assert!(alice.all_sessions, "the grant itself stays all sessions");
}

#[tokio::test]
async fn an_unknown_login_or_a_session_outside_the_grant_answers_not_found() {
    let fixture = fixture();
    seed_trust(&fixture.db);
    let peers = DevicePeers::default();
    let mut bridge = owner_bridge(&fixture, &peers);

    let unknown =
        r#"{"t":"guest_permission","req":"n1","login":"carol","session":"alpha","write":true}"#;
    let outside =
        r#"{"t":"guest_permission","req":"n2","login":"bob","session":"gamma","write":true}"#;
    for (wire, req) in [(unknown, "n1"), (outside, "n2")] {
        let answer = only(&ask(&mut bridge, wire).await).clone();
        assert_eq!(answer["t"], "error");
        assert_eq!(answer["code"], ERR_NOT_FOUND);
        assert_eq!(answer["message"], "no such grant");
        assert_eq!(answer["req"], req);
    }
    assert!(
        fixture.db.get_trust("carol").expect("read").is_none(),
        "an unknown login is never created"
    );
    let bob = fixture.db.get_trust("bob").expect("read").expect("bob");
    assert_eq!(bob.session_permissions.len(), 2, "bob's grant is untouched");
}

#[tokio::test]
async fn guest_sessions_widens_then_narrows_a_grant() {
    let fixture = fixture();
    seed_trust(&fixture.db);
    let peers = DevicePeers::default();
    let mut bridge = owner_bridge(&fixture, &peers);

    let widen = r#"{"t":"guest_sessions","req":"s1","login":"bob","all":true,"sessions":[]}"#;
    let answer = only(&ask(&mut bridge, widen).await).clone();
    assert_eq!(answer["t"], "guest_sessions_ok");
    assert_eq!(answer["login"], "bob");
    let bob = fixture.db.get_trust("bob").expect("read").expect("bob");
    assert!(bob.all_sessions, "the grant is now every session");

    let narrow = r#"{"t":"guest_sessions","req":"s2","login":"bob","all":false,"sessions":[{"name":"gone"},{"name":"alpha","write":true}]}"#;
    let answer = only(&ask(&mut bridge, narrow).await).clone();
    assert_eq!(answer["t"], "guest_sessions_ok");
    let bob = fixture.db.get_trust("bob").expect("read").expect("bob");
    assert!(!bob.all_sessions);
    assert_eq!(
        bob.session_permissions,
        vec![("alpha".to_string(), true), ("gone".to_string(), false)],
        "a name the host no longer has may still be granted, view-only unless asked"
    );
}

#[tokio::test]
async fn guest_sessions_for_an_unknown_login_answers_not_found_and_creates_nothing() {
    let fixture = fixture();
    let peers = DevicePeers::default();
    let mut bridge = owner_bridge(&fixture, &peers);

    let wire = r#"{"t":"guest_sessions","req":"u1","login":"dave","all":true,"sessions":[]}"#;
    let answer = only(&ask(&mut bridge, wire).await).clone();
    assert_eq!(answer["t"], "error");
    assert_eq!(answer["code"], ERR_NOT_FOUND);
    assert!(fixture.db.get_trust("dave").expect("read").is_none());
}

#[tokio::test]
async fn a_connected_guest_follows_a_permission_change_within_one_reaper_pass() {
    let fixture = fixture();
    seed_trust(&fixture.db);
    let (dir, _db) = scratch();
    test_identity(&dir);
    let peers = DevicePeers::default();
    let connections = ConnectionRegistry::default();
    let (token, mut inbox) = live_guest(&peers, "guest-bob", "bob", bob_grant(false, true));
    let mut bridge = owner_bridge(&fixture, &peers);

    let wire =
        r#"{"t":"guest_permission","req":"f1","login":"bob","session":"alpha","write":true}"#;
    assert_eq!(
        only(&ask(&mut bridge, wire).await)["t"],
        "guest_permission_ok"
    );
    assert!(inbox.try_recv().is_err(), "nothing moves before the pass");

    assert_eq!(
        drain_trust_rechecks(dir.path(), &fixture.db, &peers, &connections),
        0
    );
    assert!(!token.is_cancelled(), "the channel stays open");
    match inbox.try_recv() {
        Ok(Control::Grant { grant, .. }) => {
            assert!(
                grant.can_write("alpha"),
                "alpha is writable for the guest now"
            );
            assert!(grant.can_write("beta"), "beta keeps its permission");
        }
        other => panic!("expected the new permission, got {other:?}"),
    }
}

#[test]
fn the_remote_tool_still_lists_no_action_that_reads_or_widens_trust() {
    let names: Vec<&str> = crate::daemon::handler_remote::REMOTE
        .actions
        .iter()
        .map(|action| action.name)
        .collect();
    assert_eq!(
        names,
        vec!["status", "disconnect", "trust_remove", "notify"]
    );
}

#[tokio::test]
async fn the_local_socket_refuses_the_guest_frames_as_bad_request() {
    let fixture = fixture();
    seed_trust(&fixture.db);
    let (out_tx, mut out_rx) = outbound::channel();
    let wires = [
        r#"{"t":"guests","req":"l1"}"#,
        r#"{"t":"guest_permission","req":"l2","login":"bob","session":"alpha","write":true}"#,
        r#"{"t":"guest_sessions","req":"l3","login":"bob","all":true,"sessions":[]}"#,
    ];
    for wire in wires {
        crate::sessions::ws::handle_client_text(
            &fixture.state,
            &out_tx,
            &mut HashMap::new(),
            &mut HashMap::new(),
            "local-conn",
            wire,
        )
        .await;
    }
    let answers = drain(&mut out_rx);
    assert_eq!(answers.len(), 3, "one refusal per frame: {answers:?}");
    for answer in &answers {
        assert_eq!(answer["t"], "error");
        assert_eq!(answer["code"], ERR_BAD_REQUEST);
        assert!(answer["message"]
            .as_str()
            .is_some_and(|m| m.contains("remote-only")));
    }
    let bob = fixture.db.get_trust("bob").expect("read").expect("bob");
    assert_eq!(
        bob.session_permissions.len(),
        2,
        "the local socket changes nothing"
    );
}
