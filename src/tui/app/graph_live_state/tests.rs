use super::*;
use crate::db::Database;
use crate::domain::graphs::{
    Graph, GraphEdge, GraphEdgeCondition, GraphNode, GraphNodeKind, GraphNodeRun, GraphRunStatus,
    GraphSpec, GraphSpecStatus, GraphStatus,
};
use crate::domain::queues::Queue;
use chrono::Utc;
use serde_json::{json, Value};

fn test_db() -> Database {
    let path = crate::test_support::temp_db_path();
    Database::new(&path).expect("create test db")
}

fn make_graph(id: &str, status: GraphStatus) -> Graph {
    Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode: crate::domain::graphs::ApprovalMode::Gate,
        infra_node_id: None,
        id: id.to_string(),
        name: format!("Graph {id}"),
        description: None,
        workdir: "/tmp/test".to_string(),
        status,
        trigger: None,
        created_at: Utc::now(),
        started_at: None,
        completed_at: None,
        autorun_at: None,
        auto_continue_at: None,
        auto_continue_action: None,
        active_run_queue_id: None,
        hooks: std::collections::BTreeMap::new(),
        require_spec_type: false,
        spec_review_mode: Default::default(),
        enabled: true,
        enable_at: None,
        expires_at: None,
    }
}

fn make_spec(id: &str, graph_id: &str, status: GraphSpecStatus, position: i64) -> GraphSpec {
    GraphSpec {
        intent: None,
        id: id.to_string(),
        graph_id: Some(graph_id.to_string()),
        name: format!("Spec {id}"),
        description: None,
        position,
        parallelizable: false,
        status,
        started_at: None,
        completed_at: None,
        spec_start_head: None,
        spec_start_dirty: None,
        spec_end_dirty: None,
        spec_end_dirty_paths: None,
        spec_committed_head: None,
        workdir: None,
        completed_via: None,
        completed_via_reason: None,
        completed_via_at: None,
        spec_code: None,
        spec_scope: None,
        spec_type: None,
        review_state: crate::domain::graphs::SpecReviewState::Approved,
        review_findings: None,
        created_by_session: None,
    }
}

fn make_node(id: &str, spec_id: &str, kind: GraphNodeKind, position: i64) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        spec_id: Some(spec_id.to_string()),
        graph_id: None,
        name: format!("Node {id}"),
        kind,
        config: json!({}),
        position,
        created_at: Utc::now(),
    }
}

fn make_edge(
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

fn make_run(
    graph_id: &str,
    spec_id: &str,
    node_id: &str,
    status: GraphRunStatus,
    iteration: i64,
    output: Option<Value>,
) -> GraphNodeRun {
    GraphNodeRun {
        id: uuid::Uuid::new_v4().to_string(),
        graph_id: graph_id.to_string(),
        spec_id: spec_id.to_string(),
        node_id: node_id.to_string(),
        status,
        input: None,
        output,
        started_at: Utc::now(),
        completed_at: None,
        iteration,
        pid: None,
        boot_id: None,
        session_id: None,
        executed_platform: None,
        executed_model: None,
    }
}

fn details_from_graph(db: &Database, lp: &Graph) -> crate::domain::graphs::GraphDetails {
    let specs_with_details: Vec<crate::domain::graphs::GraphSpecDetails> = db
        .list_graph_specs(&lp.id)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|s| db.get_graph_spec_details(&s.id).ok().flatten())
        .collect();
    let graph_nodes = db.list_graph_nodes_for_graph(&lp.id).unwrap_or_default();
    let graph_edges = db.list_graph_edges_for_graph(&lp.id).unwrap_or_default();
    let completion_hook_runs = db
        .list_graph_completion_hook_runs(&lp.id)
        .unwrap_or_default();
    crate::domain::graphs::GraphDetails {
        lp: lp.clone(),
        graph_nodes,
        graph_edges,
        specs: specs_with_details,
        completion_hook_runs,
    }
}

// ── Tests ───────────────────────────────────────────────────

