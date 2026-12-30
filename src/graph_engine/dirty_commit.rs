use super::prerequisite_supersede::superseded_by_later_pass;
use super::*;

/// The workdir's current `git rev-parse HEAD`, or `None` if it isn't a git
/// repo (or the command otherwise fails). Never errors the caller — a check
/// node that references `{{spec_start_head}}` in a non-git workdir just sees
/// an empty string and decides for itself, per `execute_check_node`.
pub(crate) async fn capture_workdir_head(workdir: &str) -> Option<String> {
    let output = Command::new("git")
        .arg("rev-parse")
        .arg("HEAD")
        .current_dir(workdir)
        .output()
        .await
        .ok()?;
    if !output.status.success() {
        return None;
    }

    let head = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!head.is_empty()).then_some(head)
}

pub(crate) async fn capture_workdir_dirty(workdir: &str) -> Option<i64> {
    let output = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(workdir)
        .output()
        .await
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).lines().count() as i64)
}

/// CM29: same `git status --porcelain` call as `capture_workdir_dirty`, but
/// also keeps the first 20 paths (stripped of the 2-character status prefix
/// and the following space) for the failure report. Used only at spec end
/// and by the dirty-start refusal check — never per node.
pub(crate) async fn capture_workdir_dirty_with_paths(workdir: &str) -> (Option<i64>, Vec<String>) {
    let Ok(output) = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(workdir)
        .output()
        .await
    else {
        return (None, Vec::new());
    };
    if !output.status.success() {
        return (None, Vec::new());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let all_paths: Vec<String> = text
        .lines()
        .map(|line| line.get(3..).unwrap_or(line).trim().to_string())
        .collect();
    let count = all_paths.len() as i64;
    (Some(count), all_paths.into_iter().take(20).collect())
}

/// CM29/CB69: the result of `GraphEngine::dirty_start_check` — `refuse ==
/// true` means the caller must not launch (the message then carries the
/// `not launched` sentence and the `allow_dirty_start` hint);
/// `refuse == false` means launch — the graph has `allow_dirty_start` set,
/// or the next spec is resuming the dirt it left itself — but surface
/// `message` to the operator.
pub struct DirtyStartNotice {
    pub refuse: bool,
    pub message: String,
    /// The dirty paths the worktree reported (`git status --porcelain`),
    /// so a refusal can list what blocks the launch.
    pub paths: Vec<String>,
}

/// CM29: the one-line dirty-tree note folded onto a failed/interrupted
/// spec's terminal report and (for `on_failed`) the hook's `{{node}}`
/// payload. `None` when the tree was clean (or unknown — non-git workdir).
pub(crate) fn dirty_tree_note(dirty: Option<i64>, paths: &[String]) -> Option<String> {
    let count = dirty.filter(|n| *n > 0)?;
    let plural = if count == 1 { "y" } else { "ies" };
    Some(format!(
        "worktree left dirty: {count} entr{plural}: {}",
        paths.join(", ")
    ))
}

/// CB39: whether `start_head` is still an ancestor of the workdir's current
/// HEAD. Returns `Some(true)` when it is (the invariant holds), `Some(false)`
/// when it is not (history was rewritten past the spec's baseline), and `None`
/// when the check cannot be performed (non-git workdir or missing start head)
/// — the caller skips verification in that case.
pub(crate) async fn check_start_head_ancestry(workdir: &str, start_head: &str) -> Option<bool> {
    let output = Command::new("git")
        .arg("merge-base")
        .arg("--is-ancestor")
        .arg(start_head)
        .arg("HEAD")
        .current_dir(workdir)
        .output()
        .await
        .ok()?;
    Some(output.status.success())
}

/// Whether this node is a designated committer (B37): its own
/// `commit_rights: true` config, or — for a node owned by an ensemble —
/// that ensemble's own `commit_rights` flag (CM28). Never inferred from
/// name, kind, or prompt. A member's own config never carries
/// `commit_rights`: the right is the ensemble's, resolved through
/// `ensemble_owning_node`.
pub(crate) fn node_has_commit_rights(node: &GraphNode, ensembles: &[EnsembleDetails]) -> bool {
    if node.config.get("commit_rights").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    match ensemble_owning_node(&node.id, ensembles) {
        Some(ensemble_id) => ensembles
            .iter()
            .any(|d| d.ensemble.id == ensemble_id && d.ensemble.commit_rights),
        None => false,
    }
}

/// Whether a graph opts into commit-rights enforcement (B37) — i.e. whether
/// any of its nodes (or the ensemble owning it) declares `commit_rights:
/// true`.
///
/// Enforcement is per-graph opt-in on purpose. A graph that designates nobody
/// cannot be told apart from one whose committer simply predates this key, so
/// enforcing there would fail exactly the node the graph relies on to land
/// work. Once ONE node or ensemble declares the right, the graph's intent is
/// unambiguous and every other node in it is held to it.
pub(crate) fn graph_enforces_commit_rights(
    nodes: &[GraphNode],
    ensembles: &[EnsembleDetails],
) -> bool {
    nodes.iter().any(|n| node_has_commit_rights(n, ensembles))
}

/// A pre/post `git rev-parse HEAD` comparison around one node's execution
/// (B37). Deterministic and cheap — two `git rev-parse` calls, no LLM — and
/// entirely absent (`begin` yields `None`) for the cases that must not change
/// behavior: graphs that designate no committer, the designated committer
/// itself, and non-git workdirs.
///
/// A prompt-level "you have no commit rights" rule has been broken by three
/// different models (a haiku implementer on 2026-07-16, an
/// opencode/mimo-v2.5-free implementer committing `21109a5` on 2026-07-18
/// against a caps-locked HARD RULE). The cascade is what makes it costly: the
/// work lands in history, the reviewer ensemble then reviews an empty or
/// formatting-only working diff, and the graph's quality gate silently becomes
/// a no-op.
pub(crate) struct CommitRightsWatch {
    pub(crate) head_before: String,
}

impl CommitRightsWatch {
    /// Start watching, or `None` if there is nothing to watch.
    pub(crate) async fn begin(enforced: bool, may_commit: bool, workdir: &str) -> Option<Self> {
        if !enforced || may_commit {
            return None;
        }
        capture_workdir_head(workdir)
            .await
            .map(|head_before| Self { head_before })
    }

    /// The HEAD the watched node left behind, if it moved history. `None`
    /// when HEAD is unchanged — including a node that edited files without
    /// committing, which is the normal, unaffected case.
    pub(crate) async fn violation(&self, workdir: &str) -> Option<String> {
        let head_after = capture_workdir_head(workdir).await?;
        (head_after != self.head_before).then_some(head_after)
    }
}

/// The commits between two HEADs, newest first, each rendered as
/// `<short hash> <subject> (<author date>)` — the listing the commit-rights
/// blocker appends so a commit that belongs to a different spec (or another
/// process entirely, e.g. a leftover session of a previous run) is visible
/// at a glance. Capped at 5 entries, then `and N more`: the blocker's job is
/// diagnosis, not dumping a long range. Empty on any git failure (non-git
/// workdir, missing ref) — the caller still reports the moved HEAD without
/// the listing, exactly like `capture_workdir_head` never errors.
pub(crate) async fn new_commits_between(
    workdir: &str,
    head_before: &str,
    head_after: &str,
) -> Vec<String> {
    let Ok(output) = Command::new("git")
        .arg("log")
        .arg("--format=%h%x09%s%x09%ad")
        .arg("--date=short")
        .arg(format!("{head_before}..{head_after}"))
        .current_dir(workdir)
        .output()
        .await
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let commits: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            // Parsed from the right: the date has no tab and the hash has
            // none either, so a tab inside a commit subject can never shift
            // the fields — the rendered line keeps the spec's
            // `<short hash> <subject> (<author date>)` shape regardless.
            let (rest, date) = line.rsplit_once('\t')?;
            let (hash, subject) = rest.split_once('\t')?;
            Some(format!("{hash} {subject} ({date})"))
        })
        .collect();
    if commits.len() > 5 {
        let remaining = commits.len() - 5;
        let mut capped: Vec<String> = commits.into_iter().take(5).collect();
        capped.push(format!("and {remaining} more"));
        capped
    } else {
        commits
    }
}

