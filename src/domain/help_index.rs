//! Passages of the docs lane: a page cut into passages of bounded size and
//! ranked with BM25 over folded words, heading words weighted above body
//! words. Pure logic: no I/O, no model, no dependency.

use std::collections::{HashMap, HashSet};

/// BM25 term-frequency saturation.
const K1: f64 = 1.2;
/// BM25 length normalisation.
const B: f64 = 0.75;
/// A heading word weighs this many body words.
const HEADING_WEIGHT: f64 = 3.0;
/// Endings stripped by `fold`, longest first.
const SUFFIXES: &[&str] = &["ing", "ed", "es", "e", "s"];

/// Function words that never find a passage, in folded form.
pub(crate) const DOC_STOPWORDS: &[&str] = &[
    "a", "an", "the", "and", "or", "of", "to", "in", "on", "at", "by", "do", "does", "how", "what",
    "with", "from", "that", "this", "these", "which", "where", "when", "there", "into", "about",
    "your", "have", "will", "can", "you", "are", "not", "but", "any", "all", "one", "two", "its",
    "for", "is", "it", "be", "if", "as", "me", "my", "i", "como", "para", "pero", "este", "est",
    "esta", "estos", "estas", "cual", "cuales", "donde", "cuando", "sobre", "entre", "tiene",
    "puedo", "puede", "hacer", "usar", "que", "los", "las", "del", "por", "con", "una", "uno",
    "unos", "unas", "un", "el", "la", "de", "en", "y", "o", "si", "no", "es", "se", "su", "sus",
    "lo", "le", "les", "nos", "al", "todo", "todos", "todas", "hay", "muy", "mas", "son", "ser",
    "yo", "tu", "mi", "ya", "algo", "esto", "eso", "ese", "esa",
];

/// One searchable passage of a docs page. `text` opens with its `##` and
/// `###` heading lines, so the excerpt carries them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Passage {
    /// `docs/<page>#<anchor>`, the anchor of the `###` or else `##` heading.
    pub source: String,
    pub h2: String,
    pub h3: String,
    pub text: String,
}

/// Lowercase and unaccented, endings kept.
fn surface(word: &str) -> String {
    word.chars()
        .flat_map(char::to_lowercase)
        .map(unaccent)
        .collect()
}

/// Lowercase, unaccented, with the first matching ending dropped when at
/// least three letters remain: `guests`/`guest`, `scheduling`/`schedule`.
pub(crate) fn fold(word: &str) -> String {
    strip_ending(&surface(word))
}

fn strip_ending(plain: &str) -> String {
    for &suffix in SUFFIXES {
        if let Some(stem) = plain.strip_suffix(suffix) {
            if stem.chars().count() >= 3 {
                return stem.to_string();
            }
        }
    }
    plain.to_string()
}

fn unaccent(c: char) -> char {
    match c {
        'á' | 'à' | 'ä' | 'â' => 'a',
        'é' | 'è' | 'ë' | 'ê' => 'e',
        'í' | 'ì' | 'ï' | 'î' => 'i',
        'ó' | 'ò' | 'ö' | 'ô' => 'o',
        'ú' | 'ù' | 'ü' | 'û' => 'u',
        'ñ' => 'n',
        other => other,
    }
}

/// Folded words of `text` of two letters or more, without stopwords. A word
/// is a stopword in its surface form or its folded form, so `where` and
/// `does` drop even though folding turns them into `wher` and `doe`.
pub(crate) fn tokenize(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 2)
        .filter_map(|w| {
            let plain = surface(w);
            if DOC_STOPWORDS.contains(&plain.as_str()) {
                return None;
            }
            let folded = strip_ending(&plain);
            (!DOC_STOPWORDS.contains(&folded.as_str())).then_some(folded)
        })
        .collect()
}

