use super::*;
use crate::application::ports::StateRepository as _;
use crate::remote::auth::{self, GitHubIdentity};
use crate::remote::devices::{device_id, RemoteDevices};
use crate::remote::hostkey::HostKey;

fn test_db(dir: &tempfile::TempDir) -> Database {
    Database::new(&dir.path().join("test.db")).expect("database")
}

fn signed_in_identity() -> GitHubIdentity {
    GitHubIdentity {
        token: "[REDACTED]".to_string(),
        login: "octocat".to_string(),
        id: 1,
    }
}

#[test]
fn status_view_signed_out_reports_identity_and_switch_state() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db(&dir);
    let live = RemoteLive::new();

    let view = status_view(dir.path(), &db, &live).expect("status");
    assert!(!view.signed_in);
    assert_eq!(view.login, None);
    assert!(!view.enabled, "remote is off by default");
    assert_eq!(view.relay_url, "https://remote.univerlab.org");
    assert_eq!(view.relay, "off");
    assert!(view.live_devices.is_empty());
    assert!(view.devices.is_empty());

    auth::save_identity(dir.path(), &signed_in_identity()).expect("identity");
    set_enabled(dir.path(), true).expect("on");
    let view = status_view(dir.path(), &db, &live).expect("status");
    assert!(view.signed_in);
    assert_eq!(view.login.as_deref(), Some("octocat"));
    assert!(view.enabled);
}

#[test]
fn status_view_spells_each_relay_phase() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db(&dir);
    let live = RemoteLive::new();
    for (phase, text) in [
        (RelayPhase::Off, "off"),
        (RelayPhase::Connecting, "connecting"),
        (RelayPhase::Connected, "connected"),
        (RelayPhase::TokenRejected, "token rejected: sign in again"),
        (
            RelayPhase::RelayRejected,
            "relay rejected: see remote status",
        ),
    ] {
        live.set_phase(phase);
        let view = status_view(dir.path(), &db, &live).expect("status");
        assert_eq!(view.relay, text, "phase {phase:?}");
        assert_eq!(relay_text(phase), text);
    }
}

#[test]
fn status_view_marks_live_devices() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db(&dir);
    let devices = RemoteDevices::new(db.clone());
    let live = RemoteLive::new();

    let spki = HostKey::from_scalar_bytes(&[0x22; 32])
        .expect("device")
        .spki_der()
        .to_vec();
    let id = device_id(&spki);
    devices
        .pair(spki, "laptop", "octocat", "2026-01-01T00:00:00Z")
        .expect("pair");
    let (control, _) = tokio::sync::mpsc::unbounded_channel();
    assert!(live.peers().register(
        &id,
        "d:1",
        std::sync::Arc::new(tokio_util::sync::CancellationToken::new()),
        control
    ));

    let view = status_view(dir.path(), &db, &live).expect("status");
    assert_eq!(view.live_devices, vec![id.clone()]);
    assert_eq!(view.devices.len(), 1);
    assert_eq!(view.devices[0].id, id);
    assert_eq!(view.devices[0].label, "laptop");
    assert_eq!(view.devices[0].paired_at, "2026-01-01T00:00:00Z");
    assert_eq!(view.devices[0].last_seen, None);
    assert!(view.devices[0].live);

    db.touch_remote_device(&id, "2026-02-01T00:00:00Z")
        .expect("touch");
    let view = status_view(dir.path(), &db, &live).expect("status");
    assert_eq!(view.devices[0].paired_at, "2026-01-01T00:00:00Z");
    assert_eq!(
        view.devices[0].last_seen.as_deref(),
        Some("2026-02-01T00:00:00Z")
    );

    live.peers().close(&id);
    let view = status_view(dir.path(), &db, &live).expect("status");
    assert!(view.live_devices.is_empty());
    assert!(!view.devices[0].live, "closing the peer clears the flag");
}

#[test]
fn device_view_without_paired_at_parses_for_old_daemons() {
    let view: DeviceView = serde_json::from_str(
        r#"{"id":"bfcba2b742a807bb","label":"laptop","last_seen":null,"live":false}"#,
    )
    .expect("old status JSON without paired_at still parses");
    assert_eq!(view.paired_at, String::new());
}

