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
    let conn =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    conn.query_row("SELECT note FROM marker", [], |row| row.get(0))
        .unwrap()
}

/// A legacy database holding `rows` marker rows, closed cleanly.
fn legacy_db_with_rows(dir: &Path, rows: i64) -> PathBuf {
    let old_path = old_database_path(dir);
    let conn = rusqlite::Connection::open(&old_path).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; CREATE TABLE marker (id INTEGER PRIMARY KEY, note TEXT);",
    )
    .unwrap();
    for id in 0..rows {
        conn.execute(
            "INSERT INTO marker (note) VALUES (?1)",
            [format!("legacy-data-{id}")],
        )
        .unwrap();
    }
    drop(conn);
    old_path
}

/// How many marker rows the database at `db_path` holds, read-only.
fn marker_row_count(db_path: &Path) -> i64 {
    let conn =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    conn.query_row("SELECT COUNT(*) FROM marker", [], |row| row.get(0))
        .unwrap()
}

/// A `canopy.db` holding canopy's schema (`projects` and `graphs`), closed
/// cleanly. Only the table names matter to the classifier.
fn canopy_db_with_schema(dir: &Path) -> PathBuf {
    let new_path = database_path(dir);
    let conn = rusqlite::Connection::open(&new_path).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; CREATE TABLE projects (id INTEGER PRIMARY KEY); \
         CREATE TABLE graphs (id INTEGER PRIMARY KEY);",
    )
    .unwrap();
    drop(conn);
    new_path
}

/// A `canopy.db` that is a valid SQLite file with a header but no tables:
/// the 4,096-byte empty file the earlier version left behind.
fn header_only_db(dir: &Path) -> PathBuf {
    let new_path = database_path(dir);
    let conn = rusqlite::Connection::open(&new_path).unwrap();
    conn.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
    drop(conn);
    new_path
}

fn moved_aside_empties(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    name.starts_with("canopy.db.empty-")
                        && !name.ends_with("-wal")
                        && !name.ends_with("-shm")
                })
        })
        .collect()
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
    let new_path = canopy_db_with_schema(dir.path());
    let before = std::fs::read(&new_path).unwrap();
    let (resolved, warning) = resolve_database_path(dir.path(), false).unwrap();
    assert_eq!(resolved, new_path);
    assert!(warning.is_none());
    assert_eq!(
        std::fs::read(&new_path).unwrap(),
        before,
        "a canopy.db holding the schema is never rewritten"
    );
}

#[test]
fn resolve_on_a_fresh_directory_returns_the_new_path() {
    let dir = tempfile::tempdir().unwrap();
    let (resolved, warning) = resolve_database_path(dir.path(), false).unwrap();
    assert_eq!(resolved, database_path(dir.path()));
    assert!(warning.is_none());
    assert!(!resolved.exists(), "resolve must not create the file");
}