/// Turn a detected commit-rights violation into the node's actual result: a
/// deterministic FAIL carrying the reason, routed through the fail edge like
/// any other failure.
///
/// Deliberately reports and routes only. The engine never reverts, resets, or
/// otherwise rewrites the user's history — an automatic `git reset` on a
/// misbehaving agent risks destroying real work (the commit is frequently the
/// *correct* work, made by the wrong node), and history rewriting is not
/// something an unattended daemon should ever do on its own. Undoing is left
/// to the operator, who now has both hashes in the run output.
///
/// The wording never claims the node itself committed: canopy cannot know
/// who moved HEAD — the commit may come from this node, another session, a
/// hook, or a human — so it states the observed move and lists the new
/// commits (capped at 5) for the human to judge.
pub(crate) async fn commit_rights_failure(
    label: &str,
    node_id: &str,
    head_before: &str,
    head_after: &str,
    workdir: &str,
    node_output: Value,
) -> NodeExecution {
    let mut message = format!(
        "{label}: HEAD moved from {head_before} to {head_after} while it ran. \
         The commit may come from this node or from another process (another session, a hook, a human). \
         The run has no commit rights — only a node configured with `commit_rights: true` may move git history. \
         The commit was left in place — undo it yourself if it does not belong there."
    );
    let commits = new_commits_between(workdir, head_before, head_after).await;
    if !commits.is_empty() {
        message.push_str("\nNew commits in that range:");
        for line in &commits {
            message.push_str(&format!("\n  {line}"));
        }
    }
    // Built by hand rather than with `json!` so the node's own output moves
    // in whole — it can be a full review document, and this runs on a path
    // that is already reporting a failure.
    let mut output = serde_json::Map::new();
    output.insert(
        "commit_rights_violation".to_string(),
        serde_json::json!({
            "node": label,
            "node_id": node_id,
            "head_before": head_before,
            "head_after": head_after,
            "message": message,
        }),
    );
    output.insert("node_output".to_string(), node_output);

    NodeExecution {
        output: Value::Object(output),
        summary: message,
        status: GraphRunStatus::Fail,
    }
}

