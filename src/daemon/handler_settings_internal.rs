//! Refuses an `internal_model.<cap>.*` write whose effective target would
//! not run. The prospective file is parsed with the change in place and the
//! capability is resolved from it, so the crew comes from the exception or,
//! when the exception has none, from the inherited layer. Nothing is written
//! when a check fails; the caller writes only after this returns `Ok`.

use std::path::Path;

use anyhow::{anyhow, bail, Result};
use toml_edit::Value;

use crate::db::Database;
use crate::domain::canopy_config::{CanopyConfig, MODE_ENSEMBLE, MODE_ROTATE};
use crate::domain::settings::registry_internal::{cap_field, toml_path};
use crate::domain::settings::writer;

/// Validate the effective target of the capability named by `key` after
/// `stored` (`None` removes the key) is written. Keys outside
/// `internal_model.<cap>.*` are not checked here.
pub(crate) fn validate_cap_write(
    db: &Database,
    canopy_dir: &Path,
    key: &str,
    stored: Option<&Value>,
) -> Result<()> {
    let Some((cap, field)) = cap_field(key) else {
        return Ok(());
    };
    if field == "mode" {
        check_mode_value(key, stored)?;
    }
    let mut doc = writer::load_document(canopy_dir)?;
    writer::set_dotted(&mut doc, &toml_path(key), stored.cloned());
    let prospective: CanopyConfig =
        toml::from_str(&doc.to_string()).map_err(|error| anyhow!("{key}: {error}"))?;
    let target = prospective.resolve_internal_model(cap);
    let crew = target.crew.trim().to_string();

    // A crew wins over the harness, which the resolver clears: only the
    // harness that will run is checked against the platform registry.
    if !target.harness.trim().is_empty()
        && crew.is_empty()
        && !prospective
            .clis
            .iter()
            .any(|cli| cli.name == target.harness)
    {
        bail!(
            "{key}: harness '{}' is not in the platform registry; run `harness refresh_registry` \
             or pick a registered platform",
            target.harness
        );
    }
    if crew.is_empty() {
        if target.mode == MODE_ENSEMBLE {
            bail!("{key}: mode ensemble needs a crew, and {cap} has none in effect");
        }
        return Ok(());
    }
    if db.crew_get(&crew)?.is_none() {
        bail!("{key}: crew '{crew}' not found. Create it with `crew create` first.");
    }
    if let Some(min_pass) = target.min_pass {
        let count = db
            .crew_effective_member_count(&crew, &target.crew_override)?
            .unwrap_or(0);
        if min_pass as usize > count {
            bail!("{key}: min_pass {min_pass} is above the {count} member(s) of crew '{crew}'");
        }
    }
    Ok(())
}

/// Refuse a `mode` value other than empty, `rotate` or `ensemble`. Checked
/// on the stored value, before the prospective file is built.
fn check_mode_value(key: &str, stored: Option<&Value>) -> Result<()> {
    let Some(text) = stored.and_then(Value::as_str) else {
        return Ok(());
    };
    if text.is_empty() || text == MODE_ROTATE || text == MODE_ENSEMBLE {
        return Ok(());
    }
    bail!("{key}: '{text}' is not a mode; use rotate or ensemble, or leave it empty")
}
