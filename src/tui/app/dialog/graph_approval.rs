//! Interactive Approval Review modal state and key handling for graphs
//! parked in `awaiting_approval` (`a` to open with Approve focused, `R` with
//! Reject focused). Dispatches `graph_control` `approve` / `reject` through
//! `App::dispatch_graph_action` — never mutating the database directly.

use std::cell::Cell;

use chrono::{DateTime, Utc};
use ratatui::crossterm::event::{KeyCode, KeyModifiers};

use crate::db::graphs::PendingApproval;
use crate::tui::app::dialog::graph_control::{
    available_graph_actions, GraphActionMessage, GraphControlAction,
};
use crate::tui::app::hub_approvals::ApprovalItem;
use crate::tui::app::types::App;

/// Decision selected in [`GraphApprovalDialog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GraphApprovalDecision {
    Approve,
    Reject,
}

/// The prompt and artifacts of one approval, as `approval get` returns them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ApprovalDetail {
    pub prompt: String,
    pub artifacts: Vec<String>,
}

/// Modal state for reviewing and deciding a graph's pending approval gate.
#[derive(Debug, Clone)]
pub(crate) struct GraphApprovalDialog {
    /// Set when the dialog decides a global-queue approval through the
    /// `approval` tool (the Approvals hub tab); `None` for a graph's own gate,
    /// decided through `graph_control`.
    pub approval_id: Option<String>,
    pub graph_id: String,
    pub graph_name: String,
    pub node_name: String,
    pub prompt: String,
    pub artifacts: Vec<String>,
    pub requested_at: DateTime<Utc>,
    pub decision: GraphApprovalDecision,
    pub comment: String,
    pub scroll_offset: usize,
    /// Maximum scroll of the last rendered body frame, stored by the
    /// renderer (which receives `&App`): `scroll_by` clamps to it so the
    /// offset never runs past the end of the body.
    pub view_max_scroll: Cell<usize>,
    /// Lines moved by one PageUp/PageDown: the last rendered body
    /// viewport height minus one, stored by the renderer.
    pub view_page: Cell<usize>,
}

impl GraphApprovalDialog {
    /// Construct a review dialog from a selected graph and its [`PendingApproval`].
    pub(crate) fn from_pending(
        graph_id: String,
        graph_name: String,
        pending: PendingApproval,
        decision: GraphApprovalDecision,
    ) -> Self {
        Self {
            approval_id: None,
            graph_id,
            graph_name,
            node_name: pending.node_name,
            prompt: pending.prompt,
            artifacts: pending.artifacts,
            requested_at: pending.requested_at,
            decision,
            comment: String::new(),
            scroll_offset: 0,
            view_max_scroll: Cell::new(0),
            view_page: Cell::new(1),
        }
    }

    /// Construct a review dialog for one global-queue approval from the
    /// Approvals tab. Its `approval_id` routes the decision to the `approval`
    /// tool.
    pub(crate) fn from_approval(
        item: &ApprovalItem,
        detail: ApprovalDetail,
        decision: GraphApprovalDecision,
    ) -> Self {
        Self {
            approval_id: Some(item.approval_id.clone()),
            graph_id: String::new(),
            graph_name: item.graph_name.clone(),
            node_name: item.node_name.clone(),
            prompt: detail.prompt,
            artifacts: detail.artifacts,
            requested_at: item.requested_at,
            decision,
            comment: String::new(),
            scroll_offset: 0,
            view_max_scroll: Cell::new(0),
            view_page: Cell::new(1),
        }
    }

    /// Toggle the active decision between `Approve` and `Reject`.
    pub(crate) fn toggle_decision(&mut self) {
        self.decision = match self.decision {
            GraphApprovalDecision::Approve => GraphApprovalDecision::Reject,
            GraphApprovalDecision::Reject => GraphApprovalDecision::Approve,
        };
    }

