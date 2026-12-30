use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// One plain-text idea queued for a spec-less graph (`graph_ideas`).
///
/// Callers enqueue free-form text with no `<spec>` syntax and no
/// `spec_review`; the engine drains the queue FIFO, one placeholder spec
/// per idea (see `graph_engine::idea_queue`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphIdea {
    pub id: String,
    pub graph_id: String,
    pub title: Option<String>,
    pub idea: String,
    pub status: GraphIdeaStatus,
    pub position: i64,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub error: Option<String>,
}

/// Lifecycle of a queued idea: `Pending` until picked up, `Running` while
/// its placeholder spec executes, then terminal (`Completed` / `Failed` /
/// `Skipped`). `Running` rows are never deleted or skipped — a resume
/// continues the same item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphIdeaStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Skipped,
    /// Parked at an approval node in `queue` mode: the placeholder spec and
    /// its `waiting` approval run are kept. Not terminal.
    Parked,
}

impl GraphIdeaStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Parked => "parked",
        }
    }

    pub fn from_str(value: &str) -> Self {
        match value {
            "running" => Self::Running,
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            "skipped" => Self::Skipped,
            "parked" => Self::Parked,
            _ => Self::Pending,
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Skipped)
    }
}
