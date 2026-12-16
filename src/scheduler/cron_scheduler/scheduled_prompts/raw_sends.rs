//! Unmerged raw delivery pass for scheduled sends marked `raw: true`.
//!
//! Raw sends never enter a merge window and are never concatenated with
//! other sends: each one is delivered alone, in `fire_at` order, through the
//! same per-send pipeline used when `window_s == 0`.

use std::collections::HashSet;

use super::{deliver_one_send, GroupCtx};
use crate::db::scheduled_prompts::ScheduledPrompt;
use crate::scheduler::cron_scheduler::held_sends::HeldTracker;

/// Deliver raw scheduled sends alone in `fire_at` order, sharing one
/// `held_sessions` set for the pass.
pub(super) fn deliver_raw_sends(
    ctx: &GroupCtx<'_>,
    raw: &[&ScheduledPrompt],
    held: &mut HeldTracker,
) {
    let mut ordered: Vec<&ScheduledPrompt> = raw.to_vec();
    ordered.sort_by(|a, b| (a.fire_at, a.created_at, &a.id).cmp(&(b.fire_at, b.created_at, &b.id)));
    let mut held_sessions: HashSet<String> = HashSet::new();
    for send in ordered {
        deliver_one_send(ctx, send, held, &mut held_sessions);
    }
}
