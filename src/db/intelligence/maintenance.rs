//! Maintenance runs: read-only dry-run of a plan, atomic execution, and the
//! run log.
//!
//! Execution captures the pre-image first — lifecycles of every touched node,
//! ids of nodes it will create, and every edge it will insert — then applies
//! every operation and inserts the `applied` run row in ONE transaction.
//! A rejected run writes only its audit row and never touches a node or an
//! edge. A rollback (see `maintenance_rollback`) is the only write that edits
//! a run row, moving it to `rolled_back`. Nothing here deletes a row.

use anyhow::bail;
use rusqlite::{params, Connection};

use super::lifecycle::{ensure_supersede_allowed, node_on};
use super::*;
use crate::domain::maintenance_plan::{
    referenced_ids, validate_plan_shape, MaintenanceOp, MaintenancePlan,
};

/// Run status: the plan was applied in full.
pub const RUN_APPLIED: &str = "applied";
/// Run status: the reviewer did not approve the batch.
pub const RUN_REJECTED_REVIEW: &str = "rejected_review";
/// Run status: the dry-run found a violation; nothing was written.
pub const RUN_REJECTED_DRY_RUN: &str = "rejected_dry_run";
/// Run status: an applied run whose effects were undone by a rollback.
pub const RUN_ROLLED_BACK: &str = "rolled_back";
/// Run status: the review approved the plan; nothing is applied until an
/// operator confirms it.
pub const RUN_PROPOSED: &str = "proposed";
/// Run status: a proposal an operator dismissed; nothing was applied.
pub const RUN_DISMISSED: &str = "dismissed";
/// Kind of the structural node that stands for a project. No maintenance
/// operation may name one.
pub const PROJECT_KIND: &str = "project";

/// Columns read by [`read_run`], in its order.
pub(super) const RUN_COLUMNS: &str = "id, project_hash, trigger_reason, status, plan_json, verdict,
                    review_notes, diff_json, pre_image_json, created_at, rolled_back_at";

/// One row of `intelligence_maintenance_runs`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MaintenanceRunRecord {
    pub id: String,
    pub project_hash: String,
    pub trigger_reason: String,
    pub status: String,
    pub plan_json: String,
    pub verdict: String,
    pub review_notes: String,
    pub diff_json: String,
    pub pre_image_json: String,
    pub created_at: i64,
    /// Time of the rollback, `None` unless the run was rolled back.
    pub rolled_back_at: Option<i64>,
}

/// A node's lifecycle before the run touched it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PreImage {
    pub id: String,
    pub lifecycle: String,
}

/// An edge the run inserted.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AddedEdge {
    /// Row id of the inserted edge; `0` for runs recorded before ids were
    /// kept, which roll back by their (from, to, relation) key.
    #[serde(default)]
    pub id: i64,
    pub from: String,
    pub to: String,
    pub relation: String,
}

/// Everything a rollback needs: lifecycles to restore, created nodes to
/// remove and inserted edges to remove. Serialized as the run's
/// `pre_image_json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunPreImage {
    pub nodes: Vec<PreImage>,
    pub created_nodes: Vec<String>,
    pub added_edges: Vec<AddedEdge>,
}

/// Read-only verification: the plan has the required shape (four known
/// operations, allowed relations and kinds, non-empty rationales), every
/// referenced node exists, belongs to `project_hash` and is not a `project`
/// node, no supersede closes a replacement cycle, and no relation loops a
/// node onto itself. Any violation rejects the batch.
pub(crate) fn dry_run_on(
    conn: &Connection,
    project_hash: &str,
    plan: &MaintenancePlan,
) -> Result<()> {
    validate_plan_shape(plan)?;
    for id in referenced_ids(plan) {
        let node =
            node_on(conn, &id)?.ok_or_else(|| anyhow!("plan references missing node '{id}'"))?;
        if node.kind == PROJECT_KIND {
            bail!("plan references project node '{id}': maintenance never touches a project node");
        }
        if node.project_hash.as_deref() != Some(project_hash) {
            bail!("plan references node '{id}' from another project");
        }
    }
    for op in &plan.operations {
        check_op_on(conn, op)?;
    }
    Ok(())
}

/// Every node the plan names must be `active`: an archived or superseded
/// node cannot be proposed for change or confirmed.
fn ensure_plan_active_on(conn: &Connection, plan: &MaintenancePlan) -> Result<()> {
    for id in referenced_ids(plan) {
        if let Some(node) = node_on(conn, &id)? {
            if node.lifecycle != "active" {
                bail!(
                    "plan references node '{id}' that is {}, not active",
                    node.lifecycle
                );
            }
        }
    }
    Ok(())
}

