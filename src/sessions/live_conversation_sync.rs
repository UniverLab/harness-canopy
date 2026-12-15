//! Periodic and shutdown sync of live sessions' `harness_conversation_id`.
//!
//! Live Claude sessions can switch conversations via `/resume` (updating
//! `~/.claude/sessions/<pid>.json`) and live Antigravity sessions can acquire
//! or switch their `presence/<uuid>.lock` / `conversations/<uuid>.db` fd after
//! the initial 30 s startup recorder gives up. Syncing from the running
//! process keeps SQLite aligned so the next daemon restart resumes the
//! conversation the session was actually on.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::db::session::InteractiveSession;
use crate::db::Database;
use crate::domain::models::Cli;
use crate::sessions::antigravity_conversation::{
    default_antigravity_dir, discover_conversation_by_pid as discover_antigravity_by_pid,
    list_conversations_in,
};
use crate::sessions::claude_conversation::{
    claude_conversation_exists, claude_conversation_exists_in,
    discover_conversation_by_pid as discover_claude_by_pid,
    discover_conversation_by_pid_in as discover_claude_by_pid_in,
};

/// Interval between live-session conversation id sync passes (under the
/// 1-minute freshness target).
const SYNC_INTERVAL: Duration = Duration::from_secs(60);

/// Spawn the daemon's periodic 60 s live-conversation sync task.
/// Returns a [`CancellationToken`] that stops the loop during shutdown.
pub fn spawn_periodic_sync(db: Arc<Database>) -> CancellationToken {
    let cancel = CancellationToken::new();
    let cancel_run = cancel.clone();
    tokio::spawn(async move {
        let mut ticker =
            tokio::time::interval_at(tokio::time::Instant::now() + SYNC_INTERVAL, SYNC_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = cancel_run.cancelled() => break,
                _ = ticker.tick() => {
                    let sync_db = Arc::clone(&db);
                    if let Err(e) = tokio::task::spawn_blocking(move || {
                        sync_live_conversation_ids(&sync_db);
                    })
                    .await
                    {
                        tracing::warn!("live conversation sync task panicked: {e}");
                    }
                }
            }
        }
    });
    cancel
}

/// Sync every live active Claude and Antigravity session's stored
/// `harness_conversation_id` against its running process using default
/// harness directories.
pub fn sync_live_conversation_ids(db: &Database) {
    sync_live_conversation_ids_in(db, None, None, None);
}

/// Injectable variant of [`sync_live_conversation_ids`] (`None` = default dirs).
pub fn sync_live_conversation_ids_in(
    db: &Database,
    claude_sessions: Option<&Path>,
    claude_projects: Option<&Path>,
    antigravity_dir: Option<&Path>,
) {
    let Ok(sessions) = db.get_active_sessions() else {
        return;
    };
    for session in &sessions {
        let Some(pid) = session
            .pid
            .filter(|pid| crate::system::process_is_alive(*pid))
        else {
            continue;
        };
        match Cli::from_str(&session.cli).as_str() {
            "claude" => {
                sync_claude_session_by_pid(
                    db,
                    &session.id,
                    session.harness_conversation_id.as_deref(),
                    pid,
                    (claude_sessions, claude_projects),
                );
            }
            "antigravity" => {
                sync_antigravity_session(db, session, pid, antigravity_dir);
            }
            _ => {}
        }
    }
}

/// Sync one Claude session from `<sessions_dir>/<pid>.json` (or the default
/// sessions dir when `None`), verifying existence under `projects_dir` (or
/// the default projects dir) and non-ownership by other rows.
pub(crate) fn sync_claude_session_by_pid(
    db: &Database,
    session_id: &str,
    stored: Option<&str>,
    pid: i64,
    dirs: (Option<&Path>, Option<&Path>),
) -> bool {
    let (sessions_dir, projects_dir) = dirs;
    let found = match sessions_dir {
        Some(dir) => discover_claude_by_pid_in(dir, pid),
        None => discover_claude_by_pid(pid),
    };
    let Some(found) = found else {
        return false;
    };
    if normalized_id(stored) == Some(found.as_str()) {
        return false;
    }
    let exists = match projects_dir {
        Some(dir) => claude_conversation_exists_in(dir, &found),
        None => claude_conversation_exists(&found),
    };
    if !exists {
        return false;
    }
    adopt_verified_conversation_id(db, session_id, stored, &found)
}

