//! `remote` `notify`: who may call, the arguments, the fallback title, and
//! what is stored and answered for zero, one or two paired devices. Tempdirs
//! only; the push endpoints are a closed local port, never the network.

use super::handler_remote_notify::{
    identity_refusal, notice_row, send_notice, session_title, validate_notice, Notice,
    GRAPH_REFUSAL, IDENTIFIED_REFUSAL,
};
use crate::daemon::params::RemoteNotifyParams;
use crate::db::push_subscriptions::PushSubscription;
use crate::db::Database;
use crate::remote::push_notify::notification_payload;

fn fixture() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::new(&dir.path().join("test.db")).expect("database");
    (dir, db)
}

fn sub(device: &str) -> PushSubscription {
    PushSubscription {
        device_id: device.to_string(),
        endpoint: "http://127.0.0.1:9/push".to_string(),
        p256dh: vec![0x04; 65],
        auth: vec![0x07; 16],
    }
}

fn params(title: &str, body: &str, kind: &str) -> RemoteNotifyParams {
    RemoteNotifyParams {
        title: title.to_string(),
        body: body.to_string(),
        kind: kind.to_string(),
    }
}

fn notice(title: &str, body: &str) -> Notice {
    validate_notice(&params(title, body, "finished")).expect("valid notice")
}

#[test]
fn a_graph_node_is_refused_even_when_it_is_a_session() {
    assert_eq!(identity_refusal(true, true, true), Some(GRAPH_REFUSAL));
    assert_eq!(
        GRAPH_REFUSAL,
        "Graph nodes cannot send notifications: graphs already notify the owner."
    );
}

#[test]
fn a_call_without_a_session_id_is_refused() {
    assert_eq!(
        identity_refusal(false, false, false),
        Some(IDENTIFIED_REFUSAL)
    );
    assert_eq!(
        IDENTIFIED_REFUSAL,
        "Notifications need an identified interactive session."
    );
}

#[test]
fn an_unknown_session_id_is_refused() {
    assert_eq!(
        identity_refusal(false, false, true),
        Some(IDENTIFIED_REFUSAL)
    );
    assert_eq!(
        identity_refusal(false, true, false),
        Some(IDENTIFIED_REFUSAL)
    );
}

#[test]
fn a_known_live_session_may_call() {
    assert_eq!(identity_refusal(false, true, true), None);
}

#[test]
fn each_of_the_three_kinds_is_accepted_and_others_are_named() {
    for kind in ["needs_you", "review_ready", "finished"] {
        assert!(validate_notice(&params("T", "B", kind)).is_ok(), "{kind}");
    }
    let err = validate_notice(&params("T", "B", "progress")).expect_err("refused");
    assert!(err.contains("`kind`"), "{err}");
}

#[test]
fn a_title_of_80_characters_passes_and_81_is_refused() {
    assert!(validate_notice(&params(&"t".repeat(80), "b", "finished")).is_ok());
    let err = validate_notice(&params(&"t".repeat(81), "b", "finished")).expect_err("81");
    assert!(err.contains("`title`") && err.contains("1 to 80"), "{err}");
}

#[test]
fn a_body_of_200_characters_passes_and_201_is_refused() {
    assert!(validate_notice(&params("t", &"b".repeat(200), "finished")).is_ok());
    let err = validate_notice(&params("t", &"b".repeat(201), "finished")).expect_err("201");
    assert!(err.contains("`body`") && err.contains("1 to 200"), "{err}");
}

#[test]
fn a_title_empty_after_sanitising_is_refused() {
    let err = validate_notice(&params("\n\t  \u{202E}", "b", "finished")).expect_err("empty");
    assert!(err.contains("`title`"), "{err}");
}

#[test]
fn control_and_bidi_characters_are_cleaned_before_the_length_check() {
    let cleaned = validate_notice(&params("a\nb\u{202E}c", "x\ty", "review_ready")).expect("ok");
    assert_eq!(cleaned.title, "a bc");
    assert_eq!(cleaned.body, "x y");
    assert_eq!(cleaned.label, "Review ready");
}

#[test]
fn a_named_session_titles_its_row_and_a_long_name_is_cut_to_80() {
    assert_eq!(
        session_title(Some("Build  box"), "abcdef0123456789"),
        "Build box"
    );
    let long = "n".repeat(120);
    assert_eq!(
        session_title(Some(&long), "abcdef0123456789")
            .chars()
            .count(),
        80
    );
}

#[test]
fn a_session_without_a_name_gets_the_fallback_title() {
    assert_eq!(session_title(None, "abcdef0123456789"), "Session abcdef01");
    assert_eq!(
        session_title(Some(" \n "), "abcdef0123456789"),
        "Session abcdef01"
    );
}

#[test]
fn zero_devices_is_a_normal_answer_and_the_row_is_stored() {
    let (dir, db) = fixture();
    let devices = send_notice(
        &db,
        dir.path(),
        "sess-1",
        Some("Build"),
        &notice("All", "green"),
    )
    .expect("stored");
    assert_eq!(devices, 0);
    let rows = db.list_notifications_page(None).expect("list").items;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, "agent_message");
    assert_eq!(rows[0].title, "Build");
    assert_eq!(rows[0].body, "Finished · All: green");
    assert_eq!(rows[0].session_id.as_deref(), Some("sess-1"));
    assert_eq!(rows[0].graph_id, None);
}

#[test]
fn a_device_with_the_switch_off_is_not_counted() {
    let (dir, db) = fixture();
    db.upsert_push_subscription(&sub("laptop")).expect("sub");
    db.upsert_push_subscription(&sub("phone")).expect("sub");
    db.set_push_kinds("laptop", &[("agent_message".to_string(), false)])
        .expect("off");
    let devices =
        send_notice(&db, dir.path(), "sess-2", None, &notice("Ask", "pick one")).expect("stored");
    assert_eq!(devices, 1);
    assert_eq!(
        db.list_notifications_page(None).expect("list").items.len(),
        1
    );
}

#[test]
fn the_longest_composed_body_is_stored_whole() {
    let (dir, db) = fixture();
    let body = "b".repeat(200);
    send_notice(
        &db,
        dir.path(),
        "sess-3",
        Some(&"t".repeat(80)),
        &notice(&"t".repeat(80), &body),
    )
    .expect("stored");
    let row = &db.list_notifications_page(None).expect("list").items[0];
    assert!(row.body.ends_with(&format!(": {body}")), "whole body kept");
    assert!(row.body.chars().count() <= 300);
}

#[test]
fn the_push_payload_carries_the_session_id() {
    let row = notice_row("sess-4", Some("Build"), &notice("T", "B"));
    let payload: serde_json::Value =
        serde_json::from_str(&notification_payload(&row, None)).expect("json");
    assert_eq!(payload["kind"], "agent_message");
    assert_eq!(payload["session_id"], "sess-4");
}