fn check_op_on(conn: &Connection, op: &MaintenanceOp) -> Result<()> {
    match op {
        MaintenanceOp::Supersede { old_id, new_id, .. } => {
            let old = node_on(conn, old_id)?
                .ok_or_else(|| anyhow!("no intelligence node with id '{old_id}'"))?;
            let new = node_on(conn, new_id)?
                .ok_or_else(|| anyhow!("no intelligence node with id '{new_id}'"))?;
            ensure_supersede_allowed(conn, &old, &new)
        }
        MaintenanceOp::AddRelation { from_id, to_id, .. } if from_id == to_id => {
            bail!("add_relation cannot link '{from_id}' to itself")
        }
        _ => Ok(()),
    }
}

/// Record a node's lifecycle once, before the first mutation of the run.
fn capture_on(conn: &Connection, id: &str, pre: &mut RunPreImage) -> Result<()> {
    if pre.nodes.iter().any(|p| p.id == id) {
        return Ok(());
    }
    let node = node_on(conn, id)?.ok_or_else(|| anyhow!("no intelligence node with id '{id}'"))?;
    pre.nodes.push(PreImage {
        id: id.to_string(),
        lifecycle: node.lifecycle,
    });
    Ok(())
}

fn insert_edge_on(
    conn: &Connection,
    from: &str,
    to: &str,
    relation: &str,
    now: i64,
    pre: &mut RunPreImage,
) -> Result<()> {
    conn.execute(
        "INSERT INTO intelligence_edges (from_node_id, to_node_id, relation, weight, created_at)
         VALUES (?1, ?2, ?3, 1.0, ?4)",
        params![from, to, relation, now],
    )?;
    pre.added_edges.push(AddedEdge {
        id: conn.last_insert_rowid(),
        from: from.to_string(),
        to: to.to_string(),
        relation: relation.to_string(),
    });
    Ok(())
}

fn set_lifecycle_on(conn: &Connection, id: &str, lifecycle: &str) -> Result<()> {
    conn.execute(
        "UPDATE intelligence_nodes SET lifecycle = ?1 WHERE id = ?2",
        params![lifecycle, id],
    )?;
    Ok(())
}

/// Apply one compact: create the replacement, link each source to it and
/// archive the sources.
fn apply_compact_on(
    conn: &Connection,
    project_hash: &str,
    op: &MaintenanceOp,
    now: i64,
    pre: &mut RunPreImage,
) -> Result<String> {
    let MaintenanceOp::Compact {
        source_ids,
        replacement,
        ..
    } = op
    else {
        bail!("apply_compact_on called with a non-compact operation");
    };
    validate_knowledge_kind(&replacement.kind)?;
    let new_id = uuid::Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO intelligence_nodes
            (id, kind, status, title, body, metadata, project_hash, session_id, created_at, updated_at, lifecycle)
         VALUES (?1, ?2, 'noted', ?3, ?4, NULL, ?5, NULL, ?6, ?6, 'active')",
        params![
            new_id,
            replacement.kind,
            replacement.title,
            replacement.body,
            project_hash,
            now
        ],
    )?;
    pre.created_nodes.push(new_id.clone());
    for source in source_ids {
        capture_on(conn, source, pre)?;
        insert_edge_on(conn, source, &new_id, "evidence_for", now, pre)?;
        set_lifecycle_on(conn, source, "archived")?;
    }
    Ok(format!("compact: {} -> {new_id}", source_ids.join(",")))
}

/// Apply every operation in order, capturing pre-images first. Returns the
/// human-readable diff lines and the pre-image list.
fn apply_plan_on(
    conn: &Connection,
    project_hash: &str,
    plan: &MaintenancePlan,
    now: i64,
) -> Result<(Vec<String>, RunPreImage)> {
    let mut diff = Vec::new();
    let mut pre = RunPreImage {
        nodes: Vec::new(),
        created_nodes: Vec::new(),
        added_edges: Vec::new(),
    };
    for op in &plan.operations {
        let line = match op {
            MaintenanceOp::Compact { .. } => {
                apply_compact_on(conn, project_hash, op, now, &mut pre)?
            }
            MaintenanceOp::Supersede { old_id, new_id, .. } => {
                let old = node_on(conn, old_id)?
                    .ok_or_else(|| anyhow!("no intelligence node with id '{old_id}'"))?;
                let new = node_on(conn, new_id)?
                    .ok_or_else(|| anyhow!("no intelligence node with id '{new_id}'"))?;
                ensure_supersede_allowed(conn, &old, &new)?;
                capture_on(conn, old_id, &mut pre)?;
                insert_edge_on(conn, old_id, new_id, SUPERSEDED_BY_RELATION, now, &mut pre)?;
                set_lifecycle_on(conn, old_id, "superseded")?;
                format!("supersede: {old_id} -> {new_id}")
            }
            MaintenanceOp::Archive { id, .. } => {
                capture_on(conn, id, &mut pre)?;
                set_lifecycle_on(conn, id, "archived")?;
                format!("archive: {id}")
            }
            MaintenanceOp::AddRelation {
                from_id,
                to_id,
                relation,
                ..
            } => {
                insert_edge_on(conn, from_id, to_id, relation, now, &mut pre)?;
                format!("relate: {from_id} -{relation}-> {to_id}")
            }
        };
        diff.push(line);
    }
    Ok((diff, pre))
}

