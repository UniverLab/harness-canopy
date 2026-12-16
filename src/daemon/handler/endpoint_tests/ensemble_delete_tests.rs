//! Ensemble-delete chain tests: deleting an upstream ensemble keeps the
//! downstream ensemble it was chained into — its row, members, quorum
//! and readability/editability — instead of silently dropping the row.
use super::*;

/// Deleting upstream A of a chained A → B pair (both exits chained,
/// B's primary entry promoted to A's quorum) removes only A's unit:
/// B's row, members and quorum stay, `graph get ensemble=` still finds
/// B by name and by id, and B stays editable through `from_node` and
/// `add_entry_from`.
#[tokio::test]
async fn graph_delete_ensemble_keeps_chained_downstream() {
    let (dir, db, handler) = endpoint_test_handler();
    let lp = insert_test_graph(&db, dir.path());
    let spec = insert_test_spec(&db, &lp.id, 1);
    let entry = add_agent_node(&handler, &spec.id, "Entry").await;
    let arbiter = add_agent_node(&handler, &spec.id, "Arbiter").await;
    let drain = add_agent_node(&handler, &spec.id, "Drain").await;
    let downstream_id =
        add_two_member_ensemble(&handler, &spec.id, "Downstream", &entry, &arbiter).await;
    let upstream_id = add_two_member_ensemble(&handler, &spec.id, "Upstream", &entry, &drain).await;

    // Chain both of A's exits into B, the way a chained exit is built.
    let mut chain = blank_ensemble_update(&upstream_id);
    chain.on_pass_to = Some(downstream_id.clone());
    chain.on_fail_to = Some(Some(downstream_id.clone()));
    let chained = call_graph_action(&handler, "graph_ensemble", "update", params_id(chain))
        .await
        .unwrap();
    assert!(!is_err(&chained), "{}", text(&chained));

    // Promote B's entry to A's quorum: every B member is entered from A.
    // The rewire replaces B's entry fan-out, so the chained exit edges
    // collapse into one fan-out: 2 entry + 2 fan-in + 2 entry edges.
    let upstream = db.get_ensemble_details(&upstream_id).unwrap().unwrap();
    db.rewire_ensemble_entry(
        &downstream_id,
        &upstream.ensemble.join_node_id,
        &GraphEdgeCondition::Always,
    )
    .unwrap();

    // Delete A: the message counts only A's unit.
    let deleted = call_graph_action(
        &handler,
        "graph_ensemble",
        "delete",
        params_id(GraphDeleteEnsembleParams {
            ensemble_id: upstream_id.clone(),
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&deleted), "{}", text(&deleted));
    let message = text(&deleted);
    assert!(message.contains("2 member(s)"), "{message}");
    assert!(message.contains("6 edge(s)"), "{message}");
    assert!(message.contains(&upstream_id), "{message}");

    // B's row, members and quorum survive; A is gone. A's join was B's
    // only entry, so B falls back to its own join.
    let kept = db
        .get_ensemble_details(&downstream_id)
        .unwrap()
        .expect("chained ensemble B must survive deleting A");
    assert_eq!(kept.members.len(), 2);
    for member in &kept.members {
        assert!(db.get_graph_node(&member.node_id).unwrap().is_some());
    }
    assert!(db
        .get_graph_node(&kept.ensemble.join_node_id)
        .unwrap()
        .is_some());
    assert_eq!(
        kept.ensemble.entry_from_node, kept.ensemble.join_node_id,
        "B must fall back to its own join"
    );
    assert!(db.get_ensemble_details(&upstream_id).unwrap().is_none());

    // B is still readable by name and by id.
    for lookup in ["Downstream".to_string(), downstream_id.clone()] {
        let got = call_graph_action(
            &handler,
            "graph",
            "get",
            params_id(GraphGetParams {
                graph_id: lp.id.clone(),
                ensemble: Some(lookup.clone()),
                ..Default::default()
            }),
        )
        .await
        .unwrap();
        assert!(!is_err(&got), "{lookup}: {}", text(&got));
        assert!(raw_text(&got).contains(&downstream_id), "{lookup}");
    }

    // B stays editable: rewire its entry, then add another source.
    let mut rewire = blank_ensemble_update(&downstream_id);
    rewire.from_node = Some(entry.clone());
    let rewired = call_graph_action(&handler, "graph_ensemble", "update", params_id(rewire))
        .await
        .unwrap();
    assert!(!is_err(&rewired), "{}", text(&rewired));
    let mut add = blank_ensemble_update(&downstream_id);
    add.add_entry_from = Some(drain.clone());
    let added = call_graph_action(&handler, "graph_ensemble", "update", params_id(add))
        .await
        .unwrap();
    assert!(!is_err(&added), "{}", text(&added));
    let details = db.get_ensemble_details(&downstream_id).unwrap().unwrap();
    assert_eq!(details.ensemble.entry_from_node, entry);
}
