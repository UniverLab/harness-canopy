//! Tests for query telemetry: recording, the 30-day purge, co-access and
//! dead-node detection in the digest.
use tempfile::TempDir;

use super::telemetry::{QueryEvent, QUERY_RETENTION_DAYS};
use crate::db::intelligence::IntelligenceNodeInput;
use crate::db::Database;

const DAY: i64 = 86_400;
const NOW: i64 = 200 * DAY;

fn fresh_db() -> (TempDir, Database) {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::new(&dir.path().join("telemetry.db")).unwrap();
    (dir, db)
}

fn add_node(db: &Database, id: &str, updated_at: i64) {
    db.upsert_intelligence_node(IntelligenceNodeInput {
        id: Some(id.to_string()),
        kind: Some("fact".to_string()),
        status: None,
        title: Some(format!("Node {id}")),
        body: Some("body".to_string()),
        body_replace: None,
        project_hash: Some(Some("proj".to_string())),
        session_id: None,
        metadata: None,
        relations: None,
    })
    .unwrap();
    db.conn
        .lock()
        .unwrap()
        .execute(
            "UPDATE intelligence_nodes SET updated_at = ?1 WHERE id = ?2",
            rusqlite::params![updated_at, id],
        )
        .unwrap();
}

fn search_event(visited: &[&str]) -> QueryEvent {
    QueryEvent {
        project_hash: "proj".to_string(),
        tool: "intelligence_search".to_string(),
        query_text: "q".to_string(),
        seed_nodes: Vec::new(),
        visited_nodes: visited.iter().map(|s| s.to_string()).collect(),
        traversed_edges: Vec::new(),
        hit_count: visited.len(),
    }
}

fn event_count(db: &Database) -> i64 {
    db.conn
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM intelligence_query_events", [], |r| {
            r.get(0)
        })
        .unwrap()
}

#[test]
fn each_recorded_event_writes_one_row_with_its_fields() {
    let (_dir, db) = fresh_db();
    let event = search_event(&["a", "b"]);
    db.record_query_event(&event, NOW).unwrap();
    assert_eq!(event_count(&db), 1);
    let (tool, hits, visited): (String, i64, String) = db
        .conn
        .lock()
        .unwrap()
        .query_row(
            "SELECT tool, hit_count, visited_nodes FROM intelligence_query_events",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(tool, "intelligence_search");
    assert_eq!(hits, 2);
    assert_eq!(visited, r#"["a","b"]"#);
}

#[test]
fn purge_keeps_29_day_old_events_and_drops_31_day_old_events() {
    let (_dir, db) = fresh_db();
    assert_eq!(QUERY_RETENTION_DAYS, 30);
    db.record_query_event(&search_event(&["a"]), NOW - 29 * DAY)
        .unwrap();
    db.record_query_event(&search_event(&["b"]), NOW - 31 * DAY)
        .unwrap();
    assert_eq!(db.purge_query_events(NOW).unwrap(), 1);
    assert_eq!(event_count(&db), 1);
    let kept: String = db
        .conn
        .lock()
        .unwrap()
        .query_row(
            "SELECT visited_nodes FROM intelligence_query_events",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kept, r#"["a"]"#, "only the 29-day-old event survives");
}

#[test]
fn co_access_needs_three_distinct_queries_and_no_direct_edge() {
    let (_dir, db) = fresh_db();
    for _ in 0..2 {
        db.record_query_event(&search_event(&["a", "b"]), NOW)
            .unwrap();
    }
    let two = db.telemetry_digest("proj", NOW).unwrap();
    assert!(two.co_access.is_empty(), "two queries are not enough");

    db.record_query_event(&search_event(&["a", "b"]), NOW)
        .unwrap();
    let three = db.telemetry_digest("proj", NOW).unwrap();
    assert_eq!(three.co_access.len(), 1);
    assert_eq!(
        (
            three.co_access[0].first.as_str(),
            three.co_access[0].second.as_str()
        ),
        ("a", "b")
    );
    assert_eq!(three.co_access[0].queries, 3);

    add_node(&db, "a", NOW);
    add_node(&db, "b", NOW);
    db.conn
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO intelligence_edges (from_node_id, to_node_id, relation, weight, created_at)
             VALUES ('b', 'a', 'extends', 1.0, 0)",
            [],
        )
        .unwrap();
    let linked = db.telemetry_digest("proj", NOW).unwrap();
    assert!(
        linked.co_access.is_empty(),
        "a direct edge in either direction excludes the pair"
    );
}

#[test]
fn digest_lists_active_nodes_without_a_recent_hit_as_dead() {
    let (_dir, db) = fresh_db();
    add_node(&db, "old", NOW - 40 * DAY);
    add_node(&db, "hit", NOW - 40 * DAY);
    add_node(&db, "fresh", NOW - DAY);
    db.record_query_event(&search_event(&["hit"]), NOW).unwrap();
    let digest = db.telemetry_digest("proj", NOW).unwrap();
    assert_eq!(digest.dead_nodes, vec!["old".to_string()]);
    assert_eq!(digest.top_queried[0].node_id, "hit");
    assert_eq!(digest.top_queried[0].hits, 1);
}
