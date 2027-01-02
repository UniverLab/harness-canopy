//! Readiness gate for scheduled sends: nothing is written to a session whose
//! CLI is not ready. A send waits, still queued, while its session is unready;
//! a session that stays unready past [`NEVER_READY_FAIL_AFTER`] fails the send
//! through the same recoverable failure path a dead target takes.

use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::db::scheduled_prompts::ScheduledPrompt;
use crate::db::Database;
use crate::domain::notification::{send_notification, NotificationLevel};
use crate::sessions::compose_guard::Delivery;
use crate::sessions::hub::{HARNESS_NOT_READY_REASON, STARTUP_QUESTION_REASON};
use crate::sessions::HubSession;

use super::insert_failed_send;

/// How long a session may stay unready, counted from its start, before the
/// sends waiting on it fail instead of holding.
pub(super) const NEVER_READY_FAIL_AFTER: Duration = Duration::from_secs(600);

/// Whether the session is unready and has stayed so past the fail limit.
pub(super) fn unready_overdue(session: &HubSession, now: DateTime<Utc>) -> bool {
    !session.is_first_prompt_ready(now) && session.unready_past(now, NEVER_READY_FAIL_AFTER)
}

/// Why a send waits on an unready session: its startup question when one is
/// on screen, otherwise the harness it still waits on.
pub(super) fn not_ready_reason(session: &HubSession) -> &'static str {
    if session.has_startup_question() {
        STARTUP_QUESTION_REASON
    } else {
        HARNESS_NOT_READY_REASON
    }
}

/// Fail a send whose session never became ready: the prompt is kept for
/// recall and the operator is told. Returns `Delivered` so the caller
/// consumes the schedule row.
pub(super) fn fail_unready_send(
    db: &Database,
    send: &ScheduledPrompt,
    now: DateTime<Utc>,
) -> Delivery {
    tracing::warn!(
        "Scheduled send '{}': session '{}' never became ready; prompt preserved for recall",
        send.id,
        send.target_session_id
    );
    insert_failed_send(db, send, now);
    send_notification(
        "Scheduled send: session never ready",
        &format!(
            "Session '{}' never became ready for delivery. The prompt is preserved for recall.",
            send.target_session_id
        ),
        NotificationLevel::Warning,
    );
    Delivery::Delivered
}
