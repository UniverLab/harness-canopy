//! The per-session write permission: the migration keeps existing grants
//! writing, the grant model answers per session, the input, prompt and
//! quick-prompt handlers refuse a view-only session, a view-only guest
//! still lists and attaches, and the management API stores and changes
//! the permissions.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{json, Value};

use super::tests::{grant_hub, recv_frame, session_names, test_db, GrantHub};
use super::{Grant, GrantScope};
use crate::daemon::params::RemoteTrustAddParams;
use crate::db::Database;
use crate::remote::bridge::RemoteBridge;
use crate::remote::panel::{self, WriteSpec};
use crate::sessions::protocol::{
    attach_frame, input_frame, list_frame, prompt_frame, shelf_get_frame,
};

const GUEST: &str = "guest";
const VIEW_ONLY: &str = "this session is view-only for you";

/// Alpha view-only, beta writable.
fn mixed_grant() -> Grant {
    Grant::Sessions(HashMap::from([
        ("alpha".to_string(), false),
        ("beta".to_string(), true),
    ]))
}

/// Every frame queued on the channel right now, as text.
fn drain(out_rx: &mut crate::sessions::outbound::ConnRx) -> Vec<String> {
    let mut frames = Vec::new();
    while let Ok(frame) = out_rx.try_recv() {
        frames.push(frame);
    }
    frames
}

#[test]
fn migration_keeps_existing_grants_writing_and_new_ones_view_only() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("test.db");
    drop(Database::new(&path).expect("database"));
    // Rebuild the pre-migration tables: no `write` columns, one old grant.
    let raw = rusqlite::Connection::open(&path).expect("raw connection");
    raw.execute_batch(
        "ALTER TABLE remote_trust_users DROP COLUMN write;
         ALTER TABLE remote_trust_grants DROP COLUMN write;
         INSERT INTO remote_trust_users (login, all_sessions, upload) VALUES ('old', 0, 0);
         INSERT INTO remote_trust_grants (login, session_name) VALUES ('old', 'alpha');",
    )
    .expect("pre-migration rows");
    drop(raw);

    let db = Database::new(&path).expect("reopened database");
    let old = db.get_trust("old").expect("read").expect("old row");
    assert_eq!(old.session_permissions, vec![("alpha".to_string(), true)]);
    assert!(
        old.write_all,
        "an existing all-sessions grant keeps writing"
    );

    db.upsert_trust("new", true).expect("new profile");
    db.set_grants("new", &["alpha".to_string()])
        .expect("grants");
    let new = db.get_trust("new").expect("read").expect("new row");
    assert_eq!(new.session_permissions, vec![("alpha".to_string(), false)]);
    assert!(!new.write_all, "a new all-sessions grant is view-only");
}

#[test]
fn grant_can_write_answers_per_session() {
    assert!(Grant::All { write: true }.can_write("alpha"));
    assert!(!Grant::All { write: false }.can_write("alpha"));
    let mixed = mixed_grant();
    assert!(!mixed.can_write("alpha"), "a view-only session");
    assert!(mixed.can_write("beta"), "a writable session");
    assert!(!mixed.can_write("gamma"), "a session outside the grant");
    assert!(
        mixed.allows("alpha"),
        "a view-only session is still granted"
    );
}

#[test]
fn scope_can_write_answers_for_owner_all_and_named_grants() {
    let hub = grant_hub();
    let (alpha, beta, shell) = (
        hub.alpha.id.clone(),
        hub.beta.id.clone(),
        hub.shell.id.clone(),
    );
    let session_hub = &hub.state.hub;

    assert!(GrantScope::all().can_write(session_hub, &alpha));

    let mut owner = GrantScope::new(Grant::All { write: false });
    owner.set_owner(true);
    assert!(
        owner.can_write(session_hub, &alpha),
        "the owner's device writes"
    );

    let read_only_all = GrantScope::new(Grant::All { write: false });
    assert!(!read_only_all.can_write(session_hub, &beta));

    let named = GrantScope::new(mixed_grant());
    assert!(!named.can_write(session_hub, &alpha));
    assert!(named.can_write(session_hub, &beta));
    assert!(!named.can_write(session_hub, &shell), "outside the grant");
}

#[tokio::test]
async fn input_and_prompts_are_refused_on_view_only_and_written_on_writable() {
    let hub: GrantHub = grant_hub();
    let (alpha, beta) = (hub.alpha.id.clone(), hub.beta.id.clone());
    let (out_tx, mut out_rx) = crate::sessions::outbound::channel();
    let mut bridge = RemoteBridge::with_grant(Arc::clone(&hub.state), mixed_grant(), false);

    let quick = json!({"t": "quick_prompt", "req": "q1", "id": alpha, "name": "x"}).to_string();
    bridge
        .handle_text(&input_frame(&alpha, b"x"), &out_tx)
        .await;
    bridge
        .handle_text(&prompt_frame("p1", &alpha, "hi"), &out_tx)
        .await;
    bridge.handle_text(&quick, &out_tx).await;
    let refused = drain(&mut out_rx);
    assert_eq!(refused.len(), 3, "each write is answered: {refused:?}");
    assert!(refused.iter().all(|frame| frame.contains(VIEW_ONLY)));

    bridge.handle_text(&input_frame(&beta, b"x"), &out_tx).await;
    bridge
        .handle_text(&prompt_frame("p2", &beta, "hi"), &out_tx)
        .await;
    let quick_beta = json!({"t": "quick_prompt", "req": "q2", "id": beta, "name": "x"});
    bridge.handle_text(&quick_beta.to_string(), &out_tx).await;
    let accepted = drain(&mut out_rx);
    assert!(
        accepted.iter().all(|frame| !frame.contains(VIEW_ONLY)),
        "a writable session is not refused: {accepted:?}"
    );
    bridge.abort();
}

