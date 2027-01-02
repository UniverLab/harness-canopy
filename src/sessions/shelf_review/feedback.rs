//! The batched owner-review message for the session that sent the files.
//!
//! Comments and decisions on a session's shelf files do not interrupt the
//! agent one by one: they collect in `shelf_feedback_pending` and leave as
//! one message 2 minutes after the latest comment or decision on any file
//! of that session. Each new comment or decision restarts the 2 minutes. A
//! comment deleted or a decision cleared before the message leaves is not
//! in it, and marking a file as seen never starts a message. A file sent to
//! the host shelf (no session) sends no message. The pending message
//! survives a daemon restart (it lives in the database); when the session
//! is not live the message waits and is delivered when it returns.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::db::shelf::ShelfComment;
use crate::db::Database;

/// A comment or decision waits this long for company before its message
/// leaves; each new one restarts the wait.
pub const BATCH_WINDOW_SECS: i64 = 120;
/// A message past this many characters degrades to per-file counts plus a
/// pointer at the `shelf` `feedback` action.
pub const MAX_MESSAGE_CHARS: usize = 4000;

/// One pending review event, as stored in `shelf_feedback_pending`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind")]
enum PendingEvent {
    #[serde(rename = "comment")]
    Comment { file_id: String, comment_id: i64 },
    #[serde(rename = "comment_delete")]
    CommentDelete { file_id: String, comment_id: i64 },
    #[serde(rename = "decision")]
    Decision {
        file_id: String,
        decision: Option<String>,
    },
}

/// Current time in unix milliseconds.
fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Read one session's pending events; unreadable JSON reads as empty.
fn pending_events(db: &Database, session_id: &str) -> Vec<PendingEvent> {
    let pending = db.shelf_feedback_pending(session_id).unwrap_or(None);
    let Some(pending) = pending else {
        return Vec::new();
    };
    serde_json::from_str(&pending.events_json).unwrap_or_default()
}

/// Store one session's pending events with a fresh wall-clock stamp.
fn store_events(db: &Database, session_id: &str, events: &[PendingEvent]) {
    let Ok(events_json) = serde_json::to_string(events) else {
        return;
    };
    if let Err(err) = db.upsert_shelf_feedback_pending(session_id, now_ms(), &events_json) {
        tracing::warn!("shelf feedback: could not store pending message: {err:#}");
    }
}

/// Record one review event for the session that sent the file. `None`
/// (the host shelf) records nothing: it sends no message. Comment and
/// decision events restart the 2-minute batch; seen marks never reach here.
pub fn record_event(db: &Database, session_id: Option<&str>, event: ReviewEvent) {
    let Some(session_id) = session_id else {
        return;
    };
    let mut events = pending_events(db, session_id);
    events.push(match event {
        ReviewEvent::Comment {
            file_id,
            comment_id,
        } => PendingEvent::Comment {
            file_id,
            comment_id,
        },
        ReviewEvent::CommentDelete {
            file_id,
            comment_id,
        } => PendingEvent::CommentDelete {
            file_id,
            comment_id,
        },
        ReviewEvent::Decision { file_id, decision } => PendingEvent::Decision { file_id, decision },
    });
    store_events(db, session_id, &events);
}

/// One review change on a file, for [`record_event`].
#[derive(Debug, Clone)]
pub enum ReviewEvent {
    Comment {
        file_id: String,
        comment_id: i64,
    },
    CommentDelete {
        file_id: String,
        comment_id: i64,
    },
    Decision {
        file_id: String,
        decision: Option<String>,
    },
}

/// Drop pending events the sending session has already read through the
/// `feedback` action; a message left empty is removed and never sent.
pub fn trim_read_events(
    db: &Database,
    session_id: &str,
    file_id: &str,
    last_comment_id: i64,
    last_decision_at: Option<&str>,
    decision_now: Option<(&str, &str)>,
) {
    let mut events = pending_events(db, session_id);
    let before = events.len();
    events.retain(|event| match event {
        PendingEvent::Comment {
            file_id: f,
            comment_id,
        } => f != file_id || *comment_id > last_comment_id,
        PendingEvent::CommentDelete { file_id: f, .. } => f != file_id,
        PendingEvent::Decision { file_id: f, .. } => {
            if f != file_id {
                return true;
            }
            match (last_decision_at, decision_now) {
                // The session read the current decision: only a newer
                // decision (a different time) still needs delivering.
                (Some(read_at), Some((_, now_at))) => read_at != now_at,
                // No decision stored now: a cleared decision the session
                // already read needs nothing.
                (_, None) => false,
                // A decision is stored the session never read: deliver it.
                (None, Some(_)) => true,
            }
        }
    });
    if events.len() == before {
        return;
    }
    if events.is_empty() {
        let _ = db.clear_shelf_feedback_pending(session_id);
    } else {
        store_events(db, session_id, &events);
    }
}

