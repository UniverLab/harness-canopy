//! Checked MCP server configuration adapter.
//!
//! Unlike the legacy `adapt_config` (kept for existing tests),
//! [`adapt_config_checked`] refuses to drop essential fields or fabricate an
//! invalid required transport value. When a harness cannot faithfully carry a
//! server, it returns [`AdaptOutcome::Skip`] naming the field and reason,
//! never including secret values.

use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::fmt;

use crate::setup_module::models::Platform;
use crate::setup_module::neutral_server::is_non_empty_value;
use crate::setup_module::platform_adapter::{
    apply_command_format, enforce_canopy_bridge_transport, infer_server_kind, merge_server_extras,
    pick_allowed_value, rename_mapped_fields, strip_unsupported_keys, ServerKind,
    COMMAND_TYPE_VALUES, URL_TYPE_VALUES,
};

/// Essential canonical fields whose loss makes a server incomplete.
const ESSENTIAL_FIELDS: &[&str] = &["url", "command", "args", "headers", "env"];

/// Reason why a server could not be written to a target platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkipReason {
    pub field: String,
    pub reason: String,
}

impl fmt::Display for SkipReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.field, self.reason)
    }
}

/// Outcome of adapting a server config for a target platform.
#[derive(Debug, Clone, PartialEq)]
pub enum AdaptOutcome {
    Ok(Value),
    Skip(SkipReason),
}

/// Returns `true` when `obj` has a non-empty `command` (string or array
/// starting with a non-empty string) or a non-empty `url` string.
pub(crate) fn has_command_or_url(obj: &Map<String, Value>) -> bool {
    let has_url = obj
        .get("url")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());
    let has_command = match obj.get("command") {
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(parts)) => parts
            .first()
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty()),
        _ => false,
    };
    has_url || has_command
}

fn default_for_kind<'a>(platform: &'a Platform, field: &str, kind: ServerKind) -> Option<&'a str> {
    let defaults = platform.required_field_defaults.get(field)?;
    match kind {
        ServerKind::Command => defaults.stdio.as_deref(),
        ServerKind::Url => defaults.remote.as_deref(),
        ServerKind::Unknown => None,
    }
}

fn apply_required_fields_checked(
    adapted: &mut Map<String, Value>,
    platform: &Platform,
) -> Option<SkipReason> {
    let kind = infer_server_kind(adapted);
    let fields: BTreeSet<&str> = platform
        .required_fields
        .keys()
        .chain(platform.required_field_defaults.keys())
        .map(String::as_str)
        .collect();

    for field in fields {
        if platform.required_field_defaults.contains_key(field) {
            if let Some(default_value) = default_for_kind(platform, field, kind) {
                adapted.insert(field.to_string(), Value::String(default_value.to_string()));
                continue;
            }
            if matches!(kind, ServerKind::Url | ServerKind::Command) {
                return Some(SkipReason {
                    field: field.to_string(),
                    reason: format!(
                        "no {} value configured for required field '{field}'",
                        match kind {
                            ServerKind::Url => "remote/url",
                            ServerKind::Command => "stdio/command",
                            ServerKind::Unknown => unreachable!(),
                        }
                    ),
                });
            }
            continue;
        }
        let Some(allowed) = platform.required_fields.get(field) else {
            continue;
        };
        let semantic = match kind {
            ServerKind::Url => pick_allowed_value(allowed, URL_TYPE_VALUES),
            ServerKind::Command => pick_allowed_value(allowed, COMMAND_TYPE_VALUES),
            ServerKind::Unknown => None,
        };
        if let Some(value) = semantic {
            adapted.insert(field.to_string(), Value::String(value.to_string()));
            continue;
        }
        match kind {
            ServerKind::Url => {
                return Some(SkipReason {
                    field: field.to_string(),
                    reason: format!("no remote/url value allowed for required field '{field}'"),
                });
            }
            ServerKind::Command => {
                return Some(SkipReason {
                    field: field.to_string(),
                    reason: format!("no stdio/command value allowed for required field '{field}'"),
                });
            }
            ServerKind::Unknown => {}
        }
    }

    None
}

fn key_disallowed_reason(platform: &Platform, key: &str) -> Option<&'static str> {
    if platform.unsupported_keys.iter().any(|k| k == key) {
        return Some("unsupported");
    }
    if platform.deprecated_keys.iter().any(|k| k == key) {
        return Some("deprecated");
    }
    None
}

fn is_merged_args_preserved(
    original: &Map<String, Value>,
    adapted: &Map<String, Value>,
    platform: &Platform,
) -> bool {
    if platform.command_format != "merged" {
        return false;
    }
    let command_key = platform
        .fields_mapping
        .get("command")
        .map(String::as_str)
        .unwrap_or("command");
    let has_original_cmd = original.get("command").and_then(Value::as_str).is_some();
    has_original_cmd
        && adapted
            .get(command_key)
            .and_then(Value::as_array)
            .is_some_and(|arr| arr.len() > 1)
}

