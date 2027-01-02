//! `spec_edit approve_review`: the operator override that closes a spec
//! review that did not converge. Node-bound requests are refused before the
//! spec is even read; the approval itself is one conditional database
//! transaction ([`Database::approve_spec_review_by_operator`]) so a verdict
//! landing at the same time can never double-write.

use axum::http::request::Parts;
use rmcp::model::CallToolResult;
use rmcp::ErrorData as McpError;

use crate::daemon::handler::TaskTriggerHandler;
use crate::daemon::handler_formatting::internal_error;
use crate::daemon::handler_validate::{resolve_prefix_or_error, validate_spec_exists};
use crate::daemon::helpers::{error_result, success_result};
use crate::daemon::params::SpecApproveReviewParams;
use crate::domain::graphs::{GraphStatus, SpecReviewState};
use crate::shared::sync_identity::{
    graph_identity, header_str, CANOPY_MCP_PROFILE_ENV, CANOPY_MCP_PROFILE_HEADER,
};

/// Refusal for any node-bound caller, whatever its run's status.
const NODE_REFUSAL: &str =
    "spec review approval belongs to the operator; a node session cannot approve a spec.";

impl TaskTriggerHandler {
    pub(crate) async fn spec_edit_approve_review_impl(
        &self,
        params: SpecApproveReviewParams,
        parts: Option<&Parts>,
    ) -> Result<CallToolResult, McpError> {
        if Self::approve_review_request_is_node_bound(parts) {
            return Ok(error_result(NODE_REFUSAL));
        }
        let spec_id = match resolve_prefix_or_error(
            &self.db,
            params.spec_id.trim(),
            |db, id| db.resolve_spec_id_by_prefix(id, None),
            "spec",
        ) {
            Ok(id) => id,
            Err(e) => return Ok(e),
        };
        let spec = match validate_spec_exists(&self.db, &spec_id) {
            Ok(spec) => spec,
            Err(e) => return Ok(error_result(&e)),
        };

        let reason = params.reason.trim();
        if reason.is_empty() {
            return Ok(error_result("reason must not be blank."));
        }
        if reason.chars().count() > 500 {
            return Ok(error_result("reason is longer than 500 characters."));
        }
        if !matches!(
            spec.review_state,
            SpecReviewState::InReview | SpecReviewState::Rejected | SpecReviewState::ReviewError
        ) {
            return Ok(error_result(
                "only a spec whose review is open, rejected or errored can be approved by the operator.",
            ));
        }
        if let Some(graph_id) = spec.graph_id.as_deref() {
            if let Ok(Some(graph)) = self.db.get_graph(graph_id) {
                if graph.status == GraphStatus::Running {
                    return Ok(error_result(
                        "spec is running; its review can no longer change.",
                    ));
                }
            }
        }

        match self
            .db
            .approve_spec_review_by_operator(&spec.id, reason)
            .map_err(internal_error)?
        {
            None => Ok(error_result(
                "the spec changed while it was being approved; read it with spec get and retry.",
            )),
            Some(queue_id) => {
                let mut text = format!("Spec '{}' review approved by operator.", spec.name);
                if let Some(queue_id) = queue_id {
                    match crate::graph_engine::spec_review::enqueue_approved_spec(
                        &self.db,
                        &spec.id,
                        &queue_id,
                    ) {
                        Ok(true) => {
                            let queue_name = self
                                .db
                                .get_queue_details(&queue_id)
                                .map_err(internal_error)?
                                .map(|details| details.queue.name)
                                .unwrap_or_else(|| queue_id.clone());
                            text.push_str(&format!(" Enqueued into queue '{queue_name}'."));
                        }
                        Ok(false) => {}
                        Err(e) => {
                            return Ok(error_result(&format!(
                                "review approved, but enqueueing into queue '{queue_id}' failed: {e}; add the spec with queue add_spec."
                            )))
                        }
                    }
                }
                Ok(success_result(&text))
            }
        }
    }

    /// A request is node-bound when it carries a node graph identity (the
    /// `x-canopy-*` headers or the `CANOPY_*` env triple, exactly what
    /// [`graph_identity`] resolves) or when its MCP profile resolves to
    /// `node` — header first, then the environment, the same order
    /// `list_tools` uses. Run status is deliberately not consulted.
    pub(crate) fn approve_review_request_is_node_bound(parts: Option<&Parts>) -> bool {
        if graph_identity(parts).is_some() {
            return true;
        }
        let profile = parts
            .and_then(|parts| header_str(parts, CANOPY_MCP_PROFILE_HEADER))
            .map(str::to_string)
            .or_else(|| {
                std::env::var(CANOPY_MCP_PROFILE_ENV)
                    .ok()
                    .map(|value| value.trim().to_string())
                    .filter(|value| !value.is_empty())
            });
        profile.as_deref() == Some("node")
    }
}
