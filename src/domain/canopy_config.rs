//! Unified canopy configuration (`~/.canopy/config.toml`).

use serde::{Deserialize, Serialize};
use std::path::Path;

pub use super::animations_mode::AnimationsMode;
use super::cli_config::CliConfig;
use super::daemon_config::DaemonConfig;
pub use super::remote_config::RemoteConfig;
use super::settings;

mod spec_review;
pub use spec_review::SpecReviewConfig;
mod retention;
pub use retention::{CleanConfig, RetentionConfig};

/// Top-level canopy configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CanopyConfig {
    /// RFC 3339 timestamp of when setup was last completed.
    /// If `None`, setup has not been run yet.
    #[serde(default)]
    pub configured_at: Option<String>,

    /// Root directory for the MCP filesystem server.
    #[serde(default = "default_mcp_root")]
    pub mcp_filesystem_root: String,

    /// Available CLIs detected during setup.
    ///
    /// CB44: a platform's `binary` may be an absolute path instead of the
    /// registry's bare name — e.g. `binary = "/opt/blackbox/bin/bb"` when
    /// the real CLI lives under another name or outside `PATH`. The edit
    /// lives in this local file only (never in `canopy-registry`) and is
    /// preserved across registry refreshes by `merge_cli_fields`; the
    /// resolver uses an absolute path as-is with no `PATH` search.
    #[serde(default)]
    pub clis: Vec<CliConfig>,

    /// Temperature unit used by sysinfo widgets.
    #[serde(default)]
    pub temperature_unit: TemperatureUnit,

    /// Embeddings model identifier used by the knowledge layer.
    #[serde(default)]
    pub embeddings_model: String,

    /// Lexical-cohesion threshold for semantic chunk merging (0.0 - 1.0).
    /// Adjacent chunks with term-frequency cosine similarity at or above this
    /// value are merged. Measured on real docs: same-topic neighbors score
    /// ~0.2-0.5, unrelated ones ~0.0-0.15 — hence the 0.25 default.
    #[serde(default = "default_similarity_threshold")]
    pub similarity_threshold: f32,

    /// Personal RAG directories — all are indexed recursively.
    /// Replaces the old `rag_personal_root` single-path field.
    #[serde(default)]
    pub rag_personal_dirs: Vec<String>,

    /// Legacy single-path field kept for backward-compat deserialization only.
    /// Migrated to `rag_personal_dirs` on first load.
    #[serde(default, skip_serializing)]
    pub rag_personal_root: String,

    /// Seconds of inactivity after which the (lazily-loaded) embedding model
    /// is dropped from memory. Reloaded transparently on next use.
    #[serde(default = "default_embeddings_idle_unload_secs")]
    pub embeddings_idle_unload_secs: u64,

    /// Global cap (F1) on how many ensemble members run concurrently across
    /// every graph run, shared by the whole daemon so one ensemble can't
    /// starve another's. An 8-member ensemble queues past this rather than
    /// fork-bombing the host.
    #[serde(default = "default_ensemble_concurrency_cap")]
    pub ensemble_concurrency_cap: usize,

    /// Cross-run attempt budget (C19): how many separate graph executions a
    /// single spec may fail with a genuine verdict before the graph is marked
    /// blocked instead of being left to burn another quota window on a
    /// relaunch. Persisted per spec (`graph_specs.cross_run_attempts`) so it
    /// survives `graph_control`, a relaunch, and a daemon restart — unlike the
    /// per-node in-run iteration budget, which resets with every execution.
    /// Lower than that per-node budget by design: these are whole attempts,
    /// not node cycles.
    #[serde(default = "default_spec_attempt_limit")]
    pub spec_attempt_limit: usize,

    /// `[clean]` settings for the `canopy clean` CLI command.
    #[serde(default)]
    pub clean: CleanConfig,

    /// `[retention]` settings for the daemon health routine's prune pass.
    #[serde(default)]
    pub retention: RetentionConfig,

    /// `[skills]` settings for the dynamic skill store (`~/.canopy/cache/skills/`).
    #[serde(default)]
    pub skills: SkillsConfig,

    /// `[models]` settings for the `harness models` catalog cache.
    #[serde(default)]
    pub models: ModelsConfig,

    /// TUI color theme: `"classic"` (bordered) or `"modern"` (borderless).
    /// A plain `String` (not an enum) so a config written by a newer binary
    /// with a theme this binary doesn't know about still deserializes fine —
    /// unknown values are resolved to classic at startup, not rejected here.
    #[serde(default = "default_theme")]
    pub theme: String,

    /// Per-file indexing size cap for personal RAG, in MB. A file larger
    /// than this is skipped rather than indexed (see `canopy rag report` /
    /// `canopy doctor`). Raised from a hardcoded 5 MB to a configurable
    /// 10 MB default: on a real corpus the old constant silently skipped
    /// over a quarter of files, many of them PDFs that routinely exceed 5 MB.
    ///
    /// Raising this does not change the chunking strategy — chunks stay
    /// capped at `MAX_CHUNK_TOKENS` regardless of file size — but it does
    /// raise the worst-case chunk count (and therefore embedding calls) for
    /// a single large file roughly in proportion to the cap: a file at this
    /// 10 MB default can produce about 2x the chunks of one at the old
    /// 5 MB cap, and up to `RAG_MAX_FILE_MB_CEILING`/10 = 10x if configured
    /// all the way to the ceiling. That's an expected, bounded tradeoff of
    /// choosing to index bigger files, not a regression in chunking itself.
    #[serde(default = "default_rag_max_file_mb")]
    pub rag_max_file_mb: u32,

    /// Ceiling on LanceDB's index cache, in entries (see
    /// `lancedb::OpenTableBuilder::index_cache_size` — roughly 20 MiB per
    /// entry). With this unset, LanceDB's own default lets the index cache
    /// grow to 6 GiB, which is the second identified contributor to daemon
    /// RSS on a workspace with a large on-disk index. Configurable per
    /// workspace since a small index and a tens-of-gigabytes one want
    /// different ceilings.
    #[serde(default = "default_rag_vector_cache_entries")]
    pub rag_vector_cache_entries: u32,

    /// Defaults to disabled for a fresh install (no recorded answer yet);
    /// the setup wizard asks explicitly, and existing installs keep their
    /// pinned pre-upgrade value (see `domain::config_pin`).
    #[serde(default = "default_announcements_enabled")]
    pub announcements_enabled: bool,

    /// Pinned right-panel face (`"activity"`, `"knowledge"` or `"graph"`).
    /// `None` means automatic mode (the default; a fresh install is
    /// unpinned). Stored as a plain string — rather than the TUI's
    /// `PanelFace` enum — so this domain crate never depends on the TUI.
    #[serde(default)]
    pub pinned_panel_face: Option<String>,

    #[serde(default)]
    pub activity_panel_width: u16,
    /// CM46: how long a graph durable event log is kept
    /// before `canopy clean` prunes it, in days. Separate from
    /// `clean.retention_days` (which governs sessions and files) so the two
    /// histories age independently.
    #[serde(default = "default_graph_event_retention_days")]
    pub graph_event_retention_days: u64,

    /// Days of per-10-second host-metrics JSONL history kept in
    /// `~/.canopy/metrics/host-YYYY-MM-DD.jsonl`. The recorder re-reads it
    /// from `config.toml` every hour, so a change applies without a daemon
    /// restart. Out-of-range hand edits fall back to the default at use.
    #[serde(default = "default_metrics_retention_days")]
    pub metrics_retention_days: u64,

    /// `[scheduler]` settings for the cron scheduler's retry policy.
    /// `CANOPY_RETRY_ENABLED`, `CANOPY_RETRY_DELAY_MINUTES` and
    /// `CANOPY_RETRY_MAX` still override these when set.
    #[serde(default)]
    pub scheduler: SchedulerConfig,

    /// `[graphs]` settings for the graph engine.
    #[serde(default)]
    pub graphs: GraphsConfig,

    /// `[spec_review]` settings for the built-in adversarial spec review.
    #[serde(default)]
    pub spec_review: SpecReviewConfig,

    /// `[agents]` settings for agents and harnesses.
    #[serde(default)]
    pub agents: AgentsConfig,

    /// `[activity]` settings for activity log retention.
    #[serde(default)]
    pub activity: ActivityConfig,

    /// `[update]` settings for automatic update checks.
    #[serde(default)]
    pub update: UpdateConfig,

    /// `[notifications]` settings for desktop notifications.
    #[serde(default)]
    pub notifications: NotificationsConfig,

    /// `[tui]` settings for the terminal UI.
    #[serde(default)]
    pub tui: TuiConfig,

    /// `[remote]` settings for owner-only remote control via the relay.
    #[serde(default)]
    pub remote: RemoteConfig,

    /// `[daemon]` settings for the daemon's own resource footprint.
    #[serde(default)]
    pub daemon: DaemonConfig,

    /// `[calendar]` settings for read-only external `.ics` feeds.
    #[serde(default)]
    pub calendar: CalendarConfig,
}

