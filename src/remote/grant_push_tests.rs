//! A guest's grant changes while it stays connected: the bridge swaps its
//! scope and tells the guest what moved, and the reaper's recheck pushes a
//! changed grant to the live peer (or closes it when nothing is left)
//! within one pass. Each test breaks if the swap, the announcement, the
//! push or the close is skipped.

use std::sync::Arc;

use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::tests::{grant_hub, recv_frame, test_db};
use super::Grant;
use crate::remote::bridge::RemoteBridge;
use crate::remote::connection::{Control, DevicePeers, GuestMeta};
use crate::remote::panel;
use crate::remote::reaper::tests::{scratch, test_identity};
use crate::remote::reaper::{drain_trust_rechecks, recheck, Recheck};
use crate::remote::relay::ConnectionRegistry;
use crate::sessions::outbound;
use crate::sessions::protocol::{attach_frame, input_frame};

const GUEST: &str = "guest";
const OWNER: &str = "octocat";
const VIEW_ONLY: &str = "this session is view-only for you";

fn sessions(pairs: &[(&str, bool)]) -> Grant {
    Grant::Sessions(
        pairs
            .iter()
            .map(|(name, write)| (name.to_string(), *write))
            .collect(),
    )
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(ToString::to_string).collect()
}

/// Every frame queued on the channel right now, parsed.
fn frames(out_rx: &mut outbound::ConnRx) -> Vec<Value> {
    let mut parsed = Vec::new();
    while let Ok(frame) = out_rx.try_recv() {
        parsed.push(serde_json::from_str(&frame).expect("frames are JSON"));
    }
    parsed
}

/// Whether `frame` is an `error` whose message names `text`.
fn is_refusal(frame: &Value, text: &str) -> bool {
    frame["t"] == "error" && frame["message"].as_str().is_some_and(|m| m.contains(text))
}

fn last_catalog(parsed: &[Value]) -> Value {
    parsed
        .iter()
        .rev()
        .find(|frame| frame["t"] == "catalog")
        .cloned()
        .expect("a catalog frame")
}

/// Register a live guest peer of [`GUEST`]; its inbox holds the control
/// messages the reaper pushes to it.
fn live_guest(
    peers: &DevicePeers,
    key: &str,
    grant: Grant,
    upload: bool,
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
                login: GUEST.to_string(),
                grant,
                upload,
            },
        ),
        "a fresh guest peer registers"
    );
    (token, inbox)
}

#[tokio::test]
async fn widening_announces_the_new_session_without_a_reconnect() {
    let hub = grant_hub();
    let beta = hub.beta.id.clone();
    let (out_tx, mut out_rx) = outbound::channel();
    let mut bridge =
        RemoteBridge::with_grant(Arc::clone(&hub.state), sessions(&[("alpha", true)]), false);

    bridge.replace_grant(sessions(&[("alpha", true), ("beta", true)]), false, &out_tx);
    let sent = frames(&mut out_rx);
    let added: Vec<&Value> = sent
        .iter()
        .filter(|frame| frame["t"] == "session_added")
        .collect();
    assert_eq!(added.len(), 1, "only the newly granted session: {sent:?}");
    assert_eq!(added[0]["item"]["id"], json!(beta.clone()));

    // The same bridge serves the new session: no reconnect happened.
    bridge.handle_text(&attach_frame(&beta), &out_tx).await;
    let attached = recv_frame(&mut out_rx).await;
    assert_ne!(attached["t"], "error", "attach answers: {attached}");
    bridge.abort();
}

#[tokio::test]
async fn narrowing_removes_the_session_and_refuses_it_from_then_on() {
    let hub = grant_hub();
    let beta = hub.beta.id.clone();
    let (out_tx, mut out_rx) = outbound::channel();
    let mut bridge = RemoteBridge::with_grant(
        Arc::clone(&hub.state),
        sessions(&[("alpha", true), ("beta", true)]),
        false,
    );
    bridge.handle_text(&attach_frame(&beta), &out_tx).await;

    bridge.replace_grant(sessions(&[("alpha", true)]), false, &out_tx);
    let sent = frames(&mut out_rx);
    assert!(
        sent.iter()
            .any(|frame| frame["t"] == "session_removed" && frame["id"] == json!(beta.clone())),
        "the removed session is announced: {sent:?}"
    );

    bridge.handle_text(&input_frame(&beta, b"x"), &out_tx).await;
    bridge.handle_text(&attach_frame(&beta), &out_tx).await;
    let answered = frames(&mut out_rx);
    let not_found = answered
        .iter()
        .filter(|frame| frame["t"] == "error" && frame["code"] == "not_found")
        .count();
    assert_eq!(
        not_found, 2,
        "input and attach both answer not_found: {answered:?}"
    );
    bridge.abort();
}

