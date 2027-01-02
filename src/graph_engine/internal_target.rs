//! One executor for every internal capability: spec review, help, the gardener
//! planner and its reviewer. A capability's target is one harness and model,
//! a crew that rotates to its next member when a call fails, or (opt-in, for
//! the judged capabilities only) an ensemble that asks every member at once.
//! Ensemble verdicts are joined by [`join_verdicts`], the threshold-of-passes
//! rule of graph ensembles applied to verdicts.

use std::time::Duration;

use anyhow::{anyhow, Result};

use crate::db::Database;
use crate::domain::canopy_config::{
    CanopyConfig, CAP_GARDENER_REVIEW, CAP_HELP, CAP_SPEC_REVIEW, MODE_ENSEMBLE,
};
use crate::graph_engine::maintenance::MaintenanceRunner;
use crate::graph_engine::spec_review;

/// Most attempts a rotating crew gets in one run.
const MAX_ROTATION_ATTEMPTS: usize = 3;

/// A verdict as a verdict parser reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedVerdict {
    pub approved: bool,
    /// `(severity, text)` pairs.
    pub findings: Vec<(String, String)>,
}

/// One ensemble member's answer: the text its own call returned, or the error
/// that call ended with.
#[derive(Debug)]
pub struct MemberOpinion {
    pub platform: String,
    pub model: String,
    pub result: Result<String>,
}

/// What one internal run produced.
#[derive(Debug)]
pub enum InternalOutput {
    Single(String),
    Opinions(Vec<MemberOpinion>),
}

impl InternalOutput {
    /// The text of a single-target run. An ensemble has no single text.
    pub fn into_text(self) -> Result<String> {
        match self {
            Self::Single(text) => Ok(text),
            Self::Opinions(_) => Err(anyhow!("ensemble output has no single text")),
        }
    }
}

/// Only the judged capabilities run an ensemble; elsewhere it is a rotation.
fn is_judged(capability: &str) -> bool {
    matches!(capability, CAP_SPEC_REVIEW | CAP_GARDENER_REVIEW)
}

/// Seconds one call may take: the resolved timeout, floored at 30 (at 1 for
/// help). Spec review keeps its own floor, which is the same rule.
fn timeout_secs(cfg: &CanopyConfig, capability: &str) -> u64 {
    if capability == CAP_SPEC_REVIEW {
        return spec_review::review_timeout_secs(cfg);
    }
    let resolved = cfg.resolve_internal_model(capability).timeout;
    if capability == CAP_HELP {
        resolved.max(1)
    } else {
        resolved.max(30)
    }
}

fn elapsed_message(capability: &str, secs: u64) -> String {
    if capability == CAP_SPEC_REVIEW {
        spec_review::timeout_error(secs)
    } else {
        format!("{capability} timed out after {secs} s")
    }
}

/// Run one prompt for `capability` on its resolved target.
pub async fn run_internal(
    db: &Database,
    cfg: &CanopyConfig,
    capability: &str,
    prompt: String,
    runner: &MaintenanceRunner,
) -> Result<InternalOutput> {
    let resolved = cfg.resolve_internal_model(capability);
    let secs = timeout_secs(cfg, capability);
    let crew = resolved.crew.trim();
    if crew.is_empty() {
        let text = call_once(
            capability,
            secs,
            runner,
            resolved.harness,
            resolved.model,
            prompt,
        )
        .await?;
        return Ok(InternalOutput::Single(text));
    }
    if resolved.mode == MODE_ENSEMBLE && is_judged(capability) {
        let members = db.resolve_crew_members(crew, &resolved.crew_override)?;
        if members.is_empty() {
            return Err(anyhow!("{capability} crew '{crew}' has no members"));
        }
        let opinions = futures::future::join_all(members.into_iter().map(|(platform, model)| {
            ask_member(capability, secs, runner, platform, model, &prompt)
        }))
        .await;
        return Ok(InternalOutput::Opinions(opinions));
    }
    let text = rotate(
        db,
        capability,
        crew,
        &resolved.crew_override,
        secs,
        runner,
        &prompt,
    )
    .await?;
    Ok(InternalOutput::Single(text))
}