    /// Scroll the body viewport by `delta` lines, clamped to the maximum
    /// scroll of the last rendered frame so the offset never runs past
    /// the end of the body.
    pub(crate) fn scroll_by(&mut self, delta: isize) {
        let max = self.view_max_scroll.get();
        if delta < 0 {
            self.scroll_offset = self
                .scroll_offset
                .saturating_sub(delta.unsigned_abs())
                .min(max);
        } else {
            self.scroll_offset = self.scroll_offset.saturating_add(delta as usize).min(max);
        }
    }

    /// Build the MCP arguments for the chosen decision and optional non-empty
    /// comment: the `approval` payload when `approval_id` is set, else the
    /// `graph_control` payload.
    pub(crate) fn approval_arguments(&self) -> serde_json::Value {
        let action = match self.decision {
            GraphApprovalDecision::Approve => "approve",
            GraphApprovalDecision::Reject => "reject",
        };
        let trimmed = self.comment.trim();
        if let Some(approval_id) = &self.approval_id {
            let mut args = serde_json::json!({
                "action": action,
                "approval_id": approval_id,
            });
            if !trimmed.is_empty() {
                args["comment"] = serde_json::json!(trimmed);
            }
            return args;
        }
        if trimmed.is_empty() {
            serde_json::json!({
                "action": action,
                "graph_id": self.graph_id,
            })
        } else {
            serde_json::json!({
                "action": action,
                "graph_id": self.graph_id,
                "comment": trimmed,
            })
        }
    }

    /// Handle a single key event inside the open dialog. Returns `Some(true)`
    /// when the user confirmed submission, `Some(false)` when they cancelled,
    /// and `None` when the dialog stays open.
    pub(crate) fn handle_key(&mut self, code: KeyCode, modifiers: KeyModifiers) -> Option<bool> {
        match code {
            KeyCode::Esc => Some(false),
            KeyCode::Enter => Some(true),
            KeyCode::Tab | KeyCode::BackTab => {
                self.toggle_decision();
                None
            }
            KeyCode::Up => {
                self.scroll_by(-1);
                None
            }
            KeyCode::Down => {
                self.scroll_by(1);
                None
            }
            KeyCode::PageUp => {
                self.scroll_by(-(self.view_page.get().max(1) as isize));
                None
            }
            KeyCode::PageDown => {
                self.scroll_by(self.view_page.get().max(1) as isize);
                None
            }
            KeyCode::Home => {
                if self.comment.is_empty() {
                    self.scroll_offset = 0;
                }
                None
            }
            KeyCode::End => {
                if self.comment.is_empty() {
                    self.scroll_offset = self.view_max_scroll.get();
                }
                None
            }
            KeyCode::Backspace => {
                self.comment.pop();
                None
            }
            KeyCode::Char(c)
                if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.comment.push(c);
                None
            }
            _ => None,
        }
    }
}

impl App {
    /// Open the Approval Review dialog for the selected `awaiting_approval`
    /// graph (`a` for Approve, `R` for Reject). A no-op in every other status.
    /// Sets an inline error banner via `graph_action_message` if no pending
    /// approval row exists or reading fails.
    pub fn open_graph_approval_dialog(&mut self, decision: GraphApprovalDecision) {
        let Some(lp) = self.actionable_selected_graph() else {
            return;
        };
        let required = match decision {
            GraphApprovalDecision::Approve => GraphControlAction::Approve,
            GraphApprovalDecision::Reject => GraphControlAction::Reject,
        };
        if !available_graph_actions(lp.status).contains(&required) {
            return;
        }
        let graph_id = lp.id.clone();
        let graph_name = lp.name.clone();
        match self.db.pending_approval_for_graph(&graph_id) {
            Ok(Some(pending)) => {
                self.graph_approval_dialog = Some(GraphApprovalDialog::from_pending(
                    graph_id, graph_name, pending, decision,
                ));
            }
            Ok(None) => {
                self.set_approval_error(format!(
                    "Graph '{graph_name}' is awaiting approval but has no pending approval run."
                ));
            }
            Err(err) => {
                self.set_approval_error(format!("Failed to load pending approval: {err}"));
            }
        }
    }