#[tokio::test]
async fn removing_write_from_one_session_refuses_it_and_keeps_the_other() {
    let hub = grant_hub();
    let (alpha, beta) = (hub.alpha.id.clone(), hub.beta.id.clone());
    let (out_tx, mut out_rx) = outbound::channel();
    let mut bridge = RemoteBridge::with_grant(
        Arc::clone(&hub.state),
        sessions(&[("alpha", true), ("beta", true)]),
        false,
    );

    bridge.replace_grant(
        sessions(&[("alpha", false), ("beta", true)]),
        false,
        &out_tx,
    );
    let catalog = last_catalog(&frames(&mut out_rx));
    assert_eq!(
        catalog["write_sessions"],
        json!([beta.clone()]),
        "{catalog}"
    );
    assert!(catalog.get("write").is_none(), "{catalog}");

    bridge
        .handle_text(&input_frame(&alpha, b"x"), &out_tx)
        .await;
    bridge.handle_text(&input_frame(&beta, b"x"), &out_tx).await;
    let answered = frames(&mut out_rx);
    let refused = answered
        .iter()
        .filter(|frame| is_refusal(frame, VIEW_ONLY))
        .count();
    assert_eq!(
        refused, 1,
        "only the view-only session refuses: {answered:?}"
    );
    bridge.abort();
}

#[tokio::test]
async fn granting_write_to_a_view_only_session_lets_the_next_input_through() {
    let hub = grant_hub();
    let alpha = hub.alpha.id.clone();
    let (out_tx, mut out_rx) = outbound::channel();
    let mut bridge =
        RemoteBridge::with_grant(Arc::clone(&hub.state), sessions(&[("alpha", false)]), false);

    bridge
        .handle_text(&input_frame(&alpha, b"x"), &out_tx)
        .await;
    let refused = frames(&mut out_rx);
    assert!(refused.iter().any(|frame| is_refusal(frame, VIEW_ONLY)));

    bridge.replace_grant(sessions(&[("alpha", true)]), false, &out_tx);
    let catalog = last_catalog(&frames(&mut out_rx));
    assert!(
        catalog.get("write").is_none() && catalog.get("write_sessions").is_none(),
        "every granted session writes: {catalog}"
    );

    bridge
        .handle_text(&input_frame(&alpha, b"x"), &out_tx)
        .await;
    let answered = frames(&mut out_rx);
    assert!(
        answered.iter().all(|frame| !is_refusal(frame, VIEW_ONLY)),
        "the granted write is not refused: {answered:?}"
    );
    bridge.abort();
}

#[tokio::test]
async fn catalog_says_write_false_when_no_granted_session_writes() {
    let hub = grant_hub();
    let (out_tx, mut out_rx) = outbound::channel();
    let mut bridge =
        RemoteBridge::with_grant(Arc::clone(&hub.state), sessions(&[("alpha", false)]), false);

    bridge.replace_grant(sessions(&[("alpha", false)]), false, &out_tx);
    let catalog = last_catalog(&frames(&mut out_rx));
    assert_eq!(catalog["write"], json!(false), "{catalog}");
    assert!(catalog.get("write_sessions").is_none(), "{catalog}");
    bridge.abort();
}

#[test]
fn recheck_keeps_pushes_or_closes_by_the_rule() {
    let (_dir, db) = test_db();
    panel::trust_add(&db, GUEST, false, &names(&["alpha"]), false, None).expect("grant");
    let meta = |grant: Grant, upload: bool| GuestMeta {
        login: GUEST.to_string(),
        grant,
        upload,
    };
    let stored = sessions(&[("alpha", false)]);
    assert_eq!(
        recheck(&db, OWNER, &meta(stored.clone(), false)),
        Recheck::Keep
    );

    panel::trust_set_permission(&db, GUEST, Some("alpha"), true).expect("write");
    assert_eq!(
        recheck(&db, OWNER, &meta(stored.clone(), false)),
        Recheck::Update(sessions(&[("alpha", true)]), false),
        "a write permission change is pushed, not closed"
    );

    panel::trust_add(&db, GUEST, true, &[], false, None).expect("all sessions");
    assert_eq!(
        recheck(&db, OWNER, &meta(stored.clone(), false)),
        Recheck::Update(Grant::All { write: false }, false),
        "a widened grant is pushed"
    );

    panel::trust_add(&db, GUEST, false, &[], false, None).expect("nothing left");
    assert_eq!(
        recheck(&db, OWNER, &meta(stored.clone(), false)),
        Recheck::Close,
        "a session set that resolves to nothing closes"
    );

    panel::trust_add(&db, GUEST, false, &names(&["alpha"]), true, None).expect("upload");
    assert_eq!(
        recheck(&db, OWNER, &meta(stored.clone(), true)),
        Recheck::Keep
    );
    panel::trust_add(&db, GUEST, false, &names(&["alpha"]), false, None).expect("withdrawn");
    assert_eq!(
        recheck(&db, OWNER, &meta(stored.clone(), true)),
        Recheck::Close,
        "a withdrawn upload closes"
    );

    db.remove_trust(GUEST).expect("row gone");
    assert_eq!(
        recheck(&db, OWNER, &meta(stored, false)),
        Recheck::Close,
        "a login with no trust row closes"
    );
}

