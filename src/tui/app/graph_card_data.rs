use super::types::{App, Focus, SidebarLayer};
use super::AutomationKind;
use crate::db::Database;
use crate::domain::graphs::{Graph, GraphSpecStatus};
use crate::graph_engine::{node_bar_for_graph, NodeState};

impl App {
    pub(crate) fn swap_cached_graph_state(&mut self, graph_id: &str) {
        if let Some(state) = self.graph_live_cache.get(graph_id).cloned() {
            self.graph_live_state = Some(state);
        }
    }

    /// Select a graph and immediately show its last cached live snapshot.
    pub(crate) fn select_graph(&mut self, graph_id: &str) {
        let changed = self.selected_graph_id.as_deref() != Some(graph_id);
        self.selected_graph_id = Some(graph_id.to_string());
        self.swap_cached_graph_state(graph_id);
        if changed {
            self.graph_details = self.db.get_graph_details(graph_id).ok().flatten();
            self.graph_selected_spec = self.default_graph_spec_index();
            self.graph_selected_node = 0;
            self.graph_live_follow = true;
            self.graph_live_selected_node = None;
            self.graph_live_follow_anchor = None;
            self.graph_live_focus = super::GraphLiveFocus::Graph;
            self.graph_spec_strip_selected = None;
            self.graph_spec_strip_scroll = 0;
            self.graph_live_view_scroll = 0;
        }
        self.refresh_graphs_selection();
        if changed {
            self.select_default_graph_node_if_needed(true);
        }
    }
}

/// Card fields: the running (or next) spec's node-level progress for the
/// bar, plus the spec-queue counter.
#[derive(Default)]
pub(crate) struct GraphCardFields {
    /// Path nodes of the shown spec with a passed run — clamped to
    /// `node_total - 1` while the spec runs, `node_total` once all specs
    /// completed, `0` for a not-yet-started spec.
    pub node_done: usize,
    /// Length of the shown spec's expected path; `0` means no bar.
    pub node_total: usize,
    /// Completed specs in the active queue or bound specs.
    pub specs_done: usize,
    /// Total specs in the active queue or bound specs.
    pub specs_total: usize,
    /// Parked ideas and bound specs (`approval_mode = queue`).
    pub parked_items: usize,
    /// One state per node of the shown spec's expected path, in path order.
    pub node_states: Vec<NodeState>,
    /// `spec_code` of the current spec (first Running, else
    /// Pending/Interrupted).
    pub code: String,
    /// Intent of the current spec (or its name when intent is empty/absent).
    pub intent: String,
}

/// Compute the card fields for a graph: the spec queue counter plus the
/// node-level `(done, total)` of the spec the bar tracks.
pub(crate) fn graph_card_fields(db: &Database, graph: &Graph) -> GraphCardFields {
    let entries = db
        .graph_queue_spec_states(&graph.id, graph.active_run_queue_id.as_deref())
        .unwrap_or_default();
    let specs_done = entries
        .iter()
        .filter(|e| e.status == GraphSpecStatus::Completed)
        .count();
    let specs_total = entries.len();

    let current = entries
        .iter()
        .find(|e| e.status == GraphSpecStatus::Running)
        .or_else(|| {
            entries.iter().find(|e| {
                matches!(
                    e.status,
                    GraphSpecStatus::Pending | GraphSpecStatus::Interrupted
                )
            })
        });

    let (code, intent) = match current {
        Some(cur) => {
            let code = cur.spec_code.clone().unwrap_or_default();
            let intent = db
                .get_graph_spec(&cur.spec_id)
                .ok()
                .flatten()
                .and_then(|s| s.intent)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| cur.spec_name.clone());
            (code, intent)
        }
        None => (String::new(), String::new()),
    };

    let bar = node_bar_for_graph(db, graph);
    GraphCardFields {
        node_done: bar.done,
        node_total: bar.total,
        specs_done,
        specs_total,
        parked_items: db.count_parked_items(&graph.id).unwrap_or(0),
        node_states: bar.states,
        code,
        intent,
    }
}

