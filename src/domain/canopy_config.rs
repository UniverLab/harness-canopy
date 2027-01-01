//! Unified canopy configuration (`~/.canopy/config.toml`).

use serde::{Deserialize, Serialize};
use std::path::Path;

pub use super::animations_mode::AnimationsMode;
use super::cli_config::CliConfig;
use super::daemon_config::DaemonConfig;
pub use super::remote_config::RemoteConfig;
use super::settings;

mod internal_model;
mod internal_model_resolve;
pub use internal_model::{
    canonical_capability, InternalModelConfig, Source, CAP_GARDENER, CAP_GARDENER_REVIEW, CAP_HELP,
    CAP_SPEC_REVIEW, DEFAULT_TIMEOUT_SECS, MAX_TIMEOUT_SECS, MIN_PASS_RANGE, MODE_ENSEMBLE,
    MODE_ROTATE, SUPPORTED_CAPABILITIES,
};
mod spec_review;
pub use spec_review::SpecReviewConfig;
mod gardener;
pub use gardener::GardenerConfig;
mod maintenance;
pub use maintenance::MaintenanceConfig;
mod retention;
pub use retention::{CleanConfig, RetentionConfig};
mod runtime;
pub use runtime::{
    ActivityConfig, AgentsConfig, GraphsConfig, NotificationsConfig, SchedulerConfig, UpdateConfig,
};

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

    /// `[internal_model]` unified target for internal agents, with
    /// per-capability overrides. Optional: when absent, every capability
    /// falls through to the legacy `[spec_review]` and `[gardener]` keys.
    #[serde(default)]
    pub internal_model: InternalModelConfig,

    /// `[gardener]` settings for the intelligence gardener.
    #[serde(default)]
    pub gardener: GardenerConfig,

    /// `[maintenance]` settings for the Intelligence maintenance pipeline.
    #[serde(default)]
    pub maintenance: MaintenanceConfig,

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

    /// `[project]` settings for the project registry health check.
    #[serde(default)]
    pub project: ProjectConfig,

    /// `[shelf]` settings for the session shelf's owner review.
    #[serde(default)]
    pub shelf: ShelfConfig,
}

/// Settings for the session shelf, read from the `[shelf]` table in
/// `config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShelfConfig {
    /// Whether comments and decisions on a session's shelf files reach the
    /// sending session as one batched message. On by default; the review
    /// itself is kept and readable with `shelf` `feedback` all the same.
    #[serde(default = "default_shelf_feedback_notice")]
    pub feedback_notice: bool,
}

impl Default for ShelfConfig {
    fn default() -> Self {
        Self {
            feedback_notice: default_shelf_feedback_notice(),
        }
    }
}

fn default_shelf_feedback_notice() -> bool {
    true
}

/// Settings for the project registry, read from the `[project]` table in
/// `config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProjectConfig {
    /// Extra roots whose direct children are searched (non-recursively) for
    /// a same-basename `.git` directory when a registered project goes
    /// missing. Empty by default: only the former parent is searched.
    #[serde(default)]
    pub scan_roots: Vec<String>,
}

pub use super::ics::{CalendarConfig, CalendarFeedConfig};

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
    /// Whether the automatic Intelligence maintenance pass is on. A
    /// `maintenance.enabled` written in `config.toml` decides alone and
    /// `gardener.enabled` is ignored. When it is not written, the retired
    /// `gardener.enabled` decides: `false` keeps the pass off.
    pub fn maintenance_pass_enabled(&self) -> bool {
        if self.maintenance.enabled_written {
            self.maintenance.enabled
        } else {
            self.gardener.enabled
        }
    }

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
            internal_model: InternalModelConfig::default(),
            gardener: GardenerConfig::default(),
            maintenance: MaintenanceConfig::default(),
            agents: AgentsConfig::default(),
            activity: ActivityConfig::default(),
            update: UpdateConfig::default(),
            notifications: NotificationsConfig::default(),
            tui: TuiConfig::default(),
            remote: RemoteConfig::default(),
            daemon: DaemonConfig::default(),
            calendar: CalendarConfig::default(),
            project: ProjectConfig::default(),
            shelf: ShelfConfig::default(),
        }
    }
}

#[cfg(test)]
#[path = "canopy_config_tests.rs"]
mod tests;
