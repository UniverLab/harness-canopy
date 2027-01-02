//! Idea-queue MCP handlers (`graph` `ideas`, `graph_control`
//! `enqueue_idea`/`skip_idea`/`remove_idea`).
//!
//! Plain-text ideas for spec-less graphs: no `<spec>` syntax, no
//! `spec_review`. Enqueueing decouples submission from execution —
//! `auto_start` (default true) drains an idle graph in the background and
//! leaves a busy one queued for its live dispatch to pick up.
use std::sync::Arc;

use rmcp::model::CallToolResult;
use rmcp::ErrorData as McpError;

use crate::daemon::handler::TaskTriggerHandler;
use crate::daemon::handler_formatting::internal_error;
use crate::daemon::handler_validate::resolve_prefix_or_error;
use crate::daemon::helpers::{error_result, success_result};
use crate::daemon::params::{
    GraphCancelIdeaParams, GraphEditIdeaParams, GraphEnqueueIdeaParams, GraphIdeaActionParams,
    GraphIdeasListParams,
};
use crate::db::Database;
use crate::domain::graphs::{GraphIdeaStatus, GraphStatus};

impl TaskTriggerHandler {
    pub(crate) async fn graph_enqueue_idea_impl(
        &self,
        params: GraphEnqueueIdeaParams,
    ) -> Result<CallToolResult, McpError> {
        let graph_id = match resolve_prefix_or_error(
            &self.db,
            params.graph_id.trim(),
            Database::resolve_graph_id_by_prefix,
            "graph",
        ) {
            Ok(id) => id,
            Err(e) => return Ok(e),
        };
        let Some(lp) = self.db.get_graph(&graph_id).map_err(internal_error)? else {
            return Ok(error_result(&format!("Graph '{graph_id}' not found.")));
        };
        if lp.archived {
            return Ok(error_result(&format!("Graph '{}' is archived.", lp.name)));
        }
        if let Err(message) = self.refuse_non_idea_graph(&lp) {
            return Ok(error_result(&message));
        }
        let idea = params.idea.trim().to_string();
        if idea.is_empty() {
            return Ok(error_result("Idea text must not be blank."));
        }
        let row = self
            .db
            .insert_graph_idea(&graph_id, &idea, params.title.as_deref())
            .map_err(internal_error)?;
        let Some(current_graph) = self.db.get_graph(&graph_id).map_err(internal_error)? else {
            return Ok(error_result(&format!(
                "Graph '{graph_id}' no longer exists."
            )));
        };
        if current_graph.archived {
            self.db.delete_graph_idea(&row.id).map_err(internal_error)?;
            return Ok(error_result(&format!(
                "Graph '{}' is archived.",
                current_graph.name
            )));
        }
        let auto_start = params.auto_start.unwrap_or(true);
        if !auto_start || matches!(current_graph.status, GraphStatus::Paused) {
            return Ok(success_result(&format!(
                "Queued idea '{}' for graph '{}' (started: false).",
                row.id, current_graph.name
            )));
        }
        if matches!(
            current_graph.status,
            GraphStatus::Running | GraphStatus::Pausing | GraphStatus::AwaitingApproval
        ) {
            return Ok(success_result(&format!(
                "Queued idea '{}' for running graph '{}' (started: false); \
                 the live dispatch drains it automatically.",
                row.id, current_graph.name
            )));
        }
        Arc::clone(&self.graph_engine).start_background_run(graph_id, None, None, None, None);
        Ok(success_result(&format!(
            "Queued idea '{}' for graph '{}' (started: true).",
            row.id, current_graph.name
        )))
    }

