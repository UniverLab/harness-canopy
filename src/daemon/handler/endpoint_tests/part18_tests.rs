//! Part 18 of `endpoint_tests`: sandbox mode is removed, so every `sandbox`
//! MCP action (`list`, `get`, `land`, `discard`) returns the redirect to
//! the harness global instruction file instead of sandbox data.
use super::*;

use crate::domain::instruction_file::SANDBOX_REMOVED_REDIRECT;

async fn sandbox_text<P: serde::Serialize>(
    handler: &TaskTriggerHandler,
    action: &str,
    params: P,
) -> String {
    let result = call_resource_action(handler, "sandbox", action, params)
        .await
        .unwrap();
    assert!(
        is_err(&result),
        "sandbox {action} must error: {}",
        text(&result)
    );
    text(&result)
}

#[tokio::test]
async fn sandbox_list_errors_with_redirect() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let out = sandbox_text(
        &handler,
        "list",
        params_id(SandboxListParams {
            graph_id: None,
            status: None,
        }),
    )
    .await;
    assert!(out.contains(SANDBOX_REMOVED_REDIRECT), "{out}");
    assert!(out.contains("global-harness-pil"), "{out}");
}

#[tokio::test]
async fn sandbox_get_errors_with_redirect() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let out = sandbox_text(
        &handler,
        "get",
        params_id(SandboxIdParams {
            id: "nope".to_string(),
        }),
    )
    .await;
    assert!(out.contains(SANDBOX_REMOVED_REDIRECT), "{out}");
}

#[tokio::test]
async fn sandbox_land_errors_with_redirect() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let out = sandbox_text(
        &handler,
        "land",
        params_id(SandboxIdParams {
            id: "nope".to_string(),
        }),
    )
    .await;
    assert!(out.contains(SANDBOX_REMOVED_REDIRECT), "{out}");
}

#[tokio::test]
async fn sandbox_discard_errors_with_redirect() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let out = sandbox_text(
        &handler,
        "discard",
        params_id(SandboxDiscardParams {
            id: "nope".to_string(),
            force: None,
        }),
    )
    .await;
    assert!(out.contains(SANDBOX_REMOVED_REDIRECT), "{out}");
}

/// Project registry `list` / `unregister` endpoint coverage (moved from
/// part09 to keep part09 under the test-file line limit).

