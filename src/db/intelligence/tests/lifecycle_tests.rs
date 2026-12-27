//! Lifecycle tests: default hiding, explicit inclusion, restore, the self,
//! cycle and cross-project guards, and that no lifecycle operation and no
//! maintenance pass deletes a row.
use super::*;
use crate::domain::canopy_config::CanopyConfig;
use crate::graph_engine::maintenance::{run_maintenance, MaintenanceRunner};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

/// A planner that proposes nothing, so the run can only record its state.
fn empty_plan_runner() -> MaintenanceRunner {
    Arc::new(|_platform: String, _model: String, _prompt: String| {
        Box::pin(async { Ok(String::new()) })
            as Pin<Box<dyn Future<Output = anyhow::Result<String>> + Send>>
    })
}

/// Insert a fact in `project` that links to each `(target, relation)` pair.
/// Targets must already exist.
fn put(db: &Database, id: &str, project: &str, links: &[(&str, &str)]) -> String {
    let relations = (!links.is_empty()).then(|| {
        links
            .iter()
            .map(|(to, relation)| IntelligenceRelationInput {
                to_node_id: to.to_string(),
                relation: relation.to_string(),
                weight: None,
            })
            .collect()
    });
    db.upsert_intelligence_node(IntelligenceNodeInput {
        id: Some(id.to_string()),
        kind: Some("fact".to_string()),
        status: None,
        title: Some(format!("zephyr {id}")),
        body: Some("zephyr body".to_string()),
        body_replace: None,
        metadata: None,
        project_hash: Some(Some(project.to_string())),
        session_id: None,
        relations,
    })
    .unwrap();
    id.to_string()
}

/// Ids of the `fact` nodes that match `zephyr`, sorted, with or without inactive ones.
fn search_ids(db: &Database, include_inactive: bool) -> Vec<String> {
    let mut ids: Vec<String> = db
        .search_intelligence_nodes_with("zephyr", Some("fact"), 50, include_inactive)
        .unwrap()
        .results
        .into_iter()
        .map(|node| node.id)
        .collect();
    ids.sort();
    ids
}

fn node_count(db: &Database) -> usize {
    db.list_intelligence_nodes_with(None, 1000, true)
        .unwrap()
        .len()
}

fn edge_count(db: &Database) -> i64 {
    let conn = db.conn.lock().unwrap();
    conn.query_row("SELECT COUNT(*) FROM intelligence_edges", [], |row| {
        row.get(0)
    })
    .unwrap()
}

fn lifecycle_of(db: &Database, id: &str) -> String {
    db.get_intelligence_node(id).unwrap().unwrap().lifecycle
}

#[test]
fn new_nodes_default_to_active_and_migration_is_idempotent() {
    let db = test_db();
    put(&db, "n1", "p1", &[]);
    assert_eq!(lifecycle_of(&db, "n1"), "active");
    {
        let conn = db.conn.lock().unwrap();
        Database::migrate_intelligence_nodes_lifecycle_column(&conn).unwrap();
        Database::migrate_intelligence_nodes_lifecycle_column(&conn).unwrap();
    }
    assert_eq!(lifecycle_of(&db, "n1"), "active");
}

#[test]
fn default_reads_hide_archived_and_superseded_nodes() {
    let db = test_db();
    put(&db, "t1", "p1", &[]);
    put(&db, "old", "p1", &[]);
    put(&db, "arch", "p1", &[]);
    put(
        &db,
        "root",
        "p1",
        &[("arch", "depends_on"), ("t1", "depends_on")],
    );
    db.archive_intelligence_node("arch").unwrap();
    db.supersede_intelligence_node("old", "t1").unwrap();

    assert_eq!(search_ids(&db, false), vec!["root", "t1"]);
    assert_eq!(search_ids(&db, true), vec!["arch", "old", "root", "t1"]);

    let listed: Vec<String> = db
        .list_intelligence_nodes(Some("fact"), 50)
        .unwrap()
        .into_iter()
        .map(|node| node.id)
        .collect();
    assert!(!listed.contains(&"arch".to_string()));
    assert!(!listed.contains(&"old".to_string()));

    let project: Vec<String> = db
        .list_project_knowledge("p1", None, 50)
        .unwrap()
        .into_iter()
        .map(|node| node.id)
        .collect();
    assert!(!project.contains(&"old".to_string()));
    assert!(project.contains(&"t1".to_string()));

    let walk = db.walk_intelligence_graph("root", 1).unwrap().unwrap();
    let walked: Vec<&str> = walk.nodes.iter().map(|n| n.id.as_str()).collect();
    assert!(walked.contains(&"t1"));
    assert!(
        !walked.contains(&"arch"),
        "archived neighbour leaked into walk"
    );
    assert_eq!(
        walk.edges.len(),
        1,
        "edge to a hidden node must not be walked"
    );

    let full = db
        .walk_intelligence_graph_with("root", 1, true)
        .unwrap()
        .unwrap();
    assert!(full.nodes.iter().any(|n| n.id == "arch"));
    assert_eq!(full.edges.len(), 2);
}

#[test]
fn included_inactive_nodes_carry_state_and_replacement() {
    let db = test_db();
    put(&db, "t1", "p1", &[]);
    put(&db, "old", "p1", &[]);
    db.supersede_intelligence_node("old", "t1").unwrap();

    let found = db
        .search_intelligence_nodes_with("zephyr", Some("fact"), 10, true)
        .unwrap()
        .results;
    let old = found.iter().find(|n| n.id == "old").unwrap();
    assert_eq!(old.lifecycle, "superseded");
    assert_eq!(
        db.intelligence_superseded_by("old").unwrap().as_deref(),
        Some("t1")
    );
    let replacement = found.iter().find(|n| n.id == "t1").unwrap();
    assert_eq!(replacement.lifecycle, "active");
    assert_eq!(db.intelligence_superseded_by("t1").unwrap(), None);
}

