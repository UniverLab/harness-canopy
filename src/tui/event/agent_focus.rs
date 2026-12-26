use anyhow::Result;
use ratatui::crossterm::event::{KeyCode, KeyModifiers};

use super::home_preview::handle_playground_key;
use super::knowledge_dialog::{edit_knowledge_dialog, open_knowledge_dialog};
use super::knowledge_viewer::open_knowledge_viewer;
use super::search_picker::handle_suggestion_picker_key;
#[cfg(test)]
use super::terminal_warp::handle_terminal_direct_pty_key;
use crate::tui::agent::InteractiveAgent;
use crate::tui::app::types::{AgentEntry, App, Focus, ProjectTab, SidebarLayer};

mod input;

use input::{forward_key_to_focused_agent, handle_target_input, reset_scroll_on_input};

#[derive(Clone, Copy)]
pub(super) enum FocusedAgent {
    Interactive(usize),
    Terminal(usize),
}

pub fn handle_agent_key(app: &mut App, code: KeyCode, modifiers: KeyModifiers) -> Result<()> {
    // CT14: `project_focus` is only meaningful on the Knowledge layer — the
    // `cycle/step/switch` clears in `App` uphold this; flag any drift early.
    debug_assert!(
        app.project_focus.is_none() || app.sidebar_layer == SidebarLayer::Knowledge,
        "project_focus survived leaving Knowledge"
    );
    if app.sidebar_layer == SidebarLayer::Knowledge && app.project_focus.is_some() {
        handle_project_focus_key(app, code, modifiers);
        return Ok(());
    }

    if app.suggestion_picker.is_some() {
        return handle_suggestion_picker_key(app, code);
    }
    if handle_playground_key(app, code, modifiers) {
        return Ok(());
    }

    if handle_background_agent_key(app, code, modifiers)
        || handle_focus_shortcuts(app, code, modifiers)
    {
        return Ok(());
    }

    let Some(target) = resolve_focused_agent(app) else {
        return Ok(());
    };

    if handle_scroll_navigation(app, target, code, modifiers) {
        return Ok(());
    }

    reset_scroll_on_input(app, target, code);
    if handle_target_input(app, target, code, modifiers)? {
        return Ok(());
    }

    forward_key_to_focused_agent(app, target, code, modifiers);
    Ok(())
}

/// Keys while a project's Focus tab bar is open (`sidebar_layer ==
/// Knowledge`, `project_focus.is_some()`): plain ↑↓ navigate the active
/// tab's list; Tab/Shift+Tab, `]`/`[`, and Shift+←/→ all cycle tabs (the
/// same ring-stepping convention as the sidebar's own tab strip — see
/// `event::sidebar_tab_step_applies`); o/b/k/h jump directly; Esc returns to
/// the sidebar (functional requirement 4).
fn handle_project_focus_key(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
    if app.knowledge_filter_mode {
        match code {
            KeyCode::Esc => {
                app.clear_knowledge_filter();
                app.exit_knowledge_filter_mode();
            }
            KeyCode::Enter => app.exit_knowledge_filter_mode(),
            KeyCode::Backspace => app.pop_knowledge_filter(),
            KeyCode::Char(c) if !modifiers.contains(KeyModifiers::CONTROL) => {
                app.append_knowledge_filter(c);
            }
            _ => {}
        }
        return;
    }

    match code {
        KeyCode::Esc | KeyCode::F(10) => {
            app.exit_project_focus();
            app.focus = Focus::Preview;
        }
        KeyCode::Tab | KeyCode::Char(']') => app.cycle_project_tab(true),
        KeyCode::BackTab | KeyCode::Char('[') => app.cycle_project_tab(false),
        KeyCode::Right if modifiers.contains(KeyModifiers::SHIFT) => {
            app.cycle_project_tab(true);
        }
        KeyCode::Left if modifiers.contains(KeyModifiers::SHIFT) => {
            app.cycle_project_tab(false);
        }
        KeyCode::Char(c) if ProjectTab::ALL.iter().any(|tab| tab.hotkey() == c) => {
            let tab = ProjectTab::ALL
                .into_iter()
                .find(|tab| tab.hotkey() == c)
                .unwrap();
            app.open_project_tab(tab);
        }
        KeyCode::Down => app.select_next(),
        KeyCode::Up => app.select_prev(),
        KeyCode::Enter if app.project_focus == Some(ProjectTab::Knowledge) => {
            open_knowledge_viewer(app);
        }
        KeyCode::Char('/') if app.project_focus == Some(ProjectTab::Knowledge) => {
            app.enter_knowledge_filter_mode();
        }
        KeyCode::Char('e') if app.project_focus == Some(ProjectTab::Knowledge) => {
            edit_knowledge_dialog(app);
        }
        KeyCode::Char('n') if app.project_focus == Some(ProjectTab::Knowledge) => {
            open_knowledge_dialog(app);
        }
        KeyCode::F(4) if app.project_focus == Some(ProjectTab::Knowledge) => {
            let _ = app.delete_selected_knowledge();
        }
        _ => {}
    }
}

