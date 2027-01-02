//! The per-capability `internal_model.<cap>.*` settings.
//!
//! Each of the four internal capabilities has seven settings (harness,
//! model, crew, mode, min_pass, timeout_secs, enabled). They are declared
//! here once per field and expanded per capability, so the registry does not
//! repeat the same text four times. A key `internal_model.<cap>.<field>`
//! stores its value under `[internal_model.overrides.<cap>]` in the TOML
//! file; [`toml_path`] and [`is_toml_cap_key`] translate between the two.
//! The shared `internal_model.default.*` keys are declared in `registry.rs`.

use std::sync::OnceLock;

use super::{Apply, DefaultValue, Group, Kind, SettingDef};

/// The capabilities that carry a `internal_model.<cap>.*` block.
pub const CAPABILITIES: &[&str] = &["spec_review", "help", "gardener", "gardener_review"];

/// One field of a capability block: its name, kind, default and text.
struct Field {
    name: &'static str,
    kind: Kind,
    default: DefaultValue,
    description: &'static str,
}

const FIELDS: &[Field] = &[
    Field {
        name: "harness",
        kind: Kind::String,
        default: DefaultValue::Literal("\"\""),
        description: "Harness this capability runs on; empty inherits the shared default or the legacy keys.",
    },
    Field {
        name: "model",
        kind: Kind::String,
        default: DefaultValue::Literal("\"\""),
        description: "Model this capability runs with; empty inherits the shared default or the legacy keys.",
    },
    Field {
        name: "crew",
        kind: Kind::String,
        default: DefaultValue::Literal("\"\""),
        description: "Crew this capability runs on; empty inherits. A crew takes precedence over harness and model.",
    },
    Field {
        name: "mode",
        kind: Kind::String,
        default: DefaultValue::Literal("\"\""),
        description: "How the crew runs: rotate (one member per run) or ensemble (every member, needs a crew); empty inherits.",
    },
    Field {
        name: "min_pass",
        kind: Kind::Int { min: 0, max: 16 },
        default: DefaultValue::Literal("0"),
        description: "Members that must pass for an ensemble run; 0 inherits. Must not exceed the crew's member count.",
    },
    Field {
        name: "timeout_secs",
        kind: Kind::Int { min: 0, max: 600 },
        default: DefaultValue::Literal("0"),
        description: "Seconds this capability's run may take; 0 inherits the shared default or the built-in timeout.",
    },
    Field {
        name: "enabled",
        kind: Kind::Bool,
        default: DefaultValue::Literal("true"),
        description: "Whether this capability runs at all; false switches it off.",
    },
];

/// The field names of a capability block, in display order.
pub const FIELD_NAMES: &[&str] = &[
    "harness",
    "model",
    "crew",
    "mode",
    "min_pass",
    "timeout_secs",
    "enabled",
];

static SETTINGS: OnceLock<Vec<SettingDef>> = OnceLock::new();

/// Every `internal_model.<cap>.<field>` setting, built once. The keys are
/// leaked once per process so they can be `&'static str` like the rest.
pub fn internal_settings() -> &'static [SettingDef] {
    SETTINGS
        .get_or_init(|| {
            CAPABILITIES
                .iter()
                .flat_map(|cap| {
                    FIELDS.iter().map(move |field| SettingDef {
                        key: Box::leak(
                            format!("internal_model.{cap}.{}", field.name).into_boxed_str(),
                        ),
                        kind: field.kind,
                        default: field.default,
                        group: Group::AgentsHarnesses,
                        description: field.description,
                        apply: Apply::NextRun,
                        wizard: false,
                    })
                })
                .collect()
        })
        .as_slice()
}

/// The `(capability, field)` of a registry key `internal_model.<cap>.<field>`.
pub fn cap_field(key: &str) -> Option<(&str, &str)> {
    let rest = key.strip_prefix("internal_model.")?;
    let (cap, field) = rest.split_once('.')?;
    (CAPABILITIES.contains(&cap) && FIELD_NAMES.contains(&field)).then_some((cap, field))
}

/// The TOML path a setting key is stored under. The per-capability keys live
/// in `[internal_model.overrides.<cap>]`; every other key is its own path.
pub fn toml_path(key: &str) -> String {
    match cap_field(key) {
        Some((cap, field)) => format!("internal_model.overrides.{cap}.{field}"),
        None => key.to_string(),
    }
}

/// Whether a TOML path under `internal_model.overrides.` is one of the
/// per-capability fields, so the hand-edit check does not report it as unknown.
pub fn is_toml_cap_key(path: &str) -> bool {
    path.strip_prefix("internal_model.overrides.")
        .is_some_and(|rest| cap_field(&format!("internal_model.{rest}")).is_some())
}