#[test]
fn old_only_migrates_with_a_verified_backup() {
    let dir = tempfile::tempdir().unwrap();
    let old_path = legacy_db_with_marker(dir.path());

    let (resolved, warning) = resolve_database_path(dir.path(), false).unwrap();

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

    let (resolved, warning) = resolve_database_path(dir.path(), false).unwrap();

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

    let (resolved, _) = resolve_database_path(dir.path(), false).unwrap();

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

/// A missing `canopy.db` with stale `-wal`/`-shm` companions still
/// migrates, and the stale companions are gone afterwards: without the
/// cleanup the migrated database would pick them up as its own journal.
#[test]
fn stale_companions_of_missing_new_are_removed_by_the_migration() {
    let dir = tempfile::tempdir().unwrap();
    legacy_db_with_marker(dir.path());
    let new_path = database_path(dir.path());
    assert!(!new_path.exists());
    for suffix in SIDECAR_SUFFIXES {
        let sidecar = PathBuf::from(format!("{new}{suffix}", new = new_path.display()));
        std::fs::write(&sidecar, b"stale journal bytes").unwrap();
    }

    let (resolved, _) = resolve_database_path(dir.path(), false).unwrap();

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
    let new_path = canopy_db_with_schema(dir.path());
    let before = std::fs::read(&new_path).unwrap();

    let (resolved, warning) = resolve_database_path(dir.path(), false).unwrap();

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

    let (resolved, warning) = resolve_database_path(dir.path(), true).unwrap();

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

    let (resolved, warning) = resolve_database_path(dir.path(), false).unwrap();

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

    let (resolved, warning) = resolve_database_path(dir.path(), false).unwrap();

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
        .filter(|suffix| PathBuf::from(format!("{old}{suffix}", old = old_path.display())).exists())
        .collect();

    let (resolved, warning) = resolve_database_path(dir.path(), false).unwrap();

    assert!(warning.is_none());
    assert!(!old_path.exists(), "the legacy file must move");
    assert_eq!(marker_note(&resolved), "legacy-data");
    for suffix in &present {
        let moved = PathBuf::from(format!("{new}{suffix}", new = resolved.display()));
        assert!(moved.exists(), "companion must move along: {suffix}");
    }
}

#[test]
fn is_under_matches_the_directory_itself_and_children() {
    let parent = Path::new("/h/.canopy");
    assert!(is_under(parent, parent));
    assert!(is_under(&parent.join("canopy.db"), parent));
    assert!(is_under(&parent.join("subdir").join("canopy.db"), parent));
}

#[test]
fn is_under_rejects_siblings_and_outsiders() {
    let parent = Path::new("/h/.canopy");
    // A sibling whose name extends the directory's is NOT inside it:
    // component-wise comparison, never a string prefix.
    assert!(!is_under(Path::new("/h/.canopy2"), parent));
    assert!(!is_under(Path::new("/h/.canopy2/canopy.db"), parent));
    assert!(!is_under(Path::new("/h/other/canopy.db"), parent));
    assert!(!is_under(Path::new("/other/.canopy/canopy.db"), parent));
}

/// The tripwire fires before any file is touched: a sentinel nested
/// under the real `~/.canopy` is refused with a message naming the path
/// and saying to use a temporary directory, and nothing is created.
/// References the real path as a string only — never reads, creates, or
/// migrates anything there (spec guideline: prove with a fake home, so
/// the sentinel name is unique and asserted absent afterwards).
#[test]
fn migrate_legacy_database_refuses_the_real_directory_before_touching_anything() {
    let Some(real) = real_canopy_dir_for_tests() else {
        return;
    };
    let sentinel_data_dir = real.join(format!("canopy-test-sentinel-{}", std::process::id()));
    let sentinel_db = sentinel_data_dir.join("canopy.db");
    assert!(
        !sentinel_db.exists(),
        "test precondition: sentinel must not exist"
    );

    let error = migrate_legacy_database(&sentinel_data_dir, false)
        .expect_err("the real data directory must be refused");
    let message = format!("{error:#}");
    assert!(
        message.contains(&*sentinel_data_dir.to_string_lossy()),
        "refusal must name the path: {message}"
    );
    assert!(
        message.contains("temporary directory"),
        "refusal must say to use a temporary directory: {message}"
    );
    assert!(
        !sentinel_db.exists(),
        "the refusal must happen before any file is touched"
    );
    assert!(
        !sentinel_data_dir.exists(),
        "the refusal must not create the directory either"
    );
}

/// The same refusal as an `Err` — still before touching anything.
#[test]
fn resolve_database_path_refuses_the_real_directory() {
    let Some(real) = real_canopy_dir_for_tests() else {
        return;
    };
    let sentinel_data_dir = real.join(format!("canopy-test-sentinel-{}", std::process::id()));

    let error = resolve_database_path(&sentinel_data_dir, false)
        .expect_err("the real directory is refused");
    let message = format!("{error:#}");
    assert!(
        message.contains(&*sentinel_data_dir.to_string_lossy()),
        "refusal must name the path: {message}"
    );
    assert!(
        message.contains("temporary directory"),
        "refusal must say to use a temporary directory: {message}"
    );
    assert!(
        !sentinel_data_dir.exists(),
        "the refusal must happen before any file is touched"
    );
}

#[test]
fn zero_byte_new_without_a_legacy_file_is_removed() {
    let dir = tempfile::tempdir().unwrap();
    let new_path = database_path(dir.path());
    std::fs::write(&new_path, b"").unwrap();

    let (resolved, warning) = resolve_database_path(dir.path(), false).unwrap();

    assert_eq!(resolved, new_path);
    assert!(warning.is_none());
    assert!(!new_path.exists(), "garbage must not linger");
}

#[test]
fn classify_missing_file() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        classify_canopy_db(&database_path(dir.path())),
        CanopyDbState::Missing
    );
}

