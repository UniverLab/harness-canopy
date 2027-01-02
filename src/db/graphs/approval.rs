//! Human approval gate persistence: the pending-approval read and the
//! atomic settle used by `graph_control approve`/`reject` (and the CLI
//! verbs that delegate to them). Split out of `graphs.rs` to keep every
//! production file within the file-size gate.
use anyhow::{anyhow, Result};
use chrono::{DateTime, Utc};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

use crate::db::Database;
use crate::domain::graphs::{GraphRunStatus, GraphStatus};

/// The pending human decision for a graph parked in `awaiting_approval`.
/// `prompt`/`artifacts`/`requested_at` are the rendered values the engine
/// stored in the waiting run's `output` JSON.
#[derive(Debug, Clone)]
pub struct PendingApproval {
    pub run_id: String,
    pub node_id: String,
    pub node_name: String,
    pub spec_id: String,
    pub prompt: String,
    pub artifacts: Vec<String>,
    pub requested_at: DateTime<Utc>,
}

/// Result of [`Database::settle_graph_approval`]. The `NotAwaitingApproval`
/// arm carries the status actually observed inside the transaction so a
/// duplicate or racing approve/reject can never settle twice.
#[derive(Debug, Clone)]
pub enum ApprovalSettleOutcome {
    Settled(PendingApproval),
    NotFound,
    NotAwaitingApproval(GraphStatus),
    NoPendingRun,
}

/// Columns shared by the pending-approval lookups: the waiting run row plus
/// its node's name, restricted to `approval`-kind nodes.
const PENDING_APPROVAL_SELECT: &str =
    "SELECT r.id, r.node_id, r.spec_id, r.output, r.started_at, n.name
     FROM graph_runs r
     JOIN graph_nodes n ON n.id = r.node_id
     WHERE r.graph_id = ?1 AND r.status = 'waiting' AND n.kind = 'approval'
     ORDER BY r.started_at DESC, r.rowid DESC
     LIMIT 1";

fn pending_from_row(
    run_id: String,
    node_id: String,
    spec_id: String,
    output: Option<String>,
    started_at: DateTime<Utc>,
    node_name: String,
) -> PendingApproval {
    let output: Option<Value> = output.and_then(|raw| serde_json::from_str(&raw).ok());
    let prompt = output
        .as_ref()
        .and_then(|v| v.get("prompt"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let artifacts = output
        .as_ref()
        .and_then(|v| v.get("artifacts"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let requested_at = output
        .as_ref()
        .and_then(|v| v.get("requested_at"))
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or(started_at);
    PendingApproval {
        run_id,
        node_id,
        node_name,
        spec_id,
        prompt,
        artifacts,
        requested_at,
    }
}

fn query_pending_approval(
    conn: &rusqlite::Connection,
    graph_id: &str,
) -> Result<Option<PendingApproval>> {
    let row = conn
        .query_row(PENDING_APPROVAL_SELECT, params![graph_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, String>(5)?,
            ))
        })
        .optional()?;
    Ok(row.map(
        |(run_id, node_id, spec_id, output, started_at, node_name)| {
            pending_from_row(
                run_id,
                node_id,
                spec_id,
                output,
                crate::db::graphs::from_timestamp(started_at)
                    .unwrap_or(DateTime::<Utc>::UNIX_EPOCH),
                node_name,
            )
        },
    ))
}

impl Database {
    /// The pending approval for a graph currently in `awaiting_approval`, or
    /// `None` when the graph is in any other status (or has no waiting
    /// approval run). Read-only; used by `graph get`/`graph list`.
    pub fn pending_approval_for_graph(&self, graph_id: &str) -> Result<Option<PendingApproval>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let status: Option<String> = conn
            .query_row(
                "SELECT status FROM graphs WHERE id = ?1",
                params![graph_id],
                |row| row.get(0),
            )
            .optional()?;
        match status.as_deref() {
            Some(s) if GraphStatus::from_str(s) == GraphStatus::AwaitingApproval => {}
            _ => return Ok(None),
        }
        query_pending_approval(&conn, graph_id)
    }

    /// Finalize every waiting approval run under `graph_id` as
    /// `Interrupted`. Called by `reset_graph` before its in-flight guard:
    /// a `waiting` approval run is parked, not executing, so it must not
    /// trip the `InFlight` refusal — but it must not survive the reset as
    /// a live-looking wait either.
    pub fn interrupt_pending_approval_runs(&self, graph_id: &str) -> Result<usize> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let rows = conn.execute(
            "UPDATE graph_runs
             SET status = 'interrupted',
                 output = json_object('kind', 'approval', 'state', 'interrupted',
                                      'reason', 'graph reset'),
                 completed_at = ?2,
                 pid = NULL
             WHERE graph_id = ?1 AND status = 'waiting'
               AND node_id IN (SELECT id FROM graph_nodes WHERE kind = 'approval')",
            params![graph_id, Utc::now().timestamp()],
        )?;
        Ok(rows)
    }

    /// Atomically settle a pending approval: approve (`Pass`) or reject
    /// (`Fail`) the waiting run with the decision JSON, then move the graph
    /// `awaiting_approval` → `paused` so `resume_background` can claim it
    /// cleanly. The whole check-and-set runs in one transaction: a second
    /// concurrent call observes `paused` (or whatever the first left) and
    /// gets `NotAwaitingApproval`, never a double-settle.
    pub fn settle_graph_approval(
        &self,
        graph_id: &str,
        approved: bool,
        comment: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<ApprovalSettleOutcome> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let tx = conn.unchecked_transaction()?;

        let status: Option<String> = tx
            .query_row(
                "SELECT status FROM graphs WHERE id = ?1",
                params![graph_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(status) = status else {
            return Ok(ApprovalSettleOutcome::NotFound);
        };
        let status = GraphStatus::from_str(&status);
        if status != GraphStatus::AwaitingApproval {
            return Ok(ApprovalSettleOutcome::NotAwaitingApproval(status));
        }
        let Some(pending) = query_pending_approval(&tx, graph_id)? else {
            return Ok(ApprovalSettleOutcome::NoPendingRun);
        };
        let RunSettle::Settled {
            pending: settled, ..
        } = settle_run_in_tx(&tx, &pending.run_id, approved, comment, now)?
        else {
            return Ok(ApprovalSettleOutcome::NoPendingRun);
        };
        tx.commit()?;
        drop(conn);
        // The settled run row now carries a Pass/Fail verdict: wake any
        // parked `VerdictWatch` waiter at once instead of on its next poll.
        self.notify_verdict_waiters();
        Ok(ApprovalSettleOutcome::Settled(settled))
    }
}

/// One approval run as the settle path reads it: its graph, its row status
/// and the `state` key of its output JSON.
pub(super) struct ApprovalRunRow {
    pub graph_id: String,
    pub status: String,
    pub state: Option<String>,
    pub pending: PendingApproval,
}

/// The approval run `run_id` of an `approval`-kind node, or `None` when no
/// such run exists.
pub(super) fn load_approval_run(
    conn: &rusqlite::Connection,
    run_id: &str,
) -> Result<Option<ApprovalRunRow>> {
    let row = conn
        .query_row(
            "SELECT r.graph_id, r.node_id, r.spec_id, r.output, r.started_at, n.name, r.status
             FROM graph_runs r
             JOIN graph_nodes n ON n.id = r.node_id
             WHERE r.id = ?1 AND n.kind = 'approval'",
            params![run_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                ))
            },
        )
        .optional()?;
    Ok(row.map(
        |(graph_id, node_id, spec_id, output, started_at, node_name, status)| {
            let state = output
                .as_deref()
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                .and_then(|v| v.get("state").and_then(Value::as_str).map(str::to_string));
            let pending = pending_from_row(
                run_id.to_string(),
                node_id,
                spec_id,
                output,
                crate::db::graphs::from_timestamp(started_at)
                    .unwrap_or(DateTime::<Utc>::UNIX_EPOCH),
                node_name,
            );
            ApprovalRunRow {
                graph_id,
                status,
                state,
                pending,
            }
        },
    ))
}

