//! Keyboard input, scroll reset and the input buffer for the focused agent.
//! Split out of `agent_focus.rs` to keep every production file within the
//! file-size gate.

use anyhow::Result;
use ratatui::crossterm::event::{KeyCode, KeyModifiers};

use super::super::terminal_warp::{
    handle_terminal_direct_pty_key, handle_terminal_warp_key, record_terminal_command,
};
use super::{focused_agent, focused_agent_mut, FocusedAgent};
use crate::tui::agent::key_to_bytes;
use crate::tui::agent::pty::agent_key_to_bytes;
use crate::tui::app::types::App;

pub(super) fn reset_scroll_on_input(app: &mut App, target: FocusedAgent, code: KeyCode) {
    if !matches!(
        code,
        KeyCode::Char(_) | KeyCode::Enter | KeyCode::Backspace | KeyCode::Tab
    ) {
        return;
    }

    let Some(agent) = focused_agent_mut(app, target) else {
        return;
    };
    if agent.scroll_offset == 0 {
        return;
    }

    agent.scroll_offset = 0;
}

pub(super) fn handle_target_input(
    app: &mut App,
    target: FocusedAgent,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> Result<bool> {
    if target_is_own_session(app, target) {
        return Ok(false);
    }
    match target {
        FocusedAgent::Interactive(idx) => {
            handle_interactive_input(app, idx, code, modifiers);
            Ok(false)
        }
        FocusedAgent::Terminal(idx) => handle_terminal_input(app, idx, code, modifiers),
    }
}

fn target_is_own_session(app: &App, target: FocusedAgent) -> bool {
    focused_agent(app, target).is_some_and(|agent| app.is_own_session(&agent.id))
}

fn handle_interactive_input(app: &mut App, idx: usize, code: KeyCode, modifiers: KeyModifiers) {
    let target = FocusedAgent::Interactive(idx);
    let mod_enter =
        modifiers.intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL | KeyModifiers::ALT);
    if code == KeyCode::Enter && mod_enter {
        let _ = with_input_buffer_mut(app, target, |input| input.push('\n'));
        return;
    }
    if code == KeyCode::Enter {
        record_interactive_prompt(app, idx);
        clear_input_buffer(app, target);
        return;
    }

    track_plain_input(app, target, code, modifiers);
}

fn record_interactive_prompt(app: &mut App, idx: usize) {
    let Some(sensitive) = app
        .interactive_agents
        .get(idx)
        .map(|agent| agent.is_sensitive_input_active())
    else {
        return;
    };
    if sensitive {
        return;
    }

    let Some(captured) = trimmed_input_buffer(app, FocusedAgent::Interactive(idx)) else {
        return;
    };
    if captured.is_empty() {
        return;
    }

    if let Some(agent) = app.interactive_agents.get_mut(idx) {
        agent.record_prompt(&captured);
    }
}

