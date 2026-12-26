//! Docs lane of the `help` tool: the documentation embedded at compile time,
//! split into sections and selected deterministically. No model, no process.

use std::sync::OnceLock;

/// Characters kept per excerpt.
pub(crate) const EXCERPT_CHARS: usize = 600;
/// Excerpts returned per question.
pub(crate) const EXCERPT_LIMIT: usize = 3;
/// Section used when no term matches: the first section of the index.
const FALLBACK_SOURCE: &str = "docs/index.md";

/// Every page of `docs/`, embedded at compile time.
const EMBEDDED_DOCS: &[(&str, &str)] = &[
    ("agents.md", include_str!("../../docs/agents.md")),
    (
        "cli-reference.md",
        include_str!("../../docs/cli-reference.md"),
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

/// One `## ` section of a page. `source` is `docs/<file>#<slug>`, or
/// `docs/<file>` for the text before the first heading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Section {
    pub source: String,
    pub heading: String,
    pub body: String,
}

/// A section chosen for the answer, cut to `EXCERPT_CHARS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Excerpt {
    pub source: String,
    pub text: String,
}

/// All sections of every embedded page, split once and cached.
pub(crate) fn embedded_sections() -> &'static [Section] {
    static SECTIONS: OnceLock<Vec<Section>> = OnceLock::new();
    SECTIONS.get_or_init(|| {
        EMBEDDED_DOCS
            .iter()
            .flat_map(|(file, content)| split_sections(file, content))
            .collect()
    })
}

/// Splits one page on `## ` headings. Lines inside fenced code blocks never
/// start a section.
pub(crate) fn split_sections(file: &str, content: &str) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    let mut current = Section {
        source: format!("docs/{file}"),
        heading: String::new(),
        body: String::new(),
    };
    let mut in_fence = false;
    for line in content.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
        }
        if !in_fence {
            if let Some(heading) = line.strip_prefix("## ") {
                flush(&mut sections, &mut current);
                current = Section {
                    source: format!("docs/{file}#{}", slug(heading)),
                    heading: heading.trim().to_string(),
                    body: String::new(),
                };
                continue;
            }
        }
        current.body.push_str(line);
        current.body.push('\n');
    }
    flush(&mut sections, &mut current);
    sections
}

fn flush(sections: &mut Vec<Section>, current: &mut Section) {
    if !current.body.trim().is_empty() || !current.heading.is_empty() {
        sections.push(std::mem::replace(
            current,
            Section {
                source: String::new(),
                heading: String::new(),
                body: String::new(),
            },
        ));
    }
}

/// GitHub-style anchor: lowercase, spaces to hyphens, punctuation dropped.
fn slug(heading: &str) -> String {
    heading
        .trim()
        .to_lowercase()
        .chars()
        .filter_map(|c| {
            if c.is_alphanumeric() {
                Some(c)
            } else if c == ' ' || c == '-' {
                Some('-')
            } else {
                None
            }
        })
        .collect()
}

/// Term hits in one section. Each term counts once: 2 when it is in the
/// heading, 1 when it is only in the body, so a section about the asked task
/// outranks a reference table that merely mentions the same words.
fn hits(section: &Section, terms: &[String]) -> usize {
    let heading = section.heading.to_lowercase();
    let body = section.body.to_lowercase();
    terms
        .iter()
        .map(|t| {
            let in_heading = if heading.contains(t.as_str()) { 2 } else { 0 };
            let in_body = usize::from(body.contains(t.as_str()));
            in_heading + in_body
        })
        .sum()
}

/// The sections that best match the terms, most hits first (ties keep page
/// order), at most `EXCERPT_LIMIT`. With no hit at all, the first section of
/// `docs/index.md`. Empty only when the index has no section.
pub(crate) fn select_excerpts(terms: &[String], sections: &[Section]) -> Vec<Excerpt> {
    let mut scored: Vec<(usize, &Section)> = sections
        .iter()
        .map(|s| (hits(s, terms), s))
        .filter(|(n, _)| *n > 0)
        .collect();
    scored.sort_by_key(|a| std::cmp::Reverse(a.0));
    if scored.is_empty() {
        return sections
            .iter()
            .find(|s| s.source.starts_with(FALLBACK_SOURCE))
            .map(|s| vec![excerpt(s)])
            .unwrap_or_default();
    }
    scored
        .into_iter()
        .take(EXCERPT_LIMIT)
        .map(|(_, s)| excerpt(s))
        .collect()
}

fn excerpt(section: &Section) -> Excerpt {
    let full = if section.heading.is_empty() {
        section.body.trim().to_string()
    } else {
        format!("## {}\n{}", section.heading, section.body.trim())
    };
    Excerpt {
        source: section.source.clone(),
        text: full.chars().take(EXCERPT_CHARS).collect(),
    }
}

#[cfg(test)]
#[path = "help_docs_tests.rs"]
mod help_docs_tests;
