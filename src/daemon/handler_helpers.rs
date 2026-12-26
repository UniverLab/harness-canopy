use chrono::Utc;
use rmcp::model::CallToolResult;

use crate::application::ports::{AgentRepository, RunRepository};
use crate::daemon::helpers::error_result;
use crate::daemon::params::*;
use crate::domain::activity::{self, GraphEvent, GraphEventKind};
use crate::domain::graphs::GraphStatus;
use crate::domain::models::{Agent, Cli, RunLog, RunStatus, Trigger, WatchEvent};
use crate::domain::validation::{validate_id, validate_prompt, validate_watch_path};

/// CM46: record a `config_changed` event for a mid-run edit. A no-op when the
/// graph can't be resolved or is not `running` — edits to an idle graph are
/// not "changes made while the graph runs", which is what this narrates.
pub(crate) fn record_config_change_if_running(
    db: &Database,
    graph_id: Option<&str>,
    spec_id: Option<&str>,
    node_id: Option<&str>,
    change: &str,
    message: String,
) {
    let Some(graph_id) = graph_id else {
        return;
    };
    let Ok(Some(graph)) = db.get_graph(graph_id) else {
        return;
    };
    if graph.status != GraphStatus::Running {
        return;
    }
    activity::record(
        db,
        GraphEvent {
            graph_id,
            graph_name: &graph.name,
            workdir: &graph.workdir,
            spec_id,
            node_id,
            run_id: None,
            kind: GraphEventKind::ConfigChanged,
            message,
            payload: Some(serde_json::json!({ "change": change })),
        },
    );
}

pub(crate) struct PreparedCronTask {
    pub cli: Cli,
    pub schedule_expr: String,
    pub expires_at: Option<chrono::DateTime<Utc>>,
}

pub(crate) struct PreparedWatchTask {
    pub cli: Cli,
    pub events: Vec<WatchEvent>,
    pub debounce_seconds: u64,
    pub recursive: bool,
}

/// Validate a cron schedule and derive its expiry, shared by the headless
/// `prepare_cron_task` and the CM53 `send_to_session` add path so both produce
/// identical errors and expiry semantics.
pub(crate) fn parse_schedule_and_expiry(
    schedule: &str,
    duration_minutes: Option<i64>,
    validate_cron: &impl Fn(&str) -> bool,
) -> Result<(String, Option<chrono::DateTime<Utc>>), String> {
    let schedule_expr = validate_cron_schedule(schedule, validate_cron, |schedule| {
        format!(
            "Invalid cron expression '{}'. Must be a 5-field cron expression. \
             Examples: '*/5 * * * *' (every 5 min), '0 9 * * *' (daily 9am).",
            schedule
        )
    })?;
    let expires_at =
        duration_minutes.map(|minutes| Utc::now() + chrono::Duration::minutes(minutes));
    Ok((schedule_expr, expires_at))
}

pub(crate) fn prepare_cron_task(
    db: &Database,
    params: &TaskAddParams,
    validate_cron: &impl Fn(&str) -> bool,
) -> Result<PreparedCronTask, String> {
    validate_id(&params.id)?;
    validate_prompt(&params.prompt)?;

    // An explicit engine resolves exactly as today; without one the default
    // crew cascades to its first available member, failing loudly instead of
    // falling back to another engine.
    let cli = match params.cli.as_deref() {
        Some(_) => Cli::resolve(params.cli.as_deref())?,
        None => Cli::new(crate::daemon::default_crew::resolve_default_platform(db)?),
    };
    let (schedule_expr, expires_at) =
        parse_schedule_and_expiry(&params.schedule, params.duration_minutes, validate_cron)?;

    Ok(PreparedCronTask {
        cli,
        schedule_expr,
        expires_at,
    })
}

pub(crate) fn prepare_watch_task(
    db: &Database,
    params: &TaskWatchParams,
) -> Result<PreparedWatchTask, String> {
    validate_id(&params.id)?;
    validate_prompt(&params.prompt)?;
    validate_watch_path(&params.path)?;

    // Same engine rule as `prepare_cron_task`: explicit is untouched, missing
    // cascades through the default crew and fails loudly when exhausted.
    let cli = match params.cli.as_deref() {
        Some(_) => Cli::resolve(params.cli.as_deref())?,
        None => Cli::new(crate::daemon::default_crew::resolve_default_platform(db)?),
    };

    Ok(PreparedWatchTask {
        cli,
        events: WatchEvent::parse_list(&params.events)?,
        debounce_seconds: params.debounce_seconds.unwrap_or(2),
        recursive: params.recursive.unwrap_or(false),
    })
}

