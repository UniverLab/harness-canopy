//! The owner gate: `spawn`, `kill`, `graphs`, `graph_watch`, `graph_control`,
//! `catalog`, `compose`, `host.metrics` and the notification centre answer
//! only the host owner's own devices.
//!
//! A guest — full grant or narrow — answers `forbidden` naming the frame for
//! each of them, and the refusal has no side effect: nothing spawns, nothing
//! is killed, nothing is read or watched. `kill` keeps its grant check first,
//! so a session outside the grant still answers `not_found`. Each test breaks
//! when the owner check is skipped.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use super::Grant;
use crate::db::Database;
use crate::remote::bridge::RemoteBridge;
use crate::sessions::outbound::ConnRx;
use crate::sessions::protocol::{ERR_FORBIDDEN, ERR_NOT_FOUND};
use crate::sessions::ws::{OutTx, SessionsState};
use crate::sessions::{HubSession, SessionHub, SessionKind, SpawnRequest};

/// A spawned session, killed when the guard drops so no test leaves a child.
struct KillGuard {
    hub: SessionHub,
    id: String,
}

impl Drop for KillGuard {
    fn drop(&mut self) {
        let _ = self.hub.kill(&self.id);
    }
}

fn spawn_named(hub: &SessionHub, name: &str, workdir: &Path) -> (Arc<HubSession>, KillGuard) {
    let request = SpawnRequest {
        kind: SessionKind::Agent,
        cli: "cat".to_string(),
        model: None,
        workdir: workdir.to_string_lossy().to_string(),
        name: Some(name.to_string()),
        prompt: None,
        interactive_args: None,
        fallback_args: None,
        model_flag: None,
        id: None,
        harness_conversation_id: None,
        accent: None,
        yolo: false,
        preserve_args: false,
    };
    let session = hub.spawn(&request).expect("test spawn");
    assert_eq!(session.name(), name);
    let guard = KillGuard {
        hub: hub.clone(),
        id: session.id.clone(),
    };
    (session, guard)
}

/// A hub holding `alpha` (granted by the narrow grant) and `beta` (not).
struct Fixture {
    state: Arc<SessionsState>,
    alpha: Arc<HubSession>,
    beta: Arc<HubSession>,
    _kills: Vec<KillGuard>,
    _dir: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(Database::new(&dir.path().join("test.db")).expect("test database"));
    let hub = SessionHub::with_broadcast_capacity(db, "test-host".to_string(), 256);
    let workdir = tempfile::tempdir().expect("workdir");
    let (alpha, kill_alpha) = spawn_named(&hub, "alpha", workdir.path());
    let (beta, kill_beta) = spawn_named(&hub, "beta", workdir.path());
    Fixture {
        state: SessionsState::for_test(hub, "token".to_string()),
        alpha,
        beta,
        _kills: vec![kill_alpha, kill_beta],
        _dir: dir,
    }
}

fn narrow() -> Grant {
    Grant::Sessions(HashMap::from([("alpha".to_string(), true)]))
}

async fn ask(bridge: &mut RemoteBridge, out: &OutTx, rx: &mut ConnRx, frame: &Value) -> Value {
    bridge.handle_text(&frame.to_string(), out).await;
    let reply = tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("an answer arrives")
        .expect("the channel stays open");
    serde_json::from_str(&reply).expect("frames are JSON")
}

/// Assert one frame answers `forbidden`, echoing its `req` and naming it.
async fn assert_forbidden(
    bridge: &mut RemoteBridge,
    out: &OutTx,
    rx: &mut ConnRx,
    frame: &Value,
    name: &str,
) {
    let answer = ask(bridge, out, rx, frame).await;
    assert_eq!(answer["t"], "error", "{name}: got {answer}");
    assert_eq!(answer["code"], ERR_FORBIDDEN, "{name}: got {answer}");
    assert_eq!(answer["req"], frame["req"], "{name}: must echo the req");
    assert_eq!(
        answer["message"],
        format!("{name} is only available to the host owner's devices"),
        "{name}: must name the frame"
    );
}

