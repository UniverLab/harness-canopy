//! Contract for the built-in `handoff` quick prompt: every tool it names
//! must be one the MCP server exposes, so the prompt never sends the agent
//! to a tool that does not exist.
use super::*;
use crate::domain::quick_prompts::HANDOFF_BODY;

/// Argument names the prompt mentions in backticks or as plain words. They
/// contain underscores but are fields, not tools.
const HANDOFF_FIELD_NAMES: &[&str] = &[
    "handoff_save",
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
        visible.iter().any(|name| name == "session"),
        "session must be visible: {visible:?}"
    );
    // `handoff_save` and `list` are actions of `session`, not tools.
    assert!(
        HANDOFF_BODY.contains("`session` (action `handoff_save`")
            && HANDOFF_BODY.contains("`session` (action `list`)"),
        "prompt must name the session actions it relies on"
    );
    let tokens = backticked_identifiers(HANDOFF_BODY);
    assert!(
        tokens.contains(&"handoff_save"),
        "prompt must name the action it relies on: {tokens:?}"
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
