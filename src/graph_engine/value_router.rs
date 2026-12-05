use super::*;
use crate::domain::graphs::validate_value_router_config;

/// Read the text a `mode: "value"` router routes on. `spec_type`,
/// `spec_scope` and `spec_tier` read from the current spec (empty when the
/// spec has none); `previous_output` is the previous node's output as the
/// data a router reads: a check node's trimmed stdout, or — for any other
/// node — the same text a model router receives as its input. All values are
/// trimmed; an entry router (no previous output) reads the empty string.
///
/// The source set is [`crate::domain::graphs::router::VALUE_ROUTER_SOURCES`]; adding
/// one there without a read here is an error rather than a silent empty
/// value (which would route on `""` instead of the new source).
pub(crate) fn read_value_source(
    source: &str,
    spec: &GraphSpec,
    previous_output: Option<&Value>,
) -> Result<String> {
    match source {
        "spec_type" => Ok(spec
            .spec_type
            .map(|spec_type| spec_type.as_str().to_string())
            .unwrap_or_default()),
        "spec_scope" => Ok(spec.spec_scope.clone().unwrap_or_default()),
        "spec_tier" => Ok(spec
            .review_tier
            .map(|tier| tier.as_str().to_string())
            .unwrap_or_default()),
        "previous_output" => Ok(previous_output_text(previous_output)),
        other => bail!("value router source '{other}' has no reader in the engine"),
    }
}

/// The previous node's output reduced to the text a value router compares:
/// a check node contributes its `stdout`, every other node the pretty JSON a
/// model router would be handed as its input. `None` is the empty string, so
/// an entry router's no-match rule is the ordinary one.
pub(crate) fn previous_output_text(previous_output: Option<&Value>) -> String {
    let Some(output) = previous_output else {
        return String::new();
    };
    if output.get("kind").and_then(Value::as_str) == Some("check") {
        return output
            .get("stdout")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
    }
    serde_json::to_string_pretty(output)
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// Read a `deterministic + subset` router's source: `"previous_output"` or a
/// `"previous_output.<seg1>.<seg2>"` dot path traversing JSON objects. A
/// check node's `previous_output` reads trimmed `stdout` and tries JSON
/// parse first (structured check output routes as data); anything else
/// arrives as its own JSON value. A missing node, a missing segment, or a
/// traversal through a non-object yields `Null` (no candidates, never an
/// error — the no-match rule below decides).
pub(crate) fn read_subset_source(previous_output: Option<&Value>, source: &str) -> Value {
    let base = match previous_output {
        None => return Value::Null,
        Some(output) => {
            if output.get("kind").and_then(Value::as_str) == Some("check") {
                let stdout = output
                    .get("stdout")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if stdout.is_empty() {
                    return Value::Null;
                }
                match serde_json::from_str::<Value>(&stdout) {
                    Ok(parsed) => parsed,
                    Err(_) => Value::String(stdout),
                }
            } else {
                output.clone()
            }
        }
    };
    let mut segments = source.split('.');
    if segments.next() != Some("previous_output") {
        return Value::Null;
    }
    let mut current = base;
    for segment in segments {
        match current {
            Value::Object(map) => {
                current = map.get(segment).cloned().unwrap_or(Value::Null);
            }
            _ => return Value::Null,
        }
    }
    current
}

/// Whether a JSON value counts as truthy for subset extraction: `true`, a
/// non-zero number, or a non-empty string/array/object.
fn subset_value_truthy(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
        Value::Null => false,
    }
}

/// Extract candidate route labels from a subset source value: a JSON array
/// of strings, a JSON object (keys whose values are truthy), or a plain
/// string split on newlines/commas and trimmed. Anything else yields no
/// candidates.
pub(crate) fn extract_subset_candidates(value: &Value) -> Vec<String> {
    match value {
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
            .collect(),
        Value::Object(map) => map
            .iter()
            .filter(|(_, item)| subset_value_truthy(item))
            .map(|(key, _)| key.clone())
            .collect(),
        Value::String(text) => text
            .split([',', '\n'])
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

/// Keep the candidates that name declared routes, preserving declaration
/// order and removing duplicates. Declaration order (not candidate order)
/// decides, so the same selection always fans out the same way.
pub(crate) fn filter_declared_routes(candidates: &[String], routes: &[RouterRoute]) -> Vec<String> {
    let wanted: std::collections::HashSet<&str> = candidates.iter().map(String::as_str).collect();
    let mut seen = std::collections::HashSet::new();
    routes
        .iter()
        .map(|route| route.label.as_str())
        .filter(|label| wanted.contains(label) && seen.insert(*label))
        .map(str::to_string)
        .collect()
}

/// The declared `default_route`/`fallback` of a deterministic subset config
/// (validation allows at most one of them), when it names a declared route.
fn subset_fallback_route(node: &GraphNode, routes: &[RouterRoute]) -> Option<String> {
    let map = node.config.as_object()?;
    ["default_route", "fallback"]
        .iter()
        .filter_map(|field| map.get(*field).and_then(Value::as_str))
        .find(|name| routes.iter().any(|route| route.label == **name))
        .map(str::to_string)
}

/// Read a fan-out router's declared routes straight from its config.
fn fanout_router_routes(node: &GraphNode) -> Result<Vec<RouterRoute>> {
    let map = node
        .config
        .as_object()
        .ok_or_else(|| anyhow!("Router node '{}' has a non-object config.", node.name))?;
    map.get("routes")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            anyhow!(
                "Router node '{}' config is missing a 'routes' array.",
                node.name
            )
        })
        .map(|array| {
            array
                .iter()
                .map(|entry| RouterRoute {
                    label: entry
                        .get("label")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    description: entry
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                })
                .collect()
        })
}

