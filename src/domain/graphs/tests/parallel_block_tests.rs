//! Router `decider × fanout` axes, structured `Join` config, and
//! `ParallelBlock` topology validation tests.
use crate::domain::graphs::{
    resolve_router_axes, router_decider, router_fanout, validate_parallel_blocks,
    validate_router_axes_config, validate_structured_join_config, validate_subset_source, Ensemble,
    EnsembleDetails, EnsembleKind, EnsembleMember, GraphEdge, GraphEdgeCondition, GraphNode,
    GraphNodeKind, JoinOutputMode, JoinPolicy, ParallelBlock, RouterDecider, RouterFanout,
    StructuredJoinConfig, ROUTER_DECIDERS, ROUTER_FANOUTS,
};

fn json_config(value: serde_json::Value) -> serde_json::Value {
    value
}

fn router_cfg(
    decider: Option<&str>,
    fanout: Option<&str>,
    extra: &serde_json::Value,
) -> serde_json::Value {
    let mut map = extra.as_object().cloned().unwrap_or_default();
    if let Some(decider) = decider {
        map.insert(
            "decider".to_string(),
            serde_json::Value::String(decider.to_string()),
        );
    }
    if let Some(fanout) = fanout {
        map.insert(
            "fanout".to_string(),
            serde_json::Value::String(fanout.to_string()),
        );
    }
    serde_json::Value::Object(map)
}

fn two_labeled_routes() -> serde_json::Value {
    serde_json::json!([
        {"label": "a"},
        {"label": "b"},
    ])
}

fn two_described_routes() -> serde_json::Value {
    serde_json::json!([
        {"label": "a", "description": "First branch."},
        {"label": "b", "description": "Second branch."},
    ])
}

#[test]
fn axis_value_lists_match_constants() {
    assert!(ROUTER_DECIDERS.contains(&"deterministic"));
    assert!(ROUTER_DECIDERS.contains(&"stochastic"));
    assert!(ROUTER_FANOUTS.contains(&"one"));
    assert!(ROUTER_FANOUTS.contains(&"subset"));
    assert!(ROUTER_FANOUTS.contains(&"all"));
}

#[test]
fn decider_and_fanout_parse_individually() {
    let config = serde_json::json!({
        "decider": "deterministic",
        "fanout": "subset",
        "source": "previous_output.a",
        "routes": [{"label": "a"}, {"label": "b"}],
    });
    assert_eq!(
        router_decider(&config).unwrap(),
        RouterDecider::Deterministic
    );
    assert_eq!(router_fanout(&config).unwrap(), RouterFanout::Subset);
    assert!(validate_subset_source("previous_output.a.b").is_ok());
    assert!(validate_subset_source("spec_type").is_err());
}

// ── axes resolution ─────────────────────────────────────────────

#[test]
fn deterministic_one_preserves_value_shape() {
    let config = serde_json::json!({
        "mode": "value",
        "source": "previous_output",
        "routes": [{"label": "a"}],
    });
    let (decider, fanout) = validate_router_axes_config(&config).unwrap();
    assert_eq!(decider, RouterDecider::Deterministic);
    assert_eq!(fanout, RouterFanout::One);
}

#[test]
fn stochastic_one_preserves_model_shape() {
    let config = serde_json::json!({
        "routes": [{"label": "a", "description": "A."}, {"label": "b", "description": "B."}],
        "fallback": "a",
    });
    let (decider, fanout) = validate_router_axes_config(&config).unwrap();
    assert_eq!(decider, RouterDecider::Stochastic);
    assert_eq!(fanout, RouterFanout::One);
}

#[test]
fn legacy_mode_model_remains_stochastic_one() {
    let config = serde_json::json!({
        "mode": "model",
        "routes": [
            {"label": "a", "description": "First branch."},
            {"label": "b", "description": "Second branch."},
        ],
        "fallback": "a",
    });
    let (decider, fanout) = validate_router_axes_config(&config).unwrap();
    assert_eq!(decider, RouterDecider::Stochastic);
    assert_eq!(fanout, RouterFanout::One);
}

