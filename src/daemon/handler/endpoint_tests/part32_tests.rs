//! Part 32 of `endpoint_tests`: query-telemetry wiring and the frozen
//! light-scope snapshot. The unit tests next to the telemetry helpers prove
//! the helpers work; these prove the read paths call them and that light
//! reads follow the pinned order instead of re-sorting.
use super::*;
use crate::db::intelligence::telemetry::QueryEvent;

/// Upsert one fact carrying `token` in its title and body.
async fn upsert_wire_fact(
    handler: &TaskTriggerHandler,
    id: &str,
    token: &str,
    project: Option<String>,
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
                    project_hash: project.map(Some),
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

/// Exactly one stored event; fails the test when a read wrote zero or two.
fn only_wire_event(db: &Database) -> QueryEvent {
    let events = db.stored_query_events_for_tests().unwrap();
    assert_eq!(events.len(), 1, "one read must write exactly one event");
    events.into_iter().next().unwrap()
}

#[tokio::test]
async fn search_records_one_event_with_its_results_as_hits() {
    let (_dir, db, handler) = endpoint_test_handler();
    upsert_wire_fact(&handler, "wire-search-a", "telemetrywiresearch", None).await;
    upsert_wire_fact(&handler, "wire-search-b", "telemetrywiresearch", None).await;

    let found = handler
        .intelligence_search(
            Parameters(IntelligenceSearchParams {
                include_inactive: false,
                query: "telemetrywiresearch".to_string(),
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
    let body: serde_json::Value = serde_json::from_str(&raw_text(&found)).unwrap();
    let count = body["results"].as_array().expect("results array").len();

    let event = only_wire_event(&db);
    assert_eq!(event.tool, "intelligence_search");
    assert_eq!(event.hit_count, count);
    assert_eq!(event.visited_nodes.len(), count);
}

#[tokio::test]
async fn get_context_records_one_event_under_the_scope() {
    let (_dir, db, handler) = endpoint_test_handler();
    upsert_wire_fact(&handler, "wire-ctx-a", "telemetrywirecontext", None).await;

    let out = handler
        .intelligence_get_context(
            Parameters(IntelligenceGetContextParams {
                include_inactive: false,
                scope: "full".to_string(),
                project_hash: None,
                depth: None,
            }),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(!is_err(&out), "{}", text(&out));

    let event = only_wire_event(&db);
    assert_eq!(event.tool, "intelligence_get_context");
    assert_eq!(event.query_text, "full");
    assert!(event.visited_nodes.contains(&"wire-ctx-a".to_string()));
    assert_eq!(event.hit_count, event.visited_nodes.len());
}

#[tokio::test]
async fn walk_records_one_event_with_nodes_and_the_traversed_edge() {
    let (_dir, db, handler) = endpoint_test_handler();
    upsert_wire_fact(&handler, "wire-walk-root", "telemetrywirewalk", None).await;
    upsert_wire_fact(&handler, "wire-walk-leaf", "telemetrywirewalk", None).await;
    let linked = handler
        .intelligence_upsert(
            Parameters(IntelligenceUpsertParams {
                node_data: IntelligenceNodeParams {
                    id: Some("wire-walk-root".to_string()),
                    kind: None,
                    status: None,
                    title: None,
                    body: None,
                    body_replace: None,
                    metadata: None,
                    project_hash: None,
                    session_id: None,
                    relations: Some(vec![IntelligenceRelationParams {
                        to_node_id: "wire-walk-leaf".to_string(),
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

    let walked = call_resource_action(
        &handler,
        "intelligence_admin",
        "walk",
        params_id(IntelligenceGraphWalkParams {
            include_inactive: false,
            node_id: "wire-walk-root".to_string(),
            depth: Some(1),
            compact: None,
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&walked), "{}", text(&walked));

    let event = only_wire_event(&db);
    assert_eq!(event.tool, "intelligence_admin walk");
    assert_eq!(event.seed_nodes, vec!["wire-walk-root".to_string()]);
    assert_eq!(event.hit_count, 2);
    assert_eq!(
        event.traversed_edges,
        vec!["wire-walk-root>depends_on>wire-walk-leaf".to_string()]
    );
}

/// Light reads follow the pinned snapshot, not `updated_at` order, and new
/// hits do not reshuffle them until a refresh.
#[tokio::test]
async fn light_scope_reads_frozen_snapshot_order() {
    let (_dir, db, handler) = endpoint_test_handler();
    let base = tempdir().unwrap();
    let project = db.register_project_path(base.path()).unwrap().hash;
    let at = |id: &str| {
        db.upsert_intelligence_node(crate::db::intelligence::IntelligenceNodeInput {
            id: Some(id.to_string()),
            kind: Some("fact".to_string()),
            status: None,
            title: Some(format!("frozen {id}")),
            body: Some("body".to_string()),
            body_replace: None,
            metadata: None,
            project_hash: Some(Some(project.clone())),
            session_id: None,
            relations: None,
        })
        .unwrap()
    };
    // `snap-b` is newer, so a re-sorted read would put it first.
    at("snap-frozen-a");
    wait_next_second().await;
    at("snap-frozen-b");

    let now = chrono::Utc::now().timestamp();
    let hits = |id: &str, times: usize| {
        for _ in 0..times {
            db.record_query_event(
                &QueryEvent {
                    project_hash: project.clone(),
                    tool: "intelligence_search".to_string(),
                    query_text: "q".to_string(),
                    seed_nodes: Vec::new(),
                    visited_nodes: vec![id.to_string()],
                    traversed_edges: Vec::new(),
                    hit_count: 1,
                },
                now,
            )
            .unwrap();
        }
    };
    hits("snap-frozen-a", 3);
    db.refresh_light_snapshot(&project, now).unwrap();

    let ids = light_project_ids(&handler, &project);
    assert_eq!(ids, vec!["snap-frozen-a", "snap-frozen-b"]);

    // New hits for `b` must not move it first until a refresh runs.
    hits("snap-frozen-b", 10);
    assert_eq!(
        light_project_ids(&handler, &project),
        vec!["snap-frozen-a", "snap-frozen-b"],
        "new queries must not reorder light context"
    );

    db.refresh_light_snapshot(&project, now).unwrap();
    assert_eq!(
        light_project_ids(&handler, &project),
        vec!["snap-frozen-b", "snap-frozen-a"],
        "a refresh re-ranks by hits"
    );
}

/// Project rows of a light fetch, in the order the handler returns them.
fn light_project_ids(handler: &TaskTriggerHandler, project: &str) -> Vec<String> {
    handler
        .fetch_project_context_knowledge(project, "light", 1, false)
        .unwrap()
        .project
        .into_iter()
        .map(|(node, _, _)| node.id)
        .collect()
}

/// Sleep until the wall clock crosses into the next whole second, so two
/// nodes upserted around the wait carry different `updated_at` values.
async fn wait_next_second() {
    let start = chrono::Utc::now().timestamp();
    while chrono::Utc::now().timestamp() == start {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

#[test]
fn light_scope_reads_pinned_even_when_inactive_requested() {
    use crate::daemon::handler_sync::ProjectRead;
    assert_eq!(ProjectRead::for_scope("light", false), ProjectRead::Pinned);
    assert_eq!(ProjectRead::for_scope("light", true), ProjectRead::Pinned);
    assert_eq!(
        ProjectRead::for_scope("full", false),
        ProjectRead::Recent {
            include_inactive: false
        }
    );
    assert_eq!(
        ProjectRead::for_scope("full", true),
        ProjectRead::Recent {
            include_inactive: true
        }
    );
}
