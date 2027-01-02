//! `intelligence_admin` lifecycle actions: `archive`, `supersede` and
//! `restore`. Each one changes only a node's lifecycle (or adds a
//! `superseded_by` edge); none deletes a row. The database guards live in
//! `db::intelligence::lifecycle`; this module resolves ids and shapes replies.

use crate::daemon::handler::TaskTriggerHandler;
use crate::daemon::helpers::error_result;
use crate::daemon::params::*;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::ErrorData as McpError;

/// Success reply shared by the three actions.
fn lifecycle_outcome(
    action: &str,
    node_id: &str,
    lifecycle: &str,
    replacement: Option<&str>,
) -> CallToolResult {
    let out = serde_json::json!({
        "action": action,
        "node_id": node_id,
        "lifecycle": lifecycle,
        "superseded_by": replacement,
    });
    CallToolResult::success(vec![ContentBlock::text(
        serde_json::to_string_pretty(&out).unwrap_or_default(),
    )])
}

impl TaskTriggerHandler {
    /// Resolve a full id or unique prefix to a node id, or the reply to send.
    fn lifecycle_node_id(&self, raw: &str) -> Result<String, CallToolResult> {
        match self.db.resolve_node_id_by_prefix(raw) {
            Ok(Some(full)) => Ok(full),
            Ok(None) => Err(error_result(&format!(
                "Intelligence node '{raw}' not found."
            ))),
            Err(e) => Err(error_result(&e.to_string())),
        }
    }

    pub(crate) async fn intelligence_admin_archive_impl(
        &self,
        params: IntelligenceArchiveNodeParams,
    ) -> Result<CallToolResult, McpError> {
        let id = match self.lifecycle_node_id(&params.node_id) {
            Ok(id) => id,
            Err(reply) => return Ok(reply),
        };
        Ok(match self.db.archive_intelligence_node(&id) {
            Ok(true) => lifecycle_outcome("archive", &id, "archived", None),
            Ok(false) => error_result(&format!("Intelligence node '{id}' not found.")),
            Err(e) => error_result(&e.to_string()),
        })
    }

    pub(crate) async fn intelligence_admin_supersede_impl(
        &self,
        params: IntelligenceSupersedeNodeParams,
    ) -> Result<CallToolResult, McpError> {
        let old_id = match self.lifecycle_node_id(&params.node_id) {
            Ok(id) => id,
            Err(reply) => return Ok(reply),
        };
        let new_id = match self.lifecycle_node_id(&params.replacement_id) {
            Ok(id) => id,
            Err(reply) => return Ok(reply),
        };
        Ok(
            match self.db.supersede_intelligence_node(&old_id, &new_id) {
                Ok(()) => lifecycle_outcome("supersede", &old_id, "superseded", Some(&new_id)),
                Err(e) => error_result(&e.to_string()),
            },
        )
    }

    pub(crate) async fn intelligence_admin_restore_impl(
        &self,
        params: IntelligenceRestoreNodeParams,
    ) -> Result<CallToolResult, McpError> {
        let id = match self.lifecycle_node_id(&params.node_id) {
            Ok(id) => id,
            Err(reply) => return Ok(reply),
        };
        Ok(match self.db.restore_intelligence_node(&id) {
            Ok(true) => lifecycle_outcome("restore", &id, "active", None),
            Ok(false) => error_result(&format!("Intelligence node '{id}' not found.")),
            Err(e) => error_result(&e.to_string()),
        })
    }
}