#[test]
fn deterministic_subset_accepts_dotted_source() {
    let config = router_cfg(
        Some("deterministic"),
        Some("subset"),
        &serde_json::json!({
            "source": "previous_output.plan.branch",
            "routes": two_labeled_routes(),
            "default_route": "a",
        }),
    );
    let (decider, fanout) = validate_router_axes_config(&config).unwrap();
    assert_eq!(decider, RouterDecider::Deterministic);
    assert_eq!(fanout, RouterFanout::Subset);
}

#[test]
fn stochastic_subset_requires_fallback_and_harness() {
    let config = router_cfg(
        Some("stochastic"),
        Some("subset"),
        &serde_json::json!({
            "routes": two_described_routes(),
            "fallback": "b",
            "platform": "claude",
        }),
    );
    let (decider, fanout) = validate_router_axes_config(&config).unwrap();
    assert_eq!(decider, RouterDecider::Stochastic);
    assert_eq!(fanout, RouterFanout::Subset);
}

#[test]
fn deterministic_all_accepts_bare_routes() {
    let config = router_cfg(
        Some("deterministic"),
        Some("all"),
        &serde_json::json!({"routes": two_labeled_routes()}),
    );
    let (decider, fanout) = validate_router_axes_config(&config).unwrap();
    assert_eq!(decider, RouterDecider::Deterministic);
    assert_eq!(fanout, RouterFanout::All);
}

#[test]
fn stochastic_all_is_refused() {
    let config = router_cfg(
        Some("stochastic"),
        Some("all"),
        &serde_json::json!({"routes": two_labeled_routes()}),
    );
    let err = validate_router_axes_config(&config).unwrap_err();
    assert_eq!(
        err,
        "Router cannot combine decider 'stochastic' with fanout 'all'; use decider 'deterministic' for unconditional broadcast."
    );
}

#[test]
fn conflicting_decider_and_mode_names_both_fields() {
    let config = router_cfg(
        Some("deterministic"),
        None,
        &serde_json::json!({
            "mode": "model",
            "routes": two_described_routes(),
            "fallback": "a",
        }),
    );
    let err = resolve_router_axes(&config).unwrap_err();
    assert!(err.contains("'decider'"), "{err}");
    assert!(err.contains("'mode'"), "{err}");
}

#[test]
fn agreeing_decider_and_mode_is_accepted() {
    let config = router_cfg(
        Some("deterministic"),
        None,
        &serde_json::json!({
            "mode": "value",
            "source": "spec_type",
            "routes": [{"label": "a"}],
        }),
    );
    assert!(validate_router_axes_config(&config).is_ok());
}

#[test]
fn unknown_decider_and_fanout_list_valid_values() {
    let bad_decider = router_cfg(
        Some("coin_flip"),
        None,
        &serde_json::json!({"routes": two_labeled_routes()}),
    );
    let err = resolve_router_axes(&bad_decider).unwrap_err();
    assert!(err.contains("deterministic, stochastic"), "{err}");

    let bad_fanout = router_cfg(
        None,
        Some("many"),
        &serde_json::json!({"routes": two_labeled_routes()}),
    );
    let err = resolve_router_axes(&bad_fanout).unwrap_err();
    assert!(err.contains("one, subset, all"), "{err}");
}

#[test]
fn deterministic_subset_refuses_wrong_source() {
    let config = router_cfg(
        Some("deterministic"),
        Some("subset"),
        &serde_json::json!({
            "source": "spec_type",
            "routes": two_labeled_routes(),
        }),
    );
    assert!(validate_router_axes_config(&config).is_err());

    let trailing_dot = router_cfg(
        Some("deterministic"),
        Some("subset"),
        &serde_json::json!({
            "source": "previous_output.",
            "routes": two_labeled_routes(),
        }),
    );
    assert!(validate_router_axes_config(&trailing_dot).is_err());
}

#[test]
fn deterministic_subset_refuses_both_defaults_and_model_keys() {
    let both = router_cfg(
        Some("deterministic"),
        Some("subset"),
        &serde_json::json!({
            "source": "previous_output",
            "routes": two_labeled_routes(),
            "default_route": "a",
            "fallback": "b",
        }),
    );
    let err = validate_router_axes_config(&both).unwrap_err();
    assert!(err.contains("default_route"), "{err}");
    assert!(err.contains("fallback"), "{err}");

    let decision = router_cfg(
        Some("deterministic"),
        Some("subset"),
        &serde_json::json!({
            "source": "previous_output",
            "routes": two_labeled_routes(),
            "decision": true,
        }),
    );
    assert!(validate_router_axes_config(&decision).is_err());
}

