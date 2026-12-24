//! Model-invoked handoff ("relevo") records: one structured row per saved
//! handoff, session-associated so a future session can pick work up cold.
//! Delivery itself reuses the existing scheduled-prompt path — this module
//! only stores the record, never schedules or fires anything. A record also
//! names its receiver and carries a `pending` / `received` status that the
//! receiver marks with one call.

use anyhow::{anyhow, Result};
use rusqlite::{params, Connection};

use crate::db::Database;

/// Status of a handoff nobody has acknowledged yet.
pub const HANDOFF_STATUS_PENDING: &str = "pending";
/// Status of a handoff its receiver has marked received.
pub const HANDOFF_STATUS_RECEIVED: &str = "received";

/// Column list shared by every handoff read, in `row_to_handoff` order.
const HANDOFF_COLUMNS: &str = "id, session_id, goal, state_json, running_json, report_back, \
     rules_json, steps_json, created_at, receiver_session_id, status, received_at, received_by";

/// One saved handoff record.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct Handoff {
    pub id: String,
    pub session_id: String,
    pub goal: String,
    pub state: String,
    pub running_work: String,
    pub report_back: String,
    pub rules: String,
    /// JSON array of the next steps (one to five).
    pub steps_json: String,
    pub created_at: i64,
    /// Session id the handoff was addressed to. `None` on rows saved before
    /// receivers were recorded.
    pub receiver_session_id: Option<String>,
    /// `pending` or `received`.
    pub status: String,
    pub received_at: Option<i64>,
    pub received_by: Option<String>,
}

/// Field values for a new handoff row. Length caps are enforced by the
/// handler before this point; the DDL `CHECK`s below are the backstop.
pub struct NewHandoff<'a> {
    pub id: &'a str,
    pub session_id: &'a str,
    pub receiver_session_id: &'a str,
    pub goal: &'a str,
    pub state: &'a str,
    pub running_work: &'a str,
    pub report_back: &'a str,
    pub rules: &'a str,
    pub steps_json: &'a str,
}

/// Result of marking a handoff received.
#[derive(Debug)]
pub enum MarkOutcome {
    /// The handoff was pending and is now received.
    Marked,
    /// The handoff was already received; nothing changed. Carries the
    /// stored record so the caller can report when and by whom.
    AlreadyReceived(Box<Handoff>),
    /// No handoff has this id.
    NotFound,
}

fn row_to_handoff(row: &rusqlite::Row<'_>) -> rusqlite::Result<Handoff> {
    Ok(Handoff {
        id: row.get(0)?,
        session_id: row.get(1)?,
        goal: row.get(2)?,
        state: row.get(3)?,
        running_work: row.get(4)?,
        report_back: row.get(5)?,
        rules: row.get(6)?,
        steps_json: row.get(7)?,
        created_at: row.get(8)?,
        receiver_session_id: row.get(9)?,
        status: row.get(10)?,
        received_at: row.get(11)?,
        received_by: row.get(12)?,
    })
}

fn query_handoff(conn: &Connection, id: &str) -> Result<Option<Handoff>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {HANDOFF_COLUMNS} FROM handoffs WHERE id = ?1"
    ))?;
    let mut rows = stmt.query_map(params![id], row_to_handoff)?;
    match rows.next() {
        None => Ok(None),
        Some(row) => Ok(Some(row?)),
    }
}

