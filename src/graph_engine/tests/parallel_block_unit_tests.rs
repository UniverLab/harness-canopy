//! Unit tests for parallel-block routing, parsing and policy settlement (no engine runs).

use super::super::parallel_branch::{BranchOutcome, BranchStatus};
use super::super::*;
use std::collections::HashMap;

fn sample_router_routes() -> Vec<RouterRoute> {
    ["a", "b", "c"]
        .iter()
        .map(|label| RouterRoute {
            label: label.to_string(),
            description: format!("{label} branch"),
        })
        .collect()
}

#[test]
fn subset_source_reads_dot_path_and_check_stdout_json_first() {
    let previous = serde_json::json!({ "sel": ["a", "c"], "other": 1 });
    assert_eq!(
        read_subset_source(Some(&previous), "previous_output.sel"),
        serde_json::json!(["a", "c"])
    );
    assert_eq!(
        read_subset_source(Some(&previous), "previous_output"),
        previous
    );
    assert_eq!(
        read_subset_source(Some(&previous), "previous_output.missing.deep"),
        Value::Null
    );
    assert_eq!(read_subset_source(None, "previous_output"), Value::Null);
    let check_output = serde_json::json!({
        "kind": "check",
        "stdout": " [\"b\", \"c\"] ",
        "exit_code": 0,
    });
    assert_eq!(
        read_subset_source(Some(&check_output), "previous_output"),
        serde_json::json!(["b", "c"])
    );
    let plain_check = serde_json::json!({ "kind": "check", "stdout": "a, b\nc", "exit_code": 0 });
    assert_eq!(
        read_subset_source(Some(&plain_check), "previous_output"),
        Value::String("a, b\nc".to_string())
    );
}

#[test]
fn subset_extracts_arrays_truthy_objects_and_text() {
    assert_eq!(
        extract_subset_candidates(&serde_json::json!(["a", " b ", "", 1])),
        vec!["a".to_string(), "b".to_string()]
    );
    let object = serde_json::json!({ "a": true, "b": 0, "c": "x", "d": "", "e": [], "f": [1], "g": false, "h": null, "i": 2 });
    let mut candidates = extract_subset_candidates(&object);
    candidates.sort();
    assert_eq!(
        candidates,
        vec![
            "a".to_string(),
            "c".to_string(),
            "f".to_string(),
            "i".to_string()
        ]
    );
    assert_eq!(
        extract_subset_candidates(&Value::String("a, b\nc\n\na".to_string())),
        vec![
            "a".to_string(),
            "b".to_string(),
            "c".to_string(),
            "a".to_string()
        ]
    );
    assert!(extract_subset_candidates(&serde_json::json!(42)).is_empty());
}

#[test]
fn declared_filter_keeps_declaration_order_without_duplicates() {
    let routes = sample_router_routes();
    assert_eq!(
        filter_declared_routes(
            &[
                "c".to_string(),
                "a".to_string(),
                "a".to_string(),
                "zzz".to_string()
            ],
            &routes
        ),
        vec!["a".to_string(), "c".to_string()]
    );
    assert!(filter_declared_routes(&["zzz".to_string()], &routes).is_empty());
}

#[test]
fn stochastic_subset_parses_json_array_and_newlines_then_falls_back() {
    let routes = sample_router_routes();
    assert_eq!(
        match_subset_tokens("[\"b\", \"a\", \"a\", \"unknown\"]", &routes),
        vec!["a".to_string(), "b".to_string()]
    );
    assert_eq!(
        match_subset_tokens("b\nc\n", &routes),
        vec!["b".to_string(), "c".to_string()]
    );
    assert!(match_subset_tokens("nothing here", &routes).is_empty());
    assert!(match_subset_tokens("[\"unknown\"]", &routes).is_empty());
    assert!(match_subset_tokens("not json [", &routes).is_empty());
    let prompt = render_subset_router_prompt(None, &routes);
    assert!(prompt.contains("- a: a branch"));
    assert!(prompt.contains("JSON array"));
}

struct SettleTally {
    n: usize,
    passed: usize,
    failed: usize,
    errored: usize,
    interrupted: usize,
}

fn settle_case(
    policy: &str,
    min_pass: Option<usize>,
    fail_fast: bool,
    tally: &SettleTally,
) -> Option<GraphRunStatus> {
    let config = StructuredJoinConfig {
        policy: match policy {
            "all" => JoinPolicy::All,
            "quorum" => JoinPolicy::Quorum,
            "race" => JoinPolicy::Race,
            _ => JoinPolicy::BestEffort,
        },
        min_pass,
        fail_fast,
        output: JoinOutputMode::Collect,
    };
    let routes: Vec<String> = (0..tally.n).map(|i| format!("r{i}")).collect();
    let mut completed: HashMap<String, BranchOutcome> = HashMap::new();
    let mut index = 0;
    for (count, status) in [
        (tally.passed, BranchStatus::Pass),
        (tally.failed, BranchStatus::Fail),
        (tally.errored, BranchStatus::Error),
        (tally.interrupted, BranchStatus::Interrupted),
    ] {
        for _ in 0..count {
            completed.insert(
                routes[index].clone(),
                BranchOutcome {
                    route: routes[index].clone(),
                    status,
                    output: Value::Null,
                    summary: String::new(),
                    ran_agent: false,
                },
            );
            index += 1;
        }
    }
    join_settle(&config, &routes, &completed).map(|settle| match settle {
        JoinSettle::Pass => GraphRunStatus::Pass,
        JoinSettle::Fail => GraphRunStatus::Fail,
        JoinSettle::Error => GraphRunStatus::Error,
    })
}

