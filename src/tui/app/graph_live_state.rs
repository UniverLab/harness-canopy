use std::collections::{HashMap, HashSet};

use super::types::App;

use chrono::{DateTime, Utc};

use crate::db::Database;
use crate::domain::graphs::{
    EnsembleKind, GraphEdge, GraphEdgeCondition, GraphNode, GraphNodeKind, GraphRunStatus,
    GraphSpecStatus, GraphStatus,
};
use crate::graph_engine::{extract_chosen_route, resolve_effective_graph};

/// A snapshot of the currently-selected graph's runtime state, assembled
/// fresh on every TUI tick. Renderer-agnostic (no ratatui types).
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(crate) struct GraphLiveState {
    // ── Graph metadata ───────────────────────────────────────────
    pub graph_id: String,
    pub graph_name: String,
    pub graph_status: GraphStatus,
    pub workdir: String,
    /// `"cron"` / `"watch"` / `"manual"`.
    pub trigger_type: String,
    /// Cron expression when trigger_type is `"cron"`.
    pub schedule_expr: Option<String>,
    /// Watched path when trigger_type is `"watch"`.
    pub watch_path: Option<String>,
    /// Scheduled one-shot resume time, if any.
    pub autorun_at: Option<DateTime<Utc>>,

    // ── Spec queue ──────────────────────────────────────────────
    /// Ordered specs: queue members for a queue run, bound specs otherwise.
    pub spec_queue: Vec<SpecQueueEntry>,
    pub done_count: usize,
    pub total_count: usize,
    /// Id of the spec currently executing (Running) or the next pending one.
    pub current_spec_id: Option<String>,

    // ── Effective graph for the current spec ────────────────────
    /// Spec's own graph if it has nodes, else the top-level graph.
    pub effective_nodes: Vec<GraphNode>,
    pub effective_edges: Vec<GraphEdge>,
    /// Every ensemble (F1) whose join lives in `effective_nodes` — lets the
    /// graph view collapse its N member boxes + join into one compact
    /// summary box (name header, `kind · N` line, at most one active
    /// member row), instead of drawing N+1 separate boxes.
    pub ensembles: Vec<EnsembleLiveInfo>,
    /// For every [`GraphNodeKind::Router`] node in `effective_nodes` with a
    /// completed run, the route label it selected — lets the graph view mark
    /// which of a router's N edges a run actually took, not just list them.
    pub router_taken_routes: HashMap<String, String>,

    // ── Pending pause ───────────────────────────────────────────
    /// Node names the pending pause is waiting for — non-empty only while
    /// `graph_status` is `Pausing`.
    pub pause_waiting_for: Vec<String>,

    // ── Pending approval ────────────────────────────────────────
    /// Rendered prompt and artifacts for the pending approval gate when
    /// `graph_status` is `AwaitingApproval`.
    pub pending_approval: Option<crate::db::graphs::PendingApproval>,

    // ── Current node ────────────────────────────────────────────
    /// Id of the node currently executing, or the most recent completed node.
    pub current_node_id: Option<String>,
    /// Latest run status for the current node.
    pub current_node_status: Option<GraphRunStatus>,
    /// When the current node's latest run started.
    pub current_node_started_at: Option<DateTime<Utc>>,
    /// Iteration counter for the current node's latest run.
    pub current_node_iteration: Option<i64>,
    /// Per-node aggregated run summaries for the current spec, keyed by
    /// `node_id`.
    pub node_summaries: HashMap<String, NodeRunSummary>,
    /// Chronological run records for the current spec (oldest first), built in
    /// the same single pass over `spec_runs` as `node_summaries`.
    pub node_runs: Vec<NodeRunRecord>,
}

/// One node run record extracted from `list_graph_runs_for_spec` for the
/// detail card's round history and the bottom event log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NodeRunRecord {
    pub node_id: String,
    pub status: GraphRunStatus,
    pub iteration: i64,
    pub started_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    pub duration_secs: i64,
    pub executed_model: Option<String>,
    pub chosen_route: Option<String>,
    pub error_line: Option<String>,
}

