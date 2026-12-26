//! Unified `[internal_model]` configuration for Canopy's internal agents.
//!
//! The `[internal_model.default]` table holds the shared harness, model,
//! crew and timeout, and `[internal_model.overrides.<role>]` holds optional
//! per-role partial overrides of the same keys plus `enabled`. The
//! supported roles are `adversarial_reviewer`, `help` and
//! `intelligence_pruner`.
//!
//! [`CanopyConfig::resolve_internal_model`] merges one role into an
//! effective target: the override wins over the default, and for the
//! adversarial reviewer an empty merge falls back to the legacy
//! `[spec_review]` keys exactly as before. Unknown role names are accepted
//! by the parser (a plain map) and rejected by
//! [`crate::domain::settings::validate::validate_internal_model`].

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::CanopyConfig;

/// Role key for the built-in adversarial spec review.
pub const ROLE_ADVERSARIAL_REVIEWER: &str = "adversarial_reviewer";
/// Role key for the built-in help agent.
pub const ROLE_HELP: &str = "help";
/// Role key for the intelligence pruner.
pub const ROLE_INTELLIGENCE_PRUNER: &str = "intelligence_pruner";

/// Every role name accepted under `[internal_model.overrides]`.
pub const SUPPORTED_ROLES: &[&str] = &[
    ROLE_ADVERSARIAL_REVIEWER,
    ROLE_HELP,
    ROLE_INTELLIGENCE_PRUNER,
];

/// Timeout used when no timeout is set anywhere for the role.
pub const HELP_DEFAULT_TIMEOUT_SECS: u64 = 20;
/// Timeout used when no timeout is set anywhere for the role.
pub const REVIEWER_DEFAULT_TIMEOUT_SECS: u64 = 60;
/// Timeout used when no timeout is set anywhere for the role.
pub const PRUNER_DEFAULT_TIMEOUT_SECS: u64 = 120;

/// Largest timeout any `[internal_model]` timeout may carry, in seconds.
pub const MAX_TIMEOUT_SECS: u64 = 600;

/// Default shown for `internal_model.default.timeout_secs` in `config list`.
pub const DEFAULT_TIMEOUT_SECS: u64 = 60;

/// Shared `[internal_model.default]` target. Every field is empty when the
/// section is absent, so resolution falls through to the per-role override
/// (none) and then to the legacy keys or the role default.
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
}

/// Optional partial `[internal_model.overrides.<role>]` target. `None`
/// inherits the default; `enabled = false` disables an inherited default.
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
}

/// The `[internal_model]` section: one shared default plus per-role
/// overrides keyed by role name.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct InternalModelConfig {
    #[serde(default)]
    pub default: InternalModelDefault,
    #[serde(default)]
    pub overrides: HashMap<String, InternalModelOverride>,
}

/// The effective model target for one internal role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub harness: String,
    pub model: String,
    pub crew: String,
    pub timeout: u64,
    pub active: bool,
}

/// Timeout used when neither the override, the default nor a legacy key sets
/// one for `role`.
fn role_default_timeout(role: &str) -> u64 {
    match role {
        ROLE_HELP => HELP_DEFAULT_TIMEOUT_SECS,
        ROLE_INTELLIGENCE_PRUNER => PRUNER_DEFAULT_TIMEOUT_SECS,
        _ => REVIEWER_DEFAULT_TIMEOUT_SECS,
    }
}

impl CanopyConfig {
    /// Resolve the effective harness, model, crew, timeout and active state
    /// for one internal role.
    ///
    /// Each field merges override-over-default; the timeout falls back to
    /// the legacy key and then to the role default. A role is active only
    /// when it is enabled and carries a harness or a crew. The adversarial
    /// reviewer with an empty merge resolves through the legacy
    /// `[spec_review]` keys exactly as before.
    pub fn resolve_internal_model(&self, role: &str) -> Resolved {
        let default = &self.internal_model.default;
        let over = self.internal_model.overrides.get(role);
        let harness = over
            .and_then(|o| o.harness.clone())
            .unwrap_or_else(|| default.harness.clone());
        let model = over
            .and_then(|o| o.model.clone())
            .unwrap_or_else(|| default.model.clone());
        let crew = over
            .and_then(|o| o.crew.clone())
            .unwrap_or_else(|| default.crew.clone());
        let timeout = over.and_then(|o| o.timeout_secs).or(default.timeout_secs);
        let enabled = over.and_then(|o| o.enabled).unwrap_or(true);
        if role == ROLE_ADVERSARIAL_REVIEWER && harness.trim().is_empty() && crew.trim().is_empty()
        {
            let mut legacy = self.resolve_legacy_reviewer(timeout);
            legacy.active = enabled && legacy.active;
            return legacy;
        }
        Resolved {
            timeout: timeout.unwrap_or_else(|| role_default_timeout(role)),
            active: enabled && (!harness.trim().is_empty() || !crew.trim().is_empty()),
            harness,
            model,
            crew,
        }
    }

