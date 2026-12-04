use super::*;
use crate::db::Database;
use std::sync::Arc;
use tempfile::tempdir;

/// An app with a selected terminal session and a drawn layout: body 120,
/// sync panel 30 wide at `x = 90`, pane inner `(88, 24)` (chrome 2).
fn drag_app() -> App {
    let path = crate::test_support::temp_db_path();
    let db = Arc::new(Database::new(&path).expect("create test db"));
    let data_dir = tempdir().expect("create data dir");
    let mut app = App::new(
        Arc::clone(&db),
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("create app");
    let agent = crate::tui::agent::InteractiveAgent::spawn_terminal(
        "cat",
        "/tmp",
        80,
        24,
        Some("border-drag"),
        &[],
        ratatui::style::Color::White,
    )
    .expect("spawn terminal");
    app.terminal_agents.push(agent);
    app.agents = vec![AgentEntry::Terminal(0)];
    app.selected = 0;
    app.last_body_width = 120;
    app.last_panel_inner = (88, 24);
    app.last_sync_area = Some(ratatui::layout::Rect::new(90, 0, 30, 24));
    app
}

fn press(column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn drag_to(column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn release(column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

#[test]
fn press_on_the_border_starts_the_drag() {
    let mut app = drag_app();
    assert!(handle_panel_border_drag(&mut app, &press(90, 5)));
    assert!(app.activity_panel_dragging);
    app.terminal_agents[0].kill();
}

#[test]
fn press_off_the_border_does_not_start_a_drag() {
    let mut app = drag_app();
    // Inside the panel and outside it both miss the border column.
    assert!(!handle_panel_border_drag(&mut app, &press(95, 5)));
    assert!(!handle_panel_border_drag(&mut app, &press(10, 5)));
    assert!(!app.activity_panel_dragging);
    app.terminal_agents[0].kill();
}

#[test]
fn drag_moves_the_user_width() {
    let mut app = drag_app();
    assert!(handle_panel_border_drag(&mut app, &press(90, 5)));
    // Sync right edge is 120; column 80 leaves a 40-wide panel.
    assert!(handle_panel_border_drag(&mut app, &drag_to(80, 5)));
    assert_eq!(app.activity_panel_user_width, Some(40));
    assert!(app.activity_panel_dragging);
    app.terminal_agents[0].kill();
}

#[test]
fn drag_clamps_at_both_ends() {
    let mut app = drag_app();
    assert!(handle_panel_border_drag(&mut app, &press(90, 5)));
    // Past the right edge collapses to the panel minimum, not to zero.
    assert!(handle_panel_border_drag(&mut app, &drag_to(200, 5)));
    assert_eq!(app.activity_panel_user_width, Some(24));
    // Past the left edge stops at body minus 40, so the pane keeps width.
    assert!(handle_panel_border_drag(&mut app, &drag_to(0, 5)));
    assert_eq!(app.activity_panel_user_width, Some(80));
    app.terminal_agents[0].kill();
}

#[test]
fn drag_does_not_resize_until_release() {
    let mut app = drag_app();
    assert!(handle_panel_border_drag(&mut app, &press(90, 5)));
    assert!(handle_panel_border_drag(&mut app, &drag_to(80, 5)));
    assert_eq!(
        (
            app.terminal_agents[0].last_pty_cols,
            app.terminal_agents[0].last_pty_rows
        ),
        (80, 24),
        "the PTY must not resize on a drag step"
    );
    // A tick fires mid-drag: the frame already narrowed the pane to the
    // dragged width (sync area included), but the bulk resizer must still
    // leave the PTY alone.
    app.last_sync_area = Some(ratatui::layout::Rect::new(80, 0, 40, 24));
    app.last_panel_inner = (78, 24);
    app.resize_interactive_agents();
    assert_eq!(
        (
            app.terminal_agents[0].last_pty_cols,
            app.terminal_agents[0].last_pty_rows
        ),
        (80, 24),
        "a tick mid-drag must not resize the PTY either"
    );

    assert!(handle_panel_border_drag(&mut app, &release(80, 5)));
    assert!(!app.activity_panel_dragging);
    // Body 120, user 40, chrome 2: the pane inner is 78. The warp-mode
    // terminal keeps 1 row for its input box.
    assert_eq!(
        (
            app.terminal_agents[0].last_pty_cols,
            app.terminal_agents[0].last_pty_rows
        ),
        (78, 23),
        "release resizes the PTY once, to the dragged width"
    );
    app.terminal_agents[0].kill();
}

#[test]
fn drag_is_ignored_while_a_remote_owns_the_size() {
    let mut app = drag_app();
    app.terminal_agents[0].remote_size = Some((60, 20));
    assert!(!handle_panel_border_drag(&mut app, &press(90, 5)));
    assert!(!app.activity_panel_dragging);
    assert!(app.activity_panel_user_width.is_none());
    app.terminal_agents[0].kill();
}

#[test]
fn drag_release_saves_width_via_daemon_config_set() {
    use crate::application::ports::StateRepository;
    use crate::tui::mcp_client::test_support::spawn_fake_daemon;

    let fake = spawn_fake_daemon(serde_json::json!({
        "content": [{ "type": "text", "text": "{}" }],
        "isError": false
    }));
    let mut app = drag_app();
    app.db.set_state("port", &fake.port).unwrap();

    assert!(handle_panel_border_drag(&mut app, &press(90, 5)));
    assert!(handle_panel_border_drag(&mut app, &drag_to(80, 5)));
    assert!(handle_panel_border_drag(&mut app, &release(80, 5)));

    let calls = fake.recorded_calls();
    assert_eq!(calls.len(), 1, "exactly one daemon call: {calls:?}");
    assert_eq!(calls[0]["name"], "config");
    assert_eq!(
        calls[0]["arguments"],
        serde_json::json!({ "action": "set", "key": "activity_panel_width", "value": "40" })
    );
    app.terminal_agents[0].kill();
}

#[test]
fn drag_release_rpc_error_banner_names_the_error() {
    use crate::application::ports::StateRepository;
    use crate::tui::mcp_client::test_support::spawn_fake_daemon_rpc_error;

    let fake = spawn_fake_daemon_rpc_error(-32602, "invalid type: integer 40, expected a string");
    let mut app = drag_app();
    app.db.set_state("port", &fake.port).unwrap();

    assert!(handle_panel_border_drag(&mut app, &press(90, 5)));
    assert!(handle_panel_border_drag(&mut app, &drag_to(80, 5)));
    assert!(handle_panel_border_drag(&mut app, &release(80, 5)));

    let banner = app
        .graph_action_message
        .as_ref()
        .expect("an answered RPC error must set the banner");
    assert!(banner.is_error);
    assert!(
        banner.text.contains("invalid type"),
        "banner must name the real error: {}",
        banner.text
    );
    assert!(
        !banner.text.contains("unreachable"),
        "an answered error must not say unreachable: {}",
        banner.text
    );
    app.terminal_agents[0].kill();
}

#[test]
fn drag_release_closed_port_banner_says_unreachable() {
    use crate::application::ports::StateRepository;
    use crate::tui::mcp_client::test_support::unused_port;

    // `unused_port()` frees the port before returning it, so another test's
    // fake daemon could rarely claim it first; retry with a fresh app then.
    for _ in 0..5 {
        let port = unused_port();
        let mut app = drag_app();
        app.db.set_state("port", &port).unwrap();

        assert!(handle_panel_border_drag(&mut app, &press(90, 5)));
        assert!(handle_panel_border_drag(&mut app, &drag_to(80, 5)));
        assert!(handle_panel_border_drag(&mut app, &release(80, 5)));

        let unreachable = app.graph_action_message.as_ref().is_some_and(|banner| {
            banner.is_error && banner.text == "activity panel width not saved: daemon unreachable"
        });
        app.terminal_agents[0].kill();
        if unreachable {
            return;
        }
    }
    panic!("closed port kept getting claimed by another test after 5 attempts");
}
