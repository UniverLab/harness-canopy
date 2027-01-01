//! `shelf_files` rows: what the session shelf holds. Every read goes
//! through here; the bytes themselves live under `~/.canopy/shelf/<file_id>`
//! (see `crate::sessions::shelf`), never in SQLite.

use anyhow::Result;
use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::db::Database;

/// The `shelf_files` table plus its indexes and review tables, shared by the
/// base schema (`BASE_SCHEMA_BATCHES`, the same shape as
/// `mutex_store::MUTEX_TABLES_SCHEMA`) and the migration so the two can
/// never drift. `session_id: NULL` is the host shelf; a session's files
/// outlive it (7-day retention), so there is deliberately no foreign key.
pub(super) const SHELF_FILES_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS shelf_files (
                file_id TEXT PRIMARY KEY,
                session_id TEXT,
                name TEXT NOT NULL,
                mime TEXT NOT NULL,
                size INTEGER NOT NULL,
                sha256 TEXT NOT NULL,
                caption TEXT CHECK (caption IS NULL OR length(caption) <= 500),
                from_label TEXT NOT NULL,
                origin TEXT NOT NULL DEFAULT 'agent',
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_shelf_files_session_created
                ON shelf_files(session_id, created_at DESC);
            CREATE INDEX IF NOT EXISTS idx_shelf_files_created
                ON shelf_files(created_at DESC);
            CREATE TABLE IF NOT EXISTS shelf_seen (
                file_id TEXT PRIMARY KEY
            );
            CREATE TABLE IF NOT EXISTS shelf_comments (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                file_id TEXT NOT NULL,
                body TEXT NOT NULL,
                media_sec INTEGER,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_shelf_comments_file_created
                ON shelf_comments(file_id, created_at ASC, id ASC);
            CREATE TABLE IF NOT EXISTS shelf_decision (
                file_id TEXT PRIMARY KEY,
                decision TEXT NOT NULL CHECK (decision IN ('approved', 'changes'))
            );";

/// One owner review comment attached to a shelf file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShelfComment {
    pub id: i64,
    pub file_id: String,
    pub body: String,
    pub media_sec: Option<i64>,
    pub created_at: String,
}

/// One shelf file's metadata row. `session_id: None` is the host shelf.
#[derive(Debug, Clone)]
pub struct ShelfRow {
    pub file_id: String,
    pub session_id: Option<String>,
    pub name: String,
    pub mime: String,
    pub size: i64,
    pub sha256: String,
    pub caption: Option<String>,
    pub from_label: String,
    /// Who put the file on the shelf: `agent` (`session_send_file`) or
    /// `user` (a remote upload). MCP-only; the `shelf` wire frame never
    /// carries it.
    pub origin: String,
    /// RFC 3339 UTC; also the ordering key (same format on every write, so
    /// lexicographic order is chronological order).
    pub created_at: String,
}

/// Every column [`ShelfRow`] needs, in the order `shelf_from_row` reads them.
const SHELF_COLUMNS: &str =
    "file_id, session_id, name, mime, size, sha256, caption, from_label, origin, created_at";

fn shelf_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ShelfRow> {
    Ok(ShelfRow {
        file_id: row.get(0)?,
        session_id: row.get(1)?,
        name: row.get(2)?,
        mime: row.get(3)?,
        size: row.get(4)?,
        sha256: row.get(5)?,
        caption: row.get(6)?,
        from_label: row.get(7)?,
        origin: row.get(8)?,
        created_at: row.get(9)?,
    })
}

impl Database {
    /// Insert one shelf row; the caller has already written the file bytes
    /// to a temp name in the shelf directory (see `ShelfStore::insert`).
    pub fn insert_shelf_file(&self, row: &ShelfRow) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        conn.execute(
            "INSERT INTO shelf_files (file_id, session_id, name, mime, size, sha256, caption, from_label, origin, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                row.file_id,
                row.session_id,
                row.name,
                row.mime,
                row.size,
                row.sha256,
                row.caption,
                row.from_label,
                row.origin,
                row.created_at,
            ],
        )?;
        Ok(())
    }

    /// One shelf's files, newest first. `session_id: None` lists the host
    /// shelf (rows with no session).
    pub fn list_shelf_files(&self, session_id: Option<&str>) -> Result<Vec<ShelfRow>> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let sql = format!(
            "SELECT {SHELF_COLUMNS} FROM shelf_files
             WHERE session_id IS ?1
             ORDER BY created_at DESC, file_id DESC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params![session_id], shelf_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// One file by id, searched across every shelf (`shelf_get` addresses
    /// a `file_id` only, never a path).
    pub fn get_shelf_file(&self, file_id: &str) -> Result<Option<ShelfRow>> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {SHELF_COLUMNS} FROM shelf_files WHERE file_id = ?1"
        ))?;
        let found = stmt
            .query_row(params![file_id], shelf_from_row)
            .optional()?;
        Ok(found)
    }

    /// Every shelf row, oldest first — the order the size cap prunes in.
    pub fn all_shelf_files_oldest_first(&self) -> Result<Vec<ShelfRow>> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {SHELF_COLUMNS} FROM shelf_files
             ORDER BY created_at ASC, file_id ASC"
        ))?;
        let rows = stmt
            .query_map([], shelf_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Delete one shelf row and cascade its review rows (`shelf_seen`,
    /// `shelf_comments`, `shelf_decision`); `false` when there was no such row.
    pub fn delete_shelf_file(&self, file_id: &str) -> Result<bool> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        let deleted = conn.execute(
            "DELETE FROM shelf_files WHERE file_id = ?1",
            params![file_id],
        )?;
        conn.execute(
            "DELETE FROM shelf_seen WHERE file_id = ?1",
            params![file_id],
        )?;
        conn.execute(
            "DELETE FROM shelf_comments WHERE file_id = ?1",
            params![file_id],
        )?;
        conn.execute(
            "DELETE FROM shelf_decision WHERE file_id = ?1",
            params![file_id],
        )?;
        Ok(deleted > 0)
    }

    /// Record that the owner has seen `file_id`. Idempotent.
    pub fn mark_shelf_seen(&self, file_id: &str) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        conn.execute(
            "INSERT OR IGNORE INTO shelf_seen (file_id) VALUES (?1)",
            params![file_id],
        )?;
        Ok(())
    }

    /// Whether `file_id` has been marked seen.
    pub fn is_shelf_seen(&self, file_id: &str) -> Result<bool> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let found: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM shelf_seen WHERE file_id = ?1",
                params![file_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// Every shelf file id not yet recorded in `shelf_seen`.
    #[cfg(test)]
    pub fn list_unseen_ids(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut stmt = conn.prepare(
            "SELECT f.file_id FROM shelf_files f
             LEFT JOIN shelf_seen s ON s.file_id = f.file_id
             WHERE s.file_id IS NULL
             ORDER BY f.created_at DESC, f.file_id DESC",
        )?;
        let ids = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ids)
    }

    /// Append one owner comment to `file_id` and return the saved row.
    pub fn add_shelf_comment(
        &self,
        file_id: &str,
        body: &str,
        media_sec: Option<i64>,
    ) -> Result<ShelfComment> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        let created_at = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO shelf_comments (file_id, body, media_sec, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![file_id, body, media_sec, created_at],
        )?;
        let id = conn.last_insert_rowid();
        Ok(ShelfComment {
            id,
            file_id: file_id.to_string(),
            body: body.to_string(),
            media_sec,
            created_at,
        })
    }

    /// Every comment for `file_id`, oldest first.
    pub fn list_shelf_comments(&self, file_id: &str) -> Result<Vec<ShelfComment>> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut stmt = conn.prepare(
            "SELECT id, file_id, body, media_sec, created_at
             FROM shelf_comments
             WHERE file_id = ?1
             ORDER BY created_at ASC, id ASC",
        )?;
        let comments = stmt
            .query_map(params![file_id], |row| {
                Ok(ShelfComment {
                    id: row.get(0)?,
                    file_id: row.get(1)?,
                    body: row.get(2)?,
                    media_sec: row.get(3)?,
                    created_at: row.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(comments)
    }

    /// How many comments are attached to `file_id`.
    pub fn comment_count(&self, file_id: &str) -> Result<u32> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM shelf_comments WHERE file_id = ?1",
            params![file_id],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as u32)
    }

    /// Set (`Some("approved" | "changes")`) or clear (`None`) a file's decision.
    pub fn set_clear_shelf_decision(&self, file_id: &str, decision: Option<&str>) -> Result<()> {
        if let Some(d) = decision {
            if d != "approved" && d != "changes" {
                anyhow::bail!("invalid shelf decision '{d}' (expected 'approved' or 'changes')");
            }
        }
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        match decision {
            Some(d) => {
                conn.execute(
                    "INSERT INTO shelf_decision (file_id, decision) VALUES (?1, ?2)
                     ON CONFLICT(file_id) DO UPDATE SET decision = excluded.decision",
                    params![file_id, d],
                )?;
            }
            None => {
                conn.execute(
                    "DELETE FROM shelf_decision WHERE file_id = ?1",
                    params![file_id],
                )?;
            }
        }
        Ok(())
    }

    /// The stored review decision (`"approved"` or `"changes"`), if any.
    pub fn shelf_decision(&self, file_id: &str) -> Result<Option<String>> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let decision = conn
            .query_row(
                "SELECT decision FROM shelf_decision WHERE file_id = ?1",
                params![file_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(decision)
    }

    /// Enrich one shelf row's review state: `(seen, comment_count, decision)`.
    pub fn shelf_review_meta(&self, file_id: &str) -> Result<(bool, u32, Option<String>)> {
        let seen = self.is_shelf_seen(file_id)?;
        let count = self.comment_count(file_id)?;
        let decision = self.shelf_decision(file_id)?;
        Ok((seen, count, decision))
    }

    /// Session ids that are still live (`active` and `resumed` interactive
    /// rows, `idle` terminal rows) — the same live set `canopy clean` uses
    /// and the one the 7-day shelf retention checks membership against. A
    /// finished, killed or deleted session drops out, which is when its
    /// files start their 7-day clock.
    pub fn live_session_ids(&self) -> Result<std::collections::HashSet<String>> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut ids = std::collections::HashSet::new();
        for sql in [
            "SELECT id FROM interactive_sessions WHERE status IN ('active', 'resumed')",
            "SELECT id FROM terminal_sessions WHERE status = 'idle'",
        ] {
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            for id in rows.flatten() {
                ids.insert(id);
            }
        }
        Ok(ids)
    }

    /// Every session row canopy still knows, with the instant it ended when
    /// it recorded one (`interactive_sessions.exited_at`, or
    /// `terminal_sessions.last_active` for a finished terminal). This is the
    /// anchor of the shelf's retention clock: a removed session's files are
    /// kept for 7 days **after the removal**, not after their own creation.
    /// A row deleted outright (`canopy clean`), or one that went away
    /// without recording an end (`orphaned`), maps to `None` — callers fall
    /// back to the file's own age, which keeps it at least as long.
    pub fn session_end_times(&self) -> Result<std::collections::HashMap<String, Option<String>>> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut ends = std::collections::HashMap::new();
        for sql in [
            "SELECT id, exited_at FROM interactive_sessions",
            "SELECT id, last_active FROM terminal_sessions",
        ] {
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            })?;
            for (id, ended) in rows.flatten() {
                ends.entry(id).or_insert(ended);
            }
        }
        Ok(ends)
    }

    /// Test-only: age a shelf row's `created_at`, so retention and pruning
    /// tests do not have to wait real days (same pattern as
    /// `mark_session_orphaned`).
    #[cfg(test)]
    pub fn set_shelf_created_at(&self, file_id: &str, created_at: &str) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        conn.execute(
            "UPDATE shelf_files SET created_at = ?1 WHERE file_id = ?2",
            params![created_at, file_id],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_db() -> Database {
        let path = crate::test_support::temp_db_path();
        Database::new(&path).unwrap()
    }

    fn insert_sample(db: &Database, file_id: &str, created_at: &str) {
        db.insert_shelf_file(&ShelfRow {
            file_id: file_id.to_string(),
            session_id: None,
            name: format!("{file_id}.png"),
            mime: "image/png".to_string(),
            size: 100,
            sha256: "abc".to_string(),
            caption: None,
            from_label: "host".to_string(),
            origin: "agent".to_string(),
            created_at: created_at.to_string(),
        })
        .unwrap();
    }

    #[test]
    fn shelf_review_round_trip_and_delete_cascade() {
        let db = test_db();
        insert_sample(&db, "0000000000000001", "2026-01-01T10:00:00Z");
        insert_sample(&db, "0000000000000002", "2026-01-01T11:00:00Z");

        assert_eq!(
            db.list_unseen_ids().unwrap(),
            vec!["0000000000000002", "0000000000000001"]
        );
        assert_eq!(
            db.shelf_review_meta("0000000000000001").unwrap(),
            (false, 0, None)
        );

        db.mark_shelf_seen("0000000000000001").unwrap();
        db.mark_shelf_seen("0000000000000001").unwrap();
        assert_eq!(db.list_unseen_ids().unwrap(), vec!["0000000000000002"]);

        let first = db
            .add_shelf_comment("0000000000000001", "first", Some(12))
            .unwrap();
        let second = db
            .add_shelf_comment("0000000000000001", "second", None)
            .unwrap();
        assert_eq!(db.comment_count("0000000000000001").unwrap(), 2);
        let listed = db.list_shelf_comments("0000000000000001").unwrap();
        assert_eq!(listed, vec![first, second], "oldest first");

        db.set_clear_shelf_decision("0000000000000001", Some("changes"))
            .unwrap();
        assert_eq!(
            db.shelf_review_meta("0000000000000001").unwrap(),
            (true, 2, Some("changes".to_string()))
        );
        db.set_clear_shelf_decision("0000000000000001", Some("approved"))
            .unwrap();
        assert_eq!(
            db.shelf_decision("0000000000000001").unwrap().as_deref(),
            Some("approved")
        );
        assert!(db
            .set_clear_shelf_decision("0000000000000001", Some("bogus"))
            .is_err());
        db.set_clear_shelf_decision("0000000000000001", None)
            .unwrap();
        assert_eq!(db.shelf_decision("0000000000000001").unwrap(), None);

        db.set_clear_shelf_decision("0000000000000001", Some("changes"))
            .unwrap();
        assert!(db.delete_shelf_file("0000000000000001").unwrap());
        assert!(!db.is_shelf_seen("0000000000000001").unwrap());
        assert_eq!(db.comment_count("0000000000000001").unwrap(), 0);
        assert_eq!(db.shelf_decision("0000000000000001").unwrap(), None);
    }
}
