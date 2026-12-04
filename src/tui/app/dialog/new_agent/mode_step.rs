//! The Mode step of the new-session dialog (CT34): the form collects type,
//! harness, directory and the rest; this step only asks New session or
//! Resume a session. Pure state transitions — the key handling lives in
//! [`crate::tui::event::new_agent_mode_step`].

use std::collections::HashSet;
use std::path::Path;

use crate::db::session::InteractiveSession;
use crate::db::Database;
use crate::tui::app::dialog::new_agent::{DialogStep, NewAgentDialog, NewTaskMode, NewTaskType};

/// New session row on the Mode step.
pub(crate) const NEW_ROW: usize = 0;
/// Resume a session row on the Mode step.
pub(crate) const RESUME_ROW: usize = 1;
/// Total choice rows on the Mode step.
pub(crate) const MODE_ROW_COUNT: usize = 2;

/// The Mode step follows an Interactive form in create mode, and only then:
/// Terminal and Background types and edit mode go straight
/// from the form to today's launch path (FR 2).
pub(crate) fn can_open_mode_step(dialog: &NewAgentDialog) -> bool {
    matches!(dialog.task_type, NewTaskType::Interactive) && !dialog.is_edit_mode()
}

/// Enter the Mode step with the resumable sessions carried over from the DB.
/// Any stale resume state from a previous pass is cleared and the choice
/// resets to `New session`.
#[cfg(test)]
pub(crate) fn open_mode_step(dialog: &mut NewAgentDialog, sessions: Vec<InteractiveSession>) {
    open_mode_step_with(dialog, sessions, &HashSet::new(), None);
}

/// Enter the Mode step with resumable DB sessions plus, for `antigravity`,
/// on-disk conversation UUIDs discovered under `agy_dir` excluding any UUID
/// already claimed by a live Canopy session (`live_claimed`).
pub(crate) fn open_mode_step_with(
    dialog: &mut NewAgentDialog,
    sessions: Vec<InteractiveSession>,
    live_claimed: &HashSet<String>,
    agy_dir: Option<&Path>,
) {
    dialog.task_mode = NewTaskMode::Interactive;
    dialog.reset_resume_choice();
    dialog.selected_session = None;
    dialog.session_picker_open = false;
    dialog.mode_candidates = filter_candidates(dialog, sessions, live_claimed, agy_dir);
    dialog.mode_index = NEW_ROW;
    dialog.step = DialogStep::Mode;
}

/// Conversation UUIDs currently attached to `active` non-bridge sessions so the
/// Resume picker never lets a second live session attach to the same UUID.
pub(crate) fn live_claimed_conversation_ids(db: &Database) -> HashSet<String> {
    db.get_active_sessions()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|s| s.harness_conversation_id)
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
        .collect()
}

/// Sessions resumable for the harness and directory chosen on Step 2/Step 1:
/// finished (`status != "active"` and not live in the hub), ordered by
/// `started_at DESC`, deduplicated by non-empty `harness_conversation_id`
/// (keeping the newest row), and capped at 20.
///
/// For `antigravity`, id-less and live-claimed DB rows are dropped and
/// on-disk conversations from `agy_dir` are merged so the user always picks
/// an explicit UUID rather than falling back to global `--continue`.
fn filter_candidates(
    dialog: &NewAgentDialog,
    sessions: Vec<InteractiveSession>,
    live_claimed: &HashSet<String>,
    agy_dir: Option<&Path>,
) -> Vec<InteractiveSession> {
    let harness = dialog.selected_cli().as_str().to_string();
    let is_antigravity = harness == "antigravity";
    // Without `session_resume_cmd` (`--conversation <uuid>`) antigravity has
    // no safe resume at all: `resume_args` (`--continue`) is global and
    // banned, so the picker must stay empty rather than offer dead rows.
    if is_antigravity && !dialog.has_session_resume_cmd() {
        return Vec::new();
    }
    let dir = dialog.working_dir.trim_end_matches('/').to_string();
    let current_boot_id = crate::system::boot_id();

    let mut filtered: Vec<InteractiveSession> = sessions
        .into_iter()
        .filter(|session| {
            is_candidate_session(
                session,
                &harness,
                &dir,
                current_boot_id.as_deref(),
                is_antigravity,
                live_claimed,
            )
        })
        .collect();

    if is_antigravity {
        if let Some(agy_dir) = agy_dir {
            append_antigravity_disk_conversations(
                &mut filtered,
                agy_dir,
                &dialog.working_dir,
                live_claimed,
            );
        }
    }

    filtered.sort_by(|a, b| b.started_at.cmp(&a.started_at));

    let mut seen_conv_ids = HashSet::new();
    filtered.retain(|session| {
        let Some(conv_id) = session
            .harness_conversation_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            return true;
        };
        seen_conv_ids.insert(conv_id.to_string())
    });

    filtered.truncate(20);
    filtered
}

