//! SQL for the newest-run lookups in `runs.rs`, kept apart so that file stays
//! within the size limit. `runs_tests.rs` checks their query plans.

/// Newest run of a graph. Its plan must stay on `idx_graph_runs_graph_started`
/// (see `runs_tests.rs`); the partial completed-at index must not serve it.
pub(super) const LAST_GRAPH_RUN_SUMMARY_SQL: &str =
    "SELECT id, node_id, status, (json_extract(output, '$.blocker') IS NOT NULL)
             FROM graph_runs WHERE graph_id = ?1
             ORDER BY started_at DESC, iteration DESC, rowid DESC LIMIT 1";

/// Newest finish of a graph. The `completed_at IS NOT NULL` term is what lets
/// the partial index `idx_graph_runs_graph_completed` serve it.
pub(super) const LATEST_GRAPH_RUN_COMPLETED_SQL: &str =
    "SELECT MAX(completed_at) FROM graph_runs WHERE graph_id = ?1 AND completed_at IS NOT NULL";
