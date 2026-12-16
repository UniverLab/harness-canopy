//! Hub-style tab and step state for the unified Ctrl+N create dialog.
//!
//! Split out of `new_agent.rs` to keep every production file within the
//! file-size gate. The create dialog shows two fixed pills (`Agent` |
//! `Terminal`, like the Hub `F1` tabs) and, on `Agent`, a two-step flow:
//! `Configure` first, then an optional `ResumeChoice` picker when resumable
//! sessions exist for the chosen harness and directory.

/// Top-level pill tab of the Ctrl+N create dialog.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum CreateTab {
    /// Harness → Yolo → Sandbox → Directory.
    #[default]
    Agent,
    /// Shell → Directory.
    Terminal,
}

impl CreateTab {
    pub const ALL: [Self; 2] = [Self::Agent, Self::Terminal];

    pub fn label(self) -> &'static str {
        match self {
            Self::Agent => "Agent",
            Self::Terminal => "Terminal",
        }
    }
}

/// Step of the `Agent`-tab launch flow.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum CreateStep {
    /// Compact controls on top, directory browser at the bottom.
    #[default]
    Configure,
    /// `+ Start new session` followed by the resumable sessions.
    ResumeChoice,
}
