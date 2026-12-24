//! Owner approvals and trust windows for the Remote MCP `workspace` tool.
//!
//! An `exec` without trust mode parks as a row in `workspace_approvals` until
//! the owner decides it. A trust window is a row in `workspace_trust` that
//! lets `exec` run without asking until `trust_until` (unix seconds).

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};

use super::Database;

/// Tables behind the `workspace` tool. Guarded `IF NOT EXISTS`, so it runs on
/// every open and on databases that predate it.
pub const WORKSPACE_APPROVALS_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS workspace_approvals (
    approval_id TEXT PRIMARY KEY,
    token_id TEXT NOT NULL,
    project_hash TEXT NOT NULL,
    command TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('pending', 'approved', 'rejected', 'used')),
    created_at INTEGER NOT NULL,
    decided_at INTEGER
);
CREATE TABLE IF NOT EXISTS workspace_trust (
    token_id TEXT NOT NULL,
    project_hash TEXT NOT NULL,
    trust_until INTEGER NOT NULL,
    PRIMARY KEY (token_id, project_hash)
);
";

/// One parked or decided `exec` approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceApproval {
    pub approval_id: String,
    pub token_id: String,
    pub project_hash: String,
    pub command: String,
    pub status: String,
}

impl Database {
    /// Create the `workspace_approvals` and `workspace_trust` tables on
    /// databases that predate the Remote MCP `workspace` tool.
    pub(in crate::db) fn migrate_workspace_approvals(conn: &Connection) -> Result<()> {
        conn.execute_batch(WORKSPACE_APPROVALS_SCHEMA)
            .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;
        Ok(())
    }

    /// Park a new `exec` request as `pending`.
    pub fn insert_workspace_approval(
        &self,
        approval: &WorkspaceApproval,
        created_at: i64,
    ) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow::anyhow!("Lock poisoned: {}", e))?;
        conn.execute(
            "INSERT INTO workspace_approvals
             (approval_id, token_id, project_hash, command, status, created_at)
             VALUES (?1, ?2, ?3, ?4, 'pending', ?5)",
            rusqlite::params![
                approval.approval_id,
                approval.token_id,
                approval.project_hash,
                approval.command,
                created_at
            ],
        )?;
        Ok(())
    }

    /// One approval by id, or `None` when no such request exists.
    pub fn get_workspace_approval(&self, approval_id: &str) -> Result<Option<WorkspaceApproval>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow::anyhow!("Lock poisoned: {}", e))?;
        let row = conn
            .query_row(
                "SELECT approval_id, token_id, project_hash, command, status
                 FROM workspace_approvals WHERE approval_id = ?1",
                rusqlite::params![approval_id],
                |row| {
                    Ok(WorkspaceApproval {
                        approval_id: row.get(0)?,
                        token_id: row.get(1)?,
                        project_hash: row.get(2)?,
                        command: row.get(3)?,
                        status: row.get(4)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    /// Move an approval to `status` (`approved`, `rejected` or `used`) when
    /// it is currently `from`. Returns whether a row changed, so a decision
    /// is made once.
    pub fn transition_workspace_approval(
        &self,
        approval_id: &str,
        from: &str,
        to: &str,
        decided_at: i64,
    ) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow::anyhow!("Lock poisoned: {}", e))?;
        let changed = conn.execute(
            "UPDATE workspace_approvals SET status = ?3, decided_at = ?4
             WHERE approval_id = ?1 AND status = ?2",
            rusqlite::params![approval_id, from, to, decided_at],
        )?;
        Ok(changed == 1)
    }

    /// Set or replace the trust window for one token and project.
    pub fn set_workspace_trust(
        &self,
        token_id: &str,
        project_hash: &str,
        trust_until: i64,
    ) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow::anyhow!("Lock poisoned: {}", e))?;
        conn.execute(
            "INSERT INTO workspace_trust (token_id, project_hash, trust_until)
             VALUES (?1, ?2, ?3)
             ON CONFLICT (token_id, project_hash) DO UPDATE SET trust_until = excluded.trust_until",
            rusqlite::params![token_id, project_hash, trust_until],
        )?;
        Ok(())
    }

    /// The trust window's end for one token and project, if one is set.
    pub fn get_workspace_trust(&self, token_id: &str, project_hash: &str) -> Result<Option<i64>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow::anyhow!("Lock poisoned: {}", e))?;
        let until = conn
            .query_row(
                "SELECT trust_until FROM workspace_trust
                 WHERE token_id = ?1 AND project_hash = ?2",
                rusqlite::params![token_id, project_hash],
                |row| row.get(0),
            )
            .optional()?;
        Ok(until)
    }

    /// Remove a trust window. Returns whether one existed.
    pub fn clear_workspace_trust(&self, token_id: &str, project_hash: &str) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow::anyhow!("Lock poisoned: {}", e))?;
        let removed = conn.execute(
            "DELETE FROM workspace_trust WHERE token_id = ?1 AND project_hash = ?2",
            rusqlite::params![token_id, project_hash],
        )?;
        Ok(removed == 1)
    }
}

/// A parked `exec` request waiting on the owner, with when it was parked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingWorkspaceApproval {
    pub approval_id: String,
    pub token_id: String,
    pub project_hash: String,
    pub command: String,
    /// Unix seconds when the request was parked.
    pub created_at: i64,
}

impl Database {
    /// Every approval still `pending`, oldest first.
    pub fn list_pending_workspace_approvals(&self) -> Result<Vec<PendingWorkspaceApproval>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow::anyhow!("Lock poisoned: {}", e))?;
        let mut stmt = conn.prepare(
            "SELECT approval_id, token_id, project_hash, command, created_at
             FROM workspace_approvals WHERE status = 'pending'
             ORDER BY created_at ASC, approval_id ASC",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(PendingWorkspaceApproval {
                    approval_id: row.get(0)?,
                    token_id: row.get(1)?,
                    project_hash: row.get(2)?,
                    command: row.get(3)?,
                    created_at: row.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}
