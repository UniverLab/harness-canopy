//! Node-level progress shared by the TUI graph card and the remote
//! [`GraphSummary`](crate::sessions::graphs::GraphSummary): the running
//! spec's passed-path count, an empty `0/total` for the next pending spec,
//! a full bar when every spec completed, and `0/0` when there is nothing to
//! show. Lives here — not in the TUI — so the sessions layer can use it
//! without depending on the TUI.
//!
//! The same read also yields one [`NodeState`] per path node, so the card's
//! segmented bar and its counter cannot disagree about the path.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::db::Database;
use crate::domain::graphs::{
    Graph, GraphDetails, GraphEdge, GraphNode, GraphNodeKind, GraphRunStatus, GraphSpecStatus,
    GraphStatus,
};

use super::{expected_path, GraphShape};

/// One expected-path node's colour state in the card bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NodeState {
    /// The node has a passed run.
    Passed,
    /// Not passed and not current.
    Pending,
    /// The one node the running spec is on.
    Current,
    /// The current node of a graph waiting for approval.
    Approval,
}

/// The card bar's data for one graph: the `(done, total)` pair and one state
/// per expected-path node, in path order.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(crate) struct NodeBar {
    pub done: usize,
    pub total: usize,
    pub states: Vec<NodeState>,
}

/// The `(done, total)` the card bar — and the remote row — show for a graph:
/// the running spec's passed-path count (clamped below `total` while it
/// runs), an empty `0/total` for the next pending spec, a full bar when
/// every spec completed, and `0/0` when there is nothing to show.
pub(crate) fn node_progress_for_graph(db: &Database, graph: &Graph) -> (usize, usize) {
    let bar = node_bar_for_graph(db, graph);
    (bar.done, bar.total)
}

/// The card bar's [`NodeBar`] for a graph: the `(done, total)` pair of
/// [`node_progress_for_graph`] plus the per-node states, from one read.
pub(crate) fn node_bar_for_graph(db: &Database, graph: &Graph) -> NodeBar {
    let entries = db
        .graph_queue_spec_states(&graph.id, graph.active_run_queue_id.as_deref())
        .unwrap_or_default();
    node_bar(db, graph, &entries)
}

/// The bar for the spec the card shows: the running spec, else the next
/// pending one, else the last spec of a finished queue, else nothing.
fn node_bar(
    db: &Database,
    graph: &Graph,
    entries: &[crate::db::graphs::GraphSpecQueueState],
) -> NodeBar {
    if let Some(running) = entries
        .iter()
        .find(|e| e.status == GraphSpecStatus::Running)
    {
        return spec_node_bar(db, graph, Some(&running.spec_id), Progress::Running);
    }
    if let Some(next) = entries.iter().find(|e| {
        matches!(
            e.status,
            GraphSpecStatus::Pending | GraphSpecStatus::Interrupted
        )
    }) {
        return spec_node_bar(db, graph, Some(&next.spec_id), Progress::Idle);
    }
    let all_completed = !entries.is_empty()
        && entries
            .iter()
            .all(|e| e.status == GraphSpecStatus::Completed);
    if all_completed {
        let last = entries.last().expect("non-empty checked above");
        return spec_node_bar(db, graph, Some(&last.spec_id), Progress::Full);
    }
    NodeBar::default()
}

#[derive(Clone, Copy)]
enum Progress {
    /// Spec executing: passed path nodes, never `total` itself.
    Running,
    /// Not started: empty bar over the spec's path length.
    Idle,
    /// Every spec completed: full bar.
    Full,
}

/// Resolve the spec's effective graph, build its [`GraphShape`] and expected
/// path, and fold in this spec's node runs.
fn spec_node_bar(
    db: &Database,
    graph: &Graph,
    spec_id: Option<&str>,
    progress: Progress,
) -> NodeBar {
    let Some(details) = db.get_graph_details(&graph.id).ok().flatten() else {
        return NodeBar::default();
    };
    let (nodes, edges) = resolve_effective_graph(db, &details, spec_id);
    if nodes.is_empty() {
        return NodeBar::default();
    }
    let shape = build_shape(db, &nodes, &edges);
    let runs = spec_runs(db, spec_id);
    let path = expected_path(&shape, &runs.chosen_routes);
    let total = path.len();
    let done = match progress {
        Progress::Running => path
            .iter()
            .filter(|id| runs.passed.contains(id.as_str()))
            .count()
            .min(total.saturating_sub(1)),
        Progress::Idle => 0,
        Progress::Full => total,
    };
    let states = node_states(&path, &runs, progress, graph.status);
    NodeBar {
        done,
        total,
        states,
    }
}

/// The state of each path node. A finished spec is all passed, a spec not
/// started is all pending; a running spec has one current node, when the
/// graph is still doing work, and passed or pending nodes otherwise.
fn node_states(
    path: &[String],
    runs: &SpecRuns,
    progress: Progress,
    status: GraphStatus,
) -> Vec<NodeState> {
    match progress {
        Progress::Full => return vec![NodeState::Passed; path.len()],
        Progress::Idle => return vec![NodeState::Pending; path.len()],
        Progress::Running => {}
    }
    let current = current_index(path, runs, status);
    path.iter()
        .enumerate()
        .map(|(index, id)| match current {
            Some(cur) if cur == index && status == GraphStatus::AwaitingApproval => {
                NodeState::Approval
            }
            Some(cur) if cur == index => NodeState::Current,
            _ if runs.passed.contains(id.as_str()) => NodeState::Passed,
            _ => NodeState::Pending,
        })
        .collect()
}

