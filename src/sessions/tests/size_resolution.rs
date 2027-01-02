//! Shared-session size resolution: two locals share the smallest size,
//! a remote owner overrides it. An explicit release hands the size back
//! at once; a disconnect holds the remote size for the grace period
//! unless another remote holds it; with no local window the last size
//! always stands.

use std::time::Duration;

use super::{terminal_spawn, test_db, test_hub, KillGuard};
use crate::sessions::hub::REMOTE_DISCONNECT_GRACE;
use crate::sessions::HubEvent;

fn collect_resized(
    events: &mut tokio::sync::broadcast::Receiver<HubEvent>,
) -> Vec<(u16, u16, bool)> {
    let mut resized = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let HubEvent::Resized {
            cols, rows, remote, ..
        } = event
        {
            resized.push((cols, rows, remote));
        }
    }
    resized
}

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
    while let Ok(event) = events.try_recv() {
        if let HubEvent::Resized { cols, rows, .. } = event {
            resized.push((cols, rows));
        }
    }
    assert_eq!(resized, vec![(100, 30), (80, 30)]);
}

/// A remote owner overrides the local minimum; its release hands the size
/// back to the local window at once, and a local keystroke keeps it there.
#[test]
fn remote_size_wins_until_release() {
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
        (100, 30),
        "the release hands the size to the local window at once"
    );

    hub.note_local_input(&session);
    assert_eq!((session.item().cols, session.item().rows), (100, 30));
}

/// When the remote device leaves, the local window takes the session at
/// its size at once, announced as a local (non-remote) `Resized` event.
#[test]
fn a_remote_that_leaves_resizes_to_the_local_window() {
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
    assert_eq!((session.item().cols, session.item().rows), (31, 50));

    let mut resized = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let HubEvent::Resized {
            cols, rows, remote, ..
        } = event
        {
            resized.push((cols, rows, remote));
        }
    }
    assert_eq!(resized, vec![(31, 50, false)]);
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
    while let Ok(event) = events.try_recv() {
        if let HubEvent::Resized { remote, .. } = event {
            flags.push(remote);
        }
    }
    assert_eq!(flags, vec![true, false]);
}

/// A labelled remote owner's `Resized` events carry its name; the local
/// reclaim that follows carries none.
#[test]
fn remote_resized_events_carry_the_holder_name() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let hub = test_hub(&db);
    let (session, _guard) = KillGuard::spawn(
        &hub,
        &terminal_spawn("cat", &workdir.path().to_string_lossy()),
    );
    hub.resize_session(&session, "tui", true, 100, 30);
    hub.label_remote_device(&session, "dev", "laptop");
    let mut events = hub.subscribe_events();

    hub.resize_session(&session, "dev", false, 200, 50);
    hub.note_local_input(&session);

    let mut names = Vec::new();
    while let Ok(HubEvent::Resized { remote_name, .. }) = events.try_recv() {
        names.push(remote_name);
    }
    assert_eq!(names, vec![Some("laptop".to_string()), None]);
}

/// Disconnecting and reconnecting the same device at the same size within
/// the grace period emits no `Resized` event and keeps the remote size,
/// even after the grace window elapses.
#[tokio::test(start_paused = true)]
async fn disconnect_same_device_back_in_grace_no_event() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let hub = test_hub(&db);
    let (session, _guard) = KillGuard::spawn(
        &hub,
        &terminal_spawn("cat", &workdir.path().to_string_lossy()),
    );
    hub.resize_session(&session, "tui", true, 100, 30);
    hub.resize_session(&session, "dev", false, 200, 50);
    let mut events = hub.subscribe_events();

    hub.remove_client("dev");
    tokio::time::advance(REMOTE_DISCONNECT_GRACE / 2).await;
    tokio::task::yield_now().await;
    assert_eq!((session.item().cols, session.item().rows), (200, 50));

    assert!(!hub.resize_session(&session, "dev", false, 200, 50));
    tokio::time::advance(REMOTE_DISCONNECT_GRACE).await;
    tokio::task::yield_now().await;

    assert_eq!((session.item().cols, session.item().rows), (200, 50));
    assert!(collect_resized(&mut events).is_empty());
}

/// Disconnecting with no return keeps the remote size and emits nothing
/// until the grace elapses, then hands the size to the local window once.
#[tokio::test(start_paused = true)]
async fn disconnect_no_return_resizes_local_after_grace() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let hub = test_hub(&db);
    let (session, _guard) = KillGuard::spawn(
        &hub,
        &terminal_spawn("cat", &workdir.path().to_string_lossy()),
    );
    hub.resize_session(&session, "tui", true, 31, 50);
    hub.resize_session(&session, "dev", false, 60, 40);
    let mut events = hub.subscribe_events();

    hub.remove_client("dev");
    tokio::time::advance(REMOTE_DISCONNECT_GRACE - Duration::from_millis(1)).await;
    tokio::task::yield_now().await;
    assert_eq!((session.item().cols, session.item().rows), (60, 40));
    assert!(collect_resized(&mut events).is_empty());

    tokio::time::advance(Duration::from_millis(1)).await;
    tokio::task::yield_now().await;
    assert_eq!((session.item().cols, session.item().rows), (31, 50));
    assert_eq!(collect_resized(&mut events), vec![(31, 50, false)]);
}

/// A different device taking over during the grace cancels the stale
/// timer so the session keeps the new device's size after the grace.
#[tokio::test(start_paused = true)]
async fn other_device_takes_over_in_grace() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let hub = test_hub(&db);
    let (session, _guard) = KillGuard::spawn(
        &hub,
        &terminal_spawn("cat", &workdir.path().to_string_lossy()),
    );
    hub.resize_session(&session, "tui", true, 100, 30);
    hub.resize_session(&session, "dev1", false, 200, 50);
    let mut events = hub.subscribe_events();

    hub.remove_client("dev1");
    tokio::time::advance(REMOTE_DISCONNECT_GRACE / 2).await;
    tokio::task::yield_now().await;
    assert!(hub.resize_session(&session, "dev2", false, 150, 40));

    tokio::time::advance(REMOTE_DISCONNECT_GRACE).await;
    tokio::task::yield_now().await;
    assert_eq!((session.item().cols, session.item().rows), (150, 40));
    assert_eq!(collect_resized(&mut events), vec![(150, 40, true)]);
}

/// Disconnecting with no local window keeps the remote size even after
/// the grace elapses and emits no `Resized` event.
#[tokio::test(start_paused = true)]
async fn disconnect_no_local_keeps_size_after_grace() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let hub = test_hub(&db);
    let (session, _guard) = KillGuard::spawn(
        &hub,
        &terminal_spawn("cat", &workdir.path().to_string_lossy()),
    );
    hub.resize_session(&session, "dev", false, 200, 50);
    let mut events = hub.subscribe_events();

    hub.remove_client("dev");
    tokio::time::advance(REMOTE_DISCONNECT_GRACE).await;
    tokio::task::yield_now().await;
    assert_eq!((session.item().cols, session.item().rows), (200, 50));
    assert!(collect_resized(&mut events).is_empty());
}