/// `docs/<page>#<slug>` for a passage under the given headings.
pub(crate) fn slug(heading: &str) -> String {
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

/// The passages of a set of pages with their BM25 statistics, built once.
pub(crate) struct Index {
    pub(crate) passages: Vec<Passage>,
    weights: Vec<HashMap<String, f64>>,
    lengths: Vec<f64>,
    average: f64,
    document_frequency: HashMap<String, usize>,
}

impl Index {
    pub(crate) fn new(passages: Vec<Passage>) -> Self {
        let weights: Vec<HashMap<String, f64>> = passages.iter().map(weigh).collect();
        let lengths: Vec<f64> = weights.iter().map(|w| w.values().sum()).collect();
        let average = if lengths.is_empty() {
            1.0
        } else {
            lengths.iter().sum::<f64>() / lengths.len() as f64
        };
        let mut document_frequency: HashMap<String, usize> = HashMap::new();
        for weight in &weights {
            for term in weight.keys() {
                *document_frequency.entry(term.clone()).or_insert(0) += 1;
            }
        }
        Self {
            passages,
            weights,
            lengths,
            average: average.max(1.0),
            document_frequency,
        }
    }

    /// Passages with a positive score, best first (ties keep index order),
    /// as `(score, index)`.
    pub(crate) fn rank(&self, terms: &[String]) -> Vec<(f64, usize)> {
        let mut seen = HashSet::new();
        let unique: Vec<&str> = terms
            .iter()
            .map(String::as_str)
            .filter(|t| seen.insert(*t))
            .collect();
        let total = self.passages.len() as f64;
        let mut scored: Vec<(f64, usize)> = (0..self.passages.len())
            .map(|i| (self.score(i, &unique, total), i))
            .filter(|(s, _)| *s > 0.0)
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        scored
    }

    /// At most `limit` passages for the terms, best first. A passage is
    /// skipped when its source is taken or its heading group (`###`, else
    /// `##`) already holds two.
    pub(crate) fn pick(&self, terms: &[String], limit: usize) -> Vec<&Passage> {
        let mut picked: Vec<&Passage> = Vec::new();
        for (_, index) in self.rank(terms) {
            if picked.len() == limit {
                break;
            }
            let passage = &self.passages[index];
            let taken = picked.iter().any(|p| p.source == passage.source);
            let group = picked
                .iter()
                .filter(|p| p.h2 == passage.h2 && p.h3 == passage.h3)
                .count();
            if !taken && group < 2 {
                picked.push(passage);
            }
        }
        picked
    }

    fn score(&self, index: usize, terms: &[&str], total: f64) -> f64 {
        let weights = &self.weights[index];
        let length = self.lengths[index];
        terms
            .iter()
            .filter_map(|term| {
                let tf = *weights.get(*term)?;
                let df = self.document_frequency.get(*term).copied().unwrap_or(0) as f64;
                let idf = ((total - df + 0.5) / (df + 0.5) + 1.0).ln();
                let norm = K1 * (1.0 - B + B * length / self.average);
                Some(idf * tf * (K1 + 1.0) / (tf + norm))
            })
            .sum()
    }
}

fn weigh(passage: &Passage) -> HashMap<String, f64> {
    let mut weights: HashMap<String, f64> = HashMap::new();
    for token in tokenize(&passage.text) {
        *weights.entry(token).or_insert(0.0) += 1.0;
    }
    let headings = format!("{} {}", passage.h2, passage.h3);
    for token in tokenize(&headings) {
        *weights.entry(token).or_insert(0.0) += HEADING_WEIGHT - 1.0;
    }
    weights
}

/// A `##` or `###` heading line: its level and text.
fn heading(line: &str) -> Option<(u8, &str)> {
    if let Some(text) = line.strip_prefix("## ") {
        Some((2, text.trim()))
    } else {
        line.strip_prefix("### ").map(|text| (3, text.trim()))
    }
}

/// The lines under one `##` or `###` heading, with the headings above them.
struct Section {
    h2: String,
    h3: String,
    lines: Vec<String>,
}

impl Section {
    fn new(h2: &str, h3: &str) -> Self {
        Self {
            h2: h2.to_string(),
            h3: h3.to_string(),
            lines: Vec::new(),
        }
    }
}

/// Splits a page on `##` and `###` headings. Lines inside fenced code
/// blocks never start a section.
fn sections(content: &str) -> Vec<Section> {
    let mut out = vec![Section::new("", "")];
    let mut in_fence = false;
    for line in content.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
        }
        match (in_fence, heading(line)) {
            (false, Some((2, text))) => out.push(Section::new(text, "")),
            (false, Some((_, text))) => {
                let h2 = out.last().map_or_else(String::new, |s| s.h2.clone());
                out.push(Section::new(&h2, text));
            }
            _ => {
                if let Some(last) = out.last_mut() {
                    last.lines.push(line.to_string());
                }
            }
        }
    }
    out
}

