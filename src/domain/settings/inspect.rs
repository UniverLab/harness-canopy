//! CM51: reading the effective settings — what the file, the environment and
//! the registry together say a setting is right now.
//!
//! Nothing here writes anything.

use std::path::Path;

use serde::{Serialize, Serializer};
use toml_edit::{DocumentMut, Item, Value};

use super::{Apply, Source};
use crate::domain::canopy_config::{CanopyConfig, TemperatureUnit};

/// The status of one setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Ok,
    /// The file holds a value this setting cannot take; the previous
    /// effective value is still in force.
    Invalid(String),
    /// The file's value for a `RestartDaemon` setting differs from the one
    /// the running daemon loaded.
    PendingRestart,
    /// A key in the file that no setting declares. Never removed.
    Unknown,
}

impl Status {
    pub fn label(&self) -> String {
        match self {
            Status::Ok => "ok".to_string(),
            Status::Invalid(reason) => format!("invalid: {reason}"),
            Status::PendingRestart => "pending_restart".to_string(),
            Status::Unknown => "unknown".to_string(),
        }
    }
}

impl Serialize for Status {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.label())
    }
}

/// One setting as reported by `config list`.
#[derive(Debug, Clone, Serialize)]
pub struct Row {
    pub key: String,
    pub group: String,
    pub kind: String,
    pub description: String,
    pub default: String,
    pub effective: String,
    pub source: Source,
    /// Where an `internal_model.*` value comes from (`exception`, `default`,
    /// `legacy:<key>` or `builtin`); absent for every other setting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    pub apply: String,
    pub status: Status,
}

/// A key in the file that could not be used as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub key: String,
    pub reason: String,
}

/// List every setting, optionally filtered to one group label.
pub fn list(canopy_dir: &Path, group: Option<&str>) -> Vec<Row> {
    list_with_snapshot(canopy_dir, group, super::running_snapshot())
}

/// `list`, with the running daemon's startup snapshot injected — the form
/// tests use, so no process-wide state is needed. The environment is read
/// from the process.
pub fn list_with_snapshot(
    canopy_dir: &Path,
    group: Option<&str>,
    snapshot: Option<&CanopyConfig>,
) -> Vec<Row> {
    list_with_env(canopy_dir, group, snapshot, &|key| std::env::var(key).ok())
}

