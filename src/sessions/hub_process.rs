//! Child-process supervision for hub sessions: hangup signaling, the PTY
//! reader thread, exit-code polling, and the nonzero-exit detail text.
//! Split from `hub.rs` for the file-size gate.

use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use crate::db::session::SessionRegistration;
use crate::db::Database;
use crate::domain::models::Cli;

use super::{HubSession, OutputState, SessionHub, SessionKind, SpawnRequest};

/// Send `SIGHUP` to the child process group the way closing a session in
/// the TUI does, so the shell and its children all observe the hangup.
#[cfg(unix)]
pub(super) fn send_sighup_to_group(child: &mut dyn portable_pty::Child) {
    let Some(pid) = child.process_id().map(|pid| pid as i32) else {
        return;
    };
    let _ = crate::daemon::process::send_signal_to_group(pid, libc::SIGHUP);
}

/// Poll `hub.list()` every 50 ms until every session is gone or `grace`
/// elapses, returning the ids of the sessions still alive at the deadline.
#[cfg(unix)]
fn wait_for_sessions_or_grace(hub: &SessionHub, grace: Duration) -> Vec<String> {
    const POLL: Duration = Duration::from_millis(50);
    let deadline = std::time::Instant::now() + grace;
    loop {
        let remaining = hub.list();
        if remaining.is_empty() {
            return Vec::new();
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            return remaining.into_iter().map(|s| s.id.clone()).collect();
        }
        std::thread::sleep(std::cmp::min(POLL, deadline - now));
    }
}

