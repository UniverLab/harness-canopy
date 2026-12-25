//! Spawn-prompt delivery for hub sessions.
//!
//! Split from `hub.rs` for the file-size gate. A fresh harness has drawn
//! nothing yet, so a spawn prompt either goes out through the paste path
//! (harness ready) or waits as the session's pending scheduled send until
//! the screen is drawn, quiet, and free of startup questions.

use chrono::{DateTime, Utc};

use super::{HubSession, SessionHub};

/// Hold reason of a first prompt waiting on the harness's startup question.
pub const STARTUP_QUESTION_REASON: &str = "startup question on screen";

/// Hold reason of a first prompt waiting on the harness to draw its screen.
pub const HARNESS_NOT_READY_REASON: &str = "harness not ready";

/// Whether the spawn prompt of a session opened with one went out at
/// spawn or waits as that session's pending scheduled send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstPrompt {
    Delivered,
    Pending,
}

impl FirstPrompt {
    pub fn as_str(self) -> &'static str {
        match self {
            FirstPrompt::Delivered => "delivered",
            FirstPrompt::Pending => "pending",
        }
    }
}

impl HubSession {
    /// What happened to the spawn prompt: delivered at spawn, or pending
    /// as this session's scheduled send until the harness is ready.
    pub fn first_prompt_status(&self) -> FirstPrompt {
        self.first_prompt
            .lock()
            .ok()
            .map(|s| *s)
            .unwrap_or(FirstPrompt::Delivered)
    }

    /// Whether a startup question has held this session's first prompt past
    /// the bound: the case the user must be told about on the session.
    pub fn startup_question_overdue(&self, now: DateTime<Utc>) -> bool {
        self.has_startup_question() && self.bound_passed(now)
    }

    /// Record the spawn-prompt outcome once, at the end of `spawn`.
    pub(super) fn set_first_prompt(&self, status: FirstPrompt) {
        if let Ok(mut guard) = self.first_prompt.lock() {
            *guard = status;
        }
    }
}

impl SessionHub {
    /// Deliver a spawn prompt: when the harness is already ready it goes
    /// out through the paste path as today; otherwise it waits as this
    /// session's pending scheduled send (`fire_at` now, `first_prompt`
    /// provenance) — visible in `scheduled_prompts list` and cancellable —
    /// and the delivery loop holds it until the screen is drawn, quiet,
    /// and free of startup questions. Canopy never answers a startup
    /// question itself: an answered question clears the screen, and the
    /// next delivery pass sends the prompt with no other action.
    pub(super) fn deliver_first_prompt(&self, session: &HubSession, prompt: &str) -> FirstPrompt {
        use crate::db::scheduled_prompts::ScheduledPromptProvenance;
        if session.is_first_prompt_ready(chrono::Utc::now()) {
            return Self::deliver_ready_first_prompt(session, prompt);
        }
        let provenance = ScheduledPromptProvenance::first_prompt();
        match self.inner.db.insert_scheduled_prompt(
            &uuid::Uuid::new_v4().to_string(),
            prompt,
            &session.id,
            Some(&session.workdir),
            chrono::Utc::now(),
            None,
            Some(&provenance),
        ) {
            Ok(()) => FirstPrompt::Pending,
            Err(e) => {
                tracing::warn!(
                    "Hub session '{}' first prompt could not be queued ({e}); delivering immediately",
                    session.id
                );
                Self::deliver_ready_first_prompt(session, prompt)
            }
        }
    }

    /// Write a spawn prompt through the paste path, warning like the old
    /// immediate delivery when the write itself fails.
    pub(super) fn deliver_ready_first_prompt(session: &HubSession, prompt: &str) -> FirstPrompt {
        match session.prompt(prompt) {
            Ok(()) => FirstPrompt::Delivered,
            Err(e) => {
                tracing::warn!(
                    "Hub session '{}' spawned but its prompt was not delivered: {e}",
                    session.id
                );
                FirstPrompt::Delivered
            }
        }
    }
}
