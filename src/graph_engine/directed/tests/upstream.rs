use super::looped::{looped_graph, pass_run};
use super::*;

#[test]
fn directed_start_reuses_earlier_outputs_and_restarts_iterations() {
    let s = spec("spec-1");
    let (nodes, edges) = abc_graph();
    let runs = vec![run(
        "A",
        GraphRunStatus::Pass,
        Some(serde_json::json!({"a": "out"})),
        None,
    )];
    let directed = DirectedStart {
        spec_id: s.id.clone(),
        node_arg: "B".to_string(),
    };
    let (cursor, node_outputs, _previous, iterations) =
        resolve_spec_start(&nodes, &edges, &s, &runs, &[], false, Some(&directed)).unwrap();
    assert_eq!(cursor, SpecCursor::Node("B".to_string()));
    assert_eq!(
        node_outputs.get("A"),
        Some(&serde_json::json!({"a": "out"}))
    );
    assert!(iterations.is_empty());
}

#[test]
fn directed_start_excludes_target_from_reused_outputs() {
    let (nodes, edges) = abc_graph();
    let runs = vec![
        run(
            "A",
            GraphRunStatus::Pass,
            Some(serde_json::json!({"a": "out"})),
            None,
        ),
        run(
            "B",
            GraphRunStatus::Pass,
            Some(serde_json::json!({"b": "out"})),
            None,
        ),
    ];
    let reused = reused_output_records(&nodes, &edges, &["B".to_string()], "A", &runs);
    assert_eq!(reused, vec![("A".to_string(), "run-A".to_string())]);
    assert!(!reused.iter().any(|(name, _)| name == "B"));
}

#[test]
fn directed_start_refuses_failed_upstream_prerequisite() {
    let s = spec("spec-1");
    let (nodes, edges) = abc_graph();
    let runs = vec![run(
        "A",
        GraphRunStatus::Fail,
        Some(serde_json::json!({"a": "out"})),
        None,
    )];
    let directed = DirectedStart {
        spec_id: s.id.clone(),
        node_arg: "B".to_string(),
    };
    let err =
        resolve_spec_start(&nodes, &edges, &s, &runs, &[], false, Some(&directed)).unwrap_err();
    assert!(err.to_string().contains("prerequisite node 'A'"), "{err}");
    assert!(err.to_string().contains("fail"), "{err}");
}

/// A directed run at an ensemble lists only the nodes upstream of it as
/// skipped — never nodes downstream, even when a bypass edge plus a back
/// edge make a downstream node look both reachable-from-entry and
/// able-to-reach-the-start (the 3f087a76 incident listed Tail and the
/// Implementer as skipped).
#[test]
fn skipped_excludes_nodes_downstream_of_start() {
    let nodes = vec![
        node("s", "Start", 0, Value::Null),
        node("l", "Lock", 1, Value::Null),
        node("m1", "M1", 2, Value::Null),
        node("m2", "M2", 3, Value::Null),
        node("j", "Join", 4, Value::Null),
        node("t", "Tail", 5, Value::Null),
    ];
    let edges = vec![
        edge("s", "l", GraphEdgeCondition::Pass),
        edge("l", "m1", GraphEdgeCondition::Pass),
        edge("l", "m2", GraphEdgeCondition::Pass),
        edge("m1", "j", GraphEdgeCondition::Pass),
        edge("m2", "j", GraphEdgeCondition::Pass),
        edge("j", "t", GraphEdgeCondition::Pass),
        edge("l", "t", GraphEdgeCondition::Pass),
        edge("t", "m1", GraphEdgeCondition::Pass),
    ];
    let skipped = skipped_node_names(
        &nodes,
        &edges,
        &["m1".to_string(), "m2".to_string(), "j".to_string()],
        "s",
    );
    assert_eq!(skipped, vec!["Start".to_string(), "Lock".to_string()]);
}

