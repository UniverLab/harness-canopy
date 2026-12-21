use super::*;

// ── Sandbox tool parameter types (removed mode) ───────────────────────
// Sandbox mode is removed: every `sandbox` action returns the redirect to
// the harness global instruction file. The params below are kept so old
// calls still validate and fail with that redirect instead of a schema
// error; they are all ignored.

/// `sandbox` `list` params — all ignored, kept so old calls still validate.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SandboxListParams {
    /// Ignored: every action returns the sandbox-removed redirect.
    #[serde(default)]
    pub graph_id: Option<String>,
    /// Ignored: every action returns the sandbox-removed redirect.
    #[serde(default)]
    pub status: Option<String>,
}

/// `sandbox` `get` / `land` params — all ignored, kept so old calls still validate.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SandboxIdParams {
    /// Ignored: every action returns the sandbox-removed redirect.
    pub id: String,
}

/// `sandbox` `discard` params — all ignored, kept so old calls still validate.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SandboxDiscardParams {
    /// Ignored: every action returns the sandbox-removed redirect.
    pub id: String,
    /// Ignored: every action returns the sandbox-removed redirect.
    #[serde(default)]
    pub force: Option<bool>,
}
