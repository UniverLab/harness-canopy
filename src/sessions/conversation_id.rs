//! Explicit repair of a stored interactive session's `harness_conversation_id`.
//!
//! Resolves a stored non-bridge session by id or exact name (any status, so
//! finished or errored rows can be repaired before resuming), validates the
//! conversation id against the session's CLI (UUID + on-disk existence for
//! `claude`, non-empty without whitespace for other CLIs), clears any stale
//! value, and records the new one through [`Database`].

use std::path::Path;

use crate::db::session::InteractiveSession;
use crate::db::Database;
use crate::domain::models::Cli;
use crate::sessions::claude_conversation::claude_conversation_exists_in;

/// Result of setting a stored interactive session's harness conversation id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetSessionConversationResult {
    pub id: String,
    pub name: String,
    pub cli: String,
    pub old_conversation_id: Option<String>,
    pub new_conversation_id: String,
}

/// Set the `harness_conversation_id` of a stored interactive session using the
/// default `$HOME/.claude/projects` directory when checking Claude transcripts.
pub fn set_session_conversation(
    db: &Database,
    target: &str,
    conversation_id: &str,
) -> Result<SetSessionConversationResult, String> {
    let projects_dir = dirs::home_dir()
        .map(|home| home.join(".claude").join("projects"))
        .unwrap_or_default();
    set_session_conversation_in(db, &projects_dir, target, conversation_id)
}

/// Injectable variant of [`set_session_conversation`] that checks Claude
/// transcripts under `projects_dir`.
pub fn set_session_conversation_in(
    db: &Database,
    projects_dir: &Path,
    target: &str,
    conversation_id: &str,
) -> Result<SetSessionConversationResult, String> {
    let target = target.trim();
    if target.is_empty() {
        return Err("Target session id or name must not be empty.".to_string());
    }
    let conversation_id = conversation_id.trim();
    if conversation_id.is_empty() {
        return Err("Conversation id must not be empty.".to_string());
    }

    let session = resolve_stored_session(db, target)?;
    validate_conversation_id(&session.cli, projects_dir, conversation_id)?;

    let old_conversation_id = session
        .harness_conversation_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string);

    // The setter on `Database` never overwrites an existing value, so clear
    // first before recording the replacement id.
    db.clear_session_harness_conversation_id(&session.id)
        .map_err(|e| e.to_string())?;
    db.set_session_harness_conversation_id(&session.id, conversation_id)
        .map_err(|e| e.to_string())?;

    Ok(SetSessionConversationResult {
        id: session.id,
        name: session.name,
        cli: session.cli,
        old_conversation_id,
        new_conversation_id: conversation_id.to_string(),
    })
}

fn resolve_stored_session(db: &Database, target: &str) -> Result<InteractiveSession, String> {
    if let Some(session) = db.get_hookable_session(target).map_err(|e| e.to_string())? {
        return Ok(session);
    }
    let mut matches = db
        .find_hookable_sessions_by_name(target)
        .map_err(|e| e.to_string())?;
    matches.sort_by(|a, b| a.id.cmp(&b.id));
    match matches.len() {
        0 => Err(format!(
            "No stored interactive session found matching '{target}'."
        )),
        1 => Ok(matches.remove(0)),
        _ => {
            let formatted = matches
                .iter()
                .map(|s| format!("{} ({})", s.name, s.id))
                .collect::<Vec<_>>()
                .join(", ");
            Err(format!(
                "Session name '{target}' is ambiguous; matches: {formatted}."
            ))
        }
    }
}