#[test]
fn empty_graph_yields_well_formed_snapshot() {
    let db = test_db();
    let lp = make_graph("lp1", GraphStatus::Draft);
    db.insert_graph(&lp).unwrap();

    let details = details_from_graph(&db, &lp);
    let state = assemble_graph_live_state(&db, &details).unwrap();

    assert_eq!(state.graph_id, "lp1");
    assert_eq!(state.graph_status, GraphStatus::Draft);
    assert!(state.spec_queue.is_empty());
    assert_eq!(state.done_count, 0);
    assert_eq!(state.total_count, 0);
    assert!(state.current_spec_id.is_none());
    assert!(state.current_node_id.is_none());
}

/// SPECCODE: the header's completed-spec labels carry the code before
/// the name; a codeless spec yields its bare name with no placeholder.
#[test]
fn completed_spec_labels_prefix_code_before_name() {
    let db = test_db();
    let lp = make_graph("lp1", GraphStatus::Running);
    db.insert_graph(&lp).unwrap();

    let mut coded = make_spec("s1", "lp1", GraphSpecStatus::Completed, 1);
    coded.name = "Alpha".to_string();
    coded.spec_code = Some("FIX-7".to_string());
    db.insert_graph_spec(&coded).unwrap();
    let mut codeless = make_spec("s2", "lp1", GraphSpecStatus::Completed, 2);
    codeless.name = "Beta".to_string();
    db.insert_graph_spec(&codeless).unwrap();

    let labels = completed_spec_labels(&db, &lp);
    assert_eq!(
        labels,
        vec!["[FIX-7] Alpha".to_string(), "Beta".to_string()]
    );
}

#[test]
fn running_graph_with_bound_specs_queue_order_and_progress() {
    let db = test_db();
    let lp = make_graph("lp1", GraphStatus::Running);
    db.insert_graph(&lp).unwrap();

    db.insert_graph_spec(&make_spec("s1", "lp1", GraphSpecStatus::Completed, 1))
        .unwrap();
    db.insert_graph_spec(&make_spec("s2", "lp1", GraphSpecStatus::Running, 2))
        .unwrap();
    db.insert_graph_spec(&make_spec("s3", "lp1", GraphSpecStatus::Pending, 3))
        .unwrap();

    let details = details_from_graph(&db, &lp);
    let state = assemble_graph_live_state(&db, &details).unwrap();

    assert_eq!(state.spec_queue.len(), 3);
    assert_eq!(state.spec_queue[0].spec_id, "s1");
    assert_eq!(state.spec_queue[0].status, GraphSpecStatus::Completed);
    assert_eq!(state.spec_queue[1].spec_id, "s2");
    assert_eq!(state.spec_queue[1].status, GraphSpecStatus::Running);
    assert_eq!(state.spec_queue[2].spec_id, "s3");
    assert_eq!(state.spec_queue[2].status, GraphSpecStatus::Pending);

    assert_eq!(state.done_count, 1);
    assert_eq!(state.total_count, 3);
    assert_eq!(state.current_spec_id.as_deref(), Some("s2"));
}

#[test]
fn queue_run_queue_uses_queue_member_order() {
    let db = test_db();
    let lp = make_graph("lp1", GraphStatus::Running);

    // Create a queue and add specs to it.
    let queue = Queue {
        id: "queue1".to_string(),
        name: "Test Queue".to_string(),
        created_at: Utc::now(),
    };
    db.insert_queue(&queue).unwrap();

    // Specs are NOT bound to the graph (graph_id = None) — they're queue members.
    let ps1 = GraphSpec {
        intent: None,
        id: "ps1".to_string(),
        graph_id: None,
        name: "Queue Spec 1".to_string(),
        description: None,
        position: 1,
        parallelizable: false,
        status: GraphSpecStatus::Completed,
        started_at: None,
        completed_at: None,
        spec_start_head: None,
        spec_start_dirty: None,
        spec_end_dirty: None,
        spec_end_dirty_paths: None,
        spec_committed_head: None,
        workdir: None,
        completed_via: None,
        completed_via_reason: None,
        completed_via_at: None,
        spec_code: None,
        spec_scope: None,
        spec_type: None,
        review_state: crate::domain::graphs::SpecReviewState::Approved,
        review_findings: None,
        created_by_session: None,
    };
    let ps2 = GraphSpec {
        intent: None,
        id: "ps2".to_string(),
        graph_id: None,
        name: "Queue Spec 2".to_string(),
        description: None,
        position: 2,
        parallelizable: false,
        status: GraphSpecStatus::Running,
        started_at: None,
        completed_at: None,
        spec_start_head: None,
        spec_start_dirty: None,
        spec_end_dirty: None,
        spec_end_dirty_paths: None,
        spec_committed_head: None,
        workdir: None,
        completed_via: None,
        completed_via_reason: None,
        completed_via_at: None,
        spec_code: None,
        spec_scope: None,
        spec_type: None,
        review_state: crate::domain::graphs::SpecReviewState::Approved,
        review_findings: None,
        created_by_session: None,
    };
    db.insert_graph_spec(&ps1).unwrap();
    db.insert_graph_spec(&ps2).unwrap();

    db.append_queue_member("queue1", "ps1", None).unwrap();
    db.append_queue_member("queue1", "ps2", None).unwrap();

    // Set the graph's active queue.
    let mut lp_with_queue = lp.clone();
    lp_with_queue.active_run_queue_id = Some("queue1".to_string());
    db.update_graph_details(
        &lp.id,
        Some(&lp.name),
        None,
        lp_with_queue.active_run_queue_id.as_deref(),
    )
    .unwrap();

    let details = details_from_graph(&db, &lp_with_queue);
    let state = assemble_graph_live_state(&db, &details).unwrap();

    assert_eq!(state.spec_queue.len(), 2);
    assert_eq!(state.spec_queue[0].spec_id, "ps1");
    assert_eq!(state.spec_queue[1].spec_id, "ps2");
    assert_eq!(state.done_count, 1);
    assert_eq!(state.total_count, 2);
}

