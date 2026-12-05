use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::GraphEdge;

/// Minimum/maximum number of routes a [`super::GraphNodeKind::Router`] node may
/// declare.
pub const ROUTER_MIN_ROUTES: usize = 2;
pub const ROUTER_MAX_ROUTES: usize = 8;

/// The values a router's optional `mode` config field may take. Absent means
/// `"model"` — the historical agent/decision router.
pub const ROUTER_MODES: &[&str] = &["model", "value"];

/// The values a router's optional `decider` config field may take. Absent
/// falls back to legacy `mode` (`"value"` => deterministic, `"model"` or
/// omitted => stochastic).
pub const ROUTER_DECIDERS: &[&str] = &["deterministic", "stochastic"];

/// The values a router's optional `fanout` config field may take. Absent
/// means `"one"` — the historical exclusive 1-of-N routing.
pub const ROUTER_FANOUTS: &[&str] = &["one", "subset", "all"];

/// Which half of the orthogonal router axes picks the branch(es): a
/// deterministic read of a value, or a stochastic model decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouterDecider {
    Deterministic,
    Stochastic,
}

/// How many branches a router fires: exactly one, a model/value-selected
/// subset, or an unconditional broadcast to every route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouterFanout {
    One,
    Subset,
    All,
}

impl RouterDecider {
    /// The config string for this decider.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Deterministic => "deterministic",
            Self::Stochastic => "stochastic",
        }
    }
}

impl RouterFanout {
    /// The config string for this fanout.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::One => "one",
            Self::Subset => "subset",
            Self::All => "all",
        }
    }
}

/// Every source a deterministic (`mode: "value"`) router can read. One list,
/// shared by config validation and by the engine's dispatch.
pub const VALUE_ROUTER_SOURCES: &[&str] =
    &["spec_type", "spec_scope", "spec_tier", "previous_output"];

/// Minimum number of routes a value router may declare. The model router's
/// two-route minimum does not apply: one known value can be enough.
pub const VALUE_ROUTER_MIN_ROUTES: usize = 1;

/// One route a router node can select: a short label plus a one-line
/// description of when to take it. Declared in the node's `config` (the
/// `routes` array) and referenced by an edge's [`super::GraphEdgeCondition::Route`]
/// label — never persisted separately.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouterRoute {
    pub label: String,
    pub description: String,
}

/// Validate a router node's declared routes + fallback shape: `2`-`8`
/// routes, unique non-empty labels each with a non-empty description, and a
/// `fallback` that names one of them. Pure config-shape check — it doesn't
/// need the graph's edges, so it applies equally at node add and update
/// time (see `daemon::handler::validate_node_config`'s `Router` arm).
pub fn validate_router_routes(routes: &[RouterRoute], fallback: &str) -> Result<(), String> {
    if routes.len() < ROUTER_MIN_ROUTES {
        return Err(format!(
            "A router must declare at least {ROUTER_MIN_ROUTES} routes, got {}.",
            routes.len()
        ));
    }
    if routes.len() > ROUTER_MAX_ROUTES {
        return Err(format!(
            "A router must declare at most {ROUTER_MAX_ROUTES} routes, got {}.",
            routes.len()
        ));
    }

    let mut seen_labels = std::collections::HashSet::new();
    for route in routes {
        if route.label.trim().is_empty() {
            return Err("Every router route must have a non-empty label.".to_string());
        }
        if route.description.trim().is_empty() {
            return Err(format!(
                "Router route '{}' must have a non-empty description.",
                route.label
            ));
        }
        if !seen_labels.insert(route.label.as_str()) {
            return Err(format!(
                "Router route label '{}' is declared more than once.",
                route.label
            ));
        }
    }

    if fallback.trim().is_empty() {
        return Err("A router must declare one route as fallback.".to_string());
    }
    if !routes.iter().any(|route| route.label == fallback) {
        return Err(format!(
            "Router fallback '{fallback}' does not name a declared route."
        ));
    }

    Ok(())
}

