//! Delivering due scheduled sends from the daemon.
//!
//! Moved here from `tui::app::data`: with the hub owning every PTY, a schedule
//! fires on the daemon's dedicated delivery task whether or not a TUI is
//! attached. A send whose target session is gone keeps the prompt recoverable
//! and says so, exactly as `preserve_dead_scheduled_prompt` did in the TUI.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::delivery_header;
use super::delivery_merge::{self, ResolvedPart};
use super::held_sends::{
    hold_sleep, HeldTracker, MergeWindows, HELD_NOTIFY_AFTER, HELD_QUESTION_NOTIFY_AFTER,
};
use crate::db::scheduled_prompts::{is_target_alive, ScheduledPrompt, ScheduledPromptProvenance};
use crate::db::Database;
use crate::domain::notification::{send_notification, NotificationLevel};
use crate::sessions::compose_guard::Delivery;
use crate::sessions::hub::STARTUP_QUESTION_REASON;
use crate::sessions::{SessionHub, SessionKind, SessionStatus};

mod first_prompts;
mod notify;
mod pre_escape;

pub(crate) use notify::{hook_graph_name, notify_hook_delivery, trigger_agent_name};
mod raw_sends;
mod readiness;
mod terminal;

#[cfg(test)]
pub(crate) use pre_escape::deliver_due_at;
use pre_escape::PassEscape;
pub use pre_escape::{deliver_due_scheduled_prompts_with_options, DeliveryOptions};

/// Longest the delivery task sleeps between iterations. Sends created by
/// another process (the TUI, which cannot reach the daemon's notifier) are
/// picked up on this ceiling instead of a creation wake.
pub(crate) const MAX_DELIVERY_WAIT: Duration = Duration::from_secs(2);

/// Dedicated delivery task, spawned by [`super::CronScheduler::start`] when
/// a hub is present. Each iteration delivers everything due off the async
/// executor, then waits for the earliest of a creation wake, the next
/// `fire_at`, and the 2-second ceiling. Stops on the scheduler's
/// cancellation token.
pub(crate) async fn run_delivery_loop(
    db: Arc<Database>,
    hub: SessionHub,
    notify: Arc<Notify>,
    cancel: CancellationToken,
    opts: DeliveryOptions,
    held_tracker: Arc<std::sync::Mutex<HeldTracker>>,
) {
    loop {
        deliver_once(&db, &hub, &held_tracker, opts).await;
        let held_nonempty = held_tracker.lock().map(|h| !h.is_empty()).unwrap_or(false);
        let sleep = next_delivery_sleep(&db, held_nonempty, opts.window_s);
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = notify.notified() => {},
            _ = tokio::time::sleep(sleep) => {},
        }
    }
}

/// One delivery pass, off the async executor: delivery writes to a PTY and
/// waits out the target CLI's paste-settle window. The shared held tracker is
/// updated inside the blocking pass so handlers can report hold state.
async fn deliver_once(
    db: &Arc<Database>,
    hub: &SessionHub,
    held_tracker: &Arc<std::sync::Mutex<HeldTracker>>,
    opts: DeliveryOptions,
) {
    let db = Arc::clone(db);
    let hub = hub.clone();
    let held_tracker = Arc::clone(held_tracker);
    let joined = tokio::task::spawn_blocking(move || {
        let mut tracker = held_tracker.lock().unwrap_or_else(|e| e.into_inner());
        deliver_due_scheduled_prompts_with_options(&db, &hub, &mut tracker, opts);
    })
    .await;
    if joined.is_err() {
        tracing::warn!("Scheduled-send delivery task failed");
    }
}

