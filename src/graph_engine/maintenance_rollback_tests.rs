//! Rollback of applied maintenance runs: exact pre-image restore, the double
//! rollback, non-applied and unknown refusals, the overlapping later-run
//! refusal and the independent later-run success.

use crate::db::intelligence::maintenance::{
    MaintenanceRunRecord, RunPreImage, RUN_APPLIED, RUN_PROPOSED, RUN_REJECTED_REVIEW,
    RUN_ROLLED_BACK,
};
use crate::db::intelligence::IntelligenceNodeInput;
use crate::db::Database;

const PROJECT: &str = "proj-a";
const NOW: i64 = 99;

fn test_db() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::new(&dir.path().join("test.db")).unwrap();
    (dir, db)
}

fn put(db: &Database, id: &str, links: &[(&str, &str)]) {
    let relations = (!links.is_empty()).then(|| {
        links
            .iter()
            .map(
                |(to, relation)| crate::db::intelligence::IntelligenceRelationInput {
                    to_node_id: to.to_string(),
                    relation: relation.to_string(),
                    weight: None,
                },
            )
            .collect()
    });
    db.upsert_intelligence_node(IntelligenceNodeInput {
        id: Some(id.to_string()),
        kind: Some("fact".to_string()),
        status: None,
        title: Some(format!("node {id}")),
        body: Some(format!("body of {id}")),
        body_replace: None,
        metadata: None,
        project_hash: Some(Some(PROJECT.to_string())),
        session_id: None,
        relations,
    })
    .unwrap();
    // Fixture nodes predate every run, so the confirm staleness check passes.
    db.set_content_touched_at_for_tests(id, 0);
}

/// Record `plan_json` as a proposed run with the given id and timestamp, then
/// apply it through the one execute path.
fn apply(db: &Database, id: &str, created_at: i64, plan_json: &str) {
    let run = MaintenanceRunRecord {
        id: id.to_string(),
        project_hash: PROJECT.to_string(),
        trigger_reason: "test".to_string(),
        status: RUN_PROPOSED.to_string(),
        plan_json: plan_json.to_string(),
        verdict: "approved".to_string(),
        review_notes: String::new(),
        diff_json: "[]".to_string(),
        pre_image_json: "[]".to_string(),
        created_at,
        rolled_back_at: None,
    };
    db.record_maintenance_run(&run).unwrap();
    db.maintenance_execute(id, NOW).unwrap();
}

fn archive(id: &str) -> String {
    format!(r#"{{"operations":[{{"op":"archive","id":"{id}","rationale":"stale"}}]}}"#)
}

/// A later run that touches `from` without archiving it (archived nodes
/// cannot be named by a plan), so it overlaps an earlier archive of `from`.
fn relate(from: &str, to: &str) -> String {
    format!(
        r#"{{"operations":[{{"op":"add_relation","from_id":"{from}","to_id":"{to}","relation":"extends","rationale":"links"}}]}}"#
    )
}

fn run(db: &Database, id: &str) -> MaintenanceRunRecord {
    db.list_maintenance_runs(PROJECT)
        .unwrap()
        .into_iter()
        .find(|run| run.id == id)
        .unwrap()
}

/// Lifecycle of each listed node (`None` when absent) and every edge row.
#[derive(Debug, PartialEq)]
struct Snapshot {
    lifecycles: Vec<(String, Option<String>)>,
    edges: Vec<(String, String, String)>,
}

fn snapshot(db: &Database, ids: &[String]) -> Snapshot {
    Snapshot {
        lifecycles: ids
            .iter()
            .map(|id| {
                let lifecycle = db.get_intelligence_node(id).unwrap().map(|n| n.lifecycle);
                (id.clone(), lifecycle)
            })
            .collect(),
        edges: db.intelligence_edges_for_tests(),
    }
}

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|id| id.to_string()).collect()
}

#[test]
fn full_run_rolls_back_to_exact_pre_image() {
    let (_dir, db) = test_db();
    put(&db, "a", &[]);
    put(&db, "b", &[]);
    put(&db, "c", &[("a", "extends")]);
    put(&db, "d", &[]);
    let before = snapshot(&db, &ids(&["a", "b", "c", "d"]));
    let plan = r#"{"operations":[
        {"op":"compact","source_ids":["a","b"],"replacement":{"kind":"fact","title":"t","body":"b"},"rationale":"r"},
        {"op":"supersede","old_id":"c","new_id":"d","rationale":"r"},
        {"op":"archive","id":"d","rationale":"r"},
        {"op":"add_relation","from_id":"d","to_id":"b","relation":"depends_on","rationale":"r"}
    ]}"#;
    apply(&db, "r1", 1, plan);
    let pre: RunPreImage = serde_json::from_str(&run(&db, "r1").pre_image_json).unwrap();
    let created = pre.created_nodes[0].clone();
    assert_eq!(
        db.get_intelligence_node("a").unwrap().unwrap().lifecycle,
        "archived"
    );
    assert_eq!(
        db.get_intelligence_node("c").unwrap().unwrap().lifecycle,
        "superseded"
    );

    db.maintenance_rollback("r1", NOW).unwrap();

    let mut all = ids(&["a", "b", "c", "d"]);
    all.push(created.clone());
    let after = snapshot(&db, &all);
    assert_eq!(after.lifecycles[..4], before.lifecycles[..]);
    assert_eq!(after.edges, before.edges, "inserted edges must be removed");
    assert_eq!(
        after.lifecycles[4],
        (created, None),
        "created node is removed"
    );
    let rolled = run(&db, "r1");
    assert_eq!(rolled.status, RUN_ROLLED_BACK);
    assert_eq!(rolled.rolled_back_at, Some(NOW));
}

