use std::sync::{Arc, OnceLock};

use anyhow::Result;
use rusqlite::Connection;

use super::Database;

/// Wake channel for the gardener worker: the intelligence upsert path
/// calls [`note_gardener_touch`] after every successful write, and the
/// maintenance worker (`graph_engine::maintenance`) waits on
/// [`gardener_touch_notify`]. Lives here (not in the engine) so the db
/// layer never calls up into `graph_engine`: the rag search-action example
/// compiles this module into a mini-crate without a `graph_engine`
/// module, where any `crate::graph_engine` path would fail to resolve.
static GARDENER_TOUCH: OnceLock<Arc<tokio::sync::Notify>> = OnceLock::new();

/// The notify the maintenance worker waits on.
pub fn gardener_touch_notify() -> Arc<tokio::sync::Notify> {
    GARDENER_TOUCH
        .get_or_init(|| Arc::new(tokio::sync::Notify::new()))
        .clone()
}

/// Called from the intelligence upsert path after a successful write so
/// a volume-triggered pass can wake without waiting for the daily tick.
pub fn note_gardener_touch() {
    gardener_touch_notify().notify_one();
}

/// One legacy gardener proposal, written before the gardener was retired.
/// Nothing writes this table any more; the maintenance proposals
/// (`intelligence_maintenance_runs`) are the ones that apply.
#[derive(Debug, Clone)]
pub struct GardenerProposal {
    pub id: i64,
    pub kind: String,
    pub node_ids: Vec<String>,
    pub rationale: String,
    pub confirmed: bool,
}

impl Database {
    /// Create the gardener tables (fresh databases and migrations alike).
    pub(in crate::db) fn migrate_gardener_tables(conn: &Connection) -> Result<()> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS gardener_state (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                last_pass_at INTEGER NOT NULL DEFAULT 0,
                seen_touched_at INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS gardener_proposals (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                created_at INTEGER NOT NULL,
                kind TEXT NOT NULL,
                node_ids TEXT NOT NULL DEFAULT '[]',
                rationale TEXT NOT NULL DEFAULT '',
                confirmed INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_gardener_proposals_unconfirmed
                ON gardener_proposals(confirmed, id);",
        )
        .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;
        Ok(())
    }

    /// Proposals awaiting confirmation, oldest first.
    #[cfg(test)]
    pub fn list_unconfirmed_proposals(&self) -> Result<Vec<GardenerProposal>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow::anyhow!("Lock poisoned: {}", e))?;
        let mut stmt = conn.prepare(
            "SELECT id, created_at, kind, node_ids, rationale, confirmed
             FROM gardener_proposals WHERE confirmed = 0 ORDER BY id ASC",
        )?;
        Self::collect_proposals(&mut stmt)
    }

    /// Recent proposals with their confirmation state, newest first —
    /// what the advisor cites when a confirmed legacy proposal applies.
    pub fn list_recent_proposals(&self, limit: i64) -> Result<Vec<GardenerProposal>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow::anyhow!("Lock poisoned: {}", e))?;
        let mut stmt = conn.prepare(
            "SELECT id, created_at, kind, node_ids, rationale, confirmed
             FROM gardener_proposals ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(rusqlite::params![limit.max(1)], |row| {
            Self::read_proposal(row)
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(anyhow::Error::from)
    }

    /// Seed a legacy proposal row for tests of the readers that still cite
    /// confirmed legacy proposals. Nothing in production writes the table.
    #[cfg(test)]
    pub(crate) fn seed_legacy_gardener_proposal(
        &self,
        kind: &str,
        node_ids: &[String],
        rationale: &str,
        confirmed: bool,
    ) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow::anyhow!("Lock poisoned: {}", e))?;
        conn.execute(
            "INSERT INTO gardener_proposals (created_at, kind, node_ids, rationale, confirmed)
             VALUES (1, ?1, ?2, ?3, ?4)",
            rusqlite::params![
                kind,
                serde_json::to_string(node_ids).unwrap_or_else(|_| "[]".to_string()),
                rationale,
                i64::from(confirmed),
            ],
        )?;
        Ok(())
    }

    #[cfg(test)]
    fn collect_proposals(stmt: &mut rusqlite::Statement<'_>) -> Result<Vec<GardenerProposal>> {
        let rows = stmt.query_map([], Self::read_proposal)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(anyhow::Error::from)
    }

    fn read_proposal(row: &rusqlite::Row<'_>) -> rusqlite::Result<GardenerProposal> {
        let node_ids_raw: String = row.get(3)?;
        let node_ids: Vec<String> = serde_json::from_str(&node_ids_raw).unwrap_or_default();
        Ok(GardenerProposal {
            id: row.get(0)?,
            kind: row.get(2)?,
            node_ids,
            rationale: row.get(4)?,
            confirmed: row.get::<_, i64>(5)? != 0,
        })
    }
}
