//! Inline resume-session filtering and mode switching for the unified
//! `NewAgentDialog`: filters Canopy DB sessions + on-disk Antigravity
//! conversations for the active `(harness, working_dir)`, and manages
//! switching between `NewAgent`, `ResumeSession`, and `Terminal`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::db::session::InteractiveSession;
use crate::db::Database;
use crate::tui::app::dialog::new_agent::{
    CreateStep, CreateTab, LaunchMode, NewAgentDialog, NewTaskMode, NewTaskType,
};
use crate::tui::app::session_resume::{ResumableSession, SessionResumePicker};

impl NewAgentDialog {
    /// Current top-level mode in the unified launch dialog.
    pub fn launch_mode(&self) -> LaunchMode {
        match (self.task_type, self.task_mode) {
            (NewTaskType::Terminal, _) => LaunchMode::Terminal,
            (_, NewTaskMode::Resume) => LaunchMode::ResumeSession,
            _ => LaunchMode::NewAgent,
        }
    }

    /// Switch the create dialog's pill tab while keeping the working
    /// directory intact: focus resets to field `0` and the step stays at
    /// (or returns to) `CreateStep::Configure`.
    pub fn set_tab(&mut self, tab: CreateTab) {
        self.tab = tab;
        self.task_type = match tab {
            CreateTab::Agent => NewTaskType::Interactive,
            CreateTab::Terminal => NewTaskType::Terminal,
        };
        self.task_mode = NewTaskMode::Interactive;
        self.step = CreateStep::Configure;
        self.resume_choice_index = 0;
        self.field = 0;
        self.close_cli_picker();
    }

    /// Switch the unified dialog's top-level mode while keeping the chosen
    /// working directory intact.
    pub fn set_launch_mode(&mut self, mode: LaunchMode) {
        let (task_type, task_mode) = match mode {
            LaunchMode::NewAgent => (NewTaskType::Interactive, NewTaskMode::Interactive),
            LaunchMode::ResumeSession => (NewTaskType::Interactive, NewTaskMode::Resume),
            LaunchMode::Terminal => (NewTaskType::Terminal, NewTaskMode::Interactive),
        };
        self.task_type = task_type;
        self.task_mode = task_mode;
        self.tab = match mode {
            LaunchMode::Terminal => CreateTab::Terminal,
            _ => CreateTab::Agent,
        };
        self.reset_resume_choice();
        self.selected_session = None;
        self.session_picker_open = false;

        if mode == LaunchMode::ResumeSession {
            self.refresh_resume_candidates(true);
        }
    }

    /// Seed the raw resumable-session list and live-claimed conversation IDs
    /// once when opening the dialog, then filter inline if already in
    /// `ResumeSession` mode.
    pub fn set_resume_data(
        &mut self,
        sessions: Vec<InteractiveSession>,
        live_claimed: HashSet<String>,
        agy_dir: Option<PathBuf>,
    ) {
        self.resume_sessions = sessions;
        self.resume_live_claimed = live_claimed;
        self.resume_agy_dir = agy_dir;
        self.cli_sessions_loaded_for = None;
        if self.launch_mode() == LaunchMode::ResumeSession {
            self.refresh_resume_candidates(true);
        }
    }

    /// Recompute the inline resume list for the active harness and working
    /// directory. `allow_cli_subprocess` is `false` during rapid `↑↓`
    /// directory-preview scrolling so `session_list_cmd` never spawns a
    /// subprocess per cursor tick.
    pub fn refresh_resume_candidates(&mut self, allow_cli_subprocess: bool) {
        self.selected_resume_session = None;
        self.selected_session = None;
        self.mode_candidates = filter_candidates(
            self,
            &self.resume_sessions,
            &self.resume_live_claimed,
            self.resume_agy_dir.as_deref(),
        );

        let cli_slug = self.selected_cli().as_str().to_string();
        if cli_slug == "antigravity" {
            self.session_picker_open = false;
            self.session_resume_picker = if self.mode_candidates.is_empty() {
                None
            } else {
                Some(SessionResumePicker::new(to_resumable(
                    &self.mode_candidates,
                )))
            };
            return;
        }

        if self.has_session_resume_cmd() {
            self.session_picker_open = false;
            self.session_resume_picker = Some(SessionResumePicker::with_other(to_resumable(
                &self.mode_candidates,
            )));
            return;
        }

        if self.has_cli_session_list() {
            self.session_resume_picker = None;
            let key = (cli_slug, self.working_dir.clone());
            if self.cli_sessions_loaded_for.as_ref() != Some(&key) {
                self.session_entries.clear();
                self.session_picker_open = false;
                if allow_cli_subprocess {
                    self.open_session_picker();
                    self.cli_sessions_loaded_for = Some(key);
                }
            } else {
                self.session_picker_open = !self.session_entries.is_empty();
            }
            return;
        }

        self.session_picker_open = false;
        self.session_resume_picker = if self.mode_candidates.is_empty() {
            None
        } else {
            Some(SessionResumePicker::new(to_resumable(
                &self.mode_candidates,
            )))
        };
    }
}

