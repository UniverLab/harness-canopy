//! Part 08 of `tests`: `crew resolve` shows one consumer's effective crew.
use super::*;

struct HomeEnvGuard(Option<std::ffi::OsString>);

impl HomeEnvGuard {
    fn set(path: &std::path::Path) -> Self {
        let old = std::env::var_os("HOME");
        std::env::set_var("HOME", path);
        Self(old)
    }
}

impl Drop for HomeEnvGuard {
    fn drop(&mut self) {
        match &self.0 {
            Some(value) => std::env::set_var("HOME", value),
            None => std::env::remove_var("HOME"),
        }
    }
}

fn resolve_crew_member() -> crate::domain::crews::CrewMember {
    crate::domain::crews::CrewMember {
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

fn write_home_config(home: &std::path::Path, body: &str) {
    std::fs::create_dir_all(home.join(".canopy")).unwrap();
    std::fs::write(home.join(".canopy").join("config.toml"), body).unwrap();
}

/// `crew resolve` shows the consumer's effective crew: the base plus the
/// override, every value labelled with where it came from.
#[tokio::test]
async fn crew_resolve_reports_effective_crew_with_provenance() {
    let home = tempdir().unwrap();
    let _guard = HomeEnvGuard::set(home.path());
    write_home_config(
        home.path(),
        "[spec_review]\nenabled = true\ncrew = \"team\"\n\
         [spec_review.crew_override]\nmodel = \"strong\"\n",
    );
    let (_dir, db, handler) = super::queue_test_handler();
    db.crew_create("team", None, &[resolve_crew_member()], &[])
        .unwrap();
    let result = handler
        .crew_resolve_impl(crate::daemon::params::CrewResolveParams {
            consumer: "spec_review".to_string(),
        })
        .await
        .unwrap();
    assert!(!super::queue_is_err(&result));
    let body: serde_json::Value = serde_json::from_str(&super::queue_raw_text(&result)).unwrap();
    assert_eq!(body["consumer"], "spec_review");
    assert_eq!(body["crew"], "team");
    let member = &body["members"][0];
    assert_eq!(member["platform"], "pa");
    assert_eq!(member["platform_source"], "base");
    assert_eq!(member["model"], "strong");
    assert_eq!(member["model_source"], "override");
    assert_eq!(member["timeout_minutes"], 5);
    assert_eq!(member["timeout_minutes_source"], "base");
    assert_eq!(member["added_by_override"], false);
}

/// An unknown consumer and an invalid override fail loudly, naming the
/// consumer and field — before anything runs with the override.
#[tokio::test]
async fn crew_resolve_rejects_unknown_consumer_and_invalid_override() {
    let home = tempdir().unwrap();
    let _guard = HomeEnvGuard::set(home.path());
    write_home_config(
        home.path(),
        "[spec_review]\nenabled = true\ncrew = \"team\"\n",
    );
    let (_dir, db, handler) = super::queue_test_handler();
    let result = handler
        .crew_resolve_impl(crate::daemon::params::CrewResolveParams {
            consumer: "nope".to_string(),
        })
        .await
        .unwrap();
    assert!(super::queue_is_err(&result));
    assert!(
        super::queue_raw_text(&result).contains("unknown consumer 'nope'"),
        "{}",
        super::queue_raw_text(&result)
    );

    db.crew_create("team", None, &[resolve_crew_member()], &[])
        .unwrap();
    write_home_config(
        home.path(),
        "[spec_review]\nenabled = true\ncrew = \"team\"\n\
         [[spec_review.crew_override.add_members]]\nmodel_ref = \"ghost\"\n",
    );
    let result = handler
        .crew_resolve_impl(crate::daemon::params::CrewResolveParams {
            consumer: "spec_review".to_string(),
        })
        .await
        .unwrap();
    assert!(super::queue_is_err(&result));
    let text = super::queue_raw_text(&result);
    assert!(
        text.contains("spec_review.crew_override.add_members[0]"),
        "{text}"
    );
    assert!(text.contains("unknown model_ref 'ghost'"), "{text}");
}
