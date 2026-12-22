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
/// migration, never opened as the live database by new code.
pub fn old_database_path(data_dir: &Path) -> PathBuf {
    data_dir.join(OLD_DB_FILE_NAME)
}

/// Decide which database file the engine starts on, migrating the legacy
/// file when that is safe. Returns the path to open plus an optional
/// one-line warning the caller reports once.
///
/// Order: a non-empty `canopy.db` always wins and is never overwritten —
/// even when `background_agents.db` still exists, in which case the warning
/// names the untouched leftover. Otherwise a legacy database is migrated
/// (see [`migrate_legacy_database`]); a zero-byte `canopy.db` (the empty
/// file an earlier version left behind) counts as missing. Any migration
/// failure leaves the original untouched and returns it, so the engine
/// starts on the legacy file. With neither file present (or only a
/// zero-byte new one and no legacy file) the fresh path is returned; the
/// zero-byte garbage is removed so creation starts clean.
pub fn resolve_database_path(
    data_dir: &Path,
    other_instance_may_be_running: bool,
) -> (PathBuf, Option<String>) {
    let new_path = database_path(data_dir);
    let old_path = old_database_path(data_dir);
    if is_populated(&new_path) {
        let warning = old_path.exists().then(|| {
            format!(
                "stale legacy database '{}' is no longer used; the engine now uses '{}'. \
                 It was left untouched and can be deleted once no older binary needs it.",
                old_path.display(),
                new_path.display(),
            )
        });
        return (new_path, warning);
    }
    if old_path.exists() {
        match migrate_legacy_database(data_dir, other_instance_may_be_running) {
            Ok(()) => (new_path, None),
            Err(error) => (
                old_path.clone(),
                Some(format!(
                    "legacy database migration did not run ({error:#}); \
                     starting on '{}'",
                    old_path.display(),
                )),
            ),
        }
    } else {
        if is_zero_byte(&new_path) {
            remove_garbage_with_sidecars(&new_path);
        }
        (new_path, None)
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
    if other_instance_may_be_running {
        anyhow::bail!("another engine instance may be running; migration deferred");
    }
    let old_path = old_database_path(data_dir);
    let new_path = database_path(data_dir);
    if !old_path.exists() {
        anyhow::bail!("no legacy database at {}", old_path.display());
    }
    if is_populated(&new_path) {
        anyhow::bail!("refusing to overwrite populated '{}'", new_path.display());
    }
    checkpoint_wal(&old_path)?;
    let source_verdict = integrity_of(&old_path)?;
    if source_verdict != "ok" {
        anyhow::bail!("legacy database failed integrity_check: {source_verdict}");
    }
    let backup = migration_backup_path(data_dir);
    vacuum_into(&old_path, &backup)?;
    let backup_verdict = integrity_of(&backup)?;
    if backup_verdict != "ok" {
        let _ = std::fs::remove_file(&backup);
        anyhow::bail!("migration backup failed integrity_check: {backup_verdict}");
    }
    if is_zero_byte(&new_path) {
        remove_garbage_with_sidecars(&new_path);
    }
    if let Err(error) = rename_with_sidecars(&old_path, &new_path) {
        let _ = std::fs::remove_file(&backup);
        return Err(error);
    }
    match integrity_of(&new_path) {
        Ok(verdict) if verdict == "ok" => Ok(()),
        Ok(verdict) => {
            let _ = rename_with_sidecars(&new_path, &old_path);
            let _ = std::fs::remove_file(&backup);
            anyhow::bail!("migrated database failed integrity_check: {verdict}");
        }
        Err(error) => {
            let _ = rename_with_sidecars(&new_path, &old_path);
            let _ = std::fs::remove_file(&backup);
            anyhow::bail!("could not verify migrated database: {error:#}");
        }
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

/// True when `path` exists and holds at least one byte. A zero-byte file
/// (the empty one an earlier version left behind) counts as garbage.
fn is_populated(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.len() > 0)
}

/// True when `path` exists and is exactly zero bytes.
fn is_zero_byte(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.len() == 0)
}

/// Remove a zero-byte `canopy.db` treated as garbage plus any `-wal`/`-shm`
/// companions the earlier version left next to it: a stale companion would
/// otherwise survive next to the migrated (or freshly created) database and
/// be picked up as its journal. Best-effort — the rename that follows
/// replaces the main file anyway, and a surviving companion is caught by the
/// post-migration `integrity_check`.
fn remove_garbage_with_sidecars(new_path: &Path) {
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
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
    Ok(())
}

/// A consistent, compacted copy of `source` at `dest` via `VACUUM INTO`.
/// `dest` must not already exist — that is `VACUUM INTO`'s own rule, and
/// the migration backup path carries a timestamp plus pid so it never does.
fn vacuum_into(source: &Path, dest: &Path) -> anyhow::Result<()> {
    let conn = rusqlite::Connection::open(source)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal legacy database holding one marker row, closed cleanly.
    /// Raw `rusqlite` (not `crate::db`) keeps this module compilable by
    /// the standalone RAG example, which includes `domain` without `db`.
    fn legacy_db_with_marker(dir: &Path) -> PathBuf {
        let old_path = old_database_path(dir);
        let conn = rusqlite::Connection::open(&old_path).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; CREATE TABLE marker (id INTEGER PRIMARY KEY, note TEXT); \
             INSERT INTO marker (note) VALUES ('legacy-data');",
        )
        .unwrap();
        drop(conn);
        old_path
    }

    fn marker_note(db_path: &Path) -> String {
        let conn = rusqlite::Connection::open_with_flags(
            db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        conn.query_row("SELECT note FROM marker", [], |row| row.get(0))
            .unwrap()
    }

    fn migration_backups(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("canopy.db.migration-"))
            })
            .collect()
    }

    #[test]
    fn database_path_joins_the_canonical_file_name() {
        let data_dir = Path::new("/tmp/some-data-dir");
        assert_eq!(database_path(data_dir), data_dir.join("canopy.db"));
    }

    #[test]
    fn resolve_prefers_an_existing_populated_new_database() {
        let dir = tempfile::tempdir().unwrap();
        let new_path = database_path(dir.path());
        std::fs::write(&new_path, b"existing-data").unwrap();
        let (resolved, warning) = resolve_database_path(dir.path(), false);
        assert_eq!(resolved, new_path);
        assert!(warning.is_none());
    }

    #[test]
    fn resolve_on_a_fresh_directory_returns_the_new_path() {
        let dir = tempfile::tempdir().unwrap();
        let (resolved, warning) = resolve_database_path(dir.path(), false);
        assert_eq!(resolved, database_path(dir.path()));
        assert!(warning.is_none());
        assert!(!resolved.exists(), "resolve must not create the file");
    }

    #[test]
    fn old_only_migrates_with_a_verified_backup() {
        let dir = tempfile::tempdir().unwrap();
        let old_path = legacy_db_with_marker(dir.path());

        let (resolved, warning) = resolve_database_path(dir.path(), false);

        assert_eq!(resolved, database_path(dir.path()));
        assert!(warning.is_none());
        assert!(!old_path.exists(), "the legacy file must move, not copy");
        assert_eq!(marker_note(&resolved), "legacy-data");
        let backups = migration_backups(dir.path());
        assert_eq!(backups.len(), 1, "exactly one migration backup");
        assert_eq!(
            integrity_of(&backups[0]).unwrap(),
            "ok",
            "the migration backup must verify"
        );
    }

    #[test]
    fn old_plus_zero_byte_new_is_replaced_by_the_migration() {
        let dir = tempfile::tempdir().unwrap();
        legacy_db_with_marker(dir.path());
        let new_path = database_path(dir.path());
        std::fs::write(&new_path, b"").unwrap();

        let (resolved, warning) = resolve_database_path(dir.path(), false);

        assert_eq!(resolved, new_path);
        assert!(warning.is_none());
        assert_eq!(marker_note(&resolved), "legacy-data");
        assert!(
            std::fs::metadata(&resolved).unwrap().len() > 0,
            "the zero-byte garbage must be gone"
        );
    }

    #[test]
    fn stale_companions_of_zero_byte_new_are_removed_with_it() {
        let dir = tempfile::tempdir().unwrap();
        legacy_db_with_marker(dir.path());
        let new_path = database_path(dir.path());
        std::fs::write(&new_path, b"").unwrap();
        // Junk the earlier version could have left next to its empty file:
        // without sidecar cleanup the migrated database would pick this up
        // as its own journal.
        for suffix in SIDECAR_SUFFIXES {
            let sidecar = PathBuf::from(format!("{new}{suffix}", new = new_path.display()));
            std::fs::write(&sidecar, b"stale journal bytes").unwrap();
        }

        let (resolved, _) = resolve_database_path(dir.path(), false);

        assert_eq!(resolved, new_path);
        assert_eq!(marker_note(&resolved), "legacy-data");
        for suffix in SIDECAR_SUFFIXES {
            let sidecar = PathBuf::from(format!("{new}{suffix}", new = resolved.display()));
            assert!(
                !sidecar.exists() || std::fs::read(&sidecar).unwrap() != b"stale journal bytes",
                "stale companion must not survive: {suffix}"
            );
        }
    }

    #[test]
    fn old_plus_populated_new_keeps_the_new_database_and_warns() {
        let dir = tempfile::tempdir().unwrap();
        let old_path = legacy_db_with_marker(dir.path());
        let new_path = database_path(dir.path());
        std::fs::write(&new_path, b"live-data").unwrap();
        let before = std::fs::read(&new_path).unwrap();

        let (resolved, warning) = resolve_database_path(dir.path(), false);

        assert_eq!(resolved, new_path);
        assert_eq!(
            std::fs::read(&new_path).unwrap(),
            before,
            "a populated canopy.db is never overwritten"
        );
        assert!(old_path.exists(), "the legacy file is left untouched");
        let warning = warning.expect("the leftover must be reported");
        assert!(warning.contains("background_agents.db"), "{warning}");
    }

    #[test]
    fn migration_is_deferred_while_another_instance_may_be_running() {
        let dir = tempfile::tempdir().unwrap();
        let old_path = legacy_db_with_marker(dir.path());

        let (resolved, warning) = resolve_database_path(dir.path(), true);

        assert_eq!(resolved, old_path);
        assert!(warning.is_some(), "the deferral must be reported");
        assert!(old_path.exists(), "nothing may move while live");
        assert!(!database_path(dir.path()).exists());
        assert!(migration_backups(dir.path()).is_empty());
    }

    #[test]
    fn corrupt_legacy_database_leaves_the_original_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let old_path = old_database_path(dir.path());
        std::fs::write(&old_path, b"this is not a database file at all").unwrap();

        let (resolved, warning) = resolve_database_path(dir.path(), false);

        assert_eq!(resolved, old_path, "the engine starts on the original");
        assert!(warning.is_some());
        assert_eq!(
            std::fs::read(&old_path).unwrap(),
            b"this is not a database file at all"
        );
        assert!(!database_path(dir.path()).exists());
        assert!(migration_backups(dir.path()).is_empty());
    }

    #[test]
    fn migration_succeeds_when_companions_are_missing() {
        let dir = tempfile::tempdir().unwrap();
        let old_path = legacy_db_with_marker(dir.path());
        for suffix in SIDECAR_SUFFIXES {
            let sidecar = PathBuf::from(format!("{old}{suffix}", old = old_path.display()));
            let _ = std::fs::remove_file(&sidecar);
        }

        let (resolved, warning) = resolve_database_path(dir.path(), false);

        assert_eq!(resolved, database_path(dir.path()));
        assert!(warning.is_none());
        assert_eq!(marker_note(&resolved), "legacy-data");
    }

    #[test]
    fn migration_moves_existing_companions_together() {
        let dir = tempfile::tempdir().unwrap();
        let old_path = legacy_db_with_marker(dir.path());
        let present: Vec<&str> = SIDECAR_SUFFIXES
            .iter()
            .copied()
            .filter(|suffix| {
                PathBuf::from(format!("{old}{suffix}", old = old_path.display())).exists()
            })
            .collect();

        let (resolved, warning) = resolve_database_path(dir.path(), false);

        assert!(warning.is_none());
        assert!(!old_path.exists(), "the legacy file must move");
        assert_eq!(marker_note(&resolved), "legacy-data");
        for suffix in &present {
            let moved = PathBuf::from(format!("{new}{suffix}", new = resolved.display()));
            assert!(moved.exists(), "companion must move along: {suffix}");
        }
    }

    #[test]
    fn zero_byte_new_without_a_legacy_file_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let new_path = database_path(dir.path());
        std::fs::write(&new_path, b"").unwrap();

        let (resolved, warning) = resolve_database_path(dir.path(), false);

        assert_eq!(resolved, new_path);
        assert!(warning.is_none());
        assert!(!new_path.exists(), "garbage must not linger");
    }
}
