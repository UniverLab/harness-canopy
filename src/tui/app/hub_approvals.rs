//! State and data for the Hub (`F1`) Approvals tab: every pending approval of
//! every graph, polled off the UI thread on the slow refresh so the tab
//! count and the "approval waiting" toasts work with the hub closed.
//! Drawing lives in `tui/ui/dialogs/hub_approvals.rs`, keys and clicks in
//! `tui/event/hub_approvals.rs`.

use std::sync::mpsc;

use chrono::{DateTime, SecondsFormat, Utc};
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;

use super::types::App;
use crate::sessions::protocol::ToastNotification;
use crate::tui::app::dialog::graph_approval::{
    ApprovalDetail, GraphApprovalDecision, GraphApprovalDialog,
};
use crate::tui::app::dialog::graph_control::GraphActionMessage;
use crate::tui::mcp_client::{self, DaemonUnreachable};

/// Pending approvals requested from the daemon in one list call.
const LIST_LIMIT: u64 = 200;
const UNREACHABLE_TEXT: &str = "daemon unreachable; approvals cannot be listed";

/// One pending approval as the Approvals tab lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ApprovalItem {
    pub approval_id: String,
    pub graph_name: String,
    pub item_name: String,
    pub node_name: String,
    pub requested_at: DateTime<Utc>,
}

/// The Approvals tab's selection and last-rendered row rectangles (one per
/// listed approval, for mouse hit-testing; redrawn every frame).
#[derive(Debug, Clone, Default)]
pub(crate) struct ApprovalsTabState {
    pub selected: usize,
    pub row_rects: Vec<Rect>,
}

/// The outcome of one `approval get`, handed back to the UI thread.
pub(crate) struct ApprovalGet {
    pub item: ApprovalItem,
    pub decision: GraphApprovalDecision,
    pub result: Result<ApprovalDetail, String>,
}

/// Parse the `approval list` result: an object `{"approvals":[...]}`. Entries
/// missing `approval_id`, `graph_name` or a parseable `requested_at` are
/// skipped. `None` when the result is not that object.
pub(crate) fn parse_approvals(value: &serde_json::Value) -> Option<Vec<ApprovalItem>> {
    let entries = value.get("approvals")?.as_array()?;
    Some(entries.iter().filter_map(parse_approval_item).collect())
}

fn parse_approval_item(entry: &serde_json::Value) -> Option<ApprovalItem> {
    let approval_id = entry.get("approval_id")?.as_str()?.to_string();
    let graph_name = entry.get("graph_name")?.as_str()?.to_string();
    let requested_at = entry.get("requested_at")?.as_str()?;
    let requested_at = DateTime::parse_from_rfc3339(requested_at)
        .ok()?
        .with_timezone(&Utc);
    let text = |key: &str| entry.get(key).and_then(|v| v.as_str()).map(str::to_string);
    let item_name = text("idea_title")
        .or_else(|| text("spec_name"))
        .unwrap_or_else(|| "(unnamed)".to_string());
    Some(ApprovalItem {
        approval_id,
        graph_name,
        item_name,
        node_name: text("node_name").unwrap_or_default(),
        requested_at,
    })
}

/// Call `approval list` (every graph) and parse it. Errors are the status
/// line the tab shows.
pub(crate) fn fetch_approvals(port: &str) -> Result<Vec<ApprovalItem>, String> {
    let args = serde_json::json!({"action": "list", "status": "pending", "limit": LIST_LIMIT});
    let outcome =
        mcp_client::call_daemon_tool(port, "approval", &args).map_err(|err| list_error(&err))?;
    if outcome.is_error {
        return Err(format!("approvals could not be listed: {}", outcome.text));
    }
    let value: serde_json::Value = serde_json::from_str(&outcome.text)
        .map_err(|err| format!("approvals could not be listed: {err}"))?;
    parse_approvals(&value)
        .ok_or_else(|| "approvals could not be listed: unexpected response".to_string())
}

/// The status line for a failed list call.
pub(crate) fn list_error(err: &anyhow::Error) -> String {
    if err.downcast_ref::<DaemonUnreachable>().is_some() {
        UNREACHABLE_TEXT.to_string()
    } else {
        format!("approvals could not be listed: {err:#}")
    }
}

