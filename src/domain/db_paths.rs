//! The one place that knows the live database's file name.
//!
//! The live file is [`DB_FILE_NAME`] (`canopy.db`); [`OLD_DB_FILE_NAME`]
//! (`background_agents.db`, an earlier product name) is kept only so startup
//! can migrate it once (see [`migrate_legacy_database`]). What every caller
//! — the daemon, the TUI, and every CLI subcommand that touches the
//! database — needs is to agree on where it is, so [`database_path`] is the
//! only place that joins the file name onto a data directory, and
//! [`resolve_database_path`] is the only place that decides which file to
//! open. A literal repeated at every call site is what let one of them
//! (`canopy spec`, before it was rewritten to delegate through the daemon
//! instead of opening the database itself) resolve a different file than
//! everyone else without anything noticing.
//!
//! Lives in `domain` rather than `db` because `domain` is compiled
//! standalone by the standalone RAG search example without the `db` module present;
//! `db` and `daemon` can depend on this, not the other way around. The
//! migration therefore takes `other_instance_may_be_running` as a plain
//! bool (computed once by the caller via
//! `daemon::process::other_instance_may_be_running`) and talks to SQLite
//! only through the `rusqlite` crate, never through `crate::db`.

use std::path::{Path, PathBuf};

mod classify;
pub use classify::*;

#[cfg(test)]
mod tests;

/// The live database's file name.
pub const DB_FILE_NAME: &str = "canopy.db";

/// The pre-rename file name. Startup migrates it to [`DB_FILE_NAME`] once;
/// after that it is only ever read as a stale-leftover signal.
pub const OLD_DB_FILE_NAME: &str = "background_agents.db";

/// SQLite sidecar companions moved alongside the database itself.
const SIDECAR_SUFFIXES: &[&str] = &["-wal", "-shm"];

/// Resolve the live database's path from the canopy data directory.
pub fn database_path(data_dir: &Path) -> PathBuf {
    data_dir.join(DB_FILE_NAME)
}

/// The legacy database's path: only used to detect a pending or completed
/// migration, opened as the live database only while the migration is
/// deferred (see [`resolve_database_path`]).
pub fn old_database_path(data_dir: &Path) -> PathBuf {
    data_dir.join(OLD_DB_FILE_NAME)
}

/// Real `~/.canopy` for tests only: resolved from the OS account database
/// (`getpwuid(geteuid)`), never from `$HOME`/`dirs::home_dir()`, because
/// parallel tests mutate `$HOME` and it must not define "real".
/// Production never calls this (`cfg!(test)` guards every caller).
#[cfg(test)]
pub(crate) fn real_canopy_dir_for_tests() -> Option<PathBuf> {
    // SAFETY: `getpwuid` returns a pointer to static storage or null; we
    // only read `pw_dir` while it is non-null and never free it.
    unsafe {
        let uid = libc::geteuid();
        let entry = libc::getpwuid(uid);
        if entry.is_null() || (*entry).pw_dir.is_null() {
            return None;
        }
        let dir = std::ffi::CStr::from_ptr((*entry).pw_dir).to_string_lossy();
        if dir.is_empty() {
            return None;
        }
        Some(PathBuf::from(dir.as_ref()).join(".canopy"))
    }
}

/// True when `child == parent` or `child` is strictly below `parent`,
/// compared component by component so `/h/.canopy2` is not under
/// `/h/.canopy`. Test-only; production never calls this.
#[cfg(test)]
fn is_under(child: &Path, parent: &Path) -> bool {
    let mut child_parts = child.components();
    for part in parent.components() {
        if child_parts.next() != Some(part) {
            return false;
        }
    }
    true
}

/// Refusal message naming `path` and pointing at a temporary directory.
/// Returned as `Err`, never panicking, so `migrate_legacy_database` (which
/// has a `Result`) can propagate it without touching any file.
#[cfg(test)]
fn real_dir_refusal(path: &Path) -> String {
    format!(
        "refusing to open canopy database '{}': tests must use a temporary directory, never the real ~/.canopy",
        path.display()
    )
}

