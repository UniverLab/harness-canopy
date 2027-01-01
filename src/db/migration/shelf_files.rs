use anyhow::Result;
use rusqlite::Connection;

use crate::db::Database;

// Split from `migration.rs` for the file-size gate: the shelf review
// upgrade (FR1) — every pre-existing file stays, but as not seen.

impl Database {
    /// Whether `table` already has `column` (a `pragma_table_info` guard so
    /// a re-run never fails on an already migrated column).
    fn shelf_has_column(conn: &Connection, table: &str, column: &str) -> Result<bool> {
        let has: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                [table, column],
                |row| Ok(row.get::<_, i32>(0)? > 0),
            )
            .unwrap_or(false);
        Ok(has)
    }

    /// The session shelf table on databases created before it existed:
    /// the same batch as the base schema, a no-op once applied, then the
    /// review upgrade: every pre-existing file stays, but as not seen.
    pub(in crate::db) fn migrate_shelf_files(conn: &Connection) -> Result<()> {
        conn.execute_batch(super::super::shelf::SHELF_FILES_SCHEMA)
            .map_err(|e| anyhow::anyhow!("shelf_files schema migration failed: {e}"))?;
        // Bidirectional transfer: every pre-existing file was agent-sent.
        if !Self::shelf_has_column(conn, "shelf_files", "origin")? {
            conn.execute(
                "ALTER TABLE shelf_files ADD COLUMN origin TEXT NOT NULL DEFAULT 'agent'",
                [],
            )
            .map_err(|e| anyhow::anyhow!("shelf origin migration failed: {e}"))?;
        }
        // Seen marks: pre-existing files count as not seen, so clear any
        // marks written by the older shape, then ensure the `seen_at` column.
        // Both run once, inside the same guard: a later restart must keep
        // the `shelf_seen` timestamps written since the migration.
        if !Self::shelf_has_column(conn, "shelf_seen", "seen_at")? {
            conn.execute(
                "ALTER TABLE shelf_seen ADD COLUMN seen_at TEXT NOT NULL DEFAULT ''",
                [],
            )
            .map_err(|e| anyhow::anyhow!("shelf seen_at migration failed: {e}"))?;
            conn.execute("DELETE FROM shelf_seen", [])
                .map_err(|e| anyhow::anyhow!("shelf seen reset migration failed: {e}"))?;
        }
        // Comments: record where each comment was written, and enforce the
        // 2,000-character cap at the database level (older over-long bodies
        // are clipped, never dropped).
        if !Self::shelf_has_column(conn, "shelf_comments", "origin")? {
            conn.execute(
                "ALTER TABLE shelf_comments ADD COLUMN origin TEXT NOT NULL DEFAULT 'hub'",
                [],
            )
            .map_err(|e| anyhow::anyhow!("shelf comment origin migration failed: {e}"))?;
            conn.execute_batch(
                "CREATE TABLE shelf_comments_new (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    file_id TEXT NOT NULL,
                    body TEXT NOT NULL CHECK (length(body) <= 2000),
                    media_sec INTEGER,
                    created_at TEXT NOT NULL,
                    origin TEXT NOT NULL DEFAULT 'hub'
                );
                INSERT INTO shelf_comments_new (id, file_id, body, media_sec, created_at, origin)
                    SELECT id, file_id, substr(body, 1, 2000), media_sec, created_at, origin
                    FROM shelf_comments;
                DROP TABLE shelf_comments;
                ALTER TABLE shelf_comments_new RENAME TO shelf_comments;
                CREATE INDEX IF NOT EXISTS idx_shelf_comments_file_created
                    ON shelf_comments(file_id, created_at ASC, id ASC);",
            )
            .map_err(|e| anyhow::anyhow!("shelf comments check migration failed: {e}"))?;
        }
        // Decisions: stamp time and origin, and rename the old `changes`
        // value to `changes_requested` (a rebuild: the CHECK and the new
        // NOT NULL columns cannot be added in place).
        if !Self::shelf_has_column(conn, "shelf_decision", "decided_at")? {
            conn.execute_batch(
                "CREATE TABLE shelf_decision_new (
                    file_id TEXT PRIMARY KEY,
                    decision TEXT NOT NULL CHECK (decision IN ('approved', 'changes_requested')),
                    decided_at TEXT NOT NULL,
                    origin TEXT NOT NULL DEFAULT 'hub'
                );
                INSERT INTO shelf_decision_new (file_id, decision, decided_at, origin)
                    SELECT file_id,
                        CASE decision WHEN 'changes' THEN 'changes_requested' ELSE decision END,
                        '', 'hub'
                    FROM shelf_decision;
                DROP TABLE shelf_decision;
                ALTER TABLE shelf_decision_new RENAME TO shelf_decision;",
            )
            .map_err(|e| anyhow::anyhow!("shelf decision migration failed: {e}"))?;
        }
        Ok(())
    }
}