#[test]
fn classify_zero_byte_file_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    let new_path = database_path(dir.path());
    std::fs::write(&new_path, b"").unwrap();
    assert_eq!(classify_canopy_db(&new_path), CanopyDbState::Empty);
}

#[test]
fn classify_header_without_tables_is_empty_not_populated() {
    let dir = tempfile::tempdir().unwrap();
    let new_path = header_only_db(dir.path());
    // The old bug's artifact: a SQLite header with no tables. Size alone
    // would call this populated; the schema says it is empty.
    assert!(
        std::fs::metadata(&new_path).unwrap().len() > 0,
        "the header-only file must be non-empty so the test is meaningful"
    );
    assert_eq!(classify_canopy_db(&new_path), CanopyDbState::Empty);
}

#[test]
fn classify_canopy_schema() {
    let dir = tempfile::tempdir().unwrap();
    let new_path = canopy_db_with_schema(dir.path());
    assert_eq!(classify_canopy_db(&new_path), CanopyDbState::Canopy);
}

#[test]
fn classify_other_tables_are_foreign() {
    let dir = tempfile::tempdir().unwrap();
    legacy_db_with_marker(dir.path());
    // The legacy marker database stands in for any non-canopy schema.
    assert_eq!(
        classify_canopy_db(&old_database_path(dir.path())),
        CanopyDbState::Foreign
    );
}

#[test]
fn classify_random_bytes_are_unreadable() {
    let dir = tempfile::tempdir().unwrap();
    let new_path = database_path(dir.path());
    std::fs::write(&new_path, vec![0x55u8; 4096]).unwrap();
    assert_eq!(classify_canopy_db(&new_path), CanopyDbState::Unreadable);
}

#[test]
fn foreign_new_without_a_legacy_file_starts_on_it() {
    let dir = tempfile::tempdir().unwrap();
    let new_path = database_path(dir.path());
    std::fs::write(&new_path, b"not a database at all").unwrap();

    let (resolved, warning) = resolve_database_path(dir.path(), false).unwrap();
    assert_eq!(resolved, new_path);
    assert!(warning.is_none());
}

#[test]
fn foreign_new_with_legacy_and_no_other_instance_is_an_error_naming_both() {
    let dir = tempfile::tempdir().unwrap();
    let old_path = legacy_db_with_marker(dir.path());
    let new_path = database_path(dir.path());
    std::fs::write(&new_path, b"not a database at all").unwrap();
    let before_new = std::fs::read(&new_path).unwrap();

    let error = resolve_database_path(dir.path(), false).expect_err("foreign must refuse");
    let message = format!("{error:#}");
    assert!(message.contains("canopy.db"), "{message}");
    assert!(message.contains("background_agents.db"), "{message}");
    assert_eq!(
        std::fs::read(&new_path).unwrap(),
        before_new,
        "the foreign file is left untouched"
    );
    assert!(old_path.exists(), "the legacy file is left untouched");
    assert_eq!(marker_note(&old_path), "legacy-data");
    assert!(migration_backups(dir.path()).is_empty());
    assert!(moved_aside_empties(dir.path()).is_empty());
}

#[test]
fn foreign_new_with_legacy_defers_while_another_instance_may_run() {
    let dir = tempfile::tempdir().unwrap();
    let old_path = legacy_db_with_marker(dir.path());
    let new_path = database_path(dir.path());
    std::fs::write(&new_path, vec![0x55u8; 4096]).unwrap();
    let before_new = std::fs::read(&new_path).unwrap();

    let (resolved, warning) = resolve_database_path(dir.path(), true).unwrap();

    assert_eq!(resolved, old_path);
    let warning = warning.expect("the deferral must be reported");
    assert!(warning.contains("legacy"), "{warning}");
    assert_eq!(
        std::fs::read(&new_path).unwrap(),
        before_new,
        "the unreadable file is left untouched"
    );
    assert!(moved_aside_empties(dir.path()).is_empty());
    assert!(migration_backups(dir.path()).is_empty());
}

