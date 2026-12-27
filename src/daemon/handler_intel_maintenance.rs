//! `intelligence_admin` maintenance actions: list a project's proposed
//! maintenance runs, then confirm or dismiss one. Confirm and dismiss belong
//! to the operator, so a node session's call is refused before anything runs.

use axum::http::request::Parts;
use rmcp::model::CallToolResult;
use rmcp::ErrorData as McpError;

use crate::daemon::handler::TaskTriggerHandler;
use crate::daemon::helpers::{error_result, success_result};
use crate::daemon::params::{
    IntelligenceMaintenanceProposalsParams, IntelligenceMaintenanceRunParams,
};
use crate::graph_engine::maintenance_proposals::proposals_for;

/// Refusal for any node-bound caller of confirm or dismiss.
const NODE_REFUSAL: &str =
    "maintenance proposals belong to the operator; a node session cannot confirm or dismiss one.";

impl TaskTriggerHandler {
    pub(crate) async fn intelligence_admin_maintenance_proposals_impl(
        &self,
        params: IntelligenceMaintenanceProposalsParams,
    ) -> Result<CallToolResult, McpError> {
        let project = params.project_hash.trim();
        Ok(match proposals_for(&self.db, project) {
            Ok(views) => match serde_json::to_string_pretty(&views) {
                Ok(json) => success_result(&json),
                Err(e) => error_result(&e.to_string()),
            },
            Err(e) => error_result(&e.to_string()),
        })
    }

    pub(crate) async fn intelligence_admin_maintenance_confirm_impl(
        &self,
        params: IntelligenceMaintenanceRunParams,
        parts: Option<&Parts>,
    ) -> Result<CallToolResult, McpError> {
        if Self::approve_review_request_is_node_bound(parts) {
            return Ok(error_result(NODE_REFUSAL));
        }
        let run_id = params.run_id.trim();
        let now = chrono::Utc::now().timestamp();
        Ok(match self.db.maintenance_confirm(run_id, now) {
            Ok(()) => success_result(&format!("applied maintenance run {run_id}")),
            Err(e) => error_result(&e.to_string()),
        })
    }

    pub(crate) async fn intelligence_admin_maintenance_dismiss_impl(
        &self,
        params: IntelligenceMaintenanceRunParams,
        parts: Option<&Parts>,
    ) -> Result<CallToolResult, McpError> {
        if Self::approve_review_request_is_node_bound(parts) {
            return Ok(error_result(NODE_REFUSAL));
        }
        let run_id = params.run_id.trim();
        Ok(match self.db.maintenance_dismiss(run_id) {
            Ok(()) => success_result(&format!("dismissed maintenance run {run_id}")),
            Err(e) => error_result(&e.to_string()),
        })
    }
}