/// One file's share of the message: its row plus the comments the pending
/// events still name.
struct FileShare {
    name: String,
    file_id: String,
    decision: Option<String>,
    comments: Vec<ShelfComment>,
}

/// Build the one batched message for `session_id`, or `None` when its
/// pending events name nothing left to say (every comment deleted, every
/// decision cleared, or every file gone).
pub fn build_message(db: &Database, session_id: &str) -> Option<String> {
    let events = pending_events(db, session_id);
    if events.is_empty() {
        return None;
    }
    let mut wanted_comments: HashMap<String, Vec<i64>> = HashMap::new();
    let mut wanted_decisions: HashSet<String> = HashSet::new();
    let mut order: Vec<String> = Vec::new();
    for event in &events {
        let file_id = match event {
            PendingEvent::Comment {
                file_id,
                comment_id,
            } => {
                wanted_comments
                    .entry(file_id.clone())
                    .or_default()
                    .push(*comment_id);
                file_id
            }
            PendingEvent::CommentDelete { file_id, .. } => file_id,
            PendingEvent::Decision { file_id, .. } => {
                wanted_decisions.insert(file_id.clone());
                file_id
            }
        };
        if !order.contains(file_id) {
            order.push(file_id.clone());
        }
    }
    let mut shares: Vec<FileShare> = Vec::new();
    for file_id in &order {
        let row = db.get_shelf_file(file_id).unwrap_or(None)?;
        let comments = db.list_shelf_comments(file_id).unwrap_or_default();
        let wanted = wanted_comments.get(file_id);
        let kept: Vec<ShelfComment> = comments
            .into_iter()
            .filter(|c| wanted.is_some_and(|ids| ids.contains(&c.id)))
            .collect();
        // A deleted comment or a cleared decision drops out; a decision is
        // read live so a change since the event shows the current value.
        let decision = if wanted_decisions.contains(file_id) {
            db.shelf_decision(file_id).unwrap_or(None)
        } else {
            None
        };
        if kept.is_empty() && decision.is_none() {
            continue;
        }
        shares.push(FileShare {
            name: row.name,
            file_id: file_id.clone(),
            decision,
            comments: kept,
        });
    }
    if shares.is_empty() {
        return None;
    }
    let full = render_full(&shares);
    if full.chars().count() <= MAX_MESSAGE_CHARS {
        return Some(full);
    }
    Some(render_digest(db, &shares))
}

/// Render every comment in full, grouped by file.
fn render_full(shares: &[FileShare]) -> String {
    let mut out = String::from("Owner review of your shelf files:\n");
    for share in shares {
        out.push_str(&format!("\n{} ({})", share.name, share.file_id));
        if let Some(decision) = share.decision.as_deref() {
            out.push_str(&format!("\nDecision: {}", render_decision(decision)));
        }
        for comment in &share.comments {
            out.push_str(&format!("\n- {}", render_comment(comment)));
        }
        out.push('\n');
    }
    out
}

/// Render the over-long fallback: per-file counts plus the pointer at
/// `shelf` `feedback`.
fn render_digest(db: &Database, shares: &[FileShare]) -> String {
    let mut out = String::from("Owner review of your shelf files (too long to show here):\n");
    for share in shares {
        let total = db.comment_count(&share.file_id).unwrap_or(0);
        out.push_str(&format!("\n{} ({})", share.name, share.file_id));
        if let Some(decision) = share.decision.as_deref() {
            out.push_str(&format!("\nDecision: {}", render_decision(decision)));
        }
        out.push_str(&format!("\n{total} comment(s)"));
    }
    out.push_str("\n\nRead the rest with the `shelf` tool's `feedback` action.");
    out
}

/// `approved` reads as-is; `changes_requested` as "changes requested".
fn render_decision(decision: &str) -> &str {
    match decision {
        "changes_requested" => "changes requested",
        _ => decision,
    }
}

/// One comment as the message carries it: quoted, on one line, with
/// control characters removed, plus its time mark as m:ss when it has one.
fn render_comment(comment: &ShelfComment) -> String {
    let mut text = format!("\"{}\"", one_line(&comment.body));
    if let Some(sec) = comment.media_sec {
        text.push_str(&format!(" at {}", format_m_ss(sec)));
    }
    text
}

/// Seconds as m:ss (`75` → `1:15`).
pub fn format_m_ss(sec: i64) -> String {
    let sec = sec.max(0);
    format!("{}:{:02}", sec / 60, sec % 60)
}

