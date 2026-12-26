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

mod lock;
pub use lock::*;

mod sidecars;
pub(crate) use sidecars::*;

#[cfg(test)]
mod tests;

/// The live database's file name.
pub const DB_FILE_NAME: &str = "canopy.db";

/// The pre-rename file name. Startup migrates it to [`DB_FILE_NAME`] once;
/// after that it is only ever read as a stale-leftover signal.
pub const OLD_DB_FILE_NAME: &str = "background_agents.db";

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
/// The only file resolving may create is `canopy-db.lock` itself — the
/// coordination mechanism, never database state; no database file is
/// created, modified, or deleted on any path out of here.
/// Tests use this to resolve through the same lock every opener uses;
/// production openers go through [`open_resolved_locked`] instead (a
/// deliberate deviation from the Designer plan, noted there).
#[cfg(test)]
pub fn resolve_database_path(
    data_dir: &Path,
    other_instance_may_be_running: bool,
) -> anyhow::Result<(PathBuf, Option<String>)> {
    resolve_database_path_with_policy(
        data_dir,
        other_instance_may_be_running,
        WaitPolicy::Bounded,
        note_upgrade_wait,
    )
}

/// Same as [`resolve_database_path`] with an explicit wait policy and wait
/// notice: a held lock fails with the upgrade message after five minutes
/// under [`WaitPolicy::Bounded`], at once under [`WaitPolicy::NoWait`].
/// Tests use `NoWait` to prove a waiter touches no database file. The only
/// file either policy may create is `canopy-db.lock` itself; no database
/// file is touched.
#[cfg(test)]
pub fn resolve_database_path_with_policy(
    data_dir: &Path,
    other_instance_may_be_running: bool,
    policy: WaitPolicy,
    notice: impl FnMut(),
) -> anyhow::Result<(PathBuf, Option<String>)> {
    // Test-only tripwire (attribute-gated, so production builds do not
    // change): fail before any file is touched. The refusal is an `Err`
    // with the same message `migrate_legacy_database` refuses with.
    #[cfg(test)]
    if let Some(refusal) = refuse_real_canopy_dir(data_dir) {
        anyhow::bail!("{refusal}");
    }
    // Fast path: a `canopy.db` holding canopy's schema is never moved,
    // overwritten or replaced, so using it waits for no other opener.
    if let Some(settled) = settled_canopy_db(data_dir) {
        return Ok(settled);
    }
    with_data_dir_lock(data_dir, policy, notice, || {
        resolve_locked(data_dir, other_instance_may_be_running)
    })
}

/// The live database with no side effects when it is already settled: the
/// `canopy.db` path plus the stale-legacy warning, or `None` when the files
/// still need the locked classification. Prunes migration backups left by
/// interrupted migrations, keeping the newest.
fn settled_canopy_db(data_dir: &Path) -> Option<(PathBuf, Option<String>)> {
    let new_path = database_path(data_dir);
    if classify_canopy_db(&new_path) != CanopyDbState::Canopy {
        return None;
    }
    let old_path = old_database_path(data_dir);
    let warning = old_path
        .exists()
        .then(|| stale_legacy_warning(&old_path, &new_path));
    prune_stale_migration_backups(data_dir, None);
    Some((new_path, warning))
}

/// Open whatever [`resolve_locked`] settles on, holding the data-directory
/// lock across the whole sequence: classify, migrate, and the schema
/// creation the opener runs next inside `open`. A waiter reclassifies the
/// files from scratch inside the lock and never acts on what it saw before
/// waiting. The settled-`canopy.db` fast path opens without waiting.
///
/// Deliberate deviation from the Designer plan (item 2), which had
/// production resolving through `resolve_database_path` and opening
/// afterwards: the open — schema creation included — stays inside the same
/// lock here, so a waiter that just finished waiting can never act on a
/// path another process settled while it waited. Tests still resolve
/// through [`resolve_database_path`], which runs this same
/// lock-then-classify sequence without the open.
pub fn open_resolved_locked<T>(
    data_dir: &Path,
    other_instance_may_be_running: bool,
    policy: WaitPolicy,
    notice: impl FnMut(),
    open: impl FnOnce(&PathBuf, Option<String>) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    #[cfg(test)]
    if let Some(refusal) = refuse_real_canopy_dir(data_dir) {
        anyhow::bail!("{refusal}");
    }
    if let Some((resolved, warning)) = settled_canopy_db(data_dir) {
        return open(&resolved, warning);
    }
    with_data_dir_lock(data_dir, policy, notice, || {
        let (resolved, warning) = resolve_locked(data_dir, other_instance_may_be_running)?;
        open(&resolved, warning)
    })
}

/// The one line an opener prints after waiting two seconds for another
/// process's migration. Shared so every command reports the same line.
pub fn note_upgrade_wait() {
    eprintln!("the database is being upgraded; waiting for it to finish...");
}