/// How long the delivery task sleeps before its next pass: the time until
/// the next send is due, capped at the 2-second ceiling — or at the 500 ms
/// hold retry while sends are held, so a held send is retried promptly
/// without spinning. Anything else — no pending sends, a send already due
/// (the pass just above handled it), or a failed query — sleeps the full
/// cap, so a persistently failing query retries on a bounded interval
/// instead of spinning.
pub(crate) fn next_delivery_sleep(db: &Database, held: bool, merge_window_s: u64) -> Duration {
    let cap = if held {
        hold_sleep().min(MAX_DELIVERY_WAIT)
    } else {
        MAX_DELIVERY_WAIT
    };
    let now = chrono::Utc::now();
    let mut sleep = match db.next_scheduled_prompt_at() {
        Ok(Some(fire_at)) => {
            if fire_at > now {
                (fire_at - now).to_std().unwrap_or(cap).min(cap)
            } else {
                cap
            }
        }
        _ => cap,
    };
    if merge_window_s > 0 {
        sleep = sleep.min(pre_escape::window_close_wake(db, now, merge_window_s).unwrap_or(cap));
    }
    sleep
}

/// Deliver every send whose `fire_at` has passed: to its live target session
/// (unless the user is typing there, in which case the send stays queued),
/// or — when that session is gone — to the failed-sends table plus a desktop
/// notification.
///
/// Test-only shorthand for [`deliver_due_scheduled_prompts_with_window`]
/// with the registry default: production always threads the configured
/// window through, so the shorthand has no non-test caller.
#[cfg(test)]
pub fn deliver_due_scheduled_prompts(db: &Database, hub: &SessionHub, held: &mut HeldTracker) {
    deliver_due_scheduled_prompts_with_window(
        db,
        hub,
        held,
        delivery_merge::default_merge_window_s(),
        crate::domain::settings::default_int("scheduler.max_hold_s") as u64,
    );
}

/// `deliver_due_scheduled_prompts` with an explicit merge window, in seconds.
/// `0` restores today's per-send behaviour exactly; otherwise due sends for
/// one session that fall inside one window arrive as a single message.
/// `max_hold_s` caps a hold from the session's last keystroke; `0` disables it.
#[cfg(test)]
pub fn deliver_due_scheduled_prompts_with_window(
    db: &Database,
    hub: &SessionHub,
    held: &mut HeldTracker,
    window_s: u64,
    max_hold_s: u64,
) {
    deliver_due_scheduled_prompts_with_options(
        db,
        hub,
        held,
        DeliveryOptions {
            window_s,
            max_hold_s,
            pre_escape_quiet_s: crate::domain::settings::default_int("scheduler.pre_escape_quiet_s")
                as u64,
        },
    );
}

/// Deliver due sends grouped by target session: each session's group goes
/// out as one merged message once its window closes, in `fire_at` order.
fn deliver_grouped_sends(
    ctx: &GroupCtx<'_>,
    due: &[&ScheduledPrompt],
    held: &mut HeldTracker,
    window_s: u64,
) {
    let mut groups: HashMap<String, Vec<&ScheduledPrompt>> = HashMap::new();
    for &send in due {
        groups
            .entry(send.target_session_id.clone())
            .or_default()
            .push(send);
    }
    let mut ordered: Vec<Vec<&ScheduledPrompt>> = groups.into_values().collect();
    ordered.sort_by(|a, b| {
        (earliest_fire_at(a), &a[0].target_session_id)
            .cmp(&(earliest_fire_at(b), &b[0].target_session_id))
    });
    let mut windows = MergeWindows::new();
    windows.seed(
        &ordered
            .iter()
            .map(|group| (group[0].target_session_id.clone(), earliest_fire_at(group)))
            .collect(),
        Duration::from_secs(window_s),
    );
    let mut held_sessions: HashSet<String> = HashSet::new();
    for group in &ordered {
        deliver_group(ctx, group, held, &mut held_sessions, &windows);
    }
}

/// Read-only per-pass context for delivering one session's group.
struct GroupCtx<'a> {
    db: &'a Database,
    hub: &'a SessionHub,
    now: chrono::DateTime<chrono::Utc>,
    live_session_ids: &'a [String],
    max_hold_s: u64,
    escape: &'a PassEscape,
}

