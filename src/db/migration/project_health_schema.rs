//! Registry-health columns on `projects`: the health status, the last check
//! time and the optional remap candidate. Guarded on `pragma_table_info`
//! (idempotent on fresh and already-migrated databases alike), so it is safe
//! to run on every startup in [`Database::init`](crate::db::Database).
use anyhow::Result;
use rusqlite::Connection;

use super::super::Database;

impl Database {
    /// Add the registry-health columns to `projects` when they are absent.
    /// Pre-existing rows keep working: `health_status` is `NOT NULL
    /// DEFAULT 'ok'` so the `ALTER` backfills them, and the nullable
    /// columns start as `NULL` (never checked, no candidate).
    pub(in crate::db) fn migrate_project_health_columns(conn: &Connection) -> Result<()> {
        for (column, ddl) in [
            (
                "health_status",
                "ALTER TABLE projects ADD COLUMN health_status TEXT NOT NULL DEFAULT 'ok'",
            ),
            (
                "last_checked_at",
                "ALTER TABLE projects ADD COLUMN last_checked_at INTEGER",
            ),
            (
                "remap_candidate",
                "ALTER TABLE projects ADD COLUMN remap_candidate TEXT",
            ),
        ] {
            let present: bool = conn
                .query_row(
                    "SELECT COUNT(*) FROM pragma_table_info('projects') WHERE name = ?1",
                    [column],
                    |row| Ok(row.get::<_, i32>(0)? > 0),
                )
                .unwrap_or(false);
            if !present {
                conn.execute(ddl, [])
                    .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;
            }
        }
        Ok(())
    }
}
