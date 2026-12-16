//! Shared action dispatch for Canopy's resource tools (FR1).
//!
//! The MCP surface is moving from one tool per operation to a handful of
//! resource tools, each dispatching on an `action` parameter. This module
//! holds the value-based contract every such tool validates against before
//! its handler touches any logic: a [`ToolSpec`] declares its actions, each
//! with required and optional JSON parameter names. [`ToolSpec::validate`]
//! turns a bad call — unknown action, missing required parameter, or a
//! parameter not declared for that action — into ONE error that lists every
//! action of the tool with its required and optional parameters, so an
//! agent can correct the call from the refusal alone.
//!
//! The parameter *shapes* stay in the existing per-operation params structs
//! (FR: keep param names identical); the tables here only name the JSON
//! keys, split by required (non-`Option`, no serde default) vs optional.
//!
//! Each resource tool also publishes a *typed* input schema, generated with
//! schemars from the same per-operation params structs: the
//! [`resource_action_object!`] macro declares one newtype per tool whose
//! `JsonSchema` merges every action's struct properties into one map
//! (`action` is a string enum of the tool's actions; `required` is
//! `["action"]` only, because which parameters an action requires is
//! action-dependent and cannot be expressed at the root — the tool
//! description carries the per-action required/optional table). A
//! parameter shared by several actions with different shapes is declared
//! once as the `anyOf` union of its shapes.
//!
//! Tolerance for clients that stringify: some MCP clients send every
//! argument as a JSON string. Dispatch sites therefore run the newtype's
//! `coerce` right before [`ToolSpec::validate`] — when a parameter declared
//! object, array, integer, number or boolean arrives as a JSON string that
//! parses to that same type, the parsed value is substituted; anything else
//! (unparseable strings, kind mismatches, undeclared or string-typed
//! parameters) is left untouched so the existing validation and
//! deserialization errors still apply.

use rmcp::ErrorData as McpError;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{Map, Value};

/// Free-form object parameter carrier for resource tools. The MCP spec
/// requires a root `type: object` input schema, which a bare
/// `serde_json::Value` does not provide; the real accepted shape is
/// validated against the tool's own action table by [`ToolSpec::validate`]
/// before anything else runs.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct ActionObject(pub(crate) Map<String, Value>);

impl rmcp::schemars::JsonSchema for ActionObject {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "ActionObject".into()
    }

    fn json_schema(_generator: &mut rmcp::schemars::SchemaGenerator) -> rmcp::schemars::Schema {
        serde_json::from_value(serde_json::json!({
            "type": "object",
            "properties": { "action": { "type": "string" } }
        }))
        .expect("static object schema")
    }
}

impl ActionObject {
    /// The raw JSON object the dispatch validates.
    pub(crate) fn into_value(self) -> Value {
        Value::Object(self.0)
    }
}

/// One action of a resource tool: its name plus the JSON parameter names it
/// accepts, split into required and optional.
pub(crate) struct ActionSpec {
    /// The action's dispatch value (the `action` parameter).
    pub(crate) name: &'static str,
    /// JSON parameter names the action requires (must be present, non-null).
    pub(crate) required: &'static [&'static str],
    /// JSON parameter names the action accepts besides `action` and the
    /// required ones. Anything else is refused.
    pub(crate) optional: &'static [&'static str],
}

/// One resource tool: its MCP name plus every action it dispatches.
pub(crate) struct ToolSpec {
    /// The tool's MCP name.
    pub(crate) name: &'static str,
    /// Every action the tool accepts, in listing order.
    pub(crate) actions: &'static [ActionSpec],
}

impl ToolSpec {
    /// The declared action with this name, if any.
    pub(crate) fn action(&self, name: &str) -> Option<&'static ActionSpec> {
        self.actions.iter().find(|action| action.name == name)
    }

    /// Validate one call against this tool's action table. Returns the
    /// validated action's name (borrowed from `params`) on success; on any
    /// refusal — `action` missing or not a string, unknown action, a
    /// required parameter missing or null, or a parameter not declared for
    /// the action — returns ONE error whose message lists every action with
    /// its required and optional parameters.
    pub(crate) fn validate<'v>(&self, params: &'v Value) -> Result<&'v str, McpError> {
        let Some(object) = params.as_object() else {
            return Err(self.refusal(&format!(
                "Parameters must be a JSON object with an `action` field; received {}.",
                json_kind(params)
            )));
        };
        let Some(action) = object.get("action").and_then(Value::as_str) else {
            return Err(self.refusal("Missing `action` (a string naming which action to run)."));
        };
        let Some(spec) = self.action(action) else {
            return Err(self.refusal(&format!("Unknown action '{action}'.")));
        };

        let missing: Vec<&str> = spec
            .required
            .iter()
            .copied()
            .filter(|name| !is_present(object.get(*name)))
            .collect();
        if !missing.is_empty() {
            return Err(self.refusal(&format!(
                "Action '{action}' is missing required parameter(s): {}.",
                missing.join(", ")
            )));
        }

        let undeclared: Vec<&str> = object
            .keys()
            .map(String::as_str)
            .filter(|key| *key != "action")
            .filter(|key| !spec.required.contains(key) && !spec.optional.contains(key))
            .filter(|key| !object.get(*key).is_some_and(is_tolerated_undeclared))
            .collect();
        if !undeclared.is_empty() {
            return Err(self.refusal(&format!(
                "Action '{action}' does not declare parameter(s): {}.",
                undeclared.join(", ")
            )));
        }

        Ok(action)
    }

    /// The single refusal shape: the specific problem, then every action of
    /// the tool with its required and optional parameters.
    fn refusal(&self, problem: &str) -> McpError {
        let mut table = format!("{problem} Tool `{}` accepts:", self.name);
        for action in self.actions {
            table.push_str(&format!(
                "\n- `{}` — required: {}; optional: {}.",
                action.name,
                if action.required.is_empty() {
                    "(none)".to_string()
                } else {
                    action.required.join(", ")
                },
                if action.optional.is_empty() {
                    "(none)".to_string()
                } else {
                    action.optional.join(", ")
                },
            ));
        }
        McpError::invalid_params(table, None)
    }
}

