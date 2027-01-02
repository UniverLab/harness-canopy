//! Test-only dispatch seams: route a ported endpoint-test call through a
//! consolidated tool exactly as an MCP client would. Moved out of
//! `handler.rs` to keep that file under the code-line limit; re-exported
//! from there so call sites keep their paths.

use super::*;

/// Test-only dispatch seam: route a ported endpoint-test call through one of
/// the six graph resource tools exactly as an MCP client would — the typed
/// params struct is serialized, `action` is injected, and the call goes
/// through the tool's own per-tool parameter newtype validation before
/// reaching the
/// same `_impl` logic the old one-operation tools held.
#[cfg(test)]
pub(crate) async fn call_graph_action<P: serde::Serialize>(
    handler: &TaskTriggerHandler,
    tool: &str,
    action: &str,
    params: P,
) -> Result<rmcp::model::CallToolResult, rmcp::ErrorData> {
    let mut value = serde_json::to_value(&params).expect("params must serialize");
    if value.is_null() {
        value = serde_json::json!({});
    }
    // A typed `None` serializes as JSON `null`, which the wire cannot
    // distinguish from an explicit "clear it" null on double-option fields
    // — and every ported call site uses `None` for "omit". Explicit-null
    // tests bypass this helper and send the raw JSON object.
    if let Some(object) = value.as_object_mut() {
        object.retain(|_, v| !v.is_null());
    }
    value["action"] = serde_json::Value::String(action.to_string());
    let object = value.as_object().cloned().expect("object params");
    let object = crate::daemon::actions::ActionObject(object);
    match tool {
        "graph" => {
            handler
                .graph(crate::daemon::params_extract::Parameters(GraphObject(
                    object,
                )))
                .await
        }
        "graph_edit" => {
            handler
                .graph_edit(
                    crate::daemon::params_extract::Parameters(GraphEditObject(object)),
                    OptionalExtension(None),
                )
                .await
        }
        "graph_node" => {
            handler
                .graph_node(crate::daemon::params_extract::Parameters(GraphNodeObject(
                    object,
                )))
                .await
        }
        "graph_edge" => {
            handler
                .graph_edge(crate::daemon::params_extract::Parameters(GraphEdgeObject(
                    object,
                )))
                .await
        }
        "graph_ensemble" => {
            handler
                .graph_ensemble(crate::daemon::params_extract::Parameters(
                    GraphEnsembleObject(object),
                ))
                .await
        }
        "graph_control" => {
            handler
                .graph_control(
                    crate::daemon::params_extract::Parameters(GraphControlObject(object)),
                    OptionalExtension(None),
                )
                .await
        }
        other => panic!("unknown graph resource tool '{other}'"),
    }
}

/// Identity wrapper keeping call-site parentheses balanced when a ported
/// test swaps `old_tool(Parameters(params))` for
/// `call_graph_action(&handler, tool, action, params_id(params))`.
#[cfg(test)]
pub(crate) fn params_id<T>(value: T) -> T {
    value
}

/// Explicit-null variant of [`call_graph_action`]: sends a raw JSON object
/// (nulls kept — a null is a "clear it" instruction on double-option
/// fields) through the tool's own dispatch.
#[cfg(test)]
pub(crate) async fn call_graph_action_value(
    handler: &TaskTriggerHandler,
    tool: &str,
    action: &str,
    mut params: serde_json::Value,
) -> Result<rmcp::model::CallToolResult, rmcp::ErrorData> {
    params["action"] = serde_json::Value::String(action.to_string());
    let object = params
        .as_object()
        .cloned()
        .expect("object params must serialize");
    let object = crate::daemon::actions::ActionObject(object);
    match tool {
        "graph" => {
            handler
                .graph(crate::daemon::params_extract::Parameters(GraphObject(
                    object,
                )))
                .await
        }
        "graph_edit" => {
            handler
                .graph_edit(
                    crate::daemon::params_extract::Parameters(GraphEditObject(object)),
                    OptionalExtension(None),
                )
                .await
        }
        "graph_node" => {
            handler
                .graph_node(crate::daemon::params_extract::Parameters(GraphNodeObject(
                    object,
                )))
                .await
        }
        "graph_edge" => {
            handler
                .graph_edge(crate::daemon::params_extract::Parameters(GraphEdgeObject(
                    object,
                )))
                .await
        }
        "graph_ensemble" => {
            handler
                .graph_ensemble(crate::daemon::params_extract::Parameters(
                    GraphEnsembleObject(object),
                ))
                .await
        }
        "graph_control" => {
            handler
                .graph_control(
                    crate::daemon::params_extract::Parameters(GraphControlObject(object)),
                    OptionalExtension(None),
                )
                .await
        }
        other => panic!("unknown graph resource tool '{other}'"),
    }
}

