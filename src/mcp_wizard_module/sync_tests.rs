//! Temp-directory end-to-end tests for neutral MCP sync, checked adaptation,
//! skip reporting, completeness table rendering, and JSONC comment preservation.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use crate::setup_module::mcp_migrate::{migrate_canopy_entries, MigrationOutcome};
use crate::setup_module::models::{Platform, RequiredFieldDefaults};
use crate::setup_module::{remove_json_key_pub, strip_jsonc_comments, upsert_json_key_pub};

use super::platform_config::{add_server_to_platforms, collect_all_platform_configs};
use super::render::render_mcp_table_checked;
use super::sync::{apply_sync_to_platforms, build_unified_servers_normalized, format_sync_report};
use super::PlatformConfigs;

fn fixture_platform(name: &str, config_path: &str, root_key: &str) -> Platform {
    Platform {
        name: name.to_string(),
        config_path: config_path.to_string(),
        config_format: Some("json".to_string()),
        toml_array_format: false,
        command_format: "separate".to_string(),
        mcp_servers_key: vec![root_key.to_string()],
        deprecated_keys: Vec::new(),
        unsupported_keys: Vec::new(),
        fields_mapping: HashMap::new(),
        required_fields: HashMap::new(),
        required_field_defaults: HashMap::new(),
        server_extras: HashMap::new(),
        skills_dir: None,
        instruction_file: None,
        instruction_precedence: Vec::new(),
        user_instruction_file: None,
        cli: None,
        provider: None,
        tool_name: None,
        project_paths: Vec::new(),
        docs_url: None,
        free_tier: None,
        free_tier_checked_at: None,
        free_tier_source: None,
        install_paths: Vec::new(),
        install_commands: Vec::new(),
        login_command: None,
        login_check_command: None,
        login_checked_at: None,
    }
}

fn write_file(home: &Path, rel: &str, body: &str) {
    let path = home.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, body).unwrap();
}

fn read_jsonc(home: &Path, rel: &str) -> serde_json::Value {
    let text = std::fs::read_to_string(home.join(rel)).unwrap();
    serde_json::from_str(&strip_jsonc_comments(&text)).unwrap()
}

fn build_fixture_registry() -> Vec<Platform> {
    let mut antigravity = fixture_platform("antigravity", ".ag/config.json", "mcpServers");
    antigravity
        .fields_mapping
        .insert("env".to_string(), "environment".to_string());
    antigravity
        .server_extras
        .insert("stdio-srv".to_string(), serde_json::json!({"agOnly": true}));

    let mut claude = fixture_platform("claude", ".claude.json", "mcpServers");
    claude.required_fields.insert(
        "type".to_string(),
        vec!["stdio".to_string(), "http".to_string()],
    );
    claude.server_extras.insert(
        "remote-srv".to_string(),
        serde_json::json!({"claudeOnly": "yes"}),
    );

    let mut kiro = fixture_platform("kiro", ".kiro/mcp.json", "mcpServers");
    kiro.unsupported_keys.push("headers".to_string());

    let mut muse = fixture_platform("muse", ".muse/config.json", "mcpServers");
    muse.required_fields
        .insert("transport".to_string(), vec!["stdio".to_string()]);

    let mut opencode = fixture_platform("opencode", ".config/opencode/opencode.jsonc", "mcp");
    opencode.command_format = "merged".to_string();
    opencode.required_fields.insert(
        "type".to_string(),
        vec!["stdio".to_string(), "http".to_string()],
    );
    opencode.required_field_defaults.insert(
        "type".to_string(),
        RequiredFieldDefaults {
            stdio: Some("local".to_string()),
            remote: Some("remote".to_string()),
        },
    );

    let pi = fixture_platform("pi", ".pi/mcp.json", "mcpServers");

    vec![antigravity, claude, kiro, muse, opencode, pi]
}

