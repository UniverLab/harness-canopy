//! Create-mode key handling for the Ctrl+N dialog.
//!
//! Split out of `new_agent_dialog.rs` so the parent stays tidy: Hub-style
//! `Agent` | `Terminal` tabs (switched with `Shift+Left` / `Shift+Right`)
//! with compact single-line controls on top and the directory browser at the
//! bottom, plus the two-step New-or-Resume flow on the `Agent` tab.

use anyhow::Result;
use ratatui::crossterm::event::{KeyCode, KeyModifiers};

use crate::tui::app::dialog::{CreateStep, CreateTab, NewAgentDialog, NewTaskMode};
use crate::tui::app::session_resume::ResumableSession;
use crate::tui::app::types::App;

use super::super::handler_errors::report_handler_error;
use super::{handle_cli_picker_key, step_cli_selection, step_shell_selection};

/// What the `Configure` step decided.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ConfigureAction {
    None,
    Close,
    LaunchNew,
    LaunchTerminal,
    ShowResumeChoice,
}

/// What the `ResumeChoice` step decided.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ResumeAction {
    None,
    Back,
    LaunchNew,
    LaunchResume,
}

/// Entry point for create-mode keys (the dialog is not in edit mode).
pub(crate) fn handle_create_key(
    app: &mut App,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> Result<()> {
    enum After {
        Close,
        Launch,
    }
    let after = {
        let Some(dialog) = app.new_agent_dialog.as_mut() else {
            return Ok(());
        };
        if dialog.step == CreateStep::ResumeChoice {
            match resume_key(dialog, code) {
                ResumeAction::None => return Ok(()),
                ResumeAction::Back => {
                    dialog.step = CreateStep::Configure;
                    return Ok(());
                }
                ResumeAction::LaunchNew => {
                    dialog.task_mode = NewTaskMode::Interactive;
                    After::Launch
                }
                ResumeAction::LaunchResume => {
                    apply_resume_index(dialog);
                    After::Launch
                }
            }
        } else {
            match configure_key(dialog, code, modifiers) {
                ConfigureAction::None | ConfigureAction::ShowResumeChoice => return Ok(()),
                ConfigureAction::Close => After::Close,
                ConfigureAction::LaunchNew | ConfigureAction::LaunchTerminal => After::Launch,
            }
        }
    };
    match after {
        After::Close => app.close_new_agent_dialog(),
        After::Launch => launch_new_session(app),
    }
    Ok(())
}

/// Launch the dialog as-is (new session or terminal) with error reporting.
pub(crate) fn launch_new_session(app: &mut App) {
    if let Err(e) = app.launch_new_agent() {
        report_handler_error(app, "Could not open session", &e);
        app.close_new_agent_dialog();
    }
}

/// Apply the currently selected resume row (`resume_choice_index >= 1`) and
/// launch it as a resumed session.
pub(crate) fn launch_resume_row(app: &mut App) {
    if let Some(dialog) = app.new_agent_dialog.as_mut() {
        apply_resume_index(dialog);
    }
    launch_new_session(app);
}

/// Pure Configure-step decision: moves `dialog` and reports what the caller
/// must do next. Never launches by itself so unit tests stay process-free.
pub(crate) fn configure_key(
    dialog: &mut NewAgentDialog,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> ConfigureAction {
    // While the harness picker is open, every key goes through the shared
    // picker path (identical to the full dialog): arrows move the highlight,
    // `Enter` confirms, `Esc` closes, typing filters.
    if dialog.cli_picker_open {
        handle_cli_picker_key(dialog, code);
        return ConfigureAction::None;
    }
    if modifiers.contains(KeyModifiers::SHIFT) {
        match code {
            KeyCode::Left => {
                dialog.set_tab(other_tab(dialog.tab));
                return ConfigureAction::None;
            }
            KeyCode::Right => {
                dialog.set_tab(other_tab(dialog.tab));
                return ConfigureAction::None;
            }
            _ => {}
        }
    }

    match code {
        KeyCode::Esc => ConfigureAction::Close,
        KeyCode::Enter if modifiers.contains(KeyModifiers::CONTROL) => {
            // Bypass ResumeChoice even when resumable sessions exist.
            dialog.task_mode = NewTaskMode::Interactive;
            match dialog.tab {
                CreateTab::Agent => ConfigureAction::LaunchNew,
                CreateTab::Terminal => ConfigureAction::LaunchTerminal,
            }
        }
        KeyCode::Enter if !modifiers.contains(KeyModifiers::SHIFT) => enter_configure(dialog),
        KeyCode::Tab => {
            advance_field(dialog, true);
            ConfigureAction::None
        }
        KeyCode::BackTab => {
            advance_field(dialog, false);
            ConfigureAction::None
        }
        _ => {
            if is_dir_field(dialog) {
                handle_dir_key(dialog, code);
            } else {
                handle_compact_key(dialog, code);
            }
            ConfigureAction::None
        }
    }
}

/// Pure ResumeChoice-step decision. `LaunchResume` needs
/// [`apply_resume_index`] before launching.
pub(crate) fn resume_key(dialog: &mut NewAgentDialog, code: KeyCode) -> ResumeAction {
    let total = dialog.mode_candidates.len() + 1;
    match code {
        KeyCode::Up => {
            dialog.resume_choice_index =
                crate::tui::selection::move_index(dialog.resume_choice_index, total, false);
            ResumeAction::None
        }
        KeyCode::Down => {
            dialog.resume_choice_index =
                crate::tui::selection::move_index(dialog.resume_choice_index, total, true);
            ResumeAction::None
        }
        KeyCode::Enter => {
            if dialog.resume_choice_index == 0 {
                ResumeAction::LaunchNew
            } else {
                ResumeAction::LaunchResume
            }
        }
        KeyCode::Esc | KeyCode::Backspace => ResumeAction::Back,
        _ => ResumeAction::None,
    }
}

/// Apply the selected resumable session (`resume_choice_index >= 1`) and
/// mark the dialog as resuming, ready to launch.
pub(crate) fn apply_resume_index(dialog: &mut NewAgentDialog) {
    if let Some(session) = dialog
        .mode_candidates
        .get(dialog.resume_choice_index.saturating_sub(1))
        .cloned()
    {
        dialog.apply_resume_choice(ResumableSession::from(&session));
    }
    dialog.task_mode = NewTaskMode::Resume;
}

fn enter_configure(dialog: &mut NewAgentDialog) -> ConfigureAction {
    if dialog.tab == CreateTab::Terminal {
        return ConfigureAction::LaunchTerminal;
    }
    dialog.refresh_resume_candidates(true);
    // The choice list below renders `mode_candidates` directly; the legacy
    // inline pickers stay out of the create flow.
    dialog.session_resume_picker = None;
    dialog.session_picker_open = false;
    if dialog.mode_candidates.is_empty() {
        ConfigureAction::LaunchNew
    } else {
        dialog.step = CreateStep::ResumeChoice;
        dialog.resume_choice_index = 0;
        ConfigureAction::ShowResumeChoice
    }
}

fn other_tab(tab: CreateTab) -> CreateTab {
    match tab {
        CreateTab::Agent => CreateTab::Terminal,
        CreateTab::Terminal => CreateTab::Agent,
    }
}

fn field_count(tab: CreateTab) -> usize {
    match tab {
        // 0 Harness · 1 Yolo · 2 Sandbox · 3 Directory.
        CreateTab::Agent => 4,
        // 0 Shell · 1 Directory.
        CreateTab::Terminal => 2,
    }
}

fn advance_field(dialog: &mut NewAgentDialog, forward: bool) {
    let count = field_count(dialog.tab);
    dialog.field = if forward {
        (dialog.field + 1) % count
    } else {
        (dialog.field + count - 1) % count
    };
}

fn is_dir_field(dialog: &NewAgentDialog) -> bool {
    match dialog.tab {
        CreateTab::Agent => dialog.field == 3,
        CreateTab::Terminal => dialog.field == 1,
    }
}

fn dir_above_field(tab: CreateTab) -> usize {
    match tab {
        CreateTab::Agent => 2,
        CreateTab::Terminal => 0,
    }
}

fn handle_compact_key(dialog: &mut NewAgentDialog, code: KeyCode) {
    match code {
        KeyCode::Down => advance_field(dialog, true),
        KeyCode::Up => {
            if dialog.field > 0 {
                dialog.field -= 1;
            }
        }
        KeyCode::Left | KeyCode::Right => {
            cycle_or_toggle(dialog, matches!(code, KeyCode::Right));
        }
        // Same as the full dialog's harness row: `Space` opens the
        // filterable harness list, and typing seeds its filter.
        KeyCode::Char(' ') if dialog.tab == CreateTab::Agent && dialog.field == 0 => {
            dialog.open_cli_picker();
        }
        KeyCode::Char(' ') => toggle_focused(dialog),
        KeyCode::Char(c) if dialog.tab == CreateTab::Agent && dialog.field == 0 => {
            dialog.open_cli_picker();
            dialog.push_cli_picker_filter(c);
        }
        KeyCode::Char(_) => {}
        _ => {}
    }
}

/// `Left`/`Right` cycles the Harness or Shell selector and toggles the
/// Yolo/Sandbox checkboxes; it never opens a dropdown list.
fn cycle_or_toggle(dialog: &mut NewAgentDialog, forward: bool) {
    match dialog.tab {
        CreateTab::Agent => match dialog.field {
            0 => step_cli_selection(dialog, forward),
            1 => toggle_yolo(dialog),
            2 => {
                dialog.sandbox_mode = !dialog.sandbox_mode;
            }
            _ => {}
        },
        CreateTab::Terminal => {
            if dialog.field == 0 {
                step_shell_selection(dialog, forward);
            }
        }
    }
}

fn toggle_focused(dialog: &mut NewAgentDialog) {
    match dialog.tab {
        CreateTab::Agent => match dialog.field {
            1 => toggle_yolo(dialog),
            2 => {
                dialog.sandbox_mode = !dialog.sandbox_mode;
            }
            _ => {}
        },
        CreateTab::Terminal => {}
    }
}

fn toggle_yolo(dialog: &mut NewAgentDialog) {
    if dialog.selected_yolo_flag().is_some() {
        dialog.yolo_mode = !dialog.yolo_mode;
    }
}

fn handle_dir_key(dialog: &mut NewAgentDialog, code: KeyCode) {
    match code {
        KeyCode::Up => {
            let len = dialog.filtered_dir_entries().len();
            if len == 0 || dialog.dir_selected == 0 {
                dialog.field = dir_above_field(dialog.tab);
            } else {
                dialog.dir_selected -= 1;
                dialog.update_dir_preview();
            }
        }
        KeyCode::Down => {
            let len = dialog.filtered_dir_entries().len();
            if len == 0 {
                return;
            }
            dialog.dir_selected = crate::tui::selection::move_index(dialog.dir_selected, len, true);
            dialog.update_dir_preview();
        }
        KeyCode::Right => dialog.navigate_to_selected(),
        KeyCode::Left => dialog.go_up(),
        KeyCode::Backspace if !dialog.dir_filter.is_empty() => {
            dialog.dir_filter.pop();
            dialog.dir_selected = 0;
        }
        KeyCode::Char(c) => {
            dialog.dir_filter.push(c);
            dialog.dir_selected = 0;
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::session::InteractiveSession;

    const SHIFT: KeyModifiers = KeyModifiers::SHIFT;
    const CONTROL: KeyModifiers = KeyModifiers::CONTROL;
    const NONE: KeyModifiers = KeyModifiers::NONE;

    fn agent_dialog(dir: &str) -> NewAgentDialog {
        let mut d = NewAgentDialog::new(Some(dir));
        d.available_clis = vec![
            crate::domain::models::Cli::new("claude"),
            crate::domain::models::Cli::new("codex"),
        ];
        d.cli_configs = vec![None, None];
        d.cli_index = 0;
        d.working_dir = dir.to_string();
        d
    }

    fn yolo_dialog() -> NewAgentDialog {
        let mut d = agent_dialog("/tmp/proj");
        d.cli_configs = vec![
            Some(crate::domain::cli_config::CliConfig {
                name: "claude".into(),
                binary: "claude".into(),
                yolo_flag: Some("--yolo".into()),
                ..Default::default()
            }),
            None,
        ];
        d
    }

    fn session(id: &str, cli: &str, dir: &str) -> InteractiveSession {
        InteractiveSession {
            id: id.to_string(),
            name: format!("session-{id}"),
            cli: cli.to_string(),
            working_dir: dir.to_string(),
            args: None,
            started_at: "2026-10-01T09:00:00Z".to_string(),
            status: "completed".to_string(),
            session_type: "interactive".to_string(),
            pid: None,
            boot_id: None,
            harness_conversation_id: None,
        }
    }

    #[test]
    fn shift_arrows_switch_tabs_preserving_directory() {
        let mut d = agent_dialog("/tmp/shared");
        d.field = 3;
        assert_eq!(
            configure_key(&mut d, KeyCode::Right, SHIFT),
            ConfigureAction::None
        );
        assert_eq!(d.tab, CreateTab::Terminal);
        assert_eq!(d.field, 0);
        assert_eq!(d.working_dir, "/tmp/shared");
        assert_eq!(d.step, CreateStep::Configure);

        assert_eq!(
            configure_key(&mut d, KeyCode::Left, SHIFT),
            ConfigureAction::None
        );
        assert_eq!(d.tab, CreateTab::Agent);
        assert_eq!(d.working_dir, "/tmp/shared");
    }

    #[test]
    fn tab_cycles_agent_fields_in_order_and_wraps() {
        let mut d = agent_dialog("/tmp");
        for expected in [1, 2, 3, 0] {
            assert_eq!(
                configure_key(&mut d, KeyCode::Tab, NONE),
                ConfigureAction::None
            );
            assert_eq!(d.field, expected);
        }
        assert_eq!(
            configure_key(&mut d, KeyCode::BackTab, NONE),
            ConfigureAction::None
        );
        assert_eq!(d.field, 3);
    }

    #[test]
    fn tab_cycles_terminal_shell_and_directory() {
        let mut d = agent_dialog("/tmp");
        d.set_tab(CreateTab::Terminal);
        assert_eq!(
            configure_key(&mut d, KeyCode::Tab, NONE),
            ConfigureAction::None
        );
        assert_eq!(d.field, 1);
        assert_eq!(
            configure_key(&mut d, KeyCode::Tab, NONE),
            ConfigureAction::None
        );
        assert_eq!(d.field, 0);
    }

    #[test]
    fn down_up_walk_compact_fields_without_wrapping_past_ends() {
        let mut d = agent_dialog("/tmp");
        for expected in [1, 2, 3] {
            assert_eq!(
                configure_key(&mut d, KeyCode::Down, NONE),
                ConfigureAction::None
            );
            assert_eq!(d.field, expected);
        }
        for expected in [2, 1, 0, 0] {
            assert_eq!(
                configure_key(&mut d, KeyCode::Up, NONE),
                ConfigureAction::None
            );
            assert_eq!(d.field, expected);
        }
    }

    #[test]
    fn left_right_cycle_harness_without_opening_a_picker() {
        let mut d = agent_dialog("/tmp");
        assert_eq!(d.field, 0);
        assert_eq!(
            configure_key(&mut d, KeyCode::Right, NONE),
            ConfigureAction::None
        );
        assert_eq!(d.selected_cli().as_str(), "codex");
        assert!(!d.cli_picker_open);
        assert_eq!(
            configure_key(&mut d, KeyCode::Left, NONE),
            ConfigureAction::None
        );
        assert_eq!(d.selected_cli().as_str(), "claude");
        assert!(!d.cli_picker_open);
    }

    #[test]
    fn space_on_harness_opens_the_picker() {
        let mut d = agent_dialog("/tmp");
        assert_eq!(d.field, 0);
        assert_eq!(
            configure_key(&mut d, KeyCode::Char(' '), NONE),
            ConfigureAction::None
        );
        assert!(d.cli_picker_open);
        assert!(d.cli_picker_filter.is_empty());
    }

    #[test]
    fn typing_on_harness_opens_picker_with_that_filter() {
        let mut d = agent_dialog("/tmp");
        assert_eq!(
            configure_key(&mut d, KeyCode::Char('x'), NONE),
            ConfigureAction::None
        );
        assert!(d.cli_picker_open);
        assert_eq!(d.cli_picker_filter, "x");
        // Typing on other compact fields never opens the harness picker.
        let mut d = agent_dialog("/tmp");
        d.field = 1;
        assert_eq!(
            configure_key(&mut d, KeyCode::Char('x'), NONE),
            ConfigureAction::None
        );
        assert!(!d.cli_picker_open);
    }

    #[test]
    fn picker_arrows_move_highlight_without_leaving_configure() {
        let mut d = agent_dialog("/tmp");
        d.open_cli_picker();
        assert_eq!(
            configure_key(&mut d, KeyCode::Down, NONE),
            ConfigureAction::None
        );
        assert_eq!(d.selected_cli().as_str(), "codex");
        assert!(d.cli_picker_open);
        assert_eq!(
            configure_key(&mut d, KeyCode::Up, NONE),
            ConfigureAction::None
        );
        assert_eq!(d.selected_cli().as_str(), "claude");
    }

    #[test]
    fn enter_with_picker_open_confirms_without_advancing_or_launching() {
        let mut d = agent_dialog("/tmp");
        d.open_cli_picker();
        d.move_cli_picker_next();
        assert_eq!(d.selected_cli().as_str(), "codex");
        assert_eq!(
            configure_key(&mut d, KeyCode::Enter, NONE),
            ConfigureAction::None
        );
        assert!(!d.cli_picker_open);
        assert_eq!(d.selected_cli().as_str(), "codex");
        assert_eq!(d.step, CreateStep::Configure);
    }

    #[test]
    fn esc_with_picker_open_closes_without_changing_harness() {
        let mut d = agent_dialog("/tmp");
        d.open_cli_picker();
        assert_eq!(
            configure_key(&mut d, KeyCode::Esc, NONE),
            ConfigureAction::None
        );
        assert!(!d.cli_picker_open);
        assert_eq!(d.cli_index, 0);
        assert_eq!(d.selected_cli().as_str(), "claude");
        assert_eq!(d.step, CreateStep::Configure);
    }

    #[test]
    fn typing_with_picker_open_extends_filter_and_backspace_edits_it() {
        let mut d = agent_dialog("/tmp");
        d.open_cli_picker();
        assert_eq!(
            configure_key(&mut d, KeyCode::Char('o'), NONE),
            ConfigureAction::None
        );
        assert_eq!(d.cli_picker_filter, "o");
        assert_eq!(
            configure_key(&mut d, KeyCode::Backspace, NONE),
            ConfigureAction::None
        );
        assert!(d.cli_picker_filter.is_empty());
        assert!(d.cli_picker_open);
    }

    #[test]
    fn switching_tab_closes_open_harness_picker() {
        let mut d = agent_dialog("/tmp");
        d.open_cli_picker();
        d.push_cli_picker_filter('c');
        d.set_tab(CreateTab::Terminal);
        assert!(!d.cli_picker_open);
        assert!(d.cli_picker_filter.is_empty());
        assert_eq!(d.tab, CreateTab::Terminal);
    }

    #[test]
    fn left_right_cycle_shell_on_terminal_tab() {
        let mut d = agent_dialog("/tmp");
        d.set_tab(CreateTab::Terminal);
        if d.available_shells.len() < 2 {
            d.available_shells = vec!["bash".to_string(), "zsh".to_string()];
        }
        let before = d.shell_index;
        assert_eq!(
            configure_key(&mut d, KeyCode::Right, NONE),
            ConfigureAction::None
        );
        assert_eq!(d.shell_index, (before + 1) % d.available_shells.len());
    }

    #[test]
    fn space_toggles_yolo_and_sandbox() {
        let mut d = yolo_dialog();
        d.field = 1;
        assert_eq!(
            configure_key(&mut d, KeyCode::Char(' '), NONE),
            ConfigureAction::None
        );
        assert!(d.yolo_mode);
        d.field = 2;
        assert_eq!(
            configure_key(&mut d, KeyCode::Char(' '), NONE),
            ConfigureAction::None
        );
        assert!(d.sandbox_mode);
    }

    #[test]
    fn space_leaves_yolo_alone_without_a_harness_flag() {
        let mut d = agent_dialog("/tmp");
        d.field = 1;
        assert_eq!(
            configure_key(&mut d, KeyCode::Char(' '), NONE),
            ConfigureAction::None
        );
        assert!(!d.yolo_mode);
    }

    #[test]
    fn up_at_dir_top_returns_to_sandbox_or_shell() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("alpha")).unwrap();
        let workdir = root.path().to_string_lossy().to_string();

        let mut d = agent_dialog(&workdir);
        d.field = 3;
        d.dir_selected = 0;
        assert_eq!(
            configure_key(&mut d, KeyCode::Up, NONE),
            ConfigureAction::None
        );
        assert_eq!(d.field, 2);

        d.set_tab(CreateTab::Terminal);
        d.field = 1;
        d.dir_selected = 0;
        assert_eq!(
            configure_key(&mut d, KeyCode::Up, NONE),
            ConfigureAction::None
        );
        assert_eq!(d.field, 0);
    }

    #[test]
    fn up_with_empty_dir_list_returns_to_field_above() {
        let mut d = agent_dialog("/tmp/does-not-exist-xyz");
        d.dir_entries.clear();
        d.field = 3;
        assert_eq!(
            configure_key(&mut d, KeyCode::Up, NONE),
            ConfigureAction::None
        );
        assert_eq!(d.field, 2);
    }

    #[test]
    fn dir_typing_filters_and_backspace_edits() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("alpha")).unwrap();
        let workdir = root.path().to_string_lossy().to_string();
        let mut d = agent_dialog(&workdir);
        d.field = 3;

        assert_eq!(
            configure_key(&mut d, KeyCode::Char('z'), NONE),
            ConfigureAction::None
        );
        assert_eq!(d.dir_filter, "z");
        assert_eq!(d.field, 3);
        assert_eq!(
            configure_key(&mut d, KeyCode::Backspace, NONE),
            ConfigureAction::None
        );
        assert!(d.dir_filter.is_empty());
    }

    #[test]
    fn enter_on_agent_launches_directly_without_sessions() {
        let mut d = agent_dialog("/tmp/proj");
        d.resume_sessions = vec![session("s1", "claude", "/tmp/other")];
        assert_eq!(
            configure_key(&mut d, KeyCode::Enter, NONE),
            ConfigureAction::LaunchNew
        );
        assert_eq!(d.step, CreateStep::Configure);
    }

    #[test]
    fn enter_on_agent_opens_resume_choice_with_sessions() {
        let mut d = agent_dialog("/tmp/proj");
        d.resume_sessions = vec![
            session("s1", "claude", "/tmp/proj"),
            session("s2", "claude", "/tmp/proj"),
            session("s3", "codex", "/tmp/proj"),
        ];
        assert_eq!(
            configure_key(&mut d, KeyCode::Enter, NONE),
            ConfigureAction::ShowResumeChoice
        );
        assert_eq!(d.step, CreateStep::ResumeChoice);
        assert_eq!(d.resume_choice_index, 0);
        let ids: Vec<&str> = d.mode_candidates.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["s1", "s2"]);
    }

    #[test]
    fn ctrl_enter_bypasses_resume_choice() {
        let mut d = agent_dialog("/tmp/proj");
        d.resume_sessions = vec![session("s1", "claude", "/tmp/proj")];
        assert_eq!(
            configure_key(&mut d, KeyCode::Enter, CONTROL),
            ConfigureAction::LaunchNew
        );
        assert_eq!(d.step, CreateStep::Configure);
        assert!(d.mode_candidates.is_empty());
    }

    #[test]
    fn enter_on_terminal_launches_directly() {
        let mut d = agent_dialog("/tmp/proj");
        d.set_tab(CreateTab::Terminal);
        d.resume_sessions = vec![session("s1", "claude", "/tmp/proj")];
        assert_eq!(
            configure_key(&mut d, KeyCode::Enter, NONE),
            ConfigureAction::LaunchTerminal
        );
    }

    #[test]
    fn esc_in_configure_closes() {
        let mut d = agent_dialog("/tmp");
        assert_eq!(
            configure_key(&mut d, KeyCode::Esc, NONE),
            ConfigureAction::Close
        );
    }

    #[test]
    fn resume_up_down_moves_across_start_and_sessions() {
        let mut d = agent_dialog("/tmp/proj");
        d.mode_candidates = vec![
            session("s1", "claude", "/tmp/proj"),
            session("s2", "claude", "/tmp/proj"),
        ];
        d.step = CreateStep::ResumeChoice;
        d.resume_choice_index = 0;

        assert_eq!(resume_key(&mut d, KeyCode::Down), ResumeAction::None);
        assert_eq!(d.resume_choice_index, 1);
        assert_eq!(resume_key(&mut d, KeyCode::Down), ResumeAction::None);
        assert_eq!(d.resume_choice_index, 2);
        assert_eq!(resume_key(&mut d, KeyCode::Down), ResumeAction::None);
        assert_eq!(d.resume_choice_index, 0);
        assert_eq!(resume_key(&mut d, KeyCode::Up), ResumeAction::None);
        assert_eq!(d.resume_choice_index, 2);
    }

    #[test]
    fn esc_and_backspace_leave_resume_choice_intact() {
        let mut d = agent_dialog("/tmp/proj");
        d.set_tab(CreateTab::Terminal);
        d.set_tab(CreateTab::Agent);
        d.step = CreateStep::ResumeChoice;
        d.resume_choice_index = 1;
        d.yolo_mode = true;
        let harness = d.selected_cli().as_str().to_string();
        let dir = d.working_dir.clone();

        assert_eq!(resume_key(&mut d, KeyCode::Esc), ResumeAction::Back);
        d.step = CreateStep::Configure;
        assert_eq!(resume_key(&mut d, KeyCode::Backspace), ResumeAction::Back);

        assert_eq!(d.tab, CreateTab::Agent);
        assert_eq!(d.selected_cli().as_str(), harness);
        assert!(d.yolo_mode);
        assert_eq!(d.working_dir, dir);
    }

    #[test]
    fn enter_on_start_row_launches_new() {
        let mut d = agent_dialog("/tmp/proj");
        d.mode_candidates = vec![session("s1", "claude", "/tmp/proj")];
        d.step = CreateStep::ResumeChoice;
        d.resume_choice_index = 0;
        assert_eq!(resume_key(&mut d, KeyCode::Enter), ResumeAction::LaunchNew);
    }

    #[test]
    fn enter_on_session_row_resumes_it() {
        let mut d = agent_dialog("/tmp/proj");
        d.mode_candidates = vec![
            session("s1", "claude", "/tmp/proj"),
            session("s2", "claude", "/tmp/proj"),
        ];
        d.step = CreateStep::ResumeChoice;
        d.resume_choice_index = 2;
        assert_eq!(
            resume_key(&mut d, KeyCode::Enter),
            ResumeAction::LaunchResume
        );
        apply_resume_index(&mut d);
        assert_eq!(d.task_mode, NewTaskMode::Resume);
        assert_eq!(d.selected_resume_session.as_ref().unwrap().id, "s2");
    }
}