/// One line, no control characters, for the quoted comment text.
pub fn one_line(text: &str) -> String {
    let no_controls: String = text.chars().filter(|c| !c.is_control()).collect();
    no_controls.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether batched review messages are on (`shelf.feedback_notice`, on by
/// default and editable in the hub's settings). Read live from
/// `config.toml`, so a flip applies without a restart.
pub fn feedback_notice_on(canopy_dir: &std::path::Path) -> bool {
    crate::domain::canopy_config::CanopyConfig::load(canopy_dir)
        .shelf
        .feedback_notice
}

/// Record one owner review change for the session that sent the file and
/// restart its 2-minute batch. A file on the host shelf (`None`) records
/// nothing and sends no message; neither does a daemon whose
/// `shelf.feedback_notice` is off. The review itself is still stored and
/// still broadcasts on `ShelfReview`.
pub fn record_review_change(
    db: &Database,
    canopy_dir: &std::path::Path,
    session_id: Option<&str>,
    event: ReviewEvent,
) {
    if session_id.is_none() || !feedback_notice_on(canopy_dir) {
        return;
    }
    record_event(db, session_id, event);
}

/// Deliver every due message into its session, oldest first, and clear
/// what was delivered. A message for a session that is not live waits: it
/// is delivered as one message when the session returns. A daemon whose
/// `shelf.feedback_notice` is off delivers nothing (the review stays
/// readable through `shelf` `feedback` all the same).
pub fn flush_due_messages(
    db: &Database,
    canopy_dir: &std::path::Path,
    live: &HashSet<String>,
    mut deliver: impl FnMut(&str, &str, Option<&str>) -> bool,
) {
    if !feedback_notice_on(canopy_dir) {
        return;
    }
    for (session_id, message) in due_messages(db, now_ms(), live) {
        let workdir = db
            .get_hookable_session(&session_id)
            .unwrap_or(None)
            .map(|s| s.working_dir);
        if deliver(&session_id, &message, workdir.as_deref()) {
            let _ = db.clear_shelf_feedback_pending(&session_id);
        }
    }
}

/// Deliver one due message into its session and clear it. Failures are
/// logged: the pending row stays, and the next flush retries it.
fn deliver_due(
    db: &Database,
    notify: &std::sync::Arc<tokio::sync::Notify>,
    session_id: &str,
    message: &str,
    workdir: Option<&str>,
) -> bool {
    let send_id = uuid::Uuid::new_v4().to_string();
    match db.insert_scheduled_prompt(
        &send_id,
        message,
        session_id,
        workdir,
        chrono::Utc::now(),
        None,
        None,
    ) {
        Ok(()) => {
            notify.notify_one();
            true
        }
        Err(err) => {
            tracing::warn!("shelf feedback: could not queue message: {err:#}");
            false
        }
    }
}

/// Flush this state's due messages now: 2 minutes past the latest event,
/// the setting on, the session live. Used by the background loop and once
/// at daemon startup (a restart persists the pending rows, so a message
/// cut short by a stop still leaves, whole, after it).
pub fn flush_now(state: &crate::sessions::ws::SessionsState) {
    let live = state.hub.db().live_session_ids().unwrap_or_default();
    let db = state.hub.db();
    let notify = std::sync::Arc::clone(&state.scheduled_prompt_notify);
    flush_due_messages(
        db,
        &state.canopy_dir,
        &live,
        |session_id, message, workdir| deliver_due(db, &notify, session_id, message, workdir),
    );
}

/// Start the background flush: every 30 seconds, deliver the messages
/// whose 2-minute batch has ended. A session that is not live keeps its
/// message; it is delivered as one message when the session returns.
pub fn spawn_flush_loop(state: std::sync::Arc<crate::sessions::ws::SessionsState>) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            flush_now(&state);
        }
    });
}

/// Flush at daemon startup: messages pending across the restart leave now
/// when their batch has ended and their session is live.
pub fn flush_on_startup(state: &crate::sessions::ws::SessionsState) {
    flush_now(state);
}

#[cfg(test)]
#[path = "../shelf_feedback_tests.rs"]
mod tests;

/// Every pending message whose 2-minute batch has ended, oldest first.
/// A message the session already emptied (deleted comments, cleared
/// decisions) is dropped here, never delivered. Callers deliver what this
/// returns and clear it; an offline session keeps its message: it waits
/// and is delivered as one message when the session returns.
pub fn due_messages(db: &Database, now_ms: i64, live: &HashSet<String>) -> Vec<(String, String)> {
    let window_ms = BATCH_WINDOW_SECS * 1000;
    let mut due = Vec::new();
    let pending = db.all_shelf_feedback_pending().unwrap_or_default();
    for row in pending {
        if now_ms < row.last_event_ms.saturating_add(window_ms) {
            continue;
        }
        if !live.contains(&row.session_id) {
            continue;
        }
        match build_message(db, &row.session_id) {
            Some(message) => due.push((row.session_id, message)),
            None => {
                let _ = db.clear_shelf_feedback_pending(&row.session_id);
            }
        }
    }
    due
}
