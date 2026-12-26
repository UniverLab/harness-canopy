//! Which Intelligence decisions a spec review is shown, and how much of each.
//!
//! Candidates are the active decisions of the spec's project and of every
//! project containing it. They are ranked by how many distinct spec terms
//! their title and body share; the best few are sent, each with an excerpt
//! that keeps the spec's terms when the body is long.

use std::collections::HashSet;

use anyhow::Result;

use crate::db::intelligence::IntelligenceNodeRecord;
use crate::db::Database;
use crate::domain::advisor::words_lowered;
use crate::domain::graphs::GraphSpec;
use crate::domain::help::STOPWORDS;
use crate::domain::specs::{extract_spec_section, SpecSection, SpecSectionResult};

/// Most decisions one review is shown.
pub(crate) const MAX_SENT: usize = 20;
/// Longest decision excerpt sent, in characters.
pub(crate) const MAX_BODY_CHARS: usize = 500;
/// Smallest candidate set in which a term shared by most decisions is noise.
const NOISE_SAMPLE_MIN: usize = 4;

/// What one review is shown: the decisions sent with their excerpts, and
/// every decision id known to the database, sent or not.
#[derive(Debug, Default)]
pub(crate) struct Selection {
    pub sent: Vec<(IntelligenceNodeRecord, String)>,
    /// Every decision id in the database, sent or not.
    pub known_ids: Vec<String>,
}

struct Candidate {
    node: IntelligenceNodeRecord,
    words: HashSet<String>,
}

/// Select the decisions for one spec review. A spec whose project has no
/// workdir, or no related decision, gets an empty selection.
pub(crate) fn select(db: &Database, spec: &GraphSpec) -> Result<Selection> {
    let known_ids = db.decision_node_ids()?;
    let Some(hash) = project_hash_for_spec(db, spec) else {
        return Ok(Selection {
            sent: Vec::new(),
            known_ids,
        });
    };
    let candidates = candidate_set(db, &scope_hashes(db, &hash)?)?;
    let terms = spec_terms(spec);
    let ranking_terms = ranking_terms(&terms, &candidates);
    let mut ranked: Vec<(usize, Candidate)> = candidates
        .into_iter()
        .filter_map(|c| {
            let score = ranking_terms
                .iter()
                .filter(|t| c.words.contains(t.as_str()))
                .count();
            (score > 0).then_some((score, c))
        })
        .collect();
    ranked.sort_by(|(sa, a), (sb, b)| {
        sb.cmp(sa)
            .then(b.node.created_at.cmp(&a.node.created_at))
            .then(a.node.id.cmp(&b.node.id))
    });
    let sent = ranked
        .into_iter()
        .take(MAX_SENT)
        .map(|(_, c)| {
            let excerpt = excerpt(&c.node.body, &terms);
            (c.node, excerpt)
        })
        .collect();
    Ok(Selection { sent, known_ids })
}

/// Known decision ids that a finding text cites while they were not sent.
pub(crate) fn unsent_citations<'a>(
    selection: &Selection,
    texts: impl IntoIterator<Item = &'a str>,
) -> Vec<String> {
    let sent: HashSet<&str> = selection
        .sent
        .iter()
        .map(|(node, _)| node.id.as_str())
        .collect();
    let texts: Vec<&str> = texts.into_iter().collect();
    selection
        .known_ids
        .iter()
        .filter(|id| !sent.contains(id.as_str()))
        .filter(|id| texts.iter().any(|text| cites(text, id)))
        .cloned()
        .collect()
}

/// The project hash the spec belongs to: its workdir, from the spec, its
/// graph or its creating session.
pub(crate) fn project_hash_for_spec(db: &Database, spec: &GraphSpec) -> Option<String> {
    spec.workdir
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
        })
        .map(|workdir| crate::domain::project::workdir_hash(&workdir))
}

/// The project hash followed by each ancestor up to the root. A cycle in
/// the containment edges ends the walk.
fn scope_hashes(db: &Database, hash: &str) -> Result<Vec<String>> {
    let mut scope = vec![hash.to_string()];
    let mut current = hash.to_string();
    while let Some(parent) = db.parent_project_hash(&current)? {
        if scope.contains(&parent) {
            break;
        }
        scope.push(parent.clone());
        current = parent;
    }
    Ok(scope)
}

