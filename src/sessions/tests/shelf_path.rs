//! Owner-only host paths on shelf items (`sessions::shelf_path`): each path
//! ends in the file's real name and reads the stored bytes, two files with
//! one name never collide, hostile names reduce to a plain name, and a link
//! goes with its file.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;

use super::test_db;
use crate::sessions::shelf::ShelfStore;
use crate::sessions::shelf_path::{list_values, safe_name, with_path};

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
