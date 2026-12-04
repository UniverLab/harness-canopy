//! Daemon-side reconciliation at startup: bring back the sessions whose PTYs
//! died with the previous daemon (a restart, an upgrade, a reboot).
//!
//! Moved here from `tui::app::sessions`, decisions unchanged. The hub owns
//! every PTY, so the daemon runs this before its session endpoint accepts
//! clients; the TUI no longer resumes anything.

use std::collections::HashSet;
use std::path::Path;

use crate::db::session::{InteractiveSession, TerminalSession};
use crate::db::Database;
use crate::domain::canopy_config::CanopyConfig;
use crate::domain::models::Cli;
use crate::sessions::antigravity_conversation;
use crate::sessions::muse_conversation::record_fresh_conversation;
use crate::sessions::{HubSession, SessionHub, SessionKind, SpawnRequest};
use crate::tui::build_resumed_session_args;

use std::sync::Arc;

/// Reconcile the hub with the database after a daemon start: sweep orphaned
/// rows, then respawn every `active` interactive session (and every terminal
/// session) that no live PTY in the hub owns. Respawned terminals open clean.
pub fn reconcile_at_startup(hub: &SessionHub, data_dir: &Path) {
    sweep_orphaned_sessions(hub.db());

    let current_boot_id = crate::system::boot_id();
    let canopy_config = CanopyConfig::load(data_dir);
    resume_agent_sessions(hub, &canopy_config, current_boot_id.as_deref());
    resume_terminal_sessions(hub);
}

/// Startup sweep (B32): retire any row still in the removed `orphaned`
/// status to `completed` so historic red orphan cards disappear. A swept
/// session is not resumed, so it never joins the hub and a pending schedule
/// aimed at it is preserved as a dead target when the delivery task next runs.
fn sweep_orphaned_sessions(db: &Database) {
    match db.close_orphaned_interactive_sessions() {
        Ok(n) if n > 0 => {
            tracing::info!("Closed {n} orphaned interactive session(s) on startup");
        }
        Ok(_) => {}
        Err(e) => tracing::warn!("Failed to sweep orphaned interactive sessions: {e}"),
    }
}

/// Resume every `active` interactive session row the hub does not already
/// run. Bridge sidecars are excluded by `get_active_sessions` itself.
fn resume_agent_sessions(
    hub: &SessionHub,
    canopy_config: &CanopyConfig,
    current_boot_id: Option<&str>,
) {
    let Ok(sessions) = hub.db().get_active_sessions() else {
        return;
    };
    if sessions.is_empty() {
        tracing::info!("No active sessions to resume");
        return;
    }
    tracing::info!("Resuming {} active session(s)", sessions.len());

    // Id-less sessions of one harness+directory share the most-recent
    // fallback (`resume --last`): resuming more than one would point them
    // all at the same newest conversation, so only the first is resumed and
    // the rest fail with an explanation instead of silently colliding.
    let mut last_resort_used: HashSet<(String, String)> = HashSet::new();
    for session in &sessions {
        // A live PTY in the hub already owns this row: resuming it again
        // would mint a second process fighting the first for the session.
        if hub.get(&session.id).is_some() {
            continue;
        }
        let shares_fallback = uses_shared_last_resort(session, canopy_config);
        let key = last_resort_scope_key(session);
        if shares_fallback && last_resort_used.contains(&key) {
            fail_idless_session(hub, session, canopy_config);
            continue;
        }
        // Only a session that is actually relaunched takes the fallback:
        // one deferred for a live process conflict (or otherwise not
        // resumed) must not spend the slot and fail the sessions after it.
        if resume_scanned_session(hub, session, canopy_config, current_boot_id) && shares_fallback {
            last_resort_used.insert(key);
        }
    }
}

/// Whether a session would resume through the harness's shared most-recent
/// fallback: it has no recorded harness conversation id, and its harness
/// defines `resume_args` that resolve to the newest conversation without
/// one. `session_resume_cmd` alone never shares anything — without an id
/// it builds no resume at all and each session relaunches its own command
/// line — so only `resume_args` arms the guard.
pub(crate) fn uses_shared_last_resort(
    session: &InteractiveSession,
    canopy_config: &CanopyConfig,
) -> bool {
    if session
        .harness_conversation_id
        .as_deref()
        .is_some_and(|id| !id.trim().is_empty())
    {
        return false;
    }
    let cli = Cli::from_str(&session.cli);
    let Some(config) = canopy_config.get_cli(cli.as_str()) else {
        return false;
    };
    config
        .resume_args
        .as_deref()
        .is_some_and(|args| !args.trim().is_empty())
}