/// CB39: turn a detected ancestry violation into the node's actual result.
/// The message names the spec, the recorded start head, and the current HEAD
/// — all inline, because the triage node that reads this has no repository
/// access.
pub(crate) fn ancestry_failure(
    spec_name: &str,
    spec_start_head: &str,
    current_head: &str,
    node_output: Value,
) -> NodeExecution {
    let message = format!(
        "Spec '{spec_name}': recorded start head {spec_start_head} is no longer an ancestor \
         of HEAD ({current_head}). History was rewritten past the spec's baseline \
         (amend, reset, or rebase). The run is failed as infrastructure — \
         the commit was left in place, a human must decide."
    );
    let mut output = serde_json::Map::new();
    output.insert(
        "ancestry_violation".to_string(),
        serde_json::json!({
            "spec": spec_name,
            "spec_start_head": spec_start_head,
            "current_head": current_head,
            "message": message,
        }),
    );
    output.insert("node_output".to_string(), node_output);

    NodeExecution {
        output: Value::Object(output),
        summary: message,
        status: GraphRunStatus::Fail,
    }
}

/// The ensemble id `node_id` belongs to, whether as a member or as the join
/// itself — used both to resume onto [`SpecCursor::Ensemble`] (rather than a
/// single member node) and to key the iteration budget per-ensemble instead
/// of per-member.
pub(crate) fn ensemble_owning_node(node_id: &str, ensembles: &[EnsembleDetails]) -> Option<String> {
    ensembles
        .iter()
        .find(|details| {
            details.ensemble.join_node_id == node_id
                || details
                    .members
                    .iter()
                    .any(|member| member.node_id == node_id)
        })
        .map(|details| details.ensemble.id.clone())
}

