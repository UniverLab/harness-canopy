//! MCP handler tools split out of `daemon::handler` (meta tools (get_tools, projects, RAG, subagents)).
//! Moved verbatim; tool names, schemas, and behaviour unchanged.

use crate::application::ports::StateRepository;
use crate::daemon::default_crew::resolve_default_platform;
use crate::daemon::handler::{OptionalExtension, TaskTriggerHandler};
use crate::daemon::handler_formatting::internal_error;
use crate::daemon::handler_helpers::resolve_effective_project_hash;
use crate::daemon::handler_validate::validate_non_empty;
use crate::daemon::helpers::{data_dir, error_result, success_result};
use crate::daemon::params::*;
use crate::daemon::params_extract::Parameters;
use axum::http::request::Parts;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::tool;
use rmcp::tool_router;
use rmcp::ErrorData as McpError;
use std::sync::Arc;

pub(crate) use super::handler_meta_tools::{
    async_spawn_json, blocking_spawn_json, build_get_tools_response, rag_result_json,
};

#[tool_router(router = tool_router_meta, vis = "pub(crate)")]
impl TaskTriggerHandler {
    /// Returns the recommended tools and step-by-step protocol for a given action scope.
    /// Use this at session start, before file writes, before test runs, and on session close.
    #[tool(
        name = "get_tools",
        description = "Return the right tools and action protocol for the requested scope. \
        Scopes: session_start (what to do first), file_write (read before modifying), \
        test_run (run and report), close_session (wrap up + summary), \
        multi_agent (session coordination). Call this before acting — it tells you exactly what to use. \
        Protocol and schema discovery only: for how Canopy works or judgment questions, call the help tool."
    )]
    pub(crate) async fn get_tools(
        &self,
        Parameters(params): Parameters<GetToolsParams>,
        OptionalExtension(parts): OptionalExtension<Parts>,
    ) -> Result<CallToolResult, McpError> {
        self.record_harness_id(parts.as_ref());
        let scope = params.scope.trim().to_lowercase();
        if !matches!(
            scope.as_str(),
            "session_start" | "file_write" | "test_run" | "close_session" | "multi_agent"
        ) {
            return Ok(error_result(
                "Invalid scope. Must be one of: session_start, file_write, test_run, close_session, multi_agent.",
            ));
        }

        let mut out = if scope == "file_write" {
            let mut result = build_get_tools_response(&scope);
            if let Some(obj) = result.as_object_mut() {
                obj.insert(
                    "path".to_string(),
                    serde_json::json!(params.path.as_deref().unwrap_or("(not specified)")),
                );
            }
            result
        } else {
            build_get_tools_response(&scope)
        };

        if scope == "session_start" {
            if let Some(obj) = out.as_object_mut() {
                if let Ok(session_id) = self.resolve_sync_agent_id(parts.as_ref()) {
                    obj.insert("session_id".to_string(), serde_json::json!(session_id));
                    obj.insert(
                        "session_hint".to_string(),
                        serde_json::json!(format!(
                            "Your interactive session id is '{}'. It is the exact string an interactive graph hook's 'target_session_id' accepts. Call `session` with action `list` to see every live session.",
                            session_id
                        )),
                    );
                }
            }
        }

        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string_pretty(&out).unwrap_or_default(),
        )]))
    }

    /// Search registered projects by name or description.
    pub(crate) async fn project_search_impl(
        &self,
        params: ProjectSearchParams,
    ) -> Result<CallToolResult, McpError> {
        let projects = self
            .db
            .search_projects(&params.query)
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;

        if projects.is_empty() {
            return Ok(success_result("No projects found matching the query."));
        }

        let out: Vec<serde_json::Value> = projects
            .iter()
            .map(|p| {
                serde_json::json!({
                    "workdir_hash": p.hash,
                    "name": p.name,
                    "path": p.path,
                    "description": p.description,
                    "tags": p.tags,
                })
            })
            .collect();

        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string_pretty(&out).unwrap_or_default(),
        )]))
    }

    /// Update project metadata (description, tags).
    pub(crate) async fn project_update_impl(
        &self,
        params: ProjectUpdateParams,
    ) -> Result<CallToolResult, McpError> {
        let updated = self
            .db
            .update_project_meta(
                &params.project_hash,
                params.description.as_deref(),
                params.tags.as_deref(),
            )
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;

        if updated {
            // The Gardener mission counts distinct projects whose description
            // or tags changed — same one-shot flag pattern as other gamification missions.
            if params.description.is_some() || params.tags.is_some() {
                let _ = self.db.record_gardener_project(&params.project_hash);
            }
            Ok(success_result(&format!(
                "Project '{}' metadata updated.",
                params.project_hash
            )))
        } else {
            Ok(error_result(&format!(
                "Project '{}' not found.",
                params.project_hash
            )))
        }
    }

    /// Point a project at a new workdir after its directory was renamed or
    /// moved, keeping its sessions and history instead of orphaning them.
    pub(crate) async fn project_remap_impl(
        &self,
        params: ProjectRemapParams,
    ) -> Result<CallToolResult, McpError> {
        let new_path = std::path::Path::new(&params.new_path);
        let resolved =
            match crate::db::project::resolve_remap_path(new_path, params.force.unwrap_or(false)) {
                Ok(resolved) => resolved,
                Err(e) => return Ok(error_result(&e.to_string())),
            };

        let outcome = if params.dry_run.unwrap_or(false) {
            self.db.remap_preview(&params.project_hash, &resolved)
        } else {
            self.db.remap_project(&params.project_hash, &resolved)
        };

        match outcome {
            Ok(outcome) => {
                let kind = match outcome.kind {
                    crate::domain::project::RemapKind::Move => "move",
                    crate::domain::project::RemapKind::Merge => "merge",
                };
                let out = serde_json::json!({
                    "kind": kind,
                    "dry_run": params.dry_run.unwrap_or(false),
                    "old_hash": outcome.old_hash,
                    "new_hash": outcome.new_hash,
                    "new_path": outcome.new_path,
                    "rows_moved": outcome.counts.total(),
                    "counts": {
                        "interactive_sessions": outcome.counts.interactive_sessions,
                        "terminal_sessions": outcome.counts.terminal_sessions,
                        "graphs": outcome.counts.graphs,
                        "graph_specs": outcome.counts.graph_specs,
                        "sync_messages": outcome.counts.sync_messages,
                        "sync_locks": outcome.counts.sync_locks,
                        "last_prompts": outcome.counts.last_prompts,
                        "scheduled_prompts": outcome.counts.scheduled_prompts,
                        "failed_scheduled_prompts": outcome.counts.failed_scheduled_prompts,
                        "agents": outcome.counts.agents,
                        "intelligence_nodes": outcome.counts.intelligence_nodes,
                    },
                });
                Ok(CallToolResult::success(vec![ContentBlock::text(
                    serde_json::to_string_pretty(&out).unwrap_or_default(),
                )]))
            }
            Err(e) => Ok(error_result(&e.to_string())),
        }
    }

    /// List every registered project, ordered by name then hash.
    pub(crate) async fn project_list_impl(
        &self,
        _params: ProjectListParams,
    ) -> Result<CallToolResult, McpError> {
        let mut projects = self
            .db
            .list_projects()
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        projects.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.hash.cmp(&b.hash)));

        let out: Vec<serde_json::Value> = projects
            .iter()
            .map(|p| {
                serde_json::json!({
                    "hash": p.hash,
                    "path": p.path,
                    "name": p.name,
                    "description": p.description,
                    "tags": p.tags,
                    "created_at": p.created_at,
                    "indexed_at": p.indexed_at,
                })
            })
            .collect();
        let count = out.len();
        let body = serde_json::json!({
            "projects": out,
            "count": count,
        });
        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string_pretty(&body).unwrap_or_default(),
        )]))
    }

    /// Remove a project from the registry by hash or by path (exactly one).
    pub(crate) async fn project_unregister_impl(
        &self,
        params: ProjectUnregisterParams,
    ) -> Result<CallToolResult, McpError> {
        let hash = params
            .project_hash
            .as_deref()
            .map(str::trim)
            .filter(|h| !h.is_empty());
        let path = params
            .path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty());
        let project = match (hash, path) {
            (Some(hash), None) => match self
                .db
                .get_project(hash)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?
            {
                Some(project) => project,
                None => {
                    return Ok(error_result(&format!(
                        "No project registered with hash '{hash}'"
                    )))
                }
            },
            (None, Some(path)) => {
                let raw = std::path::Path::new(path);
                let Ok(canonical) = std::fs::canonicalize(raw) else {
                    return Ok(error_result(&format!(
                        "No project registered at path '{path}'"
                    )));
                };
                match self
                    .db
                    .get_project_by_path(&canonical)
                    .map_err(|e| McpError::internal_error(e.to_string(), None))?
                {
                    Some(project) => project,
                    None => {
                        return Ok(error_result(&format!(
                            "No project registered at path '{path}'"
                        )))
                    }
                }
            }
            _ => {
                return Ok(error_result(
                    "Provide exactly one of `project_hash` or `path` to unregister a project.",
                ))
            }
        };

        self.db
            .delete_project(&project.hash)
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let out = serde_json::json!({
            "unregistered": true,
            "hash": project.hash,
            "path": project.path,
        });
        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string_pretty(&out).unwrap_or_default(),
        )]))
    }

    /// Re-check every registered project against the disk and report the
    /// ones currently missing. Never deletes a project or its history; a
    /// missing project gains a remap candidate when exactly one is found.
    pub(crate) async fn project_check_health_impl(&self) -> Result<CallToolResult, McpError> {
        let data_dir = data_dir().map_err(internal_error)?;
        let config = crate::domain::canopy_config::CanopyConfig::load(&data_dir);
        let scan_roots: Vec<std::path::PathBuf> = config
            .project
            .scan_roots
            .iter()
            .map(std::path::PathBuf::from)
            .collect();
        let transitions = self
            .db
            .check_project_health(&scan_roots)
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let missing = self
            .db
            .missing_projects()
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let total = self
            .db
            .list_projects()
            .map_err(|e| McpError::internal_error(e.to_string(), None))?
            .len();
        let out = serde_json::json!({
            "checked": total,
            "newly_changed": transitions.iter().map(|t| serde_json::json!({
                "project_hash": t.hash,
                "path": t.path,
                "previous_status": t.previous_status,
                "new_status": t.new_status,
                "remap_candidate": t.remap_candidate,
            })).collect::<Vec<_>>(),
            "missing": missing.iter().map(|p| serde_json::json!({
                "project_hash": p.hash,
                "path": p.path,
                "status": p.health_status,
                "remap_candidate": p.remap_candidate,
            })).collect::<Vec<_>>(),
        });
        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string_pretty(&out).unwrap_or_default(),
        )]))
    }

    /// Explicitly register a project directory (no marker file required).
    pub(crate) async fn project_register_impl(
        &self,
        params: ProjectRegisterParams,
    ) -> Result<CallToolResult, McpError> {
        if let Err(e) = validate_non_empty(&params.path, "path") {
            return Ok(error_result(&e));
        }
        let raw = std::path::Path::new(&params.path);
        let canonical = match std::fs::canonicalize(raw) {
            Ok(canonical) => canonical,
            Err(e) => {
                return Ok(error_result(&format!(
                    "Path '{}' does not exist ({e})",
                    params.path
                )))
            }
        };
        match self.db.register_project_explicit(&canonical) {
            Ok(project) => {
                let out = serde_json::json!({
                    "workdir_hash": project.hash,
                    "name": project.name,
                    "path": project.path,
                });
                Ok(CallToolResult::success(vec![ContentBlock::text(
                    serde_json::to_string_pretty(&out).unwrap_or_default(),
                )]))
            }
            Err(e) => Ok(error_result(&e.to_string())),
        }
    }

    /// Full-text search over personal RAG chunks (LanceDB vector search). Rate-limited: 10/min per agent.
    pub(crate) async fn rag_search_impl(
        &self,
        params: RagSearchParams,
        parts: Option<&Parts>,
    ) -> Result<CallToolResult, McpError> {
        self.record_harness_id(parts);
        if let Some(result) = self.check_rag_rate_limit(&params).await {
            return Ok(result);
        }

        let limit = params.limit.unwrap_or(5).min(20);
        let data_dir_path = data_dir().map_err(internal_error)?;
        let config = crate::domain::canopy_config::CanopyConfig::load(&data_dir_path);

        let model = config.embeddings_model.trim();
        if model.is_empty() {
            return Ok(success_result("No embeddings model configured."));
        }

        let dimensions = match crate::rag::embedding_client::model_dimensions(model) {
            Ok(d) => d,
            Err(e) => return Ok(error_result(&format!("Unknown model dimensions: {e}"))),
        };

        // B22: go through the shared ingestion cache instead of building a
        // throwaway client — queries reuse the already-loaded model (no
        // reload per search) and the persisted model-loaded status flips to
        // "ready" for the CLI/TUI, exactly like an indexing pass does.
        let embedding_client = match self.ingestion.get_embedding_client(&config).await {
            Ok(client) => client,
            Err(e) => return Ok(error_result(&format!("Embedding client error: {e}"))),
        };

        let query = params.query.clone();
        let query_vec = tokio::task::spawn_blocking(move || embedding_client.embed(&query))
            .await
            .map_err(|e| internal_error(e.to_string()))?
            .map_err(|e| internal_error(e.to_string()))?;

        let store = crate::rag::vector_store::VectorStore::new(
            dimensions,
            Some(config.rag_vector_cache_entries),
        )
        .await
        .map_err(|e| internal_error(e.to_string()))?;

        let results = store
            .search_similar(&query_vec, limit)
            .await
            .map_err(|e| internal_error(e.to_string()))?;

        if results.is_empty() {
            return Ok(success_result("No results found."));
        }

        self.record_rag_search_missions(&results);

        let out: Vec<serde_json::Value> = results.iter().map(rag_result_json).collect();

        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string_pretty(&out).unwrap_or_default(),
        )]))
    }

    /// Compact the RAG vector store now: merge fragments and prune old
    /// versions. Runs on the daemon's own store handle (never a second,
    /// independent connection) and refuses politely while another
    /// maintenance pass is in flight.
    pub(crate) async fn rag_compact_impl(&self) -> Result<CallToolResult, McpError> {
        let report = self.ingestion.compact_now_report().await;
        Ok(CallToolResult::success(vec![ContentBlock::text(report)]))
    }

    /// Workdir an async or blocking spawn runs in: the explicit value, else
    /// the caller's project, else the process directory, else `/tmp`.
    /// Unchanged by notify resolution, which only reads it.
    fn resolve_spawn_workdir(&self, configured: Option<&str>, parts: Option<&Parts>) -> String {
        configured
            .map(str::to_string)
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                self.resolve_sync_agent_id(parts)
                    .ok()
                    .and_then(|agent_id| resolve_effective_project_hash(&self.db, None, &agent_id))
            })
            .or_else(|| {
                std::env::current_dir()
                    .ok()
                    .and_then(|p| p.to_str().map(String::from))
            })
            .unwrap_or_else(|| "/tmp".to_string())
    }

    pub(crate) async fn subagent_spawn_impl(
        &self,
        params: SubagentSpawnParams,
        parts: Option<&Parts>,
    ) -> Result<CallToolResult, McpError> {
        self.record_harness_id(parts);

        let db = Arc::clone(&self.db);
        let workdir = self.resolve_spawn_workdir(params.workdir.as_deref(), parts);

        let mcp_servers = params.mcp_servers.unwrap_or_default();
        let timeout_minutes = params.timeout_minutes.unwrap_or(15);
        let ttl_minutes = params.ttl_minutes.unwrap_or(60);
        let blocking = params.blocking.unwrap_or(false);

        let prompt = params.prompt.clone();
        let model = params.model.clone();
        let effort = params.effort.clone();
        let workdir_clone = workdir.clone();

        // Resolve the notify target before anything spawns: an explicit
        // session must be live and share the spawn workdir (refused naming
        // both otherwise); an omitted value defaults to the caller's own
        // live session, or to nobody for non-interactive callers.
        let caller_session_id = self.resolve_sync_agent_id(parts).ok();
        let (notify, notify_name) = match crate::daemon::subagent_notify::prepare_spawn_notify(
            &db,
            params.notify_session.as_deref(),
            blocking,
            caller_session_id.as_deref(),
            &workdir,
            Arc::clone(&self.scheduled_prompt_notify),
        ) {
            Ok(prepared) => prepared,
            Err(message) => return Ok(error_result(&message)),
        };

        // The workdir refusal stays ahead of engine resolution: a missing
        // directory fails naming the path even when no explicit engine was
        // given and the default crew is missing or exhausted.
        if let Err(e) = crate::daemon::subagent::validate_workdir(&workdir) {
            return Ok(error_result(&e.to_string()));
        }

        // No explicit engine: cascade through the default crew and use the
        // first available member. A crew miss or an exhausted crew fails here,
        // before anything spawns — never a silent fallback to another engine.
        // An explicit engine (even an empty one) flows through exactly as
        // today and is resolved by the spawn itself.
        let platform = match params.cli.as_deref() {
            Some(name) => name.to_string(),
            None => match resolve_default_platform(&db) {
                Ok(resolved) => resolved,
                Err(message) => return Ok(error_result(&message)),
            },
        };

        // CM18: blocking stays opt-in; absent/false is today's async path,
        // unchanged. The blocking wait holds no DB guard across its await
        // (see `spawn_subagent_blocking`), so other MCP work progresses.
        if blocking {
            match crate::daemon::subagent::spawn_subagent_blocking(
                &db,
                platform.as_str(),
                &prompt,
                model.as_deref(),
                &workdir_clone,
                &mcp_servers,
                timeout_minutes,
                ttl_minutes,
                effort.as_deref(),
            )
            .await
            {
                Ok(blocking_result) => {
                    let json = blocking_spawn_json(blocking_result, timeout_minutes);
                    Ok(CallToolResult::success(vec![ContentBlock::text(
                        serde_json::to_string_pretty(&json).unwrap_or_default(),
                    )]))
                }
                Err(e) => Ok(error_result(&e.to_string())),
            }
        } else {
            match crate::daemon::subagent::spawn_subagent(
                &db,
                platform.as_str(),
                &prompt,
                model.as_deref(),
                &workdir_clone,
                &mcp_servers,
                timeout_minutes,
                ttl_minutes,
                effort.as_deref(),
                notify,
            )
            .await
            {
                Ok((id, effort_not_applied)) => {
                    let result = async_spawn_json(
                        &id,
                        notify_name.as_deref(),
                        effort_not_applied.as_deref(),
                    );
                    Ok(CallToolResult::success(vec![ContentBlock::text(
                        serde_json::to_string_pretty(&result).unwrap_or_default(),
                    )]))
                }
                Err(e) => Ok(error_result(&e.to_string())),
            }
        }
    }

    pub(crate) async fn subagent_collect_impl(
        &self,
        params: SubagentCollectParams,
    ) -> Result<CallToolResult, McpError> {
        let db = Arc::clone(&self.db);
        match crate::daemon::subagent::collect_subagent(&db, &params.id) {
            Ok(Some(result)) => {
                let json = serde_json::json!({
                    "id": result.id,
                    "status": result.status,
                    "exit_code": result.exit_code,
                    "stdout": result.stdout,
                    "stderr": result.stderr,
                    "mcp_surface": result.mcp_surface,
                    "platform": result.platform,
                    "model": result.model,
                });
                Ok(CallToolResult::success(vec![ContentBlock::text(
                    serde_json::to_string_pretty(&json).unwrap_or_default(),
                )]))
            }
            Ok(None) => {
                // CM18: a blocking spawn delivers its result inline and
                // deletes the row, leaving a tombstone — report that it was
                // already delivered rather than that it is missing (FR4).
                if db.is_delivered_tombstone(&params.id).unwrap_or(false) {
                    return Ok(error_result(
                        &crate::daemon::subagent::already_delivered_message(&params.id),
                    ));
                }
                Ok(error_result(&format!(
                    "Subagent run '{}' not found",
                    params.id
                )))
            }
            Err(e) => Ok(error_result(&e.to_string())),
        }
    }
}

