//! Built-in adversarial spec review worker.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

use anyhow::{anyhow, Result};
use serde::Deserialize;
use tokio::sync::Notify;

use crate::db::Database;
use crate::domain::canopy_config::CanopyConfig;
use crate::domain::graphs::{SpecReviewFinding, SpecReviewState};

pub const SPEC_REVIEW_PROMPT: &str = r#"You are an adversarial spec reviewer.

Review the spec below against its intent. Work in this order:
(a) Check each functional requirement against the intent and name the first that contradicts or exceeds it. When the spec has no intent, the objective is the intent for this check.
(b) Check that the spec decides everything and contains no "choose", "consider" or "if needed".
(c) Check that no requirement asks the executor to measure, reproduce or report upstream.
(d) Check the spec against the active project decisions listed below (if any) and reject any spec that contradicts one, citing its id and title in the finding text. A spec that explicitly proposes changing an earlier decision says so instead of contradicting it silently.

Return exactly one JSON object and nothing else:
{"verdict":"approved"|"rejected","findings":[{"severity":"high"|"medium"|"low","text":"..."}]}
"#;

pub type ReviewRunner = Arc<
    dyn Fn(String, String, String) -> Pin<Box<dyn Future<Output = Result<String>> + Send>>
        + Send
        + Sync,
>;

static SPEC_REVIEW_NOTIFY: OnceLock<Arc<Notify>> = OnceLock::new();
static DELIVERY_NOTIFY: OnceLock<Arc<Notify>> = OnceLock::new();
static STARTED: OnceLock<()> = OnceLock::new();
static RUNNER_OVERRIDE: OnceLock<std::sync::RwLock<Option<ReviewRunner>>> = OnceLock::new();

pub fn spec_review_notify() -> Arc<Notify> {
    SPEC_REVIEW_NOTIFY
        .get_or_init(|| Arc::new(Notify::new()))
        .clone()
}

pub fn wake_spec_review_worker() {
    spec_review_notify().notify_one();
}

fn delivery_notify() -> Option<Arc<Notify>> {
    DELIVERY_NOTIFY.get().cloned()
}

fn runner_override() -> &'static std::sync::RwLock<Option<ReviewRunner>> {
    RUNNER_OVERRIDE.get_or_init(|| std::sync::RwLock::new(None))
}

#[allow(dead_code)]
pub fn set_review_runner_for_tests(runner: ReviewRunner) {
    *runner_override().write().unwrap() = Some(runner);
    wake_spec_review_worker();
}

#[allow(dead_code)]
pub fn clear_review_runner_for_tests() {
    *runner_override().write().unwrap() = None;
}

