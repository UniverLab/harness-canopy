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
    // A decided parked item (settled before the restart) is resumed by the
    // paused-graph recovery, so the graph is not left waiting at the gate.
    if next_resumable_in(tx, graph_id)?.is_some() {
        return Ok(GraphStatus::Paused);
    }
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

/// A decided parked item: its approval run settled `pass` or `fail` while
/// the item's spec is still `parked`. The next item boundary resumes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumableItem {
    pub run_id: String,
    pub graph_id: String,
    pub spec_id: String,
    /// The approval node the item parked at.
    pub node_name: String,
    /// The idea row of a parked idea; `None` for a parked bound spec.
    pub idea_id: Option<String>,
    /// `true` for approve (the `pass` edge), `false` for reject (`fail`).
    pub approved: bool,
}

/// What the end of a dispatch does with the graph's parked items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParkedFinish {
    /// A decided parked item is waiting: the dispatch must resume it.
    Resumable,
    /// Parked items remain and nothing else can run: the graph waits at
    /// `awaiting_approval`.
    AwaitingApproval,
    /// No parked item holds the graph: the normal completion rule applies.
    Completion,
}

/// Decided approval runs of parked items, oldest decision first. A run only
/// counts when it is its spec's latest non-interrupted run, so a re-parked
/// item (a newer `waiting` run) is never resumed from its older verdict.
const RESUMABLE_SQL: &str = "SELECT r.id, r.graph_id, r.spec_id, n.name, r.status,
        (SELECT gi.id FROM graph_ideas gi
         WHERE s.name = '' AND gi.graph_id = r.graph_id AND gi.idea = s.description
         ORDER BY gi.position LIMIT 1)
     FROM graph_runs r
     JOIN graph_nodes n ON n.id = r.node_id
     JOIN graph_specs s ON s.id = r.spec_id
     WHERE r.graph_id = ?1 AND n.kind = 'approval' AND s.status = 'parked'
       AND r.status IN ('pass', 'fail') AND r.completed_at IS NOT NULL
       AND r.id = (SELECT l.id FROM graph_runs l
                   WHERE l.spec_id = r.spec_id AND l.status <> 'interrupted'
                   ORDER BY l.started_at DESC, l.rowid DESC LIMIT 1)
     ORDER BY r.completed_at ASC, r.id ASC
     LIMIT 1";

/// The oldest resumable parked item of `conn`'s graph `graph_id`, if any.
pub(crate) fn next_resumable_in(
    conn: &rusqlite::Connection,
    graph_id: &str,
) -> Result<Option<ResumableItem>> {
    let mut stmt = conn.prepare(RESUMABLE_SQL)?;
    let item = stmt
        .query_row(params![graph_id], |row| {
            let status: String = row.get(4)?;
            Ok(ResumableItem {
                run_id: row.get(0)?,
                graph_id: row.get(1)?,
                spec_id: row.get(2)?,
                node_name: row.get(3)?,
                idea_id: row.get(5)?,
                approved: status == "pass",
            })
        })
        .optional()?;
    Ok(item)
}

/// Parked ideas plus parked bound specs, read inside the caller's connection.
fn parked_count_in(conn: &rusqlite::Connection, graph_id: &str) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT (SELECT COUNT(*) FROM graph_ideas WHERE graph_id = ?1 AND status = 'parked')
              + (SELECT COUNT(*) FROM graph_specs WHERE graph_id = ?1 AND status = 'parked' AND name <> '')",
        params![graph_id],
        |row| row.get(0),
    )?)
}

impl Database {
    /// The oldest decided parked item of `graph_id` that the dispatch loop
    /// must resume before it takes another item, or `None`.
    pub fn next_resumable_parked_item(&self, graph_id: &str) -> Result<Option<ResumableItem>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        next_resumable_in(&conn, graph_id)
    }

    /// Move a parked idea to `running` for its resume. Only a `parked` row
    /// moves; `false` when it is no longer parked.
    pub fn resume_parked_idea(&self, idea_id: &str, started_at: DateTime<Utc>) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let rows = conn.execute(
            "UPDATE graph_ideas SET status = 'running', started_at = ?1
             WHERE id = ?2 AND status = 'parked'",
            params![started_at.timestamp(), idea_id],
        )?;
        Ok(rows > 0)
    }

    /// The end-of-dispatch decision for parked items, in one transaction so
    /// it serializes with `settle_approval_run`: either the settle sees the
    /// graph `awaiting_approval` (and resumes it), or this sees the decided
    /// item and the dispatch resumes it. Leaves the graph status untouched
    /// for `Resumable` and `Completion`.
    pub fn finish_dispatch_with_parked(&self, graph_id: &str) -> Result<ParkedFinish> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let tx = conn.unchecked_transaction()?;
        let outcome = finish_dispatch_in_tx(&tx, graph_id)?;
        tx.commit()?;
        Ok(outcome)
    }
}

fn finish_dispatch_in_tx(conn: &rusqlite::Connection, graph_id: &str) -> Result<ParkedFinish> {
    if next_resumable_in(conn, graph_id)?.is_some() {
        return Ok(ParkedFinish::Resumable);
    }
    if parked_count_in(conn, graph_id)? == 0 {
        return Ok(ParkedFinish::Completion);
    }
    let live: i64 = conn.query_row(
        "SELECT (SELECT COUNT(*) FROM graph_ideas WHERE graph_id = ?1 AND status IN ('pending', 'running'))
              + (SELECT COUNT(*) FROM graph_specs WHERE graph_id = ?1 AND name <> '' AND status IN ('pending', 'running'))",
        params![graph_id],
        |row| row.get(0),
    )?;
    if live > 0 {
        return Ok(ParkedFinish::Completion);
    }
    conn.execute(
        "UPDATE graphs SET status = ?1, paused_by_reconciliation = 0 WHERE id = ?2",
        params![GraphStatus::AwaitingApproval.as_str(), graph_id],
    )?;
    Ok(ParkedFinish::AwaitingApproval)
}

/// Startup reconciliation: a graph left `awaiting_approval` whose parked item
/// was decided before the restart (the settle ran, `resume_background` did
/// not) is set to `paused` with the reconciliation flag, so the paused-graph
/// recovery resumes the decided item. Undecided items keep the gate.
pub(super) fn pause_awaiting_graphs_with_decided_items(
    tx: &rusqlite::Transaction<'_>,
) -> Result<()> {
    let awaiting: Vec<String> = {
        let mut stmt = tx.prepare("SELECT id FROM graphs WHERE status = ?1")?;
        let rows = stmt.query_map(params![GraphStatus::AwaitingApproval.as_str()], |row| {
            row.get(0)
        })?;
        rows.collect::<rusqlite::Result<Vec<String>>>()?
    };
    for graph_id in awaiting {
        if next_resumable_in(tx, &graph_id)?.is_some() {
            tx.execute(
                "UPDATE graphs SET status = ?1, paused_by_reconciliation = 1 WHERE id = ?2",
                params![GraphStatus::Paused.as_str(), graph_id],
            )?;
        }
    }
    Ok(())
}