/// Scope key for the shared most-recent fallback guard.
/// `antigravity` (`agy --continue`) opens the single most recent conversation
/// globally regardless of working directory, so every `antigravity` session
/// shares one global slot.
fn last_resort_scope_key(session: &InteractiveSession) -> (String, String) {
    if Cli::from_str(&session.cli).as_str() == "antigravity" {
        ("antigravity".to_string(), String::new())
    } else {
        (session.cli.clone(), session.working_dir.clone())
    }
}

/// Fail an id-less session that lost the `--last` fallback to another
/// session of the same scope: `error` status with an explanation on the row,
/// never a silent second `--last` / `--continue` at the same conversation.
fn fail_idless_session(
    hub: &SessionHub,
    session: &InteractiveSession,
    canopy_config: &CanopyConfig,
) {
    let cli = Cli::from_str(&session.cli);
    let detail = if cli.as_str() == "antigravity" {
        tracing::warn!(
            "Not resuming session '{}': no harness conversation id and another 'antigravity' session already used global '--continue'",
            session.name,
        );
        "not resumed: no harness conversation id, and another 'antigravity' session used global '--continue'; resume by UUID or relaunch fresh".to_string()
    } else {
        let fallback = canopy_config
            .get_cli(cli.as_str())
            .and_then(|config| config.resume_args.as_deref())
            .filter(|args| !args.trim().is_empty())
            .unwrap_or("resume --last");
        tracing::warn!(
            "Not resuming session '{}': no recorded harness conversation id and another '{}' session in '{}' already took '{fallback}'",
            session.name,
            session.cli,
            session.working_dir,
        );
        format!(
            "not resumed: no recorded harness conversation id, and another '{}' session in '{}' was already resumed with '{fallback}'; relaunch it fresh instead",
            session.cli, session.working_dir,
        )
    };
    // Status flip and explanation commit together: a reader polling the row
    // never observes `error` ahead of its detail.
    if let Err(e) = hub
        .db()
        .finish_interactive_session_with_detail(&session.id, 1, Some(&detail))
    {
        tracing::warn!(
            "Failed to record the resume-guard explanation for '{}': {e}",
            session.name
        );
    }
}

/// Returns whether the session was actually relaunched — false when it was
/// deferred for a live process that still holds it.
fn resume_scanned_session(
    hub: &SessionHub,
    session: &InteractiveSession,
    canopy_config: &CanopyConfig,
    current_boot_id: Option<&str>,
) -> bool {
    if should_resume_session(session.pid, session.boot_id.as_deref(), current_boot_id) {
        resume_interactive_session(hub, session, canopy_config, current_boot_id);
        return true;
    }
    resume_or_defer_conflicting_session(hub, session, canopy_config, current_boot_id)
}

/// The stored PID is alive on the same boot — but that alone is NOT proof of
/// a session-lock conflict. Two benign cases used to permanently orphan
/// healthy sessions here: a quick TUI close→reopen, where the old CLI got its
/// HUP and is still in the middle of dying; and PID recycling, where the
/// number now belongs to an unrelated process. Only a live process that
/// actually IS this CLI, and that survives a short grace period, is a genuine
/// conflict.
fn resume_or_defer_conflicting_session(
    hub: &SessionHub,
    session: &InteractiveSession,
    canopy_config: &CanopyConfig,
    current_boot_id: Option<&str>,
) -> bool {
    let pid = session.pid.unwrap_or(0);
    if matches!(
        resume_decision(true, process_outlives_grace(pid, &session.cli)),
        ResumeDecision::Resume
    ) {
        tracing::info!(
            "Auto-resuming session '{}': stored pid {pid} was recycled or exited during grace",
            session.name
        );
        resume_interactive_session(hub, session, canopy_config, current_boot_id);
        return true;
    }
    tracing::warn!(
        "Skipping auto-resume of session '{}' for this start: pid {pid} is still alive and holds it; will retry on the next start",
        session.name
    );
    // A genuine session-lock conflict: the old CLI is still alive and holding
    // the session, which makes it unreachable right now, not dead. Leave the
    // row exactly as it is — still `active`, still holding its pid and
    // boot_id — so it's retried on every subsequent start and comes back on
    // its own once the holder exits.
    false
}

