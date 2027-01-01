//! Host paths for shelf items, for the host owner's own devices only.
//!
//! A shelf file is stored as `<shelf>/<file id>` with no extension, but agent
//! CLIs recognise an image by its extension. So each item the owner's device
//! receives carries a `path`: a hard link (or, when linking fails, a copy) at
//! `<shelf>/paths/<file id>/<real name>`. The link folder is per file id, so
//! two files with the same name never collide. Links are removed with their
//! file, and maintenance sweeps any left behind.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::db::shelf::ShelfRow;

use super::protocol::ShelfItem;
use super::shelf::{create_shelf_dir, is_file_id, ShelfStore};

/// The shelf subdirectory holding one link folder per file id.
const PATHS_DIR: &str = "paths";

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
/// `None` unless the stored file exists, the shelf directory is absolute and
/// the link could be made.
pub(crate) fn ensure_link(dir: &Path, item: &ShelfItem) -> Option<PathBuf> {
    if !dir.is_absolute() || !is_file_id(&item.file_id) {
        return None;
    }
    let source = dir.join(&item.file_id);
    if !source.is_file() {
        return None;
    }
    let folder = link_folder(dir, &item.file_id);
    create_shelf_dir(&folder).ok()?;
    let dest = folder.join(safe_name(&item.name, &item.file_id));
    let _ = std::fs::remove_file(&dest);
    if std::fs::hard_link(&source, &dest).is_err() {
        std::fs::copy(&source, &dest).ok()?;
    }
    Some(dest)
}

/// One item as the wire carries it, without any path.
fn plain_value(item: &ShelfItem) -> Value {
    serde_json::to_value(item).unwrap_or(Value::Null)
}

/// One item as the owner's device receives it: the plain fields plus `path`
/// when a link could be made. A file missing on disk yields no `path` and no
/// failure.
pub(crate) fn with_path(shelf: &ShelfStore, item: &ShelfItem) -> Value {
    let mut value = plain_value(item);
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