fn handle_background_agent_key(app: &mut App, code: KeyCode, modifiers: KeyModifiers) -> bool {
    if matches!(
        app.selected_agent(),
        Some(AgentEntry::Interactive(_))
            | Some(AgentEntry::Terminal(_))
            | Some(AgentEntry::Orphaned(_))
    ) {
        return false;
    }

    // Let cross-section focus navigation fall through to the agent-cycle
    // shortcut; otherwise the cursor gets stuck on the background section
    // because `Shift+Up`/`Shift+Down` would be swallowed as log scrolling.
    if is_focus_cycle_key(code, modifiers) {
        return false;
    }

    match code {
        KeyCode::Esc | KeyCode::Char('h') | KeyCode::F(10) => {
            app.focus = Focus::Preview;
        }
        KeyCode::Down | KeyCode::Char('j') => app.scroll_log_down(),
        KeyCode::Up | KeyCode::Char('k') => app.scroll_log_up(),
        KeyCode::Char('q') => app.running = false,
        KeyCode::F(1) => {
            crate::tui::hints::handle_f1(app);
        }
        KeyCode::Char('e') if !app.agents_rag_focused => app.open_edit_dialog(),
        _ => {}
    }

    true
}

/// Cross-section focus navigation (`Shift+Up`/`Shift+Down`), handled by
/// [`handle_agent_cycle_shortcut`]. Kept as a pure predicate so the background
/// key handler can defer these keys instead of consuming them as log scrolling.
fn is_focus_cycle_key(code: KeyCode, modifiers: KeyModifiers) -> bool {
    modifiers.contains(KeyModifiers::SHIFT) && matches!(code, KeyCode::Up | KeyCode::Down)
}

/// Keys canopy keeps for itself even while a focused child has claimed the
/// keyboard (see [`focused_child_claimed_keyboard`]). The single source of
/// truth for the reserved set (spec C23) — nothing below `handle_focus_shortcuts`
/// gets to opt out of it on its own.
///
/// The rule for earning a place here is **frame navigation**: a key that moves
/// between canopy's own panes rather than acting on the session's content. A
/// multiplexer that hands the inner program its application shortcuts still has
/// to keep the keys that get you out of, and between, its frames — otherwise
/// entering a session is a one-way door. Everything else yields.
///
/// Each entry is a key plus the modifiers that must be present; a match is
/// `modifiers.contains(required)`, not equality, so a terminal that reports
/// extra modifiers alongside them still resolves.
const RESERVED_FOCUS_KEYS: &[(KeyCode, KeyModifiers)] = &[
    // Leaves focus back to the sidebar. With focus left, every other canopy
    // shortcut is reachable again from there, so it's the one key that must
    // survive a child claiming everything else.
    (KeyCode::F(10), KeyModifiers::NONE),
    // Cross-section focus navigation (`handle_agent_cycle_shortcut`): moves the
    // selection between agents and sections without leaving focus. Reserved
    // after C23 shipped without it and made stepping between sessions
    // impossible from inside one.
    (KeyCode::Up, KeyModifiers::SHIFT),
    (KeyCode::Down, KeyModifiers::SHIFT),
    // Sidebar tab strip (handled globally in `event/mod.rs`) — the horizontal
    // half of frame navigation.
    (KeyCode::Left, KeyModifiers::SHIFT),
    (KeyCode::Right, KeyModifiers::SHIFT),
    // Context transfer (`handle_context_transfer_shortcut`). Deliberately not
    // frame navigation — a one-off exception the owner made with eyes open:
    // Codex also binds Ctrl+T, and losing that collision was judged worth it
    // to make the transfer reachable again from inside a claimed session. The
    // owner doesn't use Codex's binding and will rebind it on Codex's side.
    (KeyCode::Char('t'), KeyModifiers::CONTROL),
    // Shift+F4 ends the focused session (`handle_termination_shortcut`).
    // Deliberately not frame navigation — a second eyes-open exception in the
    // style of Ctrl+T above: bare F4 is a common child binding and stays the
    // child's, but shifted-F4 is already canopy's "end the session" chord
    // (see footer.rs), so reserving it makes one binding mean one thing
    // everywhere and gives a claimed child a visible way out. Plain F4
    // is intentionally NOT reserved.
    (KeyCode::F(4), KeyModifiers::SHIFT),
    // F1 (hub) — a third eyes-open exception in the style of Ctrl+T: the hub
    // must be reachable from inside any session, so the key that opens it
    // stays with canopy even when the child has claimed the keyboard. Without
    // it, entering a claimed session was a one-way door for the hub: F1 went
    // to the child and the user had to leave focus first.
    (KeyCode::F(1), KeyModifiers::NONE),
];

