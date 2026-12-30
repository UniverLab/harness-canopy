//! Per-graph FIFO idea queue schema (`graph_ideas`).
use anyhow::Result;
use rusqlite::Connection;

use super::super::Database;

impl Database {
    /// Create the `graph_ideas` table and its position index, idempotently.
    /// Called from `Database::init` alongside the other table migrations.
    pub(in crate::db) fn migrate_graph_ideas_table(conn: &Connection) -> Result<()> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS graph_ideas (
                id TEXT PRIMARY KEY,
                graph_id TEXT NOT NULL REFERENCES graphs(id) ON DELETE CASCADE,
                title TEXT,
                idea TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'pending'
                    CHECK (status IN ('pending','running','completed','failed','skipped','parked')),
                position INTEGER NOT NULL,
                created_at INTEGER NOT NULL,
                started_at INTEGER,
                completed_at INTEGER,
                error TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_graph_ideas_graph_pos
                ON graph_ideas(graph_id, position ASC);",
        )
        .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;
        Ok(())
    }
}