#[test]
fn directed_start_accepts_failed_upstream_routed_by_fail_edge() {
    let s = spec("spec-1");
    let nodes = vec![
        node("A", "A", 0, Value::Null),
        node("B", "B", 1, Value::Null),
    ];
    let edges = vec![edge("A", "B", GraphEdgeCondition::Fail)];
    let runs = vec![run(
        "A",
        GraphRunStatus::Fail,
        Some(serde_json::json!({"a": "out"})),
        None,
    )];
    let directed = DirectedStart {
        spec_id: s.id.clone(),
        node_arg: "B".to_string(),
    };
    resolve_spec_start(&nodes, &edges, &s, &runs, &[], false, Some(&directed))
        .expect("a fail edge routes the failure to the start node");
}

#[test]
fn directed_start_refuses_failed_upstream_with_only_pass_edge() {
    let s = spec("spec-1");
    let (nodes, edges) = abc_graph();
    let runs = vec![run(
        "A",
        GraphRunStatus::Fail,
        Some(serde_json::json!({"a": "out"})),
        None,
    )];
    let directed = DirectedStart {
        spec_id: s.id.clone(),
        node_arg: "B".to_string(),
    };
    let err =
        resolve_spec_start(&nodes, &edges, &s, &runs, &[], false, Some(&directed)).unwrap_err();
    assert!(
        err.to_string()
            .contains("no fail edge leads from it toward the start node 'B'"),
        "{err}"
    );
}

#[test]
fn directed_start_accepts_failed_upstream_routed_by_always_edge() {
    let s = spec("spec-1");
    let nodes = vec![
        node("A", "A", 0, Value::Null),
        node("B", "B", 1, Value::Null),
    ];
    let edges = vec![edge("A", "B", GraphEdgeCondition::Always)];
    let runs = vec![run(
        "A",
        GraphRunStatus::Fail,
        Some(serde_json::json!({"a": "out"})),
        None,
    )];
    let directed = DirectedStart {
        spec_id: s.id.clone(),
        node_arg: "B".to_string(),
    };
    resolve_spec_start(&nodes, &edges, &s, &runs, &[], false, Some(&directed))
        .expect("an always edge routes the failure to the start node");
}

#[test]
fn directed_start_accepts_errored_upstream_routed_by_error_edge() {
    let s = spec("spec-1");
    let nodes = vec![
        node("A", "A", 0, Value::Null),
        node("B", "B", 1, Value::Null),
    ];
    let edges = vec![edge("A", "B", GraphEdgeCondition::Error)];
    let runs = vec![run(
        "A",
        GraphRunStatus::Error,
        Some(serde_json::json!({"a": "out"})),
        None,
    )];
    let directed = DirectedStart {
        spec_id: s.id.clone(),
        node_arg: "B".to_string(),
    };
    resolve_spec_start(&nodes, &edges, &s, &runs, &[], false, Some(&directed))
        .expect("an error edge routes the error to the start node");
}

#[test]
fn directed_start_refuses_errored_upstream_with_only_always_edge() {
    let s = spec("spec-1");
    let nodes = vec![
        node("A", "A", 0, Value::Null),
        node("B", "B", 1, Value::Null),
    ];
    let edges = vec![edge("A", "B", GraphEdgeCondition::Always)];
    let runs = vec![run(
        "A",
        GraphRunStatus::Error,
        Some(serde_json::json!({"a": "out"})),
        None,
    )];
    let directed = DirectedStart {
        spec_id: s.id.clone(),
        node_arg: "B".to_string(),
    };
    let err =
        resolve_spec_start(&nodes, &edges, &s, &runs, &[], false, Some(&directed)).unwrap_err();
    assert!(
        err.to_string()
            .contains("no error edge leads from it toward the start node 'B'"),
        "{err}"
    );
}

