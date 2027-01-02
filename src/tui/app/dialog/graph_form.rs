//! `GraphFormDialog` — state and logic for creating/editing a graph's
//! metadata and trigger from the TUI.
//!
//! Saving goes through the daemon's MCP `graph_edit`/`graph_edit` tools
//! (via [`crate::tui::mcp_client`]) instead of writing the DB directly: the
//! daemon owns the live trigger wiring (waking the cron scheduler, starting
//! and stopping file watchers), so a direct DB write would leave a watch
//! graph without a running watcher until the daemon restarts.

use anyhow::Result;

use crate::application::ports::StateRepository;
use crate::daemon::handler::{build_graph_trigger, validate_absolute_dir, validate_non_empty};
use crate::daemon::params::GraphTriggerParams;
use crate::domain::graphs::{ApprovalMode, Graph};
use crate::domain::models::Trigger;
use crate::tui::app::types::{App, Focus};
use crate::tui::mcp_client;

/// Trigger choice inside the graph form.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GraphTriggerChoice {
    Manual,
    Cron,
    Watch,
}

impl GraphTriggerChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Cron => "cron",
            Self::Watch => "watch",
        }
    }

    fn cycled(self, forward: bool) -> Self {
        match (self, forward) {
            (Self::Manual, true) | (Self::Watch, false) => Self::Cron,
            (Self::Cron, true) | (Self::Manual, false) => Self::Watch,
            (Self::Watch, true) | (Self::Cron, false) => Self::Manual,
        }
    }
}

/// Field indices for keyboard focus inside the form.
pub const FIELD_NAME: usize = 0;
pub const FIELD_DESCRIPTION: usize = 1;
pub const FIELD_WORKDIR: usize = 2;
pub const FIELD_TRIGGER_KIND: usize = 3;
/// Cron expression or watch path, depending on the trigger choice.
pub const FIELD_TRIGGER_VALUE: usize = 4;

/// Index of the approval-mode toggle: right after the trigger fields, so it
/// is 4 for a manual graph (no trigger value) and 5 for cron and watch.
pub const FIELD_APPROVAL_MODE_MANUAL: usize = 4;
pub const FIELD_APPROVAL_MODE_TRIGGERED: usize = 5;

/// State for the graph create/edit dialog.
pub struct GraphFormDialog {
    /// When `Some(id)`, the dialog is in edit mode for an existing graph.
    pub edit_id: Option<String>,
    pub name: String,
    pub description: String,
    pub workdir: String,
    pub trigger_choice: GraphTriggerChoice,
    pub cron_expr: String,
    pub watch_path: String,
    /// Watch events sent with a watch trigger. Not editable in the form
    /// (mirrors the agent dialog); preserved from the graph when editing.
    pub watch_events: Vec<String>,
    /// Watch debounce/recursive are not exposed in the form either; they are
    /// carried through so editing a watch graph does not reset them.
    pub watch_debounce: Option<u64>,
    pub watch_recursive: Option<bool>,
    /// Approval-node behaviour: `gate` parks the whole graph, `queue` parks
    /// only the item that reaches an approval node.
    pub approval_mode: ApprovalMode,
    pub field: usize,
    /// Validation or daemon error shown inside the dialog.
    pub error: Option<String>,
    pub prev_focus: Option<Focus>,
}

impl GraphFormDialog {
    pub fn new(start_dir: Option<&str>) -> Self {
        let workdir = start_dir.map(str::to_string).unwrap_or_else(|| {
            std::env::current_dir()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default()
        });
        Self {
            edit_id: None,
            name: String::new(),
            description: String::new(),
            watch_path: workdir.clone(),
            workdir,
            trigger_choice: GraphTriggerChoice::Manual,
            cron_expr: "0 9 * * *".to_string(),
            watch_events: vec!["create".to_string(), "modify".to_string()],
            watch_debounce: None,
            watch_recursive: None,
            approval_mode: ApprovalMode::Gate,
            field: FIELD_NAME,
            error: None,
            prev_focus: None,
        }
    }

