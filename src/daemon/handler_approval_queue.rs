//! The `approval` resource tool: the operator's one queue of pending human
//! approvals across every graph. `list` and `get` read the items, `approve`
//! and `reject` settle one by its id. Operator-only: a node-bound request is
//! refused for every action, so a node never sees or decides an approval.
//!
//! Split out of `handler_resource_tools` (kept at its line budget) and
//! `handler_approval` (the per-graph `graph_control approve`/`reject`).

use crate::daemon::actions::{action_params, resource_action_object, ActionSpec, ToolSpec};
use crate::daemon::handler::{OptionalExtension, TaskTriggerHandler};
use crate::daemon::handler_formatting::internal_error;
use crate::daemon::handler_graph_control::is_node_request;
use crate::daemon::helpers::{error_result, success_result};
use crate::daemon::params_extract::Parameters;
use crate::db::graphs::ApprovalItem;
use crate::db::graphs::ApprovalRunOutcome;
use crate::db::Database;
use crate::domain::activity;
use crate::shared::sync_identity::{header_str, CANOPY_MCP_PROFILE_ENV, CANOPY_MCP_PROFILE_HEADER};
use axum::http::request::Parts;
use rmcp::model::CallToolResult;
use rmcp::tool;
use rmcp::tool_router;
use rmcp::ErrorData as McpError;
use serde_json::{json, Value};
use std::sync::Arc;

pub(crate) static APPROVAL: ToolSpec = ToolSpec {
    name: "approval",
    actions: &[
        ActionSpec {
            name: "list",
            required: &[],
            optional: &["graph_id", "status", "limit"],
        },
        ActionSpec {
            name: "get",
            required: &["approval_id"],
            optional: &[],
        },
        ActionSpec {
            name: "approve",
            required: &["approval_id"],
            optional: &["comment"],
        },
        ActionSpec {
            name: "reject",
            required: &["approval_id"],
            optional: &["comment"],
        },
    ],
};

/// Refusal every action gives a node-bound request.
const NODE_REFUSAL: &str = "approvals belong to the operator; a node session cannot decide them.";

/// Default and maximum number of items `list` returns.
const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 200;
/// Characters of the rendered prompt `list` shows as `summary`.
const SUMMARY_CHARS: usize = 200;

#[derive(Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct ApprovalListParams {
    /// Graph ID, an unambiguous id prefix, or an exact graph name.
    #[serde(default)]
    pub graph_id: Option<String>,
    /// `pending` (default), `approved` or `rejected`.
    #[serde(default)]
    pub status: Option<String>,
    /// Most items to return: default 50, at most 200.
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct ApprovalIdParams {
    /// Approval ID (or unique prefix) as `approval list` shows it.
    pub approval_id: String,
}

#[derive(Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct ApprovalDecideParams {
    /// Approval ID (or unique prefix) as `approval list` shows it.
    pub approval_id: String,
    /// Optional note recorded on the decision.
    #[serde(default)]
    pub comment: Option<String>,
}

resource_action_object!(
    ApprovalObject,
    APPROVAL,
    [
        ("list", ApprovalListParams),
        ("get", ApprovalIdParams),
        ("approve", ApprovalDecideParams),
        ("reject", ApprovalDecideParams),
    ]
);

/// True when the request is node-bound: a graph identity header (or the
/// environment identity), or the `node` MCP profile.
fn is_node_caller(parts: Option<&Parts>) -> bool {
    let header_profile = parts.and_then(|parts| header_str(parts, CANOPY_MCP_PROFILE_HEADER));
    let profile = header_profile
        .map(str::to_string)
        .or_else(|| std::env::var(CANOPY_MCP_PROFILE_ENV).ok());
    is_node_request(parts) || profile.is_some_and(|value| value.trim() == "node")
}

/// Resolve a graph reference: an exact id, then an exact name, then a unique
/// id prefix. `Ok(None)` when nothing matches; `Err` carries the refusal text
/// for a name shared by two graphs or a prefix matching several.
fn resolve_graph_ref(db: &Database, raw: &str) -> Result<Option<String>, String> {
    if raw.is_empty() {
        return Ok(None);
    }
    let graphs = db.list_graphs(None, true).map_err(|e| e.to_string())?;
    if let Some(graph) = graphs.iter().find(|graph| graph.id == raw) {
        return Ok(Some(graph.id.clone()));
    }
    let named: Vec<&str> = graphs
        .iter()
        .filter(|graph| graph.name == raw)
        .map(|graph| graph.id.as_str())
        .collect();
    match named.as_slice() {
        [id] => return Ok(Some((*id).to_string())),
        [_, _, ..] => {
            return Err(format!(
                "multiple graphs are named '{raw}'; use the graph id."
            ))
        }
        [] => {}
    }
    let prefixed: Vec<&str> = graphs
        .iter()
        .filter(|graph| graph.id.starts_with(raw))
        .map(|graph| graph.id.as_str())
        .collect();
    match prefixed.as_slice() {
        [] => Ok(None),
        [id] => Ok(Some((*id).to_string())),
        _ => Err(format!("graph id prefix '{raw}' is ambiguous.")),
    }
}