    pub(crate) async fn graph_skip_idea_impl(
        &self,
        params: GraphIdeaActionParams,
    ) -> Result<CallToolResult, McpError> {
        let graph_id = match resolve_prefix_or_error(
            &self.db,
            params.graph_id.trim(),
            Database::resolve_graph_id_by_prefix,
            "graph",
        ) {
            Ok(id) => id,
            Err(e) => return Ok(e),
        };
        let idea_id = match self.resolve_idea_id(&graph_id, params.idea_id.trim()) {
            Ok(id) => id,
            Err(message) => return Ok(error_result(&message)),
        };
        let Some(idea) = self.db.get_graph_idea(&idea_id).map_err(internal_error)? else {
            return Ok(error_result(&format!("Idea '{idea_id}' not found.")));
        };
        if idea.status.is_terminal() || idea.status == GraphIdeaStatus::Running {
            return Ok(error_result(&format!(
                "Idea '{}' is {} and cannot be skipped.",
                idea.id,
                idea.status.as_str()
            )));
        }
        let updated = self
            .db
            .update_graph_idea_status(
                &idea.id,
                GraphIdeaStatus::Skipped,
                None,
                Some(chrono::Utc::now()),
                None,
            )
            .map_err(internal_error)?;
        if !updated {
            return Ok(error_result(&format!(
                "Idea '{}' is no longer pending and cannot be skipped.",
                idea.id
            )));
        }
        Ok(success_result(&format!("Skipped idea '{}'.", idea.id)))
    }

    pub(crate) async fn graph_remove_idea_impl(
        &self,
        params: GraphIdeaActionParams,
    ) -> Result<CallToolResult, McpError> {
        let graph_id = match resolve_prefix_or_error(
            &self.db,
            params.graph_id.trim(),
            Database::resolve_graph_id_by_prefix,
            "graph",
        ) {
            Ok(id) => id,
            Err(e) => return Ok(e),
        };
        let idea_id = match self.resolve_idea_id(&graph_id, params.idea_id.trim()) {
            Ok(id) => id,
            Err(message) => return Ok(error_result(&message)),
        };
        if !self
            .db
            .delete_graph_idea(&idea_id)
            .map_err(internal_error)?
        {
            return Ok(error_result(&format!(
                "Idea '{idea_id}' not found or is running and cannot be removed."
            )));
        }
        Ok(success_result(&format!("Removed idea '{idea_id}'.")))
    }

    pub(crate) async fn graph_cancel_idea_impl(
        &self,
        params: GraphCancelIdeaParams,
    ) -> Result<CallToolResult, McpError> {
        let graph_id = match resolve_prefix_or_error(
            &self.db,
            params.graph_id.trim(),
            Database::resolve_graph_id_by_prefix,
            "graph",
        ) {
            Ok(id) => id,
            Err(e) => return Ok(e),
        };
        let idea_id = match self.resolve_idea_id(&graph_id, params.idea_id.trim()) {
            Ok(id) => id,
            Err(message) => return Ok(error_result(&message)),
        };
        let Some(idea) = self.db.get_graph_idea(&idea_id).map_err(internal_error)? else {
            return Ok(error_result(&format!("Idea '{idea_id}' not found.")));
        };
        if idea.status != GraphIdeaStatus::Running {
            return Ok(error_result(&format!(
                "Idea '{}' is {} and cannot be cancelled; only a running idea can be cancelled.",
                idea.id,
                idea.status.as_str()
            )));
        }
        let reason = params
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or("cancelled by operator")
            .to_string();
        // Interrupt the live node first so no late completion can settle
        // the idea back to completed/failed after we skip it. A paused or
        // idle graph has nothing to interrupt — the row still moves on.
        self.graph_engine
            .request_pause(&graph_id, true)
            .map_err(internal_error)?;
        match self
            .db
            .end_running_idea_as_skipped(&graph_id, &reason)
            .map_err(internal_error)?
        {
            Some(ended) if ended == idea.id => Ok(success_result(&format!(
                "Cancelled running idea '{ended}' as skipped: {reason}. \
                 The queue moves on to the next pending idea."
            ))),
            Some(_) | None => Ok(error_result(&format!(
                "Idea '{}' is no longer running and cannot be cancelled.",
                idea.id
            ))),
        }
    }