#[test]
fn double_rollback_is_refused_and_changes_nothing() {
    let (_dir, db) = test_db();
    put(&db, "a", &[]);
    apply(&db, "r1", 1, &archive("a"));
    db.maintenance_rollback("r1", NOW).unwrap();
    let before = snapshot(&db, &ids(&["a"]));
    let err = db.maintenance_rollback("r1", NOW + 1).unwrap_err();
    assert!(err.to_string().contains("already rolled back"), "{err}");
    assert_eq!(snapshot(&db, &ids(&["a"])), before);
    assert_eq!(run(&db, "r1").rolled_back_at, Some(NOW));
}

#[test]
fn non_applied_and_unknown_runs_are_refused_and_changes_nothing() {
    let (_dir, db) = test_db();
    put(&db, "a", &[]);
    let rejected = MaintenanceRunRecord {
        id: "rej".to_string(),
        project_hash: PROJECT.to_string(),
        trigger_reason: "test".to_string(),
        status: RUN_REJECTED_REVIEW.to_string(),
        plan_json: archive("a"),
        verdict: "rejected".to_string(),
        review_notes: String::new(),
        diff_json: "[]".to_string(),
        pre_image_json: "{\"nodes\":[],\"created_nodes\":[],\"added_edges\":[]}".to_string(),
        created_at: 1,
        rolled_back_at: None,
    };
    db.record_maintenance_run(&rejected).unwrap();
    let before = snapshot(&db, &ids(&["a"]));
    let err = db.maintenance_rollback("rej", NOW).unwrap_err();
    assert!(err.to_string().contains("is not applied"), "{err}");
    let err = db.maintenance_rollback("missing", NOW).unwrap_err();
    assert!(err.to_string().contains("unknown maintenance run"), "{err}");
    assert_eq!(snapshot(&db, &ids(&["a"])), before);
    assert_eq!(run(&db, "rej").status, RUN_REJECTED_REVIEW);
}

#[test]
fn later_run_on_same_node_blocks_rollback_naming_it() {
    let (_dir, db) = test_db();
    put(&db, "a", &[]);
    put(&db, "b", &[]);
    apply(&db, "r1", 1, &relate("a", "b"));
    apply(&db, "r2", 2, &archive("a"));
    let before = snapshot(&db, &ids(&["a"]));
    let err = db.maintenance_rollback("r1", NOW).unwrap_err();
    assert!(err.to_string().contains("later applied run 'r2'"), "{err}");
    assert_eq!(snapshot(&db, &ids(&["a"])), before);
    assert_eq!(run(&db, "r1").status, RUN_APPLIED);
}

#[test]
fn later_run_on_disjoint_nodes_does_not_block() {
    let (_dir, db) = test_db();
    put(&db, "a", &[]);
    put(&db, "b", &[]);
    apply(&db, "r1", 1, &archive("a"));
    apply(&db, "r2", 2, &archive("b"));
    db.maintenance_rollback("r1", NOW).unwrap();
    assert_eq!(
        db.get_intelligence_node("a").unwrap().unwrap().lifecycle,
        "active"
    );
    assert_eq!(
        db.get_intelligence_node("b").unwrap().unwrap().lifecycle,
        "archived"
    );
}

#[test]
fn later_run_rolled_back_first_does_not_block() {
    let (_dir, db) = test_db();
    put(&db, "a", &[]);
    put(&db, "b", &[]);
    apply(&db, "r1", 1, &relate("a", "b"));
    apply(&db, "r2", 2, &archive("a"));
    db.maintenance_rollback("r2", NOW).unwrap();
    db.maintenance_rollback("r1", NOW).unwrap();
    assert_eq!(
        db.get_intelligence_node("a").unwrap().unwrap().lifecycle,
        "active"
    );
}

#[test]
fn legacy_edge_without_id_rolls_back_by_its_key() {
    let (_dir, db) = test_db();
    put(&db, "a", &[]);
    put(&db, "b", &[("a", "extends")]);
    let legacy = r#"{"nodes":[],"created_nodes":[],"added_edges":[{"from":"b","to":"a","relation":"extends"}]}"#;
    let applied = MaintenanceRunRecord {
        id: "legacy".to_string(),
        project_hash: PROJECT.to_string(),
        trigger_reason: "test".to_string(),
        status: RUN_APPLIED.to_string(),
        plan_json: archive("a"),
        verdict: "approved".to_string(),
        review_notes: String::new(),
        diff_json: "[]".to_string(),
        pre_image_json: legacy.to_string(),
        created_at: 1,
        rolled_back_at: None,
    };
    db.record_maintenance_run(&applied).unwrap();
    assert_eq!(db.intelligence_edges_for_tests().len(), 1);
    db.maintenance_rollback("legacy", NOW).unwrap();
    assert!(db.intelligence_edges_for_tests().is_empty());
}
