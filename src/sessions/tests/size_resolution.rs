//! Shared-session size resolution: two locals share the smallest size,
//! a remote owner overrides it. Releasing or disconnecting keeps the
//! remote's size until a local attach or input hands it back to the
//! locals (with no local entry the last size always stands).

use super::{terminal_spawn, test_db, test_hub, KillGuard};
use crate::sessions::HubEvent;

/// Two local clients share the smallest columns and rows; re-asserting a
/// size that changes nothing reports no change and announces nothing.
#[test]
fn two_local_clients_share_the_smallest_size() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let hub = test_hub(&db);
    let (session, _guard) = KillGuard::spawn(
        &hub,
        &terminal_spawn("cat", &workdir.path().to_string_lossy()),
    );
    let mut events = hub.subscribe_events();

    assert!(hub.resize_session(&session, "a", true, 100, 30));
    assert_eq!((session.item().cols, session.item().rows), (100, 30));
    assert!(hub.resize_session(&session, "b", true, 80, 40));
    assert_eq!(
        (session.item().cols, session.item().rows),
        (80, 30),
        "columns from b, rows from a"
    );
    assert!(
        !hub.resize_session(&session, "a", true, 100, 30),
        "re-asserting a's size changes nothing while b is smaller"
    );

    let mut resized = Vec::new();
    while let Ok(HubEvent::Resized { cols, rows, .. }) = events.try_recv() {
        resized.push((cols, rows));
    }
    assert_eq!(resized, vec![(100, 30), (80, 30)]);
}

/// A remote owner overrides the local minimum; its release and its
/// disconnect keep that size until a local action hands it back.
#[test]
fn remote_size_wins_until_release_or_disconnect() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let hub = test_hub(&db);
    let (session, _guard) = KillGuard::spawn(
        &hub,
        &terminal_spawn("cat", &workdir.path().to_string_lossy()),
    );

    hub.resize_session(&session, "tui", true, 100, 30);
    assert!(hub.resize_session(&session, "dev", false, 200, 50));
    assert_eq!((session.item().cols, session.item().rows), (200, 50));

    hub.release_remote(&session.id, "dev");
    assert_eq!(
        (session.item().cols, session.item().rows),
        (200, 50),
        "the release keeps the size until a local action"
    );

    hub.resize_session(&session, "dev", false, 200, 50);
    assert_eq!((session.item().cols, session.item().rows), (200, 50));
    hub.remove_client("dev");
    assert_eq!(
        (session.item().cols, session.item().rows),
        (200, 50),
        "the disconnect keeps it too"
    );

    hub.note_local_input(&session);
    assert_eq!(
        (session.item().cols, session.item().rows),
        (100, 30),
        "a local keystroke hands the size back"
    );
}

/// After a remote device leaves, a local TUI resize changes nothing, and
/// the device coming back at the same size emits no `Resized` event.
#[test]
fn a_remote_that_leaves_and_returns_at_the_same_size_resizes_nothing() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let hub = test_hub(&db);
    let (session, _guard) = KillGuard::spawn(
        &hub,
        &terminal_spawn("cat", &workdir.path().to_string_lossy()),
    );
    hub.resize_session(&session, "tui", true, 31, 50);
    hub.resize_session(&session, "dev", false, 60, 40);
    assert_eq!((session.item().cols, session.item().rows), (60, 40));

    let mut events = hub.subscribe_events();
    hub.release_remote(&session.id, "dev");
    assert!(!hub.resize_session(&session, "tui", true, 31, 50));
    assert_eq!((session.item().cols, session.item().rows), (60, 40));
    assert!(!hub.resize_session(&session, "dev", false, 60, 40));
    assert_eq!((session.item().cols, session.item().rows), (60, 40));
    assert!(
        events.try_recv().is_err(),
        "a short reconnection at the same size emits no Resized event"
    );

    hub.note_local_input(&session);
    assert_eq!((session.item().cols, session.item().rows), (31, 50));
}

/// With no local entry the session keeps its last size instead of
/// snapping anywhere.
#[test]
fn release_with_no_local_entry_keeps_the_last_size() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let hub = test_hub(&db);
    let (session, _guard) = KillGuard::spawn(
        &hub,
        &terminal_spawn("cat", &workdir.path().to_string_lossy()),
    );

    hub.resize_session(&session, "dev", false, 200, 50);
    assert_eq!((session.item().cols, session.item().rows), (200, 50));
    hub.release_remote(&session.id, "dev");
    assert_eq!(
        (session.item().cols, session.item().rows),
        (200, 50),
        "no local entry: the last size stands"
    );
}

/// A local keystroke reclaims the size from a remote owner, and a local
/// attach does the same (the TUI's `resize` after attach then refines it).
#[test]
fn local_activity_reclaims_the_size_from_remote() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let hub = test_hub(&db);
    let (session, _guard) = KillGuard::spawn(
        &hub,
        &terminal_spawn("cat", &workdir.path().to_string_lossy()),
    );

    hub.resize_session(&session, "tui", true, 100, 30);
    hub.resize_session(&session, "dev", false, 200, 50);
    assert_eq!((session.item().cols, session.item().rows), (200, 50));

    hub.note_local_input(&session);
    assert_eq!((session.item().cols, session.item().rows), (100, 30));

    hub.resize_session(&session, "dev", false, 200, 50);
    hub.note_local_attach(&session);
    assert_eq!((session.item().cols, session.item().rows), (100, 30));
}

/// A detach drops only its own entry: the session returns to the
/// remaining client's size.
#[test]
fn detach_returns_the_size_to_the_remaining_client() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let hub = test_hub(&db);
    let (session, _guard) = KillGuard::spawn(
        &hub,
        &terminal_spawn("cat", &workdir.path().to_string_lossy()),
    );

    hub.resize_session(&session, "a", true, 100, 30);
    hub.resize_session(&session, "b", true, 80, 40);
    assert_eq!((session.item().cols, session.item().rows), (80, 30));

    hub.remove_client_from_session(&session, "b");
    assert_eq!((session.item().cols, session.item().rows), (100, 30));

    hub.remove_client_from_session(&session, "nobody");
    assert_eq!(
        (session.item().cols, session.item().rows),
        (100, 30),
        "a stranger's detach changes nothing"
    );
}

/// Each `Resized` event says whether a remote owner holds the size: the
/// remote takeover says so, and the local reclaim says it did not.
#[test]
fn resized_events_flag_only_the_remote_owned_sizes() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let hub = test_hub(&db);
    let (session, _guard) = KillGuard::spawn(
        &hub,
        &terminal_spawn("cat", &workdir.path().to_string_lossy()),
    );
    hub.resize_session(&session, "tui", true, 100, 30);
    let mut events = hub.subscribe_events();

    hub.resize_session(&session, "dev", false, 200, 50);
    hub.note_local_input(&session);

    let mut flags = Vec::new();
    while let Ok(HubEvent::Resized { remote, .. }) = events.try_recv() {
        flags.push(remote);
    }
    assert_eq!(flags, vec![true, false]);
}
