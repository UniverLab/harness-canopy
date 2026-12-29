use super::*;
use crate::db::Database;
use crate::remote::admin_client::test_support::{spawn_fake_admin, FakeAdmin};
use crate::remote::panel::{RemoteView, TrustedView};
use crate::tui::app::daemon_fallback::set_test_port;
use crate::tui::app::hub::HubTab;
use crate::tui::app::hub_remote::remote_rows;
use crate::tui::ui::dialogs::hub_remote::trusted_line;
use crate::tui::ui::theme::Theme;
use std::sync::Arc;
use std::time::{Duration, Instant};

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

/// A guest granted named sessions, each with its write permission.
fn named(login: &str, connected: bool, perms: &[(&str, bool)]) -> TrustedView {
    TrustedView {
        login: login.to_string(),
        all_sessions: false,
        sessions: perms.iter().map(|(name, _)| name.to_string()).collect(),
        upload: false,
        write_all: false,
        session_permissions: perms
            .iter()
            .map(|(name, write)| (name.to_string(), *write))
            .collect(),
        connected,
    }
}

/// A guest granted every session with the given all-sessions permission.
fn all_grant(login: &str, connected: bool, write: bool) -> TrustedView {
    TrustedView {
        login: login.to_string(),
        all_sessions: true,
        sessions: Vec::new(),
        upload: false,
        write_all: write,
        session_permissions: Vec::new(),
        connected,
    }
}

/// The Remote tab open on `profiles`, the cursor on the first trusted row.
fn open_guest_app(profiles: Vec<TrustedView>) -> App {
    let mut app = test_app();
    app.open_hub();
    app.set_hub_tab(HubTab::Remote);
    app.hub.remote.view = RemoteView {
        trusted: profiles,
        ..RemoteView::default()
    };
    app.hub.remote.row_idx = remote_rows(&app.hub.remote.view)
        .iter()
        .position(|row| *row == RemoteRow::Trusted(0))
        .expect("a trusted row");
    app
}

