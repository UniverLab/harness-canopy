//! Notification centre schema migration: the `notifications` table.
//! Split out of `schema.rs` to keep every production file within the
//! file-size gate.
use anyhow::Result;
use rusqlite::Connection;

use super::super::Database;

/// The `notifications` table and its listing index. Every stored row is
/// one notification the Remote can list, newest first, and mark read.
pub(crate) const NOTIFICATIONS_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS notifications (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL,
                title TEXT NOT NULL,
                body TEXT NOT NULL,
                graph_id TEXT,
                session_id TEXT,
                file_id TEXT,
                created_at TEXT NOT NULL,
                read_at TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_notifications_created
                ON notifications(created_at DESC, id DESC);";

impl Database {
    /// Create the `notifications` table. Existing databases gain it empty;
    /// no other data changes.
    pub(in crate::db) fn migrate_notifications_table(conn: &Connection) -> Result<()> {
        conn.execute_batch(NOTIFICATIONS_SCHEMA)
            .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;
        Ok(())
    }
}
