//! The six graph resource tools: one `#[tool]` method per resource, each
//! dispatching on `action` through the shared [`ToolSpec`] contract in
//! [`crate::daemon::actions`]. Every action validates first (one refusal
//! listing the whole action table), then deserializes the same JSON — minus
//! the dispatch key — into the existing per-operation params struct and
//! calls the renamed `<tool>_<action>` `_impl` method. No behaviour lives
//! here; the logic is the old tools' own.

use crate::daemon::actions::{action_params, resource_action_object, ActionSpec, ToolSpec};
use crate::daemon::handler::{OptionalExtension, TaskTriggerHandler};
use crate::daemon::params::*;
use crate::daemon::params_extract::Parameters;
use axum::http::request::Parts;
use rmcp::model::CallToolResult;
use rmcp::tool;
use rmcp::tool_router;
use rmcp::ErrorData as McpError;

// ── Action tables ────────────────────────────────────────────────────

pub(crate) static GRAPH: ToolSpec = ToolSpec {
    name: "graph",
    actions: &[
        ActionSpec {
            name: "list",
            required: &[],
            optional: &["workdir", "include_archived"],
        },
        ActionSpec {
            name: "get",
            required: &["graph_id"],
            optional: &["compact", "node_id", "ensemble"],
        },
        ActionSpec {
            name: "export",
            required: &["graph_id"],
            optional: &[],
        },
        ActionSpec {
            name: "validate",
            required: &[],
            optional: &["path", "document"],
        },
        ActionSpec {
            name: "audit",
            required: &[],
            optional: &[],
        },
        ActionSpec {
            name: "events",
            required: &["graph_id"],
            optional: &[
                "since_id",
                "since_ts",
                "spec_id",
                "kinds",
                "limit",
                "include_payload",
            ],
        },
        ActionSpec {
            name: "node_runs",
            required: &["graph_id"],
            optional: &["spec_id", "node_id", "limit", "offset", "compact"],
        },
        ActionSpec {
            name: "node_run",
            required: &["run_id"],
            optional: &[],
        },
        ActionSpec {
            name: "metrics",
            required: &[],
            optional: &["since", "graph_id", "by"],
        },
        ActionSpec {
            name: "ideas",
            required: &["graph_id"],
            optional: &["status"],
        },
    ],
};

pub(crate) static GRAPH_EDIT: ToolSpec = ToolSpec {
    name: "graph_edit",
    actions: &[
        ActionSpec {
            name: "create",
            required: &["name", "workdir"],
            optional: &[
                "description",
                "trigger",
                "trigger_prompt",
                "infra_node_id",
                "allow_dirty_start",
                "require_spec_type",
                "spec_review_mode",
                "enabled",
                "enable_at",
                "expires_at",
            ],
        },
        ActionSpec {
            name: "update",
            required: &["graph_id"],
            optional: &[
                "name",
                "description",
                "workdir",
                "trigger",
                "trigger_prompt",
                "on_completed",
                "hooks",
                "infra_node_id",
                "allow_dirty_start",
                "require_spec_type",
                "spec_review_mode",
                "enabled",
                "enable_at",
                "expires_at",
            ],
        },
        ActionSpec {
            name: "archive",
            required: &["graph_id"],
            optional: &[],
        },
        ActionSpec {
            name: "restore",
            required: &["graph_id"],
            optional: &[],
        },
        ActionSpec {
            name: "import",
            required: &["document", "workdir"],
            optional: &["name"],
        },
        ActionSpec {
            name: "install",
            required: &["ref", "workdir"],
            optional: &["name", "as", "replace", "overwrite_presets", "accept"],
        },
        ActionSpec {
            name: "attach_spec",
            required: &["graph_id", "name", "position", "parallelizable"],
            optional: &["description", "spec_type", "spec_scope"],
        },
        ActionSpec {
            name: "detach_spec",
            required: &["graph_id", "spec_id"],
            optional: &[],
        },
        ActionSpec {
            name: "update_spec",
            required: &["spec_id"],
            optional: &[
                "name",
                "description",
                "position",
                "parallelizable",
                "spec_type",
                "spec_scope",
            ],
        },
    ],
};

