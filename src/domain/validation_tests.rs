use super::*;

// ── validate_id ───────────────────────────────────────────────

#[test]
fn test_validate_id_valid() {
    assert!(validate_id("my-background_agent").is_ok());
    assert!(validate_id("task_123").is_ok());
    assert!(validate_id("a").is_ok());
    assert!(validate_id("ABC-def_456").is_ok());
}

#[test]
fn test_validate_id_empty() {
    assert!(validate_id("").is_err());
}

#[test]
fn test_validate_id_too_long() {
    let long_id = "a".repeat(MAX_ID_LENGTH + 1);
    assert!(validate_id(&long_id).is_err());
    let exact_id = "a".repeat(MAX_ID_LENGTH);
    assert!(validate_id(&exact_id).is_ok());
}

#[test]
fn test_validate_id_invalid_chars() {
    assert!(validate_id("has space").is_err());
    assert!(validate_id("has.dot").is_err());
    assert!(validate_id("has/slash").is_err());
    assert!(validate_id("has@at").is_err());
    assert!(validate_id("has\nnewline").is_err());
}

// ── validate_prompt ───────────────────────────────────────────

#[test]
fn test_validate_prompt_valid() {
    assert!(validate_prompt("Run the tests").is_ok());
    assert!(validate_prompt("a").is_ok());
}

#[test]
fn test_validate_prompt_empty() {
    assert!(validate_prompt("").is_err());
    assert!(validate_prompt("   ").is_err());
    assert!(validate_prompt("\t\n").is_err());
}

#[test]
fn test_validate_prompt_too_long() {
    let long = "x".repeat(MAX_PROMPT_LENGTH + 1);
    assert!(validate_prompt(&long).is_err());
    let exact = "x".repeat(MAX_PROMPT_LENGTH);
    assert!(validate_prompt(&exact).is_ok());
}

// ── validate_watch_path ───────────────────────────────────────

#[test]
fn test_validate_watch_path_valid() {
    assert!(validate_watch_path("/tmp/project").is_ok());
    assert!(validate_watch_path("/home/user/src").is_ok());
}

#[test]
fn test_validate_watch_path_empty() {
    assert!(validate_watch_path("").is_err());
    assert!(validate_watch_path("   ").is_err());
}

#[test]
fn test_validate_watch_path_relative() {
    assert!(validate_watch_path("relative/path").is_err());
    assert!(validate_watch_path("./here").is_err());
}

#[test]
fn test_validate_watch_path_too_long() {
    let long = format!("/{}", "a".repeat(MAX_PATH_LENGTH));
    assert!(validate_watch_path(&long).is_err());
}

#[test]
fn test_validate_watch_path_root() {
    assert!(validate_watch_path("/").is_ok());
}

#[test]
fn test_validate_watch_path_with_special_chars() {
    assert!(validate_watch_path("/tmp/my-file_123.txt").is_ok());
}

#[test]
fn test_validate_watch_path_with_spaces_is_ok() {
    // Absolute filesystem paths may legitimately contain spaces (e.g. a
    // workdir under "/Users/Jane Doe/project") — only emptiness, length, and
    // absoluteness are validated.
    assert!(validate_watch_path("/path with spaces").is_ok());
}

#[test]
fn test_validate_id_exact_length() {
    let exact = "a".repeat(MAX_ID_LENGTH);
    assert!(validate_id(&exact).is_ok());
}

#[test]
fn test_validate_prompt_exact_length() {
    let exact = "x".repeat(MAX_PROMPT_LENGTH);
    assert!(validate_prompt(&exact).is_ok());
}

// ── validate_ensembles_in_graph ─────────────────────────────────

mod ensemble_graph {
    use super::*;
    use crate::domain::graphs::{Ensemble, EnsembleMember};
    use chrono::Utc;

    fn node(id: &str) -> GraphNode {
        GraphNode {
            id: id.to_string(),
            spec_id: Some("spec".to_string()),
            graph_id: None,
            name: id.to_string(),
            kind: crate::domain::graphs::GraphNodeKind::Agent,
            config: serde_json::json!({}),
            position: 0,
            created_at: Utc::now(),
        }
    }

    fn edge(from: &str, to: &str, condition: GraphEdgeCondition) -> GraphEdge {
        GraphEdge {
            id: format!("{from}->{to}"),
            spec_id: Some("spec".to_string()),
            graph_id: None,
            from_node: from.to_string(),
            to_node: to.to_string(),
            condition,
        }
    }

