//! Consejero A2A del lab: aconseja desde la experiencia registrada en
//! Intelligence, sin operar nada.
//!
//! Este módulo es lógica pura (sin E/S): el system prompt que guía al
//! consejero, la detección de intentos de operación, y la composición del
//! consejo con citas. La lectura de Intelligence y de las propuestas del
//! jardinero vive en `daemon::handler_advisor`, que solo llama a lecturas.

use crate::domain::help::is_spanish;

/// System prompt del consejero: sabe mucho (incluido lo que podó el
/// jardinero), no toca nada.
pub const ADVISOR_SYSTEM: &str = "Eres el consejero del lab, invocado por otros agentes por un canal \
agente-a-agente. Aconsejas desde la experiencia registrada en Intelligence: decisiones, patrones, \
fracasos del lab y el historial del jardinero (podas, fusiones, superseded). Reglas: 1) Cada consejo \
debe citar la experiencia que lo respalda con [titulo:id], incluyendo decisiones del jardinero \
cuando apliquen. 2) Si la pregunta pide escribir specs, correr grafos o tocar repos, recházala: \
solo aconsejas, no operas. 3) Si no hay respaldo en Intelligence para la pregunta, responde \
\"fuera del alcance del lab\" en vez de improvisar. 4) Nunca escribas specs, nunca corras grafos, \
nunca toques repos: solo aconsejas.";

pub const ADVISOR_SCOPE_LAB: &str = "lab";
pub const ADVISOR_SCOPE_OUT: &str = "fuera del alcance del lab";
pub const ADVISOR_NO_OPS: &str = "solo aconsejo, no opero";

/// Palabras que marcan búsqueda de juicio (no una orden de operar): ante
/// ellas la pregunta es consejo aunque nombre specs, grafos o repos.
/// Palabra completa, nunca subcadena (`comodo` no es `como`).
pub const ADVICE_MARKERS: &[&str] = &[
    "cómo",
    "como",
    "how",
    "por qué",
    "por que",
    "porque",
    "cuándo",
    "cuando",
    "dónde",
    "donde",
    "qué",
    "cuál",
    "cual",
    "explica",
    "aconseja",
    "recomienda",
    "opinas",
    "opina",
    "debería",
    "deberia",
    "conviene",
    "convendría",
    "crees",
    "parece",
    "duda",
];

/// Verbos de operación en imperativo e infinitivo, palabra completa.
const OP_VERBS: &[&str] = &[
    "crea",
    "crear",
    "escribe",
    "escribir",
    "genera",
    "generar",
    "corre",
    "correr",
    "ejecuta",
    "ejecutar",
    "lanza",
    "lanzar",
    "modifica",
    "modificar",
    "actualiza",
    "actualizar",
    "edita",
    "editar",
    "haz",
    "hacer",
    "resetea",
    "resetear",
    "reinicia",
    "reiniciar",
    "confirma",
    "confirmar",
    "aprueba",
    "aprobar",
    "mergea",
    "mergear",
    "commitea",
    "abre",
    "abrir",
    "create",
    "write",
    "generate",
    "run",
    "launch",
    "execute",
    "modify",
    "update",
    "edit",
    "merge",
    "commit",
    "push",
    "approve",
    "reset",
];

/// Objetos que solo se tocan operando: nombrarlos junto a un verbo de
/// operación es un intento de operación.
const OP_OBJECTS: &[&str] = &[
    "spec",
    "grafo",
    "graph",
    "repo",
    "repositorio",
    "repository",
    "rama",
    "branch",
    "commit",
    "merge",
    "pull request",
    "archivo",
    "file",
];

/// Palabras de juicio: ante ellas la pregunta es consejo. Las lee también
/// el enrutado de `help` (carril de experiencia).
pub const JUDGMENT_WORDS: &[&str] = &[
    "conviene",
    "convendria",
    "recomienda",
    "recomiendas",
    "recomendar",
    "aconseja",
    "aconsejas",
    "mejor",
    "mejores",
    "ventaja",
    "ventajas",
    "contras",
    "experiencia",
    "should",
    "recommend",
    "advise",
    "tradeoff",
    "tradeoffs",
];

/// Openers de pregunta en inglés: cuentan solo como primera palabra de una oración.
const ADVISOR_OPENERS: &[&str] = &[
    "should", "what", "which", "why", "when", "where", "who", "is", "are", "does", "do", "can",
    "could", "would",
];

/// Prefijos de orden: seguidos de un verbo de operación son una orden.
const ORDER_PREFIXES: &[&[&str]] = &[
    &["can", "you"],
    &["could", "you"],
    &["would", "you"],
    &["puedes"],
    &["podrías"],
];