pub use super::ics::{CalendarConfig, CalendarFeedConfig};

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

/// Settings for the terminal UI. Read from the `[tui]` table in
/// `config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TuiConfig {
    #[serde(default = "default_datetime_format")]
    pub datetime_format: String,
    #[serde(default = "default_time_format")]
    pub time_format: String,
    #[serde(default = "default_panel_dwell_seconds")]
    pub panel_dwell_seconds: u64,
    #[serde(default = "default_brians_brain")]
    pub brians_brain: bool,
    #[serde(default = "default_atmosphere")]
    pub atmosphere: bool,
    #[serde(default = "default_scroll_step")]
    pub scroll_step: usize,
    #[serde(default = "default_page_step")]
    pub page_step: usize,
    #[serde(default = "default_animations")]
    pub animations: AnimationsMode,
    #[serde(default = "default_perf_log")]
    pub perf_log: bool,
}

impl Default for TuiConfig {
    fn default() -> Self {
        Self {
            datetime_format: default_datetime_format(),
            time_format: default_time_format(),
            panel_dwell_seconds: default_panel_dwell_seconds(),
            brians_brain: default_brians_brain(),
            atmosphere: default_atmosphere(),
            scroll_step: default_scroll_step(),
            page_step: default_page_step(),
            animations: default_animations(),
            perf_log: default_perf_log(),
        }
    }
}