    /// Prefill the form from an existing graph (edit mode).
    pub fn for_graph(lp: &Graph) -> Self {
        let mut dialog = Self::new(Some(&lp.workdir));
        dialog.edit_id = Some(lp.id.clone());
        dialog.approval_mode = lp.approval_mode;
        dialog.name = lp.name.clone();
        dialog.description = lp.description.clone().unwrap_or_default();
        match &lp.trigger {
            Some(Trigger::Cron { schedule_expr }) => {
                dialog.trigger_choice = GraphTriggerChoice::Cron;
                dialog.cron_expr = schedule_expr.clone();
            }
            Some(Trigger::Watch {
                path,
                events,
                debounce_seconds,
                recursive,
            }) => {
                dialog.trigger_choice = GraphTriggerChoice::Watch;
                dialog.watch_path = path.clone();
                dialog.watch_events = events
                    .iter()
                    .map(|e| e.to_string().to_lowercase())
                    .collect();
                dialog.watch_debounce = Some(*debounce_seconds);
                dialog.watch_recursive = Some(*recursive);
            }
            None => dialog.trigger_choice = GraphTriggerChoice::Manual,
        }
        dialog
    }

    pub fn is_edit_mode(&self) -> bool {
        self.edit_id.is_some()
    }

    /// Index of the approval-mode field for the current trigger choice.
    pub fn approval_field(&self) -> usize {
        match self.trigger_choice {
            GraphTriggerChoice::Manual => FIELD_APPROVAL_MODE_MANUAL,
            GraphTriggerChoice::Cron | GraphTriggerChoice::Watch => FIELD_APPROVAL_MODE_TRIGGERED,
        }
    }

    /// Number of navigable fields for the current trigger choice.
    pub fn field_count(&self) -> usize {
        self.approval_field() + 1
    }

    /// Flip the approval mode between `gate` and `queue`.
    pub fn toggle_approval_mode(&mut self) {
        self.approval_mode = match self.approval_mode {
            ApprovalMode::Gate => ApprovalMode::Queue,
            ApprovalMode::Queue => ApprovalMode::Gate,
        };
    }

    pub fn next_field(&mut self) {
        self.field = (self.field + 1) % self.field_count();
    }

    pub fn prev_field(&mut self) {
        self.field = self.field.checked_sub(1).unwrap_or(self.field_count() - 1);
    }

    /// Cycle the trigger choice, keeping the focused field in range. A
    /// manual graph has no trigger-value field, so focus on it falls back to
    /// the trigger kind; other focus past the new last field clamps to the
    /// approval toggle.
    pub fn cycle_trigger(&mut self, forward: bool) {
        self.trigger_choice = self.trigger_choice.cycled(forward);
        if self.trigger_choice == GraphTriggerChoice::Manual && self.field == FIELD_TRIGGER_VALUE {
            self.field = FIELD_TRIGGER_KIND;
        } else if self.field > self.approval_field() {
            self.field = self.approval_field();
        }
    }

    /// The editable text buffer behind the focused field, if any.
    pub fn focused_text_mut(&mut self) -> Option<&mut String> {
        match self.field {
            FIELD_NAME => Some(&mut self.name),
            FIELD_DESCRIPTION => Some(&mut self.description),
            FIELD_WORKDIR => Some(&mut self.workdir),
            FIELD_TRIGGER_VALUE => match self.trigger_choice {
                GraphTriggerChoice::Cron => Some(&mut self.cron_expr),
                GraphTriggerChoice::Watch => Some(&mut self.watch_path),
                GraphTriggerChoice::Manual => None,
            },
            _ => None,
        }
    }

    /// The MCP `trigger` parameter matching the current form state.
    pub fn trigger_params(&self) -> GraphTriggerParams {
        let mut params = GraphTriggerParams {
            kind: self.trigger_choice.label().to_string(),
            schedule: None,
            path: None,
            events: None,
            debounce_seconds: None,
            recursive: None,
        };
        match self.trigger_choice {
            GraphTriggerChoice::Manual => {}
            GraphTriggerChoice::Cron => params.schedule = Some(self.cron_expr.clone()),
            GraphTriggerChoice::Watch => {
                params.path = Some(self.watch_path.clone());
                params.events = Some(self.watch_events.clone());
                params.debounce_seconds = self.watch_debounce;
                params.recursive = self.watch_recursive;
            }
        }
        params
    }