#[test]
fn effective_graph_spec_wins_over_graph() {
    let db = test_db();
    let lp = make_graph("lp1", GraphStatus::Running);
    db.insert_graph(&lp).unwrap();

    // Graph-level graph.
    db.insert_graph_node(&GraphNode {
        id: "ln1".to_string(),
        spec_id: None,
        graph_id: Some("lp1".to_string()),
        name: "Graph Node".to_string(),
        kind: GraphNodeKind::Agent,
        config: json!({}),
        position: 1,
        created_at: Utc::now(),
    })
    .unwrap();

    // Spec with its own graph.
    db.insert_graph_spec(&make_spec("s1", "lp1", GraphSpecStatus::Running, 1))
        .unwrap();
    db.insert_graph_node(&make_node("sn1", "s1", GraphNodeKind::Agent, 1))
        .unwrap();
    db.insert_graph_node(&make_node("sn2", "s1", GraphNodeKind::Check, 2))
        .unwrap();
    db.insert_graph_edge(&make_edge(
        "se1",
        "s1",
        "sn1",
        "sn2",
        GraphEdgeCondition::Pass,
    ))
    .unwrap();

    let details = details_from_graph(&db, &lp);
    let state = assemble_graph_live_state(&db, &details).unwrap();

    // Spec graph should win.
    assert_eq!(state.effective_nodes.len(), 2);
    assert_eq!(state.effective_nodes[0].id, "sn1");
    assert_eq!(state.effective_nodes[1].id, "sn2");
    assert_eq!(state.effective_edges.len(), 1);
}

#[test]
fn effective_graph_falls_back_to_graph_when_spec_has_no_nodes() {
    let db = test_db();
    let lp = make_graph("lp1", GraphStatus::Running);
    db.insert_graph(&lp).unwrap();

    // Graph-level graph.
    db.insert_graph_node(&GraphNode {
        id: "ln1".to_string(),
        spec_id: None,
        graph_id: Some("lp1".to_string()),
        name: "Graph Node".to_string(),
        kind: GraphNodeKind::Agent,
        config: json!({}),
        position: 1,
        created_at: Utc::now(),
    })
    .unwrap();

    // Spec with NO nodes.
    db.insert_graph_spec(&make_spec("s1", "lp1", GraphSpecStatus::Running, 1))
        .unwrap();

    let details = details_from_graph(&db, &lp);
    let state = assemble_graph_live_state(&db, &details).unwrap();

    // Should fall back to top-level graph.
    assert_eq!(state.effective_nodes.len(), 1);
    assert_eq!(state.effective_nodes[0].id, "ln1");
}