fn default_datetime_format() -> String {
    settings::default_string("tui.datetime_format")
}

fn default_time_format() -> String {
    settings::default_string("tui.time_format")
}

fn default_panel_dwell_seconds() -> u64 {
    settings::default_int("tui.panel_dwell_seconds") as u64
}

fn default_brians_brain() -> bool {
    settings::default_bool("tui.brians_brain")
}

fn default_atmosphere() -> bool {
    settings::default_bool("tui.atmosphere")
}

fn default_scroll_step() -> usize {
    settings::default_int("tui.scroll_step") as usize
}

fn default_page_step() -> usize {
    settings::default_int("tui.page_step") as usize
}

fn default_animations() -> AnimationsMode {
    settings::default_string("tui.animations")
        .parse()
        .unwrap_or_default()
}

fn default_perf_log() -> bool {
    settings::default_bool("tui.perf_log")
}

/// Highest per-file indexing cap a user may configure, in MB. Text/PDF extraction loads the whole file
/// into memory, so an unbounded (or merely very large) cap risks exhausting memory on a single oversized
/// file — this is the ceiling `validate_rag_max_file_mb` enforces.
pub const RAG_MAX_FILE_MB_CEILING: u32 = 100;

fn default_rag_max_file_mb() -> u32 {
    settings::default_int("rag_max_file_mb") as u32
}

/// Kept equal to `rag::vector_store::DEFAULT_INDEX_CACHE_ENTRIES` (see that constant for the measurement
/// behind the value). Not referenced directly across the module boundary because the standalone RAG search
/// example mounts `vector_store` at its own crate root via `#[path]`, without a `rag` module wrapping it —
/// `crate::rag::vector_store` doesn't resolve there.
fn default_rag_vector_cache_entries() -> u32 {
    settings::default_int("rag_vector_cache_entries") as u32
}

fn default_announcements_enabled() -> bool {
    settings::default_bool("announcements_enabled")
}

/// Validates a configured (or user-entered) per-file indexing size cap, shared by the setup wizard's input
/// validator and doctor's config-health check, so "what counts as a valid limit" has one definition.
pub fn validate_rag_max_file_mb(mb: u32) -> Result<(), String> {
    if mb == 0 {
        return Err("Indexing size limit must be at least 1 MB".to_string());
    }
    if mb > RAG_MAX_FILE_MB_CEILING {
        return Err(format!(
            "Indexing size limit of {mb} MB exceeds the {RAG_MAX_FILE_MB_CEILING} MB ceiling"
        ));
    }
    Ok(())
}

/// One configured git source for the dynamic skill store. A skill is a
/// named top-level directory (containing `SKILL.md`) inside the source repo.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillSourceConfig {
    /// Git URL (https, ssh, or local path) of the skills registry repo.
    pub url: String,
    /// Branch or tag to track. Defaults to the repo's default branch.
    #[serde(rename = "ref", default)]
    pub git_ref: Option<String>,
}

/// Settings for the dynamic skill store, read from the `[skills]` table in
/// `config.toml`.
///
/// Sources are checked in list order for a skill; when two sources publish a skill with the same name, the
/// *later* source in this list wins — both for the merged store catalog shown by `canopy skill list` and for
/// which source a not-yet-installed skill is fetched from by `canopy skill get`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillsConfig {
    #[serde(default = "default_skill_sources")]
    pub sources: Vec<SkillSourceConfig>,
    /// Minutes a fetched skill is served from the local store before its
    /// commit hash is re-checked against the source.
    #[serde(default = "default_skill_ttl_minutes")]
    pub ttl_minutes: u64,
}

impl Default for SkillsConfig {
    fn default() -> Self {
        Self {
            sources: default_skill_sources(),
            ttl_minutes: default_skill_ttl_minutes(),
        }
    }
}

fn default_skill_sources() -> Vec<SkillSourceConfig> {
    vec![SkillSourceConfig {
        url: "https://github.com/UniverLab/skills".to_string(),
        git_ref: None,
    }]
}

fn default_skill_ttl_minutes() -> u64 {
    settings::default_duration_units("skills.ttl_minutes")
}

