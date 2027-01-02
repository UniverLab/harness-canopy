//! `spec_edit approve_review`: the operator override for a spec review that
//! did not converge. Node-bound requests are refused before the spec is
//! read; the approval records the mandatory reason as the finding and
//! enqueues the spec into its pending `queue_id`.
use super::*;
use crate::domain::graphs::{SpecReviewFinding, SpecReviewState};
use crate::domain::queues::Queue;
use crate::shared::sync_identity::{
    CANOPY_GRAPH_ID_ENV, CANOPY_GRAPH_ID_HEADER, CANOPY_MCP_PROFILE_ENV, CANOPY_MCP_PROFILE_HEADER,
    CANOPY_NODE_ID_ENV, CANOPY_NODE_ID_HEADER, CANOPY_NODE_RUN_ID_ENV, CANOPY_NODE_RUN_ID_HEADER,
};

/// RAII guard over the four env vars the node-bound check reads: the
/// `CANOPY_*` graph-identity triple and `CANOPY_MCP_PROFILE`. The gate runs
/// tests inside a node run, so these are set in the test environment and
/// must be cleared (or pinned) per test. Safe under `cargo nextest` (one
/// process per test).
pub(super) struct CanopyEnv {
    prev: Vec<(String, Option<std::ffi::OsString>)>,
}

const ENV_VARS: [&str; 4] = [
    CANOPY_GRAPH_ID_ENV,
    CANOPY_NODE_ID_ENV,
    CANOPY_NODE_RUN_ID_ENV,
    CANOPY_MCP_PROFILE_ENV,
];

impl CanopyEnv {
    pub(super) fn apply(vars: &[(&str, &str)]) -> Self {
        let prev = ENV_VARS
            .iter()
            .map(|name| (name.to_string(), std::env::var_os(name)))
            .collect();
        for name in ENV_VARS {
            unsafe { std::env::remove_var(name) };
        }
        for (name, value) in vars {
            unsafe { std::env::set_var(name, value) };
        }
        Self { prev }
    }

    pub(super) fn operator() -> Self {
        Self::apply(&[])
    }
}

impl Drop for CanopyEnv {
    fn drop(&mut self) {
        for (name, value) in &self.prev {
            match value {
                Some(v) => unsafe { std::env::set_var(name, v) },
                None => unsafe { std::env::remove_var(name) },
            }
        }
    }
}

/// A spec in the given review state, standalone when `graph_id` is `None`.
fn insert_review_spec(
    db: &Database,
    graph_id: Option<&str>,
    name: &str,
    review_state: SpecReviewState,
) -> GraphSpec {
    let spec = GraphSpec {
        intent: None,
        id: uuid::Uuid::new_v4().to_string(),
        graph_id: graph_id.map(str::to_string),
        name: name.to_string(),
        description: Some(valid_spec_description()),
        position: 0,
        parallelizable: false,
        status: GraphSpecStatus::Pending,
        started_at: None,
        completed_at: None,
        spec_start_head: None,
        spec_start_dirty: None,
        spec_end_dirty: None,
        spec_end_dirty_paths: None,
        spec_committed_head: None,
        workdir: None,
        completed_via: None,
        completed_via_reason: None,
        completed_via_at: None,
        spec_type: None,
        spec_scope: None,
        spec_code: None,
        review_state,
        review_findings: None,
        created_by_session: None,
    };
    db.insert_graph_spec(&spec).unwrap();
    spec
}

fn insert_queue(db: &Database, id: &str, name: &str) {
    db.insert_queue(&Queue {
        id: id.to_string(),
        name: name.to_string(),
        created_at: chrono::Utc::now(),
    })
    .unwrap();
}

/// `spec_edit approve_review` as an operator call (no request parts).
async fn approve_review(
    handler: &TaskTriggerHandler,
    spec_id: &str,
    reason: &str,
) -> CallToolResult {
    call_resource_action(
        handler,
        "spec_edit",
        "approve_review",
        params_id(serde_json::json!({ "spec_id": spec_id, "reason": reason })),
    )
    .await
    .unwrap()
}

