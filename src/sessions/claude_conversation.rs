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

use crate::db::session::InteractiveSession;
use crate::db::Database;
use crate::domain::models::Cli;

/// How many times the background recorder polls for the session file before
/// giving up (60 * 500 ms = 30 s).
const DISCOVER_ATTEMPTS: u32 = 60;
/// Delay between two discovery polls.
const DISCOVER_DELAY: Duration = Duration::from_millis(500);
/// Polls made when Claude's own picker chooses a conversation for a
/// relaunched session: 900 * 2 s = 30 minutes.
const PICK_ATTEMPTS: u32 = 900;
/// Delay between two picker polls.
const PICK_DELAY: Duration = Duration::from_secs(2);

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

/// Whether Claude has a conversation `id` on disk: a `<id>.jsonl` directly
/// inside any project directory of `$HOME/.claude/projects`.
pub fn claude_conversation_exists(id: &str) -> bool {
    match dirs::home_dir() {
        Some(home) => claude_conversation_exists_in(&home.join(".claude").join("projects"), id),
        None => false,
    }
}

/// [`claude_conversation_exists`] against an injectable projects dir. False
/// for an empty id, an id that is not a UUID, or a missing directory.
pub fn claude_conversation_exists_in(projects_dir: &Path, id: &str) -> bool {
    let id = id.trim();
    if id.is_empty() || uuid::Uuid::parse_str(id).is_err() {
        return false;
    }
    let file = format!("{id}.jsonl");
    let Ok(entries) = std::fs::read_dir(projects_dir) else {
        return false;
    };
    entries
        .flatten()
        .any(|entry| entry.path().join(&file).is_file())
}

/// A stored Claude conversation id is dead when it is absent, blank, or no
/// longer names a conversation on disk. A dead id is never resumed.
pub fn is_dead_claude_id(id: Option<&str>) -> bool {
    match dirs::home_dir() {
        Some(home) => is_dead_claude_id_in(&home.join(".claude").join("projects"), id),
        None => true,
    }
}

/// [`is_dead_claude_id`] against an injectable projects dir.
pub fn is_dead_claude_id_in(projects_dir: &Path, id: Option<&str>) -> bool {
    match id.map(str::trim) {
        None | Some("") => true,
        Some(id) => !claude_conversation_exists_in(projects_dir, id),
    }
}

/// A Claude session whose stored conversation id is dead (absent or not on
/// disk) is relaunched into Claude's picker: the stale id is cleared from the
/// row and from the copy the relaunch carries, so the spawn never re-stores
/// it. Returns the id-less copy, or `None` when nothing was dead.
pub(crate) fn forget_dead_claude_id(
    db: &Database,
    session: &InteractiveSession,
) -> Option<InteractiveSession> {
    if Cli::from_str(&session.cli).as_str() != "claude"
        || !is_dead_claude_id(session.harness_conversation_id.as_deref())
    {
        return None;
    }
    tracing::warn!(
        "Claude session '{}' has a dead conversation id '{}': clearing it and reopening Claude's conversation picker",
        session.name,
        session.harness_conversation_id.as_deref().unwrap_or(""),
    );
    let _ = db.clear_session_harness_conversation_id(&session.id);
    Some(InteractiveSession {
        harness_conversation_id: None,
        ..session.clone()
    })
}

/// Store the conversation that `pid` reports in `<sessions_dir>/<pid>.json`
/// on `session_id`, when that id differs from the stored id, exists on disk,
/// and no other non-bridge row claims it. A previous stored id is cleared
/// first so the no-overwrite setter can store the new one. Returns whether an
/// id was stored.
fn adopt_pid_conversation(
    db: &Database,
    session_id: &str,
    pid: i64,
    dirs: (Option<&Path>, Option<&Path>),
) -> bool {
    let current = db
        .get_session_harness_conversation_id(session_id)
        .ok()
        .flatten();
    crate::sessions::live_conversation_sync::sync_claude_session_by_pid(
        db,
        session_id,
        current.as_deref(),
        pid,
        dirs,
    )
}

/// Learn the conversation a Claude session picked in Claude's own picker:
/// poll every 2 s for up to 30 minutes on a background thread, and store the
/// first existing, unclaimed id that `pid` reports. Stops without storing
/// once the pid is gone, or as soon as the session holds a live id.
pub fn record_picked_conversation(
    db: Arc<Database>,
    session_id: String,
    pid: Option<i64>,
    sessions_dir: Option<PathBuf>,
    projects_dir: Option<PathBuf>,
) {
    std::thread::spawn(move || {
        let Some(pid) = pid.filter(|pid| *pid > 0) else {
            return;
        };
        for _ in 0..PICK_ATTEMPTS {
            let current = db
                .get_session_harness_conversation_id(&session_id)
                .ok()
                .flatten();
            let is_dead = match projects_dir.as_deref() {
                Some(dir) => is_dead_claude_id_in(dir, current.as_deref()),
                None => is_dead_claude_id(current.as_deref()),
            };
            if !is_dead {
                return;
            }
            let dirs = (sessions_dir.as_deref(), projects_dir.as_deref());
            if adopt_pid_conversation(&db, &session_id, pid, dirs) {
                return;
            }
            if !crate::system::process_is_alive(pid) {
                return;
            }
            std::thread::sleep(PICK_DELAY);
        }
    });
}