/// Settings for the `harness models` catalog cache. Read from the `[models]`
/// table in `config.toml`.
///
/// The two caches get independent TTLs rather than sharing one: the
/// models.dev catalog is a large remote fetch, so it defaults to a full day.
/// A platform's native CLI model enumeration (e.g. `opencode models`) is a
/// cheap local subprocess call whose answer changes the moment the user
/// authenticates with a new provider through that CLI, so it defaults much
/// shorter — a stale native cache is far more likely to hide a model the
/// user just unlocked than the models.dev catalog is to miss a same-day
/// release. Either can still be forced fresh early via `harness models
/// refresh: true` or `canopy models refresh`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelsConfig {
    /// Minutes the models.dev catalog cache is served before a refresh is attempted.
    #[serde(default = "default_catalog_ttl_minutes")]
    pub catalog_ttl_minutes: u64,
    /// Minutes a platform's native CLI model enumeration is served before re-running it.
    #[serde(default = "default_native_ttl_minutes")]
    pub native_ttl_minutes: u64,
}

impl Default for ModelsConfig {
    fn default() -> Self {
        Self {
            catalog_ttl_minutes: default_catalog_ttl_minutes(),
            native_ttl_minutes: default_native_ttl_minutes(),
        }
    }
}

fn default_catalog_ttl_minutes() -> u64 {
    settings::default_duration_units("models.catalog_ttl_minutes")
}

fn default_native_ttl_minutes() -> u64 {
    settings::default_duration_units("models.native_ttl_minutes")
}

impl ModelsConfig {
    /// The models.dev catalog TTL as a `Duration`, floored at one minute so a
    /// hand-edited `0` in config.toml can't turn every call into a fetch.
    pub fn catalog_ttl(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.catalog_ttl_minutes.max(1) * 60)
    }

    /// The native-enumeration TTL as a `Duration`, floored at one minute.
    pub fn native_ttl(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.native_ttl_minutes.max(1) * 60)
    }
}

/// Preferred unit for temperature display.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TemperatureUnit {
    #[default]
    Celsius,
    Fahrenheit,
}

fn default_mcp_root() -> String {
    settings::default_string("mcp_filesystem_root")
}

fn default_similarity_threshold() -> f32 {
    settings::default_float("similarity_threshold") as f32
}

fn default_embeddings_idle_unload_secs() -> u64 {
    settings::default_duration_units("embeddings_idle_unload_secs")
}

fn default_ensemble_concurrency_cap() -> usize {
    settings::default_int("ensemble_concurrency_cap") as usize
}

fn default_spec_attempt_limit() -> usize {
    settings::default_int("spec_attempt_limit") as usize
}

fn default_graph_event_retention_days() -> u64 {
    settings::default_duration_units("graph_event_retention_days")
}

fn default_metrics_retention_days() -> u64 {
    settings::default_int("metrics_retention_days") as u64
}

fn default_theme() -> String {
    settings::default_string("theme")
}

impl CanopyConfig {
    /// Load config from `~/.canopy/config.toml`. Returns default if not found;
    /// keeps the last valid config (logged) while the file fails to parse.
    pub fn load(canopy_dir: &Path) -> Self {
        super::config_cache::load(canopy_dir)
    }

    /// Serialize this config to `~/.canopy/config.toml`.
    ///
    /// Test-only since CM51: `config.toml` has one writer
    /// (`settings::writer`), which edits the file with `toml_edit` so the
    /// user's comments survive.
    #[cfg(test)]
    pub fn save_for_tests(&self, canopy_dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(canopy_dir)?;
        let content = toml::to_string_pretty(self).unwrap_or_default();
        std::fs::write(canopy_dir.join("config.toml"), content)
    }

    /// Whether setup has been completed.
    pub fn is_configured(&self) -> bool {
        self.configured_at.is_some()
    }

    /// Mark setup as completed (sets `configured_at` to now).
    pub fn mark_configured(&mut self) {
        self.configured_at = Some(chrono::Utc::now().to_rfc3339());
    }

    /// Get a CLI config by name.
    pub fn get_cli(&self, name: &str) -> Option<&CliConfig> {
        self.clis.iter().find(|c| c.name == name)
    }

    /// Get all available CLI names.
    pub fn cli_names(&self) -> Vec<&str> {
        self.clis.iter().map(|c| c.name.as_str()).collect()
    }

    /// The effective per-file indexing size cap, in bytes, read fresh from
    /// this config (callers reload `CanopyConfig` per use, so a config
    /// change is picked up on the next indexing pass without restarting the
    /// daemon). Falls back to the default rather than an out-of-range
    /// configured value — a hand-edited config.toml can set
    /// `rag_max_file_mb` to anything, but this is the one place that value
    /// actually becomes a byte limit, so it's also the one place the safety
    /// ceiling is non-negotiable. `canopy doctor` separately surfaces an
    /// invalid value as a config-health issue rather than silently ignoring it.
    pub fn rag_max_file_bytes(&self) -> u64 {
        let mb = if validate_rag_max_file_mb(self.rag_max_file_mb).is_ok() {
            self.rag_max_file_mb
        } else {
            default_rag_max_file_mb()
        };
        mb as u64 * 1024 * 1024
    }
}

