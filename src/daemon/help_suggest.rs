//! One Remote or dictation tip for a `help` answer, chosen from local state
//! and fixed text only. No model call, no network.

use crate::domain::advisor::words_lowered;
use crate::domain::canopy_config::CanopyConfig;

/// Tip for an owner who has not set the Remote up.
const TIP_PAIR: &str = "Tip: work away from this PC (review sessions and graphs, approve, get notifications) with the Remote. First step: run `canopy remote login`, then `canopy remote on` and `canopy remote pair`.";

/// Tip for an owner whose Remote is in use but has no transcriber.
const TIP_DICTATE: &str = "Tip: dictate to your sessions from the phone. Set `transcribe_command` under `[remote]` in config.toml, or in the Settings tab; docs/network-and-privacy.md, section \"Dictation transcription\", has a working example for Linux, macOS and Windows.";

const REMOTE_TOKENS: &[&str] = &[
    "remote",
    "phone",
    "mobile",
    "iphone",
    "android",
    "remoto",
    "móvil",
    "movil",
    "celular",
    "teléfono",
    "telefono",
];
const REMOTE_PHRASES: &[&str] = &[
    "away from my pc",
    "away from the pc",
    "lejos del pc",
    "lejos de mi pc",
];
const DICTATION_TOKENS: &[&str] = &[
    "dictate",
    "dictation",
    "dictado",
    "dictacion",
    "dictación",
    "dictar",
    "microphone",
    "micrófono",
    "microfono",
];
const DICTATION_PHRASES: &[&str] = &["voice note", "voice notes", "nota de voz", "notas de voz"];
const GENERAL_QUESTIONS: &[&str] = &[
    "what can i do",
    "what can canopy do",
    "qué puedo hacer",
    "que puedo hacer",
    "qué puede hacer canopy",
    "que puede hacer canopy",
];

/// The tip for `question`, or `None` when the question is not about the
/// Remote or dictation, or when the advice is already in effect.
/// `device_count` is the number of paired devices.
pub(crate) fn remote_suggestion(
    question: &str,
    cfg: &CanopyConfig,
    device_count: usize,
) -> Option<&'static str> {
    let tokens = words_lowered(question);
    let in_use = cfg.remote.enabled && device_count >= 1;
    if !(dictation_related(&tokens) || general(&tokens)) {
        return None;
    }
    if !in_use {
        Some(TIP_PAIR)
    } else if transcriber_empty(cfg) {
        Some(TIP_DICTATE)
    } else {
        None
    }
}

/// The device count from a device-list result; an error counts as zero.
pub(crate) fn device_count_or_zero<T>(listed: anyhow::Result<Vec<T>>) -> usize {
    listed.map(|devices| devices.len()).unwrap_or(0)
}

fn transcriber_empty(cfg: &CanopyConfig) -> bool {
    cfg.remote
        .transcribe_command
        .iter()
        .all(|part| part.trim().is_empty())
}

fn remote_related(tokens: &[String]) -> bool {
    has_token(tokens, REMOTE_TOKENS) || has_phrase(tokens, REMOTE_PHRASES)
}

fn dictation_related(tokens: &[String]) -> bool {
    remote_related(tokens)
        || has_token(tokens, DICTATION_TOKENS)
        || has_phrase(tokens, DICTATION_PHRASES)
}

fn general(tokens: &[String]) -> bool {
    let joined = tokens.join(" ");
    GENERAL_QUESTIONS.contains(&joined.as_str())
}

fn has_token(tokens: &[String], words: &[&str]) -> bool {
    tokens.iter().any(|token| words.contains(&token.as_str()))
}

fn has_phrase(tokens: &[String], phrases: &[&str]) -> bool {
    let haystack = format!(" {} ", tokens.join(" "));
    phrases
        .iter()
        .any(|phrase| haystack.contains(&format!(" {phrase} ")))
}

#[cfg(test)]
#[path = "help_suggest_tests.rs"]
mod help_suggest_tests;