/// Validate that every `route`-conditioned edge out of `node_id` names a
/// route actually declared by `routes` — called whenever a router's routes
/// list or its edges change, so an edge can never be left pointing at a
/// route that no longer exists.
pub fn validate_router_edges_declared(
    routes: &[RouterRoute],
    node_id: &str,
    edges: &[GraphEdge],
) -> Result<(), String> {
    for edge in edges.iter().filter(|edge| edge.from_node == node_id) {
        if let Some(label) = edge.condition.route_label() {
            if !routes.iter().any(|route| route.label == label) {
                return Err(format!(
                    "Edge '{}' names undeclared route '{label}'.",
                    edge.id
                ));
            }
        }
    }
    Ok(())
}

/// Validate that every declared route already has at least one outgoing
/// `route` edge from `node_id` — but only once the router has begun being
/// wired (at least one `route` edge already exists from it). A brand new
/// router with no edges at all is a valid, not-yet-wired state; once wiring
/// starts, every declared route must be covered.
pub fn validate_router_route_coverage(
    routes: &[RouterRoute],
    node_id: &str,
    edges: &[GraphEdge],
) -> Result<(), String> {
    let route_edges: Vec<&GraphEdge> = edges
        .iter()
        .filter(|edge| edge.from_node == node_id && edge.condition.route_label().is_some())
        .collect();
    if route_edges.is_empty() {
        return Ok(());
    }
    for route in routes {
        let served = route_edges
            .iter()
            .any(|edge| edge.condition.route_label() == Some(route.label.as_str()));
        if !served {
            return Err(format!(
                "Router route '{}' has no outgoing edge.",
                route.label
            ));
        }
    }
    Ok(())
}

/// A parsed `mode: "value"` router config: the source it reads, the routes a
/// value can select, and the optional default route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueRouterConfig {
    pub source: String,
    pub routes: Vec<RouterRoute>,
    pub default_route: Option<String>,
}

/// The mode a router config selects. Absent means `"model"`; anything but the
/// two declared modes is refused with the valid values in the message.
pub fn router_mode(config: &Value) -> Result<&'static str, String> {
    match config.get("mode") {
        None => Ok("model"),
        Some(Value::String(mode)) if mode == "model" => Ok("model"),
        Some(Value::String(mode)) if mode == "value" => Ok("value"),
        Some(Value::String(mode)) => Err(format!(
            "Router config field 'mode' has unknown value '{mode}'. Valid values: {}.",
            ROUTER_MODES.join(", ")
        )),
        Some(_) => Err(format!(
            "Router config field 'mode' must be a string. Valid values: {}.",
            ROUTER_MODES.join(", ")
        )),
    }
}

/// Parse and validate a `mode: "value"` router's config. The model router
/// fields are refused rather than ignored: `default_route` is a value
/// router's only default, so a `fallback` (which a model router would take
/// silently) must never reach the engine on this config.
pub fn validate_value_router_config(config: &Value) -> Result<ValueRouterConfig, String> {
    let map = config.as_object().ok_or_else(|| {
        "Graph node config must be a JSON object. Pass an object rather than a JSON-encoded string."
            .to_string()
    })?;
    for key in ["fallback", "decision", "min_confidence"] {
        if map.contains_key(key) {
            return Err(format!(
                "Router config field '{key}' applies to model routers only; remove it from a 'value' router."
            ));
        }
    }

    let source = map
        .get("source")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            "Graph node config for kind 'router' with mode 'value' must include a non-empty 'source' field."
                .to_string()
        })?
        .to_string();
    if !VALUE_ROUTER_SOURCES.contains(&source.as_str()) {
        return Err(format!(
            "Router source '{source}' is not recognized. Valid sources: {}.",
            VALUE_ROUTER_SOURCES.join(", ")
        ));
    }

    let routes = parse_router_routes_array(map)?;
    let default_route = match map.get("default_route") {
        None => None,
        Some(raw) => Some(
            raw.as_str()
                .ok_or_else(|| {
                    "Graph node config field 'default_route' must be a string naming a declared route."
                        .to_string()
                })?
                .to_string(),
        ),
    };
    validate_value_router_routes(&routes, default_route.as_deref())?;
    Ok(ValueRouterConfig {
        source,
        routes,
        default_route,
    })
}