/// The `deterministic + all` execution: broadcast every declared route.
fn deterministic_all_execution(node: &GraphNode, routes: &[RouterRoute]) -> NodeExecution {
    let selected = routes
        .iter()
        .map(|route| route.label.clone())
        .collect::<Vec<_>>();
    NodeExecution {
        status: GraphRunStatus::Pass,
        output: serde_json::json!({
            "kind": "router",
            "decider": "deterministic",
            "fanout": "all",
            "node_id": node.id,
            "routes": selected,
        }),
        summary: format!(
            "Router node '{}' broadcast to all {} route(s).",
            node.name,
            routes.len()
        ),
    }
}

/// Execute a deterministic fan-out router — `deterministic + all` or
/// `deterministic + subset`. Zero tokens, no process: `all` broadcasts
/// every declared route; `subset` reads its source and filters to declared
/// labels. Zero matches take the declared `default_route`/`fallback`, or
/// fail the node with an explicit no-match message when neither is declared.
pub(crate) fn execute_deterministic_fanout(
    node: &GraphNode,
    previous_output: Option<&Value>,
    fanout: crate::domain::graphs::RouterFanout,
) -> Result<NodeExecution> {
    use crate::domain::graphs::RouterFanout;
    let routes = fanout_router_routes(node)?;
    if fanout == RouterFanout::All {
        return Ok(deterministic_all_execution(node, &routes));
    }
    let source = node
        .config
        .as_object()
        .and_then(|map| map.get("source"))
        .and_then(Value::as_str)
        .unwrap_or("previous_output");
    let value = read_subset_source(previous_output, source);
    let candidates = extract_subset_candidates(&value);
    let selected = filter_declared_routes(&candidates, &routes);
    if !selected.is_empty() {
        return Ok(NodeExecution {
            status: GraphRunStatus::Pass,
            output: serde_json::json!({
                "kind": "router",
                "decider": "deterministic",
                "fanout": "subset",
                "node_id": node.id,
                "source": source,
                "routes": selected,
                "used_fallback": false,
            }),
            summary: format!(
                "Router node '{}' selected route(s) {} from '{source}'.",
                node.name,
                selected.join(", ")
            ),
        });
    }
    if let Some(fallback) = subset_fallback_route(node, &routes) {
        return Ok(NodeExecution {
            status: GraphRunStatus::Pass,
            output: serde_json::json!({
                "kind": "router",
                "decider": "deterministic",
                "fanout": "subset",
                "node_id": node.id,
                "source": source,
                "routes": [fallback],
                "used_fallback": true,
            }),
            summary: format!(
                "Router node '{}' matched no route from '{source}' (fallback '{fallback}').",
                node.name
            ),
        });
    }
    let wanted = routes
        .iter()
        .map(|route| route.label.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let message = format!(
        "router '{}': subset source '{source}' matched no declared route (routes: {wanted})",
        node.name
    );
    Ok(NodeExecution {
        status: GraphRunStatus::Fail,
        output: serde_json::json!({
            "kind": "router",
            "decider": "deterministic",
            "fanout": "subset",
            "node_id": node.id,
            "source": source,
            "error": message,
        }),
        summary: message,
    })
}

/// Execute a deterministic (`mode: "value"`) router: read the configured
/// source, match it case-sensitively against the route labels, and follow
/// that route's edge. No platform, model, crew or agent process is resolved
/// or spawned — this path works on a graph with no platform configured. A
/// value that matches no route takes the declared `default_route`, or fails
/// the node outright; it never takes a silent fallback.
pub(crate) fn execute_value_router_node(
    spec: &GraphSpec,
    node: &GraphNode,
    previous_output: Option<&Value>,
) -> Result<NodeExecution> {
    let routing = validate_value_router_config(&node.config)
        .map_err(|message| anyhow!("Router node '{}': {message}", node.name))?;
    let value = read_value_source(&routing.source, spec, previous_output)
        .map_err(|error| anyhow!("Router node '{}': {error}", node.name))?;

    let matched = routing
        .routes
        .iter()
        .find(|route| route.label == value)
        .map(|route| route.label.as_str());
    let (route, used_default) = match matched {
        Some(label) => (label.to_string(), false),
        None => match routing.default_route.clone() {
            Some(default) => (default, true),
            None => return Ok(no_match_execution(node, &routing, &value)),
        },
    };

    tracing::info!(
        node = %node.name,
        source = %routing.source,
        value = %value,
        route = %route,
        used_default,
        "value router node decided route"
    );

    Ok(NodeExecution {
        status: GraphRunStatus::Pass,
        output: serde_json::json!({
            "kind": "router",
            "mode": "value",
            "node_id": node.id,
            "source": &routing.source,
            "value": &value,
            "route": &route,
            "used_default": used_default,
        }),
        summary: format!(
            "Router node '{}' selected route '{}' (value '{}' from {}){}.",
            node.name,
            route,
            value,
            routing.source,
            if used_default { " (default)" } else { "" }
        ),
    })
}

/// The failure execution for a value that matched no route and had no
/// `default_route`: the spec's exact operator-facing message, recorded on
/// the run row so the choice is auditable.
fn no_match_execution(
    node: &GraphNode,
    routing: &crate::domain::graphs::ValueRouterConfig,
    value: &str,
) -> NodeExecution {
    let routes = routing
        .routes
        .iter()
        .map(|route| route.label.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let message = format!(
        "router '{}': value '{value}' from {} matches no route (routes: {routes})",
        node.name, routing.source
    );
    NodeExecution {
        status: GraphRunStatus::Fail,
        output: serde_json::json!({
            "kind": "router",
            "mode": "value",
            "node_id": node.id,
            "source": &routing.source,
            "value": value,
            "error": &message,
        }),
        summary: message,
    }
}