#[tokio::test]
async fn project_list_empty_registry_returns_zero_count() {
    let (_dir, _db, handler) = endpoint_test_handler();

    let listed = call_resource_action(
        &handler,
        "project",
        "list",
        params_id(ProjectListParams {
            include_stale: None,
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&listed), "{}", text(&listed));
    let value: serde_json::Value = serde_json::from_str(&raw_text(&listed)).unwrap();
    assert_eq!(value["count"], 0);
    assert_eq!(value["projects"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn project_list_returns_registry_ordered_by_name_then_hash() {
    let (_dir, db, handler) = endpoint_test_handler();
    let base = tempdir().unwrap();
    // `created_at` is second-granularity, so these two rapid inserts tie
    // and `list_projects` (ORDER BY `created_at` DESC) falls back to rowid
    // order — beta first. Without the `name ASC, hash ASC` sort in
    // `project_list_impl` the rows would come back beta-first.
    for name in ["beta-proj", "alpha-proj"] {
        let dir = base.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        db.register_project_path(&dir).unwrap();
    }

    let listed = call_resource_action(
        &handler,
        "project",
        "list",
        params_id(ProjectListParams {
            include_stale: Some(true),
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&listed), "{}", text(&listed));
    let value: serde_json::Value = serde_json::from_str(&raw_text(&listed)).unwrap();
    assert_eq!(value["count"], 2);
    let projects = value["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 2);
    assert_eq!(projects[0]["name"].as_str(), Some("alpha-proj"));
    assert_eq!(projects[1]["name"].as_str(), Some("beta-proj"));
    for project in projects {
        for key in [
            "hash",
            "path",
            "name",
            "description",
            "tags",
            "created_at",
            "indexed_at",
        ] {
            assert!(project.get(key).is_some(), "list entry must carry `{key}`");
        }
    }
}

#[tokio::test]
async fn project_unregister_by_hash_removes_the_row() {
    let (_dir, db, handler) = endpoint_test_handler();
    let base = tempdir().unwrap();
    let dir = base.path().join("unregister-me");
    std::fs::create_dir_all(&dir).unwrap();
    let project = db.register_project_path(&dir).unwrap();

    let removed = call_resource_action(
        &handler,
        "project",
        "unregister",
        params_id(ProjectUnregisterParams {
            project_hash: Some(project.hash.clone()),
            path: None,
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&removed), "{}", text(&removed));
    let value: serde_json::Value = serde_json::from_str(&raw_text(&removed)).unwrap();
    assert_eq!(value["unregistered"], true);
    assert_eq!(value["hash"], project.hash);
    assert_eq!(value["path"], project.path);
    assert!(db.get_project(&project.hash).unwrap().is_none());
}

#[tokio::test]
async fn project_unregister_by_path_removes_the_row() {
    let (_dir, db, handler) = endpoint_test_handler();
    let base = tempdir().unwrap();
    let dir = base.path().join("unregister-by-path");
    std::fs::create_dir_all(&dir).unwrap();
    let project = db.register_project_path(&dir).unwrap();

    let removed = call_resource_action(
        &handler,
        "project",
        "unregister",
        params_id(ProjectUnregisterParams {
            project_hash: None,
            path: Some(dir.to_string_lossy().to_string()),
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&removed), "{}", text(&removed));
    let value: serde_json::Value = serde_json::from_str(&raw_text(&removed)).unwrap();
    assert_eq!(value["unregistered"], true);
    assert_eq!(value["hash"], project.hash);
    assert!(db.get_project(&project.hash).unwrap().is_none());
}

#[tokio::test]
async fn project_unregister_missing_target_is_an_explicit_error() {
    let (_dir, _db, handler) = endpoint_test_handler();

    let missing_hash = call_resource_action(
        &handler,
        "project",
        "unregister",
        params_id(ProjectUnregisterParams {
            project_hash: Some("not-a-real-hash".to_string()),
            path: None,
        }),
    )
    .await
    .unwrap();
    assert!(is_err(&missing_hash));
    assert!(
        text(&missing_hash).contains("No project registered with hash 'not-a-real-hash'"),
        "{}",
        text(&missing_hash)
    );

    let missing_path = call_resource_action(
        &handler,
        "project",
        "unregister",
        params_id(ProjectUnregisterParams {
            project_hash: None,
            path: Some("/definitely/does/not/exist/anywhere".to_string()),
        }),
    )
    .await
    .unwrap();
    assert!(is_err(&missing_path));
    assert!(
        text(&missing_path).contains("No project registered at path"),
        "{}",
        text(&missing_path)
    );
}

#[tokio::test]
async fn project_unregister_rejects_neither_or_both_targets() {
    let (_dir, _db, handler) = endpoint_test_handler();

    let neither = call_resource_action(
        &handler,
        "project",
        "unregister",
        params_id(ProjectUnregisterParams {
            project_hash: None,
            path: None,
        }),
    )
    .await
    .unwrap();
    assert!(is_err(&neither));

    let base = tempdir().unwrap();
    let both = call_resource_action(
        &handler,
        "project",
        "unregister",
        params_id(ProjectUnregisterParams {
            project_hash: Some("some-hash".to_string()),
            path: Some(base.path().to_string_lossy().to_string()),
        }),
    )
    .await
    .unwrap();
    assert!(is_err(&both));

    // Unknown parameters are still refused by the action validator.
    let bogus = call_resource_action_value(
        &handler,
        "project",
        "list",
        serde_json::json!({ "bogus_param": true }),
    )
    .await;
    assert!(bogus.is_err(), "unknown list param must be refused");
}

#[tokio::test]
async fn project_list_no_longer_returns_an_unregistered_project() {
    let (_dir, db, handler) = endpoint_test_handler();
    let base = tempdir().unwrap();
    let keep_dir = base.path().join("keep-proj");
    let drop_dir = base.path().join("drop-proj");
    std::fs::create_dir_all(&keep_dir).unwrap();
    std::fs::create_dir_all(&drop_dir).unwrap();
    let keep = db.register_project_path(&keep_dir).unwrap();
    let drop = db.register_project_path(&drop_dir).unwrap();

    let removed = call_resource_action(
        &handler,
        "project",
        "unregister",
        params_id(ProjectUnregisterParams {
            project_hash: Some(drop.hash.clone()),
            path: None,
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&removed), "{}", text(&removed));

    let listed = call_resource_action(
        &handler,
        "project",
        "list",
        params_id(ProjectListParams {
            include_stale: None,
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&listed), "{}", text(&listed));
    let value: serde_json::Value = serde_json::from_str(&raw_text(&listed)).unwrap();
    assert_eq!(value["count"], 1);
    let projects = value["projects"].as_array().unwrap();
    assert_eq!(projects[0]["hash"], keep.hash);
}
