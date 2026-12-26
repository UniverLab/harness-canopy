//! Cross-process exclusion for opening and migrating the database.
//!
//! Every opener of a data directory's database goes through
//! [`with_data_dir_lock`]: at most one process at a time decides which file
//! to use and migrates it. The exclusion is an OS file lock, so it vanishes
//! when its holder dies — a killed migration never blocks the next start.

use std::fs::{File, OpenOptions};
use std::path::Path;
use std::time::{Duration, Instant};

/// The lock file next to the database. Empty and permanent: its bytes are
/// never read, only its OS lock matters.
pub const LOCK_FILE_NAME: &str = "canopy-db.lock";

/// How long a waiter blocks for another process's migration before failing.
const WAIT_LIMIT: Duration = Duration::from_secs(5 * 60);

/// How long a waiter stays silent before saying once that it is waiting.
const NOTICE_AFTER: Duration = Duration::from_secs(2);

/// How often a waiter retries the lock while it is held.
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// How an opener behaves when another process holds the data-directory lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitPolicy {
    /// Wait up to five minutes, then fail with the upgrade message.
    Bounded,
    /// Fail at once with the upgrade message when the lock is held.
    NoWait,
}

/// The one line every opener reports while a migration is in progress,
/// whether it waited and timed out or must not block.
pub fn upgrade_busy_message() -> String {
    "the database is being upgraded; try again shortly".to_string()
}

/// Run `operation` while holding this data directory's exclusive lock.
///
/// A waiter says nothing for two seconds, then calls `notice` exactly once,
/// then fails with [`upgrade_busy_message`] after five minutes (or at once
/// under [`WaitPolicy::NoWait`]). The caller reclassifies the files from
/// scratch inside `operation`: nothing seen before waiting may be acted on.
/// The only file this may create is the lock file itself (opening it is the
/// mechanism); no database file is created, modified, or deleted on any
/// path out of here — including the failing [`WaitPolicy::NoWait`] path.
pub fn with_data_dir_lock<T>(
    data_dir: &Path,
    policy: WaitPolicy,
    mut notice: impl FnMut(),
    operation: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let file = open_lock_file(data_dir)?;
    wait_for_lock(&file, data_dir, policy, &mut notice)?;
    let outcome = operation();
    let _ = file.unlock();
    outcome
}

/// Open (creating) the lock file. Creating this empty file is the
/// mechanism itself, never database state.
fn open_lock_file(data_dir: &Path) -> anyhow::Result<File> {
    // The file's bytes are never read or written — only its OS lock
    // matters — but creating it requires write access, so open read/write
    // without truncate.
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(data_dir.join(LOCK_FILE_NAME))
        .map_err(|error| {
            anyhow::anyhow!(
                "could not open lock file '{}': {error:#}",
                data_dir.join(LOCK_FILE_NAME).display(),
            )
        })
}

/// Block until the lock is ours under `policy`, or fail with the upgrade
/// message. Touches no database file on any path out of here.
fn wait_for_lock(
    file: &File,
    data_dir: &Path,
    policy: WaitPolicy,
    notice: &mut dyn FnMut(),
) -> anyhow::Result<()> {
    let start = Instant::now();
    let mut noticed = false;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(()),
            Err(std::fs::TryLockError::WouldBlock) => {
                if policy == WaitPolicy::NoWait {
                    anyhow::bail!(
                        "{} (data directory '{}')",
                        upgrade_busy_message(),
                        data_dir.display(),
                    );
                }
                if !noticed && start.elapsed() >= NOTICE_AFTER {
                    notice();
                    noticed = true;
                }
                if start.elapsed() >= WAIT_LIMIT {
                    anyhow::bail!(
                        "{} (waited 5 minutes on '{}')",
                        upgrade_busy_message(),
                        data_dir.display(),
                    );
                }
                std::thread::sleep(POLL_INTERVAL);
            }
            Err(std::fs::TryLockError::Error(error)) => {
                anyhow::bail!("could not lock '{}': {error:#}", data_dir.display());
            }
        }
    }
}