fn sync_antigravity_session(
    db: &Database,
    session: &InteractiveSession,
    pid: i64,
    antigravity_dir: Option<&Path>,
) -> bool {
    let Some(found) = discover_antigravity_by_pid(pid) else {
        return false;
    };
    let stored = session.harness_conversation_id.as_deref();
    if normalized_id(stored) == Some(found.as_str()) {
        return false;
    }
    let dir: PathBuf = match antigravity_dir {
        Some(dir) => dir.to_path_buf(),
        None => match default_antigravity_dir() {
            Some(dir) => dir,
            None => return false,
        },
    };
    if !antigravity_conversation_exists_in(&dir, &found) {
        return false;
    }
    adopt_verified_conversation_id(db, &session.id, stored, &found)
}

fn antigravity_conversation_exists_in(dir: &Path, id: &str) -> bool {
    let id = id.trim();
    if id.is_empty() || uuid::Uuid::parse_str(id).is_err() {
        return false;
    }
    if dir.join("conversations").join(format!("{id}.db")).is_file() {
        return true;
    }
    list_conversations_in(dir, None, &HashSet::new())
        .iter()
        .any(|conv| conv.uuid == id)
}

fn normalized_id(id: Option<&str>) -> Option<&str> {
    id.map(str::trim).filter(|value| !value.is_empty())
}