/// Parse a router's `routes` array from its config object. Shared by the
/// value-router shape check; a route's `description` is optional here
/// because a value router never shows routes to a model.
fn parse_router_routes_array(
    map: &serde_json::Map<String, Value>,
) -> Result<Vec<RouterRoute>, String> {
    let routes_value = map.get("routes").ok_or_else(|| {
        "Graph node config for kind 'router' must include a 'routes' array.".to_string()
    })?;
    let routes_array = routes_value
        .as_array()
        .ok_or_else(|| "Graph node config field 'routes' must be an array.".to_string())?;
    routes_array
        .iter()
        .map(|entry| {
            let obj = entry.as_object().ok_or_else(|| {
                "Each router route must be an object with a 'label' field.".to_string()
            })?;
            Ok(RouterRoute {
                label: obj
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                description: obj
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            })
        })
        .collect()
}

/// Validate a value router's routes and optional default: `1`-`8` unique
/// non-empty labels (descriptions are optional), and a `default_route` that
/// names one of them. Pure config-shape check — no edges needed.
pub fn validate_value_router_routes(
    routes: &[RouterRoute],
    default_route: Option<&str>,
) -> Result<(), String> {
    if routes.len() < VALUE_ROUTER_MIN_ROUTES {
        return Err(format!(
            "A value router must declare at least {VALUE_ROUTER_MIN_ROUTES} route, got {}.",
            routes.len()
        ));
    }
    if routes.len() > ROUTER_MAX_ROUTES {
        return Err(format!(
            "A router must declare at most {ROUTER_MAX_ROUTES} routes, got {}.",
            routes.len()
        ));
    }

    let mut seen_labels = std::collections::HashSet::new();
    for route in routes {
        if route.label.trim().is_empty() {
            return Err("Every router route must have a non-empty label.".to_string());
        }
        if !seen_labels.insert(route.label.as_str()) {
            return Err(format!(
                "Router route label '{}' is declared more than once.",
                route.label
            ));
        }
    }

    if let Some(default) = default_route {
        if !routes.iter().any(|route| route.label == default) {
            return Err(format!(
                "Router default_route '{default}' does not name a declared route."
            ));
        }
    }

    Ok(())
}

/// Parse a router's optional `decider` axis: an explicit `decider` wins, an
/// absent one falls back to legacy `mode` (`"value"` => deterministic,
/// `"model"` or omitted => stochastic). An explicit `decider` that conflicts
/// with an explicit `mode` names both fields. Unknown strings are refused
/// with the valid values in the message.
pub fn router_decider(config: &Value) -> Result<RouterDecider, String> {
    let map = config.as_object().ok_or_else(|| {
        "Graph node config must be a JSON object. Pass an object rather than a JSON-encoded string."
            .to_string()
    })?;
    let explicit = match map.get("decider") {
        None => None,
        Some(Value::String(value)) if value == "deterministic" => {
            Some(RouterDecider::Deterministic)
        }
        Some(Value::String(value)) if value == "stochastic" => Some(RouterDecider::Stochastic),
        Some(Value::String(value)) => {
            return Err(format!(
                "Router config field 'decider' has unknown value '{value}'. Valid values: {}.",
                super::ROUTER_DECIDERS.join(", ")
            ));
        }
        Some(_) => {
            return Err(format!(
                "Router config field 'decider' must be a string. Valid values: {}.",
                super::ROUTER_DECIDERS.join(", ")
            ));
        }
    };
    let mode = router_mode(config)?;
    let from_mode = if mode == "value" {
        RouterDecider::Deterministic
    } else {
        RouterDecider::Stochastic
    };
    if let Some(decider) = explicit {
        let mode_present = map.contains_key("mode");
        if mode_present && decider != from_mode {
            return Err(format!(
                "Router config fields 'decider' ('{}') and 'mode' ('{mode}') conflict; pass one or make them agree.",
                decider.as_str()
            ));
        }
        return Ok(decider);
    }
    Ok(from_mode)
}