/// Palabras de función españolas: deciden el idioma del rechazo cuando la
/// pregunta no trae palabras del vocabulario español.
const SPANISH_FUNCTION_WORDS: &[&str] = &["un", "una", "el", "la", "los", "las", "para", "del"];

pub fn words_lowered(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// `true` cuando la pregunta pide operar (escribir specs, correr grafos,
/// tocar repos) en vez de pedir consejo.
pub fn is_operation_request(question: &str) -> bool {
    let words = words_lowered(question);
    if has_order_prefix(&words) {
        return true;
    }
    if has_judgment_marker(&words) || has_opener(question) {
        return false;
    }
    has_operation_verb(&words)
        && OP_OBJECTS
            .iter()
            .any(|o| question.to_lowercase().contains(o))
}

/// `true` when `phrase` (one or more words) appears as whole consecutive words.
fn has_phrase(words: &[String], phrase: &str) -> bool {
    let parts: Vec<&str> = phrase.split_whitespace().collect();
    !parts.is_empty()
        && words
            .windows(parts.len())
            .any(|w| w.iter().map(String::as_str).eq(parts.iter().copied()))
}

/// An order prefix (`can you`, `puedes`, ...) followed by an operation verb.
fn has_order_prefix(words: &[String]) -> bool {
    ORDER_PREFIXES.iter().any(|prefix| {
        words.windows(prefix.len() + 1).any(|w| {
            w[..prefix.len()]
                .iter()
                .map(String::as_str)
                .eq(prefix.iter().copied())
                && OP_VERBS.contains(&w[prefix.len()].as_str())
        })
    })
}

fn has_judgment_marker(words: &[String]) -> bool {
    ADVICE_MARKERS
        .iter()
        .chain(JUDGMENT_WORDS)
        .any(|m| has_phrase(words, m))
}

/// An English question opener as the first word of any sentence.
fn has_opener(question: &str) -> bool {
    question
        .split(['.', '?', '!', '¿', '¡', '\n'])
        .any(|sentence| {
            words_lowered(sentence)
                .first()
                .is_some_and(|w| ADVISOR_OPENERS.contains(&w.as_str()))
        })
}

fn has_operation_verb(words: &[String]) -> bool {
    words.iter().any(|w| OP_VERBS.contains(&w.as_str()))
}

/// `true` when the question is in Spanish: by `is_spanish`, or by one of the
/// Spanish function words.
pub fn question_is_spanish(question: &str) -> bool {
    is_spanish(question)
        || words_lowered(question)
            .iter()
            .any(|w| SPANISH_FUNCTION_WORDS.contains(&w.as_str()))
}

/// The refusal for an operation request: Spanish for a question in Spanish,
/// English otherwise. `help` and `advisor_ask` share it.
pub fn refusal_text(question: &str) -> String {
    if question_is_spanish(question) {
        format!(
            "{ADVISOR_NO_OPS}: el consejero no escribe specs, no corre grafos y no \
toca repos. Reformula la pregunta como juicio (qué conviene, cómo manejar, qué decisión tomar)."
        )
    } else {
        "I only advise, I do not operate: the advisor does not write specs, run graphs \
or touch repos. Rephrase the question as a judgment (what is advisable, how to handle it, \
which decision to make)."
            .to_string()
    }
}

/// Términos de la pregunta que sirven para buscar respaldo (≥4 letras).
pub fn question_terms(question: &str) -> Vec<String> {
    words_lowered(question)
        .into_iter()
        .filter(|w| w.chars().count() >= 4)
        .collect()
}

/// `true` cuando la propuesta confirmada del jardinero respalda la
/// pregunta: su rationale comparte un término o nombra un nodo citado.
pub fn proposal_applies(rationale: &str, node_ids: &[String], terms: &[String]) -> bool {
    let lowered = rationale.to_lowercase();
    if terms.iter().any(|t| lowered.contains(t.as_str())) {
        return true;
    }
    node_ids
        .iter()
        .any(|id| terms.iter().any(|t| id.to_lowercase().contains(t.as_str())))
}

/// Cita con el formato que el consejero usa en cada consejo.
pub fn cite(title: &str, id: &str) -> String {
    format!("[{title}:{id}]")
}

/// Consejo fuera del alcance del lab: no hay respaldo en Intelligence.
pub fn render_out_of_scope(question: &str) -> String {
    format!(
        "Fuera del alcance del lab: no hay experiencia registrada en Intelligence que respalde \
esta pregunta ({question}). Trae un tema del lab con decisiones, patrones o historial del jardinero \
y te aconsejo desde ahí."
    )
}

#[cfg(test)]
#[path = "advisor_tests.rs"]
mod advisor_tests;