/// `approval get` for one item and parse its prompt and artifacts.
fn fetch_approval_detail(port: &str, approval_id: &str) -> Result<ApprovalDetail, String> {
    let args = serde_json::json!({"action": "get", "approval_id": approval_id});
    let outcome =
        mcp_client::call_daemon_tool(port, "approval", &args).map_err(|err| format!("{err:#}"))?;
    if outcome.is_error {
        return Err(outcome.text);
    }
    let value: serde_json::Value =
        serde_json::from_str(&outcome.text).map_err(|err| err.to_string())?;
    let prompt = value
        .get("prompt")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let artifacts = value
        .get("artifacts")
        .and_then(|v| v.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Ok(ApprovalDetail { prompt, artifacts })
}

/// The age column: `now` under a minute (or for a future time), then `<m>m`,
/// `<h>h` and `<d>d`, floored.
pub(crate) fn age_label(requested_at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = (now - requested_at).num_seconds();
    if secs < 60 {
        return "now".to_string();
    }
    let mins = secs / 60;
    if mins < 60 {
        return format!("{mins}m");
    }
    let hours = mins / 60;
    if hours < 24 {
        return format!("{hours}h");
    }
    format!("{}d", hours / 24)
}

/// The hub tab bar label: `Approvals (<n>)` while anything is pending.
pub(crate) fn approvals_tab_label(count: usize) -> String {
    if count > 0 {
        format!("Approvals ({count})")
    } else {
        "Approvals".to_string()
    }
}

/// The decision an Approvals-tab key opens: `Enter` and `a` approve, `R`
/// rejects. `None` for every other key.
pub(crate) fn decision_for_key(code: KeyCode) -> Option<GraphApprovalDecision> {
    match code {
        KeyCode::Enter | KeyCode::Char('a') => Some(GraphApprovalDecision::Approve),
        KeyCode::Char('R') => Some(GraphApprovalDecision::Reject),
        _ => None,
    }
}

/// The toast title for one newly arrived approval.
pub(crate) fn approval_toast_message(item: &ApprovalItem) -> String {
    format!("Approval waiting: {} · {}", item.graph_name, item.item_name)
}

impl App {
    /// Ask for a fresh approvals list. A fetch already in flight is marked
    /// stale and repeated when it lands, so a decision always re-lists.
    /// A no-op under `cfg(test)`, which never touches a daemon.
    pub(crate) fn refresh_approvals(&mut self) {
        if cfg!(test) {
            return;
        }
        if self.approvals_rx.is_some() {
            self.approvals_stale = true;
            return;
        }
        self.spawn_approvals_fetch();
    }

    fn spawn_approvals_fetch(&mut self) {
        let port = self.daemon_port();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(fetch_approvals(&port));
        });
        self.approvals_rx = Some(rx);
        self.approvals_stale = false;
    }

    /// Apply a finished list fetch, if any, and show its toasts. Never blocks.
    pub(crate) fn poll_approvals(&mut self) {
        if cfg!(test) {
            return;
        }
        let Some(rx) = self.approvals_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(items)) => {
                let messages = self.apply_loaded_approvals(items);
                self.push_approval_toasts(messages);
            }
            Ok(Err(error)) => self.approvals_error = Some(error),
            Err(mpsc::TryRecvError::Empty) => {
                self.approvals_rx = Some(rx);
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => {}
        }
        if self.approvals_stale {
            self.spawn_approvals_fetch();
        }
    }

    /// Store a loaded list and clear the error line. Returns the toast
    /// messages: on the first load one `<n> approvals waiting` (none when
    /// n is 0) and every id marked seen; on later loads one message per id
    /// not seen before, which is then marked seen.
    pub(crate) fn apply_loaded_approvals(&mut self, items: Vec<ApprovalItem>) -> Vec<String> {
        self.approvals_error = None;
        let mut messages = Vec::new();
        if self.approvals_seen_init {
            for item in &items {
                if self.approvals_seen.insert(item.approval_id.clone()) {
                    messages.push(approval_toast_message(item));
                }
            }
        } else {
            self.approvals_seen_init = true;
            self.approvals_seen
                .extend(items.iter().map(|item| item.approval_id.clone()));
            if !items.is_empty() {
                messages.push(format!("{} approvals waiting", items.len()));
            }
        }
        self.approvals = items;
        let last = self.approvals.len().saturating_sub(1);
        self.hub.approvals.selected = self.hub.approvals.selected.min(last);
        messages
    }

    /// Show each message as a toast with no snooze (the toast ids are unique).
    pub(crate) fn push_approval_toasts(&mut self, messages: Vec<String>) {
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        for title in messages {
            self.toast_seq += 1;
            let event_id = format!("approval-{}", self.toast_seq);
            self.toast.push(ToastNotification {
                id: event_id.clone(),
                event_id,
                title,
                body: String::new(),
                event_at: now.clone(),
                snooze_minutes: 0,
            });
        }
    }

    /// Move the Approvals selection by one row, clamped (no wrap).
    pub(crate) fn move_approvals_selection(&mut self, forward: bool) {
        let last = self.approvals.len().saturating_sub(1);
        let current = self.hub.approvals.selected;
        self.hub.approvals.selected = if forward {
            (current + 1).min(last)
        } else {
            current.saturating_sub(1)
        };
    }

    /// Read the selected approval (`get`) off the UI thread; the decision
    /// dialog opens with `decision` focused once it lands.
    pub(crate) fn open_selected_approval(&mut self, decision: GraphApprovalDecision) {
        let Some(item) = self.approvals.get(self.hub.approvals.selected).cloned() else {
            return;
        };
        let port = self.daemon_port();
        let (tx, rx) = mpsc::channel();
        let approval_id = item.approval_id.clone();
        std::thread::spawn(move || {
            let result = fetch_approval_detail(&port, &approval_id);
            let _ = tx.send(ApprovalGet {
                item,
                decision,
                result,
            });
        });
        self.approval_get_rx = Some(rx);
    }

    /// Apply a finished `approval get`: open the dialog, or show the error in
    /// the graph action banner. Never blocks. True when an outcome landed.
    pub(crate) fn poll_approval_get(&mut self) -> bool {
        let Some(rx) = self.approval_get_rx.take() else {
            return false;
        };
        match rx.try_recv() {
            Ok(get) => {
                match get.result {
                    Ok(detail) => {
                        self.graph_approval_dialog = Some(GraphApprovalDialog::from_approval(
                            &get.item,
                            detail,
                            get.decision,
                        ));
                    }
                    Err(error) => self.set_approval_read_error(&error),
                }
                true
            }
            Err(mpsc::TryRecvError::Empty) => {
                self.approval_get_rx = Some(rx);
                false
            }
            Err(mpsc::TryRecvError::Disconnected) => false,
        }
    }

    fn set_approval_read_error(&mut self, error: &str) {
        self.graph_action_message = Some(GraphActionMessage {
            is_error: true,
            text: format!("approval could not be read: {error}"),
        });
        self.graph_action_message_at = std::time::Instant::now();
    }
}