fn is_candidate_session(
    session: &InteractiveSession,
    harness: &str,
    dir: &str,
    current_boot_id: Option<&str>,
    is_antigravity: bool,
    live_claimed: &HashSet<String>,
) -> bool {
    if session.status == "active"
        || crate::system::session_process_is_live(
            session.pid,
            session.boot_id.as_deref(),
            current_boot_id,
        )
        || session.cli != harness
        || session.working_dir.trim_end_matches('/') != dir
    {
        return false;
    }
    if !is_antigravity {
        return true;
    }
    let Some(conv_id) = session
        .harness_conversation_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    else {
        return false;
    };
    !live_claimed.contains(conv_id)
}

fn append_antigravity_disk_conversations(
    filtered: &mut Vec<InteractiveSession>,
    agy_dir: &Path,
    working_dir: &str,
    live_claimed: &HashSet<String>,
) {
    let conversations = crate::sessions::antigravity_conversation::list_conversations_in(
        agy_dir,
        Some(working_dir),
        live_claimed,
    );
    for conv in conversations {
        let name = conv
            .title
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| conv.uuid.clone());
        filtered.push(InteractiveSession {
            id: format!("agy:{}", conv.uuid),
            name,
            cli: "antigravity".to_string(),
            working_dir: conv.workspace.unwrap_or_else(|| working_dir.to_string()),
            args: None,
            started_at: format_epoch_ms(conv.timestamp_ms),
            status: "completed".to_string(),
            session_type: "interactive".to_string(),
            pid: None,
            boot_id: None,
            harness_conversation_id: Some(conv.uuid),
        });
    }
}

fn format_epoch_ms(timestamp_ms: i64) -> String {
    if timestamp_ms <= 0 {
        return String::new();
    }
    chrono::DateTime::from_timestamp_millis(timestamp_ms)
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .unwrap_or_default()
}