/// Hit-test a click row against the drawn card map; on a hit select that
/// graph exactly like the sidebar graph click and claim the event.
pub(crate) fn graph_card_click(app: &mut App, row: u16) -> bool {
    let Some(graph_id) = app
        .graph_card_click_map
        .iter()
        .find(|(_, y0, y1)| row >= *y0 && row < *y1)
        .map(|(id, _, _)| id.clone())
    else {
        return false;
    };
    app.sidebar_layer = SidebarLayer::Automation;
    app.automation_kind = AutomationKind::Graph;
    app.select_graph(&graph_id);
    app.focus = Focus::Preview;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::graphs::{GraphSpec, GraphStatus, SpecReviewState};
    use chrono::Utc;
    use std::collections::BTreeMap;

    fn test_db() -> Database {
        let path = crate::test_support::temp_db_path();
        Database::new(&path).expect("create test db")
    }

    fn make_graph(id: &str) -> Graph {
        Graph {
            id: id.to_string(),
            name: "Grove".to_string(),
            description: None,
            workdir: "/tmp/grove".to_string(),
            status: GraphStatus::Running,
            trigger: None,
            trigger_prompt: None,
            created_at: Utc::now(),
            started_at: None,
            completed_at: None,
            autorun_at: None,
            auto_continue_at: None,
            auto_continue_action: None,
            active_run_queue_id: None,
            hooks: BTreeMap::new(),
            require_spec_type: false,
            spec_review_mode: Default::default(),
            archived: false,
            paused_by_reconciliation: false,
            allow_dirty_start: false,
            approval_mode: crate::domain::graphs::ApprovalMode::Gate,
            infra_node_id: None,
            enabled: true,
            enable_at: None,
            expires_at: None,
        }
    }

    fn make_spec(
        id: &str,
        graph_id: &str,
        name: &str,
        status: GraphSpecStatus,
        position: i64,
        code: Option<&str>,
        intent: Option<&str>,
    ) -> GraphSpec {
        GraphSpec {
            id: id.to_string(),
            graph_id: Some(graph_id.to_string()),
            name: name.to_string(),
            description: None,
            position,
            parallelizable: false,
            status,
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
            spec_code: code.map(str::to_string),
            spec_scope: None,
            spec_type: None,
            intent: intent.map(str::to_string),
            review_state: SpecReviewState::Approved,
            review_findings: None,
            created_by_session: None,
        }
    }

    #[test]
    fn graph_card_fields_with_code_and_intent() {
        let db = test_db();
        let g = make_graph("g1");
        db.insert_graph(&g).unwrap();
        db.insert_graph_spec(&make_spec(
            "s1",
            "g1",
            "Done spec",
            GraphSpecStatus::Completed,
            0,
            Some("C-1"),
            Some("first"),
        ))
        .unwrap();
        db.insert_graph_spec(&make_spec(
            "s2",
            "g1",
            "Running spec",
            GraphSpecStatus::Running,
            1,
            Some("C-2"),
            Some("render cards"),
        ))
        .unwrap();

        let fields = graph_card_fields(&db, &g);
        assert_eq!(fields.specs_done, 1);
        assert_eq!(fields.specs_total, 2);
        assert_eq!(fields.code, "C-2");
        assert_eq!(fields.intent, "render cards");
    }

    #[test]
    fn graph_card_fields_falls_back_to_name_when_intent_absent() {
        let db = test_db();
        let g = make_graph("g1");
        db.insert_graph(&g).unwrap();
        db.insert_graph_spec(&make_spec(
            "s1",
            "g1",
            "Fallback Spec Name",
            GraphSpecStatus::Pending,
            0,
            None,
            None,
        ))
        .unwrap();

        let fields = graph_card_fields(&db, &g);
        assert_eq!(fields.specs_done, 0);
        assert_eq!(fields.specs_total, 1);
        assert_eq!(fields.code, "");
        assert_eq!(fields.intent, "Fallback Spec Name");
    }

    #[test]
    fn graph_card_fields_with_no_spec() {
        let db = test_db();
        let g = make_graph("g1");
        db.insert_graph(&g).unwrap();

        let fields = graph_card_fields(&db, &g);
        assert_eq!(fields.specs_done, 0);
        assert_eq!(fields.specs_total, 0);
        assert_eq!(fields.node_done, 0);
        assert_eq!(fields.node_total, 0);
        assert_eq!(fields.code, "");
        assert_eq!(fields.intent, "");
    }
}
