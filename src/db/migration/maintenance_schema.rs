//! Intelligence maintenance run log (`intelligence_maintenance_runs`).
//!
//! One row per maintenance run: the trigger, the plan, the reviewer verdict
//! and notes, the applied diff and the pre-image needed to undo it. Rows are
//! never deleted. A rollback changes a run's status to `rolled_back` and
//! stamps `rolled_back_at`; nothing else in the row changes.
use anyhow::Result;
use rusqlite::Connection;

use super::super::Database;

const RUNS_TABLE_BODY: &str = "(
    id TEXT PRIMARY KEY,
    project_hash TEXT NOT NULL,
    trigger_reason TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL CHECK (status IN ('applied', 'rejected_review', 'rejected_dry_run', 'rolled_back', 'proposed', 'dismissed')),
    plan_json TEXT NOT NULL DEFAULT '[]',
    verdict TEXT NOT NULL DEFAULT '',
    review_notes TEXT NOT NULL DEFAULT '',
    diff_json TEXT NOT NULL DEFAULT '[]',
    pre_image_json TEXT NOT NULL DEFAULT '[]',
    created_at INTEGER NOT NULL,
    rolled_back_at INTEGER
)";

const RUNS_INDEX: &str = "CREATE INDEX IF NOT EXISTS idx_intelligence_maintenance_runs_project
    ON intelligence_maintenance_runs(project_hash, created_at)";

/// Columns shared by the old and the rebuilt table; `rolled_back_at` is new.
const COPIED_COLUMNS: &str = "id, project_hash, trigger_reason, status, plan_json, verdict,
    review_notes, diff_json, pre_image_json, created_at";

impl Database {
    /// Create `intelligence_maintenance_runs` if missing, then bring a table
    /// created before rollback existed up to date. Idempotent: a second run
    /// finds the current definition and changes nothing.
    pub(in crate::db) fn migrate_intelligence_maintenance_runs(conn: &Connection) -> Result<()> {
        conn.execute_batch(&format!(
            "CREATE TABLE IF NOT EXISTS intelligence_maintenance_runs {RUNS_TABLE_BODY};
             {RUNS_INDEX};"
        ))
        .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;
        if !runs_table_is_current(conn)? {
            rebuild_runs_table(conn)?;
        }
        Ok(())
    }
}

/// True when the stored table definition already accepts `rolled_back`,
/// `proposed` and `dismissed`.
fn runs_table_is_current(conn: &Connection) -> Result<bool> {
    let sql: String = conn.query_row(
        "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'intelligence_maintenance_runs'",
        [],
        |row| row.get(0),
    )?;
    Ok(sql.contains("'rolled_back'")
        && sql.contains("'proposed'")
        && sql.contains("'dismissed'")
        && sql.contains("rolled_back_at"))
}

/// Rebuild the table with the current definition in one transaction, copying
/// every existing row. SQLite cannot alter a CHECK constraint in place.
fn rebuild_runs_table(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(&format!(
        "CREATE TABLE intelligence_maintenance_runs_new {RUNS_TABLE_BODY};
         INSERT INTO intelligence_maintenance_runs_new ({COPIED_COLUMNS})
             SELECT {COPIED_COLUMNS} FROM intelligence_maintenance_runs;
         DROP TABLE intelligence_maintenance_runs;
         ALTER TABLE intelligence_maintenance_runs_new RENAME TO intelligence_maintenance_runs;
         {RUNS_INDEX};"
    ))
    .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::Database;
    use rusqlite::Connection;

    /// The table as it was before rollback: no `rolled_back` status.
    const LEGACY_TABLE: &str = "CREATE TABLE intelligence_maintenance_runs (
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
    )";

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
            "status outside the six run states must be refused"
        );
        conn.execute(
            "INSERT INTO intelligence_maintenance_runs (id, project_hash, status, created_at)
             VALUES ('r2', 'p', 'rejected_review', 0)",
            [],
        )
        .unwrap();
    }

    #[test]
    fn legacy_runs_table_is_rebuilt_keeping_rows() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(LEGACY_TABLE).unwrap();
        conn.execute(
            "INSERT INTO intelligence_maintenance_runs
                (id, project_hash, status, pre_image_json, created_at)
             VALUES ('old', 'p', 'applied', '{\"nodes\":[]}', 7)",
            [],
        )
        .unwrap();
        Database::migrate_intelligence_maintenance_runs(&conn).unwrap();
        let (status, created_at, stamp): (String, i64, Option<i64>) = conn
            .query_row(
                "SELECT status, created_at, rolled_back_at FROM intelligence_maintenance_runs
                  WHERE id = 'old'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!((status.as_str(), created_at, stamp), ("applied", 7, None));
        conn.execute(
            "UPDATE intelligence_maintenance_runs
                SET status = 'rolled_back', rolled_back_at = 9 WHERE id = 'old'",
            [],
        )
        .unwrap();
        let refused = conn.execute(
            "UPDATE intelligence_maintenance_runs SET status = 'deleted' WHERE id = 'old'",
            [],
        );
        assert!(refused.is_err(), "'deleted' stays outside the run states");
    }

    #[test]
    fn rebuilt_table_is_left_alone_by_a_second_migration() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(LEGACY_TABLE).unwrap();
        Database::migrate_intelligence_maintenance_runs(&conn).unwrap();
        conn.execute(
            "INSERT INTO intelligence_maintenance_runs (id, project_hash, status, created_at)
             VALUES ('r3', 'p', 'rolled_back', 1)",
            [],
        )
        .unwrap();
        Database::migrate_intelligence_maintenance_runs(&conn).unwrap();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM intelligence_maintenance_runs",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1, "a second migration must not rebuild or drop rows");
    }
}
