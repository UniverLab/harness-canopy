//! Platform-neutral MCP server normalization and completeness checks.
//!
//! When replicating an MCP server from one harness to others, the source
//! harness's own field names, required transport fields, and server extras
//! must be undone so they never leak into destination harnesses.

use serde_json::{Map, Value};
use std::collections::HashMap;

use crate::setup_module::adapt_checked::{adapt_config_checked, has_command_or_url, AdaptOutcome};
use crate::setup_module::models::Platform;

/// Core fields for a stdio (command-based) MCP server.
const STDIO_CORE_KEYS: &[&str] = &["command", "args", "env", "cwd"];

/// Core fields for a remote (URL-based) MCP server.
const REMOTE_CORE_KEYS: &[&str] = &["url", "headers"];

/// Transport bookkeeping keys that belong to individual harnesses, never to
/// the neutral server definition.
const BOOKKEEPING_KEYS: &[&str] = &["type", "transport"];

/// Essential fields that must survive adaptation without loss when non-empty.
const ESSENTIAL_FIELDS: &[&str] = &["url", "command", "args", "headers", "env"];

/// Build a reverse lookup from platform-specific field name back to Canopy's
/// canonical field name.
fn reverse_fields_mapping(fields_mapping: &HashMap<String, String>) -> HashMap<&str, &str> {
    fields_mapping
        .iter()
        .map(|(canonical, mapped)| (mapped.as_str(), canonical.as_str()))
        .collect()
}

/// Remove keys contributed by `source.server_extras[server_name]`.
fn strip_source_extras(map: &mut Map<String, Value>, source: &Platform, server_name: &str) {
    let Some(extras_obj) = source
        .server_extras
        .get(server_name)
        .and_then(Value::as_object)
    else {
        return;
    };
    for key in extras_obj.keys() {
        map.remove(key);
    }
}

/// Split a merged `command` array (`["npx", "-y", "pkg"]`) back into
/// `command` + `args`.
fn split_merged_command(map: &mut Map<String, Value>) {
    let Some(Value::Array(parts)) = map.get("command").cloned() else {
        return;
    };
    let Some(Value::String(cmd)) = parts.first() else {
        return;
    };
    map.insert("command".to_string(), Value::String(cmd.clone()));
    if parts.len() > 1 {
        map.insert("args".to_string(), Value::Array(parts[1..].to_vec()));
    }
}

/// Strip harness bookkeeping keys (`type`, `transport`) from a server config
/// before passing it to `adapt_config_checked` for multiple targets.
pub fn strip_bookkeeping_keys(config: &Value) -> Value {
    let Some(obj) = config.as_object() else {
        return config.clone();
    };
    let filtered: Map<String, Value> = obj
        .iter()
        .filter(|(k, _)| !BOOKKEEPING_KEYS.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    Value::Object(filtered)
}

/// Undo a source platform's dialect so the server can travel neutrally.
///
/// Undoes:
/// 1. `source.server_extras[server_name]` — removes harness-injected extras.
/// 2. `source.required_fields` and `type`/`transport` bookkeeping keys.
/// 3. `source.fields_mapping` — maps renamed keys back (e.g. `environment` → `env`).
/// 4. Merged `command` arrays — splits back into `command` + `args`.
pub fn normalize_from_platform(raw: &Value, source: &Platform, server_name: &str) -> Value {
    let Some(obj) = raw.as_object() else {
        return raw.clone();
    };

    let mut stripped = obj.clone();
    strip_source_extras(&mut stripped, source, server_name);

    let reverse = reverse_fields_mapping(&source.fields_mapping);
    let mut normalized = Map::new();

    for (key, value) in stripped {
        if source.required_fields.contains_key(&key)
            || source.required_field_defaults.contains_key(&key)
            || BOOKKEEPING_KEYS.contains(&key.as_str())
        {
            continue;
        }
        let canonical = reverse
            .get(key.as_str())
            .copied()
            .unwrap_or(key.as_str())
            .to_string();
        let is_mapped = reverse.contains_key(key.as_str());
        if is_mapped || !normalized.contains_key(&canonical) {
            normalized.insert(canonical, value);
        }
    }

    if source.command_format == "merged" {
        split_merged_command(&mut normalized);
    }

    Value::Object(normalized)
}

fn core_keys_for(map: &Map<String, Value>) -> &'static [&'static str] {
    if map.contains_key("url") {
        REMOTE_CORE_KEYS
    } else if map.contains_key("command") {
        STDIO_CORE_KEYS
    } else {
        &[]
    }
}

