//! Settings for the intelligence gardener, read from the `[gardener]`
//! table in `config.toml`. On by default, but inactive until a crew or
//! platform is configured (`crew` or `platform`): while inactive no pass
//! ever fires and knowledge is left untouched.

use serde::{Deserialize, Serialize};

use crate::domain::crews::CrewOverride;
use crate::domain::settings;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GardenerConfig {
    #[serde(default = "default_gardener_enabled")]
    pub enabled: bool,
    #[serde(default = "default_gardener_threshold")]
    pub threshold: u32,
    #[serde(default = "default_gardener_interval_days")]
    pub interval_days: u64,
    #[serde(default = "default_gardener_crew")]
    pub crew: String,
    #[serde(default = "default_gardener_platform")]
    pub platform: String,
    #[serde(default = "default_gardener_model")]
    pub model: String,
    #[serde(default = "default_gardener_timeout_seconds")]
    pub timeout_seconds: u64,
    /// Partial specialization of the gardener crew: model swap, added
    /// members and timeout tweaks without copying the crew. Empty = base.
    #[serde(default)]
    pub crew_override: CrewOverride,
}

impl GardenerConfig {
    /// The `[gardener]`-only reading of "usable": switched on and a crew or
    /// platform set here. Production gates on the shared `gardener` target
    /// (`graph_engine::gardener::target_usable`), which also inherits the
    /// `[spec_review]` values; this stays for the config's own tests.
    #[cfg(test)]
    pub fn is_active(&self) -> bool {
        self.enabled && (!self.crew.trim().is_empty() || !self.platform.trim().is_empty())
    }
}

impl Default for GardenerConfig {
    fn default() -> Self {
        Self {
            enabled: default_gardener_enabled(),
            threshold: default_gardener_threshold(),
            interval_days: default_gardener_interval_days(),
            crew: default_gardener_crew(),
            platform: default_gardener_platform(),
            model: default_gardener_model(),
            timeout_seconds: default_gardener_timeout_seconds(),
            crew_override: CrewOverride::default(),
        }
    }
}

fn default_gardener_enabled() -> bool {
    settings::default_bool("gardener.enabled")
}

fn default_gardener_threshold() -> u32 {
    settings::default_int("gardener.threshold") as u32
}

fn default_gardener_interval_days() -> u64 {
    settings::default_int("gardener.interval_days") as u64
}

fn default_gardener_crew() -> String {
    settings::default_string("gardener.crew")
}

fn default_gardener_platform() -> String {
    settings::default_string("gardener.platform")
}

fn default_gardener_model() -> String {
    settings::default_string("gardener.model")
}

fn default_gardener_timeout_seconds() -> u64 {
    settings::default_int("gardener.timeout_seconds") as u64
}
