//! Passages for the experience lane: the run of consecutive sentences of a
//! node that contains the most distinct question terms. Pure logic, no I/O.

use crate::domain::advisor::words_lowered;
use std::collections::HashSet;

/// Longest extract a node returns, in characters.
pub const PASSAGE_CHARS: usize = 600;

/// Key of a word for matching: a word of four or more letters that ends in
/// "s" matches the same word without that final "s".
pub fn match_key(word: &str) -> String {
    if word.chars().count() >= 4 {
        if let Some(stem) = word.strip_suffix('s') {
            return stem.to_string();
        }
    }
    word.to_string()
}

/// Minimum distinct question terms a node must share to be cited: two when
/// the question has two or more terms, otherwise one.
pub fn min_matches(terms: &[String]) -> usize {
    if unique_keys(terms).len() >= 2 {
        2
    } else {
        1
    }
}

fn unique_keys(terms: &[String]) -> Vec<String> {
    let set: HashSet<String> = terms.iter().map(|t| match_key(t)).collect();
    set.into_iter().collect()
}

/// How many of the keys occur as words in `text`.
fn distinct_matches(text: &str, keys: &[String]) -> usize {
    let words: HashSet<String> = words_lowered(text).iter().map(|w| match_key(w)).collect();
    keys.iter().filter(|k| words.contains(k.as_str())).count()
}

/// Splits a body into sentences: after a full stop, question mark or
/// exclamation mark followed by a space, and at every line break. Empty
/// sentences are dropped; an over-long sentence is cut at a word boundary.
pub fn sentences(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in body.lines() {
        let mut current = String::new();
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            current.push(c);
            if matches!(c, '.' | '?' | '!') && chars.peek() == Some(&' ') {
                push_sentence(&mut out, &current);
                current.clear();
            }
        }
        push_sentence(&mut out, &current);
    }
    out
}

fn push_sentence(out: &mut Vec<String>, raw: &str) {
    let trimmed = raw.trim();
    if !trimmed.is_empty() {
        out.push(cut_at_word(trimmed, PASSAGE_CHARS));
    }
}

/// `text` if it fits in `limit` characters, else its prefix cut at the last
/// whitespace before the limit.
fn cut_at_word(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let prefix: String = text.chars().take(limit).collect();
    match prefix.rfind(char::is_whitespace) {
        Some(i) => prefix[..i].trim_end().to_string(),
        None => prefix,
    }
}

/// The run of consecutive sentences, at most `PASSAGE_CHARS` long, with the
/// most distinct keys. Ties go to the earlier start, then the shorter run.
fn best_run(sents: &[String], keys: &[String]) -> (String, usize) {
    let mut best: Option<(String, usize)> = None;
    for start in 0..sents.len() {
        let mut run = String::new();
        for sentence in &sents[start..] {
            let candidate = if run.is_empty() {
                sentence.clone()
            } else {
                format!("{run} {sentence}")
            };
            if candidate.chars().count() > PASSAGE_CHARS {
                break;
            }
            run = candidate;
            let score = distinct_matches(&run, keys);
            let better = match &best {
                None => true,
                Some((_, s)) => score > *s,
            };
            if better {
                best = Some((run.clone(), score));
            }
        }
    }
    best.unwrap_or_default()
}

/// The passage of a body that answers the terms, with its distinct match
/// count. A body of `PASSAGE_CHARS` or fewer characters returns whole.
pub fn best_passage(body: &str, terms: &[String]) -> (String, usize) {
    let keys = unique_keys(terms);
    if body.chars().count() <= PASSAGE_CHARS {
        return (body.to_string(), distinct_matches(body, &keys));
    }
    best_run(&sentences(body), &keys)
}

#[cfg(test)]
#[path = "help_passage_tests.rs"]
mod help_passage_tests;