fn insert_run_on(conn: &Connection, run: &MaintenanceRunRecord) -> Result<()> {
    conn.execute(
        "INSERT INTO intelligence_maintenance_runs
            (id, project_hash, trigger_reason, status, plan_json, verdict, review_notes, diff_json, pre_image_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            run.id,
            run.project_hash,
            run.trigger_reason,
            run.status,
            run.plan_json,
            run.verdict,
            run.review_notes,
            run.diff_json,
            run.pre_image_json,
            run.created_at
        ],
    )?;
    Ok(())
}

fn join_notes<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    parts
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn read_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<MaintenanceRunRecord> {
    Ok(MaintenanceRunRecord {
        id: row.get(0)?,
        project_hash: row.get(1)?,
        trigger_reason: row.get(2)?,
        status: row.get(3)?,
        plan_json: row.get(4)?,
        verdict: row.get(5)?,
        review_notes: row.get(6)?,
        diff_json: row.get(7)?,
        pre_image_json: row.get(8)?,
        created_at: row.get(9)?,
        rolled_back_at: row.get(10)?,
    })
}

impl Database {
    /// Dry-run a plan against the live graph without writing anything.
    pub fn maintenance_dry_run(&self, project_hash: &str, plan: &MaintenancePlan) -> Result<()> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        dry_run_on(&conn, project_hash, plan)?;
        ensure_plan_active_on(&conn, plan)
    }

    /// The one apply path. Applies a `proposed` run in one transaction: claim
    /// it (`status = 'proposed'` only), dry-run the stored plan against the
    /// live graph, refuse a plan that names a node edited after the run was
    /// created, then apply every operation, store the diff and pre-image and
    /// set the run `applied`. A failed check records `rejected_dry_run` and
    /// changes nothing; any other status is an error. Returns the project hash.
    pub fn maintenance_execute(&self, run_id: &str, now_secs: i64) -> Result<String> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let project_hash = execute_proposed(&mut conn, run_id, now_secs)?;
        drop(conn);
        crate::db::gardener_state::note_gardener_touch();
        Ok(project_hash)
    }

    /// Confirm a `proposed` run: [`Self::maintenance_execute`], then refresh
    /// the project's light snapshot. Any other status, or a failed check, is
    /// an error, so a second confirm or a confirm racing a dismiss cannot
    /// both succeed.
    pub fn maintenance_confirm(&self, run_id: &str, now_secs: i64) -> Result<()> {
        let project_hash = self.maintenance_execute(run_id, now_secs)?;
        if let Err(e) = self.refresh_light_snapshot(&project_hash, now_secs) {
            tracing::warn!("light snapshot refresh after maintenance confirm: {e:#}");
        }
        Ok(())
    }

    /// Dismiss a `proposed` run: nothing is applied and the run is kept in
    /// the log as `dismissed`. Any other status is refused.
    pub fn maintenance_dismiss(&self, run_id: &str) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        claim_proposed_on(&conn, run_id, RUN_DISMISSED)
    }

    /// Append a run row without touching any node or edge (rejections).
    pub fn record_maintenance_run(&self, run: &MaintenanceRunRecord) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        insert_run_on(&conn, run)
    }

    /// Project hashes that own at least one active node, for the trigger.
    pub fn maintenance_projects(&self) -> Result<Vec<String>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let mut stmt = conn.prepare(
            "SELECT DISTINCT project_hash FROM intelligence_nodes
              WHERE lifecycle = 'active' AND project_hash IS NOT NULL
              ORDER BY project_hash",
        )?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        rows.collect::<rusqlite::Result<Vec<String>>>()
            .map_err(Into::into)
    }

    /// Every run recorded for `project_hash`, newest first.
    pub fn list_maintenance_runs(&self, project_hash: &str) -> Result<Vec<MaintenanceRunRecord>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {RUN_COLUMNS}
             FROM intelligence_maintenance_runs
             WHERE project_hash = ?1
             ORDER BY created_at DESC, id DESC"
        ))?;
        let rows = stmt.query_map(params![project_hash], read_run)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// Active nodes of one project, newest first, no row limit. Read-only.
    pub fn list_project_active_nodes(
        &self,
        project_hash: &str,
    ) -> Result<Vec<IntelligenceNodeRecord>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let mut stmt = conn.prepare(
            "SELECT id, kind, status, title, body, metadata, project_hash, session_id, created_at, updated_at, lifecycle
             FROM intelligence_nodes
             WHERE project_hash = ?1 AND lifecycle = 'active'
             ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map(params![project_hash], Self::read_intelligence_node)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }
}

