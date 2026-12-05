//! Part 26 of `endpoint_tests`: per-graph `spec_review_mode` on
//! `graph_edit` create/update, its effect on attach/update review gating,
//! and its return via `graph get`.
use super::*;

struct HomeGuard(Option<std::ffi::OsString>);

impl HomeGuard {
    fn set(path: &std::path::Path) -> Self {
        let old = std::env::var_os("HOME");
        unsafe { std::env::set_var("HOME", path) };
        Self(old)
    }
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        if let Some(value) = self.0.take() {
            unsafe { std::env::set_var("HOME", value) };
        } else {
            unsafe { std::env::remove_var("HOME") };
        }
    }
}

/// Process-wide serialiser for the tests below that swap `HOME`.
///
/// `std::env::set_var` mutates global process state, so two such tests
/// running on neighbouring threads would otherwise read each other's
/// temp-home config. Hold the guard for the whole test body.
static HOME_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Lock `HOME_SERIAL`, point `HOME` at a fresh temp dir, and hand back the
/// temp dir plus both guards. Keep all three alive for the test body.
async fn temp_home() -> (
    tempfile::TempDir,
    HomeGuard,
    tokio::sync::MutexGuard<'static, ()>,
) {
    let serial = HOME_SERIAL.lock().await;
    let home = tempfile::tempdir().unwrap();
    let guard = HomeGuard::set(home.path());
    (home, guard, serial)
}

/// Write a canopy config (plus a stub platform entry) into a private HOME.
fn write_home_config(home: &std::path::Path, review_enabled: bool) {
    let dir = home.join(".canopy");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.toml"),
        format!(
            "[[clis]]\nname = \"stub\"\nbinary = \"stub\"\n\n[spec_review]\nenabled = {review_enabled}\nplatform = \"stub\"\nmodel = \"m\"\nmax_parallel = 2\n"
        ),
    )
    .unwrap();
}

fn create_params(workdir: &str, name: &str, mode: Option<&str>) -> GraphCreateParams {
    GraphCreateParams {
        name: name.to_string(),
        description: None,
        workdir: workdir.to_string(),
        trigger: None,
        trigger_prompt: None,
        infra_node_id: None,
        allow_dirty_start: false,
        require_spec_type: false,
        spec_review_mode: mode.map(str::to_string),
        enabled: true,
        enable_at: None,
        expires_at: None,
    }
}

fn blank_update(graph_id: &str) -> GraphUpdateParams {
    GraphUpdateParams {
        graph_id: graph_id.to_string(),
        name: None,
        description: None,
        workdir: None,
        trigger: None,
        trigger_prompt: None,
        on_completed: None,
        hooks: None,
        infra_node_id: None,
        allow_dirty_start: None,
        require_spec_type: None,
        spec_review_mode: None,
        enabled: None,
        enable_at: None,
        expires_at: None,
    }
}

async fn attach(
    handler: &TaskTriggerHandler,
    graph_id: &str,
    name: &str,
    position: i64,
) -> rmcp::model::CallToolResult {
    call_graph_action(
        handler,
        "graph_edit",
        "attach_spec",
        params_id(GraphAddSpecParams {
            graph_id: graph_id.to_string(),
            name: name.to_string(),
            description: Some(valid_spec_description()),
            position,
            parallelizable: false,
            spec_type: None,
            spec_scope: None,
        }),
    )
    .await
    .unwrap()
}

/// An invalid `spec_review_mode` is refused naming the three valid values.
#[tokio::test]
async fn graph_create_invalid_spec_review_mode_is_rejected() {
    let (dir, _db, handler) = endpoint_test_handler();
    let workdir = dir.path().to_string_lossy().to_string();
    let created = call_graph_action(
        &handler,
        "graph_edit",
        "create",
        params_id(create_params(&workdir, "Mode Graph", Some("sometimes"))),
    )
    .await
    .unwrap();
    assert!(is_err(&created), "{}", text(&created));
    let body = text(&created);
    assert!(body.contains("inherit"), "{body}");
    assert!(body.contains("enabled"), "{body}");
    assert!(body.contains("disabled"), "{body}");
}