    /// Client-side validation reusing the daemon's own checks (the same
    /// functions `graph_edit`/`graph_edit` run — not a reimplementation)
    /// for instant feedback before the MCP round-trip.
    pub fn validate(&self) -> Result<(), String> {
        validate_non_empty(&self.name, "Graph name")?;
        validate_non_empty(&self.workdir, "Graph workdir")?;
        validate_absolute_dir(self.workdir.trim())?;
        build_graph_trigger(&Some(self.trigger_params()))?;
        Ok(())
    }

    /// Arguments for the MCP `graph_edit` call.
    pub fn create_arguments(&self) -> serde_json::Value {
        serde_json::json!({
            "name": self.name.trim(),
            "description": self.description.trim(),
            "workdir": self.workdir.trim(),
            "trigger": self.trigger_params(),
            "approval_mode": self.approval_mode.as_str(),
        })
    }

    /// Arguments for the MCP `graph_edit` call. Sends every field the form
    /// owns; an empty description clears the graph's description server-side.
    pub fn update_arguments(&self) -> serde_json::Value {
        serde_json::json!({
            "graph_id": self.edit_id.as_deref().unwrap_or_default(),
            "name": self.name.trim(),
            "description": self.description.trim(),
            "workdir": self.workdir.trim(),
            "trigger": self.trigger_params(),
            "approval_mode": self.approval_mode.as_str(),
        })
    }
}

impl App {
    /// Open the graph form in create mode (`n` on the Graphs panel).
    pub fn open_new_graph_dialog(&mut self) {
        let start_dir = self
            .projects
            .get(self.selected_project)
            .map(|p| p.path.clone());
        let mut dialog = GraphFormDialog::new(start_dir.as_deref());
        dialog.prev_focus = Some(self.focus);
        self.graph_form_dialog = Some(dialog);
        self.focus = Focus::GraphFormDialog;
    }

    /// Open the graph form in edit mode for the selected graph (`e`).
    pub fn open_edit_graph_dialog(&mut self) {
        let Some(lp) = self.selected_graph().cloned() else {
            return;
        };
        let mut dialog = GraphFormDialog::for_graph(&lp);
        dialog.prev_focus = Some(self.focus);
        self.graph_form_dialog = Some(dialog);
        self.focus = Focus::GraphFormDialog;
    }

    /// Close the graph form without saving.
    pub fn close_graph_form_dialog(&mut self) {
        let prev = self
            .graph_form_dialog
            .take()
            .and_then(|dialog| dialog.prev_focus)
            .unwrap_or(Focus::Preview);
        self.focus = prev;
    }

