//! Part 29 of `endpoint_tests` (split from `part05_tests.rs`, pure move).
use super::*;

#[tokio::test]
async fn graph_add_node_router_rejects_fewer_than_two_routes_and_missing_fallback() {
    let (dir, db, handler) = endpoint_test_handler();
    let lp = insert_test_graph(&db, dir.path());
    let spec = insert_test_spec(&db, &lp.id, 1);

    let too_few = call_graph_action(
        &handler,
        "graph_node",
        "add",
        params_id(GraphAddNodeParams {
            spec_id: Some(spec.id.clone()),
            graph_id: None,
            name: "Router".to_string(),
            kind: Some("router".to_string()),
            config: Some(router_node_config(
                &serde_json::json!([{ "label": "retry", "description": "Retry." }]),
                "retry",
            )),
            node: None,
            config_overrides: None,
        }),
    )
    .await
    .unwrap();
    assert!(is_err(&too_few));
    assert!(text(&too_few).contains("at least 2 routes"));

    let mut no_fallback_config = router_node_config(&two_routes(), "retry");
    no_fallback_config.remove("fallback");
    let no_fallback = call_graph_action(
        &handler,
        "graph_node",
        "add",
        params_id(GraphAddNodeParams {
            spec_id: Some(spec.id),
            graph_id: None,
            name: "Router".to_string(),
            kind: Some("router".to_string()),
            config: Some(no_fallback_config),
            node: None,
            config_overrides: None,
        }),
    )
    .await
    .unwrap();
    assert!(is_err(&no_fallback));
    assert!(text(&no_fallback).contains("fallback"));
}

#[tokio::test]
async fn graph_add_edge_route_condition_rejects_undeclared_route_and_non_router_source() {
    let (dir, db, handler) = endpoint_test_handler();
    let lp = insert_test_graph(&db, dir.path());
    let spec = insert_test_spec(&db, &lp.id, 1);

    let router_result = call_graph_action(
        &handler,
        "graph_node",
        "add",
        params_id(GraphAddNodeParams {
            spec_id: Some(spec.id.clone()),
            graph_id: None,
            name: "Router".to_string(),
            kind: Some("router".to_string()),
            config: Some(router_node_config(&two_routes(), "retry")),
            node: None,
            config_overrides: None,
        }),
    )
    .await
    .unwrap();
    let router_id = extract_id(&router_result, "node_id");
    let target = add_agent_node(&handler, &spec.id, "Target").await;

    let undeclared = call_graph_action(
        &handler,
        "graph_edge",
        "add",
        params_id(GraphAddEdgeParams {
            spec_id: Some(spec.id.clone()),
            graph_id: None,
            from_node: router_id.clone(),
            to_node: target.clone(),
            condition: "route".to_string(),
            route: Some("nonexistent".to_string()),
        }),
    )
    .await
    .unwrap();
    assert!(is_err(&undeclared));
    assert!(text(&undeclared).contains("undeclared route"));

    let non_router = add_agent_node(&handler, &spec.id, "Non-router source").await;
    let wrong_source = call_graph_action(
        &handler,
        "graph_edge",
        "add",
        params_id(GraphAddEdgeParams {
            spec_id: Some(spec.id),
            graph_id: None,
            from_node: non_router,
            to_node: target,
            condition: "route".to_string(),
            route: Some("retry".to_string()),
        }),
    )
    .await
    .unwrap();
    assert!(is_err(&wrong_source));
    assert!(text(&wrong_source).contains("router node"));
}