#[test]
fn current_node_from_active_run() {
    let db = test_db();
    let lp = make_graph("lp1", GraphStatus::Running);
    db.insert_graph(&lp).unwrap();

    db.insert_graph_spec(&make_spec("s1", "lp1", GraphSpecStatus::Running, 1))
        .unwrap();
    db.insert_graph_node(&make_node("n1", "s1", GraphNodeKind::Agent, 1))
        .unwrap();

    let run = make_run("lp1", "s1", "n1", GraphRunStatus::Running, 1, None);
    db.insert_graph_run(&run).unwrap();

    let details = details_from_graph(&db, &lp);
    let state = assemble_graph_live_state(&db, &details).unwrap();

    assert_eq!(state.current_node_id.as_deref(), Some("n1"));
    assert_eq!(state.current_node_status, Some(GraphRunStatus::Running));
    assert_eq!(state.current_node_iteration, Some(1));
}

#[test]
fn current_node_from_latest_completed_run() {
    let db = test_db();
    let lp = make_graph("lp1", GraphStatus::Running);
    db.insert_graph(&lp).unwrap();

    db.insert_graph_spec(&make_spec("s1", "lp1", GraphSpecStatus::Running, 1))
        .unwrap();
    db.insert_graph_node(&make_node("n1", "s1", GraphNodeKind::Agent, 1))
        .unwrap();
    db.insert_graph_node(&make_node("n2", "s1", GraphNodeKind::Check, 2))
        .unwrap();

    // n1 completed, no active run for s1.
    let run = make_run(
        "lp1",
        "s1",
        "n2",
        GraphRunStatus::Pass,
        1,
        Some(json!({"summary": "done"})),
    );
    db.insert_graph_run(&run).unwrap();

    let details = details_from_graph(&db, &lp);
    let state = assemble_graph_live_state(&db, &details).unwrap();

    assert_eq!(state.current_node_id.as_deref(), Some("n2"));
    assert_eq!(state.current_node_status, Some(GraphRunStatus::Pass));
}

#[test]
fn requested_node_info_for_non_current_node() {
    let db = test_db();
    let lp = make_graph("lp1", GraphStatus::Running);
    db.insert_graph(&lp).unwrap();

    db.insert_graph_spec(&make_spec("s1", "lp1", GraphSpecStatus::Running, 1))
        .unwrap();
    db.insert_graph_node(&make_node("n1", "s1", GraphNodeKind::Agent, 1))
        .unwrap();
    db.insert_graph_node(&make_node("n2", "s1", GraphNodeKind::Check, 2))
        .unwrap();

    // n1 already completed; n2 is the active run (the "current" node).
    db.insert_graph_run(&make_run(
        "lp1",
        "s1",
        "n1",
        GraphRunStatus::Pass,
        1,
        Some(json!({"summary": "n1 finished"})),
    ))
    .unwrap();
    db.insert_graph_run(&make_run(
        "lp1",
        "s1",
        "n2",
        GraphRunStatus::Running,
        1,
        None,
    ))
    .unwrap();

    let details = details_from_graph(&db, &lp);
    let state = assemble_graph_live_state(&db, &details).unwrap();
    assert_eq!(state.current_node_id.as_deref(), Some("n2"));

    // Requesting n1 explicitly (not the current node) still works.
    let n1_info = resolve_node_run_info(&db, "s1", "n1");
    assert_eq!(n1_info.status, Some(GraphRunStatus::Pass));

    let n2_info = resolve_node_run_info(&db, "s1", "n2");
    assert_eq!(n2_info.status, Some(GraphRunStatus::Running));
}

#[test]
fn no_graph_selected_yields_none() {
    // assemble_graph_live_state always returns Some when given valid details.
    // The "no graph selected" case is handled by the caller not calling this.
    // But we test that a graph with no specs and no runs works.
    let db = test_db();
    let lp = make_graph("lp1", GraphStatus::Draft);
    db.insert_graph(&lp).unwrap();
    let details = details_from_graph(&db, &lp);
    let state = assemble_graph_live_state(&db, &details);
    assert!(state.is_some());
    let state = state.unwrap();
    assert!(state.spec_queue.is_empty());
    assert!(state.current_node_id.is_none());
}

