//! Notification service — centralized notification dispatch.
//!
//! Provides a clean abstraction for sending notifications from both
//! daemon (background tasks) and TUI (interactive agents).

/// The body of a failed, blocked or approval-required notification: the
/// status word, then " · " and `name` when there is one. An empty name
/// counts as absent, so a body never starts or ends with a separator.
pub fn outcome_body(status: &str, name: Option<&str>) -> String {
    match name.filter(|name| !name.is_empty()) {
        Some(name) => format!("{status} · {name}"),
        None => status.to_string(),
    }
}

/// How a graph run reached a terminal state, for [`NotificationService::notify_graph_finished`].
pub enum GraphFinishOutcome<'a> {
    /// Every spec in the run reached `completed`.
    Completed {
        done: usize,
        total: usize,
        /// Whether this run's `on_completed` hook (N2) was launched right
        /// after this notification — surfaced in the notification body so a
        /// human watching it knows a post-completion agent is now running.
        hook_launched: bool,
    },
    /// A spec failed and the graph has no more retries/routes to take.
    /// `spec_name` is the spec name, else the node name, `None` if neither.
    Failed { spec_name: Option<&'a str> },
    /// A node reported a blocker needing human intervention; the graph paused.
    /// `node_name` is the blocked node's name, `None` if unknown. The blocker
    /// text is not part of the notification; it stays in the activity log.
    Blocked { node_name: Option<&'a str> },
}

/// Notification service for sending cross-platform desktop notifications.
pub trait NotificationService: Send + Sync {
    /// Send a notification about a completing background task.
    fn notify_task_completed(&self, task_id: &str, success: bool, exit_code: Option<i32>);

    /// Send a notification about a failed background task.
    fn notify_task_failed(&self, task_id: &str, exit_code: i32, error_msg: &str);

    /// Send a notification about a completed watcher trigger.
    #[allow(dead_code)]
    fn notify_watcher_triggered(&self, watcher_id: &str, path: &str, event: &str);

    /// Send a notification about an interactive agent failure.
    fn notify_agent_failed(&self, agent_id: &str, cli: &str, exit_code: i32, output: &str);

    /// Send a notification when a graph run actually begins executing.
    ///
    /// `resumed` distinguishes a fresh launch ("Started") from picking up
    /// where a prior run left off ("Resumed") — a reset+rerun or an autorun
    /// resume shouldn't read as the graph starting from scratch again.
    /// `first_pending` names the spec this dispatch will work first, when
    /// known.
    fn notify_graph_started(
        &self,
        graph_name: &str,
        spec_count: usize,
        resumed: bool,
        first_pending: Option<&str>,
    );

    /// Send a notification each time a spec within a graph reaches `completed`.
    /// `next_pending` names the spec that will run next (if any), so the toast
    /// says both what just finished and what's coming.
    fn notify_spec_completed(
        &self,
        graph_name: &str,
        spec_name: &str,
        done: usize,
        total: usize,
        next_pending: Option<&str>,
    );

    /// Send a notification when a graph run reaches a terminal state
    /// (completed, failed, or blocked).
    fn notify_graph_finished(&self, graph_name: &str, outcome: GraphFinishOutcome<'_>);

    /// Send a notification when a graph's `on_completed` hook (N2) fails —
    /// a bad platform/CLI config, a non-zero exit, or a timeout. Never sent
    /// for the graph run itself (that already finished successfully by the
    /// time the hook runs); this is purely about the hook's own outcome.
    fn notify_graph_completion_hook_failed(&self, graph_name: &str, error: &str);

    fn notify_announcement(&self, title: &str, body: &str);
}

use crate::domain::notification::{send_notification, NotificationLevel};

/// Default notification service implementation using domain notification module.
///
/// The OS already labels every notification as "Canopy" (app name on Linux,
/// AUMID on WSL), so the title carries the *subject* (task/agent/watcher) and
/// the body the outcome. Severity drives a native themed icon on Linux.
#[derive(Debug, Default)]
pub struct DefaultNotificationService;

impl NotificationService for DefaultNotificationService {
    fn notify_task_completed(&self, task_id: &str, success: bool, exit_code: Option<i32>) {
        let (body, level) = if success {
            ("Task completed".to_string(), NotificationLevel::Success)
        } else if let Some(code) = exit_code {
            (
                format!("Finished with exit code {code}"),
                NotificationLevel::Warning,
            )
        } else {
            (
                "Finished with errors".to_string(),
                NotificationLevel::Warning,
            )
        };
        send_notification(task_id, &body, level);
    }

    fn notify_task_failed(&self, task_id: &str, exit_code: i32, error_msg: &str) {
        let body = if error_msg.is_empty() {
            format!("Failed · exit {exit_code}")
        } else {
            format!("Failed · exit {exit_code}\n{error_msg}")
        };
        send_notification(task_id, &body, NotificationLevel::Error);
    }

    fn notify_watcher_triggered(&self, watcher_id: &str, path: &str, event: &str) {
        let body = format!("{event} · {path}");
        send_notification(watcher_id, &body, NotificationLevel::Info);
    }

    fn notify_agent_failed(&self, agent_id: &str, cli: &str, exit_code: i32, output: &str) {
        let body = if output.is_empty() {
            format!("{cli} stopped · exit {exit_code}")
        } else {
            format!("{cli} stopped · exit {exit_code}\n{output}")
        };
        send_notification(agent_id, &body, NotificationLevel::Error);
    }

    fn notify_graph_started(
        &self,
        graph_name: &str,
        spec_count: usize,
        resumed: bool,
        first_pending: Option<&str>,
    ) {
        let verb = if resumed { "Resumed" } else { "Started" };
        let next = first_pending
            .map(|name| format!(" · next: {name}"))
            .unwrap_or_default();
        let body = format!("{verb} · {spec_count} specs{next}");
        send_notification(graph_name, &body, NotificationLevel::Info);
    }

    fn notify_spec_completed(
        &self,
        graph_name: &str,
        spec_name: &str,
        done: usize,
        total: usize,
        next_pending: Option<&str>,
    ) {
        let next = next_pending
            .map(|name| format!(" · next: {name}"))
            .unwrap_or_default();
        let body = format!("{spec_name} ✓ · {done}/{total}{next}");
        send_notification(graph_name, &body, NotificationLevel::Success);
    }

    fn notify_graph_finished(&self, graph_name: &str, outcome: GraphFinishOutcome<'_>) {
        let (body, level) = match outcome {
            GraphFinishOutcome::Completed {
                done,
                total,
                hook_launched,
            } => {
                let hook_note = if hook_launched {
                    " · post-completion hook launched"
                } else {
                    ""
                };
                (
                    format!("Completed · {done}/{total}{hook_note}"),
                    NotificationLevel::Success,
                )
            }
            GraphFinishOutcome::Failed { spec_name } => {
                (outcome_body("Failed", spec_name), NotificationLevel::Error)
            }
            GraphFinishOutcome::Blocked { node_name } => (
                outcome_body("Blocked", node_name),
                NotificationLevel::Warning,
            ),
        };
        send_notification(graph_name, &body, level);
    }

    fn notify_graph_completion_hook_failed(&self, graph_name: &str, error: &str) {
        send_notification(
            graph_name,
            &format!("Post-completion hook failed · {error}"),
            NotificationLevel::Warning,
        );
    }

    fn notify_announcement(&self, title: &str, body: &str) {
        send_notification(title, body, NotificationLevel::Info);
    }
}