/// The index of the one current path node. Only a graph still doing work
/// (running, pausing, or awaiting approval) has one: the path node whose run
/// started last (a tie goes to the later node) and is in progress; else the
/// first path node without a passed run; else the last one.
fn current_index(path: &[String], runs: &SpecRuns, status: GraphStatus) -> Option<usize> {
    if !matches!(
        status,
        GraphStatus::Running | GraphStatus::Pausing | GraphStatus::AwaitingApproval
    ) {
        return None;
    }
    in_flight_index(path, runs)
        .or_else(|| {
            path.iter()
                .position(|id| !runs.passed.contains(id.as_str()))
        })
        .or_else(|| path.len().checked_sub(1))
}

/// The path node with a run in progress that started last; a tie goes to the
/// later node in the path.
fn in_flight_index(path: &[String], runs: &SpecRuns) -> Option<usize> {
    path.iter()
        .enumerate()
        .filter_map(|(index, id)| runs.in_flight.get(id).map(|started| (*started, index)))
        .max()
        .map(|(_, index)| index)
}

/// The [`GraphShape`] for one effective graph: nodes and edges as fetched,
/// plus member → join collapses discovered through each join's ensemble.
fn build_shape(db: &Database, nodes: &[GraphNode], edges: &[GraphEdge]) -> GraphShape {
    let mut ensemble_collapses = HashMap::new();
    for node in nodes.iter().filter(|node| node.kind == GraphNodeKind::Join) {
        if let Ok(Some(details)) = db.get_ensemble_by_join_node(&node.id) {
            for member in &details.members {
                ensemble_collapses.insert(
                    member.node_id.clone(),
                    details.ensemble.join_node_id.clone(),
                );
            }
        }
    }
    GraphShape {
        nodes: nodes.to_vec(),
        edges: edges.to_vec(),
        ensemble_collapses,
    }
}

/// What one spec's node runs say about its path.
#[derive(Default)]
struct SpecRuns {
    /// Each router's latest chosen route.
    chosen_routes: HashMap<String, String>,
    /// Node ids with a passed run.
    passed: HashSet<String>,
    /// Node ids with a run in progress (`running` or `waiting`), each with the
    /// latest such run's `started_at`.
    in_flight: HashMap<String, DateTime<Utc>>,
}

/// One `list_graph_runs_for_spec` read producing every input the path and
/// the states need. A retried node stays one entry — the bar counts nodes,
/// not runs.
fn spec_runs(db: &Database, spec_id: Option<&str>) -> SpecRuns {
    let mut runs = SpecRuns::default();
    let Some(spec_id) = spec_id else {
        return runs;
    };
    for run in db.list_graph_runs_for_spec(spec_id).unwrap_or_default() {
        if run.status == GraphRunStatus::Pass {
            runs.passed.insert(run.node_id.clone());
        }
        if matches!(
            run.status,
            GraphRunStatus::Running | GraphRunStatus::Waiting
        ) {
            let latest = runs
                .in_flight
                .entry(run.node_id.clone())
                .or_insert(run.started_at);
            *latest = (*latest).max(run.started_at);
        }
        if let Some(route) = extract_chosen_route(&run.output) {
            runs.chosen_routes.insert(run.node_id.clone(), route);
        }
    }
    runs
}

/// Resolve the effective graph: spec's own graph if it has nodes, else the
/// top-level graph. Same precedence rule as `GraphEngine::run_spec`.
pub(crate) fn resolve_effective_graph(
    db: &Database,
    details: &GraphDetails,
    current_spec_id: Option<&str>,
) -> (Vec<GraphNode>, Vec<GraphEdge>) {
    if let Some(spec_id) = current_spec_id {
        // Check if the current spec has its own graph via GraphDetails.
        if let Some(spec_detail) = details.specs.iter().find(|s| s.spec.id == spec_id) {
            if !spec_detail.nodes.is_empty() {
                return (spec_detail.nodes.clone(), spec_detail.edges.clone());
            }
        }
        // Fallback: try direct DB lookup (queue specs not in details).
        if let Ok(Some(detail)) = db.get_graph_spec_details(spec_id) {
            if !detail.nodes.is_empty() {
                return (detail.nodes, detail.edges);
            }
        }
    }

    // Fall back to top-level graph.
    (details.graph_nodes.clone(), details.graph_edges.clone())
}

/// Pull the `"route"` field out of a router run's output JSON (see
/// `graph_engine::execute_router_node`'s `NodeExecution::output`) — `None` for
/// any run whose output isn't shaped like a router's (every other node
/// kind).
pub(crate) fn extract_chosen_route(output: &Option<Value>) -> Option<String> {
    output
        .as_ref()?
        .get("route")
        .and_then(Value::as_str)
        .map(str::to_string)
}
