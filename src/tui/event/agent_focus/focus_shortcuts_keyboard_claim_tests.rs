use super::*;
use crate::db::Database;
use crate::domain::models::Cli;
use ratatui::style::Color;
use std::sync::Arc;
use tempfile::tempdir;

fn test_db() -> Arc<Database> {
    let path = crate::test_support::temp_db_path();
    Arc::new(Database::new(&path).expect("create test db"))
}

fn spawn_cat_agent(name: &str) -> InteractiveAgent {
    InteractiveAgent::spawn(
        Cli::new("cat"),
        env!("CARGO_MANIFEST_DIR"),
        80,
        24,
        None,
        None,
        Color::Reset,
        Some(name),
        None,
        &[],
        None,
        None,
        None,
        false,
    )
    .expect("spawn cat as a stand-in interactive child")
}

fn app_with_interactive_agent(agent: InteractiveAgent) -> App {
    let db = test_db();
    let data_dir = tempdir().expect("create data dir");
    let mut app = App::new(
        Arc::clone(&db),
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("create app");
    app.interactive_agents = vec![agent];
    app.agents = vec![AgentEntry::Interactive(0)];
    app.selected = 0;
    app.focus = Focus::Agent;
    app
}

#[test]
fn reserved_focus_keys_are_leave_focus_and_frame_navigation() {
    // The list is frame navigation, plus deliberate exceptions: leave
    // focus, step between canopy's own panes, Ctrl+T for context
    // transfer, and F1 for the hub. Everything else that acts on the
    // session's content is the child's.
    assert_eq!(
        RESERVED_FOCUS_KEYS,
        [
            (KeyCode::F(10), KeyModifiers::NONE),
            (KeyCode::Up, KeyModifiers::SHIFT),
            (KeyCode::Down, KeyModifiers::SHIFT),
            (KeyCode::Left, KeyModifiers::SHIFT),
            (KeyCode::Right, KeyModifiers::SHIFT),
            (KeyCode::Char('t'), KeyModifiers::CONTROL),
            (KeyCode::F(4), KeyModifiers::SHIFT),
            (KeyCode::F(1), KeyModifiers::NONE),
        ]
    );
    assert!(is_reserved_focus_key(KeyCode::F(10), KeyModifiers::NONE));
    // Ownership of this key was reversed on purpose: the owner decided
    // context transfer is worth more than Codex's own Ctrl+T and will
    // rebind it on Codex's side.
    assert!(is_reserved_focus_key(
        KeyCode::Char('t'),
        KeyModifiers::CONTROL
    ));
    // F1 is the hub key: it must stay with canopy from inside any
    // session, claimed keyboard or not. F6 is retired (the panel pin
    // lives in F1 → Settings → TUI Appearance) and was never reserved.
    assert!(is_reserved_focus_key(KeyCode::F(1), KeyModifiers::NONE));
    assert!(!is_reserved_focus_key(KeyCode::F(6), KeyModifiers::NONE));
}

#[test]
fn shift_f4_is_reserved_but_plain_f4_is_not() {
    // CT10: Shift+F4 must survive a claimed keyboard; bare F4 stays the
    // child's so plain function keys keep working inside sessions.
    assert!(is_reserved_focus_key(KeyCode::F(4), KeyModifiers::SHIFT));
    assert!(!is_reserved_focus_key(KeyCode::F(4), KeyModifiers::NONE));
    // Matching is `contains`, not equality: a terminal reporting extra
    // modifiers alongside Shift still resolves.
    assert!(is_reserved_focus_key(
        KeyCode::F(4),
        KeyModifiers::SHIFT | KeyModifiers::CONTROL
    ));
}

#[test]
fn shift_arrows_stay_with_canopy_while_a_child_claims_the_keyboard() {
    // Regression: C23 shipped with F10 as the only reserved key, which
    // made Shift+arrows dead from inside a focused session — there was no
    // way to step to another agent without leaving focus first.
    for code in [KeyCode::Up, KeyCode::Down, KeyCode::Left, KeyCode::Right] {
        assert!(
            is_reserved_focus_key(code, KeyModifiers::SHIFT),
            "Shift+{code:?} is frame navigation and must stay with canopy"
        );
        assert!(
            !is_reserved_focus_key(code, KeyModifiers::NONE),
            "a bare arrow is the child's"
        );
    }
}

#[test]
fn kitty_negotiated_child_has_ctrl_t_reserved_for_context_transfer() {
    // Ownership of Ctrl+T was reversed on purpose (see
    // `RESERVED_FOCUS_KEYS`): Codex's real shape is Kitty-negotiated
    // without ever entering the alternate screen, and without this
    // reservation the transfer had no working entry point at all.
    let agent = spawn_cat_agent("codex-like");
    *agent.kitty_keyboard_flags.lock().expect("lock") = Some(7);
    assert!(agent.kitty_keyboard_negotiated());
    assert!(!agent.in_alternate_screen());
    let mut app = app_with_interactive_agent(agent);

    let handled = handle_focus_shortcuts(&mut app, KeyCode::Char('t'), KeyModifiers::CONTROL);

    assert!(
        handled,
        "Ctrl+T must open context transfer even with a claimed keyboard"
    );
    assert!(matches!(app.focus, Focus::ContextTransfer));
    app.interactive_agents[0].kill();
}

#[test]
fn ctrl_s_is_not_handled_and_reaches_focused_terminal_as_0x13() {
    // Without split mode, Ctrl+S must not be intercepted by the TUI and
    // must encode as 0x13 to the focused terminal like any other key.
    let agent = spawn_cat_agent("term-ctrl-s");
    let mut app = app_with_interactive_agent(agent);

    assert!(!handle_focus_shortcuts(
        &mut app,
        KeyCode::Char('s'),
        KeyModifiers::CONTROL
    ));
    assert_eq!(
        crate::tui::agent::key_to_bytes(KeyCode::Char('s'), KeyModifiers::CONTROL),
        vec![0x13]
    );
    handle_agent_key(&mut app, KeyCode::Char('s'), KeyModifiers::CONTROL)
        .expect("ctrl+s forwarded to terminal");
    assert!(matches!(app.focus, Focus::Agent));
    app.interactive_agents[0].kill();
}

#[test]
fn kitty_negotiated_child_still_yields_f10_and_leaves_focus() {
    let agent = spawn_cat_agent("codex-like-3");
    *agent.kitty_keyboard_flags.lock().expect("lock") = Some(7);
    let mut app = app_with_interactive_agent(agent);

    let handled = handle_focus_shortcuts(&mut app, KeyCode::F(10), KeyModifiers::NONE);

    assert!(handled, "F10 is the one reserved key");
    assert!(matches!(app.focus, Focus::Preview));
    app.interactive_agents[0].kill();
}

#[test]
fn alternate_screen_child_without_kitty_behaves_identically() {
    let agent = spawn_cat_agent("vim-like");
    agent.vt.lock().expect("vt lock").process(b"\x1b[?1049h");
    assert!(agent.in_alternate_screen());
    assert!(!agent.kitty_keyboard_negotiated());
    let mut app = app_with_interactive_agent(agent);

    assert!(
        handle_focus_shortcuts(&mut app, KeyCode::Char('t'), KeyModifiers::CONTROL),
        "Ctrl+T is reserved for context transfer regardless of which \
         signal claimed the keyboard"
    );
    // Opening the modal moved focus to ContextTransfer; re-establish
    // Agent focus so the F4/F10 probes below still exercise the claimed
    // focused child (in production the dispatcher re-routes by the new
    // focus after a handled key, so a single call never evaluates later
    // shortcuts under a mutated focus).
    app.focus = Focus::Agent;
    assert!(!handle_focus_shortcuts(
        &mut app,
        KeyCode::F(4),
        KeyModifiers::NONE
    ));
    assert!(handle_focus_shortcuts(
        &mut app,
        KeyCode::F(10),
        KeyModifiers::NONE
    ));
    assert!(matches!(app.focus, Focus::Preview));

    app.interactive_agents[0].kill();
}

/// F1 inside a focused session whose child has claimed the keyboard opens
/// the hub and is never forwarded to the PTY — the hub must be reachable
/// from inside any session (see `RESERVED_FOCUS_KEYS`). Consumption is
/// asserted directly; the session's own input state staying untouched is
/// the observable proof that nothing was written to the PTY.
#[test]
fn kitty_negotiated_child_opens_the_hub_with_f1() {
    let agent = spawn_cat_agent("hub-claimed-kitty");
    *agent.kitty_keyboard_flags.lock().expect("lock") = Some(7);
    assert!(agent.kitty_keyboard_negotiated());
    assert!(!agent.in_alternate_screen());
    let mut app = app_with_interactive_agent(agent);

    let handled = handle_focus_shortcuts(&mut app, KeyCode::F(1), KeyModifiers::NONE);

    assert!(handled, "F1 is reserved: canopy keeps it even when claimed");
    assert!(app.hub_open, "F1 inside a claimed session opens the hub");
    assert!(
        matches!(app.focus, Focus::Agent),
        "opening the hub must not move focus"
    );
    let agent = &app.interactive_agents[0];
    assert!(
        agent.input_buffer.lock().expect("lock").is_empty(),
        "F1 must not reach the session's input"
    );
    assert_eq!(agent.scroll_offset, 0, "F1 must not scroll the session");
    app.interactive_agents[0].kill();
}

/// Same contract via the other claim signal: the alternate screen.
#[test]
fn alternate_screen_child_opens_the_hub_with_f1() {
    let agent = spawn_cat_agent("hub-claimed-alt-screen");
    agent.vt.lock().expect("vt lock").process(b"\x1b[?1049h");
    assert!(agent.in_alternate_screen());
    assert!(!agent.kitty_keyboard_negotiated());
    let mut app = app_with_interactive_agent(agent);

    let handled = handle_focus_shortcuts(&mut app, KeyCode::F(1), KeyModifiers::NONE);

    assert!(handled, "F1 is reserved: canopy keeps it even when claimed");
    assert!(app.hub_open, "F1 inside a claimed session opens the hub");
    assert!(matches!(app.focus, Focus::Agent));
    let agent = &app.interactive_agents[0];
    assert!(agent.input_buffer.lock().expect("lock").is_empty());
    app.interactive_agents[0].kill();
}

#[test]
fn neither_signal_behaves_exactly_like_today() {
    let agent = spawn_cat_agent("plain-shell");
    assert!(!agent.in_alternate_screen());
    assert!(!agent.kitty_keyboard_negotiated());
    let mut app = app_with_interactive_agent(agent);

    let handled = handle_focus_shortcuts(&mut app, KeyCode::Char('t'), KeyModifiers::CONTROL);

    assert!(
        handled,
        "an unclaimed child must not change today's Ctrl+T behavior"
    );
    app.interactive_agents[0].kill();
}

#[test]
fn no_focused_agent_is_unaffected() {
    let db = test_db();
    let data_dir = tempdir().expect("create data dir");
    let mut app = App::new(
        Arc::clone(&db),
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("create app");
    app.focus = Focus::Agent;

    assert!(!focused_child_claimed_keyboard(&app));
    let handled = handle_focus_shortcuts(&mut app, KeyCode::Char('t'), KeyModifiers::CONTROL);
    // Unaffected by this spec: `handle_context_transfer_shortcut` still
    // consumes Ctrl+T unconditionally when it matches, agent or not.
    assert!(handled);
}

// CT6 ownership matrix: only a *focused* child may claim the keyboard.
// A session merely selected in Preview never does — otherwise its
// alternate-screen/Kitty state swallows preview-level Up/Down and the
// arrows stop navigating between sessions.

#[test]
fn previewed_kitty_claimed_child_does_not_claim_keyboard() {
    let agent = spawn_cat_agent("previewed-codex-like");
    *agent.kitty_keyboard_flags.lock().expect("lock") = Some(7);
    assert!(agent.kitty_keyboard_negotiated());
    let mut app = app_with_interactive_agent(agent);
    app.focus = Focus::Preview;

    assert!(
        !focused_child_claimed_keyboard(&app),
        "a Kitty-negotiated child that is only previewed must not claim arrows"
    );
    app.interactive_agents[0].kill();
}

#[test]
fn previewed_alternate_screen_child_does_not_claim_keyboard() {
    let agent = spawn_cat_agent("previewed-vim-like");
    agent.vt.lock().expect("vt lock").process(b"\x1b[?1049h");
    assert!(agent.in_alternate_screen());
    let mut app = app_with_interactive_agent(agent);
    app.focus = Focus::Preview;

    assert!(
        !focused_child_claimed_keyboard(&app),
        "an alternate-screen child that is only previewed must not claim arrows"
    );
    app.interactive_agents[0].kill();
}

#[test]
fn focused_claimed_child_still_claims_keyboard() {
    // The focus gate narrows the claim; it must not remove it. A claimed
    // child in actual Agent focus still owns ordinary keys.
    let agent = spawn_cat_agent("focused-codex-like");
    *agent.kitty_keyboard_flags.lock().expect("lock") = Some(7);
    let mut app = app_with_interactive_agent(agent);
    assert!(matches!(app.focus, Focus::Agent));

    assert!(focused_child_claimed_keyboard(&app));
    app.interactive_agents[0].kill();
}

#[test]
fn shift_f4_terminates_claimed_session_while_plain_f4_yields() {
    // CT10 (T2): with a Kitty-claimed focused child (Codex shape),
    // Shift+F4 terminates the session instead of reaching the PTY, while
    // plain F4 is still forwarded (not consumed).
    let agent = spawn_cat_agent("claimed-end-me");
    *agent.kitty_keyboard_flags.lock().expect("lock") = Some(7);
    let mut app = app_with_interactive_agent(agent);
    assert!(focused_child_claimed_keyboard(&app));

    let handled = handle_focus_shortcuts(&mut app, KeyCode::F(4), KeyModifiers::SHIFT);
    assert!(
        handled,
        "Shift+F4 must be consumed, not forwarded to the PTY"
    );
    assert!(
        app.interactive_agents.is_empty(),
        "Shift+F4 must terminate the focused session"
    );

    // Fresh app, same claimed setup: plain F4 must NOT be consumed, so
    // `handle_agent_key` forwards it to the PTY one layer up.
    let agent = spawn_cat_agent("claimed-keeps-f4");
    *agent.kitty_keyboard_flags.lock().expect("lock") = Some(7);
    let mut app = app_with_interactive_agent(agent);
    assert!(focused_child_claimed_keyboard(&app));
    assert!(
        !handle_focus_shortcuts(&mut app, KeyCode::F(4), KeyModifiers::NONE),
        "plain F4 must reach the claimed child"
    );
    assert_eq!(
        app.interactive_agents.len(),
        1,
        "plain F4 must not terminate anything while claimed"
    );

    app.interactive_agents[0].kill();
}

#[test]
fn shift_f4_terminates_alternate_screen_session_while_plain_f4_yields() {
    // CT10 (T2): same contract through the other claim signal — a child
    // in the alternate screen without Kitty flags.
    let agent = spawn_cat_agent("altscreen-end-me");
    agent.vt.lock().expect("vt lock").process(b"\x1b[?1049h");
    assert!(agent.in_alternate_screen());
    assert!(!agent.kitty_keyboard_negotiated());
    let mut app = app_with_interactive_agent(agent);
    assert!(focused_child_claimed_keyboard(&app));

    let handled = handle_focus_shortcuts(&mut app, KeyCode::F(4), KeyModifiers::SHIFT);
    assert!(
        handled,
        "Shift+F4 must be consumed, not forwarded to the PTY"
    );
    assert!(
        app.interactive_agents.is_empty(),
        "Shift+F4 must terminate the focused session"
    );

    let agent = spawn_cat_agent("altscreen-keeps-f4");
    agent.vt.lock().expect("vt lock").process(b"\x1b[?1049h");
    let mut app = app_with_interactive_agent(agent);
    assert!(focused_child_claimed_keyboard(&app));
    assert!(
        !handle_focus_shortcuts(&mut app, KeyCode::F(4), KeyModifiers::NONE),
        "plain F4 must reach the alternate-screen child"
    );

    app.interactive_agents[0].kill();
}

#[test]
fn plain_f4_keeps_current_meaning_without_a_claim() {
    // CT10 (T3): unclaimed child — plain F4 ends the session.
    let agent = spawn_cat_agent("plain-f4-end");
    let mut app = app_with_interactive_agent(agent);
    assert!(!focused_child_claimed_keyboard(&app));

    assert!(handle_focus_shortcuts(
        &mut app,
        KeyCode::F(4),
        KeyModifiers::NONE
    ));
    assert!(
        app.interactive_agents.is_empty(),
        "plain F4 with no peer session must terminate the session"
    );
}

#[test]
fn f4_terminates_the_single_session() {
    let agent = spawn_cat_agent("lone-session");
    let mut app = app_with_interactive_agent(agent);
    assert!(!focused_child_claimed_keyboard(&app));

    assert!(handle_focus_shortcuts(
        &mut app,
        KeyCode::F(4),
        KeyModifiers::SHIFT
    ));
    assert!(
        app.interactive_agents.is_empty(),
        "Shift+F4 must terminate the focused session"
    );
}

#[test]
fn terminating_from_inside_focus_leaves_consistent_focus() {
    // CT10 (T5): ending a session from inside focus must not leave the
    // TUI focused on the session that just died.
    let agent = spawn_cat_agent("claimed-focus-check");
    *agent.kitty_keyboard_flags.lock().expect("lock") = Some(7);
    let mut app = app_with_interactive_agent(agent);
    assert!(matches!(app.focus, Focus::Agent));

    assert!(handle_focus_shortcuts(
        &mut app,
        KeyCode::F(4),
        KeyModifiers::SHIFT
    ));
    assert!(
        matches!(app.focus, Focus::Preview),
        "focus must leave the dead pane"
    );
    assert!(
        app.agents.is_empty() || app.selected < app.agents.len(),
        "selection must point at a live session"
    );
}

// CT16 (T2): a warp terminal whose child entered the alternate screen
// routes keys like an interactive session — ordinary keystrokes yield to
// the child, reserved keys stay with canopy, and the direct-PTY path
// never forwards a reserved key.
fn spawn_cat_terminal(name: &str) -> InteractiveAgent {
    InteractiveAgent::spawn_terminal("cat", "/tmp", 80, 24, Some(name), &[], Color::Reset)
        .expect("spawn cat as a stand-in terminal child")
}

fn app_with_terminal_agent(agent: InteractiveAgent) -> App {
    let db = test_db();
    let data_dir = tempdir().expect("create data dir");
    let mut app = App::new(
        Arc::clone(&db),
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("create app");
    app.terminal_agents = vec![agent];
    app.agents = vec![AgentEntry::Terminal(0)];
    app.selected = 0;
    app.focus = Focus::Agent;
    app
}

#[test]
fn ct16_terminal_alt_screen_keys_go_to_child_but_reserved_stay_canopy() {
    let agent = spawn_cat_terminal("ct16-term");
    agent.vt.lock().expect("vt lock").process(b"\x1b[?1049h");
    assert!(agent.in_alternate_screen());
    let mut app = app_with_terminal_agent(agent);
    assert!(focused_child_claimed_keyboard(&app));

    assert!(
        handle_focus_shortcuts(&mut app, KeyCode::F(10), KeyModifiers::NONE),
        "F10 leaves focus even while a terminal child holds the alt screen"
    );
    app.focus = Focus::Agent;
    assert!(
        handle_focus_shortcuts(&mut app, KeyCode::Char('t'), KeyModifiers::CONTROL),
        "Ctrl+T stays with canopy while a terminal child holds the alt screen"
    );
    app.focus = Focus::Agent;
    assert!(
        !handle_focus_shortcuts(&mut app, KeyCode::Char('a'), KeyModifiers::NONE),
        "an ordinary key yields to the alt-screen terminal child"
    );
    app.terminal_agents[0].kill();
}

#[test]
fn ct16_terminal_direct_pty_key_never_forwards_reserved_keys() {
    // `handle_terminal_direct_pty_key` is only reached for non-reserved
    // keys in production (`handle_focus_shortcuts` consumes reserved
    // first); this is the defensive second gate. `history_index` is the
    // observable: the normal path clears it, the guard must not.
    let agent = spawn_cat_terminal("ct16-term-guard");
    agent.vt.lock().expect("vt lock").process(b"\x1b[?1049h");
    let mut app = app_with_terminal_agent(agent);

    app.terminal_agents[0].history_index = Some(0);
    handle_terminal_direct_pty_key(&mut app, 0, KeyCode::Char('t'), KeyModifiers::CONTROL)
        .expect("reserved direct key");
    assert_eq!(
        app.terminal_agents[0].history_index,
        Some(0),
        "a reserved key in alt screen must not reach the PTY path"
    );

    app.terminal_agents[0].history_index = Some(0);
    handle_terminal_direct_pty_key(&mut app, 0, KeyCode::Char('a'), KeyModifiers::NONE)
        .expect("ordinary direct key");
    assert_eq!(
        app.terminal_agents[0].history_index, None,
        "an ordinary key in alt screen still reaches the child"
    );
    app.terminal_agents[0].kill();
}

#[test]
fn focused_claimed_child_still_yields_reserved_shift_arrows() {
    // Shift+Up/Down stays canopy-owned inside a claimed focused session;
    // the focus gate changes who may claim, not the reserved set.
    let agent = spawn_cat_agent("focused-shift-arrows");
    *agent.kitty_keyboard_flags.lock().expect("lock") = Some(7);
    let mut app = app_with_interactive_agent(agent);
    assert!(matches!(app.focus, Focus::Agent));

    assert!(handle_focus_shortcuts(
        &mut app,
        KeyCode::Up,
        KeyModifiers::SHIFT
    ));
    assert!(handle_focus_shortcuts(
        &mut app,
        KeyCode::Down,
        KeyModifiers::SHIFT
    ));
    app.interactive_agents[0].kill();
}

// ── CT26: the copy-reflex Ctrl+C guard ─────────────────────────────

/// An app whose single interactive session runs on `platform`, with the
/// platform's registry `ctrl_c_exits` flag reflected in
/// `App::ctrl_c_exits_clis` exactly the way `App::new` derives it.
fn app_with_platform(agent: InteractiveAgent, platform: &str, exits: bool) -> App {
    let mut app = app_with_interactive_agent(agent);
    app.interactive_agents[0].cli = crate::domain::models::Cli::new(platform);
    if exits {
        app.ctrl_c_exits_clis.insert(platform.to_string());
    }
    app
}

fn press_ctrl_c(app: &mut App) {
    handle_agent_key(app, KeyCode::Char('c'), KeyModifiers::CONTROL).expect("ctrl+c");
}

#[test]
fn first_ctrl_c_on_an_exiting_platform_is_swallowed_with_a_confirm_hint() {
    // FR1 (guideline a, first half): opencode exits on a single Ctrl+C, so
    // the first one is NOT forwarded — the pane shows the confirm hint and
    // the confirm window is armed.
    let agent = spawn_cat_agent("opencode-guard");
    let mut app = app_with_platform(agent, "opencode", true);
    assert!(!app.ctrl_c.armed());

    press_ctrl_c(&mut app);

    assert!(app.ctrl_c.armed(), "the confirm window must be armed");
    assert_eq!(
        app.ctrl_c.notice(),
        Some("Ctrl+C again within 1 s to send it to opencode"),
        "the pane must say how to actually send it"
    );
    app.interactive_agents[0].kill();
}

#[test]
fn second_ctrl_c_within_one_second_is_forwarded() {
    // FR1 (guideline a, second half): a second Ctrl+C inside the confirm
    // window is forwarded, so a deliberate interrupt still works.
    let agent = spawn_cat_agent("opencode-forward");
    let mut app = app_with_platform(agent, "opencode", true);

    press_ctrl_c(&mut app);
    assert!(app.ctrl_c.armed());
    press_ctrl_c(&mut app);

    assert!(!app.ctrl_c.armed(), "the second Ctrl+C must be forwarded");
    app.interactive_agents[0].kill();
}

#[test]
fn a_late_second_ctrl_c_re_arms_instead_of_forwarding() {
    // FR1: "otherwise nothing is sent" — a second press that arrived after
    // the window closed is swallowed like the first one.
    let agent = spawn_cat_agent("opencode-late");
    let mut app = app_with_platform(agent, "opencode", true);

    press_ctrl_c(&mut app);
    app.ctrl_c.armed_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(2));
    press_ctrl_c(&mut app);

    assert!(
        app.ctrl_c.armed(),
        "a late second press must re-arm, not forward"
    );
    app.interactive_agents[0].kill();
}

#[test]
fn ctrl_c_on_an_ordinary_platform_is_forwarded_as_today() {
    // FR1 (guideline b): claude needs two Ctrl+C presses to exit, so one is
    // forwarded exactly as before — no swallow, no hint, no window.
    let agent = spawn_cat_agent("claude-forward");
    let mut app = app_with_platform(agent, "claude", false);

    press_ctrl_c(&mut app);

    assert!(!app.ctrl_c.armed(), "an ordinary platform keeps forwarding");
    assert_eq!(app.ctrl_c.notice(), None);
    app.interactive_agents[0].kill();
}

#[test]
fn ctrl_c_within_three_seconds_of_a_copy_is_swallowed_as_already_copied() {
    // FR2 (guideline c): the drag copy already put the selection on the
    // clipboard, so the Ctrl+C that follows it is the reflex, not an
    // interrupt — swallowed on every platform, showing `already copied`.
    let agent = spawn_cat_agent("copy-reflex");
    let mut app = app_with_platform(agent, "claude", false);
    app.copied_at = std::time::Instant::now();

    press_ctrl_c(&mut app);

    assert!(!app.ctrl_c.armed());
    assert_eq!(app.ctrl_c.notice(), Some("already copied"));
    app.interactive_agents[0].kill();
}

#[test]
fn ctrl_c_after_the_copy_window_is_forwarded_again() {
    // FR2's window is 3 s, not forever: a deliberate interrupt a moment
    // later still reaches the session.
    let agent = spawn_cat_agent("copy-window-passed");
    let mut app = app_with_platform(agent, "claude", false);
    app.copied_at = std::time::Instant::now() - std::time::Duration::from_secs(4);

    press_ctrl_c(&mut app);

    assert_eq!(app.ctrl_c.notice(), None);
    assert!(!app.ctrl_c.armed());
    app.interactive_agents[0].kill();
}

#[test]
fn ctrl_c_on_a_terminal_session_is_never_swallowed() {
    // FR4 plus the guard's scope decision: a shell's Ctrl+C is not fatal
    // and never closes the session, so it is left alone entirely — even
    // right after a copy.
    let agent = spawn_cat_terminal("term-ctrl-c");
    let mut app = app_with_terminal_agent(agent);
    app.copied_at = std::time::Instant::now();

    press_ctrl_c(&mut app);

    assert_eq!(app.ctrl_c.notice(), None);
    assert!(!app.ctrl_c.armed());
    app.terminal_agents[0].kill();
}

#[test]
fn ordinary_keys_still_reach_the_session_after_a_swallowed_ctrl_c() {
    // FR4: the guard swallows exactly one key (Ctrl+C) on exactly one agent
    // kind (interactive). A printable key right after a swallow still lands
    // in the input buffer and reaches the PTY.
    let agent = spawn_cat_agent("ordinary-keys");
    let mut app = app_with_platform(agent, "opencode", true);

    press_ctrl_c(&mut app);
    handle_agent_key(&mut app, KeyCode::Char('x'), KeyModifiers::NONE).expect("key");

    {
        let buffer = app.interactive_agents[0].input_buffer.lock().expect("lock");
        assert_eq!(buffer.as_str(), "x");
    }
    app.interactive_agents[0].kill();
}
