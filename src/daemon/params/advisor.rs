use super::*;

// ── Advisor (consejero A2A) tool parameter types ─────────────────────

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct AdvisorAskParams {
    /// La pregunta del agente ajeno con su contexto: qué juicio necesita.
    pub question: String,
    /// Optional project hash to scope the counsel to that project.
    pub project_hash: Option<String>,
}
