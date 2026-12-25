//! MCP handler tools split out of `daemon::handler` (agent/task/scheduled-send tools).
//! Moved verbatim; tool names, schemas, and behaviour unchanged.

use crate::application::ports::{AgentRepository, RunRepository};
use crate::daemon::agent_graph_migration::{
    remove_agent_backing_graph, sync_agent_backing, sync_backing_after_update,
    with_backing_run_stats,
};
use crate::daemon::cpu_quota;
use crate::daemon::handler::{TaskTriggerHandler, SESSION_LIST_DEFAULT_LIMIT};
use crate::daemon::handler_formatting::{
    agent_detail_json, append_send_session_section, append_temporal_agents_section,
    build_json_result, format_agent_info, format_log_output, format_session_info, format_uptime,
    internal_error, make_log_path, recent_runs_output, resolve_log_path, transport_details,
};
use crate::daemon::handler_helpers::{
    apply_scalar_updates, apply_trigger_updates, handle_timed_out_run, new_agent_base,
    parse_report_status, prepare_cron_task, prepare_watch_task, update_agent_last_run,
    validate_report_summary, validate_run_transition,
};
use crate::daemon::handler_send_session::{
    build_send_action, caller_session_id, classify_action, AddAction,
};
use crate::daemon::helpers::{data_dir, error_result, notify_run_result, success_result};
use crate::daemon::params::*;
use crate::daemon::params_extract::Parameters;
use crate::daemon::process::RealRunner;
use crate::domain::canopy_config::CanopyConfig;
use crate::domain::daemon_config::DaemonConfig;
use crate::domain::models::Trigger;
use crate::domain::models::{AgentAction, Cli};
use crate::domain::validation::validate_id;
use axum::http::request::Parts;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::tool;
use rmcp::tool_router;
use rmcp::ErrorData as McpError;
use std::sync::Arc;

#[tool_router(router = tool_router_agents, vis = "pub(crate)")]
impl TaskTriggerHandler {
    /// Create or update an agent. Supports cron triggers (schedule), watch triggers
    /// (path + events), or manual-only agents (no trigger). When updating an existing
    /// agent, only the fields you provide are changed.
    pub(crate) async fn agent_edit_add_impl(
        &self,
        params: TaskAddParams,
        parts: Option<&Parts>,
    ) -> Result<CallToolResult, McpError> {
        use crate::scheduler::validate_cron;

        match classify_action(
            params.delivery_action.as_deref(),
            params.target_session_name.as_deref(),
            params.target_session_id.as_deref(),
        ) {
            Ok(AddAction::Send) => return self.send_agent_add(&params, parts).await,
            Ok(AddAction::Headless) => {}
            Err(e) => return Ok(error_result(&e)),
        }

        let prepared = match prepare_cron_task(&self.db, &params, &validate_cron) {
            Ok(prepared) => prepared,
            Err(e) => return Ok(error_result(&e)),
        };

        if let Some(msg) =
            crate::daemon::handler_helpers::interactive_only_rejection(prepared.cli.as_str())
        {
            return Ok(error_result(&msg));
        }

        if let Err(error) =
            crate::domain::cli_strategy::ensure_cli_installed(prepared.cli.as_str()).await
        {
            return Ok(error_result(&error.message()));
        }

        let log_path = make_log_path(&params.id)?;
        let mut agent = new_agent_base(
            params.id.clone(),
            params.prompt,
            prepared.cli,
            params.model,
            params.working_dir,
            params.timeout_minutes,
            log_path,
        );
        agent.effort = params.effort;
        agent.trigger = Some(Trigger::Cron {
            schedule_expr: prepared.schedule_expr.clone(),
        });
        agent.expires_at = prepared.expires_at;

        self.db.upsert_agent(&agent).map_err(internal_error)?;
        sync_agent_backing(&self.db, &agent);
        if let Some(workdir) = agent.working_dir.as_deref() {
            if crate::domain::project::should_auto_register(std::path::Path::new(workdir)) {
                if let Err(e) = self.db.register_project_path(std::path::Path::new(workdir)) {
                    tracing::debug!("Could not register project at {workdir}: {e}");
                }
            }
        }
        self.scheduler_notify.notify_one();

        Ok(success_result(&format!(
            "Agent '{}' registered with schedule '{}'{}\nThe daemon's internal scheduler will execute this agent automatically.",
            agent.id,
            prepared.schedule_expr,
            agent
                .expires_at
                .map(|expires_at| format!(" (expires: {})", expires_at.to_rfc3339()))
                .unwrap_or_default()
        )))
    }