/// Parse a router's optional `fanout` axis: absent means `"one"`. Unknown
/// strings are refused with the valid values in the message.
pub fn router_fanout(config: &Value) -> Result<RouterFanout, String> {
    let map = config.as_object().ok_or_else(|| {
        "Graph node config must be a JSON object. Pass an object rather than a JSON-encoded string."
            .to_string()
    })?;
    match map.get("fanout") {
        None => Ok(RouterFanout::One),
        Some(Value::String(value)) if value == "one" => Ok(RouterFanout::One),
        Some(Value::String(value)) if value == "subset" => Ok(RouterFanout::Subset),
        Some(Value::String(value)) if value == "all" => Ok(RouterFanout::All),
        Some(Value::String(value)) => Err(format!(
            "Router config field 'fanout' has unknown value '{value}'. Valid values: {}.",
            super::ROUTER_FANOUTS.join(", ")
        )),
        Some(_) => Err(format!(
            "Router config field 'fanout' must be a string. Valid values: {}.",
            super::ROUTER_FANOUTS.join(", ")
        )),
    }
}

/// Resolve both orthogonal axes at once — the single entry point for
/// axis-aware validation.
pub fn resolve_router_axes(config: &Value) -> Result<(RouterDecider, RouterFanout), String> {
    // Resolved through the `graphs` re-export so every axis name has one
    // canonical import surface.
    Ok((
        super::router_decider(config)?,
        super::router_fanout(config)?,
    ))
}

/// Validate the full `decider × fanout` combination: resolves the axes,
/// refuses `stochastic + all`, and runs the per-combination shape check.
/// Returns the resolved axes so callers can branch coverage on them.
pub fn validate_router_axes_config(
    config: &Value,
) -> Result<(RouterDecider, RouterFanout), String> {
    let (decider, fanout) = resolve_router_axes(config)?;
    let map = config.as_object().ok_or_else(|| {
        "Graph node config must be a JSON object. Pass an object rather than a JSON-encoded string."
            .to_string()
    })?;
    if decider == RouterDecider::Stochastic && fanout == RouterFanout::All {
        return Err(
            "Router cannot combine decider 'stochastic' with fanout 'all'; use decider 'deterministic' for unconditional broadcast."
                .to_string(),
        );
    }
    match (decider, fanout) {
        (RouterDecider::Deterministic, RouterFanout::One) => {
            validate_value_router_config(config)?;
        }
        (RouterDecider::Stochastic, RouterFanout::One) => {
            validate_stochastic_one_config(map)?;
        }
        (RouterDecider::Deterministic, RouterFanout::Subset) => {
            validate_deterministic_subset_config(map)?;
        }
        (RouterDecider::Stochastic, RouterFanout::Subset) => {
            validate_stochastic_subset_config(map)?;
        }
        (RouterDecider::Deterministic, RouterFanout::All) => {
            validate_deterministic_all_config(map)?;
        }
        (RouterDecider::Stochastic, RouterFanout::All) => {}
    }
    Ok((decider, fanout))
}

/// Refuse every key in `refused` that `map` carries, naming the combination
/// they do not apply to.
fn refuse_router_keys(
    map: &serde_json::Map<String, Value>,
    refused: &[&str],
    combo: &str,
) -> Result<(), String> {
    for key in refused {
        if map.contains_key(*key) {
            return Err(format!(
                "Router config field '{key}' does not apply to a {combo} router; remove it."
            ));
        }
    }
    Ok(())
}

/// Parse the routes array with per-entry labels required and descriptions
/// optional — the deterministic shape, where routes are never shown to a
/// model. `min_routes` is 1 for exclusive value routing, 2 for fan-out.
fn parse_deterministic_routes(
    map: &serde_json::Map<String, Value>,
    min_routes: usize,
) -> Result<Vec<RouterRoute>, String> {
    let routes = parse_router_routes_array(map)?;
    if routes.len() < min_routes {
        return Err(format!(
            "A router must declare at least {min_routes} routes, got {}.",
            routes.len()
        ));
    }
    if routes.len() > ROUTER_MAX_ROUTES {
        return Err(format!(
            "A router must declare at most {ROUTER_MAX_ROUTES} routes, got {}.",
            routes.len()
        ));
    }
    let mut seen = std::collections::HashSet::new();
    for route in &routes {
        if route.label.trim().is_empty() {
            return Err("Every router route must have a non-empty label.".to_string());
        }
        if !seen.insert(route.label.as_str()) {
            return Err(format!(
                "Router route label '{}' is declared more than once.",
                route.label
            ));
        }
    }
    Ok(routes)
}