/// Test-only dispatch seam for the seventeen second- and final-wave resource
/// tools (`spec`, `spec_edit`, `queue`, `agent`, `agent_edit`, `harness`,
/// `config`, `crew`, `node`, `intelligence_admin`, `project`,
/// `scheduled_prompts`, `subagent`, `rag`,
/// `catalogue`): the
/// typed params struct is serialized with nulls stripped, `action` is injected,
/// and the call goes through the tool's own per-tool parameter newtype
/// validation before reaching the same `_impl` logic the old one-operation
/// tools held. Tools that take a caller session run without one, like the
/// ported tests' old `OptionalExtension(None)`.
#[cfg(test)]
pub(crate) async fn call_resource_action<P: serde::Serialize>(
    handler: &TaskTriggerHandler,
    tool: &str,
    action: &str,
    params: P,
) -> Result<rmcp::model::CallToolResult, rmcp::ErrorData> {
    let mut value = serde_json::to_value(&params).expect("params must serialize");
    if value.is_null() {
        value = serde_json::json!({});
    }
    // Same null-stripping contract as [`call_graph_action`]: a typed `None`
    // means "omit", never an explicit "clear it" null.
    if let Some(object) = value.as_object_mut() {
        object.retain(|_, v| !v.is_null());
    }
    call_resource_action_value(handler, tool, action, value).await
}

/// Explicit-null variant of [`call_resource_action`]: sends a raw JSON
/// object (nulls kept) through the tool's own dispatch.
#[cfg(test)]
pub(crate) async fn call_resource_action_value(
    handler: &TaskTriggerHandler,
    tool: &str,
    action: &str,
    mut params: serde_json::Value,
) -> Result<rmcp::model::CallToolResult, rmcp::ErrorData> {
    params["action"] = serde_json::Value::String(action.to_string());
    let object = params
        .as_object()
        .cloned()
        .expect("object params must serialize");
    let object = crate::daemon::actions::ActionObject(object);
    match tool {
        "spec" => {
            handler
                .spec(crate::daemon::params_extract::Parameters(SpecObject(
                    object,
                )))
                .await
        }
        "spec_edit" => {
            handler
                .spec_edit(
                    crate::daemon::params_extract::Parameters(SpecEditObject(object)),
                    OptionalExtension(None),
                )
                .await
        }
        "queue" => {
            handler
                .queue(crate::daemon::params_extract::Parameters(QueueObject(
                    object,
                )))
                .await
        }
        "agent" => {
            handler
                .agent(crate::daemon::params_extract::Parameters(AgentObject(
                    object,
                )))
                .await
        }
        "agent_edit" => {
            handler
                .agent_edit(
                    crate::daemon::params_extract::Parameters(AgentEditObject(object)),
                    OptionalExtension(None),
                )
                .await
        }
        "harness" => {
            handler
                .harness(crate::daemon::params_extract::Parameters(HarnessObject(
                    object,
                )))
                .await
        }
        "config" => {
            handler
                .config(crate::daemon::params_extract::Parameters(ConfigObject(
                    object,
                )))
                .await
        }
        "crew" => {
            handler
                .crew(crate::daemon::params_extract::Parameters(CrewObject(
                    object,
                )))
                .await
        }
        "node" => {
            handler
                .node(crate::daemon::params_extract::Parameters(NodeObject(
                    object,
                )))
                .await
        }
        "intelligence_admin" => {
            handler
                .intelligence_admin(
                    crate::daemon::params_extract::Parameters(IntelligenceAdminObject(object)),
                    OptionalExtension(None),
                )
                .await
        }
        "project" => {
            handler
                .project(crate::daemon::params_extract::Parameters(ProjectObject(
                    object,
                )))
                .await
        }
        "scheduled_prompts" => {
            handler
                .scheduled_prompts(
                    crate::daemon::params_extract::Parameters(ScheduledPromptObject(object)),
                    OptionalExtension(None),
                )
                .await
        }
        "subagent" => {
            handler
                .subagent(
                    crate::daemon::params_extract::Parameters(SubagentObject(object)),
                    OptionalExtension(None),
                )
                .await
        }
        "rag" => {
            handler
                .rag(
                    crate::daemon::params_extract::Parameters(RagObject(object)),
                    OptionalExtension(None),
                )
                .await
        }
        "catalogue" => {
            handler
                .catalogue(crate::daemon::params_extract::Parameters(CatalogueObject(
                    object,
                )))
                .await
        }
        "calendar" => {
            handler
                .calendar(crate::daemon::params_extract::Parameters(CalendarObject(
                    object,
                )))
                .await
        }
        other => panic!("unknown resource tool '{other}'"),
    }
}
