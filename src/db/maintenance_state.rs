use anyhow::{anyhow, Result};
use rusqlite::{params, Connection};

use super::Database;

/// Per-project watermark of the maintenance trigger: when the last run ended
/// (`last_run_at`, seconds) and the highest `content_touched_at` (millis)
/// the run saw. A project that never ran has both values at zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MaintenanceState {
    pub last_run_at: i64,
    pub seen_touched_at: i64,
}

impl Database {
    /// Create the maintenance state table (fresh databases and migrations alike).
    pub(in crate::db) fn migrate_maintenance_state(conn: &Connection) -> Result<()> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS maintenance_state (
                project_hash TEXT PRIMARY KEY,
                last_run_at INTEGER NOT NULL,
                seen_touched_at INTEGER NOT NULL
            );",
        )
        .map_err(|e| anyhow!("Migration failed: {e}"))?;
        Ok(())
    }

    /// The project's watermark, or zeros when it never ran.
    pub fn get_maintenance_state(&self, project_hash: &str) -> Result<MaintenanceState> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let state = conn.query_row(
            "SELECT last_run_at, seen_touched_at FROM maintenance_state WHERE project_hash = ?1",
            params![project_hash],
            |row| {
                Ok(MaintenanceState {
                    last_run_at: row.get(0)?,
                    seen_touched_at: row.get(1)?,
                })
            },
        );
        match state {
            Ok(state) => Ok(state),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(MaintenanceState::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Record a finished run for the project. Upsert on the project hash.
    pub fn set_maintenance_state(
        &self,
        project_hash: &str,
        last_run_at: i64,
        seen_touched_at: i64,
    ) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        conn.execute(
            "INSERT INTO maintenance_state (project_hash, last_run_at, seen_touched_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(project_hash) DO UPDATE
                SET last_run_at = ?2, seen_touched_at = ?3",
            params![project_hash, last_run_at, seen_touched_at],
        )?;
        Ok(())
    }

    /// Active nodes of the project whose `content_touched_at` is above
    /// `seen_touched_at` (millis). Archived and superseded nodes do not count.
    pub fn count_project_changed_since(
        &self,
        project_hash: &str,
        seen_touched_at: i64,
    ) -> Result<u64> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM intelligence_nodes
              WHERE project_hash = ?1 AND lifecycle = 'active'
                AND content_touched_at > ?2",
            params![project_hash, seen_touched_at],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as u64)
    }

    /// Highest `content_touched_at` among the project's active nodes, or 0
    /// when it has none. A run records this as the watermark it has seen.
    pub fn project_max_touched(&self, project_hash: &str) -> Result<i64> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let max: i64 = conn.query_row(
            "SELECT COALESCE(MAX(content_touched_at), 0) FROM intelligence_nodes
              WHERE project_hash = ?1 AND lifecycle = 'active'",
            params![project_hash],
            |row| row.get(0),
        )?;
        Ok(max)
    }
}

#[cfg(test)]
impl Database {
    /// Make every run-log insert of `project_hash` fail, so a test can drive
    /// the per-project error path of the trigger.
    pub(crate) fn refuse_maintenance_runs_for_tests(&self, project_hash: &str) {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS refuse_runs_for_tests
             BEFORE INSERT ON intelligence_maintenance_runs
             WHEN NEW.project_hash = '{project_hash}'
             BEGIN SELECT RAISE(ABORT, 'refused for tests'); END;"
        ))
        .unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::intelligence::IntelligenceNodeInput;

    fn test_db() -> (tempfile::TempDir, Database) {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(&dir.path().join("state.db")).unwrap();
        (dir, db)
    }

    fn put(db: &Database, id: &str, project: &str) {
        db.upsert_intelligence_node(IntelligenceNodeInput {
            id: Some(id.to_string()),
            kind: Some("fact".to_string()),
            status: None,
            title: Some(format!("node {id}")),
            body: Some(format!("body of {id}")),
            body_replace: None,
            metadata: None,
            project_hash: Some(Some(project.to_string())),
            session_id: None,
            relations: None,
        })
        .unwrap();
    }

    #[test]
    fn state_of_a_project_that_never_ran_is_zero() {
        let (_dir, db) = test_db();
        assert_eq!(
            db.get_maintenance_state("p").unwrap(),
            MaintenanceState::default()
        );
    }

    #[test]
    fn set_maintenance_state_round_trips_and_upserts() {
        let (_dir, db) = test_db();
        db.set_maintenance_state("p", 100, 5).unwrap();
        db.set_maintenance_state("p", 200, 9).unwrap();
        assert_eq!(
            db.get_maintenance_state("p").unwrap(),
            MaintenanceState {
                last_run_at: 200,
                seen_touched_at: 9,
            }
        );
        assert_eq!(
            db.get_maintenance_state("other").unwrap(),
            MaintenanceState::default()
        );
    }

    #[test]
    fn changed_count_is_strictly_above_the_watermark() {
        let (_dir, db) = test_db();
        put(&db, "a", "p");
        let seen = db.project_max_touched("p").unwrap();
        assert!(seen > 0);
        assert_eq!(db.count_project_changed_since("p", seen).unwrap(), 0);
        assert_eq!(db.count_project_changed_since("p", seen - 1).unwrap(), 1);
    }

    #[test]
    fn changed_count_ignores_other_projects_and_archived_nodes() {
        let (_dir, db) = test_db();
        put(&db, "a", "p");
        put(&db, "x", "other");
        put(&db, "b", "p");
        assert!(db.archive_intelligence_node("b").unwrap());
        assert_eq!(db.count_project_changed_since("p", 0).unwrap(), 1);
    }

    #[test]
    fn max_touched_skips_archived_nodes_and_is_zero_when_empty() {
        let (_dir, db) = test_db();
        assert_eq!(db.project_max_touched("p").unwrap(), 0);
        put(&db, "a", "p");
        let first = db.project_max_touched("p").unwrap();
        put(&db, "b", "p");
        assert!(db.project_max_touched("p").unwrap() > first);
        assert!(db.archive_intelligence_node("b").unwrap());
        assert_eq!(db.project_max_touched("p").unwrap(), first);
    }
}