#[test]
fn degraded_case_no_runs_no_specs() {
    let db = test_db();
    let lp = make_graph("lp1", GraphStatus::Running);
    db.insert_graph(&lp).unwrap();
    let details = details_from_graph(&db, &lp);
    let state = assemble_graph_live_state(&db, &details).unwrap();

    assert_eq!(state.done_count, 0);
    assert_eq!(state.total_count, 0);
    assert!(state.current_spec_id.is_none());
    assert!(state.current_node_id.is_none());
    assert!(state.effective_nodes.is_empty());
    assert!(state.effective_edges.is_empty());
}

#[test]
fn progress_all_completed() {
    let db = test_db();
    let lp = make_graph("lp1", GraphStatus::Completed);
    db.insert_graph(&lp).unwrap();

    db.insert_graph_spec(&make_spec("s1", "lp1", GraphSpecStatus::Completed, 1))
        .unwrap();
    db.insert_graph_spec(&make_spec("s2", "lp1", GraphSpecStatus::Completed, 2))
        .unwrap();
    db.insert_graph_spec(&make_spec("s3", "lp1", GraphSpecStatus::Skipped, 3))
        .unwrap();

    let details = details_from_graph(&db, &lp);
    let state = assemble_graph_live_state(&db, &details).unwrap();

    assert_eq!(state.done_count, 2); // Skipped doesn't count as done
    assert_eq!(state.total_count, 3);
    assert!(state.current_spec_id.is_none()); // No Running or Pending
}

#[test]
fn trigger_type_labels() {
    let db = test_db();
    let mut lp = make_graph("lp1", GraphStatus::Draft);
    lp.trigger = Some(crate::domain::models::Trigger::Cron {
        schedule_expr: "30 9 * * *".to_string(),
    });
    db.insert_graph(&lp).unwrap();
    let details = details_from_graph(&db, &lp);
    let state = assemble_graph_live_state(&db, &details).unwrap();

    assert_eq!(state.trigger_type, "cron");
    assert_eq!(state.schedule_expr.as_deref(), Some("30 9 * * *"));
    assert!(state.watch_path.is_none());
}

#[test]
fn autorun_at_propagated() {
    let db = test_db();
    let mut lp = make_graph("lp1", GraphStatus::Failed);
    let now = Utc::now();
    lp.autorun_at = Some(now);
    db.insert_graph(&lp).unwrap();
    let details = details_from_graph(&db, &lp);
    let state = assemble_graph_live_state(&db, &details).unwrap();

    assert!(state.autorun_at.is_some());
}

fn insert_ensemble_fixture(db: &Database, spec_id: &str) {
    use crate::domain::graphs::{Ensemble, EnsembleMember, GraphEdgeCondition, GraphNodeKind};

    let member_nodes: Vec<GraphNode> = (1..=3)
        .map(|i| GraphNode {
            id: format!("m{i}"),
            spec_id: Some(spec_id.to_string()),
            graph_id: None,
            name: format!("Proposers [{i}]"),
            kind: GraphNodeKind::Agent,
            config: json!({}),
            position: i,
            created_at: Utc::now(),
        })
        .collect();
    let join_node = GraphNode {
        id: "join1".to_string(),
        spec_id: Some(spec_id.to_string()),
        graph_id: None,
        name: "Proposers (quorum)".to_string(),
        kind: GraphNodeKind::Join,
        config: json!({}),
        position: 4,
        created_at: Utc::now(),
    };
    let mut edges = Vec::new();
    for node in &member_nodes {
        edges.push(GraphEdge {
            id: format!("entry-{}", node.id),
            spec_id: Some(spec_id.to_string()),
            graph_id: None,
            from_node: "n1".to_string(),
            to_node: node.id.clone(),
            condition: GraphEdgeCondition::Always,
        });
        edges.push(GraphEdge {
            id: format!("join-{}", node.id),
            spec_id: Some(spec_id.to_string()),
            graph_id: None,
            from_node: node.id.clone(),
            to_node: "join1".to_string(),
            condition: GraphEdgeCondition::Always,
        });
    }
    let ensemble = Ensemble {
        mutex: Vec::new(),
        commit_rights: false,
        read_only: false,
        id: "ens1".to_string(),
        spec_id: Some(spec_id.to_string()),
        graph_id: None,
        name: "Proposers".to_string(),
        prompt_template: "{{spec_content}}".to_string(),
        join_node_id: "join1".to_string(),
        entry_from_node: "n1".to_string(),
        entry_condition: GraphEdgeCondition::Always,
        min_pass: 3,
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
        timeout_minutes: 30,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
        on_pass_to: "n2".to_string(),
        on_fail_to: None,
        kind: crate::domain::graphs::EnsembleKind::Parallel,
        round_robin_index: None,
        created_at: Utc::now(),

        crew_id: None,
        crew_name: None,
        crew_version_applied: None,
    };
    let members: Vec<EnsembleMember> = member_nodes
        .iter()
        .enumerate()
        .map(|(i, node)| EnsembleMember {
            ensemble_id: "ens1".to_string(),
            node_id: node.id.clone(),
            position: i as i64,
            platform: "openrouter".to_string(),
            model: Some(format!("model-{i}")),
            prompt_override: None,
            timeout_minutes: None,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
        })
        .collect();
    db.insert_ensemble_unit(&ensemble, &members, &member_nodes, &join_node, &edges)
        .unwrap();
}

