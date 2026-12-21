use super::App;
use crate::db::Database;
use crate::domain::graphs::{Graph, GraphStatus};
use crate::tui::app::types::{AutomationKind, SidebarLayer};
use ratatui::layout::Rect;
use std::sync::Arc;
use tempfile::tempdir;

fn test_db() -> Arc<Database> {
    let path = crate::test_support::temp_db_path();
    Arc::new(Database::new(&path).expect("create test db"))
}

fn make_graph(id: &str, created_at: chrono::DateTime<chrono::Utc>) -> Graph {
    Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        infra_node_id: None,
        id: id.to_string(),
        name: format!("Graph {id}"),
        description: None,
        workdir: "/tmp".to_string(),
        status: GraphStatus::Running,
        trigger: None,
        created_at,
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
fn sidebar_nav_automation_down_keeps_selection_visible() {
    let db = test_db();
    let base = chrono::Utc::now();
    for i in 0..10 {
        let g = make_graph(
            &format!("g-{i}"),
            base - chrono::Duration::minutes(i as i64),
        );
        db.insert_graph(&g).expect("insert graph");
    }
    let data_dir = tempdir().expect("create data dir");
    let mut app = App::new(
        Arc::clone(&db),
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("create app");
    app.sidebar_layer = SidebarLayer::Automation;
    app.automation_kind = AutomationKind::Graph;
    app.selected_graph_id = Some("g-0".to_string());
    // Inner height 7 shows 2 cards: ((7 - 3) / 4) + 1.
    app.automation_graphs_rect = Some(Rect::new(0, 1, 30, 7));
    app.automation_graphs_off = 0;

    app.navigate_automation(true);
    assert_eq!(app.selected_graph_id.as_deref(), Some("g-1"));
    assert_eq!(app.automation_graphs_off, 0);

    app.navigate_automation(true);
    assert_eq!(app.selected_graph_id.as_deref(), Some("g-2"));
    assert_eq!(
        app.automation_graphs_off, 1,
        "selecting row 2 slides the 2-row window down to 1"
    );

    app.navigate_automation(true);
    assert_eq!(app.selected_graph_id.as_deref(), Some("g-3"));
    assert_eq!(app.automation_graphs_off, 2);
}
