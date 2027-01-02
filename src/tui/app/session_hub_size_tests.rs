//! Who owns a session's size: the daemon's `remote` flag decides, never a
//! comparison of sizes, and a chosen activity-panel width holds through
//! graph runs, panel faces and remote takeovers.

use std::sync::Arc;

use super::types::{App, PanelFace};
use crate::sessions::protocol::HostFrame;
use crate::tui::agent::InteractiveAgent;

/// An app with one selected terminal session, sized 80x24.
fn app_with_session() -> (App, tempfile::TempDir, String) {
    let data_dir = tempfile::tempdir().expect("data dir");
    let db = Arc::new(
        crate::db::Database::new(&data_dir.path().join("test.db")).expect("test database"),
    );
    let mut app = App::new(
        db,
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("test app");
    let agent = InteractiveAgent::spawn_terminal(
        "cat",
        "/tmp",
        80,
        24,
        Some("size-owner"),
        &[],
        ratatui::style::Color::White,
    )
    .expect("spawn cat as a stand-in session");
    let id = agent.id.clone();
    app.terminal_agents.push(agent);
    app.reindex_sessions();
    app.selected = 0;
    (app, data_dir, id)
}

fn resized(id: &str, cols: u16, rows: u16, remote: bool) -> HostFrame {
    HostFrame::Resized {
        id: id.to_string(),
        cols,
        rows,
        remote,
        remote_name: None,
    }
}

fn remote_size(app: &App) -> Option<(u16, u16)> {
    app.terminal_agents[0].remote_size
}

#[test]
fn late_echoes_of_quick_local_resizes_never_mark_remote() {
    let (mut app, _dir, id) = app_with_session();
    app.activity_panel_user_width = Some(50);
    // The TUI resizes 80 -> 100 -> 80 quickly; the echo of 100 arrives
    // after the TUI already holds 80.
    app.terminal_agents[0].resize_vt_only(100, 24);
    app.terminal_agents[0].resize_vt_only(80, 24);
    app.handle_hub_frame(resized(&id, 100, 24, false));
    app.handle_hub_frame(resized(&id, 80, 24, false));
    app.handle_hub_frame(resized(&id, 100, 24, false));

    assert_eq!(
        remote_size(&app),
        None,
        "local echoes are not a remote owner"
    );
    assert_eq!(app.activity_panel_layout_width(120, true), 50);
    app.terminal_agents[0].kill();
}

#[test]
fn graph_run_start_advance_and_end_keep_the_chosen_width() {
    let (mut app, _dir, id) = app_with_session();
    app.activity_panel_user_width = Some(50);
    assert_eq!(app.activity_panel_layout_width(120, true), 50);

    app.fire_panel_event(PanelFace::Graph, "graph started");
    app.tick_panel_face_from_snapshot(None, None);
    // A quick local resize mid-run: its late echo must not count as remote.
    app.terminal_agents[0].resize_vt_only(100, 24);
    app.terminal_agents[0].resize_vt_only(80, 24);
    app.handle_hub_frame(resized(&id, 100, 24, false));
    app.handle_hub_frame(resized(&id, 80, 24, false));
    assert_eq!(remote_size(&app), None);
    assert_eq!(app.activity_panel_layout_width(120, true), 50);

    app.fire_panel_event(PanelFace::Graph, "graph advanced");
    app.tick_panel_face_from_snapshot(None, None);
    assert_eq!(app.activity_panel_layout_width(120, true), 50);

    app.fire_panel_event(PanelFace::Activity, "graph finished");
    app.tick_panel_face_from_snapshot(None, None);
    assert_eq!(app.activity_panel_layout_width(120, true), 50);
    assert_eq!(remote_size(&app), None);
    app.terminal_agents[0].kill();
}

#[test]
fn panel_face_hiding_and_showing_again_restores_the_chosen_width() {
    let (mut app, _dir, _id) = app_with_session();
    app.activity_panel_user_width = Some(50);
    assert_eq!(app.activity_panel_layout_width(120, true), 50);

    assert_eq!(app.activity_panel_layout_width(120, false), 0, "hidden");
    assert_eq!(
        app.activity_panel_layout_width(120, true),
        50,
        "shown again at the chosen width"
    );
    app.terminal_agents[0].kill();
}

#[test]
fn remote_device_takes_then_releases_the_size() {
    let (mut app, _dir, id) = app_with_session();
    app.activity_panel_user_width = Some(50);
    app.last_panel_inner = (118, 24);

    app.handle_hub_frame(resized(&id, 60, 20, true));
    assert_eq!(remote_size(&app), Some((60, 20)));
    assert_eq!(
        app.activity_panel_layout_width(120, true),
        58,
        "the remote owner's strip is filled"
    );

    app.handle_hub_frame(HostFrame::SizeReleased { id });
    assert_eq!(remote_size(&app), None);
    assert_eq!(app.activity_panel_layout_width(120, true), 50);
    assert_eq!(
        app.terminal_agents[0].last_pty_cols, 118,
        "the release re-asserts the pane's columns"
    );
    app.terminal_agents[0].kill();
}

#[test]
fn a_local_owned_resize_clears_a_stale_remote_size() {
    let (mut app, _dir, id) = app_with_session();
    app.activity_panel_user_width = Some(50);
    app.handle_hub_frame(resized(&id, 60, 20, true));
    assert_eq!(remote_size(&app), Some((60, 20)));

    app.handle_hub_frame(resized(&id, 80, 24, false));
    assert_eq!(
        remote_size(&app),
        None,
        "the daemon says local owns the size"
    );
    assert_eq!(app.activity_panel_layout_width(120, true), 50);
    app.terminal_agents[0].kill();
}

#[test]
fn a_narrower_window_then_a_wider_one_restores_the_chosen_width() {
    let (mut app, _dir, _id) = app_with_session();
    app.activity_panel_user_width = Some(50);
    assert_eq!(app.activity_panel_layout_width(120, true), 50);

    // 80 columns cap the drag at 80 - 40 = 40.
    assert_eq!(app.activity_panel_layout_width(80, true), 40);
    assert_eq!(app.activity_panel_layout_width(120, true), 50);
    app.terminal_agents[0].kill();
}

fn named_resized(id: &str, cols: u16, rows: u16, name: &str) -> HostFrame {
    HostFrame::Resized {
        id: id.to_string(),
        cols,
        rows,
        remote: true,
        remote_name: Some(name.to_string()),
    }
}

fn remote_name(app: &App) -> Option<String> {
    app.terminal_agents[0].remote_name.clone()
}

#[test]
fn the_holder_name_shows_while_remote_and_clears_on_take_back() {
    let (mut app, _dir, id) = app_with_session();
    app.handle_hub_frame(named_resized(&id, 60, 20, "laptop"));
    assert_eq!(remote_name(&app).as_deref(), Some("laptop"));

    app.handle_hub_frame(resized(&id, 80, 24, false));
    assert_eq!(remote_size(&app), None);
    assert_eq!(remote_name(&app), None, "the notice goes with the size");
    app.terminal_agents[0].kill();
}

#[test]
fn a_release_clears_the_holder_name() {
    let (mut app, _dir, id) = app_with_session();
    app.handle_hub_frame(named_resized(&id, 60, 20, "laptop"));
    app.handle_hub_frame(HostFrame::SizeReleased { id });
    assert_eq!(remote_name(&app), None);
    app.terminal_agents[0].kill();
}

fn wait_for_hub_size(session: &crate::sessions::HubSession, expected: (u16, u16)) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let item = session.item();
        if (item.cols, item.rows) == expected {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for hub size {expected:?}, got ({}, {})",
            item.cols,
            item.rows
        );
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
}

