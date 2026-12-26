//! Runtime service settings (`[scheduler]`, `[graphs]`, `[agents]`,
//! `[activity]`, `[update]`, `[notifications]` tables in `config.toml`).

use serde::{Deserialize, Serialize};

use crate::domain::settings;

/// Retry policy of the cron scheduler, read from the `[scheduler]` table in `config.toml`. A failed
/// scheduled run (e.g. a CLI hitting its quota) is re-attempted after `retry_delay_minutes`, up to
/// `retry_max` times, instead of waiting for its next cron slot.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct SchedulerConfig {
    #[serde(default = "default_retry_enabled")]
    pub retry_enabled: bool,
    #[serde(default = "default_retry_delay_minutes")]
    pub retry_delay_minutes: u64,
    #[serde(default = "default_retry_max")]
    pub retry_max: u32,
    /// Seconds a due scheduled send waits for later sends to the same session so they arrive as one
    /// message. `CANOPY_DELIVERY_MERGE_WINDOW_S` still overrides this when set.
    #[serde(default = "default_delivery_merge_window_s")]
    pub delivery_merge_window_s: u64,
    /// Seconds a held send may wait from the session's last keystroke before it is delivered anyway.
    /// `0` disables the cap. `CANOPY_MAX_HOLD_S` still overrides this when set.
    #[serde(default = "default_max_hold_s")]
    pub max_hold_s: u64,
    /// Seconds an agent session's PTY must be quiet (no output) before a scheduled send writes
    /// Escape to dismiss idle overlays (`0` disables pre-escape; `CANOPY_PRE_ESCAPE_QUIET_S` overrides).
    #[serde(default = "default_pre_escape_quiet_s")]
    pub pre_escape_quiet_s: u64,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            retry_enabled: default_retry_enabled(),
            retry_delay_minutes: default_retry_delay_minutes(),
            retry_max: default_retry_max(),
            delivery_merge_window_s: default_delivery_merge_window_s(),
            max_hold_s: default_max_hold_s(),
            pre_escape_quiet_s: default_pre_escape_quiet_s(),
        }
    }
}

fn default_retry_enabled() -> bool {
    settings::default_bool("scheduler.retry_enabled")
}

fn default_retry_delay_minutes() -> u64 {
    settings::default_duration_units("scheduler.retry_delay_minutes")
}

fn default_retry_max() -> u32 {
    settings::default_int("scheduler.retry_max") as u32
}

fn default_delivery_merge_window_s() -> u64 {
    settings::default_int("scheduler.delivery_merge_window_s") as u64
}

fn default_max_hold_s() -> u64 {
    settings::default_int("scheduler.max_hold_s") as u64
}

fn default_pre_escape_quiet_s() -> u64 {
    settings::default_int("scheduler.pre_escape_quiet_s") as u64
}

/// Settings for the graph engine. Read from the `[graphs]` table in
/// `config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphsConfig {
    #[serde(default = "default_max_iterations_per_node")]
    pub max_iterations_per_node: usize,
    #[serde(default = "default_infra_retry_limit")]
    pub infra_retry_limit: u32,
    #[serde(default = "default_infra_crash_max_seconds")]
    pub infra_crash_max_seconds: u64,
    #[serde(default = "default_infra_backoff_seconds")]
    pub infra_backoff_seconds: u64,
    #[serde(default = "default_straggler_timeout_minutes")]
    pub straggler_timeout_minutes: u64,
    #[serde(default = "default_ensemble_max_members_parallel")]
    pub ensemble_max_members_parallel: usize,
    #[serde(default = "default_ensemble_max_members_sequential")]
    pub ensemble_max_members_sequential: usize,
    #[serde(default = "default_check_output_max_kib")]
    pub check_output_max_kib: u64,
    #[serde(default = "default_verdict_grace_seconds")]
    pub verdict_grace_seconds: u64,
    #[serde(default = "default_catalogue_url")]
    pub catalogue_url: String,
}