/// The internal bookkeeping row [`GraphEngine::run_graph_dispatch`]'s
/// bound-spec (`None` queue) branch inserts for an explicit-`idea` run only:
/// a graph launched with zero bound specs and a non-empty `idea` that
/// `empty_launch_check` let through. The blank `name` keeps it hidden from
/// work listings (`spec list`/`graph` filter on it); the caller-supplied
/// idea text in `description` is what `{{spec_content}}` resolves from, so
/// this row always carries content and is never the blank row CB22 refuses.
/// `graph_edit` rejects an empty name for every real, user-authored spec,
/// so `""` can never collide with one. Never created for a no-idea launch —
/// those are refused before reaching the dispatch body.
pub(crate) fn no_spec_placeholder(graph_id: &str, position: i64) -> GraphSpec {
    use crate::domain::graphs::SpecReviewState;
    GraphSpec {
        intent: None,
        id: uuid::Uuid::new_v4().to_string(),
        graph_id: Some(graph_id.to_string()),
        name: String::new(),
        description: None,
        position,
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
        review_state: SpecReviewState::Approved,
        review_findings: None,
        created_by_session: None,
    }
}

/// Whether `spec` is the blank-name bookkeeping row [`no_spec_placeholder`]
/// creates for an idea-driven run (and that legacy graph-only runs also
/// wrote). The blank `name` is the sentinel — idea text may live in
/// `description` — so `run_graph_dispatch` can purge a prior attempt's
/// terminal bookkeeping row without touching a still-live resume row or any
/// real user-authored spec (`graph_edit` rejects an empty name).
pub(crate) fn is_no_spec_placeholder(spec: &GraphSpec) -> bool {
    spec.is_no_spec_placeholder()
}

#[expect(clippy::type_complexity)]
pub(crate) fn resolve_spec_start(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    spec: &GraphSpec,
    existing_runs: &[GraphNodeRun],
    ensembles: &[EnsembleDetails],
    is_resume: bool,
    directed: Option<&DirectedStart>,
) -> Result<(
    SpecCursor,
    HashMap<String, Value>,
    Option<Value>,
    HashMap<String, usize>,
)> {
    // A directed run starts the spec at the operator-named node
    // regardless of status, seeding every earlier node's recorded output so
    // reachable `{{output:X}}` markers still bind. `iterations` stays empty,
    // which restarts the per-node iteration counters at 1.
    if let Some(start) = directed.filter(|d| d.spec_id == spec.id) {
        let target = resolve_directed_target(&start.node_arg, nodes, edges, ensembles)?;
        // Only nodes upstream of the resolved cursor reuse recorded outputs.
        // The cursor's own node (and everything downstream) is executed
        // fresh, so its prior output/input is never seeded.
        let upstream_ids = directed_upstream_node_ids(edges, &target.start_node_ids, &target.entry);
        check_upstream_prerequisites(
            nodes,
            edges,
            &upstream_ids,
            &target.start_node_ids,
            existing_runs,
            ensembles,
        )?;
        let node_outputs = upstream_node_outputs(nodes, &upstream_ids, existing_runs);
        return Ok((target.cursor, node_outputs, None, HashMap::new()));
    }
    // CB50 FR4: `Interrupted` resumes at its cursor only via `loop_continue`
    // (`is_resume: true`); `loop_run` (`is_resume: false`) restarts it from the
    // entry node. `Running` keeps its historic unconditional resume — a stale
    // `Running` from an abandoned attempt still resumes, which is the pre-CB50
    // behaviour for bound specs and is intentionally preserved.
    let should_resume = spec.status == GraphSpecStatus::Running
        || (spec.status == GraphSpecStatus::Interrupted && is_resume);
    if should_resume {
        // A parallel block whose router already fanned out but whose join
        // never settled resumes at the router: the recorded routes are
        // reused (a stochastic router is never re-invoked) and every
        // already-settled branch is replayed from its run rows.
        if let Some(resume) = resolve_parallel_block_resume(nodes, edges, ensembles, existing_runs)
        {
            let mut iterations = HashMap::<String, usize>::new();
            let mut seen = HashSet::<(String, i64)>::new();
            for run in existing_runs {
                let key = match ensemble_owning_node(&run.node_id, ensembles) {
                    Some(ensemble_id) => format!("ensemble:{ensemble_id}"),
                    None => run.node_id.clone(),
                };
                if seen.insert((key.clone(), run.iteration)) {
                    *iterations.entry(key).or_insert(0) += 1;
                }
            }
            let node_outputs = retained_node_outputs(nodes, existing_runs);
            return Ok((
                SpecCursor::Node(resume.router_id),
                node_outputs,
                resume.previous_output,
                iterations,
            ));
        }
        if let Some(last_run) = existing_runs.last() {
            // An ensemble's N members (+ its join) each get their own
            // `graph_runs` row sharing the same `iteration` number — dedupe
            // on (budget key, iteration) so a bounce into the ensemble
            // still counts as exactly one iteration (F1), not N+1.
            let mut iterations = HashMap::<String, usize>::new();
            let mut seen = HashSet::<(String, i64)>::new();
            for run in existing_runs {
                let key = match ensemble_owning_node(&run.node_id, ensembles) {
                    Some(ensemble_id) => format!("ensemble:{ensemble_id}"),
                    None => run.node_id.clone(),
                };
                if seen.insert((key.clone(), run.iteration)) {
                    *iterations.entry(key).or_insert(0) += 1;
                }
            }
            let cursor = match ensemble_owning_node(&last_run.node_id, ensembles) {
                Some(ensemble_id) => SpecCursor::Ensemble(ensemble_id),
                None => SpecCursor::Node(last_run.node_id.clone()),
            };
            // CM1 multi-hop retention: every already-completed node's output,
            // keyed by name, so a resumed pass can still resolve
            // `{{output:NodeName}}` for any earlier node — not only the last.
            let node_outputs = retained_node_outputs(nodes, existing_runs);
            // `{{previous_feedback}}` on the resumed node must reproduce exactly
            // what it saw on its interrupted attempt: the value propagated
            // *into* it, captured as `last_run.input` when its row was inserted
            // — never that node's own (later) output row.
            return Ok((cursor, node_outputs, last_run.input.clone(), iterations));
        }
    }

    Ok((
        SpecCursor::Node(find_entry_node(nodes, edges, &spec.name)?),
        HashMap::new(),
        None,
        HashMap::new(),
    ))
}

