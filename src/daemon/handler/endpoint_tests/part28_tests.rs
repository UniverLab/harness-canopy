//! Part 28 of `endpoint_tests`: crew composition (`includes`) through the
//! MCP surface — create rules, `get`/`list` shape, and updates that never
//! copy included rows into the crew's own members.
use super::*;
use crate::daemon::params::{CrewCreateParams, CrewUpdateParams};

fn member_json(platform: &str) -> crate::daemon::params::CrewMemberJson {
    crate::daemon::params::CrewMemberJson {
        platform: Some(platform.to_string()),
        model: None,
        model_ref: None,
        timeout_minutes: None,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
    }
}

async fn create(
    handler: &TaskTriggerHandler,
    name: &str,
    members: Option<Vec<crate::daemon::params::CrewMemberJson>>,
    includes: Option<Vec<String>>,
) -> CallToolResult {
    call_resource_action(
        handler,
        "crew",
        "create",
        params_id(CrewCreateParams {
            name: name.to_string(),
            description: None,
            members,
            from_ensemble: None,
            includes,
        }),
    )
    .await
    .unwrap()
}

/// `get` reports the effective list with `from` on each member, plus the
/// crew's own rows and the include names in order.
#[tokio::test]
async fn crew_get_reports_effective_members_with_from() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let created = create(
        &handler,
        "base",
        Some(vec![member_json("a"), member_json("b")]),
        None,
    )
    .await;
    assert!(!is_err(&created), "{}", text(&created));
    let created = create(
        &handler,
        "mid",
        Some(vec![member_json("c")]),
        Some(vec!["base".to_string()]),
    )
    .await;
    assert!(!is_err(&created), "{}", text(&created));

    let got = call_resource_action(
        &handler,
        "crew",
        "get",
        params_id(crate::daemon::params::CrewGetParams {
            name: "mid".to_string(),
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&got), "{}", text(&got));
    let body: serde_json::Value = serde_json::from_str(&raw_text(&got)).unwrap();
    let members = body["members"].as_array().expect("members array");
    assert_eq!(members.len(), 3);
    assert_eq!(members[0]["platform"], "c");
    assert_eq!(members[0]["from"], "mid");
    assert_eq!(members[1]["platform"], "a");
    assert_eq!(members[1]["from"], "base");
    assert_eq!(members[2]["platform"], "b");
    assert_eq!(members[2]["from"], "base");
    let own = body["own_members"].as_array().expect("own_members array");
    assert_eq!(own.len(), 1);
    assert_eq!(own[0]["platform"], "c");
    assert_eq!(body["includes"], serde_json::json!(["base"]));

    let listed = call_resource_action(&handler, "crew", "list", ())
        .await
        .unwrap();
    assert!(!is_err(&listed), "{}", text(&listed));
    let crews: serde_json::Value = serde_json::from_str(&raw_text(&listed)).unwrap();
    let mid = crews
        .as_array()
        .unwrap()
        .iter()
        .find(|crew| crew["name"] == "mid")
        .expect("mid in list output");
    assert_eq!(mid["members"].as_array().unwrap().len(), 3);
    assert_eq!(mid["own_members"].as_array().unwrap().len(), 1);
    assert_eq!(mid["includes"], serde_json::json!(["base"]));
}

/// The create composition rules: `members` plus `includes` is valid,
/// `includes` alone is valid, and `from_ensemble` never combines.
#[tokio::test]
async fn crew_create_composition_rules() {
    let (_dir, db, handler) = endpoint_test_handler();
    let created = create(
        &handler,
        "base",
        Some(vec![member_json("a"), member_json("b")]),
        None,
    )
    .await;
    assert!(!is_err(&created), "{}", text(&created));

    let with_both = create(
        &handler,
        "both",
        Some(vec![member_json("z")]),
        Some(vec!["base".to_string()]),
    )
    .await;
    assert!(!is_err(&with_both), "{}", text(&with_both));

    let alone = create(&handler, "alone", None, Some(vec!["base".to_string()])).await;
    assert!(!is_err(&alone), "{}", text(&alone));
    let (_, members) = db.crew_get("alone").unwrap().unwrap();
    assert_eq!(members.len(), 2, "includes supply the effective members");

    let neither = create(&handler, "neither", None, None).await;
    assert!(is_err(&neither), "{}", text(&neither));
    assert!(
        text(&neither).contains("members, from_ensemble, or includes"),
        "{}",
        text(&neither)
    );

    let unknown = create(&handler, "unknown", None, Some(vec!["ghost".to_string()])).await;
    assert!(is_err(&unknown), "{}", text(&unknown));
    assert!(
        text(&unknown).contains("unknown crew include 'ghost'"),
        "{}",
        text(&unknown)
    );
}

/// `crew update` with members replaces only the crew's own rows; the
/// effective list recomputes from the untouched include.
#[tokio::test]
async fn crew_update_members_keeps_included_rows_out_of_own() {
    let (_dir, db, handler) = endpoint_test_handler();
    let created = create(&handler, "base", Some(vec![member_json("y")]), None).await;
    assert!(!is_err(&created), "{}", text(&created));
    let created = create(
        &handler,
        "top",
        Some(vec![member_json("x")]),
        Some(vec!["base".to_string()]),
    )
    .await;
    assert!(!is_err(&created), "{}", text(&created));

    let updated = call_resource_action(
        &handler,
        "crew",
        "update",
        params_id(CrewUpdateParams {
            name: "top".to_string(),
            members: Some(vec![member_json("z")]),
            description: None,
            includes: None,
            rename: None,
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&updated), "{}", text(&updated));

    let own = db.crew_own_members_of("top").unwrap();
    assert_eq!(own.len(), 1);
    assert_eq!(own[0].platform, "z");
    let (_, effective) = db.crew_get("top").unwrap().unwrap();
    assert_eq!(
        effective
            .iter()
            .map(|member| member.platform.clone())
            .collect::<Vec<_>>(),
        vec!["z", "y"]
    );

    // An empty include list clears the composition; the crew stands alone.
    let cleared = call_resource_action(
        &handler,
        "crew",
        "update",
        params_id(CrewUpdateParams {
            name: "top".to_string(),
            members: None,
            description: None,
            includes: Some(vec![]),
            rename: None,
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&cleared), "{}", text(&cleared));
    let (_, effective) = db.crew_get("top").unwrap().unwrap();
    assert_eq!(
        effective
            .iter()
            .map(|member| member.platform.clone())
            .collect::<Vec<_>>(),
        vec!["z"]
    );
}
