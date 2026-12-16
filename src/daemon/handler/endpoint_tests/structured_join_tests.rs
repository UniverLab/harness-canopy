//! Structured `join` endpoint tests: standalone joins add/update/copy
//! like any other node, while ensemble-owned quorum nodes stay
//! engine-managed.
use super::*;

fn join_config_map(value: &serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
    value.as_object().cloned().unwrap_or_default()
}

#[tokio::test]
async fn standalone_join_add_update_copy() {
    let (dir, db, handler) = endpoint_test_handler();
    let lp = insert_test_graph(&db, dir.path());
    let spec = insert_test_spec(&db, &lp.id, 1);

    let added = call_graph_action(
        &handler,
        "graph_node",
        "add",
        params_id(GraphAddNodeParams {
            spec_id: Some(spec.id.clone()),
            graph_id: None,
            name: "Converge".to_string(),
            kind: Some("join".to_string()),
            config: Some(join_config_map(&serde_json::json!({}))),
            node: None,
            config_overrides: None,
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&added), "{}", text(&added));
    let join_id = extract_id(&added, "node_id");

    let updated = call_graph_action(
        &handler,
        "graph_node",
        "update",
        params_id(GraphUpdateNodeParams {
            node_id: join_id.clone(),
            name: None,
            kind: None,
            config: Some(join_config_map(
                &serde_json::json!({"policy": "quorum", "min_pass": 2}),
            )),
            config_replace: None,
            position: None,
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&updated), "{}", text(&updated));

    let copied = call_graph_action(
        &handler,
        "graph_node",
        "copy",
        params_id(GraphCopyNodeParams {
            source_node_id: join_id,
            spec_id: None,
            graph_id: None,
            name: Some("Converge Copy".to_string()),
            config_overrides: None,
            entry_from_node: None,
            entry_condition: None,
            on_pass_to: None,
            on_fail_to: None,
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&copied), "{}", text(&copied));
    assert_eq!(db.list_graph_nodes(&spec.id).unwrap().len(), 2);
}

#[tokio::test]
async fn ensemble_owned_join_mutations_stay_refused() {
    let (dir, db, handler) = endpoint_test_handler();
    let lp = insert_test_graph(&db, dir.path());
    let spec = insert_test_spec(&db, &lp.id, 1);
    let entry = add_agent_node(&handler, &spec.id, "Entry").await;
    let arbiter = add_agent_node(&handler, &spec.id, "Arbiter").await;
    let ensemble_id =
        add_two_member_ensemble(&handler, &spec.id, "Guarded", &entry, &arbiter).await;
    let details = db.get_ensemble_details(&ensemble_id).unwrap().unwrap();
    let join_id = details.ensemble.join_node_id.clone();

    let updated = call_graph_action(
        &handler,
        "graph_node",
        "update",
        params_id(GraphUpdateNodeParams {
            node_id: join_id.clone(),
            name: None,
            kind: None,
            config: Some(join_config_map(&serde_json::json!({"policy": "race"}))),
            config_replace: None,
            position: None,
        }),
    )
    .await
    .unwrap();
    assert!(is_err(&updated));
    assert!(text(&updated).contains("graph_ensemble"));

    let copied = call_graph_action(
        &handler,
        "graph_node",
        "copy",
        params_id(GraphCopyNodeParams {
            source_node_id: join_id.clone(),
            spec_id: None,
            graph_id: None,
            name: Some("Quorum Copy".to_string()),
            config_overrides: None,
            entry_from_node: None,
            entry_condition: None,
            on_pass_to: None,
            on_fail_to: None,
        }),
    )
    .await
    .unwrap();
    assert!(is_err(&copied));
    assert!(text(&copied).contains("quorum"));

    let deleted = call_graph_action(
        &handler,
        "graph_node",
        "delete",
        params_id(GraphDeleteNodeParams { node_id: join_id }),
    )
    .await
    .unwrap();
    assert!(is_err(&deleted));
}

#[tokio::test]
async fn graph_get_reports_join_for_standalone_and_quorum_for_ensemble() {
    let (dir, db, handler) = endpoint_test_handler();
    let lp = insert_test_graph(&db, dir.path());
    let spec = insert_test_spec(&db, &lp.id, 1);

    let standalone = call_graph_action(
        &handler,
        "graph_node",
        "add",
        params_id(GraphAddNodeParams {
            spec_id: Some(spec.id.clone()),
            graph_id: None,
            name: "Converge".to_string(),
            kind: Some("join".to_string()),
            config: Some(join_config_map(
                &serde_json::json!({"policy": "quorum", "min_pass": 2}),
            )),
            node: None,
            config_overrides: None,
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&standalone), "{}", text(&standalone));
    let standalone_join_id = extract_id(&standalone, "node_id");

    let entry = add_agent_node(&handler, &spec.id, "Entry").await;
    let arbiter = add_agent_node(&handler, &spec.id, "Arbiter").await;
    let ensemble_id =
        add_two_member_ensemble(&handler, &spec.id, "Guarded", &entry, &arbiter).await;
    let ens_details = db.get_ensemble_details(&ensemble_id).unwrap().unwrap();
    let ensemble_join_id = ens_details.ensemble.join_node_id;

    let details = db.get_graph_details(&lp.id).unwrap().unwrap();
    let json = crate::daemon::handler_read::graph_details_json(&db, &details).unwrap();
    let nodes = json["specs"][0]["nodes"]
        .as_array()
        .expect("spec nodes array");
    let kind_for = |id: &str| {
        nodes
            .iter()
            .find(|n| n["id"].as_str() == Some(id))
            .unwrap_or_else(|| panic!("missing node {id} in {nodes:?}"))["kind"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(kind_for(&standalone_join_id), "join");
    assert_eq!(kind_for(&ensemble_join_id), "quorum");
}