/// Deserialize a validated call's parameters into the action's typed params
/// struct: `action` is the dispatch key and is removed before deserialization
/// (a struct field named `action` would otherwise always receive the
/// dispatch value — the reason `GraphContinueParams` renamed its own to
/// `mode`). Undeclared empty keys are stripped first (see
/// [`strip_undeclared_empties`]), so the typed struct never sees the unused
/// placeholders some models send on every call. Shapes and enrichment (field path,
/// received value, minimal example) come from the same
/// `deserialize_params` every typed tool uses.
pub(crate) fn action_params<T: DeserializeOwned + rmcp::schemars::JsonSchema>(
    params: &Value,
    action: &ActionSpec,
) -> Result<T, McpError> {
    let mut stripped = strip_undeclared_empties(params, action);
    if let Value::Object(map) = &mut stripped {
        map.remove("action");
    }
    crate::daemon::params_extract::deserialize_params(&stripped)
}

/// Drop every tolerated-empty key the validated action does not declare, so
/// a per-action typed struct never sees the unused placeholders some models
/// send on every call. Declared parameters are untouched: a declared
/// optional empty keeps its current meaning, and a required empty is still
/// reported missing by [`ToolSpec::validate`].
pub(crate) fn strip_undeclared_empties(params: &Value, action: &ActionSpec) -> Value {
    let mut map = match params {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    map.retain(|key, value| {
        key == "action" || is_declared(action, key) || !is_tolerated_undeclared(value)
    });
    Value::Object(map)
}

/// An undeclared parameter is tolerated when its value is an empty
/// placeholder — `null`, `""`, `[]` or `{}` — which strict clients send for
/// every property of the flat schema; any non-empty undeclared value is
/// still refused.
fn is_tolerated_undeclared(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(map) => map.is_empty(),
        _ => false,
    }
}

/// A parameter name the action declares as required or optional.
fn is_declared(action: &ActionSpec, key: &str) -> bool {
    action.required.contains(&key) || action.optional.contains(&key)
}

// ── Typed per-tool input schemas (FR1) ───────────────────────────────

/// The non-string JSON types a stringified parameter may be parsed back
/// into (FR3). `string` and `null` are deliberately absent: a string is
/// already legal JSON on the wire, so there is nothing to coerce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CoercibleKind {
    Object,
    Array,
    Integer,
    Number,
    Boolean,
}

/// Merges one params struct's `properties` into the tool's per-name shape
/// list: identical shapes dedupe to one entry, different shapes for the
/// same name are kept side by side (published as an `anyOf` union).
pub(crate) fn merge_params_schema<T: rmcp::schemars::JsonSchema>(
    generator: &mut rmcp::schemars::SchemaGenerator,
    properties: &mut std::collections::BTreeMap<String, Vec<Value>>,
) {
    let schema = generator.root_schema_for::<T>().to_value();
    let Some(incoming) = schema.get("properties").and_then(Value::as_object) else {
        return;
    };
    for (name, shape) in incoming {
        let shapes = properties.entry(name.clone()).or_default();
        if !shapes.contains(shape) {
            shapes.push(shape.clone());
        }
    }
}

/// The published schema of one merged parameter: a single shape stays
/// as-is; several shapes become their deduped `anyOf` union.
pub(crate) fn union_shape(shapes: &[Value]) -> Value {
    if let [only] = shapes {
        only.clone()
    } else {
        serde_json::json!({ "anyOf": shapes })
    }
}

/// Whether every action of the tool declares `name` (required or
/// optional). A parameter only some actions declare is action-specific:
/// strict clients that fill every schema property send `null` for it on
/// the actions that do not, so its published shape must accept `null`.
pub(crate) fn declared_by_every_action(actions: &[ActionSpec], name: &str) -> bool {
    actions.iter().all(|action| {
        action
            .required
            .iter()
            .chain(action.optional.iter())
            .any(|param| *param == name)
    })
}

