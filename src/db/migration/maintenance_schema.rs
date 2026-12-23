//! Intelligence maintenance run log (`intelligence_maintenance_runs`).
//!
//! One immutable row per maintenance run: the trigger, the plan, the
//! reviewer verdict and notes, the applied diff and the pre-image needed to
//! undo it. Rows are written once and never edited afterwards. No migration
//! or runtime path deletes them.
use anyhow::Result;
use rusqlite::Connection;

use super::super::Database;

impl Database {
    /// Create `intelligence_maintenance_runs` if missing. Idempotent: the
    /// `IF NOT EXISTS` guards make a second run a no-op.
    pub(in crate::db) fn migrate_intelligence_maintenance_runs(conn: &Connection) -> Result<()> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS intelligence_maintenance_runs (
                id TEXT PRIMARY KEY,
                project_hash TEXT NOT NULL,
                trigger_reason TEXT NOT NULL DEFAULT '',
                status TEXT NOT NULL CHECK (status IN ('applied', 'rejected_review', 'rejected_dry_run')),
                plan_json TEXT NOT NULL DEFAULT '[]',
                verdict TEXT NOT NULL DEFAULT '',
                review_notes TEXT NOT NULL DEFAULT '',
                diff_json TEXT NOT NULL DEFAULT '[]',
                pre_image_json TEXT NOT NULL DEFAULT '[]',
                created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_intelligence_maintenance_runs_project
                ON intelligence_maintenance_runs(project_hash, created_at);",
        )
        .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Database;
    use rusqlite::Connection;

    #[test]
    fn maintenance_runs_migration_is_idempotent_and_enforces_status() {
        let conn = Connection::open_in_memory().unwrap();
        Database::migrate_intelligence_maintenance_runs(&conn).unwrap();
        Database::migrate_intelligence_maintenance_runs(&conn).unwrap();
        let bad = conn.execute(
            "INSERT INTO intelligence_maintenance_runs (id, project_hash, status, created_at)
             VALUES ('r1', 'p', 'deleted', 0)",
            [],
        );
        assert!(
            bad.is_err(),
            "status outside the three run states must be refused"
        );
        conn.execute(
            "INSERT INTO intelligence_maintenance_runs (id, project_hash, status, created_at)
             VALUES ('r2', 'p', 'rejected_review', 0)",
            [],
        )
        .unwrap();
    }
}