#[test]
fn restore_returns_a_node_to_active_and_keeps_history() {
    let db = test_db();
    put(&db, "a", "p1", &[]);
    put(&db, "b", "p1", &[]);
    db.archive_intelligence_node("a").unwrap();
    assert_eq!(search_ids(&db, false), vec!["b"]);
    assert!(db.restore_intelligence_node("a").unwrap());
    assert_eq!(lifecycle_of(&db, "a"), "active");
    assert_eq!(search_ids(&db, false), vec!["a", "b"]);

    db.supersede_intelligence_node("a", "b").unwrap();
    let edges_before = edge_count(&db);
    assert!(db.restore_intelligence_node("a").unwrap());
    assert_eq!(lifecycle_of(&db, "a"), "active");
    assert_eq!(search_ids(&db, false), vec!["a", "b"]);
    assert_eq!(
        edge_count(&db),
        edges_before,
        "restore must keep the superseded_by history"
    );
}

#[test]
fn direct_lifecycle_write_cannot_set_superseded_without_a_replacement() {
    let db = test_db();
    put(&db, "a", "p1", &[]);
    let err = db
        .set_intelligence_lifecycle("a", "superseded")
        .unwrap_err();
    assert!(
        err.to_string().contains("supersede operation"),
        "got: {err}"
    );
    assert_eq!(lifecycle_of(&db, "a"), "active");
}

#[test]
fn restore_of_a_missing_node_reports_false() {
    let db = test_db();
    assert!(!db.restore_intelligence_node("nope").unwrap());
    assert!(!db.archive_intelligence_node("nope").unwrap());
}

#[test]
fn supersede_rejects_a_self_reference() {
    let db = test_db();
    put(&db, "a", "p1", &[]);
    let err = db.supersede_intelligence_node("a", "a").unwrap_err();
    assert!(err.to_string().contains("itself"), "got: {err}");
    assert_eq!(lifecycle_of(&db, "a"), "active");
}

#[test]
fn supersede_rejects_a_two_node_cycle() {
    let db = test_db();
    put(&db, "a", "p1", &[]);
    put(&db, "b", "p1", &[]);
    db.supersede_intelligence_node("a", "b").unwrap();
    let err = db.supersede_intelligence_node("b", "a").unwrap_err();
    assert!(err.to_string().contains("cycle"), "got: {err}");
    assert_eq!(lifecycle_of(&db, "b"), "active");
    assert_eq!(edge_count(&db), 1, "a rejected supersede writes no edge");
}

#[test]
fn supersede_rejects_a_longer_cycle() {
    let db = test_db();
    put(&db, "a", "p1", &[]);
    put(&db, "b", "p1", &[]);
    put(&db, "c", "p1", &[]);
    db.supersede_intelligence_node("a", "b").unwrap();
    db.supersede_intelligence_node("b", "c").unwrap();
    assert!(db.supersede_intelligence_node("c", "a").is_err());
    assert_eq!(lifecycle_of(&db, "c"), "active");
}

#[test]
fn supersede_rejects_a_replacement_in_another_project() {
    let db = test_db();
    put(&db, "a", "p1", &[]);
    put(&db, "c", "p2", &[]);
    let err = db.supersede_intelligence_node("a", "c").unwrap_err();
    assert!(err.to_string().contains("different project"), "got: {err}");
    assert_eq!(lifecycle_of(&db, "a"), "active");
    assert_eq!(edge_count(&db), 0);
}

#[test]
fn supersede_rejects_a_missing_node() {
    let db = test_db();
    put(&db, "a", "p1", &[]);
    assert!(db.supersede_intelligence_node("nope", "a").is_err());
    assert!(db.supersede_intelligence_node("a", "nope").is_err());
    assert_eq!(lifecycle_of(&db, "a"), "active");
}

#[test]
fn generic_upsert_cannot_write_superseded_by() {
    let db = test_db();
    put(&db, "a", "p1", &[]);
    put(&db, "b", "p1", &[]);
    let err = db
        .upsert_intelligence_node(IntelligenceNodeInput {
            id: Some("a".to_string()),
            kind: None,
            status: None,
            title: None,
            body: None,
            body_replace: None,
            metadata: None,
            project_hash: None,
            session_id: None,
            relations: Some(vec![IntelligenceRelationInput {
                to_node_id: "b".to_string(),
                relation: "superseded_by".to_string(),
                weight: None,
            }]),
        })
        .unwrap_err();
    assert!(
        err.to_string().contains("supersede operation"),
        "got: {err}"
    );
    assert_eq!(lifecycle_of(&db, "a"), "active");
}

#[tokio::test]
async fn no_lifecycle_operation_or_maintenance_pass_deletes_a_row() {
    let db = test_db();
    put(&db, "a", "p1", &[]);
    put(&db, "b", "p1", &[]);
    put(&db, "c", "p1", &[("a", "depends_on")]);
    let nodes_before = node_count(&db);
    let edges_before = edge_count(&db);

    db.archive_intelligence_node("a").unwrap();
    db.supersede_intelligence_node("b", "c").unwrap();
    db.restore_intelligence_node("a").unwrap();
    db.restore_intelligence_node("b").unwrap();
    assert_eq!(node_count(&db), nodes_before);
    assert_eq!(edge_count(&db), edges_before + 1);

    let cfg = CanopyConfig::default();
    let runner = empty_plan_runner();
    run_maintenance(&db, &cfg, &runner, "p1", "test")
        .await
        .unwrap();
    assert_eq!(
        node_count(&db),
        nodes_before,
        "maintenance pass removed a node"
    );
}
