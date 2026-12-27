//! Intelligence gardener: prune, merge and repair knowledge on the
//! internal adversarial crew.
//!
//! Volume, not clock: the daemon counts nodes created or changed since the
//! last pass and fires a background pass when the count crosses the
//! configured threshold (default 20) or when the configured interval
//! (default 7 days) passes without one, whichever comes first. A manual
//! command always launches a pass on demand, regardless of counters.
//!
//! Every pass proposes; nothing deletes without a recorded confirmation.
//! Candidates land in `gardener_proposals` and the actual prune, merge or
//! repair happens only through `confirm_gardener_proposal`, which flips the
//! recorded `confirmed` flag first.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

use anyhow::{anyhow, Result};

use crate::db::gardener_state::gardener_touch_notify;
use crate::db::Database;
use crate::domain::canopy_config::{CanopyConfig, GardenerConfig, CAP_GARDENER};

pub const GARDENER_PROMPT: &str = r#"You are the adversarial gardener for a knowledge base.

Below is a pass summary: duplicate, merge and repair proposals the scan found.
Challenge every proposal in order:
(a) Name the first proposal that destroys information instead of pruning, merging or repairing it.
(b) Name the first pair the scan grouped together that a reader would keep separate.
(c) Name anything the summary missed that a gardener should have proposed.

Return exactly one JSON object and nothing else:
{"verdict":"approved"|"rejected","findings":[{"severity":"high"|"medium"|"low","text":"..."}]}
"#;

pub type GardenerRunner = Arc<
    dyn Fn(String, String, String) -> Pin<Box<dyn Future<Output = Result<String>> + Send>>
        + Send
        + Sync,
>;

static STARTED: OnceLock<()> = OnceLock::new();

fn wake_gardener_worker() {
    gardener_touch_notify().notify_one();
}

/// Volume-or-floor trigger: fire when `changed` nodes since the last pass
/// reach the configured threshold, or when `now_secs` is past the
/// configured interval after `last_pass_at` — whichever comes first.
/// `last_pass_at == 0` (no pass ever ran) counts the floor as due.
pub fn should_pass(cfg: &GardenerConfig, changed: u64, now_secs: i64, last_pass_at: i64) -> bool {
    if changed >= u64::from(cfg.threshold.max(1)) {
        return true;
    }
    if last_pass_at <= 0 {
        return true;
    }
    let interval_secs = (cfg.interval_days.max(1) as i64) * 86_400;
    now_secs.saturating_sub(last_pass_at) >= interval_secs
}

/// Outcome of one gardener pass.
#[derive(Debug)]
pub struct PassReport {
    pub changed: u64,
    pub proposals: usize,
    pub crew_reviewed: bool,
    pub crew_output: Option<String>,
}

/// One proposal the scan found, before it is recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundProposal {
    pub kind: &'static str,
    pub node_ids: Vec<String>,
    pub rationale: String,
}

