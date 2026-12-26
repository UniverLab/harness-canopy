use super::*;

// ── Help (single read-only help tool) parameter types ────────────────

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct HelpParams {
    /// The question: how Canopy works (docs lane) or a judgment, trade-off or experience question (experience lane).
    pub question: String,
    /// Optional topic hint added to the docs search, e.g. "graphs" or "intelligence".
    pub topic: Option<String>,
    /// Force a lane: "docs" or "experience". Omit to route automatically.
    pub lane: Option<String>,
    /// Optional project hash to scope the experience lane's counsel to that project.
    pub project_hash: Option<String>,
}
