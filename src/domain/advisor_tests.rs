//! Tests de la detección de operaciones y del texto de rechazo del consejero.
use super::*;

#[test]
fn orders_are_refused_in_english_and_spanish() {
    for question in [
        "run the graph X",
        "create a spec for Y",
        "corre el grafo X",
        "escribe un spec para Y",
        "please merge the branch",
    ] {
        assert!(
            is_operation_request(question),
            "debe rechazarse: {question}"
        );
    }
}

#[test]
fn polite_orders_are_refused() {
    for question in [
        "Can you run the graph X?",
        "could you create a spec?",
        "¿puedes correr el grafo X?",
        "Corre el grafo comodo",
    ] {
        assert!(
            is_operation_request(question),
            "debe rechazarse: {question}"
        );
    }
}

#[test]
fn judgment_questions_are_not_refused() {
    for question in [
        "Should a graph's reviewer run on the same model as the implementer?",
        "What does a graph run?",
        "Which graph should I run first?",
        "¿conviene correr el grafo de noche?",
        "cómo corro el grafo",
    ] {
        assert!(!is_operation_request(question), "es juicio: {question}");
    }
}

#[test]
fn a_judgment_word_counts_only_as_a_whole_word() {
    // `comodo` contains `como`, but a marker matches whole words only.
    assert!(is_operation_request("corre el grafo comodo"));
    assert!(!is_operation_request("explica el grafo"));
}

#[test]
fn an_opener_counts_only_as_the_first_word_of_a_sentence() {
    // `what` opens the sentence: a question, not an order.
    assert!(!is_operation_request(
        "What is in the graph? merge the branch"
    ));
    // `is` is mid-sentence: no opener, so the merge order is refused.
    assert!(is_operation_request("please merge the branch and is it ok"));
}

#[test]
fn refusal_text_is_spanish_for_a_spanish_question() {
    let text = refusal_text("corre el grafo X");
    assert!(text.contains("solo aconsejo, no opero"), "{text}");
    let text = refusal_text("escribe un spec para Y");
    assert!(text.contains("solo aconsejo, no opero"), "{text}");
}

#[test]
fn refusal_text_is_english_for_an_english_question() {
    let text = refusal_text("Can you run the graph X?");
    assert!(text.starts_with("I only advise"), "{text}");
}
