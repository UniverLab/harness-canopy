//! MCP handler tools split out of `daemon::handler` (graph read/display tools and JSON builders).
//! Moved verbatim; tool names, schemas, and behaviour unchanged.

use crate::daemon::handler::TaskTriggerHandler;
use crate::daemon::handler_formatting::internal_error;
use crate::daemon::handler_read_pause::{set_pause_pending_json, visible_graph_status};
use crate::daemon::handler_run_exec::{graph_run_blocker, graph_run_json};
use crate::daemon::handler_specs_helpers::build_spec_run_info;
use crate::daemon::handler_validate::{parse_router_routes, resolve_prefix_or_error};
use crate::daemon::helpers::error_result;
use crate::daemon::params::*;
use crate::db::Database;
use crate::domain::graphs::{
    Graph, GraphDetails, GraphEdge, GraphNode, GraphNodeKind, GraphRunStatus, GraphSpecStatus,
    GraphStatus,
};
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::tool_router;
use rmcp::ErrorData as McpError;
use std::collections::HashSet;

#[tool_router(router = tool_router_read, vis = "pub(crate)", allow_empty)]
impl TaskTriggerHandler {
    pub(crate) async fn graph_get_impl(
        &self,
        params: GraphGetParams,
    ) -> Result<CallToolResult, McpError> {
        let compact = params.compact == Some(true);
        let node_id = params
            .node_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let ensemble = params
            .ensemble
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if compact && (node_id.is_some() || ensemble.is_some()) {
            return Ok(error_result(
                "compact cannot be combined with node_id or ensemble",
            ));
        }
        if node_id.is_some() && ensemble.is_some() {
            return Ok(error_result("pass node_id or ensemble, not both"));
        }

        let graph_id = match resolve_prefix_or_error(
            &self.db,
            params.graph_id.trim(),
            Database::resolve_graph_id_by_prefix,
            "graph",
        ) {
            Ok(id) => id,
            Err(e) => return Ok(e),
        };
        let lp = match self.db.get_graph_details(&graph_id) {
            Ok(Some(w)) => w,
            Ok(None) => return Ok(error_result(&format!("Graph '{}' not found.", graph_id))),
            Err(e) => return Err(internal_error(e.to_string())),
        };

        let full = graph_details_json(&self.db, &lp).map_err(internal_error)?;
        let out = if node_id.is_some() || ensemble.is_some() {
            match crate::daemon::graph_compact::select_graph_item(&full, node_id, ensemble) {
                Ok(value) => value,
                Err(msg) => return Ok(error_result(&msg)),
            }
        } else if compact {
            crate::daemon::graph_compact::compact_graph_json(&full)
        } else {
            full
        };

        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string_pretty(&out).unwrap_or_default(),
        )]))
    }

    pub(crate) async fn graph_list_impl(
        &self,
        params: GraphListParams,
    ) -> Result<CallToolResult, McpError> {
        let graphs = self
            .db
            .list_graphs(
                params.workdir.as_deref(),
                params.include_archived.unwrap_or(false),
            )
            .map_err(internal_error)?;

        let out = build_graph_list_json(&self.db, &graphs)?;

        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string_pretty(&out).unwrap_or_default(),
        )]))
    }
}

pub(crate) fn build_graph_summary_json(
    db: &Database,
    lp: &Graph,
) -> Result<serde_json::Value, McpError> {
    build_graph_summary_json_with_last_run(
        db,
        lp,
        graph_last_run_for(lp, db).map_err(internal_error)?,
    )
}

fn graph_last_run_for(
    lp: &Graph,
    db: &Database,
) -> anyhow::Result<Option<(chrono::DateTime<chrono::Utc>, bool)>> {
    Ok(db
        .list_graph_last_run_info()?
        .into_iter()
        .find_map(|(id, at, ok)| if id == lp.id { Some((at, ok)) } else { None }))
}