    /// Register a file or directory watcher.
    pub(crate) async fn agent_edit_watch_impl(
        &self,
        params: TaskWatchParams,
        parts: Option<&Parts>,
    ) -> Result<CallToolResult, McpError> {
        match classify_action(
            params.delivery_action.as_deref(),
            params.target_session_name.as_deref(),
            params.target_session_id.as_deref(),
        ) {
            Ok(AddAction::Send) => return self.send_agent_watch(&params, parts).await,
            Ok(AddAction::Headless) => {}
            Err(e) => return Ok(error_result(&e)),
        }

        let prepared = match prepare_watch_task(&self.db, &params) {
            Ok(prepared) => prepared,
            Err(e) => return Ok(error_result(&e)),
        };

        if let Err(error) =
            crate::domain::cli_strategy::ensure_cli_installed(prepared.cli.as_str()).await
        {
            return Ok(error_result(&error.message()));
        }

        let log_path = make_log_path(&params.id)?;
        let mut agent = new_agent_base(
            params.id.clone(),
            params.prompt,
            prepared.cli,
            params.model,
            None,
            params.timeout_minutes,
            log_path,
        );
        agent.effort = params.effort;
        agent.trigger = Some(Trigger::Watch {
            path: params.path.clone(),
            events: prepared.events,
            debounce_seconds: prepared.debounce_seconds,
            recursive: prepared.recursive,
        });

        self.db.upsert_agent(&agent).map_err(internal_error)?;
        sync_agent_backing(&self.db, &agent);

        // Watch agents fire through their backing graph (id == agent id).
        let backing = self
            .db
            .get_graph(&agent.id)
            .map_err(internal_error)?
            .ok_or_else(|| internal_error(format!("Agent '{}' backing graph missing", agent.id)))?;
        if let Err(e) = self.watcher_engine.start_graph_watcher(&backing).await {
            tracing::warn!("Watcher '{}' saved but failed to start: {}", agent.id, e);
            return Ok(CallToolResult::success(vec![ContentBlock::text(format!(
                "Watcher '{}' registered but could not start watching '{}': {}. It will be retried on daemon restart.",
                agent.id, params.path, e
            ))]));
        }

        Ok(success_result(&format!(
            "Watcher '{}' active on '{}' for events: {:?}",
            agent.id, params.path, params.events
        )))
    }

    /// List all registered agents with status.
    pub(crate) async fn agent_list_impl(&self) -> Result<CallToolResult, McpError> {
        let agents = self
            .db
            .list_agents()
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let corrupt = self
            .db
            .list_corrupt_agents()
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;

        if agents.is_empty() && corrupt.is_empty() {
            return Ok(success_result("No agents registered."));
        }

        let mut lines = vec![format!(
            "Found {} agent(s){}:\n",
            agents.len(),
            if corrupt.is_empty() {
                String::new()
            } else {
                format!(" ({} corrupt)", corrupt.len())
            }
        )];

        for a in &agents {
            let a = with_backing_run_stats(&self.db, a.clone());
            let mut info = format_agent_info(&a);

            if a.is_watch() {
                let runtime_active = self.watcher_engine.is_active(&a.id).await;
                let watch_status = if !a.enabled {
                    "paused"
                } else if runtime_active {
                    "active"
                } else {
                    "registered (not running)"
                };
                info.push_str(&format!("  Watch status: {}\n", watch_status));
            }

            lines.push(info);
        }

        for c in &corrupt {
            lines.push(format!(
                "- **{}** [corrupt config] — trigger_config failed to parse: {}\n",
                c.id, c.error
            ));
        }

        Ok(CallToolResult::success(vec![ContentBlock::text(
            lines.join("\n"),
        )]))
    }

    /// Get one agent's full stored definition.
    pub(crate) async fn agent_get_impl(&self, params: IdParam) -> Result<CallToolResult, McpError> {
        let IdParam { id } = params;
        let Some(agent) = self.db.get_agent(&id).map_err(internal_error)? else {
            return Ok(error_result(&format!("agent '{}' not found", id)));
        };
        let agent = with_backing_run_stats(&self.db, agent);
        let notify = self
            .db
            .agent_notify_on_success(&id)
            .map_err(internal_error)?;
        Ok(build_json_result(&agent_detail_json(&agent, notify)))
    }