/// Stop every live hub session gracefully at daemon shutdown: send `SIGHUP`
/// to each session's process group up front, wait until all exit or `grace`
/// elapses, and only then kill survivors through [`SessionHub::kill`].
/// Callers must call [`SessionHub::set_shutting_down`] first so rows stay
/// resumable. No-op on non-unix platforms.
pub(crate) fn shutdown_sessions_with_grace(hub: &SessionHub, grace: Duration) {
    #[cfg(unix)]
    {
        let sessions = hub.list();
        if sessions.is_empty() {
            return;
        }
        for session in &sessions {
            if let Ok(mut child) = session.child.lock() {
                send_sighup_to_group(child.as_mut());
            }
        }
        let survivors = wait_for_sessions_or_grace(hub, grace);
        for id in survivors {
            let _ = hub.kill(&id);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (hub, grace);
    }
}

/// The last `max_bytes` of `text`, cut on a char boundary.
#[cfg(test)]
pub(crate) fn tail_chars(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let start = text.len() - max_bytes;
    let boundary = (start..=text.len())
        .find(|at| text.is_char_boundary(*at))
        .unwrap_or(text.len());
    text[boundary..].to_string()
}

/// Nonzero-exit detail: output head and tail, or the bare code when silent.
pub(super) fn exit_detail_text(state: &Mutex<OutputState>, code: i32) -> String {
    let full = state
        .lock()
        .ok()
        .map(|out| out.parser.screen().contents().trim_end().to_string());
    match full {
        Some(full) if !full.trim().is_empty() => {
            crate::sessions::hub_command::format_exit_detail(&full)
        }
        _ => format!("exited with code {code}"),
    }
}

/// PTY reader thread: ingest chunks until EOF, then wait for the child to
/// exit and record the natural exit.
pub(super) fn spawn_reader_thread(
    hub: SessionHub,
    session: std::sync::Arc<HubSession>,
    mut reader: Box<dyn Read + Send>,
) {
    std::thread::spawn(move || {
        let mut tmp = [0u8; 4096];
        loop {
            match reader.read(&mut tmp) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    session.ingest_chunk(&tmp[..n]);
                    session.publish_foreground();
                }
            }
        }
        let code = loop {
            if let Some(code) = session.status().exit_code() {
                break code;
            }
            if let Some(code) = session.poll_exit_code() {
                break code;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        hub.record_natural_exit(&session, code);
    });
}

/// Poll the child for its exit code (`100` polls of `20` ms); `None` when
/// somehow still alive afterwards.
pub(super) fn wait_for_exit_code(session: &HubSession) -> Option<i32> {
    for _ in 0..100 {
        if let Some(code) = session.poll_exit_code() {
            return Some(code);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    session.poll_exit_code()
}

/// Write the `interactive_sessions` / `terminal_sessions` row the TUI
/// writes for the same kind of launch.
pub(super) fn insert_db_row(
    db: &Database,
    req: &SpawnRequest,
    session: &HubSession,
    args: Option<&str>,
    generated_cid: Option<&str>,
) {
    match req.kind {
        SessionKind::Agent => {
            let boot_id = crate::system::boot_id();
            let session_name = session.name();
            let harness_conversation_id = req
                .harness_conversation_id
                .as_deref()
                .filter(|s| !s.is_empty())
                .or(generated_cid);
            let registration = SessionRegistration {
                id: &session.id,
                name: &session_name,
                cli: req.cli.as_str(),
                working_dir: req.workdir.as_str(),
                args,
                pid: session.pid,
                session_type: "interactive",
                boot_id: boot_id.as_deref(),
                harness_conversation_id,
                preserve_args: req.preserve_args,
            };
            if let Err(e) = db.register_interactive_session(&registration) {
                tracing::warn!("Failed to register hub session: {e}");
            }
        }
        SessionKind::Terminal => {
            let session_name = session.name();
            let _ = db.insert_terminal_session(
                &session.id,
                &session_name,
                req.cli.as_str(),
                req.workdir.as_str(),
            );
        }
    }
}

/// A fresh `muse`, `antigravity`, or `claude` spawn is a new conversation:
/// discover the harness's own id for it on a background thread, so a later
/// restart resumes this conversation. Done here, not by each launcher, so
/// every spawn path (TUI, remote, scheduler) records it.
pub(super) fn record_harness_conversation(
    db: Arc<Database>,
    req: &SpawnRequest,
    session: &HubSession,
    since: SystemTime,
    muse_store_override: Option<PathBuf>,
    antigravity_history_override: Option<PathBuf>,
) {
    record_harness_conversation_with_claude_dir(
        db,
        req,
        session,
        since,
        muse_store_override,
        antigravity_history_override,
        None,
    );
}

/// [`record_harness_conversation`] with an injectable Claude sessions dir,
/// so tests assert the `claude` arm against a stub dir instead of the real
/// `~/.claude/sessions`.
pub(super) fn record_harness_conversation_with_claude_dir(
    db: Arc<Database>,
    req: &SpawnRequest,
    session: &HubSession,
    since: SystemTime,
    muse_store_override: Option<PathBuf>,
    antigravity_history_override: Option<PathBuf>,
    claude_dir_override: Option<PathBuf>,
) {
    if req.kind != SessionKind::Agent
        || req.preserve_args
        || req
            .harness_conversation_id
            .as_deref()
            .is_some_and(|s| !s.is_empty())
    {
        return;
    }
    match Cli::from_str(&req.cli).as_str() {
        "muse" => {
            let store =
                muse_store_override.or_else(crate::sessions::muse_conversation::muse_store_dir);
            crate::sessions::muse_conversation::record_fresh_conversation(
                db,
                session.id.clone(),
                req.workdir.clone(),
                since,
                session.pid,
                store,
            );
        }
        "antigravity" => {
            crate::sessions::antigravity_conversation::record_fresh_conversation(
                db,
                session.id.clone(),
                req.workdir.clone(),
                since,
                session.pid,
                antigravity_history_override,
            );
        }
        "claude" => {
            crate::sessions::claude_conversation::record_fresh_conversation(
                db,
                session.id.clone(),
                session.pid,
                claude_dir_override,
            );
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent_req(cli: &str, workdir: &str, id: &str) -> SpawnRequest {
        SpawnRequest {
            kind: SessionKind::Agent,
            cli: cli.to_string(),
            model: None,
            workdir: workdir.to_string(),
            name: None,
            prompt: None,
            interactive_args: None,
            fallback_args: None,
            model_flag: None,
            id: Some(id.to_string()),
            harness_conversation_id: None,
            accent: None,
            yolo: false,
            preserve_args: false,
        }
    }

    fn stub_sleep(dir: &std::path::Path) -> PathBuf {
        let stub = dir.join("stub-claude");
        std::fs::write(&stub, "#!/bin/sh\nexec sleep 30\n").expect("write stub");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755))
                .expect("chmod stub");
        }
        stub
    }

    fn test_hub(db: &Arc<Database>) -> SessionHub {
        SessionHub::with_broadcast_capacity(Arc::clone(db), "test-host".to_string(), 256)
    }

    #[test]
    fn fresh_claude_spawn_records_the_pid_file_id() {
        let root = tempfile::tempdir().expect("scratch root");
        let db = Arc::new(Database::new(&root.path().join("test.db")).expect("db"));
        let hub = test_hub(&db);
        hub.set_command_override(&stub_sleep(root.path()).to_string_lossy());
        let work = root.path().join("work");
        std::fs::create_dir_all(&work).expect("workdir");
        let req = agent_req("claude", &work.to_string_lossy(), "claude-1");
        let session = hub.spawn(&req).expect("test spawn");
        // The ambient registry may inject `--session-id` (a generated id the
        // row keeps): clear it so the poll below proves the pid-file
        // recorder, not the injection, records the id.
        let _ = db.clear_session_harness_conversation_id(&session.id);
        let pid = session.pid.expect("the spawned child has a pid");

        let sessions_dir = root.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).expect("sessions dir");
        let id = "44444444-4444-4444-8444-444444444444";
        std::fs::write(
            sessions_dir.join(format!("{pid}.json")),
            format!(r#"{{"sessionId":"{id}"}}"#),
        )
        .expect("pid file");
        record_harness_conversation_with_claude_dir(
            Arc::clone(&db),
            &req,
            &session,
            SystemTime::now(),
            None,
            None,
            Some(sessions_dir),
        );

        let start = std::time::Instant::now();
        loop {
            let recorded = db
                .get_session_harness_conversation_id("claude-1")
                .expect("read id");
            if recorded.as_deref() == Some(id) {
                break;
            }
            assert!(
                start.elapsed() < std::time::Duration::from_secs(10),
                "the claude recorder must pick up the pid file id"
            );
            std::thread::sleep(Duration::from_millis(200));
        }
        let _ = hub.kill(&session.id);
    }

    #[test]
    fn claude_resume_and_known_id_spawns_skip_recording() {
        let root = tempfile::tempdir().expect("scratch root");
        let db = Arc::new(Database::new(&root.path().join("test.db")).expect("db"));
        let hub = test_hub(&db);
        hub.set_command_override(&stub_sleep(root.path()).to_string_lossy());
        let work = root.path().join("work");
        std::fs::create_dir_all(&work).expect("workdir");
        let mut spawn_req = agent_req("claude", &work.to_string_lossy(), "claude-2");
        // A resume never takes the ambient `--session-id` injection, so the
        // row stays id-less however the machine's registry is configured.
        spawn_req.preserve_args = true;
        let session = hub.spawn(&spawn_req).expect("test spawn");
        let pid = session.pid.expect("the spawned child has a pid");

        let sessions_dir = root.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).expect("sessions dir");
        std::fs::write(
            sessions_dir.join(format!("{pid}.json")),
            r#"{"sessionId":"55555555-5555-5555-8555-555555555555"}"#,
        )
        .expect("pid file");

        let mut resume_req = agent_req("claude", &work.to_string_lossy(), "claude-2");
        resume_req.preserve_args = true;
        record_harness_conversation_with_claude_dir(
            Arc::clone(&db),
            &resume_req,
            &session,
            SystemTime::now(),
            None,
            None,
            Some(sessions_dir.clone()),
        );
        let mut known_req = agent_req("claude", &work.to_string_lossy(), "claude-2");
        known_req.harness_conversation_id = Some("known-id".to_string());
        record_harness_conversation_with_claude_dir(
            Arc::clone(&db),
            &known_req,
            &session,
            SystemTime::now(),
            None,
            None,
            Some(sessions_dir),
        );
        std::thread::sleep(Duration::from_millis(1200));
        assert_eq!(
            db.get_session_harness_conversation_id("claude-2")
                .expect("read id"),
            None,
            "a resume or an injected id must not be polled or recorded"
        );
        let _ = hub.kill(&session.id);
    }
}