fn to_resumable(candidates: &[InteractiveSession]) -> Vec<ResumableSession> {
    candidates.iter().map(ResumableSession::from).collect()
}

/// Conversation UUIDs currently attached to `active` non-bridge sessions so the
/// Resume picker never lets a second live session attach to the same UUID.
pub(crate) fn live_claimed_conversation_ids(db: &Database) -> anyhow::Result<HashSet<String>> {
    Ok(db
        .get_active_sessions()?
        .into_iter()
        .filter_map(|s| s.harness_conversation_id)
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
        .collect())
}

/// Sessions resumable for the chosen harness and directory:
/// finished (`status != "active"` and not live in the hub), ordered by
/// `started_at DESC`, deduplicated by non-empty `harness_conversation_id`
/// (keeping the newest row), and capped at 20.
///
/// For `antigravity`, id-less and live-claimed DB rows are dropped and
/// on-disk conversations from `agy_dir` are merged so the user always picks
/// an explicit UUID rather than falling back to global `--continue`.
pub(crate) fn filter_candidates(
    dialog: &NewAgentDialog,
    sessions: &[InteractiveSession],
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
        .iter()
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
        .cloned()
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

pub(crate) fn append_antigravity_disk_conversations(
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
    fn launch_mode_maps_all_three_variants_and_preserves_working_dir() {
        let mut d = interactive_dialog("/tmp/proj");
        assert_eq!(d.launch_mode(), LaunchMode::NewAgent);

        d.set_launch_mode(LaunchMode::ResumeSession);
        assert_eq!(d.launch_mode(), LaunchMode::ResumeSession);
        assert_eq!(d.task_type, NewTaskType::Interactive);
        assert_eq!(d.task_mode, NewTaskMode::Resume);
        assert_eq!(d.working_dir, "/tmp/proj");

        d.set_launch_mode(LaunchMode::Terminal);
        assert_eq!(d.launch_mode(), LaunchMode::Terminal);
        assert_eq!(d.task_type, NewTaskType::Terminal);
        assert_eq!(d.task_mode, NewTaskMode::Interactive);
        assert_eq!(d.working_dir, "/tmp/proj");

        d.set_launch_mode(LaunchMode::NewAgent);
        assert_eq!(d.launch_mode(), LaunchMode::NewAgent);
        assert_eq!(d.task_type, NewTaskType::Interactive);
        assert_eq!(d.task_mode, NewTaskMode::Interactive);
    }

    #[test]
    fn inline_resume_filters_to_harness_and_directory_and_updates_on_harness_switch() {
        let mut d = interactive_dialog("/tmp/proj");
        d.set_launch_mode(LaunchMode::ResumeSession);
        let sessions = vec![
            session("s1", "claude", "/tmp/proj"),
            session("s2", "claude", "/tmp/proj/"), // trailing slash is equal
            session("s3", "codex", "/tmp/proj"),   // other harness
            session("s4", "claude", "/tmp/other"), // other directory
        ];

        d.set_resume_data(sessions, HashSet::new(), None);
        let ids: Vec<&str> = d.mode_candidates.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["s1", "s2"]);
        assert!(!d.mode_candidates.is_empty());

        d.set_cli_index(1); // switch to codex
        let ids_codex: Vec<&str> = d.mode_candidates.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids_codex, vec!["s3"]);
    }

    #[test]
    fn candidates_track_harness_and_directory_without_cli_list() {
        let mut d = interactive_dialog("/tmp/proj");
        d.set_launch_mode(LaunchMode::ResumeSession);
        d.set_resume_data(
            vec![session("s1", "codex", "/tmp/proj")],
            HashSet::new(),
            None,
        );
        assert!(d.mode_candidates.is_empty());

        d.set_cli_index(1);
        assert!(!d.mode_candidates.is_empty());
    }

    #[test]
    fn candidates_are_sorted_newest_first_deduped_by_conv_id_and_capped_at_20() {
        let mut d = interactive_dialog("/tmp/proj");
        d.set_launch_mode(LaunchMode::ResumeSession);
        let mut sessions = Vec::new();
        for i in 0..25 {
            let mut s = session(&format!("s{i:02}"), "claude", "/tmp/proj");
            s.started_at = format!("2026-10-{:02}T09:00:00Z", i + 1);
            sessions.push(s);
        }
        sessions[0].harness_conversation_id = Some("conv-dup".to_string());
        sessions[24].harness_conversation_id = Some("conv-dup".to_string());
        sessions[23].status = "active".to_string();

        d.set_resume_data(sessions, HashSet::new(), None);

        assert_eq!(d.mode_candidates.len(), 20);
        assert_eq!(d.mode_candidates[0].id, "s24");
        assert!(!d.mode_candidates.iter().any(|s| s.id == "s23"));
        assert!(!d.mode_candidates.iter().any(|s| s.id == "s00"));
    }

    #[test]
    fn antigravity_resume_lists_disk_uuids_and_excludes_live_claimed() {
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
        d.set_launch_mode(LaunchMode::ResumeSession);

        let idless_db = session("s-idless", "antigravity", workdir);
        let mut claimed_db = session("s-claimed", "antigravity", workdir);
        claimed_db.harness_conversation_id = Some(uuid_claimed.to_string());
        let mut finished_db = session("s-finished", "antigravity", workdir);
        finished_db.harness_conversation_id = Some(uuid_finished_db.to_string());

        let mut live_claimed = HashSet::new();
        live_claimed.insert(uuid_claimed.to_string());

        d.set_resume_data(
            vec![idless_db, claimed_db, finished_db],
            live_claimed.clone(),
            Some(dir.path().to_path_buf()),
        );

        let conv_ids: Vec<Option<&str>> = d
            .mode_candidates
            .iter()
            .map(|s| s.harness_conversation_id.as_deref())
            .collect();
        assert!(!conv_ids.contains(&None));
        assert!(!conv_ids.contains(&Some(uuid_claimed)));
        assert!(conv_ids.contains(&Some(uuid_finished_db)));
        assert!(conv_ids.contains(&Some(uuid_disk)));
        let disk_entry = d
            .mode_candidates
            .iter()
            .find(|s| s.harness_conversation_id.as_deref() == Some(uuid_disk))
            .expect("disk entry");
        assert_eq!(disk_entry.id, format!("agy:{uuid_disk}"));
        assert_eq!(disk_entry.name, "Disk convo");

        d.set_resume_data(vec![], live_claimed, None);
        assert!(d.mode_candidates.is_empty());
    }

    #[test]
    fn update_dir_preview_refreshes_db_candidates_without_spawning_cli_subprocess() {
        let root = tempfile::tempdir().expect("tempdir");
        let proj_a = root.path().join("alpha");
        let proj_b = root.path().join("bravo");
        std::fs::create_dir(&proj_a).unwrap();
        std::fs::create_dir(&proj_b).unwrap();

        let mut d = NewAgentDialog::new(Some(root.path().to_string_lossy().as_ref()));
        // Configure a nonexistent binary for session_list_cmd: if update_dir_preview
        // ever invoked load_sessions(), cli_sessions_loaded_for would change.
        d.available_clis = vec![crate::domain::models::Cli::new("custom")];
        d.cli_configs = vec![Some(crate::domain::cli_config::CliConfig {
            name: "custom".into(),
            binary: "definitely-not-a-real-binary-xyz".into(),
            session_list_cmd: Some("--list".into()),
            ..Default::default()
        })];
        d.cli_index = 0;
        d.set_launch_mode(LaunchMode::ResumeSession);
        d.cli_sessions_loaded_for = None;

        // `dir_selected` 0 is `alpha/`, 1 is `bravo/`.
        d.dir_selected = 1;
        d.update_dir_preview();
        assert_eq!(d.working_dir, proj_b.to_string_lossy());
        assert!(
            d.cli_sessions_loaded_for.is_none(),
            "update_dir_preview must not spawn a CLI subprocess"
        );
    }
}
