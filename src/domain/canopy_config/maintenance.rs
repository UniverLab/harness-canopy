//! Settings for Intelligence maintenance, read from the `[maintenance]`
//! table in `config.toml`. A run starts when `volume_threshold` nodes of a
//! project changed since its last run, or when one changed and seven days
//! passed since that run.

use serde::{Deserialize, Serialize};

use crate::domain::settings;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MaintenanceConfig {
    #[serde(default = "default_maintenance_enabled")]
    pub enabled: bool,
    #[serde(default = "default_maintenance_volume_threshold")]
    pub volume_threshold: u32,
}

impl Default for MaintenanceConfig {
    fn default() -> Self {
        Self {
            enabled: default_maintenance_enabled(),
            volume_threshold: default_maintenance_volume_threshold(),
        }
    }
}

fn default_maintenance_enabled() -> bool {
    settings::default_bool("maintenance.enabled")
}

fn default_maintenance_volume_threshold() -> u32 {
    settings::default_int("maintenance.volume_threshold") as u32
}
