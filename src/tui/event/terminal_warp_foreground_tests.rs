//! Keys with a foreground program: an assistant that paints a `❯ ` marker
//! and waits for arrow keys keeps them, and the command box never draws
//! over it. Works the same whether the program was started from the box
//! or typed directly.

use std::sync::{Arc, Mutex};

use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use ratatui::style::Color;
use tempfile::{tempdir, NamedTempFile};

use super::terminal_warp::handle_terminal_warp_key;
use crate::db::Database;
use crate::tui::agent::InteractiveAgent;
use crate::tui::app::types::{AgentEntry, App, Focus};

fn spawn_term(name: &str) -> InteractiveAgent {
    InteractiveAgent::spawn_terminal("cat", "/tmp", 80, 24, Some(name), &[], Color::White)
        .expect("spawn terminal")
}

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

fn screen_with(agent: &InteractiveAgent, bytes: &[u8]) {
    agent.vt.lock().expect("lock vt").process(bytes);
}

#[test]
fn a_prompt_painting_program_in_the_foreground_gets_its_arrow_keys() {
    let mut agent = spawn_term("arrows-fg");
    screen_with(&agent, "❯ ".as_bytes());
    agent.note_foreground(false);
    agent.poll();
    let written = Arc::new(Mutex::new(Vec::new()));
    agent.test_sink = Some(Arc::clone(&written));
    let mut app = test_app(agent);

    // Through the warp dispatcher, not the direct handler: without the
    // foreground report this Up would be swallowed by the command box.
    handle_terminal_warp_key(&mut app, 0, KeyCode::Up, KeyModifiers::NONE).expect("arrow key");
    assert!(
        !written.lock().expect("lock written").is_empty(),
        "the arrow reaches the program"
    );
    app.terminal_agents[0].kill();
}

#[test]
fn a_program_started_from_the_box_keeps_its_arrow_keys() {
    let mut agent = spawn_term("arrows-box-start");
    screen_with(&agent, b"$ ");
    // The program was submitted from the box, then painted its own prompt.
    agent.latch_warp_command();
    screen_with(&agent, "❯ ".as_bytes());
    agent.note_foreground(false);
    agent.poll();
    assert!(
        agent.should_bypass_warp_input(),
        "the submit latch plus the foreground report keep the box away"
    );
    let written = Arc::new(Mutex::new(Vec::new()));
    agent.test_sink = Some(Arc::clone(&written));
    let mut app = test_app(agent);

    handle_terminal_warp_key(&mut app, 0, KeyCode::Up, KeyModifiers::NONE).expect("arrow key");
    assert!(
        !written.lock().expect("lock written").is_empty(),
        "the arrow reaches the program started from the box"
    );
    app.terminal_agents[0].kill();
}

#[test]
fn the_shell_prompt_keeps_the_command_box_for_arrow_keys() {
    let mut agent = spawn_term("arrows-shell");
    screen_with(&agent, b"$ ");
    let written = Arc::new(Mutex::new(Vec::new()));
    agent.test_sink = Some(Arc::clone(&written));
    let mut app = test_app(agent);
    assert!(
        !app.terminal_agents[0].should_bypass_warp_input(),
        "at the shell prompt the command box stays in charge of the keys"
    );

    handle_terminal_warp_key(&mut app, 0, KeyCode::Up, KeyModifiers::NONE).expect("arrow key");
    assert!(
        written.lock().expect("lock written").is_empty(),
        "the arrow is handled by the box, not sent to the shell"
    );
    app.terminal_agents[0].kill();
}