#[test]
fn join_policies_settle_per_spec() {
    use GraphRunStatus::{Error as E, Fail as F, Pass as P};
    let tally =
        |n: usize, passed: usize, failed: usize, errored: usize, interrupted: usize| SettleTally {
            n,
            passed,
            failed,
            errored,
            interrupted,
        };
    assert_eq!(
        settle_case("race", None, true, &tally(3, 1, 1, 0, 0)),
        Some(P)
    );
    assert_eq!(settle_case("race", None, true, &tally(3, 0, 2, 0, 0)), None);
    assert_eq!(
        settle_case("race", None, true, &tally(2, 0, 1, 1, 0)),
        Some(E)
    );
    assert_eq!(
        settle_case("race", None, true, &tally(2, 0, 2, 0, 0)),
        Some(F)
    );
    assert_eq!(
        settle_case("all", None, true, &tally(2, 1, 1, 0, 0)),
        Some(F)
    );
    assert_eq!(
        settle_case("all", None, true, &tally(2, 1, 0, 1, 0)),
        Some(E)
    );
    assert_eq!(settle_case("all", None, false, &tally(3, 2, 0, 0, 0)), None);
    assert_eq!(
        settle_case("all", None, false, &tally(3, 2, 1, 0, 0)),
        Some(F)
    );
    assert_eq!(
        settle_case("all", None, false, &tally(2, 2, 0, 0, 0)),
        Some(P)
    );
    assert_eq!(
        settle_case("quorum", Some(2), true, &tally(3, 2, 1, 0, 0)),
        Some(P)
    );
    assert_eq!(
        settle_case("quorum", Some(2), true, &tally(3, 0, 1, 0, 1)),
        Some(F)
    );
    assert_eq!(
        settle_case("quorum", Some(2), false, &tally(3, 0, 1, 0, 1)),
        None
    );
    assert_eq!(
        settle_case("quorum", Some(4), true, &tally(3, 0, 0, 0, 0)),
        Some(F)
    );
    assert_eq!(
        settle_case("quorum", Some(2), true, &tally(3, 0, 0, 1, 1)),
        Some(E)
    );
    assert_eq!(
        settle_case("best_effort", None, false, &tally(3, 1, 2, 0, 0)),
        Some(P)
    );
    assert_eq!(
        settle_case("best_effort", None, false, &tally(2, 0, 2, 0, 0)),
        Some(F)
    );
    assert_eq!(
        settle_case("best_effort", None, false, &tally(2, 0, 0, 2, 0)),
        Some(E)
    );
    assert_eq!(
        settle_case("best_effort", None, false, &tally(3, 1, 1, 0, 0)),
        None
    );
}

#[test]
fn join_output_shapes_collect_and_winner() {
    let config = StructuredJoinConfig {
        policy: JoinPolicy::Race,
        min_pass: None,
        fail_fast: true,
        output: JoinOutputMode::Winner,
    };
    let routes = vec!["a".to_string(), "b".to_string()];
    let mut completed = HashMap::new();
    completed.insert(
        "a".to_string(),
        BranchOutcome {
            route: "a".to_string(),
            status: BranchStatus::Fail,
            output: serde_json::json!({"why": "nope"}),
            summary: String::new(),
            ran_agent: false,
        },
    );
    completed.insert(
        "b".to_string(),
        BranchOutcome {
            route: "b".to_string(),
            status: BranchStatus::Pass,
            output: serde_json::json!({"data": 1}),
            summary: String::new(),
            ran_agent: false,
        },
    );
    let shaped = shape_join_output(&config, &routes, &completed);
    assert_eq!(
        shaped.get("winner_route").and_then(Value::as_str),
        Some("b")
    );
    assert_eq!(shaped.get("output"), Some(&serde_json::json!({"data": 1})));
    let config = StructuredJoinConfig {
        policy: JoinPolicy::All,
        min_pass: None,
        fail_fast: true,
        output: JoinOutputMode::Collect,
    };
    let shaped = shape_join_output(&config, &routes, &completed);
    assert_eq!(shaped.get("policy").and_then(Value::as_str), Some("all"));
    assert_eq!(shaped.get("passed").and_then(Value::as_u64), Some(1));
    assert_eq!(shaped.get("total").and_then(Value::as_u64), Some(2));
    assert_eq!(
        shaped
            .get("branches")
            .and_then(|branches| branches.get("a"))
            .and_then(|branch| branch.get("status"))
            .and_then(Value::as_str),
        Some("fail")
    );
}