#[tokio::test]
async fn view_only_guest_still_lists_and_attaches() {
    let hub = grant_hub();
    let alpha = hub.alpha.id.clone();
    let (out_tx, mut out_rx) = crate::sessions::outbound::channel();
    let mut bridge = RemoteBridge::with_grant(Arc::clone(&hub.state), mixed_grant(), false);

    bridge.handle_text(&list_frame("r1"), &out_tx).await;
    let list = recv_frame(&mut out_rx).await;
    let mut names = session_names(&list);
    names.sort();
    assert_eq!(names, vec!["alpha".to_string(), "beta".to_string()]);

    bridge.handle_text(&attach_frame(&alpha), &out_tx).await;
    let attached = recv_frame(&mut out_rx).await;
    assert_ne!(attached["t"], "error", "attach answers without an error");
    bridge.abort();
}

#[test]
fn trust_add_stores_permissions_and_set_permission_changes_one() {
    let (_dir, db) = test_db();
    let names = ["alpha".to_string(), "beta".to_string()];
    let spec = WriteSpec {
        all: false,
        sessions: vec!["beta".to_string()],
    };
    let added = panel::trust_add(&db, GUEST, false, &names, false, Some(&spec)).expect("add");
    let expected = vec![("alpha".to_string(), false), ("beta".to_string(), true)];
    assert_eq!(added.session_permissions, expected);
    assert!(!added.write_all);

    let kept = panel::trust_add(&db, GUEST, false, &names, false, None).expect("keep");
    assert_eq!(
        kept.session_permissions, expected,
        "no spec keeps the stored permissions"
    );

    let changed = panel::trust_set_permission(&db, GUEST, Some("alpha"), true).expect("set");
    assert_eq!(
        changed.session_permissions,
        vec![("alpha".to_string(), true), ("beta".to_string(), true)]
    );
    assert!(panel::trust_set_permission(&db, GUEST, Some("gamma"), true).is_err());

    let all = panel::trust_set_permission(&db, GUEST, None, true).expect("all sessions");
    assert!(all.write_all);

    let fresh = panel::trust_add(&db, "fresh", false, &names[..1], false, None).expect("fresh");
    assert_eq!(
        fresh.session_permissions,
        vec![("alpha".to_string(), false)]
    );
}

#[test]
fn scope_refusal_frame_names_the_view_only_session() {
    let hub = grant_hub();
    let scope = GrantScope::new(mixed_grant());
    let (out_tx, mut out_rx) = crate::sessions::outbound::channel();
    assert!(!scope.writable(&hub.state.hub, None, &hub.alpha.id, &out_tx));
    let frame: Value = serde_json::from_str(&drain(&mut out_rx)[0]).expect("JSON");
    assert!(frame.to_string().contains(VIEW_ONLY));
    assert!(scope.writable(&hub.state.hub, None, &hub.beta.id, &out_tx));
}

/// A file that sniffs as PNG: the 8-byte magic plus a tail.
fn png_bytes() -> Vec<u8> {
    let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    bytes.extend_from_slice(b"write-grant-bytes");
    bytes
}

#[tokio::test]
async fn view_only_guest_still_downloads_from_a_granted_session() {
    let hub = grant_hub();
    let file_id = hub
        .state
        .shelf
        .insert_bytes(
            &png_bytes(),
            "alpha.png".to_string(),
            Some(&hub.alpha.id),
            None,
            "test",
        )
        .expect("shelf insert")
        .file_id;
    // A view-only grant on alpha refuses writes but serves downloads.
    let (out_tx, mut out_rx) = crate::sessions::outbound::channel();
    let mut bridge = RemoteBridge::with_grant(Arc::clone(&hub.state), mixed_grant(), false);
    bridge
        .handle_text(&shelf_get_frame("d1", &file_id), &out_tx)
        .await;
    let file = recv_frame(&mut out_rx).await;
    assert_eq!(file["t"], "file", "{file}");
    bridge.abort();
}

#[test]
fn cli_write_flags_parse_into_stored_permissions() {
    // The body the CLI posts for `--write-session beta`: the params carry
    // the write grant, and the panel stores exactly it.
    let params: RemoteTrustAddParams = serde_json::from_value(json!({
        "login": "octocat",
        "all_sessions": false,
        "sessions": ["alpha", "beta"],
        "upload": false,
        "write": false,
        "write_sessions": ["beta"],
    }))
    .expect("params parse");
    let writes = match (params.write, params.write_sessions) {
        (None, None) => None,
        (write, sessions) => Some(WriteSpec {
            all: write.unwrap_or(false),
            sessions: sessions.unwrap_or_default(),
        }),
    };
    let (_dir, db) = test_db();
    let stored = panel::trust_add(
        &db,
        &params.login,
        params.all_sessions,
        &params.sessions.unwrap_or_default(),
        params.upload.unwrap_or(false),
        writes.as_ref(),
    )
    .expect("store");
    assert_eq!(
        stored.session_permissions,
        vec![("alpha".to_string(), false), ("beta".to_string(), true)]
    );

    // Without either key the params stay `None`: the stored grant is kept.
    let bare: RemoteTrustAddParams = serde_json::from_value(json!({
        "login": "octocat",
        "all_sessions": false,
        "sessions": ["alpha", "beta"],
    }))
    .expect("bare params parse");
    assert!(bare.write.is_none() && bare.write_sessions.is_none());
}

#[test]
fn remote_tool_lists_no_action_that_adds_or_widens_trust() {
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
