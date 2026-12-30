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
