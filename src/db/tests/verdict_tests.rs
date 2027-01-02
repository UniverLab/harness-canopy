//! Verdict wakeups: a waiter parked on `verdict_notified` wakes the moment
//! a verdict is filed through any clone of the same handle — and only for a
//! real verdict (`Pass`/`Fail`), never for a still-`Running` row or an
//! `Interrupted` stop.
use super::*;
use std::time::Duration as StdDuration;

/// A graph + spec + node + run row with the run `Running`.
fn insert_running_run(db: &Database, tag: &str) -> String {
    let graph_id = format!("graph-verdict-{tag}");
    let spec_id = format!("spec-verdict-{tag}");
    let node_id = format!("node-verdict-{tag}");
    let run_id = format!("run-verdict-{tag}");
    let mut graph = sample_graph(&graph_id);
    graph.name = format!("Verdict {tag}");
    db.insert_graph(&graph).unwrap();
    db.insert_graph_spec(&sample_graph_spec(&graph_id, &spec_id, 1))
        .unwrap();
    db.insert_graph_node(&sample_graph_node(&spec_id, &node_id, 1))
        .unwrap();
    let now = Utc::now();
    db.insert_graph_run(&GraphNodeRun {
        id: run_id.clone(),
        graph_id,
        spec_id,
        node_id,
        status: GraphRunStatus::Running,
        input: None,
        output: None,
        started_at: now,
        completed_at: None,
        iteration: 1,
        pid: None,
        boot_id: Some("boot-test".to_string()),
        session_id: None,
        executed_platform: None,
        executed_model: None,
    })
    .unwrap();
    run_id
}

/// A `Pass` filed through a clone of the same handle wakes a parked waiter.
#[tokio::test]
async fn pass_filed_through_a_clone_wakes_a_parked_waiter() {
    let db = test_db();
    let run_id = insert_running_run(&db, "pass");
    let notified = db.verdict_notified();
    tokio::pin!(notified);
    notified.as_mut().enable();

    db.clone()
        .update_graph_run_result(&run_id, GraphRunStatus::Pass, None, None)
        .unwrap();

    tokio::time::timeout(StdDuration::from_secs(5), &mut notified)
        .await
        .expect("a filed Pass must wake the waiter at once");
    assert_eq!(
        db.get_graph_run(&run_id).unwrap().unwrap().status,
        GraphRunStatus::Pass
    );
}

/// A `Fail` filed through a clone of the same handle wakes a parked waiter.
#[tokio::test]
async fn fail_filed_through_a_clone_wakes_a_parked_waiter() {
    let db = test_db();
    let run_id = insert_running_run(&db, "fail");
    let notified = db.verdict_notified();
    tokio::pin!(notified);
    notified.as_mut().enable();

    db.clone()
        .update_graph_run_result(&run_id, GraphRunStatus::Fail, None, None)
        .unwrap();

    tokio::time::timeout(StdDuration::from_secs(5), &mut notified)
        .await
        .expect("a filed Fail must wake the waiter at once");
    assert_eq!(
        db.get_graph_run(&run_id).unwrap().unwrap().status,
        GraphRunStatus::Fail
    );
}

/// `Interrupted` (operator stop) carries no verdict and wakes nobody.
#[tokio::test]
async fn interrupt_wakes_no_waiter() {
    let db = test_db();
    let run_id = insert_running_run(&db, "interrupted");
    let notified = db.verdict_notified();
    tokio::pin!(notified);
    notified.as_mut().enable();

    assert!(db.interrupt_graph_run(&run_id, "operator stop").unwrap());

    assert!(
        tokio::time::timeout(StdDuration::from_millis(200), &mut notified)
            .await
            .is_err(),
        "an interrupt is not a verdict and must not wake the waiter"
    );
}

/// A run still `Running` (no write at all) leaves the waiter parked.
#[tokio::test]
async fn running_row_wakes_no_waiter() {
    let db = test_db();
    let _run_id = insert_running_run(&db, "running");
    let notified = db.verdict_notified();
    tokio::pin!(notified);
    notified.as_mut().enable();

    assert!(
        tokio::time::timeout(StdDuration::from_millis(200), &mut notified)
            .await
            .is_err(),
        "a parked waiter must stay parked while no verdict is filed"
    );
}
