//! Parked items of a graph: ideas and bound specs held at an approval
//! node in `approval_mode = queue` (see `graph_engine::approval_park`).
use super::*;

impl Database {
    /// Parked items of a graph: parked ideas plus parked bound specs. The
    /// blank placeholder spec of a parked idea is not counted twice — the
    /// idea row stands for it.
    pub fn count_parked_items(&self, graph_id: &str) -> Result<usize> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let ideas: i64 = conn.query_row(
            "SELECT COUNT(*) FROM graph_ideas WHERE graph_id = ?1 AND status = 'parked'",
            params![graph_id],
            |row| row.get(0),
        )?;
        let specs: i64 = conn.query_row(
            "SELECT COUNT(*) FROM graph_specs
             WHERE graph_id = ?1 AND status = 'parked' AND name <> ''",
            params![graph_id],
            |row| row.get(0),
        )?;
        Ok(usize::try_from(ideas + specs).unwrap_or(0))
    }

    /// `waiting` approval runs whose spec is parked are not in-flight work:
    /// the cron scheduler and the watcher must not wait on them, or a graph
    /// holding only parked items could never be started again.
    pub fn list_in_flight_graph_runs(&self, graph_id: &str) -> Result<Vec<GraphNodeRun>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let mut stmt = conn.prepare(
            "SELECT id, graph_id, spec_id, node_id, status, input, output, started_at, completed_at, iteration, pid, boot_id, session_id, executed_platform, executed_model
             FROM graph_runs
             WHERE graph_id = ?1 AND status IN ('running', 'waiting')
               AND NOT (status = 'waiting' AND spec_id IN (
                   SELECT id FROM graph_specs WHERE graph_id = ?1 AND status = 'parked'))",
        )?;
        let rows = stmt.query_map(params![graph_id], map_graph_run_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// Reset of a graph with parked items: their `waiting` approval runs are
    /// finalized as interrupted, a parked idea ends as skipped and its
    /// placeholder row is deleted. A parked bound spec is left for the
    /// reset's ordinary spec pass, which returns it to `pending`.
    pub fn end_parked_items_for_reset(&self, graph_id: &str) -> Result<()> {
        if self.count_parked_items(graph_id)? == 0 {
            return Ok(());
        }
        self.interrupt_pending_approval_runs(graph_id)?;
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let now = Utc::now().timestamp();
        conn.execute(
            "UPDATE graph_ideas SET status = 'skipped', completed_at = ?1, error = 'ended by graph reset'
             WHERE graph_id = ?2 AND status = 'parked'",
            params![now, graph_id],
        )?;
        conn.execute(
            "DELETE FROM graph_specs WHERE graph_id = ?1 AND name = '' AND status = 'parked'",
            params![graph_id],
        )?;
        Ok(())
    }
}

/// The status an orphaned `running` graph takes at startup: `awaiting_approval`
/// when it holds parked items and nothing pending or running, `paused`
/// otherwise (the recovery then resumes it and takes its pending items).
pub(super) fn graph_status_after_reconcile(
    tx: &rusqlite::Transaction<'_>,
    graph_id: &str,
) -> Result<GraphStatus> {
    let parked: i64 = tx.query_row(
        "SELECT (SELECT COUNT(*) FROM graph_ideas WHERE graph_id = ?1 AND status = 'parked')
              + (SELECT COUNT(*) FROM graph_specs WHERE graph_id = ?1 AND status = 'parked' AND name <> '')",
        params![graph_id],
        |row| row.get(0),
    )?;
    let live: i64 = tx.query_row(
        "SELECT (SELECT COUNT(*) FROM graph_ideas WHERE graph_id = ?1 AND status IN ('pending', 'running'))
              + (SELECT COUNT(*) FROM graph_specs WHERE graph_id = ?1 AND status IN ('pending', 'running'))",
        params![graph_id],
        |row| row.get(0),
    )?;
    Ok(if parked > 0 && live == 0 {
        GraphStatus::AwaitingApproval
    } else {
        GraphStatus::Paused
    })
}
