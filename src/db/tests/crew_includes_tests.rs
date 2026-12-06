//! Crew composition (`crew_includes`): effective members, validation,
//! version fan-out, delete refusal and bound-ensemble resync.
use super::*;
use crate::db::crews::SyncOutcome;
use crate::domain::crews::{CrewMember, UnresolvedCrewMember};
use crate::domain::graphs::{
    Ensemble, EnsembleKind, EnsembleMember, GraphEdgeCondition, GraphNode, GraphNodeKind,
    GraphSpec, GraphSpecStatus,
};

fn cm(platform: &str) -> CrewMember {
    CrewMember {
        position: 0,
        platform: platform.to_string(),
        model: None,
        model_ref: None,
        timeout_minutes: None,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
    }
}

fn unres(platform: &str) -> UnresolvedCrewMember {
    UnresolvedCrewMember {
        platform: Some(platform.to_string()),
        model: None,
        model_ref: None,
        timeout_minutes: None,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
    }
}

fn tracked(name: &str) -> UnresolvedCrewMember {
    UnresolvedCrewMember {
        platform: None,
        model: None,
        model_ref: Some(name.to_string()),
        timeout_minutes: None,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
    }
}

fn incs(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn platforms(members: &[CrewMember]) -> Vec<String> {
    members
        .iter()
        .map(|member| member.platform.clone())
        .collect()
}

/// Insert a spec plus a minimal 2-member parallel ensemble for bind tests.
fn insert_ensemble(db: &Database, id: &str) {
    let spec_id = format!("{id}-spec");
    db.insert_graph_spec(&GraphSpec {
        intent: None,
        id: spec_id.clone(),
        graph_id: None,
        name: "Spec One".to_string(),
        description: None,
        position: 1,
        parallelizable: false,
        status: GraphSpecStatus::Pending,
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
        spec_code: None,
        spec_scope: None,
        spec_type: None,
        review_state: crate::domain::graphs::SpecReviewState::Approved,
        review_findings: None,
        created_by_session: None,
    })
    .ok();
    let now = chrono::Utc::now();
    let ensemble = Ensemble {
        mutex: Vec::new(),
        id: id.to_string(),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: format!("Ensemble {id}"),
        prompt_template: "tmpl".to_string(),
        join_node_id: format!("{id}-join"),
        entry_from_node: format!("{id}-kickoff"),
        entry_condition: GraphEdgeCondition::Always,
        min_pass: 2,
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
        timeout_minutes: 30,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
        on_pass_to: format!("{id}-join"),
        on_fail_to: None,
        kind: EnsembleKind::Parallel,
        round_robin_index: None,
        commit_rights: false,
        read_only: false,
        created_at: now,
        crew_id: None,
        crew_name: None,
        crew_version_applied: None,
    };
    let members: Vec<EnsembleMember> = ["m1", "m2"]
        .iter()
        .enumerate()
        .map(|(index, node)| EnsembleMember {
            ensemble_id: id.to_string(),
            node_id: format!("{id}-{node}"),
            position: index as i64,
            platform: "claude".to_string(),
            model: None,
            prompt_override: None,
            timeout_minutes: None,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
        })
        .collect();
    let mut nodes = vec![GraphNode {
        id: format!("{id}-kickoff"),
        spec_id: Some(spec_id.clone()),
        graph_id: None,
        name: "kickoff".to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({"command": "true", "success_condition": "exit_code_0"}),
        position: 1,
        created_at: now,
    }];
    for (index, node) in ["m1", "m2"].iter().enumerate() {
        nodes.push(GraphNode {
            id: format!("{id}-{node}"),
            spec_id: Some(spec_id.clone()),
            graph_id: None,
            name: node.to_string(),
            kind: GraphNodeKind::Agent,
            config: serde_json::json!({"platform": "claude"}),
            position: index as i64 + 2,
            created_at: now,
        });
    }
    db.insert_ensemble_unit(
        &ensemble,
        &members,
        &nodes,
        &GraphNode {
            id: format!("{id}-join"),
            spec_id: Some(spec_id),
            graph_id: None,
            name: "join".to_string(),
            kind: GraphNodeKind::Join,
            config: serde_json::json!({"ensemble_id": id}),
            position: 50,
            created_at: now,
        },
        &[],
    )
    .unwrap();
}

/// Effective members are own first, then each include in order, recursive
/// over two levels, de-duplicated by `(platform, model)` keeping the first,
/// renumbered from zero, each tagged with its owning crew.
#[test]
fn effective_order_and_dedup_across_two_levels() {
    let db = test_db();
    db.crew_create("base", None, &[cm("x"), cm("y")], &[])
        .unwrap();
    db.crew_create("mid", None, &[cm("z")], &incs(&["base"]))
        .unwrap();
    // `top` repeats `x` as its own member: the copy owned by `base`
    // (reached through `mid`) is the duplicate that drops out.
    db.crew_create("top", None, &[cm("x")], &incs(&["mid"]))
        .unwrap();

    let owners = db.crew_effective_owners("top").unwrap();
    let pairs: Vec<(String, String)> = owners
        .iter()
        .map(|(member, from)| (member.platform.clone(), from.clone()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("x".to_string(), "top".to_string()),
            ("z".to_string(), "mid".to_string()),
            ("y".to_string(), "base".to_string()),
        ],
        "own first, then includes in order, duplicates dropped"
    );
    let (_, members) = db.crew_get("top").unwrap().unwrap();
    assert_eq!(
        members
            .iter()
            .map(|member| member.position)
            .collect::<Vec<_>>(),
        vec![0, 1, 2],
        "effective positions are renumbered 0..n"
    );
    assert_eq!(platforms(&members), vec!["x", "z", "y"]);
    assert_eq!(
        db.crew_include_names("top").unwrap(),
        vec!["mid".to_string()]
    );
    assert_eq!(
        platforms(&db.crew_own_members_of("top").unwrap()),
        vec!["x"]
    );
}

/// A tracked `model_ref` member inside an included crew follows a model-entry
/// change, and the includer's version bumps with the base crew's.
#[test]
fn tracked_ref_follows_model_entry_and_bumps_includer() {
    let db = test_db();
    db.crew_model_apply("e1", "plat-a", Some("m1")).unwrap();
    db.crew_create_resolved("base", None, &[tracked("e1")], &[])
        .unwrap();
    db.crew_create_resolved("top", None, &[], &incs(&["base"]))
        .unwrap();

    let outcome = db.crew_model_apply("e1", "plat-a", Some("m2")).unwrap();
    assert!(outcome.changed);
    assert_eq!(outcome.crews_updated, vec!["base".to_string()]);
    for name in ["base", "top"] {
        let (crew, members) = db.crew_get(name).unwrap().unwrap();
        assert_eq!(crew.version, 2, "{name} bumps exactly once");
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].platform, "plat-a");
        assert_eq!(members[0].model.as_deref(), Some("m2"));
    }
}

