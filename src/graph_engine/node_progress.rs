//! Node-level progress shared by the TUI graph card and the remote
//! [`GraphSummary`](crate::sessions::graphs::GraphSummary): the running
//! spec's passed-path count, an empty `0/total` for the next pending spec,
//! a full bar when every spec completed, and `0/0` when there is nothing to
//! show. Lives here — not in the TUI — so the sessions layer can use it
//! without depending on the TUI.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::db::Database;
use crate::domain::graphs::{
    Graph, GraphDetails, GraphEdge, GraphNode, GraphNodeKind, GraphRunStatus, GraphSpecStatus,
};

use super::{expected_path, GraphShape};

/// The `(done, total)` the card bar — and the remote row — show for a graph:
/// the running spec's passed-path count (clamped below `total` while it
/// runs), an empty `0/total` for the next pending spec, a full bar when
/// every spec completed, and `0/0` when there is nothing to show.
pub(crate) fn node_progress_for_graph(db: &Database, graph: &Graph) -> (usize, usize) {
    let entries = db
        .graph_queue_spec_states(&graph.id, graph.active_run_queue_id.as_deref())
        .unwrap_or_default();
    node_progress(db, graph, &entries)
}

/// The `(done, total)` the card bar shows: the running spec's passed-path
/// count, an empty `0/total` for the next pending spec, a full bar when
/// every spec completed, and `0/0` (no bar) when there is nothing to show.
fn node_progress(
    db: &Database,
    graph: &Graph,
    entries: &[crate::db::graphs::GraphSpecQueueState],
) -> (usize, usize) {
    if let Some(running) = entries
        .iter()
        .find(|e| e.status == GraphSpecStatus::Running)
    {
        return spec_node_progress(db, graph, Some(&running.spec_id), Progress::Running);
    }
    if let Some(next) = entries.iter().find(|e| {
        matches!(
            e.status,
            GraphSpecStatus::Pending | GraphSpecStatus::Interrupted
        )
    }) {
        return spec_node_progress(db, graph, Some(&next.spec_id), Progress::Idle);
    }
    let all_completed = !entries.is_empty()
        && entries
            .iter()
            .all(|e| e.status == GraphSpecStatus::Completed);
    if all_completed {
        let last = entries.last().expect("non-empty checked above");
        return spec_node_progress(db, graph, Some(&last.spec_id), Progress::Full);
    }
    (0, 0)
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
fn spec_node_progress(
    db: &Database,
    graph: &Graph,
    spec_id: Option<&str>,
    progress: Progress,
) -> (usize, usize) {
    let Some(details) = db.get_graph_details(&graph.id).ok().flatten() else {
        return (0, 0);
    };
    let (nodes, edges) = resolve_effective_graph(db, &details, spec_id);
    if nodes.is_empty() {
        return (0, 0);
    }
    let shape = build_shape(db, &nodes, &edges);
    let (chosen_routes, passed) = spec_runs(db, spec_id);
    let path = expected_path(&shape, &chosen_routes);
    let total = path.len();
    let done = match progress {
        Progress::Running => path
            .iter()
            .filter(|id| passed.contains(id.as_str()))
            .count()
            .min(total.saturating_sub(1)),
        Progress::Idle => 0,
        Progress::Full => total,
    };
    (done, total)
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

/// One `list_graph_runs_for_spec` read producing both inputs the path needs:
/// each router's latest chosen route and the set of node ids with a passed
/// run. A retried node stays one entry — the bar counts nodes, not runs.
fn spec_runs(db: &Database, spec_id: Option<&str>) -> (HashMap<String, String>, HashSet<String>) {
    let mut chosen_routes = HashMap::new();
    let mut passed = HashSet::new();
    let Some(spec_id) = spec_id else {
        return (chosen_routes, passed);
    };
    for run in db.list_graph_runs_for_spec(spec_id).unwrap_or_default() {
        if run.status == GraphRunStatus::Pass {
            passed.insert(run.node_id.clone());
        }
        if let Some(route) = extract_chosen_route(&run.output) {
            chosen_routes.insert(run.node_id.clone(), route);
        }
    }
    (chosen_routes, passed)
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
