//! The guest time limit on the remote bridge: a writable grant always
//! carries an expiry within seven days, an expired grant closes its live
//! peer within one reaper pass and refuses the next offer, invited logins
//! that entered nothing list with `entered: false`, and `guest_expiry` /
//! `guest_remove` stay owner-only (a guest peer hears `forbidden`, the
//! local socket hears `bad_request`).

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::RemoteBridge;
use crate::db::Database;
use crate::remote::connection::{Control, DevicePeers, GuestMeta};
use crate::remote::panel;
use crate::remote::reaper::tests::{scratch, test_identity};
use crate::remote::relay::ConnectionRegistry;
use crate::remote::trust::{self, Grant};
use crate::sessions::outbound::{self, ConnRx};
use crate::sessions::protocol::{ERR_BAD_REQUEST, ERR_FORBIDDEN, ERR_INVALID_EXPIRY};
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

/// One trusted login: `carol` with `alpha` view-only and no time limit.
fn seed_view_only(db: &Database) {
    panel::trust_add(db, "carol", false, &["alpha".to_string()], false, None).expect("carol");
}

/// An RFC 3339 timestamp `secs` ahead of now.
fn future_rfc3339(secs: i64) -> String {
    let at = chrono::Utc::now().timestamp() + secs;
    chrono::DateTime::from_timestamp(at, 0)
        .expect("valid timestamp")
        .to_rfc3339()
}

