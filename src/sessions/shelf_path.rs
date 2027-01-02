//! Host paths for shelf items, for the host owner's own devices only.
//!
//! A shelf file is stored as `<shelf>/<file id>` with no extension, but agent
//! CLIs recognise an image by its extension. So each item the owner's device
//! receives carries a `path`: a hard link (or, when linking fails, a copy) at
//! `<shelf>/paths/<file id>/<real name>`. The link folder is per file id, so
//! two files with the same name never collide. Links are removed with their
//! file, and maintenance sweeps any left behind.
//!
//! The link is prepared under a unique temporary name and moved into place
//! atomically, so two devices listing at once never open the stored file for
//! writing: `ensure_link` never truncates the stored bytes.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

use crate::db::shelf::ShelfRow;

use super::protocol::ShelfItem;
use super::shelf::{create_shelf_dir, is_file_id, new_file_id, ShelfStore};

/// The shelf subdirectory holding one link folder per file id.
const PATHS_DIR: &str = "paths";

/// Sequence for unique temporary link names within this process.
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// The file name a link carries: the real name reduced to a plain name (no
/// directory part, no leading dot, no control characters). A name that
/// reduces to nothing falls back to the file id.
pub(crate) fn safe_name(name: &str, file_id: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let plain: String = base.chars().filter(|c| !c.is_control()).collect();
    let plain = plain.trim_start_matches(['.', ' ']);
    if plain.is_empty() {
        file_id.to_string()
    } else {
        plain.to_string()
    }
}

/// Whether the on-disk metadata's length equals the shelf record's size.
fn size_matches(meta: &std::fs::Metadata, expected: i64) -> bool {
    u64::try_from(expected).ok() == Some(meta.len())
}

/// Whether two metadata records name the same file (same device and inode).
#[cfg(unix)]
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    a.dev() == b.dev() && a.ino() == b.ino()
}

/// Elsewhere every name is a distinct file: never treat a link as already
/// pointing at the stored bytes.
#[cfg(not(unix))]
fn same_file(_a: &std::fs::Metadata, _b: &std::fs::Metadata) -> bool {
    false
}

/// A temporary link path that is removed when it goes out of scope, so a
/// failed or interrupted link never leaves a stray file behind.
struct TempGuard(PathBuf);

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Copy `src` onto a path that must not exist yet. `create_new` refuses an
/// existing name, so the copy never opens another name of the same file for
/// writing the way `std::fs::copy` over a live link would.
fn copy_to_new(src: &Path, tmp: &Path) -> io::Result<()> {
    let mut reader = File::open(src)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut writer = options.open(tmp)?;
    io::copy(&mut reader, &mut writer)?;
    writer.sync_all()?;
    Ok(())
}

/// The link folder of one file id (`<shelf>/paths/<file id>`).
fn link_folder(dir: &Path, file_id: &str) -> PathBuf {
    dir.join(PATHS_DIR).join(file_id)
}

/// Remove one file's link folder. Errors are ignored: a leftover is swept at
/// the next maintenance. Nothing is touched for a malformed id.
pub(crate) fn remove_link(dir: &Path, file_id: &str) {
    if is_file_id(file_id) {
        let _ = std::fs::remove_dir_all(link_folder(dir, file_id));
    }
}

/// Create (or refresh) the link for `item` and return its absolute path.
/// `None` unless the stored file exists with the recorded size, the shelf
/// directory is absolute and the link could be made. The link is prepared
/// under a unique temporary name and renamed into place, so concurrent
/// calls never truncate the stored file.
pub(crate) fn ensure_link_with(
    dir: &Path,
    item: &ShelfItem,
    link_fn: &dyn Fn(&Path, &Path) -> io::Result<()>,
) -> Option<PathBuf> {
    if !dir.is_absolute() || !is_file_id(&item.file_id) {
        return None;
    }
    if item.damaged == Some(true) {
        return None;
    }
    let source = dir.join(&item.file_id);
    let src_meta = std::fs::symlink_metadata(&source).ok()?;
    if !src_meta.is_file() || !size_matches(&src_meta, item.size) {
        return None;
    }
    let folder = link_folder(dir, &item.file_id);
    create_shelf_dir(&folder).ok()?;
    let dest = folder.join(safe_name(&item.name, &item.file_id));
    if let Ok(dest_meta) = std::fs::symlink_metadata(&dest) {
        if dest_meta.is_file() && same_file(&dest_meta, &src_meta) {
            return Some(dest);
        }
    }
    let tmp = folder.join(format!(
        ".tmp-{}-{}-{}",
        std::process::id(),
        TMP_SEQ.fetch_add(1, Ordering::Relaxed),
        new_file_id()
    ));
    let _guard = TempGuard(tmp.clone());
    if link_fn(&source, &tmp).is_err() {
        copy_to_new(&source, &tmp).ok()?;
    }
    std::fs::rename(&tmp, &dest).ok()?;
    Some(dest)
}

/// Create (or refresh) the link for `item` and return its absolute path.
/// `None` unless the stored file exists, the shelf directory is absolute and
/// the link could be made.
pub(crate) fn ensure_link(dir: &Path, item: &ShelfItem) -> Option<PathBuf> {
    ensure_link_with(dir, item, &|src, dst| std::fs::hard_link(src, dst))
}

/// One item as the wire carries it, without any path.
fn plain_value(item: &ShelfItem) -> Value {
    serde_json::to_value(item).unwrap_or(Value::Null)
}

/// One item as the owner's device receives it: the plain fields plus `path`
/// when a link could be made. A file missing on disk yields no `path` and no
/// failure. A damaged item never gets a `path`.
pub(crate) fn with_path(shelf: &ShelfStore, item: &ShelfItem) -> Value {
    let mut value = plain_value(item);
    if item.damaged == Some(true) {
        return value;
    }
    if let (Some(path), Some(object)) =
        (ensure_link(shelf.shelf_dir(), item), value.as_object_mut())
    {
        object.insert(
            "path".to_string(),
            Value::String(path.to_string_lossy().into_owned()),
        );
    }
    value
}

/// One shelf's items for a `shelf` frame: with `path` for the owner, plain
/// and review-stripped for everyone else (a guest listing carries none of
/// the owner's review state).
pub(crate) fn list_values(shelf: &ShelfStore, session_id: Option<&str>, owner: bool) -> Vec<Value> {
    shelf
        .list(session_id)
        .iter()
        .map(|item| {
            if owner {
                with_path(shelf, item)
            } else {
                plain_value(&item.clone().stripped_for_guest())
            }
        })
        .collect()
}

/// Remove every link folder that no surviving row claims.
pub(crate) fn sweep_links(dir: &Path, rows: &[ShelfRow]) {
    let Ok(entries) = std::fs::read_dir(dir.join(PATHS_DIR)) else {
        return;
    };
    let claimed: HashSet<&str> = rows.iter().map(|r| r.file_id.as_str()).collect();
    for entry in entries.flatten() {
        let name = entry.file_name();
        if claimed.contains(name.to_string_lossy().as_ref()) {
            continue;
        }
        let path = entry.path();
        let _ = if path.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
    }
}