/// `spec_edit approve_review` carrying explicit request `Parts` (headers),
/// the way the HTTP transport delivers them.
async fn approve_review_with_parts(
    handler: &TaskTriggerHandler,
    spec_id: &str,
    reason: &str,
    parts: Option<axum::http::request::Parts>,
) -> CallToolResult {
    let value = serde_json::json!({
        "action": "approve_review",
        "spec_id": spec_id,
        "reason": reason,
    });
    let object =
        crate::daemon::actions::ActionObject(value.as_object().cloned().expect("object params"));
    handler
        .spec_edit(Parameters(SpecEditObject(object)), OptionalExtension(parts))
        .await
        .unwrap()
}

pub(super) fn parts_with_headers(headers: &[(&str, &str)]) -> axum::http::request::Parts {
    let mut map = axum::http::HeaderMap::new();
    for (name, value) in headers {
        map.insert(
            axum::http::HeaderName::try_from(*name).unwrap(),
            axum::http::HeaderValue::from_str(value).unwrap(),
        );
    }
    let (mut parts, _) = axum::http::Request::builder()
        .body(())
        .unwrap()
        .into_parts();
    parts.headers = map;
    parts
}

fn operator_finding(spec: &GraphSpec) -> &SpecReviewFinding {
    let findings = spec.review_findings.as_ref().expect("findings recorded");
    assert_eq!(
        findings.len(),
        1,
        "override replaces findings: {findings:?}"
    );
    &findings[0]
}

#[tokio::test]
async fn approve_review_in_review_with_pending_queue_approves_and_enqueues() {
    let _env = CanopyEnv::operator();
    let (_dir, db, handler) = endpoint_test_handler();
    let spec = insert_review_spec(&db, None, "Stuck review", SpecReviewState::InReview);
    insert_queue(&db, "q1", "release train");
    db.set_spec_review_queue(&spec.id, "q1").unwrap();

    let result = approve_review(&handler, &spec.id, "five rounds, wording only").await;
    assert!(!is_err(&result), "{}", text(&result));
    let body = raw_text(&result);
    assert!(
        body.contains("Spec 'Stuck review' review approved by operator."),
        "{body}"
    );
    assert!(
        body.contains("Enqueued into queue 'release train'."),
        "{body}"
    );

    let stored = db.get_graph_spec(&spec.id).unwrap().unwrap();
    assert_eq!(stored.review_state, SpecReviewState::Approved);
    let finding = operator_finding(&stored);
    assert_eq!(finding.severity, "info");
    assert_eq!(
        finding.text,
        "approved by operator: five rounds, wording only"
    );
    // The stored queue id was consumed by the approval.
    assert!(db.take_spec_review_queue(&spec.id).unwrap().is_none());
    // Exactly one membership.
    assert_eq!(
        db.list_queue_member_spec_ids("q1").unwrap(),
        vec![spec.id.clone()]
    );
}

#[tokio::test]
async fn approve_review_rejected_and_review_error_specs() {
    let _env = CanopyEnv::operator();
    let (_dir, db, handler) = endpoint_test_handler();
    for (name, state) in [
        ("Rejected spec", SpecReviewState::Rejected),
        ("Errored spec", SpecReviewState::ReviewError),
    ] {
        let spec = insert_review_spec(&db, None, name, state);
        let result = approve_review(&handler, &spec.id, "operator decision").await;
        assert!(!is_err(&result), "{name}: {}", text(&result));
        let stored = db.get_graph_spec(&spec.id).unwrap().unwrap();
        assert_eq!(stored.review_state, SpecReviewState::Approved, "{name}");
        assert_eq!(
            operator_finding(&stored).text,
            "approved by operator: operator decision"
        );
    }
}

#[tokio::test]
async fn approve_review_deleted_pending_queue_approves_without_enqueue_sentence() {
    let _env = CanopyEnv::operator();
    let (_dir, db, handler) = endpoint_test_handler();
    let spec = insert_review_spec(&db, None, "Orphaned queue", SpecReviewState::InReview);
    // A stored queue id whose queue row is gone.
    db.set_spec_review_queue(&spec.id, "ghost-queue").unwrap();

    let result = approve_review(&handler, &spec.id, "queue was deleted").await;
    assert!(!is_err(&result), "{}", text(&result));
    let body = raw_text(&result);
    assert!(body.contains("review approved by operator."), "{body}");
    assert!(!body.contains("Enqueued"), "{body}");

    let stored = db.get_graph_spec(&spec.id).unwrap().unwrap();
    assert_eq!(stored.review_state, SpecReviewState::Approved);
}