fn set_graph_lifecycle_json(
    out: &mut serde_json::Value,
    lp: &Graph,
    last_run: Option<(chrono::DateTime<chrono::Utc>, bool)>,
) {
    out["enabled"] = serde_json::json!(lp.enabled);
    out["enable_at"] = serde_json::json!(lp.enable_at.map(|t| t.to_rfc3339()));
    out["expires_at"] = serde_json::json!(lp.expires_at.map(|t| t.to_rfc3339()));
    out["log_path"] = serde_json::json!(lp.log_path());
    out["last_run_at"] = serde_json::json!(last_run.as_ref().map(|(at, _)| at.to_rfc3339()));
    out["last_run_ok"] = serde_json::json!(last_run.as_ref().map(|(_, ok)| *ok));
}

/// Surface the per-graph spec-review override: the stored `spec_review_mode`
/// plus `spec_review_effective`, the mode resolved against the current
/// global `spec_review.enabled`.
fn set_spec_review_json(out: &mut serde_json::Value, lp: &Graph) {
    out["spec_review_mode"] = serde_json::json!(lp.spec_review_mode.as_str());
    let dir =
        crate::daemon::helpers::data_dir().unwrap_or_else(|_| crate::domain::prompts::canopy_dir());
    let global = crate::domain::canopy_config::CanopyConfig::load(&dir)
        .spec_review
        .is_active();
    out["spec_review_effective"] = serde_json::json!(lp.spec_review_mode.resolves_enabled(global));
}

fn build_graph_summary_json_with_last_run(
    db: &Database,
    lp: &Graph,
    last_run: Option<(chrono::DateTime<chrono::Utc>, bool)>,
) -> Result<serde_json::Value, McpError> {
    // CB30: one helper decides "what spec is this graph on" — never the
    // raw bound list, whose queue/idea runs read as a nameless placeholder.
    let current_spec = match active_graph_spec_context(db, lp).map_err(internal_error)? {
        ActiveGraphSpec::Bound(spec) | ActiveGraphSpec::QueueMember { spec, .. } => Some(spec),
        ActiveGraphSpec::Idea { .. } | ActiveGraphSpec::None => None,
    }
    .map(|spec| build_spec_run_info(db, &spec))
    .transpose()?;

    // A guard pause stores its blocker on the graph row — that wins over the
    // spec-derived blocker (a node run's `graph_report_blocker` output), so a
    // paused-behind-a-guard graph reports WHY it paused instead of `blocked: false`.
    // `graph_details_json` mirrors this row-first decision.
    let blocker = db
        .graph_blocker(&lp.id)
        .map_err(internal_error)?
        .or_else(|| current_spec.as_ref().and_then(|v| v.blocker.clone()));

    let mut out = serde_json::json!({
        "id": lp.id,
        "name": lp.name,
        "status": visible_graph_status(lp.status),
        "trigger": graph_trigger_json(lp),
        "trigger_prompt": lp.trigger_prompt,
        "current_spec": current_spec.as_ref().map(|v| &v.name),
        "current_node": current_spec.as_ref().and_then(|v| v.current_node.as_ref()),
        "blocked": blocker.is_some(),
        "blocker": blocker,
        "spec_attempts": current_spec.as_ref().map(|v| v.cross_run_attempts),
        "created_at": lp.created_at.to_rfc3339(),
        "workdir": lp.workdir,
        "archived": lp.archived,
    });
    set_graph_lifecycle_json(&mut out, lp, last_run);
    set_pause_pending_json(db, &mut out, lp).map_err(internal_error)?;
    out["pending_approval"] = pending_approval_json(db, &lp.id).map_err(internal_error)?;
    set_run_workdir_json(db, &mut out, &lp.id, &lp.workdir).map_err(internal_error)?;
    set_spec_review_json(&mut out, lp);
    // CB30: when the graph draws from a queue, say so and name it, so the
    // reader knows where the sequence comes from.
    if let Some(queue_id) = lp.active_run_queue_id.as_deref() {
        if let Some(queue) = db.get_queue(queue_id).map_err(internal_error)? {
            out["queue"] = serde_json::json!({ "id": queue.id, "name": queue.name });
        }
    }
    // A mutex-waiting current run names what it waits for and who holds it.
    if let Some(current) = current_spec.as_ref() {
        if !current.waiting_for.is_empty() {
            out["waiting_for"] = serde_json::json!(current.waiting_for);
        }
    }
    Ok(out)
}

