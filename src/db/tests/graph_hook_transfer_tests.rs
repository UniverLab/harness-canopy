use super::hooks_tests::{graph_with_hooks, hook_fixture};
use super::*;
use crate::db::graphs::HookRetarget;
use crate::domain::graphs::{GraphCompletionHook, GraphHookEvent};
use std::collections::BTreeMap;

/// An interactive hook that names a session by name only.
fn named_hook(name: &str) -> GraphCompletionHook {
    GraphCompletionHook {
        platform: None,
        target_session_name: Some(name.to_string()),
        ..hook_fixture("unused", "ping")
    }
}

/// An interactive hook that names a session by id only.
fn id_hook(session_id: &str) -> GraphCompletionHook {
    GraphCompletionHook {
        platform: None,
        target_session_id: Some(session_id.to_string()),
        ..hook_fixture("unused", "ping")
    }
}

fn names_of(
    db: &Database,
    graph: &str,
    event: GraphHookEvent,
) -> Vec<(Option<String>, Option<String>)> {
    db.get_graph(graph)
        .unwrap()
        .unwrap()
        .hooks
        .get(&event)
        .map(|list| {
            list.iter()
                .map(|h| (h.target_session_name.clone(), h.target_session_id.clone()))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn transfer_retargets_only_name_matched_hooks() {
    let db = test_db();
    let mut hooks = BTreeMap::new();
    hooks.insert(
        GraphHookEvent::OnCompleted,
        vec![
            named_hook("outgoing"),
            id_hook("outgoing-id"),
            named_hook("bystander"),
        ],
    );
    hooks.insert(GraphHookEvent::OnFailed, vec![named_hook("bystander")]);
    db.insert_graph(&graph_with_hooks("g1", hooks)).unwrap();

    let changes = db
        .retarget_session_name_hooks("outgoing", "incoming")
        .unwrap();

    assert_eq!(
        changes,
        vec![HookRetarget {
            graph_id: "g1".to_string(),
            event: GraphHookEvent::OnCompleted,
            index: 0,
        }]
    );
    assert_eq!(
        names_of(&db, "g1", GraphHookEvent::OnCompleted),
        vec![
            (Some("incoming".to_string()), None),
            (None, Some("outgoing-id".to_string())),
            (Some("bystander".to_string()), None),
        ],
        "id-targeted and other-name hooks must stay as they were"
    );
    assert_eq!(
        names_of(&db, "g1", GraphHookEvent::OnFailed),
        vec![(Some("bystander".to_string()), None)]
    );
}

#[test]
fn transfer_covers_every_graph_and_event() {
    let db = test_db();
    let mut first = BTreeMap::new();
    first.insert(
        GraphHookEvent::OnBlocked,
        vec![named_hook("bystander"), named_hook("outgoing")],
    );
    db.insert_graph(&graph_with_hooks("g1", first)).unwrap();
    let mut second = BTreeMap::new();
    second.insert(
        GraphHookEvent::OnSpecCompleted,
        vec![named_hook("outgoing")],
    );
    db.insert_graph(&graph_with_hooks("g2", second)).unwrap();

    let mut changes = db
        .retarget_session_name_hooks("outgoing", "incoming")
        .unwrap();
    changes.sort_by(|a, b| a.graph_id.cmp(&b.graph_id));

    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].graph_id, "g1");
    assert_eq!(changes[0].event, GraphHookEvent::OnBlocked);
    assert_eq!(changes[0].index, 1);
    assert_eq!(changes[1].graph_id, "g2");
    assert_eq!(changes[1].index, 0);
    assert_eq!(
        names_of(&db, "g2", GraphHookEvent::OnSpecCompleted),
        vec![(Some("incoming".to_string()), None)]
    );
}

#[test]
fn transfer_with_no_matching_hook_changes_nothing() {
    let db = test_db();
    let mut hooks = BTreeMap::new();
    hooks.insert(GraphHookEvent::OnCompleted, vec![named_hook("bystander")]);
    db.insert_graph(&graph_with_hooks("g1", hooks)).unwrap();

    let changes = db
        .retarget_session_name_hooks("outgoing", "incoming")
        .unwrap();

    assert!(changes.is_empty());
    assert_eq!(
        names_of(&db, "g1", GraphHookEvent::OnCompleted),
        vec![(Some("bystander".to_string()), None)]
    );
}
