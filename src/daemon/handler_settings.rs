//! CM51: the `config_*` MCP tools — read and write `~/.canopy/config.toml`
//! through the settings registry.
//!
//! Every write goes through `settings::writer` (the one writer) after
//! validating against the setting's `SettingDef`, and publishes a
//! `settings_changed` revision so a running TUI re-reads what it renders.

use std::path::Path;

use anyhow::{bail, Result};
use rmcp::model::CallToolResult;
use rmcp::ErrorData as McpError;
use serde_json::json;

use crate::daemon::config_watch;
use crate::daemon::cpu_quota;
use crate::daemon::handler::TaskTriggerHandler;
use crate::daemon::handler_formatting::build_json_result;
use crate::daemon::handler_settings_internal;
use crate::daemon::helpers::{data_dir, error_result};
use crate::daemon::params::*;
use crate::daemon::process::RealRunner;
use crate::db::Database;
use crate::domain::canopy_config::CanopyConfig;
use crate::domain::roster::effective_state;
use crate::domain::settings::{self, inspect, Kind};

impl TaskTriggerHandler {
    pub(crate) async fn config_list_impl(
        &self,
        params: ConfigListParams,
    ) -> Result<CallToolResult, McpError> {
        let dir = data_dir()?;
        let rows = inspect::list(&dir, params.group.as_deref());
        to_json(&rows)
    }

    pub(crate) async fn config_get_impl(
        &self,
        params: ConfigGetParams,
    ) -> Result<CallToolResult, McpError> {
        let dir = data_dir()?;
        match get_row(&dir, &params.key) {
            Some(row) => to_json(&row),
            None => Ok(error_result(&format!("unknown setting: {}", params.key))),
        }
    }

    pub(crate) async fn config_set_impl(
        &self,
        params: ConfigSetParams,
    ) -> Result<CallToolResult, McpError> {
        let dir = data_dir()?;
        match apply_set(&self.db, &dir, &params.key, Some(&params.value)) {
            Ok(result) => to_json(&result),
            Err(error) => Ok(error_result(&error.to_string())),
        }
    }

    pub(crate) async fn config_reset_impl(
        &self,
        params: ConfigResetParams,
    ) -> Result<CallToolResult, McpError> {
        let dir = data_dir()?;
        match apply_set(&self.db, &dir, &params.key, None) {
            Ok(result) => to_json(&result),
            Err(error) => Ok(error_result(&error.to_string())),
        }
    }
}

/// The `config get` row for `key`, or `None` for an unknown setting.
fn get_row(canopy_dir: &Path, key: &str) -> Option<inspect::Row> {
    settings::find(key)?;
    inspect::list(canopy_dir, None)
        .into_iter()
        .find(|row| row.key == key)
}

fn to_json<T: serde::Serialize>(value: &T) -> Result<CallToolResult, McpError> {
    let value = serde_json::to_value(value).map_err(|error| {
        McpError::internal_error(format!("config: could not serialize: {error}"), None)
    })?;
    Ok(build_json_result(&value))
}

