//! The Settings editor for the two `[remote]` list settings edits the same
//! TOML array text that `config get` and `config list` show.

use super::*;
use crate::db::Database;
use crate::domain::canopy_config::CanopyConfig;
use crate::domain::settings::inspect::config_value;
use std::sync::Arc;

fn test_app() -> App {
    let path = crate::test_support::temp_db_path();
    let db = Arc::new(Database::new(&path).unwrap());
    let data_dir = tempfile::tempdir().unwrap();
    App::new(db, data_dir.path(), &CanopyConfig::default()).unwrap()
}

/// A row whose `effective` is the string `config list` renders for `key`
/// when the config holds `items`.
fn list_row(key: &str, items: &[&str]) -> SettingRow {
    let mut config = CanopyConfig::default();
    let owned: Vec<String> = items.iter().map(|item| item.to_string()).collect();
    match key {
        "remote.transcribe_command" => config.remote.transcribe_command = owned,
        _ => config.remote.mcp_oauth = owned,
    }
    SettingRow {
        key: key.to_string(),
        group: "Remote".to_string(),
        description: format!("{key} description"),
        effective: config_value(&config, key).to_string(),
        default: "[]".to_string(),
        source: "file".to_string(),
        origin: String::new(),
        status: "ok".to_string(),
    }
}

/// Open the editor on `key` and return the text buffer it shows.
fn editor_text(row: SettingRow) -> (String, String) {
    let mut app = test_app();
    let key = row.key.clone();
    app.hub.settings.rows = vec![row];
    app.hub.settings.filter = key;
    app.hub.settings.row_idx = 0;
    app.open_setting_editor();
    match app.hub.settings.editor.take() {
        Some(SettingsEditor::Text { key, buffer }) => (key, buffer),
        _ => panic!("expected a text editor"),
    }
}

#[test]
fn list_editors_show_the_toml_array_text() {
    let cases: [(&[&str], &str); 6] = [
        (&[], "[]"),
        (&["/home/u/bin/dictado"], r#"["/home/u/bin/dictado"]"#),
        (&["read", "orchestrate"], r#"["read", "orchestrate"]"#),
        (&["/opt/my tools/stt"], r#"["/opt/my tools/stt"]"#),
        (&[r#"a"b"#], r#"['a"b']"#),
        (&[r"a\b"], r"['a\b']"),
    ];
    for key in ["remote.transcribe_command", "remote.mcp_oauth"] {
        for (items, expected) in cases {
            let (edited_key, buffer) = editor_text(list_row(key, items));
            assert_eq!(edited_key, key);
            assert_eq!(buffer, expected, "{key}");
        }
    }
}

/// A `config list` payload holding one `internal_model.help.model` row whose
/// origin is `origin`.
fn help_model_payload(origin: &str) -> String {
    serde_json::json!([{
        "key": "internal_model.help.model",
        "group": "Agents & harnesses",
        "description": "model of the help capability",
        "effective": "\"opus\"",
        "default": "\"\"",
        "source": "file",
        "origin": origin,
        "status": "ok",
    }])
    .to_string()
}

/// The Settings tab shows an internal-model row's source (`config list`'s
/// origin), and a reset sends `config reset` and then shows the origin the
/// daemon reports afterwards (`builtin` or `default`).
#[test]
fn internal_model_row_shows_its_source_and_returns_after_reset() {
    use crate::tui::ui::dialogs::hub_settings::source_text;
    let key = "internal_model.help.model";

    let rows = parse_settings_rows(&help_model_payload("exception")).unwrap();
    assert_eq!(source_text(&rows[0]).as_deref(), Some("source: exception"));

    let (tool, args) = plan_reset(key);
    assert_eq!(tool, "config");
    assert_eq!(args["action"], "reset");
    assert_eq!(args["key"], key);

    let rows = parse_settings_rows(&help_model_payload("builtin")).unwrap();
    assert_eq!(source_text(&rows[0]).as_deref(), Some("source: builtin"));
    let rows = parse_settings_rows(&help_model_payload("default")).unwrap();
    assert_eq!(source_text(&rows[0]).as_deref(), Some("source: default"));

    let plain = list_row("remote.mcp_oauth", &[]);
    assert_eq!(source_text(&plain), None);
}