pub(crate) fn apply_scalar_updates(
    agent: &mut Agent,
    params: &TaskUpdateParams,
) -> Result<(), String> {
    if let Some(prompt) = params.prompt.as_deref() {
        validate_prompt(prompt)?;
        agent.prompt = prompt.to_string();
    }
    if let Some(cli) = params.cli.as_deref() {
        agent.cli = Cli::from_str(cli);
    }
    if let Some(model) = params.model.as_ref() {
        agent.model = model.clone();
    }
    if let Some(effort) = params.effort.as_ref() {
        agent.effort = effort.clone();
    }
    if let Some(working_dir) = params.working_dir.as_ref() {
        agent.working_dir = working_dir.clone();
    }
    if let Some(enabled) = params.enabled {
        agent.enabled = enabled;
    }
    Ok(())
}

pub(crate) fn apply_trigger_updates(
    agent: &mut Agent,
    params: &TaskUpdateParams,
    validate_cron: &impl Fn(&str) -> bool,
) -> Result<(), String> {
    match &mut agent.trigger {
        Some(Trigger::Cron { schedule_expr }) => {
            update_cron_trigger(schedule_expr, &mut agent.expires_at, params, validate_cron)
        }
        Some(Trigger::Watch {
            path,
            events,
            debounce_seconds,
            recursive,
        }) => update_watch_trigger(path, events, debounce_seconds, recursive, params),
        None => {
            create_trigger_from_update(params, validate_cron).map(|trigger| agent.trigger = trigger)
        }
    }
}

fn update_cron_trigger(
    schedule_expr: &mut String,
    expires_at: &mut Option<chrono::DateTime<Utc>>,
    params: &TaskUpdateParams,
    validate_cron: &impl Fn(&str) -> bool,
) -> Result<(), String> {
    if let Some(schedule) = params.schedule.as_deref() {
        *schedule_expr = validate_cron_schedule(schedule, validate_cron, |schedule| {
            format!("Invalid cron expression '{schedule}'.")
        })?;
    }
    if let Some(duration) = params.duration_minutes {
        *expires_at = update_expiration(duration)?;
    }
    Ok(())
}

fn update_watch_trigger(
    path: &mut String,
    events: &mut Vec<WatchEvent>,
    debounce_seconds: &mut u64,
    recursive: &mut bool,
    params: &TaskUpdateParams,
) -> Result<(), String> {
    if let Some(new_path) = params.path.as_deref() {
        validate_watch_path(new_path)?;
        *path = new_path.to_string();
    }
    if let Some(event_strs) = params.events.as_ref() {
        *events = WatchEvent::parse_list(event_strs)?;
    }
    if let Some(value) = params.debounce_seconds {
        *debounce_seconds = value;
    }
    if let Some(value) = params.recursive {
        *recursive = value;
    }
    Ok(())
}

fn create_trigger_from_update(
    params: &TaskUpdateParams,
    validate_cron: &impl Fn(&str) -> bool,
) -> Result<Option<Trigger>, String> {
    if let Some(schedule) = params.schedule.as_deref() {
        return validate_cron_schedule(schedule, validate_cron, |schedule| {
            format!("Invalid cron expression '{schedule}'.")
        })
        .map(|schedule_expr| Some(Trigger::Cron { schedule_expr }));
    }

    let Some(path) = params.path.as_deref() else {
        return Ok(None);
    };
    validate_watch_path(path)?;

    let events = match params.events.as_ref() {
        Some(event_strs) => WatchEvent::parse_list(event_strs)?,
        None => vec![WatchEvent::Create, WatchEvent::Modify],
    };

    Ok(Some(Trigger::Watch {
        path: path.to_string(),
        events,
        debounce_seconds: params.debounce_seconds.unwrap_or(2),
        recursive: params.recursive.unwrap_or(false),
    }))
}

pub(crate) fn watcher_restart_needed(params: &TaskUpdateParams) -> bool {
    params.path.is_some()
        || params.events.is_some()
        || params.debounce_seconds.is_some()
        || params.recursive.is_some()
        || params.cli.is_some()
        || params.prompt.is_some()
        || params.model.is_some()
        || params.effort.is_some()
}

fn validate_cron_schedule(
    schedule: &str,
    validate_cron: &impl Fn(&str) -> bool,
    invalid_message: impl FnOnce(&str) -> String,
) -> Result<String, String> {
    let trimmed = schedule.trim();
    if validate_cron(trimmed) {
        return Ok(trimmed.to_string());
    }
    Err(invalid_message(schedule))
}