/// Validate, write and report one change. `raw` of `None` resets to the
/// registry default.
fn apply_set(
    db: &Database,
    canopy_dir: &Path,
    key: &str,
    raw: Option<&str>,
) -> Result<serde_json::Value> {
    let def = settings::find(key).ok_or_else(|| anyhow::anyhow!("unknown setting: {key}"))?;
    if matches!(def.kind, Kind::Structured) {
        bail!("{key} is a list of tables: edit config.toml by hand");
    }
    if key == "rag_personal_root" {
        bail!("rag_personal_root is legacy: use rag_personal_dirs");
    }

    let value = match raw {
        Some(raw) => settings::validate::parse_cli_value(def, raw)
            .map_err(|reason| anyhow::anyhow!(reason))?,
        None => def.default_value(),
    };
    settings::validate::validate_value(def, &value).map_err(|reason| anyhow::anyhow!(reason))?;

    // D8: an absent `pinned_panel_face` is automatic mode, so writing
    // "auto" (and resetting to it) removes the key instead of storing it.
    // The same holds for a numeric crew override of 0: 0 means "no
    // override", so it removes the key instead of storing a no-op zero.
    // A per-capability `internal_model.<cap>.*` key is removed by a reset
    // and by its empty or zero value, so the capability inherits again.
    let stored = if (key == "pinned_panel_face" && value.as_str() == Some("auto"))
        || is_unset_override_zero(key, &value)
        || is_unset_cap_value(key, raw.is_none(), &value)
    {
        None
    } else {
        Some(value.clone())
    };
    validate_internal_model_write(db, canopy_dir, key, stored.as_ref())?;
    validate_spec_review_write(db, canopy_dir, key, &value)?;
    validate_consumer_override_write(db, canopy_dir, key, &value)?;

    let toml_key = settings::registry_internal::toml_path(key);
    settings::writer::write_keys(canopy_dir, &[(toml_key.as_str(), stored)])?;
    config_watch::publish_revision(db, &[key.to_string()]);

    if key == "spec_review.enabled" && !value.as_bool().unwrap_or(false) {
        db.approve_pending_spec_reviews()?;
        crate::graph_engine::spec_review::wake_spec_review_worker();
    }

    let effective = CanopyConfig::load(canopy_dir);
    let mut result = json!({
        "key": key,
        "value": value.to_string(),
        "effective": inspect::config_value(&effective, key).to_string(),
        "action": settings::action_for(def.apply),
    });

    // FR2: the quota applies to the running daemon without a restart. The
    // value is already written and published above, so a failed live apply
    // keeps it written and only fails the response, naming the cause.
    if key == cpu_quota::CONFIG_KEY {
        let quota = u32::try_from(value.as_integer().unwrap_or(0)).unwrap_or(0);
        cpu_quota::apply_with(&RealRunner, quota)
            .map_err(|cause| anyhow::anyhow!("quota saved but live apply failed: {cause}"))?;
        result["applied_live"] = json!(true);
        result["note"] = json!(
            "CPU quota applied live via systemctl set-property (runtime and persistent); no daemon restart needed"
        );
    }

    Ok(result)
}

/// Refuse an `internal_model.*` write that would leave the section invalid
/// (a zero or oversized timeout, or an unknown override role elsewhere in
/// the file). The prospective value is merged into the parsed file before
/// validating, so nothing is written when it is refused.
fn validate_internal_model_write(
    db: &Database,
    canopy_dir: &Path,
    key: &str,
    stored: Option<&toml_edit::Value>,
) -> Result<()> {
    if !key.starts_with("internal_model.") {
        return Ok(());
    }
    if settings::registry_internal::cap_field(key).is_some() {
        return handler_settings_internal::validate_cap_write(db, canopy_dir, key, stored);
    }
    let Some(value) = stored else {
        return Ok(());
    };
    let mut doc = crate::domain::settings::writer::load_document(canopy_dir)?;
    crate::domain::settings::writer::set_dotted(&mut doc, key, Some(value.clone()));
    let prospective: CanopyConfig =
        toml::from_str(&doc.to_string()).map_err(|error| anyhow::anyhow!("{key}: {error}"))?;
    crate::domain::settings::validate::validate_internal_model(&prospective)
        .map_err(|reason| anyhow::anyhow!(reason))?;
    check_min_pass_members(db, &prospective)
}

/// Whether a per-capability `internal_model.<cap>.*` write means "not set":
/// a reset, an empty string, or the zero that stands for inherit.
fn is_unset_cap_value(key: &str, reset: bool, value: &toml_edit::Value) -> bool {
    let shared = matches!(
        key,
        "internal_model.default.mode" | "internal_model.default.min_pass"
    );
    let capability = settings::registry_internal::cap_field(key).is_some();
    (capability || shared) && (reset || value.as_str() == Some("") || value.as_integer() == Some(0))
}

