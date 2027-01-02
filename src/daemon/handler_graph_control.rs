//! The `graph_control` resource tool: run, pause, continue, reset, preflight,
//! schedule, and idea-queue actions for graphs.
//!
//! Split out of `handler_graph_tools` (which keeps the other five graph
//! resource tools) so neither file exceeds the line budget; tool names,
//! schemas, and behaviour unchanged.

use crate::daemon::actions::{action_params, resource_action_object, ActionSpec, ToolSpec};
use crate::daemon::handler::{OptionalExtension, TaskTriggerHandler};
use crate::daemon::helpers::error_result;
use crate::daemon::params::*;
use crate::daemon::params_extract::Parameters;
use crate::shared::sync_identity::{
    graph_identity, header_str, CANOPY_GRAPH_ID_HEADER, CANOPY_NODE_ID_HEADER,
    CANOPY_NODE_RUN_ID_HEADER,
};
use axum::http::request::Parts;
use rmcp::model::CallToolResult;
use rmcp::tool;
use rmcp::tool_router;
use rmcp::ErrorData as McpError;

pub(crate) static GRAPH_CONTROL: ToolSpec = ToolSpec {
    name: "graph_control",
    actions: &[
        ActionSpec {
            name: "run",
            required: &["graph_id"],
            optional: &["queue_id", "workdir", "idea", "sandbox", "start_node_id"],
        },
        ActionSpec {
            name: "pause",
            required: &["graph_id"],
            optional: &["interrupt", "reason"],
        },
        ActionSpec {
            name: "continue",
            required: &["graph_id", "mode"],
            optional: &["node_id", "spec_id", "workdir"],
        },
        ActionSpec {
            name: "approve",
            required: &["graph_id"],
            optional: &["comment"],
        },
        ActionSpec {
            name: "reject",
            required: &["graph_id"],
            optional: &["comment"],
        },
        ActionSpec {
            name: "reset",
            required: &["graph_id"],
            optional: &["specs", "clear_notes"],
        },
        ActionSpec {
            name: "preflight",
            required: &["graph_id"],
            optional: &["timeout_seconds", "reviewer"],
        },
        ActionSpec {
            name: "schedule_continue",
            required: &["graph_id"],
            optional: &["at", "mode"],
        },
        ActionSpec {
            name: "schedule_autorun",
            required: &["graph_id"],
            optional: &["at", "quota_reset_message"],
        },
        ActionSpec {
            name: "schedule_run",
            required: &["graph_id", "at"],
            optional: &["idea", "queue_id", "workdir", "on_miss"],
        },
        ActionSpec {
            name: "list_scheduled_runs",
            required: &[],
            optional: &["graph_id", "status"],
        },
        ActionSpec {
            name: "cancel_scheduled_run",
            required: &["id"],
            optional: &[],
        },
        ActionSpec {
            name: "run_scheduled_run",
            required: &["id"],
            optional: &[],
        },
        ActionSpec {
            name: "enqueue_idea",
            required: &["graph_id", "idea"],
            optional: &["title", "auto_start"],
        },
        ActionSpec {
            name: "skip_idea",
            required: &["graph_id", "idea_id"],
            optional: &[],
        },
        ActionSpec {
            name: "remove_idea",
            required: &["graph_id", "idea_id"],
            optional: &[],
        },
        ActionSpec {
            name: "cancel_idea",
            required: &["graph_id", "idea_id"],
            optional: &["reason"],
        },
        ActionSpec {
            name: "edit_idea",
            required: &["graph_id", "idea_id"],
            optional: &["idea", "title"],
        },
    ],
};

