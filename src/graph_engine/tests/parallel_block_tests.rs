//! Parallel-block execution tests: fan-out routers converging into
//! structured joins. Gate and check nodes only (no platforms), except the
//! per-branch ensemble case which uses fake exit-code CLIs.

use super::super::*;
use super::fixtures_a::{graph_fixture, HomeGuard};
use std::collections::HashMap;

fn router_node(id: &str, spec_id: &str, position: i64, config: Value) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        spec_id: Some(spec_id.to_string()),
        graph_id: None,
        name: id.to_string(),
        kind: GraphNodeKind::Router,
        config,
        position,
        created_at: chrono::Utc::now(),
    }
}

fn gate_node(id: &str, spec_id: &str, position: i64, value: &str) -> GraphNode {
    let config = if value.is_empty() {
        serde_json::json!({})
    } else {
        serde_json::json!({ "value": value })
    };
    GraphNode {
        id: id.to_string(),
        spec_id: Some(spec_id.to_string()),
        graph_id: None,
        name: id.to_string(),
        kind: GraphNodeKind::Gate,
        config,
        position,
        created_at: chrono::Utc::now(),
    }
}

fn check_node(id: &str, spec_id: &str, position: i64, command: &str) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        spec_id: Some(spec_id.to_string()),
        graph_id: None,
        name: id.to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({ "command": command, "success_condition": "exit_code_0" }),
        position,
        created_at: chrono::Utc::now(),
    }
}

fn join_node(id: &str, spec_id: &str, position: i64, config: Value) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        spec_id: Some(spec_id.to_string()),
        graph_id: None,
        name: id.to_string(),
        kind: GraphNodeKind::Join,
        config,
        position,
        created_at: chrono::Utc::now(),
    }
}

fn plain_edge(
    id: &str,
    spec_id: &str,
    from: &str,
    to: &str,
    condition: GraphEdgeCondition,
) -> GraphEdge {
    GraphEdge {
        id: id.to_string(),
        spec_id: Some(spec_id.to_string()),
        graph_id: None,
        from_node: from.to_string(),
        to_node: to.to_string(),
        condition,
    }
}

fn route_edge(id: &str, spec_id: &str, from: &str, to: &str, label: &str) -> GraphEdge {
    plain_edge(
        id,
        spec_id,
        from,
        to,
        GraphEdgeCondition::Route(label.to_string()),
    )
}

fn det_all_config(routes: &[(&str, &str)]) -> Value {
    serde_json::json!({
        "decider": "deterministic",
        "fanout": "all",
        "routes": routes.iter().map(|(label, description)| {
            serde_json::json!({ "label": label, "description": description })
        }).collect::<Vec<_>>(),
    })
}

fn det_subset_config(source: &str, routes: &[(&str, &str)], fallback: Option<&str>) -> Value {
    let mut config = serde_json::json!({
        "decider": "deterministic",
        "fanout": "subset",
        "source": source,
        "routes": routes.iter().map(|(label, description)| {
            serde_json::json!({ "label": label, "description": description })
        }).collect::<Vec<_>>(),
    });
    if let Some(name) = fallback {
        config["fallback"] = Value::String(name.to_string());
    }
    config
}

/// Insert the standard three-branch block: router `r` fanning out to `a`,
/// `b`, `c`, each with an `Always` edge into join `j`, which routes
/// pass/fail/error into `t-pass`/`t-fail`/`t-error`.
fn insert_block_graph(
    db: &Database,
    spec_id: &str,
    router_config: Value,
    join_config: Value,
    branches: &[(&str, GraphNode)],
) -> (Vec<GraphNode>, Vec<GraphEdge>) {
    let mut nodes = vec![router_node("r", spec_id, 1, router_config)];
    for (route, node) in branches {
        let _ = route;
        nodes.push(node.clone());
    }
    nodes.push(join_node("j", spec_id, 50, join_config));
    nodes.push(check_node("t-pass", spec_id, 60, "printf ok"));
    nodes.push(check_node("t-fail", spec_id, 61, "printf ok"));
    nodes.push(check_node("t-error", spec_id, 62, "printf ok"));
    let mut edges = Vec::new();
    for (route, node) in branches {
        edges.push(route_edge(
            &format!("r->{}", node.id),
            spec_id,
            "r",
            &node.id,
            route,
        ));
        edges.push(plain_edge(
            &format!("{}->j", node.id),
            spec_id,
            &node.id,
            "j",
            GraphEdgeCondition::Always,
        ));
    }
    edges.push(plain_edge(
        "j->t-pass",
        spec_id,
        "j",
        "t-pass",
        GraphEdgeCondition::Pass,
    ));
    edges.push(plain_edge(
        "j->t-fail",
        spec_id,
        "j",
        "t-fail",
        GraphEdgeCondition::Fail,
    ));
    edges.push(plain_edge(
        "j->t-error",
        spec_id,
        "j",
        "t-error",
        GraphEdgeCondition::Error,
    ));
    for node in &nodes {
        db.insert_graph_node(node).unwrap();
    }
    for edge in &edges {
        db.insert_graph_edge(edge).unwrap();
    }
    (nodes, edges)
}

fn test_run_state(cursor: SpecCursor) -> SpecRunState {
    SpecRunState {
        cursor,
        node_outputs: HashMap::new(),
        resume_previous_output: None,
        iterations: HashMap::new(),
        previous_node_name: None,
        spec_committed_head: None,
        resumable_sessions: HashMap::new(),
        round_robin_pins: HashMap::new(),
        ran_agent: false,
    }
}

fn seed_run(
    db: &Database,
    graph_id: &str,
    spec_id: &str,
    node_id: &str,
    status: GraphRunStatus,
    output: Value,
    input: Option<Value>,
) {
    db.insert_graph_run(&GraphNodeRun {
        id: uuid::Uuid::new_v4().to_string(),
        graph_id: graph_id.to_string(),
        spec_id: spec_id.to_string(),
        node_id: node_id.to_string(),
        status,
        input,
        output: Some(output),
        started_at: chrono::Utc::now(),
        completed_at: Some(chrono::Utc::now()),
        iteration: 1,
        pid: None,
        boot_id: None,
        session_id: None,
        executed_platform: None,
        executed_model: None,
    })
    .unwrap();
}

