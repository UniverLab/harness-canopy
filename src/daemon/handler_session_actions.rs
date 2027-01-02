//! Session `_impl` bodies behind the `session` tool and its deprecated
//! aliases (`session_list`, `session_rename`, `session_set_conversation`).
//! Plain methods: the aliases keep their `#[tool]` wrappers in `handler_agents`.

use crate::daemon::handler::{TaskTriggerHandler, SESSION_LIST_DEFAULT_LIMIT};
use crate::daemon::handler_formatting::{build_json_result, format_session_info};
use crate::daemon::helpers::{error_result, success_result};
use crate::daemon::params::*;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::ErrorData as McpError;

impl TaskTriggerHandler {
    pub(crate) async fn session_list_impl(
        &self,
        params: SessionListParams,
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

    pub(crate) async fn session_rename_impl(
        &self,
        params: SessionRenameParams,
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

    pub(crate) async fn session_set_conversation_impl(
        &self,
        params: SessionSetConversationParams,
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
}
