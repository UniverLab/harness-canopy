//! Command-box state from the hub's foreground report and the submit latch.
//! Terminal children are throwaway `cat` sessions; screens are fed directly.

use std::sync::atomic::Ordering;

use ratatui::style::Color;

use crate::tui::agent::InteractiveAgent;

fn spawn_term(name: &str) -> InteractiveAgent {
    InteractiveAgent::spawn_terminal("cat", "/tmp", 80, 24, Some(name), &[], Color::White)
        .expect("spawn terminal")
}

fn feed(agent: &InteractiveAgent, bytes: &[u8]) {
    agent.vt.lock().expect("lock vt").process(bytes);
}

/// Stand in for a hub output chunk: the screen changed, `seq` advanced.
fn output(agent: &InteractiveAgent, bytes: &[u8]) {
    feed(agent, bytes);
    agent.last_seq.fetch_add(1, Ordering::Relaxed);
}

#[test]
fn a_foreground_program_takes_the_box_away_even_on_a_prompt_like_screen() {
    let mut agent = spawn_term("fg-program");
    output(&agent, "❯ ".as_bytes());
    agent.note_foreground(false);
    assert!(agent.foreground_app_active());
    assert!(agent.should_bypass_warp_input());
    agent.poll();
    assert!(
        agent.should_bypass_warp_input(),
        "a program that paints a prompt marker keeps the box away"
    );
    agent.kill();
}

#[test]
fn the_box_returns_when_the_shell_takes_the_foreground_back() {
    let mut agent = spawn_term("fg-return");
    output(&agent, b"$ ");
    agent.note_foreground(false);
    assert!(agent.should_bypass_warp_input());
    agent.note_foreground(true);
    agent.poll();
    assert!(!agent.foreground_app_active());
    assert!(!agent.should_bypass_warp_input());
    agent.kill();
}

#[test]
fn an_unknown_foreground_waits_for_the_echo_before_releasing_the_latch() {
    let mut agent = spawn_term("fg-echo");
    output(&agent, b"$ ");
    agent.latch_warp_command();
    agent.poll();
    assert!(
        agent.should_bypass_warp_input(),
        "the idle prompt still on screen must not release the box before the echo"
    );
    output(&agent, b"$ ls\r\n$ ");
    agent.poll();
    assert!(
        !agent.should_bypass_warp_input(),
        "once the echo arrived and the shell is idle the box returns"
    );
    agent.kill();
}

#[test]
fn an_idle_shell_prompt_with_no_program_shows_the_box() {
    let mut agent = spawn_term("fg-idle");
    output(&agent, b"$ ");
    assert!(agent.is_terminal);
    assert!(!agent.should_bypass_warp_input());
    agent.kill();
}
