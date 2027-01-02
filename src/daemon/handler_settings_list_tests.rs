//! `config get` and the `config set` answer show the two `[remote]` list
//! settings as TOML arrays of basic strings.

use super::*;
use crate::db::Database;
use tempfile::TempDir;

const LIST_KEYS: [&str; 2] = ["remote.transcribe_command", "remote.mcp_oauth"];

/// Each stored list, given as the TOML array text `config set` takes, with
/// the `effective` string it must show back.
const CASES: [(&str, &str); 6] = [
    ("[]", "[]"),
    (r#"["/home/u/bin/dictado"]"#, r#"["/home/u/bin/dictado"]"#),
    (r#"["read", "orchestrate"]"#, r#"["read", "orchestrate"]"#),
    (r#"["/opt/my tools/stt"]"#, r#"["/opt/my tools/stt"]"#),
    (r#"["a\"b"]"#, r#"['a"b']"#),
    (r#"["a\\b"]"#, r"['a\b']"),
];

fn test_db(dir: &TempDir) -> Database {
    Database::new(&dir.path().join("state.db")).unwrap()
}

#[test]
fn config_set_answer_shows_each_list_as_a_toml_array() {
    for key in LIST_KEYS {
        for (raw, expected) in CASES {
            let dir = TempDir::new().unwrap();
            let db = test_db(&dir);
            let result = apply_set(&db, dir.path(), key, Some(raw)).unwrap();
            assert_eq!(result["effective"], expected, "{key} set to {raw}");
        }
    }
}

#[test]
fn config_get_shows_each_list_as_a_toml_array() {
    for key in LIST_KEYS {
        for (raw, expected) in CASES {
            let dir = TempDir::new().unwrap();
            let db = test_db(&dir);
            apply_set(&db, dir.path(), key, Some(raw)).unwrap();
            let row = get_row(dir.path(), key).expect("a known key has a row");
            let json = serde_json::to_value(&row).unwrap();
            assert_eq!(json["effective"], expected, "{key} set to {raw}");
        }
    }
}

#[test]
fn config_get_of_an_unknown_key_has_no_row() {
    let dir = TempDir::new().unwrap();
    assert!(get_row(dir.path(), "remote.no_such_key").is_none());
}