fn update_expiration(duration: Option<i64>) -> Result<Option<chrono::DateTime<Utc>>, String> {
    match duration {
        Some(minutes) if minutes > 0 => Ok(Some(Utc::now() + chrono::Duration::minutes(minutes))),
        Some(_) => Err("duration_minutes must be positive".to_string()),
        None => Ok(None),
    }
}

pub(crate) fn parse_report_status(status: &str) -> Result<RunStatus, &'static str> {
    match status {
        "in_progress" => Ok(RunStatus::InProgress),
        "success" => Ok(RunStatus::Success),
        "error" => Ok(RunStatus::Error),
        _ => Err("Invalid status. Must be 'in_progress', 'success', or 'error'."),
    }
}

pub(crate) fn validate_report_summary(
    status: RunStatus,
    summary: Option<&str>,
) -> Result<(), &'static str> {
    if matches!(status, RunStatus::Success | RunStatus::Error) && summary.is_none() {
        return Err("A summary is required when reporting 'success' or 'error'.");
    }
    Ok(())
}

pub(crate) fn handle_timed_out_run(
    db: &crate::db::Database,
    run_id: &str,
    run: &RunLog,
) -> Option<CallToolResult> {
    let timeout_at = run.timeout_at?;
    if !run.status.is_active() || Utc::now() <= timeout_at {
        return None;
    }

    let _ = db.update_run_status(run_id, RunStatus::Timeout, Some("Execution timed out"));
    Some(error_result(&format!(
        "Run '{}' has timed out and can no longer be updated.",
        run_id
    )))
}

pub(crate) fn validate_run_transition(current: RunStatus, next: RunStatus) -> Result<(), String> {
    let valid = matches!(
        (current, next),
        (RunStatus::Pending, RunStatus::InProgress)
            | (RunStatus::InProgress, RunStatus::Success | RunStatus::Error)
            | (RunStatus::Pending, RunStatus::Success | RunStatus::Error)
    );
    if valid {
        return Ok(());
    }
    Err(format!("Invalid transition: {} -> {}", current, next))
}

pub(crate) fn update_agent_last_run(db: &crate::db::Database, run: &RunLog, status: RunStatus) {
    let success = match status {
        RunStatus::Success => Some(true),
        RunStatus::Error => Some(false),
        _ => None,
    };
    let Some(success) = success else {
        return;
    };

    let _ = db.update_agent_last_run(&run.background_agent_id, success);
}

pub(crate) fn new_agent_base(
    id: String,
    prompt: String,
    cli: Cli,
    model: Option<String>,
    working_dir: Option<String>,
    timeout_minutes: Option<u32>,
    log_path: String,
) -> Agent {
    Agent {
        id,
        prompt,
        cli,
        model,
        effort: None,
        working_dir,
        enabled: true,
        enable_at: None,
        created_at: Utc::now(),
        log_path,
        timeout_minutes: timeout_minutes.unwrap_or(15),
        expires_at: None,
        trigger: None,
        last_run_at: None,
        last_run_ok: None,
        last_triggered_at: None,
        trigger_count: 0,
        action: crate::domain::models::AgentAction::Headless,
    }
}

/// `Some(reason)` when `platform` is configured in canopy and its registry
/// entry is marked `headless = false` — that platform can host a live
/// interactive session but can never run a graph node, an ensemble member, a
/// background agent, or answer a probe (CM35, freebuff v0.1.2).
///
/// `None` for an *unconfigured* platform: no node/ensemble/agent handler
/// checks configuration membership today, so an unknown platform keeps its
/// existing behaviour at every call site — only a platform canopy knows about
/// can be known to be interactive-only.
///
/// Home resolution mirrors `Cli::strategy` (`CANOPY_HOME_OVERRIDE` first, then
/// `dirs::home_dir`) so handler tests can point it at a fixture config.
pub(crate) fn interactive_only_rejection(platform: &str) -> Option<String> {
    let home = std::env::var_os("CANOPY_HOME_OVERRIDE")
        .map(std::path::PathBuf::from)
        .or_else(dirs::home_dir)?;
    let config = crate::domain::canopy_config::CanopyConfig::load(&home.join(".canopy"));
    let cli = config.get_cli(platform)?;
    if cli.headless {
        return None;
    }
    Some(crate::domain::cli_config::interactive_only_reason(platform))
}

// ── Intelligence context helpers ─────────────────────────────────

use crate::db::Database;