fn validate_conversation_id(
    cli: &str,
    projects_dir: &Path,
    conversation_id: &str,
) -> Result<(), String> {
    if Cli::from_str(cli).as_str() == "claude" {
        if uuid::Uuid::parse_str(conversation_id).is_err() {
            return Err(format!(
                "Claude conversation id '{conversation_id}' must be a valid UUID."
            ));
        }
        if !claude_conversation_exists_in(projects_dir, conversation_id) {
            return Err(format!(
                "no Claude conversation {conversation_id} exists on disk; run claude --resume in the session's workdir and pick one"
            ));
        }
        return Ok(());
    }
    if conversation_id.chars().any(char::is_whitespace) {
        return Err("Conversation id must not contain whitespace.".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID_A: &str = "11111111-1111-4111-8111-111111111111";
    const UUID_B: &str = "22222222-2222-4222-8222-222222222222";

    fn test_db(dir: &tempfile::TempDir) -> Database {
        Database::new(&dir.path().join("test.db")).unwrap()
    }

    fn add_session(db: &Database, id: &str, name: &str, cli: &str) {
        db.insert_interactive_session(id, name, cli, "/tmp", None, None, "interactive", None)
            .unwrap();
    }

    fn write_claude_transcript(projects_dir: &Path, project: &str, id: &str) {
        let dir = projects_dir.join(project);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{id}.jsonl")), "{}\n").unwrap();
    }

    #[test]
    fn sets_over_empty_id() {
        let dir = tempfile::tempdir().unwrap();
        let db = test_db(&dir);
        let projects = dir.path().join("projects");
        write_claude_transcript(&projects, "proj-a", UUID_A);
        add_session(&db, "s1", "alpha", "claude");

        let res =
            set_session_conversation_in(&db, &projects, "alpha", &format!("  {UUID_A}  ")).unwrap();
        assert_eq!(res.id, "s1");
        assert_eq!(res.name, "alpha");
        assert_eq!(res.cli, "claude");
        assert_eq!(res.old_conversation_id, None);
        assert_eq!(res.new_conversation_id, UUID_A);
        assert_eq!(
            db.get_session_harness_conversation_id("s1").unwrap(),
            Some(UUID_A.to_string())
        );
    }

    #[test]
    fn replaces_wrong_id() {
        let dir = tempfile::tempdir().unwrap();
        let db = test_db(&dir);
        let projects = dir.path().join("projects");
        write_claude_transcript(&projects, "proj-a", UUID_B);
        add_session(&db, "s1", "alpha", "claude");
        db.set_session_harness_conversation_id("s1", UUID_A)
            .unwrap();

        let res = set_session_conversation_in(&db, &projects, "s1", UUID_B).unwrap();
        assert_eq!(res.old_conversation_id, Some(UUID_A.to_string()));
        assert_eq!(res.new_conversation_id, UUID_B);
        assert_eq!(
            db.get_session_harness_conversation_id("s1").unwrap(),
            Some(UUID_B.to_string())
        );
    }

    #[test]
    fn rejects_empty_id() {
        let dir = tempfile::tempdir().unwrap();
        let db = test_db(&dir);
        let projects = dir.path().join("projects");
        add_session(&db, "s1", "alpha", "opencode");

        let err = set_session_conversation_in(&db, &projects, "alpha", "   ").unwrap_err();
        assert!(err.contains("must not be empty"), "{err}");
    }

    #[test]
    fn rejects_non_uuid_for_claude() {
        let dir = tempfile::tempdir().unwrap();
        let db = test_db(&dir);
        let projects = dir.path().join("projects");
        add_session(&db, "s1", "alpha", "claude");

        let err = set_session_conversation_in(&db, &projects, "alpha", "not-a-uuid").unwrap_err();
        assert!(err.contains("UUID"), "{err}");
        assert_eq!(db.get_session_harness_conversation_id("s1").unwrap(), None);
    }

    #[test]
    fn rejects_missing_on_disk_for_claude() {
        let dir = tempfile::tempdir().unwrap();
        let db = test_db(&dir);
        let projects = dir.path().join("projects");
        std::fs::create_dir_all(&projects).unwrap();
        add_session(&db, "s1", "alpha", "claude");

        let err = set_session_conversation_in(&db, &projects, "alpha", UUID_A).unwrap_err();
        assert_eq!(
            err,
            format!(
                "no Claude conversation {UUID_A} exists on disk; run claude --resume in the session's workdir and pick one"
            )
        );
        assert_eq!(db.get_session_harness_conversation_id("s1").unwrap(), None);
    }

    #[test]
    fn rejects_ambiguous_name_listing_sorted_matches() {
        let dir = tempfile::tempdir().unwrap();
        let db = test_db(&dir);
        let projects = dir.path().join("projects");
        add_session(&db, "s2", "dup", "opencode");
        add_session(&db, "s1", "dup", "opencode");

        let err = set_session_conversation_in(&db, &projects, "dup", "ses_123").unwrap_err();
        assert!(err.contains("ambiguous"), "{err}");
        assert!(err.contains("dup (s1), dup (s2)"), "{err}");
    }

    #[test]
    fn accepts_stored_session_that_is_not_live() {
        let dir = tempfile::tempdir().unwrap();
        let db = test_db(&dir);
        let projects = dir.path().join("projects");
        add_session(&db, "s1", "stopped", "opencode");
        db.finish_interactive_session("s1", 0).unwrap();

        let res = set_session_conversation_in(&db, &projects, "stopped", "ses_xyz").unwrap();
        assert_eq!(res.id, "s1");
        assert_eq!(res.new_conversation_id, "ses_xyz");
        assert_eq!(
            db.get_session_harness_conversation_id("s1").unwrap(),
            Some("ses_xyz".to_string())
        );

        // Non-claude sessions also accept resumed rows by id and reject whitespace.
        add_session(&db, "s2", "resumed-one", "codex");
        db.mark_session_resumed("s2").unwrap();
        let err = set_session_conversation_in(&db, &projects, "s2", "bad id").unwrap_err();
        assert!(err.contains("whitespace"), "{err}");
        let res2 = set_session_conversation_in(&db, &projects, "s2", "thread-42").unwrap();
        assert_eq!(res2.new_conversation_id, "thread-42");
    }

    #[test]
    fn rejects_unknown_target_and_bridge_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let db = test_db(&dir);
        let projects = dir.path().join("projects");
        db.insert_interactive_session(
            "b1", "bridge-1", "opencode", "/tmp", None, None, "bridge", None,
        )
        .unwrap();

        let err = set_session_conversation_in(&db, &projects, "missing", "ses_1").unwrap_err();
        assert!(err.contains("No stored interactive session"), "{err}");
        let err_bridge = set_session_conversation_in(&db, &projects, "b1", "ses_1").unwrap_err();
        assert!(
            err_bridge.contains("No stored interactive session"),
            "{err_bridge}"
        );
    }
}
