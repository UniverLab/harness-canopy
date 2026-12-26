//! Consejero A2A del lab: aconseja desde la experiencia registrada en
//! Intelligence, sin operar nada.
//!
//! Este módulo es lógica pura (sin E/S): el system prompt que guía al
//! consejero, la detección de intentos de operación, y la composición del
//! consejo con citas. La lectura de Intelligence y de las propuestas del
//! jardinero vive en `daemon::handler_advisor`, que solo llama a lecturas.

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
const ADVICE_MARKERS: &[&str] = &[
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
    let lowered = question.to_lowercase();
    if ADVICE_MARKERS.iter().any(|m| lowered.contains(m)) {
        return false;
    }
    let words = words_lowered(question);
    let has_verb = OP_VERBS.iter().any(|v| words.iter().any(|w| w == v));
    has_verb && OP_OBJECTS.iter().any(|o| lowered.contains(o))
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
