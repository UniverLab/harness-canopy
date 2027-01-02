//! Parked-idea schema migration: the `graph_ideas.status` vocabulary gains
//! `parked` (an idea held at an approval node in `approval_mode = queue`).
//! Split out of `migration.rs` to keep every production file within the
//! file-size gate.
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};

use super::super::Database;

impl Database {
    /// Widen the `graph_ideas.status` CHECK to admit `parked`. SQLite cannot
    /// `ALTER` a CHECK, so — like `migrate_graph_events_pause_kinds` — the
    /// table is copied and renamed, with the replacement DDL derived from the
    /// stored DDL by inserting `'parked'` after `'skipped'`. A no-op on a
    /// fresh database (created with the new vocabulary) and once rebuilt.
    pub(in crate::db) fn migrate_graph_ideas_parked_status(conn: &Connection) -> Result<()> {
        let sql: Option<String> = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'graph_ideas'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let Some(sql) = sql else {
            return Ok(());
        };
        if sql.contains("'parked'") {
            return Ok(());
        }
        let Some(tail) = sql.find("'skipped'") else {
            anyhow::bail!("graph_ideas parked migration failed: unexpected stored DDL");
        };
        let mut new_sql = sql;
        new_sql.insert_str(tail + "'skipped'".len(), ",'parked'");
        let Some(first) = new_sql.find("graph_ideas") else {
            anyhow::bail!("graph_ideas parked migration failed: unexpected stored DDL");
        };
        new_sql.replace_range(first..first + "graph_ideas".len(), "graph_ideas_new");
        let mut stmt = conn.prepare("SELECT name FROM pragma_table_info('graph_ideas')")?;
        let cols: Vec<String> = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if cols.is_empty() {
            anyhow::bail!("graph_ideas parked migration failed: table has no columns");
        }
        let collist = cols.join(", ");

        conn.execute_batch("PRAGMA foreign_keys=OFF;")?;
        let rebuild = (|| -> Result<()> {
            conn.execute_batch("BEGIN TRANSACTION;")?;
            for step in [
                new_sql.clone(),
                format!(
                    "INSERT INTO graph_ideas_new ({collist}) SELECT {collist} FROM graph_ideas;"
                ),
                "DROP TABLE graph_ideas;".to_string(),
                "ALTER TABLE graph_ideas_new RENAME TO graph_ideas;".to_string(),
                "CREATE INDEX IF NOT EXISTS idx_graph_ideas_graph_pos ON graph_ideas(graph_id, position ASC);"
                    .to_string(),
            ] {
                if let Err(e) = conn.execute_batch(&step) {
                    let _ = conn.execute_batch("ROLLBACK;");
                    anyhow::bail!("graph_ideas parked migration failed: {e}");
                }
            }
            if let Err(e) = conn.execute_batch("COMMIT;") {
                let _ = conn.execute_batch("ROLLBACK;");
                anyhow::bail!("graph_ideas parked migration failed: {e}");
            }
            Ok(())
        })();
        conn.execute_batch("PRAGMA foreign_keys=ON;")?;
        rebuild
    }
}
