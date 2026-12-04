//! Unmerged raw delivery pass for scheduled sends marked `raw: true`.
//!
//! Raw sends never enter a merge window and are never concatenated with
//! other sends: each one is delivered alone, in `fire_at` order, through the
//! same per-send pipeline used when `window_s == 0`.

use std::collections::HashSet;

use super::{deliver_one_send, GroupCtx};
use crate::db::scheduled_prompts::ScheduledPrompt;
use crate::db::Database;
use crate::scheduler::cron_scheduler::held_sends::HeldTracker;
use crate::sessions::SessionHub;

/// Deliver raw scheduled sends alone in `fire_at` order, sharing one
/// `held_sessions` set for the pass.
pub(super) fn deliver_raw_sends(
    db: &Database,
    hub: &SessionHub,
    raw: &[&ScheduledPrompt],
    now: chrono::DateTime<chrono::Utc>,
    live_session_ids: &[String],
    held: &mut HeldTracker,
    max_hold_s: u64,
) {
    let mut ordered: Vec<&ScheduledPrompt> = raw.to_vec();
    ordered.sort_by(|a, b| (a.fire_at, a.created_at, &a.id).cmp(&(b.fire_at, b.created_at, &b.id)));
    let ctx = GroupCtx {
        db,
        hub,
        now,
        live_session_ids,
        max_hold_s,
    };
    let mut held_sessions: HashSet<String> = HashSet::new();
    for send in ordered {
        deliver_one_send(&ctx, send, held, &mut held_sessions);
    }
}