// ── NodeRunInfo::from_run and default ────────────────────────

#[test]
fn node_run_info_default_is_empty() {
    let info = NodeRunInfo::default();
    assert!(info.status.is_none());
    assert!(info.started_at.is_none());
    assert!(info.iteration.is_none());
}

#[test]
fn node_run_info_from_run_captures_all_fields() {
    let db = test_db();
    let run = make_run(
        "lp1",
        "s1",
        "n1",
        GraphRunStatus::Pass,
        3,
        Some(json!({"summary": "all good"})),
    );
    let info = NodeRunInfo::from_run(&db, &run);
    assert_eq!(info.status, Some(GraphRunStatus::Pass));
    assert!(info.started_at.is_some());
    assert_eq!(info.iteration, Some(3));
}

#[test]
fn node_run_info_from_run_with_none_output() {
    let db = test_db();
    let run = make_run("lp1", "s1", "n1", GraphRunStatus::Running, 1, None);
    let info = NodeRunInfo::from_run(&db, &run);
    assert_eq!(info.status, Some(GraphRunStatus::Running));
}

// ── resolve_node_run_info edge cases ─────────────────────────

#[test]
fn resolve_node_run_info_no_runs_returns_default() {
    let db = test_db();
    let info = resolve_node_run_info(&db, "nonexistent-spec", "nonexistent-node");
    assert!(info.status.is_none());
}

#[test]
fn resolve_node_run_info_finds_completed_run() {
    let db = test_db();
    let lp = make_graph("lp1", GraphStatus::Running);
    db.insert_graph(&lp).unwrap();
    db.insert_graph_spec(&make_spec("s1", "lp1", GraphSpecStatus::Running, 1))
        .unwrap();
    db.insert_graph_node(&make_node("n1", "s1", GraphNodeKind::Check, 1))
        .unwrap();

    db.insert_graph_run(&make_run(
        "lp1",
        "s1",
        "n1",
        GraphRunStatus::Pass,
        1,
        Some(json!("completed")),
    ))
    .unwrap();

    let info = resolve_node_run_info(&db, "s1", "n1");
    assert_eq!(info.status, Some(GraphRunStatus::Pass));
}

#[test]
fn resolve_node_run_info_wrong_spec_returns_default() {
    let db = test_db();
    let lp = make_graph("lp1", GraphStatus::Running);
    db.insert_graph(&lp).unwrap();
    db.insert_graph_spec(&make_spec("s1", "lp1", GraphSpecStatus::Running, 1))
        .unwrap();
    db.insert_graph_node(&make_node("n1", "s1", GraphNodeKind::Check, 1))
        .unwrap();

    db.insert_graph_run(&make_run(
        "lp1",
        "s1",
        "n1",
        GraphRunStatus::Pass,
        1,
        Some(json!("done")),
    ))
    .unwrap();

    // Wrong spec_id — the active run won't match and listing runs for
    // a nonexistent spec returns empty.
    let info = resolve_node_run_info(&db, "s-other", "n1");
    assert!(info.status.is_none());
}

// ── assemble_graph_live_state edge cases ──────────────────────

#[test]
fn paused_graph_has_no_current_spec() {
    let db = test_db();
    let lp = make_graph("lp1", GraphStatus::Paused);
    db.insert_graph(&lp).unwrap();
    db.insert_graph_spec(&make_spec("s1", "lp1", GraphSpecStatus::Completed, 1))
        .unwrap();
    db.insert_graph_spec(&make_spec("s2", "lp1", GraphSpecStatus::Skipped, 2))
        .unwrap();

    let details = details_from_graph(&db, &lp);
    let state = assemble_graph_live_state(&db, &details).unwrap();
    assert!(state.current_spec_id.is_none());
    assert_eq!(state.done_count, 1); // Only Completed counts
}