#[test]
fn stochastic_subset_refuses_missing_fallback_and_decision() {
    let no_fallback = router_cfg(
        Some("stochastic"),
        Some("subset"),
        &serde_json::json!({
            "routes": two_described_routes(),
            "platform": "claude",
        }),
    );
    let err = validate_router_axes_config(&no_fallback).unwrap_err();
    assert!(err.contains("fallback"), "{err}");

    let decision = router_cfg(
        Some("stochastic"),
        Some("subset"),
        &serde_json::json!({
            "routes": two_described_routes(),
            "fallback": "a",
            "platform": "claude",
            "decision": true,
        }),
    );
    let err = validate_router_axes_config(&decision).unwrap_err();
    assert!(err.contains("decision"), "{err}");
}

#[test]
fn deterministic_all_refuses_source_and_defaults() {
    let with_source = router_cfg(
        Some("deterministic"),
        Some("all"),
        &serde_json::json!({
            "routes": two_labeled_routes(),
            "source": "previous_output",
        }),
    );
    assert!(validate_router_axes_config(&with_source).is_err());
}

// ── structured join config ──────────────────────────────────────

#[test]
fn join_defaults_cover_all_collect() {
    let parsed: StructuredJoinConfig =
        validate_structured_join_config(&json_config(serde_json::json!({}))).unwrap();
    assert_eq!(parsed.policy, JoinPolicy::All);
    assert_eq!(parsed.min_pass, None);
    assert!(parsed.fail_fast);
    assert_eq!(parsed.output, JoinOutputMode::Collect);
}

#[test]
fn join_quorum_requires_min_pass() {
    let missing =
        validate_structured_join_config(&json_config(serde_json::json!({"policy": "quorum"})));
    let err = missing.unwrap_err();
    assert!(err.contains("min_pass"), "{err}");

    let zero = validate_structured_join_config(&json_config(
        serde_json::json!({"policy": "quorum", "min_pass": 0}),
    ));
    assert!(zero.is_err());

    let ok = validate_structured_join_config(&json_config(
        serde_json::json!({"policy": "quorum", "min_pass": 2}),
    ))
    .unwrap();
    assert_eq!(ok.min_pass, Some(2));
}

#[test]
fn join_min_pass_refused_off_quorum() {
    let config = json_config(serde_json::json!({"policy": "all", "min_pass": 2}));
    let err = validate_structured_join_config(&config).unwrap_err();
    assert!(err.contains("min_pass"), "{err}");
}

#[test]
fn join_fail_fast_rules_cover_race_and_best_effort() {
    let race_relaxed = json_config(serde_json::json!({"policy": "race", "fail_fast": false}));
    let err = validate_structured_join_config(&race_relaxed).unwrap_err();
    assert!(err.contains("fail_fast"), "{err}");

    let best_eager = json_config(serde_json::json!({"policy": "best_effort", "fail_fast": true}));
    let err = validate_structured_join_config(&best_eager).unwrap_err();
    assert!(err.contains("fail_fast"), "{err}");

    let race = validate_structured_join_config(&json_config(serde_json::json!({"policy": "race"})))
        .unwrap();
    assert!(race.fail_fast);
    assert_eq!(race.output, JoinOutputMode::Winner);

    let best =
        validate_structured_join_config(&json_config(serde_json::json!({"policy": "best_effort"})))
            .unwrap();
    assert!(!best.fail_fast);
    assert_eq!(best.output, JoinOutputMode::Collect);
}

#[test]
fn join_winner_output_allowed_only_on_race() {
    let config = json_config(serde_json::json!({"policy": "all", "output": "winner"}));
    let err = validate_structured_join_config(&config).unwrap_err();
    assert!(err.contains("winner"), "{err}");
}

#[test]
fn join_unknown_policy_lists_values() {
    let config = json_config(serde_json::json!({"policy": "sometimes"}));
    let err = validate_structured_join_config(&config).unwrap_err();
    assert!(err.contains("all, quorum, race, best_effort"), "{err}");
}