    fn set_approval_error(&mut self, text: String) {
        self.graph_action_message = Some(GraphActionMessage {
            is_error: true,
            text,
        });
        self.graph_action_message_at = std::time::Instant::now();
    }

    /// Close the Approval Review dialog without mutating graph state.
    pub fn close_graph_approval_dialog(&mut self) {
        self.graph_approval_dialog = None;
    }

    /// Submit the Approval Review decision on a background thread and close the
    /// dialog: via the `approval` tool for an Approvals-tab item, else via
    /// `graph_control` for a graph's own gate.
    pub fn submit_graph_approval_dialog(&mut self) {
        if self.graph_action_pending {
            self.set_approval_error(
                "A graph action is still in progress. Review remains open; try again shortly."
                    .to_string(),
            );
            return;
        }
        let Some(dialog) = self.graph_approval_dialog.take() else {
            return;
        };
        let tool = if dialog.approval_id.is_some() {
            "approval"
        } else {
            "graph_control"
        };
        let args = dialog.approval_arguments();
        self.dispatch_graph_action(tool, args);
    }

    /// Route one key event into the open Approval Review dialog.
    pub fn handle_graph_approval_dialog_key(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        let outcome = self
            .graph_approval_dialog
            .as_mut()
            .and_then(|dialog| dialog.handle_key(code, modifiers));
        match outcome {
            Some(true) => self.submit_graph_approval_dialog(),
            Some(false) => self.close_graph_approval_dialog(),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_pending() -> PendingApproval {
        PendingApproval {
            run_id: "run-1".to_string(),
            node_id: "node-1".to_string(),
            node_name: "Human Gate".to_string(),
            spec_id: "spec-1".to_string(),
            prompt: "Line 1\nLine 2\nLine 3".to_string(),
            artifacts: vec!["report.md".to_string(), "diff.patch".to_string()],
            requested_at: Utc::now(),
        }
    }

    #[test]
    fn tab_toggles_decision_between_approve_and_reject() {
        let mut dialog = GraphApprovalDialog::from_pending(
            "g1".into(),
            "Deploy".into(),
            sample_pending(),
            GraphApprovalDecision::Approve,
        );
        assert_eq!(dialog.decision, GraphApprovalDecision::Approve);

        assert_eq!(dialog.handle_key(KeyCode::Tab, KeyModifiers::NONE), None);
        assert_eq!(dialog.decision, GraphApprovalDecision::Reject);

        assert_eq!(
            dialog.handle_key(KeyCode::BackTab, KeyModifiers::SHIFT),
            None
        );
        assert_eq!(dialog.decision, GraphApprovalDecision::Approve);
    }

    #[test]
    fn typing_and_backspace_edit_comment_and_build_arguments() {
        let mut dialog = GraphApprovalDialog::from_pending(
            "g1".into(),
            "Deploy".into(),
            sample_pending(),
            GraphApprovalDecision::Reject,
        );
        assert_eq!(
            dialog.approval_arguments(),
            serde_json::json!({"action": "reject", "graph_id": "g1"})
        );

        for c in ['l', 'g', 't', 'm'] {
            dialog.handle_key(KeyCode::Char(c), KeyModifiers::NONE);
        }
        dialog.handle_key(KeyCode::Backspace, KeyModifiers::NONE);
        assert_eq!(dialog.comment, "lgt");
        assert_eq!(
            dialog.approval_arguments(),
            serde_json::json!({"action": "reject", "graph_id": "g1", "comment": "lgt"})
        );

        // Blank comment omits the field.
        dialog.comment = "   ".to_string();
        assert_eq!(
            dialog.approval_arguments(),
            serde_json::json!({"action": "reject", "graph_id": "g1"})
        );
    }

    #[test]
    fn scroll_keys_update_scroll_offset_without_underflow() {
        let mut dialog = GraphApprovalDialog::from_pending(
            "g1".into(),
            "Deploy".into(),
            sample_pending(),
            GraphApprovalDecision::Approve,
        );
        dialog.view_max_scroll.set(20);
        dialog.view_page.set(5);
        assert_eq!(dialog.scroll_offset, 0);

        dialog.handle_key(KeyCode::Up, KeyModifiers::NONE);
        assert_eq!(dialog.scroll_offset, 0);

        dialog.handle_key(KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(dialog.scroll_offset, 1);

        dialog.handle_key(KeyCode::PageDown, KeyModifiers::NONE);
        assert_eq!(dialog.scroll_offset, 6);

        dialog.handle_key(KeyCode::PageUp, KeyModifiers::NONE);
        assert_eq!(dialog.scroll_offset, 1);
    }

    #[test]
    fn scroll_by_never_exceeds_view_max_scroll() {
        let mut dialog = GraphApprovalDialog::from_pending(
            "g1".into(),
            "Deploy".into(),
            sample_pending(),
            GraphApprovalDecision::Approve,
        );
        dialog.view_max_scroll.set(3);
        dialog.view_page.set(10);

        for _ in 0..10 {
            dialog.handle_key(KeyCode::Down, KeyModifiers::NONE);
        }
        assert_eq!(dialog.scroll_offset, 3);

        dialog.handle_key(KeyCode::PageDown, KeyModifiers::NONE);
        assert_eq!(dialog.scroll_offset, 3);

        // Up after many Downs moves one line.
        dialog.handle_key(KeyCode::Up, KeyModifiers::NONE);
        assert_eq!(dialog.scroll_offset, 2);
    }

    #[test]
    fn home_and_end_jump_only_with_empty_comment() {
        let mut dialog = GraphApprovalDialog::from_pending(
            "g1".into(),
            "Deploy".into(),
            sample_pending(),
            GraphApprovalDecision::Approve,
        );
        dialog.view_max_scroll.set(9);
        dialog.scroll_offset = 4;

        dialog.handle_key(KeyCode::Home, KeyModifiers::NONE);
        assert_eq!(dialog.scroll_offset, 0);

        dialog.handle_key(KeyCode::End, KeyModifiers::NONE);
        assert_eq!(dialog.scroll_offset, 9);

        dialog.comment = "typing".to_string();
        dialog.handle_key(KeyCode::Home, KeyModifiers::NONE);
        assert_eq!(dialog.scroll_offset, 9);
        dialog.handle_key(KeyCode::End, KeyModifiers::NONE);
        assert_eq!(dialog.scroll_offset, 9);
        assert_eq!(dialog.comment, "typing");
    }

    #[test]
    fn enter_confirms_and_esc_cancels() {
        let mut dialog = GraphApprovalDialog::from_pending(
            "g1".into(),
            "Deploy".into(),
            sample_pending(),
            GraphApprovalDecision::Approve,
        );
        assert_eq!(
            dialog.handle_key(KeyCode::Enter, KeyModifiers::NONE),
            Some(true)
        );
        assert_eq!(
            dialog.handle_key(KeyCode::Esc, KeyModifiers::NONE),
            Some(false)
        );
    }

    #[test]
    fn submit_keeps_dialog_open_while_another_graph_action_is_pending() {
        let path = crate::test_support::temp_db_path();
        let db = std::sync::Arc::new(crate::db::Database::new(&path).unwrap());
        let data_dir = tempfile::tempdir().unwrap();
        let mut app = App::new(
            db,
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .unwrap();
        app.graph_approval_dialog = Some(GraphApprovalDialog::from_pending(
            "g1".into(),
            "Deploy".into(),
            sample_pending(),
            GraphApprovalDecision::Approve,
        ));
        app.graph_action_pending = true;

        app.submit_graph_approval_dialog();

        assert!(app.graph_approval_dialog.is_some());
        assert!(app.graph_action_message.as_ref().is_some_and(|message| {
            message.is_error && message.text.contains("still in progress")
        }));
    }
}
