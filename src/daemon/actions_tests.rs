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