#[test]
fn self_include_is_refused() {
    let db = test_db();
    db.crew_create("solo", None, &[cm("a")], &[]).unwrap();
    let err = db
        .crew_update_resolved("solo", None, None, None, Some(&incs(&["solo"])))
        .unwrap_err()
        .to_string();
    assert_eq!(err, "crew 'solo' cannot include itself");
}

#[test]
fn cycle_is_refused_naming_the_path() {
    let db = test_db();
    db.crew_create("a", None, &[cm("p")], &[]).unwrap();
    db.crew_create("b", None, &[], &incs(&["a"])).unwrap();
    let err = db
        .crew_update_resolved("a", None, None, None, Some(&incs(&["b"])))
        .unwrap_err()
        .to_string();
    assert_eq!(err, "crew include cycle: a -> b -> a");
}

#[test]
fn unknown_include_is_refused() {
    let db = test_db();
    db.crew_create("a", None, &[cm("p")], &[]).unwrap();
    let err = db
        .crew_update_resolved("a", None, None, None, Some(&incs(&["nope"])))
        .unwrap_err()
        .to_string();
    assert_eq!(err, "unknown crew include 'nope'");
}

#[test]
fn duplicate_include_is_refused() {
    let db = test_db();
    db.crew_create("a", None, &[cm("p")], &[]).unwrap();
    db.crew_create("b", None, &[cm("p")], &[]).unwrap();
    let err = db
        .crew_update_resolved("b", None, None, None, Some(&incs(&["a", "a"])))
        .unwrap_err()
        .to_string();
    assert_eq!(err, "crew 'b' includes 'a' more than once");
}

#[test]
fn nine_direct_includes_are_refused() {
    let db = test_db();
    for index in 0..9 {
        db.crew_create(&format!("leaf{index}"), None, &[cm("p")], &[])
            .unwrap();
    }
    db.crew_create("wide", None, &[cm("p")], &[]).unwrap();
    let names: Vec<String> = (0..9).map(|index| format!("leaf{index}")).collect();
    let err = db
        .crew_update_resolved("wide", None, None, None, Some(&names))
        .unwrap_err()
        .to_string();
    assert_eq!(err, "a crew holds at most 8 includes, got 9");
}

