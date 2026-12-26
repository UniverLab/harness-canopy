//! Pinned ordering for `scope: light`.
//!
//! A snapshot holds, per project, the top [`LIGHT_PER_KIND`] active nodes of
//! each [`LIGHT_KINDS`] kind, ranked by hits in the last 30 days, then most
//! recent update, then id. It is recomputed only when a gardener run applies
//! or when `refresh-light-cache` runs. Reads return the stored order, so new
//! queries never reshuffle a light context until the next refresh.

use rusqlite::{params, OptionalExtension};

use super::telemetry::{recent_hit_counts, RETENTION_SECS};
use super::*;

/// Kinds pinned by the light snapshot.
pub const LIGHT_KINDS: &[&str] = &["fact", "pattern"];
/// Nodes pinned per kind and project.
pub const LIGHT_PER_KIND: usize = 20;

/// Stored in order: position first, then kind, so the best node of each kind
/// comes before the second best of either.
const SNAPSHOT_ORDER: &str = "position ASC, kind ASC";

impl Database {
    /// Recompute the snapshot for `project_hash` and replace the stored rows
    /// in one transaction. Returns the number of nodes now pinned.
    pub fn refresh_light_snapshot(&self, project_hash: &str, now: i64) -> Result<usize> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let hits = recent_hit_counts(&conn, project_hash, now - RETENTION_SECS)?;
        let picked = pick_light_nodes(&conn, project_hash, &hits)?;
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM intelligence_light_snapshot WHERE project_hash = ?1",
            params![project_hash],
        )?;
        let mut pinned = 0;
        for (kind, ids) in &picked {
            for (position, id) in ids.iter().enumerate() {
                tx.execute(
                    "INSERT INTO intelligence_light_snapshot (project_hash, kind, position, node_id)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![project_hash, kind, position as i64, id],
                )?;
                pinned += 1;
            }
        }
        tx.commit()?;
        Ok(pinned)
    }

    /// Pinned light knowledge for one project: stored order, non-active
    /// nodes skipped without reordering the rest, at most `limit` rows. A
    /// project with no snapshot gets one computed and stored first.
    pub fn list_pinned_light_knowledge(
        &self,
        project_hash: &str,
        limit: usize,
        now: i64,
    ) -> Result<Vec<IntelligenceNodeRecord>> {
        let mut ids = self.light_snapshot_ids(project_hash)?;
        if ids.is_empty() {
            self.refresh_light_snapshot(project_hash, now)?;
            ids = self.light_snapshot_ids(project_hash)?;
        }
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let mut stmt = conn.prepare(
            "SELECT id, kind, status, title, body, metadata, project_hash, session_id, created_at, updated_at, lifecycle
             FROM intelligence_nodes WHERE id = ?1 AND lifecycle = 'active'",
        )?;
        let mut out = Vec::new();
        for id in ids {
            if out.len() >= limit {
                break;
            }
            if let Some(node) = stmt
                .query_row(params![id], Self::read_intelligence_node)
                .optional()?
            {
                out.push(node);
            }
        }
        Ok(out)
    }

    /// Node ids of the stored snapshot for `project_hash`, in pinned order.
    fn light_snapshot_ids(&self, project_hash: &str) -> Result<Vec<String>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let mut stmt = conn.prepare(&format!(
            "SELECT node_id FROM intelligence_light_snapshot
             WHERE project_hash = ?1 ORDER BY {SNAPSHOT_ORDER}"
        ))?;
        let rows = stmt.query_map(params![project_hash], |row| row.get::<_, String>(0))?;
        Ok(rows.filter_map(|row| row.ok()).collect())
    }
}

/// Per kind, the best [`LIGHT_PER_KIND`] active nodes: hits desc, then
/// `updated_at` desc, then id asc.
fn pick_light_nodes(
    conn: &rusqlite::Connection,
    project_hash: &str,
    hits: &HashMap<String, usize>,
) -> Result<Vec<(&'static str, Vec<String>)>> {
    let mut stmt = conn.prepare(
        "SELECT id, kind, updated_at FROM intelligence_nodes
         WHERE project_hash = ?1 AND lifecycle = 'active' AND kind IN ('fact', 'pattern')",
    )?;
    let rows: Vec<(String, String, i64)> = stmt
        .query_map(params![project_hash], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?
        .filter_map(|row| row.ok())
        .collect();
    let mut picked = Vec::new();
    for kind in LIGHT_KINDS {
        let mut of_kind: Vec<&(String, String, i64)> =
            rows.iter().filter(|row| row.1 == *kind).collect();
        of_kind.sort_by(|a, b| {
            let hits_a = hits.get(&a.0).copied().unwrap_or(0);
            let hits_b = hits.get(&b.0).copied().unwrap_or(0);
            hits_b.cmp(&hits_a).then(b.2.cmp(&a.2)).then(a.0.cmp(&b.0))
        });
        let ids = of_kind
            .into_iter()
            .take(LIGHT_PER_KIND)
            .map(|row| row.0.clone())
            .collect();
        picked.push((*kind, ids));
    }
    Ok(picked)
}

#[cfg(test)]
#[path = "light_snapshot_tests.rs"]
mod tests;
