//! Docs lane of the `help` tool: the documentation embedded at compile time,
//! cut into passages and ranked deterministically. No model, no process.

use crate::domain::help_index::{split_passages, Index};
use std::sync::OnceLock;

/// Passages returned per question.
pub(crate) const EXCERPT_LIMIT: usize = 5;
/// Longest passage, in characters, headings included.
pub(crate) const DOC_PASSAGE_CHARS: usize = 1500;

/// Every page of `docs/`, embedded at compile time.
const EMBEDDED_DOCS: &[(&str, &str)] = &[
    ("agents.md", include_str!("../../docs/agents.md")),
    (
        "cli-reference.md",
        include_str!("../../docs/cli-reference.md"),
    ),
    (
        "common-tasks.md",
        include_str!("../../docs/common-tasks.md"),
    ),
    ("first-graph.md", include_str!("../../docs/first-graph.md")),
    (
        "global-harness-pil.md",
        include_str!("../../docs/global-harness-pil.md"),
    ),
    (
        "graphs-ensembles.md",
        include_str!("../../docs/graphs-ensembles.md"),
    ),
    (
        "graphs-execution.md",
        include_str!("../../docs/graphs-execution.md"),
    ),
    (
        "graphs-hooks-and-queues.md",
        include_str!("../../docs/graphs-hooks-and-queues.md"),
    ),
    (
        "graphs-isolation.md",
        include_str!("../../docs/graphs-isolation.md"),
    ),
    (
        "graphs-nodes.md",
        include_str!("../../docs/graphs-nodes.md"),
    ),
    (
        "graphs-operations.md",
        include_str!("../../docs/graphs-operations.md"),
    ),
    (
        "graphs-sharing.md",
        include_str!("../../docs/graphs-sharing.md"),
    ),
    (
        "graphs-templates.md",
        include_str!("../../docs/graphs-templates.md"),
    ),
    ("graphs.md", include_str!("../../docs/graphs.md")),
    ("index.md", include_str!("../../docs/index.md")),
    (
        "installation.md",
        include_str!("../../docs/installation.md"),
    ),
    (
        "intelligence.md",
        include_str!("../../docs/intelligence.md"),
    ),
    ("mcp-tools.md", include_str!("../../docs/mcp-tools.md")),
    (
        "network-and-privacy.md",
        include_str!("../../docs/network-and-privacy.md"),
    ),
    ("quickstart.md", include_str!("../../docs/quickstart.md")),
    ("rag.md", include_str!("../../docs/rag.md")),
    (
        "release-notes.md",
        include_str!("../../docs/release-notes.md"),
    ),
    ("tui.md", include_str!("../../docs/tui.md")),
];

/// A passage chosen for the answer: its source and its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Excerpt {
    pub source: String,
    pub text: String,
}

/// The passages of every embedded page with their search statistics. Built
/// once per process.
pub(crate) fn embedded_index() -> &'static Index {
    static INDEX: OnceLock<Index> = OnceLock::new();
    INDEX.get_or_init(|| {
        let passages = EMBEDDED_DOCS
            .iter()
            .flat_map(|(file, content)| split_passages(file, content, DOC_PASSAGE_CHARS))
            .collect();
        Index::new(passages)
    })
}

/// The best passages for the terms, at most `EXCERPT_LIMIT`. Empty when no
/// term matches any passage.
pub(crate) fn select_passages(terms: &[String]) -> Vec<Excerpt> {
    embedded_index()
        .pick(terms, EXCERPT_LIMIT)
        .into_iter()
        .map(|passage| Excerpt {
            source: passage.source.clone(),
            text: passage.text.clone(),
        })
        .collect()
}

#[cfg(test)]
#[path = "help_docs_tests.rs"]
mod help_docs_tests;

#[cfg(test)]
#[path = "help_questions_tests.rs"]
mod help_questions_tests;
