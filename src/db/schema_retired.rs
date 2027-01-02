use anyhow::Result;
use rusqlite::Connection;

use super::Database;

impl Database {
    /// Drop the retired `blueprints` and `ensemble_blueprints` tables.
    /// Guarded `DROP TABLE IF EXISTS` — a no-op on a fresh database (the
    /// tables are gone from `BASE_SCHEMA_BATCHES`) and on an
    /// already-migrated one, and the thing that removes them from a
    /// database created before they were retired. Node configs are inline,
    /// so nothing reads either table at run time.
    pub(in crate::db) fn migrate_drop_blueprint_tables(conn: &Connection) -> Result<()> {
        conn.execute_batch(
            "DROP TABLE IF EXISTS blueprints;
             DROP TABLE IF EXISTS ensemble_blueprints;",
        )
        .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;
        Ok(())
    }

    /// Drop the retired `sandbox_runs` table. Sandbox mode is removed:
    /// no new rows are ever written, and the protocol now lives in each
    /// harness global instruction file. Guarded `DROP TABLE IF EXISTS` —
    /// a no-op on a fresh database (the table is gone from the base
    /// schema) and on an already-migrated one.
    pub(in crate::db) fn migrate_drop_sandbox_runs(conn: &Connection) -> Result<()> {
        conn.execute_batch("DROP TABLE IF EXISTS sandbox_runs;")
            .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;
        Ok(())
    }
}
