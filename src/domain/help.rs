//! Routing for the `help` tool: pure logic, no I/O.
//!
//! The docs lane answers how Canopy works (tools, CLI, configuration,
//! concepts) from the embedded documentation. The experience lane answers
//! questions of judgment, trade-offs and lab experience through the advisor.

use crate::domain::advisor::{question_terms, words_lowered};
use crate::domain::help_index::{fold, tokenize};

/// Which lane answers a `help` question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    Docs,
    Experience,
}

impl Lane {
    pub fn as_str(self) -> &'static str {
        match self {
            Lane::Docs => "docs",
            Lane::Experience => "experience",
        }
    }
}

/// Words that mark a question of judgment rather than a how-it-works
/// question. Deliberately not the advisor's `ADVICE_MARKERS`: those include
/// `como`/`how`, which every docs question carries too.
const JUDGMENT_WORDS: &[&str] = &[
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

/// Spanish words of the documentation's vocabulary, each with the English
/// word the docs use. Keys are unaccented surface forms; a question word
/// matches when it folds to the same form. Every match adds its English word.
const ES_TO_EN: &[(&str, &str)] = &[
    ("modelo", "model"),
    ("modelos", "model"),
    ("agente", "agent"),
    ("agentes", "agent"),
    ("grafo", "graph"),
    ("grafos", "graph"),
    ("cola", "queue"),
    ("colas", "queue"),
    ("programar", "schedule"),
    ("programo", "schedule"),
    ("programa", "schedule"),
    ("programas", "schedule"),
    ("programado", "schedule"),
    ("agendar", "schedule"),
    ("agenda", "schedule"),
    ("dia", "day"),
    ("dias", "day"),
    ("diario", "day"),
    ("diaria", "day"),
    ("hora", "hour"),
    ("horas", "hour"),
    ("minuto", "minute"),
    ("minutos", "minute"),
    ("mes", "month"),
    ("meses", "month"),
    ("semana", "week"),
    ("semanas", "week"),
    ("programacion", "schedule"),
    ("correr", "run"),
    ("corre", "run"),
    ("corra", "run"),
    ("ejecutar", "run"),
    ("ejecuta", "run"),
    ("ejecute", "run"),
    ("iniciar", "start"),
    ("inicia", "start"),
    ("arrancar", "start"),
    ("empezar", "start"),
    ("detener", "stop"),
    ("detiene", "stop"),
    ("parar", "stop"),
    ("pausar", "pause"),
    ("pausa", "pause"),
    ("pauso", "pause"),
    ("reanudar", "resume"),
    ("reanuda", "resume"),
    ("continuar", "resume"),
    ("invitado", "guest"),
    ("invitada", "guest"),
    ("invitados", "guest"),
    ("invitadas", "guest"),
    ("huesped", "guest"),
    ("huespedes", "guest"),
    ("invitar", "invite"),
    ("invita", "invite"),
    ("invito", "invite"),
    ("invitacion", "invite"),
    ("acceso", "access"),
    ("accesos", "access"),
    ("acceder", "access"),
    ("permiso", "permission"),
    ("permisos", "permission"),
    ("permitir", "permission"),
    ("eliminar", "remove"),
    ("elimina", "remove"),
    ("quitar", "remove"),
    ("quita", "remove"),
    ("borrar", "remove"),
    ("revocar", "revoke"),
    ("revoca", "revoke"),
    ("revoco", "revoke"),
    ("telefono", "phone"),
    ("telefonos", "phone"),
    ("movil", "phone"),
    ("celular", "phone"),
    ("emparejar", "pair"),
    ("empareja", "pair"),
    ("emparejo", "pair"),
    ("vincular", "pair"),
    ("vinculo", "pair"),
    ("instalar", "install"),
    ("instala", "install"),
    ("instalo", "install"),
    ("instalacion", "install"),
    ("desinstalar", "uninstall"),
    ("desinstala", "uninstall"),
    ("desinstalo", "uninstall"),
    ("actualizar", "update"),
    ("actualiza", "update"),
    ("actualizo", "update"),
    ("actualizacion", "update"),
    ("configurar", "configure"),
    ("configura", "configure"),
    ("configuro", "configure"),
    ("configuracion", "configure"),
    ("clave", "key"),
    ("claves", "key"),
    ("llave", "key"),
    ("llaves", "key"),
    ("sesion", "session"),
    ("sesiones", "session"),
    ("archivo", "file"),
    ("archivos", "file"),
    ("fichero", "file"),
    ("compartir", "share"),
    ("comparte", "share"),
    ("comparto", "share"),
    ("compartido", "share"),
    ("descargar", "download"),
    ("descarga", "download"),
    ("descargo", "download"),
    ("notificacion", "notification"),
    ("notificaciones", "notification"),
    ("aviso", "notification"),
    ("avisos", "notification"),
    ("revisor", "reviewer"),
    ("revisores", "reviewer"),
    ("tripulacion", "crew"),
    ("tripulaciones", "crew"),
    ("crear", "create"),
    ("crea", "create"),
    ("creo", "create"),
    ("creas", "create"),
    ("especificacion", "spec"),
    ("especificaciones", "spec"),
    ("nodo", "node"),
    ("nodos", "node"),
    ("gancho", "hook"),
    ("ganchos", "hook"),
    ("proyecto", "project"),
    ("proyectos", "project"),
    ("memoria", "memory"),
    ("memorias", "memory"),
    ("buscar", "search"),
    ("busca", "search"),
    ("busco", "search"),
    ("busqueda", "search"),
    ("habilidad", "skill"),
    ("habilidades", "skill"),
    ("datos", "database"),
    ("copia", "backup"),
    ("copias", "backup"),
    ("error", "error"),
    ("errores", "error"),
    ("fallo", "error"),
    ("fallos", "error"),
    ("demonio", "daemon"),
    ("registro", "log"),
    ("registros", "log"),
];

/// `true` when the question is in Spanish: it has an inverted question or
/// exclamation mark, or a word of the Spanish vocabulary.
pub fn is_spanish(question: &str) -> bool {
    if question.contains(['¿', '¡']) {
        return true;
    }
    tokenize(question)
        .iter()
        .any(|token| ES_TO_EN.iter().any(|(es, _)| fold(es) == *token))
}

/// Question words too common to find a section by.
pub(crate) const STOPWORDS: &[&str] = &[
    "como", "cómo", "para", "pero", "este", "esta", "estos", "estas", "cual", "cuál", "cuales",
    "donde", "dónde", "cuando", "cuándo", "sobre", "entre", "tiene", "puedo", "puede", "hacer",
    "usar", "what", "how", "does", "with", "from", "that", "this", "which", "where", "when",
    "there", "into", "about", "your", "have", "will", "can",
];

/// Picks the lane. A forced lane wins; otherwise a judgment word sends the
/// question to the experience lane and anything else to the docs lane.
pub fn pick_lane(question: &str, forced: Option<&str>) -> Result<Lane, String> {
    match forced.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(auto_lane(question)),
        Some("docs") => Ok(Lane::Docs),
        Some("experience") => Ok(Lane::Experience),
        Some(other) => Err(format!(
            "lane '{other}' no existe: usa 'docs' o 'experience'"
        )),
    }
}