/// The earliest `fire_at` in a non-empty group: the window's anchor.
fn earliest_fire_at(group: &[&ScheduledPrompt]) -> chrono::DateTime<chrono::Utc> {
    group
        .iter()
        .map(|send| send.fire_at)
        .min()
        .expect("a delivery group is never empty")
}

/// Deliver one session's group: dead targets fail per row as today, an open
/// window waits, a lone send follows today's path exactly, and several sends
/// go out as one merged message.
fn deliver_group(
    ctx: &GroupCtx<'_>,
    group: &[&ScheduledPrompt],
    held: &mut HeldTracker,
    held_sessions: &mut HashSet<String>,
    windows: &MergeWindows,
) {
    let session_id = group[0].target_session_id.clone();
    if held_sessions.contains(&session_id) {
        hold_group(ctx.hub, group, held);
        return;
    }
    if !is_target_alive(&session_id, ctx.live_session_ids) {
        for send in group {
            preserve_dead_scheduled_prompt(ctx.db, send, ctx.now);
            held.record_delivered(&send.id);
            delete_send_row(ctx.db, send);
        }
        return;
    }
    if windows.is_open(&session_id, ctx.now) {
        return;
    }
    if group.len() == 1 {
        deliver_one_send(ctx, group[0], held, held_sessions);
        return;
    }
    deliver_merged_group(ctx, group, held, held_sessions);
}

/// Hold every send of a group, keeping each send's original hold time.
fn hold_group(hub: &SessionHub, group: &[&ScheduledPrompt], held: &mut HeldTracker) {
    for send in group {
        hold_send(hub, send, held, "session already held this pass");
    }
}

/// One send plus the display names its origin and destination header needs.
fn resolve_part<'a>(
    db: &Database,
    hub: &SessionHub,
    send: &'a ScheduledPrompt,
) -> ResolvedPart<'a> {
    let provenance = send.provenance.as_ref();
    let graph_name = provenance
        .filter(|provenance| !provenance.graph_id.is_empty())
        .and_then(|provenance| hook_graph_name(db, provenance));
    let session_name = provenance
        .and_then(|provenance| provenance.session_id.as_deref())
        .and_then(|id| hub.get(id).map(|session| session.name()));
    let agent_name = provenance.and_then(|provenance| trigger_agent_name(db, provenance));
    ResolvedPart {
        send,
        destination_name: delivery_header::session_display_name(hub, &send.target_session_id),
        graph_name,
        session_name,
        agent_name,
    }
}

/// Write one session's group as consecutive merged messages, in order. Each
/// message goes through the same paste-and-submit path a single send uses;
/// rows are consumed only after their message's write succeeds, and a write
/// failure leaves every remaining row queued for the next pass.
fn deliver_merged_group(
    ctx: &GroupCtx<'_>,
    group: &[&ScheduledPrompt],
    held: &mut HeldTracker,
    held_sessions: &mut HashSet<String>,
) {
    let session_id = group[0].target_session_id.clone();
    let Some(session) = ctx.hub.get(&session_id) else {
        // Raced with the liveness check above: preserve, never drop.
        for send in group {
            preserve_dead_scheduled_prompt(ctx.db, send, chrono::Utc::now());
            held.record_delivered(&send.id);
            delete_send_row(ctx.db, send);
        }
        return;
    };
    let mut parts: Vec<ResolvedPart<'_>> = group
        .iter()
        .map(|send| resolve_part(ctx.db, ctx.hub, send))
        .collect();
    delivery_merge::sort_parts(&mut parts);
    let total = parts.len();
    let blocks: Vec<String> = parts
        .iter()
        .enumerate()
        .map(|(index, part)| delivery_merge::render_block(index, total, part))
        .collect();
    let packed = delivery_merge::pack_blocks(&blocks);
    let ready = PackedGroup {
        parts,
        blocks,
        packed,
    };
    write_merged_chunks(ctx, &session, &ready, held, held_sessions);
}