// ── parallel blocks ─────────────────────────────────────────────

fn block_node(id: &str, kind: GraphNodeKind, config: serde_json::Value) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: id.to_string(),
        kind,
        config,
        position: 1,
        created_at: chrono::Utc::now(),
    }
}

fn block_edge(id: &str, from: &str, to: &str, condition: GraphEdgeCondition) -> GraphEdge {
    GraphEdge {
        id: id.to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        from_node: from.to_string(),
        to_node: to.to_string(),
        condition,
    }
}

fn route_edge(id: &str, from: &str, to: &str, label: &str) -> GraphEdge {
    block_edge(id, from, to, GraphEdgeCondition::Route(label.to_string()))
}

fn all_router(id: &str) -> GraphNode {
    block_node(
        id,
        GraphNodeKind::Router,
        serde_json::json!({
            "decider": "deterministic",
            "fanout": "all",
            "routes": [{"label": "a"}, {"label": "b"}],
        }),
    )
}

fn plain_join(id: &str) -> GraphNode {
    block_node(id, GraphNodeKind::Join, serde_json::json!({}))
}

fn check_node(id: &str) -> GraphNode {
    block_node(
        id,
        GraphNodeKind::Check,
        serde_json::json!({"command": "true"}),
    )
}

fn valid_pair() -> (Vec<GraphNode>, Vec<GraphEdge>) {
    let nodes = vec![
        all_router("r"),
        check_node("a1"),
        check_node("b1"),
        plain_join("j"),
        check_node("done"),
    ];
    let always = GraphEdgeCondition::Always;
    let edges = vec![
        route_edge("e1", "r", "a1", "a"),
        route_edge("e2", "r", "b1", "b"),
        block_edge("e3", "a1", "j", always.clone()),
        block_edge("e4", "b1", "j", always.clone()),
        block_edge("e5", "j", "done", always),
    ];
    (nodes, edges)
}

#[test]
fn valid_parallel_block_converges() {
    let (nodes, edges) = valid_pair();
    let blocks: Vec<ParallelBlock> = validate_parallel_blocks(&nodes, &edges, &[]).unwrap();
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].router_id, "r");
    assert_eq!(blocks[0].join_id, "j");
    assert_eq!(
        blocks[0].branch_routes,
        vec!["a".to_string(), "b".to_string()]
    );
    assert!(blocks[0].member_node_ids.contains("a1"));
    assert!(blocks[0].member_node_ids.contains("b1"));
}

#[test]
fn router_one_requires_no_join() {
    let nodes = vec![
        block_node(
            "r",
            GraphNodeKind::Router,
            serde_json::json!({
                "mode": "value",
                "source": "spec_type",
                "routes": [{"label": "a"}],
            }),
        ),
        check_node("done"),
    ];
    let edges = vec![route_edge("e1", "r", "done", "a")];
    let blocks = validate_parallel_blocks(&nodes, &edges, &[]).unwrap();
    assert!(blocks.is_empty());
}

#[test]
fn escaping_edge_is_refused() {
    let (mut nodes, mut edges) = valid_pair();
    nodes.push(check_node("outside"));
    edges.push(block_edge(
        "ex",
        "a1",
        "outside",
        GraphEdgeCondition::Always,
    ));
    let err = validate_parallel_blocks(&nodes, &edges, &[]).unwrap_err();
    assert!(err.contains("escapes"), "{err}");
}

#[test]
fn external_mid_branch_entry_is_refused() {
    let (mut nodes, mut edges) = valid_pair();
    nodes.push(check_node("before"));
    edges.push(block_edge("ex", "before", "a1", GraphEdgeCondition::Always));
    let err = validate_parallel_blocks(&nodes, &edges, &[]).unwrap_err();
    assert!(err.contains("outside"), "{err}");
}

#[test]
fn approval_inside_branch_is_refused() {
    let (mut nodes, edges) = valid_pair();
    nodes.push(block_node(
        "gate",
        GraphNodeKind::Approval,
        serde_json::json!({}),
    ));
    let mut edges = edges;
    edges.push(block_edge("ex", "a1", "gate", GraphEdgeCondition::Always));
    edges.push(block_edge("ex2", "gate", "j", GraphEdgeCondition::Always));
    let err = validate_parallel_blocks(&nodes, &edges, &[]).unwrap_err();
    assert!(err.contains("Approval"), "{err}");
}

