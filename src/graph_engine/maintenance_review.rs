//! Adversarial review of a maintenance plan. Only an explicit `approved`
//! verdict lets a batch through; anything else, including output that is
//! not the expected JSON, rejects the whole batch.

use serde::Deserialize;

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
