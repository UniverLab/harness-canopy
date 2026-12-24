//! Tests for the query recorder: each read helper writes exactly one event
//! with the fields and hit count the response carried.
use super::*;
use crate::db::intelligence::{
    IntelligenceEdgeRecord, IntelligenceGraphWalk, IntelligenceNodeRecord,
};

fn fresh_db() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::new(&dir.path().join("intel.db")).unwrap();
    (dir, db)
}

fn node(id: &str, project: Option<&str>) -> IntelligenceNodeRecord {
    IntelligenceNodeRecord {
        id: id.to_string(),
        kind: "fact".to_string(),
        status: "noted".to_string(),
        lifecycle: "active".to_string(),
        title: format!("Node {id}"),
        body: "body".to_string(),
        metadata: None,
        project_hash: project.map(str::to_string),
        session_id: None,
        created_at: 0,
        updated_at: 0,
    }
}

/// The single stored event; asserts that exactly one row was written.
fn only_event(db: &Database) -> QueryEvent {
    let mut events = db.stored_query_events_for_tests().unwrap();
    assert_eq!(events.len(), 1, "exactly one event per read");
    events.remove(0)
}

#[test]
fn search_records_one_event_with_its_results_as_hits() {
    let (_dir, db) = fresh_db();
    let results = vec![node("a", Some("p")), node("b", Some("p"))];
    record_search(&db, "p", "needle", &results);
    let event = only_event(&db);
    assert_eq!(event.tool, "intelligence_search");
    assert_eq!(event.project_hash, "p");
    assert_eq!(event.query_text, "needle");
    assert_eq!(event.visited_nodes, vec!["a", "b"]);
    assert_eq!(event.hit_count, 2);
}

#[test]
fn get_context_records_root_and_traversed_rows_under_the_scope() {
    let (_dir, db) = fresh_db();
    let generic = vec![node("s", None)];
    let project_rows = vec![(node("a", Some("p")), "p".to_string(), None)];
    record_context(&db, Some("p"), "light", &generic, &project_rows);
    let event = only_event(&db);
    assert_eq!(event.tool, "intelligence_get_context");
    assert_eq!(event.query_text, "light");
    assert_eq!(event.visited_nodes, vec!["s", "a"]);
    assert_eq!(event.hit_count, 2);
}

#[test]
fn graph_walk_records_nodes_and_traversed_edges() {
    let (_dir, db) = fresh_db();
    let root = node("root", Some("p"));
    let graph = IntelligenceGraphWalk {
        root: root.clone(),
        nodes: vec![root, node("x", Some("p"))],
        edges: vec![IntelligenceEdgeRecord {
            id: 1,
            from_node_id: "root".to_string(),
            to_node_id: "x".to_string(),
            relation: "extends".to_string(),
            weight: 1.0,
            created_at: 0,
        }],
    };
    record_walk(&db, &graph);
    let event = only_event(&db);
    assert_eq!(event.tool, "intelligence_admin walk");
    assert_eq!(event.visited_nodes, vec!["root", "x"]);
    assert_eq!(event.traversed_edges, vec!["root>extends>x"]);
    assert_eq!(event.hit_count, 2);
}