pub(crate) static GRAPH_NODE: ToolSpec = ToolSpec {
    name: "graph_node",
    actions: &[
        ActionSpec {
            name: "add",
            required: &["name"],
            optional: &[
                "spec_id",
                "graph_id",
                "kind",
                "config",
                "node",
                "config_overrides",
            ],
        },
        ActionSpec {
            name: "update",
            required: &["node_id"],
            optional: &["name", "kind", "config", "config_replace", "position"],
        },
        ActionSpec {
            name: "delete",
            required: &["node_id"],
            optional: &[],
        },
        ActionSpec {
            name: "copy",
            required: &["source_node_id"],
            optional: &[
                "spec_id",
                "graph_id",
                "name",
                "config_overrides",
                "entry_from_node",
                "entry_condition",
                "on_pass_to",
                "on_fail_to",
            ],
        },
    ],
};

pub(crate) static GRAPH_EDGE: ToolSpec = ToolSpec {
    name: "graph_edge",
    actions: &[
        ActionSpec {
            name: "add",
            required: &["from_node", "to_node", "condition"],
            optional: &["spec_id", "graph_id", "route"],
        },
        ActionSpec {
            name: "update",
            required: &["edge_id", "condition"],
            optional: &["route", "to_node"],
        },
        ActionSpec {
            name: "delete",
            required: &["edge_id"],
            optional: &[],
        },
    ],
};

pub(crate) static GRAPH_ENSEMBLE: ToolSpec = ToolSpec {
    name: "graph_ensemble",
    actions: &[
        ActionSpec {
            name: "add",
            required: &["name", "from_node", "condition", "on_pass_to"],
            optional: &[
                "spec_id",
                "graph_id",
                "kind",
                "prompt_template",
                "members",
                "node",
                "min_pass",
                "straggler_timeout_minutes",
                "quorum_grace_minutes",
                "timeout_minutes",
                "infra_retry_limit",
                "infra_crash_max_seconds",
                "infra_backoff_seconds",
                "on_fail_to",
                "commit_rights",
                "read_only",
                "crew",
                "mutex",
                "route",
            ],
        },
        ActionSpec {
            name: "update",
            required: &["ensemble_id"],
            optional: &[
                "kind",
                "prompt_template",
                "members",
                "crew",
                "min_pass",
                "straggler_timeout_minutes",
                "quorum_grace_minutes",
                "timeout_minutes",
                "infra_retry_limit",
                "infra_crash_max_seconds",
                "infra_backoff_seconds",
                "on_pass_to",
                "on_fail_to",
                "from_node",
                "condition",
                "route",
                "add_entry_from",
                "add_entry_condition",
                "add_entry_route",
                "remove_entry_from",
                "commit_rights",
                "read_only",
                "mutex",
            ],
        },
        ActionSpec {
            name: "delete",
            required: &["ensemble_id"],
            optional: &[],
        },
        ActionSpec {
            name: "copy",
            required: &["source_ensemble_id"],
            optional: &[
                "spec_id",
                "graph_id",
                "name",
                "prompt_template",
                "members",
                "min_pass",
                "timeout_minutes",
                "straggler_timeout_minutes",
                "quorum_grace_minutes",
                "from_node",
                "condition",
                "on_pass_to",
                "on_fail_to",
            ],
        },
    ],
};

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
            optional: &["interrupt"],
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
    ],
};

// ── Typed input schemas, one newtype per tool (FR1) ─────────────────

resource_action_object!(
    GraphObject,
    GRAPH,
    [
        ("list", GraphListParams),
        ("get", GraphGetParams),
        ("export", GraphExportParams),
        ("validate", GraphValidateParams),
        ("events", GraphEventsParams),
        ("node_runs", GraphNodeRunsListParams),
        ("node_run", GraphNodeRunGetParams),
        ("metrics", GraphMetricsParams),
        ("ideas", GraphIdeasListParams),
    ]
);

resource_action_object!(
    GraphEditObject,
    GRAPH_EDIT,
    [
        ("create", GraphCreateParams),
        ("update", GraphUpdateParams),
        ("archive", GraphArchiveParams),
        ("restore", GraphRestoreParams),
        ("import", GraphImportParams),
        ("install", GraphInstallParams),
        ("attach_spec", GraphAddSpecParams),
        ("detach_spec", GraphRemoveSpecParams),
        ("update_spec", GraphUpdateSpecParams),
    ]
);

resource_action_object!(
    GraphNodeObject,
    GRAPH_NODE,
    [
        ("add", GraphAddNodeParams),
        ("update", GraphUpdateNodeParams),
        ("delete", GraphDeleteNodeParams),
        ("copy", GraphCopyNodeParams),
    ]
);

resource_action_object!(
    GraphEdgeObject,
    GRAPH_EDGE,
    [
        ("add", GraphAddEdgeParams),
        ("update", GraphUpdateEdgeParams),
        ("delete", GraphDeleteEdgeParams),
    ]
);