#[test]
fn narrowing_and_widening_a_live_guest_push_the_grant_without_closing() {
    let (dir, db) = scratch();
    test_identity(&dir);
    panel::trust_add(&db, GUEST, true, &[], false, None).expect("full grant");
    let peers = DevicePeers::default();
    let connections = ConnectionRegistry::default();
    let (token, mut inbox) = live_guest(&peers, "guest-703", Grant::All { write: false }, false);

    panel::trust_add(&db, GUEST, false, &names(&["alpha"]), false, None).expect("narrowed");
    assert_eq!(
        drain_trust_rechecks(dir.path(), &db, &peers, &connections),
        0
    );
    assert!(!token.is_cancelled(), "a narrowed grant keeps the channel");
    match inbox.try_recv() {
        Ok(Control::Grant { grant, upload }) => {
            assert_eq!(grant, sessions(&[("alpha", false)]));
            assert!(!upload);
        }
        other => panic!("expected the narrowed grant, got {other:?}"),
    }

    panel::trust_add(&db, GUEST, true, &[], false, None).expect("widened");
    assert_eq!(
        drain_trust_rechecks(dir.path(), &db, &peers, &connections),
        0
    );
    assert!(!token.is_cancelled(), "a widened grant keeps the channel");
    match inbox.try_recv() {
        Ok(Control::Grant { grant, .. }) => assert_eq!(grant, Grant::All { write: false }),
        other => panic!("expected the widened grant, got {other:?}"),
    }
}

#[test]
fn trust_set_permission_reaches_a_live_guest_after_one_pass() {
    let (dir, db) = scratch();
    test_identity(&dir);
    panel::trust_add(&db, GUEST, false, &names(&["alpha", "beta"]), false, None).expect("grant");
    let peers = DevicePeers::default();
    let connections = ConnectionRegistry::default();
    let (token, mut inbox) = live_guest(
        &peers,
        "guest-701",
        sessions(&[("alpha", false), ("beta", false)]),
        false,
    );

    panel::trust_set_permission(&db, GUEST, Some("alpha"), true).expect("write");
    assert!(inbox.try_recv().is_err(), "nothing moves before the pass");
    assert_eq!(
        drain_trust_rechecks(dir.path(), &db, &peers, &connections),
        0
    );
    assert!(!token.is_cancelled(), "the channel stays open");
    match inbox.try_recv() {
        Ok(Control::Grant { grant, upload }) => {
            assert!(grant.can_write("alpha"), "alpha is writable now");
            assert!(
                !grant.can_write("beta"),
                "beta keeps its view-only permission"
            );
            assert!(!upload);
        }
        other => panic!("expected the new permission, got {other:?}"),
    }
    let stored = peers.guest_snapshot();
    assert_eq!(
        stored[0].1.grant,
        sessions(&[("alpha", true), ("beta", false)]),
        "the snapshot moves on, so the next recheck compares against it"
    );
    assert_eq!(
        drain_trust_rechecks(dir.path(), &db, &peers, &connections),
        0
    );
    assert!(
        inbox.try_recv().is_err(),
        "an unchanged grant is not pushed twice"
    );
    assert!(!peers.push_guest_grant("guest-unknown", Grant::All { write: true }, false));
}

#[test]
fn removing_the_last_session_closes_the_guest_with_a_revoked_farewell() {
    let (dir, db) = scratch();
    test_identity(&dir);
    panel::trust_add(&db, GUEST, false, &names(&["alpha"]), false, None).expect("grant");
    let peers = DevicePeers::default();
    let connections = ConnectionRegistry::default();
    let (token, _inbox) = live_guest(&peers, "guest-702", sessions(&[("alpha", false)]), false);

    panel::trust_add(&db, GUEST, false, &[], false, None).expect("no session left");
    assert_eq!(
        drain_trust_rechecks(dir.path(), &db, &peers, &connections),
        1
    );
    assert!(token.is_cancelled(), "the guest's channel closes");
    assert!(
        peers.take_revoked("guest-702"),
        "the guest hears the farewell first"
    );
}