/// Extract the first non-empty line from `error`, `reason`, or `message` in a
/// node run's JSON output.
pub(crate) fn extract_error_first_line(output: &Option<serde_json::Value>) -> Option<String> {
    let val = output.as_ref()?;
    let raw = match val {
        serde_json::Value::Object(map) => ["error", "reason", "message"]
            .into_iter()
            .find_map(|k| map.get(k).and_then(serde_json::Value::as_str)),
        serde_json::Value::String(s) => Some(s.as_str()),
        _ => None,
    }?;
    raw.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(String::from)
}

/// Aggregated run history for one node within the current spec, computed in
/// one pass over `list_graph_runs_for_spec`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct NodeRunSummary {
    pub status: Option<GraphRunStatus>,
    pub rounds: usize,
    pub duration_secs: i64,
    pub started_at: Option<DateTime<Utc>>,
    pub executed_model: Option<String>,
    pub last_seq: usize,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(crate) struct SpecQueueEntry {
    pub spec_id: String,
    pub spec_name: String,
    pub status: GraphSpecStatus,
    /// Why this spec ended up `Failed`/`Skipped`: the admin-recorded reason
    /// (`completed_via_reason`) when present, else `None` — the queue path
    /// never loads run outputs. `None` for every other status.
    pub failure_reason: Option<String>,
    /// SPECCODE: engine-generated quick reference (`FIX-7`).
    pub spec_code: Option<String>,
    /// SPECCODE: Conventional Commits type.
    pub spec_type: Option<crate::domain::spec_type::SpecType>,
    /// SPECCODE: optional scope.
    pub spec_scope: Option<String>,
}

/// One ensemble (F1) collapsed for the graph view: its join node id (so the
/// renderer can fold both the members and the join into a single box) plus
/// live per-member state.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(crate) struct EnsembleLiveInfo {
    pub ensemble_id: String,
    pub name: String,
    pub join_node_id: String,
    pub kind: EnsembleKind,
    pub crew_name: Option<String>,
    /// Members in position order.
    pub members: Vec<EnsembleMemberLiveInfo>,
    /// CM24: the join's straggler/grace config, so the node detail can show
    /// them side by side without another DB lookup.
    pub straggler_timeout_minutes: Option<i64>,
    pub quorum_grace_minutes: Option<i64>,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(crate) struct EnsembleMemberLiveInfo {
    pub node_id: String,
    /// `"display-platform"` or `"display-platform/model"` (display via
    /// `platform_display_name`; the slug when unknown).
    pub label: String,
    pub status: Option<GraphRunStatus>,
}