fn candidate_set(db: &Database, scope: &[String]) -> Result<Vec<Candidate>> {
    let mut seen = HashSet::new();
    let mut candidates = Vec::new();
    for hash in scope {
        let nodes =
            db.list_project_knowledge_with(hash, Some("decision"), i64::MAX as usize, false)?;
        for node in nodes {
            if node.status == "superseded" || node.status == "deprecated" {
                continue;
            }
            if !seen.insert(node.id.clone()) {
                continue;
            }
            let words = words_lowered(&format!("{} {}", node.title, node.body))
                .into_iter()
                .collect();
            candidates.push(Candidate { node, words });
        }
    }
    Ok(candidates)
}

/// The spec's distinct terms, lowercased, without stop words: name, intent,
/// objective and functional requirements.
fn spec_terms(spec: &GraphSpec) -> Vec<String> {
    let description = spec.description.as_deref().unwrap_or("");
    let texts = [
        spec.name.clone(),
        spec.intent.clone().unwrap_or_default(),
        section_text(description, SpecSection::Objective),
        section_text(description, SpecSection::FunctionalRequirements),
    ];
    let mut seen = HashSet::new();
    texts
        .iter()
        .flat_map(|text| words_lowered(text))
        .filter(|word| !STOPWORDS.contains(&word.as_str()))
        .filter(|word| seen.insert(word.clone()))
        .collect()
}

/// The text of one spec section; the whole description when the section
/// cannot be read.
pub(crate) fn section_text(description: &str, section: SpecSection) -> String {
    match extract_spec_section(description, section) {
        Ok(
            SpecSectionResult::Tagged { content, .. } | SpecSectionResult::Legacy { content, .. },
        ) => content,
        Err(_) => description.to_string(),
    }
}

/// The terms that rank: the spec's terms minus those most candidates share,
/// which say nothing about relevance. Noise is only judged on a candidate set
/// of `NOISE_SAMPLE_MIN` or more.
fn ranking_terms(terms: &[String], candidates: &[Candidate]) -> Vec<String> {
    if candidates.len() < NOISE_SAMPLE_MIN {
        return terms.to_vec();
    }
    terms
        .iter()
        .filter(|term| {
            let shared = candidates
                .iter()
                .filter(|c| c.words.contains(term.as_str()))
                .count();
            shared * 2 <= candidates.len()
        })
        .cloned()
        .collect()
}

/// The decision body as sent: the body itself when short, otherwise the
/// stretch of at most `MAX_BODY_CHARS` cut at whole words that holds the most
/// distinct spec terms (ties go to the earliest). A body holding none of the
/// terms is sent from its start.
pub(crate) fn excerpt(body: &str, terms: &[String]) -> String {
    let chars: Vec<char> = body.chars().collect();
    if chars.len() <= MAX_BODY_CHARS {
        return body.to_string();
    }
    let spans = word_spans(&chars);
    let words: Vec<String> = spans
        .iter()
        .map(|&(start, end)| chars[start..end].iter().collect::<String>().to_lowercase())
        .collect();
    let wanted: HashSet<&str> = terms.iter().map(String::as_str).collect();
    let mut best = (0usize, 0usize, window_end(&spans, 0));
    for start in 0..spans.len() {
        let end = window_end(&spans, start);
        if end == start {
            continue;
        }
        let distinct: HashSet<&str> = words[start..end]
            .iter()
            .map(String::as_str)
            .filter(|w| wanted.contains(w))
            .collect();
        if distinct.len() > best.0 {
            best = (distinct.len(), start, end);
        }
    }
    let (_, start, end) = best;
    if end == 0 {
        return chars[..MAX_BODY_CHARS].iter().collect();
    }
    chars[spans[start].0..spans[end - 1].1].iter().collect()
}

/// Character ranges of the alphanumeric words of `chars`.
fn word_spans(chars: &[char]) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_alphanumeric() {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && chars[i].is_alphanumeric() {
            i += 1;
        }
        spans.push((start, i));
    }
    spans
}

/// Exclusive index of the last word that fits in `MAX_BODY_CHARS` when the
/// window starts at word `start`.
fn window_end(spans: &[(usize, usize)], start: usize) -> usize {
    let Some(&(begin, _)) = spans.get(start) else {
        return start;
    };
    let mut end = start;
    while end < spans.len() && spans[end].1 - begin <= MAX_BODY_CHARS {
        end += 1;
    }
    end
}

/// Whether `text` names `id` as a whole token.
fn cites(text: &str, id: &str) -> bool {
    text.match_indices(id).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + id.len()..].chars().next();
        !before.is_some_and(is_id_char) && !after.is_some_and(is_id_char)
    })
}

fn is_id_char(c: char) -> bool {
    c.is_alphanumeric() || c == '-' || c == '_'
}