fn runs_for(db: &Database, spec_id: &str, node_id: &str) -> Vec<GraphNodeRun> {
    db.list_graph_runs_for_spec(spec_id)
        .unwrap()
        .into_iter()
        .filter(|run| run.node_id == node_id)
        .collect()
}

async fn run_block(
    engine: &GraphEngine,
    lp: &Graph,
    spec: &GraphSpec,
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    ensembles: &[EnsembleDetails],
    previous: Option<Value>,
) -> (ParallelBlockStep, SpecRunState) {
    let nodes_by_id: HashMap<&str, &GraphNode> =
        nodes.iter().map(|node| (node.id.as_str(), node)).collect();
    let all_node_names: Vec<String> = nodes.iter().map(|node| node.name.clone()).collect();
    // As a dispatch does: the block runs under the graph's current generation.
    let activity = RunActivity {
        generation: engine.run_generation(&lp.id),
        ..RunActivity::default()
    };
    let ctx = SpecStepCtx {
        lp,
        spec,
        workdir: lp.workdir.as_str(),
        queue_id: None,
        enforce_commit_rights: false,
        edges,
        ensembles,
        nodes_by_id: &nodes_by_id,
        all_node_names: &all_node_names,
        spec_start_head: None,
        spec_group: None,
        idle_run: false,
        run_activity: &activity,
        fire: FireCtx::default(),
    };
    let mut state = test_run_state(SpecCursor::Node("r".to_string()));
    if let Some(output) = previous.clone() {
        state.node_outputs.insert("producer".to_string(), output);
        state.previous_node_name = Some("producer".to_string());
    }
    let step = engine
        .run_parallel_block_step(&ctx, &mut state, "r", 1, previous.as_ref())
        .await
        .unwrap();
    (step, state)
}

fn joined_execution(step: &ParallelBlockStep) -> &NodeExecution {
    match step {
        ParallelBlockStep::Joined(result) => &result.execution,
        ParallelBlockStep::Done(_) => panic!("expected a joined step, got Done"),
    }
}