impl Default for GraphsConfig {
    fn default() -> Self {
        Self {
            max_iterations_per_node: default_max_iterations_per_node(),
            infra_retry_limit: default_infra_retry_limit(),
            infra_crash_max_seconds: default_infra_crash_max_seconds(),
            infra_backoff_seconds: default_infra_backoff_seconds(),
            straggler_timeout_minutes: default_straggler_timeout_minutes(),
            ensemble_max_members_parallel: default_ensemble_max_members_parallel(),
            ensemble_max_members_sequential: default_ensemble_max_members_sequential(),
            check_output_max_kib: default_check_output_max_kib(),
            verdict_grace_seconds: default_verdict_grace_seconds(),
            catalogue_url: default_catalogue_url(),
        }
    }
}

fn default_max_iterations_per_node() -> usize {
    settings::default_int("graphs.max_iterations_per_node") as usize
}

fn default_infra_retry_limit() -> u32 {
    settings::default_int("graphs.infra_retry_limit") as u32
}

fn default_infra_crash_max_seconds() -> u64 {
    settings::default_int("graphs.infra_crash_max_seconds") as u64
}

fn default_infra_backoff_seconds() -> u64 {
    settings::default_int("graphs.infra_backoff_seconds") as u64
}

fn default_straggler_timeout_minutes() -> u64 {
    settings::default_int("graphs.straggler_timeout_minutes") as u64
}

fn default_ensemble_max_members_parallel() -> usize {
    settings::default_int("graphs.ensemble_max_members_parallel") as usize
}

fn default_ensemble_max_members_sequential() -> usize {
    settings::default_int("graphs.ensemble_max_members_sequential") as usize
}

fn default_check_output_max_kib() -> u64 {
    settings::default_int("graphs.check_output_max_kib") as u64
}

fn default_verdict_grace_seconds() -> u64 {
    settings::default_int("graphs.verdict_grace_seconds") as u64
}

fn default_catalogue_url() -> String {
    settings::default_string("graphs.catalogue_url")
}

/// Settings for agents and harnesses. Read from the `[agents]` table in
/// `config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentsConfig {
    #[serde(default = "default_probe_timeout_seconds")]
    pub probe_timeout_seconds: u64,
}

impl Default for AgentsConfig {
    fn default() -> Self {
        Self {
            probe_timeout_seconds: default_probe_timeout_seconds(),
        }
    }
}

fn default_probe_timeout_seconds() -> u64 {
    settings::default_int("agents.probe_timeout_seconds") as u64
}

/// Settings for activity log retention. Read from the `[activity]` table in
/// `config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivityConfig {
    #[serde(default = "default_retention_per_workdir")]
    pub retention_per_workdir: usize,
}

impl Default for ActivityConfig {
    fn default() -> Self {
        Self {
            retention_per_workdir: default_retention_per_workdir(),
        }
    }
}

fn default_retention_per_workdir() -> usize {
    settings::default_int("activity.retention_per_workdir") as usize
}

/// Settings for automatic update checks. Read from the `[update]` table in
/// `config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateConfig {
    #[serde(default = "default_update_check_enabled")]
    pub check_enabled: bool,
    #[serde(default = "default_update_check_interval_hours")]
    pub check_interval_hours: u64,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self {
            check_enabled: default_update_check_enabled(),
            check_interval_hours: default_update_check_interval_hours(),
        }
    }
}

fn default_update_check_enabled() -> bool {
    settings::default_bool("update.check_enabled")
}

fn default_update_check_interval_hours() -> u64 {
    settings::default_int("update.check_interval_hours") as u64
}

/// Settings for desktop notifications. Read from the `[notifications]` table in
/// `config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationsConfig {
    #[serde(default = "default_notifications_enabled")]
    pub enabled: bool,
}

impl Default for NotificationsConfig {
    fn default() -> Self {
        Self {
            enabled: default_notifications_enabled(),
        }
    }
}

fn default_notifications_enabled() -> bool {
    settings::default_bool("notifications.enabled")
}
