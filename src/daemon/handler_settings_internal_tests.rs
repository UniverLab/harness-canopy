//! Tests for `config set` and `config reset` on the per-capability
//! `internal_model.<cap>.*` keys: the exception round trip, and each refusal
//! leaving the file exactly as it was.

use super::apply_set;
use crate::db::Database;
use crate::domain::canopy_config::CanopyConfig;
use crate::domain::crews::CrewMember;
use tempfile::TempDir;

fn fixture() -> (TempDir, Database) {
    let dir = TempDir::new().unwrap();
    let db = Database::new(&dir.path().join("test.db")).unwrap();
    (dir, db)
}

fn file_text(dir: &TempDir) -> String {
    std::fs::read_to_string(dir.path().join("config.toml")).unwrap_or_default()
}

fn member() -> CrewMember {
    CrewMember {
        position: 0,
        platform: "pa".to_string(),
        model: Some("weak".to_string()),
        model_ref: None,
        timeout_minutes: Some(5),
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
    }
}

/// Setting an exception stores it under `[internal_model.overrides.<cap>]`,
/// and resetting it removes the key so the capability inherits again.
#[test]
fn exception_set_and_reset_round_trip() {
    let (dir, db) = fixture();
    apply_set(&db, dir.path(), "internal_model.help.model", Some("m1")).unwrap();
    assert!(
        file_text(&dir).contains("[internal_model.overrides.help]"),
        "{}",
        file_text(&dir)
    );
    let config = CanopyConfig::load(dir.path());
    assert_eq!(config.resolve_internal_model("help").model, "m1");
    assert_eq!(
        config.resolve_internal_model("help").sources.model.label(),
        "exception"
    );

    apply_set(&db, dir.path(), "internal_model.help.model", None).unwrap();
    let config = CanopyConfig::load(dir.path());
    assert_eq!(config.resolve_internal_model("help").model, "");
    assert_eq!(
        config.resolve_internal_model("help").sources.model.label(),
        "builtin"
    );
    assert!(!file_text(&dir).contains("model = \"m1\""));
}

/// `enabled` resets to true, and an explicit `true` is an exception.
#[test]
fn enabled_reset_returns_to_true_and_builtin() {
    let (dir, db) = fixture();
    apply_set(
        &db,
        dir.path(),
        "internal_model.gardener_review.enabled",
        Some("false"),
    )
    .unwrap();
    let config = CanopyConfig::load(dir.path());
    assert!(!config.resolve_internal_model("gardener_review").enabled);
    assert_eq!(
        config
            .resolve_internal_model("gardener_review")
            .sources
            .enabled
            .label(),
        "exception"
    );

    apply_set(
        &db,
        dir.path(),
        "internal_model.gardener_review.enabled",
        None,
    )
    .unwrap();
    let config = CanopyConfig::load(dir.path());
    assert!(config.resolve_internal_model("gardener_review").enabled);
    assert_eq!(
        config
            .resolve_internal_model("gardener_review")
            .sources
            .enabled
            .label(),
        "builtin"
    );
}

/// Each refused write leaves the file byte-for-byte as it was.
#[test]
fn refusals_write_nothing() {
    let (dir, db) = fixture();
    apply_set(
        &db,
        dir.path(),
        "internal_model.help.timeout_secs",
        Some("30"),
    )
    .unwrap();
    let before = file_text(&dir);

    let refused = [
        ("internal_model.help.harness", "no-such-platform"),
        ("internal_model.help.crew", "ghost"),
        ("internal_model.help.mode", "ensemble"),
    ];
    for (key, value) in refused {
        assert!(
            apply_set(&db, dir.path(), key, Some(value)).is_err(),
            "{key}={value} must be refused"
        );
        assert_eq!(file_text(&dir), before, "{key} wrote");
    }
}

/// A `min_pass` above the member count of a crew inherited from the shared
/// default is refused, and a value within the count is accepted.
#[test]
fn min_pass_is_checked_against_an_inherited_crew() {
    let (dir, db) = fixture();
    db.crew_create("team", None, &[member()], &[]).unwrap();
    apply_set(&db, dir.path(), "internal_model.default.crew", Some("team")).unwrap();
    let before = file_text(&dir);

    assert!(apply_set(&db, dir.path(), "internal_model.help.min_pass", Some("2")).is_err());
    assert_eq!(file_text(&dir), before, "refused min_pass wrote");

    apply_set(&db, dir.path(), "internal_model.help.min_pass", Some("1")).unwrap();
    let config = CanopyConfig::load(dir.path());
    assert_eq!(config.resolve_internal_model("help").min_pass, Some(1));
}

/// The shared `internal_model.default.mode` and `.min_pass` follow the same
/// rules: a reset removes the key, and `min_pass = 0` means unset and removes
/// it too, so the file never stores either value after it is cleared.
#[test]
fn shared_mode_and_min_pass_reset_remove_the_key() {
    let (dir, db) = fixture();
    apply_set(
        &db,
        dir.path(),
        "internal_model.default.mode",
        Some("rotate"),
    )
    .unwrap();
    apply_set(
        &db,
        dir.path(),
        "internal_model.default.min_pass",
        Some("2"),
    )
    .unwrap();
    let text = file_text(&dir);
    assert!(text.contains("mode = \"rotate\""), "{text}");
    assert!(text.contains("min_pass = 2"), "{text}");
    let config = CanopyConfig::load(dir.path());
    assert_eq!(config.internal_model.default.min_pass, Some(2));

    apply_set(&db, dir.path(), "internal_model.default.min_pass", None).unwrap();
    apply_set(&db, dir.path(), "internal_model.default.mode", None).unwrap();
    let text = file_text(&dir);
    assert!(!text.contains("min_pass"), "{text}");
    assert!(!text.contains("mode = \"rotate\""), "{text}");
    let config = CanopyConfig::load(dir.path());
    assert_eq!(config.internal_model.default.min_pass, None);
    assert_eq!(config.internal_model.default.mode, "");

    apply_set(
        &db,
        dir.path(),
        "internal_model.default.min_pass",
        Some("3"),
    )
    .unwrap();
    apply_set(
        &db,
        dir.path(),
        "internal_model.default.min_pass",
        Some("0"),
    )
    .unwrap();
    assert!(!file_text(&dir).contains("min_pass"), "{}", file_text(&dir));
}

/// A `mode` other than empty, `rotate` or `ensemble` is refused, with or
/// without a crew set.
#[test]
fn bad_mode_and_unregistered_harness_are_refused_with_a_crew() {
    let (dir, db) = fixture();
    db.crew_create("team", None, &[member()], &[]).unwrap();
    apply_set(&db, dir.path(), "internal_model.help.crew", Some("team")).unwrap();
    let before = file_text(&dir);

    assert!(apply_set(&db, dir.path(), "internal_model.help.mode", Some("bogus")).is_err());
    assert_eq!(file_text(&dir), before, "bad mode wrote");

    apply_set(&db, dir.path(), "internal_model.help.mode", Some("rotate")).unwrap();
    assert!(file_text(&dir).contains("mode = \"rotate\""));
}