fn item_json(item: &ApprovalItem, full: bool) -> Value {
    let mut value = json!({
        "approval_id": item.approval_id,
        "graph_id": item.graph_id,
        "graph_name": item.graph_name,
        "node_id": item.node_id,
        "node_name": item.node_name,
        "spec_id": item.spec_id,
        "spec_name": item.spec_name,
        "idea_id": item.idea_id,
        "idea_title": item.idea_title,
        "status": item.status,
        "requested_at": item.requested_at.to_rfc3339(),
        "decided_at": item.decided_at.map(|at| at.to_rfc3339()),
        "comment": item.comment,
    });
    if let Some(map) = value.as_object_mut() {
        if full {
            map.insert("prompt".into(), json!(item.prompt));
            map.insert("artifacts".into(), json!(item.artifacts));
        } else {
            let summary: String = item.prompt.chars().take(SUMMARY_CHARS).collect();
            map.insert("summary".into(), json!(summary));
        }
    }
    value
}

/// Resolve an approval id (full or unique prefix) to a run id, with the
/// tool's not-found and ambiguous texts.
fn resolve_approval_id(db: &Database, raw: &str) -> Result<String, CallToolResult> {
    match db.resolve_run_id_by_prefix(raw.trim()) {
        Ok(Some(run_id)) => Ok(run_id),
        Ok(None) => Err(error_result(&format!("approval '{raw}' not found."))),
        Err(_) => Err(error_result(&format!("approval id '{raw}' is ambiguous."))),
    }
}

