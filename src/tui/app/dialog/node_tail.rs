//! CT28: live output pane bound to the graph view's highlighted node.
//!
//! A tiling viewer over the `graph_run_output` chunks (and the per-run
//! snapshot tails) the engine streams while a node runs. Unlike the CT3
//! dialog, the pane is resolved anew on every refresh tick from the current
//! highlight — it follows the run node by node in auto-follow, and tracks the
//! user's manual selection otherwise. Opening, closing, or switching the pane
//! never writes to a run row; every read is a `SELECT` (+ one
//! `list_graph_runs_for_spec` per poll to resolve ensemble candidates).

use chrono::{DateTime, Utc};

use crate::domain::graphs::{GraphNodeRun, GraphRunStatus};
use crate::tui::app::types::App;

/// Lines retained per stream in the pane — bounds TUI memory when following a
/// very chatty node (non-functional requirement).
pub(crate) const NODE_TAIL_MAX_LINES: usize = 1000;

/// Live-follow state for the highlighted node. Resolved fresh every poll.
pub(crate) struct NodeTailDialog {
    /// Resolved this poll; `None` = no run of the highlighted node in the
    /// current spec yet (the pane shows a waiting line, not closed).
    pub run_id: Option<String>,
    pub node_name: String,
    pub stdout_lines: Vec<String>,
    pub stderr_lines: Vec<String>,
    /// `None` only when `run_id` is `None`.
    pub status: Option<GraphRunStatus>,
    /// True when the finished run's output JSON carries `"error": "timed out"`.
    pub timed_out: bool,
    /// Number of touched paths when the finished run's output carries
    /// `read_only_violation`; `None` for every other run.
    pub read_only_paths: Option<usize>,
    pub started_at: Option<DateTime<Utc>>,
    /// `(1-based index, count)` when the resolved run is an ensemble member.
    pub member_pos: Option<(usize, usize)>,
    pub platform: Option<String>,
    pub model: Option<String>,
    /// Lines scrolled up from the live bottom edge (0 = following live).
    pub scroll: usize,
    /// Cursor into the ensemble candidate list (0 = first).
    pub member_cursor: usize,
    /// Cached candidate count so `,`/`.` can wrap without a fresh poll.
    pub member_count: usize,
    /// Set when resolution produced no run; the body shows this spec name.
    pub no_run_spec_name: Option<String>,
    /// The waiting line's spec code (`[CODE]`), `None` for a codeless spec.
    pub no_run_spec_code: Option<String>,
    /// The `(run_id, member_cursor)` last poll resolved to — lets the poll
    /// distinguish a genuine node transition (reset scroll) from a member
    /// cursor step (keep scroll).
    pub(crate) last_resolved: Option<(String, usize)>,
}

impl NodeTailDialog {
    pub(crate) fn new() -> Self {
        Self {
            run_id: None,
            node_name: String::new(),
            stdout_lines: Vec::new(),
            stderr_lines: Vec::new(),
            status: None,
            timed_out: false,
            read_only_paths: None,
            started_at: None,
            member_pos: None,
            platform: None,
            model: None,
            scroll: 0,
            member_cursor: 0,
            member_count: 0,
            no_run_spec_name: None,
            no_run_spec_code: None,
            last_resolved: None,
        }
    }
}

impl App {
    /// Open the pane on whatever node is currently highlighted. Always
    /// succeeds — finished/empty nodes open too (CT3 decision 3 superseded).
    pub fn open_node_tail_pane(&mut self) {
        self.node_tail_dialog = Some(NodeTailDialog::new());
        self.poll_node_tail_dialog();
    }

    /// Dismiss the pane. Read-only by construction.
    pub fn close_node_tail_dialog(&mut self) {
        self.node_tail_dialog = None;
    }

    pub fn node_tail_dialog_active(&self) -> bool {
        self.node_tail_dialog.is_some()
    }

    /// Scroll the pane body by `delta` lines (negative = back toward older
    /// lines, positive = toward the live edge). The renderer clamps.
    pub fn node_tail_scroll_by(&mut self, delta: isize) {
        if let Some(dialog) = self.node_tail_dialog.as_mut() {
            if delta >= 0 {
                dialog.scroll = dialog.scroll.saturating_sub(delta as usize);
            } else {
                dialog.scroll = dialog.scroll.saturating_add((-delta) as usize);
            }
        }
    }

    /// Return the pane to the live edge (`End` key).
    pub fn node_tail_scroll_to_live(&mut self) {
        if let Some(dialog) = self.node_tail_dialog.as_mut() {
            dialog.scroll = 0;
        }
    }