impl Default for CanopyConfig {
    fn default() -> Self {
        Self {
            configured_at: None,
            mcp_filesystem_root: default_mcp_root(),
            clis: Vec::new(),
            temperature_unit: TemperatureUnit::default(),
            embeddings_model: String::new(),
            similarity_threshold: default_similarity_threshold(),
            rag_personal_dirs: Vec::new(),
            rag_personal_root: String::new(),
            embeddings_idle_unload_secs: default_embeddings_idle_unload_secs(),
            ensemble_concurrency_cap: default_ensemble_concurrency_cap(),
            spec_attempt_limit: default_spec_attempt_limit(),
            clean: CleanConfig::default(),
            retention: RetentionConfig::default(),
            skills: SkillsConfig::default(),
            models: ModelsConfig::default(),
            theme: default_theme(),
            rag_max_file_mb: default_rag_max_file_mb(),
            rag_vector_cache_entries: default_rag_vector_cache_entries(),
            announcements_enabled: default_announcements_enabled(),
            pinned_panel_face: None,
            activity_panel_width: 0,
            graph_event_retention_days: default_graph_event_retention_days(),
            metrics_retention_days: default_metrics_retention_days(),
            scheduler: SchedulerConfig::default(),
            graphs: GraphsConfig::default(),
            spec_review: SpecReviewConfig::default(),
            agents: AgentsConfig::default(),
            activity: ActivityConfig::default(),
            update: UpdateConfig::default(),
            notifications: NotificationsConfig::default(),
            tui: TuiConfig::default(),
            remote: RemoteConfig::default(),
            daemon: DaemonConfig::default(),
            calendar: CalendarConfig::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_default_config() {
        let config = CanopyConfig::default();
        assert!(!config.is_configured());
        assert!(config.clis.is_empty());
        assert_eq!(config.temperature_unit, TemperatureUnit::Celsius);
        assert_eq!(config.embeddings_model, "");
        assert_eq!(config.similarity_threshold, 0.25);
        assert_eq!(config.theme, "classic");
        assert_eq!(config.rag_max_file_mb, 10);
        assert_eq!(
            config.rag_vector_cache_entries,
            crate::rag::vector_store::DEFAULT_INDEX_CACHE_ENTRIES
        );
    }

    #[test]
    fn test_config_without_theme_field_uses_classic_default() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");
        std::fs::create_dir_all(&canopy_dir).unwrap();
        // Simulates a config written before the `theme` field existed.
        let toml = r#"embeddings_model = "intfloat/multilingual-e5-base""#;
        std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert_eq!(loaded.theme, "classic");
    }

    #[test]
    fn rag_max_file_mb_defaults_to_10_when_absent_from_config_toml() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");
        std::fs::create_dir_all(&canopy_dir).unwrap();
        // Simulates a config written before this field existed.
        let toml = r#"embeddings_model = "intfloat/multilingual-e5-base""#;
        std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert_eq!(loaded.rag_max_file_mb, 10);
        assert_eq!(loaded.rag_max_file_bytes(), 10 * 1024 * 1024);
    }

    #[test]
    fn rag_max_file_mb_round_trips_via_config_toml() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");
        std::fs::create_dir_all(&canopy_dir).unwrap();

