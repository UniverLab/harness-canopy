use super::harnesses::PickerState;
use super::rag::RagStage;
use super::state::{AppOutcome, KeyCode, Step, WizardApp};
use super::{resolve_open_tui_answer, SetupOutcome};
use crate::domain::canopy_config::{CanopyConfig, TemperatureUnit};
use crate::setup_module::harness_list::{HarnessEntry, HarnessInstallStatus};
use crate::setup_module::models::Platform;
use std::collections::HashMap;

fn test_platform(name: &str) -> Platform {
    Platform {
        name: name.to_string(),
        config_path: format!(".config/{name}"),
        config_format: None,
        toml_array_format: false,
        command_format: "separate".to_string(),
        mcp_servers_key: vec![],
        deprecated_keys: vec![],
        unsupported_keys: vec![],
        fields_mapping: HashMap::new(),
        required_fields: HashMap::new(),
        required_field_defaults: Default::default(),
        server_extras: HashMap::new(),
        skills_dir: None,
        instruction_file: None,
        instruction_precedence: vec![],
        user_instruction_file: None,
        provider: None,
        tool_name: None,
        cli: None,
        project_paths: vec![],
        docs_url: None,
        free_tier: None,
        free_tier_checked_at: None,
        free_tier_source: None,
        install_paths: vec![],
        install_commands: vec![],
        login_command: None,
        login_check_command: None,
        login_checked_at: None,
    }
}

fn entry(name: &str, status: HarnessInstallStatus) -> HarnessEntry {
    HarnessEntry {
        platform: test_platform(name),
        status,
        binary_path: None,
    }
}

fn app_with_one_installed(cfg: &CanopyConfig, local_ok: bool) -> WizardApp {
    let picker = PickerState::from_entries_offline(vec![
        entry("claude", HarnessInstallStatus::Installed),
        entry("codex", HarnessInstallStatus::NotInstalled),
    ]);
    WizardApp::from_picker_offline(cfg, picker, local_ok)
}

#[test]
fn defaults_mirror_existing_config() {
    let cfg = CanopyConfig {
        temperature_unit: TemperatureUnit::Fahrenheit,
        announcements_enabled: true,
        theme: "modern".to_string(),
        embeddings_model: "baai/bge-base-en-v1.5".to_string(),
        similarity_threshold: 0.42,
        rag_personal_dirs: vec!["/tmp/notes".to_string()],
        rag_max_file_mb: 25,
        ..Default::default()
    };

    let app = app_with_one_installed(&cfg, true);

    assert_eq!(app.step, Step::Platforms);
    assert!(app.checked.contains("claude"));
    assert!(!app.checked.contains("codex"));
    assert_eq!(app.temp, TemperatureUnit::Fahrenheit);
    assert!(app.announce);
    assert_eq!(app.theme, "modern");
    assert_eq!(app.rag.stage, RagStage::KeepCurrent);
    assert!(app.rag.keep_current);
    assert!(app.open_tui);
}

#[test]
fn toggle_changes_step_values_and_enter_advances_in_exact_order() {
    let cfg = CanopyConfig {
        embeddings_model: "baai/bge-base-en-v1.5".to_string(),
        rag_personal_dirs: vec!["/tmp/notes".to_string()],
        rag_max_file_mb: 25,
        ..Default::default()
    };
    let mut app = app_with_one_installed(&cfg, true);

    assert_eq!(app.step, Step::Platforms);
    assert_eq!(app.apply_key(KeyCode::Enter), AppOutcome::Continue);
    assert_eq!(app.step, Step::Temp);

    app.toggle();
    assert_eq!(app.temp, TemperatureUnit::Fahrenheit);
    // Temperature goes straight to the theme: announcements are not asked.
    assert_eq!(app.apply_key(KeyCode::Enter), AppOutcome::Continue);
    assert_eq!(app.step, Step::Theme);
    assert!(app.announce, "announcements keep their on-by-default value");

    app.toggle();
    assert_eq!(app.theme, "modern");
    assert_eq!(app.apply_key(KeyCode::Enter), AppOutcome::Continue);
    assert_eq!(app.step, Step::Rag);

    // Keep existing RAG -> advances directly to the final screen
    assert_eq!(app.apply_key(KeyCode::Enter), AppOutcome::Continue);
    assert_eq!(app.step, Step::Confirm);

    assert_eq!(app.apply_key(KeyCode::Enter), AppOutcome::Done);
}

#[test]
fn esc_backs_through_steps_and_cancels_at_platforms() {
    let cfg = CanopyConfig::default();
    let mut app = app_with_one_installed(&cfg, true);
    app.step = Step::Confirm;

    assert_eq!(app.apply_key(KeyCode::Esc), AppOutcome::Continue);
    assert_eq!(app.step, Step::Rag);

    assert_eq!(app.apply_key(KeyCode::Esc), AppOutcome::Continue);
    assert_eq!(app.step, Step::Theme);

    assert_eq!(app.apply_key(KeyCode::Esc), AppOutcome::Continue);
    assert_eq!(app.step, Step::Temp);

    assert_eq!(app.apply_key(KeyCode::Esc), AppOutcome::Continue);
    assert_eq!(app.step, Step::Platforms);

    assert_eq!(app.apply_key(KeyCode::Esc), AppOutcome::Cancelled);
}

#[test]
fn confirm_maps_via_resolve_open_tui_answer() {
    let cfg = CanopyConfig::default();
    let mut app = app_with_one_installed(&cfg, true);
    app.step = Step::Confirm;
    assert!(app.open_tui);

    let mut out = Vec::new();
    assert_eq!(
        resolve_open_tui_answer(app.open_tui, &mut out),
        SetupOutcome::LaunchTui
    );

    app.apply_key(KeyCode::Space);
    assert!(!app.open_tui);
    assert_eq!(
        resolve_open_tui_answer(app.open_tui, &mut out),
        SetupOutcome::Done
    );
}