/// `pending_approval` for `graph get`/`graph list`: the parked approval's
/// run/node/spec ids plus rendered prompt, artifacts and request time when
/// the graph is `awaiting_approval`; `null` in every other status.
fn pending_approval_json(db: &Database, graph_id: &str) -> anyhow::Result<serde_json::Value> {
    let pending: Option<crate::db::graphs::PendingApproval> =
        db.pending_approval_for_graph(graph_id)?;
    Ok(match pending {
        Some(pending) => serde_json::json!({
            "run_id": pending.run_id,
            "node_id": pending.node_id,
            "node_name": pending.node_name,
            "spec_id": pending.spec_id,
            "prompt": pending.prompt,
            "artifacts": pending.artifacts,
            "requested_at": pending.requested_at.to_rfc3339(),
        }),
        None => serde_json::Value::Null,
    })
}

/// Set `out["run_workdir"]` to the active run's workdir — but only when it
/// differs from the stored one, so a run without an override reads exactly
/// as before. Shared by `graph get` ([`graph_details_json`]) and `graph
/// list` ([`build_graph_summary_json`]).
fn set_run_workdir_json(
    db: &Database,
    out: &mut serde_json::Value,
    graph_id: &str,
    stored: &str,
) -> anyhow::Result<()> {
    if let Some(run_workdir) = db.graph_active_run_workdir(graph_id)? {
        if run_workdir != stored {
            out["run_workdir"] = serde_json::json!(run_workdir);
        }
    }
    Ok(())
}

/// Serialize a graph's trigger for MCP responses: always a `type` label, plus
/// the cron schedule or watch path/events when applicable.
pub(crate) fn graph_trigger_json(lp: &Graph) -> serde_json::Value {
    let mut out = serde_json::json!({ "type": lp.trigger_type_label() });
    if let Some(schedule) = lp.schedule_expr() {
        out["schedule"] = serde_json::json!(schedule);
        out["timezone"] = serde_json::json!(crate::domain::cron_timezone::cron_timezone_label());
    }
    if let Some(path) = lp.watch_path() {
        out["path"] = serde_json::json!(path);
        if let Some(events) = lp.watch_events() {
            out["events"] =
                serde_json::json!(events.iter().map(|e| e.to_string()).collect::<Vec<_>>());
        }
    }
    out
}

pub(crate) fn build_graph_list_json(
    db: &Database,
    graphs: &[Graph],
) -> Result<Vec<serde_json::Value>, McpError> {
    let last_runs: std::collections::HashMap<String, (chrono::DateTime<chrono::Utc>, bool)> = db
        .list_graph_last_run_info()
        .map_err(internal_error)?
        .into_iter()
        .map(|(id, at, ok)| (id, (at, ok)))
        .collect();
    graphs
        .iter()
        .map(|lp| build_graph_summary_json_with_last_run(db, lp, last_runs.get(&lp.id).copied()))
        .collect()
}

#[path = "handler_read_context.rs"]
mod context;
pub(crate) use context::{active_graph_spec_context, ActiveGraphSpec};

/// CB52 FR4: one `orphan_join_warnings` entry for a join node with no
/// ensemble row. Shared by `graph` (advisory, always reported) and
/// `graph_control` (refusal — a graph in this state would die with
/// "ambiguous outgoing edges", so no probe quota is spent on it).
pub(crate) fn orphan_join_warning_text(node: &GraphNode) -> String {
    format!(
        "join node '{}' ({}) belongs to no ensemble — it was orphaned when an ensemble that owned or referenced its entry/exit was deleted. Delete this orphan node with graph_node delete or wire it into a repaired graph; do not re-create an ensemble around it automatically. (canopy doctor also lists orphaned joins per graph.)",
        node.name, node.id
    )
}

pub(crate) fn orphan_join_warning_json(node: &GraphNode) -> serde_json::Value {
    serde_json::json!({
        "node_id": node.id,
        "name": node.name,
        "kind": "join",
        "spec_id": node.spec_id,
        "graph_id": node.graph_id,
        "warning": orphan_join_warning_text(node),
    })
}

/// A graph reported as `running` must have a node run in progress or a
/// scheduled resume; otherwise the caller surfaces this warning.
fn running_graph_consistency_warning(db: &Database, graph: &Graph) -> Option<&'static str> {
    if graph.status != GraphStatus::Running {
        return None;
    }
    let has_running_run = !db
        .list_running_graph_runs(&graph.id)
        .unwrap_or_default()
        .is_empty();
    let scheduled_resume = graph.autorun_at.is_some() || graph.auto_continue_at.is_some();
    (!has_running_run && !scheduled_resume)
        .then_some("graph is running but has no node run in progress and no scheduled resume")
}

