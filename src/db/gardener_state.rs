use std::sync::{Arc, OnceLock};

use anyhow::Result;
use rusqlite::Connection;

use super::Database;

/// Wake channel for the gardener worker: the intelligence upsert path
/// calls [`note_gardener_touch`] after every successful write, and the
/// background worker in `graph_engine::gardener` waits on
/// [`gardener_touch_notify`]. Lives here (not in the engine) so the db
/// layer never calls up into `graph_engine`: the rag search-action example
/// compiles this module into a mini-crate without a `graph_engine`
/// module, where any `crate::graph_engine` path would fail to resolve.
static GARDENER_TOUCH: OnceLock<Arc<tokio::sync::Notify>> = OnceLock::new();

/// The notify the gardener worker waits on.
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

/// One recorded gardener proposal: prune, merge or repair candidates the
/// pass found. Nothing is ever deleted from a proposal row — deletion only
/// happens through [`Database::confirm_gardener_proposal`], which flips the
/// recorded `confirmed` flag first.
#[derive(Debug, Clone)]
pub struct GardenerProposal {
    pub id: i64,
    pub created_at: i64,
    pub kind: String,
    pub node_ids: Vec<String>,
    pub rationale: String,
    pub confirmed: bool,
}

/// One node as the gardener pass scans it: identity plus the fields the
/// duplicate/merge/repair match runs on. Bodies stay bounded by the pass,
/// which only normalizes and compares them.
#[derive(Debug, Clone)]
pub struct GardenerNode {
    pub id: String,
    pub title: String,
    pub body: String,
}

/// Watermark of the last gardener pass: when it ran (`last_pass_at`,
/// seconds) and how far the node stream had been seen
/// (`seen_touched_at`, millis, the unit of `content_touched_at`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GardenerState {
    pub last_pass_at: i64,
    pub seen_touched_at: i64,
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

    /// The last-pass watermark, or zeros when no pass ever ran.
    pub fn get_gardener_state(&self) -> Result<GardenerState> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow::anyhow!("Lock poisoned: {}", e))?;
        Self::get_gardener_state_on(&conn)
    }

    pub(super) fn get_gardener_state_on(conn: &Connection) -> Result<GardenerState> {
        let state: Option<(i64, i64)> = conn
            .query_row(
                "SELECT last_pass_at, seen_touched_at FROM gardener_state WHERE id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map(Some)
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(other),
            })?;
        Ok(state
            .map(|(last_pass_at, seen_touched_at)| GardenerState {
                last_pass_at,
                seen_touched_at,
            })
            .unwrap_or(GardenerState {
                last_pass_at: 0,
                seen_touched_at: 0,
            }))
    }

    /// Record a completed pass: when it ran and how far the node stream had
    /// been seen. Upsert on the singleton row.
    pub fn set_gardener_state(&self, state: GardenerState) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow::anyhow!("Lock poisoned: {}", e))?;
        conn.execute(
            "INSERT INTO gardener_state (id, last_pass_at, seen_touched_at)
             VALUES (1, ?1, ?2)
             ON CONFLICT(id) DO UPDATE SET last_pass_at = ?1, seen_touched_at = ?2",
            rusqlite::params![state.last_pass_at, state.seen_touched_at],
        )?;
        Ok(())
    }

    /// Nodes created or changed after the `seen_touched_at` watermark,
    /// measured on `content_touched_at` (millis) — never `updated_at`
    /// (seconds), so rapid successive touches are not lost to truncation.
    pub fn count_changed_since(&self, seen_touched_at: i64) -> Result<u64> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow::anyhow!("Lock poisoned: {}", e))?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM intelligence_nodes WHERE content_touched_at > ?1",
            rusqlite::params![seen_touched_at],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as u64)
    }

    /// Every node the pass scans, ordered by id for deterministic grouping.
    pub fn list_gardener_nodes(&self) -> Result<Vec<GardenerNode>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow::anyhow!("Lock poisoned: {}", e))?;
        let mut stmt =
            conn.prepare("SELECT id, title, body FROM intelligence_nodes ORDER BY id ASC")?;
        let rows = stmt.query_map([], |row| {
            Ok(GardenerNode {
                id: row.get(0)?,
                title: row.get(1)?,
                body: row.get(2)?,
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(anyhow::Error::from)
    }

    /// The high-water mark of the node stream, in `content_touched_at`
    /// millis: the watermark a finished pass records as seen.
    pub fn max_content_touched(&self) -> Result<i64> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow::anyhow!("Lock poisoned: {}", e))?;
        let max: Option<i64> = conn.query_row(
            "SELECT MAX(content_touched_at) FROM intelligence_nodes",
            [],
            |row| row.get(0),
        )?;
        Ok(max.unwrap_or(0))
    }

    /// Insert one proposal row and return its id. The pass never deletes.
    pub fn insert_gardener_proposal(
        &self,
        kind: &str,
        node_ids: &[String],
        rationale: &str,
        now_secs: i64,
    ) -> Result<i64> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow::anyhow!("Lock poisoned: {}", e))?;
        conn.execute(
            "INSERT INTO gardener_proposals (created_at, kind, node_ids, rationale)
             VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![
                now_secs,
                kind,
                serde_json::to_string(node_ids).unwrap_or_else(|_| "[]".to_string()),
                rationale,
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Proposals awaiting confirmation, oldest first.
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
    /// what the manual command prints so an operator sees pending and
    /// confirmed side by side.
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
            created_at: row.get(1)?,
            kind: row.get(2)?,
            node_ids,
            rationale: row.get(4)?,
            confirmed: row.get::<_, i64>(5)? != 0,
        })
    }

    /// Record confirmation of a proposal. Returns `true` when the row
    /// existed and was flipped; the actual prune/merge/repair the
    /// confirmation authorizes happens outside this call, never inside.
    pub fn confirm_gardener_proposal(&self, id: i64) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow::anyhow!("Lock poisoned: {}", e))?;
        let changed = conn.execute(
            "UPDATE gardener_proposals SET confirmed = 1 WHERE id = ?1 AND confirmed = 0",
            rusqlite::params![id],
        )?;
        Ok(changed > 0)
    }
}