    /// Step the ensemble-member cursor by `delta` (wraps within the known
    /// candidate count). Used by `,`/`.`.
    pub fn node_tail_member_step(&mut self, delta: i64) {
        let count = match self.node_tail_dialog.as_ref() {
            Some(d) => d.member_count,
            None => return,
        };
        if count == 0 {
            return;
        }
        if let Some(dialog) = self.node_tail_dialog.as_mut() {
            let next = (dialog.member_cursor as i64 + delta).rem_euclid(count as i64) as usize;
            dialog.member_cursor = next;
        }
    }

    /// Refresh the pane every tick: resolve the run, reset scroll/cursor on
    /// a genuine transition, then fetch the tail. With a tail worker (FR6)
    /// the database resolve runs off-thread and only the finished response
    /// is applied here; without one it resolves inline as before.
    pub(crate) fn poll_node_tail_dialog(&mut self) {
        // CT28: the pane adds reads to the refresh tick ONLY while it is open.
        // Guard before resolving so a closed pane costs no `list_graph_runs_for_spec`.
        if self.node_tail_dialog.is_none() {
            return;
        }
        if self.node_tail_worker.is_some() {
            self.poll_node_tail_dialog_with_worker();
            return;
        }
        // Phase 1 (immutable &self): resolve the highlighted node, fetch the
        // full run + tail into owned locals.
        let resolved = self.resolve_for_poll();
        // Phase 2 (&mut self): apply to the dialog.
        self.apply_node_tail_poll_data(resolved);
    }

    /// Worker-mode poll (FR6): apply the latest finished resolve, then kick
    /// the next one. No database call on the calling thread. A dead worker
    /// retires itself and the poll falls back to the inline resolve.
    fn poll_node_tail_dialog_with_worker(&mut self) {
        let (response, dead) = self
            .node_tail_worker
            .as_mut()
            .map(super::node_tail_worker::NodeTailWorker::poll)
            .unwrap_or((None, true));
        if dead {
            self.node_tail_worker = None;
            let resolved = self.resolve_for_poll();
            self.apply_node_tail_poll_data(resolved);
            return;
        }
        if let Some(response) = response {
            let resolved = node_tail_response_to_poll_data(response);
            self.apply_node_tail_poll_data(resolved);
        }
        match self.build_node_tail_request() {
            Some(request) => {
                if let Some(worker) = self.node_tail_worker.as_mut() {
                    worker.kick(request);
                }
            }
            // No highlight/state/spec: same clear the inline path applies.
            None => self.apply_node_tail_poll_data(PollData::None),
        }
    }

    /// Live-state inputs for one worker resolve — the same guards
    /// `resolve_for_poll` applies, without the database calls.
    fn build_node_tail_request(&self) -> Option<super::node_tail_worker::NodeTailRequest> {
        let highlighted = self.graph_live_highlighted_node_id()?.to_string();
        let state = self.graph_live_state.as_ref()?;
        let spec_id = state.current_spec_id.clone()?;
        let node_names = state
            .effective_nodes
            .iter()
            .map(|n| (n.id.clone(), n.name.clone()))
            .collect();
        let (spec_name, spec_code) = state
            .spec_queue
            .iter()
            .find(|q| q.spec_id == spec_id)
            .map(|q| (q.spec_name.clone(), q.spec_code.clone()))
            .unwrap_or_else(|| (spec_id.clone(), None));
        let ensembles = state
            .ensembles
            .iter()
            .map(|e| super::node_tail_worker::NodeTailEnsemble {
                join_node_id: e.join_node_id.clone(),
                member_ids: e.members.iter().map(|m| m.node_id.clone()).collect(),
            })
            .collect();
        let member_cursor = self
            .node_tail_dialog
            .as_ref()
            .map(|d| d.member_cursor)
            .unwrap_or(0);
        Some(super::node_tail_worker::NodeTailRequest {
            spec_id,
            highlighted,
            member_cursor,
            ensembles,
            node_names,
            spec_name,
            spec_code,
        })
    }

