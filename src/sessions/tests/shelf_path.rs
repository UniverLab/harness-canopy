//! Owner-only host paths on shelf items (`sessions::shelf_path`): each path
//! ends in the file's real name and reads the stored bytes, two files with
//! one name never collide, hostile names reduce to a plain name, and a link
//! goes with its file.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;

use super::test_db;
use crate::sessions::shelf::review::ShelfReadError;
use crate::sessions::shelf::ShelfStore;
use crate::sessions::shelf_path::{
    ensure_link, ensure_link_with, list_values, safe_name, with_path,
};

/// Bytes that sniff as PNG, so the shelf accepts them.
fn png_bytes() -> Vec<u8> {
    let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    bytes.extend_from_slice(b"tail");
    bytes
}

/// Write a PNG named `name` under a fresh subdirectory of `root`, so two
/// sources can share a file name.
fn write_src(root: &Path, sub: &str, name: &str) -> PathBuf {
    let dir = root.join(sub);
    std::fs::create_dir_all(&dir).expect("source dir");
    let path = dir.join(name);
    std::fs::write(&path, png_bytes()).expect("write source");
    path
}

fn path_of(item: &Value) -> PathBuf {
    PathBuf::from(item["path"].as_str().expect("owner item carries a path"))
}

/// A shelf over a scratch database. The shelf holds the database, and the
/// returned temp dir guards its file for the test's lifetime.
fn store() -> (Arc<ShelfStore>, tempfile::TempDir) {
    let (db, db_dir) = test_db();
    (ShelfStore::for_test(&db), db_dir)
}

/// The listed item for one inserted file: the record the link logic sees.
fn listed_item(shelf: &ShelfStore, file_id: &str) -> crate::sessions::protocol::ShelfItem {
    shelf
        .list(None)
        .into_iter()
        .find(|item| item.file_id == file_id)
        .expect("inserted file is listed")
}

/// No stray temporary link names survive in one file's link folder.
fn assert_no_tmp_leftovers(shelf: &ShelfStore, file_id: &str) {
    let folder = shelf.shelf_dir().join("paths").join(file_id);
    if !folder.is_dir() {
        return;
    }
    for entry in std::fs::read_dir(&folder).expect("read link folder") {
        let name = entry.expect("dir entry").file_name();
        assert!(
            !name.to_string_lossy().starts_with(".tmp-"),
            "temporary link left behind: {name:?}"
        );
    }
}

#[cfg(unix)]
fn inode_of(path: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt as _;
    std::fs::symlink_metadata(path).expect("stat link").ino()
}

#[test]
fn owner_list_path_ends_in_the_real_name_and_reads_the_bytes() {
    let (shelf, _db_dir) = store();
    let src = tempfile::tempdir().expect("scratch");
    shelf
        .insert(&write_src(src.path(), "a", "photo.png"), None, None, "host")
        .expect("insert");

    let items = list_values(&shelf, None, true);
    assert_eq!(items.len(), 1);
    let path = path_of(&items[0]);
    assert!(path.is_absolute());
    assert_eq!(path.file_name().and_then(|n| n.to_str()), Some("photo.png"));
    assert_eq!(std::fs::read(&path).expect("readable"), png_bytes());
}

#[test]
fn owner_added_item_carries_a_path() {
    let (shelf, _db_dir) = store();
    let src = tempfile::tempdir().expect("scratch");
    let item = shelf
        .insert(&write_src(src.path(), "a", "photo.png"), None, None, "host")
        .expect("insert");

    let value = with_path(&shelf, &item);
    assert_eq!(value["file_id"], item.file_id);
    assert!(path_of(&value).ends_with("photo.png"));
}

#[test]
fn two_files_with_one_name_get_distinct_readable_paths() {
    let (shelf, _db_dir) = store();
    let src = tempfile::tempdir().expect("scratch");
    shelf
        .insert(&write_src(src.path(), "a", "photo.png"), None, None, "host")
        .expect("first");
    shelf
        .insert(&write_src(src.path(), "b", "photo.png"), None, None, "host")
        .expect("second");

    let paths: Vec<PathBuf> = list_values(&shelf, None, true)
        .iter()
        .map(path_of)
        .collect();
    assert_eq!(paths.len(), 2);
    assert_ne!(paths[0], paths[1]);
    for path in &paths {
        assert_eq!(path.file_name().and_then(|n| n.to_str()), Some("photo.png"));
        assert_eq!(std::fs::read(path).expect("readable"), png_bytes());
    }
}