/// Refuse a `min_pass` above the effective member count of the crew its
/// capability runs on. Checked when set; a consumer clamps it if the crew
/// later shrinks.
fn check_min_pass_members(db: &Database, cfg: &CanopyConfig) -> Result<()> {
    use crate::domain::canopy_config::SUPPORTED_CAPABILITIES;
    for cap in SUPPORTED_CAPABILITIES {
        let target = cfg.resolve_internal_model(cap);
        let crew = target.crew.trim();
        let Some(min_pass) = target.min_pass else {
            continue;
        };
        if crew.is_empty() {
            continue;
        }
        let count = db
            .crew_effective_member_count(crew, &target.crew_override)?
            .unwrap_or(0);
        if min_pass as usize > count {
            anyhow::bail!(
                "{cap}: min_pass {min_pass} is above the {count} member(s) of crew '{crew}'"
            );
        }
    }
    Ok(())
}

/// Refuse a `spec_review.*` write that would leave `spec_review.enabled` true
/// without a usable reviewer (a `crew` or a platform/model pair). The
/// prospective values come from the parsed `value` for the key being written
/// and from the file for the others, so this covers both enabling the review
/// and editing its reviewer while it is already on.
///
/// Only the four keys that can change whether the reviewer is usable are
/// checked — `enabled`, `crew`, `platform` and `model`. A pair that later
/// goes unavailable in the roster (quota, expiry) must not block unrelated
/// config writes, nor a harmless `max_parallel` change, so an operator can
/// still edit those while the review is on.
pub(crate) fn validate_spec_review_write(
    db: &Database,
    canopy_dir: &Path,
    key: &str,
    value: &toml_edit::Value,
) -> Result<()> {
    if !matches!(
        key,
        "spec_review.enabled" | "spec_review.crew" | "spec_review.platform" | "spec_review.model"
    ) {
        return Ok(());
    }
    let current = CanopyConfig::load(canopy_dir);
    let prospective = |target: &str| -> toml_edit::Value {
        if target == key {
            value.clone()
        } else {
            inspect::config_value(&current, target)
        }
    };
    if !prospective("spec_review.enabled")
        .as_bool()
        .unwrap_or(false)
    {
        return Ok(());
    }
    let crew = prospective("spec_review.crew")
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    if !crew.is_empty() {
        if db.crew_get(&crew)?.is_none() {
            bail!("spec_review.crew '{crew}' not found. Create it with `crew create` first.");
        }
        return Ok(());
    }
    let platform = prospective("spec_review.platform")
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    if platform.is_empty() {
        bail!(
            "spec_review.enabled cannot be on: spec_review.crew is empty and spec_review.platform is empty; \
             set a crew with `crew create` or a platform from the registry first"
        );
    }
    if !current.clis.iter().any(|cli| cli.name == platform) {
        bail!(
            "spec_review.platform '{platform}' is not in the platform registry; run \
             `harness refresh_registry` or pick a registered platform"
        );
    }
    let model = prospective("spec_review.model")
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    let model = (!model.is_empty()).then_some(model);
    let entries = db.roster_list_for_platform(&platform).unwrap_or_default();
    let state = effective_state(&entries, &platform, model.as_deref(), &chrono::Utc::now());
    if !state.available {
        let pair = model.as_deref().map_or_else(
            || format!("{platform} (platform-wide)"),
            |m| format!("{platform}/{m}"),
        );
        bail!(
            "spec_review platform/model pair {pair} is unavailable in the roster; make it \
             available or pick another pair"
        );
    }
    Ok(())
}