#[test]
fn nested_parallel_router_is_refused() {
    let (mut nodes, edges) = valid_pair();
    nodes.push(all_router("nested"));
    let mut edges = edges;
    edges.push(block_edge("ex", "a1", "nested", GraphEdgeCondition::Always));
    edges.push(block_edge("ex2", "nested", "j", GraphEdgeCondition::Always));
    let err = validate_parallel_blocks(&nodes, &edges, &[]).unwrap_err();
    assert!(err.contains("nested"), "{err}");
}

#[test]
fn second_structured_join_is_refused() {
    let (mut nodes, edges) = valid_pair();
    nodes.push(plain_join("j2"));
    let mut edges = edges;
    edges.push(block_edge("ex", "a1", "j2", GraphEdgeCondition::Always));
    let err = validate_parallel_blocks(&nodes, &edges, &[]).unwrap_err();
    assert!(err.contains("j2"), "{err}");
}

#[test]
fn commit_rights_inside_branch_is_refused() {
    let (mut nodes, edges) = valid_pair();
    nodes.push(block_node(
        "greedy",
        GraphNodeKind::Check,
        serde_json::json!({"command": "true", "commit_rights": true}),
    ));
    let mut edges = edges;
    edges.push(block_edge("ex", "a1", "greedy", GraphEdgeCondition::Always));
    edges.push(block_edge("ex2", "greedy", "j", GraphEdgeCondition::Always));
    let err = validate_parallel_blocks(&nodes, &edges, &[]).unwrap_err();
    assert!(err.contains("commit_rights"), "{err}");
}

#[test]
fn edgeless_structured_join_is_authoring_in_progress() {
    // No edges yet: pairing is enforced once edges exist / at launch.
    let nodes = vec![check_node("a1"), plain_join("j")];
    let blocks = validate_parallel_blocks(&nodes, &[], &[]).unwrap();
    assert!(blocks.is_empty());
}

#[test]
fn orphan_structured_join_is_refused() {
    // Once edges exist, an unpaired structured Join is an orphan block.
    let nodes = vec![check_node("a1"), plain_join("j")];
    let edges = vec![block_edge("e1", "a1", "j", GraphEdgeCondition::Always)];
    let err = validate_parallel_blocks(&nodes, &edges, &[]).unwrap_err();
    assert!(err.contains("not paired"), "{err}");
}

#[test]
fn quorum_min_pass_bound_enforced() {
    let nodes = vec![
        all_router("r"),
        check_node("a1"),
        check_node("b1"),
        block_node(
            "jq",
            GraphNodeKind::Join,
            serde_json::json!({"policy": "quorum", "min_pass": 5}),
        ),
    ];
    let always = GraphEdgeCondition::Always;
    let edges = vec![
        route_edge("e1", "r", "a1", "a"),
        route_edge("e2", "r", "b1", "b"),
        block_edge("e3", "a1", "jq", always.clone()),
        block_edge("e4", "b1", "jq", always),
    ];
    let err = validate_parallel_blocks(&nodes, &edges, &[]).unwrap_err();
    assert!(err.contains("min_pass"), "{err}");
}