/// Cuts one page into passages of at most `max_chars` characters each,
/// headings included. Passages never cross a `##` or `###` heading.
pub(crate) fn split_passages(page: &str, content: &str, max_chars: usize) -> Vec<Passage> {
    sections(content)
        .iter()
        .flat_map(|section| section_passages(page, section, max_chars))
        .collect()
}

fn section_passages(page: &str, section: &Section, max_chars: usize) -> Vec<Passage> {
    let prefix = heading_prefix(&section.h2, &section.h3);
    let budget = max_chars.saturating_sub(prefix.chars().count()).max(1);
    let source = source_of(page, section);
    pack(&blocks(&section.lines), budget)
        .into_iter()
        .map(|body| Passage {
            source: source.clone(),
            h2: section.h2.clone(),
            h3: section.h3.clone(),
            text: format!("{prefix}{body}"),
        })
        .collect()
}

fn heading_prefix(h2: &str, h3: &str) -> String {
    let mut prefix = String::new();
    if !h2.is_empty() {
        prefix.push_str(&format!("## {h2}\n"));
    }
    if !h3.is_empty() {
        prefix.push_str(&format!("### {h3}\n"));
    }
    prefix
}

fn source_of(page: &str, section: &Section) -> String {
    let anchor = if section.h3.is_empty() {
        &section.h2
    } else {
        &section.h3
    };
    if anchor.is_empty() {
        format!("docs/{page}")
    } else {
        format!("docs/{page}#{}", slug(anchor))
    }
}

/// Blocks separated by blank lines. A fenced code block is one block,
/// blank lines included.
fn blocks(lines: &[String]) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut in_fence = false;
    for line in lines {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
        }
        if line.trim().is_empty() && !in_fence {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
        } else {
            current.push(line.clone());
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Joins blocks into passages of at most `budget` characters. A block that
/// fits goes whole into a passage; a longer one is split by `split_block`.
fn pack(blocks: &[Vec<String>], budget: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for block in blocks {
        let text = block.join("\n");
        let size = text.chars().count();
        if size > budget {
            push_nonempty(&mut out, std::mem::take(&mut current));
            out.extend(split_block(block, budget));
        } else if current.is_empty() {
            current = text;
        } else if current.chars().count() + 2 + size <= budget {
            current.push_str("\n\n");
            current.push_str(&text);
        } else {
            out.push(std::mem::replace(&mut current, text));
        }
    }
    push_nonempty(&mut out, current);
    out
}

fn push_nonempty(out: &mut Vec<String>, text: String) {
    if !text.is_empty() {
        out.push(text);
    }
}

/// Splits an oversized block between its lines. A table keeps its header
/// and separator rows at the top of every piece.
fn split_block(block: &[String], budget: usize) -> Vec<String> {
    let head_len = table_head_len(block);
    let head = block[..head_len].join("\n");
    let head_cost = if head.is_empty() {
        0
    } else {
        head.chars().count() + 1
    };
    let room = budget.saturating_sub(head_cost).max(1);
    wrap_lines(&block[head_len..], room)
        .into_iter()
        .map(|group| {
            if head.is_empty() {
                group
            } else {
                format!("{head}\n{group}")
            }
        })
        .collect()
}

/// Two rows (header and separator) when the block is a table with rows.
fn table_head_len(block: &[String]) -> usize {
    match (block.first(), block.get(1)) {
        (Some(first), Some(second))
            if block.len() >= 3 && first.trim_start().starts_with('|') && is_separator(second) =>
        {
            2
        }
        _ => 0,
    }
}

fn is_separator(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.starts_with('|')
        && trimmed.contains('-')
        && trimmed.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

/// Groups whole lines into texts of at most `room` characters; a line
/// longer than `room` is cut into chunks first.
fn wrap_lines(lines: &[String], room: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for line in lines {
        for chunk in char_chunks(line, room) {
            let extra = usize::from(!current.is_empty());
            let needed = current.chars().count() + extra + chunk.chars().count();
            if needed > room && !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            if !current.is_empty() {
                current.push('\n');
            }
            current.push_str(&chunk);
        }
    }
    push_nonempty(&mut out, current);
    out
}

fn char_chunks(line: &str, size: usize) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    if chars.is_empty() {
        return vec![String::new()];
    }
    chars
        .chunks(size.max(1))
        .map(|chunk| chunk.iter().collect())
        .collect()
}

#[cfg(test)]
#[path = "help_index_tests.rs"]
mod help_index_tests;
