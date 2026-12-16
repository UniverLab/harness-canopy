//! Node-profile MCP tool for queueing one plain-text idea into a spec-less graph.

use crate::daemon::handler::TaskTriggerHandler;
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
        description = "Queues one plain-text idea into another spec-less graph, given by id, which drains it by itself. Call it once per item with the text that item needs; it cannot pause, approve, reset or pass run options."
    )]
    pub(crate) async fn graph_enqueue_idea(
        &self,
        Parameters(params): Parameters<GraphEnqueueIdeaToolParams>,
    ) -> Result<CallToolResult, McpError> {
        self.graph_enqueue_idea_impl(GraphEnqueueIdeaParams {
            graph_id: params.graph_id,
            idea: params.idea,
            title: params.title,
            auto_start: Some(true),
        })
        .await
    }
}
