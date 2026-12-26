//! Tests for the docs lane's section split and deterministic selection.
use super::*;

fn section(source: &str, heading: &str, body: &str) -> Section {
    Section {
        source: source.to_string(),
        heading: heading.to_string(),
        body: body.to_string(),
    }
}

#[test]
fn split_names_each_section_by_its_anchor_and_skips_fenced_headings() {
    let page =
        "intro text\n\n## Alpha Beta\nbody a\n## Gamma!\n```\n## not a heading\n```\nbody g\n";
    let sections = split_sections("x.md", page);
    assert_eq!(sections.len(), 3, "{sections:?}");
    assert_eq!(sections[0].source, "docs/x.md");
    assert!(sections[0].heading.is_empty());
    assert_eq!(sections[1].source, "docs/x.md#alpha-beta");
    assert_eq!(sections[1].heading, "Alpha Beta");
    assert_eq!(sections[2].source, "docs/x.md#gamma");
    assert!(sections[2].body.contains("## not a heading"));
}

#[test]
fn most_term_hits_come_first_and_the_limit_holds() {
    let sections = vec![
        section("docs/a.md#one", "One", "graph"),
        section("docs/a.md#two", "Two", "graph queue model"),
        section("docs/a.md#three", "Three", "graph"),
        section("docs/a.md#four", "Four", "graph"),
        section("docs/a.md#five", "Five", "nothing here"),
    ];
    let terms = vec![
        "graph".to_string(),
        "queue".to_string(),
        "model".to_string(),
    ];
    let picked = select_excerpts(&terms, &sections);
    assert_eq!(picked.len(), EXCERPT_LIMIT);
    assert_eq!(picked[0].source, "docs/a.md#two");
    assert_eq!(picked[1].source, "docs/a.md#one", "ties keep page order");
}

#[test]
fn heading_match_outranks_the_same_number_of_body_matches() {
    let sections = vec![
        section("docs/a.md#body", "Other", "alpha"),
        section("docs/a.md#head", "Alpha topic", "nothing"),
    ];
    let picked = select_excerpts(&["alpha".to_string()], &sections);
    assert_eq!(picked[0].source, "docs/a.md#head", "{picked:?}");
    assert_eq!(picked[1].source, "docs/a.md#body");
}

#[test]
fn no_hit_falls_back_to_the_first_section_of_the_index() {
    let sections = vec![
        section("docs/other.md#a", "A", "alpha"),
        section("docs/index.md", "", "Index intro"),
        section("docs/index.md#more", "More", "more"),
    ];
    let picked = select_excerpts(&["zzzz".to_string()], &sections);
    assert_eq!(picked.len(), 1);
    assert_eq!(picked[0].source, "docs/index.md");
}

#[test]
fn excerpts_are_cut_to_the_character_budget() {
    let long = "palabra ".repeat(400);
    let sections = vec![section("docs/a.md#long", "Long", &long)];
    let picked = select_excerpts(&["palabra".to_string()], &sections);
    assert!(picked[0].text.chars().count() <= EXCERPT_CHARS);
}

#[test]
fn embedded_docs_always_offer_a_non_empty_fallback_source() {
    let picked = select_excerpts(&["zzzz".to_string()], embedded_sections());
    assert!(!picked.is_empty());
    assert!(picked.iter().all(|e| e.source.starts_with("docs/")));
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
    for section in embedded_sections() {
        for retired in RETIRED_SYNC_NAMES {
            assert!(
                !section.heading.contains(retired) && !section.body.contains(retired),
                "{} presents retired `{retired}` as current",
                section.source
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