fn auto_lane(question: &str) -> Lane {
    let judgment = words_lowered(question)
        .iter()
        .any(|w| JUDGMENT_WORDS.contains(&w.as_str()));
    if judgment {
        Lane::Experience
    } else {
        Lane::Docs
    }
}

/// Search terms for the docs lane: the folded words of the question and of
/// the topic hint (stopwords dropped), plus the folded English word of every
/// Spanish word in the vocabulary. Deduplicated, order kept.
pub fn docs_terms(question: &str, topic: Option<&str>) -> Vec<String> {
    let mut raw = tokenize(question);
    if let Some(topic) = topic {
        raw.extend(tokenize(topic));
    }
    let mut terms: Vec<String> = Vec::new();
    for term in raw {
        for (_, en) in ES_TO_EN.iter().filter(|(es, _)| fold(es) == term) {
            push_unique(&mut terms, fold(en));
        }
        push_unique(&mut terms, term);
    }
    terms
}

/// Search terms for the experience lane: the question's words of four
/// letters or more, minus the same stopwords as the docs lane. Deduplicated,
/// order kept.
pub fn experience_terms(question: &str) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    for term in question_terms(question) {
        if !STOPWORDS.contains(&term.as_str()) {
            push_unique(&mut terms, term);
        }
    }
    terms
}

fn push_unique(terms: &mut Vec<String>, term: String) {
    if !terms.contains(&term) {
        terms.push(term);
    }
}

#[cfg(test)]
#[path = "help_tests.rs"]
mod help_tests;