/// Widen one merged parameter shape to also accept `null`: a `"type"`
/// string or list gains `"null"`, an `anyOf`/`oneOf` union gains a
/// `{"type": "null"}` variant, and any other shape is wrapped in an `anyOf`
/// whose first variant is the shape itself (annotation keys stay at the
/// top level so field docs survive).
pub(crate) fn nullable_shape(shape: Value) -> Value {
    let mut shape = shape;
    match shape.get("type") {
        Some(Value::String(single)) => {
            let single = single.clone();
            if single == "null" {
                return shape;
            }
            shape["type"] = serde_json::json!([single, "null"]);
        }
        Some(Value::Array(types)) => {
            let mut types = types.clone();
            if !types.iter().any(|ty| ty.as_str() == Some("null")) {
                types.push(serde_json::json!("null"));
            }
            shape["type"] = Value::Array(types);
        }
        _ => {
            for combinator in ["anyOf", "oneOf"] {
                if let Some(variants) = shape.get_mut(combinator).and_then(Value::as_array_mut) {
                    if !variants
                        .iter()
                        .any(|variant| variant.get("type").and_then(Value::as_str) == Some("null"))
                    {
                        variants.push(serde_json::json!({ "type": "null" }));
                    }
                    return shape;
                }
            }
            let mut outer = Map::new();
            outer.insert(
                "anyOf".to_string(),
                serde_json::json!([shape.clone(), { "type": "null" }]),
            );
            for key in [
                "title",
                "description",
                "default",
                "examples",
                "deprecated",
                "readOnly",
                "writeOnly",
            ] {
                if let Some(value) = shape.get(key) {
                    outer.insert(key.to_string(), value.clone());
                }
            }
            return Value::Object(outer);
        }
    }
    shape
}

/// Coerce stringified non-string parameters (FR3, module doc): a string
/// value for a parameter whose declared schema is object, array, integer,
/// number or boolean is parsed back into that type when the parsed JSON
/// matches the declared kind; every other value — including strings that
/// do not parse or parse to another kind — is left untouched so the
/// existing validation and deserialization errors still apply.
pub(crate) fn coerce_stringified_params(
    params: &mut Value,
    shapes: &std::collections::BTreeMap<String, Vec<Value>>,
) {
    let Some(object) = params.as_object_mut() else {
        return;
    };
    for (name, value) in object.iter_mut() {
        if name == "action" || !value.is_string() {
            continue;
        }
        let Some(kind) = shapes.get(name).and_then(coercible_kind) else {
            continue;
        };
        let Some(text) = value.as_str() else {
            continue;
        };
        let Ok(parsed) = serde_json::from_str::<Value>(text) else {
            continue;
        };
        if kind_matches(kind, &parsed) {
            *value = parsed;
        }
    }
}

/// The one coercible kind every shape of a parameter agrees on, if any: a
/// union of different kinds means the plain string may be the intended
/// value, so such a parameter is never coerced.
fn coercible_kind<'a>(shapes: impl IntoIterator<Item = &'a Value>) -> Option<CoercibleKind> {
    let mut kinds = shapes.into_iter().map(shape_kind);
    let first = kinds.next()?;
    first.filter(|kind| kinds.all(|other| other == Some(*kind)))
}

/// The coercible kind one schema declares, if any. Handles a direct
/// `"type"`, a nullable `["integer", "null"]` type list, structural
/// (`properties`/`items`) object/array schemas, and `anyOf`/`oneOf`
/// unions whose non-null variants all agree on one kind.
fn shape_kind(shape: &Value) -> Option<CoercibleKind> {
    match shape.get("type") {
        Some(Value::String(single)) => kind_from_name(single),
        Some(Value::Array(candidates)) => {
            let mut found: Option<CoercibleKind> = None;
            for candidate in candidates.iter().filter_map(Value::as_str) {
                if candidate == "null" {
                    continue;
                }
                let kind = kind_from_name(candidate)?;
                if found.is_some_and(|previous| previous != kind) {
                    return None;
                }
                found = Some(kind);
            }
            found
        }
        Some(_) => None,
        None => {
            if shape.get("properties").is_some() {
                return Some(CoercibleKind::Object);
            }
            if shape.get("items").is_some() {
                return Some(CoercibleKind::Array);
            }
            for combinator in ["anyOf", "oneOf"] {
                if let Some(variants) = shape.get(combinator).and_then(Value::as_array) {
                    return coercible_kind(variants.iter().filter(|variant| {
                        variant.get("type").and_then(Value::as_str) != Some("null")
                    }));
                }
            }
            None
        }
    }
}

fn kind_from_name(name: &str) -> Option<CoercibleKind> {
    match name {
        "object" => Some(CoercibleKind::Object),
        "array" => Some(CoercibleKind::Array),
        "integer" => Some(CoercibleKind::Integer),
        "number" => Some(CoercibleKind::Number),
        "boolean" => Some(CoercibleKind::Boolean),
        _ => None,
    }
}