/// Requirement 7 at the resolve level: the previous daemon is alive on the
/// legacy database while the new client opens it (deferred, and the empty
/// `canopy.db` is never created or touched), then the daemon stops and the
/// new daemon migrates everything into `canopy.db`.
#[test]
fn upgrade_sequence_from_live_legacy_to_migrated_canopy() {
    let dir = tempfile::tempdir().unwrap();
    let old_path = legacy_db_with_marker(dir.path());
    // The 4,096-byte header-only file the new binary's first open left.
    let new_path = header_only_db(dir.path());
    for suffix in SIDECAR_SUFFIXES {
        let sidecar = PathBuf::from(format!("{new}{suffix}", new = new_path.display()));
        if sidecar.exists() {
            std::fs::write(&sidecar, b"stale journal bytes").unwrap();
        }
    }
    let before_new = std::fs::read(&new_path).unwrap();

    // Another instance may be running: open the legacy database, and never
    // create or touch `canopy.db`.
    let (resolved, warning) = resolve_database_path(dir.path(), true).unwrap();
    assert_eq!(resolved, old_path, "the client opens the legacy database");
    assert!(warning.is_some(), "the deferral must be reported");
    assert_eq!(
        std::fs::read(&new_path).unwrap(),
        before_new,
        "the empty canopy.db is never touched while deferred"
    );
    assert_eq!(marker_note(&resolved), "legacy-data");
    assert!(migration_backups(dir.path()).is_empty());

    // The old daemon stopped: the migration runs, the empty file (and its
    // companions) moves aside under a recognisable name, and every legacy
    // row lands in `canopy.db`.
    let (resolved, warning) = resolve_database_path(dir.path(), false).unwrap();
    assert_eq!(resolved, new_path);
    assert!(warning.is_none());
    assert!(!old_path.exists(), "the legacy file must move, not copy");
    assert_eq!(marker_note(&resolved), "legacy-data");
    let asides = moved_aside_empties(dir.path());
    assert_eq!(asides.len(), 1, "the empty file moves aside, never deleted");
    let backups = migration_backups(dir.path());
    assert_eq!(backups.len(), 1, "exactly one migration backup");
    assert_eq!(integrity_of(&backups[0]).unwrap(), "ok");
}

/// Requirement 6: while the migration is deferred (foreign or unreadable
/// `canopy.db`, legacy present, another instance may hold it) the
/// exists/probe path and the open path agree on the legacy file — the
/// health routine, `daemon start`'s probe and the TUI must all see the
/// file actually being written, never the damaged one.
#[test]
fn live_path_agrees_with_deferred_open_for_foreign_and_unreadable() {
    for damaged in [b"not a database at all".to_vec(), vec![0x55u8; 4096]] {
        let dir = tempfile::tempdir().unwrap();
        let old_path = legacy_db_with_marker(dir.path());
        let new_path = database_path(dir.path());
        std::fs::write(&new_path, &damaged).unwrap();

        let (resolved, warning) = resolve_database_path(dir.path(), true).unwrap();
        assert_eq!(resolved, old_path, "the open must defer to the legacy file");
        let warning = warning.expect("the deferral must be reported");
        assert!(
            warning.contains(&*new_path.to_string_lossy()),
            "the deferral warning must name canopy.db: {warning}"
        );
        assert!(
            warning.contains(&*old_path.to_string_lossy()),
            "the deferral warning must name the legacy file: {warning}"
        );
        assert_eq!(
            live_database_path(dir.path()),
            old_path,
            "exists/probe checks must see the deferred legacy file, not the damaged canopy.db"
        );
    }
}

/// Requirement 6, refusal side: with no other instance the open fails
/// naming both files, and the probe path still names the file holding the
/// good data rather than pointing integrity checks at the damaged one.
#[test]
fn live_path_names_legacy_while_foreign_open_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let old_path = legacy_db_with_marker(dir.path());
    let new_path = database_path(dir.path());
    std::fs::write(&new_path, b"not a database at all").unwrap();

    resolve_database_path(dir.path(), false).expect_err("foreign must refuse");
    assert_eq!(
        live_database_path(dir.path()),
        old_path,
        "the probe path must name the legacy file holding the good data"
    );
}