fn normalize(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Group nodes into duplicate (same title and body), merge (same title,
/// distinct bodies) and repair (empty title or body) proposals. Pure:
/// no database, no crew.
pub fn find_proposals(nodes: &[(String, String, String)]) -> Vec<FoundProposal> {
    let mut out = Vec::new();
    for (id, title, body) in nodes {
        if title.trim().is_empty() || body.trim().is_empty() {
            out.push(FoundProposal {
                kind: "repair",
                node_ids: vec![id.clone()],
                rationale: "node has an empty title or body".to_string(),
            });
        }
    }
    let mut by_title: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, (_, title, _)) in nodes.iter().enumerate() {
        if title.trim().is_empty() {
            continue;
        }
        by_title.entry(normalize(title)).or_default().push(index);
    }
    let mut titles: Vec<String> = by_title.keys().cloned().collect();
    titles.sort();
    for title in titles {
        let members = &by_title[&title];
        if members.len() < 2 {
            continue;
        }
        let mut by_body: HashMap<String, Vec<String>> = HashMap::new();
        for index in members {
            let (id, _, body) = &nodes[*index];
            by_body.entry(normalize(body)).or_default().push(id.clone());
        }
        let mut bodies: Vec<String> = by_body.keys().cloned().collect();
        bodies.sort();
        for body in &bodies {
            let ids = &by_body[body];
            if ids.len() > 1 {
                let mut ids = ids.clone();
                ids.sort();
                out.push(FoundProposal {
                    kind: "duplicate",
                    node_ids: ids,
                    rationale: format!("{} nodes share one title and body", by_body[body].len()),
                });
            }
        }
        if bodies.len() > 1 {
            let mut ids: Vec<String> = bodies.iter().map(|body| by_body[body][0].clone()).collect();
            ids.sort();
            out.push(FoundProposal {
                kind: "merge",
                node_ids: ids,
                rationale: "one title holds distinct bodies worth merging".to_string(),
            });
        }
    }
    out
}

/// Run one pass: count changes since the watermark, propose duplicates,
/// merges and repairs (never delete), record the new watermark, then hand
/// the summary to the crew runner when one is given. Always runs —
/// callers decide whether counters warranted it.
pub async fn run_pass(
    db: &Database,
    cfg: &GardenerConfig,
    runner: Option<GardenerRunner>,
    now_secs: i64,
) -> Result<PassReport> {
    let state = db.get_gardener_state()?;
    let changed = db.count_changed_since(state.seen_touched_at)?;
    let nodes = db.list_gardener_nodes()?;
    let refs: Vec<(String, String, String)> = nodes
        .iter()
        .map(|node| (node.id.clone(), node.title.clone(), node.body.clone()))
        .collect();
    let found = find_proposals(&refs);
    for proposal in &found {
        db.insert_gardener_proposal(
            proposal.kind,
            &proposal.node_ids,
            &proposal.rationale,
            now_secs,
        )?;
    }
    db.set_gardener_state(crate::db::gardener_state::GardenerState {
        last_pass_at: now_secs,
        seen_touched_at: db.max_content_touched()?,
    })?;
    let mut report = PassReport {
        changed,
        proposals: found.len(),
        crew_reviewed: false,
        crew_output: None,
    };
    if let Some(runner) = runner {
        let output = runner(
            cfg.platform.clone(),
            cfg.model.clone(),
            build_prompt(&found, changed),
        )
        .await?;
        report.crew_reviewed = true;
        report.crew_output = Some(output);
    }
    Ok(report)
}

/// Start the background worker: fires when [`should_pass`] says so, on
/// every [`note_touch`] wake and at least once a day.
pub fn start_gardener_worker(db: Arc<Database>) {
    if STARTED.set(()).is_err() {
        return;
    }
    let notify = gardener_touch_notify();
    // FR1: gardener passes read and write the database: keep them on the
    // database runtime, off the threads carrying session output and input.
    crate::daemon::db_runtime::handle().spawn(async move {
        loop {
            if let Err(e) = maybe_run_pass(Arc::clone(&db)).await {
                tracing::warn!("gardener worker: {e:#}");
            }
            tokio::select! {
                () = notify.notified() => {},
                () = tokio::time::sleep(std::time::Duration::from_secs(86_400)) => {},
            }
        }
    });
}

async fn maybe_run_pass(db: Arc<Database>) -> Result<()> {
    let cfg = current_config();
    if !target_usable(&cfg) {
        return Ok(());
    }
    let state = db.get_gardener_state()?;
    let changed = db.count_changed_since(state.seen_touched_at)?;
    let now_secs = chrono::Utc::now().timestamp();
    if !should_pass(&cfg.gardener, changed, now_secs, state.last_pass_at) {
        return Ok(());
    }
    let runner = production_runner(Arc::clone(&db), cfg.clone());
    let report = run_pass(&db, &cfg.gardener, Some(runner), now_secs).await?;
    tracing::info!(
        "gardener pass: {} changed, {} proposals",
        report.changed,
        report.proposals
    );
    wake_gardener_worker();
    Ok(())
}

/// Whether the gardener has a model to run on: `[gardener].enabled` is on
/// and the shared `gardener` target carries a crew or a harness. Explicit
/// `[gardener].enabled = false` always opts out.
pub(crate) fn target_usable(cfg: &CanopyConfig) -> bool {
    let target = cfg.resolve_internal_model(CAP_GARDENER);
    cfg.gardener.enabled && (!target.crew.trim().is_empty() || !target.harness.trim().is_empty())
}

fn current_config() -> CanopyConfig {
    let dir =
        crate::daemon::helpers::data_dir().unwrap_or_else(|_| crate::domain::prompts::canopy_dir());
    CanopyConfig::load(&dir)
}

/// The runner the daemon worker and the manual command use: resolves the
/// configured crew (rotating past failures, like the spec review) or falls
/// back to the configured platform pair.
pub fn production_runner(db: Arc<Database>, cfg: CanopyConfig) -> GardenerRunner {
    Arc::new(move |_platform: String, _model: String, prompt: String| {
        let db = Arc::clone(&db);
        let cfg = cfg.clone();
        Box::pin(async move {
            let crew = cfg
                .resolve_internal_model(CAP_GARDENER)
                .crew
                .trim()
                .to_string();
            let mut after: Option<usize> = None;
            for _ in 0..3 {
                let Some((platform, model)) = next_pair(&db, &cfg, &crew, &mut after)? else {
                    continue;
                };
                if let Ok(out) = invoke_with_pair(&cfg, &platform, &model, &prompt).await {
                    return Ok(out);
                }
            }
            Err(anyhow!("gardener crew '{crew}' has no available member"))
        }) as Pin<Box<dyn Future<Output = Result<String>> + Send>>
    })
}

/// One attempt's platform pair: the configured platform when no crew is
/// set, else the next available crew member after `after` — over the
/// consumer's effective list (base plus the gardener override), so the
/// gardener can run stronger models than the base crew without copying it.
/// `None` means the crew has no available member for this attempt.
pub(crate) fn next_pair(
    db: &Database,
    cfg: &CanopyConfig,
    crew: &str,
    after: &mut Option<usize>,
) -> Result<Option<(String, String)>> {
    let target = cfg.resolve_internal_model(CAP_GARDENER);
    if crew.is_empty() {
        return Ok(Some((target.harness, target.model)));
    }
    let Some((platform, model, index)) =
        db.resolve_crew_pair(crew, *after, &target.crew_override)?
    else {
        return Ok(None);
    };
    *after = Some(index);
    Ok(Some((platform, model.unwrap_or_default())))
}

fn build_prompt(found: &[FoundProposal], changed: u64) -> String {
    let mut summary = format!("{GARDENER_PROMPT}\nChanged since last pass: {changed}\n");
    for proposal in found {
        summary.push_str(&format!(
            "- {}: {} ({})\n",
            proposal.kind,
            proposal.node_ids.join(", "),
            proposal.rationale
        ));
    }
    if found.is_empty() {
        summary.push_str("No proposals: the scan found nothing to prune, merge or repair.\n");
    }
    summary
}

/// Seconds one gardener pass may take. Clamped like the spec review: the
/// config cache parses `config.toml` without registry validation, so a
/// hand-edited 0 must not mean "no timeout".
pub(crate) fn gardener_timeout_secs(cfg: &CanopyConfig) -> u64 {
    cfg.gardener.timeout_seconds.max(30)
}

async fn invoke_with_pair(
    cfg: &CanopyConfig,
    platform: &str,
    model: &str,
    prompt: &str,
) -> Result<String> {
    let platform = platform.trim();
    let model = (!model.trim().is_empty()).then(|| model.trim());
    let Some(cli_config) = cfg.get_cli(platform) else {
        return Err(anyhow!("gardener platform '{platform}' not configured"));
    };
    let strategy = crate::domain::cli_strategy::CliStrategy::from_cli_config(cli_config);
    let mut cmd = strategy.build_command(prompt, model, None, None)?;
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    let child = cmd.spawn()?;
    let secs = gardener_timeout_secs(cfg);
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(secs),
        child.wait_with_output(),
    )
    .await
    .map_err(|_| anyhow!("gardener timed out after {secs} s; raise gardener.timeout_seconds"))??;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if !output.status.success() && stdout.trim().is_empty() {
        return Err(anyhow!("gardener failed: {}", stderr.trim()));
    }
    if stdout.trim().is_empty() && !stderr.trim().is_empty() {
        Ok(stderr)
    } else {
        Ok(stdout)
    }
}