fn handle_terminal_input(
    app: &mut App,
    idx: usize,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> Result<bool> {
    if code == KeyCode::Char('w') && modifiers.contains(KeyModifiers::CONTROL) {
        toggle_terminal_warp_mode(app, idx);
        return Ok(true);
    }

    let Some(warp_mode) = app.terminal_agents.get(idx).map(|agent| agent.warp_mode) else {
        return Ok(false);
    };
    if warp_mode {
        return handle_terminal_warp_input(app, idx, code, modifiers);
    }

    track_terminal_input(app, idx, code, modifiers);
    Ok(false)
}

fn toggle_terminal_warp_mode(app: &mut App, idx: usize) {
    let Some(agent) = app.terminal_agents.get_mut(idx) else {
        return;
    };
    agent.warp_mode = !agent.warp_mode;
    agent.warp_passthrough = false;
    // Manual override in both directions: the automatic rule re-asserts on
    // the next submit or prompt return.
    agent.warp_command_running = false;
}

fn handle_terminal_warp_input(
    app: &mut App,
    idx: usize,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> Result<bool> {
    let Some(agent) = app.terminal_agents.get_mut(idx) else {
        return Ok(true);
    };
    agent.refresh_warp_command_state();
    let bypass = agent.should_bypass_warp_input();
    if bypass {
        handle_terminal_direct_pty_key(app, idx, code, modifiers)?;
        return Ok(true);
    }

    handle_terminal_warp_key(app, idx, code, modifiers)?;
    Ok(true)
}

fn track_terminal_input(app: &mut App, idx: usize, code: KeyCode, modifiers: KeyModifiers) {
    let target = FocusedAgent::Terminal(idx);
    if code == KeyCode::Enter {
        let captured = trimmed_input_buffer(app, target).unwrap_or_default();
        record_terminal_command(app, idx, &captured);
        clear_input_buffer(app, target);
        return;
    }
    if code == KeyCode::Tab {
        return;
    }

    track_plain_input(app, target, code, modifiers);
}

fn track_plain_input(app: &mut App, target: FocusedAgent, code: KeyCode, modifiers: KeyModifiers) {
    let KeyCode::Char(ch) = code else {
        if code == KeyCode::Backspace {
            pop_input_buffer(app, target);
        }
        return;
    };
    if modifiers.contains(KeyModifiers::CONTROL) {
        return;
    }

    let _ = with_input_buffer_mut(app, target, |input| input.push(ch));
}

fn trimmed_input_buffer(app: &App, target: FocusedAgent) -> Option<String> {
    let agent = focused_agent(app, target)?;
    let Ok(input) = agent.input_buffer.lock() else {
        return None;
    };

    Some(input.trim().to_string())
}

fn with_input_buffer_mut<R>(
    app: &mut App,
    target: FocusedAgent,
    f: impl FnOnce(&mut String) -> R,
) -> Option<R> {
    let agent = focused_agent_mut(app, target)?;
    let Ok(mut input) = agent.input_buffer.lock() else {
        return None;
    };

    Some(f(&mut input))
}

fn clear_input_buffer(app: &mut App, target: FocusedAgent) {
    let _ = with_input_buffer_mut(app, target, String::clear);
}

fn pop_input_buffer(app: &mut App, target: FocusedAgent) {
    let _ = with_input_buffer_mut(app, target, |input| {
        input.pop();
    });
}

pub(super) fn forward_key_to_focused_agent(
    app: &mut App,
    target: FocusedAgent,
    code: KeyCode,
    modifiers: KeyModifiers,
) {
    if target_is_own_session(app, target) {
        return;
    }
    // CT26: swallow a copy-reflex Ctrl+C before it becomes a byte on the PTY
    // (see `event::ctrl_c`). Every other key, and every terminal pane, falls
    // through to today's forwarding unchanged.
    if super::super::ctrl_c::handle_ctrl_c(app, target, code, modifiers) {
        return;
    }
    let bytes = match target {
        FocusedAgent::Interactive(_) => agent_key_to_bytes(code, modifiers),
        FocusedAgent::Terminal(_) => key_to_bytes(code, modifiers),
    };
    if bytes.is_empty() {
        return;
    }

    let Some(agent) = focused_agent_mut(app, target) else {
        return;
    };
    let _ = agent.write_to_pty(&bytes);
}

#[cfg(test)]
mod warp_toggle_override_tests {
    use super::*;
    use crate::db::Database;
    use crate::tui::agent::InteractiveAgent;
    use crate::tui::app::types::{AgentEntry, Focus};
    use ratatui::style::Color;
    use std::sync::{Arc, Mutex};
    use tempfile::{tempdir, NamedTempFile};

    fn test_app(agent: InteractiveAgent) -> App {
        let tmp = NamedTempFile::new().expect("create temp database");
        let db = Arc::new(Database::new(&tmp.path().to_path_buf()).expect("create database"));
        let data_dir = tempdir().expect("create data directory");
        let mut app = App::new(
            db,
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .expect("create app");
        app.terminal_agents.push(agent);
        app.agents = vec![AgentEntry::Terminal(0)];
        app.selected = 0;
        app.focus = Focus::Agent;
        app
    }

    fn warp_active(app: &App) -> bool {
        app.terminal_agents
            .first()
            .is_some_and(|agent| agent.warp_mode && !agent.should_bypass_warp_input())
    }

    fn buffer_text(app: &App) -> String {
        app.terminal_agents
            .first()
            .expect("terminal agent")
            .input_buffer
            .lock()
            .expect("lock input buffer")
            .clone()
    }

    fn press(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
        handle_terminal_input(app, 0, code, modifiers).expect("terminal input");
    }

    fn ctrl_w(app: &mut App) {
        press(app, KeyCode::Char('w'), KeyModifiers::CONTROL);
    }

    #[test]
    fn toggle_clears_the_latch_both_ways_and_submit_reasserts() {
        let mut agent = InteractiveAgent::spawn_terminal(
            "cat",
            "/tmp",
            80,
            24,
            Some("toggle-override"),
            &[],
            Color::White,
        )
        .expect("spawn terminal");
        let written = Arc::new(Mutex::new(Vec::new()));
        agent.test_sink = Some(Arc::clone(&written));
        let mut app = test_app(agent);

        // Submit latches; the box withdraws.
        {
            let agent = app.terminal_agents.first().expect("terminal agent");
            let buf = agent.input_buffer.clone();
            buf.lock().expect("lock buffer").push_str("sleep 9");
            app.terminal_agents
                .first_mut()
                .expect("terminal agent")
                .warp_cursor = 7;
        }
        press(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(
            app.terminal_agents
                .first()
                .expect("terminal agent")
                .warp_command_running
        );
        assert!(!warp_active(&app));

        // Warp -> native clears the latch (override, direction one).
        ctrl_w(&mut app);
        let agent = app.terminal_agents.first().expect("terminal agent");
        assert!(!agent.warp_mode);
        assert!(!agent.warp_command_running);

        // A command is still running behind the native pane; toggling back
        // clears the latch again so the box comes back anyway (direction two).
        let agent = app.terminal_agents.first_mut().expect("terminal agent");
        agent.warp_command_running = true;
        agent.vt.lock().expect("lock vt").process(b"? Pick one: ");
        ctrl_w(&mut app);
        let agent = app.terminal_agents.first().expect("terminal agent");
        assert!(agent.warp_mode);
        assert!(!agent.warp_command_running);
        assert!(warp_active(&app), "box back despite the running command");

        // During the override keys go back to the box, not the PTY.
        written.lock().expect("lock sink").clear();
        press(&mut app, KeyCode::Char('y'), KeyModifiers::NONE);
        assert_eq!(buffer_text(&app), "y");
        assert!(written.lock().expect("lock sink").is_empty());

        // The next submit re-asserts the automatic rule.
        press(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(
            app.terminal_agents
                .first()
                .expect("terminal agent")
                .warp_command_running
        );
        assert!(!warp_active(&app));
        app.terminal_agents
            .first_mut()
            .expect("terminal agent")
            .kill();
    }

    #[test]
    fn warp_key_path_returns_the_box_at_an_idle_prompt() {
        let mut agent = InteractiveAgent::spawn_terminal(
            "cat",
            "/tmp",
            80,
            24,
            Some("key-refresh"),
            &[],
            Color::White,
        )
        .expect("spawn terminal");
        let written = Arc::new(Mutex::new(Vec::new()));
        agent.test_sink = Some(Arc::clone(&written));
        let mut app = test_app(agent);
        // Latch staged as a submit would; the shell is already back.
        let agent = app.terminal_agents.first_mut().expect("terminal agent");
        agent.warp_command_running = true;
        agent.vt.lock().expect("lock vt").process(b"user@host:~$ ");

        press(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);

        assert!(
            !app.terminal_agents
                .first()
                .expect("terminal agent")
                .warp_command_running
        );
        assert_eq!(buffer_text(&app), "x");
        assert!(written.lock().expect("lock sink").is_empty());
        assert!(warp_active(&app));
        app.terminal_agents
            .first_mut()
            .expect("terminal agent")
            .kill();
    }
}

#[cfg(test)]
mod interactive_newline_tests {
    use super::*;
    use crate::db::Database;
    use crate::tui::agent::InteractiveAgent;
    use crate::tui::app::types::{AgentEntry, Focus};
    use ratatui::style::Color;
    use std::sync::Arc;
    use tempfile::{tempdir, NamedTempFile};

    fn test_interactive_app(initial_input: &str) -> App {
        let agent = InteractiveAgent::spawn_terminal(
            "cat",
            "/tmp",
            80,
            24,
            Some("interactive-newline"),
            &[],
            Color::White,
        )
        .expect("spawn interactive agent");
        agent
            .input_buffer
            .lock()
            .expect("lock input buffer")
            .push_str(initial_input);

        let tmp = NamedTempFile::new().expect("create temp database");
        let db = Arc::new(Database::new(&tmp.path().to_path_buf()).expect("create database"));
        let data_dir = tempdir().expect("create data directory");
        let mut app = App::new(
            db,
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .expect("create app");
        app.interactive_agents.push(agent);
        app.agents = vec![AgentEntry::Interactive(0)];
        app.selected = 0;
        app.focus = Focus::Agent;
        app
    }

    #[test]
    fn modified_enter_appends_newline_without_submit() {
        let mut app = test_interactive_app("hi");

        for modifier in [
            KeyModifiers::SHIFT,
            KeyModifiers::CONTROL,
            KeyModifiers::ALT,
        ] {
            handle_interactive_input(&mut app, 0, KeyCode::Enter, modifier);
        }

        let agent = app.interactive_agents.first().expect("interactive agent");
        let buf = agent
            .input_buffer
            .lock()
            .expect("lock input buffer")
            .clone();
        assert_eq!(buf, "hi\n\n\n");
        assert!(
            agent
                .prompt_history
                .lock()
                .expect("lock prompt history")
                .is_empty(),
            "modified Enter must not record a submitted prompt"
        );

        app.interactive_agents
            .first_mut()
            .expect("interactive agent")
            .kill();
    }

    #[test]
    fn plain_enter_submits_and_clears_buffer() {
        let mut app = test_interactive_app("hi\nthere");

        handle_interactive_input(&mut app, 0, KeyCode::Enter, KeyModifiers::NONE);

        let agent = app.interactive_agents.first().expect("interactive agent");
        let buf = agent
            .input_buffer
            .lock()
            .expect("lock input buffer")
            .clone();
        assert!(buf.is_empty());
        let history = agent.prompt_history.lock().expect("lock prompt history");
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].input, "hi\nthere");
        drop(history);

        app.interactive_agents
            .first_mut()
            .expect("interactive agent")
            .kill();
    }
}
