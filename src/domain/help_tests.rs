//! Tests for `help` lane routing and docs search terms.
use super::*;

#[test]
fn forced_lane_wins_over_the_question() {
    assert_eq!(
        pick_lane("¿Cómo configuro X?", Some("experience")),
        Ok(Lane::Experience)
    );
    assert_eq!(
        pick_lane("¿Conviene usar un worktree?", Some("docs")),
        Ok(Lane::Docs)
    );
}

#[test]
fn blank_or_missing_force_routes_automatically() {
    assert_eq!(pick_lane("¿Cómo configuro X?", Some("  ")), Ok(Lane::Docs));
    assert_eq!(pick_lane("¿Cómo configuro X?", None), Ok(Lane::Docs));
}

#[test]
fn unknown_forced_lane_is_rejected_with_the_value_named() {
    let err = pick_lane("hola", Some("bogus")).unwrap_err();
    assert!(err.contains("bogus"), "{err}");
}

#[test]
fn how_it_works_questions_route_to_docs() {
    assert_eq!(
        pick_lane("¿Cómo configuro el modelo de ayuda?", None),
        Ok(Lane::Docs)
    );
    assert_eq!(pick_lane("How do I install Canopy?", None), Ok(Lane::Docs));
}

#[test]
fn judgment_questions_route_to_experience() {
    assert_eq!(
        pick_lane("¿Conviene usar un worktree?", None),
        Ok(Lane::Experience)
    );
    assert_eq!(
        pick_lane("Should I split this graph?", None),
        Ok(Lane::Experience)
    );
    assert_eq!(
        pick_lane("¿Cuáles son los contras de la cola?", None),
        Ok(Lane::Experience)
    );
}

#[test]
fn docs_terms_drop_stopwords_map_spanish_and_add_topic() {
    let terms = docs_terms("¿Cómo configuro el modelo de ayuda?", Some("graphs"));
    assert!(terms.contains(&"configuro".to_string()), "{terms:?}");
    assert!(terms.contains(&"model".to_string()), "{terms:?}");
    assert!(terms.contains(&"modelo".to_string()), "{terms:?}");
    assert!(terms.contains(&"graph".to_string()), "{terms:?}");
    assert!(!terms.contains(&"como".to_string()), "{terms:?}");
    assert!(!terms.contains(&"el".to_string()), "{terms:?}");
}

#[test]
fn spanish_vocabulary_adds_its_english_word_with_every_form() {
    let terms = docs_terms("¿Cómo programo un grafo para que corra a diario?", None);
    assert!(terms.contains(&fold("schedule")), "{terms:?}");
    assert!(terms.contains(&fold("run")), "{terms:?}");
    assert!(terms.contains(&fold("day")), "{terms:?}");
    assert!(terms.contains(&fold("graph")), "{terms:?}");
}

#[test]
fn spanish_is_recognised_by_marks_or_vocabulary() {
    assert!(is_spanish("¿Cómo funciona?"));
    assert!(is_spanish("como invito un invitado"));
    assert!(!is_spanish("How do I invite a guest?"));
}

#[test]
fn docs_terms_are_deduplicated() {
    let terms = docs_terms("modelo modelo", None);
    assert_eq!(
        terms.iter().filter(|t| *t == "model").count(),
        1,
        "{terms:?}"
    );
}