#[test]
fn hostile_names_reduce_to_a_plain_name_or_the_file_id() {
    let id = "0123456789abcdef";
    assert_eq!(safe_name("../x", id), "x");
    assert_eq!(safe_name("a/b", id), "b");
    assert_eq!(safe_name("a\\b", id), "b");
    assert_eq!(safe_name(".bashrc", id), "bashrc");
    assert_eq!(safe_name("..", id), id);
    assert_eq!(safe_name("", id), id);
    assert_eq!(safe_name("\u{7}\u{1b}", id), id);
    assert_eq!(safe_name("a\u{7}b.png", id), "ab.png");
}

#[test]
fn a_file_missing_on_disk_lists_without_a_path() {
    let (shelf, _db_dir) = store();
    let src = tempfile::tempdir().expect("scratch");
    let item = shelf
        .insert(&write_src(src.path(), "a", "photo.png"), None, None, "host")
        .expect("insert");
    std::fs::remove_file(shelf.shelf_dir().join(&item.file_id)).expect("remove bytes");

    let items = list_values(&shelf, None, true);
    assert_eq!(items.len(), 1, "the row is still listed");
    assert_eq!(items[0]["file_id"], item.file_id);
    assert!(items[0].get("path").is_none());
}

#[test]
fn guest_items_never_carry_a_path() {
    let (shelf, _db_dir) = store();
    let src = tempfile::tempdir().expect("scratch");
    shelf
        .insert(&write_src(src.path(), "a", "photo.png"), None, None, "host")
        .expect("insert");

    let items = list_values(&shelf, None, false);
    assert_eq!(items.len(), 1);
    assert!(items[0].get("path").is_none());
}

#[test]
fn delete_removes_the_link_folder() {
    let (shelf, _db_dir) = store();
    let src = tempfile::tempdir().expect("scratch");
    let item = shelf
        .insert(&write_src(src.path(), "a", "photo.png"), None, None, "host")
        .expect("insert");
    let _ = list_values(&shelf, None, true);
    let folder = shelf.shelf_dir().join("paths").join(&item.file_id);
    assert!(folder.is_dir(), "the owner list made the link");

    assert!(shelf.delete(&item.file_id));
    assert!(!folder.exists(), "the link folder went with the file");
}

#[test]
fn concurrent_links_all_read_the_same_bytes() {
    use std::sync::Barrier;
    let (shelf, _db_dir) = store();
    let src = tempfile::tempdir().expect("scratch");
    let inserted = shelf
        .insert(&write_src(src.path(), "a", "photo.png"), None, None, "host")
        .expect("insert");
    let item = listed_item(&shelf, &inserted.file_id);

    let barrier = Arc::new(Barrier::new(16));
    let handles: Vec<_> = (0..16)
        .map(|_| {
            let shelf = Arc::clone(&shelf);
            let item = item.clone();
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                ensure_link(shelf.shelf_dir(), &item)
            })
        })
        .collect();
    let mut paths = Vec::new();
    for handle in handles {
        let path = handle.join().expect("thread joins").expect("link made");
        assert_eq!(std::fs::read(&path).expect("readable"), png_bytes());
        paths.push(path);
    }
    assert_eq!(
        std::fs::read(shelf.shelf_dir().join(&item.file_id)).expect("stored stays"),
        png_bytes(),
        "concurrent links must not truncate the stored file"
    );
    assert_no_tmp_leftovers(&shelf, &item.file_id);
}