/// The apply transaction, inside the connection lock. Returns the project
/// hash of the applied run. A failed check is recorded as `rejected_dry_run`
/// after the transaction is dropped, and returned as an error.
fn execute_proposed(conn: &mut Connection, run_id: &str, now: i64) -> Result<String> {
    let tx = conn.transaction()?;
    claim_proposed_on(&tx, run_id, RUN_APPLIED)?;
    let run = read_run_on(&tx, run_id)?;
    let plan: MaintenancePlan = serde_json::from_str(&run.plan_json)?;
    if let Err(failure) = check_confirmable_on(&tx, &run, &plan) {
        drop(tx);
        let text = join_notes([run.review_notes.as_str(), &failure.to_string()]);
        reject_proposed_on(conn, run_id, &text)?;
        return Err(anyhow!("{text}"));
    }
    let (diff, pre) = apply_plan_on(&tx, &run.project_hash, &plan, now)?;
    tx.execute(
        "UPDATE intelligence_maintenance_runs
            SET diff_json = ?1, pre_image_json = ?2
          WHERE id = ?3",
        params![
            serde_json::to_string(&diff)?,
            serde_json::to_string(&pre)?,
            run_id
        ],
    )?;
    tx.commit()?;
    Ok(run.project_hash)
}

/// The dry run against the live graph, then the staleness check.
fn check_confirmable_on(
    conn: &Connection,
    run: &MaintenanceRunRecord,
    plan: &MaintenancePlan,
) -> Result<()> {
    dry_run_on(conn, &run.project_hash, plan)?;
    ensure_plan_active_on(conn, plan)?;
    ensure_unchanged_since_on(conn, plan, run.created_at)
}

/// Refuse when a node the plan names was edited after the review approved
/// it. `content_touched_at` is in milliseconds, so the cut-off is the start of
/// the second after the run's `created_at`: a node written in the same second
/// as the proposal is still the reviewed content.
fn ensure_unchanged_since_on(
    conn: &Connection,
    plan: &MaintenancePlan,
    created_at: i64,
) -> Result<()> {
    let cutoff = (created_at + 1) * 1000;
    for id in referenced_ids(plan) {
        let touched: i64 = conn.query_row(
            "SELECT content_touched_at FROM intelligence_nodes WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )?;
        if touched >= cutoff {
            bail!(
                "plan names node '{id}', which changed after the review; the plan was not applied"
            );
        }
    }
    Ok(())
}

/// Move a `proposed` run to `to`. Any other status, or no run, is an error
/// that names the run's current status.
fn claim_proposed_on(conn: &Connection, run_id: &str, to: &str) -> Result<()> {
    let changed = conn.execute(
        "UPDATE intelligence_maintenance_runs SET status = ?1
          WHERE id = ?2 AND status = ?3",
        params![to, run_id, RUN_PROPOSED],
    )?;
    if changed == 1 {
        return Ok(());
    }
    match conn.query_row(
        "SELECT status FROM intelligence_maintenance_runs WHERE id = ?1",
        params![run_id],
        |row| row.get::<_, String>(0),
    ) {
        Ok(status) => bail!("run '{run_id}' is {status}, not proposed"),
        Err(_) => bail!("no maintenance run '{run_id}'"),
    }
}

/// Mark a proposed run rejected at confirmation, keeping its notes.
fn reject_proposed_on(conn: &Connection, run_id: &str, notes: &str) -> Result<()> {
    conn.execute(
        "UPDATE intelligence_maintenance_runs SET status = ?1, review_notes = ?2
          WHERE id = ?3 AND status = ?4",
        params![RUN_REJECTED_DRY_RUN, notes, run_id, RUN_PROPOSED],
    )?;
    Ok(())
}

fn read_run_on(conn: &Connection, run_id: &str) -> Result<MaintenanceRunRecord> {
    conn.query_row(
        &format!("SELECT {RUN_COLUMNS} FROM intelligence_maintenance_runs WHERE id = ?1"),
        params![run_id],
        read_run,
    )
    .map_err(Into::into)
}

#[cfg(test)]
impl Database {
    /// Number of edge rows, for asserting that a rejected run mutated nothing.
    pub(crate) fn intelligence_edge_count_for_tests(&self) -> i64 {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT COUNT(*) FROM intelligence_edges", [], |row| {
            row.get(0)
        })
        .unwrap()
    }

    /// Stamp a node's `content_touched_at`, to simulate an edit after a proposal.
    pub(crate) fn set_content_touched_at_for_tests(&self, id: &str, millis: i64) {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE intelligence_nodes SET content_touched_at = ?1 WHERE id = ?2",
            params![millis, id],
        )
        .unwrap();
    }
}
