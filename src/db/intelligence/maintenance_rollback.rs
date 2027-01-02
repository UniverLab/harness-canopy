//! Rollback of one applied maintenance run.
//!
//! A rollback restores every lifecycle the run captured, deletes the edges
//! it inserted and the nodes it created, and stamps the run `rolled_back`,
//! all in ONE transaction. It refuses, changing nothing, when the run is
//! unknown, not applied, or when a later applied run of the same project
//! touched a node or edge this run touched: history is never restored over
//! newer changes.

use std::collections::BTreeSet;

use anyhow::bail;
use rusqlite::{params, Connection, OptionalExtension};

use super::maintenance::{
    read_run, AddedEdge, MaintenanceRunRecord, PreImage, RunPreImage, RUN_APPLIED, RUN_COLUMNS,
    RUN_ROLLED_BACK,
};
use super::*;

/// Every node id and edge key one run touched.
#[derive(Debug, Default)]
struct Touched {
    nodes: BTreeSet<String>,
    edges: BTreeSet<(String, String, String)>,
}

impl Touched {
    /// Nodes: captured lifecycles, created nodes and both ends of every
    /// inserted edge. Edges: the (from, to, relation) key of each insert.
    fn of(pre: &RunPreImage) -> Self {
        let mut touched = Touched::default();
        touched.nodes.extend(pre.nodes.iter().map(|p| p.id.clone()));
        touched.nodes.extend(pre.created_nodes.iter().cloned());
        for edge in &pre.added_edges {
            touched.nodes.insert(edge.from.clone());
            touched.nodes.insert(edge.to.clone());
            touched.edges.insert(edge_key(edge));
        }
        touched
    }

    /// A description of the first node or edge both sides touched.
    fn overlap(&self, other: &Touched) -> Option<String> {
        if let Some(id) = self.nodes.intersection(&other.nodes).next() {
            return Some(format!("node '{id}'"));
        }
        self.edges
            .intersection(&other.edges)
            .next()
            .map(|(from, to, relation)| format!("edge {from} -{relation}-> {to}"))
    }
}

fn edge_key(edge: &AddedEdge) -> (String, String, String) {
    (edge.from.clone(), edge.to.clone(), edge.relation.clone())
}

fn get_run_on(conn: &Connection, run_id: &str) -> Result<Option<MaintenanceRunRecord>> {
    conn.query_row(
        &format!("SELECT {RUN_COLUMNS} FROM intelligence_maintenance_runs WHERE id = ?1"),
        params![run_id],
        read_run,
    )
    .optional()
    .map_err(Into::into)
}

/// Refuse unless the run is applied and has not been rolled back.
fn ensure_applied(run: &MaintenanceRunRecord) -> Result<()> {
    match run.status.as_str() {
        RUN_APPLIED => Ok(()),
        RUN_ROLLED_BACK => bail!("maintenance run '{}' is already rolled back", run.id),
        other => bail!(
            "maintenance run '{}' is not applied (status {other})",
            run.id
        ),
    }
}

/// Refuse when a later applied run of the same project touched a node or
/// edge this run touched. Rolled-back and rejected later runs do not block.
fn ensure_no_later_overlap(
    conn: &Connection,
    run: &MaintenanceRunRecord,
    touched: &Touched,
) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT id, pre_image_json FROM intelligence_maintenance_runs
          WHERE project_hash = ?1 AND status = ?2
            AND (created_at > ?3 OR (created_at = ?3 AND id > ?4))
          ORDER BY created_at, id",
    )?;
    let later = stmt.query_map(
        params![run.project_hash, RUN_APPLIED, run.created_at, run.id],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    )?;
    for row in later {
        let (later_id, pre_json) = row?;
        let pre: RunPreImage = serde_json::from_str(&pre_json)?;
        if let Some(what) = touched.overlap(&Touched::of(&pre)) {
            bail!(
                "cannot roll back maintenance run '{}': later applied run '{later_id}' also touched {what}; roll that run back first",
                run.id
            );
        }
    }
    Ok(())
}

fn delete_edge_on(conn: &Connection, edge: &AddedEdge) -> Result<()> {
    if edge.id != 0 {
        conn.execute(
            "DELETE FROM intelligence_edges WHERE id = ?1",
            params![edge.id],
        )?;
    } else {
        // Legacy rows predate stored edge ids: remove one matching row so a
        // pre-existing duplicate with the same key survives the rollback.
        conn.execute(
            "DELETE FROM intelligence_edges WHERE id IN
              (SELECT id FROM intelligence_edges
                WHERE from_node_id = ?1 AND to_node_id = ?2 AND relation = ?3
                LIMIT 1)",
            params![edge.from, edge.to, edge.relation],
        )?;
    }
    Ok(())
}

fn restore_lifecycle_on(conn: &Connection, node: &PreImage) -> Result<()> {
    conn.execute(
        "UPDATE intelligence_nodes SET lifecycle = ?1 WHERE id = ?2",
        params![node.lifecycle, node.id],
    )?;
    Ok(())
}

/// Undo the run's writes: edges first, then created nodes, then lifecycles.
fn restore_pre_image_on(conn: &Connection, pre: &RunPreImage) -> Result<()> {
    for edge in &pre.added_edges {
        delete_edge_on(conn, edge)?;
    }
    for id in &pre.created_nodes {
        conn.execute("DELETE FROM intelligence_nodes WHERE id = ?1", params![id])?;
    }
    for node in &pre.nodes {
        restore_lifecycle_on(conn, node)?;
    }
    Ok(())
}

fn rollback_on(conn: &Connection, run_id: &str, now: i64) -> Result<()> {
    let run =
        get_run_on(conn, run_id)?.ok_or_else(|| anyhow!("unknown maintenance run '{run_id}'"))?;
    ensure_applied(&run)?;
    let pre: RunPreImage = serde_json::from_str(&run.pre_image_json)?;
    ensure_no_later_overlap(conn, &run, &Touched::of(&pre))?;
    restore_pre_image_on(conn, &pre)?;
    conn.execute(
        "UPDATE intelligence_maintenance_runs SET status = ?1, rolled_back_at = ?2 WHERE id = ?3",
        params![RUN_ROLLED_BACK, now, run_id],
    )?;
    Ok(())
}

impl Database {
    /// Roll back one applied maintenance run in one transaction. Refuses,
    /// with nothing changed, when the run is unknown, already rolled back,
    /// not applied, or overlapped by a later applied run.
    pub fn maintenance_rollback(&self, run_id: &str, now: i64) -> Result<()> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let tx = conn.transaction()?;
        rollback_on(&tx, run_id, now)?;
        tx.commit()?;
        drop(conn);
        crate::db::gardener_state::note_gardener_touch();
        Ok(())
    }
}

#[cfg(test)]
impl Database {
    /// Every edge row as (from, to, relation), for asserting an exact restore.
    pub(crate) fn intelligence_edges_for_tests(&self) -> Vec<(String, String, String)> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT from_node_id, to_node_id, relation FROM intelligence_edges ORDER BY id",
            )
            .unwrap();
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    }
}