#[test]
fn directed_start_refuses_interrupted_upstream_in_every_shape() {
    for condition in [GraphEdgeCondition::Fail, GraphEdgeCondition::Error] {
        let s = spec("spec-1");
        let nodes = vec![
            node("A", "A", 0, Value::Null),
            node("B", "B", 1, Value::Null),
        ];
        let edges = vec![edge("A", "B", condition)];
        let runs = vec![run(
            "A",
            GraphRunStatus::Interrupted,
            Some(serde_json::json!({"a": "out"})),
            None,
        )];
        let directed = DirectedStart {
            spec_id: s.id.clone(),
            node_arg: "B".to_string(),
        };
        let err =
            resolve_spec_start(&nodes, &edges, &s, &runs, &[], false, Some(&directed)).unwrap_err();
        assert!(
            err.to_string().contains("last run was interrupted"),
            "{err}"
        );
        assert!(!err.to_string().contains("no interrupted edge"), "{err}");
    }
}

/// FR2 (social-direction (2) incident, 2026-12-10): a resumed run that
/// re-ran an interrupted ensemble to a pass must count that pass as the
/// latest result. The first attempt's rows linger (an interrupt stamps
/// rows in place without killing processes, so the old attempt can finish
/// later) while the retry's rows were stamped `Interrupted` first — list
/// position then points at the stale row, but completion recency
/// (`completed_at`) points at the pass. Starting downstream of the
/// re-run ensemble must be accepted.
#[test]
fn directed_start_accepts_rerun_ensemble_despite_stale_interrupted_row() {
    const BASE: i64 = 1_764_000_000;
    fn timed(
        node_id: &str,
        status: GraphRunStatus,
        iteration: i64,
        started: i64,
        completed: i64,
    ) -> GraphNodeRun {
        let mut row = run(node_id, status, Some(serde_json::json!({"o": "out"})), None);
        row.id = format!("run-{node_id}-{iteration}-{started}");
        row.started_at = chrono::DateTime::from_timestamp(started, 0).unwrap();
        row.completed_at = Some(chrono::DateTime::from_timestamp(completed, 0).unwrap());
        row.iteration = iteration;
        row
    }
    let s = spec("spec-1");
    let (nodes, edges, ensembles) = round_robin_between_a_and_b();
    // List order follows (started_at, iteration): the lingering first
    // attempt completed its pass only after the retry's rows were stamped
    // interrupted, so the stale interrupted rows list last.
    let runs = vec![
        timed("A", GraphRunStatus::Pass, 1, BASE, BASE + 10),
        timed("m1", GraphRunStatus::Pass, 2, BASE + 50, BASE + 200),
        timed("j", GraphRunStatus::Pass, 2, BASE + 50, BASE + 201),
        timed("m1", GraphRunStatus::Interrupted, 2, BASE + 100, BASE + 110),
        timed("j", GraphRunStatus::Interrupted, 2, BASE + 100, BASE + 111),
    ];
    let directed = DirectedStart {
        spec_id: s.id.clone(),
        node_arg: "B".to_string(),
    };
    resolve_spec_start(
        &nodes,
        &edges,
        &s,
        &runs,
        &ensembles,
        false,
        Some(&directed),
    )
    .expect("the re-run ensemble passed: a stale interrupted row must not refuse the start");
}

/// FR3: the routing edge's destination must be *another* node of the
/// upstream set or a start node. A fail self-loop retries the node
/// itself — it does not route the failure toward the start.
#[test]
fn directed_start_refuses_failed_upstream_whose_only_route_is_a_self_edge() {
    let s = spec("spec-1");
    let nodes = vec![
        node("A", "A", 0, Value::Null),
        node("B", "B", 1, Value::Null),
    ];
    let edges = vec![
        edge("A", "A", GraphEdgeCondition::Fail),
        edge("A", "B", GraphEdgeCondition::Pass),
    ];
    let runs = vec![run(
        "A",
        GraphRunStatus::Fail,
        Some(serde_json::json!({"a": "out"})),
        None,
    )];
    let directed = DirectedStart {
        spec_id: s.id.clone(),
        node_arg: "B".to_string(),
    };
    let err =
        resolve_spec_start(&nodes, &edges, &s, &runs, &[], false, Some(&directed)).unwrap_err();
    assert!(
        err.to_string()
            .contains("no fail edge leads from it toward the start node 'B'"),
        "{err}"
    );
}

/// Stamps a run with a completion time (seconds), the field superseding reads.
fn completed(mut row: GraphNodeRun, at: i64) -> GraphNodeRun {
    row.completed_at = chrono::DateTime::from_timestamp(at, 0);
    row
}

