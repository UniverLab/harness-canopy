//! Graph plate tests: `graphs` answers the filtered, ordered list with
//! real progress and node *names*; `graph_watch` answers the export
//! document and pushes `graph_state` only on a real diff; unknown ids,
//! the fifth watch and a closed socket are all refused or reaped.

use std::collections::BTreeMap;
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::json;

use super::{
    connect_client, recv_json, send_json, serve_state, test_db, test_hub, try_recv_json, WsStream,
};
use crate::db::Database;
use crate::domain::graphs::{
    Graph, GraphEdge, GraphEdgeCondition, GraphNode, GraphNodeKind, GraphNodeRun, GraphRunStatus,
    GraphSpec, GraphSpecStatus, GraphStatus,
};
use crate::domain::queues::Queue;
use crate::sessions::graph_drawing::GraphDrawing;
use crate::sessions::graphs::{
    build_summaries, graph_frame, graph_state_frame, graphs_frame, GraphState, GraphSummary,
    MAX_SUMMARIES,
};
use crate::sessions::protocol::{parse_client_frame, parse_host_frame, ClientFrame, HostFrame};
use crate::sessions::ws::SessionsState;

// ── seeding ─────────────────────────────────────────────────────────────

pub(super) fn graph_row(id: &str, status: GraphStatus, workdir: &str) -> Graph {
    Graph {
        trigger_prompt: None,
        id: id.to_string(),
        name: format!("graph-{id}"),
        description: None,
        workdir: workdir.to_string(),
        status,
        trigger: None,
        created_at: Utc::now(),
        started_at: None,
        completed_at: None,
        autorun_at: None,
        auto_continue_at: None,
        auto_continue_action: None,
        active_run_queue_id: None,
        hooks: BTreeMap::new(),
        archived: false,
        paused_by_reconciliation: false,
        infra_node_id: None,
        allow_dirty_start: false,
        approval_mode: crate::domain::graphs::ApprovalMode::Gate,
        require_spec_type: false,
        spec_review_mode: Default::default(),
        enabled: true,
        enable_at: None,
        expires_at: None,
    }
}

fn spec_row(
    id: &str,
    graph_id: Option<&str>,
    name: &str,
    position: i64,
    status: GraphSpecStatus,
) -> GraphSpec {
    GraphSpec {
        intent: None,
        id: id.to_string(),
        graph_id: graph_id.map(str::to_string),
        name: name.to_string(),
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
        spec_type: None,
        spec_scope: None,
        spec_code: None,
        review_state: crate::domain::graphs::SpecReviewState::Approved,
        review_findings: None,
        created_by_session: None,
    }
}

fn node_row(id: &str, spec_id: Option<&str>, graph_id: Option<&str>, name: &str) -> GraphNode {
    node_row_at(id, spec_id, graph_id, name, 0)
}

/// Same, at an explicit position — `(spec_id, position)` is unique in the
/// DB, so a second node under one spec needs its own slot.
fn node_row_at(
    id: &str,
    spec_id: Option<&str>,
    graph_id: Option<&str>,
    name: &str,
    position: i64,
) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        spec_id: spec_id.map(str::to_string),
        graph_id: graph_id.map(str::to_string),
        name: name.to_string(),
        kind: GraphNodeKind::Agent,
        config: json!({"platform": "claude", "model": "sonnet"}),
        position,
        created_at: Utc::now(),
    }
}

fn run_row(
    graph_id: &str,
    spec_id: &str,
    node_id: &str,
    status: GraphRunStatus,
    started_at: DateTime<Utc>,
    iteration: i64,
) -> GraphNodeRun {
    let settled = !matches!(status, GraphRunStatus::Running | GraphRunStatus::Waiting);
    GraphNodeRun {
        id: format!(
            "{node_id}-{iteration}-{}",
            started_at.timestamp_nanos_opt().unwrap_or(0)
        ),
        graph_id: graph_id.to_string(),
        spec_id: spec_id.to_string(),
        node_id: node_id.to_string(),
        status,
        input: None,
        output: None,
        started_at,
        completed_at: settled.then_some(started_at),
        iteration,
        pid: None,
        boot_id: None,
        session_id: None,
        executed_platform: None,
        executed_model: None,
    }
}

/// The running plate graph the list and watch tests share: a queue of two
/// completed specs plus a pending one whose node has one passing run, and
/// a top-level node for the plate document.
fn seed_plate_graph(db: &Database, now: DateTime<Utc>) {
    let mut running = graph_row("g-run", GraphStatus::Running, "/srv/work/plate-project");
    running.created_at = now - ChronoDuration::hours(2);
    running.started_at = Some(now - ChronoDuration::minutes(30));
    running.active_run_queue_id = Some("q-plate".to_string());
    db.insert_graph(&running).unwrap();

    db.insert_queue(&Queue {
        id: "q-plate".to_string(),
        name: "plate queue".to_string(),
        created_at: now,
    })
    .unwrap();
    let members = [
        (
            "s-1",
            "first spec",
            GraphSpecStatus::Completed,
            Some("FEAT-12"),
        ),
        ("s-2", "second spec", GraphSpecStatus::Completed, None),
        ("s-3", "third spec", GraphSpecStatus::Pending, None),
    ];
    for (position, (id, name, status, code)) in members.into_iter().enumerate() {
        let mut spec = spec_row(id, None, name, position as i64, status);
        spec.spec_code = code.map(str::to_string);
        db.insert_graph_spec(&spec).unwrap();
        db.append_queue_member("q-plate", id, None).unwrap();
    }
    db.insert_graph_node(&node_row("n-plate", Some("s-3"), None, "check-plate"))
        .unwrap();
    db.insert_graph_run(&run_row(
        "g-run",
        "s-3",
        "n-plate",
        GraphRunStatus::Pass,
        now - ChronoDuration::minutes(5),
        1,
    ))
    .unwrap();
    db.insert_graph_node(&node_row("n-entry", None, Some("g-run"), "entry"))
        .unwrap();
}