/// Parse an optional route-name default (`default_route` or `fallback`)
/// that must name a declared route when present.
fn parse_optional_route_default(
    map: &serde_json::Map<String, Value>,
    field: &str,
    routes: &[RouterRoute],
) -> Result<Option<String>, String> {
    match map.get(field) {
        None => Ok(None),
        Some(raw) => {
            let name = raw.as_str().ok_or_else(|| {
                format!(
                    "Graph node config field '{field}' must be a string naming a declared route."
                )
            })?;
            if !routes.iter().any(|route| route.label == name) {
                return Err(format!(
                    "Router {field} '{name}' does not name a declared route."
                ));
            }
            Ok(Some(name.to_string()))
        }
    }
}

/// The stochastic exclusive shape: the historical model-router checks —
/// 2–8 routes each with a non-empty description, and a fallback naming one.
fn validate_stochastic_one_config(map: &serde_json::Map<String, Value>) -> Result<(), String> {
    let routes_value = map.get("routes").ok_or_else(|| {
        "Graph node config for kind 'router' must include a 'routes' array.".to_string()
    })?;
    let routes_array = routes_value
        .as_array()
        .ok_or_else(|| "Graph node config field 'routes' must be an array.".to_string())?;
    let routes = routes_array
        .iter()
        .map(|entry| {
            let obj = entry.as_object().ok_or_else(|| {
                "Each router route must be an object with 'label' and 'description' fields."
                    .to_string()
            })?;
            Ok(RouterRoute {
                label: obj
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                description: obj
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let fallback = map
        .get("fallback")
        .and_then(Value::as_str)
        .unwrap_or_default();
    validate_router_routes(&routes, fallback)?;
    Ok(())
}

/// A `deterministic + subset` source: `"previous_output"` or
/// `"previous_output.<dot.path>"` with non-empty dot-separated segments.
pub fn validate_subset_source(source: &str) -> Result<(), String> {
    let mut segments = source.split('.');
    if segments.next() != Some("previous_output") {
        return Err(format!(
            "Router source '{source}' is not valid for fanout 'subset': use 'previous_output' or 'previous_output.<field.path>'."
        ));
    }
    for segment in segments {
        if segment.trim().is_empty() {
            return Err(format!(
                "Router source '{source}' is not valid for fanout 'subset': every dot-separated field segment must be non-empty."
            ));
        }
    }
    Ok(())
}

/// `Deterministic + Subset`: a previous-output source, 2–8 labelled routes,
/// and an optional `default_route` xor `fallback` naming a declared route.
fn validate_deterministic_subset_config(
    map: &serde_json::Map<String, Value>,
) -> Result<(), String> {
    refuse_router_keys(
        map,
        &["decision", "min_confidence", "platform", "cli"],
        "deterministic 'subset'",
    )?;
    let source = map
        .get("source")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            "Graph node config for kind 'router' with fanout 'subset' must include a non-empty 'source' field."
                .to_string()
        })?;
    super::validate_subset_source(source)?;
    let routes = parse_deterministic_routes(map, 2)?;
    let default_route = parse_optional_route_default(map, "default_route", &routes)?;
    let fallback = parse_optional_route_default(map, "fallback", &routes)?;
    if default_route.is_some() && fallback.is_some() {
        return Err(
            "Router config passes both 'default_route' and 'fallback'; pass one or neither."
                .to_string(),
        );
    }
    Ok(())
}

/// `Stochastic + Subset`: 2–8 described routes, a required fallback, and a
/// harness — single-token decision logits cannot select a multi-label
/// subset, and an undescribed route gives the model nothing to choose.
fn validate_stochastic_subset_config(map: &serde_json::Map<String, Value>) -> Result<(), String> {
    if map.get("decision").and_then(Value::as_bool) == Some(true) {
        return Err(
            "Router config field 'decision' does not apply to a stochastic 'subset' router; single-token decision logits cannot select a multi-label subset."
                .to_string(),
        );
    }
    let has_harness = map
        .get("platform")
        .and_then(Value::as_str)
        .or_else(|| map.get("cli").and_then(Value::as_str))
        .is_some_and(|value| !value.trim().is_empty());
    if !has_harness {
        return Err(
            "Graph node config for kind 'router' with fanout 'subset' must include a non-empty 'platform' (or 'cli') field."
                .to_string(),
        );
    }
    let routes_value = map.get("routes").ok_or_else(|| {
        "Graph node config for kind 'router' must include a 'routes' array.".to_string()
    })?;
    let routes_array = routes_value
        .as_array()
        .ok_or_else(|| "Graph node config field 'routes' must be an array.".to_string())?;
    if routes_array.len() < ROUTER_MIN_ROUTES || routes_array.len() > ROUTER_MAX_ROUTES {
        return Err(format!(
            "A router must declare at least {ROUTER_MIN_ROUTES} routes and at most {ROUTER_MAX_ROUTES}, got {}.",
            routes_array.len()
        ));
    }
    let mut seen = std::collections::HashSet::new();
    for entry in routes_array {
        let obj = entry.as_object().ok_or_else(|| {
            "Each router route must be an object with 'label' and 'description' fields.".to_string()
        })?;
        let label = obj.get("label").and_then(Value::as_str).unwrap_or_default();
        if label.trim().is_empty() {
            return Err("Every router route must have a non-empty label.".to_string());
        }
        if !seen.insert(label) {
            return Err(format!(
                "Router route label '{label}' is declared more than once."
            ));
        }
        let description = obj
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if description.trim().is_empty() {
            return Err(format!(
                "Router route '{label}' must have a non-empty description."
            ));
        }
    }
    let fallback = map
        .get("fallback")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            "Graph node config for kind 'router' with fanout 'subset' must include a 'fallback' naming a declared route."
                .to_string()
        })?;
    if !routes_array.iter().any(|entry| {
        entry
            .as_object()
            .and_then(|obj| obj.get("label"))
            .and_then(Value::as_str)
            == Some(fallback)
    }) {
        return Err(format!(
            "Router fallback '{fallback}' does not name a declared route."
        ));
    }
    Ok(())
}