    /// List interactive sessions that an interactive hook can address.
    #[tool(
        name = "session_list",
        description = "List live interactive sessions with the exact ids an interactive graph hook's target_session_id accepts. Pass session_id to look one up; read-only, no session is woken."
    )]
    pub(crate) async fn session_list(
        &self,
        Parameters(params): Parameters<SessionListParams>,
    ) -> Result<CallToolResult, McpError> {
        let limit = params
            .limit
            .unwrap_or(SESSION_LIST_DEFAULT_LIMIT)
            .clamp(1, 200) as i64;

        let session_id = params.session_id.as_deref().map(str::trim);
        if let Some(session_id) = session_id {
            if session_id.is_empty() {
                return Ok(error_result("No session found with ID ''"));
            }

            let session = self
                .db
                .get_hookable_session(session_id)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?;
            let Some(session) = session else {
                return Ok(error_result(&format!(
                    "No session found with ID '{session_id}'"
                )));
            };

            let info = format_session_info(&session) + self.pending_first_prompt_note(&session.id);
            return Ok(success_result(&info));
        }

        let sessions = self
            .db
            .list_hookable_sessions(limit)
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        if sessions.is_empty() {
            return Ok(success_result("No live interactive sessions found."));
        }

        let mut lines = vec![format!(
            "Found {} live interactive session(s):\n",
            sessions.len()
        )];
        lines.extend(sessions.iter().map(|session| {
            format_session_info(session) + self.pending_first_prompt_note(&session.id)
        }));
        Ok(CallToolResult::success(vec![ContentBlock::text(
            lines.join("\n"),
        )]))
    }

    /// Rename a live interactive session.
    #[tool(
        name = "session_rename",
        description = "Rename a live interactive session. target accepts a live session id or name; new_name must be 1-32 chars of lowercase a-z, digits, or '-'."
    )]
    pub(crate) async fn session_rename(
        &self,
        Parameters(params): Parameters<SessionRenameParams>,
    ) -> Result<CallToolResult, McpError> {
        let target = params.target.trim();
        if target.is_empty() {
            return Ok(error_result("Target session id or name must not be empty."));
        }
        match crate::sessions::rename::rename_live_session(
            &self.db,
            self.hub.as_deref(),
            target,
            &params.new_name,
        ) {
            Ok(result) => Ok(build_json_result(&serde_json::json!({
                "id": result.id,
                "old_name": result.old_name,
                "new_name": result.new_name,
            }))),
            Err(err) => Ok(error_result(&err)),
        }
    }

    /// Set the harness conversation id of a stored interactive session.
    #[tool(
        name = "session_set_conversation",
        description = "Set the harness conversation id of a stored interactive session. target accepts a session id or name (including non-live sessions); for claude the id must be a UUID present on disk, and for other CLIs any non-empty id without whitespace."
    )]
    pub(crate) async fn session_set_conversation(
        &self,
        Parameters(params): Parameters<SessionSetConversationParams>,
    ) -> Result<CallToolResult, McpError> {
        let target = params.target.trim();
        if target.is_empty() {
            return Ok(error_result("Target session id or name must not be empty."));
        }
        match crate::sessions::conversation_id::set_session_conversation(
            &self.db,
            target,
            &params.conversation_id,
        ) {
            Ok(result) => Ok(build_json_result(&serde_json::json!({
                "id": result.id,
                "name": result.name,
                "cli": result.cli,
                "old_conversation_id": result.old_conversation_id,
                "new_conversation_id": result.new_conversation_id,
            }))),
            Err(err) => Ok(error_result(&err)),
        }
    }

    /// Remove an agent completely.
    pub(crate) async fn agent_edit_remove_impl(
        &self,
        params: IdParam,
    ) -> Result<CallToolResult, McpError> {
        let IdParam { id } = params;
        let _ = self.watcher_engine.stop_watcher(&id).await;

        // Deletes by id without parsing the stored row, so a corrupt row
        // (e.g. malformed trigger_config) can always be removed — it must
        // never block its own repair.
        let deleted = self
            .db
            .delete_agent(&id)
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;

        if !deleted {
            return Ok(error_result(&format!("No agent found with ID '{}'", id)));
        }

        if let Err(e) = remove_agent_backing_graph(&self.db, &id) {
            tracing::warn!("Agent '{id}' backing graph removal skipped: {e:#}");
        }

        self.scheduler_notify.notify_one();
        Ok(success_result(&format!("Agent '{}' removed", id)))
    }

    /// Enable a disabled agent.
    pub(crate) async fn agent_edit_enable_impl(
        &self,
        params: IdParam,
    ) -> Result<CallToolResult, McpError> {
        let IdParam { id } = params;
        let Some(existing) = self
            .db
            .get_agent(&id)
            .map_err(|e| McpError::internal_error(e.to_string(), None))?
        else {
            return Ok(error_result(&format!("No agent found with ID '{}'", id)));
        };

        if existing.is_expired() {
            let mut updated = existing.clone();
            updated.expires_at = None;
            self.db
                .upsert_agent(&updated)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        }

        self.db
            .update_agent_enabled(&id, true)
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;

        if let Ok(Some(refreshed)) = self.db.get_agent(&id) {
            sync_agent_backing(&self.db, &refreshed);
        }

        self.scheduler_notify.notify_one();

        if existing.is_watch() {
            // Watch agents fire through their backing graph.
            if let Ok(Some(backing)) = self.db.get_graph(&id) {
                let _ = self.watcher_engine.start_graph_watcher(&backing).await;
            }
        }

        Ok(success_result(&format!("Agent '{}' enabled", id)))
    }

    /// Schedule a one-shot future enable for a disabled agent.
    pub(crate) async fn agent_edit_schedule_impl(
        &self,
        params: AgentScheduleEnableParams,
    ) -> Result<CallToolResult, McpError> {
        let AgentScheduleEnableParams { id, at } = params;
        let Some(_existing) = self
            .db
            .get_agent(&id)
            .map_err(|e| McpError::internal_error(e.to_string(), None))?
        else {
            return Ok(error_result(&format!("No agent found with ID '{}'", id)));
        };

        let at = match chrono::DateTime::parse_from_rfc3339(&at) {
            Ok(dt) => dt.with_timezone(&chrono::Utc),
            Err(e) => {
                return Ok(error_result(&format!(
                    "Invalid ISO 8601 timestamp '{}': {}",
                    at, e
                )));
            }
        };

        self.db
            .schedule_agent_enable(&id, at)
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;

        if let Ok(Some(refreshed)) = self.db.get_agent(&id) {
            sync_agent_backing(&self.db, &refreshed);
        }

        self.scheduler_notify.notify_one();

        Ok(success_result(&format!(
            "Agent '{}' scheduled to enable at {}",
            id,
            at.to_rfc3339()
        )))
    }

    /// Disable an agent without removing it.
    pub(crate) async fn agent_edit_disable_impl(
        &self,
        params: IdParam,
    ) -> Result<CallToolResult, McpError> {
        let IdParam { id } = params;
        let Some(existing) = self
            .db
            .get_agent(&id)
            .map_err(|e| McpError::internal_error(e.to_string(), None))?
        else {
            return Ok(error_result(&format!("No agent found with ID '{}'", id)));
        };

        self.db
            .update_agent_enabled(&id, false)
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;

        if let Ok(Some(refreshed)) = self.db.get_agent(&id) {
            sync_agent_backing(&self.db, &refreshed);
        }

        if existing.is_watch() {
            let _ = self.watcher_engine.stop_watcher(&id).await;
        }

        self.scheduler_notify.notify_one();
        Ok(success_result(&format!("Agent '{}' disabled", id)))
    }

    /// Execute an agent immediately, outside its schedule.
    pub(crate) async fn agent_edit_run_impl(
        &self,
        params: IdParam,
    ) -> Result<CallToolResult, McpError> {
        let IdParam { id } = params;
        let existing = self
            .db
            .get_agent(&id)
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;

        let Some(agent) = existing else {
            return Ok(error_result(&format!("No agent found with ID '{}'", id)));
        };

        let executor = Arc::clone(&self.executor);
        let notification_service = self.notification_service.clone();
        let agent_id = id.clone();

        tokio::spawn(async move {
            let result = executor.execute_agent(&agent, true).await;
            notify_run_result(&notification_service, &agent_id, result);
        });

        Ok(success_result(&format!(
            "Agent '{}' launched in background. Use `agent logs` to check progress.",
            id
        )))
    }

    /// Get daemon status and statistics.
    pub(crate) async fn agent_status_impl(&self) -> Result<CallToolResult, McpError> {
        let agents = self
            .db
            .list_agents()
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;

        let active_agents = agents
            .iter()
            .filter(|a| a.enabled && !a.is_expired())
            .count();
        let active_watchers = self.watcher_engine.active_count().await;
        let uptime_str = format_uptime(self.start_time.elapsed().as_secs());
        let log_dir = data_dir()
            .map(|d| d.join("logs").to_string_lossy().to_string())
            .unwrap_or_else(|_| "unknown".to_string());

        let cron_count = agents.iter().filter(|a| a.is_cron()).count();
        let watch_count = agents.iter().filter(|a| a.is_watch()).count();
        let manual_count = agents.len() - cron_count - watch_count;

        let (transport, port_str) = transport_details(self.port);

        let mut status = format!(
            "canopy v{}\n\
             Uptime: {}\n\
             Transport: {}\n\
             Port: {}\n\
             Scheduler: internal (tokio)\n\
             Active agents: {} / {} (cron: {}, watch: {}, manual: {})\n\
             Active watchers: {}\n\
             Log directory: {}",
            env!("CARGO_PKG_VERSION"),
            uptime_str,
            transport,
            port_str,
            active_agents,
            agents.len(),
            cron_count,
            watch_count,
            manual_count,
            active_watchers,
            log_dir,
        );

        append_send_session_section(&mut status, &agents);
        append_temporal_agents_section(&mut status, &agents);

        // CB91: the RAG store's latest computed health, read from memory —
        // no store scan on a status call.
        let health = self.ingestion.rag_health();
        status.push_str(&format!("\nRAG store health: {}", health.status.as_str()));
        for reason in &health.reasons {
            status.push_str(&format!("\n  - {reason}"));
        }

        // FR5: the CPU quota cap — configured value vs what the cgroup
        // enforces. The probe is a read-only `systemctl show`.
        let configured = data_dir()
            .map(|dir| CanopyConfig::load(&dir).daemon.cpu_quota_percent)
            .unwrap_or_else(|_| DaemonConfig::default().cpu_quota_percent);
        status.push_str(&cpu_quota::status_section(configured, &RealRunner));
        let system_info = crate::system::SystemInfo::new();
        status.push_str(&system_info.cpu_temp_status_section());

        Ok(CallToolResult::success(vec![ContentBlock::text(status)]))
    }

    /// Get log output for an agent.
    pub(crate) async fn agent_logs_impl(
        &self,
        params: TaskLogsParams,
    ) -> Result<CallToolResult, McpError> {
        let log_path = resolve_log_path(&self.db, &params.id)?;
        let path = std::path::Path::new(&log_path);
        if !path.exists() {
            return Ok(success_result(&format!(
                "No logs found for '{}'. The agent has not been executed yet.",
                params.id
            )));
        }

        let output = format_log_output(
            path,
            &params.id,
            params.since.as_deref(),
            params.lines.unwrap_or(50),
        )?;
        let Some(run_info) = recent_runs_output(&self.db, &params.id) else {
            return Ok(CallToolResult::success(vec![ContentBlock::text(output)]));
        };

        Ok(CallToolResult::success(vec![ContentBlock::text(format!(
            "{output}{run_info}"
        ))]))
    }

    /// Update fields of an existing agent without recreating it.
    pub(crate) async fn agent_edit_update_impl(
        &self,
        params: TaskUpdateParams,
        parts: Option<&Parts>,
    ) -> Result<CallToolResult, McpError> {
        use crate::scheduler::validate_cron;

        if let Err(e) = validate_id(&params.id) {
            return Ok(error_result(&e));
        }

        let Some(mut agent) = self.db.get_agent(&params.id).map_err(internal_error)? else {
            return Ok(error_result(&format!(
                "No agent found with ID '{}'",
                params.id
            )));
        };

        if let Some(new_id) = params.new_id.as_deref() {
            if new_id != params.id {
                if let Err(e) = validate_id(new_id) {
                    return Ok(error_result(&e));
                }
                let new_log_path = make_log_path(new_id)?;

                if agent.is_watch() {
                    let _ = self.watcher_engine.stop_watcher(&params.id).await;
                }

                if let Err(e) = self.db.rename_agent(&params.id, new_id, &new_log_path) {
                    return Ok(error_result(&e.to_string()));
                }

                agent.id = new_id.to_string();
                agent.log_path = new_log_path;
            }
        }

        if let Err(e) = apply_scalar_updates(&mut agent, &params) {
            return Ok(error_result(&e));
        }

        if params.delivery_action.is_some()
            || params.target_session_name.is_some()
            || params.target_session_id.is_some()
        {
            // Patch semantics: a target-only call keeps the agent's current
            // action (so a send agent can be re-targeted, while a headless
            // agent is still refused), and an action-only call on a send agent
            // keeps its existing target instead of demanding a caller session.
            let has_target =
                params.target_session_name.is_some() || params.target_session_id.is_some();
            let effective_action = match params.delivery_action.as_deref() {
                Some(action) => action,
                None if has_target => agent.action.kind_str(),
                None => "",
            };
            let new_action = if effective_action == "send_to_session"
                && !has_target
                && agent.is_send_to_session()
            {
                agent.action.clone()
            } else {
                match build_send_action(
                    Some(effective_action),
                    params.target_session_name.clone(),
                    params.target_session_id.clone(),
                    caller_session_id(parts, self),
                ) {
                    Ok(action) => action,
                    Err(e) => return Ok(error_result(&e)),
                }
            };
            if matches!(new_action, AgentAction::Headless) {
                if agent.is_send_to_session() && params.cli.is_none() {
                    return Ok(error_result(
                        "This agent delivers to a session; switching to headless needs a cli. Pass cli to switch back.",
                    ));
                }
            } else {
                agent.cli = Cli(String::new());
                agent.model = None;
                agent.effort = None;
            }
            agent.action = new_action;
        }

        if let Err(e) = apply_trigger_updates(&mut agent, &params, &validate_cron) {
            return Ok(error_result(&e));
        }

        self.db.upsert_agent(&agent).map_err(internal_error)?;
        sync_backing_after_update(&self.db, &params.id, params.new_id.as_deref(), &agent);
        // Success-notification opt-in (B27) lives outside the agent row's
        // upserted columns, so set it separately when the caller provided it.
        if let Some(notify_on_success) = params.notify_on_success {
            self.db
                .set_agent_notify_on_success(&agent.id, notify_on_success)
                .map_err(internal_error)?;
        }
        if agent.is_cron() {
            self.scheduler_notify.notify_one();
        }

        if let Some(result) = self.restart_updated_watcher(&params, &agent).await? {
            return Ok(result);
        }

        Ok(success_result(&format!(
            "Agent '{}' updated successfully.",
            agent.id
        )))
    }

    /// Report execution status from within a running agent.
    #[tool(
        name = "agent_report",
        description = "Report execution status for a running agent. The run_id is provided in the agent execution prompt. Call with status='in_progress' immediately when starting, then status='success' or status='error' with a summary when finished."
    )]
    pub(crate) async fn task_report(
        &self,
        Parameters(params): Parameters<TaskReportParams>,
    ) -> Result<CallToolResult, McpError> {
        let status = match parse_report_status(&params.status) {
            Ok(status) => status,
            Err(e) => return Ok(error_result(e)),
        };
        if let Err(e) = validate_report_summary(status, params.summary.as_deref()) {
            return Ok(error_result(e));
        }

        let Some(run) = self.db.get_run(&params.run_id).map_err(internal_error)? else {
            return Err(internal_error(format!(
                "Run '{}' not found.",
                params.run_id
            )));
        };
        if let Some(result) = handle_timed_out_run(&self.db, &params.run_id, &run) {
            return Ok(result);
        }
        if let Err(e) = validate_run_transition(run.status, status) {
            return Ok(error_result(&e));
        }

        let updated = self
            .db
            .update_run_status(&params.run_id, status, params.summary.as_deref())
            .map_err(internal_error)?;
        if !updated {
            return Ok(error_result(&format!(
                "Failed to update run '{}'.",
                params.run_id
            )));
        }

        update_agent_last_run(&self.db, &run, status);
        Ok(success_result(&format!(
            "Run '{}' status updated to '{}'.",
            params.run_id, status
        )))
    }
}
