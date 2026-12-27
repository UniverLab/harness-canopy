//! Unified `[internal_model]` configuration for Canopy's internal agents.
//!
//! The `[internal_model.default]` table holds the shared harness, model,
//! crew, timeout, mode and minimum pass, and `[internal_model.overrides.<cap>]`
//! holds optional per-capability partial overrides of the same keys plus
//! `enabled`. The capabilities are `spec_review`, `help`, `gardener` (the
//! maintenance planner) and `gardener_review` (the maintenance reviewer).
//! The old names `adversarial_reviewer` and `intelligence_pruner` stay
//! accepted as aliases.
//!
//! [`CanopyConfig::resolve_internal_model`] merges one capability per field:
//! the exception, then the default, then the legacy keys, then the built-in.
//! The merge itself lives in `internal_model_resolve`.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::domain::crews::CrewOverride;

/// Capability for the built-in adversarial spec review.
pub const CAP_SPEC_REVIEW: &str = "spec_review";
/// Capability for the built-in help agent.
pub const CAP_HELP: &str = "help";
/// Capability for the maintenance planner (formerly `intelligence_pruner`).
pub const CAP_GARDENER: &str = "gardener";
/// Capability for the maintenance adversarial reviewer.
pub const CAP_GARDENER_REVIEW: &str = "gardener_review";

/// Every capability name, canonical form.
pub const SUPPORTED_CAPABILITIES: &[&str] =
    &[CAP_SPEC_REVIEW, CAP_HELP, CAP_GARDENER, CAP_GARDENER_REVIEW];

/// Old role names still accepted under `[internal_model.overrides]`, each
/// with the capability it means.
pub const CAPABILITY_ALIASES: &[(&str, &str)] = &[
    ("adversarial_reviewer", CAP_SPEC_REVIEW),
    ("intelligence_pruner", CAP_GARDENER),
];

/// Mode for one run of one member (the default).
pub const MODE_ROTATE: &str = "rotate";
/// Mode that runs every crew member and combines the results.
pub const MODE_ENSEMBLE: &str = "ensemble";

/// Smallest and largest `min_pass` a capability may carry.
pub const MIN_PASS_RANGE: std::ops::RangeInclusive<u32> = 1..=16;

/// Timeout used when no timeout is set anywhere for `help`.
pub const HELP_DEFAULT_TIMEOUT_SECS: u64 = 20;
/// Timeout used when no timeout is set anywhere for `spec_review` or `gardener_review`.
pub const REVIEWER_DEFAULT_TIMEOUT_SECS: u64 = 60;
/// Timeout used when no timeout is set anywhere for `gardener`.
pub const PRUNER_DEFAULT_TIMEOUT_SECS: u64 = 120;

/// Largest timeout any `[internal_model]` timeout may carry, in seconds.
pub const MAX_TIMEOUT_SECS: u64 = 600;

/// Default shown for `internal_model.default.timeout_secs` in `config list`.
pub const DEFAULT_TIMEOUT_SECS: u64 = 60;

/// Canonical capability name for `name`: an alias maps to its capability,
/// anything else is returned unchanged.
pub fn canonical_capability(name: &str) -> &str {
    CAPABILITY_ALIASES
        .iter()
        .find(|(alias, _)| *alias == name)
        .map_or(name, |&(_, canonical)| canonical)
}

/// Shared `[internal_model.default]` target. Every field is empty when the
/// section is absent, so resolution falls through to the capability's
/// exception (none) and then to the legacy keys or the built-in.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct InternalModelDefault {
    #[serde(default)]
    pub harness: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub crew: String,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    /// `"rotate"` or `"ensemble"`; empty means `rotate`.
    #[serde(default)]
    pub mode: String,
    /// Minimum passing members for an ensemble, 1 to 16 when set.
    #[serde(default)]
    pub min_pass: Option<u32>,
}

/// Optional partial `[internal_model.overrides.<cap>]` target. An empty or
/// `None` field inherits the default; `enabled = false` switches the
/// capability off.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct InternalModelOverride {
    #[serde(default)]
    pub harness: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub crew: Option<String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub enabled: Option<bool>,
    /// `"rotate"` or `"ensemble"`; empty inherits the default.
    #[serde(default)]
    pub mode: String,
    /// Minimum passing members for an ensemble, 1 to 16 when set.
    #[serde(default)]
    pub min_pass: Option<u32>,
}

