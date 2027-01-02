//! The operator's global approval queue over `graph_runs`: list and inspect
//! approval items across graphs, and settle one by its run id. The item is
//! the `waiting` approval-node run; its decision state lives in the run's
//! `output` JSON (`pending`, `approved`, `rejected`). Split out of
//! `approval.rs` to keep every production file within the size gate.
use anyhow::{anyhow, Result};
use chrono::{DateTime, Utc};
use rusqlite::{params, OptionalExtension};
use serde_json::Value;

use super::approval::{load_approval_run, settle_run_in_tx, RunSettle};
use crate::db::Database;
use crate::domain::graphs::GraphStatus;

/// One approval item as the queue shows it.
#[derive(Debug, Clone)]
pub struct ApprovalItem {
    pub approval_id: String,
    pub graph_id: String,
    pub graph_name: String,
    pub node_id: String,
    pub node_name: String,
    pub spec_id: String,
    pub spec_name: String,
    /// The idea behind a spec-less (idea-queue) graph; `None` for bound specs.
    pub idea_id: Option<String>,
    pub idea_title: Option<String>,
    /// `pending`, `approved` or `rejected`.
    pub status: String,
    pub requested_at: DateTime<Utc>,
    pub decided_at: Option<DateTime<Utc>>,
    pub comment: Option<String>,
    pub prompt: String,
    pub artifacts: Vec<String>,
}

/// Result of [`Database::settle_approval_run`].
#[derive(Debug, Clone)]
pub enum ApprovalRunOutcome {
    Settled {
        graph_id: String,
        pending: super::PendingApproval,
    },
    /// A parked item (its spec is `parked`) was decided in any graph status.
    /// `was_awaiting` says the graph was `awaiting_approval` and is now
    /// `paused`: the caller resumes it. Otherwise the decided item waits for
    /// the graph's next dispatch or the running loop's next boundary.
    SettledParked {
        graph_id: String,
        pending: super::PendingApproval,
        was_awaiting: bool,
    },
    AlreadyDecided(String),
    NotWaiting,
    /// The owning graph is not `awaiting_approval`; nothing was written.
    NotAwaitingApproval {
        graph_name: String,
        status: GraphStatus,
    },
    Missing,
}

/// Columns of one approval item. The idea link exists only for the blank
/// placeholder spec an idea-queue run creates: its `description` is the
/// idea text, matched against the graph's idea rows.
const APPROVAL_ITEM_SELECT: &str = "SELECT r.id, r.graph_id, g.name, r.node_id, n.name,
        r.spec_id, s.name,
        (SELECT gi.id FROM graph_ideas gi
         WHERE s.name = '' AND gi.graph_id = r.graph_id AND gi.idea = s.description
         ORDER BY gi.position LIMIT 1),
        (SELECT gi.title FROM graph_ideas gi
         WHERE s.name = '' AND gi.graph_id = r.graph_id AND gi.idea = s.description
         ORDER BY gi.position LIMIT 1),
        r.output, r.started_at
     FROM graph_runs r
     JOIN graphs g ON g.id = r.graph_id
     JOIN graph_nodes n ON n.id = r.node_id
     JOIN graph_specs s ON s.id = r.spec_id
     WHERE n.kind = 'approval'";

fn item_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ApprovalItem> {
    let output: Option<String> = row.get(9)?;
    let output: Value = output
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or(Value::Null);
    let text = |key: &str| output.get(key).and_then(Value::as_str).map(str::to_string);
    let stamp = |key: &str| {
        text(key)
            .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
            .map(|dt| dt.with_timezone(&Utc))
    };
    let started_at: i64 = row.get(10)?;
    let fallback =
        crate::db::graphs::from_timestamp(started_at).unwrap_or(DateTime::<Utc>::UNIX_EPOCH);
    let artifacts = output
        .get("artifacts")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Ok(ApprovalItem {
        approval_id: row.get(0)?,
        graph_id: row.get(1)?,
        graph_name: row.get(2)?,
        node_id: row.get(3)?,
        node_name: row.get(4)?,
        spec_id: row.get(5)?,
        spec_name: row.get(6)?,
        idea_id: row.get(7)?,
        idea_title: row.get(8)?,
        status: text("state").unwrap_or_default(),
        requested_at: stamp("requested_at").unwrap_or(fallback),
        decided_at: stamp("decided_at"),
        comment: text("comment"),
        prompt: text("prompt").unwrap_or_default(),
        artifacts,
    })
}