fn kind_matches(kind: CoercibleKind, value: &Value) -> bool {
    match kind {
        CoercibleKind::Object => value.is_object(),
        CoercibleKind::Array => value.is_array(),
        CoercibleKind::Integer => value.as_i64().is_some() || value.as_u64().is_some(),
        CoercibleKind::Number => value.is_number(),
        CoercibleKind::Boolean => value.is_boolean(),
    }
}

/// Declares the typed input-parameter newtype of one resource tool.
///
/// Invocation: `resource_action_object!(SpecObject, SPEC, [("list",
/// SpecListParams), …])` — one pair per action arm that calls
/// [`action_params`], naming that arm's params struct (armless actions,
/// e.g. `harness refresh_registry`, add nothing). `JsonSchema` is
/// per-type while [`ActionObject`] is shared, hence one newtype per tool.
/// The newtype wraps [`ActionObject`] (deserialization is unchanged) and
/// adds the merged typed schema plus [`Self::coerce`] — the
/// stringified-client tolerance run right before [`ToolSpec::validate`]
/// (module doc). The merged shapes are built once (one schemars
/// generator, draft 2020-12 with `inline_subschemas` so nested `$ref`s
/// vanish and properties merge directly) and cached for both consumers.
macro_rules! resource_action_object {
    ($newtype:ident, $tool:ident, [$(($action:literal, $params:ty)),+ $(,)?]) => {
        /// Typed input parameters for a resource tool: [`ActionObject`]
        /// plus the tool's merged, per-action typed JSON schema.
        #[derive(Debug, Clone, serde::Deserialize)]
        pub(crate) struct $newtype(pub(crate) crate::daemon::actions::ActionObject);

        impl $newtype {
            /// Every action params struct's `properties` merged per name
            /// (identical shapes deduped; disagreements kept as a list,
            /// published as `anyOf`), generated once per tool.
            fn parameter_shapes() -> &'static std::collections::BTreeMap<
                String,
                Vec<serde_json::Value>,
            > {
                static SHAPES: std::sync::OnceLock<
                    std::collections::BTreeMap<String, Vec<serde_json::Value>>,
                > = std::sync::OnceLock::new();
                SHAPES.get_or_init(|| {
                    let mut generator = rmcp::schemars::generate::SchemaSettings::draft2020_12()
                        .with(|settings| settings.inline_subschemas = true)
                        .into_generator();
                    let mut properties = std::collections::BTreeMap::new();
                    $(
                        crate::daemon::actions::merge_params_schema::<$params>(
                            &mut generator,
                            &mut properties,
                        );
                    )+
                    properties
                })
            }

            /// The stringified-client tolerance (module doc): rewrite in
            /// place any string value that parses to the JSON kind its
            /// merged schema declares; leave everything else untouched.
            pub(crate) fn coerce(params: &mut serde_json::Value) {
                crate::daemon::actions::coerce_stringified_params(params, Self::parameter_shapes());
            }

            /// The raw JSON object the dispatch validates.
            pub(crate) fn into_value(self) -> serde_json::Value {
                self.0.into_value()
            }
        }

        impl rmcp::schemars::JsonSchema for $newtype {
            fn schema_name() -> std::borrow::Cow<'static, str> {
                std::borrow::Cow::Borrowed(stringify!($newtype))
            }

            fn json_schema(
                _generator: &mut rmcp::schemars::SchemaGenerator,
            ) -> rmcp::schemars::Schema {
                let mut properties = serde_json::Map::new();
                properties.insert(
                    "action".to_string(),
                    serde_json::json!({
                        "type": "string",
                        "enum": $tool.actions.iter().map(|action| action.name).collect::<Vec<_>>(),
                    }),
                );
                for (name, shapes) in Self::parameter_shapes() {
                    let union = crate::daemon::actions::union_shape(shapes);
                    // A parameter only some actions declare accepts `null`:
                    // strict clients send every schema property on every
                    // call and null out the ones the action does not use.
                    let shape = if crate::daemon::actions::declared_by_every_action(
                        $tool.actions,
                        name,
                    ) {
                        union
                    } else {
                        crate::daemon::actions::nullable_shape(union)
                    };
                    properties.insert(name.clone(), shape);
                }
                serde_json::from_value(serde_json::json!({
                    "type": "object",
                    "properties": properties,
                    "required": ["action"],
                }))
                .expect("static resource tool schema")
            }
        }
    };
}
pub(crate) use resource_action_object;

/// A short JSON type name for the refusal message.
fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