/// Requirement 6, unchanged cases: missing/empty still defers to the
/// legacy file, while a populated `canopy.db` (or no legacy file at all)
/// keeps the probe path on `canopy.db`.
#[test]
fn live_path_agrees_with_resolve_for_missing_empty_and_populated() {
    // Missing new + legacy: deferred open and probe agree on legacy.
    let dir = tempfile::tempdir().unwrap();
    let old_path = legacy_db_with_marker(dir.path());
    let (resolved, _) = resolve_database_path(dir.path(), true).unwrap();
    assert_eq!(resolved, old_path);
    assert_eq!(live_database_path(dir.path()), old_path);

    // Empty (header-only) new + legacy: same agreement.
    let new_path = header_only_db(dir.path());
    let before = std::fs::read(&new_path).unwrap();
    let (resolved, _) = resolve_database_path(dir.path(), true).unwrap();
    assert_eq!(resolved, old_path);
    assert_eq!(live_database_path(dir.path()), old_path);
    assert_eq!(std::fs::read(&new_path).unwrap(), before);

    // Populated new + legacy: open and probe agree on canopy.db.
    let populated = tempfile::tempdir().unwrap();
    legacy_db_with_marker(populated.path());
    let new_path = canopy_db_with_schema(populated.path());
    let (resolved, _) = resolve_database_path(populated.path(), true).unwrap();
    assert_eq!(resolved, new_path);
    assert_eq!(live_database_path(populated.path()), new_path);

    // Foreign new with no legacy: both paths stay on canopy.db.
    let lone = tempfile::tempdir().unwrap();
    let new_path = database_path(lone.path());
    std::fs::write(&new_path, b"not a database at all").unwrap();
    let (resolved, _) = resolve_database_path(lone.path(), true).unwrap();
    assert_eq!(resolved, new_path);
    assert_eq!(live_database_path(lone.path()), new_path);
}

/// Eight threads opening the same data directory at once — twenty rounds
/// with a fresh populated legacy file each — always end with one live
/// `canopy.db` holding every row and exactly one backup.
#[test]
fn concurrent_opens_migrate_once_with_every_row() {
    for _ in 0..20 {
        let dir = tempfile::tempdir().unwrap();
        legacy_db_with_rows(dir.path(), 50);
        let barrier = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        resolve_database_path(dir.path(), false)
                    })
                })
                .collect();
            for handle in handles {
                let (resolved, _) = handle.join().unwrap().unwrap();
                assert_eq!(resolved, database_path(dir.path()));
            }
        });
        let new_path = database_path(dir.path());
        assert_eq!(
            marker_row_count(&new_path),
            50,
            "every legacy row must survive the concurrent migration"
        );
        assert!(
            !old_database_path(dir.path()).exists(),
            "the legacy file must move, not copy"
        );
        assert_eq!(
            migration_backups(dir.path()).len(),
            1,
            "concurrent migrations must leave exactly one backup"
        );
    }
}

/// A holder killed mid-migration at each step leaves the next open able
/// to finish with every row. The panic unwinds through the lock guard —
/// the way a killed process releases its OS lock — and leaves the partial
/// layout in place. The kill switch is armed for this test's directory
/// only, so migration tests running in parallel on other directories are
/// never affected.
#[test]
fn killed_migration_at_each_step_finishes_on_next_open() {
    for step in 1..=7 {
        let dir = tempfile::tempdir().unwrap();
        legacy_db_with_rows(dir.path(), 25);
        *MIGRATE_FAIL_AT_STEP.lock().unwrap() = Some((dir.path().to_path_buf(), step));
        let path = dir.path().to_path_buf();
        let holder = std::thread::spawn(move || resolve_database_path(&path, false));
        assert!(holder.join().is_err(), "step {step}: the holder must die");
        *MIGRATE_FAIL_AT_STEP.lock().unwrap() = None;
        let (resolved, _) = resolve_database_path(dir.path(), false)
            .expect("the next open must finish the migration");
        assert_eq!(resolved, database_path(dir.path()));
        assert_eq!(
            marker_row_count(&resolved),
            25,
            "step {step}: every legacy row must survive"
        );
    }
}