pub(crate) fn is_reserved_focus_key(code: KeyCode, modifiers: KeyModifiers) -> bool {
    RESERVED_FOCUS_KEYS
        .iter()
        .any(|(reserved, required)| *reserved == code && modifiers.contains(*required))
}

/// The agent a focus shortcut would currently apply to (the sidebar selection).
/// A read-only mirror of [`resolve_focused_agent`] — that one mutates
/// `app.focus` on a miss, which a predicate must not do.
fn currently_focused_target(app: &App) -> Option<FocusedAgent> {
    match app.selected_agent() {
        Some(AgentEntry::Interactive(idx)) => Some(FocusedAgent::Interactive(*idx)),
        Some(AgentEntry::Terminal(idx)) => Some(FocusedAgent::Terminal(*idx)),
        _ => None,
    }
}

/// True once the child running in the currently focused session has
/// signaled it wants raw control of the keyboard: it entered the alternate
/// screen, or it pushed Kitty keyboard protocol flags (`CSI > flags u`).
/// Codex (spec C23) negotiates Kitty without ever using the alternate
/// screen, so either signal alone must be sufficient — neither is dropped.
pub(crate) fn focused_child_claimed_keyboard(app: &App) -> bool {
    // Ownership boundary (CT6): only the child in actual `Focus::Agent`
    // owns the keyboard. A session merely selected/previewed in
    // `Focus::Preview` never claims arrows — preview navigation owns them.
    // This is why preview arrows were sometimes swallowed: without the
    // focus gate, a previewed child in the alternate screen (or with Kitty
    // keyboard flags negotiated) counted as "focused" and its claim reached
    // preview-level dispatch.
    if app.focus != Focus::Agent {
        return false;
    }
    let Some(target) = currently_focused_target(app) else {
        return false;
    };
    focused_agent(app, target)
        .is_some_and(|agent| agent.in_alternate_screen() || agent.kitty_keyboard_negotiated())
}

fn handle_focus_shortcuts(app: &mut App, code: KeyCode, modifiers: KeyModifiers) -> bool {
    if !is_reserved_focus_key(code, modifiers) && focused_child_claimed_keyboard(app) {
        return false;
    }

    handle_context_transfer_shortcut(app, code, modifiers)
        || handle_dismiss_exited_session(app, code)
        || handle_orphaned_session_key(app, code)
        || handle_preview_shortcut(app, code)
        || handle_termination_shortcut(app, code, modifiers)
        || handle_hub_shortcut(app, code)
        || handle_agent_cycle_shortcut(app, code, modifiers)
}

/// Whether an Esc/F10 press should dismiss a finished session instead of exiting
/// focus or reaching the PTY. Only applies to a selected session that has already
/// exited. Pure for testability.
fn dismisses_exited_session(code: KeyCode, selected_exited: bool) -> bool {
    matches!(code, KeyCode::Esc | KeyCode::F(10)) && selected_exited
}

fn handle_dismiss_exited_session(app: &mut App, code: KeyCode) -> bool {
    if !dismisses_exited_session(code, app.selected_session_is_exited()) {
        return false;
    }
    app.dismiss_selected_exited_session();
    true
}