    /// Phase 2 (&mut self): apply resolved display data to the dialog.
    fn apply_node_tail_poll_data(&mut self, resolved: PollData) {
        let Some(dialog) = self.node_tail_dialog.as_mut() else {
            return;
        };
        match resolved {
            PollData::None => {
                dialog.run_id = None;
                dialog.status = None;
                dialog.stdout_lines.clear();
                dialog.stderr_lines.clear();
                dialog.member_pos = None;
                dialog.no_run_spec_name = None;
                dialog.no_run_spec_code = None;
            }
            PollData::NoRun {
                node_name,
                spec_name,
                spec_code,
            } => {
                dialog.node_name = node_name;
                dialog.run_id = None;
                dialog.status = None;
                dialog.platform = None;
                dialog.model = None;
                dialog.started_at = None;
                dialog.timed_out = false;
                dialog.read_only_paths = None;
                dialog.stdout_lines.clear();
                dialog.stderr_lines.clear();
                dialog.member_pos = None;
                dialog.member_cursor = 0;
                dialog.member_count = 0;
                // The resolved run id changed (to none): the next real run
                // must be treated as a transition and reset the scroll.
                dialog.scroll = 0;
                dialog.last_resolved = None;
                dialog.no_run_spec_name = Some(spec_name);
                dialog.no_run_spec_code = spec_code;
            }
            PollData::Show(s) => {
                apply_resolved_run(dialog, &s);
            }
        }
    }

    /// Resolve the highlighted node to display data (immutable borrow only).
    fn resolve_for_poll(&self) -> PollData {
        let Some(highlighted) = self.graph_live_highlighted_node_id() else {
            return PollData::None;
        };
        let Some(state) = self.graph_live_state.as_ref() else {
            return PollData::None;
        };
        let Some(spec_id) = state.current_spec_id.as_deref() else {
            return PollData::None;
        };
        let node_name_of = |node_id: &str| -> String {
            state
                .effective_nodes
                .iter()
                .find(|n| n.id == node_id)
                .map(|n| n.name.clone())
                .unwrap_or_else(|| node_id.to_string())
        };
        let spec_name_of = || -> String {
            state
                .spec_queue
                .iter()
                .find(|q| Some(q.spec_id.as_str()) == Some(spec_id))
                .map(|q| q.spec_name.clone())
                .unwrap_or_else(|| spec_id.to_string())
        };
        let spec_code_of = || -> Option<String> {
            state
                .spec_queue
                .iter()
                .find(|q| Some(q.spec_id.as_str()) == Some(spec_id))
                .and_then(|q| q.spec_code.clone())
        };

        let ensemble = state.ensembles.iter().find(|e| {
            e.join_node_id == highlighted || e.members.iter().any(|m| m.node_id == highlighted)
        });

        match ensemble {
            Some(ens) => {
                let member_ids: Vec<&str> =
                    ens.members.iter().map(|m| m.node_id.as_str()).collect();
                let mut runs = self
                    .db
                    .list_graph_runs_for_spec(spec_id)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|r| member_ids.contains(&r.node_id.as_str()))
                    .collect::<Vec<GraphNodeRun>>();
                runs.sort_by(|a, b| match (a.status, b.status) {
                    (GraphRunStatus::Running, GraphRunStatus::Running) => {
                        a.started_at.cmp(&b.started_at)
                    }
                    (GraphRunStatus::Running, _) => std::cmp::Ordering::Less,
                    (_, GraphRunStatus::Running) => std::cmp::Ordering::Greater,
                    _ => b.started_at.cmp(&a.started_at),
                });
                if runs.is_empty() {
                    // The ensemble box (join or member) with no member runs in
                    // this spec still names the spec in the waiting line.
                    return PollData::NoRun {
                        node_name: node_name_of(highlighted),
                        spec_name: spec_name_of(),
                        spec_code: spec_code_of(),
                    };
                }
                let cursor = self
                    .node_tail_dialog
                    .as_ref()
                    .map(|d| d.member_cursor.min(runs.len().saturating_sub(1)))
                    .unwrap_or(0);
                let run = &runs[cursor];
                // `runs` is the candidate list, which can be longer than the
                // member list: a retried member contributes one run per
                // attempt (node_attempt inserts a fresh row), and `,`/`.`
                // must be able to reach every candidate.
                self.make_show(
                    run,
                    node_name_of(&run.node_id),
                    Some((cursor + 1, runs.len())),
                )
            }
            None => {
                let runs = self
                    .db
                    .list_graph_runs_for_spec(spec_id)
                    .unwrap_or_default();
                match runs.iter().rfind(|r| r.node_id == highlighted) {
                    Some(run) => self.make_show(run, node_name_of(highlighted), None),
                    None => PollData::NoRun {
                        node_name: node_name_of(highlighted),
                        spec_name: spec_name_of(),
                        spec_code: spec_code_of(),
                    },
                }
            }
        }
    }

    /// Build a [`PollData::Show`] from a resolved run (fetches tail + status).
    fn make_show(
        &self,
        run: &GraphNodeRun,
        node_name: String,
        member_pos: Option<(usize, usize)>,
    ) -> PollData {
        let stdout_lines = self
            .db
            .get_graph_run_tail(&run.id, NODE_TAIL_MAX_LINES)
            .ok()
            .map(|(out, err)| {
                (
                    out.lines().map(str::to_string).collect(),
                    err.lines().map(str::to_string).collect(),
                )
            });

        let (stdout_lines, stderr_lines) = stdout_lines.unwrap_or_default();
        let latest = self.db.get_graph_run(&run.id).ok().flatten();
        PollData::Show(ShowData {
            run_id: run.id.clone(),
            executed_platform: run.executed_platform.clone(),
            executed_model: run.executed_model.clone(),
            stdout_lines,
            stderr_lines,
            status: latest.as_ref().map(|r| r.status),
            started_at: latest.as_ref().map(|r| r.started_at),
            timed_out: latest.as_ref().is_some_and(|r| {
                r.output
                    .as_ref()
                    .and_then(|v| v.get("error"))
                    .and_then(|v| v.as_str())
                    == Some("timed out")
            }),
            read_only_paths: latest.as_ref().and_then(|r| {
                r.output
                    .as_ref()
                    .and_then(|v| v.get("read_only_violation"))
                    .and_then(|v| v.get("paths"))
                    .and_then(|v| v.as_array())
                    .map(Vec::len)
            }),
            node_name,
            member_pos,
        })
    }
}

