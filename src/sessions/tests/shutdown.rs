//! The hub's shutdown flag: while the daemon is stopping, a session child
//! that exits must keep its row resumable instead of finishing it.

use super::*;
use crate::sessions::SpawnRequest;

#[test]
fn shutting_down_leaves_an_agent_row_active_and_intact() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let hub = test_hub(&db);
    let request = SpawnRequest {
        harness_conversation_id: Some("conv-keep".to_string()),
        ..agent_spawn("cat", &workdir.path().to_string_lossy())
    };
    let (session, _guard) = KillGuard::spawn(&hub, &request);
    let before = db
        .get_hookable_session(&session.id)
        .expect("db read")
        .expect("agent row exists");
    assert_eq!(before.status, "active");

    hub.set_shutting_down();
    hub.record_natural_exit(&session, 7);

    let after = db
        .get_hookable_session(&session.id)
        .expect("db read")
        .expect("agent row still exists");
    assert_eq!(after.status, "active", "the row stays resumable");
    assert_eq!(after.pid, before.pid, "the pid is kept for the resume");
    assert_eq!(after.boot_id, before.boot_id);
    assert_eq!(after.args, before.args);
    assert_eq!(
        after.harness_conversation_id.as_deref(),
        Some("conv-keep"),
        "the conversation identity is kept for the resume"
    );
    assert!(
        hub.get(&session.id).is_none(),
        "the session still leaves the hub"
    );
}

#[test]
fn shutting_down_leaves_a_terminal_row_idle() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let hub = test_hub(&db);
    let (session, _guard) = KillGuard::spawn(
        &hub,
        &terminal_spawn("cat", &workdir.path().to_string_lossy()),
    );
    let id = session.id.clone();

    hub.set_shutting_down();
    hub.record_natural_exit(&session, 0);

    assert!(
        db.get_active_terminal_sessions()
            .expect("db read")
            .iter()
            .any(|terminal| terminal.id == id),
        "a terminal that dies with the daemon must stay idle for the next start"
    );
}

#[test]
fn a_running_daemon_finishes_the_rows_as_before() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let hub = test_hub(&db);

    let (terminal, _terminal_guard) = KillGuard::spawn(
        &hub,
        &terminal_spawn("cat", &workdir.path().to_string_lossy()),
    );
    let terminal_id = terminal.id.clone();
    hub.record_natural_exit(&terminal, 0);
    assert!(
        db.get_active_terminal_sessions()
            .expect("db read")
            .iter()
            .all(|session| session.id != terminal_id),
        "outside a daemon stop a terminal exit finishes its row"
    );

    let request = SpawnRequest {
        harness_conversation_id: Some("conv-done".to_string()),
        ..agent_spawn("cat", &workdir.path().to_string_lossy())
    };
    let (agent, _agent_guard) = KillGuard::spawn(&hub, &request);
    hub.record_natural_exit(&agent, 0);
    assert_eq!(
        db.get_interactive_session_status(&agent.id)
            .expect("db read")
            .as_deref(),
        Some("completed"),
        "outside a daemon stop an agent exit finishes its row"
    );
}

#[cfg(unix)]
fn write_stub(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let path = dir.join(name);
    std::fs::write(&path, body).expect("write stub");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod stub");
    path
}