#[tokio::test]
async fn approve_review_refuses_blank_overlong_unknown_and_unapprovable_specs() {
    let _env = CanopyEnv::operator();
    let (_dir, db, handler) = endpoint_test_handler();
    let spec = insert_review_spec(&db, None, "In review", SpecReviewState::InReview);

    let blank = approve_review(&handler, &spec.id, "   ").await;
    assert!(is_err(&blank));
    assert!(
        text(&blank).contains("reason must not be blank."),
        "{}",
        text(&blank)
    );

    let overlong = approve_review(&handler, &spec.id, &"a".repeat(501)).await;
    assert!(is_err(&overlong));
    assert!(
        text(&overlong).contains("reason is longer than 500 characters."),
        "{}",
        text(&overlong)
    );

    // 500 characters of multi-byte text is within the limit.
    let multibyte = approve_review(&handler, &spec.id, &"é".repeat(500)).await;
    assert!(!is_err(&multibyte), "{}", text(&multibyte));

    // Restore an in-review state for the remaining refusals (the
    // multi-byte call above approved it).
    db.set_spec_review_result(&spec.id, SpecReviewState::InReview, None)
        .unwrap();

    let unknown = approve_review(&handler, "ghost-spec", "x").await;
    assert!(is_err(&unknown));
    assert!(text(&unknown).contains("not found"), "{}", text(&unknown));

    for (name, state) in [
        ("Never reviewed", SpecReviewState::Unreviewed),
        ("Already approved", SpecReviewState::Approved),
    ] {
        let other = insert_review_spec(&db, None, name, state);
        let refused = approve_review(&handler, &other.id, "x").await;
        assert!(is_err(&refused), "{name}");
        assert!(
            text(&refused).contains(
                "only a spec whose review is open, rejected or errored can be approved by the operator."
            ),
            "{name}: {}",
            text(&refused)
        );
    }
    // Nothing changed on the refused calls.
    let stored = db.get_graph_spec(&spec.id).unwrap().unwrap();
    assert_eq!(stored.review_state, SpecReviewState::InReview);
}

#[tokio::test]
async fn approve_review_db_returns_none_for_approved_or_running_graph() {
    let _env = CanopyEnv::operator();
    let (dir, db, handler) = endpoint_test_handler();

    // State `approved`: the transaction's re-check refuses.
    let approved = insert_review_spec(&db, None, "Done", SpecReviewState::Approved);
    assert!(db
        .approve_spec_review_by_operator(&approved.id, "x")
        .unwrap()
        .is_none());
    let refused = approve_review(&handler, &approved.id, "x").await;
    assert!(is_err(&refused));

    // Bound to a running graph: the transaction's re-check refuses, and the
    // handler refuses earlier with its own running text.
    let graph = insert_test_graph(&db, dir.path());
    let bound = insert_review_spec(&db, Some(&graph.id), "Bound", SpecReviewState::InReview);
    db.update_graph_status(&graph.id, GraphStatus::Running, None, None)
        .unwrap();
    assert!(db
        .approve_spec_review_by_operator(&bound.id, "x")
        .unwrap()
        .is_none());
    let refused = approve_review(&handler, &bound.id, "x").await;
    assert!(is_err(&refused));
    assert!(
        text(&refused).contains("spec is running; its review can no longer change."),
        "{}",
        text(&refused)
    );
}