/// Relaunch one interactive session under its own id and name, with the
/// harness's resume args (and its configured fresh args as a fallback).
fn resume_interactive_session(
    hub: &SessionHub,
    session: &InteractiveSession,
    canopy_config: &CanopyConfig,
    current_boot_id: Option<&str>,
) {
    if let Err(e) = resume_recorded_session(hub, session, canopy_config, current_boot_id) {
        tracing::warn!("Failed to auto-resume session '{}': {e}", session.name);
    }
}

/// Relaunch one recorded session exactly as a daemon start would: rebuild its
/// resume command line, spawn it (falling back to a fresh conversation), and
/// reactivate its own row so its id, name, hooks and scheduled sends carry
/// over. Errors when no process started at all.
pub(crate) fn resume_recorded_session(
    hub: &SessionHub,
    session: &InteractiveSession,
    canopy_config: &CanopyConfig,
    current_boot_id: Option<&str>,
) -> anyhow::Result<()> {
    let cli = Cli::from_str(&session.cli);
    let cli_config = canopy_config.get_cli(cli.as_str());
    let resume_args = build_resumed_session_args(
        session.args.as_deref(),
        cli_config.and_then(|config| config.interactive_args.as_deref()),
        last_resort_fallback(&cli, cli_config),
        cli_config.and_then(|config| config.session_resume_cmd.as_deref()),
        cli_config.and_then(|config| config.yolo_flag.as_deref()),
        session.harness_conversation_id.as_deref(),
    );
    let spawned = spawn_resumed_or_fresh(hub, session, cli_config, resume_args.as_deref())
        .ok_or_else(|| anyhow::anyhow!("no process started for session '{}'", session.name))?;
    finalize_resumed_session(hub, session, spawned.pid, current_boot_id);
    Ok(())
}

/// Spawn the resumed session, falling back to the platform's fresh
/// interactive args when the resume launch fails.
pub(crate) fn spawn_resumed_or_fresh(
    hub: &SessionHub,
    session: &InteractiveSession,
    cli_config: Option<&crate::domain::cli_config::CliConfig>,
    resume_args: Option<&str>,
) -> Option<Arc<HubSession>> {
    let since = std::time::SystemTime::now();
    let spawn = |args: Option<&str>| {
        hub.spawn(&SpawnRequest {
            kind: SessionKind::Agent,
            cli: session.cli.clone(),
            model: None,
            workdir: session.working_dir.clone(),
            name: Some(session.name.clone()),
            prompt: None,
            interactive_args: args.map(str::to_string),
            fallback_args: cli_config.and_then(|c| c.fallback_interactive_args.clone()),
            model_flag: cli_config.and_then(|c| c.model_flag.clone()),
            id: Some(session.id.clone()),
            harness_conversation_id: session.harness_conversation_id.clone(),
            accent: resume_accent(cli_config),
            yolo: false,
            preserve_args: true,
        })
    };
    match spawn(resume_args) {
        Ok(agent) => Some(agent),
        Err(e) => {
            tracing::warn!(
                "Failed to auto-resume session '{}': {e}; retrying as a fresh session",
                session.name
            );
            let fresh_args = cli_config.and_then(|config| config.interactive_args.clone());
            match spawn(fresh_args.as_deref()) {
                Ok(agent) => {
                    // The fresh fallback is a new conversation: record its
                    // harness id like a fresh launch does.
                    record_fresh_harness_conversation(hub, session, since, agent.pid);
                    Some(agent)
                }
                Err(e2) => {
                    tracing::warn!(
                        "Fresh-session fallback also failed for '{}': {e2}; closing session",
                        session.name
                    );
                    if let Err(e) = hub.db().mark_session_closed(&session.id) {
                        tracing::warn!("Failed to close session '{}': {e}", session.name);
                    }
                    None
                }
            }
        }
    }
}