fn spawn_hub_item(name: &str, cols: u16, rows: u16) -> crate::sessions::protocol::SessionItem {
    let hub = &crate::sessions::client::test_client().hub;
    let agent = InteractiveAgent::spawn_terminal(
        "cat",
        "/tmp",
        cols,
        rows,
        Some(name),
        &[],
        ratatui::style::Color::White,
    )
    .expect("spawn stand-in session");
    let session = hub.get(&agent.id).expect("hub holds session");
    wait_for_hub_size(&session, (cols, rows));
    let item = session.item();
    drop(agent);
    item
}

fn inner_app_with_three_sessions() -> (
    App,
    tempfile::TempDir,
    String,
    Arc<crate::sessions::HubSession>,
    Arc<crate::sessions::HubSession>,
) {
    let hub = &crate::sessions::client::test_client().hub;
    let own_item = spawn_hub_item("own-term", 65, 24);
    let other_item = spawn_hub_item("other-term", 120, 40);
    let third_item = spawn_hub_item("third-term", 110, 35);
    let own_id = own_item.id.clone();
    let other_session = hub.get(&other_item.id).expect("hub holds other");
    let third_session = hub.get(&third_item.id).expect("hub holds third");
    hub.resize_session(&other_session, "desktop-window", true, 120, 40);
    hub.resize_session(&third_session, "desktop-window", true, 110, 35);

    let data_dir = tempfile::tempdir().expect("data dir");
    let db = Arc::new(
        crate::db::Database::new(&data_dir.path().join("test.db")).expect("test database"),
    );
    let mut app = App::new(
        db,
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("test app");
    app.own_session_id = Some(own_id.clone());
    app.focus = super::types::Focus::Home;
    app.attach_new_hub_sessions(&[own_item, other_item, third_item]);
    for agent in &mut app.terminal_agents {
        agent.warp_mode = false;
    }
    (app, data_dir, own_id, other_session, third_session)
}

#[test]
fn own_session_size_stays_fixed_over_repeated_layouts_and_remote_resize() {
    let hub = &crate::sessions::client::test_client().hub;
    let own_item = spawn_hub_item("fixed-own", 65, 24);
    let own_id = own_item.id.clone();
    let own_session = hub.get(&own_id).expect("hub holds own");

    let data_dir = tempfile::tempdir().expect("data dir");
    let db = Arc::new(
        crate::db::Database::new(&data_dir.path().join("test.db")).expect("test database"),
    );
    let mut app = App::new(
        db,
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("test app");
    app.own_session_id = Some(own_id.clone());
    app.attach_new_hub_sessions(&[own_item]);
    app.selected = 0;
    app.focus = super::types::Focus::Agent;

    for cols in [32u16, 16, 2, 90] {
        app.last_panel_inner = (cols, 24);
        app.resize_interactive_agents();
        assert_eq!(
            (
                app.terminal_agents[0].last_pty_cols,
                app.terminal_agents[0].last_pty_rows
            ),
            (65, 24)
        );
    }

    app.handle_hub_frame(named_resized(&own_id, 60, 20, "phone"));
    assert_eq!(remote_size(&app), Some((60, 20)));
    assert_eq!(remote_name(&app).as_deref(), Some("phone"));
    assert_eq!(
        (
            app.terminal_agents[0].last_pty_cols,
            app.terminal_agents[0].last_pty_rows
        ),
        (65, 24),
        "remote resize updates the label only, never resize_vt_only"
    );

    app.last_panel_inner = (27, 20);
    app.resize_interactive_agents();
    assert_eq!((own_session.item().cols, own_session.item().rows), (65, 24));
    app.handle_hub_frame(HostFrame::SizeReleased { id: own_id.clone() });
    assert_eq!(remote_size(&app), None);
    assert_eq!((own_session.item().cols, own_session.item().rows), (65, 24));
    hub.kill(&own_id);
}

#[test]
fn inner_tui_sizes_only_shown_session_and_releases_when_hidden() {
    let hub = &crate::sessions::client::test_client().hub;
    let (mut app, _dir, own_id, other_session, third_session) = inner_app_with_three_sessions();
    let other_id = other_session.id.clone();
    let third_id = third_session.id.clone();

    // Hidden sessions are not resized at startup.
    assert_eq!(
        (other_session.item().cols, other_session.item().rows),
        (120, 40)
    );
    assert_eq!(
        (third_session.item().cols, third_session.item().rows),
        (110, 35)
    );

    // Show `other_id` in the content panel: only `other_id` is resized.
    let other_pos = app
        .agents
        .iter()
        .position(|e| matches!(e, super::types::AgentEntry::Terminal(i) if app.terminal_agents[*i].id == other_id))
        .expect("other in agents");
    app.selected = other_pos;
    app.focus = super::types::Focus::Agent;
    app.last_panel_inner = (50, 24);
    app.resize_interactive_agents();
    wait_for_hub_size(&other_session, (50, 24));
    assert_eq!(
        (third_session.item().cols, third_session.item().rows),
        (110, 35)
    );

    // Hide `other_id` by returning to Home: `resize_release` lets desktop-window win back.
    app.focus = super::types::Focus::Home;
    app.resize_interactive_agents();
    wait_for_hub_size(&other_session, (120, 40));
    assert_eq!(
        (third_session.item().cols, third_session.item().rows),
        (110, 35)
    );

    hub.kill(&own_id);
    hub.kill(&other_id);
    hub.kill(&third_id);
}

#[test]
fn inner_tui_cleanup_releases_shown_session_size() {
    let hub = &crate::sessions::client::test_client().hub;
    let (mut app, _dir, own_id, other_session, third_session) = inner_app_with_three_sessions();
    let other_id = other_session.id.clone();
    let third_id = third_session.id.clone();

    let other_pos = app
        .agents
        .iter()
        .position(|e| matches!(e, super::types::AgentEntry::Terminal(i) if app.terminal_agents[*i].id == other_id))
        .expect("other in agents");
    app.selected = other_pos;
    app.focus = super::types::Focus::Agent;
    app.last_panel_inner = (50, 24);
    app.resize_interactive_agents();
    wait_for_hub_size(&other_session, (50, 24));

    app.cleanup();
    wait_for_hub_size(&other_session, (120, 40));

    hub.kill(&own_id);
    hub.kill(&other_id);
    hub.kill(&third_id);
}

#[test]
fn reattach_without_resize_keeps_the_other_clients_size() {
    let hub = &crate::sessions::client::test_client().hub;
    let mut agent = InteractiveAgent::spawn_terminal(
        "cat",
        "/tmp",
        80,
        24,
        Some("reattach-keep"),
        &[],
        ratatui::style::Color::White,
    )
    .expect("spawn stand-in session");
    let session = hub.get(&agent.id).expect("hub holds session");
    wait_for_hub_size(&session, (80, 24));

    // This TUI's socket goes away without a reconnect yet: dropping the
    // write half detaches its size claim from the hub.
    let id = agent.id.clone();
    agent.stream = crate::sessions::client::SessionSend::detached_placeholder(&id);
    // Another client takes the size while this TUI is away. The detach
    // lands asynchronously, so keep asserting the new size until it sticks.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        hub.resize_session(&session, "desktop-window", true, 100, 30);
        if (session.item().cols, session.item().rows) == (100, 30) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "desktop size never took the hub"
        );
        std::thread::sleep(std::time::Duration::from_millis(15));
    }

    // A hidden session inside an inner TUI reconnects without sizing.
    agent
        .reattach_with_resize(false)
        .expect("reattach without sizing");
    assert_eq!(
        (session.item().cols, session.item().rows),
        (100, 30),
        "reconnect must not re-assert the stale pane size"
    );

    // A shown session still re-asserts its pane size on reconnect.
    agent
        .reattach_with_resize(true)
        .expect("reattach with sizing");
    wait_for_hub_size(&session, (80, 24));

    hub.kill(&agent.id);
}

