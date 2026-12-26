//! First-prompt delivery: a waiting spawn prompt is not held by the delivery
//! merge window. Each session's first prompts go out in the first pass in
//! which the harness is ready (drawn, quiet, no startup question); the
//! readiness check itself is unchanged and lives in
//! [`HubSession::is_first_prompt_ready`](crate::sessions::HubSession::is_first_prompt_ready).

use std::collections::HashSet;

use crate::db::scheduled_prompts::{is_target_alive, ScheduledPrompt, ScheduledPromptProvenance};
use crate::scheduler::cron_scheduler::held_sends::HeldTracker;

use super::GroupCtx;

/// Deliver every due first prompt, ignoring the merge window. Returns the ids
/// of every session that had a first prompt in `due`, so the caller can hold
/// that session's other sends behind it.
pub(super) fn deliver_first_prompts(
    ctx: &GroupCtx<'_>,
    due: &[ScheduledPrompt],
    held: &mut HeldTracker,
) -> HashSet<String> {
    let mut firsts: Vec<&ScheduledPrompt> = due
        .iter()
        .filter(|send| ScheduledPromptProvenance::is_first_prompt(send))
        .collect();
    firsts.sort_by_key(|send| send.fire_at);
    let sessions: HashSet<String> = firsts
        .iter()
        .map(|send| send.target_session_id.clone())
        .collect();

    let mut groups: Vec<Vec<&ScheduledPrompt>> = Vec::new();
    for send in firsts {
        match groups
            .iter_mut()
            .find(|group| group[0].target_session_id == send.target_session_id)
        {
            Some(group) => group.push(send),
            None => groups.push(vec![send]),
        }
    }

    let mut held_sessions: HashSet<String> = HashSet::new();
    for group in &groups {
        let alive = is_target_alive(&group[0].target_session_id, ctx.live_session_ids);
        if group.len() == 1 || !alive {
            for send in group {
                super::deliver_one_send(ctx, send, held, &mut held_sessions);
            }
        } else {
            super::deliver_merged_group(ctx, group, held, &mut held_sessions);
        }
    }
    sessions
}