/// `Some(refusal)` when `dir` is the real `~/.canopy` (or below it) in a
/// test build, `None` otherwise (production, or an unresolvable account).
/// Pure predicate: touches no files.
#[cfg(test)]
pub(crate) fn refuse_real_canopy_dir(dir: &Path) -> Option<String> {
    // `#[cfg(test)]` on this fn is the production gate (no runtime `cfg!`
    // check here: it would read as unreachable under `-D warnings`).
    let real = real_canopy_dir_for_tests()?;
    if is_under(dir, &real) {
        Some(real_dir_refusal(dir))
    } else {
        None
    }
}

/// Decide which database file the engine starts on, migrating the legacy
/// file when that is safe. Returns the path to open plus an optional
/// one-line warning the caller reports once.
///
/// Order: a `canopy.db` holding canopy's schema always wins and is never
/// overwritten — even when `background_agents.db` still exists, in which
/// case the warning names the untouched leftover. A `canopy.db` that is
/// missing or empty (zero bytes, or a SQLite header with no tables) defers
/// to the legacy file while another instance may hold it — without ever
/// creating `canopy.db` — and migrates otherwise. A `canopy.db` that is
/// foreign or unreadable is never treated as empty: with a legacy file the
/// engine starts on it (deferred) or refuses with an error naming both
/// files, and without one the open fails on the damaged file. Any migration
/// failure leaves the original untouched and starts on the legacy file.
/// With neither file present the fresh path is returned; zero-byte garbage
/// is removed so creation starts clean.
pub fn resolve_database_path(
    data_dir: &Path,
    other_instance_may_be_running: bool,
) -> anyhow::Result<(PathBuf, Option<String>)> {
    // Test-only tripwire (attribute-gated, so production builds do not
    // change): fail before any file is touched. The refusal is an `Err`
    // with the same message `migrate_legacy_database` refuses with.
    #[cfg(test)]
    if let Some(refusal) = refuse_real_canopy_dir(data_dir) {
        anyhow::bail!("{refusal}");
    }
    let new_path = database_path(data_dir);
    let old_path = old_database_path(data_dir);
    let legacy_exists = old_path.exists();
    match decide(
        classify_canopy_db(&new_path),
        legacy_exists,
        other_instance_may_be_running,
        &new_path,
        &old_path,
    ) {
        Decision::UseNew { warning } => {
            let warning = warning.then(|| stale_legacy_warning(&old_path, &new_path));
            if !legacy_exists {
                remove_zero_byte_garbage(&new_path);
            }
            Ok((new_path, warning))
        }
        Decision::UseLegacy { warning } => Ok((old_path, Some(warning))),
        Decision::Migrate => match migrate_legacy_database(data_dir, other_instance_may_be_running)
        {
            Ok(()) => Ok((new_path, None)),
            Err(error) => Ok((
                old_path.clone(),
                Some(format!(
                    "legacy database migration did not run ({error:#}); \
                     starting on '{}'",
                    old_path.display(),
                )),
            )),
        },
        Decision::Refuse { reason } => {
            anyhow::bail!(
                "live database '{}' is not a usable canopy database ({reason}); \
                 legacy database '{}' left untouched",
                new_path.display(),
                old_path.display(),
            )
        }
    }
}

/// The pure routing choice behind [`resolve_database_path`]: no files are
/// touched here, so the upgrade sequence is testable without side effects.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Decision {
    /// Start on `canopy.db`; report the stale-legacy warning when `warning`.
    UseNew { warning: bool },
    /// Start on the legacy file; the warning says why.
    UseLegacy { warning: String },
    /// Run [`migrate_legacy_database`] now.
    Migrate,
    /// Report an error naming both files; touch nothing.
    Refuse { reason: &'static str },
}