pub fn start_worker(db: Arc<Database>, scheduled_prompt_notify: Arc<Notify>) {
    let _ = DELIVERY_NOTIFY.set(scheduled_prompt_notify);
    if STARTED.set(()).is_err() {
        return;
    }
    // FR1: review bookkeeping is database work: run it on the database
    // runtime, not on the threads that carry session output and input.
    crate::daemon::db_runtime::handle().spawn(async move {
        let _ = db.requeue_in_review_specs();
        loop {
            if let Err(e) = run_pending_reviews(Arc::clone(&db)).await {
                tracing::warn!("spec review worker: {e:#}");
            }
            spec_review_notify().notified().await;
        }
    });
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewVerdict {
    verdict: String,
    findings: Vec<SpecReviewFinding>,
}

pub(crate) async fn run_pending_reviews(db: Arc<Database>) -> Result<()> {
    loop {
        let cfg = current_config();
        // The reviewer target resolves through `[internal_model]` with a
        // legacy `[spec_review]` fallback; the gate stays on usability
        // (a harness or a crew), exactly as before, so a globally
        // disabled review still drains graphs that opt back in.
        let resolved = cfg.resolve_internal_model("adversarial_reviewer");
        if resolved.harness.trim().is_empty() && resolved.crew.trim().is_empty() {
            break;
        }
        let max_parallel = (cfg.spec_review.max_parallel as usize).max(1);
        let in_review = db.count_in_review_specs()?;
        if in_review >= max_parallel {
            break;
        }
        let Some(spec) = db.claim_next_eligible_unreviewed_spec(cfg.spec_review.is_active())?
        else {
            break;
        };
        let db2 = Arc::clone(&db);
        crate::daemon::db_runtime::handle().spawn(async move {
            let _ = review_one(db2, spec).await;
            wake_spec_review_worker();
        });
    }
    Ok(())
}

fn current_config() -> CanopyConfig {
    let dir =
        crate::daemon::helpers::data_dir().unwrap_or_else(|_| crate::domain::prompts::canopy_dir());
    CanopyConfig::load(&dir)
}

pub(crate) async fn review_one(
    db: Arc<Database>,
    spec: crate::domain::graphs::GraphSpec,
) -> Result<()> {
    // Direct calls (tests, retries) may hand over an `unreviewed` spec
    // without going through the worker's claim; move it to `in_review`
    // so the conditional verdict write below can land. Already-claimed
    // specs and operator-approved specs are untouched.
    let _ = db.mark_spec_in_review_if_unreviewed(&spec.id)?;
    let cfg = current_config();
    let prompt = build_prompt(&db, &spec);
    let session_id = spec.created_by_session.clone();
    let resolved = cfg.resolve_internal_model("adversarial_reviewer");
    let crew = resolved.crew.trim().to_string();
    let mut last_err: Option<String> = None;
    let mut after: Option<usize> = None;
    for _ in 0..3 {
        let runner = runner_override().read().unwrap().clone();
        let out = if let Some(runner) = runner {
            let (platform, model) = if crew.is_empty() {
                (
                    resolved.harness.trim().to_string(),
                    resolved.model.trim().to_string(),
                )
            } else {
                match db.resolve_crew_pair(&crew, after, &cfg.spec_review.crew_override)? {
                    Some((platform, model, index)) => {
                        after = Some(index);
                        (platform, model.unwrap_or_default())
                    }
                    None => {
                        last_err =
                            Some(format!("spec_review crew '{crew}' has no available member"));
                        continue;
                    }
                }
            };
            runner(platform, model, prompt.clone()).await
        } else if crew.is_empty() {
            invoke_headless(&cfg, &prompt).await
        } else {
            match db.resolve_crew_pair(&crew, after, &cfg.spec_review.crew_override)? {
                Some((platform, model, index)) => {
                    after = Some(index);
                    invoke_with_pair(&cfg, &platform, model.as_deref(), &prompt).await
                }
                None => Err(anyhow!("spec_review crew '{crew}' has no available member")),
            }
        };
        match out.and_then(|text| parse_verdict(&text)) {
            Ok(v) => {
                apply_verdict(&db, &spec.id, &v)?;
                crate::graph_engine::spec_review_drain::drain_if_ready(
                    &db,
                    session_id.as_deref(),
                    delivery_notify().as_ref(),
                )?;
                return Ok(());
            }
            Err(e) => last_err = Some(e.to_string()),
        }
    }
    let cause = last_err.unwrap_or_else(|| "unknown error".to_string());
    let findings = vec![SpecReviewFinding {
        severity: "high".to_string(),
        text: cause,
    }];
    db.set_spec_review_result(&spec.id, SpecReviewState::ReviewError, Some(&findings))?;
    crate::graph_engine::spec_review_drain::drain_if_ready(
        &db,
        session_id.as_deref(),
        delivery_notify().as_ref(),
    )?;
    Ok(())
}

fn active_decisions(
    db: &Database,
    spec: &crate::domain::graphs::GraphSpec,
) -> Vec<crate::db::intelligence::IntelligenceNodeRecord> {
    let workdir: Option<String> = spec
        .workdir
        .clone()
        .or_else(|| {
            spec.graph_id.as_ref().and_then(|graph_id| {
                db.get_graph(graph_id)
                    .ok()
                    .flatten()
                    .map(|graph| graph.workdir)
            })
        })
        .or_else(|| {
            spec.created_by_session
                .as_ref()
                .and_then(|session| db.get_session_workdir(session).ok().flatten())
        });
    let Some(workdir) = workdir else {
        return Vec::new();
    };
    let hash = crate::domain::project::workdir_hash(&workdir);
    db.list_project_knowledge(&hash, Some("decision"), 20)
        .unwrap_or_default()
        .into_iter()
        .filter(|node| node.status != "superseded" && node.status != "deprecated")
        .collect()
}

fn build_prompt(db: &Database, spec: &crate::domain::graphs::GraphSpec) -> String {
    let intent = spec.intent.as_deref().unwrap_or("none");
    let objective = spec.description.as_deref().unwrap_or("");
    let decisions = active_decisions(db, spec);
    let decisions = if decisions.is_empty() {
        "none".to_string()
    } else {
        decisions
            .iter()
            .map(|node| {
                let body: String = node.body.chars().take(500).collect();
                format!("- [{}] {}: {}", node.id, node.title, body)
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    format!(
        "{SPEC_REVIEW_PROMPT}\n\nSpec name: {}\nIntent: {}\nObjective: {}\nRequirements: {}\nActive project decisions:\n{}\n",
        spec.name, intent, objective, objective, decisions
    )
}

fn parse_verdict(text: &str) -> Result<ReviewVerdict> {
    let trimmed = text.trim();
    let verdict = serde_json::from_str::<ReviewVerdict>(trimmed)
        .ok()
        .or_else(|| {
            let start = trimmed.find('{')?;
            let end = trimmed.rfind('}')?;
            (end >= start)
                .then(|| serde_json::from_str::<ReviewVerdict>(&trimmed[start..=end]).ok())
                .flatten()
        })
        .ok_or_else(|| anyhow!("unparsable review verdict"))?;
    if !matches!(verdict.verdict.as_str(), "approved" | "rejected") {
        return Err(anyhow!("invalid verdict"));
    }
    Ok(verdict)
}

fn apply_verdict(db: &Database, spec_id: &str, v: &ReviewVerdict) -> Result<()> {
    let state = match v.verdict.as_str() {
        "approved" => SpecReviewState::Approved,
        "rejected" => SpecReviewState::Rejected,
        _ => return Err(anyhow!("invalid verdict")),
    };
    // The write is conditional on the spec still being `in_review`: an
    // operator `approve_review` that landed while this review ran already
    // closed it, and a stale verdict must not overwrite the override (or
    // enqueue on its behalf).
    if !db.set_spec_review_result_if_in_review(spec_id, state, Some(&v.findings))? {
        return Ok(());
    }
    if state == SpecReviewState::Approved {
        if let Some(queue_id) = db.take_spec_review_queue(spec_id)? {
            enqueue_approved_spec(db, spec_id, &queue_id)?;
        }
    }
    Ok(())
}

/// Auto-enqueue a freshly approved spec into its `spec_edit create`
/// `queue_id` target. A deleted queue, a deleted spec, or an existing
/// membership skips silently: the verdict stands regardless. Returns
/// `true` when the spec was actually added — the operator override reports
/// the enqueue in its result only then.
pub(crate) fn enqueue_approved_spec(db: &Database, spec_id: &str, queue_id: &str) -> Result<bool> {
    let Some(spec) = db.get_graph_spec(spec_id)? else {
        return Ok(false);
    };
    if db.get_queue_details(queue_id)?.is_none() {
        return Ok(false);
    }
    if db.queue_has_member(queue_id, spec_id)? {
        return Ok(false);
    }
    let pending = spec.status == crate::domain::graphs::GraphSpecStatus::Pending;
    db.add_queue_member_grouped(queue_id, spec_id, None, pending)?;
    Ok(true)
}

/// Seconds one spec review run may take. Resolved through `[internal_model]`
/// with the legacy `[spec_review]` fallback, then clamped to at least 30
/// because a hand-edited 0 must not mean "no timeout".
pub(crate) fn review_timeout_secs(cfg: &CanopyConfig) -> u64 {
    cfg.resolve_internal_model("adversarial_reviewer")
        .timeout
        .max(30)
}

/// The error a timed-out review reports, naming the limit and the setting.
pub(crate) fn timeout_error(secs: u64) -> String {
    format!("spec review timed out after {secs} s; raise spec_review.timeout_seconds")
}

async fn invoke_headless(cfg: &CanopyConfig, prompt: &str) -> Result<String> {
    let resolved = cfg.resolve_internal_model("adversarial_reviewer");
    let platform = resolved.harness.trim().to_string();
    let model = resolved.model.trim().to_string();
    let model = (!model.is_empty()).then_some(model);
    invoke_with_pair(cfg, &platform, model.as_deref(), prompt).await
}

/// Invoke one reviewer pair directly: the platform path passes its
/// configured pair, the crew path the resolved member's pair.
async fn invoke_with_pair(
    cfg: &CanopyConfig,
    platform: &str,
    model: Option<&str>,
    prompt: &str,
) -> Result<String> {
    let platform = platform.trim();
    let model = model.map(str::trim).filter(|m| !m.is_empty());
    let Some(cli_config) = cfg.get_cli(platform) else {
        return Err(anyhow!("spec_review platform '{platform}' not configured"));
    };
    let strategy = crate::domain::cli_strategy::CliStrategy::from_cli_config(cli_config);
    let mut cmd = strategy.build_command(prompt, model, None, None)?;
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    let child = cmd.spawn()?;
    let secs = review_timeout_secs(cfg);
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(secs),
        child.wait_with_output(),
    )
    .await
    .map_err(|_| anyhow!(timeout_error(secs)))??;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if !output.status.success() && stdout.trim().is_empty() {
        return Err(anyhow!("reviewer failed: {}", stderr.trim()));
    }
    if stdout.trim().is_empty() && !stderr.trim().is_empty() {
        Ok(stderr)
    } else {
        Ok(stdout)
    }
}

fn findings_str(spec: &crate::domain::graphs::GraphSpec) -> String {
    spec.review_findings
        .as_ref()
        .and_then(|f| serde_json::to_string(f).ok())
        .unwrap_or_else(|| "[]".to_string())
}

/// Bail for an unqueued (bound-spec) run when any pending, non-placeholder
/// spec is not approved for execution. Skipped when the graph's effective
/// review state is `false` (a `disabled` graph, or `inherit` while the global
/// switch is off).
pub(crate) fn bail_if_unqueued_specs_unapproved(db: &Database, graph_id: &str) -> Result<()> {
    let cfg = current_config();
    let effective = db
        .get_graph(graph_id)?
        .map(|graph| {
            graph
                .spec_review_mode
                .resolves_enabled(cfg.spec_review.is_active())
        })
        .unwrap_or(cfg.spec_review.is_active());
    if !effective {
        return Ok(());
    }
    for spec in db.list_graph_specs(graph_id)? {
        if spec.status == crate::domain::graphs::GraphSpecStatus::Pending
            && !crate::graph_engine::is_no_spec_placeholder(&spec)
            && !spec.review_state.is_runnable()
        {
            anyhow::bail!(
                "spec '{}' is {}: review findings: {}",
                spec.name,
                spec.review_state.as_str(),
                findings_str(&spec)
            );
        }
    }
    Ok(())
}

/// Warn about stale running members and skip non-approved pending members for
/// a queue-driven dispatch.
pub(crate) fn warn_queue_dispatch_review_gates(
    db: &Database,
    graph_id: &str,
    queue_id: &str,
) -> Result<()> {
    for spec_id in db.queue_stale_running_members(queue_id, crate::system::boot_id().as_deref())? {
        tracing::warn!(
            "Graph '{}' queue run against '{}': member spec '{}' is 'running' with no              live node run in this daemon's lifetime; leaving it as-is. Reset it via              graph_control reset to resume if it's genuinely stuck.",
            graph_id,
            queue_id,
            spec_id
        );
    }
    for spec in db.queue_unapproved_pending_members(queue_id)? {
        tracing::warn!(
            "queue run skipped non-approved spec '{}' ({}): review findings: {}",
            spec.name,
            spec.review_state.as_str(),
            findings_str(&spec)
        );
    }
    Ok(())
}

/// For tests: process reviews until drained (best effort).
#[allow(dead_code)]
pub async fn drain_for_tests(db: &Arc<Database>) -> Result<()> {
    let _ = db.requeue_in_review_specs();
    // run multiple passes to handle spawns
    for _ in 0..20 {
        run_pending_reviews(Arc::clone(db)).await?;
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        if db.count_in_review_specs()? == 0 {
            let cfg = current_config();
            if !cfg.spec_review.is_active() {
                break;
            }
            // check if any unreviewed left
            let has = db.claim_next_unreviewed_spec()?;
            if let Some(s) = has {
                // put back as unreviewed
                db.mark_spec_unreviewed(&s.id)?;
            } else {
                break;
            }
        }
    }
    Ok(())
}
