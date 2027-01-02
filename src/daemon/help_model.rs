//! Optional synthesis for the docs lane: one short answer built only from the
//! excerpts, through the model configured for the `help` role. Every failure
//! (inactive role, missing harness, runner error, timeout, empty output)
//! resolves to `None`, so the caller falls back to the excerpts.

use crate::daemon::help_docs::Excerpt;
use crate::db::Database;
use crate::domain::canopy_config::{CanopyConfig, CAP_HELP};
use crate::domain::help::is_spanish;
use crate::domain::help_index::tokenize;
use crate::graph_engine::internal_target::run_internal;
use crate::graph_engine::maintenance::MaintenanceRunner;

/// Most English search words kept from the translation.
const TRANSLATION_WORDS: usize = 12;

/// Builds the synthesis prompt: the asker's language, the excerpts only, and
/// tool and CLI names left untranslated.
pub(crate) fn build_prompt(question: &str, excerpts: &[Excerpt]) -> String {
    let mut prompt = String::from(
        "Responde la pregunta sobre Canopy usando SOLO los extractos de documentación \
de abajo. Responde en el mismo idioma en que está escrita la pregunta. No traduzcas \
nombres de herramientas, comandos de CLI, parámetros ni rutas. Si los extractos no \
bastan para responder, dilo en vez de inventar. Sé breve.\n\n",
    );
    prompt.push_str(&format!("Pregunta: {question}\n\nExtractos:\n"));
    for excerpt in excerpts {
        prompt.push_str(&format!("[{}]\n{}\n\n", excerpt.source, excerpt.text));
    }
    prompt
}

/// Builds the translation prompt: English search words only, for the docs.
pub(crate) fn build_translation_prompt(question: &str) -> String {
    format!(
        "Traduce esta pregunta sobre Canopy a palabras clave en inglés para buscar \
en su documentación. Responde solo con las palabras, separadas por espacios, sin \
comentarios.\n\nPregunta: {question}\n"
    )
}

/// English search words for a Spanish question, from one call to the `help`
/// model. Empty when the question is not Spanish, the role is inactive, or
/// the call fails or times out: the answer then runs on the Spanish words.
pub(crate) async fn english_terms(
    db: &Database,
    cfg: &CanopyConfig,
    question: &str,
    runner: &MaintenanceRunner,
) -> Vec<String> {
    if !is_spanish(question) || !cfg.resolve_internal_model(CAP_HELP).active {
        return Vec::new();
    }
    let prompt = build_translation_prompt(question);
    let text = run_internal(db, cfg, CAP_HELP, prompt, runner)
        .await
        .ok()
        .and_then(|output| output.into_text().ok());
    match text {
        Some(text) => tokenize(&text)
            .into_iter()
            .take(TRANSLATION_WORDS)
            .collect(),
        None => Vec::new(),
    }
}

/// A short answer from the excerpts, or `None` when the model cannot give one.
pub(crate) async fn synthesize(
    db: &Database,
    cfg: &CanopyConfig,
    question: &str,
    excerpts: &[Excerpt],
    runner: &MaintenanceRunner,
) -> Option<String> {
    let resolved = cfg.resolve_internal_model(CAP_HELP);
    if !resolved.active {
        return None;
    }
    let prompt = build_prompt(question, excerpts);
    let output = run_internal(db, cfg, CAP_HELP, prompt, runner)
        .await
        .ok()?
        .into_text()
        .ok()?;
    let answer = output.trim();
    (!answer.is_empty()).then(|| answer.to_string())
}

#[cfg(test)]
#[path = "help_model_tests.rs"]
mod help_model_tests;
