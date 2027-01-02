//! The answer a probe asks the platform for, split in two so that an echo of
//! the prompt can never satisfy the check.
//!
//! The prompt carries the two halves on separate `first=`/`second=` labels
//! and asks the model to join them. A model that answers has to print the
//! joined text; a harness that only echoes its prompt (Codex 0.163.0 prints
//! the prompt in its stderr log) prints the halves but never the joined
//! text. [`ProbeAnswer::mentions`] lets the error picker skip the prompt
//! line, so an echoed prompt is never reported as the platform's error.

use super::{detect_misconfigured_invocation, detect_model_rejection};

/// Lower-cased substrings of a platform's usage/quota refusal. These are the
/// texts a platform prints when the account is out of allowance; the probe
/// reports them verbatim and never draws a conclusion about the roster.
const USAGE_LIMIT_MARKERS: &[&str] = &["usage limit", "quota", "rate limit"];

/// The two halves of one probe's expected answer. `first` is prefixed with
/// `cp` so the joined text is always a plain alphanumeric word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProbeAnswer {
    first: String,
    second: String,
}

impl ProbeAnswer {
    /// A fresh answer per probe run: 32 random hex digits split in two
    /// halves, so two concurrent probes can never be confused.
    pub(super) fn new() -> Self {
        let hex = uuid::Uuid::new_v4().simple().to_string();
        Self {
            first: format!("cp{}", &hex[..16]),
            second: hex[16..].to_string(),
        }
    }

    /// The text the model must print: the two halves joined with nothing
    /// between them.
    pub(super) fn joined(&self) -> String {
        format!("{}{}", self.first, self.second)
    }

    /// The prompt sent to the platform. It names both halves but never the
    /// joined text, so echoing it back cannot pass the check.
    pub(super) fn prompt(&self) -> String {
        format!(
            "Join first= and second= with nothing between them and reply with only the joined text. first={} second={}",
            self.first, self.second
        )
    }

    /// Whether a line carries either half, which is how the prompt (or a
    /// harness echo of it) shows up in captured output.
    fn mentions(&self, line: &str) -> bool {
        line.contains(&self.first) || line.contains(&self.second)
    }
}

/// Whether one line is a platform error the probe reports as such: the
/// argument-parser text, a model rejection, or a usage/quota limit.
fn is_error_line(line: &str) -> bool {
    let lower = line.to_lowercase();
    detect_misconfigured_invocation(line, "").is_some()
        || detect_model_rejection(line, "").is_some()
        || USAGE_LIMIT_MARKERS.iter().any(|m| lower.contains(m))
}

/// The platform's own text that explains a probe with no joined answer.
///
/// Order: the first error-looking line (stderr, then stdout); else the last
/// non-empty stderr line; else the last non-empty stdout line. A line that
/// carries either half of the answer is the prompt echo and is never
/// returned. `None` when only prompt echoes or nothing at all was printed.
pub(super) fn error_line(stdout: &str, stderr: &str, answer: &ProbeAnswer) -> Option<String> {
    let usable = |line: &&str| !line.trim().is_empty() && !answer.mentions(line);
    let streams = [stderr, stdout];
    for text in streams {
        if let Some(line) = text.lines().filter(usable).find(|l| is_error_line(l)) {
            return Some(line.trim().to_string());
        }
    }
    streams
        .into_iter()
        .find_map(|text| text.lines().rfind(usable))
        .map(|line| line.trim().to_string())
}
