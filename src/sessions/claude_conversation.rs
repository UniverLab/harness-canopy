//! Claude harness conversation discovery: map a freshly spawned interactive
//! Claude session back to its own conversation id, so a later restart
//! resumes *that* conversation (`claude --resume <id>`) instead of opening
//! the harness's conversation picker (bare `--resume`).
//!
//! Verified from the observed failure: Claude writes
//! `~/.claude/sessions/<pid>.json` with the field `sessionId` (the
//! conversation id of that process) — the same PID discovery antigravity
//! already uses (`src/sessions/antigravity_conversation.rs`).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::db::Database;

/// How many times the background recorder polls for the session file before
/// giving up (60 * 500 ms = 30 s).
const DISCOVER_ATTEMPTS: u32 = 60;
/// Delay between two discovery polls.
const DISCOVER_DELAY: Duration = Duration::from_millis(500);

#[derive(serde::Deserialize)]
struct ClaudeSessionFile {
    #[serde(default, rename = "sessionId")]
    session_id: Option<String>,
}

/// Default Claude sessions directory: `$HOME/.claude/sessions`.
pub fn default_claude_sessions_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|home| home.join(".claude").join("sessions"))
}

/// The Claude conversation id for `pid`: `<sessions_dir>/<pid>.json`'s
/// `sessionId`, when it parses as a UUID. `None` for `pid <= 0`, a missing
/// or unreadable file, malformed JSON, or a non-UUID `sessionId`.
pub fn discover_conversation_by_pid_in(sessions_dir: &Path, pid: i64) -> Option<String> {
    if pid <= 0 {
        return None;
    }
    let body = std::fs::read_to_string(sessions_dir.join(format!("{pid}.json"))).ok()?;
    let file: ClaudeSessionFile = serde_json::from_str(&body).ok()?;
    let id = file.session_id?.trim().to_string();
    uuid::Uuid::parse_str(&id).ok()?;
    Some(id)
}

/// [`discover_conversation_by_pid_in`] against the default sessions dir.
pub fn discover_conversation_by_pid(pid: i64) -> Option<String> {
    let dir = default_claude_sessions_dir()?;
    discover_conversation_by_pid_in(&dir, pid)
}

/// Record the harness conversation id of a freshly spawned Claude session:
/// poll every 500 ms for up to 30 s on a background thread for
/// `<dir>/<pid>.json`, then store the first unclaimed id found. A session
/// that already carries an id (or whose pid is gone) is left alone.
/// Best-effort — an undiscoverable session simply keeps its NULL id.
pub fn record_fresh_conversation(
    db: Arc<Database>,
    session_id: String,
    pid: Option<i64>,
    dir_override: Option<PathBuf>,
) {
    std::thread::spawn(move || {
        let Some(pid) = pid.filter(|pid| *pid > 0) else {
            return;
        };
        for _ in 0..DISCOVER_ATTEMPTS {
            if db
                .get_session_harness_conversation_id(&session_id)
                .ok()
                .flatten()
                .is_some()
            {
                return;
            }
            let found = match &dir_override {
                Some(dir) => discover_conversation_by_pid_in(dir, pid),
                None => discover_conversation_by_pid(pid),
            };
            if let Some(id) = found {
                record_unclaimed_conversation_id(&db, &session_id, &id);
                return;
            }
            if !crate::system::process_is_alive(pid) {
                return;
            }
            std::thread::sleep(DISCOVER_DELAY);
        }
    });
}

/// Bind `id` to `session_id` only if no non-bridge session row in the DB has
/// already claimed `id`.
fn record_unclaimed_conversation_id(db: &Database, session_id: &str, id: &str) {
    let claimed = db
        .list_claimed_harness_conversation_ids()
        .unwrap_or_default();
    if claimed.contains(id) {
        return;
    }
    let _ = db.set_session_harness_conversation_id(session_id, id);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_pid_file(dir: &Path, pid: i64, body: &str) {
        std::fs::write(dir.join(format!("{pid}.json")), body).expect("write pid file");
    }

    #[test]
    fn valid_file_returns_the_session_id() {
        let dir = tempfile::tempdir().expect("tempdir");
        let id = "11111111-1111-4111-8111-111111111111";
        write_pid_file(dir.path(), 1234, &format!(r#"{{"sessionId":"{id}"}}"#));
        assert_eq!(
            discover_conversation_by_pid_in(dir.path(), 1234).as_deref(),
            Some(id)
        );
    }

    #[test]
    fn missing_file_returns_none() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(discover_conversation_by_pid_in(dir.path(), 9999), None);
    }

    #[test]
    fn malformed_json_returns_none() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_pid_file(dir.path(), 1234, "not json at all");
        assert_eq!(discover_conversation_by_pid_in(dir.path(), 1234), None);
    }

    #[test]
    fn non_uuid_session_id_returns_none() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_pid_file(dir.path(), 1234, r#"{"sessionId":"hello"}"#);
        assert_eq!(discover_conversation_by_pid_in(dir.path(), 1234), None);
    }

    #[test]
    fn non_positive_pid_returns_none() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(discover_conversation_by_pid_in(dir.path(), 0), None);
        assert_eq!(discover_conversation_by_pid_in(dir.path(), -1), None);
    }

    #[test]
    fn recorder_never_overwrites_a_recorded_id() {
        use crate::db::Database;
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Arc::new(Database::new(&dir.path().join("test.db")).expect("db"));
        db.insert_interactive_session(
            "sess-1",
            "one",
            "claude",
            "/work",
            None,
            None,
            "interactive",
            None,
        )
        .expect("insert");
        db.set_session_harness_conversation_id("sess-1", "conv-first")
            .expect("set first");
        let sessions_dir = tempfile::tempdir().expect("sessions dir");
        let other = "22222222-2222-4222-8222-222222222222";
        // The live current-process pid forces the recorder past the
        // process-liveness check: only the already-recorded-id guard keeps
        // `conv-first` in place.
        let pid = i64::from(std::process::id());
        write_pid_file(
            sessions_dir.path(),
            pid,
            &format!(r#"{{"sessionId":"{other}"}}"#),
        );
        record_fresh_conversation(
            Arc::clone(&db),
            "sess-1".to_string(),
            Some(pid),
            Some(sessions_dir.path().to_path_buf()),
        );
        std::thread::sleep(Duration::from_millis(1200));
        assert_eq!(
            db.get_session_harness_conversation_id("sess-1")
                .expect("read")
                .as_deref(),
            Some("conv-first")
        );
    }
}