/// Parse one RFC 3339 timestamp back to Unix seconds.
fn parse_rfc3339(raw: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(raw)
        .expect("RFC 3339")
        .timestamp()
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

fn invalid_expiry(answer: &Value, req: &str) {
    assert_eq!(answer["t"], "error");
    assert_eq!(answer["code"], ERR_INVALID_EXPIRY);
    assert_eq!(answer["req"], req);
}

/// Register a live guest peer of `login` with `grant`.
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

#[tokio::test]
async fn write_without_an_expiry_is_refused_and_changes_nothing() {
    let fixture = fixture();
    seed_view_only(&fixture.db);
    let peers = DevicePeers::default();
    let mut bridge = owner_bridge(&fixture, &peers);

    let wire =
        r#"{"t":"guest_permission","req":"e1","login":"carol","session":"alpha","write":true}"#;
    let answer = only(&ask(&mut bridge, wire).await).clone();
    invalid_expiry(&answer, "e1");

    let carol = fixture.db.get_trust("carol").expect("read").expect("carol");
    assert_eq!(
        carol.session_permissions,
        vec![("alpha".to_string(), false)],
        "the refused write changes no grant"
    );
    assert_eq!(carol.expires_at, None, "no expiry sneaks in");
}

#[tokio::test]
async fn write_with_an_eight_day_expiry_is_refused() {
    let fixture = fixture();
    seed_view_only(&fixture.db);
    let peers = DevicePeers::default();
    let mut bridge = owner_bridge(&fixture, &peers);

    let wire = format!(
        r#"{{"t":"guest_permission","req":"e2","login":"carol","session":"alpha","write":true,"expires_at":"{}"}}"#,
        future_rfc3339(8 * 86400)
    );
    let answer = only(&ask(&mut bridge, &wire).await).clone();
    invalid_expiry(&answer, "e2");
    let carol = fixture.db.get_trust("carol").expect("read").expect("carol");
    assert!(
        !carol.session_permissions.iter().any(|(_, w)| *w),
        "the refused write changes no grant"
    );
}

#[tokio::test]
async fn view_only_without_an_expiry_is_accepted() {
    let fixture = fixture();
    seed_view_only(&fixture.db);
    let peers = DevicePeers::default();
    let mut bridge = owner_bridge(&fixture, &peers);

    let wire = r#"{"t":"guest_sessions","req":"e3","login":"carol","all":false,"sessions":[{"name":"alpha"},{"name":"beta"}]}"#;
    let answer = only(&ask(&mut bridge, wire).await).clone();
    assert_eq!(answer["t"], "guest_sessions_ok");
    let carol = fixture.db.get_trust("carol").expect("read").expect("carol");
    assert_eq!(carol.expires_at, None, "view-only keeps no expiry");
    assert!(
        !carol.session_permissions.iter().any(|(_, w)| *w),
        "the grant stays view-only"
    );
}

#[tokio::test]
async fn adding_write_needs_a_valid_expiry_in_the_same_frame() {
    let fixture = fixture();
    seed_view_only(&fixture.db);
    let peers = DevicePeers::default();
    let mut bridge = owner_bridge(&fixture, &peers);

    let bare = r#"{"t":"guest_sessions","req":"e4","login":"carol","all":false,"sessions":[{"name":"alpha","write":true}]}"#;
    let refused = only(&ask(&mut bridge, bare).await).clone();
    invalid_expiry(&refused, "e4");

    let with = format!(
        r#"{{"t":"guest_sessions","req":"e5","login":"carol","all":false,"sessions":[{{"name":"alpha","write":true}}],"expires_at":"{}"}}"#,
        future_rfc3339(6 * 86400)
    );
    let answer = only(&ask(&mut bridge, &with).await).clone();
    assert_eq!(answer["t"], "guest_sessions_ok");
    let carol = fixture.db.get_trust("carol").expect("read").expect("carol");
    assert!(carol.session_permissions.iter().any(|(_, w)| *w));
    assert!(carol
        .expires_at
        .is_some_and(|at| at > chrono::Utc::now().timestamp()));
}

#[tokio::test]
async fn guest_expiry_sets_and_clears_a_view_only_limit() {
    let fixture = fixture();
    seed_view_only(&fixture.db);
    let peers = DevicePeers::default();
    let mut bridge = owner_bridge(&fixture, &peers);

    let set = format!(
        r#"{{"t":"guest_expiry","req":"e6","login":"carol","expires_at":"{}"}}"#,
        future_rfc3339(2 * 86400)
    );
    assert_eq!(only(&ask(&mut bridge, &set).await)["t"], "guest_expiry_ok");
    let before = chrono::Utc::now().timestamp();
    let stored = fixture.db.get_trust("carol").expect("read").expect("carol");
    assert!(stored.expires_at.is_some_and(|at| at > before));

    let clear = r#"{"t":"guest_expiry","req":"e7","login":"carol","expires_at":null}"#;
    assert_eq!(only(&ask(&mut bridge, clear).await)["t"], "guest_expiry_ok");
    let cleared = fixture.db.get_trust("carol").expect("read").expect("carol");
    assert_eq!(
        cleared.expires_at, None,
        "a view-only grant clears its limit"
    );
}

#[tokio::test]
async fn clearing_the_expiry_of_a_writable_grant_is_refused() {
    let fixture = fixture();
    seed_view_only(&fixture.db);
    let peers = DevicePeers::default();
    let mut bridge = owner_bridge(&fixture, &peers);

    let with = format!(
        r#"{{"t":"guest_sessions","req":"e8","login":"carol","all":false,"sessions":[{{"name":"alpha","write":true}}],"expires_at":"{}"}}"#,
        future_rfc3339(86400)
    );
    assert_eq!(
        only(&ask(&mut bridge, &with).await)["t"],
        "guest_sessions_ok"
    );

    let clear = r#"{"t":"guest_expiry","req":"e9","login":"carol","expires_at":""}"#;
    let answer = only(&ask(&mut bridge, clear).await).clone();
    invalid_expiry(&answer, "e9");
    let carol = fixture.db.get_trust("carol").expect("read").expect("carol");
    assert!(carol.expires_at.is_some(), "the limit stays");
}

#[tokio::test]
async fn an_expired_grant_closes_its_peer_within_one_pass_and_refuses_offers() {
    let fixture = fixture();
    seed_view_only(&fixture.db);
    let (dir, _db) = scratch();
    test_identity(&dir);
    let peers = DevicePeers::default();
    let connections = ConnectionRegistry::default();
    let grant = Grant::Sessions(HashMap::from([("alpha".to_string(), false)]));
    let (token, _inbox) = live_guest(&peers, "guest-9", "carol", grant);

    fixture
        .db
        .set_expires_at("carol", Some(chrono::Utc::now().timestamp() - 1))
        .expect("expiry in the past");

    let closed =
        crate::remote::reaper::close_stale_guests(dir.path(), &fixture.db, &peers, &connections);
    assert_eq!(closed, 1, "the recheck closes the expired peer");
    assert!(token.is_cancelled(), "its channel closes");
    assert!(
        trust::resolve_grant_at(
            &fixture.db,
            "octocat",
            "carol",
            chrono::Utc::now().timestamp()
        )
        .is_none(),
        "the next offer resolves to no grant"
    );
}

#[tokio::test]
async fn an_invited_login_that_entered_nothing_lists_unentered() {
    let fixture = fixture();
    seed_view_only(&fixture.db);
    let at = chrono::Utc::now().timestamp() + 86400;
    fixture
        .db
        .insert_invite("hash-for-dave", "dave", 4242, at, "secret")
        .expect("invite");
    let peers = DevicePeers::default();
    let mut bridge = owner_bridge(&fixture, &peers);

    let answer = only(&ask(&mut bridge, r#"{"t":"guests","req":"e10"}"#).await).clone();
    assert_eq!(answer["t"], "guests_list");
    let guests = answer["guests"].as_array().expect("guests array");
    assert_eq!(guests.len(), 2, "carol plus the invited dave: {guests:?}");
    let dave = guests
        .iter()
        .find(|guest| guest["login"] == "dave")
        .expect("dave");
    assert_eq!(dave["connected"], false);
    assert_eq!(dave["entered"], false);
    assert_eq!(dave["all_sessions"], false);
    assert_eq!(dave["sessions"], serde_json::json!([]));
    let expires = dave["expires_at"].as_str().expect("invite expiry shows");
    assert_eq!(
        parse_rfc3339(expires),
        at,
        "the longest live invite sets it"
    );
    let carol = guests
        .iter()
        .find(|guest| guest["login"] == "carol")
        .expect("carol");
    assert_eq!(carol["entered"], true, "a directly trusted login entered");
}

#[tokio::test]
async fn expiry_and_remove_are_refused_to_a_guest_peer_and_on_the_local_socket() {
    let fixture = fixture();
    seed_view_only(&fixture.db);
    let mut bridge = guest_bridge(&fixture);
    let before = fixture.db.list_trust().expect("trust before");

    let wires = [
        (
            r#"{"t":"guest_expiry","req":"x1","login":"carol","expires_at":null}"#,
            "x1",
        ),
        (r#"{"t":"guest_remove","req":"x2","login":"carol"}"#, "x2"),
    ];
    for (wire, req) in wires {
        let answer = only(&ask(&mut bridge, wire).await).clone();
        assert_eq!(answer["t"], "error");
        assert_eq!(answer["code"], ERR_FORBIDDEN);
        assert_eq!(answer["req"], req);
        assert!(answer["message"]
            .as_str()
            .is_some_and(|message| message.contains(OWNER_ONLY)));
    }
    assert_eq!(
        fixture.db.list_trust().expect("trust after"),
        before,
        "a refused frame changes no grant"
    );

    let (out_tx, mut out_rx) = outbound::channel();
    for wire in [
        r#"{"t":"guest_expiry","req":"l1","login":"carol","expires_at":null}"#,
        r#"{"t":"guest_remove","req":"l2","login":"carol"}"#,
    ] {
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
    assert_eq!(answers.len(), 2, "one refusal per frame: {answers:?}");
    for answer in &answers {
        assert_eq!(answer["t"], "error");
        assert_eq!(answer["code"], ERR_BAD_REQUEST);
        assert!(answer["message"]
            .as_str()
            .is_some_and(|message| message.contains("remote-only")));
    }
}

#[tokio::test]
async fn guest_remove_closes_an_open_connection_before_its_answer() {
    let fixture = fixture();
    panel::trust_add(
        &fixture.db,
        "erin",
        false,
        &["alpha".to_string()],
        false,
        None,
    )
    .expect("erin");
    let peers = DevicePeers::default();
    let connections = ConnectionRegistry::default();
    let grant = Grant::Sessions(HashMap::from([("alpha".to_string(), false)]));
    let (peer_token, _inbox) = live_guest(&peers, "guest-7", "erin", grant);
    let connection_token = connections.register("guest-7");
    let mut bridge = owner_bridge(&fixture, &peers);
    bridge.set_connections(connections.clone());

    let answer = only(
        &ask(
            &mut bridge,
            r#"{"t":"guest_remove","req":"r1","login":"erin"}"#,
        )
        .await,
    )
    .clone();
    assert_eq!(answer["t"], "guest_remove_ok");
    assert_eq!(answer["login"], "erin");
    assert!(peer_token.is_cancelled(), "the peer closes first");
    assert!(connection_token.is_cancelled(), "its connection closes too");
    assert!(
        fixture.db.get_trust("erin").expect("read").is_none(),
        "the grant is gone"
    );
}

#[tokio::test]
async fn guest_remove_revokes_a_pending_invitation_and_lists_nothing() {
    let fixture = fixture();
    let at = chrono::Utc::now().timestamp() + 86400;
    fixture
        .db
        .insert_invite("hash-for-finn", "finn", 4343, at, "secret")
        .expect("invite");
    let peers = DevicePeers::default();
    let mut bridge = owner_bridge(&fixture, &peers);

    let answer = only(
        &ask(
            &mut bridge,
            r#"{"t":"guest_remove","req":"r2","login":"finn"}"#,
        )
        .await,
    )
    .clone();
    assert_eq!(answer["t"], "guest_remove_ok");
    let answer = only(&ask(&mut bridge, r#"{"t":"guests","req":"r3"}"#).await).clone();
    assert_eq!(
        answer["guests"],
        serde_json::json!([]),
        "no trust row and no live invite left"
    );
}

#[test]
fn an_agent_session_cannot_widen_a_guest_through_the_remote_tool() {
    let names: Vec<&str> = crate::daemon::handler_remote::REMOTE
        .actions
        .iter()
        .map(|action| action.name)
        .collect();
    assert_eq!(
        names,
        vec!["status", "disconnect", "trust_remove", "notify"],
        "no action creates, widens or extends a grant (an agent holds only MCP)"
    );
}

#[tokio::test]
async fn guest_permission_on_all_sessions_validates_the_new_write_flag() {
    let fixture = fixture();
    seed_view_only(&fixture.db);
    let peers = DevicePeers::default();
    let mut bridge = owner_bridge(&fixture, &peers);

    // Granting write on all sessions without a limit is refused: the check
    // reads the frame's `write`, not the stored view-only flag.
    let bare = r#"{"t":"guest_permission","req":"p1","login":"carol","session":"","write":true}"#;
    let refused = only(&ask(&mut bridge, bare).await).clone();
    invalid_expiry(&refused, "p1");
    let carol = fixture.db.get_trust("carol").expect("read").expect("carol");
    assert!(!carol.write_all, "the grant stays view-only");

    // The same grant with a valid limit in the same frame succeeds.
    let with = format!(
        r#"{{"t":"guest_permission","req":"p2","login":"carol","session":"","write":true,"expires_at":"{}"}}"#,
        future_rfc3339(2 * 86400)
    );
    let answer = only(&ask(&mut bridge, &with).await).clone();
    assert_eq!(answer["t"], "guest_permission_ok");
    let carol = fixture.db.get_trust("carol").expect("read").expect("carol");
    assert!(carol.write_all, "all-sessions write is granted");

    // Clearing the limit while the all-sessions grant stays writable is
    // refused even when only a named session changes: the check reads the
    // stored all-sessions flag, not the frame's `write: false`.
    let clear = r#"{"t":"guest_permission","req":"p3","login":"carol","session":"alpha","write":false,"expires_at":""}"#;
    let refused = only(&ask(&mut bridge, clear).await).clone();
    invalid_expiry(&refused, "p3");
    let carol = fixture.db.get_trust("carol").expect("read").expect("carol");
    assert!(
        carol.expires_at.is_some(),
        "the all-sessions limit stays while write_all holds"
    );
}

#[tokio::test]
async fn guest_expiry_without_expires_at_clears_the_limit() {
    let fixture = fixture();
    seed_view_only(&fixture.db);
    let peers = DevicePeers::default();
    let mut bridge = owner_bridge(&fixture, &peers);

    let set = format!(
        r#"{{"t":"guest_expiry","req":"x1","login":"carol","expires_at":"{}"}}"#,
        future_rfc3339(2 * 86400)
    );
    assert_eq!(only(&ask(&mut bridge, &set).await)["t"], "guest_expiry_ok");

    // Absent `expires_at` lifts the limit, like an explicit clear.
    let absent = r#"{"t":"guest_expiry","req":"x2","login":"carol"}"#;
    assert_eq!(
        only(&ask(&mut bridge, absent).await)["t"],
        "guest_expiry_ok"
    );
    let carol = fixture.db.get_trust("carol").expect("read").expect("carol");
    assert_eq!(carol.expires_at, None, "absent means no limit");
}

#[tokio::test]
async fn guest_expiry_without_expires_at_stays_refused_while_writable() {
    let fixture = fixture();
    seed_view_only(&fixture.db);
    let peers = DevicePeers::default();
    let mut bridge = owner_bridge(&fixture, &peers);

    let with = format!(
        r#"{{"t":"guest_sessions","req":"x3","login":"carol","all":false,"sessions":[{{"name":"alpha","write":true}}],"expires_at":"{}"}}"#,
        future_rfc3339(86400)
    );
    assert_eq!(
        only(&ask(&mut bridge, &with).await)["t"],
        "guest_sessions_ok"
    );

    // Absent `expires_at` would leave a writable grant with no limit.
    let absent = r#"{"t":"guest_expiry","req":"x4","login":"carol"}"#;
    let answer = only(&ask(&mut bridge, absent).await).clone();
    invalid_expiry(&answer, "x4");
    let carol = fixture.db.get_trust("carol").expect("read").expect("carol");
    assert!(carol.expires_at.is_some(), "the limit stays");
}

#[test]
fn the_expiry_window_is_seven_days() {
    assert_eq!(trust::MAX_WRITE_EXPIRY_SECS, 7 * 86400);
    let now = chrono::Utc::now().timestamp();
    assert!(
        trust::is_expired(Some(now), now),
        "the passing second is spent"
    );
    assert!(
        !trust::is_expired(Some(now + 1), now),
        "the next second lives"
    );
    assert!(!trust::is_expired(None, now), "no limit never expires");
}