/// `list`, with the environment lookup injected as well: the same closure
/// drives `apply_env_overrides` and the `source` column, so a row can never
/// say `env` for a value that was not applied (D1).
pub fn list_with_env(
    canopy_dir: &Path,
    group: Option<&str>,
    snapshot: Option<&CanopyConfig>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Vec<Row> {
    let prev = snapshot
        .cloned()
        .unwrap_or_else(|| CanopyConfig::load(canopy_dir));
    let text = std::fs::read_to_string(canopy_dir.join("config.toml")).unwrap_or_default();
    let (mut effective, problems) = effective_after_hand_edit(&prev, &text);
    super::apply_env_overrides(&mut effective, env);
    let doc: Option<DocumentMut> = text.parse().ok();

    let mut rows: Vec<Row> = Vec::new();
    for def in super::all_settings() {
        if let Some(filter) = group {
            if def.group.label() != filter {
                continue;
            }
        }
        let raw = doc.as_ref().and_then(|doc| {
            super::writer::read_dotted(doc, &super::registry_internal::toml_path(def.key))
        });
        let status = match problems.iter().find(|problem| problem.key == def.key) {
            Some(problem) => Status::Invalid(problem.reason.clone()),
            None => status_for(def.apply, &effective, snapshot, def.key),
        };
        let origin = super::inspect_internal::origin_for(&effective, def.key);
        // An exception set under an alias (`adversarial_reviewer`) lives at a
        // TOML path `toml_path` does not name, so `raw` misses it; the origin
        // still proves the file carries the value.
        let in_file = raw.is_some() || origin.as_deref() == Some("exception");
        let source = if super::env_override_applies(def.key, env) {
            Source::Env
        } else if in_file {
            Source::File
        } else {
            Source::Default
        };
        rows.push(Row {
            key: def.key.to_string(),
            group: def.group.label().to_string(),
            kind: def.kind_label(),
            description: def.description.to_string(),
            default: def.default_display(),
            effective: config_value(&effective, def.key).to_string(),
            source,
            origin,
            apply: super::action_for(def.apply).to_string(),
            status,
        });
    }

    if group.is_none() {
        // A file that will not parse has no per-key statuses to show, so it
        // gets one row of its own — `config list` and `canopy doctor` would
        // otherwise report the previous values as if nothing were wrong.
        if let Some(problem) = problems.iter().find(|problem| problem.key == "*") {
            rows.insert(
                0,
                Row {
                    key: "config.toml".to_string(),
                    group: String::new(),
                    kind: "file".to_string(),
                    description: String::new(),
                    default: String::new(),
                    effective: String::new(),
                    source: Source::File,
                    origin: None,
                    apply: String::new(),
                    status: Status::Invalid(problem.reason.clone()),
                },
            );
        }
        for (key, rendered) in unknown_leaves(doc.as_ref()) {
            rows.push(Row {
                key,
                group: String::new(),
                kind: "unknown".to_string(),
                description: String::new(),
                default: String::new(),
                effective: rendered,
                source: Source::File,
                origin: None,
                apply: String::new(),
                status: Status::Unknown,
            });
        }
    }
    rows
}

fn status_for(
    apply: Apply,
    effective: &CanopyConfig,
    snapshot: Option<&CanopyConfig>,
    key: &str,
) -> Status {
    if apply != Apply::RestartDaemon {
        return Status::Ok;
    }
    // D12: `pending_restart` is the file's effective value differing from
    // the one the daemon loaded — whether the key was changed in the file
    // or removed from it (the effective value then falls back to the
    // default, while the daemon keeps running the old one).
    let Some(snapshot) = snapshot else {
        return Status::Ok;
    };
    if config_value(snapshot, key).to_string() == config_value(effective, key).to_string() {
        return Status::Ok;
    }
    Status::PendingRestart
}

/// The config a hand-edited file yields, keeping the previous effective
/// value for every key whose new value is invalid.
pub fn effective_after_hand_edit(
    prev: &CanopyConfig,
    file_text: &str,
) -> (CanopyConfig, Vec<Problem>) {
    let mut doc: DocumentMut = match file_text.parse() {
        Ok(doc) => doc,
        Err(error) => {
            return (
                prev.clone(),
                vec![Problem {
                    key: "*".to_string(),
                    reason: error.to_string(),
                }],
            )
        }
    };

    let mut problems = Vec::new();
    for def in super::all_settings() {
        let Some(raw) = super::writer::read_dotted(&doc, def.key) else {
            continue;
        };
        if let Err(reason) = super::validate::validate_value(def, &raw) {
            problems.push(Problem {
                key: def.key.to_string(),
                reason,
            });
            super::writer::set_dotted(&mut doc, def.key, Some(config_value(prev, def.key)));
        }
    }

    match toml::from_str::<CanopyConfig>(&doc.to_string()) {
        Ok(mut config) => {
            // The same whole-section check `CanopyConfig::load` runs: a
            // hand-edited `[internal_model]` value the registry kinds cannot
            // see (a bad `mode`, an out-of-range `min_pass`, an alias pair)
            // faults the file there, so it must fault here too — the
            // per-key loop above never reaches `overrides.<cap>` leaves.
            if let Err(reason) = super::validate::validate_internal_model(&config) {
                problems.push(Problem {
                    key: "*".to_string(),
                    reason,
                });
                return (prev.clone(), problems);
            }
            // The legacy single-root migration `load` performs.
            if config.rag_personal_dirs.is_empty() && !config.rag_personal_root.is_empty() {
                config
                    .rag_personal_dirs
                    .push(config.rag_personal_root.clone());
            }
            (config, problems)
        }
        Err(error) => {
            // Valid TOML that is not a canopy config (a wrong type in a key
            // no validator reaches): everything falls back to `prev`, and
            // that has to be visible rather than silent.
            problems.push(Problem {
                key: "*".to_string(),
                reason: error.to_string(),
            });
            (prev.clone(), problems)
        }
    }
}

/// Registry keys whose effective value differs between two configs.
pub fn diff_keys(before: &CanopyConfig, after: &CanopyConfig) -> Vec<String> {
    super::all_settings()
        .filter(|def| {
            config_value(before, def.key).to_string() != config_value(after, def.key).to_string()
        })
        .map(|def| def.key.to_string())
        .collect()
}

/// The value of a key that belongs to one config section, or `None`.
fn section_value(config: &CanopyConfig, key: &str) -> Option<Value> {
    if key.starts_with("gardener.") {
        return Some(gardener_value(&config.gardener, key));
    }
    if key.starts_with("maintenance.") {
        return Some(maintenance_value(&config.maintenance, key));
    }
    if key.starts_with("internal_model.") {
        return super::inspect_internal::value_for(config, key);
    }
    spec_review_override_value(&config.spec_review.crew_override, key)
}

/// The typed field behind a registry key.
pub fn config_value(config: &CanopyConfig, key: &str) -> Value {
    if let Some(value) = section_value(config, key) {
        return value;
    }
    match key {
        "mcp_filesystem_root" => Value::from(config.mcp_filesystem_root.clone()),
        "temperature_unit" => temperature_unit_value(&config.temperature_unit),
        "embeddings_model" => Value::from(config.embeddings_model.clone()),
        // Through its own shortest round-trip form: `as f64` would widen the
        // f32 bits (0.42 → 0.41999998688697815), and the wizard writes this
        // rendering straight into config.toml.
        "similarity_threshold" => Value::from(
            config
                .similarity_threshold
                .to_string()
                .parse::<f64>()
                .unwrap_or(config.similarity_threshold as f64),
        ),
        "rag_personal_dirs" => rag_dirs_value(&config.rag_personal_dirs),
        "project.scan_roots" => rag_dirs_value(&config.project.scan_roots),
        "rag_personal_root" => Value::from(config.rag_personal_root.clone()),
        "embeddings_idle_unload_secs" => Value::from(config.embeddings_idle_unload_secs as i64),
        "ensemble_concurrency_cap" => Value::from(config.ensemble_concurrency_cap as i64),
        "spec_attempt_limit" => Value::from(config.spec_attempt_limit as i64),
        "spec_review.enabled" => Value::from(config.spec_review.enabled),
        "spec_review.crew" => Value::from(config.spec_review.crew.clone()),
        "spec_review.platform" => Value::from(config.spec_review.platform.clone()),
        "spec_review.model" => Value::from(config.spec_review.model.clone()),
        "spec_review.max_parallel" => Value::from(config.spec_review.max_parallel as i64),
        "spec_review.timeout_seconds" => Value::from(config.spec_review.timeout_seconds as i64),
        "clean.retention_days" => Value::from(config.clean.retention_days as i64),
        "retention.graph_runs_days" => Value::from(config.retention.graph_runs_days as i64),
        "graph_event_retention_days" => Value::from(config.graph_event_retention_days as i64),
        "metrics_retention_days" => Value::from(config.metrics_retention_days as i64),
        "skills.sources" => {
            Value::from(toml::to_string(&config.skills.sources).unwrap_or_else(|_| String::new()))
        }
        "skills.ttl_minutes" => Value::from(config.skills.ttl_minutes as i64),
        "models.catalog_ttl_minutes" => Value::from(config.models.catalog_ttl_minutes as i64),
        "models.native_ttl_minutes" => Value::from(config.models.native_ttl_minutes as i64),
        "theme" => Value::from(config.theme.clone()),
        "rag_max_file_mb" => Value::from(config.rag_max_file_mb as i64),
        "rag_vector_cache_entries" => Value::from(config.rag_vector_cache_entries as i64),
        "announcements_enabled" => Value::from(config.announcements_enabled),
        "pinned_panel_face" => Value::from(
            config
                .pinned_panel_face
                .clone()
                .unwrap_or_else(|| "auto".to_string()),
        ),
        "activity_panel_width" => Value::from(config.activity_panel_width as i64),
        "scheduler.retry_enabled"
        | "scheduler.retry_delay_minutes"
        | "scheduler.retry_max"
        | "scheduler.delivery_merge_window_s"
        | "scheduler.max_hold_s"
        | "scheduler.pre_escape_quiet_s" => scheduler_value(&config.scheduler, key),
        "graphs.max_iterations_per_node"
        | "graphs.infra_retry_limit"
        | "graphs.infra_crash_max_seconds"
        | "graphs.infra_backoff_seconds"
        | "graphs.straggler_timeout_minutes"
        | "graphs.ensemble_max_members_parallel"
        | "graphs.ensemble_max_members_sequential"
        | "graphs.check_output_max_kib"
        | "graphs.verdict_grace_seconds"
        | "graphs.catalogue_url" => graphs_value(&config.graphs, key),
        "agents.probe_timeout_seconds" => Value::from(config.agents.probe_timeout_seconds as i64),
        "clean.reclaim_min_deleted_rows" => {
            Value::from(config.clean.reclaim_min_deleted_rows as i64)
        }
        "activity.retention_per_workdir" => {
            Value::from(config.activity.retention_per_workdir as i64)
        }
        "update.check_enabled" => Value::from(config.update.check_enabled),
        "update.check_interval_hours" => Value::from(config.update.check_interval_hours as i64),
        "notifications.enabled" => Value::from(config.notifications.enabled),
        "shelf.feedback_notice" => Value::from(config.shelf.feedback_notice),
        "tui.datetime_format"
        | "tui.time_format"
        | "tui.panel_dwell_seconds"
        | "tui.brians_brain"
        | "tui.atmosphere"
        | "tui.scroll_step"
        | "tui.page_step"
        | "tui.animations" => tui_value(&config.tui, key),
        key if key.starts_with("remote.") => remote_value(&config.remote, key),
        "daemon.cpu_quota_percent" => Value::from(config.daemon.cpu_quota_percent as i64),
        "calendar.feeds" => {
            Value::from(toml::to_string(&config.calendar.feeds).unwrap_or_else(|_| String::new()))
        }
        _ => Value::from(String::new()),
    }
}

/// Rendered `[remote]` value for `config list`, by registry key.
fn remote_value(remote: &crate::domain::canopy_config::RemoteConfig, key: &str) -> Value {
    match key {
        "remote.enabled" => Value::from(remote.enabled),
        "remote.relay_url" => Value::from(remote.relay_url.clone()),
        "remote.github_client_id" => Value::from(remote.github_client_id.clone()),
        "remote.host_label" => Value::from(remote.host_label.clone()),
        "remote.shelf_max_file_mb" => Value::from(remote.shelf_max_file_mb as i64),
        "remote.stun_fallback" => Value::from(remote.stun_fallback.clone()),
        "remote.mcp_autoconnect" => Value::from(remote.mcp_autoconnect),
        "remote.transcribe_command" => rag_dirs_value(&remote.transcribe_command),
        "remote.mcp_oauth" => rag_dirs_value(&remote.mcp_oauth),
        _ => Value::from(String::new()),
    }
}

/// Rendered `[graphs]` value for `config list`, by registry key.
fn graphs_value(graphs: &crate::domain::canopy_config::GraphsConfig, key: &str) -> Value {
    match key {
        "graphs.max_iterations_per_node" => Value::from(graphs.max_iterations_per_node as i64),
        "graphs.infra_retry_limit" => Value::from(graphs.infra_retry_limit as i64),
        "graphs.infra_crash_max_seconds" => Value::from(graphs.infra_crash_max_seconds as i64),
        "graphs.infra_backoff_seconds" => Value::from(graphs.infra_backoff_seconds as i64),
        "graphs.straggler_timeout_minutes" => Value::from(graphs.straggler_timeout_minutes as i64),
        "graphs.ensemble_max_members_parallel" => {
            Value::from(graphs.ensemble_max_members_parallel as i64)
        }
        "graphs.ensemble_max_members_sequential" => {
            Value::from(graphs.ensemble_max_members_sequential as i64)
        }
        "graphs.check_output_max_kib" => Value::from(graphs.check_output_max_kib as i64),
        "graphs.verdict_grace_seconds" => Value::from(graphs.verdict_grace_seconds as i64),
        "graphs.catalogue_url" => Value::from(graphs.catalogue_url.clone()),
        _ => Value::from(String::new()),
    }
}

/// Rendered `[tui]` value for `config list`, by registry key.
fn tui_value(tui: &crate::domain::canopy_config::TuiConfig, key: &str) -> Value {
    match key {
        "tui.datetime_format" => Value::from(tui.datetime_format.clone()),
        "tui.time_format" => Value::from(tui.time_format.clone()),
        "tui.panel_dwell_seconds" => Value::from(tui.panel_dwell_seconds as i64),
        "tui.brians_brain" => Value::from(tui.brians_brain),
        "tui.atmosphere" => Value::from(tui.atmosphere),
        "tui.scroll_step" => Value::from(tui.scroll_step as i64),
        "tui.page_step" => Value::from(tui.page_step as i64),
        "tui.animations" => Value::from(tui.animations.as_str()),
        _ => Value::from(String::new()),
    }
}

/// Rendered string list (`rag_personal_dirs`, `project.scan_roots`, the `[remote]` lists) for `config list`.
fn rag_dirs_value(dirs: &[String]) -> Value {
    let mut array = toml_edit::Array::new();
    for dir in dirs {
        array.push(dir.clone());
    }
    Value::Array(array)
}

/// Rendered `[gardener]` value for `config list`, by registry key.
/// The TUI temperature unit as its config string.
fn temperature_unit_value(unit: &TemperatureUnit) -> Value {
    Value::from(
        match unit {
            TemperatureUnit::Celsius => "celsius",
            TemperatureUnit::Fahrenheit => "fahrenheit",
        }
        .to_string(),
    )
}

/// The `spec_review.crew_override.*` leaves behind the registry's dotted
/// keys. `None` for any other key.
fn spec_review_override_value(ov: &crate::domain::crews::CrewOverride, key: &str) -> Option<Value> {
    match key {
        "spec_review.crew_override.model" => Some(Value::from(ov.model.clone())),
        "spec_review.crew_override.timeout_minutes" => {
            Some(Value::from(ov.timeout_minutes.unwrap_or(0)))
        }
        "spec_review.crew_override.infra_retry_limit" => {
            Some(Value::from(ov.infra_retry_limit.unwrap_or(0)))
        }
        "spec_review.crew_override.infra_crash_max_seconds" => {
            Some(Value::from(ov.infra_crash_max_seconds.unwrap_or(0)))
        }
        "spec_review.crew_override.infra_backoff_seconds" => {
            Some(Value::from(ov.infra_backoff_seconds.unwrap_or(0)))
        }
        _ => None,
    }
}

fn maintenance_value(
    maintenance: &crate::domain::canopy_config::MaintenanceConfig,
    key: &str,
) -> Value {
    match key {
        "maintenance.enabled" => Value::from(maintenance.enabled),
        "maintenance.volume_threshold" => Value::from(i64::from(maintenance.volume_threshold)),
        _ => Value::from(String::new()),
    }
}

fn gardener_value(gardener: &crate::domain::canopy_config::GardenerConfig, key: &str) -> Value {
    match key {
        "gardener.enabled" => Value::from(gardener.enabled),
        "gardener.threshold" => Value::from(gardener.threshold as i64),
        "gardener.interval_days" => Value::from(gardener.interval_days as i64),
        "gardener.crew" => Value::from(gardener.crew.clone()),
        "gardener.platform" => Value::from(gardener.platform.clone()),
        "gardener.model" => Value::from(gardener.model.clone()),
        "gardener.timeout_seconds" => Value::from(gardener.timeout_seconds as i64),
        "gardener.crew_override.model" => Value::from(gardener.crew_override.model.clone()),
        "gardener.crew_override.timeout_minutes" => {
            Value::from(gardener.crew_override.timeout_minutes.unwrap_or(0))
        }
        "gardener.crew_override.infra_retry_limit" => {
            Value::from(gardener.crew_override.infra_retry_limit.unwrap_or(0))
        }
        "gardener.crew_override.infra_crash_max_seconds" => {
            Value::from(gardener.crew_override.infra_crash_max_seconds.unwrap_or(0))
        }
        "gardener.crew_override.infra_backoff_seconds" => {
            Value::from(gardener.crew_override.infra_backoff_seconds.unwrap_or(0))
        }
        _ => Value::from(String::new()),
    }
}

/// Rendered `[scheduler]` value for `config list`, by registry key.
fn scheduler_value(scheduler: &crate::domain::canopy_config::SchedulerConfig, key: &str) -> Value {
    match key {
        "scheduler.retry_enabled" => Value::from(scheduler.retry_enabled),
        "scheduler.retry_delay_minutes" => Value::from(scheduler.retry_delay_minutes as i64),
        "scheduler.retry_max" => Value::from(scheduler.retry_max as i64),
        "scheduler.delivery_merge_window_s" => {
            Value::from(scheduler.delivery_merge_window_s as i64)
        }
        "scheduler.max_hold_s" => Value::from(scheduler.max_hold_s as i64),
        "scheduler.pre_escape_quiet_s" => Value::from(scheduler.pre_escape_quiet_s as i64),
        // Unreachable: the caller only routes the `[scheduler]` keys above
        // here. Mirrors the outer fallback.
        _ => Value::from(String::new()),
    }
}

/// Leaf keys present in the file that no setting declares, with the raw text
/// for display. `clis` and `configured_at` are managed separately.
fn unknown_leaves(doc: Option<&DocumentMut>) -> Vec<(String, String)> {
    let Some(doc) = doc else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for (key, item) in doc.as_table().iter() {
        // FR8: `projects_root` was written by earlier versions; it is retired
        // and must not read as an unknown key.
        if key == "clis" || key == "configured_at" || key == "projects_root" {
            continue;
        }
        walk_leaves(item, key, &mut found);
    }
    found
        .into_iter()
        .filter(|(key, _)| {
            super::find(key).is_none() && !super::registry_internal::is_toml_cap_key(key)
        })
        .collect()
}

fn walk_leaves(item: &Item, prefix: &str, out: &mut Vec<(String, String)>) {
    match item {
        Item::Table(table) => {
            for (key, child) in table.iter() {
                walk_leaves(child, &format!("{prefix}.{key}"), out);
            }
        }
        Item::ArrayOfTables(tables) => {
            out.push((prefix.to_string(), format!("[{} tables]", tables.len())));
        }
        Item::None => {}
        other => out.push((prefix.to_string(), other.to_string().trim().to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::canopy_config::SchedulerConfig;
    use crate::domain::settings::writer;
    use tempfile::TempDir;

    #[test]
    fn hand_edit_invalid_keeps_previous_effective_value() {
        let prev = CanopyConfig {
            spec_attempt_limit: 5,
            ..Default::default()
        };
        let (effective, problems) =
            effective_after_hand_edit(&prev, "spec_attempt_limit = 0\ntheme = \"modern\"\n");
        assert_eq!(effective.spec_attempt_limit, 5);
        assert_eq!(effective.theme, "modern");
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert_eq!(problems[0].key, "spec_attempt_limit");
    }

    /// CM52: a hand edit that sets an invalid chrono format keeps the
    /// previous value (CM51 requirement 4).
    #[test]
    fn hand_edit_invalid_chrono_format_keeps_previous_value() {
        let prev = CanopyConfig {
            tui: crate::domain::canopy_config::TuiConfig {
                datetime_format: "%Y-%m-%d %H:%M".to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        let (effective, problems) =
            effective_after_hand_edit(&prev, "tui.datetime_format = \"%Q\"\n");
        assert_eq!(effective.tui.datetime_format, "%Y-%m-%d %H:%M");
        assert!(
            problems.iter().any(|p| p.key == "tui.datetime_format"),
            "{problems:?}"
        );

        // A valid custom format is accepted and takes effect.
        let (effective, problems) =
            effective_after_hand_edit(&prev, "tui.datetime_format = \"%d/%m/%Y\"\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(effective.tui.datetime_format, "%d/%m/%Y");
    }

    #[test]
    fn hand_edit_unknown_key_reported_and_kept() {
        let dir = TempDir::new().unwrap();
        let original = "theme = \"classic\"\nmade_up_key = 1\n";
        std::fs::write(dir.path().join("config.toml"), original).unwrap();

        let rows = list(dir.path(), None);
        let row = rows
            .iter()
            .find(|row| row.key == "made_up_key")
            .expect("made_up_key is reported");
        assert_eq!(row.status, Status::Unknown);

        let value: Value = "\"modern\"".parse().unwrap();
        writer::write_keys(dir.path(), &[("theme", Some(value))]).unwrap();
        let after = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
        assert!(after.contains("made_up_key = 1"));
    }

    #[test]
    fn retired_projects_root_key_is_not_an_unknown_key() {
        let dir = TempDir::new().unwrap();
        let original = "projects_root = \"/x\"\ntheme = \"classic\"\n";
        std::fs::write(dir.path().join("config.toml"), original).unwrap();

        let rows = list(dir.path(), None);
        assert!(
            rows.iter().all(|row| row.key != "projects_root"),
            "retired key must not be reported as unknown"
        );
    }

    /// The spec review timeout is a `spec_review.*` setting like the rest:
    /// listed under the graphs engine group with its default and effective
    /// value.
    #[test]
    fn spec_review_timeout_is_listed_in_the_engine_group() {
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[spec_review]\nenabled = true\n",
        )
        .unwrap();

        let rows = list_with_snapshot(dir.path(), Some("Graphs & engine"), None);
        let row = rows
            .iter()
            .find(|row| row.key == "spec_review.timeout_seconds")
            .expect("spec_review.timeout_seconds is listed");

        assert_eq!(row.default, "300");
        assert_eq!(row.effective, "300");
        assert_eq!(row.status, Status::Ok);
    }

    #[test]
    fn pending_restart_detection() {
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "ensemble_concurrency_cap = 8\ntemperature_unit = \"fahrenheit\"\n",
        )
        .unwrap();
        let snapshot = CanopyConfig {
            ensemble_concurrency_cap: 4,
            scheduler: SchedulerConfig::default(),
            ..Default::default()
        };

        let rows = list_with_snapshot(dir.path(), None, Some(&snapshot));
        let cap = rows
            .iter()
            .find(|row| row.key == "ensemble_concurrency_cap")
            .unwrap();
        assert_eq!(cap.status, Status::PendingRestart);

        let unit = rows
            .iter()
            .find(|row| row.key == "temperature_unit")
            .unwrap();
        assert_eq!(unit.status, Status::Ok);
        assert_eq!(unit.source, Source::File);
    }

    /// The env override must show in the row's `source`, and only when the
    /// value parses: `apply_env_overrides` ignores an unparseable value, so
    /// the file stays the effective source (plan test 9).
    #[test]
    fn list_reports_source_env_for_an_env_override() {
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[scheduler]\nretry_max = 5\n",
        )
        .unwrap();

        let rows = list_with_env(dir.path(), None, None, &|key| {
            (key == crate::domain::settings::ENV_RETRY_MAX).then(|| "7".to_string())
        });
        let row = rows
            .iter()
            .find(|row| row.key == "scheduler.retry_max")
            .unwrap();
        assert_eq!(row.source, Source::Env);
        assert_eq!(row.effective, "7");

        let rows = list_with_env(dir.path(), None, None, &|key| {
            (key == crate::domain::settings::ENV_RETRY_MAX).then(|| "x".to_string())
        });
        let row = rows
            .iter()
            .find(|row| row.key == "scheduler.retry_max")
            .unwrap();
        assert_eq!(row.source, Source::File);
        assert_eq!(row.effective, "5");
    }

    /// A `RestartDaemon` key the file no longer holds is a pending restart
    /// too: the effective value falls back to the default while the running
    /// daemon keeps the old one.
    #[test]
    fn pending_restart_when_a_restart_only_key_leaves_the_file() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("config.toml"), "theme = \"classic\"\n").unwrap();
        let snapshot = CanopyConfig {
            ensemble_concurrency_cap: 8,
            ..Default::default()
        };

        let rows = list_with_snapshot(dir.path(), None, Some(&snapshot));
        let cap = rows
            .iter()
            .find(|row| row.key == "ensemble_concurrency_cap")
            .unwrap();
        assert_eq!(cap.status, Status::PendingRestart);

        let unit = rows.iter().find(|row| row.key == "theme").unwrap();
        assert_eq!(unit.status, Status::Ok);
    }

    /// A file that will not even parse is reported as one `config.toml` row,
    /// so `config_list` and `canopy doctor` cannot present the previous
    /// values as if nothing were wrong.
    #[test]
    fn a_file_that_will_not_parse_is_reported_as_one_invalid_row() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("config.toml"), "theme = \"classic\n").unwrap();

        let rows = list(dir.path(), None);
        let row = rows
            .iter()
            .find(|row| row.key == "config.toml")
            .expect("the file itself is reported");
        assert!(
            matches!(&row.status, Status::Invalid(_)),
            "{:?}",
            row.status
        );

        let grouped = list(dir.path(), Some("Notifications"));
        assert!(grouped.iter().all(|row| row.key != "config.toml"));
    }

    /// Valid TOML that is not a canopy config (a type no validator reaches)
    /// silently falls back to the previous values — that fallback gets the
    /// same visible `config.toml` row.
    #[test]
    fn a_file_that_is_not_a_canopy_config_is_reported_too() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("config.toml"), "skills.sources = 5\n").unwrap();

        let rows = list(dir.path(), None);
        let row = rows
            .iter()
            .find(|row| row.key == "config.toml")
            .expect("the file itself is reported");
        assert!(
            matches!(&row.status, Status::Invalid(_)),
            "{:?}",
            row.status
        );
    }

    /// The f32 threshold is rendered through its own shortest round-trip
    /// form; widening the bits would write `0.41999998688697815` into
    /// config.toml from the wizard's save path.
    #[test]
    fn config_value_renders_the_f32_threshold_as_its_shortest_round_trip() {
        let config = CanopyConfig {
            similarity_threshold: 0.42,
            ..Default::default()
        };
        assert_eq!(
            config_value(&config, "similarity_threshold").to_string(),
            "0.42"
        );
    }

    #[test]
    fn list_reports_an_invalid_file_value_with_the_previous_effective_value() {
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "spec_attempt_limit = 0\nspec_attempt_limit2 = 3\n",
        )
        .unwrap();
        let snapshot = CanopyConfig {
            spec_attempt_limit: 5,
            ..Default::default()
        };
        let rows = list_with_snapshot(dir.path(), None, Some(&snapshot));
        let row = rows
            .iter()
            .find(|row| row.key == "spec_attempt_limit")
            .unwrap();
        assert!(
            matches!(&row.status, Status::Invalid(reason) if reason.contains("1..=20")),
            "{:?}",
            row.status
        );
        assert_eq!(row.effective, "5");
    }

    #[test]
    fn diff_keys_names_exactly_the_changed_settings() {
        let before = CanopyConfig::default();
        let after = CanopyConfig {
            theme: "modern".to_string(),
            scheduler: SchedulerConfig {
                retry_max: 9,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut changed = diff_keys(&before, &after);
        changed.sort();
        assert_eq!(changed, vec!["scheduler.retry_max", "theme"]);
    }

    #[test]
    fn group_filter_keeps_only_that_group() {
        let dir = TempDir::new().unwrap();
        let rows = list(dir.path(), Some("Notifications"));
        assert!(!rows.is_empty());
        assert!(rows.iter().all(|row| row.group == "Notifications"));
        assert!(rows.iter().any(|row| row.key == "announcements_enabled"));
    }
}
