//! SQLite sidecar companions moved alongside the database itself.
//!
//! The `-wal`/`-shm` files next to a SQLite database belong to it: every
//! rename, removal, or move-aside of a database file handles its companions
//! together, so a stale companion never survives beside the migrated
//! database as its journal.

use std::path::{Path, PathBuf};

/// SQLite sidecar companions moved alongside the database itself.
pub(crate) const SIDECAR_SUFFIXES: &[&str] = &["-wal", "-shm"];

/// Remove only the `-wal`/`-shm` companions of `path`, ignoring failures.
/// Used when the main file itself is missing: stale companions would
/// otherwise survive beside the migrated database as its journal.
pub(crate) fn remove_stale_sidecars(path: &Path) {
    for suffix in SIDECAR_SUFFIXES {
        let sidecar = PathBuf::from(format!("{path}{suffix}", path = path.display()));
        let _ = std::fs::remove_file(&sidecar);
    }
}

/// Remove `path` plus any `-wal`/`-shm` companions, ignoring failures.
/// Used to clear our own stale migration output before recreating it.
pub(crate) fn remove_with_sidecars(path: &Path) {
    let _ = std::fs::remove_file(path);
    for suffix in SIDECAR_SUFFIXES {
        let sidecar = PathBuf::from(format!("{path}{suffix}", path = path.display()));
        let _ = std::fs::remove_file(&sidecar);
    }
}

/// Move a moved-aside empty `canopy.db` back onto the canonical path after
/// a failed migration, restoring the exact pre-call layout. Best-effort.
pub(crate) fn restore_moved_aside(moved_aside: &Option<PathBuf>, new_path: &Path) {
    if let Some(aside) = moved_aside {
        let _ = rename_with_sidecars(aside, new_path);
    }
}

/// Remove a zero-byte `canopy.db` treated as garbage plus any `-wal`/`-shm`
/// companions, but only when no legacy database exists: with no legacy file
/// there is nothing to preserve, so a fresh creation starts clean. A stale
/// companion would otherwise survive next to the freshly created database
/// and be picked up as its journal. Best-effort.
pub(crate) fn remove_zero_byte_garbage(new_path: &Path) {
    if !std::fs::metadata(new_path).is_ok_and(|meta| meta.len() == 0) {
        return;
    }
    let _ = std::fs::remove_file(new_path);
    for suffix in SIDECAR_SUFFIXES {
        let sidecar = PathBuf::from(format!("{new}{suffix}", new = new_path.display()));
        let _ = std::fs::remove_file(sidecar);
    }
}

/// Rename `from` to `to` plus the `-wal`/`-shm` companions that exist, the
/// companions first. A failure part-way moves back whatever already moved,
/// restoring the exact pre-call layout.
pub(crate) fn rename_with_sidecars(from: &Path, to: &Path) -> anyhow::Result<()> {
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
    // The rename onto the live path never replaces an existing file: when
    // the target exists another database is already live there, so stop
    // before moving anything and let the caller restore and report.
    if let Some((source, dest)) = planned.iter().find(|(_, dest)| dest.exists()) {
        anyhow::bail!(
            "refusing to rename '{}' onto '{}': the target already exists",
            source.display(),
            dest.display(),
        );
    }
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