fn extra_allowed_by_all(key: &str, targets: &[&Platform]) -> bool {
    if targets.is_empty()
        || BOOKKEEPING_KEYS.contains(&key)
        || STDIO_CORE_KEYS.contains(&key)
        || REMOTE_CORE_KEYS.contains(&key)
    {
        return false;
    }
    targets.iter().all(|target| {
        !target.unsupported_keys.iter().any(|k| k == key)
            && !target.deprecated_keys.iter().any(|k| k == key)
            && !target.required_fields.contains_key(key)
            && !target.required_field_defaults.contains_key(key)
            && !target.fields_mapping.values().any(|v| v == key)
    })
}

/// Keep the core transport fields (`command, args, env, cwd` for stdio or
/// `url, headers` for remote) plus any extra key supported by every target.
pub fn filter_shared_extras(value: &Value, targets: &[&Platform]) -> Value {
    let Some(obj) = value.as_object() else {
        return value.clone();
    };

    let core = core_keys_for(obj);
    let mut filtered = Map::new();

    for (key, val) in obj {
        if core.contains(&key.as_str()) || extra_allowed_by_all(key, targets) {
            filtered.insert(key.clone(), val.clone());
        }
    }

    Value::Object(filtered)
}

/// Returns `true` when a JSON value carries actual data.
pub(crate) fn is_non_empty_value(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(m) => !m.is_empty(),
        Value::Bool(_) | Value::Number(_) => true,
    }
}