/// The numeric `*.crew_override.*` keys: `0` (the registry default) means
/// "no override", so `config set` and `config reset` remove the key.
fn is_unset_override_zero(key: &str, value: &toml_edit::Value) -> bool {
    matches!(
        key,
        "spec_review.crew_override.timeout_minutes"
            | "spec_review.crew_override.infra_retry_limit"
            | "spec_review.crew_override.infra_crash_max_seconds"
            | "spec_review.crew_override.infra_backoff_seconds"
            | "gardener.crew_override.timeout_minutes"
            | "gardener.crew_override.infra_retry_limit"
            | "gardener.crew_override.infra_crash_max_seconds"
            | "gardener.crew_override.infra_backoff_seconds"
    ) && value.as_integer() == Some(0)
}

/// Refuse a `spec_review.*` / `gardener.*` write that would leave that
/// consumer's crew override invalid (unknown `model_ref`, malformed added
/// member, negative scalar). The override for the key being written comes
/// from the parsed `value`, the rest from the file — including
/// hand-edited `add_members`, which `config set` cannot write itself.
/// Errors name the consumer and field.
fn validate_consumer_override_write(
    db: &Database,
    canopy_dir: &Path,
    key: &str,
    value: &toml_edit::Value,
) -> Result<()> {
    let consumer = if key.starts_with("spec_review.") {
        "spec_review"
    } else if key.starts_with("gardener.") {
        "gardener"
    } else {
        return Ok(());
    };
    let config = CanopyConfig::load(canopy_dir);
    // The prospective base: the written value when the key being set is
    // the crew key itself (a new base revalidates the override), else the
    // file's. The prospective override folds in the one field being set.
    let (mut crew, mut ov) = if consumer == "spec_review" {
        let section = config.spec_review;
        (section.crew, section.crew_override)
    } else {
        let section = config.gardener;
        (section.crew, section.crew_override)
    };
    if key == format!("{consumer}.crew") {
        crew = value.as_str().unwrap_or("").to_string();
    }
    apply_prospective_override_field(&mut ov, key, value);
    crate::daemon::handler_validate::validate_consumer_crew_override(db, consumer, &crew, &ov)
        .map_err(|e| anyhow::anyhow!(e))
}

/// Fold the single override key being written into the prospective
/// override; every other field keeps the file's value.
fn apply_prospective_override_field(
    ov: &mut crate::domain::crews::CrewOverride,
    key: &str,
    value: &toml_edit::Value,
) {
    if key.ends_with(".crew_override.model") {
        ov.model = value.as_str().unwrap_or("").to_string();
    } else if key.ends_with(".crew_override.timeout_minutes") {
        ov.timeout_minutes = value.as_integer();
    } else if key.ends_with(".crew_override.infra_retry_limit") {
        ov.infra_retry_limit = value.as_integer();
    } else if key.ends_with(".crew_override.infra_crash_max_seconds") {
        ov.infra_crash_max_seconds = value.as_integer();
    } else if key.ends_with(".crew_override.infra_backoff_seconds") {
        ov.infra_backoff_seconds = value.as_integer();
    }
}