/// After a fresh fallback for a `muse` or `antigravity` session, record the
/// new conversation's own harness id — the same background discovery a fresh
/// launch runs. The stale id is forgotten first: the fallback is a NEW
/// conversation, and the no-overwrite recorder could never store its id over
/// the dead one.
fn record_fresh_harness_conversation(
    hub: &SessionHub,
    session: &InteractiveSession,
    since: std::time::SystemTime,
    pid: Option<i64>,
) {
    match Cli::from_str(&session.cli).as_str() {
        "muse" => {
            let _ = hub.db().clear_session_harness_conversation_id(&session.id);
            record_fresh_conversation(
                hub.db().clone(),
                session.id.clone(),
                session.working_dir.clone(),
                since,
                pid,
                crate::sessions::muse_conversation::muse_store_dir(),
            );
        }
        "antigravity" => {
            let _ = hub.db().clear_session_harness_conversation_id(&session.id);
            antigravity_conversation::record_fresh_conversation(
                hub.db().clone(),
                session.id.clone(),
                session.working_dir.clone(),
                since,
                pid,
                None,
            );
        }
        _ => {}
    }
}

/// The `resume_args` fallback [`build_resumed_session_args`] may append.
/// `antigravity` without `session_resume_cmd` gets none: `agy --continue`
/// is global across working directories and would blindly reopen the newest
/// conversation — possibly another session's. With `--conversation`
/// configured the fallback stays available for the single id-less slot the
/// guard in [`resume_agent_sessions`] rations.
fn last_resort_fallback<'a>(
    cli: &Cli,
    cli_config: Option<&'a crate::domain::cli_config::CliConfig>,
) -> Option<&'a str> {
    if cli.as_str() == "antigravity"
        && cli_config
            .and_then(|config| config.session_resume_cmd.as_deref())
            .map(str::trim)
            .is_none_or(|cmd| cmd.is_empty())
    {
        return None;
    }
    cli_config.and_then(|config| config.resume_args.as_deref())
}

/// Persist the resumed session once its PTY is up.
///
/// A resumed conversation keeps its canopy session id and name: the earlier
/// row is reactivated in place — only its liveness fields move — instead of
/// being superseded by a second, freshly-named row. That is what keeps hooks
/// and scheduled sends addressed to the session's name or id delivered to the
/// resumed process. The recorded launch args are never rewritten with the
/// resume command line: it is rebuilt from the stored harness conversation
/// id at every startup.
pub(crate) fn finalize_resumed_session(
    hub: &SessionHub,
    session: &InteractiveSession,
    pid: Option<i64>,
    current_boot_id: Option<&str>,
) {
    // The hub's spawn already reactivated this same row through
    // `register_interactive_session` (id-first) and recorded the carried
    // harness identifier on it; this second write only moves the liveness
    // fields, keeping the original launch args.
    if let Err(e) =
        hub.db()
            .reactivate_keep_args(&session.id, pid, &session.working_dir, current_boot_id)
    {
        tracing::warn!(
            "Failed to reactivate resumed session '{}': {e}",
            session.name
        );
    }
}

/// The accent a resumed agent advertises to its child CLI: the platform's
/// configured accent, else canopy's interactive color.
fn resume_accent(cli_config: Option<&crate::domain::cli_config::CliConfig>) -> Option<String> {
    if let Some([r, g, b]) = cli_config.and_then(|config| config.accent_color) {
        return Some(crate::sessions::format_accent_rgb((r, g, b)));
    }
    match crate::tui::ui::INTERACTIVE_COLOR {
        ratatui::style::Color::Rgb(r, g, b) => Some(crate::sessions::format_accent_rgb((r, g, b))),
        _ => None,
    }
}

/// Respawn every terminal session left `idle` by a previous run. Each
/// respawned terminal opens clean.
fn resume_terminal_sessions(hub: &SessionHub) {
    let Ok(sessions) = hub.db().get_active_terminal_sessions() else {
        return;
    };
    if sessions.is_empty() {
        tracing::info!("No active terminal sessions to resume");
        return;
    }
    tracing::info!("Resuming {} terminal session(s)", sessions.len());
    if let Err(e) = hub.db().mark_orphaned_terminal_sessions() {
        tracing::warn!("Failed to mark orphaned terminal sessions: {e}");
    }

    for session in &sessions {
        resume_terminal_session(hub, session);
    }
}