/// CB52 FR4: join nodes that belong to no ensemble — the state left behind
/// when an ensemble row was deleted (pre-fix: silently, via `ON DELETE
/// CASCADE` from a referenced node) while its member/join nodes survived.
/// Never an error here: the graph must stay inspectable so the operator can
/// repair it. Never auto-repaired (C1).
fn orphan_join_warnings_json(
    db: &Database,
    lp: &GraphDetails,
) -> anyhow::Result<Vec<serde_json::Value>> {
    let mut warnings = Vec::new();
    for node in db.list_orphan_join_nodes_for_graph(&lp.lp.id)? {
        warnings.push(orphan_join_warning_json(&node));
    }
    for spec in &lp.specs {
        for node in db.list_orphan_join_nodes_for_spec(&spec.spec.id)? {
            warnings.push(orphan_join_warning_json(&node));
        }
    }
    Ok(warnings)
}

/// The current spec's run-reported blocker (`graph_report_blocker`), if any —
/// the fallback behind the graph row's guard-pause text on both read
/// surfaces (`build_graph_summary_json` inlines the same decision over the
/// `SpecRunInfo` it already computed).
fn current_spec_blocker(db: &Database, ctx: &ActiveGraphSpec) -> anyhow::Result<Option<String>> {
    match ctx {
        ActiveGraphSpec::Bound(spec) | ActiveGraphSpec::QueueMember { spec, .. } => {
            Ok(build_spec_run_info(db, spec)
                .map_err(|error| anyhow::anyhow!("spec run info failed: {error}"))?
                .blocker)
        }
        ActiveGraphSpec::Idea { .. } | ActiveGraphSpec::None => Ok(None),
    }
}

pub(crate) fn graph_details_json(
    db: &Database,
    lp: &GraphDetails,
) -> anyhow::Result<serde_json::Value> {
    let mut specs = lp
        .specs
        .iter()
        .filter(|spec| !spec.spec.name.trim().is_empty())
        .map(|spec| graph_spec_details_json(db, spec, lp.lp.status))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let ctx = active_graph_spec_context(db, &lp.lp)?;
    include_active_queue_spec(db, &mut specs, &ctx, lp.lp.status)?;
    let ensemble_details = db.list_ensembles_for_graph(&lp.lp.id)?;
    let ensemble_join_ids: HashSet<String> = ensemble_details
        .iter()
        .map(|details| details.ensemble.join_node_id.clone())
        .collect();
    let ensembles = ensemble_details
        .iter()
        .map(|details| ensemble_details_json(details, &lp.graph_edges))
        .collect::<Vec<_>>();
    let orphan_join_warnings = orphan_join_warnings_json(db, lp)?;
    let blocker = db
        .graph_blocker(&lp.lp.id)?
        .or(current_spec_blocker(db, &ctx)?);
    let mut out = serde_json::json!({
        "id": lp.lp.id,
        "name": lp.lp.name,
        "description": lp.lp.description,
        "workdir": lp.lp.workdir,
        "status": visible_graph_status(lp.lp.status),
        "blocked": blocker.is_some(),
        "blocker": blocker,
        "trigger": graph_trigger_json(&lp.lp),
        "trigger_prompt": lp.lp.trigger_prompt,
        "created_at": lp.lp.created_at.to_rfc3339(),
        "started_at": lp.lp.started_at.map(|value| value.to_rfc3339()),
        "completed_at": lp.lp.completed_at.map(|value| value.to_rfc3339()),
        "autorun_at": lp.lp.autorun_at.map(|value| value.to_rfc3339()),
        "archived": lp.lp.archived,
        "require_spec_type": lp.lp.require_spec_type,
        "graph": {
            "nodes": lp.graph_nodes.iter().map(|node| graph_node_json(node, &lp.graph_edges, &ensemble_join_ids)).collect::<Vec<_>>(),
            "edges": lp.graph_edges.iter().map(graph_edge_json).collect::<Vec<_>>(),
            "ensembles": ensembles,
        },
        "specs": specs,
        "on_completed": lp.lp.hooks.get(&crate::domain::graphs::GraphHookEvent::OnCompleted)
            .and_then(|hooks| hooks.first())
            .map(graph_completion_hook_json),
        "hooks": lp.lp.hooks.iter().map(|(event, hooks)| {
            serde_json::json!({
                "event": event.as_str(),
                "hooks": hooks.iter().map(graph_completion_hook_json).collect::<Vec<_>>(),
            })
        }).collect::<Vec<_>>(),
        "completion_hook_runs": lp.completion_hook_runs.iter().map(graph_completion_hook_run_json).collect::<Vec<_>>(),
        "orphan_join_warnings": orphan_join_warnings,
    });
    let last_run = db
        .list_graph_last_run_info()?
        .into_iter()
        .find_map(|(id, at, ok)| (id == lp.lp.id).then_some((at, ok)));
    set_graph_lifecycle_json(&mut out, &lp.lp, last_run);
    set_spec_review_json(&mut out, &lp.lp);
    set_pause_pending_json(db, &mut out, &lp.lp)?;
    out["pending_approval"] = pending_approval_json(db, &lp.lp.id)?;
    set_run_workdir_json(db, &mut out, &lp.lp.id, &lp.lp.workdir)?;
    finalize_graph_details_json(db, &mut out, &lp.lp, &ctx)?;
    Ok(out)
}