    /// Validate and persist the graph form through the daemon MCP tools.
    /// Validation and daemon errors keep the dialog open showing the message.
    pub fn save_graph_form_dialog(&mut self) -> Result<()> {
        let Some(dialog) = self.graph_form_dialog.as_mut() else {
            return Ok(());
        };
        if let Err(message) = dialog.validate() {
            dialog.error = Some(message);
            return Ok(());
        }

        let arguments = if dialog.is_edit_mode() {
            let mut arguments = dialog.update_arguments();
            arguments["action"] = serde_json::json!("update");
            arguments
        } else {
            let mut arguments = dialog.create_arguments();
            arguments["action"] = serde_json::json!("create");
            arguments
        };
        let port = self
            .db
            .get_state("port")?
            .unwrap_or_else(|| crate::tui::app::daemon_fallback::fallback_port(7755).to_string());

        match mcp_client::call_daemon_tool(&port, "graph_edit", &arguments) {
            Ok(outcome) if outcome.is_error => dialog.error = Some(outcome.text),
            Ok(_) => {
                self.close_graph_form_dialog();
                self.refresh_graphs()?;
            }
            Err(e) => dialog.error = Some(format!("Daemon call failed: {e:#}")),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;
    use crate::domain::graphs::GraphStatus;
    use crate::domain::models::WatchEvent;
    use crate::tui::mcp_client::test_support::{spawn_fake_daemon, unused_port};
    use std::sync::Arc;
    use tempfile::tempdir;

    fn test_db() -> Arc<Database> {
        let path = crate::test_support::temp_db_path();
        Arc::new(Database::new(&path).expect("create test db"))
    }

    fn test_app(db: &Arc<Database>) -> (App, tempfile::TempDir) {
        let data_dir = tempdir().expect("create data dir");
        let app = App::new(
            Arc::clone(db),
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .expect("create app");
        (app, data_dir)
    }

    fn sample_graph(id: &str, trigger: Option<Trigger>) -> Graph {
        Graph {
            trigger_prompt: None,
            archived: false,
            paused_by_reconciliation: false,
            allow_dirty_start: false,
            approval_mode: crate::domain::graphs::ApprovalMode::Gate,
            infra_node_id: None,
            id: id.to_string(),
            name: "Nightly review".to_string(),
            description: Some("Review the queue".to_string()),
            workdir: "/tmp".to_string(),
            status: GraphStatus::Draft,
            trigger,
            created_at: chrono::Utc::now(),
            started_at: None,
            completed_at: None,
            autorun_at: None,
            auto_continue_at: None,
            auto_continue_action: None,
            active_run_queue_id: None,
            hooks: std::collections::BTreeMap::new(),
            require_spec_type: false,
            spec_review_mode: Default::default(),
            enabled: true,
            enable_at: None,
            expires_at: None,
        }
    }

    #[test]
    fn for_graph_prefills_a_manual_graph() {
        let dialog = GraphFormDialog::for_graph(&sample_graph("wf-1", None));

        assert_eq!(dialog.edit_id.as_deref(), Some("wf-1"));
        assert!(dialog.is_edit_mode());
        assert_eq!(dialog.name, "Nightly review");
        assert_eq!(dialog.description, "Review the queue");
        assert_eq!(dialog.workdir, "/tmp");
        assert_eq!(dialog.trigger_choice, GraphTriggerChoice::Manual);
    }

    #[test]
    fn for_graph_prefills_a_cron_graph() {
        let lp = sample_graph(
            "wf-2",
            Some(Trigger::Cron {
                schedule_expr: "30 8 * * *".to_string(),
            }),
        );

        let dialog = GraphFormDialog::for_graph(&lp);

        assert_eq!(dialog.trigger_choice, GraphTriggerChoice::Cron);
        assert_eq!(dialog.cron_expr, "30 8 * * *");
    }

    #[test]
    fn for_graph_prefills_a_watch_graph_and_preserves_hidden_fields() {
        let lp = sample_graph(
            "wf-3",
            Some(Trigger::Watch {
                path: "/tmp/watched".to_string(),
                events: vec![WatchEvent::Create, WatchEvent::Delete],
                debounce_seconds: 42,
                recursive: true,
            }),
        );

        let dialog = GraphFormDialog::for_graph(&lp);

        assert_eq!(dialog.trigger_choice, GraphTriggerChoice::Watch);
        assert_eq!(dialog.watch_path, "/tmp/watched");
        assert_eq!(
            dialog.watch_events,
            vec!["create".to_string(), "delete".to_string()]
        );
        // Not exposed in the form — must ride through to trigger_params so an
        // edit does not reset them to the server defaults.
        let params = dialog.trigger_params();
        assert_eq!(params.debounce_seconds, Some(42));
        assert_eq!(params.recursive, Some(true));
    }

    #[test]
    fn validate_reuses_daemon_checks() {
        let mut dialog = GraphFormDialog::new(Some("/tmp"));
        assert!(dialog.validate().unwrap_err().contains("Graph name"));

        dialog.name = "ok".to_string();
        dialog.workdir = "relative/dir".to_string();
        assert!(dialog.validate().unwrap_err().contains("absolute"));

        dialog.workdir = "/tmp".to_string();
        dialog.trigger_choice = GraphTriggerChoice::Cron;
        dialog.cron_expr = "not a cron".to_string();
        assert!(dialog
            .validate()
            .unwrap_err()
            .contains("Invalid cron expression"));

        dialog.cron_expr = "0 9 * * *".to_string();
        assert!(dialog.validate().is_ok());
    }

    #[test]
    fn cycle_trigger_keeps_focused_field_in_range() {
        let mut dialog = GraphFormDialog::new(Some("/tmp"));
        dialog.trigger_choice = GraphTriggerChoice::Cron;
        dialog.field = FIELD_TRIGGER_VALUE;

        // Cron → Manual drops the trigger-value field; focus must not dangle.
        dialog.cycle_trigger(false);

        assert_eq!(dialog.trigger_choice, GraphTriggerChoice::Manual);
        assert_eq!(dialog.field, FIELD_TRIGGER_KIND);
    }

    #[test]
    fn create_and_update_arguments_carry_the_form_fields() {
        let mut dialog = GraphFormDialog::for_graph(&sample_graph("wf-9", None));
        dialog.name = " Renamed ".to_string();
        dialog.trigger_choice = GraphTriggerChoice::Cron;
        dialog.cron_expr = "15 7 * * *".to_string();
        dialog.approval_mode = ApprovalMode::Queue;

        let create = dialog.create_arguments();
        assert_eq!(create["name"], "Renamed");
        assert_eq!(create["workdir"], "/tmp");
        assert_eq!(create["trigger"]["kind"], "cron");
        assert_eq!(create["trigger"]["schedule"], "15 7 * * *");
        assert_eq!(create["approval_mode"], "queue");
        assert!(create.get("graph_id").is_none());

        let update = dialog.update_arguments();
        assert_eq!(update["graph_id"], "wf-9");
        assert_eq!(update["trigger"]["kind"], "cron");
    }

    #[test]
    fn open_edit_graph_dialog_prefills_from_the_selected_graph() {
        let db = test_db();
        let (mut app, _dir) = test_app(&db);
        let lp = sample_graph(
            "wf-sel",
            Some(Trigger::Cron {
                schedule_expr: "0 6 * * *".to_string(),
            }),
        );
        app.graphs = vec![lp];
        app.selected_graph_id = Some("wf-sel".to_string());

        app.open_edit_graph_dialog();

        let dialog = app.graph_form_dialog.as_ref().expect("dialog should open");
        assert_eq!(dialog.edit_id.as_deref(), Some("wf-sel"));
        assert_eq!(dialog.cron_expr, "0 6 * * *");
        assert!(matches!(app.focus, Focus::GraphFormDialog));
    }

    #[test]
    fn cancelling_the_graph_form_sends_no_mcp_call() {
        let fake = spawn_fake_daemon(serde_json::json!({"content": [], "isError": false}));
        let db = test_db();
        {
            use crate::application::ports::StateRepository;
            db.set_state("port", &fake.port).expect("set port");
        }
        let (mut app, _dir) = test_app(&db);

        app.open_new_graph_dialog();
        app.graph_form_dialog.as_mut().unwrap().name = "never saved".to_string();
        app.close_graph_form_dialog();

        assert!(app.graph_form_dialog.is_none());
        assert_eq!(fake.request_count(), 0);
        assert!(db.list_graphs(None, true).unwrap().is_empty());
    }

    #[test]
    fn saving_a_new_graph_calls_graph_create_with_the_form_fields() {
        let fake = spawn_fake_daemon(serde_json::json!({
            "content": [{"type": "text", "text": "{\"graph_id\":\"new-id\"}"}],
            "isError": false
        }));
        let db = test_db();
        {
            use crate::application::ports::StateRepository;
            db.set_state("port", &fake.port).expect("set port");
        }
        let (mut app, _dir) = test_app(&db);

        app.open_new_graph_dialog();
        {
            let dialog = app.graph_form_dialog.as_mut().unwrap();
            dialog.name = "Fresh graph".to_string();
            dialog.workdir = "/tmp".to_string();
            dialog.trigger_choice = GraphTriggerChoice::Cron;
            dialog.cron_expr = "0 9 * * *".to_string();
        }
        app.save_graph_form_dialog().expect("save");

        assert!(app.graph_form_dialog.is_none(), "dialog closes on success");
        let calls = fake.recorded_calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["name"], "graph_edit");
        assert_eq!(calls[0]["arguments"]["action"], "create");
        assert_eq!(calls[0]["arguments"]["name"], "Fresh graph");
        assert_eq!(calls[0]["arguments"]["trigger"]["kind"], "cron");
    }

    #[test]
    fn saving_an_edited_graph_calls_graph_update_with_the_graph_id() {
        let fake = spawn_fake_daemon(serde_json::json!({
            "content": [{"type": "text", "text": "updated"}],
            "isError": false
        }));
        let db = test_db();
        {
            use crate::application::ports::StateRepository;
            db.set_state("port", &fake.port).expect("set port");
        }
        let (mut app, _dir) = test_app(&db);
        app.graphs = vec![sample_graph("wf-edit", None)];
        app.selected_graph_id = Some("wf-edit".to_string());

        app.open_edit_graph_dialog();
        app.graph_form_dialog.as_mut().unwrap().name = "Renamed graph".to_string();
        app.save_graph_form_dialog().expect("save");

        assert!(app.graph_form_dialog.is_none());
        let calls = fake.recorded_calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["name"], "graph_edit");
        assert_eq!(calls[0]["arguments"]["action"], "update");
        assert_eq!(calls[0]["arguments"]["graph_id"], "wf-edit");
        assert_eq!(calls[0]["arguments"]["name"], "Renamed graph");
    }

    #[test]
    fn daemon_side_errors_keep_the_dialog_open_with_the_message() {
        let fake = spawn_fake_daemon(serde_json::json!({
            "content": [{"type": "text", "text": "Graph workdir must point to an existing directory."}],
            "isError": true
        }));
        let db = test_db();
        {
            use crate::application::ports::StateRepository;
            db.set_state("port", &fake.port).expect("set port");
        }
        let (mut app, _dir) = test_app(&db);

        app.open_new_graph_dialog();
        {
            let dialog = app.graph_form_dialog.as_mut().unwrap();
            dialog.name = "Broken".to_string();
            dialog.workdir = "/tmp".to_string();
        }
        app.save_graph_form_dialog()
            .expect("save call itself is Ok");

        let dialog = app.graph_form_dialog.as_ref().expect("dialog stays open");
        assert!(dialog
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("existing directory"));
    }

    #[test]
    fn unreachable_daemon_keeps_the_dialog_open_with_an_error() {
        let db = test_db();
        {
            use crate::application::ports::StateRepository;
            db.set_state("port", &unused_port()).expect("set port");
        }
        let (mut app, _dir) = test_app(&db);

        app.open_new_graph_dialog();
        {
            let dialog = app.graph_form_dialog.as_mut().unwrap();
            dialog.name = "No daemon".to_string();
            dialog.workdir = "/tmp".to_string();
        }
        app.save_graph_form_dialog()
            .expect("save call itself is Ok");

        let dialog = app.graph_form_dialog.as_ref().expect("dialog stays open");
        assert!(dialog
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("Daemon call failed"));
    }

    #[test]
    fn local_validation_errors_never_reach_the_daemon() {
        let fake = spawn_fake_daemon(serde_json::json!({"content": [], "isError": false}));
        let db = test_db();
        {
            use crate::application::ports::StateRepository;
            db.set_state("port", &fake.port).expect("set port");
        }
        let (mut app, _dir) = test_app(&db);

        app.open_new_graph_dialog();
        // Name left empty — invalid.
        app.save_graph_form_dialog().expect("save");

        let dialog = app.graph_form_dialog.as_ref().expect("dialog stays open");
        assert!(dialog.error.as_deref().unwrap_or_default().contains("name"));
        assert_eq!(fake.request_count(), 0);
    }
}