/// FR1/FR2: what a directed start judges an upstream `node` by. A plain node
/// is judged by its own latest run; a node owned by an ensemble — a member
/// or the join itself — is judged by the ensemble's quorum verdict, never by
/// a member's own run: a round-robin ensemble passes through whichever member
/// carried the vote, so one member's failure under a passed quorum is not an
/// unmet prerequisite. `verdict: None` means the node ran but no join run
/// covers its latest attempt yet, so there is nothing to judge it by — that
/// refuses, it never silently passes.
enum PrerequisiteJudge<'a> {
    Plain {
        run: &'a GraphNodeRun,
    },
    Ensemble {
        details: &'a EnsembleDetails,
        verdict: Option<&'a GraphNodeRun>,
    },
}

/// Recency by completion, not list position: in-place stamps (an interrupt,
/// a settle) keep the row's original `started_at` while advancing its
/// `completed_at`, and a lingering earlier attempt can complete after a
/// later row was already stamped — the latest result is the one that
/// completed last. Ties break by list position, mirroring the run list's
/// `(started_at, iteration, rowid)` order.
pub(super) fn latest_run_for_node<'a>(
    runs: &'a [GraphNodeRun],
    node_id: &str,
    min_iteration: Option<i64>,
) -> Option<&'a GraphNodeRun> {
    runs.iter()
        .enumerate()
        .filter(|(_, run)| run.node_id == node_id)
        .filter(|(_, run)| min_iteration.is_none_or(|min| run.iteration >= min))
        .max_by(|left, right| {
            left.1
                .completed_at
                .cmp(&right.1.completed_at)
                .then(left.0.cmp(&right.0))
        })
        .map(|(_, run)| run)
}

/// FR1: the judge for one upstream node. `None` means the node has no runs
/// and is skipped, as today. The covering join is the latest join run at the
/// member's iteration or later — one pass runs members and join under the
/// same `iteration`, so that join has seen the member's attempt. A member
/// whose latest run is *newer* than the last join ran again after that
/// verdict (the daemon died between the member and its join): that attempt
/// has no quorum, so the verdict is `None`.
fn prerequisite_judge<'a>(
    node: &'a GraphNode,
    runs: &'a [GraphNodeRun],
    ensembles: &'a [EnsembleDetails],
) -> Option<PrerequisiteJudge<'a>> {
    let own = latest_run_for_node(runs, &node.id, None);
    let Some(owner_id) = ensemble_owning_node(&node.id, ensembles) else {
        return own.map(|run| PrerequisiteJudge::Plain { run });
    };
    let details = ensembles
        .iter()
        .find(|candidate| candidate.ensemble.id == owner_id)?;
    // The join judges its own latest run — it IS the ensemble's verdict.
    if details.ensemble.join_node_id == node.id {
        return own.map(|run| PrerequisiteJudge::Ensemble {
            details,
            verdict: Some(run),
        });
    }
    let own = own?;
    let covering = latest_run_for_node(runs, &details.ensemble.join_node_id, Some(own.iteration));
    Some(PrerequisiteJudge::Ensemble {
        details,
        verdict: covering,
    })
}