/// Fully-resolved display data for a run (owned; produced in the immutable
/// phase, applied to the dialog in the mutable phase).
struct ShowData {
    run_id: String,
    executed_platform: Option<String>,
    executed_model: Option<String>,
    stdout_lines: Vec<String>,
    stderr_lines: Vec<String>,
    status: Option<GraphRunStatus>,
    started_at: Option<DateTime<Utc>>,
    timed_out: bool,
    read_only_paths: Option<usize>,
    node_name: String,
    member_pos: Option<(usize, usize)>,
}

enum PollData {
    None,
    NoRun {
        node_name: String,
        spec_name: String,
        spec_code: Option<String>,
    },
    Show(ShowData),
}

/// Convert a worker resolve into poll data: the worker's owned output has the
/// same shape as the inline resolve, so both share the apply phase.
fn node_tail_response_to_poll_data(
    response: super::node_tail_worker::NodeTailResponse,
) -> PollData {
    match response {
        super::node_tail_worker::NodeTailResponse::NoRun {
            node_name,
            spec_name,
            spec_code,
        } => PollData::NoRun {
            node_name,
            spec_name,
            spec_code,
        },
        super::node_tail_worker::NodeTailResponse::Show(show) => PollData::Show(ShowData {
            run_id: show.run_id,
            executed_platform: show.executed_platform,
            executed_model: show.executed_model,
            stdout_lines: show.stdout_lines,
            stderr_lines: show.stderr_lines,
            status: show.status,
            started_at: show.started_at,
            timed_out: show.timed_out,
            read_only_paths: show.read_only_paths,
            node_name: show.node_name,
            member_pos: show.member_pos,
        }),
    }
}