fn branch_statuses(output: &Value) -> HashMap<String, String> {
    output
        .get("branches")
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .map(|(route, item)| {
                    (
                        route.clone(),
                        item.get("status")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn deterministic_all_fans_out_three_branches_into_collect() {
    let (dir, db, engine, graph_id, spec_id) = graph_fixture().unwrap();
    let marker = dir.path().join("parallel-marker");
    std::fs::create_dir_all(&marker).unwrap();
    let command = |name: &str| {
        let own = marker.join(name);
        let paths = ["a", "b", "c"]
            .iter()
            .map(|item| marker.join(item).display().to_string())
            .collect::<Vec<_>>();
        format!(
            "touch '{}'; for i in $(seq 1 50); do [ -f '{}' ] && [ -f '{}' ] && [ -f '{}' ] && exit 0; sleep 0.02; done; exit 1",
            own.display(), paths[0], paths[1], paths[2]
        )
    };
    let branches = [
        ("a", check_node("a", &spec_id, 10, &command("a"))),
        ("b", check_node("b", &spec_id, 11, &command("b"))),
        ("c", check_node("c", &spec_id, 12, &command("c"))),
    ];
    let owned: Vec<(&str, GraphNode)> = branches
        .iter()
        .map(|(route, node)| (*route, node.clone()))
        .collect();
    let (nodes, edges) = insert_block_graph(
        &db,
        &spec_id,
        det_all_config(&[("a", "first"), ("b", "second"), ("c", "third")]),
        serde_json::json!({ "policy": "all" }),
        &owned,
    );
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    let (step, _state) = run_block(
        &engine,
        &lp,
        &spec,
        &nodes,
        &edges,
        &[],
        Some(serde_json::json!({"ok": true})),
    )
    .await;
    let execution = joined_execution(&step);
    assert_eq!(execution.status, GraphRunStatus::Pass);
    assert_eq!(
        execution.output.get("kind").and_then(Value::as_str),
        Some("join")
    );
    assert_eq!(branch_statuses(&execution.output).len(), 3);
    assert!(branch_statuses(&execution.output)
        .values()
        .all(|status| status == "pass"));
    assert_eq!(
        execution
            .output
            .get("branches")
            .and_then(|branches| branches.get("b"))
            .and_then(|branch| branch.get("output"))
            .and_then(|output| output.get("stdout"))
            .and_then(Value::as_str),
        Some("")
    );
    for node_id in ["a", "b", "c", "r", "j"] {
        assert_eq!(
            runs_for(&db, &spec_id, node_id).len(),
            1,
            "{node_id} ran exactly once"
        );
    }
}

#[tokio::test]
async fn deterministic_subset_reads_array_from_dot_path() {
    let (_dir, db, engine, graph_id, spec_id) = graph_fixture().unwrap();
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
        det_subset_config(
            "previous_output.sel",
            &[("a", "first"), ("b", "second"), ("c", "third")],
            None,
        ),
        serde_json::json!({ "policy": "all" }),
        &owned,
    );
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    let previous = serde_json::json!({ "sel": ["c", "a", "c", "zzz"] });
    let (step, _state) = run_block(&engine, &lp, &spec, &nodes, &edges, &[], Some(previous)).await;
    let execution = joined_execution(&step);
    assert_eq!(execution.status, GraphRunStatus::Pass);
    let statuses = branch_statuses(&execution.output);
    assert_eq!(statuses.len(), 2);
    assert_eq!(statuses.get("a").map(String::as_str), Some("pass"));
    assert_eq!(statuses.get("c").map(String::as_str), Some("pass"));
    assert!(
        runs_for(&db, &spec_id, "b").is_empty(),
        "unselected branch never runs"
    );
}

#[tokio::test]
async fn deterministic_subset_falls_back_when_nothing_matches() {
    let (_dir, db, engine, graph_id, spec_id) = graph_fixture().unwrap();
    let branches = [
        ("a", gate_node("a", &spec_id, 10, "")),
        ("b", gate_node("b", &spec_id, 11, "")),
    ];
    let owned: Vec<(&str, GraphNode)> = branches
        .iter()
        .map(|(route, node)| (*route, node.clone()))
        .collect();
    let (nodes, edges) = insert_block_graph(
        &db,
        &spec_id,
        det_subset_config(
            "previous_output.sel",
            &[("a", "first"), ("b", "second")],
            Some("b"),
        ),
        serde_json::json!({ "policy": "all" }),
        &owned,
    );
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    let previous = serde_json::json!({ "sel": ["zzz"] });
    let (step, _state) = run_block(&engine, &lp, &spec, &nodes, &edges, &[], Some(previous)).await;
    let execution = joined_execution(&step);
    assert_eq!(execution.status, GraphRunStatus::Pass);
    let statuses = branch_statuses(&execution.output);
    assert_eq!(statuses.len(), 1);
    assert_eq!(statuses.get("b").map(String::as_str), Some("pass"));
    let router_runs = runs_for(&db, &spec_id, "r");
    assert_eq!(
        router_runs[0]
            .output
            .as_ref()
            .and_then(|output| output.get("used_fallback"))
            .and_then(Value::as_bool),
        Some(true)
    );
}

#[tokio::test]
async fn deterministic_subset_without_match_or_fallback_fails() {
    let (_dir, db, engine, graph_id, spec_id) = graph_fixture().unwrap();
    let branches = [
        ("a", gate_node("a", &spec_id, 10, "")),
        ("b", gate_node("b", &spec_id, 11, "")),
    ];
    let owned: Vec<(&str, GraphNode)> = branches
        .iter()
        .map(|(route, node)| (*route, node.clone()))
        .collect();
    let (nodes, edges) = insert_block_graph(
        &db,
        &spec_id,
        det_subset_config(
            "previous_output.sel",
            &[("a", "first"), ("b", "second")],
            None,
        ),
        serde_json::json!({ "policy": "all" }),
        &owned,
    );
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    let previous = serde_json::json!({ "sel": ["zzz"] });
    let (step, state) = run_block(&engine, &lp, &spec, &nodes, &edges, &[], Some(previous)).await;
    let execution = joined_execution(&step);
    assert_eq!(execution.status, GraphRunStatus::Fail);
    assert!(execution.summary.contains("matched no declared route"));
    assert!(
        runs_for(&db, &spec_id, "j").is_empty(),
        "no join row without branches"
    );
    let _ = state;
}

fn previous_ok() -> Option<Value> {
    Some(serde_json::json!({"ok": true}))
}

#[tokio::test]
async fn all_fail_fast_cancels_slow_siblings_on_first_failure() {
    let (_dir, db, engine, graph_id, spec_id) = graph_fixture().unwrap();
    let branches = [
        ("a", gate_node("a", &spec_id, 10, "zzz-never-present")),
        ("b", check_node("b", &spec_id, 11, "sleep 30")),
        ("c", check_node("c", &spec_id, 12, "sleep 30")),
    ];
    let owned: Vec<(&str, GraphNode)> = branches
        .iter()
        .map(|(route, node)| (*route, node.clone()))
        .collect();
    let (nodes, edges) = insert_block_graph(
        &db,
        &spec_id,
        det_all_config(&[("a", "first"), ("b", "second"), ("c", "third")]),
        serde_json::json!({ "policy": "all", "fail_fast": true }),
        &owned,
    );
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    let (step, _state) = run_block(&engine, &lp, &spec, &nodes, &edges, &[], previous_ok()).await;
    let execution = joined_execution(&step);
    assert_eq!(execution.status, GraphRunStatus::Fail);
    for node_id in ["b", "c"] {
        assert!(
            runs_for(&db, &spec_id, node_id)
                .iter()
                .all(|run| run.status != GraphRunStatus::Pass),
            "{node_id} was cancelled before it could pass"
        );
    }
    assert_eq!(
        branch_statuses(&execution.output)
            .get("a")
            .map(String::as_str),
        Some("fail")
    );
}

#[tokio::test]
async fn all_without_fail_fast_waits_for_slow_siblings() {
    let (_dir, db, engine, graph_id, spec_id) = graph_fixture().unwrap();
    let branches = [
        ("a", gate_node("a", &spec_id, 10, "zzz-never-present")),
        ("b", check_node("b", &spec_id, 11, "sleep 1")),
    ];
    let owned: Vec<(&str, GraphNode)> = branches
        .iter()
        .map(|(route, node)| (*route, node.clone()))
        .collect();
    let (nodes, edges) = insert_block_graph(
        &db,
        &spec_id,
        det_all_config(&[("a", "first"), ("b", "second")]),
        serde_json::json!({ "policy": "all", "fail_fast": false }),
        &owned,
    );
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    let (step, _state) = run_block(&engine, &lp, &spec, &nodes, &edges, &[], previous_ok()).await;
    let execution = joined_execution(&step);
    assert_eq!(execution.status, GraphRunStatus::Fail);
    assert_eq!(
        runs_for(&db, &spec_id, "b")
            .iter()
            .filter(|run| run.status == GraphRunStatus::Pass)
            .count(),
        1,
        "slow sibling finished instead of being cancelled"
    );
    assert_eq!(
        branch_statuses(&execution.output)
            .get("b")
            .map(String::as_str),
        Some("pass")
    );
}

#[tokio::test]
async fn quorum_passes_with_two_of_three_and_cancels_when_impossible() {
    let (_dir, db, engine, graph_id, spec_id) = graph_fixture().unwrap();
    let branches = [
        ("a", gate_node("a", &spec_id, 10, "")),
        ("b", gate_node("b", &spec_id, 11, "")),
        ("c", gate_node("c", &spec_id, 12, "zzz-never-present")),
    ];
    let owned: Vec<(&str, GraphNode)> = branches
        .iter()
        .map(|(route, node)| (*route, node.clone()))
        .collect();
    let (nodes, edges) = insert_block_graph(
        &db,
        &spec_id,
        det_all_config(&[("a", "first"), ("b", "second"), ("c", "third")]),
        serde_json::json!({ "policy": "quorum", "min_pass": 2 }),
        &owned,
    );
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    let (step, _state) = run_block(&engine, &lp, &spec, &nodes, &edges, &[], previous_ok()).await;
    assert_eq!(joined_execution(&step).status, GraphRunStatus::Pass);

    let (_dir, db, engine, graph_id, spec_id) = graph_fixture().unwrap();
    let branches = [
        ("a", gate_node("a", &spec_id, 10, "zzz-never-present")),
        ("b", check_node("b", &spec_id, 11, "sleep 30")),
        ("c", check_node("c", &spec_id, 12, "sleep 30")),
    ];
    let owned: Vec<(&str, GraphNode)> = branches
        .iter()
        .map(|(route, node)| (*route, node.clone()))
        .collect();
    let (nodes, edges) = insert_block_graph(
        &db,
        &spec_id,
        det_all_config(&[("a", "first"), ("b", "second"), ("c", "third")]),
        serde_json::json!({ "policy": "quorum", "min_pass": 3 }),
        &owned,
    );
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    let (step, _state) = run_block(&engine, &lp, &spec, &nodes, &edges, &[], previous_ok()).await;
    let execution = joined_execution(&step);
    assert_eq!(execution.status, GraphRunStatus::Fail);
    for node_id in ["b", "c"] {
        assert!(
            runs_for(&db, &spec_id, node_id)
                .iter()
                .all(|run| run.status != GraphRunStatus::Pass),
            "{node_id} was cancelled once quorum became impossible"
        );
    }
}

#[tokio::test]
async fn race_settles_on_first_pass_while_earlier_fail_continues() {
    let (_dir, db, engine, graph_id, spec_id) = graph_fixture().unwrap();
    let branches = [
        ("a", gate_node("a", &spec_id, 10, "zzz-never-present")),
        ("b", check_node("b", &spec_id, 11, "sleep 1")),
        ("c", check_node("c", &spec_id, 12, "sleep 30")),
    ];
    let owned: Vec<(&str, GraphNode)> = branches
        .iter()
        .map(|(route, node)| (*route, node.clone()))
        .collect();
    let (nodes, edges) = insert_block_graph(
        &db,
        &spec_id,
        det_all_config(&[("a", "first"), ("b", "second"), ("c", "third")]),
        serde_json::json!({ "policy": "race", "output": "winner" }),
        &owned,
    );
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    let (step, _state) = run_block(&engine, &lp, &spec, &nodes, &edges, &[], previous_ok()).await;
    let execution = joined_execution(&step);
    assert_eq!(execution.status, GraphRunStatus::Pass);
    assert_eq!(
        execution.output.get("winner_route").and_then(Value::as_str),
        Some("b")
    );
    assert_eq!(
        execution
            .output
            .get("branches")
            .and_then(|branches| branches.get("a"))
            .and_then(|branch| branch.get("status"))
            .and_then(Value::as_str),
        Some("fail"),
        "the earlier failure is recorded, not hidden"
    );
    assert_eq!(
        runs_for(&db, &spec_id, "c").last().unwrap().status,
        GraphRunStatus::Interrupted,
        "the still-running sibling is cancelled after the winner passes"
    );
}

#[tokio::test]
async fn best_effort_waits_for_all_and_passes_on_partial() {
    let (_dir, db, engine, graph_id, spec_id) = graph_fixture().unwrap();
    let branches = [
        ("a", gate_node("a", &spec_id, 10, "zzz-never-present")),
        ("b", check_node("b", &spec_id, 11, "sleep 1")),
    ];
    let owned: Vec<(&str, GraphNode)> = branches
        .iter()
        .map(|(route, node)| (*route, node.clone()))
        .collect();
    let (nodes, edges) = insert_block_graph(
        &db,
        &spec_id,
        det_all_config(&[("a", "first"), ("b", "second")]),
        serde_json::json!({ "policy": "best_effort" }),
        &owned,
    );
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    let (step, _state) = run_block(&engine, &lp, &spec, &nodes, &edges, &[], previous_ok()).await;
    let execution = joined_execution(&step);
    assert_eq!(execution.status, GraphRunStatus::Pass);
    assert_eq!(
        runs_for(&db, &spec_id, "b")
            .iter()
            .filter(|run| run.status == GraphRunStatus::Pass)
            .count(),
        1
    );

    let (_dir, db, engine, graph_id, spec_id) = graph_fixture().unwrap();
    let branches = [
        ("a", gate_node("a", &spec_id, 10, "zzz-never-present")),
        ("b", gate_node("b", &spec_id, 11, "zzz-never-present")),
    ];
    let owned: Vec<(&str, GraphNode)> = branches
        .iter()
        .map(|(route, node)| (*route, node.clone()))
        .collect();
    let (nodes, edges) = insert_block_graph(
        &db,
        &spec_id,
        det_all_config(&[("a", "first"), ("b", "second")]),
        serde_json::json!({ "policy": "best_effort" }),
        &owned,
    );
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    let (step, _state) = run_block(&engine, &lp, &spec, &nodes, &edges, &[], previous_ok()).await;
    assert_eq!(joined_execution(&step).status, GraphRunStatus::Fail);
}

async fn apply_join_step(
    engine: &GraphEngine,
    lp: &Graph,
    spec: &GraphSpec,
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    step: NodeStepResult,
) -> (SpecLoopFlow, SpecRunState) {
    let nodes_by_id: HashMap<&str, &GraphNode> =
        nodes.iter().map(|node| (node.id.as_str(), node)).collect();
    let all_node_names: Vec<String> = nodes.iter().map(|node| node.name.clone()).collect();
    let ensembles: Vec<EnsembleDetails> = Vec::new();
    let activity = RunActivity::default();
    let ctx = SpecStepCtx {
        lp,
        spec,
        workdir: lp.workdir.as_str(),
        queue_id: None,
        enforce_commit_rights: false,
        edges,
        ensembles: &ensembles,
        nodes_by_id: &nodes_by_id,
        all_node_names: &all_node_names,
        spec_start_head: None,
        spec_group: None,
        idle_run: false,
        run_activity: &activity,
        fire: FireCtx::default(),
    };
    let mut state = test_run_state(SpecCursor::Node("j".to_string()));
    let flow = engine
        .apply_spec_step(&ctx, &mut state, step)
        .await
        .unwrap();
    (flow, state)
}

#[tokio::test]
async fn join_error_takes_error_edge_and_fail_takes_fail_edge() {
    let (_dir, db, engine, graph_id, spec_id) = graph_fixture().unwrap();
    let branches = [
        ("a", gate_node("a", &spec_id, 10, "")),
        ("b", gate_node("b", &spec_id, 11, "")),
    ];
    let owned: Vec<(&str, GraphNode)> = branches
        .iter()
        .map(|(route, node)| (*route, node.clone()))
        .collect();
    let (nodes, edges) = insert_block_graph(
        &db,
        &spec_id,
        det_all_config(&[("a", "first"), ("b", "second")]),
        serde_json::json!({ "policy": "all" }),
        &owned,
    );
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    seed_run(
        &db,
        &graph_id,
        &spec_id,
        "r",
        GraphRunStatus::Pass,
        serde_json::json!({ "kind": "router", "routes": ["a", "b"] }),
        previous_ok(),
    );
    seed_run(
        &db,
        &graph_id,
        &spec_id,
        "a",
        GraphRunStatus::Pass,
        serde_json::json!({ "ok": true }),
        previous_ok(),
    );
    seed_run(
        &db,
        &graph_id,
        &spec_id,
        "b",
        GraphRunStatus::Error,
        serde_json::json!({ "error": "infra blew up" }),
        previous_ok(),
    );
    let (step, _state) = run_block(&engine, &lp, &spec, &nodes, &edges, &[], previous_ok()).await;
    let execution = joined_execution(&step);
    assert_eq!(execution.status, GraphRunStatus::Error);
    assert!(runs_for(&db, &spec_id, "a")
        .iter()
        .all(|run| run.status == GraphRunStatus::Pass));
    let ParallelBlockStep::Joined(result) = step else {
        panic!("expected joined");
    };
    let (flow, state) = apply_join_step(&engine, &lp, &spec, &nodes, &edges, result).await;
    match flow {
        SpecLoopFlow::Continue => assert_eq!(state.cursor, SpecCursor::Node("t-error".to_string())),
        SpecLoopFlow::Done(_) => panic!("join error must route, not terminate"),
    }
}

#[tokio::test]
async fn join_error_falls_back_to_fail_edge_without_error_edge() {
    let (_dir, db, engine, graph_id, spec_id) = graph_fixture().unwrap();
    let branches = [
        ("a", gate_node("a", &spec_id, 10, "")),
        ("b", gate_node("b", &spec_id, 11, "")),
    ];
    let owned: Vec<(&str, GraphNode)> = branches
        .iter()
        .map(|(route, node)| (*route, node.clone()))
        .collect();
    let (nodes, edges) = insert_block_graph(
        &db,
        &spec_id,
        det_all_config(&[("a", "first"), ("b", "second")]),
        serde_json::json!({ "policy": "all" }),
        &owned,
    );
    let edges: Vec<GraphEdge> = edges
        .into_iter()
        .filter(|edge| !(edge.from_node == "j" && edge.condition == GraphEdgeCondition::Error))
        .collect();
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    seed_run(
        &db,
        &graph_id,
        &spec_id,
        "r",
        GraphRunStatus::Pass,
        serde_json::json!({ "kind": "router", "routes": ["a", "b"] }),
        previous_ok(),
    );
    seed_run(
        &db,
        &graph_id,
        &spec_id,
        "a",
        GraphRunStatus::Error,
        serde_json::json!({ "error": "infra blew up" }),
        previous_ok(),
    );
    seed_run(
        &db,
        &graph_id,
        &spec_id,
        "b",
        GraphRunStatus::Pass,
        serde_json::json!({ "ok": true }),
        previous_ok(),
    );
    let (step, _state) = run_block(&engine, &lp, &spec, &nodes, &edges, &[], previous_ok()).await;
    let ParallelBlockStep::Joined(result) = step else {
        panic!("expected joined");
    };
    assert_eq!(result.execution.status, GraphRunStatus::Error);
    let (flow, state) = apply_join_step(&engine, &lp, &spec, &nodes, &edges, result).await;
    match flow {
        SpecLoopFlow::Continue => assert_eq!(state.cursor, SpecCursor::Node("t-fail".to_string())),
        SpecLoopFlow::Done(_) => panic!("join error must fall back to the fail edge"),
    }
}

#[tokio::test]
async fn branch_worker_check_retry_loop_runs_inside_branch() {
    let (_dir, db, engine, graph_id, spec_id) = graph_fixture().unwrap();
    std::env::set_var(
        "SELF_REPORT_EXE",
        std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
    );
    std::env::set_var(
        "SELF_REPORT_DB",
        _dir.path().join("test.db").to_string_lossy().into_owned(),
    );
    let fake_cli = write_script(
        _dir.path(),
        "worker.sh",
        "CANOPY_TEST_SELF_REPORT_DB=\"$SELF_REPORT_DB\" CANOPY_TEST_SELF_REPORT_NODE_ID=w2 CANOPY_TEST_SELF_REPORT_STATUS=pass \"$SELF_REPORT_EXE\" --exact graph_engine::tests::fixtures_a::fixtures_b::fixtures_c::part10_tests::self_report_verdict_writer --nocapture >/dev/null\nprintf worker-finished",
    );
    let fake_home = setup_clis(&[("worker-test", &fake_cli)]);
    let _home = HomeGuard::set(fake_home.path());
    let flag = _dir.path().join("flaky.flag");
    let script = format!(
        "if [ -f '{}' ]; then exit 0; else touch '{}'; exit 1; fi",
        flag.display(),
        flag.display()
    );
    let flaky = check_node("w1", &spec_id, 10, &script);
    let worker = GraphNode {
        id: "w2".to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: "w2".to_string(),
        kind: GraphNodeKind::Agent,
        config: serde_json::json!({
            "platform": "worker-test",
            "prompt_template": "retry the check",
            "timeout_minutes": 5,
            "infra_retry_limit": 0,
            "infra_backoff_seconds": 0
        }),
        position: 11,
        created_at: chrono::Utc::now(),
    };
    for node in [&flaky, &worker] {
        db.insert_graph_node(node).unwrap();
    }
    let router_config = det_all_config(&[("a", "first"), ("b", "second")]);
    db.insert_graph_node(&router_node("r", &spec_id, 1, router_config.clone()))
        .unwrap();
    let join_config = serde_json::json!({ "policy": "all" });
    db.insert_graph_node(&join_node("j", &spec_id, 50, join_config.clone()))
        .unwrap();
    db.insert_graph_node(&check_node("t-pass", &spec_id, 60, "printf ok"))
        .unwrap();
    db.insert_graph_node(&check_node("t-fail", &spec_id, 61, "printf ok"))
        .unwrap();
    db.insert_graph_node(&check_node("t-error", &spec_id, 62, "printf ok"))
        .unwrap();
    let other = gate_node("b", &spec_id, 12, "");
    db.insert_graph_node(&other).unwrap();
    let edges = vec![
        route_edge("r->w1", &spec_id, "r", "w1", "a"),
        route_edge("r->b", &spec_id, "r", "b", "b"),
        plain_edge("w1->j", &spec_id, "w1", "j", GraphEdgeCondition::Pass),
        plain_edge("w1->w2", &spec_id, "w1", "w2", GraphEdgeCondition::Fail),
        plain_edge("w2->w1", &spec_id, "w2", "w1", GraphEdgeCondition::Always),
        plain_edge("b->j", &spec_id, "b", "j", GraphEdgeCondition::Always),
        plain_edge(
            "j->t-pass",
            &spec_id,
            "j",
            "t-pass",
            GraphEdgeCondition::Pass,
        ),
        plain_edge(
            "j->t-fail",
            &spec_id,
            "j",
            "t-fail",
            GraphEdgeCondition::Fail,
        ),
        plain_edge(
            "j->t-error",
            &spec_id,
            "j",
            "t-error",
            GraphEdgeCondition::Error,
        ),
    ];
    for edge in &edges {
        db.insert_graph_edge(edge).unwrap();
    }
    let mut nodes: Vec<GraphNode> = vec![
        router_node("r", &spec_id, 1, router_config),
        flaky.clone(),
        worker.clone(),
        other.clone(),
        join_node("j", &spec_id, 50, join_config),
        check_node("t-pass", &spec_id, 60, "printf ok"),
        check_node("t-fail", &spec_id, 61, "printf ok"),
        check_node("t-error", &spec_id, 62, "printf ok"),
    ];
    nodes.sort_by_key(|node| node.position);
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    let (step, _state) = run_block(&engine, &lp, &spec, &nodes, &edges, &[], previous_ok()).await;
    let execution = joined_execution(&step);
    assert_eq!(execution.status, GraphRunStatus::Pass);
    assert_eq!(
        runs_for(&db, &spec_id, "w1")
            .iter()
            .filter(|run| run.status == GraphRunStatus::Fail)
            .count(),
        1,
        "the flaky check failed once before passing"
    );
    assert_eq!(
        runs_for(&db, &spec_id, "w1")
            .iter()
            .filter(|run| run.status == GraphRunStatus::Pass)
            .count(),
        1
    );
    assert_eq!(
        runs_for(&db, &spec_id, "w2").len(),
        1,
        "worker ran on the retry loop"
    );
}

fn write_script(dir: &std::path::Path, name: &str, body: &str) -> String {
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path.to_string_lossy().to_string()
}

fn setup_clis(clis: &[(&str, &str)]) -> tempfile::TempDir {
    let fake_home = tempfile::tempdir().unwrap();
    let canopy_dir = fake_home.path().join(".canopy");
    std::fs::create_dir_all(&canopy_dir).unwrap();
    let config = crate::domain::canopy_config::CanopyConfig {
        configured_at: Some(chrono::Utc::now().to_rfc3339()),
        clis: clis
            .iter()
            .map(|(name, binary)| crate::domain::cli_config::CliConfig {
                name: (*name).to_string(),
                binary: (*binary).to_string(),
                headless_mode: String::new(),
                supports_working_dir: false,
                prompt_via_stdin: true,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    config.save_for_tests(&canopy_dir).unwrap();
    fake_home
}

#[tokio::test]
async fn branch_runs_a_parallel_ensemble_and_carries_its_verdict() {
    let (dir, db, engine, graph_id, spec_id) = graph_fixture().unwrap();
    let report = |node_id: &str| {
        format!(
            "echo done\nCANOPY_TEST_SELF_REPORT_DB=\"$SELF_REPORT_DB\" \\\nCANOPY_TEST_SELF_REPORT_NODE_ID=\"{node_id}\" \\\nCANOPY_TEST_SELF_REPORT_STATUS=\"fail\" \\\n  \"$SELF_REPORT_EXE\" --exact graph_engine::tests::fixtures_a::fixtures_b::fixtures_c::part10_tests::self_report_verdict_writer --nocapture >/dev/null\nexit 0"
        )
    };
    let fake_home = setup_clis(&[
        ("plat-1", &write_script(dir.path(), "m1.sh", &report("m1"))),
        ("plat-2", &write_script(dir.path(), "m2.sh", &report("m2"))),
    ]);
    let _home = HomeGuard::set(fake_home.path());
    let db_path = dir.path().join("test.db");
    std::env::set_var(
        "SELF_REPORT_EXE",
        std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
    );
    std::env::set_var("SELF_REPORT_DB", db_path.to_string_lossy().into_owned());
    let now = chrono::Utc::now();
    let member = |id: &str, platform: &str, position: i64| GraphNode {
        id: id.to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: id.to_string(),
        kind: GraphNodeKind::Agent,
        config: serde_json::json!({
            "platform": platform,
            "prompt_template": "ignored",
            "timeout_minutes": 5,
            "infra_retry_limit": 0,
            "infra_backoff_seconds": 0,
        }),
        position,
        created_at: now,
    };
    let member_nodes = vec![member("m1", "plat-1", 10), member("m2", "plat-2", 11)];
    let ensemble = crate::domain::graphs::Ensemble {
        mutex: Vec::new(),
        commit_rights: false,
        read_only: false,
        id: "ens1".to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: "Branch Ensemble".to_string(),
        prompt_template: "ignored".to_string(),
        join_node_id: "ejoin".to_string(),
        entry_from_node: "r".to_string(),
        entry_condition: GraphEdgeCondition::Always,
        min_pass: 2,
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
        timeout_minutes: 5,
        infra_retry_limit: Some(0),
        infra_crash_max_seconds: None,
        infra_backoff_seconds: Some(0),
        kind: EnsembleKind::Parallel,
        on_pass_to: "j".to_string(),
        on_fail_to: Some("j".to_string()),
        round_robin_index: None,
        created_at: now,
        crew_id: None,
        crew_name: None,
        crew_version_applied: None,
    };
    let ensemble_members: Vec<EnsembleMember> = ["m1", "m2"]
        .iter()
        .enumerate()
        .map(|(i, node_id)| EnsembleMember {
            ensemble_id: "ens1".to_string(),
            node_id: (*node_id).to_string(),
            position: i as i64,
            platform: format!("plat-{}", i + 1),
            model: None,
            prompt_override: None,
            timeout_minutes: None,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
        })
        .collect();
    let ensemble_join = GraphNode {
        id: "ejoin".to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: "ejoin".to_string(),
        kind: GraphNodeKind::Join,
        config: serde_json::json!({ "ensemble_id": "ens1" }),
        position: 40,
        created_at: now,
    };
    let router_config = det_all_config(&[("e", "ensemble branch"), ("g", "plain branch")]);
    let join_config = serde_json::json!({ "policy": "all" });
    let plain_branch = gate_node("g", &spec_id, 12, "");
    let entry_branch = check_node("e-entry", &spec_id, 13, "printf ok");
    db.insert_graph_node(&router_node("r", &spec_id, 1, router_config.clone()))
        .unwrap();
    db.insert_graph_node(&plain_branch).unwrap();
    db.insert_graph_node(&entry_branch).unwrap();
    db.insert_graph_node(&join_node("j", &spec_id, 50, join_config.clone()))
        .unwrap();
    db.insert_graph_node(&check_node("t-pass", &spec_id, 60, "printf ok"))
        .unwrap();
    db.insert_graph_node(&check_node("t-fail", &spec_id, 61, "printf ok"))
        .unwrap();
    db.insert_graph_node(&check_node("t-error", &spec_id, 62, "printf ok"))
        .unwrap();
    let edges = vec![
        route_edge("r->entry", &spec_id, "r", "e-entry", "e"),
        route_edge("r->g", &spec_id, "r", "g", "g"),
        plain_edge("g->j", &spec_id, "g", "j", GraphEdgeCondition::Always),
        plain_edge(
            "entry->m1",
            &spec_id,
            "e-entry",
            "m1",
            GraphEdgeCondition::Pass,
        ),
        plain_edge(
            "entry->m2",
            &spec_id,
            "e-entry",
            "m2",
            GraphEdgeCondition::Pass,
        ),
        plain_edge(
            "m1->ejoin",
            &spec_id,
            "m1",
            "ejoin",
            GraphEdgeCondition::Always,
        ),
        plain_edge(
            "m2->ejoin",
            &spec_id,
            "m2",
            "ejoin",
            GraphEdgeCondition::Always,
        ),
        plain_edge("ejoin->j", &spec_id, "ejoin", "j", GraphEdgeCondition::Pass),
        plain_edge(
            "ejoin->j2f",
            &spec_id,
            "ejoin",
            "j",
            GraphEdgeCondition::Fail,
        ),
        plain_edge(
            "j->t-pass",
            &spec_id,
            "j",
            "t-pass",
            GraphEdgeCondition::Pass,
        ),
        plain_edge(
            "j->t-fail",
            &spec_id,
            "j",
            "t-fail",
            GraphEdgeCondition::Fail,
        ),
        plain_edge(
            "j->t-error",
            &spec_id,
            "j",
            "t-error",
            GraphEdgeCondition::Error,
        ),
    ];
    db.insert_ensemble_unit(
        &ensemble,
        &ensemble_members,
        &member_nodes,
        &ensemble_join,
        &edges,
    )
    .unwrap();
    let mut nodes = vec![
        router_node("r", &spec_id, 1, router_config.clone()),
        plain_branch.clone(),
        entry_branch.clone(),
        join_node("j", &spec_id, 50, join_config.clone()),
        check_node("t-pass", &spec_id, 60, "printf ok"),
        check_node("t-fail", &spec_id, 61, "printf ok"),
        check_node("t-error", &spec_id, 62, "printf ok"),
    ];
    nodes.extend(member_nodes.clone());
    nodes.push(ensemble_join.clone());
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    let details = db.get_ensemble_details("ens1").unwrap().unwrap();
    let (step, _state) = run_block(
        &engine,
        &lp,
        &spec,
        &nodes,
        &edges,
        &[details],
        previous_ok(),
    )
    .await;
    let execution = joined_execution(&step);
    assert_eq!(execution.status, GraphRunStatus::Fail);
    assert_eq!(
        branch_statuses(&execution.output)
            .get("e")
            .map(String::as_str),
        Some("fail")
    );
    assert!(
        !runs_for(&db, &spec_id, "ejoin").is_empty(),
        "ensemble join ran inside the branch"
    );
    assert_eq!(runs_for(&db, &spec_id, "m1").len(), 1);
    assert_eq!(runs_for(&db, &spec_id, "m2").len(), 1);
    assert_eq!(
        branch_statuses(&execution.output)
            .get("g")
            .map(String::as_str),
        Some("pass")
    );
    drop(_home);
    std::env::remove_var("SELF_REPORT_EXE");
    std::env::remove_var("SELF_REPORT_DB");
}

#[tokio::test]
async fn retry_reuses_settled_branches_without_rerunning_them() {
    let (_dir, db, engine, graph_id, spec_id) = graph_fixture().unwrap();
    let branches = [
        ("a", gate_node("a", &spec_id, 10, "")),
        ("b", check_node("b", &spec_id, 11, "printf ok")),
    ];
    let owned: Vec<(&str, GraphNode)> = branches
        .iter()
        .map(|(route, node)| (*route, node.clone()))
        .collect();
    let (nodes, edges) = insert_block_graph(
        &db,
        &spec_id,
        det_all_config(&[("a", "first"), ("b", "second")]),
        serde_json::json!({ "policy": "all" }),
        &owned,
    );
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    seed_run(
        &db,
        &graph_id,
        &spec_id,
        "r",
        GraphRunStatus::Pass,
        serde_json::json!({ "kind": "router", "routes": ["a", "b"] }),
        previous_ok(),
    );
    seed_run(
        &db,
        &graph_id,
        &spec_id,
        "a",
        GraphRunStatus::Pass,
        serde_json::json!({ "ok": true }),
        previous_ok(),
    );
    seed_run(
        &db,
        &graph_id,
        &spec_id,
        "b",
        GraphRunStatus::Interrupted,
        serde_json::json!({ "interrupted": true }),
        previous_ok(),
    );
    let (step, _state) = run_block(&engine, &lp, &spec, &nodes, &edges, &[], previous_ok()).await;
    let execution = joined_execution(&step);
    assert_eq!(execution.status, GraphRunStatus::Pass);
    assert_eq!(
        runs_for(&db, &spec_id, "a").len(),
        1,
        "settled branch is replayed, not re-run"
    );
    let b_passes = runs_for(&db, &spec_id, "b")
        .iter()
        .filter(|run| run.status == GraphRunStatus::Pass)
        .count();
    assert_eq!(b_passes, 1, "interrupted branch ran to completion");
    assert_eq!(
        branch_statuses(&execution.output)
            .get("a")
            .map(String::as_str),
        Some("pass")
    );
}

#[test]
fn resolve_spec_start_resumes_at_unfinished_parallel_block() {
    let (_dir, db, _engine, graph_id, spec_id) = graph_fixture().unwrap();
    let branches = [
        ("a", gate_node("a", &spec_id, 10, "")),
        ("b", gate_node("b", &spec_id, 11, "")),
    ];
    let owned: Vec<(&str, GraphNode)> = branches
        .iter()
        .map(|(route, node)| (*route, node.clone()))
        .collect();
    let (nodes, edges) = insert_block_graph(
        &db,
        &spec_id,
        det_all_config(&[("a", "first"), ("b", "second")]),
        serde_json::json!({ "policy": "all" }),
        &owned,
    );
    let mut spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    spec.status = GraphSpecStatus::Interrupted;
    seed_run(
        &db,
        &graph_id,
        &spec_id,
        "r",
        GraphRunStatus::Pass,
        serde_json::json!({ "kind": "router", "routes": ["a", "b"] }),
        previous_ok(),
    );
    seed_run(
        &db,
        &graph_id,
        &spec_id,
        "a",
        GraphRunStatus::Pass,
        serde_json::json!({ "ok": true }),
        previous_ok(),
    );
    let existing_runs = db.list_graph_runs_for_spec(&spec_id).unwrap();
    let ensembles: Vec<EnsembleDetails> = Vec::new();
    let (cursor, _outputs, previous, _iterations) = resolve_spec_start(
        &nodes,
        &edges,
        &spec,
        &existing_runs,
        &ensembles,
        true,
        None,
    )
    .unwrap();
    assert_eq!(cursor, SpecCursor::Node("r".to_string()));
    assert_eq!(previous, previous_ok());
}

#[test]
fn resolve_spec_start_ignores_finished_parallel_block() {
    let (_dir, db, _engine, graph_id, spec_id) = graph_fixture().unwrap();
    let branches = [
        ("a", gate_node("a", &spec_id, 10, "")),
        ("b", gate_node("b", &spec_id, 11, "")),
    ];
    let owned: Vec<(&str, GraphNode)> = branches
        .iter()
        .map(|(route, node)| (*route, node.clone()))
        .collect();
    let (nodes, edges) = insert_block_graph(
        &db,
        &spec_id,
        det_all_config(&[("a", "first"), ("b", "second")]),
        serde_json::json!({ "policy": "all" }),
        &owned,
    );
    let mut spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    spec.status = GraphSpecStatus::Interrupted;
    seed_run(
        &db,
        &graph_id,
        &spec_id,
        "r",
        GraphRunStatus::Pass,
        serde_json::json!({ "kind": "router", "routes": ["a", "b"] }),
        previous_ok(),
    );
    seed_run(
        &db,
        &graph_id,
        &spec_id,
        "j",
        GraphRunStatus::Pass,
        serde_json::json!({ "kind": "join" }),
        previous_ok(),
    );
    let existing_runs = db.list_graph_runs_for_spec(&spec_id).unwrap();
    let ensembles: Vec<EnsembleDetails> = Vec::new();
    let (cursor, _, _, _) = resolve_spec_start(
        &nodes,
        &edges,
        &spec,
        &existing_runs,
        &ensembles,
        true,
        None,
    )
    .unwrap();
    assert_eq!(cursor, SpecCursor::Node("j".to_string()));
}

#[path = "parallel_block_stochastic_tests.rs"]
mod stochastic_integration;

/// A block run after an accepted start (the graph is at generation 1) must
/// run its branches: each branch inherits the dispatch's generation, so none
/// of them is taken for a stale run.
#[tokio::test]
async fn parallel_branches_run_after_an_accepted_request() {
    let (_dir, db, engine, graph_id, spec_id) = graph_fixture().unwrap();
    let branches = [
        ("a", check_node("a", &spec_id, 10, "printf ok")),
        ("b", check_node("b", &spec_id, 11, "printf ok")),
    ];
    let owned: Vec<(&str, GraphNode)> = branches
        .iter()
        .map(|(route, node)| (*route, node.clone()))
        .collect();
    let (nodes, edges) = insert_block_graph(
        &db,
        &spec_id,
        det_all_config(&[("a", "first"), ("b", "second")]),
        serde_json::json!({ "policy": "all" }),
        &owned,
    );
    engine.accept_run_request(&graph_id, "test");
    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    let (step, _state) = run_block(
        &engine,
        &lp,
        &spec,
        &nodes,
        &edges,
        &[],
        Some(serde_json::json!({"ok": true})),
    )
    .await;
    assert_eq!(joined_execution(&step).status, GraphRunStatus::Pass);
    for node_id in ["a", "b"] {
        assert_eq!(
            runs_for(&db, &spec_id, node_id).len(),
            1,
            "{node_id} ran under the accepted generation"
        );
    }
}
