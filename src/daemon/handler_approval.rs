//! `graph_control approve`/`reject`: settle a graph parked in
//! `awaiting_approval` and resume execution along the matching edge.
//! Split from `handler_run_lifecycle.rs` to keep every file under the
//! size gate.
use crate::daemon::handler::TaskTriggerHandler;
use crate::daemon::handler_formatting::internal_error;
use crate::daemon::handler_validate::resolve_prefix_or_error;
use crate::daemon::helpers::{error_result, success_result, EarlyReturn};
use crate::daemon::params::*;
use crate::db::graphs::ApprovalSettleOutcome;
use crate::db::Database;
use crate::domain::activity;
use crate::domain::graphs::GraphStatus;
use rmcp::model::CallToolResult;
use rmcp::ErrorData as McpError;
use std::sync::Arc;

impl TaskTriggerHandler {
    /// Approve the pending approval gate: the waiting run settles `Pass`
    /// and the graph resumes along its `pass`/`always` edge.
    pub(crate) async fn graph_approve_impl(
        &self,
        params: GraphApproveParams,
    ) -> Result<CallToolResult, McpError> {
        self.settle_graph_approval(params.graph_id, true, params.comment)
            .await
    }

    /// Reject the pending approval gate: the waiting run settles `Fail`
    /// and the graph resumes along its `fail`/`always` edge (or fails the
    /// spec when none matches).
    pub(crate) async fn graph_reject_impl(
        &self,
        params: GraphRejectParams,
    ) -> Result<CallToolResult, McpError> {
        self.settle_graph_approval(params.graph_id, false, params.comment)
            .await
    }

    /// Shared approve/reject path: resolve the id, settle atomically,
    /// record `approval_decided`, resume the graph, and confirm.
    async fn settle_graph_approval(
        &self,
        raw_graph_id: String,
        approved: bool,
        comment: Option<String>,
    ) -> Result<CallToolResult, McpError> {
        let graph_id = match resolve_prefix_or_error(
            &self.db,
            raw_graph_id.trim(),
            Database::resolve_graph_id_by_prefix,
            "graph",
        ) {
            Ok(id) => id,
            Err(e) => return Ok(e),
        };
        let decision = if approved { "approved" } else { "rejected" };
        // The generation the decision is made under: the resume below is
        // pinned to it, so a pause or newer request that lands first wins.
        let generation = self.graph_engine.run_generation(&graph_id);
        let outcome = self
            .db
            .settle_graph_approval(&graph_id, approved, comment.as_deref(), chrono::Utc::now())
            .map_err(internal_error)?;
        let pending = match outcome {
            ApprovalSettleOutcome::Settled(pending) => pending,
            ApprovalSettleOutcome::NotFound => {
                return Ok(error_result(&format!("Graph '{graph_id}' not found.")));
            }
            ApprovalSettleOutcome::NotAwaitingApproval(status) => {
                return Ok(error_result(&format!(
                    "Graph '{graph_id}' is not awaiting approval (status '{}'); nothing to {}.",
                    status.as_str(),
                    decision
                )));
            }
            ApprovalSettleOutcome::NoPendingRun => {
                return Ok(error_result(&format!(
                    "Graph '{graph_id}' is awaiting approval but has no pending approval run; \
                     use graph_control reset to clear the wait."
                )));
            }
        };

        let lp = self
            .db
            .get_graph(&graph_id)
            .map_err(internal_error)?
            .ok_or_else(|| {
                McpError::internal_error(format!("Graph '{graph_id}' vanished mid-settle."), None)
            })?;
        let comment_suffix = comment
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(|text| format!(" — {text}"))
            .unwrap_or_default();
        activity::record(
            &self.db,
            activity::GraphEvent {
                graph_id: &graph_id,
                graph_name: &lp.name,
                workdir: &lp.workdir,
                spec_id: Some(&pending.spec_id),
                node_id: Some(&pending.node_id),
                run_id: Some(&pending.run_id),
                kind: activity::GraphEventKind::ApprovalDecided,
                message: format!(
                    "Approval at node '{}' {}{}.",
                    pending.node_name, decision, comment_suffix
                ),
                payload: Some(serde_json::json!({
                    "node": pending.node_name,
                    "decision": decision,
                    "comment": comment,
                })),
            },
        );

        Arc::clone(&self.graph_engine).resume_background_pinned(graph_id.clone(), generation);
        Ok(success_result(&format!(
            "Graph '{graph_id}' approval at node '{}' {}{}; execution resumed along the {} edge.",
            pending.node_name,
            decision,
            comment_suffix,
            if approved { "pass" } else { "fail" }
        )))
    }
}

/// `graph_control run`-style early exit for a graph parked in `awaiting_approval`:
/// `Some(error_result)` naming the pending node when the status matches.
pub(crate) fn awaiting_approval_call_error(
    db: &Database,
    graph_id: &str,
) -> Result<Option<CallToolResult>, EarlyReturn> {
    match awaiting_approval_refusal(db, graph_id) {
        Ok(Some(message)) => Ok(Some(error_result(&message))),
        Ok(None) => Ok(None),
        Err(e) => Err(EarlyReturn(Err(internal_error(e)))),
    }
}

/// The refusal `graph_control run`/`continue`/`pause` (and `run_from_node`)
/// give a graph parked in `awaiting_approval`: names the pending node and
/// points at the verbs that actually decide it. `Ok(None)` when the graph
/// is not awaiting approval.
pub(crate) fn awaiting_approval_refusal(
    db: &Database,
    graph_id: &str,
) -> Result<Option<String>, String> {
    let Some(lp) = db.get_graph(graph_id).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    if lp.status != GraphStatus::AwaitingApproval {
        return Ok(None);
    }
    let node_name = db
        .pending_approval_for_graph(graph_id)
        .map_err(|e| e.to_string())?
        .map(|pending| pending.node_name)
        .unwrap_or_else(|| "unknown".to_string());
    Ok(Some(format!(
        "Graph '{graph_id}' is awaiting approval at node '{node_name}'. \
         Use graph_control approve or reject to decide it, or graph_control reset to clear the wait."
    )))
}
