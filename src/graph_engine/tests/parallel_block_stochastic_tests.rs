use super::*;

fn stochastic_config(platform: &str) -> Value {
    serde_json::json!({
        "decider": "stochastic",
        "fanout": "subset",
        "platform": platform,
        "fallback": "c",
        "routes": [
            { "label": "a", "description": "first" },
            { "label": "b", "description": "second" },
            { "label": "c", "description": "fallback" }
        ]
    })
}

async fn run_stochastic_subset(answer: &str) -> (Vec<String>, HashMap<String, usize>) {
    let (dir, db, engine, graph_id, spec_id) = graph_fixture().unwrap();
    let script = write_script(
        dir.path(),
        "router.sh",
        &format!("printf '%s\\n' '{}'", answer),
    );
    let fake_home = setup_clis(&[("router-test", &script)]);
    let _home = HomeGuard::set(fake_home.path());
    let branches = [
        ("a", gate_node("a", &spec_id, 10, "")),
        ("b", gate_node("b", &spec_id, 11, "")),
        ("c", gate_node("c", &spec_id, 12, "")),
    ];
    let owned: Vec<(&str, GraphNode)> = branches
        .iter()
        .map(|(route, node)| (*route, node.clone()))
        .collect();
    let (nodes, edges) = insert_block_graph(
        &db,
        &spec_id,
        stochastic_config("router-test"),
        serde_json::json!({ "policy": "all" }),
        &owned,
    );
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    let (step, _) = run_block(&engine, &lp, &spec, &nodes, &edges, &[], previous_ok()).await;
    let routes = runs_for(&db, &spec_id, "r")
        .last()
        .unwrap()
        .output
        .as_ref()
        .unwrap()
        .get("routes")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    let counts = ["a", "b", "c"]
        .into_iter()
        .map(|route| (route.to_string(), runs_for(&db, &spec_id, route).len()))
        .collect();
    assert_eq!(joined_execution(&step).status, GraphRunStatus::Pass);
    (routes, counts)
}

#[tokio::test]
async fn stochastic_subset_parses_declared_labels_and_deduplicates() {
    let (routes, counts) = run_stochastic_subset("[\"b\", \"a\", \"b\"]").await;
    assert_eq!(routes, ["a", "b"]);
    assert_eq!(counts["a"], 1);
    assert_eq!(counts["b"], 1);
    assert_eq!(counts["c"], 0);
}

#[tokio::test]
async fn stochastic_subset_falls_back_on_unparsable_or_empty_answer() {
    for answer in ["not json", "[]"] {
        let (routes, counts) = run_stochastic_subset(answer).await;
        assert_eq!(routes, ["c"]);
        assert_eq!(counts["a"], 0);
        assert_eq!(counts["b"], 0);
        assert_eq!(counts["c"], 1);
    }
}

#[test]
fn router_step_target_resolves_ensemble_members_to_ensemble_cursor() {
    let member = EnsembleMember {
        ensemble_id: "ens1".to_string(),
        node_id: "m1".to_string(),
        position: 0,
        platform: "p".to_string(),
        model: None,
        prompt_override: None,
        timeout_minutes: None,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
    };
    let ensembles = vec![EnsembleDetails {
        ensemble: crate::domain::graphs::Ensemble {
            mutex: Vec::new(),
            commit_rights: false,
            read_only: false,
            id: "ens1".to_string(),
            spec_id: None,
            graph_id: None,
            name: "E".to_string(),
            prompt_template: String::new(),
            join_node_id: "ejoin".to_string(),
            entry_from_node: "r".to_string(),
            entry_condition: GraphEdgeCondition::Always,
            min_pass: 1,
            straggler_timeout_minutes: None,
            quorum_grace_minutes: None,
            timeout_minutes: 5,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
            kind: EnsembleKind::Parallel,
            on_pass_to: "ejoin".to_string(),
            on_fail_to: None,
            round_robin_index: None,
            created_at: chrono::Utc::now(),
            crew_id: None,
            crew_name: None,
            crew_version_applied: None,
        },
        members: vec![member],
    }];
    let edges = vec![
        route_edge("e1", "s", "r", "m1", "e"),
        route_edge("e2", "s", "r", "plain", "g"),
    ];
    let selected = select_router_step_target(&edges, &ensembles, "r", "e")
        .unwrap()
        .unwrap();
    assert_eq!(selected.cursor, SpecCursor::Ensemble("ens1".to_string()));
    let selected = select_router_step_target(&edges, &ensembles, "r", "g")
        .unwrap()
        .unwrap();
    assert_eq!(selected.cursor, SpecCursor::Node("plain".to_string()));
    assert!(
        select_router_step_target(&edges, &ensembles, "r", "missing")
            .unwrap()
            .is_none()
    );
}
