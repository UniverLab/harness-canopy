//! Pre-escape state for one scheduled-send delivery pass.
//!
//! A quiet agent session may sit on an idle overlay that swallows pasted
//! input, so the first idle delivery to it in a pass leads with a lone
//! Escape byte. The pass owns one [`PassEscape`]: every idle delivery path
//! (single sends, raw sends, merged chunks) consults it, and the first
//! successful write to a session marks it so no later chunk in the same
//! pass escapes again. Forced `MaxHoldPassed` deliveries never escape.

use std::cell::{Ref, RefCell};
use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};

use crate::db::scheduled_prompts::{ScheduledPrompt, ScheduledPromptProvenance};
use crate::db::Database;
use crate::scheduler::cron_scheduler::held_sends::HeldTracker;
use crate::scheduler::cron_scheduler::held_sends::MergeWindows;
use crate::sessions::{HubSession, SessionHub};

/// Knobs for one delivery pass: the merge window, the hold cap, and the
/// PTY quiet window that arms the pre-escape (`0` disables it).
#[derive(Debug, Clone, Copy)]
pub struct DeliveryOptions {
    /// Merge window in seconds (`0` restores per-send delivery).
    pub window_s: u64,
    /// Hold cap in seconds (`0` disables the cap).
    pub max_hold_s: u64,
    /// PTY quiet window in seconds (`0` disables pre-escape).
    pub pre_escape_quiet_s: u64,
}

/// Per-pass pre-escape state: the quiet window plus the sessions already
/// written to in this pass. Interior mutability lets every delivery path
/// share one pass state through the shared [`super::GroupCtx`].
pub(super) struct PassEscape {
    quiet_s: u64,
    seen: RefCell<HashSet<String>>,
}

impl PassEscape {
    pub(super) fn new(quiet_s: u64) -> Self {
        Self {
            quiet_s,
            seen: RefCell::new(HashSet::new()),
        }
    }

    pub(super) fn quiet_s(&self) -> u64 {
        self.quiet_s
    }

    pub(super) fn pre_escaped(&self) -> Ref<'_, HashSet<String>> {
        self.seen.borrow()
    }

    pub(super) fn mark_written(&self, session_id: &str) {
        self.seen.borrow_mut().insert(session_id.to_owned());
    }
}

/// Whether an idle delivery to `session` should lead with Escape: the
/// session was not written to yet in this pass and its PTY has been quiet
/// for the whole window. Terminal sessions never qualify (see
/// [`HubSession::is_pty_quiet`]).
pub(super) fn should_pre_escape(
    session: &HubSession,
    pre_escape_quiet_s: u64,
    now: DateTime<Utc>,
    pre_escaped_sessions: &HashSet<String>,
) -> bool {
    if pre_escaped_sessions.contains(&session.id) {
        return false;
    }
    session.is_pty_quiet(std::time::Duration::from_secs(pre_escape_quiet_s), now)
}

/// Deliver every due send with explicit [`DeliveryOptions`]; see
/// [`super::deliver_due_scheduled_prompts_with_window`].
pub fn deliver_due_scheduled_prompts_with_options(
    db: &Database,
    hub: &SessionHub,
    held: &mut HeldTracker,
    opts: DeliveryOptions,
) {
    deliver_due_at(db, hub, held, opts, Utc::now());
}

/// One delivery pass judged at `now`. The clock is a parameter so tests can
/// drive a pass at a fixed instant.
pub(crate) fn deliver_due_at(
    db: &Database,
    hub: &SessionHub,
    held: &mut HeldTracker,
    opts: DeliveryOptions,
    now: DateTime<Utc>,
) {
    let window_s = opts.window_s.min(300);
    let due = match db.list_due_scheduled_prompts(now) {
        Ok(due) => due,
        Err(e) => {
            tracing::warn!("Failed to list due scheduled sends: {e}");
            return;
        }
    };
    if due.is_empty() {
        return;
    }
    held.retain(&due.iter().map(|send| send.id.clone()).collect());

    let live_session_ids = super::live_session_ids(hub);
    let escape = PassEscape::new(opts.pre_escape_quiet_s);
    let ctx = super::GroupCtx {
        db,
        hub,
        now,
        live_session_ids: &live_session_ids,
        max_hold_s: opts.max_hold_s,
        escape: &escape,
    };
    if window_s == 0 {
        // Sends arrive ordered by `fire_at` and are delivered in that order. Once
        // a send is held, later sends for the same session wait behind it, so a
        // composing state flipping mid-pass can never reorder them.
        let mut held_sessions: HashSet<String> = HashSet::new();
        for send in &due {
            super::deliver_one_send(&ctx, send, held, &mut held_sessions);
        }
        return;
    }
    // First prompts skip the merge window; the session's other sends wait
    // behind them, so the rest of the pass sees only what is not held here.
    let first = super::first_prompts::deliver_first_prompts(&ctx, &due, held);
    let due = hold_behind_first_prompts(&ctx, due, &first, held);
    let to_agent = super::terminal::deliver_terminal_sends(&ctx, &due, held);
    let (raw, normal): (Vec<&ScheduledPrompt>, Vec<&ScheduledPrompt>) = to_agent
        .iter()
        .partition(|send| ScheduledPromptProvenance::is_raw(send));
    if !raw.is_empty() {
        super::raw_sends::deliver_raw_sends(&ctx, &raw, held);
    }
    if !normal.is_empty() {
        super::deliver_grouped_sends(&ctx, &normal, held, window_s);
    }
}

/// Drop the first prompts (already handled) and hold every other send to a
/// session whose first prompt is pending this pass. Returns the sends that
/// still take the ordinary path.
fn hold_behind_first_prompts(
    ctx: &super::GroupCtx<'_>,
    due: Vec<ScheduledPrompt>,
    first: &HashSet<String>,
    held: &mut HeldTracker,
) -> Vec<ScheduledPrompt> {
    let mut rest = Vec::with_capacity(due.len());
    for send in due {
        if ScheduledPromptProvenance::is_first_prompt(&send) {
            continue;
        }
        if first.contains(&send.target_session_id) {
            super::hold_send(ctx.hub, &send, held, "first prompt pending");
        } else {
            rest.push(send);
        }
    }
    rest
}

/// How long until the earliest still-open merge window closes, so the loop
/// wakes exactly at a window close instead of up to one ceiling late.
pub(super) fn window_close_wake(
    db: &Database,
    now: DateTime<Utc>,
    merge_window_s: u64,
) -> Option<std::time::Duration> {
    let due = db.list_due_scheduled_prompts(now).ok()?;
    let mut earliest: HashMap<String, DateTime<Utc>> = HashMap::new();
    for send in &due {
        earliest
            .entry(send.target_session_id.clone())
            .and_modify(|at| *at = (*at).min(send.fire_at))
            .or_insert(send.fire_at);
    }
    let mut windows = MergeWindows::new();
    windows.seed(&earliest, std::time::Duration::from_secs(merge_window_s));
    windows.until_earliest_close(now)
}