/// Whether the spec of an approval item is `parked` (its item waits for a
/// decision while the graph moves on).
fn spec_is_parked(conn: &rusqlite::Connection, spec_id: &str) -> Result<bool> {
    let status: Option<String> = conn
        .query_row(
            "SELECT status FROM graph_specs WHERE id = ?1",
            params![spec_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(status.as_deref() == Some("parked"))
}

/// Decide one approval inside the caller's transaction. The run's own state
/// is checked before the graph's, so a repeat decision reports
/// `AlreadyDecided` even though its graph has already moved on.
fn settle_approval_run_in_tx(
    conn: &rusqlite::Connection,
    run_id: &str,
    approved: bool,
    comment: Option<&str>,
    now: DateTime<Utc>,
) -> Result<ApprovalRunOutcome> {
    let Some(run) = load_approval_run(conn, run_id)? else {
        return Ok(ApprovalRunOutcome::Missing);
    };
    if let Some(state) = run
        .state
        .as_deref()
        .filter(|state| matches!(*state, "approved" | "rejected"))
    {
        return Ok(ApprovalRunOutcome::AlreadyDecided(state.to_string()));
    }
    if run.status != "waiting" {
        return Ok(ApprovalRunOutcome::NotWaiting);
    }
    let graph: Option<(String, String)> = conn
        .query_row(
            "SELECT name, status FROM graphs WHERE id = ?1",
            params![run.graph_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((graph_name, status)) = graph else {
        return Ok(ApprovalRunOutcome::Missing);
    };
    let status = GraphStatus::from_str(&status);
    let parked = spec_is_parked(conn, &run.pending.spec_id)?;
    if !parked && status != GraphStatus::AwaitingApproval {
        return Ok(ApprovalRunOutcome::NotAwaitingApproval { graph_name, status });
    }
    let was_awaiting = status == GraphStatus::AwaitingApproval;
    Ok(
        match settle_run_in_tx(conn, run_id, approved, comment, now)? {
            RunSettle::Settled { graph_id, pending } if parked => {
                ApprovalRunOutcome::SettledParked {
                    graph_id,
                    pending,
                    was_awaiting,
                }
            }
            RunSettle::Settled { graph_id, pending } => {
                ApprovalRunOutcome::Settled { graph_id, pending }
            }
            RunSettle::AlreadyDecided(state) => ApprovalRunOutcome::AlreadyDecided(state),
            RunSettle::NotWaiting => ApprovalRunOutcome::NotWaiting,
            RunSettle::Missing => ApprovalRunOutcome::Missing,
        },
    )
}

impl Database {
    /// Approval items whose decision `state` is `state`, optionally limited
    /// to one graph, oldest `requested_at` first (ties by run id), at most
    /// `limit` of them.
    pub fn list_approvals(
        &self,
        graph_id: Option<&str>,
        state: &str,
        limit: usize,
    ) -> Result<Vec<ApprovalItem>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let sql = format!(
            "{APPROVAL_ITEM_SELECT}
             AND json_extract(r.output, '$.state') = ?1
             AND (?2 IS NULL OR r.graph_id = ?2)"
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut items: Vec<ApprovalItem> = stmt
            .query_map(params![state, graph_id], item_from_row)?
            .collect::<rusqlite::Result<_>>()?;
        items.sort_by(|a, b| {
            a.requested_at
                .cmp(&b.requested_at)
                .then_with(|| a.approval_id.cmp(&b.approval_id))
        });
        items.truncate(limit);
        Ok(items)
    }

    /// One approval item by its full run id; `None` when the run is not an
    /// approval item (an interrupted or non-approval run is never one).
    pub fn get_approval(&self, approval_id: &str) -> Result<Option<ApprovalItem>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let sql = format!(
            "{APPROVAL_ITEM_SELECT}
             AND r.id = ?1
             AND json_extract(r.output, '$.state') IN ('pending', 'approved', 'rejected')"
        );
        Ok(conn
            .query_row(&sql, params![approval_id], item_from_row)
            .optional()?)
    }

    /// The graph that owns the approval run `run_id`, or `None` when no such
    /// approval-node run exists.
    pub fn approval_run_graph_id(&self, run_id: &str) -> Result<Option<String>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        Ok(load_approval_run(&conn, run_id)?.map(|run| run.graph_id))
    }

    /// Settle one approval run by its id, whichever graph it belongs to. The
    /// owning graph must be `awaiting_approval`; it is moved to `paused` in
    /// the same transaction, exactly as `settle_graph_approval` does.
    pub fn settle_approval_run(
        &self,
        run_id: &str,
        approved: bool,
        comment: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<ApprovalRunOutcome> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let tx = conn.unchecked_transaction()?;
        let outcome = settle_approval_run_in_tx(&tx, run_id, approved, comment, now)?;
        if !matches!(
            outcome,
            ApprovalRunOutcome::Settled { .. } | ApprovalRunOutcome::SettledParked { .. }
        ) {
            return Ok(outcome);
        }
        tx.commit()?;
        drop(conn);
        self.notify_verdict_waiters();
        Ok(outcome)
    }
}
