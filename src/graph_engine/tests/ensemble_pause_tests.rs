//! Tests verifying that sequential ensemble walks (`cascade`, `round-robin`,
//! `random`) stop before starting the next member once the graph is `Paused`,
//! while `Running` and `Pausing` graphs continue as before.

use super::super::*;
use super::fixtures_a::{graph_fixture, HomeGuard};
use rand::rngs::StdRng;
use rand::SeedableRng as _;
use std::time::Duration;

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

fn member_runs(db: &Database, spec_id: &str, node_id: &str) -> Vec<GraphNodeRun> {
    db.list_graph_runs_for_spec(spec_id)
        .unwrap()
        .into_iter()
        .filter(|run| run.node_id == node_id)
        .collect()
}

fn seed_drawing_first(target: usize, len: usize) -> u64 {
    for seed in 0..10_000u64 {
        let mut rng = StdRng::seed_from_u64(seed);
        if draw_order(len, &mut rng)[0] == target {
            return seed;
        }
    }
    panic!("no seed draws index {target} first out of {len}");
}

fn check_node(
    id: &str,
    spec_id: &str,
    position: i64,
    now: chrono::DateTime<chrono::Utc>,
) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        spec_id: Some(spec_id.to_string()),
        graph_id: None,
        name: id.to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({ "command": "printf ok", "success_condition": "exit_code_0" }),
        position,
        created_at: now,
    }
}

fn member_node(
    id: &str,
    spec_id: &str,
    platform: &str,
    position: i64,
    now: chrono::DateTime<chrono::Utc>,
) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        spec_id: Some(spec_id.to_string()),
        graph_id: None,
        name: format!("member-{position}"),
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
    }
}

fn build_ensemble_record(spec_id: &str, kind: EnsembleKind) -> crate::domain::graphs::Ensemble {
    crate::domain::graphs::Ensemble {
        mutex: Vec::new(),
        commit_rights: false,
        read_only: false,
        id: "ens1".to_string(),
        spec_id: Some(spec_id.to_string()),
        graph_id: None,
        name: "Pause Test Ensemble".to_string(),
        prompt_template: "ignored".to_string(),
        join_node_id: "join1".to_string(),
        entry_from_node: "kickoff".to_string(),
        entry_condition: GraphEdgeCondition::Always,
        min_pass: 1,
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
        timeout_minutes: 5,
        infra_retry_limit: Some(0),
        infra_crash_max_seconds: None,
        infra_backoff_seconds: Some(0),
        on_pass_to: "done-pass".to_string(),
        on_fail_to: Some("done-fail".to_string()),
        kind,
        round_robin_index: (kind == EnsembleKind::RoundRobin).then_some(0),
        created_at: chrono::Utc::now(),
        crew_id: None,
        crew_name: None,
        crew_version_applied: None,
    }
}

