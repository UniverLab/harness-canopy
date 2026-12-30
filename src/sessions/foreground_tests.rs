//! Foreground classification, and a real PTY: a shell running `cat` reports
//! another process group in the foreground, and the shell again once `cat`
//! exits. The shell is a throwaway `bash` under a temp dir, never the
//! Canopy state directory.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::broadcast::error::TryRecvError;

use super::classify_foreground;
use crate::db::Database;
use crate::sessions::{HubEvent, SessionHub, SessionKind, SpawnRequest};

#[test]
fn classify_reads_the_shell_group_only_when_both_sides_are_known() {
    assert_eq!(classify_foreground(Some(42), Some(42)), Some(true));
    assert_eq!(classify_foreground(Some(7), Some(42)), Some(false));
    assert_eq!(classify_foreground(None, Some(42)), None);
    assert_eq!(classify_foreground(Some(42), None), None);
    assert_eq!(classify_foreground(None, None), None);
}

/// A `bash` shell started through a stub script, so the spawn command can
/// stay a single program path.
fn write_bash_stub(dir: &std::path::Path) -> String {
    let path = dir.join("bash-stub.sh");
    std::fs::write(&path, "#!/bin/sh\nexec bash --norc --noprofile -i\n").expect("write stub");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod stub");
    }
    path.to_string_lossy().into_owned()
}

fn terminal_request(shell: &str, workdir: &str) -> SpawnRequest {
    SpawnRequest {
        kind: SessionKind::Terminal,
        cli: shell.to_string(),
        model: None,
        workdir: workdir.to_string(),
        name: None,
        prompt: None,
        interactive_args: None,
        fallback_args: None,
        model_flag: None,
        id: None,
        harness_conversation_id: None,
        accent: None,
        yolo: false,
        preserve_args: false,
    }
}

/// Wait for the next `SessionForeground` event of `id` and return its value.
fn next_foreground(
    events: &mut tokio::sync::broadcast::Receiver<HubEvent>,
    id: &str,
) -> Option<bool> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        match events.try_recv() {
            Ok(HubEvent::SessionForeground { id: sid, shell }) if sid == id => return Some(shell),
            Ok(_) | Err(TryRecvError::Lagged(_)) => {}
            Err(TryRecvError::Empty) => std::thread::sleep(Duration::from_millis(20)),
            Err(TryRecvError::Closed) => return None,
        }
    }
    None
}

#[test]
fn foreground_follows_a_program_and_returns_to_the_shell() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(Database::new(&dir.path().join("test.db")).expect("test database"));
    let hub = SessionHub::with_broadcast_capacity(db, "test-host".to_string(), 256);
    let mut events = hub.subscribe_events();
    let shell = write_bash_stub(dir.path());
    let workdir = dir.path().to_string_lossy().into_owned();

    let session = hub
        .spawn(&terminal_request(&shell, &workdir))
        .expect("spawn shell");
    let id = session.id.clone();

    let at_start = next_foreground(&mut events, &id);
    assert_eq!(at_start, Some(true), "a fresh shell holds the foreground");
    assert_eq!(session.item().foreground_shell, Some(true));

    session.write_to_pty(b"cat\n").expect("start cat");
    assert_eq!(
        next_foreground(&mut events, &id),
        Some(false),
        "cat takes the foreground group"
    );
    assert_eq!(session.item().foreground_shell, Some(false));

    session.write_to_pty(b"\x04").expect("end cat");
    assert_eq!(
        next_foreground(&mut events, &id),
        Some(true),
        "the shell takes the foreground back when cat exits"
    );

    let _ = hub.kill(&id);
}