fn include_active_queue_spec(
    db: &Database,
    specs: &mut Vec<serde_json::Value>,
    ctx: &ActiveGraphSpec,
    graph_status: GraphStatus,
) -> anyhow::Result<()> {
    match ctx {
        ActiveGraphSpec::QueueMember { spec, .. } => {
            if specs
                .iter()
                .any(|s| s.get("id").and_then(|v| v.as_str()) == Some(spec.id.as_str()))
            {
                return Ok(());
            }
            let details = crate::domain::graphs::GraphSpecDetails {
                nodes: db.list_graph_nodes(&spec.id)?,
                edges: db.list_graph_edges(&spec.id)?,
                spec: spec.clone(),
            };
            specs.push(graph_spec_details_json(db, &details, graph_status)?);
        }
        ActiveGraphSpec::Idea { placeholder_id } => debug_assert!(!placeholder_id.is_empty()),
        ActiveGraphSpec::Bound(_) | ActiveGraphSpec::None => {}
    }
    Ok(())
}

fn finalize_graph_details_json(
    db: &Database,
    out: &mut serde_json::Value,
    lp: &Graph,
    ctx: &ActiveGraphSpec,
) -> anyhow::Result<()> {
    match ctx {
        ActiveGraphSpec::QueueMember {
            queue_id,
            queue_name,
            ..
        } => {
            out["queue"] = serde_json::json!({ "id": queue_id, "name": queue_name });
        }
        ActiveGraphSpec::Bound(_) | ActiveGraphSpec::Idea { .. } | ActiveGraphSpec::None => {
            if let Some(queue_id) = lp.active_run_queue_id.as_deref() {
                if let Some(queue) = db.get_queue(queue_id)? {
                    out["queue"] = serde_json::json!({ "id": queue.id, "name": queue.name });
                }
            }
        }
    }
    let consistency_warning = running_graph_consistency_warning(db, lp);
    out["consistency_warning"] = serde_json::json!(consistency_warning);
    out["consistency_warnings"] = serde_json::json!(consistency_warning.iter().collect::<Vec<_>>());
    out["sandbox"] = graph_sandbox_json(db, &lp.id)?;
    if matches!(ctx, ActiveGraphSpec::Idea { .. }) && out.get("queue").is_none() {
        out["mode"] = serde_json::json!("idea");
    }
    Ok(())
}

/// The sandbox holding this graph's newest run's work: `{id, status}` as the
/// row records it, or `null` when the graph never ran sandboxed. Kept out of
/// [`graph_details_json`] so that function stays within the size limit.
fn graph_sandbox_json(db: &Database, graph_id: &str) -> anyhow::Result<serde_json::Value> {
    Ok(match db.latest_sandbox_run_for_owner("graph", graph_id)? {
        Some(row) => serde_json::json!({ "id": row.id, "status": row.status }),
        None => serde_json::Value::Null,
    })
}