/// Pure route from the `canopy.db` classification, legacy presence, and
/// whether another instance may hold the legacy file.
fn decide(
    state: CanopyDbState,
    legacy_exists: bool,
    other_instance_may_be_running: bool,
    new_path: &Path,
    old_path: &Path,
) -> Decision {
    match state {
        CanopyDbState::Canopy => Decision::UseNew {
            warning: legacy_exists,
        },
        CanopyDbState::Foreign => {
            if !legacy_exists {
                return Decision::UseNew { warning: false };
            }
            refuse_or_defer(
                new_path,
                old_path,
                other_instance_may_be_running,
                "holds tables that are not canopy's",
            )
        }
        CanopyDbState::Unreadable => {
            if !legacy_exists {
                return Decision::UseNew { warning: false };
            }
            refuse_or_defer(
                new_path,
                old_path,
                other_instance_may_be_running,
                "cannot be read",
            )
        }
        CanopyDbState::Missing | CanopyDbState::Empty => {
            if !legacy_exists {
                return Decision::UseNew { warning: false };
            }
            if other_instance_may_be_running {
                return Decision::UseLegacy {
                    warning: "legacy database migration did not run (another engine instance \
                              may be running; migration deferred)"
                        .to_string(),
                };
            }
            Decision::Migrate
        }
    }
}

/// Deferred while another instance may hold the legacy file (the caller
/// starts on it with a warning); otherwise refuse with an error naming
/// both files.
fn refuse_or_defer(
    new_path: &Path,
    old_path: &Path,
    other_instance_may_be_running: bool,
    reason: &'static str,
) -> Decision {
    if other_instance_may_be_running {
        Decision::UseLegacy {
            warning: format!(
                "live database '{}' is not a usable canopy database ({reason}); \
                 starting on the legacy database '{}' while another instance may be running",
                new_path.display(),
                old_path.display(),
            ),
        }
    } else {
        Decision::Refuse { reason }
    }
}

/// One-line report that a populated `canopy.db` is in use and the legacy
/// file next to it is an untouched leftover.
fn stale_legacy_warning(old_path: &Path, new_path: &Path) -> String {
    format!(
        "stale legacy database '{}' is no longer used; the engine now uses '{}'. \
         It was left untouched and can be deleted once no older binary needs it.",
        old_path.display(),
        new_path.display(),
    )
}

/// The live database's path with no side effects: `canopy.db`, or the
/// legacy file while `canopy.db` is missing, empty, foreign or unreadable
/// and the legacy file exists. That mirrors [`resolve_database_path`]'s
/// deferral: while another instance may hold the legacy file the engine
/// starts on it, so every exists/open/probe check for the live database
/// uses this and all callers agree. (When no deferral applies the open
/// itself fails or migrates; this path then names the file holding the
/// good data, never a file the engine overwrites.)
pub fn live_database_path(data_dir: &Path) -> PathBuf {
    let new_path = database_path(data_dir);
    let old_path = old_database_path(data_dir);
    if old_path.exists() && !matches!(classify_canopy_db(&new_path), CanopyDbState::Canopy) {
        old_path
    } else {
        new_path
    }
}

