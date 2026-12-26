use anyhow::{Context, Error, Result};
use rusqlite::Connection;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use super::Database;

/// Guard around the SQLite connection: every [`Database`] write goes through
/// [`ConnLock::lock`], and every read-only query goes through
/// [`ConnLock::lock_read`], so the TUI's once-per-second UI tick can flip a
/// thread-local flag (see [`guard`]) and any query that would still run on the
/// UI thread panics in tests instead of silently blocking the frame.
///
/// File databases also hold a second connection (`reader`): reads through
/// [`ConnLock::lock_read`] use it, so a read never waits for a write
/// in progress on the writer connection. Check-then-insert sequences and
/// explicit transactions stay on [`ConnLock::lock`]: they need the writer's
/// single lock for atomicity, not just any connection.
#[derive(Clone)]
pub(crate) struct ConnLock {
    inner: Arc<Mutex<Connection>>,
    reader: Option<Arc<Mutex<Connection>>>,
}

impl ConnLock {
    fn new(conn: Connection) -> Self {
        Self {
            inner: Arc::new(Mutex::new(conn)),
            reader: None,
        }
    }

    fn set_reader(&mut self, reader: Option<Arc<Mutex<Connection>>>) {
        self.reader = reader;
    }

    #[track_caller]
    pub(crate) fn lock(
        &self,
    ) -> std::result::Result<std::sync::MutexGuard<'_, Connection>, String> {
        guard::check_ui_tick();
        self.inner.lock().map_err(|e| format!("Lock poisoned: {e}"))
    }

    /// Read path that does not wait for a write in progress: takes the
    /// separate reader connection when the database has one. `:memory:`
    /// databases share the single connection, so this falls back to it.
    #[track_caller]
    pub(crate) fn lock_read(
        &self,
    ) -> std::result::Result<std::sync::MutexGuard<'_, Connection>, String> {
        guard::check_ui_tick();
        match &self.reader {
            Some(reader) => reader.lock().map_err(|e| format!("Lock poisoned: {e}")),
            None => self.inner.lock().map_err(|e| format!("Lock poisoned: {e}")),
        }
    }
}

/// Panics when the UI tick touches the DB (see [`ConnLock`]).
pub(crate) mod guard {
    use std::cell::Cell;

    thread_local! {
        static UI_TICK: Cell<bool> = const { Cell::new(false) };
    }

    #[track_caller]
    pub(crate) fn check_ui_tick() {
        if UI_TICK.get() {
            let caller = std::panic::Location::caller();
            panic!("Database touched on the UI thread during refresh_slow at {caller}");
        }
    }

    /// Run `f` with the UI-tick guard armed: any [`super::ConnLock::lock`]
    /// inside `f` panics. Test-only: production never arms it. A scope guard
    /// disarms on unwind too, so a caught guard panic never leaks the armed
    /// flag into later tests on the same thread.
    #[cfg(test)]
    pub(crate) fn with_ui_tick<R>(f: impl FnOnce() -> R) -> R {
        struct DisarmOnUnwind;
        impl Drop for DisarmOnUnwind {
            fn drop(&mut self) {
                UI_TICK.set(false);
            }
        }
        UI_TICK.set(true);
        let _guard = DisarmOnUnwind;
        f()
    }
}

