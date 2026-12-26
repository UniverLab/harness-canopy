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
#[path = "actions_tests.rs"]
mod tests;