/// Replace `session_id`'s stored conversation id with `found` when `found` is
/// a valid UUID differing from `stored` and not claimed by another row
/// (`list_claimed_harness_conversation_ids` minus `stored`).
pub(crate) fn adopt_verified_conversation_id(
    db: &Database,
    session_id: &str,
    stored: Option<&str>,
    found: &str,
) -> bool {
    let found = found.trim();
    if uuid::Uuid::parse_str(found).is_err() {
        return false;
    }
    let current = normalized_id(stored);
    if current == Some(found) {
        return false;
    }
    let mut claimed = db
        .list_claimed_harness_conversation_ids()
        .unwrap_or_default();
    if let Some(own) = current {
        claimed.remove(own);
    }
    if claimed.contains(found) {
        return false;
    }
    // `set_session_harness_conversation_id` never overwrites a non-empty value,
    // so clear the previous id first before storing the replacement.
    let _ = db.clear_session_harness_conversation_id(session_id);
    db.set_session_harness_conversation_id(session_id, found)
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID_A: &str = "11111111-1111-4111-8111-111111111111";
    const ID_B: &str = "22222222-2222-4222-8222-222222222222";
    const ID_C: &str = "33333333-3333-4333-8333-333333333333";

    fn open_db(dir: &Path) -> Database {
        Database::new(&dir.join("test.db")).expect("open test db")
    }

    fn insert_session(
        db: &Database,
        id: &str,
        cli: &str,
        pid: Option<i64>,
        stored_id: Option<&str>,
    ) {
        db.insert_interactive_session(id, id, cli, "/work", None, pid, "interactive", None)
            .expect("insert session");
        if let Some(conv_id) = stored_id {
            db.set_session_harness_conversation_id(id, conv_id)
                .expect("set conversation id");
        }
    }

    fn write_claude_pid_file(sessions_dir: &Path, pid: i64, body: &str) {
        std::fs::write(sessions_dir.join(format!("{pid}.json")), body).expect("write pid file");
    }

    fn write_claude_transcript(projects_dir: &Path, id: &str) {
        let project = projects_dir.join("-work-demo");
        std::fs::create_dir_all(&project).expect("create project dir");
        std::fs::write(project.join(format!("{id}.jsonl")), "{}\n").expect("write transcript");
    }

    #[test]
    fn claude_resume_change_is_adopted() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = open_db(dir.path());
        let sessions = dir.path().join("sessions");
        let projects = dir.path().join("projects");
        std::fs::create_dir_all(&sessions).expect("sessions");
        write_claude_transcript(&projects, ID_A);
        write_claude_transcript(&projects, ID_B);

        let pid = i64::from(std::process::id());
        insert_session(&db, "sess-claude", "claude", Some(pid), Some(ID_A));
        write_claude_pid_file(&sessions, pid, &format!(r#"{{"sessionId":"{ID_B}"}}"#));

        sync_live_conversation_ids_in(&db, Some(&sessions), Some(&projects), None);

        assert_eq!(
            db.get_session_harness_conversation_id("sess-claude")
                .expect("read")
                .as_deref(),
            Some(ID_B)
        );
    }

    #[test]
    fn claude_resume_missing_on_disk_keeps_stored_id() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = open_db(dir.path());
        let sessions = dir.path().join("sessions");
        let projects = dir.path().join("projects");
        std::fs::create_dir_all(&sessions).expect("sessions");
        write_claude_transcript(&projects, ID_A);

        let pid = i64::from(std::process::id());
        insert_session(&db, "sess-claude", "claude", Some(pid), Some(ID_A));
        write_claude_pid_file(&sessions, pid, &format!(r#"{{"sessionId":"{ID_B}"}}"#));

        sync_live_conversation_ids_in(&db, Some(&sessions), Some(&projects), None);

        assert_eq!(
            db.get_session_harness_conversation_id("sess-claude")
                .expect("read")
                .as_deref(),
            Some(ID_A)
        );
    }

    #[test]
    fn same_id_performs_no_write() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = open_db(dir.path());
        let sessions = dir.path().join("sessions");
        let projects = dir.path().join("projects");
        std::fs::create_dir_all(&sessions).expect("sessions");
        std::fs::create_dir_all(&projects).expect("projects");

        let pid = i64::from(std::process::id());
        insert_session(&db, "sess-same", "claude", Some(pid), Some(ID_A));
        write_claude_pid_file(&sessions, pid, &format!(r#"{{"sessionId":"{ID_A}"}}"#));

        let wrote = sync_claude_session_by_pid(
            &db,
            "sess-same",
            Some(ID_A),
            pid,
            (Some(&sessions), Some(&projects)),
        );
        assert!(!wrote, "unchanged id must not trigger a write");

        sync_live_conversation_ids_in(&db, Some(&sessions), Some(&projects), None);
        assert_eq!(
            db.get_session_harness_conversation_id("sess-same")
                .expect("read")
                .as_deref(),
            Some(ID_A)
        );
    }

    #[test]
    fn malformed_missing_or_non_uuid_pid_file_keeps_stored_id() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = open_db(dir.path());
        let sessions = dir.path().join("sessions");
        let projects = dir.path().join("projects");
        std::fs::create_dir_all(&sessions).expect("sessions");
        write_claude_transcript(&projects, ID_A);

        let pid = i64::from(std::process::id());
        insert_session(&db, "sess-keep", "claude", Some(pid), Some(ID_A));

        sync_live_conversation_ids_in(&db, Some(&sessions), Some(&projects), None);
        assert_eq!(
            db.get_session_harness_conversation_id("sess-keep")
                .expect("read")
                .as_deref(),
            Some(ID_A)
        );

        write_claude_pid_file(&sessions, pid, "{not valid json");
        sync_live_conversation_ids_in(&db, Some(&sessions), Some(&projects), None);
        assert_eq!(
            db.get_session_harness_conversation_id("sess-keep")
                .expect("read")
                .as_deref(),
            Some(ID_A)
        );

        write_claude_pid_file(&sessions, pid, r#"{"sessionId":"not-a-uuid"}"#);
        sync_live_conversation_ids_in(&db, Some(&sessions), Some(&projects), None);
        assert_eq!(
            db.get_session_harness_conversation_id("sess-keep")
                .expect("read")
                .as_deref(),
            Some(ID_A)
        );
    }

    #[test]
    fn id_claimed_by_another_row_is_skipped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = open_db(dir.path());
        let sessions = dir.path().join("sessions");
        let projects = dir.path().join("projects");
        std::fs::create_dir_all(&sessions).expect("sessions");
        write_claude_transcript(&projects, ID_A);
        write_claude_transcript(&projects, ID_B);

        let pid = i64::from(std::process::id());
        insert_session(&db, "sess-owner", "claude", None, Some(ID_B));
        insert_session(&db, "sess-live", "claude", Some(pid), Some(ID_A));
        write_claude_pid_file(&sessions, pid, &format!(r#"{{"sessionId":"{ID_B}"}}"#));

        sync_live_conversation_ids_in(&db, Some(&sessions), Some(&projects), None);

        assert_eq!(
            db.get_session_harness_conversation_id("sess-live")
                .expect("read")
                .as_deref(),
            Some(ID_A),
            "must never steal an id owned by another session"
        );
    }

    #[test]
    fn dead_pid_and_other_harnesses_are_skipped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = open_db(dir.path());
        let sessions = dir.path().join("sessions");
        let projects = dir.path().join("projects");
        std::fs::create_dir_all(&sessions).expect("sessions");
        write_claude_transcript(&projects, ID_A);
        write_claude_transcript(&projects, ID_B);

        let mut dead_child = std::process::Command::new("true")
            .spawn()
            .expect("spawn true");
        let dead_pid = i64::from(dead_child.id());
        let _ = dead_child.wait();

        insert_session(&db, "sess-dead", "claude", Some(dead_pid), Some(ID_A));
        write_claude_pid_file(&sessions, dead_pid, &format!(r#"{{"sessionId":"{ID_B}"}}"#));

        let live_pid = i64::from(std::process::id());
        insert_session(
            &db,
            "sess-opencode",
            "opencode",
            Some(live_pid),
            Some("ses_keep"),
        );
        write_claude_pid_file(&sessions, live_pid, &format!(r#"{{"sessionId":"{ID_B}"}}"#));

        sync_live_conversation_ids_in(&db, Some(&sessions), Some(&projects), None);

        assert_eq!(
            db.get_session_harness_conversation_id("sess-dead")
                .expect("read dead")
                .as_deref(),
            Some(ID_A)
        );
        assert_eq!(
            db.get_session_harness_conversation_id("sess-opencode")
                .expect("read opencode")
                .as_deref(),
            Some("ses_keep")
        );
    }

    #[cfg(target_os = "linux")]
    struct FdSwitchChild {
        child: std::process::Child,
        stdin: std::process::ChildStdin,
        stdout: std::io::BufReader<std::process::ChildStdout>,
    }

    #[cfg(target_os = "linux")]
    impl FdSwitchChild {
        fn spawn(first: &Path, second: &Path, third: &Path) -> Self {
            use std::io::BufRead as _;
            use std::process::{Command, Stdio};

            let script = concat!(
                "exec 3< \"$1\"; echo ready; ",
                "read -r _; exec 3< \"$2\"; echo switched1; ",
                "read -r _; exec 3< \"$3\"; echo switched2; ",
                "read -r _"
            );
            let mut child = Command::new("sh")
                .arg("-c")
                .arg(script)
                .arg("sh")
                .arg(first)
                .arg(second)
                .arg(third)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .expect("spawn fd switch helper");
            let stdin = child.stdin.take().expect("stdin");
            let mut stdout = std::io::BufReader::new(child.stdout.take().expect("stdout"));
            let mut line = String::new();
            stdout.read_line(&mut line).expect("read ready");
            assert_eq!(line.trim(), "ready");
            Self {
                child,
                stdin,
                stdout,
            }
        }

        fn advance(&mut self, expected: &str) {
            use std::io::{BufRead as _, Write as _};
            writeln!(self.stdin, "next").expect("write next");
            self.stdin.flush().expect("flush");
            let mut line = String::new();
            self.stdout.read_line(&mut line).expect("read ack");
            assert_eq!(line.trim(), expected);
        }

        fn pid(&self) -> i64 {
            i64::from(self.child.id())
        }
    }

    #[cfg(target_os = "linux")]
    impl Drop for FdSwitchChild {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn antigravity_fd_change_adopted_from_null_and_previous_id() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = open_db(dir.path());
        let agy_dir = dir.path().join("agy");
        let presence_dir = agy_dir.join("presence");
        let convs_dir = agy_dir.join("conversations");
        std::fs::create_dir_all(&presence_dir).expect("presence");
        std::fs::create_dir_all(&convs_dir).expect("convs");

        let lock_a = presence_dir.join(format!("{ID_A}.lock"));
        let lock_b = presence_dir.join(format!("{ID_B}.lock"));
        let lock_c = presence_dir.join(format!("{ID_C}.lock"));
        std::fs::write(&lock_a, b"").expect("lock a");
        std::fs::write(&lock_b, b"").expect("lock b");
        std::fs::write(&lock_c, b"").expect("lock c");
        std::fs::write(
            agy_dir.join("history.jsonl"),
            format!(r#"{{"timestamp":1000,"conversationId":"{ID_A}"}}"#),
        )
        .expect("history");
        std::fs::write(convs_dir.join(format!("{ID_B}.db")), b"").expect("db b");

        let mut helper = FdSwitchChild::spawn(&lock_a, &lock_b, &lock_c);
        insert_session(&db, "sess-agy", "antigravity", Some(helper.pid()), None);

        sync_live_conversation_ids_in(&db, None, None, Some(&agy_dir));
        assert_eq!(
            db.get_session_harness_conversation_id("sess-agy")
                .expect("read a")
                .as_deref(),
            Some(ID_A)
        );

        helper.advance("switched1");
        sync_live_conversation_ids_in(&db, None, None, Some(&agy_dir));
        assert_eq!(
            db.get_session_harness_conversation_id("sess-agy")
                .expect("read b")
                .as_deref(),
            Some(ID_B)
        );

        // ID_C exists in neither conversations/<id>.db nor history.jsonl.
        helper.advance("switched2");
        sync_live_conversation_ids_in(&db, None, None, Some(&agy_dir));
        assert_eq!(
            db.get_session_harness_conversation_id("sess-agy")
                .expect("read kept b")
                .as_deref(),
            Some(ID_B)
        );
    }
}
