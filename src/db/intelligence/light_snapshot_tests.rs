//! Tests for the pinned light-scope ordering: stable order until a refresh,
//! and skipping of nodes that are no longer active.
use tempfile::TempDir;

use crate::db::intelligence::telemetry::QueryEvent;
use crate::db::intelligence::{IntelligenceNodeInput, IntelligenceNodeRecord};
use crate::db::Database;

const DAY: i64 = 86_400;
const NOW: i64 = 200 * DAY;

fn fresh_db() -> (TempDir, Database) {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::new(&dir.path().join("light.db")).unwrap();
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

fn hit(db: &Database, id: &str, times: usize) {
    for _ in 0..times {
        let event = QueryEvent {
            project_hash: "proj".to_string(),
            tool: "intelligence_search".to_string(),
            query_text: "q".to_string(),
            seed_nodes: Vec::new(),
            visited_nodes: vec![id.to_string()],
            traversed_edges: Vec::new(),
            hit_count: 1,
        };
        db.record_query_event(&event, NOW).unwrap();
    }
}

fn pinned_ids(db: &Database) -> Vec<String> {
    db.list_pinned_light_knowledge("proj", 20, NOW)
        .unwrap()
        .into_iter()
        .map(|node: IntelligenceNodeRecord| node.id)
        .collect()
}

#[test]
fn first_read_computes_and_stores_a_snapshot_ranked_by_hits() {
    let (_dir, db) = fresh_db();
    add_node(&db, "a", NOW - DAY);
    add_node(&db, "b", NOW - 2 * DAY);
    hit(&db, "b", 3);
    assert_eq!(pinned_ids(&db), vec!["b", "a"]);
}

#[test]
fn order_is_frozen_across_new_hits_until_a_refresh() {
    let (_dir, db) = fresh_db();
    add_node(&db, "a", NOW - DAY);
    add_node(&db, "b", NOW - 2 * DAY);
    hit(&db, "b", 3);
    assert_eq!(db.refresh_light_snapshot("proj", NOW).unwrap(), 2);
    assert_eq!(pinned_ids(&db), vec!["b", "a"]);

    hit(&db, "a", 10);
    assert_eq!(
        pinned_ids(&db),
        vec!["b", "a"],
        "new queries must not reorder"
    );

    db.refresh_light_snapshot("proj", NOW).unwrap();
    assert_eq!(pinned_ids(&db), vec!["a", "b"], "a refresh re-ranks");
}

#[test]
fn inactive_pinned_node_is_skipped_and_the_rest_keep_their_order() {
    let (_dir, db) = fresh_db();
    add_node(&db, "a", NOW - DAY);
    add_node(&db, "b", NOW - 2 * DAY);
    add_node(&db, "c", NOW - 3 * DAY);
    db.refresh_light_snapshot("proj", NOW).unwrap();
    assert_eq!(pinned_ids(&db), vec!["a", "b", "c"]);

    assert!(db.archive_intelligence_node("b").unwrap());
    assert_eq!(pinned_ids(&db), vec!["a", "c"]);
}