/// `enabled` without a usable reviewer is refused so specs cannot stall.
#[tokio::test]
async fn graph_create_enabled_mode_without_reviewer_is_rejected() {
    let (dir, _db, handler) = endpoint_test_handler();
    let workdir = dir.path().to_string_lossy().to_string();
    let created = call_graph_action(
        &handler,
        "graph_edit",
        "create",
        params_id(create_params(&workdir, "Mode Graph", Some("enabled"))),
    )
    .await
    .unwrap();
    assert!(is_err(&created), "{}", text(&created));
    assert!(
        text(&created).contains("spec_review.platform"),
        "{}",
        text(&created)
    );
}

/// A `disabled` graph approves an attached spec immediately, without review
/// or intent, even while the global switch is on.
#[tokio::test]
async fn attach_on_disabled_graph_skips_review_while_global_on() {
    let (home, _guard, _serial) = temp_home().await;
    write_home_config(home.path(), true);
    let (dir, db, handler) = endpoint_test_handler();
    let workdir = dir.path().to_string_lossy().to_string();

    let created = call_graph_action(
        &handler,
        "graph_edit",
        "create",
        params_id(create_params(&workdir, "Quiet Graph", Some("disabled"))),
    )
    .await
    .unwrap();
    assert!(!is_err(&created), "{}", text(&created));
    let graph_id = extract_id(&created, "graph_id");

    let added = attach(&handler, &graph_id, "Quiet Spec", 1).await;
    assert!(!is_err(&added), "{}", text(&added));
    let spec_id = extract_id(&added, "spec_id");
    let stored = db.get_graph_spec(&spec_id).unwrap().unwrap();
    assert_eq!(stored.review_state.as_str(), "approved");

    // Updating the bound spec needs no intent while its graph is disabled.
    let updated = call_resource_action(
        &handler,
        "spec_edit",
        "update",
        params_id(SpecUpdateParams {
            spec_id: spec_id.clone(),
            name: None,
            description: Some(valid_spec_description()),
            workdir: None,
            spec_type: None,
            spec_scope: None,
            intent: None,
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&updated), "{}", text(&updated));
    let stored = db.get_graph_spec(&spec_id).unwrap().unwrap();
    assert_eq!(stored.review_state.as_str(), "approved");
}

/// The same update on an `inherit` graph requires intent while global is on.
#[tokio::test]
async fn update_on_inherit_graph_requires_intent_while_global_on() {
    let (home, _guard, _serial) = temp_home().await;
    write_home_config(home.path(), true);
    let (dir, _db, handler) = endpoint_test_handler();
    let workdir = dir.path().to_string_lossy().to_string();

    let created = call_graph_action(
        &handler,
        "graph_edit",
        "create",
        params_id(create_params(&workdir, "Loud Graph", None)),
    )
    .await
    .unwrap();
    assert!(!is_err(&created), "{}", text(&created));
    let graph_id = extract_id(&created, "graph_id");
    let added = attach(&handler, &graph_id, "Loud Spec", 1).await;
    assert!(!is_err(&added), "{}", text(&added));
    let spec_id = extract_id(&added, "spec_id");

    let updated = call_resource_action(
        &handler,
        "spec_edit",
        "update",
        params_id(SpecUpdateParams {
            spec_id,
            name: None,
            description: Some(valid_spec_description()),
            workdir: None,
            spec_type: None,
            spec_scope: None,
            intent: None,
        }),
    )
    .await
    .unwrap();
    assert!(is_err(&updated), "{}", text(&updated));
    assert!(
        text(&updated).contains("intent is required"),
        "{}",
        text(&updated)
    );
}

/// An `enabled` graph queues attached specs for review even while the
/// global switch is off, and the worker processes them.
#[tokio::test]
async fn attach_on_enabled_graph_queues_review_while_global_off() {
    use crate::graph_engine::spec_review;

    let (home, _guard, _serial) = temp_home().await;
    write_home_config(home.path(), false);
    let (dir, db, handler) = endpoint_test_handler();
    let workdir = dir.path().to_string_lossy().to_string();

    let created = call_graph_action(
        &handler,
        "graph_edit",
        "create",
        params_id(create_params(&workdir, "Keen Graph", Some("enabled"))),
    )
    .await
    .unwrap();
    assert!(!is_err(&created), "{}", text(&created));
    let graph_id = extract_id(&created, "graph_id");

    let added = attach(&handler, &graph_id, "Keen Spec", 1).await;
    assert!(!is_err(&added), "{}", text(&added));
    let spec_id = extract_id(&added, "spec_id");
    assert_eq!(
        db.get_graph_spec(&spec_id)
            .unwrap()
            .unwrap()
            .review_state
            .as_str(),
        "unreviewed"
    );

    spec_review::set_review_runner_for_tests(std::sync::Arc::new(|_, _, _| {
        Box::pin(async {
            Ok("{\"verdict\":\"approve\",\"tier\":\"trivial\",\"findings\":[]}".to_string())
        })
    }));
    for _ in 0..50 {
        spec_review::run_pending_reviews(std::sync::Arc::clone(&db))
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        if db.count_in_review_specs().unwrap() == 0
            && db
                .claim_next_eligible_unreviewed_spec(false)
                .unwrap()
                .is_none()
        {
            break;
        }
    }
    spec_review::clear_review_runner_for_tests();
    assert_eq!(
        db.get_graph_spec(&spec_id)
            .unwrap()
            .unwrap()
            .review_state
            .as_str(),
        "approved"
    );
}

/// Updating a graph to `disabled` approves its queued specs at once.
#[tokio::test]
async fn graph_update_to_disabled_approves_bound_pending_specs() {
    let (home, _guard, _serial) = temp_home().await;
    write_home_config(home.path(), true);
    let (dir, db, handler) = endpoint_test_handler();
    let workdir = dir.path().to_string_lossy().to_string();

    let created = call_graph_action(
        &handler,
        "graph_edit",
        "create",
        params_id(create_params(&workdir, "Loud Graph", None)),
    )
    .await
    .unwrap();
    assert!(!is_err(&created), "{}", text(&created));
    let graph_id = extract_id(&created, "graph_id");
    let added = attach(&handler, &graph_id, "Loud Spec", 1).await;
    assert!(!is_err(&added), "{}", text(&added));
    let spec_id = extract_id(&added, "spec_id");
    assert_eq!(
        db.get_graph_spec(&spec_id)
            .unwrap()
            .unwrap()
            .review_state
            .as_str(),
        "unreviewed"
    );

    let mut update = blank_update(&graph_id);
    update.spec_review_mode = Some("disabled".to_string());
    let updated = call_graph_action(&handler, "graph_edit", "update", params_id(update))
        .await
        .unwrap();
    assert!(!is_err(&updated), "{}", text(&updated));
    assert_eq!(
        db.get_graph_spec(&spec_id)
            .unwrap()
            .unwrap()
            .review_state
            .as_str(),
        "approved"
    );
    assert_eq!(
        db.get_graph(&graph_id).unwrap().unwrap().spec_review_mode,
        crate::domain::graphs::GraphSpecReviewMode::Disabled
    );
}

/// `graph get` reports the stored mode and the resolved effective state.
#[tokio::test]
async fn graph_get_reports_spec_review_mode_and_effective() {
    let (home, _guard, _serial) = temp_home().await;
    write_home_config(home.path(), false);
    let (dir, _db, handler) = endpoint_test_handler();
    let workdir = dir.path().to_string_lossy().to_string();

    let created = call_graph_action(
        &handler,
        "graph_edit",
        "create",
        params_id(create_params(&workdir, "Keen Graph", Some("enabled"))),
    )
    .await
    .unwrap();
    assert!(!is_err(&created), "{}", text(&created));
    let graph_id = extract_id(&created, "graph_id");

    let got = call_graph_action(
        &handler,
        "graph",
        "get",
        params_id(GraphGetParams {
            graph_id: graph_id.clone(),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&got), "{}", text(&got));
    let body: serde_json::Value = serde_json::from_str(&raw_text(&got)).unwrap();
    assert_eq!(body["spec_review_mode"], "enabled");
    assert_eq!(body["spec_review_effective"], true);
}