#[tokio::test]
async fn approve_review_refuses_node_bound_requests_before_reading_the_spec() {
    let (_dir, db, handler) = endpoint_test_handler();
    let spec = insert_review_spec(&db, None, "Node target", SpecReviewState::InReview);

    let node_headers = [
        (CANOPY_GRAPH_ID_HEADER, "graph-1"),
        (CANOPY_NODE_ID_HEADER, "node-1"),
        (CANOPY_NODE_RUN_ID_HEADER, "run-1"),
    ];

    // Graph identity via request headers — refused whatever the run's
    // status (the check never looks at one).
    {
        let _env = CanopyEnv::operator();
        let parts = parts_with_headers(&node_headers);
        let result = approve_review_with_parts(&handler, &spec.id, "x", Some(parts)).await;
        assert!(is_err(&result), "headers identity: {}", text(&result));
        assert!(
            text(&result).contains(
                "spec review approval belongs to the operator; a node session cannot approve a spec."
            ),
            "{}",
            text(&result)
        );
    }

    // Graph identity via the environment triple.
    {
        let _env = CanopyEnv::apply(&[
            (CANOPY_GRAPH_ID_ENV, "graph-1"),
            (CANOPY_NODE_ID_ENV, "node-1"),
            (CANOPY_NODE_RUN_ID_ENV, "run-1"),
        ]);
        let result = approve_review(&handler, &spec.id, "x").await;
        assert!(is_err(&result), "env identity: {}", text(&result));
        assert!(text(&result).contains("cannot approve a spec."));
    }

    // The `node` MCP profile via header, without any graph identity.
    {
        let _env = CanopyEnv::operator();
        let parts = parts_with_headers(&[(CANOPY_MCP_PROFILE_HEADER, "node")]);
        let result = approve_review_with_parts(&handler, &spec.id, "x", Some(parts)).await;
        assert!(is_err(&result), "profile header: {}", text(&result));
        assert!(text(&result).contains("cannot approve a spec."));
    }

    // The `node` MCP profile via environment.
    {
        let _env = CanopyEnv::apply(&[(CANOPY_MCP_PROFILE_ENV, "node")]);
        let result = approve_review(&handler, &spec.id, "x").await;
        assert!(is_err(&result), "profile env: {}", text(&result));
        assert!(text(&result).contains("cannot approve a spec."));
    }

    // None of the refused calls changed anything — not even for a spec id
    // that does not exist (the refusal precedes the read).
    {
        let _env = CanopyEnv::operator();
        let parts = parts_with_headers(&node_headers);
        let ghost = approve_review_with_parts(&handler, "ghost-spec", "x", Some(parts)).await;
        assert!(is_err(&ghost));
        assert!(
            text(&ghost).contains("cannot approve a spec."),
            "{}",
            text(&ghost)
        );
    }
    let stored = db.get_graph_spec(&spec.id).unwrap().unwrap();
    assert_eq!(stored.review_state, SpecReviewState::InReview);
    assert!(stored.review_findings.is_none());
}

#[tokio::test]
async fn approve_review_update_returns_the_spec_to_review() {
    let _env = CanopyEnv::operator();
    let (_dir, db, handler) = endpoint_test_handler();
    // Turn the global spec review on for this isolated HOME so the update
    // below re-triggers review.
    let home = std::env::var("HOME").unwrap();
    let canopy = std::path::Path::new(&home).join(".canopy");
    std::fs::create_dir_all(&canopy).unwrap();
    std::fs::write(
        canopy.join("config.toml"),
        "[spec_review]\nenabled = true\nplatform = \"stub\"\nmodel = \"m\"\n",
    )
    .unwrap();

    let spec = insert_review_spec(
        &db,
        None,
        "Updated after override",
        SpecReviewState::InReview,
    );
    let approved = approve_review(&handler, &spec.id, "closed by operator").await;
    assert!(!is_err(&approved), "{}", text(&approved));
    assert_eq!(
        db.get_graph_spec(&spec.id).unwrap().unwrap().review_state,
        SpecReviewState::Approved
    );

    let updated = call_resource_action(
        &handler,
        "spec_edit",
        "update",
        params_id(serde_json::json!({
            "spec_id": spec.id,
            "intent": "a fresh intent after the update",
        })),
    )
    .await
    .unwrap();
    assert!(!is_err(&updated), "{}", text(&updated));
    assert_eq!(
        db.get_graph_spec(&spec.id).unwrap().unwrap().review_state,
        SpecReviewState::Unreviewed
    );
}
