//! The effective value and the source of each `internal_model.*` key, for
//! `config list`, `config get` and the TUI. The per-capability keys resolve
//! through the same merge as the engine, so every surface shows one answer.

use toml_edit::Value;

use super::registry_internal::cap_field;
use crate::domain::canopy_config::{CanopyConfig, InternalModelConfig, DEFAULT_TIMEOUT_SECS};

/// The source label of an `internal_model.*` key (`exception`, `default`,
/// `legacy:<key>` or `builtin`), or `None` for any other key.
pub fn origin_for(config: &CanopyConfig, key: &str) -> Option<String> {
    if let Some((cap, field)) = cap_field(key) {
        let resolved = config.resolve_internal_model(cap);
        let sources = &resolved.sources;
        let source = match field {
            "harness" => sources.harness,
            "model" => sources.model,
            "crew" => sources.crew,
            "mode" => sources.mode,
            "min_pass" => sources.min_pass,
            "timeout_secs" => sources.timeout,
            _ => sources.enabled,
        };
        return Some(source.label());
    }
    let default = &config.internal_model.default;
    let field = key.strip_prefix("internal_model.default.")?;
    let set = match field {
        "harness" => !default.harness.trim().is_empty(),
        "model" => !default.model.trim().is_empty(),
        "crew" => !default.crew.trim().is_empty(),
        "mode" => !default.mode.trim().is_empty(),
        "min_pass" => default.min_pass.is_some(),
        "timeout_secs" => default.timeout_secs.is_some(),
        _ => return None,
    };
    Some(if set { "default" } else { "builtin" }.to_string())
}

/// The effective value of one `internal_model.*` key, or `None` for any
/// other key. A capability key shows its resolved value.
pub fn value_for(config: &CanopyConfig, key: &str) -> Option<Value> {
    if let Some((cap, field)) = cap_field(key) {
        let resolved = config.resolve_internal_model(cap);
        return Some(match field {
            "harness" => Value::from(resolved.harness),
            "model" => Value::from(resolved.model),
            "crew" => Value::from(resolved.crew),
            "mode" => Value::from(resolved.mode),
            "min_pass" => Value::from(i64::from(resolved.min_pass.unwrap_or(0))),
            "timeout_secs" => Value::from(resolved.timeout as i64),
            _ => Value::from(resolved.enabled),
        });
    }
    default_value(&config.internal_model, key)
}

/// The shared `internal_model.default.*` value, showing the registry default
/// when unset.
fn default_value(section: &InternalModelConfig, key: &str) -> Option<Value> {
    let default = &section.default;
    let field = key.strip_prefix("internal_model.default.")?;
    Some(match field {
        "harness" => Value::from(default.harness.clone()),
        "model" => Value::from(default.model.clone()),
        "crew" => Value::from(default.crew.clone()),
        "mode" => Value::from(default.mode.clone()),
        "min_pass" => Value::from(i64::from(default.min_pass.unwrap_or(0))),
        "timeout_secs" => Value::from(default.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS) as i64),
        _ => return None,
    })
}