#[test]
fn sync_normalizes_sources_skips_lossy_targets_and_reports_honestly() {
    let dir = tempfile::tempdir().unwrap();
    let platforms = build_fixture_registry();
    let detected: Vec<&Platform> = platforms.iter().collect();

    // antigravity is alphabetically first and uses `environment` instead of `env`.
    write_file(
        dir.path(),
        ".ag/config.json",
        r#"{
  "mcpServers": {
    "stdio-srv": {
      "command": "npx",
      "args": ["-y", "stdio-pkg"],
      "environment": { "API_TOKEN": "env-secret-123" },
      "agOnly": true
    }
  }
}"#,
    );
    write_file(
        dir.path(),
        ".claude.json",
        r#"{
  "mcpServers": {
    "remote-srv": {
      "type": "http",
      "url": "https://example.com/mcp",
      "headers": { "Authorization": "Bearer hdr-secret-999" },
      "claudeOnly": "yes"
    }
  }
}"#,
    );
    write_file(
        dir.path(),
        ".config/opencode/opencode.jsonc",
        "{\n  // user note\n  \"mcp\": {}\n}\n",
    );

    let all_configs = collect_all_platform_configs(dir.path(), &detected);
    let unified = build_unified_servers_normalized(&detected, &all_configs);

    // Neutral servers have source dialects undone and source extras removed.
    let (stdio_neutral, _) = unified.get("stdio-srv").unwrap();
    assert_eq!(
        stdio_neutral["env"],
        serde_json::json!({"API_TOKEN": "env-secret-123"})
    );
    assert!(stdio_neutral.get("environment").is_none());
    assert!(stdio_neutral.get("agOnly").is_none());

    let (remote_neutral, _) = unified.get("remote-srv").unwrap();
    assert!(remote_neutral.get("type").is_none());
    assert!(remote_neutral.get("claudeOnly").is_none());

    let report = apply_sync_to_platforms(dir.path(), &detected, &all_configs, &unified);
    assert_eq!(report.errors.len(), 0);
    // kiro skips remote-srv (headers unsupported), muse skips remote-srv (stdio-only).
    assert_eq!(report.skipped.len(), 2);
    assert_eq!(report.applied, 8);

    let summary = format_sync_report(&report);
    assert!(summary.contains("8 synced, 2 skipped, 0 failed"));
    assert!(summary.contains("kiro/remote-srv"));
    assert!(summary.contains("headers"));
    assert!(summary.contains("muse/remote-srv"));
    assert!(summary.contains("transport"));
    assert!(!summary.contains("hdr-secret-999"));
    assert!(!summary.contains("env-secret-123"));

    // Claude received `env` (not `environment`) and no `agOnly`.
    let claude_json = read_jsonc(dir.path(), ".claude.json");
    assert_eq!(
        claude_json["mcpServers"]["stdio-srv"]["env"]["API_TOKEN"],
        "env-secret-123"
    );
    assert!(claude_json["mcpServers"]["stdio-srv"]
        .get("environment")
        .is_none());
    assert!(claude_json["mcpServers"]["stdio-srv"]
        .get("agOnly")
        .is_none());
    assert_eq!(claude_json["mcpServers"]["stdio-srv"]["type"], "stdio");

    // opencode kept its comment and received `required_field_defaults` values.
    let oc_text =
        std::fs::read_to_string(dir.path().join(".config/opencode/opencode.jsonc")).unwrap();
    assert!(oc_text.contains("// user note"));
    let oc_json = read_jsonc(dir.path(), ".config/opencode/opencode.jsonc");
    assert_eq!(oc_json["mcp"]["stdio-srv"]["type"], "local");
    assert_eq!(oc_json["mcp"]["remote-srv"]["type"], "remote");

    // kiro and muse did not receive remote-srv.
    assert!(read_jsonc(dir.path(), ".kiro/mcp.json")["mcpServers"]
        .get("remote-srv")
        .is_none());
    assert!(read_jsonc(dir.path(), ".muse/config.json")["mcpServers"]
        .get("remote-srv")
        .is_none());

    // Final table shows ✓ for complete entries and ✗ for skipped kiro/muse remote-srv.
    let post = collect_all_platform_configs(dir.path(), &detected);
    let table = render_mcp_table_checked(&detected, &post, &unified, 120);
    assert!(table.contains("✗"));
    assert!(table.contains("✓"));
    assert!(!table.contains("hdr-secret-999"));
    assert!(!table.contains("env-secret-123"));
}

#[test]
fn pi_stdio_local_type_does_not_leak_to_other_harness() {
    let dir = tempfile::tempdir().unwrap();
    let mut pi = fixture_platform("pi", ".pi/mcp.json", "mcpServers");
    pi.required_fields.insert(
        "type".to_string(),
        vec!["local".to_string(), "remote".to_string()],
    );
    let target = fixture_platform("plain", ".plain/mcp.json", "mcpServers");
    let platforms = [pi, target];
    let detected: Vec<&Platform> = platforms.iter().collect();

    write_file(
        dir.path(),
        ".pi/mcp.json",
        r#"{"mcpServers":{"srv":{"type":"local","command":"node","args":["index.js"]}}}"#,
    );

    let all_configs = collect_all_platform_configs(dir.path(), &detected);
    let unified = build_unified_servers_normalized(&detected, &all_configs);
    let report = apply_sync_to_platforms(dir.path(), &detected, &all_configs, &unified);

    assert_eq!(report.applied, 1);
    assert!(report.skipped.is_empty());
    let plain = read_jsonc(dir.path(), ".plain/mcp.json");
    assert_eq!(plain["mcpServers"]["srv"]["command"], "node");
    assert_eq!(
        plain["mcpServers"]["srv"]["args"],
        serde_json::json!(["index.js"])
    );
    assert!(plain["mcpServers"]["srv"].get("type").is_none());
}