#[test]
fn own_session_blocks_key_input_and_renders_this_window_notice() {
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::{KeyCode, KeyModifiers};
    use ratatui::Terminal;
    use std::sync::Mutex;

    let hub = &crate::sessions::client::test_client().hub;
    let own_item = spawn_hub_item("my-term", 80, 24);
    let own_id = own_item.id.clone();
    let data_dir = tempfile::tempdir().expect("data dir");
    let db = Arc::new(
        crate::db::Database::new(&data_dir.path().join("test.db")).expect("test database"),
    );
    let mut app = App::new(
        db,
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("test app");
    app.own_session_id = Some(own_id.clone());
    app.attach_new_hub_sessions(&[own_item]);
    app.selected = 0;
    app.focus = super::types::Focus::Agent;
    let sink = Arc::new(Mutex::new(Vec::new()));
    app.terminal_agents[0].test_sink = Some(Arc::clone(&sink));

    crate::tui::event::handle_agent_key_for_test(&mut app, KeyCode::Char('x'), KeyModifiers::NONE)
        .expect("handle key");
    assert!(sink.lock().expect("sink").is_empty());
    assert!(app.terminal_agents[0]
        .input_buffer
        .lock()
        .expect("buf")
        .is_empty());

    let mut term = Terminal::new(TestBackend::new(100, 30)).expect("test terminal");
    term.draw(|frame| crate::tui::ui::draw(frame, &mut app))
        .expect("draw focused");
    let rendered: String = term
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(
        rendered.contains("my-term (this window)"),
        "sidebar_visible={}, layer={:?}, agents={}, term_name={:?}, is_own={}, rendered={rendered:?}",
        app.sidebar_visible,
        app.sidebar_layer,
        app.agents.len(),
        app.terminal_agents.first().map(|a| a.name.as_str()),
        app.is_own_session(&own_id),
    );
    assert!(
        rendered.contains("This is the terminal Canopy runs in"),
        "rendered={rendered:?}"
    );

    app.focus = super::types::Focus::Preview;
    term.draw(|frame| crate::tui::ui::draw(frame, &mut app))
        .expect("draw preview");
    let preview: String = term
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(preview.contains("This is the terminal Canopy runs in"));
    hub.kill(&own_id);
}