fn ensemble_in_branch() -> (Vec<GraphNode>, Vec<GraphEdge>, Vec<EnsembleDetails>) {
    let nodes = vec![
        all_router("r"),
        check_node("a1"),
        check_node("entry"),
        block_node(
            "m1",
            GraphNodeKind::Agent,
            serde_json::json!({"platform": "claude"}),
        ),
        block_node(
            "m2",
            GraphNodeKind::Agent,
            serde_json::json!({"platform": "claude"}),
        ),
        block_node(
            "q",
            GraphNodeKind::Join,
            serde_json::json!({"ensemble_id": "ens-1"}),
        ),
        plain_join("j"),
        check_node("done"),
    ];
    let always = GraphEdgeCondition::Always;
    let pass = GraphEdgeCondition::Pass;
    let edges = vec![
        route_edge("e1", "r", "a1", "a"),
        route_edge("e2", "r", "entry", "b"),
        block_edge("e3", "a1", "j", always.clone()),
        block_edge("e4", "entry", "m1", pass.clone()),
        block_edge("e5", "entry", "m2", pass.clone()),
        block_edge("e6", "m1", "q", always.clone()),
        block_edge("e7", "m2", "q", always.clone()),
        block_edge("e8", "q", "j", pass),
        block_edge("e9", "j", "done", always),
    ];
    let ensemble = Ensemble {
        id: "ens-1".to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: "panel".to_string(),
        prompt_template: "review".to_string(),
        join_node_id: "q".to_string(),
        entry_from_node: "entry".to_string(),
        entry_condition: GraphEdgeCondition::Pass,
        min_pass: 2,
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
        timeout_minutes: 30,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
        on_pass_to: "j".to_string(),
        on_fail_to: None,
        kind: EnsembleKind::Parallel,
        round_robin_index: None,
        commit_rights: false,
        read_only: false,
        mutex: Vec::new(),
        created_at: chrono::Utc::now(),
        crew_id: None,
        crew_name: None,
        crew_version_applied: None,
    };
    let members = vec![
        EnsembleMember {
            ensemble_id: "ens-1".to_string(),
            node_id: "m1".to_string(),
            position: 0,
            platform: "claude".to_string(),
            model: None,
            prompt_override: None,
            timeout_minutes: None,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
        },
        EnsembleMember {
            ensemble_id: "ens-1".to_string(),
            node_id: "m2".to_string(),
            position: 1,
            platform: "claude".to_string(),
            model: None,
            prompt_override: None,
            timeout_minutes: None,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
        },
    ];
    (nodes, edges, vec![EnsembleDetails { ensemble, members }])
}

#[test]
fn per_branch_ensemble_with_loop_passes() {
    let (mut nodes, mut edges, ensembles) = ensemble_in_branch();
    // Worker ↔ Check loop inside branch `a`: a1 <-> loop and onward to join.
    nodes.push(block_node(
        "loop",
        GraphNodeKind::Agent,
        serde_json::json!({"platform": "claude"}),
    ));
    edges.push(block_edge("el1", "a1", "loop", GraphEdgeCondition::Pass));
    edges.push(block_edge("el2", "loop", "a1", GraphEdgeCondition::Fail));
    edges.push(block_edge("el3", "loop", "j", GraphEdgeCondition::Pass));
    // Remove the direct a1 -> j edge so the loop is the only way through.
    edges.retain(|edge| edge.id != "e3");
    let blocks = validate_parallel_blocks(&nodes, &edges, &ensembles).unwrap();
    assert_eq!(blocks.len(), 1);
    assert!(blocks[0].member_node_ids.contains("m1"));
    assert!(blocks[0].member_node_ids.contains("q"));
}

#[test]
fn error_edge_escaping_branch_is_refused() {
    let (mut nodes, mut edges) = valid_pair();
    nodes.push(check_node("outside"));
    edges.push(block_edge(
        "error-exit",
        "a1",
        "outside",
        GraphEdgeCondition::Error,
    ));
    let err = validate_parallel_blocks(&nodes, &edges, &[]).unwrap_err();
    assert!(err.contains("escapes"), "{err}");
}

#[test]
fn ensemble_commit_rights_inside_branch_is_refused() {
    let (nodes, edges, mut ensembles) = ensemble_in_branch();
    ensembles[0].ensemble.commit_rights = true;
    let err = validate_parallel_blocks(&nodes, &edges, &ensembles).unwrap_err();
    assert!(err.contains("commit_rights"), "{err}");
}

#[test]
fn two_routers_sharing_one_join_are_refused() {
    let (mut nodes, mut edges) = valid_pair();
    nodes.push(all_router("r2"));
    nodes.push(check_node("c1"));
    nodes.push(check_node("d1"));
    edges.push(route_edge("ex1", "r2", "c1", "a"));
    edges.push(route_edge("ex2", "r2", "d1", "b"));
    let always = GraphEdgeCondition::Always;
    edges.push(block_edge("ex3", "c1", "j", always.clone()));
    edges.push(block_edge("ex4", "d1", "j", always));
    let err = validate_parallel_blocks(&nodes, &edges, &[]).unwrap_err();
    assert!(err.contains("paired"), "{err}");
}
