//! Part 27 of `endpoint_tests`: `spec_edit create` with `queue_id` —
//! immediate enqueue while spec review is inactive, queued-for-review while
//! active with auto-enqueue on approval, never on rejection, and refusal of
//! unknown queues.
use super::*;
use crate::daemon::params::SpecCreateParams;

/// Point `HOME` at a fresh temp dir and hand back the temp dir and the guard.
fn temp_home() -> (tempfile::TempDir, HomeEnvGuard) {
    let home = tempfile::tempdir().unwrap();
    let guard = HomeEnvGuard::set(home.path());
    (home, guard)
}

/// Write a canopy config with the review on and a stub platform reviewer.
fn write_active_config(home: &std::path::Path) {
    let dir = home.join(".canopy");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.toml"),
        "[[clis]]\nname = \"stub\"\nbinary = \"stub\"\n\n[spec_review]\nenabled = true\nplatform = \"stub\"\nmodel = \"m\"\nmax_parallel = 1\n",
    )
    .unwrap();
}

fn create_params(name: &str, queue_id: Option<&str>) -> SpecCreateParams {
    SpecCreateParams {
        name: name.to_string(),
        description: valid_spec_description(),
        workdir: None,
        spec_type: None,
        spec_scope: None,
        intent: Some("cover the queue handoff".to_string()),
        queue_id: queue_id.map(str::to_string),
    }
}

fn insert_test_queue(db: &std::sync::Arc<Database>, id: &str) {
    db.insert_queue(&crate::domain::queues::Queue {
        id: id.to_string(),
        name: id.to_string(),
        created_at: chrono::Utc::now(),
    })
    .unwrap();
}

async fn create(
    handler: &TaskTriggerHandler,
    name: &str,
    queue_id: Option<&str>,
) -> rmcp::model::CallToolResult {
    call_resource_action(
        handler,
        "spec_edit",
        "create",
        params_id(create_params(name, queue_id)),
    )
    .await
    .unwrap()
}

/// While review is inactive (no reviewer configured), a create with
/// `queue_id` appends the spec to the queue immediately.
#[tokio::test]
async fn create_with_queue_id_enqueues_immediately_while_review_inactive() {
    let (_home, _guard) = temp_home();
    let (_dir, db, handler) = endpoint_test_handler();
    insert_test_queue(&db, "q1");
    let created = create(&handler, "Quiet Spec", Some("q1")).await;
    assert!(!is_err(&created), "{}", text(&created));
    let spec_id = extract_id(&created, "spec_id");
    let stored = db.get_graph_spec(&spec_id).unwrap().unwrap();
    assert_eq!(stored.review_state.as_str(), "approved");
    assert!(db.queue_has_member("q1", &spec_id).unwrap());
}

/// While review is active, a create with `queue_id` queues the spec for
/// review and the approval verdict auto-enqueues it.
#[tokio::test]
async fn create_with_queue_id_enqueues_on_approval_while_review_active() {
    use crate::graph_engine::spec_review;

    let (home, _guard) = temp_home();
    write_active_config(home.path());
    let (_dir, db, handler) = endpoint_test_handler();
    insert_test_queue(&db, "q1");
    let created = create(&handler, "Loud Spec", Some("q1")).await;
    assert!(!is_err(&created), "{}", text(&created));
    let spec_id = extract_id(&created, "spec_id");
    assert_eq!(
        db.get_graph_spec(&spec_id)
            .unwrap()
            .unwrap()
            .review_state
            .as_str(),
        "unreviewed"
    );
    assert!(!db.queue_has_member("q1", &spec_id).unwrap());
    spec_review::set_review_runner_for_tests(std::sync::Arc::new(|_, _, _| {
        Box::pin(async { Ok(r#"{"verdict":"approved","findings":[]}"#.into()) })
    }));
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    spec_review::review_one(std::sync::Arc::clone(&db), spec)
        .await
        .unwrap();
    spec_review::clear_review_runner_for_tests();
    assert_eq!(
        db.get_graph_spec(&spec_id)
            .unwrap()
            .unwrap()
            .review_state
            .as_str(),
        "approved"
    );
    assert!(db.queue_has_member("q1", &spec_id).unwrap());
}

/// A rejection never enqueues, even with a `queue_id` target stored.
#[tokio::test]
async fn create_with_queue_id_rejected_never_enqueues() {
    use crate::graph_engine::spec_review;

    let (home, _guard) = temp_home();
    write_active_config(home.path());
    let (_dir, db, handler) = endpoint_test_handler();
    insert_test_queue(&db, "q1");
    let created = create(&handler, "Doomed Spec", Some("q1")).await;
    assert!(!is_err(&created), "{}", text(&created));
    let spec_id = extract_id(&created, "spec_id");
    spec_review::set_review_runner_for_tests(std::sync::Arc::new(|_, _, _| {
        Box::pin(async {
            Ok(r#"{"verdict":"rejected","findings":[{"severity":"high","text":"bad"}]}"#.into())
        })
    }));
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    spec_review::review_one(std::sync::Arc::clone(&db), spec)
        .await
        .unwrap();
    spec_review::clear_review_runner_for_tests();
    assert_eq!(
        db.get_graph_spec(&spec_id)
            .unwrap()
            .unwrap()
            .review_state
            .as_str(),
        "rejected"
    );
    assert!(!db.queue_has_member("q1", &spec_id).unwrap());
}

/// An ambiguous `queue_id` prefix is a user-facing refusal, not an internal
/// error, and inserts nothing.
#[tokio::test]
async fn create_with_ambiguous_queue_prefix_is_refused() {
    let (_home, _guard) = temp_home();
    let (_dir, db, handler) = endpoint_test_handler();
    insert_test_queue(&db, "q-aaaaaaaa-1111");
    insert_test_queue(&db, "q-aaaaaaaa-2222");
    let created = create(&handler, "Torn Spec", Some("q-aaaaaaaa")).await;
    assert!(is_err(&created), "{}", text(&created));
    assert!(text(&created).contains("Ambiguous"), "{}", text(&created));
    assert!(
        db.list_specs(None, None, false, None).unwrap().is_empty(),
        "a refused create inserts nothing"
    );
}

/// An unknown `queue_id` is refused at create time and inserts nothing.
#[tokio::test]
async fn create_with_unknown_queue_is_refused() {
    let (_home, _guard) = temp_home();
    let (_dir, db, handler) = endpoint_test_handler();
    let created = create(&handler, "Lost Spec", Some("nope")).await;
    assert!(is_err(&created), "{}", text(&created));
    assert!(text(&created).contains("not found"), "{}", text(&created));
    assert!(
        db.list_specs(None, None, false, None).unwrap().is_empty(),
        "a refused create inserts nothing"
    );
}
