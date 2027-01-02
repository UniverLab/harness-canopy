//! `graph_control preflight` reports a default-branch warning as the
//! `default_branch_warning` key. Warning only: the preflight still succeeds.
use super::*;

async fn preflight_body(handler: &TaskTriggerHandler, graph_id: &str) -> serde_json::Value {
    let result = call_graph_action(
        handler,
        "graph_control",
        "preflight",
        params_id(GraphPreflightParams {
            graph_id: graph_id.to_string(),
            timeout_seconds: None,
            reviewer: None,
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&result), "{}", text(&result));
    serde_json::from_str(&raw_text(&result)).unwrap()
}

fn checkout_branch(path: &std::path::Path, branch: &str) {
    let status = std::process::Command::new("git")
        .args(["branch", "-M", branch])
        .current_dir(path)
        .status()
        .expect("git command failed to run");
    assert!(status.success(), "git branch -M {branch} failed");
}

#[tokio::test]
async fn preflight_default_branch_warns_on_main() {
    let (_dir, db, handler) = endpoint_test_handler();
    let git_dir = tempdir().unwrap();
    init_git_repo(git_dir.path());
    checkout_branch(git_dir.path(), "main");
    let lp = insert_test_graph(&db, git_dir.path());

    let body = preflight_body(&handler, &lp.id).await;
    assert_eq!(body["default_branch_warning"]["branch"], "main");
    assert!(body["default_branch_warning"]["workdir"].is_string());
    assert!(body["default_branch_warning"]["warning"]
        .as_str()
        .unwrap()
        .contains("default branch 'main'"));
}

#[tokio::test]
async fn preflight_default_branch_silent_on_feature_branch() {
    let (_dir, db, handler) = endpoint_test_handler();
    let git_dir = tempdir().unwrap();
    init_git_repo(git_dir.path());
    checkout_branch(git_dir.path(), "feat/example");
    let lp = insert_test_graph(&db, git_dir.path());

    let body = preflight_body(&handler, &lp.id).await;
    assert!(body["default_branch_warning"].is_null());
}