    /// A well-formed ensemble: kickoff -> {m1, m2} -> join -> arbiter (pass).
    fn valid_fixture() -> (Vec<EnsembleDetails>, Vec<GraphNode>, Vec<GraphEdge>) {
        let ensemble = Ensemble {
            mutex: Vec::new(),
            commit_rights: false,
            read_only: false,
            id: "ens1".to_string(),
            spec_id: Some("spec".to_string()),
            graph_id: None,
            name: "Proposers".to_string(),
            prompt_template: "{{spec_content}}".to_string(),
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
            kind: crate::domain::graphs::EnsembleKind::Parallel,
            round_robin_index: None,
            created_at: Utc::now(),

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
                timeout_minutes: None,
                infra_retry_limit: None,
                infra_crash_max_seconds: None,
                infra_backoff_seconds: None,
            },
            EnsembleMember {
                ensemble_id: "ens1".to_string(),
                node_id: "m2".to_string(),
                position: 1,
                platform: "codex".to_string(),
                model: None,
                prompt_override: None,
                timeout_minutes: None,
                infra_retry_limit: None,
                infra_crash_max_seconds: None,
                infra_backoff_seconds: None,
            },
        ];
        let details = vec![EnsembleDetails { ensemble, members }];
        let nodes = vec![
            node("kickoff"),
            node("m1"),
            node("m2"),
            node("join1"),
            node("arbiter"),
        ];
        let edges = vec![
            edge("kickoff", "m1", GraphEdgeCondition::Always),
            edge("kickoff", "m2", GraphEdgeCondition::Always),
            edge("m1", "join1", GraphEdgeCondition::Always),
            edge("m2", "join1", GraphEdgeCondition::Always),
            edge("join1", "arbiter", GraphEdgeCondition::Pass),
        ];
        (details, nodes, edges)
    }

    #[test]
    fn well_formed_ensemble_passes() {
        let (details, nodes, edges) = valid_fixture();
        assert!(validate_ensembles_in_graph(&details, &nodes, &edges).is_ok());
    }

    #[test]
    fn missing_member_to_join_edge_is_rejected() {
        let (details, nodes, mut edges) = valid_fixture();
        edges.retain(|e| !(e.from_node == "m2" && e.to_node == "join1"));
        let err = validate_ensembles_in_graph(&details, &nodes, &edges).unwrap_err();
        assert!(err.contains("not wired to the quorum"));
    }

    #[test]
    fn missing_entry_edge_is_rejected() {
        let (details, nodes, mut edges) = valid_fixture();
        edges.retain(|e| !(e.from_node == "kickoff" && e.to_node == "m1"));
        let err = validate_ensembles_in_graph(&details, &nodes, &edges).unwrap_err();
        assert!(err.contains("no entry edge"));
    }

    #[test]
    fn missing_on_pass_to_node_is_rejected() {
        let (details, mut nodes, edges) = valid_fixture();
        nodes.retain(|n| n.id != "arbiter");
        let err = validate_ensembles_in_graph(&details, &nodes, &edges).unwrap_err();
        assert!(err.contains("on_pass_to target"));
    }

    #[test]
    fn min_pass_above_member_count_is_rejected() {
        let (mut details, nodes, edges) = valid_fixture();
        details[0].ensemble.min_pass = 5;
        let err = validate_ensembles_in_graph(&details, &nodes, &edges).unwrap_err();
        assert!(err.contains("invalid min_pass"));
    }

    fn single_member_fixture(
        kind: crate::domain::graphs::EnsembleKind,
    ) -> (Vec<EnsembleDetails>, Vec<GraphNode>, Vec<GraphEdge>) {
        let ensemble = Ensemble {
            mutex: Vec::new(),
            commit_rights: false,
            read_only: false,
            id: "ens1".to_string(),
            spec_id: Some("spec".to_string()),
            graph_id: None,
            name: "Solo".to_string(),
            prompt_template: "{{spec_content}}".to_string(),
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
            on_pass_to: "sink".to_string(),
            on_fail_to: None,
            kind,
            round_robin_index: None,
            created_at: Utc::now(),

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
        let details = vec![EnsembleDetails { ensemble, members }];
        let nodes = vec![node("kickoff"), node("m1"), node("join1"), node("sink")];
        let edges = vec![
            edge("kickoff", "m1", GraphEdgeCondition::Always),
            edge("m1", "join1", GraphEdgeCondition::Always),
            edge("join1", "sink", GraphEdgeCondition::Pass),
        ];
        (details, nodes, edges)
    }

    #[test]
    fn cascade_ensemble_with_one_member_passes_graph_validation() {
        let (details, nodes, edges) =
            single_member_fixture(crate::domain::graphs::EnsembleKind::Cascade);
        assert!(validate_ensembles_in_graph(&details, &nodes, &edges).is_ok());
    }

    #[test]
    fn round_robin_ensemble_with_one_member_passes_graph_validation() {
        let (details, nodes, edges) =
            single_member_fixture(crate::domain::graphs::EnsembleKind::RoundRobin);
        assert!(validate_ensembles_in_graph(&details, &nodes, &edges).is_ok());
    }

    #[test]
    fn parallel_ensemble_with_one_member_still_rejected() {
        let (details, nodes, edges) =
            single_member_fixture(crate::domain::graphs::EnsembleKind::Parallel);
        let err = validate_ensembles_in_graph(&details, &nodes, &edges).unwrap_err();
        assert!(err.contains("fewer than 2 members"));
    }

    /// CM14: a quorum fanned out to another ensemble's members validates when
    /// the row holds the target's quorum id — chaining needs no intermediate
    /// node.
    #[test]
    fn chained_exit_into_another_ensemble_passes() {
        let (mut details, mut nodes, mut edges) = valid_fixture();
        // Second ensemble: gate -> {r1} -> join2 -> arbiter. Single member is
        // fine for a cascade unit.
        let target = Ensemble {
            mutex: Vec::new(),
            commit_rights: false,
            read_only: false,
            id: "ens2".to_string(),
            spec_id: Some("spec".to_string()),
            graph_id: None,
            name: "Reviewers".to_string(),
            prompt_template: "{{spec_content}}".to_string(),
            join_node_id: "join2".to_string(),
            entry_from_node: "gate".to_string(),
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
            kind: crate::domain::graphs::EnsembleKind::Cascade,
            round_robin_index: None,
            created_at: Utc::now(),

            crew_id: None,
            crew_name: None,
            crew_version_applied: None,
        };
        let target_members = vec![EnsembleMember {
            ensemble_id: "ens2".to_string(),
            node_id: "r1".to_string(),
            position: 0,
            platform: "claude".to_string(),
            model: None,
            prompt_override: None,
            timeout_minutes: None,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
        }];
        // ens1's quorum now routes into ens2 instead of the arbiter.
        details[0].ensemble.on_pass_to = "join2".to_string();
        details.push(EnsembleDetails {
            ensemble: target,
            members: target_members,
        });
        nodes.extend([node("gate"), node("r1"), node("join2")]);
        edges.retain(|e| !(e.from_node == "join1" && e.to_node == "arbiter"));
        edges.extend([
            edge("join1", "r1", GraphEdgeCondition::Pass),
            edge("gate", "r1", GraphEdgeCondition::Always),
            edge("r1", "join2", GraphEdgeCondition::Always),
            edge("join2", "arbiter", GraphEdgeCondition::Pass),
        ]);
        assert!(validate_ensembles_in_graph(&details, &nodes, &edges).is_ok());
    }

    /// CM14: a chained exit missing one member's edge is rejected.
    #[test]
    fn chained_exit_missing_a_member_edge_is_rejected() {
        let (mut details, mut nodes, mut edges) = valid_fixture();
        let target = Ensemble {
            mutex: Vec::new(),
            commit_rights: false,
            read_only: false,
            id: "ens2".to_string(),
            spec_id: Some("spec".to_string()),
            graph_id: None,
            name: "Reviewers".to_string(),
            prompt_template: "{{spec_content}}".to_string(),
            join_node_id: "join2".to_string(),
            entry_from_node: "gate".to_string(),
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
            kind: crate::domain::graphs::EnsembleKind::Parallel,
            round_robin_index: None,
            created_at: Utc::now(),

            crew_id: None,
            crew_name: None,
            crew_version_applied: None,
        };
        let target_members = vec![
            EnsembleMember {
                ensemble_id: "ens2".to_string(),
                node_id: "r1".to_string(),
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
                ensemble_id: "ens2".to_string(),
                node_id: "r2".to_string(),
                position: 1,
                platform: "codex".to_string(),
                model: None,
                prompt_override: None,
                timeout_minutes: None,
                infra_retry_limit: None,
                infra_crash_max_seconds: None,
                infra_backoff_seconds: None,
            },
        ];
        details[0].ensemble.on_pass_to = "join2".to_string();
        details.push(EnsembleDetails {
            ensemble: target,
            members: target_members,
        });
        nodes.extend([node("gate"), node("r1"), node("r2"), node("join2")]);
        edges.retain(|e| !(e.from_node == "join1" && e.to_node == "arbiter"));
        // Only r1 gets the fan-out edge — r2 is missing.
        edges.extend([
            edge("join1", "r1", GraphEdgeCondition::Pass),
            edge("gate", "r1", GraphEdgeCondition::Always),
            edge("gate", "r2", GraphEdgeCondition::Always),
            edge("r1", "join2", GraphEdgeCondition::Always),
            edge("r2", "join2", GraphEdgeCondition::Always),
            edge("join2", "arbiter", GraphEdgeCondition::Pass),
        ]);
        let err = validate_ensembles_in_graph(&details, &nodes, &edges).unwrap_err();
        assert!(err.contains("no pass edge"), "{err}");
    }

    /// CM14: an entry source reaching only some members is rejected — entering
    /// from it would be ambiguous at runtime.
    #[test]
    fn incomplete_entry_source_is_rejected() {
        let (details, nodes, mut edges) = valid_fixture();
        edges.push(edge("gate", "m1", GraphEdgeCondition::Always));
        let mut nodes = nodes;
        nodes.push(node("gate"));
        let err = validate_ensembles_in_graph(&details, &nodes, &edges).unwrap_err();
        assert!(err.contains("incomplete entry wiring"), "{err}");
    }

    #[test]
    fn incomplete_entry_source_reports_source_and_exact_reach_count() {
        let (details, nodes, mut edges) = valid_fixture();
        edges.push(edge("gate", "m1", GraphEdgeCondition::Always));
        let mut nodes = nodes;
        nodes.push(node("gate"));
        let err = validate_ensembles_in_graph(&details, &nodes, &edges).unwrap_err();
        assert!(err.contains("from 'gate': reaches 1 of 2 members"), "{err}");
    }

    #[test]
    fn entry_conditions_are_validated_as_distinct_sources() {
        let (details, nodes, mut edges) = valid_fixture();
        edges.extend([
            edge("gate", "m1", GraphEdgeCondition::Always),
            edge("gate", "m2", GraphEdgeCondition::Pass),
        ]);
        let mut nodes = nodes;
        nodes.push(node("gate"));
        let err = validate_ensembles_in_graph(&details, &nodes, &edges).unwrap_err();
        assert!(err.contains("from 'gate': reaches 1 of 2 members"), "{err}");
    }

    /// CM14: every entry source reaching every member validates.
    #[test]
    fn complete_multi_source_entry_passes() {
        let (details, nodes, mut edges) = valid_fixture();
        edges.extend([
            edge("gate", "m1", GraphEdgeCondition::Always),
            edge("gate", "m2", GraphEdgeCondition::Always),
        ]);
        let mut nodes = nodes;
        nodes.push(node("gate"));
        assert!(validate_ensembles_in_graph(&details, &nodes, &edges).is_ok());
    }
}