/// The full refusal matrix for one guest grant.
async fn assert_guest_refusals(grant: Grant) {
    let fx = fixture();
    let sessions_before = fx.state.hub.list().len();
    let (out, mut rx) = crate::sessions::outbound::channel();
    let mut bridge = RemoteBridge::with_grant(Arc::clone(&fx.state), grant, true);
    assert!(
        !bridge.scope.is_owner(),
        "a with_grant peer is never the owner"
    );

    let cases = [
        (
            json!({"t": "spawn", "req": "s1", "kind": "terminal", "workdir": "/tmp"}),
            "spawn",
        ),
        (json!({"t": "kill", "req": "k1", "id": fx.alpha.id}), "kill"),
        (json!({"t": "graphs", "req": "g1"}), "graphs"),
        (
            json!({"t": "graph_watch", "req": "w1", "id": "g-run"}),
            "graph_watch",
        ),
        (
            json!({"t": "graph_control", "req": "p1", "id": "g-run", "action": "pause"}),
            "graph_control",
        ),
        (json!({"t": "catalog", "req": "c1"}), "catalog"),
        (
            json!({"t": "resumable_list", "req": "r1"}),
            "resumable_list",
        ),
        (
            json!({"t": "session_resume", "req": "r2", "id": "sess-finished"}),
            "session_resume",
        ),
        (
            json!({
                "t": "compose", "req": "m1",
                "draft": {"sections": [{"title": "goal", "content": "g"}]},
            }),
            "compose",
        ),
        (json!({"t": "host.metrics", "req": "h1"}), "host.metrics"),
        (json!({"t": "push_key", "req": "pk1"}), "push_key"),
        (
            json!({"t": "push_subscribe", "req": "ps1", "endpoint": "https://fcm.googleapis.com/x", "p256dh": "AAA", "auth": "AAA"}),
            "push_subscribe",
        ),
        (
            json!({"t": "push_unsubscribe", "req": "pu1"}),
            "push_unsubscribe",
        ),
        (json!({"t": "push_prefs", "req": "pp1"}), "push_prefs"),
        (
            json!({"t": "push_prefs_set", "req": "pps1", "kinds": {"graph_failed": false}}),
            "push_prefs_set",
        ),
        (
            json!({"t": "notifications_list", "req": "nl1"}),
            "notifications_list",
        ),
        (
            json!({"t": "notifications_read", "req": "nr1", "all": true}),
            "notifications_read",
        ),
    ];
    for (frame, name) in &cases {
        assert_forbidden(&mut bridge, &out, &mut rx, frame, name).await;
    }

    // The refused spawn created no session, and the refused kill left the
    // granted session alive.
    assert_eq!(
        fx.state.hub.list().len(),
        sessions_before,
        "the refused spawn must not spawn"
    );
    assert!(
        fx.state.hub.get(&fx.alpha.id).is_some(),
        "the refused kill must leave the session alive"
    );

    // `graph_unwatch` stays a silent no-op for a guest: no error, no answer.
    bridge
        .handle_text(
            &json!({"t": "graph_unwatch", "id": "g-run"}).to_string(),
            &out,
        )
        .await;
    assert!(rx.try_recv().is_err(), "graph_unwatch must answer nothing");
}

#[tokio::test]
async fn full_grant_guest_is_refused_every_owner_only_frame() {
    assert_guest_refusals(Grant::All { write: true }).await;
}

#[tokio::test]
async fn narrow_grant_guest_is_refused_every_owner_only_frame() {
    assert_guest_refusals(narrow()).await;
}

#[tokio::test]
async fn narrow_grant_kill_outside_the_grant_stays_not_found() {
    let fx = fixture();
    let (out, mut rx) = crate::sessions::outbound::channel();
    let mut bridge = RemoteBridge::with_grant(Arc::clone(&fx.state), narrow(), true);

    let answer = ask(
        &mut bridge,
        &out,
        &mut rx,
        &json!({"t": "kill", "req": "k-out", "id": fx.beta.id}),
    )
    .await;
    assert_eq!(answer["t"], "error", "got {answer}");
    assert_eq!(
        answer["code"], ERR_NOT_FOUND,
        "outside the grant the guest must not learn the session exists"
    );
    assert!(
        fx.state.hub.get(&fx.beta.id).is_some(),
        "the out-of-grant kill must leave the session alive"
    );
}

#[tokio::test]
async fn owner_bridge_still_spawns_and_kills() {
    let fx = fixture();
    let (out, mut rx) = crate::sessions::outbound::channel();
    let mut bridge =
        RemoteBridge::with_grant(Arc::clone(&fx.state), Grant::All { write: true }, true);
    bridge.set_owner(true);

    let workdir = tempfile::tempdir().expect("workdir");
    let spawned = ask(
        &mut bridge,
        &out,
        &mut rx,
        &json!({
            "t": "spawn", "req": "s1", "kind": "terminal",
            "workdir": workdir.path().to_string_lossy(),
        }),
    )
    .await;
    assert_eq!(spawned["t"], "spawned", "got {spawned}");
    assert_eq!(spawned["req"], "s1");
    let id = spawned["id"]
        .as_str()
        .expect("spawned session id")
        .to_string();
    let _guard = KillGuard {
        hub: fx.state.hub.clone(),
        id: id.clone(),
    };

    let killed = ask(
        &mut bridge,
        &out,
        &mut rx,
        &json!({"t": "kill", "req": "k1", "id": id}),
    )
    .await;
    assert_eq!(killed["t"], "ok", "got {killed}");
    assert_eq!(killed["req"], "k1");
}