#[cfg(test)]
#[path = "handler_settings_list_tests.rs"]
mod list_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn test_db(dir: &TempDir) -> Database {
        Database::new(&dir.path().join("state.db")).unwrap()
    }

    use crate::db::roster_entries::{NewRosterEntry, RosterState};

    /// `min_pass` above the member count of the crew it runs on is refused at
    /// set time. With no crew there is nothing to count against, so it passes.
    #[test]
    fn min_pass_above_the_crew_member_count_is_refused() {
        let dir = TempDir::new().unwrap();
        let db = test_db(&dir);
        let mut cfg = CanopyConfig::default();
        cfg.internal_model.default.min_pass = Some(2);
        assert!(
            check_min_pass_members(&db, &cfg).is_ok(),
            "no crew to count"
        );

        cfg.internal_model.default.crew = "missing-crew".to_string();
        let error = check_min_pass_members(&db, &cfg).unwrap_err().to_string();
        assert!(error.contains("min_pass 2"), "{error}");
        assert!(error.contains("missing-crew"), "{error}");
    }

    fn write_platform(dir: &TempDir, platform: &str) {
        std::fs::write(
            dir.path().join("config.toml"),
            format!("[[clis]]\nname = \"{platform}\"\nbinary = \"{platform}\"\n"),
        )
        .unwrap();
    }

    fn mark_unavailable(db: &Database, platform: &str, model: Option<&str>) {
        db.roster_upsert(NewRosterEntry {
            platform,
            model_pattern: model,
            state: RosterState::Unavailable,
            reason: Some("quota"),
            until: None,
        })
        .unwrap();
    }

    #[test]
    fn spec_review_cannot_be_enabled_without_a_platform() {
        let dir = TempDir::new().unwrap();
        let db = test_db(&dir);
        let error = apply_set(&db, dir.path(), "spec_review.enabled", Some("true"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("spec_review.platform"), "{error}");
        assert!(error.contains("empty"), "{error}");
        assert!(
            !dir.path().join("config.toml").exists(),
            "a refused enable must write nothing"
        );
    }

    #[test]
    fn spec_review_crew_must_exist_to_enable() {
        let dir = TempDir::new().unwrap();
        let db = test_db(&dir);
        let error = apply_set(&db, dir.path(), "spec_review.crew", Some("ghost"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("ghost"), "{error}");
        let error = apply_set(&db, dir.path(), "spec_review.enabled", Some("true"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("spec_review.crew"), "{error}");
    }

    #[test]
    fn spec_review_crew_enables_review_without_a_platform() {
        use crate::domain::crews::CrewMember;

        let dir = TempDir::new().unwrap();
        let db = test_db(&dir);
        db.crew_create(
            "team",
            None,
            &[CrewMember {
                position: 0,
                platform: "opencode".to_string(),
                model: None,
                model_ref: None,
                timeout_minutes: None,
                infra_retry_limit: None,
                infra_crash_max_seconds: None,
                infra_backoff_seconds: None,
            }],
            &[],
        )
        .unwrap();
        apply_set(&db, dir.path(), "spec_review.crew", Some("team")).unwrap();
        apply_set(&db, dir.path(), "spec_review.enabled", Some("true")).unwrap();
    }

    #[test]
    fn spec_review_platform_must_exist_in_the_platform_registry() {
        let dir = TempDir::new().unwrap();
        let db = test_db(&dir);
        write_platform(&dir, "opencode");
        // Opt out first: with the default `enabled = true`, the reviewer
        // write below would be validated immediately instead of at enable.
        apply_set(&db, dir.path(), "spec_review.enabled", Some("false")).unwrap();
        apply_set(&db, dir.path(), "spec_review.platform", Some("ghost")).unwrap();
        let error = apply_set(&db, dir.path(), "spec_review.enabled", Some("true"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("ghost"), "{error}");
        assert!(error.contains("platform registry"), "{error}");
    }

    #[test]
    fn spec_review_refuses_an_unavailable_platform_model_pair() {
        let dir = TempDir::new().unwrap();
        let db = test_db(&dir);
        write_platform(&dir, "opencode");
        mark_unavailable(&db, "opencode", None);
        // Opt out first: with the default `enabled = true`, the reviewer
        // write below would be validated immediately instead of at enable.
        apply_set(&db, dir.path(), "spec_review.enabled", Some("false")).unwrap();
        apply_set(&db, dir.path(), "spec_review.platform", Some("opencode")).unwrap();
        let error = apply_set(&db, dir.path(), "spec_review.enabled", Some("true"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("opencode"), "{error}");
        assert!(error.contains("unavailable in the roster"), "{error}");
    }

    /// Editing the model while the review is already on revalidates the pair:
    /// the model's own unavailable entry is the deciding one.
    #[test]
    fn spec_review_revalidates_the_pair_when_the_model_is_written() {
        let dir = TempDir::new().unwrap();
        let db = test_db(&dir);
        write_platform(&dir, "opencode");
        apply_set(&db, dir.path(), "spec_review.platform", Some("opencode")).unwrap();
        apply_set(&db, dir.path(), "spec_review.enabled", Some("true")).unwrap();
        mark_unavailable(&db, "opencode", Some("bad-model"));
        let error = apply_set(&db, dir.path(), "spec_review.model", Some("bad-model"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("opencode/bad-model"), "{error}");
        assert!(error.contains("unavailable in the roster"), "{error}");
    }

    /// A pair that goes unavailable after the review is on must not block an
    /// unrelated write: the check is scoped to `spec_review.*` keys.
    #[test]
    fn an_unavailable_pair_does_not_block_unrelated_config_writes() {
        let dir = TempDir::new().unwrap();
        let db = test_db(&dir);
        write_platform(&dir, "opencode");
        apply_set(&db, dir.path(), "spec_review.platform", Some("opencode")).unwrap();
        apply_set(&db, dir.path(), "spec_review.enabled", Some("true")).unwrap();
        mark_unavailable(&db, "opencode", None);
        assert_eq!(
            apply_set(&db, dir.path(), "theme", Some("modern")).unwrap()["effective"],
            "\"modern\""
        );
    }

    #[test]
    fn spec_review_max_parallel_is_bounded() {
        let dir = TempDir::new().unwrap();
        let db = test_db(&dir);
        for bad in ["0", "9"] {
            let error = apply_set(&db, dir.path(), "spec_review.max_parallel", Some(bad))
                .unwrap_err()
                .to_string();
            assert!(error.contains("1..=8"), "{error}");
        }
        let result = apply_set(&db, dir.path(), "spec_review.max_parallel", Some("4")).unwrap();
        assert_eq!(result["effective"], "4");
    }

    fn override_crew_member(platform: &str) -> crate::domain::crews::CrewMember {
        crate::domain::crews::CrewMember {
            position: 0,
            platform: platform.to_string(),
            model: None,
            model_ref: None,
            timeout_minutes: None,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
        }
    }

    /// A hand-edited override with an unknown `model_ref` is refused at the
    /// next `config set` in its namespace, naming the consumer and field —
    /// before anything runs with it.
    #[test]
    fn crew_override_with_unknown_model_ref_is_refused_at_set() {
        let dir = TempDir::new().unwrap();
        let db = test_db(&dir);
        db.crew_create("team", None, &[override_crew_member("pa")], &[])
            .unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[spec_review]\nenabled = false\ncrew = \"team\"\n\
             [[spec_review.crew_override.add_members]]\nmodel_ref = \"ghost\"\n",
        )
        .unwrap();
        let error = apply_set(
            &db,
            dir.path(),
            "spec_review.crew_override.model",
            Some("strong"),
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("spec_review.crew_override.add_members[0]"),
            "{error}"
        );
        assert!(error.contains("unknown model_ref 'ghost'"), "{error}");
    }

    /// A valid override round-trips through `config set`, and writing `0`
    /// to a numeric override removes the key instead of storing a no-op.
    #[test]
    fn crew_override_model_and_timeout_roundtrip_through_set() {
        let dir = TempDir::new().unwrap();
        let db = test_db(&dir);
        db.crew_create("team", None, &[override_crew_member("pa")], &[])
            .unwrap();
        apply_set(&db, dir.path(), "spec_review.crew", Some("team")).unwrap();
        apply_set(
            &db,
            dir.path(),
            "spec_review.crew_override.model",
            Some("strong"),
        )
        .unwrap();
        let text = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
        assert!(text.contains("strong"), "{text}");
        apply_set(
            &db,
            dir.path(),
            "spec_review.crew_override.timeout_minutes",
            Some("30"),
        )
        .unwrap();
        assert_eq!(
            CanopyConfig::load(dir.path())
                .spec_review
                .crew_override
                .timeout_minutes,
            Some(30)
        );
        apply_set(
            &db,
            dir.path(),
            "spec_review.crew_override.timeout_minutes",
            Some("0"),
        )
        .unwrap();
        let text = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
        assert!(!text.contains("timeout_minutes"), "{text}");
        let effective = CanopyConfig::load(dir.path());
        assert_eq!(effective.spec_review.crew_override.timeout_minutes, None);
        assert_eq!(effective.spec_review.crew_override.model, "strong");
    }

    /// The consumer check names the consumer: an unknown consumer and a
    /// missing crew fail with the consumer in the message.
    #[test]
    fn consumer_override_validation_names_consumer_and_field() {
        let dir = TempDir::new().unwrap();
        let db = test_db(&dir);
        let error = crate::daemon::handler_validate::validate_consumer_crew_override(
            &db,
            "nope",
            "",
            &crate::domain::crews::CrewOverride::default(),
        )
        .unwrap_err();
        assert!(error.contains("unknown consumer 'nope'"), "{error}");
        let error = crate::daemon::handler_validate::validate_consumer_crew_override(
            &db,
            "gardener",
            "ghost",
            &crate::domain::crews::CrewOverride::default(),
        )
        .unwrap_err();
        assert!(error.contains("gardener.crew 'ghost' not found"), "{error}");
    }

    #[test]
    fn config_set_applies_a_hot_setting_and_reports_it() {
        let dir = TempDir::new().unwrap();
        let db = test_db(&dir);
        let result = apply_set(&db, dir.path(), "theme", Some("modern")).unwrap();
        assert_eq!(result["action"], "applied");
        assert_eq!(result["effective"], "\"modern\"");
        assert_eq!(CanopyConfig::load(dir.path()).theme, "modern");
    }

    #[test]
    fn config_set_refuses_a_bad_value_without_writing() {
        let dir = TempDir::new().unwrap();
        let db = test_db(&dir);
        let error = apply_set(&db, dir.path(), "spec_attempt_limit", Some("0")).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("spec_attempt_limit"), "{message}");
        assert!(message.contains("1..=20"), "{message}");
        assert!(!dir.path().join("config.toml").exists());
    }

    #[test]
    fn config_set_reports_the_apply_mode_of_each_kind() {
        let dir = TempDir::new().unwrap();
        let db = test_db(&dir);
        assert_eq!(
            apply_set(&db, dir.path(), "spec_attempt_limit", Some("5")).unwrap()["action"],
            "restart the daemon"
        );
        assert_eq!(
            apply_set(&db, dir.path(), "clean.retention_days", Some("3")).unwrap()["action"],
            "applies on next run"
        );
        assert_eq!(
            apply_set(&db, dir.path(), "temperature_unit", Some("fahrenheit")).unwrap()["action"],
            "restart the TUI"
        );
    }

    #[test]
    fn config_set_refuses_unknown_structured_and_legacy_keys() {
        let dir = TempDir::new().unwrap();
        let db = test_db(&dir);
        assert!(apply_set(&db, dir.path(), "nope", Some("1"))
            .unwrap_err()
            .to_string()
            .contains("unknown setting: nope"));
        assert!(apply_set(&db, dir.path(), "skills.sources", Some("[]"))
            .unwrap_err()
            .to_string()
            .contains("edit config.toml by hand"));
        assert!(apply_set(&db, dir.path(), "rag_personal_root", Some("/x"))
            .unwrap_err()
            .to_string()
            .contains("legacy"));
    }

    #[test]
    fn config_reset_writes_the_registry_default_and_auto_removes_the_pin() {
        let dir = TempDir::new().unwrap();
        let db = test_db(&dir);
        apply_set(&db, dir.path(), "theme", Some("modern")).unwrap();
        let result = apply_set(&db, dir.path(), "theme", None).unwrap();
        assert_eq!(result["effective"], "\"classic\"");
        assert_eq!(CanopyConfig::load(dir.path()).theme, "classic");

        apply_set(&db, dir.path(), "pinned_panel_face", Some("knowledge")).unwrap();
        assert_eq!(
            CanopyConfig::load(dir.path()).pinned_panel_face.as_deref(),
            Some("knowledge")
        );
        apply_set(&db, dir.path(), "pinned_panel_face", None).unwrap();
        assert_eq!(CanopyConfig::load(dir.path()).pinned_panel_face, None);
    }

    /// Restores `PATH` when dropped, so the fake `systemctl` below never
    /// leaks into another test.
    struct RestorePath {
        old: Option<std::ffi::OsString>,
    }

    impl Drop for RestorePath {
        fn drop(&mut self) {
            match &self.old {
                Some(value) => std::env::set_var("PATH", value),
                None => std::env::remove_var("PATH"),
            }
        }
    }

    /// FR2 end to end through the real runner: `config set` on the quota
    /// key applies live via `systemctl set-property` and reports it, and a
    /// failed apply keeps the written value while naming the cause. The
    /// only test that executes a `systemctl`, and it is a fake on a
    /// prepended `PATH` — the real unit and the running daemon are never
    /// touched.
    #[cfg(unix)]
    #[test]
    fn config_set_cpu_quota_applies_live_and_keeps_the_value_on_failure() {
        use std::os::unix::fs::PermissionsExt;

        let bin = TempDir::new().unwrap();
        let bin_path = bin.path().to_string_lossy().to_string();
        std::fs::write(
            bin.path().join("systemctl"),
            format!(
                "#!/bin/sh\necho \"$@\" >> '{bin_path}/calls.log'\nif [ -e '{bin_path}/fail' ]; then exit 1; fi\nexit 0\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(
            bin.path().join("systemctl"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();

        let old_path = std::env::var_os("PATH");
        let joined = match &old_path {
            Some(path) => format!("{bin_path}:{}", path.to_string_lossy()),
            None => bin_path,
        };
        std::env::set_var("PATH", joined);
        let _restore = RestorePath { old: old_path };

        let dir = TempDir::new().unwrap();
        let db = test_db(&dir);

        let result = apply_set(&db, dir.path(), "daemon.cpu_quota_percent", Some("600")).unwrap();
        assert_eq!(result["applied_live"], true);
        assert!(result["note"].as_str().unwrap().contains("set-property"));
        assert_eq!(result["effective"], "600");
        let calls = std::fs::read_to_string(bin.path().join("calls.log")).unwrap();
        assert!(
            calls.contains("--user set-property canopy.service CPUQuota=600%"),
            "fake systemctl saw: {calls}"
        );

        std::fs::write(bin.path().join("fail"), "yes").unwrap();
        let error = apply_set(&db, dir.path(), "daemon.cpu_quota_percent", Some("400"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("live apply failed"), "{error}");
        assert!(error.contains("set-property"), "{error}");
        assert_eq!(
            CanopyConfig::load(dir.path()).daemon.cpu_quota_percent,
            400,
            "the value stays written when the live apply fails"
        );

        // `config reset` travels the same live-apply branch: the host
        // default is written and applied without a restart.
        std::fs::remove_file(bin.path().join("fail")).unwrap();
        let default = crate::domain::daemon_config::default_quota_percent();
        let result = apply_set(&db, dir.path(), "daemon.cpu_quota_percent", None).unwrap();
        assert_eq!(result["applied_live"], true);
        assert_eq!(result["effective"], default.to_string());
        assert_eq!(
            CanopyConfig::load(dir.path()).daemon.cpu_quota_percent,
            u32::try_from(default).unwrap()
        );
        let calls = std::fs::read_to_string(bin.path().join("calls.log")).unwrap();
        assert!(
            calls.contains(&format!("CPUQuota={default}%")),
            "fake systemctl saw: {calls}"
        );
    }
}

#[cfg(test)]
#[path = "handler_settings_internal_tests.rs"]
mod internal_tests;