/// Respawn one terminal in its workdir with its shell, keeping its id and
/// name. The respawned terminal opens clean — no stored output is replayed.
fn resume_terminal_session(hub: &SessionHub, session: &TerminalSession) {
    let request = SpawnRequest {
        kind: SessionKind::Terminal,
        cli: session.shell.clone(),
        model: None,
        workdir: session.working_dir.clone(),
        name: Some(session.name.clone()),
        prompt: None,
        interactive_args: None,
        fallback_args: None,
        model_flag: None,
        id: Some(session.id.clone()),
        harness_conversation_id: None,
        accent: None,
        yolo: false,
        preserve_args: false,
    };
    match hub.spawn(&request) {
        Ok(_) => {}
        Err(e) => tracing::warn!(
            "Failed to auto-resume terminal session '{}': {e}",
            session.name
        ),
    }
}

/// Check whether a process with the given pid is still alive.
///
/// Uses `kill(pid, 0)`: a `0` return means the process exists and is ours;
/// `EPERM` means it exists but is owned by someone else (still alive from our
/// point of view); `ESRCH` means it's gone.
#[cfg(unix)]
pub fn process_is_alive(pid: i64) -> bool {
    if pid <= 0 {
        return false;
    }
    let ret = unsafe { libc::kill(pid as libc::pid_t, 0) };
    ret == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
pub fn process_is_alive(_pid: i64) -> bool {
    false
}

/// Whether the live process behind `pid` is actually an instance of `cli`.
/// `/proc/<pid>/comm` holds the executable's basename truncated to 15 bytes —
/// if it doesn't match, the PID was recycled by an unrelated process and the
/// session it came from is long gone.
#[cfg(target_os = "linux")]
pub fn process_matches_cli(pid: i64, cli: &str) -> bool {
    let Ok(comm) = std::fs::read_to_string(format!("/proc/{pid}/comm")) else {
        return false;
    };
    let want: String = cli.chars().take(15).collect();
    comm.trim() == want
}

/// Without procfs there is no cheap identity check — assume the PID is the
/// CLI so the conservative (grace-then-orphan) path handles it.
#[cfg(not(target_os = "linux"))]
pub fn process_matches_cli(_pid: i64, _cli: &str) -> bool {
    true
}

/// A stored-PID conflict is genuine only if the process is really this CLI
/// and it outlives a short grace window. A quick TUI close→reopen leaves the
/// old CLI mid-death for well under a second — waiting briefly turns what
/// used to be a permanent orphaning into a normal resume.
pub fn process_outlives_grace(pid: i64, cli: &str) -> bool {
    if pid <= 0 || !process_matches_cli(pid, cli) {
        return false;
    }
    for _ in 0..10 {
        std::thread::sleep(std::time::Duration::from_millis(150));
        if !process_is_alive(pid) {
            return false;
        }
    }
    true
}

/// Whether an interactive session should be auto-resumed on startup.
///
/// Boot-id rule: if the stored boot_id is `None` (legacy row) or differs
/// from the current machine boot_id the PID is meaningless — after a reboot
/// the OS recycles PIDs from the bottom, so a stored PID matching a live
/// process is a coincidence, not evidence the original process survived.
/// In that case we always resume.
///
/// Only when the stored boot_id matches the current one do we fall back to
/// the PID-aliveness check: a live PID means the CLI is still running and
/// resuming would fight it for the session lock.
pub fn should_resume_session(
    pid: Option<i64>,
    session_boot_id: Option<&str>,
    current_boot_id: Option<&str>,
) -> bool {
    // Different boot (or legacy NULL) → PID is meaningless, always resume.
    match (session_boot_id, current_boot_id) {
        (Some(s), Some(c)) if s == c => {}
        _ => return true,
    }
    // Same boot → trust the PID-aliveness check.
    match pid {
        Some(pid) => !process_is_alive(pid),
        None => true,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeDecision {
    Resume,
    SkipHeldByLiveProcess,
}

/// Pure decision for a session whose stored PID is alive on the current boot
/// (i.e. `should_resume_session` returned `false`). A PID that doesn't
/// outlive the grace window in `process_outlives_grace` was mid-death or
/// recycled, so resuming is safe. A PID that survives the full window is a
/// genuine session-lock conflict and must be skipped for this start.
pub fn resume_decision(pid_alive_same_boot: bool, outlives_grace: bool) -> ResumeDecision {
    if pid_alive_same_boot && outlives_grace {
        ResumeDecision::SkipHeldByLiveProcess
    } else {
        ResumeDecision::Resume
    }
}

#[cfg(test)]
mod guard_tests {
    use super::*;

    fn idless_session(cli: &str) -> InteractiveSession {
        InteractiveSession {
            id: "sess-1".to_string(),
            name: "one".to_string(),
            cli: cli.to_string(),
            working_dir: "/work".to_string(),
            args: Some("--provider echo".to_string()),
            started_at: "2026-11-03T00:00:00Z".to_string(),
            status: "active".to_string(),
            session_type: "interactive".to_string(),
            pid: None,
            boot_id: None,
            harness_conversation_id: None,
        }
    }

    fn config_with(cli_toml: &str) -> (tempfile::TempDir, CanopyConfig) {
        let dir = tempfile::tempdir().expect("config dir");
        std::fs::write(dir.path().join("config.toml"), cli_toml).expect("write test config");
        let config = CanopyConfig::load(dir.path());
        (dir, config)
    }

    #[test]
    fn recorded_id_never_uses_the_shared_fallback() {
        let (_dir, config) = config_with(
            "[[clis]]\nname = \"muse\"\nresume_args = \"resume --last\"\nsession_resume_cmd = \"resume\"\n",
        );
        let mut session = idless_session("muse");
        session.harness_conversation_id = Some("uuid-aaa".to_string());
        assert!(!uses_shared_last_resort(&session, &config));
    }

    #[test]
    fn idless_with_resume_args_uses_the_shared_fallback() {
        let (_dir, config) = config_with(
            "[[clis]]\nname = \"muse\"\nresume_args = \"resume --last\"\nsession_resume_cmd = \"resume\"\n",
        );
        assert!(uses_shared_last_resort(&idless_session("muse"), &config));
    }

    #[test]
    fn idless_with_resume_cmd_only_resumes_alone() {
        // `session_resume_cmd` without an id builds no resume at all — each
        // session relaunches its own command line, so the guard must not
        // fail all but one.
        let (_dir, config) =
            config_with("[[clis]]\nname = \"muse\"\nsession_resume_cmd = \"resume\"\n");
        assert!(!uses_shared_last_resort(&idless_session("muse"), &config));
    }

    #[test]
    fn idless_with_no_resume_machinery_resumes_alone() {
        let (_dir, config) = config_with("[[clis]]\nname = \"muse\"\n");
        assert!(!uses_shared_last_resort(&idless_session("muse"), &config));
    }

    #[test]
    fn unknown_cli_resumes_alone() {
        let (_dir, config) = config_with("[[clis]]\nname = \"muse\"\n");
        assert!(!uses_shared_last_resort(&idless_session("nope"), &config));
    }

    #[test]
    fn two_antigravity_sessions_in_one_workdir_resume_by_distinct_conversation_ids() {
        let (_dir, config) = config_with(
            "[[clis]]\nname = \"antigravity\"\nresume_args = \"--continue\"\nsession_resume_cmd = \"--conversation\"\n",
        );
        let mut s1 = idless_session("antigravity");
        s1.id = "sess-agy-1".to_string();
        s1.args = None;
        s1.harness_conversation_id = Some("11111111-1111-4111-8111-111111111111".to_string());

        let mut s2 = idless_session("antigravity");
        s2.id = "sess-agy-2".to_string();
        s2.args = None;
        s2.harness_conversation_id = Some("22222222-2222-4222-8222-222222222222".to_string());

        assert!(!uses_shared_last_resort(&s1, &config));
        assert!(!uses_shared_last_resort(&s2, &config));

        let agy_cfg = config.get_cli("antigravity").expect("antigravity config");
        let args1 = build_resumed_session_args(
            s1.args.as_deref(),
            agy_cfg.interactive_args.as_deref(),
            agy_cfg.resume_args.as_deref(),
            agy_cfg.session_resume_cmd.as_deref(),
            agy_cfg.yolo_flag.as_deref(),
            s1.harness_conversation_id.as_deref(),
        );
        let args2 = build_resumed_session_args(
            s2.args.as_deref(),
            agy_cfg.interactive_args.as_deref(),
            agy_cfg.resume_args.as_deref(),
            agy_cfg.session_resume_cmd.as_deref(),
            agy_cfg.yolo_flag.as_deref(),
            s2.harness_conversation_id.as_deref(),
        );

        assert_eq!(
            args1.as_deref(),
            Some("--conversation 11111111-1111-4111-8111-111111111111")
        );
        assert_eq!(
            args2.as_deref(),
            Some("--conversation 22222222-2222-4222-8222-222222222222")
        );
    }

    #[test]
    fn antigravity_without_session_resume_cmd_never_falls_back_to_continue() {
        let cli = Cli::from_str("antigravity");

        // `resume_args` alone would append the global `--continue`: refused.
        let (_dir, config) =
            config_with("[[clis]]\nname = \"antigravity\"\nresume_args = \"--continue\"\n");
        assert_eq!(
            last_resort_fallback(&cli, config.get_cli("antigravity")),
            None
        );

        // With `--conversation` configured the fallback stays for the single
        // id-less slot.
        let (_dir2, config2) = config_with(
            "[[clis]]\nname = \"antigravity\"\nresume_args = \"--continue\"\nsession_resume_cmd = \"--conversation\"\n",
        );
        assert_eq!(
            last_resort_fallback(&cli, config2.get_cli("antigravity")),
            Some("--continue")
        );

        // Other harnesses keep their fallback untouched.
        let (_dir3, config3) =
            config_with("[[clis]]\nname = \"muse\"\nresume_args = \"resume --last\"\n");
        assert_eq!(
            last_resort_fallback(&Cli::from_str("muse"), config3.get_cli("muse")),
            Some("resume --last")
        );
    }

    #[test]
    fn two_idless_antigravity_sessions_different_workdirs_do_not_share_continue() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dir_a = dir.path().join("dir-a");
        let dir_b = dir.path().join("dir-b");
        std::fs::create_dir_all(&dir_a).expect("dir-a");
        std::fs::create_dir_all(&dir_b).expect("dir-b");

        let stub = dir.path().join("stub-agy");
        std::fs::write(&stub, "#!/bin/sh\nsleep 30\n").expect("write stub");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mut perms = std::fs::metadata(&stub).expect("metadata").permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&stub, perms).expect("chmod stub");
        }

        let db = Arc::new(Database::new(&dir.path().join("test.db")).expect("db"));
        std::fs::write(
            dir.path().join("config.toml"),
            "[[clis]]\nname = \"antigravity\"\nbinary = \"true\"\nresume_args = \"--continue\"\nsession_resume_cmd = \"--conversation\"\n",
        )
        .expect("write config");
        let config = CanopyConfig::load(dir.path());

        db.insert_interactive_session(
            "agy-2",
            "agy-two",
            "antigravity",
            &dir_b.to_string_lossy(),
            None,
            None,
            "interactive",
            None,
        )
        .expect("insert agy-2");
        std::thread::sleep(std::time::Duration::from_millis(5));
        db.insert_interactive_session(
            "agy-1",
            "agy-one",
            "antigravity",
            &dir_a.to_string_lossy(),
            None,
            None,
            "interactive",
            None,
        )
        .expect("insert agy-1");

        let hub = SessionHub::new(Arc::clone(&db), "test-host".to_string());
        hub.set_command_override(&stub.to_string_lossy());

        resume_agent_sessions(&hub, &config, None);

        assert!(hub.get("agy-1").is_some(), "first session should resume");
        assert!(
            hub.get("agy-2").is_none(),
            "second id-less antigravity session must not launch global --continue"
        );
        assert_eq!(
            db.get_interactive_session_status("agy-1")
                .expect("status 1")
                .as_deref(),
            Some("active")
        );
        assert_eq!(
            db.get_interactive_session_status("agy-2")
                .expect("status 2")
                .as_deref(),
            Some("error")
        );
        let detail = db
            .get_session_exit_detail("agy-2")
            .expect("detail 2")
            .unwrap_or_default();
        assert!(
            detail.contains("--continue"),
            "expected --continue explanation, got: {detail}"
        );
        let _ = hub.kill("agy-1");
    }
}