/// Connect a client to a hub serving `db` and consume the greeting.
async fn connected_client(
    db: &std::sync::Arc<Database>,
) -> (WsStream, tokio::task::JoinHandle<()>) {
    let state = SessionsState::for_test(test_hub(db), "token".to_string());
    let (addr, server) = serve_state(state).await;
    let mut client = connect_client(addr, Some("token")).await;
    assert_eq!(recv_json(&mut client, "hello").await["t"], "hello");
    (client, server)
}

// ── `graphs` ────────────────────────────────────────────────────────────

#[tokio::test]
async fn graphs_answers_progress_names_and_filters_archived_and_stale() {
    let (db, _dir) = test_db();
    let now = Utc::now();
    seed_plate_graph(&db, now);

    // Archived, otherwise recent: the archived filter must drop it.
    let mut archived = graph_row("g-arch", GraphStatus::Completed, "/srv/work/archived");
    archived.archived = true;
    archived.completed_at = Some(now);
    db.insert_graph(&archived).unwrap();

    // Completed 25h ago: outside the 24h window.
    let mut stale = graph_row("g-stale", GraphStatus::Completed, "/srv/work/stale");
    stale.created_at = now - ChronoDuration::hours(25);
    stale.started_at = Some(now - ChronoDuration::hours(25));
    stale.completed_at = Some(now - ChronoDuration::hours(25));
    db.insert_graph(&stale).unwrap();

    // Completed an hour ago: inside the window, listed after the runner.
    let mut fresh = graph_row("g-fresh", GraphStatus::Completed, "/srv/work/fresh");
    fresh.created_at = now - ChronoDuration::hours(2);
    fresh.completed_at = Some(now - ChronoDuration::hours(1));
    db.insert_graph(&fresh).unwrap();

    let (mut client, server) = connected_client(&db).await;
    send_json(&mut client, &json!({"t": "graphs", "req": "gr1"})).await;
    let answer = recv_json(&mut client, "graphs").await;
    assert_eq!(answer["t"], "graphs");
    assert_eq!(answer["req"], "gr1", "must echo the request: {answer}");
    let listed = answer["graphs"].as_array().expect("graphs array");
    let ids: Vec<&str> = listed.iter().map(|g| g["id"].as_str().unwrap()).collect();

    assert!(ids.contains(&"g-run"), "running graph listed: {ids:?}");
    assert!(ids.contains(&"g-fresh"), "recent completed listed: {ids:?}");
    assert!(!ids.contains(&"g-arch"), "archived graph absent: {ids:?}");
    assert!(
        !ids.contains(&"g-stale"),
        "completed graph older than 24h absent: {ids:?}"
    );
    let run_pos = ids.iter().position(|id| *id == "g-run").unwrap();
    let fresh_pos = ids.iter().position(|id| *id == "g-fresh").unwrap();
    assert!(
        run_pos < fresh_pos,
        "running first, then completed: {ids:?}"
    );

    for row in listed {
        let workdir = row["workdir"].as_str().expect("workdir string");
        assert!(
            !workdir.starts_with('/'),
            "workdir is a basename, never an absolute path: {row}"
        );
    }

    let row = listed
        .iter()
        .find(|g| g["id"] == "g-run")
        .expect("the running graph row");
    assert_eq!(row["status"], "running");
    assert_eq!(row["done"], 2, "two completed queue specs: {row}");
    assert_eq!(row["total"], 3, "three queue members: {row}");
    assert_eq!(row["workdir"], "plate-project", "basename only: {row}");
    assert_eq!(
        row["current_spec"], "third spec",
        "queue member spec: {row}"
    );
    assert_eq!(
        row["current_node"], "check-plate",
        "a NAME, not an id: {row}"
    );
    assert_ne!(row["current_node"], "n-plate", "never the node id: {row}");
    assert_eq!(row["blocked"], false);
    assert!(row["updated_at"].is_string(), "RFC3339 stamp: {row}");
    server.abort();
}

/// Run one raw-SQL poison statement against the test database file through
/// a second connection — TEXT in an INTEGER column fails the i64 read for
/// that row only.
fn poison_test_db(dir: &tempfile::TempDir, sql: &str) {
    let poison = rusqlite::Connection::open(dir.path().join("test.db")).unwrap();
    poison.execute(sql, []).unwrap();
    drop(poison);
}

// ── poisoned rows ───────────────────────────────────────────────────────