/// One session's merged group ready to write: parts in delivery order, their
/// rendered blocks, and the size-capped chunking.
struct PackedGroup<'a> {
    parts: Vec<ResolvedPart<'a>>,
    blocks: Vec<String>,
    packed: Vec<Vec<usize>>,
}

/// Write each packed chunk; the first held or failed chunk stops the group
/// with the rest untouched.
fn write_merged_chunks(
    ctx: &GroupCtx<'_>,
    session: &crate::sessions::HubSession,
    ready: &PackedGroup<'_>,
    held: &mut HeldTracker,
    held_sessions: &mut HashSet<String>,
) {
    let session_id = ready.parts[0].send.target_session_id.as_str();
    let mut position = 0;
    while position < ready.packed.len() {
        let selected: Vec<String> = ready.packed[position]
            .iter()
            .map(|index| ready.blocks[*index].clone())
            .collect();
        let text = delivery_merge::render_message(&selected);
        let decision = hold_decision_for_chunk(ready, ctx.hub, session, ctx.now, ctx.max_hold_s);
        if decision == HoldDecision::Fail {
            fail_remaining_chunks(ctx, ready, position, held);
            return;
        }
        // Only the first chunk of the pass may pre-escape: once its prompt
        // is submitted, the session is no longer on an overlay.
        let pre_escape = position == 0
            && pre_escape::should_pre_escape(
                session,
                ctx.escape.quiet_s(),
                ctx.now,
                &ctx.escape.pre_escaped(),
            );
        let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match decision {
            HoldDecision::Deliver(HoldReleaseReason::MaxHoldPassed) => session
                .prompt(&text)
                .map(|()| (Delivery::Delivered, Some(HoldReleaseReason::MaxHoldPassed))),
            HoldDecision::Deliver(HoldReleaseReason::LineCleared) => session
                .prompt_if_idle_with_pre_escape(&text, pre_escape)
                .map(|d| (d, None)),
            // `Fail` returned above, before any write.
            HoldDecision::Hold | HoldDecision::Fail => Ok((Delivery::Held, None)),
        }));
        match attempt {
            Ok(Ok((Delivery::Delivered, forced_reason))) => {
                ctx.escape.mark_written(session_id);
                for index in &ready.packed[position] {
                    let send = ready.parts[*index].send;
                    let reason = forced_reason.unwrap_or(HoldReleaseReason::LineCleared);
                    log_send_delivered(send, reason);
                    held.record_delivered(&send.id);
                    delete_send_row(ctx.db, send);
                    notify_hook_delivery(ctx.db, send);
                }
                position += 1;
            }
            Ok(Ok((Delivery::Held, _))) => {
                held_sessions.insert(session_id.to_owned());
                for rest in &ready.packed[position..] {
                    for index in rest {
                        let send = ready.parts[*index].send;
                        hold_send(ctx.hub, send, held, hold_reason(ctx, send));
                    }
                }
                return;
            }
            Ok(Err(error)) => {
                tracing::warn!(
                    "Merged send to session '{session_id}' failed: {error}; leaving it queued"
                );
                return;
            }
            Err(_) => {
                tracing::warn!("Merged send to session '{session_id}' panicked; leaving it queued");
                return;
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HoldReleaseReason {
    LineCleared,
    MaxHoldPassed,
}

impl HoldReleaseReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::LineCleared => "line_cleared",
            Self::MaxHoldPassed => "max_hold_passed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HoldDecision {
    Hold,
    /// The session has been unready past the fail limit: nothing is written.
    Fail,
    Deliver(HoldReleaseReason),
}

/// Fail the chunks from `position` on, consuming their rows: their session
/// never became ready, so none of them is written.
fn fail_remaining_chunks(
    ctx: &GroupCtx<'_>,
    ready: &PackedGroup<'_>,
    position: usize,
    held: &mut HeldTracker,
) {
    for rest in &ready.packed[position..] {
        for index in rest {
            let send = ready.parts[*index].send;
            readiness::fail_unready_send(ctx.db, send, ctx.now);
            held.record_delivered(&send.id);
            delete_send_row(ctx.db, send);
        }
    }
}

fn max_hold_exceeded(
    hub: &SessionHub,
    session_id: &str,
    max_hold_s: u64,
) -> Option<HoldReleaseReason> {
    if max_hold_s == 0 {
        return None;
    }
    let session = hub.get(session_id)?;
    let last = session.last_keystroke()?;
    if last.elapsed() >= Duration::from_secs(max_hold_s) {
        Some(HoldReleaseReason::MaxHoldPassed)
    } else {
        None
    }
}

fn log_send_held(send: &ScheduledPrompt, held: &mut HeldTracker, reason: &str) {
    if held.is_new_hold(&send.id) {
        tracing::info!(
            "Scheduled send '{}' held for session '{}': {}",
            send.id,
            send.target_session_id,
            reason
        );
    }
}

fn log_send_delivered(send: &ScheduledPrompt, reason: HoldReleaseReason) {
    tracing::info!(
        "Scheduled send '{}' delivered to session '{}': {}",
        send.id,
        send.target_session_id,
        reason.as_str()
    );
}

fn hold_decision_for_chunk(
    ready: &PackedGroup<'_>,
    hub: &SessionHub,
    session: &crate::sessions::HubSession,
    now: chrono::DateTime<chrono::Utc>,
    max_hold_s: u64,
) -> HoldDecision {
    let session_id = &ready.parts[0].send.target_session_id;
    // Every chunk waits for its session's CLI to be ready — drawn screen,
    // quiet output, no startup question — and never takes the forced path
    // below, which could land on a trust question. Once a chunk is written
    // the CLI echoes it and goes busy, so the rest of a merged group waits
    // for a later pass. An unready session that stays so past the fail limit
    // fails its sends instead.
    if !session.is_first_prompt_ready(now) {
        return if readiness::unready_overdue(session, now) {
            HoldDecision::Fail
        } else {
            HoldDecision::Hold
        };
    }
    // As above: the cap only forces delivery while composing, so an idle
    // session's delivery is logged as `line_cleared`.
    if session.user_is_composing() {
        if let Some(reason) = max_hold_exceeded(hub, session_id, max_hold_s) {
            return HoldDecision::Deliver(reason);
        }
        return HoldDecision::Hold;
    }
    HoldDecision::Deliver(HoldReleaseReason::LineCleared)
}

/// Deliver one due send and consume its schedule — unless the user is
/// typing, in which case the row is kept untouched for a later pass. A
/// failure — error or panic — is logged and never stops the loop or drops
/// the sends behind it.
fn deliver_one_send(
    ctx: &GroupCtx<'_>,
    send: &ScheduledPrompt,
    held: &mut HeldTracker,
    held_sessions: &mut HashSet<String>,
) {
    if held_sessions.contains(&send.target_session_id) {
        hold_send(ctx.hub, send, held, "session already held this pass");
        return;
    }
    match attempt_delivery(ctx, send) {
        Ok(Delivery::Delivered) => {
            held.record_delivered(&send.id);
            delete_send_row(ctx.db, send);
        }
        Ok(Delivery::Held) => {
            held_sessions.insert(send.target_session_id.clone());
            hold_send(ctx.hub, send, held, hold_reason(ctx, send));
        }
        Err(_) => {
            tracing::warn!(
                "Scheduled send '{}' delivery panicked; continuing with the rest",
                send.id
            );
            delete_send_row(ctx.db, send);
        }
    }
}

/// Run one delivery attempt, catching panics so one bad send never stops
/// the loop or drops the sends behind it.
fn attempt_delivery(ctx: &GroupCtx<'_>, send: &ScheduledPrompt) -> std::thread::Result<Delivery> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if is_target_alive(&send.target_session_id, ctx.live_session_ids) {
            deliver_live_scheduled_prompt(ctx, send)
        } else {
            preserve_dead_scheduled_prompt(ctx.db, send, ctx.now);
            Delivery::Delivered
        }
    }))
}

