use super::*;
use crate::tui::app::types::{App, Focus, SidebarLayer};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use std::sync::Arc;

fn make_app() -> App {
    use crate::db::Database;
    let path = crate::test_support::temp_db_path();
    let db = Arc::new(Database::new(&path).unwrap());
    let data_dir = tempfile::tempdir().unwrap();
    App::new(
        db,
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .unwrap()
}

fn render_footer_to_text(
    width: u16,
    height: u16,
    draw: impl FnOnce(&mut ratatui::Frame, Rect),
) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| {
            let area = frame.area();
            draw(frame, area);
        })
        .unwrap();
    let buffer = terminal.backend().buffer().clone();
    let mut text = String::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            text.push_str(buffer[(x, y)].symbol());
        }
        text.push('\n');
    }
    text
}

#[test]
fn footer_renders_update_notice() {
    let mut app = make_app();
    app.update_available = Some("v3.0.1".to_string());
    let theme = Theme::classic();
    let text = render_footer_to_text(120, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(
        text.contains("run canopy update"),
        "footer notice missing: {text}"
    );
}

#[test]
fn footer_renders_in_home_focus() {
    let mut app = make_app();
    app.focus = Focus::Home;
    let theme = Theme::classic();
    let text = render_footer_to_text(80, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(
        text.contains("select"),
        "Home footer should show 'select': {text}"
    );
    assert!(
        text.contains("new"),
        "Home footer should show 'new': {text}"
    );
}

#[test]
fn footer_renders_in_preview_focus() {
    let mut app = make_app();
    app.focus = Focus::Preview;
    let theme = Theme::classic();
    let text = render_footer_to_text(80, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(
        text.contains("nav"),
        "Preview footer should show 'nav': {text}"
    );
}

#[test]
fn footer_renders_in_new_agent_dialog() {
    let mut app = make_app();
    app.focus = Focus::NewAgentDialog;
    let theme = Theme::classic();
    let text = render_footer_to_text(80, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(
        text.contains("fields"),
        "NewAgentDialog footer should show 'fields': {text}"
    );
    assert!(
        text.contains("cancel"),
        "NewAgentDialog footer should show 'cancel': {text}"
    );
}

#[test]
fn footer_renders_in_launchpad_dialog() {
    let mut app = make_app();
    app.focus = Focus::LaunchpadDialog;
    let theme = Theme::classic();
    let text = render_footer_to_text(80, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(
        text.contains("mission"),
        "LaunchpadDialog footer should show 'mission': {text}"
    );
}

#[test]
fn footer_renders_in_context_transfer() {
    let mut app = make_app();
    app.focus = Focus::ContextTransfer;
    let theme = Theme::classic();
    let text = render_footer_to_text(80, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(
        text.contains("select"),
        "ContextTransfer footer should show 'select': {text}"
    );
}

#[test]
fn footer_renders_in_rag_transfer() {
    let mut app = make_app();
    app.focus = Focus::RagTransfer;
    let theme = Theme::classic();
    let text = render_footer_to_text(80, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(
        text.contains("transfer"),
        "RagTransfer footer should show 'transfer': {text}"
    );
}

#[test]
fn footer_renders_in_prompt_template_dialog() {
    let mut app = make_app();
    app.focus = Focus::PromptTemplateDialog;
    let theme = Theme::classic();
    let text = render_footer_to_text(80, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(
        text.contains("send"),
        "PromptTemplateDialog footer should show 'send': {text}"
    );
}

#[test]
fn footer_renders_in_graph_editor_dialog() {
    let mut app = make_app();
    app.focus = Focus::GraphEditorDialog;
    let theme = Theme::classic();
    let text = render_footer_to_text(80, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(
        text.contains("save"),
        "GraphEditorDialog footer should show 'save': {text}"
    );
}

#[test]
fn footer_renders_in_graph_form_dialog() {
    let mut app = make_app();
    app.focus = Focus::GraphFormDialog;
    let theme = Theme::classic();
    let text = render_footer_to_text(80, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(
        text.contains("field"),
        "GraphFormDialog footer should show 'field': {text}"
    );
}

#[test]
fn footer_renders_in_project_relation_dialog() {
    let mut app = make_app();
    app.focus = Focus::ProjectRelationDialog;
    let theme = Theme::classic();
    let text = render_footer_to_text(80, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(
        text.contains("relation"),
        "ProjectRelationDialog footer should show 'relation': {text}"
    );
}

#[test]
fn footer_renders_in_knowledge_dialog() {
    let mut app = make_app();
    app.focus = Focus::KnowledgeDialog;
    let theme = Theme::classic();
    let text = render_footer_to_text(80, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(
        text.contains("toggle"),
        "KnowledgeDialog footer should show 'toggle': {text}"
    );
}

#[test]
fn footer_renders_in_agent_focus_with_no_pty() {
    let mut app = make_app();
    app.focus = Focus::Agent;
    let theme = Theme::classic();
    let text = render_footer_to_text(80, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(
        text.contains("preview"),
        "Agent footer should show 'preview': {text}"
    );
}

#[test]
fn footer_renders_in_agent_focus_with_knowledge_layer() {
    let mut app = make_app();
    app.focus = Focus::Agent;
    app.sidebar_layer = SidebarLayer::Knowledge;
    let theme = Theme::classic();
    let text = render_footer_to_text(80, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(
        text.contains("tab"),
        "Knowledge Agent footer should show 'tab': {text}"
    );
    assert!(
        text.contains("back"),
        "Knowledge Agent footer should show 'back': {text}"
    );
}

#[test]
fn footer_renders_with_version() {
    let mut app = make_app();
    app.focus = Focus::Home;
    app.daemon_version = "1.0.0".to_string();
    let theme = Theme::classic();
    let text = render_footer_to_text(80, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(
        text.contains("v1.0.0"),
        "Footer should show version: {text}"
    );
}

#[test]
fn footer_renders_without_version() {
    let mut app = make_app();
    app.focus = Focus::Home;
    app.daemon_version = String::new();
    let theme = Theme::classic();
    let text = render_footer_to_text(80, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    // Should still render hints even without version
    assert!(
        text.contains("select"),
        "Footer should still show hints: {text}"
    );
}

#[test]
fn footer_renders_on_narrow_width() {
    let mut app = make_app();
    app.focus = Focus::Home;
    let theme = Theme::classic();
    // Very narrow width should not panic
    let text = render_footer_to_text(20, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(!text.is_empty());
}

#[test]
fn footer_in_agent_focus_has_no_split_text() {
    let mut app = make_app();
    app.focus = Focus::Agent;
    app.agents = vec![crate::tui::app::types::AgentEntry::Terminal(0)];
    app.selected = 0;
    let theme = Theme::classic();
    let text = render_footer_to_text(200, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(
        !text.to_lowercase().contains("split"),
        "footer in agent focus must not mention split: {text}"
    );
}

#[test]
fn footer_in_agent_focus_with_claimed_keyboard_shows_ctrl_t_not_star() {
    // Functional requirements 4 and 5: with the keyboard claimed, Ctrl+T
    // now works again and must be advertised — the old "* other keys →
    // child" hint must be gone, from this branch and everywhere else.
    let agent = crate::tui::agent::InteractiveAgent::spawn(
        crate::domain::models::Cli::new("cat"),
        env!("CARGO_MANIFEST_DIR"),
        80,
        24,
        None,
        None,
        Color::Reset,
        Some("claimed-agent"),
        None,
        &[],
        None,
        None,
        None,
        false,
    )
    .expect("spawn cat as a stand-in interactive child");
    *agent.kitty_keyboard_flags.lock().expect("lock") = Some(7);

    let mut app = make_app();
    app.interactive_agents = vec![agent];
    app.agents = vec![crate::tui::app::types::AgentEntry::Interactive(0)];
    app.selected = 0;
    app.focus = Focus::Agent;

    let theme = Theme::classic();
    let text = render_footer_to_text(200, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });

    assert!(
        text.contains("Ctrl+T"),
        "claimed-keyboard footer must advertise Ctrl+T: {text}"
    );
    assert!(
        !text.contains('*'),
        "the '* other keys \u{2192} child' hint must be gone: {text}"
    );

    app.interactive_agents[0].kill();
}

#[test]
fn footer_with_claimed_keyboard_advertises_shift_f4_end() {
    // CT10 (T4): while the child has claimed the keyboard, the footer
    // must list Shift+F4 as `end` — the way out must be visible without
    // leaving the session. Plain-F4-only hints (dissolve) stay hidden
    // because plain F4 belongs to the child while claimed.
    let agent = crate::tui::agent::InteractiveAgent::spawn(
        crate::domain::models::Cli::new("cat"),
        env!("CARGO_MANIFEST_DIR"),
        80,
        24,
        None,
        None,
        Color::Reset,
        Some("claimed-end-agent"),
        None,
        &[],
        None,
        None,
        None,
        false,
    )
    .expect("spawn cat as a stand-in interactive child");
    *agent.kitty_keyboard_flags.lock().expect("lock") = Some(7);

    let mut app = make_app();
    app.interactive_agents = vec![agent];
    app.agents = vec![crate::tui::app::types::AgentEntry::Interactive(0)];
    app.selected = 0;
    app.focus = Focus::Agent;

    let theme = Theme::classic();
    let text = render_footer_to_text(200, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });

    assert!(
        text.contains("Shift+F4"),
        "claimed-keyboard footer must advertise Shift+F4: {text}"
    );
    assert!(
        text.contains("end"),
        "claimed-keyboard footer must label Shift+F4 as end: {text}"
    );
    assert!(
        !text.contains("dissolve"),
        "dissolve is plain-F4-only and must stay hidden while claimed: {text}"
    );

    app.interactive_agents[0].kill();
}

#[test]
fn footer_renders_in_preview_with_playground_active() {
    let mut app = make_app();
    app.focus = Focus::Preview;
    app.playground_active = true;
    let theme = Theme::classic();
    let text = render_footer_to_text(80, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(
        text.contains("search"),
        "Playground footer should show 'search': {text}"
    );
}

#[test]
fn footer_renders_in_preview_with_knowledge_layer() {
    let mut app = make_app();
    app.focus = Focus::Preview;
    app.sidebar_layer = SidebarLayer::Knowledge;
    let theme = Theme::classic();
    let text = render_footer_to_text(80, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(
        text.contains("highlight"),
        "Knowledge preview should show 'highlight': {text}"
    );
}

#[test]
fn footer_renders_in_agent_focus_playground_active() {
    let mut app = make_app();
    app.focus = Focus::Agent;
    app.playground_active = true;
    let theme = Theme::classic();
    let text = render_footer_to_text(80, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(
        text.contains("search"),
        "Agent playground footer should show 'search': {text}"
    );
}

#[test]
fn footer_playground_shows_the_hub_notice_first() {
    let mut app = make_app();
    app.focus = Focus::Agent;
    app.playground_active = true;
    app.hub_notice = Some("Could not open session: hub down".to_string());
    app.update_available = Some("v3.0.1".to_string());
    let theme = Theme::classic();
    let text = render_footer_to_text(120, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(
        text.contains("Could not open session: hub down"),
        "playground footer must show the error notice: {text}"
    );
    assert!(
        !text.contains("run canopy update"),
        "the error notice preempts the update notice: {text}"
    );
}

#[test]
fn footer_knowledge_layer_wins_over_playground_in_agent_focus() {
    // The Knowledge match arm precedes the playground check inside the
    // `Focus::Agent` arm, so with both the Knowledge layer and the
    // playground active the knowledge hints must be drawn — not the
    // playground footer. The refactor hoisted the playground check above
    // the match, which would have inverted this precedence.
    let mut app = make_app();
    app.focus = Focus::Agent;
    app.sidebar_layer = SidebarLayer::Knowledge;
    app.playground_active = true;
    let theme = Theme::classic();
    let text = render_footer_to_text(120, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(
        text.contains("jump tab"),
        "Knowledge layer must keep its own hints: {text}"
    );
    assert!(
        !text.contains("search"),
        "the playground footer must not replace the Knowledge hints: {text}"
    );
}

fn graph_with_status(status: crate::domain::graphs::GraphStatus) -> crate::domain::graphs::Graph {
    crate::domain::graphs::Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode: crate::domain::graphs::ApprovalMode::Gate,
        infra_node_id: None,
        id: "lp1".to_string(),
        name: "Nightly review".to_string(),
        description: None,
        workdir: "/tmp".to_string(),
        status,
        trigger: None,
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

fn app_on_graph(status: crate::domain::graphs::GraphStatus) -> App {
    let mut app = make_app();
    app.focus = Focus::Preview;
    app.sidebar_layer = SidebarLayer::Automation;
    app.automation_kind = crate::tui::app::AutomationKind::Graph;
    app.graphs = vec![graph_with_status(status)];
    app.selected_graph_id = Some("lp1".to_string());
    app
}

#[test]
fn footer_on_a_running_graph_offers_only_pause() {
    let app = app_on_graph(crate::domain::graphs::GraphStatus::Running);
    let theme = Theme::classic();
    let text = render_footer_to_text(200, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(text.contains("pause"), "{text}");
    // "autorun" is always offered and legitimately contains "run" as a
    // substring — check for the standalone "r run" hint (key + label)
    // instead, so this doesn't false-positive on "U autorun".
    assert!(!text.contains("r run"), "{text}");
    assert!(!text.contains("reset"), "{text}");
    assert!(!text.contains("continue"), "{text}");
}

#[test]
fn footer_on_a_paused_graph_offers_both_continue_modes() {
    let app = app_on_graph(crate::domain::graphs::GraphStatus::Paused);
    let theme = Theme::classic();
    let text = render_footer_to_text(200, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(text.contains("continue (retry)"), "{text}");
    assert!(text.contains("continue (skip spec)"), "{text}");
    assert!(!text.contains("pause"), "{text}");
}

#[test]
fn footer_on_a_pausing_graph_offers_pause_and_both_continue_modes() {
    let app = app_on_graph(crate::domain::graphs::GraphStatus::Pausing);
    let theme = Theme::classic();
    let text = render_footer_to_text(200, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(text.contains("pause"), "{text}");
    assert!(text.contains("continue (retry)"), "{text}");
    assert!(text.contains("continue (skip spec)"), "{text}");
}

#[test]
fn footer_on_a_completed_graph_offers_reset_and_run() {
    let app = app_on_graph(crate::domain::graphs::GraphStatus::Completed);
    let theme = Theme::classic();
    let text = render_footer_to_text(200, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(text.contains("reset"), "{text}");
    assert!(text.contains("run"), "{text}");
    assert!(!text.contains("pause"), "{text}");
}

#[test]
fn footer_always_offers_autorun_for_a_selected_live_graph() {
    for status in [
        crate::domain::graphs::GraphStatus::Draft,
        crate::domain::graphs::GraphStatus::Running,
        crate::domain::graphs::GraphStatus::Paused,
        crate::domain::graphs::GraphStatus::AwaitingApproval,
        crate::domain::graphs::GraphStatus::Completed,
        crate::domain::graphs::GraphStatus::Failed,
    ] {
        let app = app_on_graph(status);
        let theme = Theme::classic();
        let text = render_footer_to_text(200, 1, |frame, area| {
            draw_footer(frame, area, &app, &theme);
        });
        assert!(text.contains("autorun"), "status {status:?}: {text}");
    }
}

#[test]
fn footer_on_an_awaiting_approval_graph_offers_approve_reject_reset_and_autorun() {
    let app = app_on_graph(crate::domain::graphs::GraphStatus::AwaitingApproval);
    let theme = Theme::classic();
    let text = render_footer_to_text(200, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(text.contains("a approve / review"), "{text}");
    assert!(text.contains("R reject"), "{text}");
    assert!(text.contains("x reset"), "{text}");
    assert!(text.contains("U autorun"), "{text}");
    assert!(!text.contains("pause"), "{text}");
}

#[test]
fn footer_omits_run_time_controls_in_the_archived_view() {
    let mut app = app_on_graph(crate::domain::graphs::GraphStatus::Completed);
    app.graph_view_archived = true;
    let theme = Theme::classic();
    let text = render_footer_to_text(200, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(!text.contains("autorun"), "{text}");
    assert!(!text.contains("reset"), "{text}");
}

#[test]
fn footer_on_graph_view_shows_enter_manual_in_auto_and_esc_auto_in_manual() {
    // CT24 FR3: on the graph view the footer must advertise manual mode's
    // real entry point — "Enter manual" in auto-follow, "Esc auto" in
    // manual — never the old "Enter focus".
    let mut app = app_on_graph(crate::domain::graphs::GraphStatus::Completed);
    let theme = Theme::classic();

    app.graph_live_follow = true;
    app.graph_live_selected_node = None;
    let text = render_footer_to_text(200, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    // Match the full key+label pair: loose `contains("auto")` or
    // `contains("Esc")` would false-positive on the always-present
    // "U autorun" / "Esc home" hints (same trap as the "r run" note in
    // `footer_on_a_running_graph_offers_only_pause`).
    assert!(text.contains("Enter manual"), "{text}");
    assert!(!text.contains("focus"), "{text}");

    app.graph_live_follow = false;
    app.graph_live_selected_node = Some("n1".to_string());
    let text = render_footer_to_text(200, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(text.contains("Esc auto"), "{text}");
    assert!(!text.contains("Enter focus"), "{text}");
}

#[test]
fn footer_on_narrow_open_graph_keeps_f_follow_when_inspecting() {
    let mut app = app_on_graph(crate::domain::graphs::GraphStatus::Running);
    app.focus = Focus::Preview;
    app.sidebar_layer = SidebarLayer::Automation;
    app.automation_kind = AutomationKind::Graph;
    app.narrow_content_open = true;
    let theme = Theme::classic();

    app.graph_live_follow = true;
    let following_text = render_footer_to_text(40, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(!following_text.contains("f follow"), "{following_text}");

    app.graph_live_follow = false;
    app.graph_live_selected_node = Some("n1".to_string());
    let inspecting_text = render_footer_to_text(40, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });
    assert!(inspecting_text.contains("f follow"), "{inspecting_text}");
}

#[test]
fn footer_in_agent_focus_advertises_drag_to_copy() {
    // CT26 (FR3): the plain-drag copy is discoverable from the session
    // pane's key-hint row, so the user never has to reach for Shift.
    let agent = crate::tui::agent::InteractiveAgent::spawn(
        crate::domain::models::Cli::new("cat"),
        env!("CARGO_MANIFEST_DIR"),
        80,
        24,
        None,
        None,
        Color::Reset,
        Some("drag-copy-hint-agent"),
        None,
        &[],
        None,
        None,
        None,
        false,
    )
    .expect("spawn cat as a stand-in interactive child");
    let mut app = make_app();
    app.interactive_agents = vec![agent];
    app.agents = vec![crate::tui::app::types::AgentEntry::Interactive(0)];
    app.selected = 0;
    app.focus = Focus::Agent;

    let theme = Theme::classic();
    let text = render_footer_to_text(200, 1, |frame, area| {
        draw_footer(frame, area, &app, &theme);
    });

    assert!(
        text.contains("drag to copy"),
        "agent-focus footer must advertise the plain-drag copy: {text}"
    );
    app.interactive_agents[0].kill();
}

#[test]
fn footer_contains_no_f3_hint() {
    let mut app = make_app();
    let theme = Theme::classic();
    for focus in [Focus::Home, Focus::Preview, Focus::Agent] {
        app.focus = focus;
        let text = render_footer_to_text(200, 1, |frame, area| {
            draw_footer(frame, area, &app, &theme);
        });
        assert!(!text.contains("F3"), "footer still mentions F3: {text}");
    }
}
