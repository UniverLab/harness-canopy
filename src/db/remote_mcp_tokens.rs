//! `remote_mcp_tokens` rows: scoped bearer tokens that let
//! `remote.univerlab.org` call this host's MCP surface (Remote MCP).
//!
//! The raw secret is never stored: only its SHA-256 hex digest, next to a
//! public `token_id`. Revocation keeps the row with `revoked_at` set so a
//! listing still shows what was revoked and when. `origin` says who minted
//! the row: `cli` (`canopy remote mcp token create`) or `oauth` (the remote
//! worker's OAuth flow); `client_name` is the OAuth client's name, if any.

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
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
                revoked_at TEXT,
                origin TEXT NOT NULL DEFAULT 'cli',
                client_name TEXT
            );";

/// The columns every read selects, in `row_to_token` order.
const TOKEN_COLUMNS: &str =
    "token_id, label, token_hash, scopes, created_at, expires_at, revoked_at, origin, client_name";

/// The origin of a token minted by `canopy remote mcp token create`.
pub const ORIGIN_CLI: &str = "cli";
/// The origin of an OAuth grant the relay created. The row holds no hash:
/// the relay checks the bearer, this host checks the grant.
pub const ORIGIN_OAUTH: &str = "oauth";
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
    /// `cli` or `oauth`: which path minted the token.
    pub origin: String,
    /// The OAuth client's name, when the token came from OAuth.
    pub client_name: Option<String>,
}

