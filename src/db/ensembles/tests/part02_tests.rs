//! Part 02 of `tests` (split from `src/db/ensembles/mod.rs`, pure move).
use super::*;

/// A member's `prompt_override` round-trips through `insert_ensemble_unit`
/// and `get_ensemble_details` — `Some` for a member that has one, `None`
/// for a member that doesn't (using the shared `prompt_template` exactly
/// as every ensemble did before this field existed).
#[test]
fn insert_ensemble_unit_round_trips_member_prompt_override() {
    let db = test_db();
    insert_spec(&db, "spec-1");
    db.insert_graph_node(&GraphNode {
        id: "kickoff".to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: "kickoff".to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({"command": "true", "success_condition": "exit_code_0"}),
        position: 1,
        created_at: Utc::now(),
    })
    .unwrap();
    db.insert_graph_node(&GraphNode {
        id: "arbiter".to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: "arbiter".to_string(),
        kind: GraphNodeKind::Agent,
        config: serde_json::json!({}),
        position: 10,
        created_at: Utc::now(),
    })
    .unwrap();
    let now = Utc::now();
    let member_nodes = vec![
        GraphNode {
            id: "m1".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            name: "member-1".to_string(),
            kind: GraphNodeKind::Agent,
            config: serde_json::json!({"platform": "claude", "prompt_template": "review for security"}),
            position: 2,
            created_at: now,
        },
        GraphNode {
            id: "m2".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            name: "member-2".to_string(),
            kind: GraphNodeKind::Agent,
            config: serde_json::json!({"platform": "claude", "prompt_template": "draft it"}),
            position: 3,
            created_at: now,
        },
    ];
    let join_node = GraphNode {
        id: "join1".to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: "quorum".to_string(),
        kind: GraphNodeKind::Join,
        config: serde_json::json!({"ensemble_id": "ens1"}),
        position: 4,
        created_at: now,
    };
    let edges = vec![
        GraphEdge {
            id: "kickoff->m1".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            from_node: "kickoff".to_string(),
            to_node: "m1".to_string(),
            condition: GraphEdgeCondition::Always,
        },
        GraphEdge {
            id: "kickoff->m2".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            from_node: "kickoff".to_string(),
            to_node: "m2".to_string(),
            condition: GraphEdgeCondition::Always,
        },
        GraphEdge {
            id: "m1->join1".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            from_node: "m1".to_string(),
            to_node: "join1".to_string(),
            condition: GraphEdgeCondition::Always,
        },
        GraphEdge {
            id: "m2->join1".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            from_node: "m2".to_string(),
            to_node: "join1".to_string(),
            condition: GraphEdgeCondition::Always,
        },
        GraphEdge {
            id: "join1->arbiter".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            from_node: "join1".to_string(),
            to_node: "arbiter".to_string(),
            condition: GraphEdgeCondition::Pass,
        },
    ];
    let ensemble = Ensemble {
        mutex: Vec::new(),
        commit_rights: false,
        read_only: false,
        id: "ens1".to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: "Proposers".to_string(),
        prompt_template: "draft it".to_string(),
        join_node_id: "join1".to_string(),
        entry_from_node: "kickoff".to_string(),
        entry_condition: GraphEdgeCondition::Always,
        min_pass: 2,
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
        timeout_minutes: 30,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
        on_pass_to: "arbiter".to_string(),
        on_fail_to: None,
        kind: EnsembleKind::Parallel,
        round_robin_index: None,
        created_at: now,

        crew_id: None,
        crew_name: None,
        crew_version_applied: None,
    };
    let members = vec![
        EnsembleMember {
            ensemble_id: "ens1".to_string(),
            node_id: "m1".to_string(),
            position: 0,
            platform: "claude".to_string(),
            model: None,
            prompt_override: Some("review for security".to_string()),
            timeout_minutes: None,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
        },
        EnsembleMember {
            ensemble_id: "ens1".to_string(),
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
    db.insert_ensemble_unit(&ensemble, &members, &member_nodes, &join_node, &edges)
        .unwrap();

    let details = db.get_ensemble_details("ens1").unwrap().unwrap();
    assert_eq!(
        details.members[0].prompt_override.as_deref(),
        Some("review for security")
    );
    assert_eq!(details.members[1].prompt_override, None);
}

/// A member's `timeout_minutes` round-trips through `insert_ensemble_unit`
/// and `get_ensemble_details` — `Some` for a member with its own override,
/// `None` for a member that uses the ensemble's shared `timeout_minutes`
/// (CM23).
#[test]
fn insert_ensemble_unit_round_trips_member_timeout_minutes() {
    let db = test_db();
    insert_spec(&db, "spec-1");
    db.insert_graph_node(&GraphNode {
        id: "kickoff".to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: "kickoff".to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({"command": "true", "success_condition": "exit_code_0"}),
        position: 1,
        created_at: Utc::now(),
    })
    .unwrap();
    db.insert_graph_node(&GraphNode {
        id: "arbiter".to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: "arbiter".to_string(),
        kind: GraphNodeKind::Agent,
        config: serde_json::json!({}),
        position: 10,
        created_at: Utc::now(),
    })
    .unwrap();
    let now = Utc::now();
    let member_nodes = vec![
        GraphNode {
            id: "m1".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            name: "member-1".to_string(),
            kind: GraphNodeKind::Agent,
            config: serde_json::json!({"platform": "claude", "prompt_template": "draft it", "timeout_minutes": 7}),
            position: 2,
            created_at: now,
        },
        GraphNode {
            id: "m2".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            name: "member-2".to_string(),
            kind: GraphNodeKind::Agent,
            config: serde_json::json!({"platform": "claude", "prompt_template": "draft it", "timeout_minutes": 30}),
            position: 3,
            created_at: now,
        },
    ];
    let join_node = GraphNode {
        id: "join1".to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: "quorum".to_string(),
        kind: GraphNodeKind::Join,
        config: serde_json::json!({"ensemble_id": "ens1"}),
        position: 4,
        created_at: now,
    };
    let edges = vec![
        GraphEdge {
            id: "kickoff->m1".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            from_node: "kickoff".to_string(),
            to_node: "m1".to_string(),
            condition: GraphEdgeCondition::Always,
        },
        GraphEdge {
            id: "kickoff->m2".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            from_node: "kickoff".to_string(),
            to_node: "m2".to_string(),
            condition: GraphEdgeCondition::Always,
        },
        GraphEdge {
            id: "m1->join1".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            from_node: "m1".to_string(),
            to_node: "join1".to_string(),
            condition: GraphEdgeCondition::Always,
        },
        GraphEdge {
            id: "m2->join1".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            from_node: "m2".to_string(),
            to_node: "join1".to_string(),
            condition: GraphEdgeCondition::Always,
        },
        GraphEdge {
            id: "join1->arbiter".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            from_node: "join1".to_string(),
            to_node: "arbiter".to_string(),
            condition: GraphEdgeCondition::Pass,
        },
    ];
    let ensemble = Ensemble {
        mutex: Vec::new(),
        commit_rights: false,
        read_only: false,
        id: "ens1".to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: "Proposers".to_string(),
        prompt_template: "draft it".to_string(),
        join_node_id: "join1".to_string(),
        entry_from_node: "kickoff".to_string(),
        entry_condition: GraphEdgeCondition::Always,
        min_pass: 2,
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
        timeout_minutes: 30,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
        on_pass_to: "arbiter".to_string(),
        on_fail_to: None,
        kind: EnsembleKind::Parallel,
        round_robin_index: None,
        created_at: now,

        crew_id: None,
        crew_name: None,
        crew_version_applied: None,
    };
    let members = vec![
        EnsembleMember {
            ensemble_id: "ens1".to_string(),
            node_id: "m1".to_string(),
            position: 0,
            platform: "claude".to_string(),
            model: None,
            prompt_override: None,
            timeout_minutes: Some(7),
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
        },
        EnsembleMember {
            ensemble_id: "ens1".to_string(),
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
    db.insert_ensemble_unit(&ensemble, &members, &member_nodes, &join_node, &edges)
        .unwrap();

    let details = db.get_ensemble_details("ens1").unwrap().unwrap();
    assert_eq!(details.members[0].timeout_minutes, Some(7));
    assert_eq!(details.members[1].timeout_minutes, None);
}

/// `update_ensemble_member` (the renamed `update_ensemble_member_platform`)
/// sets `prompt_override` outright, in both directions: giving a member
/// that had none its own override, and clearing an existing override back
/// to `None` (the "use the shared prompt" state) — both are ordinary
/// `Some`/`None` writes, never a "leave unchanged" skip, since a
/// replacement member list is always given in full.
#[test]
fn update_ensemble_member_sets_and_clears_prompt_override() {
    let db = test_db();
    insert_spec(&db, "spec-1");
    db.insert_graph_node(&GraphNode {
        id: "kickoff".to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: "kickoff".to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({"command": "true", "success_condition": "exit_code_0"}),
        position: 1,
        created_at: Utc::now(),
    })
    .unwrap();
    db.insert_graph_node(&GraphNode {
        id: "arbiter".to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: "arbiter".to_string(),
        kind: GraphNodeKind::Agent,
        config: serde_json::json!({}),
        position: 10,
        created_at: Utc::now(),
    })
    .unwrap();
    let now = Utc::now();
    let member_nodes = vec![GraphNode {
        id: "m1".to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: "member-1".to_string(),
        kind: GraphNodeKind::Agent,
        config: serde_json::json!({"platform": "claude", "prompt_template": "draft it"}),
        position: 2,
        created_at: now,
    }];
    let join_node = GraphNode {
        id: "join1".to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: "quorum".to_string(),
        kind: GraphNodeKind::Join,
        config: serde_json::json!({"ensemble_id": "ens1"}),
        position: 3,
        created_at: now,
    };
    let edges = vec![
        GraphEdge {
            id: "kickoff->m1".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            from_node: "kickoff".to_string(),
            to_node: "m1".to_string(),
            condition: GraphEdgeCondition::Always,
        },
        GraphEdge {
            id: "m1->join1".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            from_node: "m1".to_string(),
            to_node: "join1".to_string(),
            condition: GraphEdgeCondition::Always,
        },
        GraphEdge {
            id: "join1->arbiter".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            from_node: "join1".to_string(),
            to_node: "arbiter".to_string(),
            condition: GraphEdgeCondition::Pass,
        },
    ];
    let ensemble = Ensemble {
        mutex: Vec::new(),
        commit_rights: false,
        read_only: false,
        id: "ens1".to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: "Solo".to_string(),
        prompt_template: "draft it".to_string(),
        join_node_id: "join1".to_string(),
        entry_from_node: "kickoff".to_string(),
        entry_condition: GraphEdgeCondition::Always,
        min_pass: 1,
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
        timeout_minutes: 30,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
        on_pass_to: "arbiter".to_string(),
        on_fail_to: None,
        kind: EnsembleKind::Parallel,
        round_robin_index: None,
        created_at: now,

        crew_id: None,
        crew_name: None,
        crew_version_applied: None,
    };
    let members = vec![EnsembleMember {
        ensemble_id: "ens1".to_string(),
        node_id: "m1".to_string(),
        position: 0,
        platform: "claude".to_string(),
        model: None,
        prompt_override: None,
        timeout_minutes: None,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
    }];
    db.insert_ensemble_unit(&ensemble, &members, &member_nodes, &join_node, &edges)
        .unwrap();

    db.update_ensemble_member("ens1", "m1", "claude", None, Some("new angle"), None)
        .unwrap();
    let after_set = db.get_ensemble_details("ens1").unwrap().unwrap();
    assert_eq!(
        after_set.members[0].prompt_override.as_deref(),
        Some("new angle")
    );

    db.update_ensemble_member("ens1", "m1", "claude", None, None, None)
        .unwrap();
    let after_clear = db.get_ensemble_details("ens1").unwrap().unwrap();
    assert_eq!(after_clear.members[0].prompt_override, None);
}

/// `update_ensemble_member`'s new `timeout_minutes` parameter (CM23) is an
/// ordinary `Some`/`None` write, same convention as `prompt_override`:
/// setting a member's own override, then clearing it back to `None` (the
/// "use the ensemble's timeout_minutes" state).
#[test]
fn update_ensemble_member_sets_and_clears_member_timeout() {
    let db = test_db();
    insert_spec(&db, "spec-1");
    db.insert_graph_node(&GraphNode {
        id: "kickoff".to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: "kickoff".to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({"command": "true", "success_condition": "exit_code_0"}),
        position: 1,
        created_at: Utc::now(),
    })
    .unwrap();
    db.insert_graph_node(&GraphNode {
        id: "arbiter".to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: "arbiter".to_string(),
        kind: GraphNodeKind::Agent,
        config: serde_json::json!({}),
        position: 10,
        created_at: Utc::now(),
    })
    .unwrap();
    let now = Utc::now();
    let member_nodes = vec![GraphNode {
        id: "m1".to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: "member-1".to_string(),
        kind: GraphNodeKind::Agent,
        config: serde_json::json!({"platform": "claude", "prompt_template": "draft it"}),
        position: 2,
        created_at: now,
    }];
    let join_node = GraphNode {
        id: "join1".to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: "quorum".to_string(),
        kind: GraphNodeKind::Join,
        config: serde_json::json!({"ensemble_id": "ens1"}),
        position: 3,
        created_at: now,
    };
    let edges = vec![
        GraphEdge {
            id: "kickoff->m1".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            from_node: "kickoff".to_string(),
            to_node: "m1".to_string(),
            condition: GraphEdgeCondition::Always,
        },
        GraphEdge {
            id: "m1->join1".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            from_node: "m1".to_string(),
            to_node: "join1".to_string(),
            condition: GraphEdgeCondition::Always,
        },
        GraphEdge {
            id: "join1->arbiter".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            from_node: "join1".to_string(),
            to_node: "arbiter".to_string(),
            condition: GraphEdgeCondition::Pass,
        },
    ];
    let ensemble = Ensemble {
        mutex: Vec::new(),
        commit_rights: false,
        read_only: false,
        id: "ens1".to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: "Solo".to_string(),
        prompt_template: "draft it".to_string(),
        join_node_id: "join1".to_string(),
        entry_from_node: "kickoff".to_string(),
        entry_condition: GraphEdgeCondition::Always,
        min_pass: 1,
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
        timeout_minutes: 30,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
        on_pass_to: "arbiter".to_string(),
        on_fail_to: None,
        kind: EnsembleKind::Parallel,
        round_robin_index: None,
        created_at: now,

        crew_id: None,
        crew_name: None,
        crew_version_applied: None,
    };
    let members = vec![EnsembleMember {
        ensemble_id: "ens1".to_string(),
        node_id: "m1".to_string(),
        position: 0,
        platform: "claude".to_string(),
        model: None,
        prompt_override: None,
        timeout_minutes: None,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
    }];
    db.insert_ensemble_unit(&ensemble, &members, &member_nodes, &join_node, &edges)
        .unwrap();

    db.update_ensemble_member("ens1", "m1", "claude", None, None, Some(3))
        .unwrap();
    let after_set = db.get_ensemble_details("ens1").unwrap().unwrap();
    assert_eq!(after_set.members[0].timeout_minutes, Some(3));

    db.update_ensemble_member("ens1", "m1", "claude", None, None, None)
        .unwrap();
    let after_clear = db.get_ensemble_details("ens1").unwrap().unwrap();
    assert_eq!(after_clear.members[0].timeout_minutes, None);
}

#[test]
fn insert_ensemble_unit_with_cascade_kind_persists_kind() {
    let db = test_db();
    let spec_id = "spec-1".to_string();
    insert_spec(&db, &spec_id);
    db.insert_graph_node(&GraphNode {
        id: "kickoff".to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: "kickoff".to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({"command": "true", "success_condition": "exit_code_0"}),
        position: 1,
        created_at: chrono::Utc::now(),
    })
    .unwrap();
    db.insert_graph_node(&GraphNode {
        id: "arbiter".to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: "arbiter".to_string(),
        kind: GraphNodeKind::Agent,
        config: serde_json::json!({}),
        position: 10,
        created_at: chrono::Utc::now(),
    })
    .unwrap();
    let now = chrono::Utc::now();

    let join_node = GraphNode {
        id: "join1".to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: "join".to_string(),
        kind: GraphNodeKind::Join,
        config: serde_json::json!({}),
        position: 100,
        created_at: now,
    };
    let member_node = GraphNode {
        id: "m1".to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: "member".to_string(),
        kind: GraphNodeKind::Agent,
        config: serde_json::json!({"platform": "claude"}),
        position: 50,
        created_at: now,
    };
    let edge = GraphEdge {
        id: "e1".to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        from_node: "kickoff".to_string(),
        to_node: "m1".to_string(),
        condition: GraphEdgeCondition::Always,
    };
    let ensemble = Ensemble {
        mutex: Vec::new(),
        commit_rights: false,
        read_only: false,
        id: "ens1".to_string(),
        spec_id: Some(spec_id),
        graph_id: None,
        name: "Cascade".to_string(),
        prompt_template: "draft it".to_string(),
        join_node_id: "join1".to_string(),
        entry_from_node: "kickoff".to_string(),
        entry_condition: GraphEdgeCondition::Always,
        min_pass: 1,
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
        timeout_minutes: 30,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
        on_pass_to: "arbiter".to_string(),
        on_fail_to: None,
        kind: EnsembleKind::Cascade,
        round_robin_index: None,
        created_at: now,

        crew_id: None,
        crew_name: None,
        crew_version_applied: None,
    };
    let members = vec![EnsembleMember {
        ensemble_id: "ens1".to_string(),
        node_id: "m1".to_string(),
        position: 0,
        platform: "claude".to_string(),
        model: None,
        prompt_override: None,
        timeout_minutes: None,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
    }];

    db.insert_ensemble_unit(&ensemble, &members, &[member_node], &join_node, &[edge])
        .unwrap();

    let loaded = db.get_ensemble("ens1").unwrap().unwrap();
    assert_eq!(loaded.kind, EnsembleKind::Cascade);
    assert_eq!(loaded.round_robin_index, None);
}

#[test]
fn insert_ensemble_unit_with_round_robin_kind_persists_index() {
    let db = test_db();
    let spec_id = "spec-1".to_string();
    insert_spec(&db, &spec_id);
    db.insert_graph_node(&GraphNode {
        id: "kickoff".to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: "kickoff".to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({"command": "true", "success_condition": "exit_code_0"}),
        position: 1,
        created_at: chrono::Utc::now(),
    })
    .unwrap();
    db.insert_graph_node(&GraphNode {
        id: "arbiter".to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: "arbiter".to_string(),
        kind: GraphNodeKind::Agent,
        config: serde_json::json!({}),
        position: 10,
        created_at: chrono::Utc::now(),
    })
    .unwrap();
    let now = chrono::Utc::now();

    let join_node = GraphNode {
        id: "join1".to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: "join".to_string(),
        kind: GraphNodeKind::Join,
        config: serde_json::json!({}),
        position: 100,
        created_at: now,
    };
    let member_node = GraphNode {
        id: "m1".to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: "member".to_string(),
        kind: GraphNodeKind::Agent,
        config: serde_json::json!({"platform": "claude"}),
        position: 50,
        created_at: now,
    };
    let edge = GraphEdge {
        id: "e1".to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        from_node: "kickoff".to_string(),
        to_node: "m1".to_string(),
        condition: GraphEdgeCondition::Always,
    };
    let ensemble = Ensemble {
        mutex: Vec::new(),
        commit_rights: false,
        read_only: false,
        id: "ens1".to_string(),
        spec_id: Some(spec_id),
        graph_id: None,
        name: "RoundRobin".to_string(),
        prompt_template: "draft it".to_string(),
        join_node_id: "join1".to_string(),
        entry_from_node: "kickoff".to_string(),
        entry_condition: GraphEdgeCondition::Always,
        min_pass: 1,
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
        timeout_minutes: 30,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
        on_pass_to: "arbiter".to_string(),
        on_fail_to: None,
        kind: EnsembleKind::RoundRobin,
        round_robin_index: Some(0),
        created_at: now,

        crew_id: None,
        crew_name: None,
        crew_version_applied: None,
    };
    let members = vec![EnsembleMember {
        ensemble_id: "ens1".to_string(),
        node_id: "m1".to_string(),
        position: 0,
        platform: "claude".to_string(),
        model: None,
        prompt_override: None,
        timeout_minutes: None,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
    }];

    db.insert_ensemble_unit(&ensemble, &members, &[member_node], &join_node, &[edge])
        .unwrap();

    let loaded = db.get_ensemble("ens1").unwrap().unwrap();
    assert_eq!(loaded.kind, EnsembleKind::RoundRobin);
    assert_eq!(loaded.round_robin_index, Some(0));
}

#[test]
fn update_ensemble_kind_changes_kind_and_clears_index() {
    let db = test_db();
    let spec_id = "spec-1".to_string();
    insert_spec(&db, &spec_id);
    db.insert_graph_node(&GraphNode {
        id: "kickoff".to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: "kickoff".to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({"command": "true", "success_condition": "exit_code_0"}),
        position: 1,
        created_at: chrono::Utc::now(),
    })
    .unwrap();
    db.insert_graph_node(&GraphNode {
        id: "arbiter".to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: "arbiter".to_string(),
        kind: GraphNodeKind::Agent,
        config: serde_json::json!({}),
        position: 10,
        created_at: chrono::Utc::now(),
    })
    .unwrap();
    let now = chrono::Utc::now();

    let join_node = GraphNode {
        id: "join1".to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: "join".to_string(),
        kind: GraphNodeKind::Join,
        config: serde_json::json!({}),
        position: 100,
        created_at: now,
    };
    let member_node = GraphNode {
        id: "m1".to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: "member".to_string(),
        kind: GraphNodeKind::Agent,
        config: serde_json::json!({"platform": "claude"}),
        position: 50,
        created_at: now,
    };
    let edge = GraphEdge {
        id: "e1".to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        from_node: "kickoff".to_string(),
        to_node: "m1".to_string(),
        condition: GraphEdgeCondition::Always,
    };
    let ensemble = Ensemble {
        mutex: Vec::new(),
        commit_rights: false,
        read_only: false,
        id: "ens1".to_string(),
        spec_id: Some(spec_id),
        graph_id: None,
        name: "RR".to_string(),
        prompt_template: "draft it".to_string(),
        join_node_id: "join1".to_string(),
        entry_from_node: "kickoff".to_string(),
        entry_condition: GraphEdgeCondition::Always,
        min_pass: 1,
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
        timeout_minutes: 30,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
        on_pass_to: "arbiter".to_string(),
        on_fail_to: None,
        kind: EnsembleKind::RoundRobin,
        round_robin_index: Some(2),
        created_at: now,

        crew_id: None,
        crew_name: None,
        crew_version_applied: None,
    };
    let members = vec![EnsembleMember {
        ensemble_id: "ens1".to_string(),
        node_id: "m1".to_string(),
        position: 0,
        platform: "claude".to_string(),
        model: None,
        prompt_override: None,
        timeout_minutes: None,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
    }];

    db.insert_ensemble_unit(&ensemble, &members, &[member_node], &join_node, &[edge])
        .unwrap();

    db.update_ensemble_kind("ens1", Some(EnsembleKind::Cascade), Some(None))
        .unwrap();

    let loaded = db.get_ensemble("ens1").unwrap().unwrap();
    assert_eq!(loaded.kind, EnsembleKind::Cascade);
    assert_eq!(loaded.round_robin_index, None);
}

#[test]
fn round_robin_index_advances_and_wraps() {
    let db = test_db();
    let spec_id = "spec-1".to_string();
    insert_spec(&db, &spec_id);
    db.insert_graph_node(&GraphNode {
        id: "kickoff".to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: "kickoff".to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({"command": "true", "success_condition": "exit_code_0"}),
        position: 1,
        created_at: chrono::Utc::now(),
    })
    .unwrap();
    db.insert_graph_node(&GraphNode {
        id: "arbiter".to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: "arbiter".to_string(),
        kind: GraphNodeKind::Agent,
        config: serde_json::json!({}),
        position: 10,
        created_at: chrono::Utc::now(),
    })
    .unwrap();
    let now = chrono::Utc::now();

    let join_node = GraphNode {
        id: "join1".to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: "join".to_string(),
        kind: GraphNodeKind::Join,
        config: serde_json::json!({}),
        position: 100,
        created_at: now,
    };
    let member_node = GraphNode {
        id: "m1".to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: "member".to_string(),
        kind: GraphNodeKind::Agent,
        config: serde_json::json!({"platform": "claude"}),
        position: 50,
        created_at: now,
    };
    let edge = GraphEdge {
        id: "e1".to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        from_node: "kickoff".to_string(),
        to_node: "m1".to_string(),
        condition: GraphEdgeCondition::Always,
    };
    let ensemble = Ensemble {
        mutex: Vec::new(),
        commit_rights: false,
        read_only: false,
        id: "ens1".to_string(),
        spec_id: Some(spec_id),
        graph_id: None,
        name: "RR".to_string(),
        prompt_template: "draft it".to_string(),
        join_node_id: "join1".to_string(),
        entry_from_node: "kickoff".to_string(),
        entry_condition: GraphEdgeCondition::Always,
        min_pass: 1,
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
        timeout_minutes: 30,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
        on_pass_to: "arbiter".to_string(),
        on_fail_to: None,
        kind: EnsembleKind::RoundRobin,
        round_robin_index: Some(0),
        created_at: now,

        crew_id: None,
        crew_name: None,
        crew_version_applied: None,
    };
    let members = vec![EnsembleMember {
        ensemble_id: "ens1".to_string(),
        node_id: "m1".to_string(),
        position: 0,
        platform: "claude".to_string(),
        model: None,
        prompt_override: None,
        timeout_minutes: None,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
    }];

    db.insert_ensemble_unit(&ensemble, &members, &[member_node], &join_node, &[edge])
        .unwrap();

    db.update_ensemble_kind("ens1", Some(EnsembleKind::RoundRobin), Some(Some(1)))
        .unwrap();
    let loaded = db.get_ensemble("ens1").unwrap().unwrap();
    assert_eq!(loaded.round_robin_index, Some(1));

    db.update_ensemble_kind("ens1", Some(EnsembleKind::RoundRobin), Some(Some(2)))
        .unwrap();
    let loaded = db.get_ensemble("ens1").unwrap().unwrap();
    assert_eq!(loaded.round_robin_index, Some(2));

    db.update_ensemble_kind("ens1", Some(EnsembleKind::RoundRobin), Some(Some(0)))
        .unwrap();
    let loaded = db.get_ensemble("ens1").unwrap().unwrap();
    assert_eq!(loaded.round_robin_index, Some(0));
}

/// One side of the chained-pair fixture: the ensemble row for `id` with
/// `member_ids` members, entered from `entry` and exiting to `pass`.
fn chained_ensemble_row(
    id: &str,
    join_id: &str,
    entry: &str,
    entry_condition: GraphEdgeCondition,
    pass: &str,
    fail: Option<&str>,
    now: chrono::DateTime<chrono::Utc>,
) -> Ensemble {
    Ensemble {
        mutex: Vec::new(),
        commit_rights: false,
        read_only: false,
        id: id.to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: id.to_string(),
        prompt_template: "draft it".to_string(),
        join_node_id: join_id.to_string(),
        entry_from_node: entry.to_string(),
        entry_condition,
        min_pass: 2,
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
        timeout_minutes: 30,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
        on_pass_to: pass.to_string(),
        on_fail_to: fail.map(str::to_string),
        kind: EnsembleKind::Parallel,
        round_robin_index: None,
        created_at: now,
        crew_id: None,
        crew_name: None,
        crew_version_applied: None,
    }
}

/// Member rows plus member nodes for one side of the chained-pair fixture.
fn chained_members(
    ensemble_id: &str,
    node_ids: &[&str],
    start_position: i64,
    now: chrono::DateTime<chrono::Utc>,
) -> (Vec<EnsembleMember>, Vec<GraphNode>) {
    node_ids
        .iter()
        .enumerate()
        .map(|(i, id)| {
            (
                EnsembleMember {
                    ensemble_id: ensemble_id.to_string(),
                    node_id: id.to_string(),
                    position: i as i64,
                    platform: "claude".to_string(),
                    model: None,
                    prompt_override: None,
                    timeout_minutes: None,
                    infra_retry_limit: None,
                    infra_crash_max_seconds: None,
                    infra_backoff_seconds: None,
                },
                GraphNode {
                    id: id.to_string(),
                    spec_id: Some("spec-1".to_string()),
                    graph_id: None,
                    name: id.to_string(),
                    kind: GraphNodeKind::Agent,
                    config: serde_json::json!({"platform": "claude"}),
                    position: start_position + i as i64,
                    created_at: now,
                },
            )
        })
        .unzip()
}

/// Insert one plain (non-ensemble) node for the chained-pair fixture.
fn insert_plain_node(db: &Database, id: &str, kind: GraphNodeKind, position: i64) {
    db.insert_graph_node(&GraphNode {
        id: id.to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: id.to_string(),
        kind,
        config: serde_json::json!({}),
        position,
        created_at: Utc::now(),
    })
    .unwrap();
}

/// Chained-pair fixture: upstream `ens_a` entered from `kickoff`, with
/// both exits chained into downstream `ens_b` (the quorum fans out to
/// every B member while the row names B's quorum); `ens_b`'s primary
/// entry is A's join, plus a `kickoff` fan-out when `extra_entry` holds.
fn insert_chained_pair(db: &Database, extra_entry: bool) {
    insert_spec(db, "spec-1");
    for (id, kind, position) in [
        ("kickoff", GraphNodeKind::Check, 1),
        ("tail", GraphNodeKind::Agent, 30),
    ] {
        insert_plain_node(db, id, kind, position);
    }
    let now = Utc::now();
    let (members_a, member_nodes_a) = chained_members("ens_a", &["am1", "am2"], 2, now);
    let (members_b, member_nodes_b) = chained_members("ens_b", &["bm1", "bm2"], 12, now);
    let join_a = GraphNode {
        id: "join_a".to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: "A (quorum)".to_string(),
        kind: GraphNodeKind::Join,
        config: serde_json::json!({"ensemble_id": "ens_a"}),
        position: 6,
        created_at: now,
    };
    let join_b = GraphNode {
        id: "join_b".to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: "B (quorum)".to_string(),
        kind: GraphNodeKind::Join,
        config: serde_json::json!({"ensemble_id": "ens_b"}),
        position: 22,
        created_at: now,
    };
    let edge = |id: &str, from: &str, to: &str, condition: GraphEdgeCondition| GraphEdge {
        id: id.to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        from_node: from.to_string(),
        to_node: to.to_string(),
        condition,
    };
    let edges_a = vec![
        edge("kickoff->am1", "kickoff", "am1", GraphEdgeCondition::Always),
        edge("kickoff->am2", "kickoff", "am2", GraphEdgeCondition::Always),
        edge("am1->join_a", "am1", "join_a", GraphEdgeCondition::Always),
        edge("am2->join_a", "am2", "join_a", GraphEdgeCondition::Always),
        edge("join_a->tail", "join_a", "tail", GraphEdgeCondition::Pass),
    ];
    let ensemble_a = chained_ensemble_row(
        "ens_a",
        "join_a",
        "kickoff",
        GraphEdgeCondition::Always,
        "tail",
        None,
        now,
    );
    db.insert_ensemble_unit(&ensemble_a, &members_a, &member_nodes_a, &join_a, &edges_a)
        .unwrap();
    let mut edges_b = vec![
        edge("bm1->join_b", "bm1", "join_b", GraphEdgeCondition::Always),
        edge("bm2->join_b", "bm2", "join_b", GraphEdgeCondition::Always),
        edge("join_b->tail", "join_b", "tail", GraphEdgeCondition::Pass),
    ];
    if extra_entry {
        edges_b.push(edge(
            "kickoff->bm1",
            "kickoff",
            "bm1",
            GraphEdgeCondition::Always,
        ));
        edges_b.push(edge(
            "kickoff->bm2",
            "kickoff",
            "bm2",
            GraphEdgeCondition::Always,
        ));
    }
    let ensemble_b = chained_ensemble_row(
        "ens_b",
        "join_b",
        "join_a",
        GraphEdgeCondition::Pass,
        "tail",
        None,
        now,
    );
    db.insert_ensemble_unit(&ensemble_b, &members_b, &member_nodes_b, &join_b, &edges_b)
        .unwrap();
    // Chain both of A's exits into B, the way `graph_ensemble update`
    // does: the quorum fans out to every B member, the row names B's
    // quorum. The fan-out edges double as B's entry edges from A's join.
    for condition in [GraphEdgeCondition::Pass, GraphEdgeCondition::Fail] {
        db.retarget_ensemble_exit(
            "ens_a",
            &condition,
            &["bm1".to_string(), "bm2".to_string()],
            Some("join_b"),
        )
        .unwrap();
    }
}

/// Deleting upstream A of a chained A → B pair keeps B's row, members
/// and quorum when B has another entry: B is repointed at `kickoff`.
#[test]
fn delete_ensemble_unit_keeps_chained_downstream_with_extra_entry() {
    let db = test_db();
    insert_chained_pair(&db, true);
    let deleted = db.delete_ensemble_unit("ens_a").unwrap();
    assert_eq!(deleted.member_node_ids.len(), 2);
    assert_eq!(deleted.deleted_edge_count, 8);
    let kept = db
        .get_ensemble_details("ens_b")
        .unwrap()
        .expect("chained ensemble B must survive deleting A");
    assert_eq!(kept.members.len(), 2);
    assert_eq!(kept.ensemble.entry_from_node, "kickoff");
    assert_eq!(kept.ensemble.entry_condition, GraphEdgeCondition::Always);
    for member in &kept.members {
        assert!(db.get_graph_node(&member.node_id).unwrap().is_some());
    }
    assert!(db
        .get_graph_node(&kept.ensemble.join_node_id)
        .unwrap()
        .is_some());
    assert!(db.get_ensemble_details("ens_a").unwrap().is_none());
}

/// Deleting upstream A of a chained A → B pair keeps B when A was its
/// only entry: B falls back to its own join, and later entry wiring
/// plus a final delete of B all succeed.
#[test]
fn delete_ensemble_unit_keeps_chained_downstream_without_extra_entry() {
    let db = test_db();
    insert_chained_pair(&db, false);
    let deleted = db.delete_ensemble_unit("ens_a").unwrap();
    assert_eq!(deleted.member_node_ids.len(), 2);
    assert_eq!(deleted.deleted_edge_count, 8);
    let kept = db
        .get_ensemble_details("ens_b")
        .unwrap()
        .expect("chained ensemble B must survive deleting A");
    assert_eq!(kept.members.len(), 2);
    assert_eq!(kept.ensemble.entry_from_node, kept.ensemble.join_node_id);
    db.add_ensemble_entry_source("ens_b", "kickoff", &GraphEdgeCondition::Always)
        .unwrap();
    let promoted = db.get_ensemble("ens_b").unwrap().unwrap();
    assert_eq!(promoted.entry_from_node, "kickoff");
    db.rewire_ensemble_entry("ens_b", "tail", &GraphEdgeCondition::Fail)
        .unwrap();
    let rewired = db.get_ensemble("ens_b").unwrap().unwrap();
    assert_eq!(rewired.entry_from_node, "tail");
    db.delete_ensemble_unit("ens_b").unwrap();
    assert!(db.get_ensemble_details("ens_b").unwrap().is_none());
}
