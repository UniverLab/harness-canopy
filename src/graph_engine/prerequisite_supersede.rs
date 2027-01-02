//! Directed-start supersession: a failed or errored prerequisite that the spec
//! moved past by a later passing successor no longer refuses the start.

use super::dirty_commit::latest_run_for_node;
use super::*;

/// Whether a failure the spec already moved past: a `pass` or `always` edge
/// leads from `node_id` to another node whose latest run passed after `run`
/// completed. Such a failure is history, not an unmet gate — a graph with back
/// edges reaches earlier nodes again on later passes. A `fail` edge does not
/// count: it routes the failure back, not forward. A run without a completion
/// stamp is never superseded.
pub(super) fn superseded_by_later_pass(
    node_id: &str,
    run: &GraphNodeRun,
    runs: &[GraphNodeRun],
    edges: &[GraphEdge],
) -> bool {
    let Some(failed_at) = run.completed_at else {
        return false;
    };
    edges.iter().any(|edge| {
        edge.from_node == node_id
            && edge.to_node != node_id
            && matches!(
                edge.condition,
                GraphEdgeCondition::Pass | GraphEdgeCondition::Always
            )
            && latest_run_for_node(runs, &edge.to_node, None).is_some_and(|later| {
                later.status == GraphRunStatus::Pass
                    && later.completed_at.is_some_and(|at| at > failed_at)
            })
    })
}