/// The `[internal_model]` section: one shared default plus per-capability
/// overrides keyed by name (canonical or alias).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct InternalModelConfig {
    #[serde(default)]
    pub default: InternalModelDefault,
    #[serde(default)]
    pub overrides: HashMap<String, InternalModelOverride>,
}

/// Where one resolved field came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The capability's `[internal_model.overrides.<cap>]` entry.
    Exception,
    /// `[internal_model.default]`.
    Default,
    /// A legacy key, named by its dotted key (e.g. `spec_review.platform`).
    Legacy(&'static str),
    /// Nothing set: the built-in value.
    Builtin,
}

impl Source {
    /// The word every surface shows for this source: `exception`, `default`,
    /// `legacy:<dotted key>` or `builtin`.
    pub fn label(&self) -> String {
        match self {
            Self::Exception => "exception".to_string(),
            Self::Default => "default".to_string(),
            Self::Legacy(key) => format!("legacy:{key}"),
            Self::Builtin => "builtin".to_string(),
        }
    }
}

/// The source of every resolved field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sources {
    pub harness: Source,
    pub model: Source,
    pub crew: Source,
    pub crew_override: Source,
    pub mode: Source,
    pub min_pass: Source,
    pub timeout: Source,
    pub enabled: Source,
}

/// The effective model target for one internal capability.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub harness: String,
    pub model: String,
    /// Non-empty crew takes precedence: when set, `harness` and `model` are empty.
    pub crew: String,
    pub crew_override: CrewOverride,
    pub mode: String,
    pub min_pass: Option<u32>,
    pub timeout: u64,
    /// Enabled, and carries a harness or a crew.
    pub active: bool,
    /// The capability's own switch and its exception, before the harness check.
    pub enabled: bool,
    pub sources: Sources,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::canopy_config::internal_model_resolve::note_legacy_key;
    use crate::domain::canopy_config::{CanopyConfig, SpecReviewConfig};
    use crate::domain::settings::validate::validate_internal_model;

    fn empty_config() -> CanopyConfig {
        toml::from_str("").expect("empty TOML parses to the default config")
    }

    /// An empty config leaves `help`, `gardener` and `gardener_review`
    /// inactive, and `spec_review` inactive without a reviewer.
    #[test]
    fn empty_config_leaves_every_capability_inactive() {
        let cfg = empty_config();
        for cap in SUPPORTED_CAPABILITIES {
            let resolved = cfg.resolve_internal_model(cap);
            assert!(!resolved.active, "{cap} must be inactive when unset");
            assert_eq!(resolved.harness, "", "{cap} harness");
            assert_eq!(resolved.crew, "", "{cap} crew");
        }
        let reviewer = cfg.resolve_internal_model(CAP_SPEC_REVIEW);
        assert_eq!(reviewer.timeout, cfg.spec_review.timeout_seconds);
        assert_eq!(
            reviewer.sources.timeout,
            Source::Legacy("spec_review.timeout_seconds")
        );
    }

    /// Only `[spec_review] platform/model` set: all four capabilities inherit
    /// it, each field reporting the legacy key as its source.
    #[test]
    fn spec_review_platform_is_inherited_by_every_capability() {
        let mut cfg = empty_config();
        cfg.spec_review.platform = "legacy-plat".to_string();
        cfg.spec_review.model = "legacy-model".to_string();
        for cap in SUPPORTED_CAPABILITIES {
            let resolved = cfg.resolve_internal_model(cap);
            assert!(resolved.active, "{cap} inherits the legacy platform");
            assert_eq!(resolved.harness, "legacy-plat", "{cap}");
            assert_eq!(resolved.model, "legacy-model", "{cap}");
            assert_eq!(
                resolved.sources.harness,
                Source::Legacy("spec_review.platform"),
                "{cap}"
            );
        }
    }

    /// An exception on `help` wins for `help` only.
    #[test]
    fn help_exception_wins_for_help_only() {
        let mut cfg = empty_config();
        cfg.spec_review.platform = "legacy-plat".to_string();
        cfg.internal_model.overrides.insert(
            CAP_HELP.to_string(),
            InternalModelOverride {
                harness: Some("help-h".to_string()),
                ..Default::default()
            },
        );
        let help = cfg.resolve_internal_model(CAP_HELP);
        assert_eq!(help.harness, "help-h");
        assert_eq!(help.sources.harness, Source::Exception);
        let reviewer = cfg.resolve_internal_model(CAP_SPEC_REVIEW);
        assert_eq!(reviewer.harness, "legacy-plat");
        assert_eq!(
            reviewer.sources.harness,
            Source::Legacy("spec_review.platform")
        );
    }

    /// The legacy `[spec_review]` platform and model still reach the reviewer
    /// with its timeout; an unset `help` keeps its built-in timeout. This
    /// replaces the old check that `help` and the pruner stay inactive under
    /// `[spec_review].platform`: they now inherit it (requirements 3 and 7).
    #[test]
    fn legacy_platform_reaches_the_reviewer_and_sets_its_timeout() {
        let mut cfg = empty_config();
        cfg.spec_review.platform = "legacy-plat".to_string();
        cfg.spec_review.model = "legacy-model".to_string();
        let reviewer = cfg.resolve_internal_model(CAP_SPEC_REVIEW);
        assert_eq!(reviewer.harness, "legacy-plat");
        assert_eq!(reviewer.model, "legacy-model");
        assert_eq!(reviewer.crew, "");
        assert_eq!(reviewer.timeout, cfg.spec_review.timeout_seconds);
        assert!(reviewer.active);
        assert_eq!(
            cfg.resolve_internal_model(CAP_HELP).timeout,
            HELP_DEFAULT_TIMEOUT_SECS
        );

        let bare = empty_config();
        let reviewer = bare.resolve_internal_model(CAP_SPEC_REVIEW);
        assert!(!reviewer.active, "no legacy reviewer means inactive");
        assert_eq!(
            reviewer.timeout, bare.spec_review.timeout_seconds,
            "the legacy default timeout still applies through the fallback"
        );
    }

    /// Merge order is override, then default, then legacy; a partial
    /// override inherits the fields it does not set.
    #[test]
    fn override_beats_default_beats_legacy() {
        let mut cfg = empty_config();
        cfg.spec_review.platform = "legacy-plat".to_string();
        cfg.spec_review.model = "legacy-model".to_string();
        cfg.internal_model.default.harness = "default-h".to_string();
        cfg.internal_model.default.model = "default-m".to_string();
        cfg.internal_model.default.timeout_secs = Some(90);

        let reviewer = cfg.resolve_internal_model(CAP_SPEC_REVIEW);
        assert_eq!(reviewer.harness, "default-h");
        assert_eq!(reviewer.model, "default-m");
        assert_eq!(reviewer.timeout, 90);
        assert!(reviewer.active);

        cfg.internal_model.overrides.insert(
            CAP_SPEC_REVIEW.to_string(),
            InternalModelOverride {
                harness: Some("over-h".to_string()),
                timeout_secs: Some(45),
                ..Default::default()
            },
        );
        let reviewer = cfg.resolve_internal_model(CAP_SPEC_REVIEW);
        assert_eq!(reviewer.harness, "over-h");
        assert_eq!(reviewer.model, "default-m", "partial override inherits");
        assert_eq!(reviewer.timeout, 45);
        assert!(reviewer.active);

        // `help` has no legacy fallback: it resolves from the default alone.
        let help = cfg.resolve_internal_model(CAP_HELP);
        assert_eq!(help.harness, "default-h");
        assert_eq!(help.timeout, 90);
        assert!(help.active);
    }

    /// `enabled = false` on the reviewer override disables even the legacy
    /// fallback: the fields still resolve through `[spec_review]` but the
    /// capability reports inactive.
    #[test]
    fn reviewer_disable_over_legacy_fallback_deactivates() {
        let mut cfg = empty_config();
        cfg.spec_review.platform = "legacy-plat".to_string();
        cfg.internal_model.overrides.insert(
            CAP_SPEC_REVIEW.to_string(),
            InternalModelOverride {
                enabled: Some(false),
                ..Default::default()
            },
        );
        let reviewer = cfg.resolve_internal_model(CAP_SPEC_REVIEW);
        assert!(!reviewer.active, "explicit disable wins over the legacy");
        assert_eq!(reviewer.harness, "legacy-plat", "fields still fall through");
    }

    /// `[internal_model.default]` wins over `[spec_review]`, and the legacy
    /// key is shadowed (its source is not reported).
    #[test]
    fn default_wins_over_spec_review_and_shadows_it() {
        let mut cfg = empty_config();
        cfg.spec_review.platform = "legacy-plat".to_string();
        cfg.internal_model.default.harness = "default-h".to_string();
        let reviewer = cfg.resolve_internal_model(CAP_SPEC_REVIEW);
        assert_eq!(reviewer.harness, "default-h");
        assert_eq!(reviewer.sources.harness, Source::Default);
    }

    /// `[gardener] crew` with no exception is used by `gardener` only.
    #[test]
    fn gardener_crew_is_used_by_gardener_only() {
        let mut cfg = empty_config();
        cfg.gardener.crew = "gcrew".to_string();
        let gardener = cfg.resolve_internal_model(CAP_GARDENER);
        assert_eq!(gardener.crew, "gcrew");
        assert_eq!(gardener.sources.crew, Source::Legacy("gardener.crew"));
        assert!(gardener.active);
        for cap in [CAP_SPEC_REVIEW, CAP_HELP, CAP_GARDENER_REVIEW] {
            assert_eq!(cfg.resolve_internal_model(cap).crew, "", "{cap}");
        }
    }

    /// A non-empty crew clears the harness and model it makes ignored.
    #[test]
    fn crew_clears_harness_and_model() {
        let mut cfg = empty_config();
        cfg.internal_model.default.crew = "shared".to_string();
        cfg.internal_model.default.harness = "default-h".to_string();
        cfg.internal_model.default.model = "default-m".to_string();
        let reviewer = cfg.resolve_internal_model(CAP_SPEC_REVIEW);
        assert_eq!(reviewer.crew, "shared");
        assert_eq!(reviewer.harness, "");
        assert_eq!(reviewer.model, "");
        assert!(reviewer.active);
    }

    /// Timeouts do not inherit across capabilities: the legacy
    /// `[spec_review].timeout_seconds` never reaches `help`.
    #[test]
    fn timeouts_do_not_inherit_across_capabilities() {
        let mut cfg = empty_config();
        cfg.spec_review.timeout_seconds = 300;
        assert_eq!(cfg.resolve_internal_model(CAP_SPEC_REVIEW).timeout, 300);
        assert_eq!(
            cfg.resolve_internal_model(CAP_HELP).timeout,
            HELP_DEFAULT_TIMEOUT_SECS
        );
        assert_eq!(
            cfg.resolve_internal_model(CAP_GARDENER_REVIEW).timeout,
            REVIEWER_DEFAULT_TIMEOUT_SECS
        );
        let gardener = cfg.resolve_internal_model(CAP_GARDENER);
        assert_eq!(gardener.timeout, cfg.gardener.timeout_seconds);
        assert_eq!(
            gardener.sources.timeout,
            Source::Legacy("gardener.timeout_seconds")
        );
    }

    /// The default timeout applies to every capability, ahead of the legacy
    /// key and the built-in; an exception beats the default.
    #[test]
    fn default_timeout_applies_to_every_capability_and_exception_wins() {
        let mut cfg = empty_config();
        cfg.spec_review.timeout_seconds = 300;
        cfg.internal_model.default.timeout_secs = Some(90);
        for cap in SUPPORTED_CAPABILITIES {
            assert_eq!(cfg.resolve_internal_model(cap).timeout, 90, "{cap}");
        }
        cfg.internal_model.overrides.insert(
            CAP_HELP.to_string(),
            InternalModelOverride {
                timeout_secs: Some(45),
                ..Default::default()
            },
        );
        let help = cfg.resolve_internal_model(CAP_HELP);
        assert_eq!(help.timeout, 45);
        assert_eq!(help.sources.timeout, Source::Exception);
    }

    /// Both alias names parse and resolve the same capability; an alias
    /// together with its canonical name fails validation, naming both.
    #[test]
    fn alias_names_resolve_and_alias_plus_canonical_is_rejected() {
        let cfg: CanopyConfig = toml::from_str(
            "[internal_model.overrides.adversarial_reviewer]\nharness = \"alias-h\"\n\
             [internal_model.overrides.intelligence_pruner]\nharness = \"pruner-h\"\n",
        )
        .expect("alias keys parse");
        assert!(validate_internal_model(&cfg).is_ok());
        assert_eq!(
            cfg.resolve_internal_model(CAP_SPEC_REVIEW).harness,
            "alias-h"
        );
        assert_eq!(
            cfg.resolve_internal_model("adversarial_reviewer").harness,
            "alias-h"
        );
        assert_eq!(cfg.resolve_internal_model(CAP_GARDENER).harness, "pruner-h");

        let both: CanopyConfig = toml::from_str(
            "[internal_model.overrides.adversarial_reviewer]\nharness = \"a\"\n\
             [internal_model.overrides.spec_review]\nharness = \"b\"\n",
        )
        .expect("both keys parse");
        let error = validate_internal_model(&both).unwrap_err();
        assert!(error.contains("adversarial_reviewer"), "{error}");
        assert!(error.contains("spec_review"), "{error}");
    }

    /// `enabled = false` makes a capability inactive even with a harness.
    #[test]
    fn explicit_disable_over_an_inherited_default_deactivates() {
        let mut cfg = empty_config();
        cfg.internal_model.default.harness = "default-h".to_string();
        cfg.internal_model.overrides.insert(
            CAP_HELP.to_string(),
            InternalModelOverride {
                enabled: Some(false),
                ..Default::default()
            },
        );
        let help = cfg.resolve_internal_model(CAP_HELP);
        assert!(!help.active, "explicit disable wins over the default");
        assert_eq!(help.harness, "default-h", "fields still merge");
        assert!(cfg.resolve_internal_model(CAP_SPEC_REVIEW).active);
    }

    /// The legacy `[spec_review].enabled` switch turns the spec review off
    /// even when the shared target names a harness.
    #[test]
    fn spec_review_switch_still_gates_the_reviewer() {
        let mut cfg = empty_config();
        cfg.spec_review.enabled = false;
        cfg.internal_model.default.harness = "default-h".to_string();
        assert!(!cfg.resolve_internal_model(CAP_SPEC_REVIEW).active);
        assert!(cfg.resolve_internal_model(CAP_HELP).active);
    }

    /// `mode = "ensemble"` without a crew is a validation error; with one it passes.
    #[test]
    fn ensemble_mode_needs_a_crew() {
        let mut cfg = empty_config();
        cfg.internal_model.default.mode = MODE_ENSEMBLE.to_string();
        cfg.internal_model.default.harness = "default-h".to_string();
        let error = validate_internal_model(&cfg).unwrap_err();
        assert!(error.contains("internal_model.default.mode"), "{error}");
        assert!(error.contains("ensemble"), "{error}");

        cfg.internal_model.default.crew = "shared".to_string();
        assert!(validate_internal_model(&cfg).is_ok());
        assert_eq!(
            cfg.resolve_internal_model(CAP_HELP).mode,
            MODE_ENSEMBLE,
            "mode is inherited"
        );
    }

    /// `min_pass` outside 1..=16 is refused naming its key; mode values
    /// other than rotate, ensemble and empty are refused.
    #[test]
    fn min_pass_and_mode_are_range_checked() {
        let mut cfg = empty_config();
        cfg.internal_model.default.min_pass = Some(17);
        let error = validate_internal_model(&cfg).unwrap_err();
        assert!(error.contains("internal_model.default.min_pass"), "{error}");

        let mut cfg = empty_config();
        cfg.internal_model.overrides.insert(
            CAP_HELP.to_string(),
            InternalModelOverride {
                mode: "round-robin".to_string(),
                ..Default::default()
            },
        );
        let error = validate_internal_model(&cfg).unwrap_err();
        assert!(
            error.contains("internal_model.overrides.help.mode"),
            "{error}"
        );
    }

    /// An unknown override role and a zero timeout are rejected, each error
    /// naming its key.
    #[test]
    fn unknown_role_and_zero_timeout_are_rejected_with_the_key_named() {
        assert!(validate_internal_model(&empty_config()).is_ok());

        let mut cfg = empty_config();
        cfg.internal_model
            .overrides
            .insert("bogus".to_string(), InternalModelOverride::default());
        let error = validate_internal_model(&cfg).unwrap_err();
        assert!(error.contains("internal_model.overrides.bogus"), "{error}");

        let mut cfg = empty_config();
        cfg.internal_model.default.timeout_secs = Some(0);
        let error = validate_internal_model(&cfg).unwrap_err();
        assert!(
            error.contains("internal_model.default.timeout_secs"),
            "{error}"
        );

        let mut cfg = empty_config();
        cfg.internal_model.overrides.insert(
            CAP_HELP.to_string(),
            InternalModelOverride {
                timeout_secs: Some(0),
                ..Default::default()
            },
        );
        let error = validate_internal_model(&cfg).unwrap_err();
        assert!(
            error.contains("internal_model.overrides.help.timeout_secs"),
            "{error}"
        );

        let mut cfg = empty_config();
        cfg.internal_model.default.timeout_secs = Some(MAX_TIMEOUT_SECS + 1);
        let error = validate_internal_model(&cfg).unwrap_err();
        assert!(
            error.contains("internal_model.default.timeout_secs"),
            "{error}"
        );
    }

    /// The legacy key in effect is noted by resolution; a shadowed one is not.
    /// Keys are unique to this test, so the first note is not taken by others.
    #[test]
    fn resolve_notes_the_legacy_key_in_effect_and_not_a_shadowed_one() {
        let mut cfg = empty_config();
        cfg.gardener.platform = "gplat".to_string();
        cfg.internal_model.default.model = "dm".to_string();
        cfg.gardener.model = "gm".to_string();
        let gardener = cfg.resolve_internal_model(CAP_GARDENER);
        assert_eq!(gardener.sources.model, Source::Default);
        assert!(
            !note_legacy_key("gardener.platform"),
            "in effect: resolution already noted it"
        );
        assert!(
            note_legacy_key("gardener.model"),
            "shadowed by the default: resolution did not note it"
        );
    }

    /// A legacy timeout at its serde default still supplies the value (source
    /// stays legacy) but is not warned about; a changed one is. A shadowed one
    /// is not reported.
    #[test]
    fn legacy_timeout_at_its_default_is_not_warned_but_changed_is() {
        let mut cfg = empty_config();
        cfg.spec_review.timeout_seconds = SpecReviewConfig::default().timeout_seconds;
        let reviewer = cfg.resolve_internal_model(CAP_SPEC_REVIEW);
        assert_eq!(
            reviewer.sources.timeout,
            Source::Legacy("spec_review.timeout_seconds")
        );
        assert!(reviewer.legacy_keys_in_effect().is_empty());

        cfg.spec_review.timeout_seconds = 300 + 1;
        let reviewer = cfg.resolve_internal_model(CAP_SPEC_REVIEW);
        assert_eq!(
            reviewer.legacy_keys_in_effect(),
            vec!["spec_review.timeout_seconds"]
        );

        cfg.internal_model.default.timeout_secs = Some(90);
        let reviewer = cfg.resolve_internal_model(CAP_SPEC_REVIEW);
        assert!(
            !reviewer
                .legacy_keys_in_effect()
                .contains(&"spec_review.timeout_seconds"),
            "shadowed by the default"
        );
    }

    /// A crew replaces the harness and model, so their legacy keys are not
    /// in effect, while the crew's own legacy key is. A changed legacy
    /// timeout is reported alongside it.
    #[test]
    fn crew_hides_legacy_harness_and_model_keys() {
        let mut cfg = empty_config();
        cfg.spec_review.platform = "legacy-plat".to_string();
        cfg.spec_review.model = "legacy-model".to_string();
        cfg.spec_review.crew = "legacy-crew".to_string();
        let reviewer = cfg.resolve_internal_model(CAP_SPEC_REVIEW);
        assert_eq!(reviewer.legacy_keys_in_effect(), vec!["spec_review.crew"]);

        cfg.spec_review.timeout_seconds = 600;
        let reviewer = cfg.resolve_internal_model(CAP_SPEC_REVIEW);
        assert_eq!(
            reviewer.legacy_keys_in_effect(),
            vec!["spec_review.crew", "spec_review.timeout_seconds"],
            "the changed legacy timeout still supplies its field"
        );
    }

    /// The legacy-key warning fires once per key per process, and a shadowed
    /// legacy key is not the source of any field.
    #[test]
    fn legacy_warning_fires_once_and_not_for_a_shadowed_key() {
        assert!(note_legacy_key("test.once.key"));
        assert!(!note_legacy_key("test.once.key"), "second note is silent");

        let mut cfg = empty_config();
        cfg.spec_review.platform = "legacy-plat".to_string();
        cfg.internal_model.overrides.insert(
            CAP_HELP.to_string(),
            InternalModelOverride {
                harness: Some("help-h".to_string()),
                ..Default::default()
            },
        );
        let help = cfg.resolve_internal_model(CAP_HELP);
        assert_eq!(help.sources.harness, Source::Exception, "shadowed legacy");
        assert_eq!(
            cfg.resolve_internal_model(CAP_SPEC_REVIEW).sources.harness,
            Source::Legacy("spec_review.platform"),
            "the key in effect is still reported"
        );
    }
}
