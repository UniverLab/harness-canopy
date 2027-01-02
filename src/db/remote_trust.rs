//! Trusted GitHub profiles for remote guests.
//!
//! The owner grants another GitHub user access to remote sessions: either
//! every session (`all_sessions`) or a named set of sessions. Grants are by
//! session *name* — the TUI has no id lookup — so two live sessions that
//! share a name are granted together (v1). Rows live hub-side next to the
//! device registry; the hub enforces them on every offer.

use anyhow::Result;
use rusqlite::{params, OptionalExtension};

use crate::db::Database;

/// The trust tables, shared by the base schema and the migration.
pub(super) const REMOTE_TRUST_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS remote_trust_users (
                login TEXT PRIMARY KEY,
                all_sessions INTEGER NOT NULL DEFAULT 0,
                upload INTEGER NOT NULL DEFAULT 0,
                guest_pubkey TEXT,
                expires_at INTEGER
            );
            CREATE TABLE IF NOT EXISTS remote_trust_grants (
                login TEXT NOT NULL REFERENCES remote_trust_users(login) ON DELETE CASCADE,
                session_name TEXT NOT NULL,
                PRIMARY KEY (login, session_name)
            );
            CREATE TABLE IF NOT EXISTS remote_invites (
                code_hash TEXT PRIMARY KEY,
                login TEXT NOT NULL,
                uid INTEGER NOT NULL,
                expires_at INTEGER NOT NULL,
                used INTEGER NOT NULL DEFAULT 0,
                bound INTEGER NOT NULL DEFAULT 0,
                bind_secret TEXT
            );";

/// One trusted profile with its granted session names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedProfile {
    /// Lowercased GitHub login.
    pub login: String,
    /// Whether the profile grants every session.
    pub all_sessions: bool,
    /// Granted session names, ascending. Empty when `all_sessions`.
    pub sessions: Vec<String>,
    /// Whether the profile may upload files into its granted sessions.
    pub upload: bool,
    /// Whether the all-sessions grant may write into sessions (the
    /// permission beside `all_sessions`; `false` means view-only).
    pub write_all: bool,
    /// Each granted session name with its write permission, ascending by
    /// name. `false` is view-only. Empty when `all_sessions`.
    pub session_permissions: Vec<(String, bool)>,
    /// The guest's registered P-256 public key (base64 SPKI DER), if the
    /// guest bound one at invite redemption. `None` means keyless: every
    /// offer from this login is refused unless it redeems a live invite
    /// with a valid binding proof.
    pub guest_pubkey: Option<String>,
    /// Unix seconds when this grant stops opening the guest door, or `None`
    /// for no limit. A grant with write permission in any session always
    /// carries one (no more than seven days out); a view-only grant may
    /// not. The wire format is RFC 3339 (see `GuestEntry`).
    pub expires_at: Option<i64>,
}

/// Canonical login form: trimmed and lowercased (GitHub logins are
/// case-insensitive, so `OctoCat` and `octocat` are one profile).
fn normalize(login: &str) -> String {
    login.trim().to_lowercase()
}

/// One guest invite: the SHA256 hex of the door (the door itself is never
/// stored), the login it was issued to, that login's GitHub uid, when it
/// stops opening the guest door, and the binding secret the redeeming
/// offer's MAC is checked against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteInvite {
    /// SHA256 hex of the canonical `CNR-…` door.
    pub code_hash: String,
    /// Lowercased GitHub login the invite was issued to.
    pub login: String,
    /// That login's GitHub uid, resolved at issue time.
    pub uid: u64,
    /// Unix seconds when the invite stops opening the door.
    pub expires_at: i64,
    /// Whether the invite is spent. Nothing sets this any more: a redeemed
    /// invite is bound, not burnt, so it stays live until it expires or is
    /// revoked.
    pub used: bool,
    /// Whether a guest's redeeming offer bound its key to this invite. A
    /// bound invite keeps opening the door for that device until it expires
    /// or is revoked.
    pub bound: bool,
    /// The 26-symbol binding secret, or `None` once the invite is bound,
    /// expired or revoked — a bound or expired invite can never bind a
    /// second key.
    pub secret: Option<String>,
}