/// Startup repair: every live, active Claude session whose stored id is dead
/// or differs from what its pid file names adopts the conversation its pid
/// file now names, when that one exists and is unclaimed.
pub fn repair_live_claude_sessions(
    db: &Database,
    sessions_dir: Option<&Path>,
    projects_dir: Option<&Path>,
) {
    let Ok(sessions) = db.get_active_sessions() else {
        return;
    };
    for session in sessions {
        if crate::domain::models::Cli::from_str(&session.cli).as_str() != "claude" {
            continue;
        }
        let Some(pid) = session
            .pid
            .filter(|pid| crate::system::process_is_alive(*pid))
        else {
            continue;
        };
        crate::sessions::live_conversation_sync::sync_claude_session_by_pid(
            db,
            &session.id,
            session.harness_conversation_id.as_deref(),
            pid,
            (sessions_dir, projects_dir),
        );
    }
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

    const ID_A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const ID_B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

    /// A projects dir holding `<id>.jsonl` inside one project subdirectory.
    fn projects_with(id: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("projects");
        let project = dir.path().join("-work-demo");
        std::fs::create_dir_all(&project).expect("project dir");
        std::fs::write(project.join(format!("{id}.jsonl")), "{}\n").expect("jsonl");
        dir
    }

    fn open_db(dir: &Path) -> Arc<Database> {
        Arc::new(Database::new(&dir.join("test.db")).expect("db"))
    }

    fn insert_claude(db: &Database, id: &str, pid: Option<i64>) {
        db.insert_interactive_session(id, id, "claude", "/work", None, pid, "interactive", None)
            .expect("insert");
    }

    #[test]
    fn exists_in_finds_a_conversation_in_a_second_project_dir() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("-first")).expect("first");
        let second = dir.path().join("-second");
        std::fs::create_dir_all(&second).expect("second");
        std::fs::write(second.join(format!("{ID_A}.jsonl")), "{}\n").expect("jsonl");
        assert!(claude_conversation_exists_in(dir.path(), ID_A));
    }

    #[test]
    fn exists_in_rejects_missing_empty_non_uuid_and_missing_dir() {
        let projects = projects_with(ID_A);
        assert!(!claude_conversation_exists_in(projects.path(), ID_B));
        assert!(!claude_conversation_exists_in(projects.path(), ""));
        assert!(!claude_conversation_exists_in(projects.path(), "hello"));
        let gone = projects.path().join("no-such-dir");
        assert!(!claude_conversation_exists_in(&gone, ID_A));
    }

    #[test]
    fn dead_id_covers_absent_blank_and_unknown_ids() {
        assert!(is_dead_claude_id(None));
        assert!(is_dead_claude_id(Some("  ")));
        assert!(is_dead_claude_id(Some(ID_B)));
    }

    #[test]
    fn dead_id_in_distinguishes_a_live_conversation_from_a_dead_one() {
        let projects = projects_with(ID_A);
        assert!(!is_dead_claude_id_in(projects.path(), Some(ID_A)));
        assert!(is_dead_claude_id_in(projects.path(), Some(ID_B)));
        assert!(is_dead_claude_id_in(projects.path(), None));
        assert!(is_dead_claude_id_in(projects.path(), Some("  ")));
        assert!(is_dead_claude_id_in(projects.path(), Some("not-a-uuid")));
    }

    #[test]
    fn adopt_stores_the_pid_conversation_when_it_exists() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = open_db(dir.path());
        insert_claude(&db, "sess-a", None);
        let sessions = tempfile::tempdir().expect("sessions");
        let projects = projects_with(ID_A);
        write_pid_file(
            sessions.path(),
            4001,
            &format!(r#"{{"sessionId":"{ID_A}"}}"#),
        );
        let stored = adopt_pid_conversation(
            &db,
            "sess-a",
            4001,
            (Some(sessions.path()), Some(projects.path())),
        );
        assert!(stored);
        assert_eq!(
            db.get_session_harness_conversation_id("sess-a")
                .expect("read")
                .as_deref(),
            Some(ID_A)
        );
    }

    #[test]
    fn adopt_ignores_an_id_missing_on_disk() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = open_db(dir.path());
        insert_claude(&db, "sess-a", None);
        let sessions = tempfile::tempdir().expect("sessions");
        let projects = projects_with(ID_B);
        write_pid_file(
            sessions.path(),
            4002,
            &format!(r#"{{"sessionId":"{ID_A}"}}"#),
        );
        let stored = adopt_pid_conversation(
            &db,
            "sess-a",
            4002,
            (Some(sessions.path()), Some(projects.path())),
        );
        assert!(!stored);
        assert_eq!(
            db.get_session_harness_conversation_id("sess-a")
                .expect("read"),
            None
        );
    }

    #[test]
    fn adopt_ignores_an_id_claimed_by_another_session() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = open_db(dir.path());
        insert_claude(&db, "sess-owner", None);
        db.set_session_harness_conversation_id("sess-owner", ID_A)
            .expect("claim");
        insert_claude(&db, "sess-a", None);
        let sessions = tempfile::tempdir().expect("sessions");
        let projects = projects_with(ID_A);
        write_pid_file(
            sessions.path(),
            4003,
            &format!(r#"{{"sessionId":"{ID_A}"}}"#),
        );
        let stored = adopt_pid_conversation(
            &db,
            "sess-a",
            4003,
            (Some(sessions.path()), Some(projects.path())),
        );
        assert!(!stored);
        assert_eq!(
            db.get_session_harness_conversation_id("sess-a")
                .expect("read"),
            None
        );
    }

    #[test]
    fn two_claude_sessions_in_one_workdir_keep_their_own_ids() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = open_db(dir.path());
        insert_claude(&db, "sess-a", None);
        insert_claude(&db, "sess-b", None);
        let sessions = tempfile::tempdir().expect("sessions");
        let projects = tempfile::tempdir().expect("projects");
        let project = projects.path().join("-work");
        std::fs::create_dir_all(&project).expect("project");
        std::fs::write(project.join(format!("{ID_A}.jsonl")), "{}\n").expect("a");
        std::fs::write(project.join(format!("{ID_B}.jsonl")), "{}\n").expect("b");
        write_pid_file(
            sessions.path(),
            5001,
            &format!(r#"{{"sessionId":"{ID_A}"}}"#),
        );
        write_pid_file(
            sessions.path(),
            5002,
            &format!(r#"{{"sessionId":"{ID_B}"}}"#),
        );
        let dirs = (Some(sessions.path()), Some(projects.path()));
        assert!(adopt_pid_conversation(&db, "sess-a", 5001, dirs));
        assert!(adopt_pid_conversation(&db, "sess-b", 5002, dirs));
        assert_eq!(
            db.get_session_harness_conversation_id("sess-a")
                .expect("read")
                .as_deref(),
            Some(ID_A)
        );
        assert_eq!(
            db.get_session_harness_conversation_id("sess-b")
                .expect("read")
                .as_deref(),
            Some(ID_B)
        );
    }

    #[test]
    fn picker_recorder_stores_the_chosen_conversation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = open_db(dir.path());
        insert_claude(&db, "sess-p", None);
        let sessions = tempfile::tempdir().expect("sessions");
        let projects = projects_with(ID_A);
        let pid = i64::from(std::process::id());
        write_pid_file(
            sessions.path(),
            pid,
            &format!(r#"{{"sessionId":"{ID_A}"}}"#),
        );
        record_picked_conversation(
            Arc::clone(&db),
            "sess-p".to_string(),
            Some(pid),
            Some(sessions.path().to_path_buf()),
            Some(projects.path().to_path_buf()),
        );
        std::thread::sleep(Duration::from_millis(1200));
        assert_eq!(
            db.get_session_harness_conversation_id("sess-p")
                .expect("read")
                .as_deref(),
            Some(ID_A)
        );
    }

    #[test]
    fn repair_live_claude_sessions_adopts_differing_live_id() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = open_db(dir.path());
        let sessions = tempfile::tempdir().expect("sessions");
        let projects = tempfile::tempdir().expect("projects");
        let project = projects.path().join("-work");
        std::fs::create_dir_all(&project).expect("project");
        std::fs::write(project.join(format!("{ID_A}.jsonl")), "{}\n").expect("a");
        std::fs::write(project.join(format!("{ID_B}.jsonl")), "{}\n").expect("b");

        let pid = i64::from(std::process::id());
        insert_claude(&db, "sess-live", Some(pid));
        db.set_session_harness_conversation_id("sess-live", ID_A)
            .expect("store initial live id");
        write_pid_file(
            sessions.path(),
            pid,
            &format!(r#"{{"sessionId":"{ID_B}"}}"#),
        );

        repair_live_claude_sessions(&db, Some(sessions.path()), Some(projects.path()));

        assert_eq!(
            db.get_session_harness_conversation_id("sess-live")
                .expect("read")
                .as_deref(),
            Some(ID_B)
        );
    }
}
