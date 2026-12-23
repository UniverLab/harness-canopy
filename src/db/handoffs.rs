//! Model-invoked handoff ("relevo") records: one structured row per saved
//! handoff, session-associated so a future session can pick work up cold.
//! Delivery itself reuses the existing scheduled-prompt path — this module
//! only stores the record, never schedules or fires anything.

use anyhow::{anyhow, Result};
use rusqlite::{params, Connection};

use crate::db::Database;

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
    /// JSON array of exactly the next 3 steps.
    pub steps_json: String,
    pub created_at: i64,
}

/// Field values for a new handoff row. Length caps are enforced by the
/// handler before this point; the DDL `CHECK`s below are the backstop.
pub struct NewHandoff<'a> {
    pub id: &'a str,
    pub session_id: &'a str,
    pub goal: &'a str,
    pub state: &'a str,
    pub running_work: &'a str,
    pub report_back: &'a str,
    pub rules: &'a str,
    pub steps_json: &'a str,
}

impl Database {
    /// Insert one handoff record.
    pub fn insert_handoff(&self, handoff: &NewHandoff<'_>) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let now = chrono::Utc::now().timestamp();
        conn.execute(
            "INSERT INTO handoffs (id, session_id, goal, state_json, running_json, report_back, rules_json, steps_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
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

    /// Fetch one handoff record by id. Read side of the handoffs table for
    /// a future handoff browser; the delivery path only needs the
    /// scheduled-prompt copy, so production code does not call this yet.
    #[allow(dead_code)]
    pub fn get_handoff(&self, id: &str) -> Result<Option<Handoff>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let mut stmt = conn.prepare(
            "SELECT id, session_id, goal, state_json, running_json, report_back, rules_json, steps_json, created_at
             FROM handoffs WHERE id = ?1",
        )?;
        let mut rows = stmt.query_map(params![id], |row| {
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
            })
        })?;
        match rows.next() {
            None => Ok(None),
            Some(row) => Ok(Some(row?)),
        }
    }

    /// Create the `handoffs` table on databases that predate it: one
    /// session-associated structured handoff record per model-invoked save.
    /// Guarded `CREATE TABLE IF NOT EXISTS`, so it is a no-op on a fresh
    /// database and on an already-migrated one. Length `CHECK`s mirror the
    /// handler caps (goal 500 chars, every other text field 2000); the
    /// `steps_json` bound holds the JSON array of all 3 steps, so it allows
    /// 3 x 2000 content chars with each char at up to 6 chars when
    /// JSON-escaped (`\uXXXX`) plus array overhead.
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
        Ok(())
    }
}
