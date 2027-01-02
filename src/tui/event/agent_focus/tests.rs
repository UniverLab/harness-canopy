use super::*;
use crate::application::ports::AgentRepository;
use crate::db::Database;
use crate::domain::models::{Agent, Cli, Trigger};
use chrono::Utc;
use std::sync::Arc;
use tempfile::tempdir;

fn test_db() -> Arc<Database> {
    let path = crate::test_support::temp_db_path();
    Arc::new(Database::new(&path).expect("create test db"))
}

fn cron_agent(id: &str) -> Agent {
    Agent {
        id: id.to_string(),
        prompt: "original prompt".to_string(),
        trigger: Some(Trigger::Cron {
            schedule_expr: "0 9 * * *".to_string(),
        }),
        cli: Cli::new("claude"),
        model: Some("original-model".to_string()),
        effort: None,
        working_dir: Some("/original/dir".to_string()),
        enabled: true,
        enable_at: None,
        created_at: Utc::now(),
        log_path: "/tmp/test-cron.log".to_string(),
        timeout_minutes: 15,
        expires_at: None,
        last_run_at: None,
        last_run_ok: None,
        last_triggered_at: None,
        trigger_count: 3,
        action: crate::domain::models::AgentAction::Headless,
    }
}

fn app_with_background_agent() -> App {
    let db = test_db();
    let agent = cron_agent("cron-1");
    db.upsert_agent(&agent).expect("seed agent");

    let data_dir = tempdir().expect("create data dir");
    let mut app = App::new(
        Arc::clone(&db),
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("create app");
    app.agents = vec![AgentEntry::Agent(agent)];
    app.selected = 0;
    app.focus = Focus::Agent;
    app
}

fn app_with_project_focus(tab: ProjectTab) -> App {
    let db = test_db();
    let data_dir = tempdir().expect("create data dir");
    let mut app = App::new(
        Arc::clone(&db),
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("create app");
    app.projects = vec![crate::domain::project::Project::new("/tmp/proj")];
    app.sidebar_layer = SidebarLayer::Knowledge;
    app.selected_project = 0;
    app.project_focus = Some(tab);
    app.focus = Focus::Agent;
    app
}

#[test]
fn shift_right_steps_project_tab_forward() {
    let mut app = app_with_project_focus(ProjectTab::Overview);

    handle_project_focus_key(&mut app, KeyCode::Right, KeyModifiers::SHIFT);

    assert_eq!(app.project_focus, Some(ProjectTab::Backlog));
}

fn knowledge_node(id: &str, title: &str) -> crate::db::intelligence::IntelligenceNodeRecord {
    crate::db::intelligence::IntelligenceNodeRecord {
        id: id.to_string(),
        kind: "fact".to_string(),
        status: "noted".to_string(),
        lifecycle: "active".to_string(),
        title: title.to_string(),
        body: format!("body of {title}"),
        metadata: None,
        project_hash: None,
        session_id: None,
        created_at: 0,
        updated_at: 0,
    }
}

/// FR2: `Enter` on a row of the Knowledge list opens the read-only viewer
/// for the selected entry.
#[test]
fn enter_on_a_knowledge_row_opens_the_viewer() {
    let mut app = app_with_project_focus(ProjectTab::Knowledge);
    app.project_knowledge = vec![
        knowledge_node("n1", "Entry 1"),
        knowledge_node("n2", "Entry 2"),
    ];
    app.selected_knowledge = 1;

    handle_project_focus_key(&mut app, KeyCode::Enter, KeyModifiers::NONE);

    assert!(matches!(app.focus, Focus::KnowledgeViewer));
    let viewer = app.knowledge_viewer.as_ref().expect("viewer must be open");
    assert_eq!(viewer.title, "Entry 2");
    assert_eq!(viewer.kind, "fact");
}

#[test]
fn shift_left_steps_project_tab_backward_and_wraps() {
    let mut app = app_with_project_focus(ProjectTab::Overview);

    handle_project_focus_key(&mut app, KeyCode::Left, KeyModifiers::SHIFT);

    assert_eq!(
        app.project_focus,
        Some(ProjectTab::History),
        "stepping left off the first tab wraps to the last"
    );
}

#[test]
fn plain_arrows_do_not_step_project_tabs() {
    // Plain ↑↓ navigate the active tab's list; plain ←/→ are unclaimed
    // here (Shift+←/→ is the tab-stepping binding).
    let mut app = app_with_project_focus(ProjectTab::Overview);

    handle_project_focus_key(&mut app, KeyCode::Right, KeyModifiers::NONE);

    assert_eq!(app.project_focus, Some(ProjectTab::Overview));
}

#[test]
fn e_key_opens_edit_dialog_for_focused_background_agent() {
    let mut app = app_with_background_agent();

    let handled = handle_background_agent_key(&mut app, KeyCode::Char('e'), KeyModifiers::NONE);

    assert!(handled);
    assert!(matches!(app.focus, Focus::NewAgentDialog));
    assert!(app.new_agent_dialog.is_some());
}

#[test]
fn e_key_does_not_open_edit_dialog_when_rag_info_is_focused() {
    let mut app = app_with_background_agent();
    app.agents_rag_focused = true;

    let handled = handle_background_agent_key(&mut app, KeyCode::Char('e'), KeyModifiers::NONE);

    assert!(handled);
    assert!(matches!(app.focus, Focus::Agent));
    assert!(app.new_agent_dialog.is_none());
}

#[test]
fn esc_exits_background_agent_focus_to_preview() {
    // Regression guard for T26: ESC must leave the background agent focus
    // and return to the preview pane, matching the panel's "Esc → back" hint.
    let mut app = app_with_background_agent();

    let handled = handle_background_agent_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);

    assert!(handled);
    assert!(matches!(app.focus, Focus::Preview));
}

#[test]
fn f10_exits_background_agent_focus_to_preview() {
    // Regression guard for T26: F10 is an alternate exit key for the
    // background agent focus and must behave the same as ESC.
    let mut app = app_with_background_agent();

    let handled = handle_background_agent_key(&mut app, KeyCode::F(10), KeyModifiers::NONE);

    assert!(handled);
    assert!(matches!(app.focus, Focus::Preview));
}

#[test]
fn h_exits_background_agent_focus_to_preview() {
    // Regression guard for T26: 'h' is an alternate exit key for the
    // background agent focus and must behave the same as ESC.
    let mut app = app_with_background_agent();

    let handled = handle_background_agent_key(&mut app, KeyCode::Char('h'), KeyModifiers::NONE);

    assert!(handled);
    assert!(matches!(app.focus, Focus::Preview));
}

#[test]
fn shift_arrows_are_focus_cycle_keys() {
    // These must reach the agent-cycle shortcut so navigation can leave the
    // background section in both directions instead of getting stuck.
    assert!(is_focus_cycle_key(KeyCode::Down, KeyModifiers::SHIFT));
    assert!(is_focus_cycle_key(KeyCode::Up, KeyModifiers::SHIFT));
}

#[test]
fn plain_arrows_are_not_focus_cycle_keys() {
    // Without SHIFT the background handler keeps scrolling the agent log.
    assert!(!is_focus_cycle_key(KeyCode::Down, KeyModifiers::NONE));
    assert!(!is_focus_cycle_key(KeyCode::Up, KeyModifiers::NONE));
}

#[test]
fn shift_non_arrows_are_not_focus_cycle_keys() {
    assert!(!is_focus_cycle_key(KeyCode::Char('j'), KeyModifiers::SHIFT));
    assert!(!is_focus_cycle_key(KeyCode::Left, KeyModifiers::SHIFT));
    assert!(!is_focus_cycle_key(KeyCode::PageDown, KeyModifiers::SHIFT));
}

#[test]
fn esc_dismisses_exited_session() {
    assert!(dismisses_exited_session(KeyCode::Esc, true));
}

#[test]
fn f10_dismisses_exited_session() {
    assert!(dismisses_exited_session(KeyCode::F(10), true));
}

#[test]
fn running_session_is_not_dismissed() {
    assert!(!dismisses_exited_session(KeyCode::Esc, false));
}

#[test]
fn other_key_does_not_dismiss_exited_session() {
    assert!(!dismisses_exited_session(KeyCode::Char('x'), true));
}

#[test]
fn shift_scroll_request_up() {
    assert_eq!(shift_scroll_request(KeyCode::Up), Some((true, 3)));
}

#[test]
fn shift_scroll_request_down() {
    assert_eq!(shift_scroll_request(KeyCode::Down), Some((false, 3)));
}

#[test]
fn shift_scroll_request_left() {
    assert_eq!(shift_scroll_request(KeyCode::Left), None);
}

#[test]
fn shift_scroll_request_enter() {
    assert_eq!(shift_scroll_request(KeyCode::Enter), None);
}

#[test]
fn standard_scroll_request_up_scrolled() {
    assert_eq!(standard_scroll_request(KeyCode::Up, true), Some((true, 3)));
}

#[test]
fn standard_scroll_request_up_not_scrolled() {
    assert_eq!(standard_scroll_request(KeyCode::Up, false), None);
}

#[test]
fn standard_scroll_request_down_scrolled() {
    assert_eq!(
        standard_scroll_request(KeyCode::Down, true),
        Some((false, 3))
    );
}

#[test]
fn standard_scroll_request_down_not_scrolled() {
    assert_eq!(standard_scroll_request(KeyCode::Down, false), None);
}

#[test]
fn standard_scroll_request_page_up() {
    assert_eq!(
        standard_scroll_request(KeyCode::PageUp, false),
        Some((true, 15))
    );
}

#[test]
fn standard_scroll_request_page_down() {
    assert_eq!(
        standard_scroll_request(KeyCode::PageDown, false),
        Some((false, 15))
    );
}

#[test]
fn standard_scroll_request_enter() {
    assert_eq!(standard_scroll_request(KeyCode::Enter, false), None);
}

#[test]
fn standard_scroll_request_char() {
    assert_eq!(standard_scroll_request(KeyCode::Char('a'), false), None);
}

#[test]
fn is_focus_cycle_key_ctrl_shift() {
    // contains(SHIFT) is true even when CONTROL is also set
    assert!(is_focus_cycle_key(
        KeyCode::Up,
        KeyModifiers::SHIFT | KeyModifiers::CONTROL
    ));
}

#[test]
fn dismisses_exited_session_ctrl_esc() {
    assert!(!dismisses_exited_session(KeyCode::Esc, false));
}

#[test]
fn dismisses_exited_session_f10_not_exited() {
    assert!(!dismisses_exited_session(KeyCode::F(10), false));
}

#[test]
fn dismisses_exited_session_various_keys() {
    assert!(!dismisses_exited_session(KeyCode::Char('a'), true));
    assert!(!dismisses_exited_session(KeyCode::Enter, true));
    assert!(!dismisses_exited_session(KeyCode::Tab, true));
    assert!(!dismisses_exited_session(KeyCode::Down, true));
}

#[test]
fn shift_scroll_request_left_is_none() {
    assert!(shift_scroll_request(KeyCode::Left).is_none());
}

#[test]
fn shift_scroll_request_right_is_none() {
    assert!(shift_scroll_request(KeyCode::Right).is_none());
}

#[test]
fn shift_scroll_request_pageup_is_none() {
    assert!(shift_scroll_request(KeyCode::PageUp).is_none());
}

#[test]
fn shift_scroll_request_pagedown_is_none() {
    assert!(shift_scroll_request(KeyCode::PageDown).is_none());
}

#[test]
fn standard_scroll_request_pageup_scrolled() {
    assert_eq!(
        standard_scroll_request(KeyCode::PageUp, true),
        Some((true, 15))
    );
}

#[test]
fn standard_scroll_request_pagedown_scrolled() {
    assert_eq!(
        standard_scroll_request(KeyCode::PageDown, true),
        Some((false, 15))
    );
}

#[test]
fn standard_scroll_request_tab_is_none() {
    assert!(standard_scroll_request(KeyCode::Tab, false).is_none());
}

#[test]
fn standard_scroll_request_esc_is_none() {
    assert!(standard_scroll_request(KeyCode::Esc, false).is_none());
}

#[test]
fn is_focus_cycle_key_all_variants() {
    // Only Up/Down with SHIFT are focus cycle keys
    assert!(is_focus_cycle_key(KeyCode::Up, KeyModifiers::SHIFT));
    assert!(is_focus_cycle_key(KeyCode::Down, KeyModifiers::SHIFT));
    // Other keys with SHIFT are not
    assert!(!is_focus_cycle_key(KeyCode::Left, KeyModifiers::SHIFT));
    assert!(!is_focus_cycle_key(KeyCode::Right, KeyModifiers::SHIFT));
    // Without SHIFT, not cycle keys
    assert!(!is_focus_cycle_key(KeyCode::Up, KeyModifiers::NONE));
    assert!(!is_focus_cycle_key(KeyCode::Down, KeyModifiers::NONE));
    // Control alone is not enough
    assert!(!is_focus_cycle_key(KeyCode::Up, KeyModifiers::CONTROL));
}

#[test]
fn dismisses_exited_session_all_combos() {
    assert!(dismisses_exited_session(KeyCode::Esc, true));
    assert!(!dismisses_exited_session(KeyCode::Esc, false));
    assert!(dismisses_exited_session(KeyCode::F(10), true));
    assert!(!dismisses_exited_session(KeyCode::F(10), false));
}

#[test]
fn shift_cycle_on_live_wraps_within_live_and_skips_background_agent() {
    // CT20 regression: on Live, Shift+Up/Down must walk exactly
    // live_indices() (Interactive/Terminal/Orphaned/Group) — never the
    // background Agent row, even though it sits earlier in app.agents.
    let db = test_db();
    let data_dir = tempdir().expect("create data dir");
    let mut app = App::new(
        Arc::clone(&db),
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("create app");
    app.agents = vec![
        AgentEntry::Agent(cron_agent("bg-1")),
        AgentEntry::Interactive(0),
        AgentEntry::Interactive(1),
    ];
    app.sidebar_layer = SidebarLayer::Live;
    app.selected = 1; // Interactive(0)
    app.focus = Focus::Agent;

    assert!(handle_agent_cycle_shortcut(
        &mut app,
        KeyCode::Up,
        KeyModifiers::SHIFT
    ));
    assert_eq!(
        app.selected, 2,
        "Shift+Up from the first Live item wraps to the last Live item (Interactive(1)), not the background agent"
    );

    assert!(handle_agent_cycle_shortcut(
        &mut app,
        KeyCode::Down,
        KeyModifiers::SHIFT
    ));
    assert_eq!(
        app.selected, 1,
        "Shift+Down from Interactive(1) returns to Interactive(0)"
    );
}

#[test]
fn shift_cycle_on_automation_stays_within_automation_entries() {
    // CT20: on Automation, the cycle must stay inside that tab's own
    // agent entries and never step onto a Live-tab entry that happens to
    // share the app.agents list.
    let db = test_db();
    let data_dir = tempdir().expect("create data dir");
    let mut app = App::new(
        Arc::clone(&db),
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("create app");
    app.agents = vec![
        AgentEntry::Interactive(0), // a Live entry that must never be visited here
        AgentEntry::Agent(cron_agent("bg-1")),
        AgentEntry::Agent(cron_agent("bg-2")),
    ];
    app.sidebar_layer = SidebarLayer::Automation;
    app.selected = 1; // first background agent
    app.focus = Focus::Agent;

    assert!(handle_agent_cycle_shortcut(
        &mut app,
        KeyCode::Down,
        KeyModifiers::SHIFT
    ));
    assert_eq!(app.selected, 2, "steps to the second background agent");

    assert!(handle_agent_cycle_shortcut(
        &mut app,
        KeyCode::Down,
        KeyModifiers::SHIFT
    ));
    assert_eq!(
        app.selected, 1,
        "wraps back to the first background agent, never to the Group at index 0"
    );
}
