use super::*;
use crate::db::Database;
use crate::remote::panel::{DeviceView, TrustedView};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::remote::admin_client::test_support::{spawn_fake_admin, FakeAdmin};
use crate::tui::app::daemon_fallback::set_test_port;
use crate::tui::mcp_client::test_support::{spawn_fake_daemon, FakeDaemon};

fn test_app() -> App {
    let path = crate::test_support::temp_db_path();
    let db = Arc::new(Database::new(&path).unwrap());
    let data_dir = tempfile::tempdir().unwrap();
    App::new(
        db,
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .unwrap()
}

fn device(id: &str) -> DeviceView {
    DeviceView {
        id: id.to_string(),
        label: format!("{id} laptop"),
        paired_at: "2026-09-01T09:00:00Z".to_string(),
        last_seen: None,
        live: false,
    }
}

/// Run the write the test just spawned to completion (5 s cap).
fn finish_write(app: &mut App) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.hub.remote.write_rx.is_some() {
        app.poll_remote_write();
        assert!(Instant::now() < deadline, "the remote write never finished");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The one admin request the fake received, as its JSON body.
fn admin_body(fake: &FakeAdmin) -> serde_json::Value {
    let recorded = fake.recorded();
    assert_eq!(recorded.len(), 1, "one admin request");
    serde_json::from_str(&recorded[0].body).expect("admin body is JSON")
}

/// The one MCP tool call the fake received: its tool name and arguments.
fn mcp_call(fake: &FakeDaemon) -> (String, serde_json::Value) {
    let calls = fake.recorded_calls();
    assert_eq!(calls.len(), 1, "one tool call");
    let name = calls[0]["name"].as_str().expect("tool name").to_string();
    (name, calls[0]["arguments"].clone())
}

#[test]
fn parse_remote_view_round_trips_and_refuses_garbage() {
    let view = RemoteView {
        signed_in: true,
        login: Some("octocat".to_string()),
        enabled: true,
        relay: "connected".to_string(),
        live_devices: vec!["bfcba2b742a807bb".to_string()],
        devices: vec![device("bfcba2b742a807bb")],
        ..RemoteView::default()
    };
    let text = serde_json::to_string(&view).expect("serialize");

    let parsed = parse_remote_view(&text).expect("parse");
    assert!(parsed.signed_in);
    assert_eq!(parsed.login.as_deref(), Some("octocat"));
    assert!(parsed.enabled);
    assert_eq!(parsed.relay, "connected");
    assert_eq!(parsed.live_devices, vec!["bfcba2b742a807bb".to_string()]);
    assert_eq!(parsed.devices.len(), 1);

    assert!(
        parse_remote_view("not json").is_err(),
        "garbage must not parse"
    );
    assert!(
        parse_pair_view("not json").is_err(),
        "garbage must not parse as a pair either"
    );
}

#[test]
fn remote_rows_are_the_four_fixed_rows_then_one_per_device() {
    let mut view = RemoteView::default();
    assert_eq!(
        remote_rows(&view),
        vec![
            RemoteRow::GitHub,
            RemoteRow::Control,
            RemoteRow::Relay,
            RemoteRow::Pair,
        ]
    );
    view.devices = vec![device("a"), device("b")];
    assert_eq!(
        remote_rows(&view),
        vec![
            RemoteRow::GitHub,
            RemoteRow::Control,
            RemoteRow::Relay,
            RemoteRow::Pair,
            RemoteRow::Device(0),
            RemoteRow::Device(1),
        ]
    );
}

#[test]
fn enter_on_control_while_signed_out_says_so_and_writes_nothing() {
    let mut app = test_app();
    app.open_hub();
    app.set_hub_tab(HubTab::Remote);
    assert!(!app.hub.remote.view.signed_in);
    app.hub.remote.row_idx = 1; // Control.

    app.hub_remote_key(KeyCode::Enter);

    let message = app.hub.remote.message.as_ref().expect("a message");
    assert!(message.is_error);
    assert!(message.text.contains("Sign in"), "{}", message.text);
    assert!(
        app.hub.remote.write_rx.is_none(),
        "disabled means no write is spawned"
    );
}

#[test]
fn enter_on_control_while_signed_in_spawns_the_write() {
    let fake = spawn_fake_admin(200, r#"{"enabled":true}"#);
    set_test_port(fake.port.parse().expect("port"));
    let mut app = test_app();
    app.open_hub();
    app.set_hub_tab(HubTab::Remote);
    app.hub.remote.view.signed_in = true;
    app.hub.remote.view.login = Some("octocat".to_string());
    app.hub.remote.view.enabled = false;
    app.hub.remote.row_idx = 1; // Control.

    app.hub_remote_key(KeyCode::Enter);

    assert!(
        app.hub.remote.write_rx.is_some(),
        "signed in means the toggle write is spawned"
    );
    finish_write(&mut app);
    let body = admin_body(&fake);
    assert_eq!(body["action"], "set_enabled");
    assert_eq!(body["enabled"], true);
    assert_eq!(body["confirm"], true);
}

#[test]
fn revoke_arms_only_on_device_rows_and_cancel_stands_down() {
    let mut app = test_app();
    app.hub.remote.view.devices = vec![device("bfcba2b742a807bb")];

    app.hub.remote.row_idx = 0; // GitHub.
    app.hub_remote_key(KeyCode::Char('r'));
    assert_eq!(app.hub.remote.revoke_confirm, None);

    app.hub.remote.row_idx = 4; // Device(0).
    app.hub_remote_key(KeyCode::Char('r'));
    assert_eq!(
        app.hub.remote.revoke_confirm.as_deref(),
        Some("bfcba2b742a807bb")
    );

    app.cancel_remote_revoke();
    assert_eq!(app.hub.remote.revoke_confirm, None);
}

fn trusted(login: &str) -> TrustedView {
    TrustedView {
        write_all: false,
        session_permissions: Vec::new(),
        login: login.to_string(),
        all_sessions: false,
        sessions: vec!["alpha".to_string()],
        upload: false,
        connected: false,
    }
}

#[test]
fn trusted_rows_follow_devices_and_r_arms_only_on_trusted_rows() {
    let mut app = test_app();
    app.hub.remote.view.devices = vec![device("bfcba2b742a807bb")];
    app.hub.remote.view.trusted = vec![trusted("guest")];
    assert_eq!(remote_rows(&app.hub.remote.view)[5], RemoteRow::Trusted(0));

    app.hub.remote.row_idx = 0; // GitHub.
    app.hub_remote_key(KeyCode::Char('r'));
    assert_eq!(app.hub.remote.trust_remove_confirm, None);

    app.hub.remote.row_idx = 4; // Device(0).
    app.hub_remote_key(KeyCode::Char('r'));
    assert_eq!(app.hub.remote.trust_remove_confirm, None);
    assert!(app.hub.remote.revoke_confirm.is_some());

    app.hub.remote.row_idx = 5; // Trusted(0).
    app.hub_remote_key(KeyCode::Char('r'));
    assert_eq!(
        app.hub.remote.trust_remove_confirm.as_deref(),
        Some("guest")
    );
    assert_eq!(
        app.hub.remote.revoke_confirm, None,
        "arming one confirm stands the other down"
    );

    app.cancel_trust_remove();
    assert_eq!(app.hub.remote.trust_remove_confirm, None);
}

#[test]
fn trust_form_types_toggles_and_submits_through_the_write() {
    let fake = spawn_fake_admin(200, r#"{"login":"guest"}"#);
    set_test_port(fake.port.parse().expect("port"));
    let mut app = test_app();
    app.hub_remote_key(KeyCode::Char('t'));
    assert!(app.hub.remote.trust.open);

    for c in "guest".chars() {
        app.hub_remote_key(KeyCode::Char(c));
    }
    app.hub_remote_key(KeyCode::Tab);
    for c in "alpha, beta".chars() {
        app.hub_remote_key(KeyCode::Char(c));
    }
    app.hub_remote_key(KeyCode::Tab);
    app.hub_remote_key(KeyCode::Char('a'));
    assert!(app.hub.remote.trust.all);
    app.hub_remote_key(KeyCode::Char('a'));
    assert!(!app.hub.remote.trust.all);

    app.hub_remote_key(KeyCode::Enter);
    assert!(!app.hub.remote.trust.open, "submit closes the form");
    assert!(
        app.hub.remote.write_rx.is_some(),
        "submit saves through the daemon"
    );
    finish_write(&mut app);
    let body = admin_body(&fake);
    assert_eq!(body["action"], "trust_add");
    assert_eq!(body["login"], "guest");
    assert_eq!(body["sessions"], serde_json::json!(["alpha", "beta"]));
    assert_eq!(body["all_sessions"], false);
    assert_eq!(body["upload"], false);
    assert_eq!(body["confirm"], true);
    assert!(
        body.get("write").is_none() && body.get("write_sessions").is_none(),
        "no write flag means the stored permissions stay: {body}"
    );

    // A write flag travels with the trust_add: the toggle and one session.
    let fake = spawn_fake_admin(200, r#"{"login":"writer"}"#);
    set_test_port(fake.port.parse().expect("port"));
    let mut app = test_app();
    app.hub_remote_key(KeyCode::Char('t'));
    for c in "writer".chars() {
        app.hub_remote_key(KeyCode::Char(c));
    }
    app.hub_remote_key(KeyCode::Tab);
    for c in "alpha, beta".chars() {
        app.hub_remote_key(KeyCode::Char(c));
    }
    app.hub_remote_key(KeyCode::Tab); // All.
    app.hub_remote_key(KeyCode::Tab); // Upload.
    app.hub_remote_key(KeyCode::Tab); // Write.
    app.hub_remote_key(KeyCode::Char('w'));
    assert!(app.hub.remote.trust.write);
    app.hub_remote_key(KeyCode::Tab); // Write sessions.
    for c in "beta".chars() {
        app.hub_remote_key(KeyCode::Char(c));
    }
    app.hub_remote_key(KeyCode::Enter);
    finish_write(&mut app);
    let body = admin_body(&fake);
    assert_eq!(body["login"], "writer");
    assert_eq!(body["write"], true);
    assert_eq!(body["write_sessions"], serde_json::json!(["beta"]));

    // The builder omits both keys without a WriteSpec.
    assert!(trust_add_body("guest", false, &[], false, None)
        .get("write")
        .is_none());

    // An empty login refuses to submit and keeps the form open.
    app.hub_remote_key(KeyCode::Char('t'));
    app.hub_remote_key(KeyCode::Enter);
    assert!(app.hub.remote.trust.open);
    assert!(
        app.hub.remote.message.as_ref().is_some_and(|m| m.is_error),
        "an empty login reports inline"
    );
    app.hub_remote_key(KeyCode::Esc);
    assert!(!app.hub.remote.trust.open);
}

#[test]
fn enter_on_a_trusted_row_edits_that_grant() {
    let mut app = test_app();
    app.hub.remote.view.trusted = vec![trusted("guest")];
    app.hub.remote.row_idx = 4; // Trusted(0), no devices.
    app.hub_remote_key(KeyCode::Enter);
    assert!(app.hub.remote.trust.open);
    assert_eq!(app.hub.remote.trust.login, "guest");
    assert_eq!(app.hub.remote.trust.sessions, "alpha");
}

#[test]
fn trust_results_report_inline_and_refresh_on_success() {
    let mut app = test_app();
    app.apply_remote_write(RemoteWriteResult::TrustAdd(Ok("guest".to_string())));
    let message = app.hub.remote.message.as_ref().expect("a message");
    assert!(!message.is_error);
    assert!(message.text.contains("Trusted"), "{}", message.text);
    assert!(app.hub.remote.stale, "success refreshes the status");

    app.apply_remote_write(RemoteWriteResult::TrustRemove(Err(
        "no trusted profile for 'guest'".to_string(),
    )));
    let message = app.hub.remote.message.as_ref().expect("a message");
    assert!(message.is_error, "the exact error reports inline");
}

#[test]
fn disconnect_spawns_the_write_on_device_rows_and_ignores_other_rows() {
    let fake = spawn_fake_daemon(
        serde_json::json!({ "content": [{ "type": "text", "text": "ok" }], "isError": false }),
    );
    set_test_port(fake.port.parse().expect("port"));
    let mut app = test_app();
    app.hub.remote.view.devices = vec![device("bfcba2b742a807bb")];

    app.hub.remote.row_idx = 0; // GitHub.
    app.hub_remote_key(KeyCode::Char('d'));
    assert!(
        app.hub.remote.write_rx.is_none(),
        "d off a device row writes nothing"
    );

    app.hub.remote.row_idx = 4; // Device(0).
    app.hub_remote_key(KeyCode::Char('d'));
    assert!(
        app.hub.remote.write_rx.is_some(),
        "d on a device row disconnects at once, with no confirm"
    );
    finish_write(&mut app);
    let (name, arguments) = mcp_call(&fake);
    assert_eq!(name, "remote");
    assert_eq!(
        arguments,
        serde_json::json!({ "action": "disconnect", "device_id": "bfcba2b742a807bb" })
    );
    assert_eq!(app.hub.remote.revoke_confirm, None);
}

#[test]
fn disconnect_results_report_inline_and_refresh_on_success() {
    let mut app = test_app();

    app.apply_remote_write(RemoteWriteResult::Disconnect(Ok(
        "bfcba2b742a807bb".to_string()
    )));
    let message = app.hub.remote.message.as_ref().expect("a message");
    assert!(!message.is_error);
    assert!(message.text.contains("Disconnected"), "{}", message.text);
    assert!(app.hub.remote.stale, "success refreshes the status");

    app.apply_remote_write(RemoteWriteResult::Disconnect(Err(
        "no paired device with id bfcba2b742a807bb".to_string(),
    )));
    let message = app.hub.remote.message.as_ref().expect("a message");
    assert!(message.is_error, "the exact error reports inline");
    assert!(
        message.text.contains("no paired device"),
        "{}",
        message.text
    );
}

#[test]
fn revoke_results_report_inline_and_keep_the_row_until_a_refresh() {
    let mut app = test_app();
    app.hub.remote.view.devices = vec![device("bfcba2b742a807bb")];

    app.apply_remote_write(RemoteWriteResult::Revoke(
        Ok("bfcba2b742a807bb".to_string()),
    ));
    let message = app.hub.remote.message.as_ref().expect("a message");
    assert!(!message.is_error);
    assert!(message.text.contains("Revoked"), "{}", message.text);
    assert!(app.hub.remote.stale, "success refreshes the status");
    assert_eq!(
        app.hub.remote.view.devices.len(),
        1,
        "the row leaves only when the refresh confirms it"
    );

    // A failed revoke reports the exact error inline and refreshes
    // nothing: the row stays exactly as the daemon last reported it,
    // never looking revoked.
    app.hub.remote.stale = false;
    app.apply_remote_write(RemoteWriteResult::Revoke(Err(
        "no paired device with id bfcba2b742a807bb".to_string(),
    )));
    let message = app.hub.remote.message.as_ref().expect("a message");
    assert!(message.is_error, "the exact error reports inline");
    assert!(
        message.text.contains("no paired device"),
        "{}",
        message.text
    );
    assert!(!app.hub.remote.stale, "failure refreshes nothing");
    assert_eq!(app.hub.remote.view.devices.len(), 1);
    assert_eq!(app.hub.remote.view.devices[0].id, "bfcba2b742a807bb");
}

#[test]
fn pair_overlay_opens_only_with_a_code_and_esc_hides_it() {
    let mut app = test_app();
    app.open_pair_overlay();
    assert!(!app.hub.remote.pair_open, "no code, no overlay");

    app.hub.remote.pair = Some(PairView {
        code: "7K3QH-M9P2X".to_string(),
        link: "https://remote.univerlab.org/pair#7K3QH-M9P2X".to_string(),
        expires_at: chrono::Utc::now().timestamp() + 600,
        qr: "qr".to_string(),
    });
    app.open_pair_overlay();
    assert!(app.hub.remote.pair_open);

    // Keys under the overlay do nothing (Esc is routed to the close).
    app.hub.remote.row_idx = 0;
    app.hub_remote_key(KeyCode::Down);
    assert_eq!(app.hub.remote.row_idx, 0);

    app.close_pair_overlay();
    assert!(!app.hub.remote.pair_open);
    assert!(app.hub.remote.pair.is_some(), "the code stays");
}

#[test]
fn pair_refusal_opens_the_overlay_with_the_fix_text() {
    let mut app = test_app();
    app.apply_remote_write(RemoteWriteResult::Pair(Err(
        "not signed in: run 'canopy remote login'".to_string(),
    )));
    assert!(
        app.hub.remote.pair_open,
        "a refusal opens the overlay, like a code does"
    );
    assert_eq!(
        app.hub.remote.pair_error.as_deref(),
        Some("not signed in: run 'canopy remote login'")
    );
    assert!(
        app.hub.remote.pair.is_none(),
        "no code arrives with a refusal"
    );
    assert!(
        app.hub.remote.message.is_none(),
        "the refusal lives in the overlay, not the message line"
    );

    app.close_pair_overlay();
    assert!(!app.hub.remote.pair_open);

    // A fresh code clears the refusal so the overlay shows the code.
    app.apply_remote_write(RemoteWriteResult::Pair(Ok(PairView {
        code: "7K3QH-M9P2X".to_string(),
        link: "https://remote.univerlab.org/pair#7K3QH-M9P2X".to_string(),
        expires_at: chrono::Utc::now().timestamp() + 600,
        qr: "qr".to_string(),
    })));
    assert!(app.hub.remote.pair_error.is_none());
    assert!(app.hub.remote.pair_open);
}

#[test]
fn first_refresh_arms_the_throttle_without_calling_the_daemon() {
    let mut app = test_app();
    app.daemon_running = true;

    app.refresh_remote_status();
    assert!(
        app.hub.remote.rows_rx.is_none(),
        "`App::new` must not call the daemon by itself"
    );
    assert!(
        app.hub.remote.last_fetch.is_some(),
        "the first pass arms the throttle"
    );

    app.remote_request_refresh();
    app.refresh_remote_status();
    assert!(
        app.hub.remote.rows_rx.is_some(),
        "an explicit request still fetches immediately"
    );
}

#[test]
fn remote_throttle_30s_idle_2s_on_tab() {
    assert_eq!(REMOTE_REFRESH_IDLE, Duration::from_secs(30));
    assert_eq!(REMOTE_REFRESH_ON_TAB, Duration::from_secs(2));

    let mut app = test_app();
    app.daemon_running = true;

    // Idle (hub closed): 10 s still throttled, 31 s fetches.
    app.hub.remote.last_fetch = Some(Instant::now() - Duration::from_secs(10));
    app.refresh_remote_status();
    assert!(
        app.hub.remote.rows_rx.is_none(),
        "10 s idle must still throttle at a 30 s cadence"
    );

    app.hub.remote.last_fetch = Some(Instant::now() - Duration::from_secs(31));
    app.refresh_remote_status();
    assert!(
        app.hub.remote.rows_rx.is_some(),
        "31 s idle must fetch at a 30 s cadence"
    );
    app.hub.remote.rows_rx = None;

    // On the Remote tab: 3 s fetches, a fresh fetch throttles.
    app.open_hub();
    app.set_hub_tab(HubTab::Remote);
    app.hub.remote.last_fetch = Some(Instant::now() - Duration::from_secs(3));
    app.refresh_remote_status();
    assert!(
        app.hub.remote.rows_rx.is_some(),
        "3 s on the tab must fetch at a 2 s cadence"
    );
    app.hub.remote.rows_rx = None;

    app.hub.remote.last_fetch = Some(Instant::now());
    app.refresh_remote_status();
    assert!(
        app.hub.remote.rows_rx.is_none(),
        "a fresh fetch on the tab must throttle"
    );
}

#[test]
fn login_poll_stores_the_code_then_ends_on_the_result() {
    let mut app = test_app();
    let (tx, rx) = mpsc::channel();
    app.hub.remote.login = LoginFlow::Waiting { code: None, rx };
    tx.send(LoginEvent::Code(DeviceCodeInfo {
        user_code: "ABCD-1234".to_string(),
        verification_uri_complete: None,
    }))
    .expect("send");
    app.poll_remote_login();
    let LoginFlow::Waiting { code, .. } = &app.hub.remote.login else {
        panic!("the flow stays waiting on a code");
    };
    assert_eq!(code.as_ref().expect("code").user_code, "ABCD-1234");

    tx.send(LoginEvent::Done(Ok("octocat".to_string())))
        .expect("send");
    app.poll_remote_login();
    assert!(matches!(app.hub.remote.login, LoginFlow::Idle));
    assert!(app.hub.remote.stale, "a login refreshes the status");
    let message = app.hub.remote.message.as_ref().expect("a message");
    assert!(!message.is_error);
    assert!(message.text.contains("octocat"), "{}", message.text);
}

/// The TTL dismissal reports whether it cleared: no message or a fresh
/// one returns false, an expired one clears and returns true so the tick
/// redraws without it.
#[test]
fn dismiss_remote_message_reports_whether_it_cleared() {
    let mut app = test_app();
    assert!(!app.dismiss_remote_message(), "no message must not clear");

    app.set_remote_message(false, "paired");
    assert!(
        !app.dismiss_remote_message(),
        "a fresh message must survive"
    );

    app.hub.remote.message_at =
        Some(std::time::Instant::now() - std::time::Duration::from_secs(30));
    assert!(
        app.dismiss_remote_message(),
        "an expired message must clear"
    );
    assert!(app.hub.remote.message.is_none());
    assert!(
        !app.dismiss_remote_message(),
        "a cleared message must not clear again"
    );
}

#[test]
fn confirm_revoke_posts_the_revoke_action_for_the_armed_device() {
    let fake = spawn_fake_admin(200, r#"{"revoked":"bfcba2b742a807bb"}"#);
    set_test_port(fake.port.parse().expect("port"));
    let mut app = test_app();
    app.hub.remote.view.devices = vec![device("bfcba2b742a807bb")];
    app.hub.remote.row_idx = 4; // Device(0).
    app.hub_remote_key(KeyCode::Char('r'));

    app.confirm_remote_revoke();
    assert!(
        app.hub.remote.write_rx.is_some(),
        "confirm spawns the revoke"
    );
    finish_write(&mut app);

    let body = admin_body(&fake);
    assert_eq!(body["action"], "revoke");
    assert_eq!(body["device_id"], "bfcba2b742a807bb");
    assert_eq!(body["confirm"], true);
}

#[test]
fn pair_request_posts_the_pair_action_and_keeps_the_code() {
    let fake = spawn_fake_admin(
        200,
        r#"{"code":"ABCDE-FGHIJ","link":"https://relay.example/pair#ABCDE-FGHIJ","expires_at":1900000000,"qr":"qr"}"#,
    );
    set_test_port(fake.port.parse().expect("port"));
    let mut app = test_app();

    app.request_pair_code();
    finish_write(&mut app);

    let body = admin_body(&fake);
    assert_eq!(body["action"], "pair");
    assert_eq!(body["confirm"], true);
    let pair = app.hub.remote.pair.as_ref().expect("the code is kept");
    assert_eq!(pair.code, "ABCDE-FGHIJ");
    assert!(app.hub.remote.pair_open, "a fresh code opens the overlay");
}

#[test]
fn confirm_trust_remove_posts_the_trust_remove_action_for_the_login() {
    let fake = spawn_fake_daemon(serde_json::json!({
        "content": [{ "type": "text", "text": "removed" }],
        "isError": false
    }));
    set_test_port(fake.port.parse().expect("port"));
    let mut app = test_app();
    app.hub.remote.view.trusted = vec![trusted("guest")];
    app.hub.remote.row_idx = 4; // Trusted(0), no devices.
    app.hub_remote_key(KeyCode::Char('r'));

    app.confirm_trust_remove();
    assert!(
        app.hub.remote.write_rx.is_some(),
        "confirm spawns the remove"
    );
    finish_write(&mut app);

    let (name, arguments) = mcp_call(&fake);
    assert_eq!(name, "remote");
    assert_eq!(
        arguments,
        serde_json::json!({ "action": "trust_remove", "login": "guest" })
    );
}
