//! `session_screen` MCP tool: read-only snapshot of one live interactive
//! session's visible terminal screen as plain text.

use crate::daemon::handler::{OptionalExtension, TaskTriggerHandler};
use crate::daemon::handler_alias::with_deprecation;
use crate::daemon::helpers::error_result;
use crate::daemon::params::*;
use crate::daemon::params_extract::Parameters;
use axum::http::request::Parts;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::tool;
use rmcp::tool_router;
use rmcp::ErrorData as McpError;

#[tool_router(router = tool_router_session_screen, vis = "pub(crate)")]
impl TaskTriggerHandler {
    /// Read the current terminal screen of one live interactive session.
    #[tool(
        name = "session_screen",
        description = "Deprecated alias: use `session` with action `screen` instead. Read the current terminal screen of one live interactive session as plain text. Read-only: nothing is written to the session and it is not woken."
    )]
    pub(crate) async fn session_screen(
        &self,
        Parameters(params): Parameters<SessionScreenParams>,
        OptionalExtension(parts): OptionalExtension<Parts>,
    ) -> Result<CallToolResult, McpError> {
        let result = self.session_screen_impl(params, parts).await?;
        Ok(with_deprecation(
            result,
            "session_screen",
            "`session` with action `screen`",
        ))
    }

    pub(crate) async fn session_screen_impl(
        &self,
        params: SessionScreenParams,
        parts: Option<Parts>,
    ) -> Result<CallToolResult, McpError> {
        let session = params.session.trim().to_string();
        if session.is_empty() {
            return Ok(error_result("`session` is required."));
        }
        let resolved = match self.db.resolve_target_session(Some(&session), None) {
            Ok(resolved) => resolved,
            Err(_) => match self.db.resolve_target_session(None, Some(&session)) {
                Ok(resolved) => resolved,
                Err(err) => return Ok(error_result(&err.to_string())),
            },
        };
        let live = self.hub.as_ref().and_then(|hub| hub.get(&resolved.id));
        let Some(live) = live else {
            return Ok(error_result(&format!(
                "No live interactive session found for '{session}'."
            )));
        };
        let item = live.item();
        let caller = self
            .resolve_sync_agent_id(parts.as_ref())
            .ok()
            .unwrap_or_else(|| "unknown".to_string());
        tracing::info!(
            "session_screen: caller={caller} read session={}",
            resolved.id
        );
        let out = serde_json::json!({
            "session_id": item.id,
            "name": item.name,
            "cli": item.cli,
            "kind": live.kind.as_str(),
            "status": live.status().as_str(),
            "cols": item.cols,
            "rows": item.rows,
            "screen": live.screen_text(),
        });
        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string_pretty(&out).unwrap_or_else(|_| out.to_string()),
        )]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::notification_service::DefaultNotificationService;
    use crate::application::notification_service::NotificationService;
    use crate::daemon::handler::HandlerDeps;
    use crate::db::Database;
    use crate::executor::Executor;
    use crate::graph_engine::GraphEngine;
    use crate::rag::ingestion::IngestionManager;
    use crate::sessions::{SessionHub, SessionKind, SpawnRequest};
    use crate::watchers::WatcherEngine;
    use std::sync::Arc;
    use tokio::sync::Notify;

    fn make_handler_with_hub() -> (
        tempfile::TempDir,
        Arc<Database>,
        Arc<SessionHub>,
        TaskTriggerHandler,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::new(&dir.path().join("test.db")).unwrap());
        let hub = Arc::new(SessionHub::with_broadcast_capacity(
            Arc::clone(&db),
            "test-host".to_string(),
            256,
        ));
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
            hub: Some(Arc::clone(&hub)),
            held_sends: None,
            start_time: std::time::Instant::now(),
            port: 0,
        });
        (dir, db, hub, handler)
    }

    fn add_session_row(db: &Database, id: &str, name: &str) {
        db.insert_interactive_session(
            id,
            name,
            "opencode",
            "/tmp",
            None,
            None,
            "interactive",
            None,
        )
        .unwrap();
    }

    fn spawn_named(hub: &SessionHub, name: &str) -> Arc<crate::sessions::HubSession> {
        hub.spawn(&SpawnRequest {
            kind: SessionKind::Agent,
            cli: "cat".to_string(),
            model: None,
            workdir: "/tmp".to_string(),
            name: Some(name.to_string()),
            prompt: None,
            interactive_args: None,
            fallback_args: None,
            model_flag: None,
            id: None,
            harness_conversation_id: None,
            accent: None,
            yolo: false,
            preserve_args: false,
        })
        .expect("spawn cat session")
    }

    fn spawn_terminal_named(hub: &SessionHub, name: &str) -> Arc<crate::sessions::HubSession> {
        hub.spawn(&SpawnRequest {
            kind: SessionKind::Terminal,
            cli: "cat".to_string(),
            model: None,
            workdir: "/tmp".to_string(),
            name: Some(name.to_string()),
            prompt: None,
            interactive_args: None,
            fallback_args: None,
            model_flag: None,
            id: None,
            harness_conversation_id: None,
            accent: None,
            yolo: false,
            preserve_args: false,
        })
        .expect("spawn cat terminal session")
    }

    async fn call(handler: &TaskTriggerHandler, session: &str) -> (bool, String) {
        let result = handler
            .session_screen(
                Parameters(SessionScreenParams {
                    session: session.to_string(),
                }),
                OptionalExtension(None),
            )
            .await
            .unwrap();
        let is_error = result.is_error.unwrap_or(false);
        // The alias answers with its own block, then one deprecation notice.
        assert_eq!(result.content.len(), 2, "alias adds one notice block");
        let notice = result.content[1]
            .as_text()
            .expect("text notice")
            .text
            .clone();
        assert!(
            notice.contains("`session_screen` is deprecated")
                && notice.contains("`session` with action `screen`"),
            "{notice}"
        );
        let first = result.content[0]
            .as_text()
            .expect("text result")
            .text
            .clone();
        (is_error, first)
    }

    #[tokio::test]
    async fn session_screen_rejects_empty_session() {
        let (_dir, _db, _hub, handler) = make_handler_with_hub();
        let (is_error, out) = call(&handler, "   ").await;
        assert!(is_error, "{out}");
        assert_eq!(out, "`session` is required.");
    }

    #[tokio::test]
    async fn session_screen_reports_session_without_live_hub_entry() {
        let (_dir, db, _hub, handler) = make_handler_with_hub();
        add_session_row(&db, "s9", "ghost");
        let (is_error, out) = call(&handler, "s9").await;
        assert!(is_error, "{out}");
        assert_eq!(out, "No live interactive session found for 's9'.");
    }

    #[tokio::test]
    async fn session_screen_reports_ambiguous_names() {
        let (_dir, db, _hub, handler) = make_handler_with_hub();
        add_session_row(&db, "s1", "shared");
        add_session_row(&db, "s2", "shared");
        let (is_error, out) = call(&handler, "shared").await;
        assert!(is_error, "{out}");
        assert_eq!(
            out,
            "Session name 'shared' is ambiguous; matches: shared (s1), shared (s2)."
        );
    }

    #[tokio::test]
    async fn session_screen_resolves_by_id_and_by_name() {
        let (_dir, _db, hub, handler) = make_handler_with_hub();
        let session = spawn_named(&hub, "alpha");
        session.ingest_chunk(b"hello screen\r\nsecond line   \r\n");
        let (by_id_error, by_id) = call(&handler, &session.id).await;
        assert!(!by_id_error, "{by_id}");
        let (by_name_error, by_name) = call(&handler, "alpha").await;
        assert!(!by_name_error, "{by_name}");
        let via_id: serde_json::Value = serde_json::from_str(&by_id).unwrap();
        let via_name: serde_json::Value = serde_json::from_str(&by_name).unwrap();
        assert_eq!(via_id["session_id"], session.id);
        assert_eq!(via_id["name"], "alpha");
        assert_eq!(via_id["kind"], "agent");
        assert_eq!(via_id["screen"], "hello screen\nsecond line");
        assert_eq!(via_id, via_name);
        let _ = hub.kill(&session.id);
    }

    #[tokio::test]
    async fn session_screen_on_terminal_returns_screen_with_terminal_kind() {
        let (_dir, _db, hub, handler) = make_handler_with_hub();
        let session = spawn_terminal_named(&hub, "tshell");
        session.ingest_chunk(b"terminal screen\r\nsecond line   \r\n");
        let (is_error, out) = call(&handler, &session.id).await;
        assert!(!is_error, "{out}");
        let value: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(value["session_id"], session.id);
        assert_eq!(value["name"], "tshell");
        assert_eq!(value["kind"], "terminal");
        assert_eq!(value["cli"], "cat");
        assert_eq!(value["screen"], "terminal screen\nsecond line");
        let _ = hub.kill(&session.id);
    }
}