// ── validate_graph (CB8) ───────────────────────────────────────

mod graph_validation {
    use super::*;
    use crate::domain::graphs::GraphNodeKind;

    fn agent_node(id: &str) -> GraphNodeView<'_> {
        static EMPTY: &[String] = &[];
        GraphNodeView {
            id,
            kind: GraphNodeKind::Agent,
            route_labels: EMPTY,
        }
    }

    fn check_node(id: &str) -> GraphNodeView<'_> {
        static EMPTY: &[String] = &[];
        GraphNodeView {
            id,
            kind: GraphNodeKind::Check,
            route_labels: EMPTY,
        }
    }

    fn router_node<'a>(id: &'a str, labels: &'a [String]) -> GraphNodeView<'a> {
        GraphNodeView {
            id,
            kind: GraphNodeKind::Router,
            route_labels: labels,
        }
    }

    fn join_node(id: &str) -> GraphNodeView<'_> {
        static EMPTY: &[String] = &[];
        GraphNodeView {
            id,
            kind: GraphNodeKind::Join,
            route_labels: EMPTY,
        }
    }

    fn edge<'a>(
        from: &'a str,
        to: &'a str,
        condition: &'a GraphEdgeCondition,
    ) -> GraphEdgeView<'a> {
        GraphEdgeView {
            from,
            to,
            condition,
        }
    }

    #[test]
    fn rejects_graph_with_no_entry_point() {
        // Two nodes, cycle: A -> B -> A, every node has incoming.
        let always = GraphEdgeCondition::Always;
        let nodes = vec![agent_node("A"), agent_node("B")];
        let edges = vec![edge("A", "B", &always), edge("B", "A", &always)];
        let err = validate_graph_with_ensembles(&nodes, &edges, &[]).unwrap_err();
        assert!(
            err.to_lowercase().contains("no entry") || err.to_lowercase().contains("entry point"),
            "err: {err}"
        );
    }

    #[test]
    fn rejects_graph_with_multiple_entry_points() {
        // Three nodes: A (no incoming), B (no incoming), C (incoming from A)
        let always = GraphEdgeCondition::Always;
        let nodes = vec![agent_node("A"), agent_node("B"), agent_node("C")];
        let edges = vec![edge("A", "C", &always)];
        let err = validate_graph_with_ensembles(&nodes, &edges, &[]).unwrap_err();
        assert!(
            err.contains("multiple entry") || err.to_lowercase().contains("entry point"),
            "err: {err}"
        );
        assert!(err.contains('A'), "err should name A: {err}");
        assert!(err.contains('B'), "err should name B: {err}");
    }

    #[test]
    fn rejects_unreachable_node() {
        let always = GraphEdgeCondition::Always;
        // To get single-entry unreachable: A (entry) -> B, C self-graph so C has incoming but not reachable from A.
        let nodes2 = vec![agent_node("A"), agent_node("B"), agent_node("C")];
        let edges2 = vec![edge("A", "B", &always), edge("C", "C", &always)];
        let err2 = validate_graph_with_ensembles(&nodes2, &edges2, &[]).unwrap_err();
        assert!(err2.contains('C'), "err should name C: {err2}");
        assert!(
            err2.to_lowercase().contains("unreachable"),
            "err should mention unreachable: {err2}"
        );
    }

    #[test]
    fn accepts_agent_node_missing_fail_edge_as_terminal() {
        // A (agent) -> B (agent), only pass edge from A (fail is terminal)
        let pass = GraphEdgeCondition::Pass;
        let nodes = vec![agent_node("resilience"), agent_node("B")];
        let edges = vec![edge("resilience", "B", &pass)];
        let report = validate_graph_with_ensembles(&nodes, &edges, &[]).expect("should validate");
        assert!(
            report
                .terminals
                .iter()
                .any(|t| t.node_id == "resilience" && t.state == "fail"),
            "terminals should include resilience/fail: {:?}",
            report.terminals
        );
    }

    #[test]
    fn accepts_agent_node_missing_pass_edge_as_terminal() {
        let fail = GraphEdgeCondition::Fail;
        let nodes = vec![agent_node("resilience"), agent_node("B")];
        let edges = vec![edge("resilience", "B", &fail)];
        let report = validate_graph_with_ensembles(&nodes, &edges, &[]).expect("should validate");
        assert!(
            report
                .terminals
                .iter()
                .any(|t| t.node_id == "resilience" && t.state == "pass"),
            "terminals should include resilience/pass: {:?}",
            report.terminals
        );
    }

    /// Spec guideline: "A graph whose only 'violation' is a node with no `fail` edge
    /// validates, and the terminal appears in the reported list."
    #[test]
    fn terminal_reported_for_missing_fail_edge() {
        let pass = GraphEdgeCondition::Pass;
        let nodes = vec![agent_node("A"), agent_node("B")];
        let edges = vec![edge("A", "B", &pass)];
        let report = validate_graph_with_ensembles(&nodes, &edges, &[]).unwrap();
        assert!(report
            .terminals
            .iter()
            .any(|t| t.node_id == "A" && t.state == "fail"));
    }

    #[test]
    fn fail_dead_end_reported_for_non_terminal_node_missing_fail_edge() {
        // A (entry) --pass--> B, A --fail--> B ; B --pass--> C ; C terminal.
        // B continues on pass but has no fail edge -> one fail dead end (B).
        // C has no outgoing edges at all -> deliberate terminal, NOT reported.
        let pass = GraphEdgeCondition::Pass;
        let fail = GraphEdgeCondition::Fail;
        let nodes = vec![agent_node("A"), agent_node("B"), agent_node("C")];
        let edges = vec![
            edge("A", "B", &pass),
            edge("A", "B", &fail),
            edge("B", "C", &pass),
        ];
        let report = validate_graph_with_ensembles(&nodes, &edges, &[]).expect("should validate");
        assert_eq!(
            report.fail_dead_ends.len(),
            1,
            "exactly one fail dead end: {:?}",
            report.fail_dead_ends
        );
        assert_eq!(report.fail_dead_ends[0].node_id, "B");
        assert!(!report.fail_dead_ends[0].has_error_path);
    }

    #[test]
    fn declared_terminal_missing_fail_edge_is_not_a_fail_dead_end() {
        // A (entry) --pass--> B ; B has no outgoing edges: a deliberate
        // terminal on BOTH pass and fail. B must never be a fail dead end.
        let pass = GraphEdgeCondition::Pass;
        let nodes = vec![agent_node("A"), agent_node("B")];
        let edges = vec![edge("A", "B", &pass)];
        let report = validate_graph_with_ensembles(&nodes, &edges, &[]).expect("should validate");
        assert!(
            report.fail_dead_ends.iter().all(|d| d.node_id != "B"),
            "B is a declared terminal, not a fail dead end: {:?}",
            report.fail_dead_ends
        );
    }

    #[test]
    fn no_fail_dead_ends_when_every_node_has_a_failure_path() {
        // A --always--> B ; A routes every status, B is a pure terminal.
        let always = GraphEdgeCondition::Always;
        let nodes = vec![agent_node("A"), agent_node("B")];
        let edges = vec![edge("A", "B", &always)];
        let report = validate_graph_with_ensembles(&nodes, &edges, &[]).expect("should validate");
        assert!(
            report.fail_dead_ends.is_empty(),
            "no fail dead ends expected: {:?}",
            report.fail_dead_ends
        );
    }

    #[test]
    fn fail_dead_end_notes_error_edge_when_present() {
        // B has pass + error but no fail/always: error covers infra failures
        // but a real fail verdict still dead-ends. has_error_path must be true.
        let pass = GraphEdgeCondition::Pass;
        let err = GraphEdgeCondition::Error;
        let fail = GraphEdgeCondition::Fail;
        let nodes = vec![agent_node("A"), agent_node("B"), agent_node("C")];
        let edges = vec![
            edge("A", "B", &pass),
            edge("A", "B", &fail),
            edge("B", "C", &pass),
            edge("B", "C", &err),
        ];
        let report = validate_graph_with_ensembles(&nodes, &edges, &[]).expect("should validate");
        let b = report
            .fail_dead_ends
            .iter()
            .find(|d| d.node_id == "B")
            .expect("B is a fail dead end");
        assert!(b.has_error_path, "B has an error edge");
    }

    /// Spec guideline: "The real shape of `cascade-v2-sonnet-fixes` — a resilience
    /// node ending on `fail`, and a last node ending on `pass` — validates as a fixture."
    #[test]
    fn accepts_cascade_shape_with_two_terminals() {
        // Entry -> Resilience -[pass]-> Next -[pass]-> Last (leaf)
        // Resilience has no fail edge (terminal), Last has no outgoing (both terminals)
        let pass = GraphEdgeCondition::Pass;
        let nodes = vec![
            agent_node("Entry"),
            agent_node("Resilience"),
            agent_node("Next"),
            agent_node("Last"),
        ];
        let edges = vec![
            edge("Entry", "Resilience", &pass),
            edge("Resilience", "Next", &pass),
            edge("Next", "Last", &pass),
        ];
        let report = validate_graph_with_ensembles(&nodes, &edges, &[]).expect("should validate");
        // Resilience ends on fail
        assert!(report
            .terminals
            .iter()
            .any(|t| t.node_id == "Resilience" && t.state == "fail"));
        // Last ends on both pass and fail (leaf node)
        assert!(report
            .terminals
            .iter()
            .any(|t| t.node_id == "Last" && t.state == "pass"));
        assert!(report
            .terminals
            .iter()
            .any(|t| t.node_id == "Last" && t.state == "fail"));
    }

    /// Spec guideline: "A graph with two terminals reports both in a single call."
    #[test]
    fn reports_multiple_terminals_in_single_call() {
        // A -[pass]-> B, A -[fail]-> C, B and C are leaves (both terminals)
        let pass = GraphEdgeCondition::Pass;
        let fail = GraphEdgeCondition::Fail;
        let nodes = vec![agent_node("A"), agent_node("B"), agent_node("C")];
        let edges = vec![edge("A", "B", &pass), edge("A", "C", &fail)];
        let report = validate_graph_with_ensembles(&nodes, &edges, &[]).unwrap();
        // B and C are leaves so they each have both pass and fail terminals
        assert!(report
            .terminals
            .iter()
            .any(|t| t.node_id == "B" && t.state == "pass"));
        assert!(report
            .terminals
            .iter()
            .any(|t| t.node_id == "B" && t.state == "fail"));
        assert!(report
            .terminals
            .iter()
            .any(|t| t.node_id == "C" && t.state == "pass"));
        assert!(report
            .terminals
            .iter()
            .any(|t| t.node_id == "C" && t.state == "fail"));
    }

    #[test]
    fn accepts_agent_node_with_always_edge() {
        // A -[always]-> B (always covers both pass and fail)
        let always = GraphEdgeCondition::Always;
        let nodes = vec![agent_node("A"), agent_node("B")];
        let edges = vec![edge("A", "B", &always)];
        assert!(validate_graph_with_ensembles(&nodes, &edges, &[]).is_ok());
    }

    #[test]
    fn rejects_router_missing_route_edge() {
        let always = GraphEdgeCondition::Always;
        let approve = GraphEdgeCondition::Route("approve".to_string());
        let labels = vec!["approve".to_string(), "reject".to_string()];
        let nodes = vec![
            router_node("router", &labels),
            agent_node("next"),
            agent_node("other"),
        ];
        let edges = vec![
            edge("router", "next", &approve),
            edge("next", "other", &always),
        ];
        let err = validate_graph_with_ensembles(&nodes, &edges, &[]).unwrap_err();
        assert!(err.contains("router"), "err: {err}");
        assert!(
            err.contains("reject"),
            "err should name missing route: {err}"
        );
    }

    #[test]
    fn rejects_router_edge_for_undeclared_route() {
        let route = GraphEdgeCondition::Route("unexpected".to_string());
        let labels = vec!["approve".to_string()];
        let nodes = vec![router_node("router", &labels), agent_node("next")];
        let edges = vec![edge("router", "next", &route)];
        let err = validate_graph_with_ensembles(&nodes, &edges, &[]).unwrap_err();
        assert!(err.contains("undeclared route"), "err: {err}");
        assert!(err.contains("unexpected"), "err: {err}");
    }

    #[test]
    fn rejects_edge_to_nonexistent_node() {
        let always = GraphEdgeCondition::Always;
        let nodes = vec![agent_node("A")];
        let edges = vec![edge("A", "ghost", &always)];
        let err = validate_graph_with_ensembles(&nodes, &edges, &[]).unwrap_err();
        assert!(err.contains("ghost"), "err: {err}");
    }

    #[test]
    fn accepts_valid_simple_graph() {
        // A (agent) -[always]-> B (check) -[always]-> C (agent leaf, exempt)
        let always = GraphEdgeCondition::Always;
        let nodes = vec![agent_node("A"), check_node("B"), agent_node("C")];
        let edges = vec![edge("A", "B", &always), edge("B", "C", &always)];
        assert!(validate_graph_with_ensembles(&nodes, &edges, &[]).is_ok());
    }

    #[test]
    fn empty_graph_is_valid() {
        let nodes: Vec<GraphNodeView> = vec![];
        let edges: Vec<GraphEdgeView> = vec![];
        assert!(validate_graph_with_ensembles(&nodes, &edges, &[]).is_ok());
    }

    #[test]
    fn join_nodes_are_skipped_for_outgoing_check() {
        // Join node with only a pass edge should not trigger missing-fail
        let always = GraphEdgeCondition::Always;
        let pass = GraphEdgeCondition::Pass;
        let nodes = vec![agent_node("A"), join_node("join"), agent_node("B")];
        let edges = vec![edge("A", "join", &always), edge("join", "B", &pass)];
        assert!(validate_graph_with_ensembles(&nodes, &edges, &[]).is_ok());
    }

    #[test]
    fn join_nodes_skipped_even_with_no_outgoing() {
        let always = GraphEdgeCondition::Always;
        let nodes = vec![agent_node("A"), join_node("join")];
        let edges = vec![edge("A", "join", &always)];
        assert!(validate_graph_with_ensembles(&nodes, &edges, &[]).is_ok());
    }

    /// CM2: `Error` edge counts toward fail coverage — a node with `Pass` +
    /// `Error` edges is valid (Error covers fail).
    #[test]
    fn accepts_agent_node_with_pass_and_error_edges() {
        let pass = GraphEdgeCondition::Pass;
        let err = GraphEdgeCondition::Error;
        let nodes = vec![agent_node("A"), agent_node("B"), agent_node("C")];
        let edges = vec![edge("A", "B", &pass), edge("A", "C", &err)];
        assert!(validate_graph_with_ensembles(&nodes, &edges, &[]).is_ok());
    }

    /// CM2: `Error` alone (without `Pass`) — pass is a terminal, not an error.
    #[test]
    fn accepts_agent_node_with_only_error_edge_pass_is_terminal() {
        let err = GraphEdgeCondition::Error;
        let nodes = vec![agent_node("A"), agent_node("B")];
        let edges = vec![edge("A", "B", &err)];
        let report = validate_graph_with_ensembles(&nodes, &edges, &[]).expect("should validate");
        // A has error (covers fail) but no pass — pass is terminal
        assert!(report
            .terminals
            .iter()
            .any(|t| t.node_id == "A" && t.state == "pass"));
    }

    #[test]
    fn ensemble_min_pass_valid_boundary_values() {
        // 1 is valid for any count
        assert!(validate_ensemble_min_pass("E", 1, 3).is_ok());
        // member_count itself is valid
        assert!(validate_ensemble_min_pass("E", 3, 3).is_ok());
    }

    #[test]
    fn ensemble_min_pass_zero_is_rejected() {
        let err = validate_ensemble_min_pass("MyEns", 0, 3).unwrap_err();
        assert!(err.contains("MyEns"));
        assert!(err.contains('0'));
        assert!(err.contains('3'));
    }

    #[test]
    fn ensemble_min_pass_above_count_is_rejected() {
        let err = validate_ensemble_min_pass("MyEns", 4, 3).unwrap_err();
        assert!(err.contains("MyEns"));
        assert!(err.contains('4'));
        assert!(err.contains('3'));
    }

    #[test]
    fn find_stale_2x_names_matches_known_removed_tool() {
        let hits = find_stale_2x_names("end with exactly one loop_complete_node call");
        assert_eq!(
            hits,
            vec![StaleNameHit {
                old: "loop_complete_node".to_string(),
                new: "graph_complete_node".to_string(),
            }]
        );
    }

    #[test]
    fn find_stale_2x_names_matches_canopy_loop_cli() {
        let hits = find_stale_2x_names("run `canopy loop info` to check status");
        assert_eq!(
            hits,
            vec![StaleNameHit {
                old: "canopy loop".to_string(),
                new: "canopy graph".to_string(),
            }]
        );
    }

    #[test]
    fn find_stale_2x_names_ignores_unrelated_loop_words() {
        // `loop_id` is not a removed tool name — must not be reported.
        assert!(find_stale_2x_names("pass loop_id to the scheduler").is_empty());
        assert!(find_stale_2x_names("nothing stale here").is_empty());
    }

    #[test]
    fn find_stale_2x_names_does_not_false_positive_on_prefix_match() {
        // "loop_run" must not match inside a longer identifier.
        assert!(find_stale_2x_names("loop_running_total is fine").is_empty());
    }

    #[test]
    fn find_stale_2x_names_reports_every_distinct_hit() {
        let hits = find_stale_2x_names(
            "call loop_schedule_autorun then loop_complete_node, never canopy loop",
        );
        assert_eq!(hits.len(), 3);
        assert!(hits.contains(&StaleNameHit {
            old: "loop_schedule_autorun".to_string(),
            new: "graph_control schedule_autorun".to_string(),
        }));
        assert!(hits.contains(&StaleNameHit {
            old: "loop_complete_node".to_string(),
            new: "graph_complete_node".to_string(),
        }));
        assert!(hits.contains(&StaleNameHit {
            old: "canopy loop".to_string(),
            new: "canopy graph".to_string(),
        }));
    }

    #[test]
    fn stale_2x_replacements_name_tool_and_action() {
        // FR7: every replacement names the resource tool AND the action —
        // a bare tool name is not a callable instruction under dispatch.
        // The two reporting tools kept their single-tool shape (no action).
        for (old, new) in super::stale_names::STALE_2X_REPLACEMENTS {
            if *old == "loop_complete_node" || *old == "loop_report_blocker" {
                assert!(
                    !new.contains(' '),
                    "{old} kept its tool, so its replacement stays bare: {new}"
                );
            } else {
                assert!(
                    new.contains(' '),
                    "{old} must map to '<tool> <action>', not a bare tool: {new}"
                );
            }
        }
    }
}

