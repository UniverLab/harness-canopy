//! Routing for the `help` tool: pure logic, no I/O.
//!
//! The docs lane answers how Canopy works (tools, CLI, configuration,
//! concepts) from the embedded documentation. The experience lane answers
//! questions of judgment, trade-offs and lab experience through the advisor.

use crate::domain::advisor::{question_terms, words_lowered};

/// Which lane answers a `help` question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    Docs,
    Experience,
}

impl Lane {
    pub fn as_str(self) -> &'static str {
        match self {
            Lane::Docs => "docs",
            Lane::Experience => "experience",
        }
    }
}

/// Words that mark a question of judgment rather than a how-it-works
/// question. Deliberately not the advisor's `ADVICE_MARKERS`: those include
/// `como`/`how`, which every docs question carries too.
const JUDGMENT_WORDS: &[&str] = &[
    "conviene",
    "convendria",
    "recomienda",
    "recomiendas",
    "recomendar",
    "aconseja",
    "aconsejas",
    "mejor",
    "mejores",
    "ventaja",
    "ventajas",
    "contras",
    "experiencia",
    "should",
    "recommend",
    "advise",
    "tradeoff",
    "tradeoffs",
];

/// Spanish terms the docs use in English. Each Spanish word also adds its
/// English counterpart to the search terms.
const ES_TO_EN: &[(&str, &str)] = &[
    ("modelo", "model"),
    ("modelos", "model"),
    ("agente", "agent"),
    ("agentes", "agent"),
    ("grafo", "graph"),
    ("grafos", "graph"),
    ("cola", "queue"),
    ("colas", "queue"),
];

/// Question words too common to find a section by.
pub(crate) const STOPWORDS: &[&str] = &[
    "como", "cómo", "para", "pero", "este", "esta", "estos", "estas", "cual", "cuál", "cuales",
    "donde", "dónde", "cuando", "cuándo", "sobre", "entre", "tiene", "puedo", "puede", "hacer",
    "usar", "what", "how", "does", "with", "from", "that", "this", "which", "where", "when",
    "there", "into", "about", "your", "have", "will", "can",
];

/// Picks the lane. A forced lane wins; otherwise a judgment word sends the
/// question to the experience lane and anything else to the docs lane.
pub fn pick_lane(question: &str, forced: Option<&str>) -> Result<Lane, String> {
    match forced.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(auto_lane(question)),
        Some("docs") => Ok(Lane::Docs),
        Some("experience") => Ok(Lane::Experience),
        Some(other) => Err(format!(
            "lane '{other}' no existe: usa 'docs' o 'experience'"
        )),
    }
}

fn auto_lane(question: &str) -> Lane {
    let judgment = words_lowered(question)
        .iter()
        .any(|w| JUDGMENT_WORDS.contains(&w.as_str()));
    if judgment {
        Lane::Experience
    } else {
        Lane::Docs
    }
}

/// Search terms for the docs lane: the question's words of four letters or
/// more, minus stopwords, plus the topic hint and the English counterparts
/// of Spanish terms. Deduplicated, order kept.
pub fn docs_terms(question: &str, topic: Option<&str>) -> Vec<String> {
    let mut raw = question_terms(question);
    if let Some(topic) = topic {
        raw.extend(question_terms(topic));
    }
    let mut terms: Vec<String> = Vec::new();
    for term in raw {
        if STOPWORDS.contains(&term.as_str()) {
            continue;
        }
        if let Some((_, en)) = ES_TO_EN.iter().find(|(es, _)| *es == term) {
            push_unique(&mut terms, (*en).to_string());
        }
        push_unique(&mut terms, term);
    }
    terms
}

/// Search terms for the experience lane: the question's words of four
/// letters or more, minus the same stopwords as the docs lane. Deduplicated,
/// order kept.
pub fn experience_terms(question: &str) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    for term in question_terms(question) {
        if !STOPWORDS.contains(&term.as_str()) {
            push_unique(&mut terms, term);
        }
    }
    terms
}

fn push_unique(terms: &mut Vec<String>, term: String) {
    if !terms.contains(&term) {
        terms.push(term);
    }
}

#[cfg(test)]
#[path = "help_tests.rs"]
mod help_tests;