/// Lowercase hex SHA-256 of a raw token. The only form a token is stored in.
pub fn hash_token(raw: &str) -> String {
    Sha256::digest(raw.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Add the `origin` and `client_name` columns to a `remote_mcp_tokens` table
/// that predates them. Existing rows read as `origin = 'cli'`, since only the
/// CLI could mint a token before OAuth existed. A no-op on a current table.
pub(super) fn add_origin_columns(conn: &Connection) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(remote_mcp_tokens)")?;
    let names: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<_>>()?;
    if !names.iter().any(|name| name == "origin") {
        conn.execute_batch(
            "ALTER TABLE remote_mcp_tokens ADD COLUMN origin TEXT NOT NULL DEFAULT 'cli';",
        )?;
    }
    if !names.iter().any(|name| name == "client_name") {
        conn.execute_batch("ALTER TABLE remote_mcp_tokens ADD COLUMN client_name TEXT;")?;
    }
    Ok(())
}

impl Database {
    /// Store a new token row. The caller has already hashed the secret.
    pub fn insert_remote_mcp_token(&self, token: &RemoteMcpToken) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        conn.execute(
            "INSERT INTO remote_mcp_tokens
                (token_id, label, token_hash, scopes, created_at, expires_at, revoked_at, origin, client_name)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                token.token_id,
                token.label,
                token.token_hash,
                token.scopes,
                token.created_at,
                token.expires_at,
                token.revoked_at,
                token.origin,
                token.client_name
            ],
        )?;
        Ok(())
    }

    /// Every token, newest first. Never exposes anything but the hash.
    pub fn list_remote_mcp_tokens(&self) -> Result<Vec<RemoteMcpToken>> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {TOKEN_COLUMNS} FROM remote_mcp_tokens ORDER BY created_at DESC, token_id ASC"
        ))?;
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
                &format!("SELECT {TOKEN_COLUMNS} FROM remote_mcp_tokens WHERE token_id = ?1"),
                [token_id],
                row_to_token,
            )
            .optional()?;
        Ok(token)
    }

    /// One token by its origin and public id. A host token and a grant are
    /// never looked up by id alone.
    pub fn get_remote_mcp_token_by_origin(
        &self,
        origin: &str,
        token_id: &str,
    ) -> Result<Option<RemoteMcpToken>> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let token = conn
            .query_row(
                &format!(
                    "SELECT {TOKEN_COLUMNS} FROM remote_mcp_tokens
                     WHERE token_id = ?1 AND origin = ?2"
                ),
                params![token_id, origin],
                row_to_token,
            )
            .optional()?;
        Ok(token)
    }

    /// Mark a host token (origin `cli`) revoked. `revoked_at` is kept on the
    /// first revocation. Returns whether an active token was found and revoked.
    pub fn revoke_remote_mcp_token(&self, token_id: &str, revoked_at: &str) -> Result<bool> {
        self.revoke_remote_mcp_token_by_origin(ORIGIN_CLI, token_id, revoked_at)
    }

    /// Mark the row of `origin` and `token_id` revoked, if it is active.
    pub fn revoke_remote_mcp_token_by_origin(
        &self,
        origin: &str,
        token_id: &str,
        revoked_at: &str,
    ) -> Result<bool> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        let changed = conn.execute(
            "UPDATE remote_mcp_tokens SET revoked_at = ?3
             WHERE token_id = ?1 AND origin = ?2 AND revoked_at IS NULL",
            params![token_id, origin, revoked_at],
        )?;
        Ok(changed > 0)
    }

    /// Create or refresh an OAuth grant row. A row that is revoked, or that is
    /// a host token, is never touched: a revoked grant stays revoked.
    pub fn upsert_oauth_grant(&self, grant: &RemoteMcpToken) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        conn.execute(
            "INSERT INTO remote_mcp_tokens
                (token_id, label, token_hash, scopes, created_at, expires_at, revoked_at, origin, client_name)
             VALUES (?1, ?2, '', ?3, ?4, ?5, NULL, ?6, ?7)
             ON CONFLICT(token_id) DO UPDATE SET
                label = excluded.label,
                scopes = excluded.scopes,
                expires_at = excluded.expires_at,
                client_name = excluded.client_name
             WHERE remote_mcp_tokens.origin = 'oauth' AND remote_mcp_tokens.revoked_at IS NULL",
            params![
                grant.token_id,
                grant.label,
                grant.scopes,
                grant.created_at,
                grant.expires_at,
                ORIGIN_OAUTH,
                grant.client_name
            ],
        )?;
        Ok(())
    }

    /// Revoke every active token of both origins in one step. Returns the ids
    /// it revoked, sorted, so the caller can publish one revoke per id.
    pub fn revoke_all_remote_mcp_tokens(&self, revoked_at: &str) -> Result<Vec<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut stmt = conn.prepare(
            "SELECT token_id FROM remote_mcp_tokens WHERE revoked_at IS NULL ORDER BY token_id",
        )?;
        let ids: Vec<String> = stmt
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        conn.execute(
            "UPDATE remote_mcp_tokens SET revoked_at = ?1 WHERE revoked_at IS NULL",
            params![revoked_at],
        )?;
        Ok(ids)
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
        origin: row.get(7)?,
        client_name: row.get(8)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A table as it was before `origin` existed, with one row in it.
    fn legacy_db() -> Connection {
        let conn = Connection::open_in_memory().expect("memory db");
        conn.execute_batch(
            "CREATE TABLE remote_mcp_tokens (
                token_id TEXT PRIMARY KEY, label TEXT NOT NULL, token_hash TEXT NOT NULL,
                scopes TEXT NOT NULL, created_at TEXT NOT NULL, expires_at TEXT, revoked_at TEXT);
             INSERT INTO remote_mcp_tokens (token_id, label, token_hash, scopes, created_at)
                VALUES ('old1', 'legacy', 'h', 'read', '2026-01-01T00:00:00+00:00');",
        )
        .expect("legacy table");
        conn
    }

    #[test]
    fn an_old_table_migrates_and_its_rows_read_as_cli() {
        let conn = legacy_db();
        add_origin_columns(&conn).expect("migrate");
        let (origin, client): (String, Option<String>) = conn
            .query_row(
                "SELECT origin, client_name FROM remote_mcp_tokens WHERE token_id = 'old1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("row");
        assert_eq!(origin, ORIGIN_CLI);
        assert_eq!(client, None);
    }

    #[test]
    fn the_migration_is_a_no_op_on_a_current_table() {
        let conn = Connection::open_in_memory().expect("memory db");
        conn.execute_batch(REMOTE_MCP_TOKENS_SCHEMA)
            .expect("schema");
        add_origin_columns(&conn).expect("first run");
        add_origin_columns(&conn).expect("second run");
        let mut stmt = conn
            .prepare("PRAGMA table_info(remote_mcp_tokens)")
            .expect("pragma");
        let names: Vec<String> = stmt
            .query_map([], |row| row.get(1))
            .expect("query")
            .collect::<rusqlite::Result<_>>()
            .expect("names");
        assert_eq!(names.iter().filter(|name| *name == "origin").count(), 1);
    }
}
