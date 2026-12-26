//! Node lifecycle column (`intelligence_nodes.lifecycle`).
use anyhow::Result;
use rusqlite::Connection;

use super::super::Database;

impl Database {
    /// Add `intelligence_nodes.lifecycle` (`active`/`archived`/`superseded`) if missing.
    pub(in crate::db) fn migrate_intelligence_nodes_lifecycle_column(
        conn: &Connection,
    ) -> Result<()> {
        // Orthogonal to `status`: `status` says what a node claims, `lifecycle`
        // says whether reads still surface it. Existing nodes backfill to
        // 'active' via the column default. Idempotent pragma guard.
        let has_lifecycle: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('intelligence_nodes') WHERE name = 'lifecycle'",
                [],
                |row| Ok(row.get::<_, i32>(0)? > 0),
            )
            .unwrap_or(false);
        if !has_lifecycle {
            conn.execute(
                "ALTER TABLE intelligence_nodes ADD COLUMN lifecycle TEXT NOT NULL DEFAULT 'active'",
                [],
            )
            .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;
        }
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_intelligence_nodes_lifecycle ON intelligence_nodes(lifecycle)",
            [],
        )
        .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;
        Ok(())
    }
}
