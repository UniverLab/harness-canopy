//! The retired `gardener.*` keys stay accepted: written to `config.toml`
//! they read back into the config, and nothing about them is rejected.

use super::writer;
use crate::domain::canopy_config::CanopyConfig;
use tempfile::TempDir;
use toml_edit::Value;

#[test]
fn retired_gardener_keys_are_still_written_and_read() {
    let dir = TempDir::new().unwrap();
    let edits: Vec<(&str, Option<Value>)> = vec![
        ("gardener.threshold", Some(Value::from(5_i64))),
        ("gardener.interval_days", Some(Value::from(3_i64))),
        ("gardener.crew", Some(Value::from("legacy-crew"))),
        ("gardener.platform", Some(Value::from("legacy-platform"))),
        ("gardener.model", Some(Value::from("legacy-model"))),
        ("gardener.timeout_seconds", Some(Value::from(120_i64))),
        (
            "gardener.crew_override.model",
            Some(Value::from("override-model")),
        ),
        (
            "gardener.crew_override.timeout_minutes",
            Some(Value::from(7_i64)),
        ),
    ];
    writer::write_keys(dir.path(), &edits).unwrap();

    let text = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
    let cfg: CanopyConfig = toml::from_str(&text).unwrap();
    assert_eq!(cfg.gardener.threshold, 5);
    assert_eq!(cfg.gardener.interval_days, 3);
    assert_eq!(cfg.gardener.crew, "legacy-crew");
    assert_eq!(cfg.gardener.platform, "legacy-platform");
    assert_eq!(cfg.gardener.model, "legacy-model");
    assert_eq!(cfg.gardener.timeout_seconds, 120);
    assert_eq!(cfg.gardener.crew_override.model, "override-model");
    assert_eq!(cfg.gardener.crew_override.timeout_minutes, Some(7));
}