/// Serialize an ensemble (F1) as the one unit `graph`/`graph_ensemble`
/// address — members in position order alongside the join's own config, so a
/// client can render/edit it without reconstructing it from the underlying
/// nodes/edges itself. `edges` is the owning graph's full edge list, from
/// which every entry source (not just the primary `entry_from_node`) is
/// derived — an ensemble entered from several places shows all of them.
pub(crate) fn ensemble_details_json(
    details: &crate::domain::graphs::EnsembleDetails,
    edges: &[GraphEdge],
) -> serde_json::Value {
    let ensemble = &details.ensemble;
    let entry_sources = crate::db::ensembles::ensemble_entry_sources(
        &details.members,
        &ensemble.join_node_id,
        edges,
    );
    serde_json::json!({
        "id": ensemble.id,
        "name": ensemble.name,
        "kind": ensemble.kind.as_str(),
        "commit_rights": ensemble.commit_rights,
        "read_only": ensemble.read_only,
        "mutex": ensemble.mutex,
        "prompt_template": ensemble.prompt_template,
        "join_node_id": ensemble.join_node_id,
        "entry_from_node": ensemble.entry_from_node,
        "entry_condition": ensemble.entry_condition.as_str(),
        "entry_sources": entry_sources.iter().map(|(node_id, condition)| serde_json::json!({
            "node_id": node_id,
            "condition": condition.as_str(),
        })).collect::<Vec<_>>(),
        "min_pass": ensemble.min_pass,
        "straggler_timeout_minutes": ensemble.straggler_timeout_minutes,
        "effective_straggler_timeout_minutes": ensemble.effective_straggler_timeout_minutes(),
        "quorum_grace_minutes": ensemble.quorum_grace_minutes,
        "timeout_minutes": ensemble.timeout_minutes,
        "infra_retry_limit": ensemble.infra_retry_limit,
        "infra_crash_max_seconds": ensemble.infra_crash_max_seconds,
        "infra_backoff_seconds": ensemble.infra_backoff_seconds,
        "on_pass_to": ensemble.on_pass_to,
        "on_fail_to": ensemble.on_fail_to,
        "round_robin_index": ensemble.round_robin_index,
        "crew": ensemble.crew_name,
        "crew_version_applied": ensemble.crew_version_applied,
        "created_at": ensemble.created_at.to_rfc3339(),
        "members": details.members.iter().map(|member| serde_json::json!({
            "node_id": member.node_id,
            "position": member.position,
            "platform": member.platform,
            "model": member.model,
            "prompt_override": member.prompt_override,
            // Which prompt this member actually renders — "override" (its own
            // prompt_override) or "shared" (the ensemble's prompt_template) —
            // so a client can tell the two apart without diffing member config
            // against the ensemble row itself.
            "prompt_source": if member.prompt_override.is_some() { "override" } else { "shared" },
            "infra_retry_limit_override": member.infra_retry_limit,
            "infra_crash_max_seconds_override": member.infra_crash_max_seconds,
            "infra_backoff_seconds_override": member.infra_backoff_seconds,
        })).collect::<Vec<_>>(),
    })
}

pub(crate) fn graph_completion_hook_json(
    hook: &crate::domain::graphs::GraphCompletionHook,
) -> serde_json::Value {
    serde_json::json!({
        "platform": hook.platform,
        "crew": hook.crew,
        "model": hook.model,
        "effort": hook.effort,
        "prompt": hook.prompt,
        "command": hook.command,
        "target_session_id": hook.target_session_id,
        "target_session_name": hook.target_session_name,
        "timeout_minutes": hook.timeout_minutes,
        "target_graph_id": hook.target_graph_id,
        "queue_id": hook.queue_id,
        "workdir_override": hook.workdir_override,
        "idea": hook.idea,
    })
}

pub(crate) fn graph_completion_hook_run_json(
    run: &crate::domain::graphs::GraphCompletionHookRun,
) -> serde_json::Value {
    serde_json::json!({
        "id": run.id,
        "graph_id": run.graph_id,
        "event": run.event.as_str(),
        "hook_index": run.hook_index,
        "status": run.status.as_str(),
        "output": run.output,
        "summary": run.summary,
        "started_at": run.started_at.to_rfc3339(),
        "completed_at": run.completed_at.map(|value| value.to_rfc3339()),
        "hook_config": run.hook_config,
    })
}