resource_action_object!(
    GraphControlObject,
    GRAPH_CONTROL,
    [
        ("run", GraphRunParams),
        ("pause", GraphPauseParams),
        ("continue", GraphContinueParams),
        ("approve", GraphApproveParams),
        ("reject", GraphRejectParams),
        ("reset", GraphResetParams),
        ("preflight", GraphPreflightParams),
        ("schedule_continue", GraphScheduleContinueParams),
        ("schedule_autorun", GraphScheduleAutorunParams),
        ("schedule_run", GraphScheduleRunParams),
        ("list_scheduled_runs", GraphListScheduledRunsParams),
        ("cancel_scheduled_run", GraphScheduledRunIdParams),
        ("run_scheduled_run", GraphScheduledRunIdParams),
        ("enqueue_idea", GraphEnqueueIdeaParams),
        ("skip_idea", GraphIdeaActionParams),
        ("remove_idea", GraphIdeaActionParams),
        ("cancel_idea", GraphCancelIdeaParams),
        ("edit_idea", GraphEditIdeaParams),
    ]
);

#[tool_router(router = tool_router_graph_control, vis = "pub(crate)")]
impl TaskTriggerHandler {
    #[tool(
        name = "graph_control",
        description = "Run, pause, continue, reset, preflight, and schedule graphs. Pass `action` plus the parameters listed for it. \
        Actions (required params; optional params): \
        `run` (required: graph_id; optional: queue_id, workdir, idea, sandbox, start_node_id) — launch a graph run. The run's workdir is the `workdir` override when given, else the graph's stored workdir; it is persisted with the run and every continuation of that run keeps using it. \
        `pause` (required: graph_id; optional: interrupt, reason) — pause a running graph. With `interrupt` it cancels the run in flight; the graph stays resumable with `continue`. `reason` (at most 500 characters) is recorded in the activity log and the interrupted run's summary. \
        `continue` (required: graph_id, mode; optional: node_id, spec_id, workdir) — continue a paused/failed graph (mode: retry_current_node, skip_next_spec, or run_from_node). Without `workdir` the continued run keeps the workdir it was launched with; an explicit `workdir` replaces it. \
        `approve` (required: graph_id; optional: comment) — approve a graph parked in `awaiting_approval`: settles the pending approval run Pass and resumes along the pass/always edge. \
        `reject` (required: graph_id; optional: comment) — reject a graph parked in `awaiting_approval`: settles the pending approval run Fail and resumes along the fail/always edge (or fails the spec when none matches). \
        `reset` (required: graph_id; optional: specs, clear_notes) — reset a completed/failed graph back to pending. \
        `preflight` (required: graph_id; optional: timeout_seconds, reviewer) — probe a graph's platforms and audit its design. \
        `schedule_continue` (required: graph_id; optional: at, mode) — schedule a one-shot deferred continue for a paused graph (mode: retry_current_node or skip_next_spec, default retry_current_node), or cancel a pending one. \
        `schedule_autorun` (required: graph_id; optional: at, quota_reset_message) — schedule a one-shot resume for a graph, or cancel a pending one. \
        `schedule_run` (required: graph_id, at; optional: idea, queue_id, workdir, on_miss) — schedule a one-shot run at an RFC 3339 timestamp with on_miss policy (`skip` or `run`, default `skip`). \
        `list_scheduled_runs` (required: none; optional: graph_id, status) — list one-shot scheduled runs ordered by fire_at. \
        `cancel_scheduled_run` (required: id; optional: none) — cancel a pending or missed scheduled run. \
        `run_scheduled_run` (required: id; optional: none) — manually launch a missed or pending scheduled run now. \
        `enqueue_idea` (required: graph_id, idea; optional: title, auto_start) — queue a plain-text idea for a spec-less graph; with `auto_start` (default true) an idle graph starts draining in the background while a busy one stays queued for its live dispatch. \
        `skip_idea` (required: graph_id, idea_id) — mark a pending idea skipped. \
        `remove_idea` (required: graph_id, idea_id) — delete a non-running idea row. \
        `cancel_idea` (required: graph_id, idea_id; optional: reason) — interrupt a running idea's run and mark it skipped with the reason; the queue moves on to the next pending idea. \
        `edit_idea` (required: graph_id, idea_id; optional: idea, title) — edit a pending idea's text and/or title before it starts."
    )]
    pub(crate) async fn graph_control(
        &self,
        Parameters(params): Parameters<GraphControlObject>,
        OptionalExtension(parts): OptionalExtension<Parts>,
    ) -> Result<CallToolResult, McpError> {
        let mut params = params.into_value();
        GraphControlObject::coerce(&mut params);
        let action = GRAPH_CONTROL.validate(&params)?;
        if let Some(refusal) = node_action_refusal(parts.as_ref(), action) {
            return Ok(refusal);
        }
        let spec = GRAPH_CONTROL.action(action).expect("validated action");
        match action {
            "run" => self.graph_run_impl(action_params(&params, spec)?).await,
            "pause" => self.graph_pause_impl(action_params(&params, spec)?).await,
            "continue" => {
                self.graph_continue_impl(action_params(&params, spec)?)
                    .await
            }
            "approve" => self.graph_approve_impl(action_params(&params, spec)?).await,
            "reject" => self.graph_reject_impl(action_params(&params, spec)?).await,
            "reset" => self.graph_reset_impl(action_params(&params, spec)?).await,
            "preflight" => {
                self.graph_preflight_impl(action_params(&params, spec)?)
                    .await
            }
            "schedule_continue" => {
                self.graph_schedule_continue_impl(action_params(&params, spec)?)
                    .await
            }
            "schedule_autorun" => {
                self.graph_schedule_autorun_impl(action_params(&params, spec)?)
                    .await
            }
            "schedule_run" => {
                self.graph_schedule_run_impl(action_params(&params, spec)?)
                    .await
            }
            "list_scheduled_runs" => {
                self.graph_list_scheduled_runs_impl(action_params(&params, spec)?)
                    .await
            }
            "cancel_scheduled_run" => {
                self.graph_cancel_scheduled_run_impl(action_params(&params, spec)?)
                    .await
            }
            "run_scheduled_run" => {
                self.graph_run_scheduled_run_impl(action_params(&params, spec)?)
                    .await
            }
            "enqueue_idea" => {
                self.graph_enqueue_idea_impl(action_params(&params, spec)?)
                    .await
            }
            "skip_idea" => {
                self.graph_skip_idea_impl(action_params(&params, spec)?)
                    .await
            }
            "remove_idea" => {
                self.graph_remove_idea_impl(action_params(&params, spec)?)
                    .await
            }
            "cancel_idea" => {
                self.graph_cancel_idea_impl(action_params(&params, spec)?)
                    .await
            }
            "edit_idea" => {
                self.graph_edit_idea_impl(action_params(&params, spec)?)
                    .await
            }
            _ => unreachable!("validated action"),
        }
    }
}

/// Graph nodes reach `graph_control` only for the idea-queue hand-off that
/// `graph_enqueue_idea` used to offer: a call from a node run is refused for
/// every other action, so a node cannot pause, approve, reset or re-run
/// graphs through this tool.
///
/// A request counts as a node request when ANY one of the three identity
/// headers arrives, or when the graph identity resolves from the environment
/// (the stdio path, which carries no headers).
fn node_action_refusal(parts: Option<&Parts>, action: &str) -> Option<CallToolResult> {
    if action == "enqueue_idea" || !is_node_request(parts) {
        return None;
    }
    Some(error_result(&format!(
        "graph nodes may only use graph_control `enqueue_idea`; `{action}` is refused from inside a graph node run"
    )))
}

pub(crate) fn is_node_request(parts: Option<&Parts>) -> bool {
    let any_header = parts.is_some_and(|parts| {
        [
            CANOPY_GRAPH_ID_HEADER,
            CANOPY_NODE_ID_HEADER,
            CANOPY_NODE_RUN_ID_HEADER,
        ]
        .iter()
        .any(|name| header_str(parts, name).is_some())
    });
    any_header || graph_identity(parts).is_some()
}