/// Apply resolved display data to the dialog: detect transitions, fill fields.
fn apply_resolved_run(dialog: &mut NodeTailDialog, data: &ShowData) {
    let new_id = data.run_id.clone();
    let new_cursor = dialog.member_cursor;
    let transitioned = match &dialog.last_resolved {
        Some((id, cursor)) if *cursor == new_cursor && *id != new_id => true,
        None => true,
        _ => false,
    };
    if transitioned {
        dialog.scroll = 0;
        dialog.member_cursor = 0;
    }
    dialog.last_resolved = Some((new_id.clone(), dialog.member_cursor));

    dialog.run_id = Some(new_id);
    dialog.platform = data.executed_platform.clone();
    dialog.model = data.executed_model.clone();
    dialog.stdout_lines = data.stdout_lines.clone();
    dialog.stderr_lines = data.stderr_lines.clone();
    dialog.status = data.status;
    dialog.started_at = data.started_at;
    dialog.timed_out = data.timed_out;
    dialog.read_only_paths = data.read_only_paths;
    dialog.node_name = data.node_name.clone();
    dialog.member_pos = data.member_pos;
    if let Some((_, count)) = data.member_pos {
        dialog.member_count = count;
    } else {
        dialog.member_cursor = 0;
        dialog.member_count = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;
    use crate::domain::graphs::{
        Graph, GraphNode, GraphNodeKind, GraphNodeRun, GraphRunStatus, GraphSpec, GraphSpecStatus,
        GraphStatus,
    };
    use chrono::Utc;
    use std::sync::Arc;
    use tempfile::tempdir;

    fn test_db() -> Arc<Database> {
        let path = crate::test_support::temp_db_path();
        Arc::new(Database::new(&path).expect("create test db"))
    }

    fn seed_running_node(db: &Database) {
        db.insert_graph(&Graph {
            trigger_prompt: None,
            archived: false,
            paused_by_reconciliation: false,
            allow_dirty_start: false,
            approval_mode: crate::domain::graphs::ApprovalMode::Gate,
            infra_node_id: None,
            id: "lp-tail".to_string(),
            name: "Graph lp-tail".to_string(),
            description: None,
            workdir: "/tmp/test".to_string(),
            status: GraphStatus::Running,
            trigger: None,
            created_at: Utc::now(),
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
        })
        .unwrap();
        db.insert_graph_spec(&GraphSpec {
            intent: None,
            id: "spec-tail".to_string(),
            graph_id: Some("lp-tail".to_string()),
            name: "Spec".to_string(),
            description: None,
            position: 0,
            parallelizable: false,
            status: GraphSpecStatus::Running,
            started_at: None,
            completed_at: None,
            spec_start_head: None,
            spec_start_dirty: None,
            spec_end_dirty: None,
            spec_end_dirty_paths: None,
            spec_committed_head: None,
            workdir: None,
            completed_via: None,
            completed_via_reason: None,
            completed_via_at: None,
            spec_code: None,
            spec_scope: None,
            spec_type: None,
            review_state: crate::domain::graphs::SpecReviewState::Approved,
            review_findings: None,
            created_by_session: None,
        })
        .unwrap();
        db.insert_graph_node(&GraphNode {
            id: "node-tail".to_string(),
            spec_id: Some("spec-tail".to_string()),
            graph_id: None,
            name: "Tail node".to_string(),
            kind: GraphNodeKind::Check,
            config: serde_json::json!({"command": "true"}),
            position: 0,
            created_at: Utc::now(),
        })
        .unwrap();
        db.insert_graph_run(&GraphNodeRun {
            id: "run-tail".to_string(),
            graph_id: "lp-tail".to_string(),
            spec_id: "spec-tail".to_string(),
            node_id: "node-tail".to_string(),
            status: GraphRunStatus::Running,
            input: None,
            output: None,
            started_at: Utc::now(),
            completed_at: None,
            iteration: 1,
            pid: None,
            boot_id: None,
            session_id: None,
            executed_platform: None,
            executed_model: None,
        })
        .unwrap();
    }

    fn test_app(db: Arc<Database>) -> App {
        let data_dir = tempdir().expect("create data dir");
        let dir_path = data_dir.path().to_path_buf();
        crate::test_support::hold(data_dir);
        App::new(
            db,
            &dir_path,
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .expect("create app")
    }

    #[test]
    fn open_pane_always_succeeds() {
        let db = test_db();
        seed_running_node(&db);
        let mut app = test_app(Arc::clone(&db));

        app.open_node_tail_pane();
        assert!(app.node_tail_dialog_active());
        let dialog = app.node_tail_dialog.as_ref().unwrap();
        assert_eq!(dialog.node_name, "Tail node");
    }

    #[test]
    fn close_does_not_affect_run() {
        let db = test_db();
        seed_running_node(&db);
        let mut app = test_app(Arc::clone(&db));

        app.open_node_tail_pane();
        app.close_node_tail_dialog();
        assert!(!app.node_tail_dialog_active());
        let run = db.get_graph_run("run-tail").unwrap().unwrap();
        assert_eq!(run.status, GraphRunStatus::Running);
    }

    #[test]
    fn scroll_by_moves_away_from_and_back_to_live() {
        let db = test_db();
        seed_running_node(&db);
        let mut app = test_app(Arc::clone(&db));

        app.open_node_tail_pane();
        app.node_tail_scroll_by(-3);
        assert_eq!(app.node_tail_dialog.as_ref().unwrap().scroll, 3);
        app.node_tail_scroll_by(3);
        assert_eq!(app.node_tail_dialog.as_ref().unwrap().scroll, 0);
        app.node_tail_scroll_to_live();
        assert_eq!(app.node_tail_dialog.as_ref().unwrap().scroll, 0);
        app.close_node_tail_dialog();
        app.node_tail_scroll_by(-3);
    }

    #[test]
    fn member_step_wraps_within_count() {
        let db = test_db();
        let mut app = test_app(Arc::clone(&db));
        let mut dialog = NodeTailDialog::new();
        dialog.member_count = 3;
        app.node_tail_dialog = Some(dialog);
        app.node_tail_member_step(1);
        assert_eq!(app.node_tail_dialog.as_ref().unwrap().member_cursor, 1);
        app.node_tail_member_step(1);
        assert_eq!(app.node_tail_dialog.as_ref().unwrap().member_cursor, 2);
        app.node_tail_member_step(1);
        assert_eq!(app.node_tail_dialog.as_ref().unwrap().member_cursor, 0);
        app.node_tail_member_step(-1);
        assert_eq!(app.node_tail_dialog.as_ref().unwrap().member_cursor, 2);
    }

    /// Seed a Running graph `lp-pane` with a Running spec `spec-pane` and the
    /// given Agent nodes.
    fn seed_pane_graph(db: &Database, spec_id: &str, node_ids: &[&str]) {
        db.insert_graph(&Graph {
            trigger_prompt: None,
            archived: false,
            paused_by_reconciliation: false,
            allow_dirty_start: false,
            approval_mode: crate::domain::graphs::ApprovalMode::Gate,
            infra_node_id: None,
            id: "lp-pane".to_string(),
            name: "Pane graph".to_string(),
            description: None,
            workdir: "/tmp/test".to_string(),
            status: GraphStatus::Running,
            trigger: None,
            created_at: Utc::now(),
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
        })
        .unwrap();
        db.insert_graph_spec(&GraphSpec {
            intent: None,
            id: spec_id.to_string(),
            graph_id: Some("lp-pane".to_string()),
            name: "Pane spec".to_string(),
            description: None,
            position: 0,
            parallelizable: false,
            status: GraphSpecStatus::Running,
            started_at: None,
            completed_at: None,
            spec_start_head: None,
            spec_start_dirty: None,
            spec_end_dirty: None,
            spec_end_dirty_paths: None,
            spec_committed_head: None,
            workdir: None,
            completed_via: None,
            completed_via_reason: None,
            completed_via_at: None,
            spec_code: None,
            spec_scope: None,
            spec_type: None,
            review_state: crate::domain::graphs::SpecReviewState::Approved,
            review_findings: None,
            created_by_session: None,
        })
        .unwrap();
        for (i, id) in node_ids.iter().enumerate() {
            db.insert_graph_node(&GraphNode {
                id: id.to_string(),
                spec_id: Some(spec_id.to_string()),
                graph_id: None,
                name: format!("Node {id}"),
                kind: GraphNodeKind::Agent,
                config: serde_json::json!({}),
                position: i as i64,
                created_at: Utc::now(),
            })
            .unwrap();
        }
    }

    fn insert_pane_run(
        db: &Database,
        spec_id: &str,
        run_id: &str,
        node_id: &str,
        status: GraphRunStatus,
        started_at: DateTime<Utc>,
    ) {
        db.insert_graph_run(&GraphNodeRun {
            id: run_id.to_string(),
            graph_id: "lp-pane".to_string(),
            spec_id: spec_id.to_string(),
            node_id: node_id.to_string(),
            status,
            input: None,
            output: None,
            started_at,
            completed_at: None,
            iteration: 1,
            pid: None,
            boot_id: None,
            session_id: None,
            executed_platform: None,
            executed_model: None,
        })
        .unwrap();
    }

    fn pane_state(
        spec_id: &str,
        highlighted: &str,
    ) -> crate::tui::app::graph_live_state::GraphLiveState {
        crate::tui::app::graph_live_state::GraphLiveState {
            graph_id: "lp-pane".to_string(),
            graph_name: "Pane graph".to_string(),
            graph_status: GraphStatus::Running,
            workdir: "/tmp/test".to_string(),
            trigger_type: "manual".to_string(),
            schedule_expr: None,
            watch_path: None,
            autorun_at: None,
            pause_waiting_for: Vec::new(),
            pending_approval: None,
            spec_queue: vec![crate::tui::app::graph_live_state::SpecQueueEntry {
                spec_id: spec_id.to_string(),
                spec_name: "Pane spec".to_string(),
                status: GraphSpecStatus::Running,
                failure_reason: None,
                spec_code: None,
                spec_type: None,
                spec_scope: None,
            }],
            done_count: 0,
            total_count: 1,
            current_spec_id: Some(spec_id.to_string()),
            effective_nodes: Vec::new(),
            effective_edges: Vec::new(),
            ensembles: Vec::new(),
            router_taken_routes: std::collections::HashMap::new(),
            current_node_id: Some(highlighted.to_string()),
            current_node_status: None,
            current_node_started_at: None,
            current_node_iteration: None,
            node_summaries: std::collections::HashMap::new(),
            node_runs: Vec::new(),
        }
    }

    fn member(node_id: &str) -> crate::tui::app::graph_live_state::EnsembleMemberLiveInfo {
        crate::tui::app::graph_live_state::EnsembleMemberLiveInfo {
            node_id: node_id.to_string(),
            label: node_id.to_string(),
            status: None,
        }
    }

    #[test]
    fn resolution_picks_latest_run_for_plain_node() {
        let db = test_db();
        seed_pane_graph(&db, "spec-pane", &["n1"]);
        let base = Utc::now();
        insert_pane_run(
            &db,
            "spec-pane",
            "run-old",
            "n1",
            GraphRunStatus::Pass,
            base,
        );
        insert_pane_run(
            &db,
            "spec-pane",
            "run-new",
            "n1",
            GraphRunStatus::Running,
            base + chrono::Duration::seconds(5),
        );

        let mut app = test_app(Arc::clone(&db));
        app.graph_live_state = Some(pane_state("spec-pane", "n1"));
        app.graph_live_follow = true;

        app.open_node_tail_pane();
        assert_eq!(
            app.node_tail_dialog.as_ref().unwrap().run_id.as_deref(),
            Some("run-new"),
            "the pane must resolve the latest run of a plain node"
        );
    }

    #[test]
    fn ensemble_candidates_order_running_first_then_finished_newest() {
        let db = test_db();
        seed_pane_graph(&db, "spec-pane", &["m1", "m2", "m3", "j1"]);
        let base = Utc::now();
        // One running member, two finished: the newest finished must follow
        // the running one, the older after that.
        insert_pane_run(
            &db,
            "spec-pane",
            "run-m1",
            "m1",
            GraphRunStatus::Running,
            base,
        );
        insert_pane_run(
            &db,
            "spec-pane",
            "run-m2",
            "m2",
            GraphRunStatus::Pass,
            base + chrono::Duration::seconds(9),
        );
        insert_pane_run(
            &db,
            "spec-pane",
            "run-m3",
            "m3",
            GraphRunStatus::Pass,
            base + chrono::Duration::seconds(2),
        );

        let mut app = test_app(Arc::clone(&db));
        let mut state = pane_state("spec-pane", "j1");
        state.ensembles = vec![crate::tui::app::graph_live_state::EnsembleLiveInfo {
            ensemble_id: "e1".to_string(),
            name: "Ensemble".to_string(),
            join_node_id: "j1".to_string(),
            kind: crate::domain::graphs::EnsembleKind::Parallel,
            crew_name: None,
            members: vec![member("m1"), member("m2"), member("m3")],
            straggler_timeout_minutes: None,
            quorum_grace_minutes: None,
        }];
        app.graph_live_state = Some(state);
        app.graph_live_follow = true;

        app.open_node_tail_pane();
        assert_eq!(
            app.node_tail_dialog.as_ref().unwrap().run_id.as_deref(),
            Some("run-m1"),
            "candidate 0 is the running member"
        );
        assert_eq!(
            app.node_tail_dialog.as_ref().unwrap().member_pos,
            Some((1, 3))
        );

        app.node_tail_member_step(1);
        app.poll_node_tail_dialog();
        assert_eq!(
            app.node_tail_dialog.as_ref().unwrap().run_id.as_deref(),
            Some("run-m2"),
            "candidate 1 is the newest finished member"
        );

        app.node_tail_member_step(1);
        app.poll_node_tail_dialog();
        assert_eq!(
            app.node_tail_dialog.as_ref().unwrap().run_id.as_deref(),
            Some("run-m3"),
            "candidate 2 is the older finished member"
        );

        app.node_tail_member_step(1);
        app.poll_node_tail_dialog();
        assert_eq!(
            app.node_tail_dialog.as_ref().unwrap().run_id.as_deref(),
            Some("run-m1"),
            "the member cursor wraps back to the running member"
        );
    }

    /// CT28: a retried member contributes one run per attempt, so the
    /// candidate list can be longer than the member list — `,`/`.` must wrap
    /// within the *candidates*, not the member count, or the older attempts
    /// are unreachable.
    #[test]
    fn member_step_wraps_within_candidates_not_members() {
        let db = test_db();
        seed_pane_graph(&db, "spec-pane", &["m1", "m2", "m3", "j1"]);
        let base = Utc::now();
        // m1 ran once (finished, oldest), then was retried and is running now.
        insert_pane_run(
            &db,
            "spec-pane",
            "run-m1-old",
            "m1",
            GraphRunStatus::Fail,
            base,
        );
        insert_pane_run(
            &db,
            "spec-pane",
            "run-m1-new",
            "m1",
            GraphRunStatus::Running,
            base + chrono::Duration::seconds(5),
        );
        insert_pane_run(
            &db,
            "spec-pane",
            "run-m2",
            "m2",
            GraphRunStatus::Pass,
            base + chrono::Duration::seconds(2),
        );
        insert_pane_run(
            &db,
            "spec-pane",
            "run-m3",
            "m3",
            GraphRunStatus::Pass,
            base + chrono::Duration::seconds(1),
        );

        let mut app = test_app(Arc::clone(&db));
        let mut state = pane_state("spec-pane", "j1");
        state.ensembles = vec![crate::tui::app::graph_live_state::EnsembleLiveInfo {
            ensemble_id: "e1".to_string(),
            name: "Ensemble".to_string(),
            join_node_id: "j1".to_string(),
            kind: crate::domain::graphs::EnsembleKind::Parallel,
            crew_name: None,
            members: vec![member("m1"), member("m2"), member("m3")],
            straggler_timeout_minutes: None,
            quorum_grace_minutes: None,
        }];
        app.graph_live_state = Some(state);
        app.graph_live_follow = true;

        app.open_node_tail_pane();
        assert_eq!(
            app.node_tail_dialog.as_ref().unwrap().run_id.as_deref(),
            Some("run-m1-new"),
            "candidate 0 is the running retry"
        );
        assert_eq!(
            app.node_tail_dialog.as_ref().unwrap().member_pos,
            Some((1, 4)),
            "the count is the candidate count (4 runs), not the member count (3)"
        );

        // Step through every candidate: m1-new → m2 → m3 → m1-old → wrap.
        for expected in ["run-m2", "run-m3", "run-m1-old", "run-m1-new"] {
            app.node_tail_member_step(1);
            app.poll_node_tail_dialog();
            assert_eq!(
                app.node_tail_dialog.as_ref().unwrap().run_id.as_deref(),
                Some(expected),
                "`.` must reach every candidate, got {}",
                app.node_tail_dialog
                    .as_ref()
                    .unwrap()
                    .run_id
                    .as_deref()
                    .unwrap()
            );
        }
    }

    /// CT28 req 3: a highlighted ensemble node (join or member) with no member
    /// run in the current spec still names the spec in the waiting line.
    #[test]
    fn ensemble_without_runs_names_the_current_spec() {
        let db = test_db();
        seed_pane_graph(&db, "spec-pane", &["m1", "m2", "j1"]);
        let mut app = test_app(Arc::clone(&db));
        let mut state = pane_state("spec-pane", "j1");
        state.ensembles = vec![crate::tui::app::graph_live_state::EnsembleLiveInfo {
            ensemble_id: "e1".to_string(),
            name: "Ensemble".to_string(),
            join_node_id: "j1".to_string(),
            kind: crate::domain::graphs::EnsembleKind::Parallel,
            crew_name: None,
            members: vec![member("m1"), member("m2")],
            straggler_timeout_minutes: None,
            quorum_grace_minutes: None,
        }];
        app.graph_live_state = Some(state);
        app.graph_live_follow = true;

        // The ensemble box (join) highlighted.
        app.open_node_tail_pane();
        let dialog = app.node_tail_dialog.as_ref().unwrap();
        assert_eq!(dialog.run_id, None);
        assert_eq!(
            dialog.no_run_spec_name.as_deref(),
            Some("Pane spec"),
            "an empty ensemble must name the spec, not fall back to 'this spec'"
        );

        // A member of the same empty ensemble.
        if let Some(state) = app.graph_live_state.as_mut() {
            state.current_node_id = Some("m2".to_string());
        }
        app.poll_node_tail_dialog();
        let dialog = app.node_tail_dialog.as_ref().unwrap();
        assert_eq!(dialog.run_id, None);
        assert_eq!(
            dialog.no_run_spec_name.as_deref(),
            Some("Pane spec"),
            "an empty ensemble member must name the spec too"
        );
    }

    /// SPECCODE: a highlighted node with no run in the current spec carries
    /// the spec's code (from the live queue) into the waiting line's dialog.
    #[test]
    fn waiting_line_carries_the_current_spec_code() {
        let db = test_db();
        seed_pane_graph(&db, "spec-pane", &["n1"]);
        let mut app = test_app(Arc::clone(&db));
        let mut state = pane_state("spec-pane", "n1");
        state.spec_queue[0].spec_code = Some("FIX-7".to_string());
        app.graph_live_state = Some(state);
        app.graph_live_follow = true;

        app.open_node_tail_pane();
        let dialog = app.node_tail_dialog.as_ref().unwrap();
        assert_eq!(dialog.run_id, None);
        assert_eq!(dialog.no_run_spec_name.as_deref(), Some("Pane spec"));
        assert_eq!(
            dialog.no_run_spec_code.as_deref(),
            Some("FIX-7"),
            "the waiting line must carry the queue entry's code"
        );
    }
}
