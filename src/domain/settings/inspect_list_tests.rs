//! The two `[remote]` list settings render as a TOML array of basic strings
//! in `config get`, the `config set` answer and each `config list` row.

use super::inspect::{config_value, list_with_env};
use super::writer;
use crate::domain::canopy_config::CanopyConfig;
use crate::domain::settings::Source;
use tempfile::TempDir;
use toml_edit::{Array, Value};

const LIST_KEYS: [&str; 2] = ["remote.transcribe_command", "remote.mcp_oauth"];

/// Stored entries and the exact string each must render as.
const CASES: [(&[&str], &str); 6] = [
    (&[], "[]"),
    (&["/home/u/bin/dictado"], r#"["/home/u/bin/dictado"]"#),
    (&["read", "orchestrate"], r#"["read", "orchestrate"]"#),
    (&["/opt/my tools/stt"], r#"["/opt/my tools/stt"]"#),
    (&[r#"a"b"#], r#"['a"b']"#),
    (&[r"a\b"], r"['a\b']"),
];

fn owned(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

fn config_with_list(key: &str, items: &[&str]) -> CanopyConfig {
    let mut config = CanopyConfig::default();
    match key {
        "remote.transcribe_command" => config.remote.transcribe_command = owned(items),
        _ => config.remote.mcp_oauth = owned(items),
    }
    config
}

fn array_of(items: &[&str]) -> Value {
    let mut array = Array::new();
    for item in items {
        array.push(*item);
    }
    Value::Array(array)
}

#[test]
fn config_value_renders_each_list_as_a_toml_array() {
    for key in LIST_KEYS {
        for (items, expected) in CASES {
            let config = config_with_list(key, items);
            let rendered = config_value(&config, key).to_string();
            assert_eq!(rendered, expected, "{key}");
            assert_parses_back(&rendered, items);
        }
    }
}

/// The rendered text is a TOML array whose entries are the stored items.
fn assert_parses_back(rendered: &str, items: &[&str]) {
    let parsed: Value = rendered.parse().unwrap();
    let entries = parsed.as_array().unwrap();
    assert_eq!(entries.len(), items.len(), "{rendered}");
    for (entry, item) in entries.iter().zip(items) {
        assert_eq!(entry.as_str(), Some(*item), "{rendered}");
    }
}

#[test]
fn config_set_answer_shows_the_array_after_a_write() {
    for key in LIST_KEYS {
        for (items, expected) in CASES {
            let dir = TempDir::new().unwrap();
            writer::write_keys(dir.path(), &[(key, Some(array_of(items)))]).unwrap();
            let config = CanopyConfig::load(dir.path());
            assert_eq!(config_value(&config, key).to_string(), expected, "{key}");
        }
    }
}

#[test]
fn config_list_rows_show_the_array_for_hand_edited_and_set_lists() {
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        "[remote]\n\
         transcribe_command = [\"/opt/my tools/stt\"]\n\
         mcp_oauth = [\"read\", \"orchestrate\"]\n",
    )
    .unwrap();
    let rows = list_with_env(dir.path(), None, None, &|_| None);
    let row = |key: &str| {
        rows.iter()
            .find(|row| row.key == key)
            .unwrap_or_else(|| panic!("row {key} must exist"))
    };
    let transcribe = row("remote.transcribe_command");
    assert_eq!(transcribe.effective, r#"["/opt/my tools/stt"]"#);
    assert_eq!(transcribe.source, Source::File);
    assert_eq!(
        row("remote.mcp_oauth").effective,
        r#"["read", "orchestrate"]"#
    );
}

#[test]
fn config_list_rows_show_the_empty_array_when_unset() {
    let dir = TempDir::new().unwrap();
    let rows = list_with_env(dir.path(), None, None, &|_| None);
    for key in LIST_KEYS {
        let row = rows.iter().find(|row| row.key == key).unwrap();
        assert_eq!(row.effective, "[]", "{key}");
    }
}