/// An owner bridge with push context: the device id is arbitrary, only
/// the subscription row matters.
fn push_owner_bridge(fx: &Fixture) -> (RemoteBridge, crate::sessions::ws::OutTx, ConnRx) {
    let (out, rx) = crate::sessions::outbound::channel();
    let mut bridge =
        RemoteBridge::with_grant(Arc::clone(&fx.state), Grant::All { write: true }, true);
    bridge.set_owner(true);
    bridge.set_push_context("device-push-1", fx._dir.path());
    (bridge, out, rx)
}

/// A valid subscription key pair for the push tests: a real P-256 point
/// plus a 16-byte auth secret, both base64url.
fn push_test_keys() -> (String, String) {
    use base64::Engine as _;
    let signing = p256::ecdsa::SigningKey::from_slice(&[0x11; 32]).expect("scalar");
    let point = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(signing.verifying_key().to_sec1_point(false).as_bytes());
    let auth = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([0x07; 16]);
    (point, auth)
}

fn stored_endpoint(fx: &Fixture) -> Option<String> {
    fx.state
        .hub
        .db()
        .get_push_subscription("device-push-1")
        .expect("get")
        .map(|sub| sub.endpoint)
}

/// `push_key` answers the host's VAPID key: an unpadded base64url
/// uncompressed P-256 point.
#[tokio::test]
async fn owner_push_key_answers_the_vapid_key() {
    let fx = fixture();
    let (mut bridge, out, mut rx) = push_owner_bridge(&fx);
    let keyed = ask(
        &mut bridge,
        &out,
        &mut rx,
        &json!({"t": "push_key", "req": "pk1"}),
    )
    .await;
    assert_eq!(keyed["t"], "push_key", "got {keyed}");
    let key = keyed["key"].as_str().expect("vapid key");
    assert_eq!(key.len(), 87, "uncompressed point without padding");
    assert!(!key.contains('='));
}

/// `push_subscribe` stores the subscription and re-subscribing replaces
/// it instead of adding a row.
#[tokio::test]
async fn owner_push_subscribe_stores_and_replaces() {
    let fx = fixture();
    let (mut bridge, out, mut rx) = push_owner_bridge(&fx);
    let (point, auth) = push_test_keys();
    for (req, endpoint) in [
        (
            "ps1",
            "https://nonexistent-canopy-test-device.push.apple.com/first",
        ),
        (
            "ps2",
            "https://nonexistent-canopy-test-device.push.apple.com/second",
        ),
    ] {
        let answered = ask(
            &mut bridge,
            &out,
            &mut rx,
            &json!({"t": "push_subscribe", "req": req,
                "endpoint": endpoint, "p256dh": point, "auth": auth}),
        )
        .await;
        assert_eq!(answered["t"], "ok", "got {answered}");
        assert_eq!(stored_endpoint(&fx).as_deref(), Some(endpoint));
    }
    assert_eq!(
        fx.state
            .hub
            .db()
            .list_push_subscriptions()
            .expect("list")
            .len(),
        1,
        "re-subscribing must replace, not add"
    );
}

/// `push_prefs_set` changes only the named kinds of the asking device, a
/// refused set changes nothing, and a second device keeps its own choices.
#[tokio::test]
async fn owner_push_prefs_are_per_device() {
    let fx = fixture();
    let (mut laptop, out, mut rx) = push_owner_bridge(&fx);
    let set = ask(
        &mut laptop,
        &out,
        &mut rx,
        &json!({"t": "push_prefs_set", "req": "s1", "kinds": {"graph_failed": false}}),
    )
    .await;
    assert_eq!(set["t"], "push_prefs", "got {set}");
    assert_eq!(set["req"], "s1");
    assert_eq!(set["kinds"]["graph_failed"], false);
    assert_eq!(set["kinds"]["graph_completed"], true, "others stay on");

    let refused = ask(
        &mut laptop,
        &out,
        &mut rx,
        &json!({"t": "push_prefs_set", "req": "s2", "kinds": {"graph_blocked": false, "bogus": true}}),
    )
    .await;
    assert_eq!(refused["t"], "error", "got {refused}");
    assert_eq!(refused["code"], "bad_request");
    let read = ask(
        &mut laptop,
        &out,
        &mut rx,
        &json!({"t": "push_prefs", "req": "p1"}),
    )
    .await;
    assert_eq!(
        read["kinds"]["graph_blocked"], true,
        "a refused set stores nothing"
    );

    let (phone_out, mut phone_rx) = crate::sessions::outbound::channel();
    let mut phone =
        RemoteBridge::with_grant(Arc::clone(&fx.state), Grant::All { write: true }, true);
    phone.set_owner(true);
    phone.set_push_context("device-phone-2", fx._dir.path());
    let phone_read = ask(
        &mut phone,
        &phone_out,
        &mut phone_rx,
        &json!({"t": "push_prefs", "req": "p2"}),
    )
    .await;
    assert_eq!(
        phone_read["kinds"]["graph_failed"], true,
        "the phone keeps the defaults"
    );
}