/// Handle keys on a selected orphaned session: 'r' to revive, 'd' to dismiss.
fn handle_orphaned_session_key(app: &mut App, code: KeyCode) -> bool {
    let is_orphaned = matches!(app.selected_agent(), Some(AgentEntry::Orphaned(_)));
    if !is_orphaned {
        return false;
    }
    match code {
        KeyCode::Char('r') => {
            app.revive_selected_orphaned_session();
            true
        }
        KeyCode::Char('d') | KeyCode::Esc | KeyCode::F(10) => {
            app.dismiss_selected_orphaned_session();
            true
        }
        _ => false,
    }
}

fn handle_context_transfer_shortcut(app: &mut App, code: KeyCode, modifiers: KeyModifiers) -> bool {
    if code != KeyCode::Char('t') || !modifiers.contains(KeyModifiers::CONTROL) {
        return false;
    }

    if matches!(
        app.selected_agent(),
        Some(AgentEntry::Interactive(_)) | Some(AgentEntry::Terminal(_))
    ) {
        app.open_context_transfer_modal();
    }

    true
}

fn handle_preview_shortcut(app: &mut App, code: KeyCode) -> bool {
    if code != KeyCode::F(10) {
        return false;
    }

    app.focus = Focus::Preview;
    true
}

fn handle_termination_shortcut(app: &mut App, code: KeyCode, _modifiers: KeyModifiers) -> bool {
    if code != KeyCode::F(4) {
        return false;
    }

    app.terminate_focused_session();
    true
}

fn handle_hub_shortcut(app: &mut App, code: KeyCode) -> bool {
    if code != KeyCode::F(1) {
        return false;
    }

    crate::tui::hints::handle_f1(app)
}

fn handle_agent_cycle_shortcut(app: &mut App, code: KeyCode, modifiers: KeyModifiers) -> bool {
    if !modifiers.contains(KeyModifiers::SHIFT) {
        return false;
    }

    let forward = match code {
        KeyCode::Down => true,
        KeyCode::Up => false,
        _ => return false,
    };

    if app.rag_info.has_rag_activity() {
        if try_cycle_from_playground(app, forward) {
            return true;
        }
        if try_cycle_through_focusable(app, forward) {
            return true;
        }
    }

    if forward {
        app.next_interactive();
    } else {
        app.prev_interactive();
    }

    app.update_agent_section_focus_on_change(0);
    true
}

fn try_cycle_from_playground(app: &mut App, forward: bool) -> bool {
    if !app.playground_active {
        return false;
    }

    app.deactivate_playground();
    if forward {
        app.next_interactive();
    } else {
        app.prev_interactive();
    }
    app.update_agent_section_focus_on_change(0);
    true
}

fn try_cycle_through_focusable(app: &mut App, forward: bool) -> bool {
    let focusable = app.cycle_focus_indices();

    if focusable.is_empty() {
        app.activate_playground();
        app.focus = Focus::Agent;
        app.update_agent_section_focus_on_change(0);
        return true;
    }

    if try_cycle_to_rag_info(app, forward, &focusable) {
        return true;
    }

    if try_cycle_from_rag_info(app, forward, &focusable) {
        return true;
    }

    advance_focusable_selection(app, forward, &focusable);
    true
}

fn try_cycle_to_rag_info(app: &mut App, forward: bool, focusable: &[usize]) -> bool {
    let current_pos = focusable
        .iter()
        .position(|&idx| idx == app.selected)
        .unwrap_or(0);
    let at_edge = if forward {
        current_pos + 1 >= focusable.len()
    } else {
        current_pos == 0
    };

    if !at_edge {
        return false;
    }

    if !app.agents_rag_focused {
        app.agents_rag_focused = true;
        app.focus = Focus::Agent;
        app.update_agent_section_focus_on_change(0);
        return true;
    }

    app.agents_rag_focused = false;
    app.selected = if forward { 0 } else { focusable.len() - 1 };
    app.focus = Focus::Agent;
    app.update_agent_section_focus_on_change(0);
    true
}

fn try_cycle_from_rag_info(app: &mut App, forward: bool, focusable: &[usize]) -> bool {
    if !app.agents_rag_focused {
        return false;
    }

    app.agents_rag_focused = false;
    app.selected = if forward { 0 } else { focusable.len() - 1 };
    app.focus = Focus::Agent;
    app.update_agent_section_focus_on_change(0);
    true
}

