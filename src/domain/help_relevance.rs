//! Which Intelligence nodes answer a question, and in what order for the
//! experience lane. A node is relevant when its title and body share at
//! least half of the question's meaning words and at least two of them.
//! Pure logic, no I/O.

use crate::db::intelligence::IntelligenceNodeRecord;
use crate::domain::help_index::{tokenize, Index, Passage};
use std::collections::HashSet;

/// The distinct meaning words of a text, folded, stopwords removed.
fn distinct_terms(text: &str) -> HashSet<String> {
    tokenize(text).into_iter().collect()
}

/// `true` when `shared` of the question's `total` terms is at least half of
/// them and at least two.
fn covers(shared: usize, total: usize) -> bool {
    shared >= 2 && 2 * shared >= total
}

/// The nodes of `nodes` that answer `question`, best first. Relevant nodes
/// rank by the docs lane's BM25 over title and body, the title weighing more;
/// ties keep the order of `nodes`.
pub fn relevant_nodes(
    nodes: Vec<IntelligenceNodeRecord>,
    question: &str,
) -> Vec<IntelligenceNodeRecord> {
    let question_terms = distinct_terms(question);
    let total = question_terms.len();
    let relevant: Vec<IntelligenceNodeRecord> = nodes
        .into_iter()
        .filter(|node| {
            let shared = distinct_terms(&format!("{} {}", node.title, node.body))
                .iter()
                .filter(|t| question_terms.contains(*t))
                .count();
            covers(shared, total)
        })
        .collect();
    let passages: Vec<Passage> = relevant
        .iter()
        .map(|node| Passage {
            source: node.id.clone(),
            h2: node.title.clone(),
            h3: String::new(),
            text: node.body.clone(),
        })
        .collect();
    let terms: Vec<String> = question_terms.into_iter().collect();
    Index::new(passages)
        .rank(&terms)
        .into_iter()
        .map(|(_, index)| relevant[index].clone())
        .collect()
}

#[cfg(test)]
#[path = "help_relevance_tests.rs"]
mod help_relevance_tests;