#[test]
fn watch_trigger_type_label() {
    let db = test_db();
    let mut lp = make_graph("lp1", GraphStatus::Draft);
    lp.trigger = Some(crate::domain::models::Trigger::Watch {
        path: "/tmp/watch".to_string(),
        events: vec![crate::domain::models::WatchEvent::Modify],
        debounce_seconds: 5,
        recursive: false,
    });
    db.insert_graph(&lp).unwrap();
    let details = details_from_graph(&db, &lp);
    let state = assemble_graph_live_state(&db, &details).unwrap();
    assert_eq!(state.trigger_type, "watch");
    assert_eq!(state.watch_path.as_deref(), Some("/tmp/watch"));
    assert!(state.schedule_expr.is_none());
}

#[test]
fn manual_trigger_type_label() {
    let db = test_db();
    let lp = make_graph("lp1", GraphStatus::Draft);
    db.insert_graph(&lp).unwrap();
    let details = details_from_graph(&db, &lp);
    let state = assemble_graph_live_state(&db, &details).unwrap();
    assert_eq!(state.trigger_type, "manual");
}

#[test]
fn multiple_specs_progress_counting() {
    let db = test_db();
    let lp = make_graph("lp1", GraphStatus::Running);
    db.insert_graph(&lp).unwrap();

    db.insert_graph_spec(&make_spec("s1", "lp1", GraphSpecStatus::Completed, 1))
        .unwrap();
    db.insert_graph_spec(&make_spec("s2", "lp1", GraphSpecStatus::Completed, 2))
        .unwrap();
    db.insert_graph_spec(&make_spec("s3", "lp1", GraphSpecStatus::Running, 3))
        .unwrap();
    db.insert_graph_spec(&make_spec("s4", "lp1", GraphSpecStatus::Pending, 4))
        .unwrap();
    db.insert_graph_spec(&make_spec("s5", "lp1", GraphSpecStatus::Skipped, 5))
        .unwrap();

    let details = details_from_graph(&db, &lp);
    let state = assemble_graph_live_state(&db, &details).unwrap();

    assert_eq!(state.done_count, 2);
    assert_eq!(state.total_count, 5);
    assert_eq!(state.current_spec_id.as_deref(), Some("s3"));
}

#[test]
fn ensembles_live_info_reports_join_and_per_member_status() {
    let db = test_db();
    let lp = make_graph("lp1", GraphStatus::Running);
    db.insert_graph(&lp).unwrap();
    db.insert_graph_spec(&make_spec("s1", "lp1", GraphSpecStatus::Running, 1))
        .unwrap();
    db.insert_graph_node(&make_node("n1", "s1", GraphNodeKind::Agent, 0))
        .unwrap();
    db.insert_graph_node(&make_node("n2", "s1", GraphNodeKind::Agent, 5))
        .unwrap();
    insert_ensemble_fixture(&db, "s1");

    db.insert_graph_run(&make_run(
        "lp1",
        "s1",
        "m1",
        GraphRunStatus::Pass,
        1,
        Some(json!({"stdout": "draft one"})),
    ))
    .unwrap();
    db.insert_graph_run(&make_run(
        "lp1",
        "s1",
        "m2",
        GraphRunStatus::Running,
        1,
        None,
    ))
    .unwrap();
    // m3 has no run yet — still pending.

    let details = details_from_graph(&db, &lp);
    let state = assemble_graph_live_state(&db, &details).unwrap();

    assert_eq!(state.ensembles.len(), 1);
    let ensemble = &state.ensembles[0];
    assert_eq!(ensemble.name, "Proposers");
    assert_eq!(ensemble.join_node_id, "join1");
    assert_eq!(ensemble.members.len(), 3);
    assert_eq!(ensemble.members[0].label, "openrouter/model-0");
    assert_eq!(ensemble.members[0].status, Some(GraphRunStatus::Pass));
    assert_eq!(ensemble.members[1].status, Some(GraphRunStatus::Running));
    assert_eq!(ensemble.members[2].status, None);
}