/// Assemble a [`GraphLiveState`] for the given graph. Returns `None` when
/// `details` is `None` (no graph selected / mid-migration).
pub(crate) fn assemble_graph_live_state(
    db: &Database,
    details: &crate::domain::graphs::GraphDetails,
) -> Option<GraphLiveState> {
    let lp = &details.lp;

    // ── Spec queue ──────────────────────────────────────────────
    let spec_queue = build_spec_queue(db, lp);

    let done_count = spec_queue
        .iter()
        .filter(|e| e.status == GraphSpecStatus::Completed)
        .count();
    let total_count = spec_queue.len();

    // Current spec: first Running, else first Pending/Interrupted (equally
    // runnable — see `Database::queue_next_pending_spec_id`).
    let current_spec_id = spec_queue
        .iter()
        .find(|e| e.status == GraphSpecStatus::Running)
        .or_else(|| {
            spec_queue.iter().find(|e| {
                matches!(
                    e.status,
                    GraphSpecStatus::Pending | GraphSpecStatus::Interrupted
                )
            })
        })
        .map(|e| e.spec_id.clone());

    // ── Effective graph ─────────────────────────────────────────
    let (effective_nodes, effective_edges) =
        resolve_effective_graph(db, details, current_spec_id.as_deref());
    // Product display names for platform slugs, from ~/.canopy/config.toml.
    // Missing home/config/entry degrades to the slug with no warning.
    let display_names: HashMap<String, (Option<String>, Option<String>)> = dirs::home_dir()
        .map(|h| crate::domain::canopy_config::CanopyConfig::load(&h.join(".canopy")))
        .map(|c| {
            c.clis
                .iter()
                .map(|cli| {
                    (
                        cli.name.clone(),
                        (cli.provider.clone(), cli.tool_name.clone()),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let ensembles = resolve_ensembles_live_info(
        db,
        &effective_nodes,
        current_spec_id.as_deref(),
        &display_names,
    );
    let router_taken_routes =
        resolve_router_taken_routes(db, &effective_nodes, current_spec_id.as_deref());
    let spec_runs = current_spec_id
        .as_deref()
        .map(|spec_id| db.list_graph_runs_for_spec(spec_id).unwrap_or_default())
        .unwrap_or_default();
    let (node_summaries, node_runs) = build_node_summaries_and_runs(&spec_runs);

    // ── Current node + output tail ──────────────────────────────
    let (current_node_id, current_node_info) =
        resolve_current_node_from_runs(db, current_spec_id.as_deref(), &spec_runs);

    // ── Pending pause ───────────────────────────────────────────
    let pause_waiting_for = if lp.status == GraphStatus::Pausing {
        db.pause_waiting_node_names(&lp.id).unwrap_or_default()
    } else {
        Vec::new()
    };

    // ── Pending approval ────────────────────────────────────────
    let pending_approval = if lp.status == GraphStatus::AwaitingApproval {
        db.pending_approval_for_graph(&lp.id).ok().flatten()
    } else {
        None
    };

    Some(GraphLiveState {
        graph_id: lp.id.clone(),
        graph_name: lp.name.clone(),
        graph_status: lp.status,
        workdir: lp.workdir.clone(),
        trigger_type: lp.trigger_type_label().to_string(),
        schedule_expr: lp.schedule_expr().map(String::from),
        watch_path: lp.watch_path().map(String::from),
        autorun_at: lp.autorun_at,
        pause_waiting_for,
        pending_approval,
        spec_queue,
        done_count,
        total_count,
        current_spec_id,
        effective_nodes,
        effective_edges,
        ensembles,
        router_taken_routes,
        current_node_id,
        current_node_status: current_node_info.status,
        current_node_started_at: current_node_info.started_at,
        current_node_iteration: current_node_info.iteration,
        node_summaries,
        node_runs,
    })
}

/// The pending-pause label shared by the graph detail header and the sidebar
/// row: `pausing — waiting for A, B`, or bare `pausing` when the waited-for
/// runs are already gone.
pub(crate) fn pausing_label(waiting_for: &[String]) -> String {
    if waiting_for.is_empty() {
        "pausing".to_string()
    } else {
        format!("pausing — waiting for {}", waiting_for.join(", "))
    }
}

/// Resolve every ensemble (F1) whose join node appears in `effective_nodes`,
/// alongside each member's live run status (if a spec is selected).
fn resolve_ensembles_live_info(
    db: &Database,
    effective_nodes: &[GraphNode],
    current_spec_id: Option<&str>,
    display_names: &HashMap<String, (Option<String>, Option<String>)>,
) -> Vec<EnsembleLiveInfo> {
    effective_nodes
        .iter()
        .filter(|node| node.kind == crate::domain::graphs::GraphNodeKind::Join)
        .filter_map(|node| db.get_ensemble_by_join_node(&node.id).ok().flatten())
        .map(|details| {
            let members = details
                .members
                .iter()
                .map(|member| {
                    let (provider, tool_name) = display_names
                        .get(&member.platform)
                        .map(|(p, t)| (p.as_deref(), t.as_deref()))
                        .unwrap_or((None, None));
                    let display = crate::domain::cli_config::platform_display_name(
                        &member.platform,
                        provider,
                        tool_name,
                    );
                    let label = match member.model.as_deref().map(str::trim) {
                        Some(model) if !model.is_empty() => {
                            format!("{display}/{model}")
                        }
                        _ => display,
                    };
                    let status = current_spec_id
                        .map(|spec_id| resolve_node_run_info(db, spec_id, &member.node_id))
                        .and_then(|info| info.status);
                    EnsembleMemberLiveInfo {
                        node_id: member.node_id.clone(),
                        label,
                        status,
                    }
                })
                .collect();
            EnsembleLiveInfo {
                ensemble_id: details.ensemble.id,
                name: details.ensemble.name,
                join_node_id: details.ensemble.join_node_id,
                kind: details.ensemble.kind,
                crew_name: details.ensemble.crew_name.clone(),
                members,
                straggler_timeout_minutes: details.ensemble.straggler_timeout_minutes,
                quorum_grace_minutes: details.ensemble.quorum_grace_minutes,
            }
        })
        .collect()
}

/// For every [`GraphNodeKind::Router`] node in `effective_nodes`, resolve the
/// route its latest run selected (if it has completed one) — the graph view
/// uses this to mark which of a router's several edges was actually taken,
/// per the live view's "shows which route a completed run took" contract.
/// Routers with no run yet, or whose latest run hasn't recorded a route
/// (still running), are simply absent from the map.
fn resolve_router_taken_routes(
    db: &Database,
    effective_nodes: &[GraphNode],
    current_spec_id: Option<&str>,
) -> HashMap<String, String> {
    let Some(spec_id) = current_spec_id else {
        return HashMap::new();
    };
    effective_nodes
        .iter()
        .filter(|node| node.kind == GraphNodeKind::Router)
        .filter_map(|node| {
            let info = resolve_node_run_info(db, spec_id, &node.id);
            info.chosen_route.map(|route| (node.id.clone(), route))
        })
        .collect()
}

/// Latest-run info for a single node: status, start time, iteration, and a
/// bounded output tail. Shared by the snapshot's auto-detected "current"
/// node and by [`resolve_node_run_info`] for a caller-requested node.
#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub(crate) struct NodeRunInfo {
    pub status: Option<GraphRunStatus>,
    pub started_at: Option<DateTime<Utc>>,
    pub iteration: Option<i64>,
    /// The route label a router node's run selected, if this run is a
    /// router's (see `graph_engine::execute_router_node`'s `"route"` output
    /// field). `None` for every other node kind.
    pub chosen_route: Option<String>,
    /// What the run waits for, when its status is `waiting` — one entry per
    /// requested mutex with its current holder. Empty otherwise.
    pub waiting_for: Vec<crate::db::mutex_store::MutexWaitDetail>,
}

impl NodeRunInfo {
    fn from_run(db: &Database, run: &crate::domain::graphs::GraphNodeRun) -> Self {
        let waiting_for = if run.status == GraphRunStatus::Waiting {
            db.get_graph_run_waiting_for(&run.id).unwrap_or_default()
        } else {
            Vec::new()
        };
        NodeRunInfo {
            status: Some(run.status),
            started_at: Some(run.started_at),
            iteration: Some(run.iteration),
            chosen_route: extract_chosen_route(&run.output),
            waiting_for,
        }
    }
}

/// Latest run info for `node_id` within `spec_id`: the active (running) run
/// if any, else the most recent run recorded for that node. Unlike
/// [`resolve_current_node`], this takes an explicit node id — used when the
/// caller (e.g. the graph view) has navigated to a node other than the
/// snapshot's auto-detected current one.
#[allow(dead_code)]
pub(crate) fn resolve_node_run_info(db: &Database, spec_id: &str, node_id: &str) -> NodeRunInfo {
    if let Ok(Some(run)) = db.get_active_graph_run_for_node(node_id) {
        if run.spec_id == spec_id {
            return NodeRunInfo::from_run(db, &run);
        }
    }
    db.list_graph_runs_for_spec(spec_id)
        .unwrap_or_default()
        .iter()
        .rev()
        .find(|run| run.node_id == node_id)
        .map(|run| NodeRunInfo::from_run(db, run))
        .unwrap_or_default()
}

// ── Internal helpers ──────────────────────────────────────────────────

/// Build the ordered spec queue from either the active queue's members or
/// the graph's bound specs. One `graph_queue_spec_states` query replaces the
/// per-member `get_graph_spec` + `list_graph_runs_for_spec` fan-out, and never
/// reads `graph_runs.output`.
fn build_spec_queue(db: &Database, lp: &crate::domain::graphs::Graph) -> Vec<SpecQueueEntry> {
    db.graph_queue_spec_states(&lp.id, lp.active_run_queue_id.as_deref())
        .unwrap_or_default()
        .into_iter()
        .map(queue_state_entry)
        .collect()
}

/// One [`SpecQueueEntry`] from a [`GraphSpecQueueState`] row: the admin
/// reason when present, else the latest run's `summary`/`error`/`blocker` is
/// NOT available (outputs are never loaded on this path), so a failed/skipped
/// spec without an admin reason carries no reason text.
fn queue_state_entry(state: crate::db::graphs::GraphSpecQueueState) -> SpecQueueEntry {
    let failure_reason = if matches!(
        state.status,
        GraphSpecStatus::Failed | GraphSpecStatus::Skipped
    ) {
        state.completed_via_reason.clone()
    } else {
        None
    };
    SpecQueueEntry {
        spec_id: state.spec_id,
        spec_name: state.spec_name,
        status: state.status,
        failure_reason,
        spec_code: state.spec_code,
        spec_type: state.spec_type,
        spec_scope: state.spec_scope,
    }
}

/// Completed spec labels for the header's graph events — `[CODE] name`
/// when the spec has a code, the bare name when it does not. Queue members
/// included, since it reads the same source `build_spec_queue` does.
pub(crate) fn completed_spec_labels(
    db: &Database,
    lp: &crate::domain::graphs::Graph,
) -> Vec<String> {
    spec_labels_with_status(db, lp, GraphSpecStatus::Completed)
}

/// Failed spec labels for the Activity panel's recent feed — same shape as
/// [`completed_spec_labels`], filtered to `Failed` so a failed spec is
/// recorded exactly once per transition (see `notify_whimsg_for_graphs`).
pub(crate) fn failed_spec_labels(db: &Database, lp: &crate::domain::graphs::Graph) -> Vec<String> {
    spec_labels_with_status(db, lp, GraphSpecStatus::Failed)
}

fn spec_labels_with_status(
    db: &Database,
    lp: &crate::domain::graphs::Graph,
    status: GraphSpecStatus,
) -> Vec<String> {
    build_spec_queue(db, lp)
        .into_iter()
        .filter(|e| e.status == status)
        .map(|e| match e.spec_code {
            Some(code) => format!("[{code}] {}", e.spec_name),
            None => e.spec_name,
        })
        .collect()
}

/// Aggregate all runs for the current spec into per-node summaries: sum
/// completed run durations, count rounds, and keep the latest run's status,
/// start time, model, and sequence index.
#[cfg(test)]
pub(crate) fn build_node_summaries(
    runs: &[crate::domain::graphs::GraphNodeRun],
) -> HashMap<String, NodeRunSummary> {
    build_node_summaries_and_runs(runs).0
}

/// Single pass over `runs` producing both per-node summaries and the
/// chronological [`NodeRunRecord`] list (oldest first).
pub(crate) fn build_node_summaries_and_runs(
    runs: &[crate::domain::graphs::GraphNodeRun],
) -> (HashMap<String, NodeRunSummary>, Vec<NodeRunRecord>) {
    let mut out: HashMap<String, NodeRunSummary> = HashMap::new();
    let mut records = Vec::with_capacity(runs.len());
    for (seq, run) in runs.iter().enumerate() {
        let duration_secs = run.completed_at.map_or(0, |completed_at| {
            (completed_at - run.started_at).num_seconds().max(0)
        });
        let entry = out.entry(run.node_id.clone()).or_default();
        entry.rounds += 1;
        entry.duration_secs += duration_secs;
        entry.status = Some(run.status);
        entry.started_at = Some(run.started_at);
        entry.executed_model = run.executed_model.clone();
        entry.last_seq = seq;

        records.push(NodeRunRecord {
            node_id: run.node_id.clone(),
            status: run.status,
            iteration: run.iteration,
            started_at: run.started_at,
            completed_at: run.completed_at,
            duration_secs,
            executed_model: run.executed_model.clone(),
            chosen_route: extract_chosen_route(&run.output),
            error_line: matches!(
                run.status,
                GraphRunStatus::Fail | GraphRunStatus::Error | GraphRunStatus::Interrupted
            )
            .then(|| extract_error_first_line(&run.output))
            .flatten(),
        });
    }
    (out, records)
}

/// Determine the current node: find the latest running run, or the most
/// recent completed run for the current spec. Returns the node id alongside
/// its full [`NodeRunInfo`] (status, timing, output tail) from that same
/// run, so a completed node's output tail isn't lost.
fn resolve_current_node_from_runs(
    db: &Database,
    current_spec_id: Option<&str>,
    runs: &[crate::domain::graphs::GraphNodeRun],
) -> (Option<String>, NodeRunInfo) {
    let Some(spec_id) = current_spec_id else {
        return (None, NodeRunInfo::default());
    };

    // Try active (running) run first.
    if let Ok(Some(run)) = db.get_active_graph_run_for_spec(spec_id) {
        let node_id = run.node_id.clone();
        return (Some(node_id), NodeRunInfo::from_run(db, &run));
    }

    // Fall back to most recent run for this spec.
    if let Some(run) = runs.last() {
        return (Some(run.node_id.clone()), NodeRunInfo::from_run(db, run));
    }

    (None, NodeRunInfo::default())
}

impl App {
    pub(super) fn edge_priority(
        condition: &crate::domain::graphs::GraphEdgeCondition,
    ) -> (u8, Option<String>) {
        match condition {
            crate::domain::graphs::GraphEdgeCondition::Pass => (0, None),
            crate::domain::graphs::GraphEdgeCondition::Fail => (1, None),
            crate::domain::graphs::GraphEdgeCondition::Always => (2, None),
            crate::domain::graphs::GraphEdgeCondition::Route(label) => (3, Some(label.clone())),
            crate::domain::graphs::GraphEdgeCondition::Error => (4, None),
        }
    }

    /// Collapse join nodes and ensemble members into one key per ensemble
    /// (`true` = ensemble), carrying each key's node position. Mirrors what
    /// the graph view draws.
    pub(super) fn collapse_nodes(state: &GraphLiveState) -> HashMap<String, (bool, i64)> {
        let join_ids: HashSet<&str> = state
            .ensembles
            .iter()
            .map(|e| e.join_node_id.as_str())
            .collect();
        let ensemble_by_member: HashMap<&str, &EnsembleLiveInfo> = state
            .ensembles
            .iter()
            .flat_map(|e| e.members.iter().map(move |m| (m.node_id.as_str(), e)))
            .collect();
        let mut nodes: HashMap<String, (bool, i64)> = HashMap::new(); // true=ensemble
        let mut seen_ens: HashSet<String> = HashSet::new();
        for node in &state.effective_nodes {
            if join_ids.contains(node.id.as_str()) {
                continue;
            }
            let Some(ens) = ensemble_by_member.get(node.id.as_str()) else {
                nodes.insert(node.id.clone(), (false, node.position));
                continue;
            };
            if !seen_ens.insert(ens.ensemble_id.clone()) {
                continue;
            }
            nodes.insert(ens.ensemble_id.clone(), (true, node.position));
        }
        nodes
    }

    /// member-id -> ensemble-id for every member of any ensemble that has a
    /// member in the effective graph (matching `collapse_nodes`'s scope).
    pub(super) fn member_to_ensemble(state: &GraphLiveState) -> HashMap<String, String> {
        let ensemble_by_member: HashMap<&str, &EnsembleLiveInfo> = state
            .ensembles
            .iter()
            .flat_map(|e| e.members.iter().map(move |m| (m.node_id.as_str(), e)))
            .collect();
        let mut member_to_ensemble: HashMap<String, String> = HashMap::new();
        let mut seen_ens: HashSet<String> = HashSet::new();
        for node in &state.effective_nodes {
            let Some(ens) = ensemble_by_member.get(node.id.as_str()) else {
                continue;
            };
            if !seen_ens.insert(ens.ensemble_id.clone()) {
                continue;
            }
            member_to_ensemble.extend(
                ens.members
                    .iter()
                    .map(|m| (m.node_id.clone(), ens.ensemble_id.clone())),
            );
        }
        member_to_ensemble
    }

    /// Resolve one raw node id to its collapsed key: the ensemble it is the
    /// join of, else its ensemble (as a member), else itself when collapsed.
    pub(super) fn dfs_endpoint(
        raw: &str,
        by_join: &HashMap<&str, &EnsembleLiveInfo>,
        member_to_ensemble: &HashMap<String, String>,
        collapsed: &HashMap<String, (bool, i64)>,
    ) -> Option<String> {
        if let Some(ens) = by_join.get(raw) {
            return Some(ens.ensemble_id.clone());
        }
        if let Some(ek) = member_to_ensemble.get(raw) {
            return Some(ek.clone());
        }
        if collapsed.contains_key(raw) {
            return Some(raw.to_string());
        }
        None
    }

    /// Build the collapsed-edge adjacency with member->join edges removed and
    /// duplicates dropped, sorting each node's outgoing edges by priority.
    pub(super) fn dfs_collapsed_edges(
        state: &GraphLiveState,
        collapsed: &HashMap<String, (bool, i64)>,
        by_join: &HashMap<&str, &EnsembleLiveInfo>,
        member_to_ensemble: &HashMap<String, String>,
    ) -> HashMap<String, Vec<(String, GraphEdgeCondition)>> {
        let by_member: HashMap<&str, &EnsembleLiveInfo> = state
            .ensembles
            .iter()
            .flat_map(|e| e.members.iter().map(move |m| (m.node_id.as_str(), e)))
            .collect();
        let mut collapsed_edges: HashMap<String, Vec<(String, GraphEdgeCondition)>> =
            HashMap::new();
        for edge in &state.effective_edges {
            let from_raw = edge.from_node.as_str();
            let to_raw = edge.to_node.as_str();
            if by_member
                .get(from_raw)
                .is_some_and(|e| e.join_node_id.as_str() == to_raw)
            {
                continue;
            }
            let from_key = Self::dfs_endpoint(from_raw, by_join, member_to_ensemble, collapsed);
            let to_key = Self::dfs_endpoint(to_raw, by_join, member_to_ensemble, collapsed);
            let (Some(fk), Some(tk)) = (from_key, to_key) else {
                continue;
            };
            let entry = collapsed_edges.entry(fk).or_default();
            if !entry
                .iter()
                .any(|(ek, ec)| ek == &tk && ec == &edge.condition)
            {
                entry.push((tk, edge.condition.clone()));
            }
        }
        for edges in collapsed_edges.values_mut() {
            edges.sort_by(|a, b| {
                let (pa, la) = Self::edge_priority(&a.1);
                let (pb, lb) = Self::edge_priority(&b.1);
                pa.cmp(&pb).then_with(|| la.cmp(&lb))
            });
        }
        collapsed_edges
    }

    /// The DFS entry key: the collapsed key with no incoming edge, else the
    /// one at the lowest node position. The `unwrap` panics only on an empty
    /// `collapsed`, which the caller guards.
    pub(super) fn dfs_entry_key(
        collapsed: &HashMap<String, (bool, i64)>,
        collapsed_pos: &HashMap<String, i64>,
        adjacency: &HashMap<String, Vec<(String, GraphEdgeCondition)>>,
    ) -> String {
        let mut incoming: HashSet<String> = HashSet::new();
        for tos in adjacency.values() {
            for (tk, _) in tos {
                incoming.insert(tk.clone());
            }
        }
        collapsed
            .keys()
            .find(|k| !incoming.contains(*k))
            .cloned()
            .or_else(|| {
                collapsed
                    .keys()
                    .min_by_key(|k| collapsed_pos.get(*k).copied().unwrap_or(i64::MAX))
                    .cloned()
            })
            .unwrap()
    }

    /// Depth-first walk of the collapsed adjacency, appending each key once to
    /// `order`.
    pub(super) fn dfs_rec(
        key: &str,
        adjacency: &HashMap<String, Vec<(String, GraphEdgeCondition)>>,
        visited: &mut HashSet<String>,
        order: &mut Vec<String>,
    ) {
        if visited.contains(key) {
            return;
        }
        visited.insert(key.to_string());
        order.push(key.to_string());
        let Some(edges) = adjacency.get(key) else {
            return;
        };
        for (tk, _) in edges {
            if !visited.contains(tk.as_str()) {
                Self::dfs_rec(tk, adjacency, visited, order);
            }
        }
    }

    /// Map collapsed keys back to concrete node ids for selection. For
    /// ensembles, use the first member's node id (renderer highlights on any
    /// member).
    pub(super) fn dfs_concrete_ids(order: Vec<String>, state: &GraphLiveState) -> Vec<String> {
        let mut ensemble_first_member: HashMap<String, String> = HashMap::new();
        for ens in &state.ensembles {
            if let Some(first) = ens.members.first() {
                ensemble_first_member.insert(ens.ensemble_id.clone(), first.node_id.clone());
            }
        }
        order
            .into_iter()
            .map(|ck| match ensemble_first_member.get(&ck) {
                Some(mid) => mid.clone(),
                None => ck,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;
