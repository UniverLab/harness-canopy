//! Optional synthesis for the docs lane: one short answer built only from the
//! excerpts, through the model configured for the `help` role. Every failure
//! (inactive role, missing harness, runner error, timeout, empty output)
//! resolves to `None`, so the caller falls back to the excerpts.

use std::time::Duration;

use crate::daemon::help_docs::Excerpt;
use crate::domain::canopy_config::{CanopyConfig, ROLE_HELP};
use crate::graph_engine::maintenance::MaintenanceRunner;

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

/// A short answer from the excerpts, or `None` when the model cannot give one.
pub(crate) async fn synthesize(
    cfg: &CanopyConfig,
    question: &str,
    excerpts: &[Excerpt],
    runner: &MaintenanceRunner,
) -> Option<String> {
    let resolved = cfg.resolve_internal_model(ROLE_HELP);
    if !resolved.active || resolved.harness.trim().is_empty() {
        return None;
    }
    let prompt = build_prompt(question, excerpts);
    let run = runner(resolved.harness, resolved.model, prompt);
    let output = tokio::time::timeout(Duration::from_secs(resolved.timeout), run)
        .await
        .ok()?
        .ok()?;
    let answer = output.trim();
    (!answer.is_empty()).then(|| answer.to_string())
}

#[cfg(test)]
#[path = "help_model_tests.rs"]
mod help_model_tests;