#[test]
fn live_member_label_uses_display() {
    use std::collections::HashMap;
    let db = test_db();
    let lp = make_graph("lp1", GraphStatus::Running);
    db.insert_graph(&lp).unwrap();
    db.insert_graph_spec(&make_spec("s1", "lp1", GraphSpecStatus::Running, 1))
        .unwrap();
    db.insert_graph_node(&make_node("n1", "s1", GraphNodeKind::Agent, 0))
        .unwrap();
    db.insert_graph_node(&make_node("n2", "s1", GraphNodeKind::Agent, 5))
        .unwrap();
    insert_ensemble_fixture(&db, "s1");

    let join = make_node("join1", "s1", GraphNodeKind::Join, 4);
    let mut map: HashMap<String, (Option<String>, Option<String>)> = HashMap::new();
    map.insert(
        "openrouter".to_string(),
        (
            Some("OpenRouter".to_string()),
            Some("OpenRouter Hub".to_string()),
        ),
    );
    let infos = super::resolve_ensembles_live_info(&db, &[join], Some("s1"), &map);
    assert_eq!(infos.len(), 1);
    assert_eq!(
        infos[0].members[0].label,
        "OpenRouter · OpenRouter Hub/model-0"
    );

    let empty: HashMap<String, (Option<String>, Option<String>)> = HashMap::new();
    let join = make_node("join1", "s1", GraphNodeKind::Join, 4);
    let infos = super::resolve_ensembles_live_info(&db, &[join], Some("s1"), &empty);
    assert_eq!(infos[0].members[0].label, "openrouter/model-0");
}

#[test]
fn assemble_populates_pending_approval_only_when_awaiting_approval() {
    let db = test_db();
    let lp = make_graph("lp1", GraphStatus::AwaitingApproval);
    db.insert_graph(&lp).unwrap();
    db.insert_graph_spec(&make_spec("s1", "lp1", GraphSpecStatus::Running, 1))
        .unwrap();
    db.insert_graph_node(&make_node("n1", "s1", GraphNodeKind::Approval, 1))
        .unwrap();
    db.insert_graph_run(&make_run(
        "lp1",
        "s1",
        "n1",
        GraphRunStatus::Waiting,
        1,
        Some(json!({"prompt": "Review diff", "artifacts": ["a.txt"]})),
    ))
    .unwrap();

    let details = details_from_graph(&db, &lp);
    let state = assemble_graph_live_state(&db, &details).unwrap();
    let pending = state.pending_approval.expect("pending approval loaded");
    assert_eq!(pending.prompt, "Review diff");
    assert_eq!(pending.artifacts, vec!["a.txt".to_string()]);

    let paused_lp = make_graph("lp1", GraphStatus::Paused);
    let mut paused_details = details;
    paused_details.lp = paused_lp;
    let paused_state = assemble_graph_live_state(&db, &paused_details).unwrap();
    assert!(paused_state.pending_approval.is_none());
}

#[test]
fn failed_graph_resolves_most_recent_failed_node() {
    let db = test_db();
    let lp = make_graph("lp_fail", GraphStatus::Failed);
    db.insert_graph(&lp).unwrap();
    db.insert_graph_spec(&make_spec("s1", "lp_fail", GraphSpecStatus::Failed, 1))
        .unwrap();
    db.insert_graph_node(&make_node("n1", "s1", GraphNodeKind::Agent, 1))
        .unwrap();
    db.insert_graph_node(&make_node("n2", "s1", GraphNodeKind::Agent, 2))
        .unwrap();
    db.insert_graph_node(&make_node("n3", "s1", GraphNodeKind::Agent, 3))
        .unwrap();
    let runs = vec![
        make_run("lp_fail", "s1", "n1", GraphRunStatus::Fail, 1, None),
        make_run("lp_fail", "s1", "n2", GraphRunStatus::Error, 1, None),
        make_run("lp_fail", "s1", "n3", GraphRunStatus::Pass, 1, None),
    ];
    let (node_id, info) =
        resolve_current_node_from_runs(&db, GraphStatus::Failed, Some("s1"), &runs);
    assert_eq!(node_id.as_deref(), Some("n2"));
    assert_eq!(info.status, Some(GraphRunStatus::Error));
}
