//! Tests for passage splitting, folding and BM25 ranking of the docs lane.
use super::*;

fn terms(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| fold(w)).collect()
}

#[test]
fn folding_matches_plurals_and_simple_verb_endings() {
    assert_eq!(fold("guests"), fold("guest"));
    assert_eq!(fold("scheduling"), fold("schedule"));
    assert_eq!(fold("invited"), fold("invite"));
    assert_eq!(fold("Días"), fold("dia"));
    assert_eq!(fold("Configuración"), "configuracion");
}

#[test]
fn tokenize_keeps_content_words_and_drops_question_words() {
    let tokens = tokenize("How do I invite a guest to one session?");
    assert!(tokens.contains(&fold("invite")), "{tokens:?}");
    assert!(tokens.contains(&fold("guest")), "{tokens:?}");
    assert!(!tokens.contains(&"how".to_string()), "{tokens:?}");
    assert!(!tokens.iter().any(|t| t.chars().count() < 2), "{tokens:?}");
}

#[test]
fn stopwords_drop_in_surface_or_folded_form() {
    for word in ["where", "does", "there", "these", "have", "donde", "sobre"] {
        assert!(
            !tokenize(word).contains(&fold(word)),
            "{word} should be a stopword"
        );
    }
    assert_eq!(
        tokenize("Where does the graph run?"),
        vec![fold("graph"), fold("run")]
    );
}

#[test]
fn passages_stay_within_the_budget_and_carry_their_headings() {
    let body = (0..200)
        .map(|i| format!("Paragraph {i} about remote guests and their access."))
        .collect::<Vec<_>>()
        .join("\n\n");
    let page = format!("## Remote guests\n### Invites\n{body}\n");
    let passages = split_passages("remote.md", &page, 1500);
    assert!(passages.len() > 1);
    for p in &passages {
        assert!(p.text.chars().count() <= 1500, "{}", p.text.len());
        assert!(p.text.starts_with("## Remote guests\n### Invites\n"));
        assert_eq!(p.h3, "Invites");
        assert_eq!(p.source, "docs/remote.md#invites");
    }
}

#[test]
fn passages_never_cross_a_heading() {
    let page = "## One\nalpha\n\n## Two\nbeta\n";
    let passages = split_passages("p.md", page, 1500);
    assert_eq!(passages.len(), 2);
    assert_eq!(passages[0].source, "docs/p.md#one");
    assert!(!passages[0].text.contains("beta"));
    assert_eq!(passages[1].source, "docs/p.md#two");
}

#[test]
fn a_fenced_block_that_fits_is_never_split() {
    let code = "```\nfirst line\n\nsecond line\n```";
    let page = format!("## Run\nIntro text.\n\n{code}\n");
    let passages = split_passages("p.md", &page, 1500);
    assert_eq!(passages.len(), 1);
    assert!(passages[0].text.contains(code), "{:?}", passages[0].text);
}

#[test]
fn a_long_table_splits_between_rows_and_repeats_its_header() {
    let mut page = String::from("## Table\n| name | meaning |\n|---|---|\n");
    for i in 0..150 {
        page.push_str(&format!("| row{i} | a meaning of some length here |\n"));
    }
    let passages = split_passages("p.md", &page, 1500);
    assert!(passages.len() > 1);
    for p in &passages {
        assert!(p.text.contains("| name | meaning |\n|---|---|\n| row"));
        assert!(p.text.chars().count() <= 1500);
    }
}

#[test]
fn a_heading_word_outranks_the_same_word_in_the_body() {
    let index = Index::new(vec![
        passage("docs/a.md#body", "Other", "", "alpha beta"),
        passage("docs/a.md#head", "Alpha topic", "", "nothing here"),
    ]);
    let ranked = index.rank(&terms(&["alpha"]));
    assert_eq!(index.passages[ranked[0].1].source, "docs/a.md#head");
}

#[test]
fn a_rare_word_outweighs_a_common_one() {
    let index = Index::new(vec![
        passage("docs/a.md#common", "C", "", "canopy graph model"),
        passage("docs/a.md#rare", "R", "", "canopy zebrafish"),
        passage("docs/a.md#plain", "P", "", "canopy"),
    ]);
    let ranked = index.rank(&terms(&["canopy", "zebrafish"]));
    assert_eq!(index.passages[ranked[0].1].source, "docs/a.md#rare");
}

#[test]
fn no_matching_word_ranks_nothing() {
    let index = Index::new(vec![passage("docs/a.md#a", "A", "", "alpha")]);
    assert!(index.rank(&terms(&["zzzz"])).is_empty());
    assert!(index.rank(&[]).is_empty());
}

#[test]
fn pick_takes_at_most_two_per_heading_and_never_repeats_a_source() {
    let index = Index::new(vec![
        passage("docs/a.md#one", "Top", "Same", "graph graph"),
        passage("docs/a.md#two", "Top", "Same", "graph graph graph"),
        passage("docs/a.md#three", "Top", "Same", "graph graph graph graph"),
        passage("docs/a.md#four", "Top", "Other", "graph"),
        passage("docs/a.md#four", "Top", "Other", "graph graph"),
    ]);
    let picked = index.pick(&terms(&["graph"]), 5);
    let same = picked.iter().filter(|p| p.h3 == "Same").count();
    assert_eq!(same, 2, "{picked:?}");
    let mut sources: Vec<&str> = picked.iter().map(|p| p.source.as_str()).collect();
    sources.sort_unstable();
    sources.dedup();
    assert_eq!(sources.len(), picked.len(), "{picked:?}");
}

fn passage(source: &str, h2: &str, h3: &str, text: &str) -> Passage {
    Passage {
        source: source.to_string(),
        h2: h2.to_string(),
        h3: h3.to_string(),
        text: text.to_string(),
    }
}
