//! Everyday questions of the docs lane, answered without a model: each
//! question's top five passages must include the command or key that answers
//! it. Twelve English and twelve Spanish.
use super::*;
use crate::domain::help::docs_terms;

const QUESTIONS: &[(&str, &str)] = &[
    // English
    (
        "How do I invite a guest to one session of Canopy Remote?",
        "canopy remote invite",
    ),
    (
        "How do I revoke a guest's invite?",
        "canopy remote uninvite",
    ),
    ("How do I schedule a graph to run every day at 9?", "cron"),
    ("How do I pause a running graph?", "canopy graph pause"),
    ("How do I pair my phone with Canopy?", "canopy remote pair"),
    ("How do I open the hub with F1?", "F1"),
    ("How do I add a spec to a queue?", "--queue <queue-id>"),
    ("How do I create a crew?", "canopy crew create"),
    ("How do I install Canopy?", "curl -fsSL"),
    ("How do I update Canopy?", "canopy update"),
    ("How do I share a graph?", "canopy graph export"),
    ("How do I read the daemon logs?", "canopy daemon logs"),
    // Spanish
    (
        "¿Cómo invito a un invitado a una sesión de Canopy Remote?",
        "canopy remote invite",
    ),
    (
        "¿Cómo revoco el acceso de un invitado?",
        "canopy remote uninvite",
    ),
    (
        "¿Cómo programo un grafo para que corra todos los días a las 9?",
        "cron",
    ),
    ("¿Cómo pauso un grafo en ejecución?", "canopy graph pause"),
    (
        "¿Cómo vinculo mi teléfono con Canopy?",
        "canopy remote pair",
    ),
    ("¿Cómo abro el hub con F1?", "F1"),
    ("¿Cómo añado una spec a la cola?", "--queue <queue-id>"),
    ("¿Cómo creo una tripulación?", "canopy crew create"),
    ("¿Cómo instalo Canopy?", "curl -fsSL"),
    ("¿Cómo actualizo Canopy?", "canopy update"),
    ("¿Cómo comparto un grafo?", "canopy graph export"),
    (
        "¿Dónde leo los registros del demonio?",
        "canopy daemon logs",
    ),
];

#[test]
fn every_everyday_question_finds_its_answer_in_the_top_five_passages() {
    assert_eq!(QUESTIONS.len(), 24);
    let mut missed = Vec::new();
    for (question, key) in QUESTIONS {
        let picked = select_passages(&docs_terms(question, None));
        if !picked.iter().any(|e| e.text.contains(key)) {
            let sources: Vec<&str> = picked.iter().map(|e| e.source.as_str()).collect();
            missed.push(format!("{question} -> {key} not in {sources:?}"));
        }
    }
    assert!(missed.is_empty(), "{}", missed.join("\n"));
}

/// Everyday questions answered by a section of `docs/common-tasks.md`: each
/// with the heading of that section.
const COMMON_TASK_QUESTIONS: &[(&str, &str)] = &[
    (
        "How do I schedule a graph every day?",
        "Run a graph every day at a set time",
    ),
    (
        "¿Cómo programo un grafo para que corra todos los días?",
        "Run a graph every day at a set time",
    ),
    (
        "How do I share a session with a friend?",
        "Share a session with a friend or teammate",
    ),
    (
        "¿Cómo comparto una sesión con un amigo?",
        "Share a session with a friend or teammate",
    ),
    ("Why did my graph fail?", "See why a graph failed"),
    ("¿Por qué falló mi grafo?", "See why a graph failed"),
    (
        "How do I use Canopy from my phone?",
        "Open Canopy from your phone",
    ),
    (
        "¿Cómo uso Canopy desde el celular?",
        "Open Canopy from your phone",
    ),
];

#[test]
fn every_everyday_task_question_finds_its_section_of_common_tasks_in_the_top_two() {
    assert_eq!(COMMON_TASK_QUESTIONS.len(), 8);
    let mut missed = Vec::new();
    for (question, heading) in COMMON_TASK_QUESTIONS {
        let picked = select_passages(&docs_terms(question, None));
        let found = picked.iter().take(2).any(|e| {
            e.source.starts_with("docs/common-tasks.md")
                && e.text.contains(&format!("## {heading}"))
        });
        if !found {
            let sources: Vec<&str> = picked.iter().map(|e| e.source.as_str()).collect();
            missed.push(format!("{question} -> {heading} not in {sources:?}"));
        }
    }
    assert!(missed.is_empty(), "{}", missed.join("\n"));
}
