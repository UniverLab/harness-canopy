//! The Remote MCP scope allowlist (phase 1: orchestration).
//!
//! A token carries `read`, `orchestrate`, or both. `orchestrate` implies
//! `read`. Every tool, and every `action` of a consolidated tool, that is not
//! listed here is denied, whatever scope the token has: an unlisted name is
//! never forwarded to the local MCP handler. The check runs on this host, so
//! a compromised relay cannot widen what a token may do.

/// Read-only calls.
pub const READ: &str = "read";
/// Mutating calls; implies [`READ`].
pub const ORCHESTRATE: &str = "orchestrate";
/// The `workspace` tool (`exec`, `read`, `edit`). Opt-in only; never implied
/// by any other scope and never implies one.
pub const WORKSPACE: &str = "workspace";

/// JSON-RPC methods a Remote MCP caller may send at all. Any other method is
/// refused before a scope is even looked up.
pub const ALLOWED_METHODS: &[&str] = &["initialize", "tools/list", "tools/call"];

/// The scope a call needs, or `None` when the tool/action is not on the
/// phase 1 allowlist. `action` is the `action` argument of a consolidated
/// tool; tools without actions pass `None`.
pub fn required_scope(tool: &str, action: Option<&str>) -> Option<&'static str> {
    let action = action.unwrap_or("");
    match tool {
        "initialize"
        | "tools/list"
        | "get_tools"
        | "help"
        | "intelligence_get_context"
        | "intelligence_search" => Some(READ),
        "project" => match action {
            "list" | "search" => Some(READ),
            "register" | "remap" | "update" | "unregister" => Some(ORCHESTRATE),
            _ => None,
        },
        "graph" => match action {
            "list" | "get" | "export" | "validate" | "audit" | "events" | "node_runs"
            | "node_run" | "metrics" | "ideas" => Some(READ),
            _ => None,
        },
        "spec" => match action {
            "list" | "get" | "section" | "notes" => Some(READ),
            _ => None,
        },
        "spec_edit" => Some(ORCHESTRATE),
        "queue" => match action {
            "list" => Some(READ),
            "create" | "add_spec" | "remove_spec" | "reorder" | "set_group" => Some(ORCHESTRATE),
            _ => None,
        },
        "session" => match action {
            "list" => Some(READ),
            _ => None,
        },
        "agent" => match action {
            "list" | "get" | "logs" | "status" => Some(READ),
            _ => None,
        },
        "graph_control" => match action {
            "run" | "pause" | "resume" | "approve" => Some(ORCHESTRATE),
            _ => None,
        },
        "intelligence_upsert" | "scheduled_prompts" => Some(ORCHESTRATE),
        "workspace" => Some(WORKSPACE),
        _ => None,
    }
}

/// Whether a granted scope list satisfies `required`, with `orchestrate`
/// implying `read`. `workspace` is an exact match only.
pub fn grants(granted: &[String], required: &str) -> bool {
    granted
        .iter()
        .any(|scope| scope == required || (required == READ && scope == ORCHESTRATE))
}

/// Check one call against the granted scopes. The error is the exact
/// message the caller receives inside a JSON-RPC `-32603` error.
pub fn check_scope(granted: &[String], tool: &str, action: Option<&str>) -> Result<(), String> {
    let Some(required) = required_scope(tool, action) else {
        return Err(format!(
            "scope_denied: tool '{tool}' is not available over Remote MCP"
        ));
    };
    if grants(granted, required) {
        Ok(())
    } else {
        Err(format!(
            "scope_denied: tool '{tool}' requires scope '{required}'"
        ))
    }
}

/// Split a stored comma-separated scope list (`read,orchestrate`).
pub fn parse_scopes(stored: &str) -> Vec<String> {
    stored
        .split(',')
        .map(str::trim)
        .filter(|scope| !scope.is_empty())
        .map(str::to_string)
        .collect()
}

/// Whether every scope named is one this phase knows. Used when creating a
/// token so a typo never mints a token that grants nothing.
pub fn known_scopes(scopes: &[String]) -> bool {
    !scopes.is_empty()
        && scopes
            .iter()
            .all(|scope| scope == READ || scope == ORCHESTRATE || scope == WORKSPACE)
}

/// The scopes `canopy remote mcp oauth` accepts. `workspace` is never an
/// OAuth scope: it stays opt-in for host-minted tokens only.
pub const OAUTH_SCOPES: &[&str] = &[READ, ORCHESTRATE];

/// The entries of a `remote.mcp_oauth` setting that are OAuth scopes. Any
/// other entry (`workspace`, an unknown name) is dropped, never an error.
pub fn valid_oauth_setting(raw: &[String]) -> Vec<String> {
    raw.iter()
        .filter(|scope| OAUTH_SCOPES.contains(&scope.as_str()))
        .cloned()
        .collect()
}

/// The scopes an OAuth grant may use on this host: the grant's own scopes
/// that are OAuth scopes and that the setting also lists. Empty when they
/// share none.
pub fn oauth_allowed(grant: &[String], setting: &[String]) -> Vec<String> {
    let allowed = valid_oauth_setting(setting);
    valid_oauth_setting(grant)
        .into_iter()
        .filter(|scope| allowed.contains(scope))
        .collect()
}