fn insert_two_member_ensemble(
    db: &Database,
    spec_id: &str,
    kind: EnsembleKind,
    members: &[(&str, &str)],
) {
    let now = chrono::Utc::now();
    db.insert_graph_node(&check_node("kickoff", spec_id, 1, now))
        .unwrap();
    let member_nodes: Vec<GraphNode> = members
        .iter()
        .enumerate()
        .map(|(i, (node_id, platform))| member_node(node_id, spec_id, platform, 2 + i as i64, now))
        .collect();
    let join_node = GraphNode {
        id: "join1".to_string(),
        spec_id: Some(spec_id.to_string()),
        graph_id: None,
        name: "join".to_string(),
        kind: GraphNodeKind::Join,
        config: serde_json::json!({ "ensemble_id": "ens1" }),
        position: 50,
        created_at: now,
    };
    let mut edges: Vec<GraphEdge> = members
        .iter()
        .flat_map(|(node_id, _)| {
            [
                GraphEdge {
                    id: format!("kickoff->{node_id}"),
                    spec_id: Some(spec_id.to_string()),
                    graph_id: None,
                    from_node: "kickoff".to_string(),
                    to_node: (*node_id).to_string(),
                    condition: GraphEdgeCondition::Always,
                },
                GraphEdge {
                    id: format!("{node_id}->join1"),
                    spec_id: Some(spec_id.to_string()),
                    graph_id: None,
                    from_node: (*node_id).to_string(),
                    to_node: "join1".to_string(),
                    condition: GraphEdgeCondition::Always,
                },
            ]
        })
        .collect();
    for (i, (term, cond)) in [
        ("done-pass", GraphEdgeCondition::Pass),
        ("done-fail", GraphEdgeCondition::Fail),
    ]
    .into_iter()
    .enumerate()
    {
        db.insert_graph_node(&check_node(term, spec_id, 100 + i as i64, now))
            .unwrap();
        edges.push(GraphEdge {
            id: format!("join1->{term}"),
            spec_id: Some(spec_id.to_string()),
            graph_id: None,
            from_node: "join1".to_string(),
            to_node: term.to_string(),
            condition: cond,
        });
    }
    let ensemble = build_ensemble_record(spec_id, kind);
    let ensemble_members: Vec<EnsembleMember> = members
        .iter()
        .enumerate()
        .map(|(i, (node_id, platform))| EnsembleMember {
            ensemble_id: "ens1".to_string(),
            node_id: (*node_id).to_string(),
            position: i as i64,
            platform: (*platform).to_string(),
            model: None,
            prompt_override: None,
            timeout_minutes: None,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
        })
        .collect();
    db.insert_ensemble_unit(
        &ensemble,
        &ensemble_members,
        &member_nodes,
        &join_node,
        &edges,
    )
    .unwrap();
}

async fn dispatch_walk(
    engine: &GraphEngine,
    lp: &Graph,
    spec: &GraphSpec,
    details: &EnsembleDetails,
    kind: EnsembleKind,
) -> Result<NodeExecution> {
    let node_outputs = HashMap::new();
    let all_node_names: Vec<String> = Vec::new();
    let mut resumable_sessions = HashMap::new();
    let mut round_robin_pins = HashMap::new();
    match kind {
        EnsembleKind::Cascade => {
            engine
                .execute_ensemble_cascade(
                    lp,
                    spec,
                    details,
                    None,
                    1,
                    &lp.workdir,
                    false,
                    &node_outputs,
                    &all_node_names,
                    &mut resumable_sessions,
                    0,
                )
                .await
        }
        EnsembleKind::RoundRobin => {
            engine
                .execute_ensemble_round_robin(
                    lp,
                    spec,
                    details,
                    &details.members,
                    None,
                    1,
                    &lp.workdir,
                    false,
                    &node_outputs,
                    &all_node_names,
                    &mut resumable_sessions,
                    &mut round_robin_pins,
                    0,
                )
                .await
        }
        EnsembleKind::Random => {
            let mut rng = StdRng::seed_from_u64(seed_drawing_first(0, details.members.len()));
            engine
                .execute_ensemble_random(
                    lp,
                    spec,
                    details,
                    &details.members,
                    None,
                    1,
                    &lp.workdir,
                    false,
                    &node_outputs,
                    &all_node_names,
                    &mut resumable_sessions,
                    &mut rng,
                    0,
                )
                .await
        }
        EnsembleKind::Parallel => unreachable!("parallel ensembles have no sequential walk"),
    }
}