impl Database {
    /// Insert one handoff record, pending and addressed to its receiver.
    pub fn insert_handoff(&self, handoff: &NewHandoff<'_>) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let now = chrono::Utc::now().timestamp();
        conn.execute(
            "INSERT INTO handoffs (id, session_id, goal, state_json, running_json, report_back, rules_json, steps_json, created_at, receiver_session_id, status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                handoff.id,
                handoff.session_id,
                handoff.goal,
                handoff.state,
                handoff.running_work,
                handoff.report_back,
                handoff.rules,
                handoff.steps_json,
                now,
                handoff.receiver_session_id,
                HANDOFF_STATUS_PENDING,
            ],
        )?;
        Ok(())
    }

    /// Delete one handoff record by id. Best-effort cleanup when the
    /// scheduled-delivery insert fails after the record insert, so a single
    /// `handoff_save` call never leaves a stored record with no delivery.
    /// Returns true if a row was deleted.
    pub fn delete_handoff(&self, id: &str) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let rows = conn.execute("DELETE FROM handoffs WHERE id = ?1", params![id])?;
        Ok(rows > 0)
    }

    /// Fetch one handoff record by id.
    pub fn get_handoff(&self, id: &str) -> Result<Option<Handoff>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        query_handoff(&conn, id)
    }

    /// List handoffs newest first, optionally filtered by receiver session
    /// id and by status (`pending` / `received`). `None` matches every row.
    pub fn list_handoffs(
        &self,
        receiver: Option<&str>,
        status: Option<&str>,
    ) -> Result<Vec<Handoff>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {HANDOFF_COLUMNS} FROM handoffs
             WHERE (?1 IS NULL OR receiver_session_id = ?1)
               AND (?2 IS NULL OR status = ?2)
             ORDER BY created_at DESC, id DESC"
        ))?;
        let rows = stmt.query_map(params![receiver, status], row_to_handoff)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// Mark one handoff received, recording when and by whom. Repeating the
    /// call on a received handoff changes nothing and reports the stored
    /// record. Check and update run under one connection lock.
    pub fn mark_handoff_received(&self, id: &str, by: &str, now: i64) -> Result<MarkOutcome> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let Some(existing) = query_handoff(&conn, id)? else {
            return Ok(MarkOutcome::NotFound);
        };
        if existing.status == HANDOFF_STATUS_RECEIVED {
            return Ok(MarkOutcome::AlreadyReceived(Box::new(existing)));
        }
        conn.execute(
            "UPDATE handoffs SET status = ?1, received_at = ?2, received_by = ?3
             WHERE id = ?4 AND status = ?5",
            params![HANDOFF_STATUS_RECEIVED, now, by, id, HANDOFF_STATUS_PENDING],
        )?;
        Ok(MarkOutcome::Marked)
    }

    /// Create the `handoffs` table on databases that predate it: one
    /// session-associated structured handoff record per model-invoked save.
    /// Guarded `CREATE TABLE IF NOT EXISTS`, so it is a no-op on a fresh
    /// database and on an already-migrated one. Length `CHECK`s mirror the
    /// handler caps (goal 500 chars, every other text field 2000); the
    /// `steps_json` bound (40000 chars) holds up to five steps of plain text
    /// at the 2000-char cap, and the handler rejects a save whose serialized
    /// steps would exceed it.
    pub(in crate::db) fn migrate_handoffs_table(conn: &Connection) -> Result<()> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS handoffs (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                goal TEXT NOT NULL CHECK (length(goal) <= 500),
                state_json TEXT NOT NULL CHECK (length(state_json) <= 2000),
                running_json TEXT NOT NULL CHECK (length(running_json) <= 2000),
                report_back TEXT NOT NULL CHECK (length(report_back) <= 2000),
                rules_json TEXT NOT NULL CHECK (length(rules_json) <= 2000),
                steps_json TEXT NOT NULL CHECK (length(steps_json) <= 40000),
                created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_handoffs_session
                ON handoffs(session_id);",
        )
        .map_err(|e| anyhow!("Migration failed: {e}"))?;
        Self::migrate_handoff_relay_columns(conn)
    }

    /// Add the receiver and acknowledgement columns to a `handoffs` table
    /// that predates them. Each column is added only when missing, so the
    /// migration is idempotent and runs on fresh and existing databases alike.
    pub(in crate::db) fn migrate_handoff_relay_columns(conn: &Connection) -> Result<()> {
        const COLUMNS: &[(&str, &str)] = &[
            ("receiver_session_id", "TEXT"),
            (
                "status",
                "TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'received'))",
            ),
            ("received_at", "INTEGER"),
            ("received_by", "TEXT"),
        ];
        for (name, ddl) in COLUMNS {
            let has_column: bool = conn
                .query_row(
                    "SELECT COUNT(*) FROM pragma_table_info('handoffs') WHERE name = ?1",
                    params![name],
                    |row| Ok(row.get::<_, i64>(0)? > 0),
                )
                .unwrap_or(false);
            if !has_column {
                conn.execute(&format!("ALTER TABLE handoffs ADD COLUMN {name} {ddl}"), [])
                    .map_err(|e| anyhow!("Migration failed: {e}"))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_db() -> (tempfile::TempDir, Database) {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(&dir.path().join("test.db")).unwrap();
        (dir, db)
    }

    fn insert(db: &Database, id: &str, receiver: &str) {
        db.insert_handoff(&NewHandoff {
            id,
            session_id: "caller",
            receiver_session_id: receiver,
            goal: "g",
            state: "s",
            running_work: "r",
            report_back: "b",
            rules: "u",
            steps_json: "[\"a\"]",
        })
        .unwrap();
    }

    #[test]
    fn insert_records_receiver_and_pending_status() {
        let (_dir, db) = new_db();
        insert(&db, "ho-1", "dest");
        let stored = db.get_handoff("ho-1").unwrap().unwrap();
        assert_eq!(stored.receiver_session_id.as_deref(), Some("dest"));
        assert_eq!(stored.status, "pending");
        assert!(stored.received_at.is_none());
        assert!(stored.received_by.is_none());
    }

    #[test]
    fn list_filters_by_receiver_and_status() {
        let (_dir, db) = new_db();
        insert(&db, "ho-a", "dest");
        insert(&db, "ho-b", "other");
        db.mark_handoff_received("ho-a", "dest", 100).unwrap();
        assert_eq!(db.list_handoffs(None, None).unwrap().len(), 2);
        let to_dest = db.list_handoffs(Some("dest"), None).unwrap();
        assert_eq!(to_dest.len(), 1);
        assert_eq!(to_dest[0].id, "ho-a");
        assert_eq!(
            db.list_handoffs(None, Some("pending")).unwrap()[0].id,
            "ho-b"
        );
        assert_eq!(db.list_handoffs(None, Some("received")).unwrap().len(), 1);
        assert!(db
            .list_handoffs(Some("dest"), Some("pending"))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn mark_received_records_when_and_by_then_repeat_is_no_op() {
        let (_dir, db) = new_db();
        insert(&db, "ho-1", "dest");
        assert!(matches!(
            db.mark_handoff_received("ho-1", "dest", 500).unwrap(),
            MarkOutcome::Marked
        ));
        let stored = db.get_handoff("ho-1").unwrap().unwrap();
        assert_eq!(stored.status, "received");
        assert_eq!(stored.received_at, Some(500));
        assert_eq!(stored.received_by.as_deref(), Some("dest"));
        match db
            .mark_handoff_received("ho-1", "someone-else", 900)
            .unwrap()
        {
            MarkOutcome::AlreadyReceived(h) => {
                assert_eq!(h.received_at, Some(500));
                assert_eq!(h.received_by.as_deref(), Some("dest"));
            }
            other => panic!("expected AlreadyReceived, got {other:?}"),
        }
        let kept = db.get_handoff("ho-1").unwrap().unwrap();
        assert_eq!(
            kept.received_at,
            Some(500),
            "repeat must not rewrite the ack"
        );
    }

    #[test]
    fn mark_received_unknown_id_is_not_found() {
        let (_dir, db) = new_db();
        assert!(matches!(
            db.mark_handoff_received("ho-missing", "dest", 1).unwrap(),
            MarkOutcome::NotFound
        ));
    }

    #[test]
    fn relay_migration_adds_columns_to_old_table() {
        let dir = tempfile::tempdir().unwrap();
        let conn = Connection::open(dir.path().join("old.db")).unwrap();
        conn.execute_batch(
            "CREATE TABLE handoffs (
                id TEXT PRIMARY KEY, session_id TEXT NOT NULL, goal TEXT NOT NULL,
                state_json TEXT NOT NULL, running_json TEXT NOT NULL,
                report_back TEXT NOT NULL, rules_json TEXT NOT NULL,
                steps_json TEXT NOT NULL, created_at INTEGER NOT NULL);
             INSERT INTO handoffs VALUES ('old', 's', 'g', 'a', 'b', 'c', 'd', '[]', 1);",
        )
        .unwrap();
        Database::migrate_handoff_relay_columns(&conn).unwrap();
        Database::migrate_handoff_relay_columns(&conn).unwrap();
        let status: String = conn
            .query_row("SELECT status FROM handoffs WHERE id = 'old'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(status, "pending", "existing rows default to pending");
        let receiver: Option<String> = conn
            .query_row(
                "SELECT receiver_session_id FROM handoffs WHERE id = 'old'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(receiver.is_none());
    }
}
