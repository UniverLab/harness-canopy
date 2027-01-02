//! The session-start Canopy protocol block inside the Prompt Builder:
//! when a send carries it (spec FR4/FR5).
//!
//! The text always comes from [`crate::domain::instruction_file::canopy_protocol_block`]
//! — never copied here — so this path can never drift from the global
//! instruction file.

use super::*;

impl SimplePromptDialog {
    /// Whether this send will carry the protocol block: the automatic
    /// first-turn flag (`protocol_included`, decided when the dialog
    /// opened). A non-empty Raw tab sends the buffer verbatim and carries
    /// neither, so it never counts as "protocol included".
    pub fn sends_protocol(&self) -> bool {
        self.protocol_in_prompt() && !(self.active_tab == PromptTab::Raw && !self.raw_is_empty())
    }

    /// Whether the composed system block will include the protocol: the
    /// automatic flag only.
    pub fn protocol_in_prompt(&self) -> bool {
        self.protocol_included
    }

    /// The assembled system-block content: the protocol once at the very
    /// top (when it rides along), then the per-turn context.
    /// `system_content` itself never carries the block.
    /// Test-only now: production assembles the system block inside
    /// `domain::prompt_draft`, and this stays so the unchanged session
    /// protocol tests still resolve the helper.
    #[cfg(test)]
    pub fn system_text(&self) -> String {
        let turn_context = self.system_content.clone().unwrap_or_default();
        if !self.protocol_in_prompt() {
            return turn_context;
        }
        let block = crate::domain::instruction_file::canopy_protocol_block();
        if turn_context.is_empty() {
            return block.to_string();
        }
        format!("{block}\n\n{turn_context}")
    }
}
