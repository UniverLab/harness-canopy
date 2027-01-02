//! Deprecated alias of `graph_control` with `action: enqueue_idea`. Hidden
//! from `tools/list`; callable for one version with identical behaviour and a
//! deprecation notice.

use crate::daemon::handler::TaskTriggerHandler;
use crate::daemon::handler_alias::with_deprecation;
use crate::daemon::params::{GraphEnqueueIdeaParams, GraphEnqueueIdeaToolParams};
use crate::daemon::params_extract::Parameters;
use rmcp::model::CallToolResult;
use rmcp::tool;
use rmcp::tool_router;
use rmcp::ErrorData as McpError;

#[tool_router(router = tool_router_graph_enqueue_idea, vis = "pub(crate)")]
impl TaskTriggerHandler {
    #[tool(
        name = "graph_enqueue_idea",
        description = "Deprecated: use `graph_control` with action `enqueue_idea`. Queues one plain-text idea into another spec-less graph, given by id, which drains it by itself. Call it once per item with the text that item needs; it cannot pause, approve, reset or pass run options."
    )]
    pub(crate) async fn graph_enqueue_idea(
        &self,
        Parameters(params): Parameters<GraphEnqueueIdeaToolParams>,
    ) -> Result<CallToolResult, McpError> {
        let result = self
            .graph_enqueue_idea_impl(GraphEnqueueIdeaParams {
                graph_id: params.graph_id,
                idea: params.idea,
                title: params.title,
                auto_start: Some(true),
            })
            .await?;
        Ok(with_deprecation(
            result,
            "graph_enqueue_idea",
            "`graph_control` with action `enqueue_idea`",
        ))
    }
}