/// Mirrors [`crate::graph_engine::routing::select_next_step`]: a `Fail` run is
/// routed by `fail` and `always` edges, an `Error` run by `error` edges only.
/// `Pass` is never judged here and `Interrupted` never routes this way.
fn routes_status(status: GraphRunStatus, condition: &GraphEdgeCondition) -> bool {
    match status {
        GraphRunStatus::Fail => matches!(
            condition,
            GraphEdgeCondition::Fail | GraphEdgeCondition::Always
        ),
        GraphRunStatus::Error => matches!(condition, GraphEdgeCondition::Error),
        _ => false,
    }
}

/// Whether `from_id`'s `status` is routed toward the directed start: one
/// outgoing edge whose condition routes that status and whose destination is
/// another upstream node or one of the start nodes. Existential on purpose —
/// one matching edge into the upstream cone is enough, even beside a second
/// matching edge to a dead end that live routing would call ambiguous.
fn failure_routes_to_start(
    from_id: &str,
    status: GraphRunStatus,
    edges: &[GraphEdge],
    targets: &HashSet<String>,
) -> bool {
    edges.iter().any(|edge| {
        edge.from_node == from_id
            && edge.to_node != from_id
            && routes_status(status, &edge.condition)
            && targets.contains(&edge.to_node)
    })
}

/// The label refusals name the directed start by: a plain target names its
/// node; an ensemble target (members plus join) names the ensemble.
fn start_target_label(
    start_node_ids: &[String],
    nodes: &[GraphNode],
    ensembles: &[EnsembleDetails],
) -> String {
    if start_node_ids.len() == 1 {
        let id = &start_node_ids[0];
        return nodes
            .iter()
            .find(|n| &n.id == id)
            .map(|n| n.name.clone())
            .unwrap_or_else(|| id.clone());
    }
    let start: HashSet<&str> = start_node_ids.iter().map(String::as_str).collect();
    for details in ensembles {
        let member_set: HashSet<&str> = details
            .members
            .iter()
            .map(|m| m.node_id.as_str())
            .chain(std::iter::once(details.ensemble.join_node_id.as_str()))
            .collect();
        if member_set == start {
            return details.ensemble.name.clone();
        }
    }
    nodes
        .iter()
        .find(|n| start.contains(n.id.as_str()))
        .map(|n| n.name.clone())
        .unwrap_or_else(|| start_node_ids.join(","))
}