/// Try to auto-detect the effective project_hash from session workdir,
/// falling back to the caller-supplied value. Sandbox mode is removed, so
/// sessions always run in the project workdir itself and
/// `map_workdir_out_of_sandbox` is the identity — knowledge is attributed
/// to (and read back from) that project directly.
pub(crate) fn resolve_effective_project_hash(
    db: &Database,
    provided: Option<&str>,
    agent_id: &str,
) -> Option<String> {
    if let Some(ph) = provided {
        return Some(ph.to_string());
    }
    db.get_session_workdir(agent_id).ok().flatten().map(|wd| {
        let mapped = db.map_workdir_out_of_sandbox(&wd).unwrap_or(wd);
        crate::domain::project::workdir_hash(&mapped)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::models::RunStatus;

    #[test]
    fn parse_report_status_valid() {
        assert!(matches!(
            parse_report_status("in_progress"),
            Ok(RunStatus::InProgress)
        ));
        assert!(matches!(
            parse_report_status("success"),
            Ok(RunStatus::Success)
        ));
        assert!(matches!(parse_report_status("error"), Ok(RunStatus::Error)));
    }

    #[test]
    fn parse_report_status_invalid() {
        assert!(parse_report_status("invalid").is_err());
        assert!(parse_report_status("").is_err());
        assert!(parse_report_status("pending").is_err());
    }

    #[test]
    fn validate_report_summary_success_requires_summary() {
        assert!(validate_report_summary(RunStatus::Success, Some("done")).is_ok());
        assert!(validate_report_summary(RunStatus::Success, None).is_err());
    }

    #[test]
    fn validate_report_summary_error_requires_summary() {
        assert!(validate_report_summary(RunStatus::Error, Some("failed")).is_ok());
        assert!(validate_report_summary(RunStatus::Error, None).is_err());
    }

    #[test]
    fn validate_report_summary_in_progress_no_summary_needed() {
        assert!(validate_report_summary(RunStatus::InProgress, None).is_ok());
        assert!(validate_report_summary(RunStatus::InProgress, Some("working")).is_ok());
    }

    #[test]
    fn validate_run_transition_valid() {
        assert!(validate_run_transition(RunStatus::Pending, RunStatus::InProgress).is_ok());
        assert!(validate_run_transition(RunStatus::InProgress, RunStatus::Success).is_ok());
        assert!(validate_run_transition(RunStatus::InProgress, RunStatus::Error).is_ok());
        assert!(validate_run_transition(RunStatus::Pending, RunStatus::Success).is_ok());
        assert!(validate_run_transition(RunStatus::Pending, RunStatus::Error).is_ok());
    }

    #[test]
    fn validate_run_transition_invalid() {
        assert!(validate_run_transition(RunStatus::Success, RunStatus::InProgress).is_err());
        assert!(validate_run_transition(RunStatus::Error, RunStatus::Pending).is_err());
        assert!(validate_run_transition(RunStatus::Success, RunStatus::Error).is_err());
    }

    #[test]
    fn update_expiration_positive_minutes() {
        let result = update_expiration(Some(30));
        assert!(result.is_ok());
        assert!(result.unwrap().is_some());
    }

    #[test]
    fn update_expiration_zero_minutes() {
        let result = update_expiration(Some(0));
        assert!(result.is_err());
    }

    #[test]
    fn update_expiration_negative_minutes() {
        let result = update_expiration(Some(-5));
        assert!(result.is_err());
    }

    #[test]
    fn update_expiration_none() {
        let result = update_expiration(None);
        assert!(result.is_ok());
        assert!(result.unwrap().is_none());
    }

    #[test]
    fn watcher_restart_needed_true() {
        let mut params = TaskUpdateParams {
            delivery_action: None,
            target_session_name: None,
            target_session_id: None,
            id: "test".to_string(),
            new_id: None,
            prompt: None,
            cli: None,
            model: None,
            effort: None,
            schedule: None,
            working_dir: None,
            duration_minutes: None,
            path: None,
            events: None,
            debounce_seconds: None,
            recursive: None,
            enabled: None,
            notify_on_success: None,
        };
        assert!(!watcher_restart_needed(&params));

        params.path = Some("/tmp/test".to_string());
        assert!(watcher_restart_needed(&params));

        params.path = None;
        params.events = Some(vec!["modify".to_string()]);
        assert!(watcher_restart_needed(&params));

        params.events = None;
        params.debounce_seconds = Some(5);
        assert!(watcher_restart_needed(&params));

        params.debounce_seconds = None;
        params.recursive = Some(true);
        assert!(watcher_restart_needed(&params));

        params.recursive = None;
        params.cli = Some("claude".to_string());
        assert!(watcher_restart_needed(&params));

        params.cli = None;
        params.prompt = Some("new prompt".to_string());
        assert!(watcher_restart_needed(&params));

        params.prompt = None;
        params.model = Some(Some("claude-4".to_string()));
        assert!(watcher_restart_needed(&params));
    }

    #[test]
    fn new_agent_base_sets_defaults() {
        let agent = new_agent_base(
            "test-id".to_string(),
            "test prompt".to_string(),
            Cli::new("opencode"),
            None,
            None,
            None,
            "/tmp/test.log".to_string(),
        );

        assert_eq!(agent.id, "test-id");
        assert_eq!(agent.prompt, "test prompt");
        assert_eq!(agent.cli.as_str(), "opencode");
        assert!(agent.model.is_none());
        assert!(agent.working_dir.is_none());
        assert!(agent.enabled);
        assert_eq!(agent.timeout_minutes, 15);
        assert!(agent.expires_at.is_none());
        assert!(agent.trigger.is_none());
        assert_eq!(agent.log_path, "/tmp/test.log");
    }

    #[test]
    fn new_agent_base_custom_timeout() {
        let agent = new_agent_base(
            "test-id".to_string(),
            "test".to_string(),
            Cli::new("opencode"),
            None,
            None,
            Some(30),
            "/tmp/test.log".to_string(),
        );
        assert_eq!(agent.timeout_minutes, 30);
    }

    #[test]
    fn apply_scalar_updates_prompt() {
        let mut agent = Agent {
            id: "test".to_string(),
            prompt: "old".to_string(),
            trigger: None,
            cli: Cli::new("opencode"),
            model: None,
            effort: None,
            working_dir: None,
            enabled: true,
            enable_at: None,
            created_at: Utc::now(),
            log_path: "/tmp/test.log".to_string(),
            timeout_minutes: 15,
            expires_at: None,
            last_run_at: None,
            last_run_ok: None,
            last_triggered_at: None,
            trigger_count: 0,
            action: crate::domain::models::AgentAction::Headless,
        };

        let params = TaskUpdateParams {
            delivery_action: None,
            target_session_name: None,
            target_session_id: None,
            id: "test".to_string(),
            new_id: None,
            prompt: Some("new prompt".to_string()),
            cli: None,
            model: None,
            effort: None,
            schedule: None,
            working_dir: None,
            duration_minutes: None,
            path: None,
            events: None,
            debounce_seconds: None,
            recursive: None,
            enabled: None,
            notify_on_success: None,
        };

        apply_scalar_updates(&mut agent, &params).unwrap();
        assert_eq!(agent.prompt, "new prompt");
    }

    #[test]
    fn apply_scalar_updates_enabled_toggle() {
        let mut agent = Agent {
            id: "test".to_string(),
            prompt: "test".to_string(),
            trigger: None,
            cli: Cli::new("opencode"),
            model: None,
            effort: None,
            working_dir: None,
            enabled: true,
            enable_at: None,
            created_at: Utc::now(),
            log_path: "/tmp/test.log".to_string(),
            timeout_minutes: 15,
            expires_at: None,
            last_run_at: None,
            last_run_ok: None,
            last_triggered_at: None,
            trigger_count: 0,
            action: crate::domain::models::AgentAction::Headless,
        };

        let params = TaskUpdateParams {
            delivery_action: None,
            target_session_name: None,
            target_session_id: None,
            id: "test".to_string(),
            new_id: None,
            prompt: None,
            cli: None,
            model: None,
            effort: None,
            schedule: None,
            working_dir: None,
            duration_minutes: None,
            path: None,
            events: None,
            debounce_seconds: None,
            recursive: None,
            enabled: Some(false),
            notify_on_success: None,
        };

        apply_scalar_updates(&mut agent, &params).unwrap();
        assert!(!agent.enabled);
    }

    #[test]
    fn apply_scalar_updates_empty_params_no_change() {
        let mut agent = Agent {
            id: "test".to_string(),
            prompt: "original".to_string(),
            trigger: None,
            cli: Cli::new("opencode"),
            model: Some("model-1".to_string()),
            effort: None,
            working_dir: Some("/original".to_string()),
            enabled: true,
            enable_at: None,
            created_at: Utc::now(),
            log_path: "/tmp/test.log".to_string(),
            timeout_minutes: 15,
            expires_at: None,
            last_run_at: None,
            last_run_ok: None,
            last_triggered_at: None,
            trigger_count: 0,
            action: crate::domain::models::AgentAction::Headless,
        };

        let params = TaskUpdateParams {
            delivery_action: None,
            target_session_name: None,
            target_session_id: None,
            id: "test".to_string(),
            new_id: None,
            prompt: None,
            cli: None,
            model: None,
            effort: None,
            schedule: None,
            working_dir: None,
            duration_minutes: None,
            path: None,
            events: None,
            debounce_seconds: None,
            recursive: None,
            enabled: None,
            notify_on_success: None,
        };

        apply_scalar_updates(&mut agent, &params).unwrap();
        assert_eq!(agent.prompt, "original");
        assert_eq!(agent.model, Some("model-1".to_string()));
        assert_eq!(agent.working_dir, Some("/original".to_string()));
        assert!(agent.enabled);
    }

    #[test]
    fn prepare_cron_task_valid() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(&dir.path().join("test.db")).unwrap();
        let params = TaskAddParams {
            delivery_action: None,
            target_session_name: None,
            target_session_id: None,
            id: "test-agent".to_string(),
            prompt: "Run tests".to_string(),
            schedule: "0 9 * * *".to_string(),
            cli: Some("opencode".to_string()),
            model: None,
            effort: None,
            duration_minutes: None,
            working_dir: None,
            timeout_minutes: None,
        };

        let result = prepare_cron_task(&db, &params, &|_| true);
        assert!(result.is_ok());
        let prepared = result.unwrap();
        assert_eq!(prepared.schedule_expr, "0 9 * * *");
        assert_eq!(prepared.cli.as_str(), "opencode");
    }

    #[test]
    fn prepare_cron_task_invalid_id() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(&dir.path().join("test.db")).unwrap();
        let params = TaskAddParams {
            delivery_action: None,
            target_session_name: None,
            target_session_id: None,
            id: "".to_string(),
            prompt: "Run tests".to_string(),
            schedule: "0 9 * * *".to_string(),
            cli: None,
            model: None,
            effort: None,
            duration_minutes: None,
            working_dir: None,
            timeout_minutes: None,
        };

        let result = prepare_cron_task(&db, &params, &|_| true);
        assert!(result.is_err());
    }

    #[test]
    fn prepare_cron_task_invalid_schedule() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(&dir.path().join("test.db")).unwrap();
        // Explicit engine so the failure under test is the schedule, not the
        // crew resolution that now precedes it.
        let params = TaskAddParams {
            delivery_action: None,
            target_session_name: None,
            target_session_id: None,
            id: "test-agent".to_string(),
            prompt: "Run tests".to_string(),
            schedule: "not a cron".to_string(),
            cli: Some("opencode".to_string()),
            model: None,
            effort: None,
            duration_minutes: None,
            working_dir: None,
            timeout_minutes: None,
        };

        let result = prepare_cron_task(&db, &params, &|_| false);
        assert!(result.is_err());
    }

    #[test]
    fn prepare_watch_task_valid() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(&dir.path().join("test.db")).unwrap();
        let params = TaskWatchParams {
            delivery_action: None,
            target_session_name: None,
            target_session_id: None,
            id: "test-watcher".to_string(),
            path: "/tmp/test".to_string(),
            events: vec!["create".to_string(), "modify".to_string()],
            prompt: "Check files".to_string(),
            cli: Some("claude".to_string()),
            model: None,
            effort: None,
            debounce_seconds: Some(5),
            recursive: Some(true),
            timeout_minutes: None,
        };

        let result = prepare_watch_task(&db, &params);
        assert!(result.is_ok());
        let prepared = result.unwrap();
        assert_eq!(prepared.cli.as_str(), "claude");
        assert_eq!(prepared.debounce_seconds, 5);
        assert!(prepared.recursive);
        assert_eq!(prepared.events.len(), 2);
    }

    #[test]
    fn prepare_watch_task_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(&dir.path().join("test.db")).unwrap();
        let params = TaskWatchParams {
            delivery_action: None,
            target_session_name: None,
            target_session_id: None,
            id: "test-watcher".to_string(),
            path: "/tmp/test".to_string(),
            events: vec!["modify".to_string()],
            prompt: "Check files".to_string(),
            cli: Some("opencode".to_string()),
            model: None,
            effort: None,
            debounce_seconds: None,
            recursive: None,
            timeout_minutes: None,
        };

        let prepared = prepare_watch_task(&db, &params).expect("prepare_watch_task should succeed");
        assert_eq!(prepared.debounce_seconds, 2); // default
        assert!(!prepared.recursive); // default
    }

    #[test]
    fn prepare_watch_task_invalid_path() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(&dir.path().join("test.db")).unwrap();
        let params = TaskWatchParams {
            delivery_action: None,
            target_session_name: None,
            target_session_id: None,
            id: "test-watcher".to_string(),
            path: "".to_string(),
            events: vec!["modify".to_string()],
            prompt: "Check files".to_string(),
            cli: None,
            model: None,
            effort: None,
            debounce_seconds: None,
            recursive: None,
            timeout_minutes: None,
        };

        let result = prepare_watch_task(&db, &params);
        assert!(result.is_err());
    }

    /// Without an explicit engine, cron preparation cascades through the
    /// default crew to its first available member.
    #[test]
    fn prepare_cron_task_without_cli_uses_default_crew() {
        use crate::daemon::default_crew::DEFAULT_CREW;
        use crate::db::roster_entries::{NewRosterEntry, RosterState};
        use crate::domain::crews::CrewMember;

        fn crew_member(platform: &str) -> CrewMember {
            CrewMember {
                position: 0,
                platform: platform.to_string(),
                model: None,
                model_ref: None,
                timeout_minutes: None,
                infra_retry_limit: None,
                infra_crash_max_seconds: None,
                infra_backoff_seconds: None,
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(&dir.path().join("test.db")).unwrap();
        db.crew_create(
            DEFAULT_CREW,
            None,
            &[
                crew_member("antigravity"),
                crew_member("muse"),
                crew_member("claude"),
            ],
            &[],
        )
        .unwrap();
        db.roster_upsert(NewRosterEntry {
            platform: "antigravity",
            model_pattern: None,
            state: RosterState::Unavailable,
            reason: Some("quota"),
            until: None,
        })
        .unwrap();
        let params = TaskAddParams {
            delivery_action: None,
            target_session_name: None,
            target_session_id: None,
            id: "crew-agent".to_string(),
            prompt: "Run tests".to_string(),
            schedule: "0 9 * * *".to_string(),
            cli: None,
            model: None,
            effort: None,
            duration_minutes: None,
            working_dir: None,
            timeout_minutes: None,
        };

        let prepared = prepare_cron_task(&db, &params, &|_| true).unwrap();
        assert_eq!(prepared.cli.as_str(), "muse");
    }

    /// An exhausted default crew fails cron preparation loudly, naming the
    /// crew — and an explicit engine is still honoured untouched.
    #[test]
    fn prepare_cron_task_exhausted_crew_fails_naming_crew() {
        use crate::daemon::default_crew::DEFAULT_CREW;
        use crate::db::roster_entries::{NewRosterEntry, RosterState};
        use crate::domain::crews::CrewMember;

        fn crew_member(platform: &str) -> CrewMember {
            CrewMember {
                position: 0,
                platform: platform.to_string(),
                model: None,
                model_ref: None,
                timeout_minutes: None,
                infra_retry_limit: None,
                infra_crash_max_seconds: None,
                infra_backoff_seconds: None,
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(&dir.path().join("test.db")).unwrap();
        db.crew_create(
            DEFAULT_CREW,
            None,
            &[crew_member("antigravity"), crew_member("muse")],
            &[],
        )
        .unwrap();
        for platform in ["antigravity", "muse"] {
            db.roster_upsert(NewRosterEntry {
                platform,
                model_pattern: None,
                state: RosterState::Unavailable,
                reason: Some("quota"),
                until: None,
            })
            .unwrap();
        }
        let params = TaskAddParams {
            delivery_action: None,
            target_session_name: None,
            target_session_id: None,
            id: "crew-agent".to_string(),
            prompt: "Run tests".to_string(),
            schedule: "0 9 * * *".to_string(),
            cli: None,
            model: None,
            effort: None,
            duration_minutes: None,
            working_dir: None,
            timeout_minutes: None,
        };

        let Err(err) = prepare_cron_task(&db, &params, &|_| true) else {
            panic!("an exhausted crew must fail");
        };
        assert!(err.contains(DEFAULT_CREW), "must name the crew: {err}");

        let explicit = TaskAddParams {
            cli: Some("opencode".to_string()),
            ..params
        };
        let prepared = prepare_cron_task(&db, &explicit, &|_| true).unwrap();
        assert_eq!(prepared.cli.as_str(), "opencode");
    }

    /// Without an explicit engine, watch preparation also cascades through
    /// the default crew; an explicit engine is honoured.
    #[test]
    fn prepare_watch_task_without_cli_uses_default_crew() {
        use crate::daemon::default_crew::DEFAULT_CREW;
        use crate::db::roster_entries::{NewRosterEntry, RosterState};
        use crate::domain::crews::CrewMember;

        fn crew_member(platform: &str) -> CrewMember {
            CrewMember {
                position: 0,
                platform: platform.to_string(),
                model: None,
                model_ref: None,
                timeout_minutes: None,
                infra_retry_limit: None,
                infra_crash_max_seconds: None,
                infra_backoff_seconds: None,
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(&dir.path().join("test.db")).unwrap();
        db.crew_create(
            DEFAULT_CREW,
            None,
            &[crew_member("antigravity"), crew_member("claude")],
            &[],
        )
        .unwrap();
        db.roster_upsert(NewRosterEntry {
            platform: "antigravity",
            model_pattern: None,
            state: RosterState::Unavailable,
            reason: Some("quota"),
            until: None,
        })
        .unwrap();
        let params = TaskWatchParams {
            delivery_action: None,
            target_session_name: None,
            target_session_id: None,
            id: "crew-watcher".to_string(),
            path: "/tmp/test".to_string(),
            events: vec!["modify".to_string()],
            prompt: "Check files".to_string(),
            cli: None,
            model: None,
            effort: None,
            debounce_seconds: None,
            recursive: None,
            timeout_minutes: None,
        };

        let prepared = prepare_watch_task(&db, &params).unwrap();
        assert_eq!(prepared.cli.as_str(), "claude");

        let explicit = TaskWatchParams {
            cli: Some("opencode".to_string()),
            ..params
        };
        let prepared = prepare_watch_task(&db, &explicit).unwrap();
        assert_eq!(prepared.cli.as_str(), "opencode");
    }

    /// Regression test for T22: `agent_update` on a cron agent with a
    /// schedule containing `*` (e.g. "30 * * * *") must apply cleanly.
    /// Uses the real `crate::scheduler::validate_cron` validator, matching
    /// the scheduler module's own tests for `*`-bearing expressions.
    #[test]
    fn apply_trigger_updates_cron_schedule_with_asterisks() {
        let mut agent = Agent {
            id: "cron-agent".to_string(),
            prompt: "run".to_string(),
            trigger: Some(Trigger::Cron {
                schedule_expr: "0 9 * * *".to_string(),
            }),
            cli: Cli::new("opencode"),
            model: None,
            effort: None,
            working_dir: None,
            enabled: true,
            enable_at: None,
            created_at: Utc::now(),
            log_path: "/tmp/test.log".to_string(),
            timeout_minutes: 15,
            expires_at: None,
            last_run_at: None,
            last_run_ok: None,
            last_triggered_at: None,
            trigger_count: 0,
            action: crate::domain::models::AgentAction::Headless,
        };

        let params = TaskUpdateParams {
            delivery_action: None,
            target_session_name: None,
            target_session_id: None,
            id: "cron-agent".to_string(),
            new_id: None,
            prompt: None,
            cli: None,
            model: None,
            effort: None,
            schedule: Some("30 * * * *".to_string()),
            working_dir: None,
            duration_minutes: None,
            path: None,
            events: None,
            debounce_seconds: None,
            recursive: None,
            enabled: None,
            notify_on_success: None,
        };

        let result = apply_trigger_updates(&mut agent, &params, &crate::scheduler::validate_cron);
        assert!(result.is_ok());
        match agent.trigger {
            Some(Trigger::Cron { schedule_expr }) => {
                assert_eq!(schedule_expr, "30 * * * *");
            }
            other => panic!("expected Trigger::Cron, got {other:?}"),
        }
    }

    #[test]
    fn validate_cron_schedule_valid() {
        let result = validate_cron_schedule("0 9 * * *", &crate::scheduler::validate_cron, |s| {
            format!("Invalid: {}", s)
        });
        assert!(result.is_ok());
    }

    #[test]
    fn validate_cron_schedule_invalid() {
        let result = validate_cron_schedule("invalid", &crate::scheduler::validate_cron, |s| {
            format!("Invalid: {}", s)
        });
        assert!(result.is_err());
    }

    #[test]
    fn validate_cron_schedule_empty() {
        let result = validate_cron_schedule("", &crate::scheduler::validate_cron, |s| {
            format!("Invalid: {}", s)
        });
        assert!(result.is_err());
    }

    #[test]
    fn resolve_effective_project_hash_with_explicit_hash() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(&dir.path().join("test.db")).unwrap();
        let result = resolve_effective_project_hash(&db, Some("explicit-hash"), "test-agent");
        assert_eq!(result, Some("explicit-hash".to_string()));
    }

    #[test]
    fn resolve_effective_project_hash_none() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(&dir.path().join("test.db")).unwrap();
        let result = resolve_effective_project_hash(&db, None, "test-agent");
        assert!(result.is_none());
    }

    #[test]
    fn resolve_effective_project_hash_explicit_wins() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(&dir.path().join("test.db")).unwrap();
        let result = resolve_effective_project_hash(&db, Some("explicit"), "test-agent");
        assert_eq!(result, Some("explicit".to_string()));
    }
}