#[test]
fn create_pairing_returns_code_link_qr_and_expiry() {
    let dir = tempfile::tempdir().expect("tempdir");
    let before = chrono::Utc::now().timestamp();
    let pair = create_pairing(dir.path()).expect("pair");

    assert_eq!(pair.code.len(), 11, "XXXXX-XXXXX: {}", pair.code);
    assert_eq!(&pair.code[5..6], "-");
    assert!(
        pair.link.starts_with("https://remote.univerlab.org/pair#"),
        "link: {}",
        pair.link
    );
    assert!(pair.link.ends_with(&pair.code), "link: {}", pair.link);
    assert!(
        (before + 599..=before + 601).contains(&pair.expires_at),
        "ten minutes out: {}",
        pair.expires_at
    );

    let lines: Vec<&str> = pair.qr.lines().collect();
    assert_eq!(lines.len(), 17, "level L fits the overlay: {}", pair.qr);
    assert!(
        lines.iter().all(|line| line.chars().count() == 33),
        "33 wide: {}",
        pair.qr
    );
}

#[test]
fn ensure_pairable_refuses_signed_out_first() {
    let dir = tempfile::tempdir().expect("tempdir");
    let live = RemoteLive::new();
    live.set_phase(RelayPhase::Connected);
    let error = super::ensure_pairable(dir.path(), &live).expect_err("signed out refuses");
    assert_eq!(
        error.to_string(),
        "not signed in: run 'canopy remote login'"
    );
}

#[test]
fn ensure_pairable_refuses_while_remote_is_off() {
    let dir = tempfile::tempdir().expect("tempdir");
    auth::save_identity(dir.path(), &signed_in_identity()).expect("identity");
    let live = RemoteLive::new();
    live.set_phase(RelayPhase::Connected);
    let error = super::ensure_pairable(dir.path(), &live).expect_err("switched off refuses");
    assert_eq!(error.to_string(), "remote is off: run 'canopy remote on'");
}

#[test]
fn ensure_pairable_refuses_each_non_connected_phase() {
    let dir = tempfile::tempdir().expect("tempdir");
    auth::save_identity(dir.path(), &signed_in_identity()).expect("identity");
    set_enabled(dir.path(), true).expect("on");
    for (phase, state) in [
        (RelayPhase::Off, "off"),
        (RelayPhase::Connecting, "connecting"),
        (RelayPhase::TokenRejected, "token rejected: sign in again"),
        (
            RelayPhase::RelayRejected,
            "relay rejected: see remote status",
        ),
    ] {
        let live = RemoteLive::new();
        live.set_phase(phase);
        let error = super::ensure_pairable(dir.path(), &live).expect_err("no relay refuses");
        assert_eq!(
            error.to_string(),
            format!(
                "remote is on but not connected to the relay yet (state: {state}); wait a few seconds and retry, or check 'canopy remote status'"
            ),
            "phase {phase:?}"
        );
    }
}

#[test]
fn ensure_pairable_passes_only_when_signed_in_enabled_and_connected() {
    let dir = tempfile::tempdir().expect("tempdir");
    auth::save_identity(dir.path(), &signed_in_identity()).expect("identity");
    set_enabled(dir.path(), true).expect("on");
    let live = RemoteLive::new();
    live.set_phase(RelayPhase::Connected);
    super::ensure_pairable(dir.path(), &live).expect("pairable");
}

#[test]
fn set_enabled_flips_the_switch_both_ways() {
    use crate::domain::canopy_config::CanopyConfig;

    let dir = tempfile::tempdir().expect("tempdir");
    set_enabled(dir.path(), true).expect("on");
    assert!(CanopyConfig::load(dir.path()).remote.enabled);
    set_enabled(dir.path(), false).expect("off");
    assert!(!CanopyConfig::load(dir.path()).remote.enabled);
}