/// One call, bounded by `secs`.
async fn call_once(
    capability: &str,
    secs: u64,
    runner: &MaintenanceRunner,
    platform: String,
    model: String,
    prompt: String,
) -> Result<String> {
    let call = runner(platform, model, prompt);
    tokio::time::timeout(Duration::from_secs(secs), call)
        .await
        .map_err(|_| anyhow!(elapsed_message(capability, secs)))?
}

/// One ensemble member's call; a member that fails records its error.
async fn ask_member(
    capability: &str,
    secs: u64,
    runner: &MaintenanceRunner,
    platform: String,
    model: Option<String>,
    prompt: &str,
) -> MemberOpinion {
    let model = model.unwrap_or_default();
    let result = call_once(
        capability,
        secs,
        runner,
        platform.clone(),
        model.clone(),
        prompt.to_string(),
    )
    .await;
    MemberOpinion {
        platform,
        model,
        result,
    }
}

/// Walk the crew from its next member on each failed call (error, timeout or
/// empty output), at most [`MAX_ROTATION_ATTEMPTS`] times and never more than
/// the crew has effective members. Returns the first non-blank text, or the
/// last error.
async fn rotate(
    db: &Database,
    capability: &str,
    crew: &str,
    ov: &crate::domain::crews::CrewOverride,
    secs: u64,
    runner: &MaintenanceRunner,
    prompt: &str,
) -> Result<String> {
    let members = db.crew_effective_member_count(crew, ov)?.unwrap_or(0);
    let attempts = members.min(MAX_ROTATION_ATTEMPTS);
    let mut after = None;
    let mut last_err = anyhow!("{capability} crew '{crew}' has no available member");
    for _ in 0..attempts {
        let Some((platform, model, index)) = db.resolve_crew_pair(crew, after, ov)? else {
            return Err(anyhow!(
                "{capability} crew '{crew}' has no available member"
            ));
        };
        after = Some(index);
        let call = call_once(
            capability,
            secs,
            runner,
            platform,
            model.unwrap_or_default(),
            prompt.to_string(),
        )
        .await;
        match call {
            Ok(text) if !text.trim().is_empty() => return Ok(text),
            Ok(_) => last_err = anyhow!("{capability} returned no output"),
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

/// Join ensemble verdicts. `m` is every member, including those that failed
/// to run; `k` is `min_pass` when given, else a majority, clamped into
/// `1..=m`. Approved when `k` members approve; rejected when `m - k + 1`
/// reject; otherwise an error. A member that failed or does not parse counts
/// as neither. The rejecting members' findings are joined, each prefixed
/// with `<platform>/<model>: `.
pub fn join_verdicts(
    opinions: &[MemberOpinion],
    min_pass: Option<u32>,
    parse: fn(&str) -> Result<ParsedVerdict>,
) -> Result<ParsedVerdict> {
    let members = opinions.len();
    if members == 0 {
        return Err(anyhow!("no ensemble members to join"));
    }
    let k = min_pass.map_or(members / 2 + 1, |n| n as usize);
    let k = k.clamp(1, members);
    let mut approving = 0;
    let mut rejecting = 0;
    let mut findings = Vec::new();
    for opinion in opinions {
        let verdict = opinion
            .result
            .as_ref()
            .ok()
            .and_then(|text| parse(text.as_str()).ok());
        let Some(verdict) = verdict else {
            continue;
        };
        if verdict.approved {
            approving += 1;
            continue;
        }
        rejecting += 1;
        let prefix = format!("{}/{}: ", opinion.platform, opinion.model);
        findings.extend(
            verdict
                .findings
                .into_iter()
                .map(|(severity, text)| (severity, format!("{prefix}{text}"))),
        );
    }
    if approving >= k {
        return Ok(ParsedVerdict {
            approved: true,
            findings,
        });
    }
    if rejecting > members - k {
        return Ok(ParsedVerdict {
            approved: false,
            findings,
        });
    }
    Err(anyhow!(
        "{} of {members} members gave a verdict",
        approving + rejecting
    ))
}

#[cfg(test)]
#[path = "internal_target_tests.rs"]
mod internal_target_tests;