    /// The legacy `[spec_review]` fallback for the adversarial reviewer,
    /// used when neither the override nor the default names a harness or a
    /// crew. `timeout` is the already-merged override-over-default timeout,
    /// which wins over the legacy key.
    fn resolve_legacy_reviewer(&self, timeout: Option<u64>) -> Resolved {
        let legacy = &self.spec_review;
        Resolved {
            harness: legacy.platform.clone(),
            model: legacy.model.clone(),
            crew: legacy.crew.clone(),
            timeout: timeout
                .or(Some(legacy.timeout_seconds))
                .unwrap_or(REVIEWER_DEFAULT_TIMEOUT_SECS),
            active: legacy.is_active(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::settings::validate::validate_internal_model;

    fn empty_config() -> CanopyConfig {
        toml::from_str("").expect("empty TOML parses to the default config")
    }

    /// An empty config leaves `help` and `intelligence_pruner` inactive on
    /// their role defaults, while the reviewer falls back to the legacy
    /// `[spec_review]` keys exactly as before.
    #[test]
    fn empty_config_leaves_help_and_pruner_inactive_and_reviewer_on_legacy() {
        let mut cfg = empty_config();
        cfg.spec_review.platform = "legacy-plat".to_string();
        cfg.spec_review.model = "legacy-model".to_string();

        for (role, role_timeout) in [
            (ROLE_HELP, HELP_DEFAULT_TIMEOUT_SECS),
            (ROLE_INTELLIGENCE_PRUNER, PRUNER_DEFAULT_TIMEOUT_SECS),
        ] {
            let resolved = cfg.resolve_internal_model(role);
            assert!(!resolved.active, "{role} must be inactive when unset");
            assert_eq!(resolved.harness, "");
            assert_eq!(resolved.crew, "");
            assert_eq!(resolved.timeout, role_timeout, "{role} timeout");
        }

        let reviewer = cfg.resolve_internal_model(ROLE_ADVERSARIAL_REVIEWER);
        assert_eq!(reviewer.harness, "legacy-plat");
        assert_eq!(reviewer.model, "legacy-model");
        assert_eq!(reviewer.crew, "");
        assert_eq!(reviewer.timeout, cfg.spec_review.timeout_seconds);
        assert!(reviewer.active);

        let bare = empty_config();
        let reviewer = bare.resolve_internal_model(ROLE_ADVERSARIAL_REVIEWER);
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

        let reviewer = cfg.resolve_internal_model(ROLE_ADVERSARIAL_REVIEWER);
        assert_eq!(reviewer.harness, "default-h");
        assert_eq!(reviewer.model, "default-m");
        assert_eq!(reviewer.timeout, 90);
        assert!(reviewer.active);

        cfg.internal_model.overrides.insert(
            ROLE_ADVERSARIAL_REVIEWER.to_string(),
            InternalModelOverride {
                harness: Some("over-h".to_string()),
                timeout_secs: Some(45),
                ..Default::default()
            },
        );
        let reviewer = cfg.resolve_internal_model(ROLE_ADVERSARIAL_REVIEWER);
        assert_eq!(reviewer.harness, "over-h");
        assert_eq!(reviewer.model, "default-m", "partial override inherits");
        assert_eq!(reviewer.timeout, 45);
        assert!(reviewer.active);

        // `help` has no legacy fallback: it resolves from the default alone.
        let help = cfg.resolve_internal_model(ROLE_HELP);
        assert_eq!(help.harness, "default-h");
        assert_eq!(help.timeout, 90);
        assert!(help.active);
    }

    /// `enabled = false` on an override disables the role even when the
    /// inherited default names a harness.
    #[test]
    fn explicit_disable_over_an_inherited_default_deactivates() {
        let mut cfg = empty_config();
        cfg.internal_model.default.harness = "default-h".to_string();
        cfg.internal_model.overrides.insert(
            ROLE_HELP.to_string(),
            InternalModelOverride {
                enabled: Some(false),
                ..Default::default()
            },
        );
        let help = cfg.resolve_internal_model(ROLE_HELP);
        assert!(!help.active, "explicit disable wins over the default");
        assert_eq!(help.harness, "default-h", "fields still merge");

        let reviewer = cfg.resolve_internal_model(ROLE_ADVERSARIAL_REVIEWER);
        assert!(reviewer.active, "other roles are unaffected");
    }

    /// `enabled = false` on the reviewer override disables even the legacy
    /// fallback: the fields still resolve through `[spec_review]` but the
    /// role reports inactive.
    #[test]
    fn reviewer_disable_over_legacy_fallback_deactivates() {
        let mut cfg = empty_config();
        cfg.spec_review.platform = "legacy-plat".to_string();
        cfg.internal_model.overrides.insert(
            ROLE_ADVERSARIAL_REVIEWER.to_string(),
            InternalModelOverride {
                enabled: Some(false),
                ..Default::default()
            },
        );
        let reviewer = cfg.resolve_internal_model(ROLE_ADVERSARIAL_REVIEWER);
        assert!(!reviewer.active, "explicit disable wins over the legacy");
        assert_eq!(reviewer.harness, "legacy-plat", "fields still fall through");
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
            ROLE_HELP.to_string(),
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
}