/// Move a legacy `background_agents.db` to `canopy.db` after taking a
/// verified backup of it, including its write-ahead log contents.
///
/// Steps: refuse while another engine instance may hold the file; checkpoint
/// the WAL so the backup sees every committed page; refuse a legacy file
/// that fails `integrity_check` (a corrupt source must go through the
/// damage/restore flow, not a rename); write a verified backup
/// (`VACUUM INTO` a `canopy.db.migration-<stamp>` file plus its own
/// `integrity_check`); rename the database and its `-wal`/`-shm`
/// companions together; verify the target. Renames only, never a rewrite
/// in place — a real installation holds hundreds of megabytes next to its
/// backups. Any failure aborts with the original restored to its exact
/// pre-call layout (renames already done are moved back), so the caller
/// can start on it.
pub fn migrate_legacy_database(
    data_dir: &Path,
    other_instance_may_be_running: bool,
) -> anyhow::Result<()> {
    // Test-only tripwire (attribute-gated, so production builds do not
    // change): fail before any file is touched, so a test can never migrate
    // the developer's real database. This entry point has a `Result`, so the
    // refusal is an `Err` with the same message `resolve_database_path`
    // refuses with.
    #[cfg(test)]
    if let Some(refusal) = refuse_real_canopy_dir(data_dir) {
        anyhow::bail!("{refusal}");
    }
    if other_instance_may_be_running {
        anyhow::bail!("another engine instance may be running; migration deferred");
    }
    let old_path = old_database_path(data_dir);
    let new_path = database_path(data_dir);
    if !old_path.exists() {
        anyhow::bail!("no legacy database at {}", old_path.display());
    }
    let state = classify_canopy_db(&new_path);
    if !matches!(state, CanopyDbState::Missing | CanopyDbState::Empty) {
        anyhow::bail!(
            "refusing to overwrite '{}': it holds data outside the migration's empty-target rule",
            new_path.display(),
        );
    }
    // A `canopy.db` without canopy's schema (zero bytes, or a SQLite header
    // with no tables) is moved aside under a recognisable name — never
    // deleted — so a later failure restores the exact pre-call layout.
    let moved_aside = if state == CanopyDbState::Empty {
        Some(move_aside_empty_with_sidecars(&new_path, data_dir)?)
    } else {
        None
    };
    let outcome = migrate_after_empty_moved_aside(data_dir, &old_path, &new_path);
    if outcome.is_err() {
        restore_moved_aside(&moved_aside, &new_path);
    }
    outcome
}

/// The migration once the target is known missing-or-moved-aside: checkpoint
/// the legacy WAL, verify it, take a verified backup, rename it (plus
/// companions) onto the canonical path, and verify the result. Any failure
/// restores the legacy file to its exact pre-call layout.
fn migrate_after_empty_moved_aside(
    data_dir: &Path,
    old_path: &Path,
    new_path: &Path,
) -> anyhow::Result<()> {
    checkpoint_wal(old_path)?;
    let source_verdict = integrity_of(old_path)?;
    if source_verdict != "ok" {
        anyhow::bail!("legacy database failed integrity_check: {source_verdict}");
    }
    let backup = migration_backup_path(data_dir);
    vacuum_into(old_path, &backup)?;
    let backup_verdict = integrity_of(&backup)?;
    if backup_verdict != "ok" {
        let _ = std::fs::remove_file(&backup);
        anyhow::bail!("migration backup failed integrity_check: {backup_verdict}");
    }
    if let Err(error) = rename_with_sidecars(old_path, new_path) {
        let _ = std::fs::remove_file(&backup);
        return Err(error);
    }
    match integrity_of(new_path) {
        Ok(verdict) if verdict == "ok" => Ok(()),
        Ok(verdict) => {
            let _ = rename_with_sidecars(new_path, old_path);
            let _ = std::fs::remove_file(&backup);
            anyhow::bail!("migrated database failed integrity_check: {verdict}");
        }
        Err(error) => {
            let _ = rename_with_sidecars(new_path, old_path);
            let _ = std::fs::remove_file(&backup);
            anyhow::bail!("could not verify migrated database: {error:#}");
        }
    }
}

/// Move a moved-aside empty `canopy.db` back onto the canonical path after
/// a failed migration, restoring the exact pre-call layout. Best-effort.
fn restore_moved_aside(moved_aside: &Option<PathBuf>, new_path: &Path) {
    if let Some(aside) = moved_aside {
        let _ = rename_with_sidecars(aside, new_path);
    }
}

/// The migration's verified backup: `canopy.db.migration-<UTC>-<pid>`. The
/// pid suffix keeps two migrations in the same second from sharing a
/// `VACUUM INTO` destination (which `VACUUM INTO` itself refuses).
fn migration_backup_path(data_dir: &Path) -> PathBuf {
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
    data_dir.join(format!(
        "{DB_FILE_NAME}.migration-{stamp}-{}",
        std::process::id()
    ))
}