        let config = CanopyConfig {
            rag_max_file_mb: 25,
            ..Default::default()
        };
        config.save_for_tests(&canopy_dir).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert_eq!(loaded.rag_max_file_mb, 25);
        assert_eq!(loaded.rag_max_file_bytes(), 25 * 1024 * 1024);
    }

    #[test]
    fn retention_graph_runs_days_defaults_to_60_and_round_trips() {
        assert_eq!(CanopyConfig::default().retention.graph_runs_days, 60);

        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");
        std::fs::create_dir_all(&canopy_dir).unwrap();

        let config = CanopyConfig {
            retention: RetentionConfig {
                graph_runs_days: 30,
            },
            ..Default::default()
        };
        config.save_for_tests(&canopy_dir).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert_eq!(loaded.retention.graph_runs_days, 30);
    }

    #[test]
    fn validate_rag_max_file_mb_rejects_zero() {
        assert!(validate_rag_max_file_mb(0).is_err());
    }

    #[test]
    fn validate_rag_max_file_mb_rejects_above_ceiling() {
        let err = validate_rag_max_file_mb(RAG_MAX_FILE_MB_CEILING + 1)
            .expect_err("value above the ceiling must be rejected");
        assert!(err.contains(&RAG_MAX_FILE_MB_CEILING.to_string()));
    }

    #[test]
    fn validate_rag_max_file_mb_accepts_the_ceiling_itself() {
        assert!(validate_rag_max_file_mb(RAG_MAX_FILE_MB_CEILING).is_ok());
    }

    #[test]
    fn validate_rag_max_file_mb_accepts_ordinary_values() {
        assert!(validate_rag_max_file_mb(1).is_ok());
        assert!(validate_rag_max_file_mb(10).is_ok());
        assert!(validate_rag_max_file_mb(50).is_ok());
    }

    /// `rag_max_file_bytes` is the one place an invalid persisted value
    /// actually becomes a byte limit — it must fall back to the default
    /// rather than honor an out-of-range hand-edited config.toml, since a
    /// single oversized cap risks exhausting memory during extraction.
    #[test]
    fn rag_max_file_bytes_falls_back_to_default_when_configured_value_is_invalid() {
        let mut config = CanopyConfig {
            rag_max_file_mb: RAG_MAX_FILE_MB_CEILING + 50,
            ..Default::default()
        };
        assert_eq!(config.rag_max_file_bytes(), 10 * 1024 * 1024);

        config.rag_max_file_mb = 0;
        assert_eq!(config.rag_max_file_bytes(), 10 * 1024 * 1024);
    }

    #[test]
    fn models_config_defaults_to_24h_catalog_and_1h_native_ttl() {
        let config = ModelsConfig::default();
        assert_eq!(config.catalog_ttl_minutes, 24 * 60);
        assert_eq!(config.native_ttl_minutes, 60);
        assert_eq!(
            config.catalog_ttl(),
            std::time::Duration::from_secs(24 * 60 * 60)
        );
        assert_eq!(config.native_ttl(), std::time::Duration::from_secs(60 * 60));
    }

    #[test]
    fn models_ttl_defaults_when_absent_from_config_toml() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");
        std::fs::create_dir_all(&canopy_dir).unwrap();
        // Simulates a config written before the `[models]` table existed.
        let toml = r#"embeddings_model = "intfloat/multilingual-e5-base""#;
        std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert_eq!(loaded.models.catalog_ttl_minutes, 24 * 60);
        assert_eq!(loaded.models.native_ttl_minutes, 60);
    }

    #[test]
    fn models_ttl_round_trips_via_config_toml() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");
        std::fs::create_dir_all(&canopy_dir).unwrap();

        let config = CanopyConfig {
            models: ModelsConfig {
                catalog_ttl_minutes: 120,
                native_ttl_minutes: 5,
            },
            ..Default::default()
        };
        config.save_for_tests(&canopy_dir).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert_eq!(loaded.models.catalog_ttl_minutes, 120);
        assert_eq!(loaded.models.native_ttl_minutes, 5);
        assert_eq!(
            loaded.models.catalog_ttl(),
            std::time::Duration::from_secs(120 * 60)
        );
    }

    #[test]
    fn models_ttl_floors_a_zero_configured_value_at_one_minute() {
        let config = ModelsConfig {
            catalog_ttl_minutes: 0,
            native_ttl_minutes: 0,
        };
        assert_eq!(config.catalog_ttl(), std::time::Duration::from_secs(60));
        assert_eq!(config.native_ttl(), std::time::Duration::from_secs(60));
    }

    #[test]
    fn test_theme_round_trips_via_config_toml() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");

        let config = CanopyConfig {
            theme: "modern".to_string(),
            ..CanopyConfig::default()
        };
        config.save_for_tests(&canopy_dir).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert_eq!(loaded.theme, "modern");
    }

    #[test]
    fn test_save_and_load() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");

        let mut config = CanopyConfig::default();
        config.mark_configured();
        config.mcp_filesystem_root = "/custom/path".to_string();
        config.temperature_unit = TemperatureUnit::Fahrenheit;
        config.embeddings_model = "custom-embed".to_string();
        config.similarity_threshold = 0.35;
        config.rag_personal_dirs = vec!["/rag/home".to_string(), "/rag/docs".to_string()];

        config.save_for_tests(&canopy_dir).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert!(loaded.is_configured());
        assert_eq!(loaded.mcp_filesystem_root, "/custom/path");
        assert_eq!(loaded.temperature_unit, TemperatureUnit::Fahrenheit);
        assert_eq!(loaded.embeddings_model, "custom-embed");
        assert_eq!(loaded.rag_personal_dirs, vec!["/rag/home", "/rag/docs"]);
        // CM51 removed `projects_root`; it must never come back.
        let text = std::fs::read_to_string(canopy_dir.join("config.toml")).unwrap();
        assert!(!text.contains("projects_root"), "{text}");
    }

    #[test]
    fn test_legacy_rag_personal_root_migration() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");
        std::fs::create_dir_all(&canopy_dir).unwrap();
        // Write a config with the old single-root field.
        let toml = r#"rag_personal_root = "/old/rag""#;
        std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert_eq!(loaded.rag_personal_dirs, vec!["/old/rag"]);
    }

    #[test]
    fn test_config_without_idle_unload_field_uses_default() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");
        std::fs::create_dir_all(&canopy_dir).unwrap();
        // Simulates a config written before `embeddings_idle_unload_secs` existed.
        let toml = r#"embeddings_model = "intfloat/multilingual-e5-base""#;
        std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert_eq!(loaded.embeddings_idle_unload_secs, 600);
    }

    #[test]
    fn test_config_without_ensemble_cap_field_uses_default_of_four() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");
        std::fs::create_dir_all(&canopy_dir).unwrap();
        // Simulates a config written before `ensemble_concurrency_cap` existed.
        let toml = r#"embeddings_model = "intfloat/multilingual-e5-base""#;
        std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert_eq!(loaded.ensemble_concurrency_cap, 4);
    }

    #[test]
    fn test_config_without_clean_section_uses_default_retention_of_seven_days() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");
        std::fs::create_dir_all(&canopy_dir).unwrap();
        // Simulates a config written before the `[clean]` table existed.
        let toml = r#"embeddings_model = "intfloat/multilingual-e5-base""#;
        std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert_eq!(loaded.clean.retention_days, 7);
    }

    #[test]
    fn test_clean_retention_days_round_trips_via_config_toml() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");
        std::fs::create_dir_all(&canopy_dir).unwrap();
        let toml = "[clean]\nretention_days = 3\n";
        std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert_eq!(loaded.clean.retention_days, 3);
    }

    #[test]
    fn test_default_skills_config_has_one_source_and_15min_ttl() {
        let config = CanopyConfig::default();
        assert_eq!(config.skills.sources.len(), 1);
        assert_eq!(
            config.skills.sources[0].url,
            "https://github.com/UniverLab/skills"
        );
        assert_eq!(config.skills.sources[0].git_ref, None);
        assert_eq!(config.skills.ttl_minutes, 15);
    }

    #[test]
    fn test_skills_config_round_trips_via_config_toml() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");
        let config = CanopyConfig {
            skills: SkillsConfig {
                sources: vec![
                    SkillSourceConfig {
                        url: "https://example.com/skills-a".to_string(),
                        git_ref: None,
                    },
                    SkillSourceConfig {
                        url: "https://example.com/skills-b".to_string(),
                        git_ref: Some("v2".to_string()),
                    },
                ],
                ttl_minutes: 30,
            },
            ..CanopyConfig::default()
        };
        config.save_for_tests(&canopy_dir).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert_eq!(loaded.skills.sources.len(), 2);
        assert_eq!(loaded.skills.sources[1].git_ref.as_deref(), Some("v2"));
        assert_eq!(loaded.skills.ttl_minutes, 30);
    }

    #[test]
    fn test_config_without_skills_section_uses_default_source() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");
        std::fs::create_dir_all(&canopy_dir).unwrap();
        let toml = r#"embeddings_model = "intfloat/multilingual-e5-base""#;
        std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert_eq!(loaded.skills.sources.len(), 1);
        assert_eq!(loaded.skills.ttl_minutes, 15);
    }

    #[test]
    fn test_ensemble_concurrency_cap_round_trips() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");

        let config = CanopyConfig {
            ensemble_concurrency_cap: 8,
            ..CanopyConfig::default()
        };
        config.save_for_tests(&canopy_dir).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert_eq!(loaded.ensemble_concurrency_cap, 8);
    }

    #[test]
    fn test_spec_attempt_limit_round_trips() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");

        let config = CanopyConfig {
            spec_attempt_limit: 5,
            ..CanopyConfig::default()
        };
        config.save_for_tests(&canopy_dir).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert_eq!(loaded.spec_attempt_limit, 5);
    }

    #[test]
    fn test_spec_attempt_limit_defaults_to_three() {
        assert_eq!(CanopyConfig::default().spec_attempt_limit, 3);
    }

    #[test]
    fn test_load_missing_returns_default() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");

        let config = CanopyConfig::load(&canopy_dir);
        assert!(!config.is_configured());
        assert!(config.clis.is_empty());
    }

    #[test]
    fn test_get_cli() {
        let mut config = CanopyConfig::default();
        config.clis.push(CliConfig {
            name: "opencode".to_string(),
            binary: "opencode".to_string(),
            ..Default::default()
        });

        assert!(config.get_cli("opencode").is_some());
        assert!(config.get_cli("nonexistent").is_none());
    }

    #[test]
    fn announcements_enabled_defaults_to_false() {
        let config = CanopyConfig::default();
        assert!(!config.announcements_enabled);
    }

    #[test]
    fn fresh_install_without_config_leaves_announcements_off() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");
        std::fs::create_dir_all(&canopy_dir).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert!(
            !loaded.announcements_enabled,
            "a fresh install without a terminal, or any config that never recorded an answer, keeps announcements off"
        );
    }

    #[test]
    fn announcements_enabled_round_trips_via_config_toml() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");
        std::fs::create_dir_all(&canopy_dir).unwrap();

        let config = CanopyConfig {
            announcements_enabled: true,
            ..CanopyConfig::default()
        };
        config.save_for_tests(&canopy_dir).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert!(loaded.announcements_enabled);
    }

    #[test]
    fn announcements_enabled_false_round_trips_via_config_toml() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");
        std::fs::create_dir_all(&canopy_dir).unwrap();

        let config = CanopyConfig {
            announcements_enabled: false,
            ..CanopyConfig::default()
        };
        config.save_for_tests(&canopy_dir).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert!(!loaded.announcements_enabled);
    }

    #[test]
    fn config_without_announcements_field_defaults_to_false() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");
        std::fs::create_dir_all(&canopy_dir).unwrap();
        let toml = r#"embeddings_model = "intfloat/multilingual-e5-base""#;
        std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert!(!loaded.announcements_enabled);
    }

    #[test]
    fn pinned_panel_face_defaults_to_none_for_automatic_mode() {
        let config = CanopyConfig::default();
        assert_eq!(config.pinned_panel_face, None);
    }

    #[test]
    fn pinned_panel_face_round_trips_via_config_toml() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");
        std::fs::create_dir_all(&canopy_dir).unwrap();

        let config = CanopyConfig {
            pinned_panel_face: Some("knowledge".to_string()),
            ..CanopyConfig::default()
        };
        config.save_for_tests(&canopy_dir).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert_eq!(loaded.pinned_panel_face.as_deref(), Some("knowledge"));
    }

    #[test]
    fn config_without_pinned_panel_face_field_stays_unpinned() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");
        std::fs::create_dir_all(&canopy_dir).unwrap();
        let toml = r#"embeddings_model = "intfloat/multilingual-e5-base""#;
        std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert_eq!(loaded.pinned_panel_face, None);
    }

    #[test]
    fn test_cli_names() {
        let mut config = CanopyConfig::default();
        config.clis.push(CliConfig {
            name: "opencode".to_string(),
            ..Default::default()
        });
        config.clis.push(CliConfig {
            name: "kiro".to_string(),
            ..Default::default()
        });

        let names = config.cli_names();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"opencode"));
        assert!(names.contains(&"kiro"));
    }

    #[test]
    fn remote_defaults_carry_device_flow_client_id() {
        let remote = RemoteConfig::default();
        assert!(!remote.enabled);
        assert_eq!(remote.relay_url, "https://remote.univerlab.org");
        assert_eq!(remote.github_client_id, "Ov23liVCfE58kUb3ssDy");
        assert_eq!(remote.host_label, "");

        // A config predating the `[remote]` table still gets these.
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");
        std::fs::create_dir_all(&canopy_dir).unwrap();
        let toml = r#"embeddings_model = "intfloat/multilingual-e5-base""#;
        std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();
        let loaded = CanopyConfig::load(&canopy_dir);
        assert_eq!(loaded.remote.github_client_id, "Ov23liVCfE58kUb3ssDy");
        assert!(!loaded.remote.enabled);
    }

    #[test]
    fn remote_stun_fallback_defaults_to_empty() {
        assert_eq!(RemoteConfig::default().stun_fallback, "");
        assert_eq!(CanopyConfig::default().remote.stun_fallback, "");
    }

    #[test]
    fn remote_section_round_trips_via_config_toml() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");

        let config = CanopyConfig {
            remote: RemoteConfig {
                enabled: true,
                relay_url: "https://relay.example".to_string(),
                github_client_id: "custom-id".to_string(),
                host_label: "home-server".to_string(),
                shelf_max_file_mb: 20,
                stun_fallback: "stun:custom.example:3478".to_string(),
            },
            ..CanopyConfig::default()
        };
        config.save_for_tests(&canopy_dir).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert!(loaded.remote.enabled);
        assert_eq!(loaded.remote.relay_url, "https://relay.example");
        assert_eq!(loaded.remote.github_client_id, "custom-id");
        assert_eq!(loaded.remote.host_label, "home-server");
        assert_eq!(loaded.remote.stun_fallback, "stun:custom.example:3478");
    }

    #[test]
    fn calendar_feeds_parse_with_default_refresh_minutes() {
        let dir = TempDir::new().unwrap();
        let canopy_dir = dir.path().join(".canopy");
        std::fs::create_dir_all(&canopy_dir).unwrap();
        let toml = r#"
[[calendar.feeds]]
name = "Work"
source = "https://example.com/work.ics"

[[calendar.feeds]]
name = "Local"
source = "/tmp/local.ics"
refresh_minutes = 30
"#;
        std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

        let loaded = CanopyConfig::load(&canopy_dir);
        assert_eq!(loaded.calendar.feeds.len(), 2);
        assert_eq!(loaded.calendar.feeds[0].name, "Work");
        assert_eq!(loaded.calendar.feeds[0].refresh_minutes, 15);
        assert_eq!(loaded.calendar.feeds[1].name, "Local");
        assert_eq!(loaded.calendar.feeds[1].refresh_minutes, 30);
    }
}
