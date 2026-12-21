//! Sandbox mode is removed. The `sandbox` MCP tool keeps its name so old
//! calls fail with a redirect instead of an unknown-tool error; every
//! action returns the redirect to the global-injection path. The protocol
//! now lives in each harness global instruction file (see
//! `docs/global-harness-pil.md`).

use crate::daemon::actions::{resource_action_object, ActionSpec, ToolSpec};
use crate::daemon::handler::TaskTriggerHandler;
use crate::daemon::helpers::error_result;
use crate::daemon::params::*;
use crate::daemon::params_extract::Parameters;
use rmcp::model::CallToolResult;
use rmcp::tool;
use rmcp::tool_router;
use rmcp::ErrorData as McpError;

pub(crate) static SANDBOX: ToolSpec = ToolSpec {
    name: "sandbox",
    actions: &[
        ActionSpec {
            name: "list",
            required: &[],
            optional: &["graph_id", "status"],
        },
        ActionSpec {
            name: "get",
            required: &["id"],
            optional: &[],
        },
        ActionSpec {
            name: "land",
            required: &["id"],
            optional: &[],
        },
        ActionSpec {
            name: "discard",
            required: &["id"],
            optional: &["force"],
        },
    ],
};

// ── Typed input schema (kept so the tool surface is stable) ────────────

resource_action_object!(
    SandboxObject,
    SANDBOX,
    [
        ("list", SandboxListParams),
        ("get", SandboxIdParams),
        ("land", SandboxIdParams),
        ("discard", SandboxDiscardParams),
    ]
);

#[tool_router(router = tool_router_sandbox, vis = "pub(crate)")]
impl TaskTriggerHandler {
    #[tool(
        name = "sandbox",
        description = "Sandbox mode is removed; every action returns a redirect to the harness global instruction file. Pass `action` plus the parameters listed for it. \
        Actions (required params; optional params): \
        `list` (required: none; optional: graph_id, status), \
        `get` (required: id; optional: none), \
        `land` (required: id; optional: none), \
        `discard` (required: id; optional: force) — all return the sandbox-removed redirect (see docs/global-harness-pil.md)."
    )]
    pub(crate) async fn sandbox(
        &self,
        Parameters(params): Parameters<SandboxObject>,
    ) -> Result<CallToolResult, McpError> {
        let mut params = params.into_value();
        SandboxObject::coerce(&mut params);
        let _action = SANDBOX.validate(&params)?;
        Ok(error_result(
            crate::domain::instruction_file::SANDBOX_REMOVED_REDIRECT,
        ))
    }
}