#[cfg(unix)]
fn wait_for_file(path: &std::path::Path) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !path.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(unix)]
#[test]
fn shutdown_sends_sighup_and_returns_before_grace_when_children_exit() {
    let (db, _db_dir) = test_db();
    let root = tempfile::tempdir().expect("tempdir");
    let workdir = root.path().join("work");
    let ready_dir = root.path().join("ready");
    let marker_dir = root.path().join("marker");
    std::fs::create_dir_all(&workdir).expect("workdir");
    std::fs::create_dir_all(&ready_dir).expect("ready_dir");
    std::fs::create_dir_all(&marker_dir).expect("marker_dir");
    let stub = write_stub(
        root.path(),
        "hup-exiter",
        &format!(
            "#!/bin/sh\ntrap 'printf hup > \"{}/$$\"; kill \"$child\" 2>/dev/null; exit 0' HUP\nsleep 30 &\nchild=$!\nprintf ready > \"{}/$$\"\nwait \"$child\"\n",
            marker_dir.display(),
            ready_dir.display(),
        ),
    );
    let hub = test_hub(&db);
    hub.set_command_override(&stub.to_string_lossy());
    let agent_req = SpawnRequest {
        harness_conversation_id: Some("conv-hup".to_string()),
        ..agent_spawn("stub-agent", &workdir.to_string_lossy())
    };
    let (agent, _agent_guard) = KillGuard::spawn(&hub, &agent_req);
    let (terminal, _terminal_guard) = KillGuard::spawn(
        &hub,
        &terminal_spawn("stub-shell", &workdir.to_string_lossy()),
    );
    let agent_pid = agent.pid.expect("agent pid");
    let terminal_pid = terminal.pid.expect("terminal pid");
    wait_for_file(&ready_dir.join(agent_pid.to_string()));
    wait_for_file(&ready_dir.join(terminal_pid.to_string()));
    let before = db
        .get_hookable_session(&agent.id)
        .expect("db read")
        .expect("agent row exists");

    let grace = Duration::from_secs(2);
    hub.set_shutting_down();
    let start = std::time::Instant::now();
    crate::sessions::hub::shutdown_sessions_with_grace(&hub, grace);
    let elapsed = start.elapsed();

    assert!(
        elapsed < grace,
        "SIGHUP-exiting children must let stop return before grace ({elapsed:?})"
    );
    assert!(hub.list().is_empty(), "all sessions left the hub");
    assert_eq!(
        std::fs::read_to_string(marker_dir.join(agent_pid.to_string()))
            .ok()
            .as_deref(),
        Some("hup"),
        "agent exited via SIGHUP handler, not SIGKILL"
    );
    assert_eq!(
        std::fs::read_to_string(marker_dir.join(terminal_pid.to_string()))
            .ok()
            .as_deref(),
        Some("hup"),
        "terminal exited via SIGHUP handler, not SIGKILL"
    );
    let after = db
        .get_hookable_session(&agent.id)
        .expect("db read")
        .expect("agent row still exists");
    assert_eq!(after.status, "active");
    assert_eq!(after.pid, before.pid);
    assert_eq!(after.boot_id, before.boot_id);
    assert_eq!(after.harness_conversation_id.as_deref(), Some("conv-hup"));
    assert!(
        db.get_active_terminal_sessions()
            .expect("db read")
            .iter()
            .any(|t| t.id == terminal.id),
        "terminal row stays idle"
    );
}