    pub(crate) async fn graph_edit_idea_impl(
        &self,
        params: GraphEditIdeaParams,
    ) -> Result<CallToolResult, McpError> {
        let graph_id = match resolve_prefix_or_error(
            &self.db,
            params.graph_id.trim(),
            Database::resolve_graph_id_by_prefix,
            "graph",
        ) {
            Ok(id) => id,
            Err(e) => return Ok(e),
        };
        let idea_id = match self.resolve_idea_id(&graph_id, params.idea_id.trim()) {
            Ok(id) => id,
            Err(message) => return Ok(error_result(&message)),
        };
        let Some(idea) = self.db.get_graph_idea(&idea_id).map_err(internal_error)? else {
            return Ok(error_result(&format!("Idea '{idea_id}' not found.")));
        };
        if idea.status != GraphIdeaStatus::Pending {
            return Ok(error_result(&format!(
                "Idea '{}' is {} and cannot be edited; only a pending idea can be edited.",
                idea.id,
                idea.status.as_str()
            )));
        }
        let text = match params.idea.as_deref() {
            None => None,
            Some(raw) if raw.trim().is_empty() => {
                return Ok(error_result("Idea text must not be blank."));
            }
            Some(raw) => Some(raw.trim().to_string()),
        };
        if text.is_none() && params.title.is_none() {
            return Ok(error_result(
                "Nothing to change: pass `idea` and/or `title`.",
            ));
        }
        match self
            .db
            .update_graph_idea_content(&idea.id, params.title.as_deref(), text.as_deref())
            .map_err(internal_error)?
        {
            true => Ok(success_result(&format!("Edited idea '{}'.", idea.id))),
            false => Ok(error_result(&format!(
                "Idea '{}' is no longer pending and cannot be edited.",
                idea.id
            ))),
        }
    }

