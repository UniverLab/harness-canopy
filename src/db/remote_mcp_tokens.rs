//! `remote_mcp_tokens` rows: scoped bearer tokens that let
//! `remote.univerlab.org` call this host's MCP surface (Remote MCP, phase 1).
//!
//! The raw secret is never stored: only its SHA-256 hex digest, next to a
//! public `token_id`. Revocation keeps the row with `revoked_at` set so a
//! listing still shows what was revoked and when.

use anyhow::Result;
use rusqlite::{params, OptionalExtension};
use sha2::{Digest as _, Sha256};

use crate::db::Database;

/// The `remote_mcp_tokens` table, shared by the base schema and the migration.
pub(super) const REMOTE_MCP_TOKENS_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS remote_mcp_tokens (
                token_id TEXT PRIMARY KEY,
                label TEXT NOT NULL,
                token_hash TEXT NOT NULL,
                scopes TEXT NOT NULL,
                created_at TEXT NOT NULL,
                expires_at TEXT,
                revoked_at TEXT
            );";

/// One Remote MCP token. Carries the hash, never the secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteMcpToken {
    /// Public identifier the relay forwards with each request.
    pub token_id: String,
    /// Human label given at creation.
    pub label: String,
    /// Lowercase hex SHA-256 of the raw bearer secret.
    pub token_hash: String,
    /// Comma-separated granted scopes, e.g. `read,orchestrate`.
    pub scopes: String,
    /// RFC 3339 UTC.
    pub created_at: String,
    /// RFC 3339 UTC, `None` for a token that never expires.
    pub expires_at: Option<String>,
    /// RFC 3339 UTC, `None` while the token is active.
    pub revoked_at: Option<String>,
}

/// Lowercase hex SHA-256 of a raw token. The only form a token is stored in.
pub fn hash_token(raw: &str) -> String {
    Sha256::digest(raw.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

impl Database {
    /// Store a new token row. The caller has already hashed the secret.
    pub fn insert_remote_mcp_token(&self, token: &RemoteMcpToken) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        conn.execute(
            "INSERT INTO remote_mcp_tokens
                (token_id, label, token_hash, scopes, created_at, expires_at, revoked_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                token.token_id,
                token.label,
                token.token_hash,
                token.scopes,
                token.created_at,
                token.expires_at,
                token.revoked_at
            ],
        )?;
        Ok(())
    }

    /// Every token, newest first. Never exposes anything but the hash.
    pub fn list_remote_mcp_tokens(&self) -> Result<Vec<RemoteMcpToken>> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut stmt = conn.prepare(
            "SELECT token_id, label, token_hash, scopes, created_at, expires_at, revoked_at
             FROM remote_mcp_tokens ORDER BY created_at DESC, token_id ASC",
        )?;
        let rows = stmt.query_map([], row_to_token)?;
        let mut tokens = Vec::new();
        for row in rows {
            tokens.push(row?);
        }
        Ok(tokens)
    }

    /// One token by its public id.
    pub fn get_remote_mcp_token(&self, token_id: &str) -> Result<Option<RemoteMcpToken>> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let token = conn
            .query_row(
                "SELECT token_id, label, token_hash, scopes, created_at, expires_at, revoked_at
                 FROM remote_mcp_tokens WHERE token_id = ?1",
                [token_id],
                row_to_token,
            )
            .optional()?;
        Ok(token)
    }

    /// Mark a token revoked. `revoked_at` is kept on the first revocation.
    /// Returns whether an active token was found and revoked.
    pub fn revoke_remote_mcp_token(&self, token_id: &str, revoked_at: &str) -> Result<bool> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        let changed = conn.execute(
            "UPDATE remote_mcp_tokens SET revoked_at = ?2
             WHERE token_id = ?1 AND revoked_at IS NULL",
            params![token_id, revoked_at],
        )?;
        Ok(changed > 0)
    }
}

fn row_to_token(row: &rusqlite::Row<'_>) -> rusqlite::Result<RemoteMcpToken> {
    Ok(RemoteMcpToken {
        token_id: row.get(0)?,
        label: row.get(1)?,
        token_hash: row.get(2)?,
        scopes: row.get(3)?,
        created_at: row.get(4)?,
        expires_at: row.get(5)?,
        revoked_at: row.get(6)?,
    })
}