resource_action_object!(
    GraphEnsembleObject,
    GRAPH_ENSEMBLE,
    [
        ("add", GraphAddEnsembleParams),
        ("update", GraphUpdateEnsembleParams),
        ("delete", GraphDeleteEnsembleParams),
        ("copy", GraphCopyEnsembleParams),
    ]
);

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
    ]
);

// ── The six resource tools ───────────────────────────────────────────

/// Test seam: the `graph` tool's action table (so callers can assert the
/// wire contract of e.g. the `validate` action without an MCP round trip).
#[cfg(test)]
pub(crate) fn graph_action(name: &str) -> Option<&'static crate::daemon::actions::ActionSpec> {
    GRAPH.action(name)
}

/// Test seam: the `graph_edit` tool's action table.
#[cfg(test)]
pub(crate) fn graph_edit_action(name: &str) -> Option<&'static crate::daemon::actions::ActionSpec> {
    GRAPH_EDIT.action(name)
}

#[tool_router(router = tool_router_graph_tools, vis = "pub(crate)")]
impl TaskTriggerHandler {
    #[tool(
        name = "graph",
        description = "Read graphs, specs, node runs, events, and metrics. Pass `action` plus the parameters listed for it. \
        Actions (required params; optional params): \
        `list` (required: none; optional: workdir, include_archived) — list graphs, optionally filtered by workdir. \
        `get` (required: graph_id; optional: compact, node_id, ensemble) — return a graph with its ordered specs, nodes, and edges; `compact` returns a summary, `node_id` or `ensemble` returns the full record of one node or ensemble. \
        `export` (required: graph_id; optional: none) — export the graph as a portable document. \
        `validate` (required: none; optional: path, document) — validate a graph or node JSON document. \
        `audit` (required: none; optional: none) — audit every node config for known misconfigurations, commit-rights, infra overrides, and `unbound_to_crew`/`unbound_to_crew_total` (agent nodes, ensembles, and hooks not bound to a crew). \
        `events` (required: graph_id; optional: since_id, since_ts, spec_id, kinds, limit, include_payload) — read the graph's durable event log. \
        `node_runs` (required: graph_id; optional: spec_id, node_id, limit, offset, compact) — list the graph's node runs. \
        `node_run` (required: run_id; optional: none) — read one node run in full. \
        `metrics` (required: none; optional: since, graph_id, by) — aggregate run counts, pass rate, and durations by graph, node, or model. \
        `ideas` (required: graph_id; optional: status) — list a spec-less graph's queued ideas in FIFO order, optionally filtered by status. \
        Hooks are not retroactive — a hook registered after its event has already happened does not fire."
    )]
    pub(crate) async fn graph(
        &self,
        Parameters(params): Parameters<GraphObject>,
    ) -> Result<CallToolResult, McpError> {
        let mut params = params.into_value();
        GraphObject::coerce(&mut params);
        let action = GRAPH.validate(&params)?;
        let spec = GRAPH.action(action).expect("validated action");
        match action {
            "list" => self.graph_list_impl(action_params(&params, spec)?).await,
            "get" => self.graph_get_impl(action_params(&params, spec)?).await,
            "export" => self.graph_export_impl(action_params(&params, spec)?).await,
            "validate" => {
                self.graph_validate_impl(action_params(&params, spec)?)
                    .await
            }
            "audit" => self.graph_audit_node_configs_impl().await,
            "events" => self.graph_events_impl(action_params(&params, spec)?).await,
            "node_runs" => {
                self.graph_node_runs_list_impl(action_params(&params, spec)?)
                    .await
            }
            "node_run" => {
                self.graph_node_run_get_impl(action_params(&params, spec)?)
                    .await
            }
            "metrics" => self.graph_metrics_impl(action_params(&params, spec)?).await,
            "ideas" => self.graph_ideas_impl(action_params(&params, spec)?).await,
            _ => unreachable!("validated action"),
        }
    }

    #[tool(
        name = "graph_edit",
        description = "Create, change, and archive graphs and their specs. Pass `action` plus the parameters listed for it. \
        Actions (required params; optional params): \
        `create` (required: name, workdir; optional: description, trigger, trigger_prompt, infra_node_id, allow_dirty_start, require_spec_type) — create a graph container. \
        `update` (required: graph_id; optional: name, description, workdir, trigger, trigger_prompt, on_completed, hooks, infra_node_id, allow_dirty_start, require_spec_type) — update graph metadata and hooks. \
        `archive` (required: graph_id; optional: none) — archive a graph out of the main list (restorable). \
        `restore` (required: graph_id; optional: none) — restore an archived graph to the main list. \
        `import` (required: document, workdir; optional: name) — import an exported graph document. \
        `install` (required: ref, workdir; optional: name, as, replace, overwrite_presets, accept) — install a graph from the catalogue. A bundled preset owned by another source is refused: pass `as` (a prefix to rename it under) or `replace: true` to overwrite. \
        `attach_spec` (required: graph_id, name, position, parallelizable; optional: description, spec_type, spec_scope) — bind a spec to the graph. \
        `detach_spec` (required: graph_id, spec_id; optional: none) — unbind a spec from the graph. \
        `update_spec` (required: spec_id; optional: name, description, position, parallelizable, spec_type, spec_scope) — update a bound spec. \
        Hooks are not retroactive — a hook registered after its event has already happened does not fire."
    )]
    pub(crate) async fn graph_edit(
        &self,
        Parameters(params): Parameters<GraphEditObject>,
        OptionalExtension(parts): OptionalExtension<Parts>,
    ) -> Result<CallToolResult, McpError> {
        let mut params = params.into_value();
        GraphEditObject::coerce(&mut params);
        let action = GRAPH_EDIT.validate(&params)?;
        let spec = GRAPH_EDIT.action(action).expect("validated action");
        match action {
            "create" => self.graph_create_impl(action_params(&params, spec)?).await,
            "update" => self.graph_update_impl(action_params(&params, spec)?).await,
            "archive" => self.graph_archive_impl(action_params(&params, spec)?).await,
            "restore" => self.graph_restore_impl(action_params(&params, spec)?).await,
            "import" => self.graph_import_impl(action_params(&params, spec)?).await,
            "install" => self.graph_install_impl(action_params(&params, spec)?).await,
            "attach_spec" => {
                self.graph_add_spec_impl(action_params(&params, spec)?, parts.as_ref())
                    .await
            }
            "detach_spec" => {
                self.graph_remove_spec_impl(action_params(&params, spec)?)
                    .await
            }
            "update_spec" => {
                self.graph_update_spec_impl(action_params(&params, spec)?, parts.as_ref())
                    .await
            }
            _ => unreachable!("validated action"),
        }
    }

    #[tool(
        name = "graph_node",
        description = "Author nodes in a spec's or a graph's top-level graph. Pass `action` plus the parameters listed for it. \
        Actions (required params; optional params): \
        `add` (required: name; optional: spec_id, graph_id, kind, config, node, config_overrides) — add a node (kind+config, or node document + config_overrides). \
        `update` (required: node_id; optional: name, kind, config, config_replace, position) — update a node's name, kind, or config. \
        `delete` (required: node_id; optional: none) — delete a node and cascade its edges. \
        `copy` (required: source_node_id; optional: spec_id, graph_id, name, config_overrides, entry_from_node, entry_condition, on_pass_to, on_fail_to) — copy a node's config to a new node. \
        Kinds: agent, check, gate, router, deliver, approval, join (a standalone join is a structured convergence node with policy/min_pass/fail_fast/output config, paired with one Router(subset|all)). \
        Router config takes orthogonal decider (deterministic|stochastic, default from legacy mode) and fanout (one|subset|all, default one) keys. \
        No `graph_node` action completes a node or reports a blocker — graph node sessions keep using graph_complete_node / graph_report_blocker."
    )]
    pub(crate) async fn graph_node(
        &self,
        Parameters(params): Parameters<GraphNodeObject>,
    ) -> Result<CallToolResult, McpError> {
        let mut params = params.into_value();
        GraphNodeObject::coerce(&mut params);
        let action = GRAPH_NODE.validate(&params)?;
        let spec = GRAPH_NODE.action(action).expect("validated action");
        match action {
            "add" => {
                self.graph_add_node_impl(action_params(&params, spec)?)
                    .await
            }
            "update" => {
                self.graph_update_node_impl(action_params(&params, spec)?)
                    .await
            }
            "delete" => {
                self.graph_delete_node_impl(action_params(&params, spec)?)
                    .await
            }
            "copy" => {
                self.graph_copy_node_impl(action_params(&params, spec)?)
                    .await
            }
            _ => unreachable!("validated action"),
        }
    }

    #[tool(
        name = "graph_edge",
        description = "Wire nodes together with pass/fail/always/route edges. Pass `action` plus the parameters listed for it. \
        Actions (required params; optional params): \
        `add` (required: from_node, to_node, condition; optional: spec_id, graph_id, route) — add an edge between two nodes. \
        `update` (required: edge_id, condition; optional: route, to_node) — change an edge's condition, route, or target. \
        `delete` (required: edge_id; optional: none) — delete one edge."
    )]
    pub(crate) async fn graph_edge(
        &self,
        Parameters(params): Parameters<GraphEdgeObject>,
    ) -> Result<CallToolResult, McpError> {
        let mut params = params.into_value();
        GraphEdgeObject::coerce(&mut params);
        let action = GRAPH_EDGE.validate(&params)?;
        let spec = GRAPH_EDGE.action(action).expect("validated action");
        match action {
            "add" => {
                self.graph_add_edge_impl(action_params(&params, spec)?)
                    .await
            }
            "update" => {
                self.graph_update_edge_impl(action_params(&params, spec)?)
                    .await
            }
            "delete" => {
                self.graph_delete_edge_impl(action_params(&params, spec)?)
                    .await
            }
            _ => unreachable!("validated action"),
        }
    }

    #[tool(
        name = "graph_ensemble",
        description = "Author multi-member ensembles (parallel, cascade, round_robin, random). Pass `action` plus the parameters listed for it. \
        Actions (required params; optional params): \
        `add` (required: name, from_node, condition, on_pass_to; optional: spec_id, graph_id, kind, prompt_template, members, node, min_pass, straggler_timeout_minutes, quorum_grace_minutes, timeout_minutes, infra_retry_limit, infra_crash_max_seconds, infra_backoff_seconds, on_fail_to, commit_rights, read_only, crew, mutex, route) — add an ensemble wired from a node. \
        `update` (required: ensemble_id; optional: kind, prompt_template, members, crew, min_pass, straggler_timeout_minutes, quorum_grace_minutes, timeout_minutes, infra_retry_limit, infra_crash_max_seconds, infra_backoff_seconds, on_pass_to, on_fail_to, from_node, condition, route, add_entry_from, add_entry_condition, add_entry_route, remove_entry_from, commit_rights, read_only, mutex) — update an ensemble's config and wiring. \
        `delete` (required: ensemble_id; optional: none) — delete an ensemble as one unit. \
        `copy` (required: source_ensemble_id; optional: spec_id, graph_id, name, prompt_template, members, min_pass, timeout_minutes, straggler_timeout_minutes, quorum_grace_minutes, from_node, condition, on_pass_to, on_fail_to) — copy an ensemble's config to a new ensemble."
    )]
    pub(crate) async fn graph_ensemble(
        &self,
        Parameters(params): Parameters<GraphEnsembleObject>,
    ) -> Result<CallToolResult, McpError> {
        let mut params = params.into_value();
        GraphEnsembleObject::coerce(&mut params);
        let action = GRAPH_ENSEMBLE.validate(&params)?;
        let spec = GRAPH_ENSEMBLE.action(action).expect("validated action");
        match action {
            "add" => {
                self.graph_add_ensemble_impl(action_params(&params, spec)?)
                    .await
            }
            "update" => {
                self.graph_update_ensemble_impl(action_params(&params, spec)?)
                    .await
            }
            "delete" => {
                self.graph_delete_ensemble_impl(action_params(&params, spec)?)
                    .await
            }
            "copy" => {
                self.graph_copy_ensemble_impl(action_params(&params, spec)?)
                    .await
            }
            _ => unreachable!("validated action"),
        }
    }

    #[tool(
        name = "graph_control",
        description = "Run, pause, continue, reset, preflight, and schedule graphs. Pass `action` plus the parameters listed for it. \
        Actions (required params; optional params): \
        `run` (required: graph_id; optional: queue_id, workdir, idea, sandbox, start_node_id) — launch a graph run. The run's workdir is the `workdir` override when given, else the graph's stored workdir; it is persisted with the run and every continuation of that run keeps using it. \
        `pause` (required: graph_id; optional: interrupt) — pause a running graph. \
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
        `remove_idea` (required: graph_id, idea_id) — delete a non-running idea row."
    )]
    pub(crate) async fn graph_control(
        &self,
        Parameters(params): Parameters<GraphControlObject>,
    ) -> Result<CallToolResult, McpError> {
        let mut params = params.into_value();
        GraphControlObject::coerce(&mut params);
        let action = GRAPH_CONTROL.validate(&params)?;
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
            _ => unreachable!("validated action"),
        }
    }
}