/// Move an empty `canopy.db` (zero bytes, or a SQLite header with no
/// tables) aside under a recognisable name — never deleted — plus the
/// `-wal`/`-shm` companions next to it. A stale companion would otherwise
/// survive next to the migrated database and be picked up as its journal.
/// Returns the aside path so a failed migration can move it back.
fn move_aside_empty_with_sidecars(new_path: &Path, data_dir: &Path) -> anyhow::Result<PathBuf> {
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
    let aside = data_dir.join(format!(
        "{DB_FILE_NAME}.empty-{stamp}-{}",
        std::process::id()
    ));
    rename_with_sidecars(new_path, &aside)?;
    Ok(aside)
}

/// Remove a zero-byte `canopy.db` treated as garbage plus any `-wal`/`-shm`
/// companions, but only when no legacy database exists: with no legacy file
/// there is nothing to preserve, so a fresh creation starts clean. A stale
/// companion would otherwise survive next to the freshly created database
/// and be picked up as its journal. Best-effort.
fn remove_zero_byte_garbage(new_path: &Path) {
    if !std::fs::metadata(new_path).is_ok_and(|meta| meta.len() == 0) {
        return;
    }
    let _ = std::fs::remove_file(new_path);
    for suffix in SIDECAR_SUFFIXES {
        let sidecar = PathBuf::from(format!("{new}{suffix}", new = new_path.display()));
        let _ = std::fs::remove_file(sidecar);
    }
}

/// Flush committed WAL frames back into the legacy database so the backup
/// and the rename that follow see every page. A database that never used
/// WAL (or whose WAL is already empty) makes this a no-op.
fn checkpoint_wal(db_path: &Path) -> anyhow::Result<()> {
    let conn = rusqlite::Connection::open(db_path)?;
    // FR3: every write-capable connection the daemon opens runs WAL with
    // synchronous NORMAL, including this migration checkpoint connection.
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
    Ok(())
}

/// A consistent, compacted copy of `source` at `dest` via `VACUUM INTO`.
/// `dest` must not already exist — that is `VACUUM INTO`'s own rule, and
/// the migration backup path carries a timestamp plus pid so it never does.
fn vacuum_into(source: &Path, dest: &Path) -> anyhow::Result<()> {
    let conn = rusqlite::Connection::open(source)?;
    // FR3: every write-capable connection the daemon opens runs WAL with
    // synchronous NORMAL, including this backup connection.
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
    conn.execute("VACUUM INTO ?1", [dest.to_string_lossy().as_ref()])?;
    Ok(())
}

/// `PRAGMA integrity_check` against a file, opened read-only so verifying
/// a backup can never itself write to it.
fn integrity_of(path: &Path) -> anyhow::Result<String> {
    let conn =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut stmt = conn.prepare("PRAGMA integrity_check")?;
    let rows: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows.join("; "))
}

/// Rename `from` to `to` plus the `-wal`/`-shm` companions that exist, the
/// companions first. A failure part-way moves back whatever already moved,
/// restoring the exact pre-call layout.
fn rename_with_sidecars(from: &Path, to: &Path) -> anyhow::Result<()> {
    let mut planned: Vec<(PathBuf, PathBuf)> = Vec::new();
    for suffix in SIDECAR_SUFFIXES {
        let sidecar_from = PathBuf::from(format!("{from}{suffix}", from = from.display()));
        if sidecar_from.exists() {
            planned.push((
                sidecar_from,
                PathBuf::from(format!("{to}{suffix}", to = to.display())),
            ));
        }
    }
    planned.push((from.to_path_buf(), to.to_path_buf()));
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (source, dest) in planned {
        if let Err(error) = std::fs::rename(&source, &dest) {
            for (earlier_source, earlier_dest) in moved.iter().rev() {
                let _ = std::fs::rename(earlier_dest, earlier_source);
            }
            anyhow::bail!(
                "could not rename {} to {}: {error}",
                source.display(),
                dest.display()
            );
        }
        moved.push((source, dest));
    }
    Ok(())
}