#[test]
fn chain_of_five_levels_is_refused() {
    let db = test_db();
    db.crew_create("l1", None, &[cm("p")], &[]).unwrap();
    db.crew_create("l2", None, &[], &incs(&["l1"])).unwrap();
    db.crew_create("l3", None, &[], &incs(&["l2"])).unwrap();
    db.crew_create("l4", None, &[], &incs(&["l3"])).unwrap();
    let err = db
        .crew_create("l5", None, &[], &incs(&["l4"]))
        .unwrap_err()
        .to_string();
    assert_eq!(err, "crew 'l5' include chain exceeds 4 levels deep");
}

#[test]
fn zero_own_members_valid_with_includes_zero_effective_refused() {
    let db = test_db();
    db.crew_create("base", None, &[cm("p")], &[]).unwrap();
    db.crew_create("top", None, &[], &incs(&["base"])).unwrap();
    let (_, members) = db.crew_get("top").unwrap().unwrap();
    assert_eq!(members.len(), 1, "includes supply the effective member");

    let err = db
        .crew_create("empty", None, &[], &[])
        .unwrap_err()
        .to_string();
    assert_eq!(err, "a crew needs at least 1 member(s)");

    let err = db
        .crew_update_resolved("top", Some(&[]), None, None, Some(&[]))
        .unwrap_err()
        .to_string();
    assert_eq!(err, "a crew needs at least 1 member(s)");
}

/// Deleting a crew that another crew includes is refused naming the
/// includer; clearing the include list lets the delete through.
#[test]
fn delete_refused_while_included_names_includer() {
    let db = test_db();
    db.crew_create("base", None, &[cm("p"), cm("q")], &[])
        .unwrap();
    db.crew_create("top", None, &[cm("t")], &incs(&["base"]))
        .unwrap();
    let err = db.crew_delete("base").unwrap_err().to_string();
    assert_eq!(err, "crew 'base' is still included by: top");
    db.crew_update_resolved("top", None, None, None, Some(&[]))
        .unwrap();
    db.crew_delete("base").unwrap();
    assert!(db.crew_get("base").unwrap().is_none());
    let (_, effective) = db.crew_get("top").unwrap().unwrap();
    assert_eq!(platforms(&effective), vec!["t"]);
}

/// An ensemble bound to the including crew picks up a base-crew member
/// change through the lazy sync, exactly like a direct edit.
#[test]
fn bound_ensemble_resyncs_after_base_crew_members_change() {
    let db = test_db();
    insert_ensemble(&db, "ens1");
    db.crew_create("base", None, &[cm("p1"), cm("p2")], &[])
        .unwrap();
    db.crew_create("top", None, &[], &incs(&["base"])).unwrap();
    db.bind_ensemble_to_crew("ens1", "top").unwrap();
    let details = db.get_ensemble_details("ens1").unwrap().unwrap();
    assert_eq!(details.members.len(), 2);

    db.crew_update_resolved(
        "base",
        Some(&[unres("p1"), unres("p2"), unres("p3")]),
        None,
        None,
        None,
    )
    .unwrap();
    let (base, _) = db.crew_get("base").unwrap().unwrap();
    let (top, _) = db.crew_get("top").unwrap().unwrap();
    assert_eq!(base.version, 2);
    assert_eq!(top.version, 2, "the includer bumps with the base crew");

    let outcome = db.sync_ensemble_with_crew("ens1").unwrap();
    assert_eq!(
        outcome,
        SyncOutcome::Synced {
            from_version: 1,
            to_version: 2
        }
    );
    let details = db.get_ensemble_details("ens1").unwrap().unwrap();
    assert_eq!(
        details
            .members
            .iter()
            .map(|member| member.platform.clone())
            .collect::<Vec<_>>(),
        vec!["p1", "p2", "p3"],
        "the rows follow the base crew through the include"
    );
}

/// Replacing a crew's members writes only its own rows; included members
/// stay in the included crew and reappear in the effective list.
#[test]
fn update_members_never_writes_included_rows() {
    let db = test_db();
    db.crew_create("base", None, &[cm("y")], &[]).unwrap();
    db.crew_create("top", None, &[cm("x")], &incs(&["base"]))
        .unwrap();
    db.crew_update_resolved("top", Some(&[unres("z")]), None, None, None)
        .unwrap();
    assert_eq!(
        platforms(&db.crew_own_members_of("top").unwrap()),
        vec!["z"],
        "only the replacement lands in crew_members"
    );
    let (_, effective) = db.crew_get("top").unwrap().unwrap();
    assert_eq!(platforms(&effective), vec!["z", "y"]);
}
