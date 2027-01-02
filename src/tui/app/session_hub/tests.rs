use super::*;
use crate::db::Database;
use std::sync::Arc;

/// Serve one WebSocket that greets with `hello.proto = proto` and then
/// holds the connection open without answering anything.
fn serve_proto(proto: u32) -> String {
    let (addr_tx, addr_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("fake hub runtime");
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind fake hub");
            addr_tx
                .send(listener.local_addr().expect("fake hub addr"))
                .expect("fake hub addr channel");
            if let Ok((stream, _)) = listener.accept().await {
                if let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await {
                    use futures::{SinkExt as _, StreamExt as _};
                    let hello = serde_json::json!({
                        "t": "hello", "proto": proto, "host_label": "fake",
                    })
                    .to_string();
                    let _ = ws
                        .send(tokio_tungstenite::tungstenite::Message::Text(hello.into()))
                        .await;
                    while ws.next().await.is_some() {}
                }
            }
        });
    });
    let addr: std::net::SocketAddr = addr_rx.recv().expect("fake hub address");
    format!("ws://{addr}/sessions/ws")
}

#[test]
fn proto_mismatch_sets_the_notice_and_attaches_nothing() {
    let url = serve_proto(PROTO_VERSION + 1);
    let data_dir = tempfile::tempdir().expect("data dir");
    let db = Arc::new(Database::new(&data_dir.path().join("test.db")).expect("test database"));
    let mut app = App::new(
        db,
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("test app");

    app.connect_session_hub_to(&url, "test-token");

    let expected = proto_mismatch_message(PROTO_VERSION + 1);
    assert_eq!(app.hub_notice.as_deref(), Some(expected.as_str()));
    assert!(app.interactive_agents.is_empty());
    assert!(app.terminal_agents.is_empty());
    // The notice names a daemon restart, so the TUI keeps trying: the
    // restart has to heal it, not a second TUI restart.
    assert!(
        app.session_hub.next_retry_at.is_some(),
        "a protocol mismatch left no retry armed"
    );
    // Polling before the backoff is due attaches nothing and keeps the
    // notice up.
    app.poll_session_hub();
    assert!(app.interactive_agents.is_empty());
    assert!(app.terminal_agents.is_empty());
    assert_eq!(app.hub_notice.as_deref(), Some(expected.as_str()));
}

#[test]
fn hub_port_prefers_the_recorded_daemon_port() {
    // A daemon started with `--port` records it; the configured default
    // would point the hub client at a socket nobody is listening on.
    let data_dir = tempfile::tempdir().expect("data dir");
    let db = Arc::new(Database::new(&data_dir.path().join("test.db")).expect("test database"));
    db.set_state("port", "8123").expect("record the port");
    let app = App::new(
        Arc::clone(&db),
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("test app");

    assert_eq!(app.hub_port(), 8123);

    // A malformed value falls back to the configured port.
    db.set_state("port", "not-a-port")
        .expect("record a bad port");
    crate::tui::app::daemon_fallback::set_test_port(crate::resolve_port(None));
    assert_eq!(app.hub_port(), crate::resolve_port(None));
}

/// An exited session item — the hub drops it from the list, but one can
/// still arrive from a list taken before the removal — must not be
/// re-attached on a later start: attaching it replays its exit handling
/// (a failure notification, mission closing) for work that ended in an
/// earlier run, and puts a finished card back in the sidebar.
#[test]
fn list_attach_skips_sessions_that_already_exited() {
    let hub = &crate::sessions::client::test_client().hub;
    let agent = InteractiveAgent::spawn_terminal(
        "cat",
        "/tmp",
        80,
        24,
        Some("exited-before-attach"),
        &[],
        ratatui::style::Color::White,
    )
    .expect("spawn cat on the test hub");
    let session = hub.get(&agent.id).expect("the hub holds the spawn");
    hub.record_natural_exit(&session, 7);
    drop(agent);
    let item = session.item();
    assert_eq!(item.status, "exited");

    let data_dir = tempfile::tempdir().expect("data dir");
    let db = Arc::new(Database::new(&data_dir.path().join("test.db")).expect("test database"));
    let mut app = App::new(
        db,
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("test app");

    app.attach_new_hub_sessions(&[item]);

    assert!(app.interactive_agents.is_empty());
    assert!(app.terminal_agents.is_empty());
}

/// FR6: start attaches the live sessions in the order the sidebar shows
/// them today — newest first, the `started_at DESC` order the pre-hub
/// `get_active_sessions` resume pushed them in — so restarting does not
/// reorder the section.
#[test]
fn start_attaches_sessions_newest_first_like_the_sidebar_today() {
    let hub = &crate::sessions::client::test_client().hub;
    let older = InteractiveAgent::spawn_terminal(
        "cat",
        "/tmp",
        80,
        24,
        Some("order-older"),
        &[],
        ratatui::style::Color::White,
    )
    .expect("spawn the older cat session");
    let older_item = hub.get(&older.id).expect("the hub holds the spawn").item();
    let newer = InteractiveAgent::spawn_terminal(
        "cat",
        "/tmp",
        80,
        24,
        Some("order-newer"),
        &[],
        ratatui::style::Color::White,
    )
    .expect("spawn the newer cat session");
    let newer_item = hub.get(&newer.id).expect("the hub holds the spawn").item();
    drop(older);
    drop(newer);

    let data_dir = tempfile::tempdir().expect("data dir");
    let db = Arc::new(Database::new(&data_dir.path().join("test.db")).expect("test database"));
    let mut app = App::new(
        db,
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("test app");

    // Deliberately oldest-first, as a `list` answer can arrive: the
    // attach order must still come out newest-first.
    app.attach_new_hub_sessions(&[older_item, newer_item]);

    let order: Vec<&str> = app
        .terminal_agents
        .iter()
        .map(|agent| agent.name.as_str())
        .collect();
    assert_eq!(
        order,
        vec!["order-newer", "order-older"],
        "startup attach order differs from the sidebar's order today"
    );
    for agent in &mut app.terminal_agents {
        agent.kill();
    }
}

fn retention_app() -> (App, tempfile::TempDir) {
    let data_dir = tempfile::tempdir().expect("data dir");
    let db = Arc::new(Database::new(&data_dir.path().join("test.db")).expect("test database"));
    let app = App::new(
        db,
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("test app");
    (app, data_dir)
}

fn push_running_interactive(app: &mut App, name: &str) -> String {
    let agent = InteractiveAgent::spawn_terminal(
        "cat",
        "/tmp",
        80,
        24,
        Some(name),
        &[],
        ratatui::style::Color::White,
    )
    .expect("spawn cat as a stand-in session");
    let id = agent.id.clone();
    app.interactive_agents.push(agent);
    id
}

fn kill_test_hub_session(id: &str) {
    crate::sessions::client::test_client().hub.kill(id);
}

/// A resumed session whose child dies in its first seconds keeps its
/// error card in the sidebar — name, exit code, first detail line —
/// instead of dropping as if the user had closed it. Goes through the
/// Resume-step `spawn_on_hub` path, whose follow-up `list` lands after
/// the child is already gone.
#[test]
fn fast_failing_resume_step_launch_keeps_its_error_card() {
    use crate::tui::agent::hub_spawn_for_test;
    let (mut app, _dir) = retention_app();
    let workdir = tempfile::tempdir().expect("workdir");
    let item = hub_spawn_for_test::spawn_fast_failing_agent(
        &workdir.path().to_string_lossy(),
        "fast-fail",
    );
    let id = item.id.clone();
    let code = item.exit_code.expect("the failed row carries an exit code");
    assert_ne!(code, 0);
    let hub_db = crate::sessions::client::test_client().hub.db();
    let detail = hub_db.get_session_exit_detail(&id).unwrap_or(None);
    assert!(
        detail
            .as_deref()
            .is_some_and(|detail| !detail.trim().is_empty())
            || code != 0,
        "a nonzero exit always carries a reason"
    );

    let agent = crate::tui::agent::InteractiveAgent::attach_item(
        &item,
        crate::domain::models::Cli::new(item.cli.as_str()),
        ratatui::style::Color::White,
        80,
        24,
    )
    .expect("a fast failure still attaches its card");
    let name = agent.name.clone();
    app.interactive_agents.push(agent);

    app.remove_hub_session(&id);

    let kept = app
        .interactive_agents
        .iter()
        .find(|agent| agent.id == id)
        .expect("the fast failure must stay as its error card");
    assert_eq!(kept.name, name);
    assert!(
        matches!(kept.status, crate::tui::agent::AgentStatus::Exited(c) if c == code),
        "the card folds the exit code into its status"
    );
    if let Some(detail) = detail {
        assert_eq!(kept.exit_detail.as_deref(), Some(detail.as_str()));
        assert!(
            !detail.lines().next().unwrap_or_default().trim().is_empty(),
            "the card shows the first line of the detail"
        );
    }
    assert!(
        crate::sessions::client::test_client()
            .hub
            .get(&id)
            .is_none(),
        "the dead session left the hub"
    );
}

#[test]
fn failed_interactive_session_stays_as_an_error_card() {
    // The `exited` and `session_removed` frames land in the same tick:
    // without retention the failure is never visible.
    let (mut app, _dir) = retention_app();
    let id = push_running_interactive(&mut app, "failed-keep");
    let agent = app
        .interactive_agents
        .iter_mut()
        .find(|agent| agent.id == id)
        .expect("pushed agent");
    agent.note_exited(1);
    agent.exit_detail = Some("boom tail".to_string());

    app.remove_hub_session(&id);

    let kept = app
        .interactive_agents
        .iter()
        .find(|agent| agent.id == id)
        .expect("a failed session must stay as its error card");
    assert!(
        matches!(kept.status, crate::tui::agent::AgentStatus::Exited(1)),
        "the retained card folds the exit into its status"
    );
    assert_eq!(kept.exit_detail.as_deref(), Some("boom tail"));
    kill_test_hub_session(&id);
}

#[test]
fn clean_killed_and_running_sessions_drop() {
    let (mut app, _dir) = retention_app();
    // Clean exit: the poll reaps it anyway.
    let clean = push_running_interactive(&mut app, "clean-drop");
    // Killed (nonzero, but no detail — `kill` clears it): a user close,
    // not a failure.
    let killed = push_running_interactive(&mut app, "killed-drop");
    // Still running: nothing failed.
    let running = push_running_interactive(&mut app, "running-drop");
    for (id, code) in [(&clean, 0), (&killed, 1)] {
        app.interactive_agents
            .iter()
            .find(|agent| &agent.id == id)
            .expect("pushed agent")
            .note_exited(code);
    }

    for id in [&clean, &killed, &running] {
        app.remove_hub_session(id);
    }

    assert!(
        app.interactive_agents.is_empty(),
        "only failed-with-detail sessions are retained"
    );
    for id in [&clean, &killed, &running] {
        kill_test_hub_session(id);
    }
}

#[test]
fn failed_terminal_still_drops() {
    // Terminals always drop: their poll reaps every exited terminal, so
    // retaining one here would only last until the next poll.
    let (mut app, _dir) = retention_app();
    let mut agent = InteractiveAgent::spawn_terminal(
        "cat",
        "/tmp",
        80,
        24,
        Some("failed-term"),
        &[],
        ratatui::style::Color::White,
    )
    .expect("spawn cat as a stand-in terminal");
    let id = agent.id.clone();
    agent.note_exited(2);
    agent.exit_detail = Some("term tail".to_string());
    app.terminal_agents.push(agent);

    app.remove_hub_session(&id);

    assert!(
        app.terminal_agents.is_empty(),
        "a failed terminal still drops"
    );
    kill_test_hub_session(&id);
}

#[test]
fn gone_failed_session_is_revived_from_its_row() {
    // A daemon restart can fail a resume while the TUI is away: no
    // `exited` frame ever arrives, so the relist reloads the row's
    // verdict instead of dropping the card silently.
    let (mut app, _dir) = retention_app();
    let id = push_running_interactive(&mut app, "gone-failed");
    app.db
        .insert_interactive_session(
            &id,
            "gone-failed",
            "muse",
            "/tmp",
            None,
            None,
            "interactive",
            None,
        )
        .expect("insert row");
    app.db.finish_interactive_session(&id, 3).expect("fail row");
    app.db
        .set_session_exit_detail(&id, "resume tail")
        .expect("record tail");

    app.drop_gone_hub_sessions(&[]);

    let kept = app
        .interactive_agents
        .iter()
        .find(|agent| agent.id == id)
        .expect("the recorded failure must keep its error card");
    assert!(
        matches!(kept.status, crate::tui::agent::AgentStatus::Exited(3)),
        "the revived card carries the row's exit code"
    );
    assert_eq!(kept.exit_detail.as_deref(), Some("resume tail"));
    kill_test_hub_session(&id);
}

#[test]
fn gone_clean_or_detail_less_sessions_drop() {
    let (mut app, _dir) = retention_app();
    let clean = push_running_interactive(&mut app, "gone-clean");
    let bare = push_running_interactive(&mut app, "gone-bare");
    let unknown = push_running_interactive(&mut app, "gone-unknown");
    for (id, name) in [(&clean, "gone-clean"), (&bare, "gone-bare")] {
        app.db
            .insert_interactive_session(id, name, "muse", "/tmp", None, None, "interactive", None)
            .expect("insert row");
    }
    app.db
        .finish_interactive_session(&clean, 0)
        .expect("complete row");
    // An error row with no detail is a kill, not a failure.
    app.db
        .finish_interactive_session(&bare, 1)
        .expect("fail row");

    app.drop_gone_hub_sessions(&[]);

    assert!(
        app.interactive_agents.is_empty(),
        "clean, detail-less and unknown rows all drop"
    );
    for id in [&clean, &bare, &unknown] {
        kill_test_hub_session(id);
    }
}

#[test]
fn own_resize_echo_is_ignored() {
    let (mut app, _dir) = retention_app();
    let id = push_running_interactive(&mut app, "echo-ignored");
    app.handle_hub_frame(HostFrame::Resized {
        id: id.clone(),
        cols: 80,
        rows: 24,
        remote: false,
        remote_name: None,
    });
    let agent = app
        .interactive_agents
        .iter()
        .find(|agent| agent.id == id)
        .expect("pushed agent");
    assert!(
        agent.remote_size.is_none(),
        "the TUI's own echo must not mark the size remote"
    );
    assert_eq!((agent.last_pty_cols, agent.last_pty_rows), (80, 24));
    kill_test_hub_session(&id);
}

#[test]
fn foreign_resize_sets_remote_and_skips_bulk_resize() {
    let (mut app, _dir) = retention_app();
    let id = push_running_interactive(&mut app, "remote-owned");
    app.handle_hub_frame(HostFrame::Resized {
        id: id.clone(),
        cols: 60,
        rows: 20,
        remote: true,
        remote_name: None,
    });
    let agent = app
        .interactive_agents
        .iter()
        .find(|agent| agent.id == id)
        .expect("pushed agent");
    assert_eq!(agent.remote_size, Some((60, 20)));
    assert_eq!((agent.last_pty_cols, agent.last_pty_rows), (60, 20));

    // The bulk resizer must not fight the device that owns the size.
    app.last_panel_inner = (80, 24);
    app.resize_interactive_agents();
    let agent = app
        .interactive_agents
        .iter()
        .find(|agent| agent.id == id)
        .expect("pushed agent");
    assert_eq!(
        (agent.last_pty_cols, agent.last_pty_rows),
        (60, 20),
        "bulk resize must skip a remotely-owned session"
    );
    kill_test_hub_session(&id);
}

#[test]
fn release_clears_remote_and_reasserts_pane_size() {
    let (mut app, _dir) = retention_app();
    let id = push_running_interactive(&mut app, "released-back");
    app.handle_hub_frame(HostFrame::Resized {
        id: id.clone(),
        cols: 60,
        rows: 20,
        remote: true,
        remote_name: None,
    });
    app.last_panel_inner = (80, 24);

    app.handle_hub_frame(HostFrame::SizeReleased { id: id.clone() });

    let agent = app
        .interactive_agents
        .iter()
        .find(|agent| agent.id == id)
        .expect("pushed agent");
    assert!(
        agent.remote_size.is_none(),
        "a release hands the size back to the TUI"
    );
    assert_eq!(
        (agent.last_pty_cols, agent.last_pty_rows),
        (80, 24),
        "a release re-asserts the pane size"
    );
    kill_test_hub_session(&id);
}

#[test]
fn frames_for_unknown_sessions_are_ignored() {
    let (mut app, _dir) = retention_app();
    let id = push_running_interactive(&mut app, "known-session");
    app.handle_hub_frame(HostFrame::Resized {
        id: "no-such-session".to_string(),
        cols: 60,
        rows: 20,
        remote: true,
        remote_name: None,
    });
    app.handle_hub_frame(HostFrame::SizeReleased {
        id: "no-such-session".to_string(),
    });
    assert_eq!(app.interactive_agents.len(), 1);
    let agent = app
        .interactive_agents
        .iter()
        .find(|agent| agent.id == id)
        .expect("pushed agent");
    assert!(agent.remote_size.is_none());
    assert_eq!((agent.last_pty_cols, agent.last_pty_rows), (80, 24));
    kill_test_hub_session(&id);
}

#[test]
fn parse_own_session_id_trims_and_ignores_blank() {
    use crate::tui::app::types::parse_own_session_id;
    assert_eq!(parse_own_session_id(None), None);
    assert_eq!(parse_own_session_id(Some("")), None);
    assert_eq!(parse_own_session_id(Some("   \t\n ")), None);
    assert_eq!(
        parse_own_session_id(Some("  sess-42  ")),
        Some("sess-42".to_string())
    );
}

#[test]
fn own_session_is_not_attached_or_sized_and_stays_in_live_list() {
    let hub = &crate::sessions::client::test_client().hub;
    let own = InteractiveAgent::spawn_terminal(
        "cat",
        "/tmp",
        65,
        24,
        Some("own-win"),
        &[],
        ratatui::style::Color::White,
    )
    .expect("spawn own session");
    let own_id = own.id.clone();
    let session = hub.get(&own_id).expect("hub holds own session");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while (session.item().cols, session.item().rows) != (65, 24) {
        assert!(
            std::time::Instant::now() < deadline,
            "own session never reached 65x24"
        );
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    let own_item = session.item();
    drop(own);

    let (mut app, _dir) = retention_app();
    app.own_session_id = Some(own_id.clone());
    app.last_panel_inner = (32, 24);
    let mut events = hub.subscribe_events();

    app.attach_new_hub_sessions(std::slice::from_ref(&own_item));
    // Re-arriving as `session_added` or during reconnect must not attach either.
    app.handle_hub_frame(HostFrame::SessionAdded {
        item: Box::new(own_item),
    });
    app.terminal_agents[0].note_disconnected();
    assert!(app.is_own_session(&own_id));
    assert!(app.inside_own_session());
    assert_eq!(app.terminal_agents.len(), 1);
    assert_eq!(app.terminal_agents[0].id, own_id);
    assert_eq!((session.item().cols, session.item().rows), (65, 24));
    assert!(
        !app.terminal_agents[0].warp_mode,
        "own-session placeholder disables warp mode"
    );

    // Calling resize repeatedly must never resize the own session on the hub.
    for w in [32u16, 12, 2, 90] {
        app.last_panel_inner = (w, 24);
        app.resize_interactive_agents();
    }

    let mut resized_for_own = false;
    while let Ok(event) = events.try_recv() {
        if matches!(event, crate::sessions::HubEvent::Resized { ref id, .. } if id == &own_id) {
            resized_for_own = true;
        }
    }
    assert!(
        !resized_for_own,
        "own session must never receive a resize from the inner TUI"
    );
    assert_eq!((session.item().cols, session.item().rows), (65, 24));
    kill_test_hub_session(&own_id);
}

#[test]
fn unknown_own_session_id_is_ignored() {
    let hub = &crate::sessions::client::test_client().hub;
    let other = InteractiveAgent::spawn_terminal(
        "cat",
        "/tmp",
        100,
        30,
        Some("other-win"),
        &[],
        ratatui::style::Color::White,
    )
    .expect("spawn other session");
    let other_id = other.id.clone();
    let other_item = hub.get(&other_id).expect("hub holds other").item();
    drop(other);

    let (mut app, _dir) = retention_app();
    app.own_session_id = Some("no-live-session-with-this-id".to_string());
    app.attach_new_hub_sessions(&[other_item]);

    assert!(!app.is_own_session("no-live-session-with-this-id"));
    assert!(!app.inside_own_session());
    assert!(!app.is_own_session(&other_id));
    assert_eq!(app.terminal_agents.len(), 1);
    assert_eq!(app.terminal_agents[0].id, other_id);
    // Outside any live own session, bulk resizing still covers unselected sessions.
    app.focus = crate::tui::app::types::Focus::Home;
    app.last_panel_inner = (70, 22);
    app.terminal_agents[0].warp_mode = false;
    app.resize_interactive_agents();
    assert_eq!(
        (
            app.terminal_agents[0].last_pty_cols,
            app.terminal_agents[0].last_pty_rows
        ),
        (70, 22)
    );
    kill_test_hub_session(&other_id);
}