/// The migration never runs against a populated `canopy.db`: the open
/// refuses with the empty-target rule and both files stay byte-identical.
/// (End to end through the real migration entry point; the rename-level
/// pre-check below is the second layer.)
#[test]
fn migration_against_a_populated_target_leaves_both_files_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let old_path = legacy_db_with_marker(dir.path());
    let new_path = canopy_db_with_schema(dir.path());
    let before_old = std::fs::read(&old_path).unwrap();
    let before_new = std::fs::read(&new_path).unwrap();
    let error = migrate_legacy_database(dir.path(), false)
        .expect_err("a populated target must refuse the migration");
    assert!(
        format!("{error:#}").contains("empty-target rule"),
        "the refusal must name the empty-target rule: {error:#}"
    );
    assert_eq!(
        std::fs::read(&old_path).unwrap(),
        before_old,
        "the legacy file must be unchanged"
    );
    assert_eq!(
        std::fs::read(&new_path).unwrap(),
        before_new,
        "the live database must be unchanged"
    );
}

/// The rename onto the live path never replaces an existing file: both
/// sides stay byte-identical and the error says the target exists.
#[test]
fn rename_onto_existing_target_stops_before_moving_anything() {
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("a.db");
    let to = dir.path().join("b.db");
    std::fs::write(&from, b"from-data").unwrap();
    std::fs::write(&to, b"to-data").unwrap();
    let error = rename_with_sidecars(&from, &to).unwrap_err();
    assert!(
        error.to_string().contains("already exists"),
        "unexpected error: {error:#}"
    );
    assert_eq!(std::fs::read(&from).unwrap(), b"from-data");
    assert_eq!(std::fs::read(&to).unwrap(), b"to-data");
}

/// No step of the migration creates a database file as a side effect of
/// opening one: every check against a missing file fails and leaves the
/// directory exactly as it was.
#[test]
fn checks_against_a_missing_file_create_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let missing = old_database_path(dir.path());
    let dest = dir.path().join("dest.db");
    assert!(checkpoint_wal(&missing).is_err());
    assert!(vacuum_into(&missing, &dest).is_err());
    assert!(integrity_of(&missing).is_err());
    assert!(
        !missing.exists(),
        "a check must never create the legacy path"
    );
    assert!(!dest.exists(), "a failed backup must leave no destination");
}

/// Neither live file exists but a migration backup does: the open fails —
/// creating no empty database — naming the newest backup and the command
/// that restores it.
#[test]
fn backup_only_open_names_newest_backup_and_restore_command() {
    let dir = tempfile::tempdir().unwrap();
    let older = dir.path().join("canopy.db.migration-20200101T000000Z-111");
    let newer = dir.path().join("canopy.db.migration-20260101T000000Z-222");
    std::fs::write(&older, b"older backup bytes").unwrap();
    std::fs::write(&newer, b"newer backup bytes").unwrap();
    let error = resolve_database_path(dir.path(), false).expect_err("must refuse");
    let message = format!("{error:#}");
    assert!(!message.contains('\n'), "the refusal must be one line");
    assert!(
        message.contains("canopy doctor --restore --from"),
        "the refusal must name the restore command: {message}"
    );
    assert!(
        message.contains(&*newer.to_string_lossy()),
        "the refusal must name the newest backup: {message}"
    );
    assert!(
        !database_path(dir.path()).exists(),
        "no empty database may be created"
    );
    assert!(
        !old_database_path(dir.path()).exists(),
        "no legacy file may be recreated"
    );
}

/// A caller that must not block fails at once on a held lock — naming the
/// upgrade — and creates and changes no database file (the lock file
/// itself, the coordination mechanism, is the only file it may create).
#[test]
fn nowait_open_on_a_held_lock_fails_without_touching_anything() {
    let dir = tempfile::tempdir().unwrap();
    let old_path = legacy_db_with_marker(dir.path());
    let before = std::fs::read(&old_path).unwrap();
    // Hold the lock the way another process's migration would.
    let held = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.path().join(LOCK_FILE_NAME))
        .unwrap();
    held.try_lock().unwrap();
    let error = resolve_database_path_with_policy(dir.path(), false, WaitPolicy::NoWait, || {
        panic!("a NoWait open must never wait long enough to notice");
    })
    .expect_err("a held lock must fail fast");
    assert!(
        error.to_string().contains("being upgraded"),
        "unexpected error: {error:#}"
    );
    assert_eq!(
        std::fs::read(&old_path).unwrap(),
        before,
        "the legacy file must be unchanged"
    );
    assert!(!database_path(dir.path()).exists());
    assert!(migration_backups(dir.path()).is_empty());
    drop(held);
}