/// The looped graph's first pass: every upstream node of `fg2` passed at `at`.
fn looped_first_pass(at: i64) -> Vec<GraphNodeRun> {
    ["s", "rt", "pc", "im", "rv", "fg", "aud_m", "aud"]
        .iter()
        .map(|id| completed(pass_run(id), at))
        .collect()
}

fn refused_start(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    runs: &[GraphNodeRun],
    ensembles: &[EnsembleDetails],
    node_arg: &str,
) -> String {
    let s = spec("spec-1");
    let directed = DirectedStart {
        spec_id: s.id.clone(),
        node_arg: node_arg.to_string(),
    };
    resolve_spec_start(nodes, edges, &s, runs, ensembles, false, Some(&directed))
        .unwrap_err()
        .to_string()
}

/// A Resilience error at t200 is superseded when Route tier passed again at
/// t300: the loop went back through the flow after the failure.
#[test]
fn directed_start_accepts_error_superseded_by_later_pass_through_loop() {
    let s = spec("spec-1");
    let (nodes, edges, ensembles) = looped_graph();
    let mut runs = looped_first_pass(100);
    runs.push(completed(
        run("res", GraphRunStatus::Error, None, None),
        200,
    ));
    runs.push(completed(pass_run("rt"), 300));
    let directed = DirectedStart {
        spec_id: s.id.clone(),
        node_arg: "fg2".to_string(),
    };
    resolve_spec_start(
        &nodes,
        &edges,
        &s,
        &runs,
        &ensembles,
        false,
        Some(&directed),
    )
    .expect("Route tier passed after the Resilience error: the failure is history");
}

/// The same error, but Route tier last passed before it: nothing moved past
/// the failure, so the refusal names Resilience and why it still counts.
#[test]
fn directed_start_refuses_error_not_superseded_by_earlier_pass() {
    let (nodes, edges, ensembles) = looped_graph();
    let mut runs = looped_first_pass(100);
    runs.push(completed(
        run("res", GraphRunStatus::Error, None, None),
        200,
    ));
    let err = refused_start(&nodes, &edges, &runs, &ensembles, "fg2");
    assert!(err.contains("prerequisite node 'Resilience'"), "{err}");
    assert!(err.contains("run-res"), "{err}");
    assert!(
        err.contains("The failure is not superseded: no Pass or Always successor passed after it."),
        "{err}"
    );
}

/// A later pass of an unrelated node (C has no edge from A) does not move
/// past A's failure: the refusal still names A.
#[test]
fn directed_start_refuses_failure_when_only_unrelated_node_passed_later() {
    let (nodes, edges) = abc_graph();
    let runs = vec![
        completed(
            run(
                "A",
                GraphRunStatus::Fail,
                Some(serde_json::json!({"a": "out"})),
                None,
            ),
            200,
        ),
        completed(pass_run("C"), 300),
    ];
    let err = refused_start(&nodes, &edges, &runs, &[], "B");
    assert!(err.contains("prerequisite node 'A'"), "{err}");
}

/// X's Fail edge to Y is a route back, not a successor: Y passing later does
/// not supersede X's failure, and X's only pass edge leads to the start B.
#[test]
fn directed_start_refuses_failure_superseded_only_through_fail_edge() {
    let nodes = vec![
        node("X", "X", 0, Value::Null),
        node("Y", "Y", 1, Value::Null),
        node("B", "B", 2, Value::Null),
    ];
    let edges = vec![
        edge("X", "Y", GraphEdgeCondition::Fail),
        edge("X", "B", GraphEdgeCondition::Pass),
    ];
    let runs = vec![
        completed(
            run(
                "X",
                GraphRunStatus::Fail,
                Some(serde_json::json!({"x": "out"})),
                None,
            ),
            200,
        ),
        completed(pass_run("Y"), 300),
    ];
    let err = refused_start(&nodes, &edges, &runs, &[], "B");
    assert!(err.contains("prerequisite node 'X'"), "{err}");
}