/// Returns `true` when `actual_raw` on `platform` completely represents the
/// `neutral` server without missing data, empty entries, or wrong required
/// transport fields.
pub fn is_complete_for_platform(
    neutral: &Value,
    actual_raw: &Value,
    platform: &Platform,
    server_name: &str,
) -> bool {
    let AdaptOutcome::Ok(expected_adapted) = adapt_config_checked(neutral, platform, server_name)
    else {
        return false;
    };

    let Some(actual_obj) = actual_raw.as_object() else {
        return false;
    };
    let Some(expected_obj) = expected_adapted.as_object() else {
        return false;
    };

    let actual_norm = normalize_from_platform(actual_raw, platform, server_name);
    let Some(actual_norm_obj) = actual_norm.as_object() else {
        return false;
    };
    if !has_command_or_url(actual_norm_obj) {
        return false;
    }

    let expected_norm = normalize_from_platform(&expected_adapted, platform, server_name);
    let Some(expected_norm_obj) = expected_norm.as_object() else {
        return false;
    };

    for field in ESSENTIAL_FIELDS {
        if let Some(expected_val) = expected_norm_obj.get(*field) {
            if is_non_empty_value(expected_val) && actual_norm_obj.get(*field) != Some(expected_val)
            {
                return false;
            }
        }
    }

    for field in platform
        .required_fields
        .keys()
        .chain(platform.required_field_defaults.keys())
    {
        if let Some(expected_val) = expected_obj.get(field) {
            if actual_obj.get(field) != Some(expected_val) {
                return false;
            }
        }
    }

    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_platform(name: &str) -> Platform {
        Platform {
            name: name.to_string(),
            config_path: format!(".{name}/config.json"),
            config_format: Some("json".to_string()),
            toml_array_format: false,
            command_format: "separate".to_string(),
            mcp_servers_key: vec!["mcpServers".to_string()],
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

    #[test]
    fn normalize_unmaps_antigravity_environment_to_env() {
        let mut src = base_platform("antigravity");
        src.fields_mapping
            .insert("env".to_string(), "environment".to_string());
        let raw = serde_json::json!({
            "command": "npx",
            "args": ["-y", "srv"],
            "environment": {"API_KEY": "secret"}
        });
        let neutral = normalize_from_platform(&raw, &src, "srv");
        assert_eq!(
            neutral.get("env"),
            Some(&serde_json::json!({"API_KEY": "secret"}))
        );
        assert!(neutral.get("environment").is_none());
    }

    #[test]
    fn normalize_strips_source_required_fields_and_extras_and_splits_merged_command() {
        let mut src = base_platform("opencode");
        src.command_format = "merged".to_string();
        src.required_fields.insert(
            "type".to_string(),
            vec!["local".to_string(), "remote".to_string()],
        );
        src.server_extras.insert(
            "srv".to_string(),
            serde_json::json!({"tools": ["*"], "enabled": true}),
        );
        let raw = serde_json::json!({
            "type": "local",
            "command": ["uvx", "mcp-srv", "--flag"],
            "tools": ["*"],
            "enabled": true
        });
        let neutral = normalize_from_platform(&raw, &src, "srv");
        assert_eq!(neutral["command"], serde_json::json!("uvx"));
        assert_eq!(neutral["args"], serde_json::json!(["mcp-srv", "--flag"]));
        assert!(neutral.get("type").is_none());
        assert!(neutral.get("tools").is_none());
        assert!(neutral.get("enabled").is_none());
    }

    #[test]
    fn normalize_strips_type_and_transport_even_when_undeclared() {
        let src = base_platform("pi");
        let raw = serde_json::json!({
            "type": "local",
            "transport": "stdio",
            "command": "node",
            "args": ["index.js"]
        });
        let neutral = normalize_from_platform(&raw, &src, "srv");
        assert_eq!(
            neutral,
            serde_json::json!({"command": "node", "args": ["index.js"]})
        );
    }

    #[test]
    fn filter_shared_extras_drops_keys_unsupported_by_any_target() {
        let a = base_platform("a");
        let mut b = base_platform("b");
        b.unsupported_keys.push("timeout".to_string());
        let stdio = serde_json::json!({
            "command": "node",
            "args": ["a.js"],
            "timeout": 30,
            "shared": true,
            "headers": {"Authorization": "drop-for-stdio"}
        });
        assert_eq!(
            filter_shared_extras(&stdio, &[&a, &b]),
            serde_json::json!({"command": "node", "args": ["a.js"], "shared": true})
        );

        let remote = serde_json::json!({
            "url": "https://example.com/mcp",
            "headers": {"Authorization": "Bearer ok"},
            "timeout": 30,
            "shared": true,
            "env": {"DROP": "me"}
        });
        assert_eq!(
            filter_shared_extras(&remote, &[&a, &b]),
            serde_json::json!({
                "url": "https://example.com/mcp",
                "headers": {"Authorization": "Bearer ok"},
                "shared": true
            })
        );
    }

    #[test]
    fn is_complete_rejects_empty_and_missing_headers_and_wrong_required_field() {
        let mut target = base_platform("target");
        target.required_fields.insert(
            "type".to_string(),
            vec!["stdio".to_string(), "http".to_string()],
        );
        let neutral = serde_json::json!({
            "url": "https://example.com/mcp",
            "headers": {"Authorization": "Bearer secret"}
        });
        assert!(!is_complete_for_platform(
            &neutral,
            &serde_json::json!({}),
            &target,
            "srv"
        ));
        assert!(!is_complete_for_platform(
            &neutral,
            &serde_json::json!({"type": "http", "url": "https://example.com/mcp"}),
            &target,
            "srv"
        ));
        assert!(!is_complete_for_platform(
            &neutral,
            &serde_json::json!({
                "type": "stdio",
                "url": "https://example.com/mcp",
                "headers": {"Authorization": "Bearer secret"}
            }),
            &target,
            "srv"
        ));
        assert!(is_complete_for_platform(
            &neutral,
            &serde_json::json!({
                "type": "http",
                "url": "https://example.com/mcp",
                "headers": {"Authorization": "Bearer secret"}
            }),
            &target,
            "srv"
        ));
    }
}