fn normalize_comment(comment: Option<String>) -> Option<String> {
    comment
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

impl TaskTriggerHandler {
    fn approval_list(&self, params: &ApprovalListParams) -> Result<CallToolResult, McpError> {
        let state = params.status.as_deref().unwrap_or("pending");
        if !matches!(state, "pending" | "approved" | "rejected") {
            return Ok(error_result(
                "status must be pending, approved or rejected.",
            ));
        }
        let limit = params.limit.unwrap_or(DEFAULT_LIMIT);
        if limit < 1 {
            return Ok(error_result("limit must be between 1 and 200."));
        }
        let graph_id = match params
            .graph_id
            .as_deref()
            .map(str::trim)
            .filter(|raw| !raw.is_empty())
        {
            None => None,
            Some(raw) => match resolve_graph_ref(&self.db, raw) {
                Ok(Some(id)) => Some(id),
                Ok(None) => return Ok(error_result(&format!("graph '{raw}' not found."))),
                Err(message) => return Ok(error_result(&message)),
            },
        };
        let items = self
            .db
            .list_approvals(graph_id.as_deref(), state, limit.min(MAX_LIMIT) as usize)
            .map_err(internal_error)?;
        let approvals: Vec<Value> = items.iter().map(|item| item_json(item, false)).collect();
        Ok(success_result(
            &json!({ "approvals": approvals }).to_string(),
        ))
    }

    fn approval_get(&self, params: &ApprovalIdParams) -> Result<CallToolResult, McpError> {
        let run_id = match resolve_approval_id(&self.db, &params.approval_id) {
            Ok(id) => id,
            Err(refusal) => return Ok(refusal),
        };
        match self.db.get_approval(&run_id).map_err(internal_error)? {
            Some(item) => Ok(success_result(&item_json(&item, true).to_string())),
            None => Ok(error_result(&format!(
                "approval '{}' not found.",
                params.approval_id
            ))),
        }
    }

    /// Approve or reject one approval item, then resume its graph exactly as
    /// `graph_control approve`/`reject` does.
    async fn approval_decide(
        &self,
        raw_id: String,
        comment: Option<String>,
        approved: bool,
    ) -> Result<CallToolResult, McpError> {
        let run_id = match resolve_approval_id(&self.db, &raw_id) {
            Ok(id) => id,
            Err(refusal) => return Ok(refusal),
        };
        let decision = if approved { "approved" } else { "rejected" };
        let comment = normalize_comment(comment);
        // The generation the decision is made under: the resume below is
        // pinned to it, so a pause or newer request that lands first wins.
        let generation = match self
            .db
            .approval_run_graph_id(&run_id)
            .map_err(internal_error)?
        {
            Some(graph_id) => self.graph_engine.run_generation(&graph_id),
            None => 0,
        };
        let outcome = self
            .db
            .settle_approval_run(&run_id, approved, comment.as_deref(), chrono::Utc::now())
            .map_err(internal_error)?;
        // A parked item resumes its graph only when the graph was waiting at
        // the gate; otherwise the running loop or the next dispatch takes it.
        let (graph_id, pending, resume) = match outcome {
            ApprovalRunOutcome::Settled { graph_id, pending } => (graph_id, pending, true),
            ApprovalRunOutcome::SettledParked {
                graph_id,
                pending,
                was_awaiting,
            } => (graph_id, pending, was_awaiting),
            ApprovalRunOutcome::AlreadyDecided(state) => {
                return Ok(error_result(&format!(
                    "approval '{raw_id}' is already {state}."
                )));
            }
            ApprovalRunOutcome::NotWaiting => {
                return Ok(error_result(&format!(
                    "approval '{raw_id}' is not waiting."
                )));
            }
            ApprovalRunOutcome::NotAwaitingApproval { graph_name, status } => {
                return Ok(error_result(&format!(
                    "graph '{graph_name}' is {}, not awaiting approval; decide it when the graph reaches the gate.",
                    status.as_str()
                )));
            }
            ApprovalRunOutcome::Missing => {
                return Ok(error_result(&format!("approval '{raw_id}' not found.")));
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
                payload: Some(json!({
                    "node": pending.node_name,
                    "decision": decision,
                    "comment": comment,
                })),
            },
        );
        if resume {
            Arc::clone(&self.graph_engine).resume_background_pinned(graph_id.clone(), generation);
            return Ok(success_result(&format!(
                "Approval '{}' at node '{}' {}{}; graph '{graph_id}' resumed along the {} edge.",
                pending.run_id,
                pending.node_name,
                decision,
                comment_suffix,
                if approved { "pass" } else { "fail" }
            )));
        }
        Ok(success_result(&format!(
            "Approval '{}' at node '{}' {}{}; the parked item resumes along the {} edge at its graph's next item boundary.",
            pending.run_id,
            pending.node_name,
            decision,
            comment_suffix,
            if approved { "pass" } else { "fail" }
        )))
    }
}

#[tool_router(router = tool_router_approval_queue, vis = "pub(crate)")]
impl TaskTriggerHandler {
    #[tool(
        name = "approval",
        description = "List, inspect and decide pending human approvals across all graphs. Pass `action` plus the parameters listed for it. \
        Actions (required params; optional params): \
        `list` (required: none; optional: graph_id, status, limit) — approvals waiting for a decision, oldest first. `graph_id` is a graph id, an unambiguous id prefix or an exact graph name. `status` is `pending` (default), `approved` or `rejected`. `limit` defaults to 50 (at most 200). Each item carries a 200-character `summary`. \
        `get` (required: approval_id; optional: none) — one approval with its full `prompt` and `artifacts`. \
        `approve` (required: approval_id; optional: comment) — approve a pending approval: settles it Pass and resumes its graph along the pass/always edge. \
        `reject` (required: approval_id; optional: comment) — reject a pending approval: settles it Fail and resumes its graph along the fail/always edge. \
        Approvals belong to the operator: a node session cannot list, read or decide them."
    )]
    pub(crate) async fn approval(
        &self,
        Parameters(params): Parameters<ApprovalObject>,
        OptionalExtension(parts): OptionalExtension<Parts>,
    ) -> Result<CallToolResult, McpError> {
        let mut params = params.into_value();
        ApprovalObject::coerce(&mut params);
        let action = APPROVAL.validate(&params)?;
        if is_node_caller(parts.as_ref()) {
            return Ok(error_result(NODE_REFUSAL));
        }
        let spec = APPROVAL.action(action).expect("validated action");
        match action {
            "list" => {
                let p: ApprovalListParams = action_params(&params, spec)?;
                self.approval_list(&p)
            }
            "get" => {
                let p: ApprovalIdParams = action_params(&params, spec)?;
                self.approval_get(&p)
            }
            "approve" => {
                let p: ApprovalDecideParams = action_params(&params, spec)?;
                self.approval_decide(p.approval_id, p.comment, true).await
            }
            "reject" => {
                let p: ApprovalDecideParams = action_params(&params, spec)?;
                self.approval_decide(p.approval_id, p.comment, false).await
            }
            _ => unreachable!("validated action"),
        }
    }
}