/// Pre-create a missing SQLite database file with mode 0600 so it (and the
/// `-wal`/`-shm`/`-journal` files SQLite derives from its mode) is private
/// from its first byte without altering the process umask.
fn precreate_db_0600(db_path: &std::path::Path) -> Result<()> {
    if db_path == std::path::Path::new(":memory:") || db_path.exists() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        match std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(db_path)
        {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

impl Database {
    pub fn new(db_path: &PathBuf) -> Result<Self> {
        // Test-only tripwire (attribute-gated, so production builds do not
        // change): fail before any file is touched when a test reaches the
        // real `~/.canopy`. The guard lives in `db_paths` next to the
        // canonical real-dir computation; this is just the choke point every
        // opener funnels through, so a future test cannot forget it.
        #[cfg(test)]
        if let Some(refusal) = crate::domain::db_paths::refuse_real_canopy_dir(db_path) {
            anyhow::bail!("{refusal}");
        }
        precreate_db_0600(db_path)?;
        let conn = Self::open_connection_with_pragmas(db_path)?;
        let mut db = Database {
            conn: ConnLock::new(conn),
            mutex_notify: Arc::new(tokio::sync::Notify::new()),
            verdict_notify: Arc::new(tokio::sync::Notify::new()),
        };
        db.init()?;
        db.conn.set_reader(Self::open_reader_if_file(db_path)?);
        db.seed_startup_intelligence();
        Ok(db)
    }

    /// Open the second connection file databases read through
    /// ([`ConnLock::lock_read`]): reads proceed while a write waits on the
    /// disk. `:memory:` databases share the single connection, so there is
    /// no reader and `lock_read` falls back to the writer.
    fn open_reader_if_file(db_path: &PathBuf) -> Result<Option<Arc<Mutex<Connection>>>> {
        if db_path == std::path::Path::new(":memory:") {
            return Ok(None);
        }
        let reader = Self::open_connection_with_pragmas(db_path)?;
        Ok(Some(Arc::new(Mutex::new(reader))))
    }

    /// Open the database file and set the pragmas every fresh connection needs.
    /// WAL with synchronous NORMAL: after a power cut the latest commits may
    /// be lost but the database is never damaged; the engine's existing
    /// recovery of an interrupted node stays the way such a loss is handled.
    fn open_connection_with_pragmas(db_path: &PathBuf) -> Result<Connection> {
        let conn = Connection::open(db_path)?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;",
        )?;
        // FR1: wait out a concurrent writer instead of failing immediately with
        // SQLITE_BUSY. The driver's busy timeout is the mechanism; there is no
        // retry loop around individual statements (constraint).
        conn.busy_timeout(super::DB_BUSY_TIMEOUT)?;
        Ok(conn)
    }

    /// Best-effort log for a startup step that failed; open must never fail
    /// because a seed or backfill path isn't registered.
    fn log_startup_step_failure(&self, step: &str, e: &anyhow::Error) {
        tracing::warn!("Could not {step}: {e}");
    }

    /// Best-effort log for a successful containment rebuild.
    fn log_rebuilt_containment(&self, count: usize) {
        tracing::debug!("Rebuilt {count} derived containment edge(s)");
    }

    /// Seed and backfill the intelligence graph on startup, in order. All
    /// best-effort: a failure is logged, never propagated.
    fn seed_startup_intelligence(&self) {
        if let Err(e) = self.backfill_project_nodes() {
            self.log_startup_step_failure("backfill project intelligence nodes", &e);
        }
        // CM9 typed project graph: retype backlog notes, derive containment,
        // seed known cross-project dependencies. All best-effort: open must
        // never fail because a seed path isn't registered.
        if let Err(e) = self.retype_backlog_project_nodes() {
            self.log_startup_step_failure("retype backlog project nodes", &e);
        }
        match self.rebuild_containment_edges() {
            Ok(count) => self.log_rebuilt_containment(count),
            Err(e) => self.log_startup_step_failure("rebuild containment edges", &e),
        }
        if let Err(e) = self.seed_cm9_project_dependencies() {
            self.log_startup_step_failure("seed CM9 project dependencies", &e);
        }
    }

    /// Test-only: hold the writer connection lock on a background thread for
    /// `duration`, the way a commit waiting on the disk would. Returns a
    /// channel that fires once the lock is held, plus the holder's handle.
    /// Lets tests outside the `db` module stage a stuck write without
    /// touching the private lock.
    #[cfg(test)]
    pub(crate) fn hold_writer_lock(
        &self,
        duration: std::time::Duration,
    ) -> (std::sync::mpsc::Receiver<()>, std::thread::JoinHandle<()>) {
        let inner = std::sync::Arc::clone(&self.conn.inner);
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let _guard = inner.lock().unwrap();
            let _ = held_tx.send(());
            std::thread::sleep(duration);
        });
        (held_rx, handle)
    }

    /// Test-only escape hatch: run raw SQL against the handle. Lets UI tests
    /// pin signal timestamps to deterministic values instead of depending on
    /// wall-clock monotonicity — backward NTP/VM steps of hundreds of ms make
    /// "write, tick, write, tick" sequences flaky (PR #51 CI failure), and no
    /// sleep can cover a backward jump.
    #[cfg(test)]
    pub(crate) fn exec_test_sql(&self, sql: &str) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow::anyhow!("Lock poisoned: {}", e))?;
        conn.execute_batch(sql)?;
        Ok(())
    }

    /// Open the database, running migrations only if no foreign daemon is live.
    /// If a daemon is running, opens the file without running migrations or
    /// seeding (reads and ordinary writes against the existing schema still
    /// work) so a newer binary's migrations don't rename columns under a live
    /// older daemon. Every non-daemon path that opens the real `~/.canopy`
    /// database must use this instead of `new` — `run_http_server` is the one
    /// exception, because it holds the daemon lock and therefore *is* the
    /// daemon.
    ///
    /// Same as [`Database::new_safe`] but never waits: while another process
    /// migrates the database it fails at once with the upgrade message.
    /// Read-only probes that fall back to a default when the database is
    /// unavailable use this, so they never hang for five minutes.
    pub fn new_safe_nowait(db_path: &PathBuf, data_dir: &std::path::Path) -> Result<Self> {
        // Same test-only tripwire on both the file and its directory: a
        // caller that computes the real path first must still be stopped.
        #[cfg(test)]
        if let Some(refusal) = crate::domain::db_paths::refuse_real_canopy_dir(data_dir)
            .or_else(|| crate::domain::db_paths::refuse_real_canopy_dir(db_path))
        {
            anyhow::bail!("{refusal}");
        }
        let other_instance_may_be_running =
            crate::daemon::process::other_instance_may_be_running(data_dir);
        if *db_path == crate::domain::db_paths::database_path(data_dir)
            || *db_path == crate::domain::db_paths::old_database_path(data_dir)
        {
            return Self::open_resolved(
                data_dir,
                other_instance_may_be_running,
                crate::domain::db_paths::WaitPolicy::NoWait,
                || {},
            );
        }
        if other_instance_may_be_running {
            precreate_db_0600(db_path)?;
            let conn = Self::open_connection_with_pragmas(db_path)?;
            let mut lock = ConnLock::new(conn);
            lock.set_reader(Self::open_reader_if_file(db_path)?);
            return Ok(Database {
                conn: lock,
                mutex_notify: Arc::new(tokio::sync::Notify::new()),
                verdict_notify: Arc::new(tokio::sync::Notify::new()),
            });
        }
        Database::new(db_path)
    }

    /// On the canonical database path this also resolves the
    /// `background_agents.db` → `canopy.db` rename (see
    /// [`crate::domain::db_paths::open_resolved_locked`]): an explicit
    /// non-canonical path (tests, temp copies) is opened as-is. Every opener
    /// that creates, migrates, or writes uses this one, and it waits (up to
    /// five minutes) for another process's migration.
    pub fn new_safe(db_path: &PathBuf, data_dir: &std::path::Path) -> Result<Self> {
        // Same test-only tripwire on both the file and its directory: a
        // caller that computes the real path first must still be stopped.
        #[cfg(test)]
        if let Some(refusal) = crate::domain::db_paths::refuse_real_canopy_dir(data_dir)
            .or_else(|| crate::domain::db_paths::refuse_real_canopy_dir(db_path))
        {
            anyhow::bail!("{refusal}");
        }
        let other_instance_may_be_running =
            crate::daemon::process::other_instance_may_be_running(data_dir);
        if *db_path == crate::domain::db_paths::database_path(data_dir)
            || *db_path == crate::domain::db_paths::old_database_path(data_dir)
        {
            return Self::open_resolved(
                data_dir,
                other_instance_may_be_running,
                crate::domain::db_paths::WaitPolicy::Bounded,
                crate::domain::db_paths::note_upgrade_wait,
            );
        }
        if other_instance_may_be_running {
            precreate_db_0600(db_path)?;
            let conn = Self::open_connection_with_pragmas(db_path)?;
            let mut lock = ConnLock::new(conn);
            lock.set_reader(Self::open_reader_if_file(db_path)?);
            return Ok(Database {
                conn: lock,
                mutex_notify: Arc::new(tokio::sync::Notify::new()),
                verdict_notify: Arc::new(tokio::sync::Notify::new()),
            });
        }
        Database::new(db_path)
    }

    /// Open the live database for this data directory: resolve which file
    /// that is (migrating the legacy file when safe), then either open the
    /// deferred legacy file as-is or open-and-initialise the resolved file.
    /// While another instance may hold the legacy file the resolution lands
    /// on it, so this never creates `canopy.db` next to live legacy data —
    /// and the schema is left alone (no migrations, no seeding) so a newer
    /// binary's migrations can't rename columns under a live older daemon.
    fn open_resolved(
        data_dir: &std::path::Path,
        other_instance_may_be_running: bool,
        policy: crate::domain::db_paths::WaitPolicy,
        notice: impl FnMut(),
    ) -> Result<Self> {
        // The whole classify-then-open sequence — migration and schema
        // creation included — runs inside one data-directory lock, so a
        // waiter reclassifies from scratch after waiting.
        crate::domain::db_paths::open_resolved_locked(
            data_dir,
            other_instance_may_be_running,
            policy,
            notice,
            |resolved, warning| {
                if let Some(warning) = warning {
                    report_resolution_warning_once(&warning);
                }
                if other_instance_may_be_running {
                    return Self::open_while_shared(resolved, data_dir);
                }
                Database::new(resolved)
            },
        )
    }

    /// Open a database another instance may hold: pre-create it privately
    /// when it is the canonical path, set the pragmas, and touch nothing
    /// else (no init, no seeding). Used for the deferred legacy file, so a
    /// newer binary's schema work never runs under a live older daemon. A
    /// non-canonical file that no longer exists is an error, never a
    /// recreated empty file: it was migrated while this process waited.
    pub(crate) fn open_while_shared(db_path: &PathBuf, data_dir: &std::path::Path) -> Result<Self> {
        if *db_path == crate::domain::db_paths::database_path(data_dir) {
            precreate_db_0600(db_path)?;
        } else if !db_path.exists() {
            anyhow::bail!(
                "legacy database '{}' no longer exists; it was migrated while this process waited",
                db_path.display(),
            );
        }
        let conn = Self::open_connection_with_pragmas(db_path)?;
        let mut lock = ConnLock::new(conn);
        lock.set_reader(Self::open_reader_if_file(db_path)?);
        Ok(Database {
            conn: lock,
            mutex_notify: Arc::new(tokio::sync::Notify::new()),
            verdict_notify: Arc::new(tokio::sync::Notify::new()),
        })
    }
}

