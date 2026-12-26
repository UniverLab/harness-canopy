//! Part 31 of `endpoint_tests`: the intelligence lifecycle over MCP.
//! Archive, supersede and restore through `intelligence_admin`, and the
//! `include_inactive` reads on search, context and walk — including the
//! self, cycle and cross-project guards and the inactive marking.
use super::*;

/// Upsert one fact with `id`, failing the test on error.
async fn upsert_lifecycle_fact(
    handler: &TaskTriggerHandler,
    id: &str,
    token: &str,
    project_hash: Option<String>,
) {
    let made = handler
        .intelligence_upsert(
            Parameters(IntelligenceUpsertParams {
                node_data: IntelligenceNodeParams {
                    id: Some(id.to_string()),
                    kind: Some("fact".to_string()),
                    status: None,
                    title: Some(format!("{token} {id}")),
                    body: Some(format!("{token} body")),
                    body_replace: None,
                    metadata: None,
                    project_hash: project_hash.map(Some),
                    session_id: None,
                    relations: None,
                },
            }),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(!is_err(&made), "{}", text(&made));
}

/// Search over MCP and parse the JSON body.
async fn search_lifecycle(
    handler: &TaskTriggerHandler,
    query: &str,
    include_inactive: bool,
) -> serde_json::Value {
    let found = handler
        .intelligence_search(
            Parameters(IntelligenceSearchParams {
                include_inactive,
                query: query.to_string(),
                kind: Some("fact".to_string()),
                limit: Some(50),
                project_hash: None,
                depth: None,
            }),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(!is_err(&found), "{}", text(&found));
    serde_json::from_str(&raw_text(&found)).expect("search is json")
}

/// Ids of the search result rows.
fn result_ids(body: &serde_json::Value) -> Vec<String> {
    body["results"]
        .as_array()
        .expect("results array")
        .iter()
        .map(|row| row["id"].as_str().expect("row id").to_string())
        .collect()
}

/// Walk `node` one hop over MCP and parse the JSON body.
async fn walk_lifecycle(
    handler: &TaskTriggerHandler,
    node: &str,
    include_inactive: bool,
) -> serde_json::Value {
    let walked = call_resource_action(
        handler,
        "intelligence_admin",
        "walk",
        params_id(IntelligenceGraphWalkParams {
            include_inactive,
            node_id: node.to_string(),
            depth: Some(1),
            compact: None,
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&walked), "{}", text(&walked));
    serde_json::from_str(&raw_text(&walked)).expect("walk is json")
}

/// Full unscoped context over MCP, as raw text.
async fn context_lifecycle(handler: &TaskTriggerHandler, include_inactive: bool) -> String {
    let out = handler
        .intelligence_get_context(
            Parameters(IntelligenceGetContextParams {
                include_inactive,
                scope: "full".to_string(),
                project_hash: None,
                depth: None,
            }),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(!is_err(&out), "{}", text(&out));
    raw_text(&out)
}

/// The one result row with `id`.
fn result_row<'a>(body: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
    body["results"]
        .as_array()
        .expect("results array")
        .iter()
        .find(|row| row["id"] == id)
        .unwrap_or_else(|| panic!("{id} must be among the results: {body}"))
}

#[tokio::test]
async fn lifecycle_archive_hides_and_restore_returns_over_mcp() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let token = "lifecyclequux";
    upsert_lifecycle_fact(&handler, "lc-arch", token, None).await;
    upsert_lifecycle_fact(&handler, "lc-keep", token, None).await;

    let archived = call_resource_action(
        &handler,
        "intelligence_admin",
        "archive",
        params_id(IntelligenceArchiveNodeParams {
            node_id: "lc-arch".to_string(),
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&archived), "{}", text(&archived));
    assert!(raw_text(&archived).contains("\"lifecycle\": \"archived\""));

    let hidden = search_lifecycle(&handler, token, false).await;
    assert_eq!(result_ids(&hidden), vec!["lc-keep".to_string()]);

    let shown = search_lifecycle(&handler, token, true).await;
    assert_eq!(result_ids(&shown).len(), 2);
    let row = result_row(&shown, "lc-arch");
    assert_eq!(row["lifecycle"], "archived", "{row}");
    assert!(row.get("superseded_by").is_none(), "{row}");

    let restored = call_resource_action(
        &handler,
        "intelligence_admin",
        "restore",
        params_id(IntelligenceRestoreNodeParams {
            node_id: "lc-arch".to_string(),
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&restored), "{}", text(&restored));

    let back = search_lifecycle(&handler, token, false).await;
    assert_eq!(result_ids(&back).len(), 2);
}

#[tokio::test]
async fn lifecycle_supersede_links_replacement_and_guards_over_mcp() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let token = "lifecyclesup";
    upsert_lifecycle_fact(&handler, "lc-old", token, None).await;
    upsert_lifecycle_fact(&handler, "lc-new", token, None).await;

    let done = call_resource_action(
        &handler,
        "intelligence_admin",
        "supersede",
        params_id(IntelligenceSupersedeNodeParams {
            node_id: "lc-old".to_string(),
            replacement_id: "lc-new".to_string(),
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&done), "{}", text(&done));
    let done_body = raw_text(&done);
    assert!(
        done_body.contains("\"lifecycle\": \"superseded\""),
        "{done_body}"
    );
    assert!(done_body.contains("lc-new"), "{done_body}");

    let hidden = search_lifecycle(&handler, token, false).await;
    assert_eq!(result_ids(&hidden), vec!["lc-new".to_string()]);

    let shown = search_lifecycle(&handler, token, true).await;
    let row = result_row(&shown, "lc-old");
    assert_eq!(row["lifecycle"], "superseded", "{row}");
    assert_eq!(row["superseded_by"], "lc-new", "{row}");

    let again = call_resource_action(
        &handler,
        "intelligence_admin",
        "supersede",
        params_id(IntelligenceSupersedeNodeParams {
            node_id: "lc-new".to_string(),
            replacement_id: "lc-old".to_string(),
        }),
    )
    .await
    .unwrap();
    assert!(is_err(&again), "a replacement cycle must be refused");
    assert!(text(&again).contains("cycle"), "{}", text(&again));

    let itself = call_resource_action(
        &handler,
        "intelligence_admin",
        "supersede",
        params_id(IntelligenceSupersedeNodeParams {
            node_id: "lc-new".to_string(),
            replacement_id: "lc-new".to_string(),
        }),
    )
    .await
    .unwrap();
    assert!(is_err(&itself), "a self-supersede must be refused");
    assert!(text(&itself).contains("itself"), "{}", text(&itself));
}

#[tokio::test]
async fn lifecycle_supersede_rejects_a_cross_project_replacement_over_mcp() {
    let (_dir, db, handler) = endpoint_test_handler();
    let dir_a = tempdir().unwrap();
    let dir_b = tempdir().unwrap();
    let hash_a = db.register_project_path(dir_a.path()).unwrap().hash;
    let hash_b = db.register_project_path(dir_b.path()).unwrap().hash;
    upsert_lifecycle_fact(&handler, "lc-a", "lifecyclecross", Some(hash_a)).await;
    upsert_lifecycle_fact(&handler, "lc-b", "lifecyclecross", Some(hash_b)).await;

    let crossed = call_resource_action(
        &handler,
        "intelligence_admin",
        "supersede",
        params_id(IntelligenceSupersedeNodeParams {
            node_id: "lc-a".to_string(),
            replacement_id: "lc-b".to_string(),
        }),
    )
    .await
    .unwrap();
    assert!(
        is_err(&crossed),
        "a cross-project supersede must be refused"
    );
    assert!(
        text(&crossed).contains("different project"),
        "{}",
        text(&crossed)
    );
}

#[tokio::test]
async fn lifecycle_walk_marks_inactive_nodes_over_mcp() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let token = "lifecyclewalk";
    upsert_lifecycle_fact(&handler, "lc-wroot", token, None).await;
    upsert_lifecycle_fact(&handler, "lc-warch", token, None).await;
    // Link the root to the node that is about to be archived.
    let linked = handler
        .intelligence_upsert(
            Parameters(IntelligenceUpsertParams {
                node_data: IntelligenceNodeParams {
                    id: Some("lc-wroot".to_string()),
                    kind: None,
                    status: None,
                    title: None,
                    body: None,
                    body_replace: None,
                    metadata: None,
                    project_hash: None,
                    session_id: None,
                    relations: Some(vec![IntelligenceRelationParams {
                        to_node_id: "lc-warch".to_string(),
                        relation: "depends_on".to_string(),
                        weight: None,
                    }]),
                },
            }),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(!is_err(&linked), "{}", text(&linked));

    let archived = call_resource_action(
        &handler,
        "intelligence_admin",
        "archive",
        params_id(IntelligenceArchiveNodeParams {
            node_id: "lc-warch".to_string(),
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&archived), "{}", text(&archived));

    let hidden = walk_lifecycle(&handler, "lc-wroot", false).await;
    assert!(
        hidden["nodes"]
            .as_array()
            .expect("nodes array")
            .iter()
            .all(|node| node["id"] != "lc-warch"),
        "an archived neighbour must not leak into a default walk: {hidden}"
    );

    let shown = walk_lifecycle(&handler, "lc-wroot", true).await;
    let neighbour = shown["nodes"]
        .as_array()
        .expect("nodes array")
        .iter()
        .find(|node| node["id"] == "lc-warch")
        .expect("an included walk must carry the archived neighbour");
    assert_eq!(neighbour["lifecycle"], "archived", "{neighbour}");

    // The root is always returned, even when it is archived itself: it must
    // then carry its own state.
    let root_archived = call_resource_action(
        &handler,
        "intelligence_admin",
        "archive",
        params_id(IntelligenceArchiveNodeParams {
            node_id: "lc-wroot".to_string(),
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&root_archived), "{}", text(&root_archived));
    let rooted = walk_lifecycle(&handler, "lc-wroot", true).await;
    assert_eq!(rooted["root"]["lifecycle"], "archived", "{rooted}");
}

#[tokio::test]
async fn lifecycle_get_context_hides_and_shows_inactive_over_mcp() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let token = "lifecyclectx";
    upsert_lifecycle_fact(&handler, "lc-ctx", token, None).await;

    let archived = call_resource_action(
        &handler,
        "intelligence_admin",
        "archive",
        params_id(IntelligenceArchiveNodeParams {
            node_id: "lc-ctx".to_string(),
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&archived), "{}", text(&archived));

    let hidden = context_lifecycle(&handler, false).await;
    assert!(!hidden.contains(token), "default context must hide it");

    let shown = context_lifecycle(&handler, true).await;
    assert!(
        shown.contains(token),
        "included context must show it: {shown}"
    );
    assert!(
        shown.contains("\"lifecycle\": \"archived\"")
            || shown.contains("\"lifecycle\":\"archived\""),
        "an included inactive node must carry its state: {shown}"
    );
}