pub(crate) fn graph_spec_details_json(
    db: &Database,
    spec: &crate::domain::graphs::GraphSpecDetails,
    graph_status: GraphStatus,
) -> anyhow::Result<serde_json::Value> {
    let runs = db.list_graph_runs_for_spec(&spec.spec.id)?;
    let current_run = runs
        .iter()
        .rev()
        .find(|run| {
            matches!(
                run.status,
                GraphRunStatus::Running | GraphRunStatus::Waiting
            )
        })
        .or_else(|| runs.last());
    let waiting_for = match current_run {
        Some(run) if run.status == GraphRunStatus::Waiting => {
            db.get_graph_run_waiting_for(&run.id)?
        }
        _ => Vec::new(),
    };
    let blocker = runs.last().and_then(graph_run_blocker);
    let resume_actions = if graph_status == GraphStatus::Paused
        && matches!(
            spec.spec.status,
            GraphSpecStatus::Running | GraphSpecStatus::Interrupted
        ) {
        vec!["retry_current_node", "skip_next_spec"]
    } else {
        Vec::new()
    };
    let runs = runs.iter().map(graph_run_json).collect::<Vec<_>>();
    let spec_ensemble_details = db.list_ensembles_for_spec(&spec.spec.id)?;
    let spec_join_ids: HashSet<String> = spec_ensemble_details
        .iter()
        .map(|details| details.ensemble.join_node_id.clone())
        .collect();
    let ensembles = spec_ensemble_details
        .iter()
        .map(|details| ensemble_details_json(details, &spec.edges))
        .collect::<Vec<_>>();

    let mut out = serde_json::json!({
        "id": spec.spec.id,
        "graph_id": spec.spec.graph_id,
        "name": spec.spec.name,
        "type": spec.spec.spec_type,
        "scope": spec.spec.spec_scope,
        "code": spec.spec.spec_code,
        "commit_message": spec.spec.spec_type.map(|t| crate::domain::spec_type::commit_message(
            t,
            spec.spec.spec_scope.as_deref(),
            &spec.spec.name,
        )),
        "description": spec.spec.description,
        "position": spec.spec.position,
        "parallelizable": spec.spec.parallelizable,
        "status": spec.spec.status.as_str(),
        "current_node": current_run.map(|run| run.node_id.clone()),
        "blocked": blocker.is_some(),
        "blocker": blocker,
        "resume_actions": resume_actions,
        // The baseline `{{spec_start_head}}` resolved to for this spec's
        // current attempt (B10) — lets debugging see exactly which HEAD a
        // check node's commit-detection compared against.
        "spec_start_head": spec.spec.spec_start_head,
        // The HEAD this attempt's own `commit_rights: true` node last left
        // behind (C15), if any — `{{spec_committed_head}}` in a check node.
        // `null` means no node this run trusts to commit has moved HEAD yet.
        "spec_committed_head": spec.spec.spec_committed_head,
        "spec_start_dirty": spec.spec.spec_start_dirty,
        "spec_end_dirty": spec.spec.spec_end_dirty,
        "spec_end_dirty_paths": spec.spec.spec_end_dirty_paths,
        "started_at": spec.spec.started_at.map(|value| value.to_rfc3339()),
        "completed_at": spec.spec.completed_at.map(|value| value.to_rfc3339()),
        "nodes": spec.nodes.iter().map(|node| graph_node_json(node, &spec.edges, &spec_join_ids)).collect::<Vec<_>>(),
        "edges": spec.edges.iter().map(graph_edge_json).collect::<Vec<_>>(),
        "ensembles": ensembles,
        "runs": runs,
    });
    crate::daemon::handler_specs_helpers::insert_spec_review_detail_fields(&mut out, &spec.spec);
    if !waiting_for.is_empty() {
        out["waiting_for"] = serde_json::json!(waiting_for);
    }
    Ok(out)
}

