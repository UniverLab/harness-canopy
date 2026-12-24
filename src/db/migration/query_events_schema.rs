//! Intelligence query telemetry (`intelligence_query_events`) and the pinned
//! light-scope ordering (`intelligence_light_snapshot`).
//!
//! One event row per Intelligence read. Purged after 30 days by the health
//! routine. The snapshot holds the pinned node ids per kind, refreshed only
//! after a gardener run or by `canopy intelligence refresh-light-cache`.
use anyhow::Result;
use rusqlite::Connection;

use super::super::Database;

const QUERY_EVENTS_TABLE: &str = "CREATE TABLE IF NOT EXISTS intelligence_query_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project_hash TEXT NOT NULL DEFAULT '',
    tool TEXT NOT NULL,
    query_text TEXT NOT NULL DEFAULT '',
    seed_nodes TEXT NOT NULL DEFAULT '[]',
    visited_nodes TEXT NOT NULL DEFAULT '[]',
    traversed_edges TEXT NOT NULL DEFAULT '[]',
    hit_count INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
)";

const QUERY_EVENTS_INDEX: &str = "CREATE INDEX IF NOT EXISTS idx_intelligence_query_events_project
    ON intelligence_query_events(project_hash, created_at)";

const LIGHT_SNAPSHOT_TABLE: &str = "CREATE TABLE IF NOT EXISTS intelligence_light_snapshot (
    project_hash TEXT NOT NULL,
    kind TEXT NOT NULL,
    position INTEGER NOT NULL,
    node_id TEXT NOT NULL,
    PRIMARY KEY (project_hash, kind, position)
)";

impl Database {
    /// Create the telemetry table, its index and the light snapshot table.
    /// Idempotent: every statement is `IF NOT EXISTS`.
    pub(in crate::db) fn migrate_intelligence_query_events(conn: &Connection) -> Result<()> {
        conn.execute_batch(&format!(
            "{QUERY_EVENTS_TABLE};
             {QUERY_EVENTS_INDEX};
             {LIGHT_SNAPSHOT_TABLE};"
        ))
        .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_events_migration_is_idempotent() {
        let conn = Connection::open_in_memory().unwrap();
        Database::migrate_intelligence_query_events(&conn).unwrap();
        Database::migrate_intelligence_query_events(&conn).unwrap();
        conn.execute(
            "INSERT INTO intelligence_query_events (tool, created_at) VALUES ('intelligence_search', 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO intelligence_light_snapshot (project_hash, kind, position, node_id)
             VALUES ('p', 'fact', 0, 'n1')",
            [],
        )
        .unwrap();
        Database::migrate_intelligence_query_events(&conn).unwrap();
        let events: i64 = conn
            .query_row("SELECT COUNT(*) FROM intelligence_query_events", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(events, 1, "a second migration must keep existing rows");
    }
}