impl TaskTriggerHandler {
    pub(crate) async fn check_rag_rate_limit(
        &self,
        params: &RagSearchParams,
    ) -> Option<CallToolResult> {
        let limiter_key = params
            .agent_id
            .clone()
            .unwrap_or_else(|| "global".to_owned());
        let mut limiters = self.rag_limiters.lock().await;
        let limiter = limiters
            .entry(limiter_key)
            .or_insert_with(|| crate::rag::rate_limiter::RateLimiter::new(10));

        limiter
            .check()
            .err()
            .map(|retry_after| error_result(&format!("rate_limited: retry_after={retry_after}s")))
    }

    /// Flag one-shot RAG missions for the TUI to pick up via shared state,
    /// mirroring the one-shot gamification flag mechanism.
    pub(crate) fn record_rag_search_missions(
        &self,
        results: &[crate::rag::vector_store::SearchResult],
    ) {
        if results.iter().any(|r| r.distance.is_some_and(|d| d < 0.2)) {
            let _ = self.db.set_state("gamification:deep_rag_search", "1");
        }

        let month_ago = chrono::Utc::now().timestamp() - 30 * 24 * 3600;
        if results.iter().any(|r| r.created_at < month_ago) {
            let _ = self.db.set_state("gamification:digital_archeologist", "1");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{async_spawn_json, build_get_tools_response};
    use crate::daemon::handler::TaskTriggerHandler;
    use crate::daemon::params::SubagentSpawnParams;
    use crate::db::Database;
    use rmcp::model::CallToolResult;
    use std::sync::Arc;

    /// FR6: the async spawn response carries the notified session's name —
    /// this is the `"notify"` contract `subagent_spawn_impl` serves, pinned
    /// here without spawning a child (the success path needs a real
    /// platform binary, so no handler test can reach it).
    #[test]
    fn async_spawn_json_reports_resolved_notify_name() {
        let json = async_spawn_json("run-1", Some("orch"), None);
        assert_eq!(json["notify"], serde_json::json!("orch"));
        assert_eq!(json["status"], serde_json::json!("running"));
        assert_eq!(json["handle"], serde_json::json!("run-1"));
        assert!(json.get("effort_not_applied").is_none());
    }

    /// FR6/FR7: nothing to notify renders as `"none"`, never an absent key.
    #[test]
    fn async_spawn_json_reports_none_when_nobody_notified() {
        let json = async_spawn_json("run-2", None, None);
        assert_eq!(json["notify"], serde_json::json!("none"));
    }

    #[test]
    fn async_spawn_json_carries_effort_not_applied() {
        let json = async_spawn_json("run-3", Some("orch"), Some("no effort knob"));
        assert_eq!(
            json["effort_not_applied"],
            serde_json::json!("no effort knob")
        );
        assert_eq!(json["notify"], serde_json::json!("orch"));
    }

    /// Every `intelligence_upsert(kind="…")` named in any get_tools protocol
    /// string must be accepted by the same validation `intelligence_upsert`
    /// runs, so the protocol text and the intelligence schema can never drift
    /// apart again. Kinds are pulled from the serialized protocol JSON by regex.
    fn test_handler() -> (tempfile::TempDir, Arc<Database>, TaskTriggerHandler) {
        use crate::application::notification_service::{
            DefaultNotificationService, NotificationService,
        };
        use crate::daemon::handler::HandlerDeps;
        use crate::executor::Executor;
        use crate::graph_engine::GraphEngine;
        use crate::rag::ingestion::IngestionManager;
        use crate::watchers::WatcherEngine;

        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::new(&dir.path().join("test.db")).unwrap());
        let notif: Arc<dyn NotificationService> = Arc::new(DefaultNotificationService);
        let executor = Arc::new(Executor::new(Arc::clone(&db), Arc::clone(&notif)));
        let graph_engine = Arc::new(GraphEngine::new(Arc::clone(&db), Arc::clone(&notif)));
        let watcher_engine = Arc::new(WatcherEngine::new(
            Arc::clone(&db),
            Arc::clone(&executor),
            Arc::clone(&graph_engine),
        ));
        let notify = Arc::new(tokio::sync::Notify::new());
        let handler = TaskTriggerHandler::with_deps(HandlerDeps {
            db: Arc::clone(&db),
            executor,
            watcher_engine,
            scheduler_notify: Arc::clone(&notify),
            scheduled_prompt_notify: notify,
            graph_engine,
            notification_service: notif,
            ingestion: Arc::new(IngestionManager::new(
                Arc::clone(&db),
                dir.path().to_path_buf(),
            )),
            dynamic_skills: Arc::new(crate::dynamic_skills::SkillStore::new(
                dir.path().join("skills"),
                Vec::new(),
                15,
            )),
            shelf: crate::sessions::shelf::ShelfStore::for_test(&db),
            hub: None,
            held_sends: None,
            start_time: std::time::Instant::now(),
            port: 0,
        });
        (dir, db, handler)
    }

    fn spawn_params(cli: Option<&str>, workdir: &str) -> SubagentSpawnParams {
        SubagentSpawnParams {
            prompt: "do work".to_string(),
            cli: cli.map(str::to_string),
            workdir: Some(workdir.to_string()),
            model: None,
            effort: None,
            mcp_servers: None,
            timeout_minutes: None,
            ttl_minutes: None,
            blocking: None,
            notify_session: None,
        }
    }

    fn result_text(result: &CallToolResult) -> String {
        result
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default()
    }

    /// Without an explicit engine and an exhausted default crew, the spawn
    /// fails loudly naming the crew — before anything spawns, so no
    /// `subagent_runs` row is inserted.
    #[tokio::test]
    async fn spawn_without_cli_and_exhausted_crew_fails_without_spawning() {
        use crate::daemon::default_crew::DEFAULT_CREW;
        use crate::db::roster_entries::{NewRosterEntry, RosterState};
        use crate::domain::crews::CrewMember;

        let (dir, db, handler) = test_handler();
        let member = |platform: &str| CrewMember {
            position: 0,
            platform: platform.to_string(),
            model: None,
            model_ref: None,
            timeout_minutes: None,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
        };
        db.crew_create(
            DEFAULT_CREW,
            None,
            &[member("antigravity"), member("muse")],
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

        let params = spawn_params(None, &dir.path().to_string_lossy());
        let result = handler.subagent_spawn_impl(params, None).await.unwrap();
        assert_eq!(result.is_error, Some(true));
        let text = result_text(&result);
        assert!(
            text.contains(DEFAULT_CREW),
            "failure must name the crew: {text}"
        );
        assert!(
            db.list_subagent_runs_for_panel().unwrap().is_empty(),
            "an exhausted crew must spawn nothing"
        );
    }

    /// An explicit engine ignores the default crew entirely: with no crew in
    /// the database the spawn proceeds past engine resolution (failing here
    /// only on the bogus workdir, before any binary runs) and inserts no row.
    #[tokio::test]
    async fn spawn_with_explicit_cli_ignores_default_crew() {
        use crate::daemon::default_crew::DEFAULT_CREW;

        let (_dir, db, handler) = test_handler();
        let params = spawn_params(Some("opencode"), "/nonexistent-canopy-test-workdir");
        let result = handler.subagent_spawn_impl(params, None).await.unwrap();
        assert_eq!(result.is_error, Some(true));
        let text = result_text(&result);
        assert!(
            !text.contains(DEFAULT_CREW),
            "an explicit engine must not consult the crew: {text}"
        );
        assert!(
            db.list_subagent_runs_for_panel().unwrap().is_empty(),
            "a refused spawn must insert no row"
        );
    }

    #[test]
    fn every_protocol_intelligence_kind_is_accepted_by_upsert_validation() {
        let scopes = [
            "session_start",
            "file_write",
            "test_run",
            "close_session",
            "multi_agent",
        ];
        // `serde_json::to_string` escapes the protocol string's `"` into `\"`,
        // so the text is `intelligence_upsert(kind=\"fact\"`; match the backslash
        // before each quote. Anchored on `intelligence_upsert(kind=` so a
        // `sync_broadcast(kind="info")` is never captured.
        let re = regex::Regex::new(r#"intelligence_upsert\(kind=\\"([a-z]+)"#)
            .expect("static regex is valid");
        let mut kinds: Vec<String> = Vec::new();
        for scope in scopes {
            let json = build_get_tools_response(scope);
            let serialized = serde_json::to_string(&json).expect("protocol serializes to JSON");
            for cap in re.captures_iter(&serialized) {
                kinds.push(cap[1].to_string());
            }
        }
        assert!(
            !kinds.is_empty(),
            "no intelligence_upsert(kind=\"…\") found in any get_tools protocol — \
             the drift regex matched nothing; check the regex escaping"
        );
        for kind in &kinds {
            assert!(
                crate::db::intelligence::validate_knowledge_kind(kind).is_ok(),
                "get_tools protocol names intelligence kind {kind:?}, which \
                 intelligence_upsert rejects — fix the protocol string (CB89)"
            );
        }
    }
}
