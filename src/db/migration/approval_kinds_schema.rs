//! Approval-gate schema migration: the `graph_events.kind` vocabulary
//! widening for `approval_requested` and `approval_decided`. Split out of
//! `migration.rs` to keep every production file within the file-size gate.
//! Mirrors `ensemble_kind_schema.rs`: SQLite cannot `ALTER` a CHECK, so the
//! table is copied and renamed, with the replacement DDL derived from the
//! stored DDL by swapping exactly the vocabulary tail.
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};

use super::super::Database;

impl Database {
    /// Widen the `graph_events.kind` CHECK to admit `approval_requested`
    /// and `approval_decided`. A no-op on a fresh database (created with
    /// the new vocabulary by `migrate_graph_events_table`) and once
    /// rebuilt. Runs after `migrate_graph_events_ensemble_changed_kind`,
    /// so the stored vocabulary tail ends at `'ensemble_changed'`.
    pub(in crate::db) fn migrate_graph_events_approval_kinds(conn: &Connection) -> Result<()> {
        let sql: Option<String> = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'graph_events'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let Some(sql) = sql else {
            return Ok(());
        };
        if sql.contains("approval_requested") {
            return Ok(());
        }
        let Some(tail) = sql.find("'ensemble_changed'") else {
            anyhow::bail!("graph_events approval kinds migration failed: unexpected stored DDL");
        };
        let mut new_sql = sql;
        new_sql.insert_str(
            tail + "'ensemble_changed'".len(),
            ",'approval_requested','approval_decided'",
        );
        let Some(first) = new_sql.find("graph_events") else {
            anyhow::bail!("graph_events approval kinds migration failed: unexpected stored DDL");
        };
        new_sql.replace_range(first..first + "graph_events".len(), "graph_events_new");
        let mut stmt = conn.prepare("SELECT name FROM pragma_table_info('graph_events')")?;
        let cols: Vec<String> = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if cols.is_empty() {
            anyhow::bail!("graph_events approval kinds migration failed: table has no columns");
        }
        let collist = cols.join(", ");

        conn.execute_batch("PRAGMA foreign_keys=OFF;")?;
        let rebuild = (|| -> Result<()> {
            conn.execute_batch("BEGIN TRANSACTION;")?;
            for step in [
                new_sql.clone(),
                format!(
                    "INSERT INTO graph_events_new ({collist}) SELECT {collist} FROM graph_events;"
                ),
                "DROP TABLE graph_events;".to_string(),
                "ALTER TABLE graph_events_new RENAME TO graph_events;".to_string(),
                "CREATE INDEX IF NOT EXISTS idx_graph_events_graph_id_id ON graph_events(graph_id, id);"
                    .to_string(),
            ] {
                if let Err(e) = conn.execute_batch(&step) {
                    let _ = conn.execute_batch("ROLLBACK;");
                    anyhow::bail!("graph_events approval kinds migration failed: {e}");
                }
            }
            if let Err(e) = conn.execute_batch("COMMIT;") {
                let _ = conn.execute_batch("ROLLBACK;");
                anyhow::bail!("graph_events approval kinds migration failed: {e}");
            }
            Ok(())
        })();
        conn.execute_batch("PRAGMA foreign_keys=ON;")?;
        rebuild?;
        Ok(())
    }
}