/// User-facing kind for `graph get`: standalone structured joins report
/// `"join"` (via `display_str`), while ensemble-owned quorum nodes keep
/// `"quorum"`. Storage (`as_str`), export and execution are unchanged.
pub(crate) fn graph_node_kind_label(
    node: &GraphNode,
    ensemble_join_ids: &HashSet<String>,
) -> &'static str {
    if node.kind == GraphNodeKind::Join && ensemble_join_ids.contains(node.id.as_str()) {
        "quorum"
    } else {
        node.kind.display_str()
    }
}

pub(crate) fn graph_node_json(
    node: &GraphNode,
    edges: &[GraphEdge],
    ensemble_join_ids: &HashSet<String>,
) -> serde_json::Value {
    serde_json::json!({
        "id": node.id,
        "spec_id": node.spec_id,
        "graph_id": node.graph_id,
        "name": node.name,
        "kind": graph_node_kind_label(node, ensemble_join_ids),
        "config": node.config,
        "position": node.position,
        "created_at": node.created_at.to_rfc3339(),
        "routes": router_routes_json(node, edges),
        "prompt_source": agent_prompt_source_json(node),
        "infra_config": infra_config_json(node),
    })
}

/// CM30/FR3: an agent node's effective infra-retry config plus where each
/// field came from — `"node"` (this node's own config key, which for an
/// ensemble member may be a baked-in member/ensemble override — see the
/// ensemble's own `infra_retry_limit`/members[].infra_retry_limit_override
/// fields for which), `"platform"`, or `"default"`. `None` for every other
/// node kind.
pub(crate) fn infra_config_json(node: &GraphNode) -> Option<serde_json::Value> {
    if node.kind != GraphNodeKind::Agent {
        return None;
    }
    let resolved = crate::graph_engine::resolve_node_infra_config(node);
    Some(serde_json::json!({
        "infra_retry_limit": {
            "value": resolved.retry_limit.value,
            "source": resolved.retry_limit.source,
        },
        "infra_crash_max_seconds": {
            "value": resolved.crash_max_seconds.value,
            "source": resolved.crash_max_seconds.source,
        },
        "infra_backoff_seconds": {
            "value": resolved.backoff_seconds.value,
            "source": resolved.backoff_seconds.source,
        },
    }))
}

/// For an agent node, which branch of `resolve_node_prompt_template`'s
/// precedence it will actually run on — `"explicit"`, `"preset"`, or
/// `"default_fallback"` (see `graph_engine::agent_prompt_source`) — so
/// `graph` makes a node quietly running on the bare fallback template
/// (no `prompt_template`, no `prompt_preset`) visible without requiring a
/// run first. `None` for every other node kind, same convention as
/// [`router_routes_json`].
pub(crate) fn agent_prompt_source_json(node: &GraphNode) -> Option<&'static str> {
    if node.kind != GraphNodeKind::Agent {
        return None;
    }
    Some(crate::graph_engine::agent_prompt_source(&node.config))
}

/// For a router node, every declared route alongside the edge (if any) that
/// currently serves it — `graph`'s view into "which edge serves each
/// route". `None` for every other node kind (or if the router's `config`
/// somehow fails to parse — `graph` should never fail outright over a
/// display concern).
pub(crate) fn router_routes_json(
    node: &GraphNode,
    edges: &[GraphEdge],
) -> Option<serde_json::Value> {
    if node.kind != GraphNodeKind::Router {
        return None;
    }
    let (routes, fallback) = parse_router_routes(&node.config).ok()?;
    Some(serde_json::json!(routes
        .iter()
        .map(|route| {
            let serving_edge = edges.iter().find(|edge| {
                edge.from_node == node.id
                    && edge.condition.route_label() == Some(route.label.as_str())
            });
            serde_json::json!({
                "label": route.label,
                "description": route.description,
                "fallback": route.label == fallback,
                "edge_id": serving_edge.map(|edge| edge.id.clone()),
                "to_node": serving_edge.map(|edge| edge.to_node.clone()),
            })
        })
        .collect::<Vec<_>>()))
}

pub(crate) fn graph_edge_json(edge: &GraphEdge) -> serde_json::Value {
    serde_json::json!({
        "id": edge.id,
        "spec_id": edge.spec_id,
        "graph_id": edge.graph_id,
        "from_node": edge.from_node,
        "to_node": edge.to_node,
        "condition": edge.condition.as_str(),
        "route": edge.condition.route_label(),
    })
}