#[test]
fn copy_fallback_writes_only_a_new_name() {
    let (shelf, _db_dir) = store();
    let src = tempfile::tempdir().expect("scratch");
    let inserted = shelf
        .insert(&write_src(src.path(), "a", "photo.png"), None, None, "host")
        .expect("insert");
    let item = listed_item(&shelf, &inserted.file_id);

    let failing = |_: &Path, _: &Path| -> std::io::Result<()> {
        Err(std::io::Error::other("hard links unavailable"))
    };
    let dest = ensure_link_with(shelf.shelf_dir(), &item, &failing).expect("copy fallback");
    assert_eq!(std::fs::read(&dest).expect("copy readable"), png_bytes());
    assert_eq!(
        std::fs::read(shelf.shelf_dir().join(&item.file_id)).expect("source intact"),
        png_bytes()
    );
    #[cfg(unix)]
    assert_ne!(
        inode_of(&dest),
        inode_of(&shelf.shelf_dir().join(&item.file_id)),
        "the fallback is a copy, not another name of the stored file"
    );
    assert_no_tmp_leftovers(&shelf, &item.file_id);
}

#[test]
fn existing_valid_link_is_reused() {
    let (shelf, _db_dir) = store();
    let src = tempfile::tempdir().expect("scratch");
    let inserted = shelf
        .insert(&write_src(src.path(), "a", "photo.png"), None, None, "host")
        .expect("insert");
    let item = listed_item(&shelf, &inserted.file_id);

    let first = ensure_link(shelf.shelf_dir(), &item).expect("first link");
    let second = ensure_link(shelf.shelf_dir(), &item).expect("second link");
    assert_eq!(first, second, "a valid link is returned as-is");
    #[cfg(unix)]
    assert_eq!(inode_of(&first), inode_of(&second));
    assert_eq!(std::fs::read(&second).expect("readable"), png_bytes());
}

#[test]
fn size_mismatch_lists_damaged_without_a_path_and_reads_fail() {
    let (shelf, _db_dir) = store();
    let src = tempfile::tempdir().expect("scratch");
    let inserted = shelf
        .insert(&write_src(src.path(), "a", "photo.png"), None, None, "host")
        .expect("insert");

    let stored = shelf.shelf_dir().join(&inserted.file_id);
    let mut bytes = std::fs::read(&stored).expect("read stored");
    bytes.extend_from_slice(b"extra");
    std::fs::write(&stored, &bytes).expect("damage the stored file");

    let item = listed_item(&shelf, &inserted.file_id);
    assert_eq!(item.damaged, Some(true), "the list marks the size gap");

    let owner = list_values(&shelf, None, true);
    assert_eq!(owner.len(), 1);
    assert_eq!(owner[0]["damaged"], serde_json::Value::Bool(true));
    assert!(
        owner[0].get("path").is_none(),
        "a damaged item carries no path"
    );
    let guest = list_values(&shelf, None, false);
    assert_eq!(guest.len(), 1);
    assert_eq!(guest[0]["damaged"], serde_json::Value::Bool(true));
    assert!(guest[0].get("path").is_none());

    assert!(
        ensure_link(shelf.shelf_dir(), &item).is_none(),
        "a damaged item gets no link"
    );
    match shelf.read_file_checked(&inserted.file_id) {
        Err(ShelfReadError::Damaged { expected, actual }) => {
            assert_eq!(expected, item.size);
            assert_eq!(actual, bytes.len() as u64);
        }
        other => panic!("expected Damaged, got {}", other.is_ok()),
    }
    assert!(shelf.read_file(&inserted.file_id).is_none());
    assert!(
        shelf.delete(&inserted.file_id),
        "a damaged file still deletes"
    );
}

#[test]
fn maintenance_removes_a_planted_link_and_keeps_a_live_one() {
    let (shelf, _db_dir) = store();
    let src = tempfile::tempdir().expect("scratch");
    let live = shelf
        .insert(&write_src(src.path(), "a", "photo.png"), None, None, "host")
        .expect("insert");
    let _ = list_values(&shelf, None, true);

    let planted = shelf.shelf_dir().join("paths").join("0000000000000000");
    std::fs::create_dir_all(&planted).expect("planted folder");
    std::fs::write(planted.join("ghost.png"), b"x").expect("planted file");

    shelf.maintenance();
    assert!(!planted.exists(), "a link no row claims is swept");
    assert!(shelf.shelf_dir().join("paths").join(&live.file_id).is_dir());
    let items = list_values(&shelf, None, true);
    assert!(path_of(&items[0]).is_file(), "the live link still reads");
}
