//! Per-graph approval mode column: `graphs.approval_mode`.
//! Split out of `migration.rs` to keep every production file within the
//! file-size gate.
use anyhow::Result;
use rusqlite::Connection;

use super::super::Database;

impl Database {
    /// Add graph `approval_mode`: `gate` (the default, today's whole-graph
    /// approval park) or `queue` (park only the item at an approval node).
    /// `DEFAULT 'gate'` keeps every pre-existing graph on the classic gate,
    /// so the migration is behavior-preserving.
    pub(in crate::db) fn migrate_graph_approval_mode_column(conn: &Connection) -> Result<()> {
        let has_approval_mode: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('graphs') WHERE name = 'approval_mode'",
                [],
                |row| Ok(row.get::<_, i32>(0)? > 0),
            )
            .unwrap_or(false);
        if !has_approval_mode {
            conn.execute(
                "ALTER TABLE graphs ADD COLUMN approval_mode TEXT NOT NULL DEFAULT 'gate'",
                [],
            )
            .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;
        }
        Ok(())
    }
}
