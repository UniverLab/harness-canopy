//! Tests for the experience lane's passages: term keys, sentence splitting,
//! the best run, and the minimum match count.
use super::*;

fn terms(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_plural_in_the_text_matches_the_singular_term() {
    assert_eq!(match_key("infers"), "infer");
    assert_eq!(match_key("infer"), "infer");
    assert_eq!(match_key("this"), "thi");
    assert_eq!(match_key("ads"), "ads");
    let (_, n) = best_passage("The engine infers quota.", &terms(&["infer"]));
    assert_eq!(n, 1);
}

#[test]
fn sentences_split_at_stops_and_line_breaks() {
    let body = "First one. Second? Third! Fourth\nFifth.no split here";
    assert_eq!(
        sentences(body),
        vec![
            "First one.",
            "Second?",
            "Third!",
            "Fourth",
            "Fifth.no split here"
        ]
    );
}

#[test]
fn a_long_body_returns_the_run_that_matches_past_400_chars() {
    let filler = format!("{}. ", "Lorem ipsum dolor sit amet ".repeat(16).trim_end());
    let body = format!(
        "{filler}Standing rule: the engine never infers quota from behaviour. {}",
        "Other notes about nothing relevant here at all. ".repeat(6)
    );
    assert!(body.chars().count() > PASSAGE_CHARS);
    let question = terms(&["engine", "infer", "quota", "behaviour"]);
    let (extract, n) = best_passage(&body, &question);
    assert!(extract.contains("Standing rule: the engine never infers quota from behaviour"));
    assert!(extract.chars().count() <= PASSAGE_CHARS);
    assert_eq!(n, 4);
}

#[test]
fn a_tie_returns_the_earlier_run() {
    let body = format!(
        "Alpha quota note. {} Beta quota note.",
        "Filler words here. ".repeat(30)
    );
    let (extract, n) = best_passage(&body, &terms(&["quota"]));
    assert!(extract.starts_with("Alpha quota note."), "{extract}");
    assert_eq!(n, 1);
}

#[test]
fn an_over_long_sentence_is_cut_at_a_word_boundary() {
    let body = "word ".repeat(200);
    let (extract, _) = best_passage(&body, &terms(&["word"]));
    assert!(extract.chars().count() <= PASSAGE_CHARS);
    assert!(extract.ends_with("word"));
}

#[test]
fn a_body_of_600_chars_or_fewer_returns_whole() {
    let body = "quota ".repeat(100);
    let body = body.trim_end().to_string();
    assert_eq!(body.chars().count(), 599);
    let (extract, n) = best_passage(&body, &terms(&["quota"]));
    assert_eq!(extract, body);
    assert_eq!(n, 1);
}

#[test]
fn two_terms_need_two_matches_and_one_term_needs_one() {
    assert_eq!(min_matches(&terms(&["engine", "quota"])), 2);
    assert_eq!(min_matches(&terms(&["quota"])), 1);
    let (_, n) = best_passage("Only engine here.", &terms(&["engine", "quota"]));
    assert_eq!(n, 1);
}