// ── structured parallel blocks (Router(subset|all) ↔ Join) ──────────

mod structured_parallel {
    use super::*;
    use crate::domain::validation::EnsembleQuorumView;

    fn full_node(id: &str, kind: GraphNodeKind, config: serde_json::Value) -> GraphNode {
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

    fn full_edge(id: &str, from: &str, to: &str, condition: GraphEdgeCondition) -> GraphEdge {
        GraphEdge {
            id: id.to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            from_node: from.to_string(),
            to_node: to.to_string(),
            condition,
        }
    }

    #[test]
    fn structured_join_missing_fail_edge_is_a_terminal() {
        let pass = GraphEdgeCondition::Pass;
        let nodes = vec![
            crate::domain::validation::GraphNodeView {
                id: "a",
                kind: GraphNodeKind::Agent,
                route_labels: &[],
            },
            crate::domain::validation::GraphNodeView {
                id: "j",
                kind: GraphNodeKind::Join,
                route_labels: &[],
            },
            crate::domain::validation::GraphNodeView {
                id: "b",
                kind: GraphNodeKind::Agent,
                route_labels: &[],
            },
        ];
        let edges = vec![
            crate::domain::validation::GraphEdgeView {
                from: "a",
                to: "j",
                condition: &pass,
            },
            crate::domain::validation::GraphEdgeView {
                from: "j",
                to: "b",
                condition: &pass,
            },
        ];
        let report = validate_graph_with_ensembles(&nodes, &edges, &[]).expect("should validate");
        assert!(
            report
                .terminals
                .iter()
                .any(|t| t.node_id == "j" && t.state == "fail"),
            "structured join without a fail edge terminates on fail: {:?}",
            report.terminals
        );
    }

    #[test]
    fn ensemble_owned_join_skips_pass_fail_coverage() {
        let pass = GraphEdgeCondition::Pass;
        let nodes = vec![
            crate::domain::validation::GraphNodeView {
                id: "a",
                kind: GraphNodeKind::Agent,
                route_labels: &[],
            },
            crate::domain::validation::GraphNodeView {
                id: "q",
                kind: GraphNodeKind::Join,
                route_labels: &[],
            },
            crate::domain::validation::GraphNodeView {
                id: "b",
                kind: GraphNodeKind::Agent,
                route_labels: &[],
            },
        ];
        let edges = vec![
            crate::domain::validation::GraphEdgeView {
                from: "a",
                to: "q",
                condition: &pass,
            },
            crate::domain::validation::GraphEdgeView {
                from: "q",
                to: "b",
                condition: &pass,
            },
        ];
        let quorums = vec![EnsembleQuorumView {
            ensemble_id: "ens-1",
            ensemble_name: "panel",
            join_node_id: "q",
            on_fail_to: None,
        }];
        let report =
            validate_graph_with_ensembles(&nodes, &edges, &quorums).expect("should validate");
        assert!(
            report.terminals.iter().all(|t| t.node_id != "q"),
            "owned quorum is not a pass/fail terminal: {:?}",
            report.terminals
        );
        assert_eq!(report.quorum_fail_dead_ends.len(), 1);
    }

    #[test]
    fn ensembles_check_refuses_orphan_structured_join() {
        let nodes = vec![
            full_node(
                "a",
                GraphNodeKind::Check,
                serde_json::json!({"command": "true"}),
            ),
            full_node("j", GraphNodeKind::Join, serde_json::json!({})),
        ];
        let always = GraphEdgeCondition::Always;
        let edges = vec![full_edge("e1", "a", "j", always)];
        let err = validate_ensembles_in_graph(&[], &nodes, &edges).unwrap_err();
        assert!(err.contains("not paired"), "{err}");
    }

    #[test]
    fn ensembles_check_accepts_paired_block() {
        let nodes = vec![
            full_node(
                "r",
                GraphNodeKind::Router,
                serde_json::json!({
                    "decider": "deterministic",
                    "fanout": "subset",
                    "source": "previous_output",
                    "routes": [{"label": "a"}, {"label": "b"}],
                }),
            ),
            full_node(
                "a1",
                GraphNodeKind::Check,
                serde_json::json!({"command": "true"}),
            ),
            full_node(
                "b1",
                GraphNodeKind::Check,
                serde_json::json!({"command": "true"}),
            ),
            full_node("j", GraphNodeKind::Join, serde_json::json!({})),
            full_node(
                "done",
                GraphNodeKind::Check,
                serde_json::json!({"command": "true"}),
            ),
        ];
        let always = GraphEdgeCondition::Always;
        let edges = vec![
            full_edge("e1", "r", "a1", GraphEdgeCondition::Route("a".to_string())),
            full_edge("e2", "r", "b1", GraphEdgeCondition::Route("b".to_string())),
            full_edge("e3", "a1", "j", always.clone()),
            full_edge("e4", "b1", "j", always.clone()),
            full_edge("e5", "j", "done", always),
        ];
        validate_ensembles_in_graph(&[], &nodes, &edges).expect("paired block validates");
    }
}