/// Unknown push services and malformed keys are refused without storing,
/// and `push_unsubscribe` deletes the row.
#[tokio::test]
async fn owner_push_bad_input_refused_and_unsubscribe_deletes() {
    let fx = fixture();
    let (mut bridge, out, mut rx) = push_owner_bridge(&fx);
    let (point, auth) = push_test_keys();
    let subscribed = ask(
        &mut bridge,
        &out,
        &mut rx,
        &json!({"t": "push_subscribe", "req": "ps1",
            "endpoint": "https://nonexistent-canopy-test-device.push.apple.com/x",
            "p256dh": point, "auth": auth}),
    )
    .await;
    assert_eq!(subscribed["t"], "ok", "got {subscribed}");

    for frame in [
        json!({"t": "push_subscribe", "req": "bad1",
            "endpoint": "https://evil.example/x", "p256dh": point, "auth": auth}),
        json!({"t": "push_subscribe", "req": "bad2",
            "endpoint": "http://fcm.googleapis.com/x", "p256dh": point, "auth": auth}),
        json!({"t": "push_subscribe", "req": "bad3",
            "endpoint": "https://fcm.googleapis.com/x", "p256dh": "AAA", "auth": auth}),
    ] {
        let refused = ask(&mut bridge, &out, &mut rx, &frame).await;
        assert_eq!(refused["t"], "error", "got {refused}");
        assert_eq!(refused["code"], "bad_request", "got {refused}");
    }
    assert_eq!(
        stored_endpoint(&fx).as_deref(),
        Some("https://nonexistent-canopy-test-device.push.apple.com/x")
    );

    let unsubscribed = ask(
        &mut bridge,
        &out,
        &mut rx,
        &json!({"t": "push_unsubscribe", "req": "pu1"}),
    )
    .await;
    assert_eq!(unsubscribed["t"], "ok", "got {unsubscribed}");
    assert!(stored_endpoint(&fx).is_none());
}

/// The owner's `notifications_list` answers the newest page with the unread
/// count; `notifications_read` marks one, then all, and an unknown id is
/// `not_found`.
#[tokio::test]
async fn owner_notifications_list_and_read() {
    let fx = fixture();
    let db = fx.state.hub.db().clone();
    let new = crate::db::notifications::NewNotification {
        kind: "graph_completed".to_string(),
        title: "g".to_string(),
        body: "Completed".to_string(),
        graph_id: Some("graph-1".to_string()),
        session_id: None,
        file_id: None,
    };
    let first = db.insert_notification(&new).expect("insert");
    db.insert_notification(&new).expect("insert");
    let (mut bridge, out, mut rx) = push_owner_bridge(&fx);

    let listed = ask(
        &mut bridge,
        &out,
        &mut rx,
        &json!({"t": "notifications_list", "req": "nl1"}),
    )
    .await;
    assert_eq!(listed["t"], "notifications", "got {listed}");
    assert_eq!(listed["unread"], 2);
    assert_eq!(listed["more"], false);
    assert_eq!(listed["items"].as_array().expect("items").len(), 2);

    let read = ask(
        &mut bridge,
        &out,
        &mut rx,
        &json!({"t": "notifications_read", "req": "nr1", "id": first.id}),
    )
    .await;
    assert_eq!(read["t"], "ok", "got {read}");
    assert_eq!(db.unread_notification_count().expect("count"), 1);

    let all = ask(
        &mut bridge,
        &out,
        &mut rx,
        &json!({"t": "notifications_read", "req": "nr2", "all": true}),
    )
    .await;
    assert_eq!(all["t"], "ok", "got {all}");
    assert_eq!(db.unread_notification_count().expect("count"), 0);

    let missing = ask(
        &mut bridge,
        &out,
        &mut rx,
        &json!({"t": "notifications_read", "req": "nr3", "id": 987_654}),
    )
    .await;
    assert_eq!(missing["t"], "error", "got {missing}");
    assert_eq!(missing["code"], ERR_NOT_FOUND);
}