/// A required parameter counts as present when its key exists and is not
/// `null` or an empty string — an empty string is a placeholder, not a
/// value, and reads as missing.
fn is_present(value: Option<&Value>) -> bool {
    value.is_some_and(|value| !value.is_null() && value.as_str() != Some(""))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::model::ErrorCode;
    use serde::Deserialize;
    use serde_json::json;

    const TOOL: ToolSpec = ToolSpec {
        name: "demo_tool",
        actions: &[
            ActionSpec {
                name: "list",
                required: &[],
                optional: &["workdir", "limit"],
            },
            ActionSpec {
                name: "get",
                required: &["id"],
                optional: &["compact"],
            },
            ActionSpec {
                name: "rename",
                required: &["id", "name"],
                optional: &[],
            },
        ],
    };

    fn refusal_message(params: &Value) -> String {
        match TOOL.validate(params) {
            Ok(action) => panic!("expected a refusal, got Ok({action})"),
            Err(err) => {
                assert_eq!(err.code, ErrorCode::INVALID_PARAMS, "wrong error code");
                err.message.to_string()
            }
        }
    }

    fn assert_lists_full_table(message: &str) {
        for action in TOOL.actions {
            assert!(
                message.contains(&format!("`{}`", action.name)),
                "refusal must list action `{}`: {message}",
                action.name
            );
            assert!(
                message.contains(action.required.join(", ").as_str()) || action.required.is_empty(),
                "refusal must list required params of `{}`: {message}",
                action.name
            );
            assert!(
                message.contains(action.optional.join(", ").as_str()) || action.optional.is_empty(),
                "refusal must list optional params of `{}`: {message}",
                action.name
            );
        }
    }

    #[test]
    fn unknown_action_refusal_lists_every_action_with_its_params() {
        let message = refusal_message(&json!({ "action": "frobnicate", "id": "x" }));
        assert!(message.contains("Unknown action 'frobnicate'"), "{message}");
        assert_lists_full_table(&message);
    }

    #[test]
    fn missing_required_param_refusal_lists_every_action_with_its_params() {
        // `rename` requires `id` and `name`; only `id` is given.
        let message = refusal_message(&json!({ "action": "rename", "id": "x" }));
        assert!(
            message.contains("missing required parameter(s): name"),
            "{message}"
        );
        assert_lists_full_table(&message);
    }

    #[test]
    fn undeclared_param_refusal_lists_every_action_with_its_params() {
        // `get` declares `id` and `compact`, not `frobnicate`.
        let message = refusal_message(&json!({ "action": "get", "id": "x", "frobnicate": 1 }));
        assert!(
            message.contains("does not declare parameter(s): frobnicate"),
            "{message}"
        );
        assert_lists_full_table(&message);
    }

    #[test]
    fn missing_action_key_is_also_a_table_refusal() {
        let message = refusal_message(&json!({ "id": "x" }));
        assert!(message.contains("Missing `action`"), "{message}");
        assert_lists_full_table(&message);
    }

    #[test]
    fn non_object_parameters_are_refused_with_the_table() {
        let message = refusal_message(&json!("list"));
        assert!(
            message.contains("Parameters must be a JSON object"),
            "{message}"
        );
        assert_lists_full_table(&message);
    }

    #[test]
    fn explicit_null_required_param_counts_as_missing() {
        let message = refusal_message(&json!({ "action": "get", "id": null }));
        assert!(
            message.contains("missing required parameter(s): id"),
            "{message}"
        );
    }

    #[test]
    fn valid_calls_validate_and_return_the_action() {
        assert_eq!(
            TOOL.validate(&json!({ "action": "list" }))
                .expect("list is valid"),
            "list"
        );
        assert_eq!(
            TOOL.validate(&json!({ "action": "get", "id": "x", "compact": true }))
                .expect("get is valid"),
            "get"
        );
    }

    #[test]
    fn action_params_strips_the_dispatch_key_before_deserializing() {
        #[derive(Debug, Deserialize, rmcp::schemars::JsonSchema)]
        struct Demo {
            id: String,
        }
        let params = json!({ "action": "get", "id": "x" });
        let get = TOOL.action("get").expect("get declared");
        let parsed: Demo = action_params(&params, get).expect("deserializes");
        assert_eq!(parsed.id, "x");
    }

    // ── stringified-client coercion (FR3) ─────────────────────────

    fn demo_shapes() -> std::collections::BTreeMap<String, Vec<Value>> {
        [
            (
                "limit".to_string(),
                vec![json!({"type": ["integer", "null"]})],
            ),
            (
                "config".to_string(),
                vec![json!({"type": ["object", "null"]})],
            ),
            (
                "members".to_string(),
                vec![json!({"type": ["array", "null"], "items": {"type": "string"}})],
            ),
            (
                "enabled".to_string(),
                vec![json!({"type": ["boolean", "null"]})],
            ),
            (
                "workdir".to_string(),
                vec![json!({"type": ["string", "null"]})],
            ),
            (
                "mixed".to_string(),
                vec![
                    json!({"anyOf": [{"type": "integer"}, {"type": "string"}]}),
                    json!({"type": "integer"}),
                ],
            ),
        ]
        .into_iter()
        .collect()
    }

    fn coerced(params: &Value) -> Value {
        let mut params = params.clone();
        coerce_stringified_params(&mut params, &demo_shapes());
        params
    }

    #[test]
    fn coerce_parses_stringified_integer() {
        let out = coerced(&json!({ "action": "list", "limit": "5" }));
        assert_eq!(out["limit"], json!(5));
    }

    #[test]
    fn coerce_parses_stringified_object_array_and_boolean() {
        let out = coerced(&json!({
            "config": "{\"command\":\"true\"}",
            "members": "[\"a\",\"b\"]",
            "enabled": "true",
        }));
        assert_eq!(out["config"], json!({"command": "true"}));
        assert_eq!(out["members"], json!(["a", "b"]));
        assert_eq!(out["enabled"], json!(true));
    }

    #[test]
    fn coerce_leaves_unparseable_or_kind_mismatched_strings_untouched() {
        let out = coerced(&json!({ "limit": "abc", "config": "not json", "enabled": "5" }));
        assert_eq!(out["limit"], json!("abc"));
        assert_eq!(out["config"], json!("not json"));
        assert_eq!(out["enabled"], json!("5"));
    }

    #[test]
    fn coerce_never_touches_strings_declared_string_or_union_kinds_or_action() {
        let out = coerced(&json!({
            "action": "5",
            "workdir": "\"5\"",
            "mixed": "5",
        }));
        assert_eq!(out["action"], json!("5"));
        assert_eq!(out["workdir"], json!("\"5\""));
        assert_eq!(out["mixed"], json!("5"));
    }

    #[test]
    fn coerce_leaves_non_string_values_untouched() {
        let out = coerced(&json!({ "limit": 7, "config": {"a": 1}, "workdir": 3 }));
        assert_eq!(out["limit"], json!(7));
        assert_eq!(out["config"], json!({"a": 1}));
        assert_eq!(out["workdir"], json!(3));
    }

    // ── resource_action_object! typed schema (FR1) ────────────────

    #[derive(Debug, Deserialize, rmcp::schemars::JsonSchema)]
    struct DemoListParams {
        workdir: Option<String>,
        limit: Option<u32>,
    }

    #[derive(Debug, Deserialize, rmcp::schemars::JsonSchema)]
    struct DemoGetParams {
        id: String,
        compact: Option<bool>,
    }

    #[derive(Debug, Deserialize, rmcp::schemars::JsonSchema)]
    struct DemoRenameParams {
        /// Recipient id, renamed per action.
        id: Option<String>,
        name: String,
    }

    resource_action_object!(
        DemoObject,
        TOOL,
        [
            ("list", DemoListParams),
            ("get", DemoGetParams),
            ("rename", DemoRenameParams),
        ]
    );

    fn demo_object_schema() -> Value {
        use rmcp::schemars::JsonSchema;
        DemoObject::json_schema(&mut rmcp::schemars::SchemaGenerator::default()).to_value()
    }

    #[test]
    fn macro_schema_declares_action_enum_and_root_required() {
        let schema = demo_object_schema();
        assert_eq!(schema["type"], json!("object"));
        assert_eq!(schema["required"], json!(["action"]));
        assert_eq!(schema["properties"]["action"]["type"], json!("string"));
        assert_eq!(
            schema["properties"]["action"]["enum"],
            json!(["list", "get", "rename"]),
            "action enum must list every action of the tool"
        );
    }

    #[test]
    fn macro_schema_merges_params_properties_with_types() {
        let props = &demo_object_schema()["properties"];
        assert!(props["workdir"].to_string().contains("string"), "{props}");
        assert!(
            props["limit"].to_string().contains("integer"),
            "limit must declare integer: {props}"
        );
        assert!(
            props["compact"].to_string().contains("boolean"),
            "compact must declare boolean: {props}"
        );
        assert!(props["name"].to_string().contains("string"), "{props}");
    }

    #[test]
    fn macro_schema_unions_same_name_different_shape_once() {
        // `id` is a required string in `get` and optional in `rename`:
        // declared once, as the anyOf union of both shapes.
        let props = &demo_object_schema()["properties"];
        let id = &props["id"];
        let variants = id
            .get("anyOf")
            .and_then(Value::as_array)
            .unwrap_or_else(|| panic!("id must be an anyOf union: {id}"));
        assert_eq!(
            variants.len(),
            3,
            "both shapes deduped, plus the null variant `list` requires: {id}"
        );
        assert!(id.get("type").is_none(), "one declaration only: {id}");
    }

    #[test]
    fn macro_schema_marks_action_specific_params_nullable() {
        let props = &demo_object_schema()["properties"];
        // `name` is required only by `rename`: a strict client sends null
        // for it on `list`/`get`, so the merged shape must accept null.
        assert_eq!(
            props["name"]["type"],
            json!(["string", "null"]),
            "action-specific `name` must accept null: {}",
            props["name"]
        );
        // `id` merges a required string (`get`) with an optional string
        // (`rename`) into an anyOf union; the null variant joins it.
        let id = &props["id"];
        let variants = id
            .get("anyOf")
            .and_then(Value::as_array)
            .unwrap_or_else(|| panic!("id must be an anyOf union: {id}"));
        assert!(
            variants
                .iter()
                .any(|variant| variant.get("type").and_then(Value::as_str) == Some("null")),
            "action-specific `id` union must include a null variant: {id}"
        );
    }

    #[test]
    fn macro_newtype_deserializes_into_action_params_structs() {
        // Reading every demo field here keeps the fixtures honest and pins
        // the newtype still dispatches into the same typed structs.
        let list_action = TOOL.action("list").expect("list declared");
        let list: DemoListParams = action_params(
            &json!({ "action": "list", "workdir": "/w", "limit": 3 }),
            list_action,
        )
        .expect("list params");
        assert_eq!(list.workdir.as_deref(), Some("/w"));
        assert_eq!(list.limit, Some(3));
        let get_action = TOOL.action("get").expect("get declared");
        let get: DemoGetParams =
            action_params(&json!({ "action": "get", "id": "x" }), get_action).expect("get params");
        assert_eq!(get.id, "x");
        assert!(!get.compact.unwrap_or(false));
        let rename_action = TOOL.action("rename").expect("rename declared");
        let rename: DemoRenameParams = action_params(
            &json!({ "action": "rename", "id": "y", "name": "z" }),
            rename_action,
        )
        .expect("rename params");
        assert_eq!(rename.id.as_deref(), Some("y"));
        assert_eq!(rename.name, "z");
    }

    #[test]
    fn macro_coerce_rewrites_stringified_declared_params() {
        let mut params = json!({ "action": "list", "limit": "5" });
        DemoObject::coerce(&mut params);
        assert_eq!(params["limit"], json!(5));
        assert_eq!(params["action"], json!("list"));
        let parsed = DemoObject::into_value(DemoObject(ActionObject(
            params.as_object().cloned().expect("object"),
        )));
        assert_eq!(parsed["limit"], json!(5));
    }

    // ── undeclared null tolerance (FR1/FR2) ──────────────────────

    /// Every ToolSpec static in the daemon, so the table test below covers
    /// all multi-action tools, not just the fifteen named in the spec.
    fn all_tool_specs() -> Vec<&'static ToolSpec> {
        vec![
            &crate::daemon::handler_graph_tools::GRAPH,
            &crate::daemon::handler_graph_tools::GRAPH_EDIT,
            &crate::daemon::handler_graph_tools::GRAPH_NODE,
            &crate::daemon::handler_graph_tools::GRAPH_EDGE,
            &crate::daemon::handler_graph_tools::GRAPH_ENSEMBLE,
            &crate::daemon::handler_graph_control::GRAPH_CONTROL,
            &crate::daemon::handler_resource_tools::SPEC,
            &crate::daemon::handler_resource_tools::SPEC_EDIT,
            &crate::daemon::handler_resource_tools::QUEUE,
            &crate::daemon::handler_resource_tools::AGENT,
            &crate::daemon::handler_resource_tools::AGENT_EDIT,
            &crate::daemon::handler_resource_tools::HARNESS,
            &crate::daemon::handler_resource_tools::CONFIG,
            &crate::daemon::handler_resource_tools::CREW,
            &crate::daemon::handler_resource_tools_final::NODE,
            &crate::daemon::handler_resource_tools_final::INTELLIGENCE_ADMIN,
            &crate::daemon::handler_resource_tools_final::PROJECT,
            &crate::daemon::handler_resource_tools_final::SCHEDULED_PROMPTS,
            &crate::daemon::handler_resource_tools_final::SUBAGENT,
            &crate::daemon::handler_resource_tools_final::RAG,
            &crate::daemon::handler_resource_tools_final::CATALOGUE,
            &crate::daemon::handler_sandbox::SANDBOX,
            &crate::daemon::handler_remote::REMOTE,
            &crate::daemon::handler_calendar::CALENDAR,
        ]
    }

    /// Every parameter name any action of this tool declares.
    fn tool_param_names(tool: &ToolSpec) -> Vec<&'static str> {
        let mut names: Vec<&'static str> = tool
            .actions
            .iter()
            .flat_map(|action| action.required.iter().chain(action.optional.iter()))
            .copied()
            .collect();
        names.sort_unstable();
        names.dedup();
        names
    }

    /// A valid call for one action: its required params set to placeholders,
    /// plus every other tool-wide param as null. Required placeholders stay
    /// meaningful (a null required param is still missing).
    fn base_call_with_tool_nulls(tool: &ToolSpec, action: &ActionSpec) -> Value {
        let mut map = Map::new();
        map.insert("action".to_string(), Value::String(action.name.to_string()));
        for name in tool_param_names(tool) {
            if action.required.contains(&name) {
                map.insert(name.to_string(), Value::String("x".to_string()));
            } else {
                map.insert(name.to_string(), Value::Null);
            }
        }
        Value::Object(map)
    }

    /// A call where every parameter this action does not declare carries
    /// `value` — the shape a strict client sends when it fills every
    /// property of the flat schema.
    fn call_with_undeclared(tool: &ToolSpec, action: &ActionSpec, value: &Value) -> Value {
        let mut map = Map::new();
        map.insert("action".to_string(), Value::String(action.name.to_string()));
        for name in tool_param_names(tool) {
            if action.required.contains(&name) {
                map.insert(name.to_string(), json!("x"));
            } else if !action.optional.contains(&name) {
                map.insert(name.to_string(), value.clone());
            }
        }
        Value::Object(map)
    }

    #[test]
    fn undeclared_null_params_validate_for_every_action() {
        for tool in all_tool_specs() {
            for action in tool.actions {
                let params = base_call_with_tool_nulls(tool, action);
                assert!(
                    tool.validate(&params).is_ok(),
                    "tool `{}` action `{}` with tool-wide nulls must validate: {}",
                    tool.name,
                    action.name,
                    params
                );
            }
        }
    }

    #[test]
    fn undeclared_non_null_param_is_still_refused() {
        for tool in all_tool_specs() {
            for action in tool.actions {
                let mut params = base_call_with_tool_nulls(tool, action);
                params
                    .as_object_mut()
                    .expect("object")
                    .insert("__bogus__".to_string(), json!(1));
                match tool.validate(&params) {
                    Ok(_) => panic!(
                        "tool `{}` action `{}` must refuse undeclared `__bogus__`",
                        tool.name, action.name
                    ),
                    Err(err) => assert!(
                        err.message.contains("__bogus__"),
                        "tool `{}` action `{}` refusal must name `__bogus__`: {}",
                        tool.name,
                        action.name,
                        err.message
                    ),
                }
            }
        }
    }

    #[test]
    fn null_required_param_is_still_reported_missing() {
        let tool = &crate::daemon::handler_resource_tools::SPEC_EDIT;
        let params = json!({ "action": "note_write", "body": null, "spec_id": "s" });
        match tool.validate(&params) {
            Ok(action) => panic!("expected a missing-required refusal, got Ok({action})"),
            Err(err) => assert!(
                err.message.contains("missing required parameter(s): body"),
                "null required param must read as missing: {}",
                err.message
            ),
        }
    }

    #[test]
    fn undeclared_empty_values_validate_for_every_action() {
        for tool in all_tool_specs() {
            for action in tool.actions {
                for value in [Value::Null, json!(""), json!([]), json!({})] {
                    let params = call_with_undeclared(tool, action, &value);
                    assert!(
                        tool.validate(&params).is_ok(),
                        "tool `{}` action `{}` must tolerate undeclared {}: {}",
                        tool.name,
                        action.name,
                        params,
                        serde_json::to_string(&value).expect("value serializes")
                    );
                }
            }
        }
    }

    #[test]
    fn empty_string_required_param_counts_as_missing() {
        // `get` requires `id`; an empty string is a placeholder, not a value.
        let message = refusal_message(&json!({ "action": "get", "id": "" }));
        assert!(
            message.contains("missing required parameter(s): id"),
            "{message}"
        );
    }

    #[test]
    fn spec_edit_note_write_strips_undeclared_empty_strings() {
        use crate::daemon::params::SpecNoteWriteParams;
        let tool = &crate::daemon::handler_resource_tools::SPEC_EDIT;
        let params = json!({
            "action": "note_write",
            "body": "b",
            "spec_id": "s",
            "reason": "",
            "status": "",
        });
        assert_eq!(
            tool.validate(&params)
                .expect("note_write with empty undeclared strings validates"),
            "note_write"
        );
        let action = tool.action("note_write").expect("note_write declared");
        let parsed: SpecNoteWriteParams =
            action_params(&params, action).expect("note_write deserializes");
        assert_eq!(parsed.body, "b");
        assert_eq!(parsed.spec_id.as_deref(), Some("s"));
        assert!(parsed.run_id.is_none());
    }

    #[test]
    fn spec_edit_note_write_still_refuses_non_empty_undeclared() {
        let tool = &crate::daemon::handler_resource_tools::SPEC_EDIT;
        let params = json!({
            "action": "note_write",
            "body": "b",
            "spec_id": "s",
            "reason": "",
            "status": "completed",
        });
        match tool.validate(&params) {
            Ok(action) => panic!("expected a refusal, got Ok({action})"),
            Err(err) => assert!(
                err.message
                    .contains("does not declare parameter(s): status"),
                "non-empty undeclared value must be refused: {}",
                err.message
            ),
        }
    }

    #[test]
    fn spec_edit_note_write_ignores_undeclared_nulls() {
        use crate::daemon::params::SpecNoteWriteParams;
        let tool = &crate::daemon::handler_resource_tools::SPEC_EDIT;
        let params = json!({
            "action": "note_write",
            "body": "b",
            "spec_id": "s",
            "reason": null,
            "status": null,
        });
        assert_eq!(
            tool.validate(&params)
                .expect("note_write with nulls validates"),
            "note_write"
        );
        let action = tool.action("note_write").expect("note_write declared");
        let parsed: SpecNoteWriteParams =
            action_params(&params, action).expect("note_write deserializes");
        assert_eq!(parsed.body, "b");
        assert_eq!(parsed.spec_id.as_deref(), Some("s"));
        assert!(parsed.run_id.is_none());
    }
}