/// `Deterministic + All`: 2–8 labelled routes and nothing else — an
/// unconditional broadcast reads no source and takes no default.
fn validate_deterministic_all_config(map: &serde_json::Map<String, Value>) -> Result<(), String> {
    refuse_router_keys(
        map,
        &[
            "source",
            "platform",
            "cli",
            "decision",
            "min_confidence",
            "fallback",
            "default_route",
        ],
        "deterministic 'all'",
    )?;
    parse_deterministic_routes(map, 2)?;
    Ok(())
}

/// Validate that every declared value-router route has exactly one outgoing
/// `route` edge from `from_node` — never zero (the run would dead-end) and
/// never two (the choice would be ambiguous). Callers pass each edge as
/// `(from_node, route_label)`, so the same rule serves the DB's
/// [`GraphEdge`]s and a shared document's name-referenced edges.
pub fn validate_value_router_route_coverage<'a>(
    routes: &[RouterRoute],
    from_node: &str,
    edges: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
) -> Result<(), String> {
    let labels: Vec<&str> = edges
        .into_iter()
        .filter(|(edge_from, _)| *edge_from == from_node)
        .filter_map(|(_, label)| label)
        .collect();
    for route in routes {
        let count = labels
            .iter()
            .filter(|label| **label == route.label.as_str())
            .count();
        if count != 1 {
            return Err(format!(
                "Router route '{}' must have exactly one outgoing edge, got {count}.",
                route.label
            ));
        }
    }
    Ok(())
}