/// Refuses a directed start when one upstream prerequisite is unmet: a plain
/// node whose latest run is Fail, Error or Interrupted, an ensemble whose
/// verdict is, or an ensemble with no verdict for the latest attempt.
/// A Fail or Error verdict is met when the graph's own edges route that
/// status toward the start node (the join's edges for a quorum verdict);
/// Interrupted never is. Skipping any other unmet gate as if it had passed
/// would route on work that never cleared its gates. Refusals name the
/// ensemble, never a member or the join.
fn check_one_prerequisite(
    node: &GraphNode,
    runs: &[GraphNodeRun],
    ensembles: &[EnsembleDetails],
    edges: &[GraphEdge],
    targets: &HashSet<String>,
    start_label: &str,
) -> anyhow::Result<()> {
    let Some(judge) = prerequisite_judge(node, runs, ensembles) else {
        return Ok(());
    };
    match judge {
        PrerequisiteJudge::Plain { run } => {
            if matches!(run.status, GraphRunStatus::Interrupted) {
                bail!(
                    "Directed run refused: prerequisite node '{}' last run was {} ({}). Re-run it first or start at an earlier node.",
                    node.name,
                    run.status.as_str(),
                    run.id
                );
            }
            if matches!(run.status, GraphRunStatus::Fail | GraphRunStatus::Error) {
                if failure_routes_to_start(&node.id, run.status, edges, targets)
                    || superseded_by_later_pass(&node.id, run, runs, edges)
                {
                    return Ok(());
                }
                bail!(
                    "Directed run refused: prerequisite node '{}' last run was {} ({}); no {} edge leads from it toward the start node '{}'. The failure is not superseded: no Pass or Always successor passed after it. Re-run it first or start at an earlier node.",
                    node.name,
                    run.status.as_str(),
                    run.id,
                    run.status.as_str(),
                    start_label
                );
            }
        }
        PrerequisiteJudge::Ensemble { details, verdict } => {
            let Some(latest) = verdict else {
                bail!(
                    "Directed run refused: prerequisite ensemble '{}' has no recorded verdict for this spec's latest attempt. Re-run it first or start at an earlier node.",
                    details.ensemble.name
                );
            };
            if matches!(latest.status, GraphRunStatus::Interrupted) {
                bail!(
                    "Directed run refused: prerequisite ensemble '{}' last run was {} ({}). Re-run it first or start at an earlier node.",
                    details.ensemble.name,
                    latest.status.as_str(),
                    latest.id
                );
            }
            if matches!(latest.status, GraphRunStatus::Fail | GraphRunStatus::Error) {
                let join = details.ensemble.join_node_id.as_str();
                if failure_routes_to_start(join, latest.status, edges, targets)
                    || superseded_by_later_pass(join, latest, runs, edges)
                {
                    return Ok(());
                }
                bail!(
                    "Directed run refused: prerequisite ensemble '{}' last run was {} ({}); no {} edge leads from it toward the start node '{}'. The failure is not superseded: no Pass or Always successor passed after it. Re-run it first or start at an earlier node.",
                    details.ensemble.name,
                    latest.status.as_str(),
                    latest.id,
                    latest.status.as_str(),
                    start_label
                );
            }
        }
    }
    Ok(())
}

/// Refuses a directed start when an upstream prerequisite (one whose output
/// would be reused) is unmet — see [`check_one_prerequisite`]. A failed or
/// errored upstream node is met when the graph's own edges route that status
/// toward the start node ([`select_next_step`]'s table).
///
/// [`select_next_step`]: crate::graph_engine::routing::select_next_step
pub(crate) fn check_upstream_prerequisites(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    upstream_ids: &HashSet<String>,
    start_node_ids: &[String],
    runs: &[GraphNodeRun],
    ensembles: &[EnsembleDetails],
) -> anyhow::Result<()> {
    let targets: HashSet<String> = upstream_ids
        .iter()
        .cloned()
        .chain(start_node_ids.iter().cloned())
        .collect();
    let start_label = start_target_label(start_node_ids, nodes, ensembles);
    for node in nodes.iter().filter(|n| upstream_ids.contains(&n.id)) {
        check_one_prerequisite(node, runs, ensembles, edges, &targets, &start_label)?;
    }
    Ok(())
}

/// Recorded outputs a directed start may reuse: only nodes upstream of its
/// cursor. The cursor's own output (and anything downstream) is never seeded.
pub(crate) fn upstream_node_outputs(
    nodes: &[GraphNode],
    upstream_ids: &HashSet<String>,
    runs: &[GraphNodeRun],
) -> HashMap<String, Value> {
    let upstream_runs: Vec<GraphNodeRun> = runs
        .iter()
        .filter(|run| upstream_ids.contains(&run.node_id))
        .cloned()
        .collect();
    retained_node_outputs(nodes, &upstream_runs)
}

pub(crate) fn retained_node_outputs(
    nodes: &[GraphNode],
    runs: &[GraphNodeRun],
) -> HashMap<String, Value> {
    let mut node_outputs = HashMap::new();
    for run in runs {
        if (run.status == GraphRunStatus::Pass || run.status == GraphRunStatus::Fail)
            && run.output.is_some()
        {
            if let Some(node) = nodes.iter().find(|n| n.id == run.node_id) {
                node_outputs.insert(node.name.clone(), run.output.clone().unwrap_or(Value::Null));
            }
        }
    }
    node_outputs
}
