//! The `*.crew_override.*` settings: each consumer (`spec_review`,
//! `gardener`) specializes the base crew without copying it.
//!
//! Split from [`super::registry`] only for the file-size budget —
//! [`super::all_settings`] iterates both, so `config set`/`get`/`list`
//! treat these exactly like every other setting. Numeric overrides use `0`
//! for "no override" (the writer removes the key instead of storing a zero).

use super::{Apply, DefaultValue, Group, Kind, SettingDef};

/// Every consumer crew-override setting, in `config list` order.
pub static CREW_OVERRIDE_REGISTRY: &[SettingDef] = &[
    SettingDef {
        key: "spec_review.crew_override.model",
        kind: Kind::String,
        default: DefaultValue::Literal("\"\""),
        group: Group::GraphsEngine,
        description: "Model every spec review crew member runs with; empty keeps each member's own model.",
        apply: Apply::NextRun,
        wizard: false,
    },
    SettingDef {
        key: "spec_review.crew_override.timeout_minutes",
        kind: Kind::Int { min: 0, max: 480 },
        default: DefaultValue::Literal("0"),
        group: Group::GraphsEngine,
        description: "Per-member timeout override in minutes for the spec review crew; 0 (default) keeps each member's own timeout.",
        apply: Apply::NextRun,
        wizard: false,
    },
    SettingDef {
        key: "spec_review.crew_override.infra_retry_limit",
        kind: Kind::Int { min: 0, max: 10 },
        default: DefaultValue::Literal("0"),
        group: Group::GraphsEngine,
        description: "Infra retry budget override for the spec review crew; 0 (default) keeps each member's own budget.",
        apply: Apply::NextRun,
        wizard: false,
    },
    SettingDef {
        key: "spec_review.crew_override.infra_crash_max_seconds",
        kind: Kind::Int { min: 0, max: 600 },
        default: DefaultValue::Literal("0"),
        group: Group::GraphsEngine,
        description: "Infra crash window override in seconds for the spec review crew; 0 (default) keeps each member's own window.",
        apply: Apply::NextRun,
        wizard: false,
    },
    SettingDef {
        key: "spec_review.crew_override.infra_backoff_seconds",
        kind: Kind::Int { min: 0, max: 600 },
        default: DefaultValue::Literal("0"),
        group: Group::GraphsEngine,
        description: "Infra backoff override in seconds for the spec review crew; 0 (default) keeps each member's own backoff.",
        apply: Apply::NextRun,
        wizard: false,
    },
    SettingDef {
        key: "gardener.crew_override.model",
        kind: Kind::String,
        default: DefaultValue::Literal("\"\""),
        group: Group::RagIntelligence,
        description: "Model every gardener crew member runs with; empty keeps each member's own model.",
        apply: Apply::NextRun,
        wizard: false,
    },
    SettingDef {
        key: "gardener.crew_override.timeout_minutes",
        kind: Kind::Int { min: 0, max: 480 },
        default: DefaultValue::Literal("0"),
        group: Group::RagIntelligence,
        description: "Per-member timeout override in minutes for the gardener crew; 0 (default) keeps each member's own timeout.",
        apply: Apply::NextRun,
        wizard: false,
    },
    SettingDef {
        key: "gardener.crew_override.infra_retry_limit",
        kind: Kind::Int { min: 0, max: 10 },
        default: DefaultValue::Literal("0"),
        group: Group::RagIntelligence,
        description: "Infra retry budget override for the gardener crew; 0 (default) keeps each member's own budget.",
        apply: Apply::NextRun,
        wizard: false,
    },
    SettingDef {
        key: "gardener.crew_override.infra_crash_max_seconds",
        kind: Kind::Int { min: 0, max: 600 },
        default: DefaultValue::Literal("0"),
        group: Group::RagIntelligence,
        description: "Infra crash window override in seconds for the gardener crew; 0 (default) keeps each member's own window.",
        apply: Apply::NextRun,
        wizard: false,
    },
    SettingDef {
        key: "gardener.crew_override.infra_backoff_seconds",
        kind: Kind::Int { min: 0, max: 600 },
        default: DefaultValue::Literal("0"),
        group: Group::RagIntelligence,
        description: "Infra backoff override in seconds for the gardener crew; 0 (default) keeps each member's own backoff.",
        apply: Apply::NextRun,
        wizard: false,
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::settings::{find, inspect};

    #[test]
    fn override_registry_has_one_entry_per_override_key() {
        assert_eq!(CREW_OVERRIDE_REGISTRY.len(), 10);
        for def in CREW_OVERRIDE_REGISTRY {
            assert_eq!(find(def.key).map(|d| d.key), Some(def.key));
            assert!(
                !super::super::registry::REGISTRY
                    .iter()
                    .any(|base| base.key == def.key),
                "{} collides with the base registry",
                def.key
            );
            // The registry literal equals what the default config renders,
            // the same drift check the base registry gets.
            assert_eq!(
                def.default_value().to_string(),
                inspect::config_value(
                    &crate::domain::canopy_config::CanopyConfig::default(),
                    def.key
                )
                .to_string(),
                "`{}` default drifted",
                def.key
            );
        }
    }
}