/// The text of one trusted row, unselected, as the tab draws it.
fn row_text(profile: &TrustedView) -> String {
    trusted_line(profile, &Theme::classic(), false, 120)
        .spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

#[test]
fn row_text_shows_connection_and_grant() {
    let named_row = row_text(&named("guest", true, &[("alpha", false), ("beta", true)]));
    assert!(
        named_row.contains("guest  connected  alpha:v, beta:w"),
        "{named_row}"
    );
    let offline = row_text(&named("guest", false, &[("alpha", true)]));
    assert!(offline.contains("guest  offline  alpha:w"), "{offline}");
    let all_write = row_text(&all_grant("guest", true, true));
    assert!(
        all_write.contains("connected  all sessions (write)"),
        "{all_write}"
    );
    let all_view = row_text(&all_grant("guest", false, false));
    assert!(
        all_view.contains("offline  all sessions (view)"),
        "{all_view}"
    );
    let none = row_text(&named("guest", false, &[]));
    assert!(none.contains("offline  no sessions"), "{none}");
}

#[test]
fn all_sessions_grant_lists_one_entry_and_named_grants_list_each_session() {
    let all = all_grant("guest", true, true);
    let view = RemoteView {
        trusted: vec![all],
        ..RemoteView::default()
    };
    assert_eq!(entries(&view, "guest"), vec![(None, true)]);

    let named_view = RemoteView {
        trusted: vec![named("guest", true, &[("alpha", false), ("beta", true)])],
        ..RemoteView::default()
    };
    assert_eq!(
        entries(&named_view, "guest"),
        vec![
            (Some("alpha".to_string()), false),
            (Some("beta".to_string()), true)
        ]
    );
    assert!(entries(&named_view, "stranger").is_empty());
}

#[test]
fn p_opens_the_list_with_the_grants() {
    let mut app = open_guest_app(vec![named(
        "guest",
        true,
        &[("alpha", false), ("beta", true)],
    )]);
    app.hub_remote_key(KeyCode::Char('p'));
    assert_eq!(
        app.hub.remote.permissions,
        Some(PermissionList {
            login: "guest".to_string(),
            cursor: 0,
        })
    );
    assert_eq!(
        entries(&app.hub.remote.view, "guest"),
        vec![
            (Some("alpha".to_string()), false),
            (Some("beta".to_string()), true)
        ]
    );
}

#[test]
fn p_on_a_github_row_is_a_no_op() {
    let mut app = open_guest_app(vec![named("guest", true, &[("alpha", false)])]);
    app.hub.remote.row_idx = 0; // GitHub.
    app.hub_remote_key(KeyCode::Char('p'));
    assert_eq!(app.hub.remote.permissions, None);
}

#[test]
fn esc_closes_the_list() {
    let mut app = open_guest_app(vec![named("guest", true, &[("alpha", false)])]);
    app.hub_remote_key(KeyCode::Char('p'));
    assert!(app.hub.remote.permissions.is_some());
    app.hub_remote_key(KeyCode::Esc);
    assert_eq!(app.hub.remote.permissions, None);
}

#[test]
fn up_and_down_move_and_clamp_to_the_entries() {
    let mut app = open_guest_app(vec![named(
        "guest",
        true,
        &[("alpha", false), ("beta", true)],
    )]);
    app.hub_remote_key(KeyCode::Char('p'));
    let cursor = |app: &App| app.hub.remote.permissions.as_ref().expect("open").cursor;
    app.hub_remote_key(KeyCode::Down);
    assert_eq!(cursor(&app), 1);
    app.hub_remote_key(KeyCode::Down);
    assert_eq!(cursor(&app), 1, "Down stops at the last entry");
    app.hub_remote_key(KeyCode::Up);
    assert_eq!(cursor(&app), 0);
    app.hub_remote_key(KeyCode::Up);
    assert_eq!(cursor(&app), 0, "Up stops at the first entry");
}

#[test]
fn space_sends_the_opposite_permission_of_the_named_session() {
    let fake = spawn_fake_admin(200, r#"{"login":"guest"}"#);
    set_test_port(fake.port.parse().expect("port"));
    let mut app = open_guest_app(vec![named(
        "guest",
        true,
        &[("alpha", false), ("beta", true)],
    )]);
    app.hub_remote_key(KeyCode::Char('p'));
    app.hub_remote_key(KeyCode::Down); // beta, which writes.
    app.hub_remote_key(KeyCode::Char(' '));
    assert!(app.hub.remote.write_rx.is_some(), "Space spawns the call");
    finish_write(&mut app);

    let body = admin_body(&fake);
    assert_eq!(body["action"], "trust_set_permission");
    assert_eq!(body["login"], "guest");
    assert_eq!(body["session"], "beta");
    assert_eq!(body["write"], false, "beta writes, so Space asks for view");
    assert_eq!(body["confirm"], true);
    let message = app.hub.remote.message.as_ref().expect("a message");
    assert!(!message.is_error, "{}", message.text);
    assert!(message.text.contains("beta now view"), "{}", message.text);
}

#[test]
fn space_on_the_all_sessions_entry_omits_the_session_key() {
    let fake = spawn_fake_admin(200, r#"{"login":"guest"}"#);
    set_test_port(fake.port.parse().expect("port"));
    let mut app = open_guest_app(vec![all_grant("guest", true, false)]);
    app.hub_remote_key(KeyCode::Char('p'));
    app.hub_remote_key(KeyCode::Char(' '));
    finish_write(&mut app);

    let body = admin_body(&fake);
    assert_eq!(body["write"], true, "view-only all sessions asks for write");
    assert!(body.get("session").is_none(), "no session key: {body}");
}

#[test]
fn permission_body_names_only_a_named_session() {
    let all = permission_body("guest", None, true);
    assert_eq!(all["action"], "trust_set_permission");
    assert!(all.get("session").is_none(), "{all}");
    let named = permission_body("guest", Some("beta"), false);
    assert_eq!(named["session"], "beta");
    assert_eq!(named["write"], false);
}

#[test]
fn refused_toggle_keeps_the_stored_mark_and_shows_the_message() {
    let fake = spawn_fake_admin(422, r#"{"error":"guest has no grant for session 'alpha'"}"#);
    set_test_port(fake.port.parse().expect("port"));
    let mut app = open_guest_app(vec![named("guest", true, &[("alpha", false)])]);
    app.hub_remote_key(KeyCode::Char('p'));
    app.hub_remote_key(KeyCode::Char(' '));
    finish_write(&mut app);

    assert_eq!(
        entries(&app.hub.remote.view, "guest"),
        vec![(Some("alpha".to_string()), false)],
        "the refused toggle leaves the stored mark"
    );
    assert!(app.hub.remote.permissions.is_some(), "the list stays open");
    let message = app.hub.remote.message.as_ref().expect("a message");
    assert!(message.is_error);
    assert!(message.text.contains("no grant"), "{}", message.text);
}