fn advance_focusable_selection(app: &mut App, forward: bool, focusable: &[usize]) {
    let current_pos = focusable
        .iter()
        .position(|&idx| idx == app.selected)
        .unwrap_or(0);
    let next_pos = crate::tui::selection::move_index(current_pos, focusable.len(), forward);
    app.selected = focusable[next_pos];
    app.focus = Focus::Agent;
    app.update_agent_section_focus_on_change(0);
}

fn resolve_focused_agent(app: &mut App) -> Option<FocusedAgent> {
    resolve_selected_focused_agent(app)
}

fn resolve_selected_focused_agent(app: &mut App) -> Option<FocusedAgent> {
    let target = match app.selected_agent() {
        Some(AgentEntry::Interactive(idx)) => FocusedAgent::Interactive(*idx),
        Some(AgentEntry::Terminal(idx)) => FocusedAgent::Terminal(*idx),
        _ => {
            app.focus = Focus::Home;
            return None;
        }
    };

    resolve_agent_target_for_selection(app, target)
}

fn resolve_agent_target_for_selection(app: &mut App, target: FocusedAgent) -> Option<FocusedAgent> {
    if focused_agent(app, target).is_some() {
        return Some(target);
    }

    app.focus = Focus::Preview;
    None
}

fn focused_agent(app: &App, target: FocusedAgent) -> Option<&InteractiveAgent> {
    match target {
        FocusedAgent::Interactive(idx) => app.interactive_agents.get(idx),
        FocusedAgent::Terminal(idx) => app.terminal_agents.get(idx),
    }
}

fn focused_agent_mut(app: &mut App, target: FocusedAgent) -> Option<&mut InteractiveAgent> {
    match target {
        FocusedAgent::Interactive(idx) => app.interactive_agents.get_mut(idx),
        FocusedAgent::Terminal(idx) => app.terminal_agents.get_mut(idx),
    }
}

fn handle_scroll_navigation(
    app: &mut App,
    target: FocusedAgent,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    let pty_owns_navigation =
        focused_agent(app, target).is_some_and(InteractiveAgent::in_alternate_screen);
    if modifiers.contains(KeyModifiers::SHIFT) && !pty_owns_navigation {
        if let Some((scroll_up, step)) = shift_scroll_request(code) {
            return scroll_focused_agent(app, target, scroll_up, step);
        }
    }

    if pty_owns_navigation {
        return false;
    }

    let scrolled = focused_agent(app, target).is_some_and(|agent| agent.scroll_offset > 0);
    let Some((scroll_up, step)) = standard_scroll_request(code, scrolled) else {
        return false;
    };

    scroll_focused_agent(app, target, scroll_up, step)
}

fn shift_scroll_request(code: KeyCode) -> Option<(bool, usize)> {
    match code {
        KeyCode::Up => Some((true, 3)),
        KeyCode::Down => Some((false, 3)),
        _ => None,
    }
}

fn standard_scroll_request(code: KeyCode, scrolled: bool) -> Option<(bool, usize)> {
    match code {
        KeyCode::Up if scrolled => Some((true, 3)),
        KeyCode::Down if scrolled => Some((false, 3)),
        KeyCode::PageUp => Some((true, 15)),
        KeyCode::PageDown => Some((false, 15)),
        _ => None,
    }
}

fn scroll_focused_agent(app: &mut App, target: FocusedAgent, scroll_up: bool, step: usize) -> bool {
    let Some(max_scroll) = focused_agent(app, target).map(InteractiveAgent::max_scroll) else {
        return false;
    };
    let Some(agent) = focused_agent_mut(app, target) else {
        return false;
    };

    if scroll_up {
        agent.scroll_offset = (agent.scroll_offset + step).min(max_scroll);
    } else {
        agent.scroll_offset = agent.scroll_offset.saturating_sub(step);
    }

    true
}

#[cfg(test)]
mod tests;

// C23: `handle_focus_shortcuts` must yield every key but F10 once a focused
// child has claimed the keyboard (alternate screen or Kitty keyboard
// protocol push) — Codex negotiates Kitty without ever entering the
// alternate screen, which is the reported bug. Spawns a real (harmless)
// `cat` child and drives its `vt` / `kitty_keyboard_flags` state directly,
// mirroring the pattern established for C6/C20.
#[cfg(test)]
mod focus_shortcuts_keyboard_claim_tests;