/// Whether the Mode step's Resume row has nothing to offer: no native
/// candidates, no CLI-owned session list, and no `session_resume_cmd`
/// (which always offers `"other…"`). For `antigravity`, `"other…"` /
/// `--continue` is disabled, so empty candidates means nothing to resume.
pub(crate) fn resume_row_is_empty(dialog: &NewAgentDialog) -> bool {
    if dialog.selected_cli().as_str() == "antigravity" {
        return dialog.mode_candidates.is_empty();
    }
    dialog.mode_candidates.is_empty()
        && !dialog.has_cli_session_list()
        && !dialog.has_session_resume_cmd()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, cli: &str, working_dir: &str) -> InteractiveSession {
        InteractiveSession {
            id: id.to_string(),
            name: format!("session-{id}"),
            cli: cli.to_string(),
            working_dir: working_dir.to_string(),
            args: None,
            started_at: "2026-10-01T09:00:00Z".to_string(),
            status: "completed".to_string(),
            session_type: "interactive".to_string(),
            pid: None,
            boot_id: None,
            harness_conversation_id: None,
        }
    }

    fn interactive_dialog(dir: &str) -> NewAgentDialog {
        let mut d = NewAgentDialog::new(Some(dir));
        d.task_type = NewTaskType::Interactive;
        d.available_clis = vec![
            crate::domain::models::Cli::new("claude"),
            crate::domain::models::Cli::new("codex"),
        ];
        d.cli_configs = vec![None, None];
        d.cli_index = 0;
        d.working_dir = dir.to_string();
        d
    }

    #[test]
    fn opens_only_for_interactive_create_mode() {
        let mut d = interactive_dialog("/tmp/proj");
        assert!(can_open_mode_step(&d));

        d.task_type = NewTaskType::Terminal;
        assert!(!can_open_mode_step(&d), "Terminal skips the step");

        d.task_type = NewTaskType::Background;
        assert!(!can_open_mode_step(&d), "Background skips the step");

        d.task_type = NewTaskType::Interactive;
        d.edit_id = Some("agent-1".to_string());
        assert!(!can_open_mode_step(&d), "edit mode skips the step");
    }

    #[test]
    fn opens_step_filtered_to_harness_and_directory() {
        let mut d = interactive_dialog("/tmp/proj");
        let sessions = vec![
            session("s1", "claude", "/tmp/proj"),
            session("s2", "claude", "/tmp/proj/"), // trailing slash is equal
            session("s3", "codex", "/tmp/proj"),   // other harness
            session("s4", "claude", "/tmp/other"), // other directory
        ];

        open_mode_step(&mut d, sessions);

        assert_eq!(d.step, DialogStep::Mode);
        let ids: Vec<&str> = d.mode_candidates.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["s1", "s2"], "exactly the two matching sessions");
        assert_eq!(d.mode_index, NEW_ROW, "choice starts on New session");
        assert_eq!(d.task_mode, NewTaskMode::Interactive);
    }

    #[test]
    fn reentering_the_step_resets_stale_resume_state() {
        let mut d = interactive_dialog("/tmp/proj");
        open_mode_step(&mut d, vec![]);
        d.task_mode = NewTaskMode::Resume;
        d.selected_session = Some(("stale".into(), "stale".into()));
        d.session_picker_open = true;
        d.step = DialogStep::AgentOptions;

        open_mode_step(&mut d, vec![session("s1", "claude", "/tmp/proj")]);

        assert_eq!(d.task_mode, NewTaskMode::Interactive);
        assert!(d.selected_session.is_none());
        assert!(!d.session_picker_open);
        assert!(d.session_resume_picker.is_none());
    }

    #[test]
    fn resume_row_is_empty_without_candidates_or_cli_list() {
        let mut d = interactive_dialog("/tmp/proj");
        open_mode_step(&mut d, vec![session("s1", "codex", "/tmp/proj")]);
        assert!(
            resume_row_is_empty(&d),
            "no candidate for the chosen harness and no CLI list"
        );

        open_mode_step(&mut d, vec![session("s2", "claude", "/tmp/proj")]);
        assert!(!resume_row_is_empty(&d));
    }

    #[test]
    fn candidates_are_sorted_newest_first_deduped_by_conv_id_and_capped_at_20() {
        let mut d = interactive_dialog("/tmp/proj");
        let mut sessions = Vec::new();
        for i in 0..25 {
            let mut s = session(&format!("s{i:02}"), "claude", "/tmp/proj");
            s.started_at = format!("2026-10-{:02}T09:00:00Z", i + 1);
            sessions.push(s);
        }
        // Two rows sharing a conversation id: only the newer one must survive.
        sessions[0].harness_conversation_id = Some("conv-dup".to_string());
        sessions[24].harness_conversation_id = Some("conv-dup".to_string());
        // Active row must be excluded.
        sessions[23].status = "active".to_string();

        open_mode_step(&mut d, sessions);

        assert_eq!(d.mode_candidates.len(), 20);
        assert_eq!(d.mode_candidates[0].id, "s24");
        assert!(
            !d.mode_candidates.iter().any(|s| s.id == "s23"),
            "active sessions must be excluded"
        );
        assert!(
            !d.mode_candidates.iter().any(|s| s.id == "s00"),
            "older duplicate of conv-dup must be deduplicated"
        );
    }

    #[test]
    fn antigravity_open_mode_step_with_lists_disk_uuids_and_excludes_live_claimed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let workdir = "/tmp/agy-proj";
        let uuid_disk = "11111111-1111-4111-8111-111111111111";
        let uuid_claimed = "22222222-2222-4222-8222-222222222222";
        let uuid_finished_db = "33333333-3333-4333-8333-333333333333";
        std::fs::write(
            dir.path().join("history.jsonl"),
            [
                format!(
                    "{{\"timestamp\":2000,\"workspace\":\"{workdir}\",\"conversationId\":\"{uuid_disk}\",\"display\":\"Disk convo\"}}"
                ),
                format!(
                    "{{\"timestamp\":3000,\"workspace\":\"{workdir}\",\"conversationId\":\"{uuid_claimed}\",\"display\":\"Live claimed\"}}"
                ),
            ]
            .join("\n"),
        )
        .expect("write history");

        let mut d = NewAgentDialog::new(Some(workdir));
        d.task_type = NewTaskType::Interactive;
        d.available_clis = vec![crate::domain::models::Cli::new("antigravity")];
        d.cli_configs = vec![Some(crate::domain::cli_config::CliConfig {
            name: "antigravity".into(),
            binary: "agy".into(),
            resume_args: Some("--continue".into()),
            session_resume_cmd: Some("--conversation".into()),
            ..Default::default()
        })];
        d.cli_index = 0;
        d.working_dir = workdir.to_string();

        let idless_db = session("s-idless", "antigravity", workdir);
        let mut claimed_db = session("s-claimed", "antigravity", workdir);
        claimed_db.harness_conversation_id = Some(uuid_claimed.to_string());
        let mut finished_db = session("s-finished", "antigravity", workdir);
        finished_db.harness_conversation_id = Some(uuid_finished_db.to_string());

        let mut live_claimed = HashSet::new();
        live_claimed.insert(uuid_claimed.to_string());

        open_mode_step_with(
            &mut d,
            vec![idless_db, claimed_db, finished_db],
            &live_claimed,
            Some(dir.path()),
        );

        let conv_ids: Vec<Option<&str>> = d
            .mode_candidates
            .iter()
            .map(|s| s.harness_conversation_id.as_deref())
            .collect();
        assert!(!conv_ids.contains(&None), "id-less DB row must be dropped");
        assert!(
            !conv_ids.contains(&Some(uuid_claimed)),
            "live-claimed UUID must be excluded"
        );
        assert!(conv_ids.contains(&Some(uuid_finished_db)));
        assert!(conv_ids.contains(&Some(uuid_disk)));
        let disk_entry = d
            .mode_candidates
            .iter()
            .find(|s| s.harness_conversation_id.as_deref() == Some(uuid_disk))
            .expect("disk entry");
        assert_eq!(disk_entry.id, format!("agy:{uuid_disk}"));
        assert_eq!(disk_entry.name, "Disk convo");

        // When no antigravity conversations are available, Resume row is empty
        // even though session_resume_cmd is configured.
        open_mode_step_with(&mut d, vec![], &live_claimed, None);
        assert!(resume_row_is_empty(&d));
    }
}
