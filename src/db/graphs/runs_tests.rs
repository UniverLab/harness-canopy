//! `latest_graph_run_at` answers from two index lookups and agrees with the
//! `MAX(COALESCE(completed_at, started_at))` it replaces.

use super::run_sql::{LAST_GRAPH_RUN_SUMMARY_SQL, LATEST_GRAPH_RUN_COMPLETED_SQL};
use crate::db::Database;
use tempfile::tempdir;

fn test_db() -> (Database, tempfile::TempDir) {
    let dir = tempdir().unwrap();
    let db = Database::new(&dir.path().join("test.db")).unwrap();
    (db, dir)
}

/// One run row. Foreign keys are switched off for this batch so the rows
/// need no spec or node; the columns the lookups read are all real.
fn insert_run(db: &Database, graph_id: &str, run_id: &str, started: i64, completed: Option<i64>) {
    let completed = completed.map_or("NULL".to_string(), |at| at.to_string());
    db.exec_test_sql(&format!(
        "PRAGMA foreign_keys=OFF;
         INSERT INTO graph_runs (id, graph_id, spec_id, node_id, status, started_at, completed_at)
         VALUES ('{run_id}', '{graph_id}', 's', 'n', 'running', {started}, {completed});"
    ))
    .unwrap();
}

/// The aggregate `latest_graph_run_at` replaces, read straight from SQL.
fn coalesce_max(db: &Database, graph_id: &str) -> Option<i64> {
    let conn = db.conn.lock_read().unwrap();
    conn.query_row(
        "SELECT MAX(COALESCE(completed_at, started_at)) FROM graph_runs WHERE graph_id = ?1",
        [graph_id],
        |row| row.get(0),
    )
    .unwrap()
}

fn latest_secs(db: &Database, graph_id: &str) -> Option<i64> {
    db.latest_graph_run_at(graph_id)
        .unwrap()
        .map(|at| at.timestamp())
}

#[test]
fn latest_graph_run_at_matches_coalesce_max_in_every_case() {
    let (db, _dir) = test_db();
    // A run that started first and finished last: the latest is its finish.
    insert_run(&db, "g-first-last", "a1", 100, Some(500));
    insert_run(&db, "g-first-last", "a2", 200, Some(300));
    // A run still in flight beside a finished one: its start is the latest.
    insert_run(&db, "g-in-flight", "b1", 100, Some(150));
    insert_run(&db, "g-in-flight", "b2", 400, None);
    // Every run in flight: no completed_at at all, so the latest is a start.
    insert_run(&db, "g-all-in-flight", "c1", 120, None);
    insert_run(&db, "g-all-in-flight", "c2", 260, None);
    // Every run completed.
    insert_run(&db, "g-all-done", "d1", 10, Some(20));
    insert_run(&db, "g-all-done", "d2", 30, Some(90));

    for graph in [
        "g-first-last",
        "g-in-flight",
        "g-all-in-flight",
        "g-all-done",
    ] {
        assert_eq!(
            latest_secs(&db, graph),
            coalesce_max(&db, graph),
            "graph {graph}"
        );
    }
    assert_eq!(latest_secs(&db, "g-first-last"), Some(500));
    assert_eq!(latest_secs(&db, "g-in-flight"), Some(400));
    assert_eq!(latest_secs(&db, "g-all-in-flight"), Some(260));
    assert_eq!(latest_secs(&db, "g-all-done"), Some(90));
}

#[test]
fn latest_graph_run_at_is_none_for_a_graph_without_runs() {
    let (db, _dir) = test_db();
    insert_run(&db, "g-other", "e1", 50, Some(60));
    assert_eq!(latest_secs(&db, "g-empty"), None);
    assert_eq!(coalesce_max(&db, "g-empty"), None);
}

/// The query plan of `sql` as SQLite reports it, one detail line per step.
fn plan_details(db: &Database, sql: &str, graph_id: &str) -> Vec<String> {
    let conn = db.conn.lock_read().unwrap();
    let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    stmt.query_map([graph_id], |row| row.get::<_, String>(3))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn latest_graph_run_at_lookups_use_an_index_not_a_scan() {
    let (db, _dir) = test_db();
    insert_run(&db, "g-plan", "p1", 10, Some(20));
    let lookups = [
        (
            "SELECT MAX(started_at) FROM graph_runs WHERE graph_id = ?1",
            "idx_graph_runs_graph_started",
        ),
        (
            LATEST_GRAPH_RUN_COMPLETED_SQL,
            "idx_graph_runs_graph_completed",
        ),
    ];
    for (sql, index) in lookups {
        let details = plan_details(&db, sql, "g-plan");
        assert!(
            details.iter().any(|d| d.contains(index)),
            "{sql} should use {index}, plan was {details:?}"
        );
        assert!(
            details.iter().all(|d| !d.starts_with("SCAN graph_runs")),
            "{sql} must not scan graph_runs, plan was {details:?}"
        );
    }
}

#[test]
fn last_graph_run_summary_reaches_its_row_through_the_started_index() {
    let (db, _dir) = test_db();
    insert_run(&db, "g-summary", "s1", 10, Some(20));
    let details = plan_details(&db, LAST_GRAPH_RUN_SUMMARY_SQL, "g-summary");
    assert!(
        details
            .iter()
            .any(|d| d.contains("idx_graph_runs_graph_started")),
        "summary should use idx_graph_runs_graph_started, plan was {details:?}"
    );
    assert!(
        details
            .iter()
            .all(|d| !d.contains("idx_graph_runs_graph_completed")),
        "summary must not use the completed-at index, plan was {details:?}"
    );
}

/// The SQL text of the completed-at index as currently stored.
fn completed_index_sql(db: &Database) -> String {
    let conn = db.conn.lock_read().unwrap();
    conn.query_row(
        "SELECT sql FROM sqlite_master WHERE type='index' AND name='idx_graph_runs_graph_completed'",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

#[test]
fn reopening_replaces_a_non_partial_completed_index_and_keeps_the_partial_one() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("test.db");
    {
        let db = Database::new(&path).unwrap();
        db.exec_test_sql(
            "DROP INDEX idx_graph_runs_graph_completed;
             CREATE INDEX idx_graph_runs_graph_completed ON graph_runs(graph_id, completed_at);",
        )
        .unwrap();
    }
    let db = Database::new(&path).unwrap();
    let first = completed_index_sql(&db);
    assert!(
        first.to_ascii_lowercase().contains("where"),
        "reopen should leave a partial index, got {first}"
    );
    drop(db);
    let db = Database::new(&path).unwrap();
    assert_eq!(completed_index_sql(&db), first);
}