/// Log a database-resolution warning (a deferred migration, a stale legacy
/// leftover) exactly once per process: `new_safe` runs on every CLI open,
/// and the leftover report must read as one line, not one per command.
fn report_resolution_warning_once(warning: &str) {
    static REPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !REPORTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        tracing::warn!("{warning}");
    }
}

/// True when `error` is (or wraps) a SQLite `SQLITE_BUSY` / `SQLITE_LOCKED`
/// failure — the "database is locked" a write hits when it outlives the busy
/// timeout. Walks the whole anyhow chain, so a busy error wrapped in context is
/// still caught (FR2).
pub(crate) fn is_busy_error(error: &Error) -> bool {
    error.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<rusqlite::Error>(),
            Some(rusqlite::Error::SqliteFailure(err, _))
                if matches!(
                    err.code,
                    rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                )
        )
    })
}

/// Attempts for one [`with_busy_retry`] operation (precedent:
/// `OPEN_TABLE_MAX_ATTEMPTS` in `rag/vector_store.rs`).
const BUSY_RETRY_MAX_ATTEMPTS: u32 = 3;

/// Run a synchronous engine-path DB operation, retrying transient
/// `SQLITE_BUSY`/`SQLITE_LOCKED` failures with backoff instead of failing
/// the caller. Non-busy errors return at once; a busy error that persists
/// past the budget returns wrapped, naming the operation and that the
/// failure is transient.
///
/// Sync, not async: every DB call runs synchronously behind the connection
/// `Mutex`. Single-statement attempts wait out the 5 s `DB_BUSY_TIMEOUT`
/// before the driver reports busy, but explicit-transaction attempts
/// (read-then-write, e.g. `try_acquire_mutex_set`) fail busy immediately
/// under a write holder — either way the sleep here (100 ms × attempt,
/// precedent `vector_store.rs`) spaces the attempts.
pub(crate) fn with_busy_retry<T>(operation: &str, mut f: impl FnMut() -> Result<T>) -> Result<T> {
    let mut last_error = None;
    for attempt in 1..=BUSY_RETRY_MAX_ATTEMPTS {
        match f() {
            Ok(value) => return Ok(value),
            Err(error) => {
                if !is_busy_error(&error) {
                    return Err(error);
                }
                tracing::warn!(
                    "db busy during {operation} attempt {attempt}/{BUSY_RETRY_MAX_ATTEMPTS}"
                );
                last_error = Some(error);
                if attempt < BUSY_RETRY_MAX_ATTEMPTS {
                    std::thread::sleep(std::time::Duration::from_millis(100 * u64::from(attempt)));
                }
            }
        }
    }
    Err(last_error.expect("retry loop runs at least once")).with_context(|| {
        format!("transient database busy during {operation} after {BUSY_RETRY_MAX_ATTEMPTS} attempts; safe to retry the node")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    /// FR3: two connections to one temp database; a write transaction held on
    /// `writer` for 500 ms must NOT make a write on `other` fail with "database
    /// is locked" — the busy timeout makes the second write wait and succeed.
    #[test]
    fn write_waits_for_concurrent_writer_instead_of_failing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("busy.db");

        let mut writer = Database::open_connection_with_pragmas(&path).unwrap();
        writer
            .execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY)")
            .unwrap();
        // Opened before `writer` takes the lock, so no open-time pragma races it.
        let other = Database::open_connection_with_pragmas(&path).unwrap();

        let (locked_tx, locked_rx) = mpsc::channel();
        let handle = std::thread::spawn(move || {
            let tx = writer
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .unwrap();
            tx.execute("INSERT INTO t (id) VALUES (1)", []).unwrap();
            locked_tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(500));
            tx.commit().unwrap();
        });

        locked_rx.recv().unwrap(); // writer now holds the write lock

        let started = Instant::now();
        other
            .execute("INSERT INTO t (id) VALUES (2)", [])
            .expect("write must wait for the busy writer, not fail");
        let waited = started.elapsed();
        handle.join().unwrap();

        assert!(
            waited >= Duration::from_millis(300),
            "second write should have waited for the ~500 ms writer, waited {waited:?}"
        );
        let rows: i64 = other
            .query_row("SELECT COUNT(*) FROM t", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 2, "both writes must be committed");
    }

    /// Every connection the daemon and the TUI open uses WAL with synchronous
    /// NORMAL: `PRAGMA synchronous` reads back 1, never FULL (2).
    #[test]
    fn synchronous_pragma_is_normal_after_open() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(&dir.path().join("pragma.db")).unwrap();
        let conn = db.conn.lock().unwrap();
        let synchronous: i64 = conn
            .query_row("PRAGMA synchronous", [], |row| row.get(0))
            .unwrap();
        assert_eq!(synchronous, 1, "synchronous must be NORMAL (1)");
    }

    /// A read through `lock_read` answers while the writer connection is
    /// held for 3 s: holding the writer must not stall it past 500 ms.
    #[test]
    fn read_lock_answers_while_writer_held() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(&dir.path().join("reader.db")).unwrap();

        let writer = db.clone();
        let (locked_tx, locked_rx) = mpsc::channel();
        let handle = std::thread::spawn(move || {
            let _guard = writer.conn.lock().unwrap();
            locked_tx.send(()).unwrap();
            std::thread::sleep(Duration::from_secs(3));
        });

        locked_rx.recv().unwrap(); // writer now holds the connection
        let started = Instant::now();
        let count: i64 = db
            .conn
            .lock_read()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM daemon_state", [], |row| row.get(0))
            .unwrap();
        let waited = started.elapsed();
        handle.join().unwrap();

        assert!(
            waited < Duration::from_millis(500),
            "read must not wait for the held writer, waited {waited:?}"
        );
        assert!(
            count >= 0,
            "read must execute while the writer is held, got {count}"
        );
    }

    fn busy_error() -> anyhow::Error {
        anyhow::Error::new(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error {
                code: rusqlite::ErrorCode::DatabaseBusy,
                extended_code: 5,
            },
            None,
        ))
    }

    /// Busy failures are retried: busy, busy, ok resolves to ok.
    #[test]
    fn with_busy_retry_succeeds_after_transient_busy() {
        let mut calls = 0;
        let result = with_busy_retry("test_op", || -> Result<i32> {
            calls += 1;
            if calls < 3 {
                return Err(busy_error());
            }
            Ok(7)
        });
        assert_eq!(result.unwrap(), 7);
        assert_eq!(calls, 3);
    }

    /// Non-busy errors return at once, with no retry.
    #[test]
    fn with_busy_retry_returns_non_busy_immediately() {
        let mut calls = 0;
        let result = with_busy_retry("test_op", || -> Result<i32> {
            calls += 1;
            Err(anyhow::anyhow!("boom"))
        });
        assert!(result.unwrap_err().to_string().contains("boom"));
        assert_eq!(calls, 1);
    }

    /// Spec TEST-1: in test builds, opening the canopy database inside the
    /// real home's data directory fails before any file is touched, with a
    /// message naming the path and saying to use a temporary directory.
    /// The sentinel is unique per process and asserted absent afterwards —
    /// the real path is referenced as a string only, never read or created.
    /// The same real directory the guard refuses (one definition, in
    /// `db_paths`), so the sentinel can never drift from the guard's view.
    #[cfg(test)]
    fn real_canopy_dir_for_guard_tests() -> Option<std::path::PathBuf> {
        crate::domain::db_paths::real_canopy_dir_for_tests()
    }

    #[test]
    fn new_refuses_the_real_data_directory_before_touching_anything() {
        let Some(real) = real_canopy_dir_for_guard_tests() else {
            return;
        };
        let sentinel = real.join(format!("canopy-test-sentinel-{}.db", std::process::id()));
        assert!(
            !sentinel.exists(),
            "test precondition: sentinel must not exist"
        );

        let Err(error) = Database::new(&sentinel) else {
            panic!("the real database must be refused");
        };
        let message = format!("{error:#}");
        assert!(
            message.contains(&*sentinel.to_string_lossy()),
            "refusal must name the path: {message}"
        );
        assert!(
            message.contains("temporary directory"),
            "refusal must say to use a temporary directory: {message}"
        );
        assert!(
            !sentinel.exists(),
            "the refusal must happen before any file is touched"
        );
    }

    #[test]
    fn new_safe_refuses_the_real_data_directory_before_touching_anything() {
        let Some(real) = real_canopy_dir_for_guard_tests() else {
            return;
        };
        let sentinel_dir = real.join(format!("canopy-test-sentinel-{}", std::process::id()));
        let sentinel = sentinel_dir.join("canopy.db");
        assert!(
            !sentinel.exists(),
            "test precondition: sentinel must not exist"
        );

        let Err(error) = Database::new_safe(&sentinel, &sentinel_dir) else {
            panic!("the real database must be refused");
        };
        let message = format!("{error:#}");
        assert!(
            message.contains("temporary directory"),
            "refusal must say to use a temporary directory: {message}"
        );
        assert!(
            !sentinel.exists(),
            "the refusal must happen before any file is touched"
        );
        assert!(
            !sentinel_dir.exists(),
            "the refusal must not create the directory either"
        );
    }

    /// Requirement 7 through the real opener: with a legacy database and a
    /// header-only `canopy.db`, `new_safe` defers to the legacy file while
    /// another instance may hold it (touching nothing), then migrates
    /// everything into `canopy.db` once the daemon's pid file is gone.
    #[test]
    fn new_safe_defers_then_migrates_across_daemon_stop() {
        use crate::daemon::process::{remove_pid_file, write_pid_file};
        use crate::domain::db_paths::{database_path, old_database_path};

        let dir = tempfile::tempdir().unwrap();
        // Legacy database holding one marker row, closed cleanly.
        let old_path = old_database_path(dir.path());
        {
            let conn = Connection::open(&old_path).unwrap();
            conn.execute_batch(
                "PRAGMA journal_mode=WAL; CREATE TABLE marker (id INTEGER PRIMARY KEY, note TEXT); \
                 INSERT INTO marker (note) VALUES ('legacy-data');",
            )
            .unwrap();
        }
        // The 4,096-byte header-only file the new binary's first open left.
        let new_path = database_path(dir.path());
        {
            let conn = Connection::open(&new_path).unwrap();
            conn.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
        }
        let before_new = std::fs::read(&new_path).unwrap();

        // Another instance may hold the legacy file: plant this process's
        // own (live) pid, so `new_safe` sees a live holder.
        write_pid_file(dir.path()).unwrap();
        assert!(crate::daemon::process::other_instance_may_be_running(
            dir.path()
        ));
        {
            let _db = Database::new_safe(&new_path, dir.path()).unwrap();
            assert_eq!(
                std::fs::read(&new_path).unwrap(),
                before_new,
                "the deferred open must not touch the empty canopy.db"
            );
            assert!(old_path.exists(), "nothing may move while live");
        }

        // The old daemon stopped: the next open migrates everything.
        remove_pid_file(dir.path());
        {
            let _db = Database::new_safe(&new_path, dir.path()).unwrap();
            assert!(!old_path.exists(), "the legacy file must move, not copy");
            let conn =
                Connection::open_with_flags(&new_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .unwrap();
            let note: String = conn
                .query_row("SELECT note FROM marker", [], |row| row.get(0))
                .unwrap();
            assert_eq!(note, "legacy-data");
        }
    }

    /// A deferred open of a legacy path that no longer exists fails and
    /// creates nothing: the file was migrated while this process waited.
    #[test]
    fn open_while_shared_refuses_a_legacy_file_that_no_longer_exists() {
        use crate::domain::db_paths::old_database_path;

        let dir = tempfile::tempdir().unwrap();
        let old_path = old_database_path(dir.path());
        let error = Database::open_while_shared(&old_path, dir.path())
            .err()
            .expect("a missing legacy file must not open");
        assert!(
            error.to_string().contains("no longer exists"),
            "unexpected error: {error:#}"
        );
        assert!(!old_path.exists(), "the legacy path must not be created");
    }

    /// A busy error that outlives the budget names the operation and says
    /// the failure is transient.
    #[test]
    fn with_busy_retry_exhausted_names_operation_and_transient() {
        let mut calls = 0;
        let result = with_busy_retry("try_acquire_mutex_set", || -> Result<i32> {
            calls += 1;
            Err(busy_error())
        });
        let message = format!("{:#}", result.unwrap_err());
        assert_eq!(calls, 3);
        assert!(
            message.contains("try_acquire_mutex_set"),
            "exhausted error must name the operation: {message}"
        );
        assert!(
            message.contains("transient"),
            "exhausted error must say transient: {message}"
        );
    }
}