/// What [`settle_run_in_tx`] did with one approval run.
pub(super) enum RunSettle {
    Settled {
        graph_id: String,
        pending: PendingApproval,
    },
    AlreadyDecided(String),
    NotWaiting,
    Missing,
}

/// Settle the approval run `run_id` inside the caller's transaction: write
/// the decision JSON, the Pass/Fail row status and `completed_at`, and move
/// its graph `awaiting_approval` → `paused`. Writes nothing unless the run
/// is a `waiting` approval whose state is still undecided.
pub(super) fn settle_run_in_tx(
    conn: &rusqlite::Connection,
    run_id: &str,
    approved: bool,
    comment: Option<&str>,
    now: DateTime<Utc>,
) -> Result<RunSettle> {
    let Some(run) = load_approval_run(conn, run_id)? else {
        return Ok(RunSettle::Missing);
    };
    if let Some(state) = run
        .state
        .as_deref()
        .filter(|state| matches!(*state, "approved" | "rejected"))
    {
        return Ok(RunSettle::AlreadyDecided(state.to_string()));
    }
    if run.status != "waiting" {
        return Ok(RunSettle::NotWaiting);
    }
    let pending = run.pending;
    let decision = if approved { "approved" } else { "rejected" };
    let settled_output = json!({
        "kind": "approval",
        "state": decision,
        "decision": decision,
        "prompt": pending.prompt,
        "artifacts": pending.artifacts,
        "comment": comment,
        "requested_at": pending.requested_at.to_rfc3339(),
        "decided_at": now.to_rfc3339(),
    });
    let run_status = if approved {
        GraphRunStatus::Pass
    } else {
        GraphRunStatus::Fail
    };
    conn.execute(
        "UPDATE graph_runs
         SET status = ?1, output = ?2, completed_at = ?3, pid = NULL
         WHERE id = ?4 AND status = 'waiting'",
        params![
            run_status.as_str(),
            serde_json::to_string(&settled_output)?,
            now.timestamp(),
            run_id,
        ],
    )?;
    conn.execute(
        "UPDATE graphs SET status = ?1 WHERE id = ?2 AND status = 'awaiting_approval'",
        params![GraphStatus::Paused.as_str(), run.graph_id],
    )?;
    Ok(RunSettle::Settled {
        graph_id: run.graph_id,
        pending,
    })
}