/// One login's granted names with their write permissions, ascending.
fn grant_rows(conn: &rusqlite::Connection, login: &str) -> Result<Vec<(String, bool)>> {
    let mut stmt = conn.prepare(
        "SELECT session_name, write FROM remote_trust_grants WHERE login = ?1 ORDER BY session_name ASC",
    )?;
    let rows = stmt
        .query_map([login], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? != 0))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// One `remote_trust_users` row as the readers carry it: the stored flags,
/// the guest key and the grant expiry.
struct TrustRow {
    all: i64,
    upload: i64,
    write: i64,
    guest_pubkey: Option<String>,
    expires_at: Option<i64>,
}

/// Build a profile from its user-row flags `(all_sessions, upload, write)`
/// and its grant rows. The named sessions are listed without their write
/// flag in `sessions`, which keeps the names ascending as stored.
fn profile_from(
    login: String,
    (all, upload, write): (i64, i64, i64),
    session_permissions: Vec<(String, bool)>,
    guest_pubkey: Option<String>,
    expires_at: Option<i64>,
) -> TrustedProfile {
    TrustedProfile {
        login,
        all_sessions: all != 0,
        sessions: session_permissions
            .iter()
            .map(|(name, _)| name.clone())
            .collect(),
        upload: upload != 0,
        write_all: write != 0,
        session_permissions,
        guest_pubkey,
        expires_at,
    }
}

