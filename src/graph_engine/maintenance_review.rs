//! Adversarial review of a maintenance plan. Only an explicit `approved`
//! verdict lets a batch through; anything else, including output that is
//! not the expected JSON, rejects the whole batch.

use anyhow::{bail, Result};
use serde::Deserialize;

use crate::graph_engine::internal_target::{join_verdicts, InternalOutput, ParsedVerdict};

/// The verdict string that approves a batch.
pub const VERDICT_APPROVED: &str = "approved";

#[derive(Debug, Deserialize)]
struct ReviewOutput {
    verdict: String,
    #[serde(default)]
    findings: Vec<ReviewFinding>,
}

#[derive(Debug, Deserialize)]
struct ReviewFinding {
    #[serde(default)]
    severity: String,
    #[serde(default)]
    text: String,
}

/// The reviewer's decision on one batch, ready for the run record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewVerdict {
    pub approved: bool,
    pub verdict: String,
    pub notes: String,
}

/// Read the reviewer's output. Approves only when the verdict is exactly
/// `approved`; unparseable output is recorded as `invalid` and rejected.
pub fn read_review(output: &str) -> ReviewVerdict {
    match serde_json::from_str::<ReviewOutput>(output.trim()) {
        Ok(parsed) => ReviewVerdict {
            approved: parsed.verdict == VERDICT_APPROVED,
            verdict: parsed.verdict,
            notes: parsed
                .findings
                .iter()
                .map(|f| format!("[{}] {}", f.severity, f.text))
                .collect::<Vec<_>>()
                .join("\n"),
        },
        Err(e) => ReviewVerdict {
            approved: false,
            verdict: "invalid".to_string(),
            notes: format!("reviewer output is not a verdict: {e}"),
        },
    }
}

/// Parse one reviewer reply for an ensemble join. Only `approved` and
/// `rejected` parse; any other verdict, or output that is not a verdict,
/// counts as no verdict.
pub fn parse_review(output: &str) -> Result<ParsedVerdict> {
    let parsed: ReviewOutput = serde_json::from_str(output.trim())?;
    if !matches!(parsed.verdict.as_str(), "approved" | "rejected") {
        bail!("invalid verdict");
    }
    Ok(ParsedVerdict {
        approved: parsed.verdict == VERDICT_APPROVED,
        findings: parsed
            .findings
            .into_iter()
            .map(|f| (f.severity, f.text))
            .collect(),
    })
}

/// The batch verdict of one reviewer run: a single reply reads as
/// [`read_review`] does; an ensemble's replies are joined, and a join that
/// reaches no verdict is an error.
pub fn review_from_output(output: InternalOutput, min_pass: Option<u32>) -> Result<ReviewVerdict> {
    match output {
        InternalOutput::Single(text) => Ok(read_review(&text)),
        InternalOutput::Opinions(opinions) => {
            let joined = join_verdicts(&opinions, min_pass, parse_review)?;
            let verdict = if joined.approved {
                VERDICT_APPROVED
            } else {
                "rejected"
            };
            Ok(ReviewVerdict {
                approved: joined.approved,
                verdict: verdict.to_string(),
                notes: joined
                    .findings
                    .iter()
                    .map(|(severity, text)| format!("[{severity}] {text}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            })
        }
    }
}