/// The locked classification every opener shares: only called while holding
/// the data-directory lock (or on the settled fast path above), so at most
/// one process at a time decides and migrates.
fn resolve_locked(
    data_dir: &Path,
    other_instance_may_be_running: bool,
) -> anyhow::Result<(PathBuf, Option<String>)> {
    // Test-only tripwire (attribute-gated, so production builds do not
    // change): fail before any file is touched.
    #[cfg(test)]
    if let Some(refusal) = refuse_real_canopy_dir(data_dir) {
        anyhow::bail!("{refusal}");
    }
    let new_path = database_path(data_dir);
    let old_path = old_database_path(data_dir);
    let legacy_exists = old_path.exists();
    let state = classify_canopy_db(&new_path);
    refuse_when_only_a_migration_backup_remains(data_dir, state, legacy_exists)?;
    if state == CanopyDbState::Canopy {
        prune_stale_migration_backups(data_dir, None);
    }
    match decide(
        state,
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
        Decision::Migrate => match migrate_locked(data_dir, other_instance_may_be_running) {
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
/// Tests migrate through the same lock the resolve path holds; production
/// openers reach [`migrate_locked`] via [`resolve_locked`] instead.
#[cfg(test)]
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
    with_data_dir_lock(data_dir, WaitPolicy::Bounded, note_upgrade_wait, || {
        migrate_locked(data_dir, other_instance_may_be_running)
    })
}

/// The migration itself, lock-free: the caller holds the data-directory
/// lock across classify, move-aside, backup, rename and verify (plus the
/// schema creation the opener runs next), so two processes never migrate
/// at once and a waiter reclassifies from scratch after waiting.
fn migrate_locked(data_dir: &Path, other_instance_may_be_running: bool) -> anyhow::Result<()> {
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
    fail_at_step(data_dir, 1);
    let size = std::fs::metadata(&old_path)
        .map(|meta| meta.len())
        .unwrap_or(0);
    let started = std::time::Instant::now();
    tracing::info!(
        "upgrading the database '{}' ({size} bytes) to '{}'",
        old_path.display(),
        new_path.display(),
    );
    eprintln!(
        "upgrading the database '{}' ({:.1} MiB)...",
        old_path.display(),
        size as f64 / (1024.0 * 1024.0),
    );
    // A `canopy.db` without canopy's schema (zero bytes, or a SQLite header
    // with no tables) is moved aside under a recognisable name — never
    // deleted — so a later failure restores the exact pre-call layout.
    // A missing `canopy.db` has no main file to move aside, but stale
    // `-wal`/`-shm` companions may still linger; they would otherwise
    // survive beside the migrated database and be picked up as its journal,
    // so they are removed before the rename.
    let moved_aside = if state == CanopyDbState::Empty {
        Some(move_aside_empty_with_sidecars(&new_path, data_dir)?)
    } else {
        remove_stale_sidecars(&new_path);
        None
    };
    match migrate_after_empty_moved_aside(data_dir, &old_path, &new_path) {
        Ok(()) => {
            let elapsed = started.elapsed().as_secs_f64();
            tracing::info!(
                "database upgrade of '{}' finished in {elapsed:.1}s",
                old_path.display(),
            );
            eprintln!("database upgrade finished in {elapsed:.1}s.");
            Ok(())
        }
        Err(error) => {
            restore_moved_aside(&moved_aside, &new_path);
            Err(error)
        }
    }
}

/// Test-only kill switch: when a test arms [`MIGRATE_FAIL_AT_STEP`] with
/// its own data directory and a step number, a migration of that directory
/// panics there. The panic unwinds through the lock guard — releasing the
/// OS lock the way a killed process releases its own — and leaves the
/// partial file layout in place, so the test can prove the next open still
/// finishes with every row. Scoped to the arming directory (not a bare
/// step number) so a kill test running in parallel with migration tests on
/// other directories can never inject a failure into them.
#[cfg(test)]
pub(crate) static MIGRATE_FAIL_AT_STEP: std::sync::Mutex<Option<(PathBuf, usize)>> =
    std::sync::Mutex::new(None);

/// Panic at `step` when a test armed [`MIGRATE_FAIL_AT_STEP`] for
/// `data_dir`; a no-op in production and when no test armed it.
fn fail_at_step(data_dir: &Path, step: usize) {
    #[cfg(test)]
    if MIGRATE_FAIL_AT_STEP
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
        .is_some_and(|(dir, armed)| armed == step && dir == data_dir)
    {
        panic!("injected migration failure at step {step}");
    }
    #[cfg(not(test))]
    let _ = (data_dir, step);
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
    fail_at_step(data_dir, 2);
    checkpoint_wal(old_path)?;
    fail_at_step(data_dir, 3);
    let source_verdict = integrity_of(old_path)?;
    if source_verdict != "ok" {
        anyhow::bail!("legacy database failed integrity_check: {source_verdict}");
    }
    fail_at_step(data_dir, 4);
    let backup = migration_backup_path(data_dir);
    // A retry within the same second and process reuses this path, and
    // `VACUUM INTO` refuses an existing destination — so clear our own
    // stale file (plus its sidecars) first. The path is unique to this
    // second and pid, so nothing but our own interrupted attempt can be
    // there; older backups from earlier attempts are pruned on success.
    remove_with_sidecars(&backup);
    vacuum_into(old_path, &backup)?;
    fail_at_step(data_dir, 5);
    let backup_verdict = integrity_of(&backup)?;
    if backup_verdict != "ok" {
        let _ = std::fs::remove_file(&backup);
        anyhow::bail!("migration backup failed integrity_check: {backup_verdict}");
    }
    fail_at_step(data_dir, 6);
    if let Err(error) = rename_with_sidecars(old_path, new_path) {
        let _ = std::fs::remove_file(&backup);
        return Err(error);
    }
    fail_at_step(data_dir, 7);
    match integrity_of(new_path) {
        Ok(verdict) if verdict == "ok" => {
            prune_stale_migration_backups(data_dir, Some(&backup));
            Ok(())
        }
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

/// Every `canopy.db.migration-*` backup in `data_dir`: the verified copies
/// past migrations kept next to the database.
fn migration_backups(data_dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(data_dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("canopy.db.migration-"))
        })
        .collect()
}

/// The newest migration backup, if any. Names sort chronologically
/// (`<UTC stamp>-<pid>`), so the greatest name wins.
fn newest_migration_backup(data_dir: &Path) -> Option<PathBuf> {
    migration_backups(data_dir).into_iter().max()
}

/// Remove every migration backup except `keep` (or except the newest when
/// `keep` is `None`), so interrupted migrations never pile backups up.
/// Best-effort: failures are ignored, and nothing else is touched.
fn prune_stale_migration_backups(data_dir: &Path, keep: Option<&Path>) {
    let keep = keep
        .map(Path::to_path_buf)
        .or_else(|| newest_migration_backup(data_dir));
    for backup in migration_backups(data_dir) {
        if Some(&backup) != keep.as_ref() {
            let _ = std::fs::remove_file(&backup);
        }
    }
}

/// Neither live file exists but an interrupted migration left a backup
/// behind. Opening must not create an empty database: fail naming the
/// newest backup and the command that restores it. The restore command
/// already accepts that file (`canopy doctor --restore --from <file>`).
fn refuse_when_only_a_migration_backup_remains(
    data_dir: &Path,
    state: CanopyDbState,
    legacy_exists: bool,
) -> anyhow::Result<()> {
    if !matches!(state, CanopyDbState::Missing | CanopyDbState::Empty) || legacy_exists {
        return Ok(());
    }
    let Some(backup) = newest_migration_backup(data_dir) else {
        return Ok(());
    };
    anyhow::bail!(
        "no live database found in '{}', but a migration backup exists at '{}'; \
         restore it with: canopy doctor --restore --from '{}'",
        data_dir.display(),
        backup.display(),
        backup.display(),
    )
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

/// Flush committed WAL frames back into the legacy database so the backup
/// and the rename that follow see every page. A database that never used
/// WAL (or whose WAL is already empty) makes this a no-op. Fails unless the
/// checkpoint completes with no busy pages: a partial checkpoint would back
/// up and rename a database whose latest commits are still in the WAL.
fn checkpoint_wal(db_path: &Path) -> anyhow::Result<()> {
    // `READ_WRITE` without `CREATE`: opening a legacy file that no longer
    // exists is an error, never an empty file recreated as a side effect.
    let conn = rusqlite::Connection::open_with_flags(
        db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?;
    // FR3: every write-capable connection the daemon opens runs WAL with
    // synchronous NORMAL, including this migration checkpoint connection.
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
    let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
    if busy != 0 {
        anyhow::bail!(
            "legacy database is busy (wal_checkpoint left {busy} busy page(s)); migration deferred"
        );
    }
    Ok(())
}

/// A consistent, compacted copy of `source` at `dest` via `VACUUM INTO`.
/// `dest` must not already exist — that is `VACUUM INTO`'s own rule, and
/// the migration backup path carries a timestamp plus pid so it never does.
fn vacuum_into(source: &Path, dest: &Path) -> anyhow::Result<()> {
    // `READ_WRITE` without `CREATE`, like `checkpoint_wal`: a missing
    // source is an error, never a recreated empty file.
    let conn =
        rusqlite::Connection::open_with_flags(source, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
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