impl Database {
    /// Trust a login, or update its `all_sessions` flag when already trusted.
    /// A new row is view-only (`write = 0`); an existing row keeps its
    /// stored write permission. Grants are replaced separately through
    /// [`Self::set_grants`].
    pub fn upsert_trust(&self, login: &str, all_sessions: bool) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        conn.execute(
            "INSERT INTO remote_trust_users (login, all_sessions, write)
             VALUES (?1, ?2, 0)
             ON CONFLICT(login) DO UPDATE SET all_sessions = excluded.all_sessions",
            params![normalize(login), i64::from(all_sessions)],
        )?;
        Ok(())
    }

    /// Forget a login and its grants. Returns whether a row was removed.
    pub fn remove_trust(&self, login: &str) -> Result<bool> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        let login = normalize(login);
        conn.execute("DELETE FROM remote_trust_grants WHERE login = ?1", [&login])?;
        let removed = conn.execute("DELETE FROM remote_trust_users WHERE login = ?1", [&login])?;
        Ok(removed > 0)
    }

    /// One trusted profile with its grants, or `None` when untrusted.
    pub fn get_trust(&self, login: &str) -> Result<Option<TrustedProfile>> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let login = normalize(login);
        let flags: Option<TrustRow> = conn
            .query_row(
                "SELECT all_sessions, upload, write, guest_pubkey, expires_at FROM remote_trust_users WHERE login = ?1",
                [&login],
                |row| {
                    Ok(TrustRow {
                        all: row.get(0)?,
                        upload: row.get(1)?,
                        write: row.get(2)?,
                        guest_pubkey: row.get(3)?,
                        expires_at: row.get(4)?,
                    })
                },
            )
            .optional()?;
        let Some(flags) = flags else {
            return Ok(None);
        };
        let session_permissions = grant_rows(&conn, &login)?;
        Ok(Some(profile_from(
            login,
            (flags.all, flags.upload, flags.write),
            session_permissions,
            flags.guest_pubkey,
            flags.expires_at,
        )))
    }

    /// Every trusted profile, ascending by login.
    pub fn list_trust(&self) -> Result<Vec<TrustedProfile>> {
        let logins: Vec<(String, TrustRow)> = {
            let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
            let mut stmt = conn.prepare(
                "SELECT login, all_sessions, upload, write, guest_pubkey, expires_at FROM remote_trust_users ORDER BY login ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get(0)?,
                    TrustRow {
                        all: row.get(1)?,
                        upload: row.get(2)?,
                        write: row.get(3)?,
                        guest_pubkey: row.get(4)?,
                        expires_at: row.get(5)?,
                    },
                ))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut profiles = Vec::with_capacity(logins.len());
        for (login, flags) in logins {
            let session_permissions = self.grant_permissions(&login)?;
            profiles.push(profile_from(
                login,
                (flags.all, flags.upload, flags.write),
                session_permissions,
                flags.guest_pubkey,
                flags.expires_at,
            ));
        }
        Ok(profiles)
    }

    /// Set one login's grant expiry (Unix seconds), or clear it with `None`.
    /// A missing row updates nothing. The caller validates the write rule
    /// (a writable grant keeps a near expiry); this only stores.
    pub fn set_expires_at(&self, login: &str, expires_at: Option<i64>) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        conn.execute(
            "UPDATE remote_trust_users SET expires_at = ?1 WHERE login = ?2",
            params![expires_at, normalize(login)],
        )?;
        Ok(())
    }

    /// Record a guest's public key (base64 SPKI DER) for one login. Called
    /// once at invite redemption when the guest proves possession of the
    /// matching private key; the stored key is never overwritten here, so
    /// callers must check the profile has no key first.
    pub fn set_guest_pubkey(&self, login: &str, spki_b64: &str) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        conn.execute(
            "UPDATE remote_trust_users SET guest_pubkey = ?1 WHERE login = ?2",
            params![spki_b64, normalize(login)],
        )?;
        Ok(())
    }

    /// Set one login's upload grant (default deny). Both [`Self::upsert_trust`]
    /// and [`Self::set_grants`] leave it untouched, so only this call opens
    /// the door.
    pub fn set_upload(&self, login: &str, upload: bool) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        conn.execute(
            "UPDATE remote_trust_users SET upload = ?1 WHERE login = ?2",
            params![i64::from(upload), normalize(login)],
        )?;
        Ok(())
    }

    /// Replace a login's granted session names wholesale, every name
    /// view-only (`write = 0`). Test helper: the operator path always names
    /// each session's permission through [`Self::set_grants_with_write`].
    #[cfg(test)]
    pub fn set_grants(&self, login: &str, sessions: &[String]) -> Result<()> {
        let named: Vec<(String, bool)> =
            sessions.iter().map(|name| (name.clone(), false)).collect();
        self.set_grants_with_write(login, &named)
    }

    /// Replace a login's granted session names wholesale, each with its
    /// write permission (`true` writes, `false` is view-only).
    pub fn set_grants_with_write(&self, login: &str, sessions: &[(String, bool)]) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        let login = normalize(login);
        conn.execute("DELETE FROM remote_trust_grants WHERE login = ?1", [&login])?;
        for (name, write) in sessions {
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            conn.execute(
                "INSERT OR IGNORE INTO remote_trust_grants (login, session_name, write) VALUES (?1, ?2, ?3)",
                params![login, name, i64::from(*write)],
            )?;
        }
        Ok(())
    }

    /// Set the all-sessions grant's write permission (`false` is view-only).
    /// Leaves every other flag and the named grants untouched.
    pub fn set_write_all(&self, login: &str, write: bool) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        conn.execute(
            "UPDATE remote_trust_users SET write = ?1 WHERE login = ?2",
            params![i64::from(write), normalize(login)],
        )?;
        Ok(())
    }

    /// One login's granted names with their write permissions, ascending.
    fn grant_permissions(&self, login: &str) -> Result<Vec<(String, bool)>> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        grant_rows(&conn, login)
    }

    /// Store one invite by its door hash. The cleartext door never reaches
    /// this table — the caller hashes it first and prints it once — and
    /// the binding secret rides alongside for the redeeming MAC check.
    pub fn insert_invite(
        &self,
        code_hash: &str,
        login: &str,
        uid: u64,
        expires_at: i64,
        secret: &str,
    ) -> Result<()> {
        let uid = i64::try_from(uid).map_err(|_| anyhow::anyhow!("invite uid out of range"))?;
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        conn.execute(
            "INSERT INTO remote_invites (code_hash, login, uid, expires_at, used, bind_secret)
             VALUES (?1, ?2, ?3, ?4, 0, ?5)",
            params![code_hash, normalize(login), uid, expires_at, secret],
        )?;
        Ok(())
    }

    /// Every invite, ascending by login then hash (deterministic, so the
    /// `guest_allow` publish and its fingerprint are stable).
    pub fn list_invites(&self) -> Result<Vec<RemoteInvite>> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut stmt = conn.prepare(
            "SELECT code_hash, login, uid, expires_at, used, bind_secret, bound FROM remote_invites
             ORDER BY login ASC, code_hash ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let uid: i64 = row.get(2)?;
            let used: i64 = row.get(4)?;
            Ok(RemoteInvite {
                code_hash: row.get(0)?,
                login: row.get(1)?,
                uid: u64::try_from(uid).unwrap_or(0),
                expires_at: row.get(3)?,
                used: used != 0,
                bound: row.get::<_, i64>(6)? != 0,
                secret: row.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Every live (unused, unexpired) invite for one login at `now`,
    /// ascending by hash. The redeeming MAC is checked against these rows'
    /// secrets.
    pub fn live_invites_for_login(&self, login: &str, now: i64) -> Result<Vec<RemoteInvite>> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut stmt = conn.prepare(
            "SELECT code_hash, login, uid, expires_at, used, bind_secret, bound FROM remote_invites
             WHERE login = ?1 AND used = 0 AND expires_at > ?2
             ORDER BY code_hash ASC",
        )?;
        let rows = stmt.query_map(params![normalize(login), now], |row| {
            let uid: i64 = row.get(2)?;
            let used: i64 = row.get(4)?;
            Ok(RemoteInvite {
                code_hash: row.get(0)?,
                login: row.get(1)?,
                uid: u64::try_from(uid).unwrap_or(0),
                expires_at: row.get(3)?,
                used: used != 0,
                bound: row.get::<_, i64>(6)? != 0,
                secret: row.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Whether `login` holds a live bound invite at `now`: a key bound to
    /// an invite opens the door only while that invite is still live, so
    /// expiry or revocation closes it even though the key stays registered.
    pub fn has_bound_invite(&self, login: &str, now: i64) -> Result<bool> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let found: i64 = conn.query_row(
            "SELECT COUNT(*) FROM remote_invites
             WHERE login = ?1 AND used = 0 AND bound = 1 AND expires_at > ?2",
            params![normalize(login), now],
            |row| row.get(0),
        )?;
        Ok(found > 0)
    }

    /// Forget the binding secrets of expired invites. The rows stay (the
    /// CLI still reports them as `expired`), but a secret past its invite
    /// can never bind a key again.
    pub fn purge_expired_invite_secrets(&self, now: i64) -> Result<u64> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        let purged = conn.execute(
            "UPDATE remote_invites SET bind_secret = NULL
             WHERE expires_at <= ?1 AND bind_secret IS NOT NULL",
            [now],
        )?;
        Ok(purged as u64)
    }

    /// Revoke one invite by its code hash, in any state. Returns whether a
    /// row was removed.
    pub fn revoke_invite(&self, code_hash: &str) -> Result<bool> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        let removed = conn.execute(
            "DELETE FROM remote_invites WHERE code_hash = ?1",
            [code_hash],
        )?;
        Ok(removed > 0)
    }

    /// Revoke every live (unused, unexpired) invite for one login. Returns
    /// how many rows were removed.
    pub fn revoke_invites_for_login(&self, login: &str, now: i64) -> Result<u64> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        let removed = conn.execute(
            "DELETE FROM remote_invites WHERE login = ?1 AND used = 0 AND expires_at > ?2",
            params![normalize(login), now],
        )?;
        Ok(removed as u64)
    }

    /// Bind every live invite for one uid to the redeeming device: the
    /// accepted guest offer has built its answer, so the invite is bound,
    /// not spent. Binding forgets the secret, so a bound invite can never
    /// bind a second key, and it stays live (`used = 0`) until it expires
    /// or is revoked. Returns how many rows were bound.
    pub fn bind_invites_for_uid(&self, uid: u64, now: i64) -> Result<u64> {
        let uid = i64::try_from(uid).map_err(|_| anyhow::anyhow!("invite uid out of range"))?;
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        let bound = conn.execute(
            "UPDATE remote_invites SET bound = 1, bind_secret = NULL WHERE uid = ?1 AND used = 0 AND expires_at > ?2",
            params![uid, now],
        )?;
        Ok(bound as u64)
    }

    /// Create the trust tables on databases that predate them. Guarded
    /// `CREATE TABLE IF NOT EXISTS` — a no-op on a fresh database (already
    /// in `BASE_SCHEMA_BATCHES`) and on an already-migrated one.
    pub(super) fn migrate_remote_trust(conn: &rusqlite::Connection) -> Result<()> {
        conn.execute_batch(super::remote_trust::REMOTE_TRUST_SCHEMA)
            .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;
        // The `upload` grant postdates the table: every existing profile
        // stays deny (the column default) until explicitly opened.
        let has_upload: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('remote_trust_users') WHERE name = 'upload'",
                [],
                |row| Ok(row.get::<_, i32>(0)? > 0),
            )
            .unwrap_or(false);
        if !has_upload {
            conn.execute(
                "ALTER TABLE remote_trust_users ADD COLUMN upload INTEGER NOT NULL DEFAULT 0",
                [],
            )
            .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;
        }
        // The guest key postdates the table too: a keyless login (NULL)
        // is refused until it redeems a fresh invite, so existing
        // profiles stay keyless.
        let has_key: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('remote_trust_users') WHERE name = 'guest_pubkey'",
                [],
                |row| Ok(row.get::<_, i32>(0)? > 0),
            )
            .unwrap_or(false);
        if !has_key {
            conn.execute(
                "ALTER TABLE remote_trust_users ADD COLUMN guest_pubkey TEXT",
                [],
            )
            .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;
        }
        // The binding secret postdates the invite table too: old and burnt
        // rows carry NULL, so they can never bind a key.
        let has_secret: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('remote_invites') WHERE name = 'bind_secret'",
                [],
                |row| Ok(row.get::<_, i32>(0)? > 0),
            )
            .unwrap_or(false);
        if !has_secret {
            conn.execute("ALTER TABLE remote_invites ADD COLUMN bind_secret TEXT", [])
                .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;
        }
        // The bound flag postdates the invite table: existing rows are
        // unbound (0), so their secrets still bind a key on redeem.
        let has_bound: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('remote_invites') WHERE name = 'bound'",
                [],
                |row| Ok(row.get::<_, i32>(0)? > 0),
            )
            .unwrap_or(false);
        if !has_bound {
            conn.execute(
                "ALTER TABLE remote_invites ADD COLUMN bound INTEGER NOT NULL DEFAULT 0",
                [],
            )
            .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;
        }
        // The write permission postdates both grant tables: the column
        // default (1) keeps every existing row writing, so no guest changes
        // until its owner narrows it.
        for table in ["remote_trust_users", "remote_trust_grants"] {
            add_write_column(conn, table)?;
        }
        // The grant expiry postdates the trust table: existing rows carry
        // NULL (no limit), so no guest changes until its owner sets one.
        let has_expiry: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('remote_trust_users') WHERE name = 'expires_at'",
                [],
                |row| Ok(row.get::<_, i32>(0)? > 0),
            )
            .unwrap_or(false);
        if !has_expiry {
            conn.execute(
                "ALTER TABLE remote_trust_users ADD COLUMN expires_at INTEGER",
                [],
            )
            .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;
        }
        Ok(())
    }
}

/// Add the `write` permission column to a trust table when it is missing.
/// Existing rows take the default `1` (writing), so no guest changes.
fn add_write_column(conn: &rusqlite::Connection, table: &str) -> Result<()> {
    let has_write: bool = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = 'write'",
            [table],
            |row| Ok(row.get::<_, i32>(0)? > 0),
        )
        .unwrap_or(false);
    if !has_write {
        conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN write INTEGER NOT NULL DEFAULT 1"),
            [],
        )
        .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;
    }
    Ok(())
}