    pub(crate) async fn graph_ideas_impl(
        &self,
        params: GraphIdeasListParams,
    ) -> Result<CallToolResult, McpError> {
        let graph_id = match resolve_prefix_or_error(
            &self.db,
            params.graph_id.trim(),
            Database::resolve_graph_id_by_prefix,
            "graph",
        ) {
            Ok(id) => id,
            Err(e) => return Ok(e),
        };
        let status = match params.status.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(raw) => match raw.to_lowercase().as_str() {
                "pending" => Some(GraphIdeaStatus::Pending),
                "running" => Some(GraphIdeaStatus::Running),
                "completed" => Some(GraphIdeaStatus::Completed),
                "failed" => Some(GraphIdeaStatus::Failed),
                "skipped" => Some(GraphIdeaStatus::Skipped),
                _ => return Ok(error_result(&format!("Unknown idea status '{raw}'."))),
            },
        };
        let ideas = self
            .db
            .list_graph_ideas(&graph_id, status)
            .map_err(internal_error)?;
        let rows: Vec<serde_json::Value> = ideas
            .iter()
            .map(|idea| {
                serde_json::json!({
                    "id": idea.id,
                    "title": idea.title,
                    "idea": idea.idea,
                    "status": idea.status.as_str(),
                    "position": idea.position,
                    "created_at": idea.created_at.to_rfc3339(),
                    "started_at": idea.started_at.map(|t| t.to_rfc3339()),
                    "completed_at": idea.completed_at.map(|t| t.to_rfc3339()),
                    "error": idea.error,
                })
            })
            .collect();
        Ok(success_result(
            &serde_json::to_string(&rows).map_err(internal_error)?,
        ))
    }

    /// The idea queue only serves spec-less graphs: no real (non-blank)
    /// bound specs and at least one top-level node to execute ideas.
    fn refuse_non_idea_graph(&self, lp: &crate::domain::graphs::Graph) -> Result<(), String> {
        let has_real = self
            .db
            .list_graph_specs(&lp.id)
            .map_err(|e| e.to_string())?
            .iter()
            .any(|spec| !spec.name.trim().is_empty());
        if has_real {
            return Err(format!(
                "Graph '{}' has bound specs; ideas only queue on spec-less graphs.",
                lp.name
            ));
        }
        let nodes = self
            .db
            .list_graph_nodes_for_graph(&lp.id)
            .map_err(|e| e.to_string())?;
        if nodes.is_empty() {
            return Err(format!(
                "Graph '{}' has no top-level nodes to run ideas.",
                lp.name
            ));
        }
        Ok(())
    }

    #[cfg(test)]
    fn test_handler() -> (
        tempfile::TempDir,
        std::sync::Arc<Database>,
        TaskTriggerHandler,
    ) {
        use crate::application::notification_service::{
            DefaultNotificationService, NotificationService,
        };
        use crate::daemon::handler::HandlerDeps;
        use crate::executor::Executor;
        use crate::graph_engine::GraphEngine;
        use crate::rag::ingestion::IngestionManager;
        use crate::watchers::WatcherEngine;
        use std::sync::Arc;
        use tokio::sync::Notify;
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
        let ingestion = Arc::new(IngestionManager::new(
            Arc::clone(&db),
            dir.path().to_path_buf(),
        ));
        let dynamic_skills = Arc::new(crate::dynamic_skills::SkillStore::new(
            dir.path().join("skills"),
            Vec::new(),
            15,
        ));
        let handler = TaskTriggerHandler::with_deps(HandlerDeps {
            db: Arc::clone(&db),
            executor,
            watcher_engine,
            scheduler_notify: Arc::new(Notify::new()),
            scheduled_prompt_notify: Arc::new(Notify::new()),
            graph_engine,
            notification_service: notif,
            ingestion,
            dynamic_skills,
            shelf: crate::sessions::shelf::ShelfStore::for_test(&db),
            hub: None,
            held_sends: None,
            start_time: std::time::Instant::now(),
            port: 0,
        });
        (dir, db, handler)
    }

    #[cfg(test)]
    fn seed_idea_graph(db: &Database, id: &str, status: GraphStatus) -> String {
        db.insert_graph(&crate::domain::graphs::Graph {
            trigger_prompt: None,
            archived: false,
            paused_by_reconciliation: false,
            allow_dirty_start: false,
            approval_mode: crate::domain::graphs::ApprovalMode::Gate,
            infra_node_id: None,
            require_spec_type: false,
            spec_review_mode: Default::default(),
            id: id.to_string(),
            name: id.to_string(),
            description: None,
            workdir: "/tmp".to_string(),
            status,
            trigger: None,
            created_at: chrono::Utc::now(),
            started_at: None,
            completed_at: None,
            autorun_at: None,
            auto_continue_at: None,
            auto_continue_action: None,
            active_run_queue_id: None,
            hooks: std::collections::BTreeMap::new(),
            enabled: true,
            enable_at: None,
            expires_at: None,
        })
        .unwrap();
        db.insert_graph_node(&crate::domain::graphs::GraphNode {
            id: format!("{id}-node"),
            spec_id: None,
            graph_id: Some(id.to_string()),
            name: format!("{id}-node"),
            kind: crate::domain::graphs::GraphNodeKind::Check,
            config: serde_json::json!({"command": "true", "success_condition": "exit_code_0"}),
            position: 1,
            created_at: chrono::Utc::now(),
        })
        .unwrap();
        id.to_string()
    }

    fn resolve_idea_id(&self, graph_id: &str, raw: &str) -> Result<String, String> {
        if self
            .db
            .get_graph_idea(raw)
            .map_err(|e| e.to_string())?
            .is_some_and(|idea| idea.graph_id == graph_id)
        {
            return Ok(raw.to_string());
        }
        self.db
            .resolve_graph_idea_id_by_prefix(graph_id, raw)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("Idea '{raw}' not found."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::params::{
        GraphCancelIdeaParams, GraphEditIdeaParams, GraphEnqueueIdeaParams, GraphIdeaActionParams,
        GraphIdeasListParams,
    };

    fn text(result: &CallToolResult) -> String {
        format!("{:?}", result.content)
    }

    fn enqueue(
        handler: &TaskTriggerHandler,
        graph_id: &str,
        idea: &str,
        auto_start: Option<bool>,
    ) -> CallToolResult {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(handler.graph_enqueue_idea_impl(GraphEnqueueIdeaParams {
                graph_id: graph_id.to_string(),
                idea: idea.to_string(),
                title: None,
                auto_start,
            }))
            .unwrap()
    }

    #[test]
    fn enqueue_into_running_graph_stays_queued_without_launch() {
        let (_dir, db, handler) = TaskTriggerHandler::test_handler();
        let graph_id = TaskTriggerHandler::seed_idea_graph(&db, "busy", GraphStatus::Running);
        let result = enqueue(&handler, &graph_id, "mid-run thought", None);
        let body = text(&result);
        assert!(body.contains("started: false"), "{body}");
        assert_eq!(db.list_graph_ideas(&graph_id, None).unwrap().len(), 1);
        assert_eq!(
            db.get_graph(&graph_id).unwrap().unwrap().status,
            GraphStatus::Running
        );
    }

    #[tokio::test]
    async fn enqueue_into_completed_graph_starts_draining() {
        let (_dir, db, handler) = TaskTriggerHandler::test_handler();
        let graph_id = TaskTriggerHandler::seed_idea_graph(&db, "done", GraphStatus::Completed);
        let result = handler
            .graph_enqueue_idea_impl(GraphEnqueueIdeaParams {
                graph_id: graph_id.clone(),
                idea: "fresh thought".to_string(),
                title: None,
                auto_start: None,
            })
            .await
            .unwrap();
        let body = text(&result);
        assert!(body.contains("started: true"), "{body}");
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let rows = db.list_graph_ideas(&graph_id, None).unwrap();
            if rows
                .first()
                .is_some_and(|idea| idea.status == GraphIdeaStatus::Completed)
            {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "idea did not drain");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(
            db.get_graph(&graph_id).unwrap().unwrap().status,
            GraphStatus::Completed
        );
    }

    #[tokio::test]
    async fn enqueue_into_failed_graph_starts_draining() {
        let (_dir, db, handler) = TaskTriggerHandler::test_handler();
        let graph_id = TaskTriggerHandler::seed_idea_graph(&db, "failed", GraphStatus::Failed);
        let result = handler
            .graph_enqueue_idea_impl(GraphEnqueueIdeaParams {
                graph_id: graph_id.clone(),
                idea: "fresh after failure".to_string(),
                title: None,
                auto_start: None,
            })
            .await
            .unwrap();
        let body = text(&result);
        assert!(body.contains("started: true"), "{body}");
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let rows = db.list_graph_ideas(&graph_id, None).unwrap();
            if rows
                .first()
                .is_some_and(|idea| idea.status == GraphIdeaStatus::Completed)
            {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "idea did not drain");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(
            db.get_graph(&graph_id).unwrap().unwrap().status,
            GraphStatus::Completed
        );
    }

    #[test]
    fn enqueue_with_no_start_leaves_pending() {
        let (_dir, db, handler) = TaskTriggerHandler::test_handler();
        let graph_id = TaskTriggerHandler::seed_idea_graph(&db, "idle", GraphStatus::Completed);
        let result = enqueue(&handler, &graph_id, "later thought", Some(false));
        let body = text(&result);
        assert!(body.contains("started: false"), "{body}");
        assert!(db.has_pending_graph_ideas(&graph_id).unwrap());
    }

    #[test]
    fn enqueue_refuses_bound_specs_and_blank_text() {
        let (_dir, db, handler) = TaskTriggerHandler::test_handler();
        let graph_id = TaskTriggerHandler::seed_idea_graph(&db, "specked", GraphStatus::Draft);
        db.insert_graph_spec(&crate::domain::graphs::GraphSpec {
            intent: None,
            id: "spec-real".to_string(),
            graph_id: Some(graph_id.clone()),
            name: "Real work".to_string(),
            description: None,
            position: 1,
            parallelizable: false,
            status: crate::domain::graphs::GraphSpecStatus::Pending,
            started_at: None,
            completed_at: None,
            spec_start_head: None,
            spec_start_dirty: None,
            spec_end_dirty: None,
            spec_end_dirty_paths: None,
            spec_committed_head: None,
            workdir: None,
            completed_via: None,
            completed_via_reason: None,
            completed_via_at: None,
            spec_code: None,
            spec_scope: None,
            spec_type: None,
            review_state: crate::domain::graphs::SpecReviewState::Approved,
            review_findings: None,
            created_by_session: None,
        })
        .unwrap();
        let bound = enqueue(&handler, &graph_id, "nope", None);
        assert!(text(&bound).contains("bound specs"), "{:?}", bound.content);
        let clean = TaskTriggerHandler::seed_idea_graph(&db, "clean", GraphStatus::Draft);
        let blank = enqueue(&handler, &clean, "   ", None);
        assert!(
            text(&blank).contains("must not be blank"),
            "{:?}",
            blank.content
        );
        let missing = enqueue(&handler, "idle-missing", "hello", None);
        assert!(
            text(&missing).contains("not found"),
            "{:?}",
            missing.content
        );
    }

    #[test]
    fn skip_and_remove_work_on_pending_and_refuse_running() {
        let (_dir, db, handler) = TaskTriggerHandler::test_handler();
        let graph_id = TaskTriggerHandler::seed_idea_graph(&db, "q", GraphStatus::Draft);
        let pending = db.insert_graph_idea(&graph_id, "skip me", None).unwrap();
        let live = db.insert_graph_idea(&graph_id, "live one", None).unwrap();
        db.update_graph_idea_status(&live.id, GraphIdeaStatus::Running, None, None, None)
            .unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let action = |idea_id: &str| GraphIdeaActionParams {
            graph_id: graph_id.clone(),
            idea_id: idea_id.to_string(),
        };
        let skipped = rt
            .block_on(handler.graph_skip_idea_impl(action(&pending.id)))
            .unwrap();
        assert!(text(&skipped).contains("Skipped"), "{:?}", skipped.content);
        let refused = rt
            .block_on(handler.graph_skip_idea_impl(action(&live.id)))
            .unwrap();
        assert!(
            text(&refused).contains("cannot be skipped"),
            "{:?}",
            refused.content
        );
        let removed = rt
            .block_on(handler.graph_remove_idea_impl(action(&pending.id)))
            .unwrap();
        assert!(text(&removed).contains("Removed"), "{:?}", removed.content);
        let kept = rt
            .block_on(handler.graph_remove_idea_impl(action(&live.id)))
            .unwrap();
        assert!(text(&kept).contains("running"), "{:?}", kept.content);
    }

    #[test]
    fn cancel_running_idea_skips_it_and_its_placeholder() {
        let (_dir, db, handler) = TaskTriggerHandler::test_handler();
        let graph_id = TaskTriggerHandler::seed_idea_graph(&db, "c", GraphStatus::Paused);
        let live = db
            .insert_graph_idea(&graph_id, "stale brief", None)
            .unwrap();
        db.update_graph_idea_status(&live.id, GraphIdeaStatus::Running, None, None, None)
            .unwrap();
        db.insert_graph_spec(&crate::domain::graphs::GraphSpec {
            intent: None,
            id: "placeholder-live".to_string(),
            graph_id: Some(graph_id.clone()),
            name: String::new(),
            description: Some("stale brief".to_string()),
            position: 0,
            parallelizable: false,
            status: crate::domain::graphs::GraphSpecStatus::Running,
            started_at: None,
            completed_at: None,
            spec_start_head: None,
            spec_start_dirty: None,
            spec_end_dirty: None,
            spec_end_dirty_paths: None,
            spec_committed_head: None,
            workdir: None,
            completed_via: None,
            completed_via_reason: None,
            completed_via_at: None,
            spec_code: None,
            spec_scope: None,
            spec_type: None,
            review_state: crate::domain::graphs::SpecReviewState::Approved,
            review_findings: None,
            created_by_session: None,
        })
        .unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let cancelled = rt
            .block_on(handler.graph_cancel_idea_impl(GraphCancelIdeaParams {
                graph_id: graph_id.clone(),
                idea_id: live.id.clone(),
                reason: Some("new direction".to_string()),
            }))
            .unwrap();
        let body = text(&cancelled);
        assert!(
            body.contains(&live.id) && body.contains("new direction"),
            "{body}"
        );
        let row = db.get_graph_idea(&live.id).unwrap().unwrap();
        assert_eq!(row.status, GraphIdeaStatus::Skipped);
        assert_eq!(row.error.as_deref(), Some("new direction"));
        let spec = db.get_graph_spec("placeholder-live").unwrap().unwrap();
        assert_eq!(spec.status, crate::domain::graphs::GraphSpecStatus::Skipped);
        // Cancelling again is refused: the idea is no longer running.
        let again = rt
            .block_on(handler.graph_cancel_idea_impl(GraphCancelIdeaParams {
                graph_id,
                idea_id: live.id,
                reason: None,
            }))
            .unwrap();
        assert!(
            text(&again).contains("cannot be cancelled"),
            "{:?}",
            again.content
        );
    }

    #[test]
    fn cancel_pending_idea_is_refused() {
        let (_dir, db, handler) = TaskTriggerHandler::test_handler();
        let graph_id = TaskTriggerHandler::seed_idea_graph(&db, "cp", GraphStatus::Draft);
        let pending = db.insert_graph_idea(&graph_id, "wait", None).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let refused = rt
            .block_on(handler.graph_cancel_idea_impl(GraphCancelIdeaParams {
                graph_id,
                idea_id: pending.id.clone(),
                reason: None,
            }))
            .unwrap();
        assert!(
            text(&refused).contains("pending and cannot be cancelled"),
            "{:?}",
            refused.content
        );
        assert_eq!(
            db.get_graph_idea(&pending.id).unwrap().unwrap().status,
            GraphIdeaStatus::Pending
        );
    }

    #[test]
    fn edit_pending_idea_updates_text_and_title() {
        let (_dir, db, handler) = TaskTriggerHandler::test_handler();
        let graph_id = TaskTriggerHandler::seed_idea_graph(&db, "e", GraphStatus::Draft);
        let pending = db
            .insert_graph_idea(&graph_id, "old brief", Some("Old"))
            .unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let edited = rt
            .block_on(handler.graph_edit_idea_impl(GraphEditIdeaParams {
                graph_id,
                idea_id: pending.id.clone(),
                idea: Some("new brief".to_string()),
                title: Some("New".to_string()),
            }))
            .unwrap();
        assert!(text(&edited).contains(&pending.id), "{:?}", edited.content);
        let row = db.get_graph_idea(&pending.id).unwrap().unwrap();
        assert_eq!(row.idea, "new brief");
        assert_eq!(row.title.as_deref(), Some("New"));
    }

    #[test]
    fn edit_running_or_blank_idea_is_refused() {
        let (_dir, db, handler) = TaskTriggerHandler::test_handler();
        let graph_id = TaskTriggerHandler::seed_idea_graph(&db, "er", GraphStatus::Draft);
        let live = db.insert_graph_idea(&graph_id, "live brief", None).unwrap();
        db.update_graph_idea_status(&live.id, GraphIdeaStatus::Running, None, None, None)
            .unwrap();
        let waiting = db.insert_graph_idea(&graph_id, "wait", None).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let edit = |idea_id: &str, idea: Option<&str>| {
            rt.block_on(handler.graph_edit_idea_impl(GraphEditIdeaParams {
                graph_id: graph_id.clone(),
                idea_id: idea_id.to_string(),
                idea: idea.map(str::to_string),
                title: None,
            }))
            .unwrap()
        };
        assert!(
            text(&edit(&live.id, Some("late change"))).contains("cannot be edited"),
            "running edit must be refused"
        );
        assert!(
            text(&edit(&waiting.id, Some("   "))).contains("must not be blank"),
            "blank edit must be refused"
        );
        assert!(
            text(&edit(&waiting.id, None)).contains("Nothing to change"),
            "empty edit must be refused"
        );
        assert_eq!(
            db.get_graph_idea(&waiting.id).unwrap().unwrap().idea,
            "wait"
        );
    }

    #[test]
    fn ideas_lists_fifo_with_status_filter() {
        let (_dir, db, handler) = TaskTriggerHandler::test_handler();
        let graph_id = TaskTriggerHandler::seed_idea_graph(&db, "l", GraphStatus::Draft);
        let first = db.insert_graph_idea(&graph_id, "alpha", None).unwrap();
        db.insert_graph_idea(&graph_id, "beta", None).unwrap();
        db.update_graph_idea_status(&first.id, GraphIdeaStatus::Skipped, None, None, None)
            .unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let list = |status: Option<&str>| {
            rt.block_on(handler.graph_ideas_impl(GraphIdeasListParams {
                graph_id: graph_id.clone(),
                status: status.map(str::to_string),
            }))
            .unwrap()
        };
        let all = text(&list(None));
        assert!(all.contains("alpha") && all.contains("beta"), "{all}");
        let skipped = text(&list(Some("skipped")));
        assert!(
            skipped.contains("alpha") && !skipped.contains("beta"),
            "{skipped}"
        );
        let pending = text(&list(Some("pending")));
        assert!(
            pending.contains("beta") && !pending.contains("alpha"),
            "{pending}"
        );
        let bogus = list(Some("bogus"));
        assert!(
            text(&bogus).contains("Unknown idea status"),
            "{:?}",
            bogus.content
        );
    }
}
