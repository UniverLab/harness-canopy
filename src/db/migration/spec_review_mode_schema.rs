//! Per-graph spec-review mode column: `graphs.spec_review_mode`.
//! Split out of `migration.rs` to keep every production file within the
//! file-size gate.
use anyhow::Result;
use rusqlite::Connection;

use super::super::Database;

impl Database {
    /// Add graph `spec_review_mode`: the per-graph override for the global
    /// `spec_review.enabled` switch (`inherit` | `enabled` | `disabled`).
    /// `DEFAULT 'inherit'` keeps every pre-existing graph on the global
    /// policy, so the migration is behavior-preserving.
    pub(in crate::db) fn migrate_graph_spec_review_mode_column(conn: &Connection) -> Result<()> {
        let has_spec_review_mode: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('graphs') WHERE name = 'spec_review_mode'",
                [],
                |row| Ok(row.get::<_, i32>(0)? > 0),
            )
            .unwrap_or(false);
        if !has_spec_review_mode {
            conn.execute(
                "ALTER TABLE graphs ADD COLUMN spec_review_mode TEXT NOT NULL DEFAULT 'inherit'",
                [],
            )
            .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;
        }
        Ok(())
    }
}
