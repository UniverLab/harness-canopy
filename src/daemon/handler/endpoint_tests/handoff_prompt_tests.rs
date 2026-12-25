//! Contract for the built-in `handoff` quick prompt: every tool it names
//! must be one the MCP server exposes, so the prompt never sends the agent
//! to a tool that does not exist.
use super::*;
use crate::domain::quick_prompts::HANDOFF_BODY;

/// Argument names the prompt mentions in backticks or as plain words. They
/// contain underscores but are fields, not tools.
const HANDOFF_FIELD_NAMES: &[&str] = &[
    "goal",
    "state",
    "running_work",
    "report_back",
    "rules",
    "steps",
    "in_seconds",
    "target_session_name",
];

/// The snake_case tokens the prompt puts in backticks.
fn backticked_identifiers(body: &str) -> Vec<&str> {
    body.split('`')
        .skip(1)
        .step_by(2)
        .filter(|token| {
            token.contains('_')
                && token
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        })
        .collect()
}

#[test]
fn handoff_prompt_names_only_exposed_tools() {
    let visible: Vec<String> = visible_tool_list()
        .iter()
        .map(|tool| tool.name.to_string())
        .collect();
    assert!(
        visible.iter().any(|name| name == "handoff_save"),
        "handoff_save must be visible: {visible:?}"
    );
    assert!(
        visible.iter().any(|name| name == "session_list"),
        "session_list must be visible: {visible:?}"
    );
    let tokens = backticked_identifiers(HANDOFF_BODY);
    assert!(
        tokens.contains(&"handoff_save") && tokens.contains(&"session_list"),
        "prompt must name the tools it relies on: {tokens:?}"
    );
    for token in tokens {
        if HANDOFF_FIELD_NAMES.contains(&token) {
            continue;
        }
        assert!(
            visible.iter().any(|name| name == token),
            "handoff prompt names `{token}`, which the MCP server does not expose"
        );
    }
}