#[test]
fn empty_entry_is_never_written_and_is_reported_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let utim = fixture_platform("utim", ".utim/mcp.json", "mcpServers");
    let target = fixture_platform("target", ".target/mcp.json", "mcpServers");
    let platforms = [utim, target];
    let detected: Vec<&Platform> = platforms.iter().collect();

    write_file(
        dir.path(),
        ".utim/mcp.json",
        r#"{"mcpServers":{"ghost":{}}}"#,
    );

    let all_configs = collect_all_platform_configs(dir.path(), &detected);
    let unified = build_unified_servers_normalized(&detected, &all_configs);
    let report = apply_sync_to_platforms(dir.path(), &detected, &all_configs, &unified);

    assert_eq!(report.applied, 0);
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(report.skipped[0].2.field, "command/url");
    assert!(!dir.path().join(".target/mcp.json").exists());
}

#[test]
fn table_marks_incomplete_existing_entry_with_cross() {
    let target = fixture_platform("target", ".target/mcp.json", "mcpServers");
    let detected = [&target];

    let mut all_configs: PlatformConfigs = BTreeMap::new();
    let mut target_servers = BTreeMap::new();
    target_servers.insert(
        "remote".to_string(),
        serde_json::json!({"url": "https://example.com/mcp"}),
    );
    all_configs.insert("target".to_string(), target_servers);

    let mut unified = BTreeMap::new();
    unified.insert(
        "remote".to_string(),
        (
            serde_json::json!({
                "url": "https://example.com/mcp",
                "headers": {"Authorization": "Bearer secret"}
            }),
            "claude",
        ),
    );

    let table = render_mcp_table_checked(&detected, &all_configs, &unified, 120);
    assert!(table.contains("✗"));
    assert!(!table.contains("✓"));
}

#[test]
fn jsonc_file_keeps_comments_order_and_untouched_keys_and_refuses_unparsable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("opencode.jsonc");
    let initial = r#"{
  // top comment
  "theme": "ocean", /* keep block */
  "mcp": {
    "first": { "command": "first" } // keep first
  }
}
"#;
    std::fs::write(&path, initial).unwrap();

    upsert_json_key_pub(
        &path,
        &["mcp", "second"],
        &serde_json::json!({"command": "second"}),
    )
    .unwrap();
    upsert_json_key_pub(
        &path,
        &["mcp", "first"],
        &serde_json::json!({"command": "first-updated"}),
    )
    .unwrap();
    assert!(remove_json_key_pub(&path, "mcp", "second").unwrap());

    let final_text = std::fs::read_to_string(&path).unwrap();
    assert!(final_text.contains("// top comment"));
    assert!(final_text.contains("/* keep block */"));
    assert!(final_text.contains("// keep first"));
    assert!(final_text.contains("first-updated"));
    assert!(!final_text.contains("\"second\""));
    assert!(final_text.find("\"theme\"").unwrap() < final_text.find("\"mcp\"").unwrap());

    let broken_path = dir.path().join("broken.jsonc");
    let broken_body = "{\n  // broken\n  \"mcp\": { \"a\": }\n}\n";
    std::fs::write(&broken_path, broken_body).unwrap();
    let err = upsert_json_key_pub(&broken_path, &["mcp", "b"], &serde_json::json!(1));
    assert!(err.is_err());
    assert_eq!(std::fs::read_to_string(&broken_path).unwrap(), broken_body);
}

#[test]
fn add_skips_unsupported_headers_and_strips_bookkeeping_keys() {
    let dir = tempfile::tempdir().unwrap();
    let mut kiro = fixture_platform("kiro", ".kiro/mcp.json", "mcpServers");
    kiro.unsupported_keys.push("headers".to_string());
    let plain = fixture_platform("plain", ".plain/mcp.json", "mcpServers");
    let detected = [&kiro, &plain];

    let remote = serde_json::json!({
        "type": "http",
        "url": "https://example.com/mcp",
        "headers": {"X-Key": "add-secret-777"}
    });
    let outcome = add_server_to_platforms(dir.path(), &detected, "api", &remote);
    assert_eq!(outcome.ok, 1);
    assert_eq!(outcome.skipped.len(), 1);
    assert_eq!(outcome.skipped[0].0, "kiro");
    assert_eq!(outcome.skipped[0].1.field, "headers");
    assert!(!outcome.skipped[0].1.to_string().contains("add-secret-777"));

    let plain_json = read_jsonc(dir.path(), ".plain/mcp.json");
    assert!(plain_json["mcpServers"]["api"].get("type").is_none());
    assert_eq!(
        plain_json["mcpServers"]["api"]["headers"]["X-Key"],
        "add-secret-777"
    );
}

#[test]
fn migrate_returns_skipped_without_backup_when_required_field_cannot_adapt() {
    let dir = tempfile::tempdir().unwrap();
    let mut plat = fixture_platform("url-only", ".url-only/mcp.json", "mcpServers");
    plat.required_fields
        .insert("type".to_string(), vec!["http".to_string()]);
    write_file(
        dir.path(),
        ".url-only/mcp.json",
        r#"{"mcpServers":{"canopy":{"url":"http://localhost:7755/mcp"}}}"#,
    );

    let outcomes = migrate_canopy_entries(dir.path(), &[&plat]);
    assert_eq!(outcomes, vec![MigrationOutcome::Skipped]);
    assert!(!dir.path().join(".url-only/mcp.json.canopy-bak").exists());
}
