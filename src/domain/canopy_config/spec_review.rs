//! Settings for the built-in adversarial spec review, read from the
//! `[spec_review]` table in `config.toml`. On by default, but inactive until
//! a reviewer is configured (`crew` or `platform`): while inactive nothing
//! about spec creation changes and `intent` stays optional.

use serde::{Deserialize, Serialize};

use crate::domain::crews::CrewOverride;
use crate::domain::settings;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SpecReviewConfig {
    #[serde(default = "default_spec_review_enabled")]
    pub enabled: bool,
    #[serde(default = "default_spec_review_crew")]
    pub crew: String,
    #[serde(default = "default_spec_review_platform")]
    pub platform: String,
    #[serde(default = "default_spec_review_model")]
    pub model: String,
    #[serde(default = "default_spec_review_max_parallel")]
    pub max_parallel: u32,
    #[serde(default = "default_spec_review_timeout_seconds")]
    pub timeout_seconds: u64,
    /// Partial specialization of the review crew: model swap, added members
    /// and timeout tweaks without copying the crew. Empty = the base crew.
    #[serde(default)]
    pub crew_override: CrewOverride,
}

impl SpecReviewConfig {
    /// The review only runs while switched on *and* a reviewer is
    /// configured: a fresh install with neither `crew` nor `platform` set
    /// is never blocked. Explicit `enabled = false` always opts out.
    pub fn is_active(&self) -> bool {
        self.enabled && (!self.crew.trim().is_empty() || !self.platform.trim().is_empty())
    }
}

impl Default for SpecReviewConfig {
    fn default() -> Self {
        Self {
            enabled: default_spec_review_enabled(),
            crew: default_spec_review_crew(),
            platform: default_spec_review_platform(),
            model: default_spec_review_model(),
            max_parallel: default_spec_review_max_parallel(),
            timeout_seconds: default_spec_review_timeout_seconds(),
            crew_override: CrewOverride::default(),
        }
    }
}

fn default_spec_review_enabled() -> bool {
    settings::default_bool("spec_review.enabled")
}

fn default_spec_review_crew() -> String {
    settings::default_string("spec_review.crew")
}

fn default_spec_review_platform() -> String {
    settings::default_string("spec_review.platform")
}

fn default_spec_review_model() -> String {
    settings::default_string("spec_review.model")
}

fn default_spec_review_max_parallel() -> u32 {
    settings::default_int("spec_review.max_parallel") as u32
}

fn default_spec_review_timeout_seconds() -> u64 {
    settings::default_int("spec_review.timeout_seconds") as u64
}