#[test]
fn rag_keep_preserves_existing_values_or_disables_when_unavailable() {
    let cfg = CanopyConfig {
        embeddings_model: "baai/bge-base-en-v1.5".to_string(),
        similarity_threshold: 0.42,
        rag_personal_dirs: vec!["/tmp/docs".to_string()],
        rag_max_file_mb: 33,
        ..Default::default()
    };

    let mut keep_ok = app_with_one_installed(&cfg, true);
    keep_ok.step = Step::Rag;
    assert_eq!(keep_ok.apply_key(KeyCode::Enter), AppOutcome::Continue);
    assert_eq!(keep_ok.step, Step::Confirm);
    assert!(keep_ok.rag.disabled_reason.is_none());
    assert_eq!(keep_ok.rag.embeddings_model, "baai/bge-base-en-v1.5");
    assert_eq!(keep_ok.rag.similarity_threshold, 0.42);
    assert_eq!(keep_ok.rag.rag_personal_dirs, vec!["/tmp/docs".to_string()]);
    assert_eq!(keep_ok.rag.rag_max_file_mb, 33);

    let mut keep_unavailable = app_with_one_installed(&cfg, false);
    keep_unavailable.step = Step::Rag;
    assert_eq!(
        keep_unavailable.apply_key(KeyCode::Enter),
        AppOutcome::Continue
    );
    assert_eq!(keep_unavailable.step, Step::Confirm);
    assert!(keep_unavailable.rag.disabled_reason.is_some());
    assert_eq!(keep_unavailable.rag.embeddings_model, "");
    assert!(keep_unavailable.rag.rag_personal_dirs.is_empty());
}

#[test]
fn unchecking_all_platforms_finishes_early_on_enter() {
    let cfg = CanopyConfig::default();
    let mut app = app_with_one_installed(&cfg, true);
    assert!(app.checked.contains("claude"));

    app.apply_key(KeyCode::Space);
    assert!(app.checked.is_empty());
    assert_eq!(app.apply_key(KeyCode::Enter), AppOutcome::Done);
}

#[test]
fn platform_filter_esc_clears_filter_without_cancelling_wizard() {
    let cfg = CanopyConfig::default();
    let mut app = app_with_one_installed(&cfg, true);

    assert_eq!(app.apply_key(KeyCode::Char('/')), AppOutcome::Continue);
    assert!(app.picker.filtering);
    assert_eq!(app.apply_key(KeyCode::Char('c')), AppOutcome::Continue);
    assert_eq!(app.picker.filter, "c");

    assert_eq!(app.apply_key(KeyCode::Esc), AppOutcome::Continue);
    assert!(!app.picker.filtering);
    assert!(app.picker.filter.is_empty());
    assert_eq!(app.step, Step::Platforms);
}

#[test]
fn rag_reconfigure_validates_empty_dirs_and_max_file_mb() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("notes")).unwrap();
    let cfg = CanopyConfig::default();
    let mut app = app_with_one_installed(&cfg, true);
    app.step = Step::Rag;
    app.rag.dir_browser = crate::setup_module::dir_browser::DirBrowserState::new(
        &dir.path().to_string_lossy(),
        Default::default(),
    );

    // Enable RAG -> Model -> Dirs
    assert_eq!(app.apply_key(KeyCode::Space), AppOutcome::Continue);
    assert!(app.rag.enabled);
    assert_eq!(app.apply_key(KeyCode::Enter), AppOutcome::Continue);
    assert_eq!(app.rag.stage, RagStage::Model);
    assert_eq!(app.apply_key(KeyCode::Enter), AppOutcome::Continue);
    assert_eq!(app.rag.stage, RagStage::Dirs);

    // Empty dirs cannot advance
    assert_eq!(app.apply_key(KeyCode::Enter), AppOutcome::Continue);
    assert_eq!(app.rag.stage, RagStage::Dirs);
    assert!(app.rag.error.is_some());

    // Mark "notes" and advance to MaxFileMb
    assert_eq!(app.apply_key(KeyCode::Space), AppOutcome::Continue);
    assert_eq!(app.apply_key(KeyCode::Enter), AppOutcome::Continue);
    assert_eq!(app.rag.stage, RagStage::MaxFileMb);

    // Invalid value ("0") stays on MaxFileMb with error
    app.rag.max_file_mb_input = "0".to_string();
    assert_eq!(app.apply_key(KeyCode::Enter), AppOutcome::Continue);
    assert_eq!(app.rag.stage, RagStage::MaxFileMb);
    assert!(app.rag.error.is_some());

    // Valid value advances to the final screen
    app.rag.max_file_mb_input = "15".to_string();
    assert_eq!(app.apply_key(KeyCode::Enter), AppOutcome::Continue);
    assert_eq!(app.step, Step::Confirm);
    assert_eq!(app.rag.rag_max_file_mb, 15);
}

#[test]
fn wizard_has_five_steps_and_the_last_is_the_final_screen() {
    assert_eq!(Step::TOTAL, 5);
    assert_eq!(Step::Platforms.number(), 1);
    assert_eq!(Step::Confirm.number(), Step::TOTAL);
}

#[test]
fn filesystem_root_can_be_changed_on_the_final_screen() {
    let cfg = CanopyConfig::default();
    let mut app =
        app_with_one_installed(&cfg, true).with_mcp("/tmp/workspace".to_string(), true, Vec::new());
    app.step = Step::Confirm;

    assert_eq!(app.apply_key(KeyCode::Char('b')), AppOutcome::Continue);
    assert!(
        app.browsing_mcp_root,
        "b must open the fs root browser on the final screen"
    );
}
