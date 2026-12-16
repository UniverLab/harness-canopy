use super::parallel_branch::{BranchOutcome, BranchStatus};
use super::*;

/// Settle the join from every result so far (reused plus arrived): `Some`
/// with the triggering outcome once the policy decides, `None` while
/// siblings can still change it.
pub(super) fn settle_from_completed(
    routes: &[String],
    join_config: &StructuredJoinConfig,
    completed: &HashMap<String, BranchOutcome>,
) -> Option<BranchOutcome> {
    let settle = join_settle(join_config, routes, completed)?;
    match (join_config.policy, settle) {
        (JoinPolicy::Race, JoinSettle::Pass) => routes
            .iter()
            .filter_map(|route| completed.get(route))
            .find(|item| item.status == BranchStatus::Pass)
            .map(|winner| BranchOutcome {
                route: winner.route.clone(),
                status: winner.status,
                output: winner.output.clone(),
                summary: winner.summary.clone(),
                ran_agent: winner.ran_agent,
            }),
        _ => {
            let status = match settle {
                JoinSettle::Pass => BranchStatus::Pass,
                JoinSettle::Fail => BranchStatus::Fail,
                JoinSettle::Error => BranchStatus::Error,
            };
            Some(BranchOutcome {
                route: "<join>".to_string(),
                status,
                output: Value::Null,
                summary: "join settled".to_string(),
                ran_agent: completed.values().any(|item| item.ran_agent),
            })
        }
    }
}

/// Pure policy settlement over the dispatched routes and completed branch
/// outcomes. `remaining` counts dispatched-but-unsettled routes (reused
/// outcomes are completed from the start).
pub(crate) fn join_settle(
    join_config: &StructuredJoinConfig,
    routes: &[String],
    completed: &HashMap<String, BranchOutcome>,
) -> Option<JoinSettle> {
    let n = routes.len();
    let mut passed = 0;
    let mut failed = 0;
    let mut errored = 0;
    for route in routes {
        match completed.get(route).map(|item| item.status) {
            Some(BranchStatus::Pass) => passed += 1,
            Some(BranchStatus::Fail) => failed += 1,
            Some(BranchStatus::Error) => errored += 1,
            Some(BranchStatus::Interrupted) | None => {}
        }
    }
    let remaining = n.saturating_sub(passed + failed + errored + interrupted(completed, routes));
    let any_error = || {
        if errored > 0 {
            JoinSettle::Error
        } else {
            JoinSettle::Fail
        }
    };
    match join_config.policy {
        JoinPolicy::Race => {
            if passed > 0 {
                Some(JoinSettle::Pass)
            } else if remaining == 0 {
                Some(any_error())
            } else {
                None
            }
        }
        JoinPolicy::All => {
            if join_config.fail_fast && failed + errored > 0 {
                Some(any_error())
            } else if remaining == 0 {
                if failed + errored == 0 {
                    Some(JoinSettle::Pass)
                } else {
                    Some(any_error())
                }
            } else {
                None
            }
        }
        JoinPolicy::Quorum => {
            let k = join_config.min_pass.unwrap_or(n);
            if n < k {
                Some(JoinSettle::Fail)
            } else if passed >= k {
                Some(JoinSettle::Pass)
            } else if passed + remaining < k {
                if join_config.fail_fast || remaining == 0 {
                    Some(any_error())
                } else {
                    None
                }
            } else if remaining == 0 {
                Some(any_error())
            } else {
                None
            }
        }
        JoinPolicy::BestEffort => {
            if remaining > 0 {
                None
            } else if passed > 0 {
                Some(JoinSettle::Pass)
            } else {
                Some(any_error())
            }
        }
    }
}

/// Interrupted arrivals: settled branches that count toward neither side.
fn interrupted(completed: &HashMap<String, BranchOutcome>, routes: &[String]) -> usize {
    routes
        .iter()
        .filter(|route| {
            completed
                .get(route.as_str())
                .is_some_and(|item| item.status == BranchStatus::Interrupted)
        })
        .count()
}

/// Shape the join's output JSON: `collect` maps every route to its verdict
/// and output; `winner` (race pass) additionally names the winning route
/// and carries its output. Unsettled routes (cancelled siblings) read
/// `interrupted` with a null output.
pub(crate) fn shape_join_output(
    join_config: &StructuredJoinConfig,
    routes: &[String],
    completed: &HashMap<String, BranchOutcome>,
) -> Value {
    let mut branches = serde_json::Map::new();
    for route in routes {
        let (status, output) = match completed.get(route) {
            Some(item) => (item.status.as_str(), item.output.clone()),
            None => (BranchStatus::Interrupted.as_str(), Value::Null),
        };
        branches.insert(
            route.clone(),
            serde_json::json!({ "status": status, "output": output }),
        );
    }
    let passed = routes
        .iter()
        .filter(|route| {
            completed
                .get(route.as_str())
                .is_some_and(|item| item.status == BranchStatus::Pass)
        })
        .count();
    if join_config.output == JoinOutputMode::Winner && join_config.policy == JoinPolicy::Race {
        if let Some(winner) = routes
            .iter()
            .filter_map(|route| completed.get(route))
            .find(|item| item.status == BranchStatus::Pass)
        {
            return serde_json::json!({
                "kind": "join",
                "policy": "race",
                "winner_route": winner.route,
                "output": winner.output,
                "branches": branches,
            });
        }
    }
    serde_json::json!({
        "kind": "join",
        "policy": join_config.policy.as_str(),
        "passed": passed,
        "total": routes.len(),
        "branches": branches,
    })
}

/// `{passed}/{total} branches passed` for join summaries.
pub(crate) fn join_summary_counts(
    routes: &[String],
    completed: &HashMap<String, BranchOutcome>,
) -> String {
    use BranchStatus;
    let passed = routes
        .iter()
        .filter(|route| {
            completed
                .get(route.as_str())
                .is_some_and(|item| item.status == BranchStatus::Pass)
        })
        .count();
    format!("{passed}/{} branches passed", routes.len())
}