/// Delete a consumed schedule row, logging instead of failing.
fn delete_send_row(db: &Database, send: &ScheduledPrompt) {
    if let Err(e) = db.delete_scheduled_prompt(&send.id) {
        tracing::warn!("Failed to delete scheduled send '{}': {e}", send.id);
    }
}

/// Ids of the hub sessions a send can be delivered to: live agent and
/// terminal sessions (an exited child cannot take a prompt).
fn live_session_ids(hub: &SessionHub) -> Vec<String> {
    hub.list()
        .iter()
        .filter(|session| {
            matches!(session.kind, SessionKind::Agent | SessionKind::Terminal)
                && session.status() == SessionStatus::Running
        })
        .map(|session| session.id.clone())
        .collect()
}

/// Why a send is held: an unready session names its startup question when
/// one is on screen, otherwise the harness it still waits on; anything else
/// is the user typing.
fn hold_reason(ctx: &GroupCtx<'_>, send: &ScheduledPrompt) -> &'static str {
    match ctx.hub.get(&send.target_session_id) {
        Some(session) if !session.is_first_prompt_ready(ctx.now) => {
            readiness::not_ready_reason(&session)
        }
        _ => "user is typing",
    }
}

/// Deliver one due send to its live target session — unless the user is
/// typing there, in which case nothing is written and the send stays queued.
/// Returns whether the schedule row is consumed.
fn deliver_live_scheduled_prompt(ctx: &GroupCtx<'_>, send: &ScheduledPrompt) -> Delivery {
    let db = ctx.db;
    let hub = ctx.hub;
    let max_hold_s = ctx.max_hold_s;
    // Terminal targets always take the raw path, whatever the provenance
    // flag says: the text is written followed by the submit key. A shell
    // would run a stamped header as a command, so they are never stamped.
    let raw_target = terminal::is_raw_target(hub, send);
    // The text written to the session: header and body, or a raw send as typed.
    let text = if raw_target {
        send.prompt.clone()
    } else {
        delivery_header::delivered_text(&resolve_part(db, hub, send))
    };
    let Some(session) = hub.get(&send.target_session_id) else {
        return Delivery::Delivered;
    };
    // Nothing is written to a session whose CLI is not ready — drawn screen,
    // quiet output, no startup question — for any send. The send stays
    // queued, or fails once the session has stayed unready past the limit.
    if !session.is_first_prompt_ready(ctx.now) {
        if readiness::unready_overdue(&session, ctx.now) {
            return readiness::fail_unready_send(db, send, ctx.now);
        }
        return Delivery::Held;
    }
    // The cap only forces delivery while the session is actually composing:
    // an idle session takes the idle path below so its delivery is logged
    // as `line_cleared`, never `max_hold_passed`.
    if session.user_is_composing() {
        if let Some(reason) = max_hold_exceeded(hub, &send.target_session_id, max_hold_s) {
            let result = if raw_target {
                session.prompt_raw(&text)
            } else {
                session.prompt(&text)
            };
            match result {
                Ok(()) => {
                    ctx.escape.mark_written(&send.target_session_id);
                    log_send_delivered(send, reason);
                    notify_hook_delivery(db, send);
                    return Delivery::Delivered;
                }
                Err(e) => {
                    tracing::warn!("Scheduled send '{}' delivery failed: {e}", send.id);
                    send_notification(
                        "Scheduled send failed",
                        &format!("Could not deliver prompt: {e}"),
                        NotificationLevel::Error,
                    );
                    return Delivery::Delivered;
                }
            }
        }
    }
    let pre_escape = pre_escape::should_pre_escape(
        &session,
        ctx.escape.quiet_s(),
        ctx.now,
        &ctx.escape.pre_escaped(),
    );
    let result = if raw_target {
        session.prompt_raw_if_idle_with_pre_escape(&text, pre_escape)
    } else {
        session.prompt_if_idle_with_pre_escape(&text, pre_escape)
    };
    match result {
        Ok(Delivery::Delivered) => {
            ctx.escape.mark_written(&send.target_session_id);
            log_send_delivered(send, HoldReleaseReason::LineCleared);
            notify_hook_delivery(db, send);
            Delivery::Delivered
        }
        Ok(Delivery::Held) => Delivery::Held,
        Err(e) => {
            tracing::warn!("Scheduled send '{}' delivery failed: {e}", send.id);
            send_notification(
                "Scheduled send failed",
                &format!("Could not deliver prompt: {e}"),
                NotificationLevel::Error,
            );
            Delivery::Delivered
        }
    }
}

/// Keep a held send queued; after a minute of holding, tell the user once.
fn hold_send(hub: &SessionHub, send: &ScheduledPrompt, held: &mut HeldTracker, reason: &str) {
    log_send_held(send, held, reason);
    held.record_held(&send.id);
    let after = if reason == STARTUP_QUESTION_REASON {
        HELD_QUESTION_NOTIFY_AFTER
    } else {
        HELD_NOTIFY_AFTER
    };
    if held.held_overdue_after(&send.id, after) {
        let name = hub
            .get(&send.target_session_id)
            .map(|session| session.name())
            .unwrap_or_else(|| send.target_session_id.clone());
        send_notification(
            "Scheduled send held",
            &format!("Delivery held: {reason} in {name}"),
            NotificationLevel::Info,
        );
    }
}

/// Keep the prompt of a send whose target is gone recoverable, and tell the
/// operator it was not delivered.
fn preserve_dead_scheduled_prompt(
    db: &Database,
    send: &ScheduledPrompt,
    now: chrono::DateTime<chrono::Utc>,
) {
    tracing::warn!(
        "Scheduled send '{}': target session '{}' not found; prompt preserved for recall",
        send.id,
        send.target_session_id
    );
    insert_failed_send(db, send, now);
    send_notification(
        "Scheduled send: session not found",
        &format!(
            "Target session '{}' is no longer active. The prompt is preserved for recall.",
            send.target_session_id
        ),
        NotificationLevel::Warning,
    );
}

/// Record a failed send in the failed-sends list and as a recallable last
/// prompt, logging rather than failing when either write fails.
fn insert_failed_send(db: &Database, send: &ScheduledPrompt, now: chrono::DateTime<chrono::Utc>) {
    if let Err(e) = db.insert_failed_scheduled_prompt(
        &send.id,
        &send.prompt,
        &send.target_session_id,
        send.workdir.as_deref(),
        now,
        send.provenance.as_ref(),
    ) {
        tracing::warn!(
            "Failed to preserve failed scheduled send '{}': {e}",
            send.id
        );
    }
    record_failed_send_recall(db, send, now);
}

fn record_failed_send_recall(
    db: &Database,
    send: &ScheduledPrompt,
    now: chrono::DateTime<chrono::Utc>,
) {
    let Some(workdir) = send.workdir.as_deref() else {
        return;
    };
    let id = format!("lp-{}", uuid::Uuid::new_v4());
    if let Err(e) = db.insert_last_prompt(&id, workdir, &send.prompt, None, now) {
        tracing::warn!(
            "Failed to record last prompt for failed send '{}': {e}",
            send.id
        );
    }
}

fn display_name<'a>(resolved: Option<&'a str>, id: &'a str) -> &'a str {
    resolved
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| id.get(..8).unwrap_or(id))
}

pub(crate) fn hook_delivery_body(
    provenance: &ScheduledPromptProvenance,
    name: Option<&str>,
) -> String {
    format!(
        "{} · {}: message delivered to this session",
        display_name(name, &provenance.graph_id),
        provenance.event
    )
}

pub(crate) fn agent_trigger_delivery_body(
    provenance: &ScheduledPromptProvenance,
    name: Option<&str>,
) -> String {
    format!(
        "{} ({}): message delivered to this session",
        display_name(name, provenance.agent_id.as_deref().unwrap_or("")),
        provenance.trigger.as_deref().unwrap_or("trigger")
    )
}