#[cfg(unix)]
#[test]
fn shutdown_kills_sighup_ignoring_children_after_grace_and_keeps_rows_resumable() {
    let (db, _db_dir) = test_db();
    let root = tempfile::tempdir().expect("tempdir");
    let workdir = root.path().join("work");
    let ready_dir = root.path().join("ready");
    std::fs::create_dir_all(&workdir).expect("workdir");
    std::fs::create_dir_all(&ready_dir).expect("ready_dir");
    let stub = write_stub(
        root.path(),
        "hup-ignorer",
        &format!(
            "#!/bin/sh\ntrap '' HUP\nprintf ready > \"{}/$$\"\nexec sleep 30\n",
            ready_dir.display(),
        ),
    );
    let hub = test_hub(&db);
    hub.set_command_override(&stub.to_string_lossy());
    let agent_req = SpawnRequest {
        harness_conversation_id: Some("conv-ign".to_string()),
        ..agent_spawn("stub-agent", &workdir.to_string_lossy())
    };
    let (agent, _agent_guard) = KillGuard::spawn(&hub, &agent_req);
    let (terminal, _terminal_guard) = KillGuard::spawn(
        &hub,
        &terminal_spawn("stub-shell", &workdir.to_string_lossy()),
    );
    let agent_pid = agent.pid.expect("agent pid");
    let terminal_pid = terminal.pid.expect("terminal pid");
    wait_for_file(&ready_dir.join(agent_pid.to_string()));
    wait_for_file(&ready_dir.join(terminal_pid.to_string()));
    let before = db
        .get_hookable_session(&agent.id)
        .expect("db read")
        .expect("agent row exists");

    let grace = Duration::from_millis(400);
    hub.set_shutting_down();
    let start = std::time::Instant::now();
    crate::sessions::hub::shutdown_sessions_with_grace(&hub, grace);
    let elapsed = start.elapsed();

    assert!(
        elapsed >= Duration::from_millis(350),
        "survivors must not be killed before grace elapses ({elapsed:?})"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "grace must bound the wait ({elapsed:?})"
    );
    assert!(hub.list().is_empty(), "all survivors removed from the hub");
    assert!(
        crate::daemon::process::process_group_is_gone(agent_pid as u32),
        "agent process group must be gone after kill"
    );
    assert!(
        crate::daemon::process::process_group_is_gone(terminal_pid as u32),
        "terminal process group must be gone after kill"
    );
    let after = db
        .get_hookable_session(&agent.id)
        .expect("db read")
        .expect("agent row still exists");
    assert_eq!(after.status, "active", "killed agent row stays resumable");
    assert_eq!(after.pid, before.pid);
    assert_eq!(after.boot_id, before.boot_id);
    assert_eq!(after.harness_conversation_id.as_deref(), Some("conv-ign"));
    assert!(
        db.get_active_terminal_sessions()
            .expect("db read")
            .iter()
            .any(|t| t.id == terminal.id),
        "killed terminal row stays idle"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn await_shutdown_sends_sighup_before_cancelling_serve_loop() {
    let (db, _db_dir) = test_db();
    let root = tempfile::tempdir().expect("tempdir");
    let workdir = root.path().join("work");
    let ready_dir = root.path().join("ready");
    let marker_dir = root.path().join("marker");
    std::fs::create_dir_all(&workdir).expect("workdir");
    std::fs::create_dir_all(&ready_dir).expect("ready_dir");
    std::fs::create_dir_all(&marker_dir).expect("marker_dir");
    let stub = write_stub(
        root.path(),
        "hup-exiter-await",
        &format!(
            "#!/bin/sh\ntrap 'printf hup > \"{}/$$\"; kill \"$child\" 2>/dev/null; exit 0' HUP\nsleep 30 &\nchild=$!\nprintf ready > \"{}/$$\"\nwait \"$child\"\n",
            marker_dir.display(),
            ready_dir.display(),
        ),
    );
    let hub = test_hub(&db);
    hub.set_command_override(&stub.to_string_lossy());
    let agent_req = SpawnRequest {
        harness_conversation_id: Some("conv-await".to_string()),
        ..agent_spawn("stub-agent", &workdir.to_string_lossy())
    };
    let (agent, _agent_guard) = KillGuard::spawn(&hub, &agent_req);
    let agent_pid = agent.pid.expect("agent pid");
    wait_for_file(&ready_dir.join(agent_pid.to_string()));
    let before = db
        .get_hookable_session(&agent.id)
        .expect("db read")
        .expect("agent row exists");
    let ct = tokio_util::sync::CancellationToken::new();

    let start = std::time::Instant::now();
    crate::daemon::shutdown::await_shutdown(std::future::ready(()), &hub, &ct).await;
    let elapsed = start.elapsed();

    assert!(hub.is_shutting_down(), "flag set before signals go out");
    assert!(ct.is_cancelled(), "serve loop cancelled after session stop");
    assert!(
        elapsed < crate::daemon::shutdown::SESSION_SHUTDOWN_GRACE,
        "SIGHUP-exiting child must let await_shutdown finish before grace ({elapsed:?})"
    );
    assert!(hub.list().is_empty(), "session left the hub");
    assert_eq!(
        std::fs::read_to_string(marker_dir.join(agent_pid.to_string()))
            .ok()
            .as_deref(),
        Some("hup"),
        "await_shutdown must send SIGHUP to running sessions"
    );
    let after = db
        .get_hookable_session(&agent.id)
        .expect("db read")
        .expect("agent row still exists");
    assert_eq!(after.status, "active");
    assert_eq!(after.pid, before.pid);
    assert_eq!(after.boot_id, before.boot_id);
    assert_eq!(after.harness_conversation_id.as_deref(), Some("conv-await"));
}

#[test]
fn shutdown_with_no_sessions_returns_immediately() {
    let (db, _db_dir) = test_db();
    let hub = test_hub(&db);
    hub.set_shutting_down();
    let start = std::time::Instant::now();
    crate::sessions::hub::shutdown_sessions_with_grace(&hub, Duration::from_secs(5));
    assert!(
        start.elapsed() < Duration::from_millis(500),
        "an empty hub must stop immediately"
    );
}