#[test]
fn revoke_deletes_the_row_and_queues_the_id() {
    use crate::remote::relay::REMOTE_REVOKE_KEY;

    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db(&dir);
    let devices = RemoteDevices::new(db.clone());
    let spki = b"device spki bytes".to_vec();
    let id = device_id(&spki);
    devices
        .pair(spki, "laptop", "octocat", "2026-01-01T00:00:00Z")
        .expect("pair");

    assert!(
        !revoke(&db, "missingdevice0000").expect("unknown"),
        "unknown id revokes nothing"
    );
    assert_eq!(
        db.get_state(REMOTE_REVOKE_KEY).expect("state"),
        None,
        "an unknown id queues nothing"
    );

    assert!(revoke(&db, &id).expect("revoke"));
    assert!(devices.list().expect("list").is_empty());
    assert_eq!(
        db.get_state(REMOTE_REVOKE_KEY)
            .expect("state")
            .unwrap_or_default(),
        id,
        "the daemon picks the id up on its next tick"
    );
}

#[test]
fn trust_remove_queues_the_normalized_login() {
    use crate::remote::relay::REMOTE_TRUST_REVOKE_KEY;

    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db(&dir);
    trust_add(&db, "Bob", false, &["a".to_string()], false, None).expect("trust");

    assert!(
        !trust_remove(&db, "nobody").expect("unknown"),
        "an unknown login removes nothing"
    );
    assert_eq!(
        db.get_state(REMOTE_TRUST_REVOKE_KEY).expect("state"),
        None,
        "an unknown login queues nothing"
    );

    assert!(trust_remove(&db, "BOB").expect("removed"));
    assert_eq!(
        db.get_state(REMOTE_TRUST_REVOKE_KEY)
            .expect("state")
            .unwrap_or_default(),
        "bob",
        "the daemon picks the normalized login up on its next tick"
    );
}

#[test]
fn trust_add_queues_only_narrowing_rewrites() {
    use crate::remote::relay::REMOTE_TRUST_REVOKE_KEY;

    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db(&dir);
    let queued = || {
        db.get_state(REMOTE_TRUST_REVOKE_KEY)
            .expect("state")
            .unwrap_or_default()
    };
    let clear = || db.set_state(REMOTE_TRUST_REVOKE_KEY, "").expect("clear");

    trust_add(&db, "fresh", false, &["a".to_string()], false, None).expect("fresh");
    assert_eq!(queued(), "", "a fresh grant kicks nothing");

    trust_add(&db, "full", true, &[], false, None).expect("full");
    trust_add(&db, "full", false, &["a".to_string()], false, None).expect("narrowed");
    assert_eq!(queued(), "full", "all to scoped kicks the live peer");
    clear();

    trust_add(&db, "full", true, &[], false, None).expect("widened back");
    assert_eq!(queued(), "", "scoped to all kicks nothing");
    trust_add(&db, "other", false, &["a".to_string()], true, None).expect("upload");
    trust_add(&db, "other", false, &["a".to_string()], false, None).expect("withdrawn");
    assert_eq!(queued(), "other", "withdrawing upload kicks the live peer");
    clear();

    trust_add(&db, "shrink", false, &["a".to_string()], false, None).expect("scoped");
    trust_add(
        &db,
        "shrink",
        false,
        &["a".to_string(), "b".to_string()],
        false,
        None,
    )
    .expect("grown");
    assert_eq!(queued(), "", "adding a session kicks nothing");
}

#[test]
fn disconnect_queues_the_id_and_keeps_the_row() {
    use crate::remote::relay::REMOTE_DISCONNECT_KEY;

    let dir = tempfile::tempdir().expect("tempdir");
    let db = test_db(&dir);
    let devices = RemoteDevices::new(db.clone());
    let spki = b"device spki bytes".to_vec();
    let id = device_id(&spki);
    devices
        .pair(spki, "laptop", "octocat", "2026-01-01T00:00:00Z")
        .expect("pair");

    assert!(
        !disconnect(&db, "missingdevice0000").expect("unknown"),
        "unknown id disconnects nothing"
    );
    assert_eq!(
        db.get_state(REMOTE_DISCONNECT_KEY).expect("state"),
        None,
        "an unknown id queues nothing"
    );

    assert!(disconnect(&db, &id).expect("disconnect"));
    assert_eq!(devices.list().expect("list").len(), 1, "the pairing stays");
    assert_eq!(
        db.get_state(REMOTE_DISCONNECT_KEY)
            .expect("state")
            .unwrap_or_default(),
        id,
        "the daemon picks the id up on its next tick"
    );
}