/// One unreadable graph must never blank the whole served list: the running
/// graph stays listed while the poisoned one is skipped.
#[tokio::test]
async fn graphs_skips_poisoned_row_and_lists_running() {
    let (db, dir) = test_db();
    db.insert_graph(&graph_row("g-run", GraphStatus::Running, "/srv/work/run"))
        .unwrap();
    db.insert_graph(&graph_row(
        "g-poison",
        GraphStatus::Running,
        "/srv/work/poison",
    ))
    .unwrap();
    db.insert_graph_spec(&spec_row(
        "s-poison",
        Some("g-poison"),
        "poisoned spec",
        0,
        GraphSpecStatus::Pending,
    ))
    .unwrap();
    // TEXT in an INTEGER column: the i64 read in summarize->current_spec
    // fails for this graph only.
    poison_test_db(
        &dir,
        "UPDATE graph_specs SET started_at='not-an-integer' WHERE id='s-poison'",
    );

    let (mut client, server) = connected_client(&db).await;
    send_json(&mut client, &json!({"t": "graphs", "req": "gp1"})).await;
    let answer = recv_json(&mut client, "graphs").await;
    assert_eq!(
        answer["t"], "graphs",
        "poisoned row must not fail the list: {answer}"
    );
    assert_eq!(answer["req"], "gp1");
    let listed = answer["graphs"].as_array().expect("graphs array");
    let ids: Vec<&str> = listed.iter().map(|g| g["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&"g-run"), "running graph listed: {ids:?}");
    assert!(
        !ids.contains(&"g-poison"),
        "poisoned graph skipped: {ids:?}"
    );
    server.abort();
}

/// A graph unreadable at the `updated_at` read is skipped on the ranking
/// pass, not fatal to the list: the poison here is in `graph_runs`, which
/// only `graph_updated_at` reads before `summarize` is ever reached.
#[tokio::test]
async fn graphs_skips_poisoned_run_row_and_lists_running() {
    let (db, dir) = test_db();
    db.insert_graph(&graph_row("g-run", GraphStatus::Running, "/srv/work/run"))
        .unwrap();
    db.insert_graph(&graph_row(
        "g-poison",
        GraphStatus::Running,
        "/srv/work/poison",
    ))
    .unwrap();
    db.insert_graph_spec(&spec_row(
        "s-poison",
        Some("g-poison"),
        "poisoned spec",
        0,
        GraphSpecStatus::Pending,
    ))
    .unwrap();
    db.insert_graph_node(&node_row(
        "n-poison",
        Some("s-poison"),
        None,
        "poisoned node",
    ))
    .unwrap();
    let run = run_row(
        "g-poison",
        "s-poison",
        "n-poison",
        GraphRunStatus::Running,
        Utc::now(),
        1,
    );
    let run_id = run.id.clone();
    db.insert_graph_run(&run).unwrap();
    // TEXT in an INTEGER column: latest_graph_run_at's i64 read fails for
    // this graph only, before summarize runs.
    poison_test_db(
        &dir,
        &format!("UPDATE graph_runs SET started_at='not-an-integer' WHERE id='{run_id}'"),
    );

    let (mut client, server) = connected_client(&db).await;
    send_json(&mut client, &json!({"t": "graphs", "req": "gu1"})).await;
    let answer = recv_json(&mut client, "graphs").await;
    assert_eq!(
        answer["t"], "graphs",
        "poisoned run row must not fail the list: {answer}"
    );
    assert_eq!(answer["req"], "gu1");
    let listed = answer["graphs"].as_array().expect("graphs array");
    let ids: Vec<&str> = listed.iter().map(|g| g["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&"g-run"), "running graph listed: {ids:?}");
    assert!(
        !ids.contains(&"g-poison"),
        "poisoned graph skipped: {ids:?}"
    );
    server.abort();
}

/// Truncation still favors running graphs: one runner plus more fresh
/// completed graphs than the cap fit keeps the runner at the head.
#[tokio::test]
async fn graphs_truncation_keeps_running_first() {
    let (db, _dir) = test_db();
    db.insert_graph(&graph_row("g-run", GraphStatus::Running, "/srv/work/run"))
        .unwrap();
    for index in 0..(MAX_SUMMARIES + 5) {
        db.insert_graph(&graph_row(
            &format!("g-done-{index}"),
            GraphStatus::Completed,
            "/srv/work/done",
        ))
        .unwrap();
    }

    let (mut client, server) = connected_client(&db).await;
    send_json(&mut client, &json!({"t": "graphs", "req": "gt1"})).await;
    let answer = recv_json(&mut client, "graphs").await;
    assert_eq!(answer["t"], "graphs");
    let listed = answer["graphs"].as_array().expect("graphs array");
    assert_eq!(listed.len(), MAX_SUMMARIES, "list capped: {listed:?}");
    assert_eq!(
        listed[0]["id"], "g-run",
        "running graph survives truncation ahead of completed ones: {listed:?}"
    );
    server.abort();
}

/// Zero readable graphs answers an empty list, not an error.
#[tokio::test]
async fn graphs_all_poisoned_answers_empty_list() {
    let (db, dir) = test_db();
    db.insert_graph(&graph_row(
        "g-poison",
        GraphStatus::Running,
        "/srv/work/poison",
    ))
    .unwrap();
    db.insert_graph_spec(&spec_row(
        "s-poison",
        Some("g-poison"),
        "poisoned spec",
        0,
        GraphSpecStatus::Pending,
    ))
    .unwrap();
    poison_test_db(
        &dir,
        "UPDATE graph_specs SET started_at='not-an-integer' WHERE id='s-poison'",
    );

    let (mut client, server) = connected_client(&db).await;
    send_json(&mut client, &json!({"t": "graphs", "req": "ge1"})).await;
    let answer = recv_json(&mut client, "graphs").await;
    assert_eq!(
        answer["t"], "graphs",
        "only poisoned rows must not fail the list: {answer}"
    );
    let listed = answer["graphs"].as_array().expect("graphs array");
    assert!(listed.is_empty(), "empty list, not an error: {listed:?}");
    server.abort();
}

// ── `graph_watch` ───────────────────────────────────────────────────────

#[tokio::test]
async fn graph_watch_answers_document_and_state_then_one_diffed_push() {
    let (db, _dir) = test_db();
    let now = Utc::now();
    seed_plate_graph(&db, now);

    let (mut client, server) = connected_client(&db).await;
    send_json(
        &mut client,
        &json!({"t": "graph_watch", "req": "w1", "id": "g-run"}),
    )
    .await;
    let first = recv_json(&mut client, "graph").await;
    assert_eq!(first["t"], "graph");
    assert_eq!(first["req"], "w1");
    assert_eq!(first["id"], "g-run");

    // The document is the catalogue-plate export of this graph, platform
    // config kept so the plate can colour nodes by harness.
    let document = &first["document"];
    assert!(
        document["format_version"].as_i64().is_some(),
        "export document: {document}"
    );
    let doc_nodes = document["nodes"].as_array().expect("document nodes");
    assert_eq!(doc_nodes.len(), 1, "only the top-level node: {document}");
    assert_eq!(doc_nodes[0]["name"], "entry");
    assert_eq!(
        doc_nodes[0]["config"]["platform"], "claude",
        "node configs keep platform/model: {document}"
    );

    // The state is the plate overlay: queue order, node names, statuses.
    let state = &first["state"];
    assert_eq!(state["status"], "running");
    assert_eq!(state["current_spec_id"], "s-3");
    assert_eq!(state["current_node"], "check-plate");
    assert_eq!(state["blocked"], false);
    assert_eq!(state["blocker"], serde_json::Value::Null);
    assert_eq!(state["nodes"]["check-plate"], "pass");
    assert!(
        state["nodes"].get("entry").is_none(),
        "a node with no run is absent: {state}"
    );
    let specs = state["specs"].as_array().expect("specs array");
    let spec_ids: Vec<&str> = specs.iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(spec_ids, ["s-1", "s-2", "s-3"], "queue order: {specs:?}");
    assert_eq!(specs[0]["code"], "FEAT-12");
    assert_eq!(specs[1]["code"], serde_json::Value::Null);
    assert_eq!(specs[0]["status"], "completed");
    assert_eq!(specs[2]["status"], "pending");
    assert!(specs[0]["attempts"].is_i64(), "attempts present: {specs:?}");
    assert!(state["updated_at"].is_string());

    // Change the seeded graph's current node in the test DB: exactly one
    // `graph_state` push follows.
    db.insert_graph_node(&node_row_at("n-two", Some("s-3"), None, "check-two", 1))
        .unwrap();
    db.insert_graph_run(&run_row(
        "g-run",
        "s-3",
        "n-two",
        GraphRunStatus::Running,
        now,
        1,
    ))
    .unwrap();

    let push = recv_json(&mut client, "graph_state").await;
    assert_eq!(push["t"], "graph_state");
    assert_eq!(push["id"], "g-run");
    assert!(
        push.get("req").is_none(),
        "a push carries no request: {push}"
    );
    assert_eq!(push["state"]["current_node"], "check-two");
    assert_eq!(push["state"]["nodes"]["check-two"], "running");
    assert_eq!(push["state"]["nodes"]["check-plate"], "pass");

    // An unchanged tick yields no frame (a poll period is 2s; wait past it).
    assert!(
        try_recv_json(&mut client, Duration::from_millis(2500))
            .await
            .is_none(),
        "an unchanged tick must send nothing"
    );
    server.abort();
}

#[tokio::test]
async fn graph_unwatch_stops_the_pushes_without_an_answer_frame() {
    let (db, _dir) = test_db();
    let now = Utc::now();
    seed_plate_graph(&db, now);

    let (mut client, server) = connected_client(&db).await;
    send_json(
        &mut client,
        &json!({"t": "graph_watch", "req": "w1", "id": "g-run"}),
    )
    .await;
    assert_eq!(recv_json(&mut client, "graph").await["t"], "graph");

    send_json(&mut client, &json!({"t": "graph_unwatch", "id": "g-run"})).await;
    assert!(
        try_recv_json(&mut client, Duration::from_millis(500))
            .await
            .is_none(),
        "unwatch answers nothing"
    );

    // The watch is gone: a later state change pushes nothing.
    db.insert_graph_node(&node_row_at("n-two", Some("s-3"), None, "check-two", 1))
        .unwrap();
    db.insert_graph_run(&run_row(
        "g-run",
        "s-3",
        "n-two",
        GraphRunStatus::Running,
        now,
        1,
    ))
    .unwrap();
    assert!(
        try_recv_json(&mut client, Duration::from_millis(2500))
            .await
            .is_none(),
        "an unwatched graph pushes nothing"
    );
    server.abort();
}

#[tokio::test]
async fn graph_watch_unknown_or_archived_id_answers_not_found_and_starts_nothing() {
    let (db, _dir) = test_db();
    let now = Utc::now();
    seed_plate_graph(&db, now);
    let mut archived = graph_row("g-arch", GraphStatus::Completed, "/srv/work/archived");
    archived.archived = true;
    db.insert_graph(&archived).unwrap();

    let (mut client, server) = connected_client(&db).await;
    send_json(
        &mut client,
        &json!({"t": "graph_watch", "req": "u1", "id": "g-missing"}),
    )
    .await;
    let error = recv_json(&mut client, "error").await;
    assert_eq!(error["t"], "error");
    assert_eq!(error["code"], "not_found");
    assert_eq!(error["req"], "u1", "must echo the request: {error}");
    assert!(
        error["message"]
            .as_str()
            .expect("message")
            .contains("g-missing"),
        "must name the id: {error}"
    );
    assert!(
        try_recv_json(&mut client, Duration::from_millis(2500))
            .await
            .is_none(),
        "an unknown id starts no watch: no graph frame may ever arrive"
    );

    send_json(
        &mut client,
        &json!({"t": "graph_watch", "req": "u2", "id": "g-arch"}),
    )
    .await;
    let error = recv_json(&mut client, "error").await;
    assert_eq!(error["t"], "error");
    assert_eq!(
        error["code"], "not_found",
        "archived reads as not found: {error}"
    );
    assert_eq!(error["req"], "u2");
    server.abort();
}

// ── the watch cap ───────────────────────────────────────────────────────

#[tokio::test]
async fn the_fifth_graph_watch_answers_busy_and_starts_nothing() {
    let (db, _dir) = test_db();
    for index in 1..=5 {
        db.insert_graph(&graph_row(
            &format!("g-{index}"),
            GraphStatus::Draft,
            "/srv/work/w",
        ))
        .unwrap();
    }

    let (mut client, server) = connected_client(&db).await;
    for index in 1..=4 {
        send_json(
            &mut client,
            &json!({"t": "graph_watch", "req": format!("w{index}"), "id": format!("g-{index}")}),
        )
        .await;
    }
    let mut watched: Vec<String> = Vec::new();
    for _ in 0..4 {
        let frame = recv_json(&mut client, "graph").await;
        assert_eq!(frame["t"], "graph");
        watched.push(frame["id"].as_str().unwrap().to_string());
    }
    watched.sort();
    assert_eq!(
        watched,
        ["g-1", "g-2", "g-3", "g-4"],
        "four distinct watches answered"
    );

    send_json(
        &mut client,
        &json!({"t": "graph_watch", "req": "w5", "id": "g-5"}),
    )
    .await;
    let error = recv_json(&mut client, "error").await;
    assert_eq!(error["t"], "error");
    assert_eq!(error["code"], "busy", "fifth watch refused: {error}");
    assert_eq!(error["req"], "w5", "must echo the request: {error}");
    assert!(
        try_recv_json(&mut client, Duration::from_millis(2500))
            .await
            .is_none(),
        "the refused fifth watch starts nothing"
    );
    server.abort();
}

// ── connection lifetime ─────────────────────────────────────────────────

/// A watch whose graph vanished ends on its own; the connection must be able
/// to spend that slot again instead of answering `busy` forever.
#[tokio::test]
async fn a_watch_that_ended_frees_its_slot_for_a_new_one() {
    let (db, _dir) = test_db();
    for index in 1..=5 {
        db.insert_graph(&graph_row(
            &format!("g-{index}"),
            GraphStatus::Draft,
            "/srv/work/w",
        ))
        .unwrap();
    }

    let (mut client, server) = connected_client(&db).await;
    for index in 1..=4 {
        send_json(
            &mut client,
            &json!({"t": "graph_watch", "req": format!("w{index}"), "id": format!("g-{index}")}),
        )
        .await;
    }
    for _ in 0..4 {
        assert_eq!(recv_json(&mut client, "graph").await["t"], "graph");
    }

    // g-1 vanishes: its watch's next poll finds no graph and ends the watch.
    db.delete_graph("g-1").unwrap();
    tokio::time::sleep(Duration::from_millis(2500)).await;

    send_json(
        &mut client,
        &json!({"t": "graph_watch", "req": "w5", "id": "g-5"}),
    )
    .await;
    let frame = recv_json(&mut client, "graph").await;
    assert_eq!(
        frame["t"], "graph",
        "three live watches plus a freed slot accept a fourth: {frame}"
    );
    assert_eq!(frame["id"], "g-5");
    assert_eq!(frame["req"], "w5");
    server.abort();
}

#[tokio::test]
async fn closing_the_socket_ends_every_watch_task_promptly() {
    let (db, _dir) = test_db();
    for index in 1..=4 {
        db.insert_graph(&graph_row(
            &format!("g-{index}"),
            GraphStatus::Draft,
            "/srv/work/w",
        ))
        .unwrap();
    }
    let state = SessionsState::for_test(test_hub(&db), "token".to_string());
    let (addr, server) = serve_state(std::sync::Arc::clone(&state)).await;

    let mut client = connect_client(addr, Some("token")).await;
    assert_eq!(recv_json(&mut client, "hello").await["t"], "hello");
    for index in 1..=4 {
        send_json(
            &mut client,
            &json!({"t": "graph_watch", "req": format!("w{index}"), "id": format!("g-{index}")}),
        )
        .await;
    }
    for _ in 0..4 {
        assert_eq!(recv_json(&mut client, "graph").await["t"], "graph");
    }
    assert_eq!(
        state.live_graph_watches(),
        4,
        "four live watches on the connection"
    );

    // Close the socket: every watch task must end with it, not on its next
    // 2-second tick — the deadline is deliberately shorter than one poll
    // period, so a watch left running until `out_tx` closes fails here.
    drop(client);
    let deadline = tokio::time::Instant::now() + Duration::from_millis(1500);
    while state.live_graph_watches() > 0 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        state.live_graph_watches(),
        0,
        "no watch task may outlive its socket"
    );

    // A fresh connection is unaffected: it answers and holds its own four.
    let mut fresh = connect_client(addr, Some("token")).await;
    assert_eq!(recv_json(&mut fresh, "hello").await["t"], "hello");
    send_json(&mut fresh, &json!({"t": "graphs", "req": "again"})).await;
    assert_eq!(recv_json(&mut fresh, "graphs").await["req"], "again");
    for index in 1..=4 {
        send_json(
            &mut fresh,
            &json!({"t": "graph_watch", "req": format!("f{index}"), "id": format!("g-{index}")}),
        )
        .await;
    }
    for _ in 0..4 {
        assert_eq!(recv_json(&mut fresh, "graph").await["t"], "graph");
    }
    server.abort();
}

// ── protocol round-trips ────────────────────────────────────────────────

#[test]
fn graph_frames_round_trip_through_both_parsers() {
    assert!(matches!(
        parse_client_frame(r#"{"t": "graphs", "req": "c1"}"#),
        Ok(ClientFrame::Graphs { req }) if req == "c1"
    ));
    assert!(matches!(
        parse_client_frame(r#"{"t": "graph_watch", "req": "c2", "id": "g1"}"#),
        Ok(ClientFrame::GraphWatch { req, id }) if req == "c2" && id == "g1"
    ));
    assert!(matches!(
        parse_client_frame(r#"{"t": "graph_unwatch", "id": "g1"}"#),
        Ok(ClientFrame::GraphUnwatch { id }) if id == "g1"
    ));
    let missing = parse_client_frame(r#"{"t": "graph_watch", "id": "g1"}"#).unwrap_err();
    assert!(missing.message.contains("req"), "{}", missing.message);

    let summaries = vec![GraphSummary {
        id: "g1".to_string(),
        name: "plate".to_string(),
        status: "running".to_string(),
        workdir: "proj".to_string(),
        current_spec: Some("third spec".to_string()),
        current_node: Some("check-plate".to_string()),
        done: 2,
        total: 3,
        node_done: 1,
        node_total: 3,
        node_states: vec!["passed".to_string()],
        blocked: false,
        updated_at: "2026-10-28T00:00:00+00:00".to_string(),
    }];
    match parse_host_frame(&graphs_frame("h1", &summaries)) {
        Ok(HostFrame::Graphs { req, graphs }) => {
            assert_eq!(req, "h1");
            assert_eq!(graphs.len(), 1);
            assert_eq!(graphs[0].done, 2);
            assert_eq!(graphs[0].total, 3);
            assert_eq!(graphs[0].node_done, 1);
            assert_eq!(graphs[0].node_total, 3);
            assert_eq!(graphs[0].current_node.as_deref(), Some("check-plate"));
        }
        other => panic!("expected a graphs frame, got {other:?}"),
    }

    // Payloads written before the node fields existed still parse: the
    // fields are additive, defaulting to `0/0` (no bar).
    let mut legacy: serde_json::Value =
        serde_json::from_str(&graphs_frame("h1-legacy", &summaries)).unwrap();
    for row in legacy["graphs"].as_array_mut().unwrap() {
        let row = row.as_object_mut().unwrap();
        row.remove("node_done");
        row.remove("node_total");
    }
    match parse_host_frame(&legacy.to_string()) {
        Ok(HostFrame::Graphs { req, graphs }) => {
            assert_eq!(req, "h1-legacy");
            assert_eq!(graphs.len(), 1);
            assert_eq!(graphs[0].done, 2);
            assert_eq!(graphs[0].total, 3);
            assert_eq!(graphs[0].node_done, 0);
            assert_eq!(graphs[0].node_total, 0);
        }
        other => panic!("expected a graphs frame, got {other:?}"),
    }

    let document = GraphDrawing {
        format_version: 6,
        name: "plate".to_string(),
        nodes: vec![],
        edges: vec![],
        ensembles: vec![],
        infra_node: None,
    };
    let state = GraphState {
        status: "running".to_string(),
        blocked: false,
        blocker: None,
        current_spec_id: Some("s-3".to_string()),
        current_node: Some("check-plate".to_string()),
        nodes: BTreeMap::from([("check-plate".to_string(), "pass".to_string())]),
        specs: vec![],
        pending_approval: None,
        updated_at: "2026-10-28T00:00:00+00:00".to_string(),
    };
    match parse_host_frame(&graph_frame("h2", "g1", &document, &state)) {
        Ok(HostFrame::Graph {
            req,
            id,
            document,
            state,
        }) => {
            assert_eq!(req, "h2");
            assert_eq!(id, "g1");
            assert_eq!(document.name, "plate");
            assert_eq!(state.status, "running");
            assert_eq!(state.current_node.as_deref(), Some("check-plate"));
        }
        other => panic!("expected a graph frame, got {other:?}"),
    }

    match parse_host_frame(&graph_state_frame("g1", &state)) {
        Ok(HostFrame::GraphState { id, state }) => {
            assert_eq!(id, "g1");
            assert_eq!(
                state.nodes.get("check-plate").map(String::as_str),
                Some("pass")
            );
        }
        other => panic!("expected a graph_state frame, got {other:?}"),
    }
}

// ── node progress on the `graphs` rows ──────────────────────────────────

/// A bound spec plus a top-level three-node chain (`c-n1 → c-n2 → c-n3`),
/// so the shared node-progress rule has a path of length 3 to count.
fn seed_chain_graph(db: &Database, spec_status: GraphSpecStatus, graph_status: GraphStatus) {
    let mut graph = graph_row("g-chain", graph_status, "/srv/work/chain");
    if graph_status == GraphStatus::Completed {
        graph.completed_at = Some(Utc::now());
    }
    db.insert_graph(&graph).unwrap();
    db.insert_graph_spec(&spec_row(
        "s-chain",
        Some("g-chain"),
        "chain spec",
        0,
        spec_status,
    ))
    .unwrap();
    for (position, name) in ["c-n1", "c-n2", "c-n3"].iter().enumerate() {
        db.insert_graph_node(&node_row_at(
            &format!("g-chain-{name}"),
            None,
            Some("g-chain"),
            name,
            position as i64,
        ))
        .unwrap();
    }
    for (index, (from, to)) in [("c-n1", "c-n2"), ("c-n2", "c-n3")].iter().enumerate() {
        db.insert_graph_edge(&GraphEdge {
            id: format!("g-chain-e{index}"),
            spec_id: None,
            graph_id: Some("g-chain".to_string()),
            from_node: format!("g-chain-{from}"),
            to_node: format!("g-chain-{to}"),
            condition: GraphEdgeCondition::Pass,
        })
        .unwrap();
    }
}

fn pass_chain_node(db: &Database, node: &str, at: DateTime<Utc>) {
    db.insert_graph_run(&run_row(
        "g-chain",
        "s-chain",
        &format!("g-chain-{node}"),
        GraphRunStatus::Pass,
        at,
        1,
    ))
    .unwrap();
}

fn chain_summary(db: &Database) -> GraphSummary {
    let summaries = build_summaries(db).unwrap();
    assert_eq!(summaries.len(), 1, "one listed graph");
    summaries.into_iter().next().unwrap()
}

#[test]
fn graphs_row_carries_running_spec_node_progress() {
    let (db, _dir) = test_db();
    let now = Utc::now();
    seed_chain_graph(&db, GraphSpecStatus::Running, GraphStatus::Running);
    pass_chain_node(&db, "c-n1", now);

    let row = chain_summary(&db);
    assert_eq!((row.done, row.total), (0, 1), "spec counter untouched");
    assert_eq!((row.node_done, row.node_total), (1, 3));
}

#[test]
fn graphs_row_clamps_running_spec_below_total() {
    let (db, _dir) = test_db();
    let now = Utc::now();
    seed_chain_graph(&db, GraphSpecStatus::Running, GraphStatus::Running);
    for node in ["c-n1", "c-n2", "c-n3"] {
        pass_chain_node(&db, node, now);
    }

    let row = chain_summary(&db);
    assert_eq!((row.node_done, row.node_total), (2, 3));
}

#[test]
fn graphs_row_shows_empty_bar_for_next_pending_spec() {
    let (db, _dir) = test_db();
    seed_chain_graph(&db, GraphSpecStatus::Pending, GraphStatus::Running);

    let row = chain_summary(&db);
    assert_eq!((row.done, row.total), (0, 1), "spec counter untouched");
    assert_eq!((row.node_done, row.node_total), (0, 3));
}

#[test]
fn graphs_row_shows_full_bar_when_every_spec_completed() {
    let (db, _dir) = test_db();
    let now = Utc::now();
    seed_chain_graph(&db, GraphSpecStatus::Completed, GraphStatus::Completed);
    pass_chain_node(&db, "c-n1", now);

    let row = chain_summary(&db);
    assert_eq!((row.done, row.total), (1, 1), "spec counter untouched");
    assert_eq!((row.node_done, row.node_total), (3, 3));
}

#[test]
fn graphs_row_shows_no_bar_without_specs() {
    let (db, _dir) = test_db();
    let graph = graph_row("g-empty", GraphStatus::Running, "/srv/work/empty");
    db.insert_graph(&graph).unwrap();

    let row = chain_summary(&db);
    assert_eq!((row.done, row.total), (0, 0), "spec counter untouched");
    assert_eq!((row.node_done, row.node_total), (0, 0));
}

#[tokio::test]
async fn graphs_includes_awaiting_approval_and_ignores_completed_ttl() {
    let (db, _dir) = test_db();
    let now = Utc::now();
    let mut awaiting = graph_row("g-wait", GraphStatus::AwaitingApproval, "/srv/work/wait");
    // Older than COMPLETED_TTL (24h), yet still awaiting approval — must remain listed.
    awaiting.created_at = now - ChronoDuration::hours(48);
    awaiting.started_at = Some(now - ChronoDuration::hours(48));
    db.insert_graph(&awaiting).unwrap();

    let (mut client, server) = connected_client(&db).await;
    send_json(&mut client, &json!({"t": "graphs", "req": "gr-wait"})).await;
    let answer = recv_json(&mut client, "graphs").await;
    let listed = answer["graphs"].as_array().expect("graphs array");
    let found = listed
        .iter()
        .find(|g| g["id"] == "g-wait")
        .expect("awaiting_approval graph listed");
    assert_eq!(found["status"], "awaiting_approval");
    server.abort();
}

#[tokio::test]
async fn graph_watch_includes_pending_approval_when_awaiting_and_omits_otherwise() {
    let (db, _dir) = test_db();
    let now = Utc::now();
    let awaiting = graph_row("g-wait", GraphStatus::AwaitingApproval, "/srv/work/wait");
    db.insert_graph(&awaiting).unwrap();
    db.insert_graph_spec(&spec_row(
        "s-wait",
        Some("g-wait"),
        "wait spec",
        0,
        GraphSpecStatus::Running,
    ))
    .unwrap();
    let mut gate = node_row("n-gate", Some("s-wait"), None, "Approval Gate");
    gate.kind = GraphNodeKind::Approval;
    db.insert_graph_node(&gate).unwrap();
    let mut run = run_row(
        "g-wait",
        "s-wait",
        "n-gate",
        GraphRunStatus::Waiting,
        now,
        1,
    );
    run.output = Some(json!({
        "prompt": "Ready to merge?",
        "artifacts": ["summary.md"],
        "requested_at": now.to_rfc3339(),
    }));
    db.insert_graph_run(&run).unwrap();

    let running = graph_row("g-run-only", GraphStatus::Running, "/srv/work/run");
    db.insert_graph(&running).unwrap();

    let (mut client, server) = connected_client(&db).await;
    send_json(
        &mut client,
        &json!({"t": "graph_watch", "req": "w-wait", "id": "g-wait"}),
    )
    .await;
    let wait_frame = recv_json(&mut client, "graph").await;
    assert_eq!(wait_frame["state"]["status"], "awaiting_approval");
    let pending = &wait_frame["state"]["pending_approval"];
    assert_eq!(pending["run_id"], run.id);
    assert_eq!(pending["node_name"], "Approval Gate");
    assert_eq!(pending["prompt"], "Ready to merge?");
    assert_eq!(pending["artifacts"], json!(["summary.md"]));
    assert!(pending["requested_at"].as_str().is_some());

    send_json(
        &mut client,
        &json!({"t": "graph_watch", "req": "w-run", "id": "g-run-only"}),
    )
    .await;
    let run_frame = recv_json(&mut client, "graph").await;
    assert_eq!(run_frame["state"]["status"], "running");
    assert!(
        run_frame["state"].get("pending_approval").is_none(),
        "pending_approval must be omitted when not awaiting approval: {}",
        run_frame["state"]
    );
    server.abort();
}

#[test]
fn graphs_row_lists_node_states_in_path_order() {
    let (db, _dir) = test_db();
    seed_chain_graph(&db, GraphSpecStatus::Running, GraphStatus::Running);
    pass_chain_node(&db, "c-n1", Utc::now());

    let row = chain_summary(&db);
    assert_eq!(row.node_states, ["passed", "current", "pending"]);
    assert_eq!(row.node_states.len() as i64, row.node_total);
}

#[test]
fn graphs_row_lists_approval_state_for_a_graph_awaiting_approval() {
    let (db, _dir) = test_db();
    seed_chain_graph(&db, GraphSpecStatus::Running, GraphStatus::AwaitingApproval);
    pass_chain_node(&db, "c-n1", Utc::now());

    let row = chain_summary(&db);
    assert_eq!(row.node_states, ["passed", "approval", "pending"]);
}

#[test]
fn graphs_row_lists_no_node_states_without_a_path() {
    let (db, _dir) = test_db();
    let graph = graph_row("g-empty", GraphStatus::Running, "/srv/work/empty");
    db.insert_graph(&graph).unwrap();

    let row = chain_summary(&db);
    assert!(row.node_states.is_empty());
    assert_eq!(row.node_total, 0);
}

#[test]
fn graphs_list_orders_every_status_group_and_reports_updated_at() {
    let (db, _dir) = test_db();
    let now = Utc::now();
    let hours_ago = |hours: i64| now - ChronoDuration::hours(hours);
    // (id, status, created hours ago, completed hours ago)
    let rows = [
        ("c-run-old", GraphStatus::Running, 10, None),
        ("c-run-new", GraphStatus::Running, 1, None),
        ("c-await", GraphStatus::AwaitingApproval, 3, None),
        ("c-paused", GraphStatus::Paused, 2, None),
        ("c-failed", GraphStatus::Failed, 4, None),
        ("c-done", GraphStatus::Completed, 5, Some(1)),
        ("c-done-stale", GraphStatus::Completed, 31, Some(30)),
        ("c-draft", GraphStatus::Draft, 6, None),
    ];
    for (id, status, created, completed) in rows {
        let mut graph = graph_row(id, status, "/srv/work/mix");
        graph.created_at = hours_ago(created);
        graph.completed_at = completed.map(hours_ago);
        db.insert_graph(&graph).unwrap();
    }

    let summaries = build_summaries(&db).unwrap();
    let ids: Vec<&str> = summaries.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(
        ids,
        ["c-run-new", "c-await", "c-run-old", "c-paused", "c-failed", "c-done"],
        "running and awaiting first by activity, then paused, failed, completed; stale and draft absent"
    );
    let stamps: Vec<i64> = summaries
        .iter()
        .map(|row| {
            DateTime::parse_from_rfc3339(&row.updated_at)
                .unwrap()
                .timestamp()
        })
        .collect();
    let expected: Vec<i64> = [1, 3, 10, 2, 4, 1]
        .into_iter()
        .map(|hours| hours_ago(hours).timestamp())
        .collect();
    assert_eq!(stamps, expected, "updated_at is the latest activity stamp");
}
