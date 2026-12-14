use super::submit_prompt;
use crate::application::ports::StateRepository;
use crate::db::Database;
use crate::tui::app::dialog::{PromptTab, SimplePromptDialog, RAW_SECTION_ID};
use crate::tui::app::types::{AgentEntry, App};
use crate::tui::app::SidebarLayer;
use std::sync::Arc;
use tempfile::tempdir;

const FIRST_ACTION: &str = "get_tools(scope=\"session_start\")";

fn test_db() -> Arc<Database> {
    let path = crate::test_support::temp_db_path();
    Arc::new(Database::new(&path).expect("create test db"))
}

fn app_with_db(db: Arc<Database>) -> (App, tempfile::TempDir) {
    let data_dir = tempdir().expect("create data dir");
    let app = App::new(
        db,
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("create app");
    (app, data_dir)
}

fn test_app() -> (App, tempfile::TempDir) {
    app_with_db(test_db())
}

/// A `cat` PTY standing in for a real harness session (same pattern as
/// `ui::dialogs::simple_prompt`'s `app_for_prompt`), selected so the
/// prompt session key resolves to `interactive:<id>`.
fn attach_session(app: &mut App) -> String {
    let workdir = app.current_workdir().to_string_lossy().to_string();
    let agent = crate::tui::agent::InteractiveAgent::spawn_terminal(
        "cat",
        &workdir,
        80,
        24,
        Some("session-under-test"),
        &[],
        ratatui::style::Color::Reset,
    )
    .expect("spawn cat as a stand-in harness session");
    app.interactive_agents.push(agent);
    app.agents.push(AgentEntry::Interactive(0));
    app.selected = 0;
    app.interactive_agents[0].id.clone()
}

/// Like [`attach_session`], but the spawned agent takes the given id —
/// how a test simulates the same session id surviving a restart.
fn attach_session_with_id(app: &mut App, id: &str) -> String {
    let _ = attach_session(app);
    app.interactive_agents[0].id = id.to_string();
    id.to_string()
}

fn kill_sessions(app: &mut App) {
    for agent in app.interactive_agents.iter_mut() {
        agent.kill();
    }
}

fn protocol_included(app: &App) -> bool {
    app.simple_prompt_dialog
        .as_ref()
        .map(|d| d.protocol_included)
        .expect("prompt dialog open")
}

fn addable_names(dialog: &SimplePromptDialog) -> Vec<&str> {
    dialog
        .get_addable_sections()
        .into_iter()
        .map(|(name, _)| name)
        .collect()
}

/// The system block the dialog would actually send this turn — the
/// protocol once at the top when it rides along, then the per-turn
/// context (i.e. what the agent really saw).
fn system_text(app: &App) -> String {
    app.simple_prompt_dialog
        .as_ref()
        .map(|d| d.system_text())
        .unwrap_or_default()
}

/// Opens the dialog, submits `prompt`, and returns the system block
/// that was assembled for that turn (i.e. what the agent actually saw).
fn send_turn(app: &mut App, prompt: &str) -> String {
    app.open_simple_prompt_dialog(None);
    let content = system_text(app);
    submit_prompt(app, prompt);
    content
}

#[test]
fn turn_one_of_a_session_contains_the_session_start_block() {
    let (mut app, _dir) = test_app();

    let turn_1 = send_turn(&mut app, "do the first thing");

    assert!(turn_1.contains("[CANOPY]"));
    assert!(turn_1.contains(FIRST_ACTION));
}

#[test]
fn turn_two_of_the_same_session_omits_the_session_start_block() {
    let (mut app, _dir) = test_app();

    send_turn(&mut app, "do the first thing");
    let turn_2 = send_turn(&mut app, "do the second thing");

    assert!(!turn_2.contains("[CANOPY]"));
    assert!(!turn_2.contains(FIRST_ACTION));
}

#[test]
fn per_turn_workspace_context_is_present_on_every_turn() {
    let (mut app, _dir) = test_app();

    let turn_1 = send_turn(&mut app, "do the first thing");
    let turn_2 = send_turn(&mut app, "do the second thing");
    let turn_3 = send_turn(&mut app, "do the third thing");

    assert!(turn_1.contains("workspace:"));
    assert!(turn_2.contains("workspace:"));
    assert!(turn_3.contains("workspace:"));
}

#[test]
fn a_new_session_after_the_previous_one_ended_gets_the_block_again() {
    let (mut app, _dir) = test_app();
    send_turn(&mut app, "do the first thing");

    // The previous session's process ends; a brand new one starts with
    // no shared in-memory state (a fresh `App`, per the documented
    // decision that a session's protocol-delivery state does not
    // outlive the process it was tracked in).
    let (mut new_session_app, _dir2) = test_app();
    let new_turn_1 = send_turn(&mut new_session_app, "do the first thing, again");

    assert!(new_turn_1.contains("[CANOPY]"));
    assert!(new_turn_1.contains(FIRST_ACTION));
}

/// The protocol is gated solely by `protocol_sent` now — the solo/sync
/// mode of the session no longer feeds into the decision (the
/// `sent_as_solo`/`sync_available` re-injection path was removed). Once
/// turn 1 delivers it, no later turn re-arms it, and `submit_prompt`
/// records the delivery on `session_protocol_state`.
#[test]
fn protocol_is_gated_only_by_protocol_sent_not_by_session_mode() {
    let (mut app, _dir) = test_app();

    app.open_simple_prompt_dialog(None);
    assert!(
        app.simple_prompt_dialog.as_ref().unwrap().protocol_included,
        "turn 1 must include the protocol"
    );
    submit_prompt(&mut app, "do the first thing");

    let key = app.current_prompt_session_key();
    assert!(
        app.session_protocol_state
            .get(&key)
            .is_some_and(|s| s.protocol_sent),
        "submitting turn 1 must record protocol_sent"
    );

    // No per-turn condition remains that could re-inject the block.
    let turn_2 = send_turn(&mut app, "do the second thing");
    assert!(!turn_2.contains("[CANOPY]"));
    let turn_3 = send_turn(&mut app, "do the third thing");
    assert!(!turn_3.contains("[CANOPY]"));
}

#[test]
fn first_action_phrase_appears_at_most_once_across_a_ten_turn_session() {
    let (mut app, _dir) = test_app();

    let turns: Vec<String> = (0..10)
        .map(|i| send_turn(&mut app, &format!("turn {i}")))
        .collect();

    let occurrences = turns
        .iter()
        .filter(|content| content.contains(FIRST_ACTION))
        .count();
    assert_eq!(
        occurrences, 1,
        "expected exactly one turn to carry the session-start block"
    );
}

/// FR5: measures the assembled system-block size for a ten-turn session,
/// comparing a hypothetical baseline where the protocol block is repeated
/// every turn against the actual behavior (protocol block sent once,
/// per-turn context sent every turn).
#[test]
fn ten_turn_session_sends_far_fewer_protocol_tokens_than_resending_every_turn() {
    let (mut app, _dir) = test_app();

    let turns: Vec<String> = (0..10)
        .map(|i| send_turn(&mut app, &format!("turn {i}")))
        .collect();

    let turn_1_chars = turns[0].chars().count();
    let turn_2_chars = turns[1].chars().count();
    let after_chars: usize = turns.iter().map(|t| t.chars().count()).sum();
    // Baseline this replaces: the full block (protocol + per-turn
    // context) repeated on all ten turns, as observed in the bug report.
    let before_chars = turn_1_chars * 10;

    assert!(
        turn_1_chars > turn_2_chars,
        "turn 1 must carry more than later turns"
    );
    assert!(
        after_chars < before_chars,
        "after ({after_chars} chars) should be well below before ({before_chars} chars)"
    );
    // ~4 chars/token is a standard rough estimator; exact tokenization is
    // beside the point here — the ratio is what the fix targets.
    let before_tokens = before_chars / 4;
    let after_tokens = after_chars / 4;
    assert!(
        after_tokens * 2 < before_tokens,
        "expected at least a 2x reduction in estimated tokens over ten turns: \
             before={before_tokens} after={after_tokens}"
    );
}

/// FR6/T1: a session whose persisted key exists does not get the
/// protocol on a fresh `App` — the restart case, where the in-memory
/// map starts empty but `daemon_state` still says the block went out.
#[test]
fn persisted_key_suppresses_the_protocol_on_a_fresh_app() {
    let db = test_db();
    let (mut app, _dir) = app_with_db(Arc::clone(&db));
    let session_id = attach_session(&mut app);

    app.open_simple_prompt_dialog(None);
    assert!(
        protocol_included(&app),
        "the first turn includes the protocol"
    );
    submit_prompt(&mut app, "first turn");
    assert!(
        db.get_state(&format!("prompt_protocol_sent:{session_id}"))
            .expect("read daemon_state")
            .is_some(),
        "the send must persist the spec's daemon_state key"
    );
    kill_sessions(&mut app);

    // Restart: a fresh App over the same database, same session id.
    let (mut restarted, _dir2) = app_with_db(db);
    attach_session_with_id(&mut restarted, &session_id);
    restarted.open_simple_prompt_dialog(None);
    assert!(
        !protocol_included(&restarted),
        "a restored session with a persisted flag must not receive the protocol again"
    );
    assert!(
        restarted.session_protocol_state.is_empty(),
        "a fresh App starts with no in-memory protocol state"
    );
    kill_sessions(&mut restarted);
}

/// FR6/T2: a session resumed under a NEW id (a new uuid per spawn)
/// inherits the source's persisted flag, and the new id's dialog does
/// not send the protocol. An existing target flag is never overwritten.
#[test]
fn resumed_session_with_a_new_id_inherits_the_persisted_flag() {
    let (mut app, _dir) = test_app();
    app.db
        .set_state("prompt_protocol_sent:old-session-id", "1234567890")
        .expect("seed source flag");
    app.db
        .set_state("prompt_protocol_sent:already-flagged", "42")
        .expect("seed target flag");

    app.inherit_protocol_flag("old-session-id", "fresh-uuid-id");
    assert_eq!(
        app.db
            .get_state("prompt_protocol_sent:fresh-uuid-id")
            .unwrap()
            .as_deref(),
        Some("1234567890"),
        "the source's persisted value must be inherited verbatim"
    );

    app.inherit_protocol_flag("old-session-id", "already-flagged");
    assert_eq!(
        app.db
            .get_state("prompt_protocol_sent:already-flagged")
            .unwrap()
            .as_deref(),
        Some("42"),
        "an existing target flag wins over inheritance"
    );

    attach_session_with_id(&mut app, "fresh-uuid-id");
    app.open_simple_prompt_dialog(None);
    assert!(
        !protocol_included(&app),
        "the inherited flag suppresses the block for the new id"
    );
    kill_sessions(&mut app);
}

/// FR6/T4: a project-keyed prompt keeps today's in-memory behaviour —
/// recorded in memory, with no `daemon_state` key written at all.
#[test]
fn project_keyed_prompt_records_only_in_memory() {
    let (mut app, data_dir) = test_app();
    let project_dir = data_dir.path().join("project");
    std::fs::create_dir(&project_dir).expect("create project dir");
    let project = app
        .db
        .register_project_path(&project_dir)
        .expect("register project");
    app.projects.push(project);
    app.selected_project = app.projects.len() - 1;
    app.sidebar_layer = SidebarLayer::Knowledge;

    let session_key = app.current_prompt_session_key();
    assert!(
        session_key.starts_with("project:"),
        "expected a project key, got {session_key}"
    );

    app.open_simple_prompt_dialog(None);
    assert!(
        protocol_included(&app),
        "the first project turn includes the protocol"
    );
    submit_prompt(&mut app, "project turn");

    assert!(
        app.session_protocol_state
            .get(&session_key)
            .is_some_and(|s| s.protocol_sent),
        "the in-memory record is kept for project keys"
    );
    let project_path = app.projects[app.selected_project].path.clone();
    assert!(
        !app.protocol_persisted(&project_path),
        "no daemon_state key is written for a non-interactive session"
    );
}

/// FR6/T5: a verbatim Raw send carries no protocol and records nothing —
/// neither the in-memory flag nor the persisted key.
#[test]
fn raw_verbatim_send_records_no_protocol_flag() {
    let (mut app, _dir) = test_app();
    let session_id = attach_session(&mut app);

    app.open_simple_prompt_dialog(None);
    assert!(
        protocol_included(&app),
        "the dialog is armed for the first turn"
    );
    {
        let dialog = app
            .simple_prompt_dialog
            .as_mut()
            .expect("prompt dialog open");
        dialog.set_tab(PromptTab::Raw);
        dialog.set_section_content(RAW_SECTION_ID, "/compact".to_string());
        assert!(!dialog.sends_protocol(), "a raw send carries no protocol");
    }
    submit_prompt(&mut app, "/compact");

    let session_key = format!("interactive:{session_id}");
    assert!(
        !app.session_protocol_state
            .get(&session_key)
            .is_some_and(|s| s.protocol_sent),
        "a raw send must not record the in-memory flag"
    );
    assert!(
        !app.protocol_persisted(&session_id),
        "a raw send must not write the persisted key"
    );
    kill_sessions(&mut app);
}

/// The manual `Canopy protocol` section is gone from the prompt builder:
/// neither the registry nor the add-section picker offers it, while the
/// automatic first-turn injection still arms the dialog.
#[test]
fn canopy_protocol_section_is_no_longer_offered() {
    assert!(
        !SimplePromptDialog::get_available_sections()
            .iter()
            .any(|(name, _)| *name == "canopy_protocol"),
        "the registry must not offer the manual section"
    );
    let dialog = SimplePromptDialog::new();
    assert!(
        !addable_names(&dialog).contains(&"canopy_protocol"),
        "the add-section picker must not offer the manual section"
    );
}
