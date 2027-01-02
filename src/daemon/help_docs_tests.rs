//! Tests for the docs lane's embedded passages and their selection.
use super::*;

fn terms(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

#[test]
fn no_matching_term_selects_nothing() {
    assert!(select_passages(&terms(&["zzzzqq"])).is_empty());
}

#[test]
fn selection_is_capped_and_every_source_is_unique() {
    let picked = select_passages(&terms(&["canopy", "graph", "daemon", "graph"]));
    assert!(!picked.is_empty());
    assert!(picked.len() <= EXCERPT_LIMIT);
    let mut sources: Vec<&str> = picked.iter().map(|e| e.source.as_str()).collect();
    sources.sort_unstable();
    sources.dedup();
    assert_eq!(sources.len(), picked.len());
}

#[test]
fn every_passage_is_within_the_budget_and_names_its_page() {
    for passage in embedded_index().passages.iter() {
        assert!(
            passage.text.chars().count() <= DOC_PASSAGE_CHARS,
            "{}",
            passage.source
        );
        assert!(passage.source.starts_with("docs/"), "{}", passage.source);
    }
}

const RETIRED_SYNC_NAMES: &[&str] = &[
    "sync_messages",
    "sync_broadcast",
    "sync_declare_intent",
    "sync_get_context",
    "sync_report_status",
    "sync_locks",
];

#[test]
fn retired_sync_names_absent_from_embedded_docs() {
    let top_level = [("README.md", include_str!("../../README.md"))];
    for (name, content) in EMBEDDED_DOCS.iter().chain(top_level.iter()) {
        for retired in RETIRED_SYNC_NAMES {
            assert!(
                !content.contains(retired),
                "{name} presents retired `{retired}` as current"
            );
        }
    }
    for passage in &embedded_index().passages {
        for retired in RETIRED_SYNC_NAMES {
            assert!(
                !passage.text.contains(retired),
                "{} presents retired `{retired}` as current",
                passage.source
            );
        }
    }
}

#[test]
fn intelligence_page_is_named_for_intelligence() {
    let names: Vec<&str> = EMBEDDED_DOCS.iter().map(|(name, _)| *name).collect();
    assert!(names.contains(&"intelligence.md"), "{names:?}");
    assert!(!names.contains(&"intelligence-and-sync.md"), "{names:?}");
    let old = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("docs")
        .join("intelligence-and-sync.md");
    assert!(!old.exists(), "{} should be renamed", old.display());
}