fn find_dropped_essential_field(
    original: &Map<String, Value>,
    adapted: &Map<String, Value>,
    platform: &Platform,
    server_name: &str,
) -> Option<SkipReason> {
    for &canon in ESSENTIAL_FIELDS {
        if server_name == "canopy" && matches!(canon, "url" | "headers") {
            continue;
        }
        let Some(orig_val) = original.get(canon) else {
            continue;
        };
        if !is_non_empty_value(orig_val) {
            continue;
        }
        if canon == "args" && is_merged_args_preserved(original, adapted, platform) {
            continue;
        }
        let target_key = platform
            .fields_mapping
            .get(canon)
            .map(String::as_str)
            .unwrap_or(canon);
        if let Some(why) = key_disallowed_reason(platform, target_key) {
            let reason = if target_key == canon {
                format!("field '{canon}' is {why} on this platform")
            } else {
                format!("field '{canon}' (mapped to '{target_key}') is {why} on this platform")
            };
            return Some(SkipReason {
                field: canon.to_string(),
                reason,
            });
        }
    }
    None
}

/// Adapt a server config to `platform`, skipping with a value-free reason if
/// any essential field would be lost, no valid required-field value exists for
/// the server's transport kind, or the adapted entry lacks both `command` and
/// `url`.
pub fn adapt_config_checked(
    config: &Value,
    platform: &Platform,
    server_name: &str,
) -> AdaptOutcome {
    let Some(obj) = config.as_object() else {
        return AdaptOutcome::Skip(SkipReason {
            field: "config".to_string(),
            reason: "server entry is not a JSON object".to_string(),
        });
    };

    let mut adapted = apply_command_format(obj, &platform.command_format);
    adapted = rename_mapped_fields(adapted, &platform.fields_mapping);
    enforce_canopy_bridge_transport(&mut adapted, platform, server_name);

    if let Some(skip) = apply_required_fields_checked(&mut adapted, platform) {
        return AdaptOutcome::Skip(skip);
    }

    merge_server_extras(&mut adapted, platform, server_name);

    if let Some(skip) = find_dropped_essential_field(obj, &adapted, platform, server_name) {
        return AdaptOutcome::Skip(skip);
    }

    strip_unsupported_keys(&mut adapted, &platform.unsupported_keys);
    strip_unsupported_keys(&mut adapted, &platform.deprecated_keys);

    if !has_command_or_url(&adapted) {
        return AdaptOutcome::Skip(SkipReason {
            field: "command/url".to_string(),
            reason: "adapted entry has neither command nor url".to_string(),
        });
    }

    AdaptOutcome::Ok(Value::Object(adapted))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup_module::models::RequiredFieldDefaults;
    use std::collections::HashMap;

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
    fn skips_when_non_empty_headers_unsupported_without_leaking_value() {
        let mut plat = base_platform("kiro");
        plat.unsupported_keys.push("headers".to_string());
        let cfg = serde_json::json!({
            "url": "https://example.com/mcp",
            "headers": {"Authorization": "Bearer super-secret-token-xyz"}
        });
        let AdaptOutcome::Skip(reason) = adapt_config_checked(&cfg, &plat, "remote") else {
            panic!("expected skip");
        };
        assert_eq!(reason.field, "headers");
        assert!(!reason.reason.contains("super-secret-token-xyz"));
        assert!(!reason.to_string().contains("super-secret-token-xyz"));
    }

    #[test]
    fn skips_when_non_empty_env_deprecated_without_leaking_value() {
        let mut plat = base_platform("legacy");
        plat.deprecated_keys.push("env".to_string());
        let cfg = serde_json::json!({
            "command": "node",
            "args": ["srv.js"],
            "env": {"SECRET_KEY": "my-private-val-999"}
        });
        let AdaptOutcome::Skip(reason) = adapt_config_checked(&cfg, &plat, "local") else {
            panic!("expected skip");
        };
        assert_eq!(reason.field, "env");
        assert!(!reason.to_string().contains("my-private-val-999"));
    }

    #[test]
    fn does_not_skip_when_env_is_empty_or_unsupported_is_original_mapped_name() {
        let mut plat = base_platform("antigravity");
        plat.fields_mapping
            .insert("env".to_string(), "environment".to_string());
        plat.unsupported_keys.push("env".to_string());
        let cfg = serde_json::json!({
            "command": "npx",
            "args": ["-y", "srv"],
            "env": {"TOKEN": "abc"}
        });
        let AdaptOutcome::Ok(out) = adapt_config_checked(&cfg, &plat, "srv") else {
            panic!("expected ok when mapped key survives");
        };
        assert_eq!(out["environment"], serde_json::json!({"TOKEN": "abc"}));
    }

    #[test]
    fn skips_when_mapped_target_key_is_unsupported() {
        let mut plat = base_platform("mapped-drop");
        plat.fields_mapping
            .insert("env".to_string(), "environment".to_string());
        plat.unsupported_keys.push("environment".to_string());
        let cfg = serde_json::json!({
            "command": "npx",
            "env": {"TOKEN": "secret-val"}
        });
        let AdaptOutcome::Skip(reason) = adapt_config_checked(&cfg, &plat, "srv") else {
            panic!("expected skip");
        };
        assert_eq!(reason.field, "env");
        assert!(!reason.to_string().contains("secret-val"));
    }

    #[test]
    fn skips_remote_server_on_stdio_only_platform() {
        let mut plat = base_platform("muse");
        plat.required_fields
            .insert("transport".to_string(), vec!["stdio".to_string()]);
        let cfg = serde_json::json!({"url": "https://example.com/mcp"});
        let AdaptOutcome::Skip(reason) = adapt_config_checked(&cfg, &plat, "remote") else {
            panic!("expected skip");
        };
        assert_eq!(reason.field, "transport");
    }

    #[test]
    fn skips_stdio_server_on_url_only_platform() {
        let mut plat = base_platform("remote-only");
        plat.required_fields
            .insert("type".to_string(), vec!["http".to_string()]);
        let cfg = serde_json::json!({"command": "node", "args": ["a.js"]});
        let AdaptOutcome::Skip(reason) = adapt_config_checked(&cfg, &plat, "local") else {
            panic!("expected skip");
        };
        assert_eq!(reason.field, "type");
    }

    #[test]
    fn required_field_defaults_wins_over_allowed_values_matching() {
        let mut plat = base_platform("opencode");
        plat.required_fields.insert(
            "type".to_string(),
            vec!["stdio".to_string(), "http".to_string()],
        );
        plat.required_field_defaults.insert(
            "type".to_string(),
            RequiredFieldDefaults {
                stdio: Some("local".to_string()),
                remote: Some("remote".to_string()),
            },
        );
        let stdio = adapt_config_checked(&serde_json::json!({"command": "node"}), &plat, "s");
        let remote = adapt_config_checked(
            &serde_json::json!({"url": "https://example.com"}),
            &plat,
            "r",
        );
        let AdaptOutcome::Ok(stdio_val) = stdio else {
            panic!("expected ok");
        };
        let AdaptOutcome::Ok(remote_val) = remote else {
            panic!("expected ok");
        };
        assert_eq!(stdio_val["type"], serde_json::json!("local"));
        assert_eq!(remote_val["type"], serde_json::json!("remote"));
    }

    #[test]
    fn configured_defaults_do_not_fall_back_when_transport_default_is_missing() {
        let mut plat = base_platform("partial-defaults");
        plat.required_fields
            .insert("type".to_string(), vec!["http".to_string()]);
        plat.required_field_defaults.insert(
            "type".to_string(),
            RequiredFieldDefaults {
                stdio: Some("local".to_string()),
                remote: None,
            },
        );

        let outcome = adapt_config_checked(
            &serde_json::json!({"url": "https://example.com/mcp"}),
            &plat,
            "remote",
        );
        let AdaptOutcome::Skip(reason) = outcome else {
            panic!("expected a missing configured remote default to skip");
        };
        assert_eq!(reason.field, "type");
        assert!(reason.reason.contains("no remote/url value configured"));
    }

    #[test]
    fn skips_empty_entry_without_command_or_url() {
        let plat = base_platform("utim");
        let AdaptOutcome::Skip(reason) =
            adapt_config_checked(&serde_json::json!({}), &plat, "empty")
        else {
            panic!("expected skip");
        };
        assert_eq!(reason.field, "command/url");
    }

    #[test]
    fn skips_merged_platform_when_command_unsupported_but_allows_merged_args() {
        let mut plat = base_platform("merged");
        plat.command_format = "merged".to_string();
        plat.unsupported_keys.push("args".to_string());
        let cfg = serde_json::json!({"command": "uvx", "args": ["pkg"]});
        let AdaptOutcome::Ok(val) = adapt_config_checked(&cfg, &plat, "s") else {
            panic!("expected ok when args merged into command");
        };
        assert_eq!(val["command"], serde_json::json!(["uvx", "pkg"]));
    }

    #[test]
    fn canopy_bridge_replaces_url_and_headers_without_skipping() {
        let mut plat = base_platform("codex");
        plat.unsupported_keys.push("headers".to_string());
        plat.unsupported_keys.push("url".to_string());
        let cfg = serde_json::json!({
            "url": "http://localhost:7755/mcp",
            "headers": {"Authorization": "Bearer old"}
        });
        let AdaptOutcome::Ok(val) = adapt_config_checked(&cfg, &plat, "canopy") else {
            panic!("expected ok for canopy bridge");
        };
        assert_eq!(val["command"], serde_json::json!("canopy"));
        assert_eq!(val["args"], serde_json::json!(["bridge"]));
    }

    #[test]
    fn bookkeeping_key_in_unsupported_keys_never_skips() {
        let mut plat = base_platform("plain");
        plat.unsupported_keys.push("type".to_string());
        plat.unsupported_keys.push("transport".to_string());
        let cfg = serde_json::json!({
            "type": "local",
            "transport": "stdio",
            "command": "node",
            "args": ["srv.js"]
        });
        let AdaptOutcome::Ok(val) = adapt_config_checked(&cfg, &plat, "srv") else {
            panic!("expected ok");
        };
        assert!(val.get("type").is_none());
        assert!(val.get("transport").is_none());
        assert_eq!(val["command"], serde_json::json!("node"));
    }
}