async fn run_walk_case(
    kind: EnsembleKind,
    pause_before_second: bool,
) -> (tempfile::TempDir, Arc<Database>, String, NodeExecution) {
    let (dir, db, engine, graph_id, spec_id) = graph_fixture().unwrap();
    let started_file = dir.path().join("m1.started");
    let resume_file = dir.path().join("m1.resume");
    let m1_body = if pause_before_second {
        format!(
            "touch '{}'\nwhile [ ! -f '{}' ]; do sleep 0.02; done\nexit 1",
            started_file.display(),
            resume_file.display(),
        )
    } else {
        "exit 1".to_string()
    };
    let fake_home = setup_clis(&[
        ("plat-1", &write_script(dir.path(), "m1.sh", &m1_body)),
        ("plat-2", &write_script(dir.path(), "m2.sh", "exit 1")),
    ]);
    insert_two_member_ensemble(&db, &spec_id, kind, &[("m1", "plat-1"), ("m2", "plat-2")]);
    db.update_graph_status(&graph_id, GraphStatus::Running, None, None)
        .unwrap();

    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    let details = db.get_ensemble_details("ens1").unwrap().unwrap();

    let _home = HomeGuard::set(fake_home.path());
    let walk_fut = dispatch_walk(&engine, &lp, &spec, &details, kind);
    let execution = if pause_before_second {
        let pause_fut = async {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            while !started_file.exists() {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "member 1 never wrote its started marker"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            db.update_graph_status(&graph_id, GraphStatus::Paused, None, None)
                .unwrap();
            std::fs::write(&resume_file, b"go").unwrap();
        };
        let (exec_res, ()) = tokio::join!(walk_fut, pause_fut);
        exec_res.unwrap()
    } else {
        walk_fut.await.unwrap()
    };
    drop(_home);

    (dir, db, spec_id, execution)
}

fn assert_paused_before_second(
    db: &Database,
    spec_id: &str,
    execution: &NodeExecution,
    kind_label: &str,
) {
    assert_eq!(execution.status, GraphRunStatus::Fail);
    assert_eq!(
        execution.output.get("interrupted").and_then(Value::as_bool),
        Some(true),
        "interrupted marker must be set when stopped by pause"
    );
    assert_eq!(
        execution.summary,
        format!(
            "Ensemble 'Pause Test Ensemble' ({kind_label} member) interrupted: graph paused before the next member."
        )
    );
    assert!(
        !member_runs(db, spec_id, "m1").is_empty(),
        "first member already started before pause must have run"
    );
    assert!(
        member_runs(db, spec_id, "m2").is_empty(),
        "second member must never start once the graph is Paused"
    );
    assert!(
        member_runs(db, spec_id, "join1").is_empty(),
        "no join row may be written when the walk stops for pause"
    );
}

#[tokio::test]
async fn cascade_stops_before_second_member_when_paused() {
    let (_dir, db, spec_id, execution) = run_walk_case(EnsembleKind::Cascade, true).await;
    assert_paused_before_second(&db, &spec_id, &execution, "cascade");
}

#[tokio::test]
async fn cascade_falls_through_to_second_member_when_running() {
    let (_dir, db, spec_id, _execution) = run_walk_case(EnsembleKind::Cascade, false).await;
    assert!(!member_runs(&db, &spec_id, "m1").is_empty());
    assert!(!member_runs(&db, &spec_id, "m2").is_empty());
    assert!(!member_runs(&db, &spec_id, "join1").is_empty());
}

#[tokio::test]
async fn round_robin_stops_before_second_member_when_paused() {
    let (_dir, db, spec_id, execution) = run_walk_case(EnsembleKind::RoundRobin, true).await;
    assert_paused_before_second(&db, &spec_id, &execution, "round-robin");
}

#[tokio::test]
async fn round_robin_falls_through_to_second_member_when_running() {
    let (_dir, db, spec_id, _execution) = run_walk_case(EnsembleKind::RoundRobin, false).await;
    assert!(!member_runs(&db, &spec_id, "m1").is_empty());
    assert!(!member_runs(&db, &spec_id, "m2").is_empty());
    assert!(!member_runs(&db, &spec_id, "join1").is_empty());
}

#[tokio::test]
async fn random_stops_before_second_member_when_paused() {
    let (_dir, db, spec_id, execution) = run_walk_case(EnsembleKind::Random, true).await;
    assert_paused_before_second(&db, &spec_id, &execution, "random");
}

#[tokio::test]
async fn random_falls_through_to_second_member_when_running() {
    let (_dir, db, spec_id, _execution) = run_walk_case(EnsembleKind::Random, false).await;
    assert!(!member_runs(&db, &spec_id, "m1").is_empty());
    assert!(!member_runs(&db, &spec_id, "m2").is_empty());
    assert!(!member_runs(&db, &spec_id, "join1").is_empty());
}

#[test]
fn ensemble_paused_stop_returns_none_for_running_and_pausing() {
    let (_dir, db, engine, graph_id, _spec_id) = graph_fixture().unwrap();

    db.update_graph_status(&graph_id, GraphStatus::Running, None, None)
        .unwrap();
    let running_lp = db.get_graph(&graph_id).unwrap().unwrap();
    assert!(!engine.is_paused(&graph_id).unwrap());
    assert!(engine
        .ensemble_paused_stop(&running_lp, "m2", "Pause Test Ensemble", "cascade")
        .unwrap()
        .is_none());

    db.update_graph_status(&graph_id, GraphStatus::Pausing, None, None)
        .unwrap();
    let pausing_lp = db.get_graph(&graph_id).unwrap().unwrap();
    assert!(engine.is_pausing(&graph_id).unwrap());
    assert!(!engine.is_paused(&graph_id).unwrap());
    assert!(engine
        .ensemble_paused_stop(&pausing_lp, "m2", "Pause Test Ensemble", "round-robin")
        .unwrap()
        .is_none());
}

/// `run_walk_case(.., true)` with a newer accepted request in place of the
/// pause: the graph stays `Running` and no wait is registered. The request
/// lands while member 1 runs, so the walk must stop before member 2.
async fn run_replaced_case(
    kind: EnsembleKind,
) -> (tempfile::TempDir, Arc<Database>, String, NodeExecution) {
    let (dir, db, engine, graph_id, spec_id) = graph_fixture().unwrap();
    let started_file = dir.path().join("m1.started");
    let resume_file = dir.path().join("m1.resume");
    let m1_body = format!(
        "touch '{}'\nwhile [ ! -f '{}' ]; do sleep 0.02; done\nexit 1",
        started_file.display(),
        resume_file.display(),
    );
    let fake_home = setup_clis(&[
        ("plat-1", &write_script(dir.path(), "m1.sh", &m1_body)),
        ("plat-2", &write_script(dir.path(), "m2.sh", "exit 1")),
    ]);
    insert_two_member_ensemble(&db, &spec_id, kind, &[("m1", "plat-1"), ("m2", "plat-2")]);
    db.update_graph_status(&graph_id, GraphStatus::Running, None, None)
        .unwrap();

    let lp = db.get_graph(&graph_id).unwrap().unwrap();
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    let details = db.get_ensemble_details("ens1").unwrap().unwrap();

    let _home = HomeGuard::set(fake_home.path());
    let walk_fut = dispatch_walk(&engine, &lp, &spec, &details, kind);
    let replace_fut = async {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !started_file.exists() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "member 1 never wrote its started marker"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        engine.accept_run_request(&graph_id, "test: newer start");
        std::fs::write(&resume_file, b"go").unwrap();
    };
    let (exec_res, ()) = tokio::join!(walk_fut, replace_fut);
    let execution = exec_res.unwrap();
    drop(_home);

    (dir, db, spec_id, execution)
}

#[tokio::test]
async fn cascade_stops_before_second_member_when_replaced() {
    let (_dir, db, spec_id, execution) = run_replaced_case(EnsembleKind::Cascade).await;
    assert_replaced_before_second(&db, &spec_id, &execution);
}

#[tokio::test]
async fn round_robin_stops_before_second_member_when_replaced() {
    let (_dir, db, spec_id, execution) = run_replaced_case(EnsembleKind::RoundRobin).await;
    assert_replaced_before_second(&db, &spec_id, &execution);
}

fn assert_replaced_before_second(db: &Database, spec_id: &str, execution: &NodeExecution) {
    assert_eq!(
        execution.output.get("interrupted").and_then(Value::as_bool),
        Some(true),
        "a replaced walk ends interrupted"
    );
    assert!(
        execution.summary.contains("a newer run replaced it"),
        "unexpected summary: {}",
        execution.summary
    );
    assert!(
        !member_runs(db, spec_id, "m1").is_empty(),
        "member 1 started under the old generation"
    );
    assert!(
        member_runs(db, spec_id, "m2").is_empty(),
        "member 2 must never start once a newer run replaced the dispatch"
    );
    assert!(
        member_runs(db, spec_id, "join1").is_empty(),
        "no join row may be written when the walk stops for a replacement"
    );
}
