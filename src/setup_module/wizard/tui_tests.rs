use super::harnesses::PickerState;
use super::state::{Step, WizardApp};
use super::tui::render_wizard;
use crate::domain::canopy_config::CanopyConfig;
use crate::setup_module::harness_list::{HarnessEntry, HarnessInstallStatus};
use crate::setup_module::models::Platform;
use ratatui::backend::TestBackend;
use ratatui::Terminal;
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
        free_tier: Some("yes".to_string()),
        free_tier_checked_at: None,
        free_tier_source: None,
        install_paths: vec![],
        install_commands: vec![],
        login_command: None,
        login_check_command: None,
        login_checked_at: None,
    }
}

fn render_to_string(app: &WizardApp, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|frame| render_wizard(frame, app)).unwrap();
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..height {
        for x in 0..width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn sample_app() -> WizardApp {
    let picker = PickerState::from_entries_offline(vec![
        HarnessEntry {
            platform: test_platform("claude"),
            status: HarnessInstallStatus::Installed,
            binary_path: None,
        },
        HarnessEntry {
            platform: test_platform("codex"),
            status: HarnessInstallStatus::NotInstalled,
            binary_path: None,
        },
    ]);
    WizardApp::from_picker_offline(&CanopyConfig::default(), picker, true).with_mcp(
        "/tmp/workspace".to_string(),
        true,
        vec!["canopy".to_string(), "filesystem".to_string()],
    )
}

#[test]
fn header_gauge_body_and_footer_render_across_steps() {
    let mut app = sample_app();

    let s1 = render_to_string(&app, 100, 24);
    assert!(s1.contains("Canopy Setup Wizard"));
    assert!(s1.contains("Step 1/7"));
    assert!(s1.contains("Select Platforms"));
    assert!(s1.contains("claude"));
    assert!(s1.contains("Space toggle"));
    assert!(s1.contains("Enter next"));
    assert!(s1.contains("Esc cancel"));

    app.step = Step::Temp;
    let s2 = render_to_string(&app, 100, 24);
    assert!(s2.contains("Step 2/7"));
    assert!(s2.contains("Celsius"));
    assert!(s2.contains("Fahrenheit"));
    assert!(s2.contains("Esc back"));

    app.step = Step::McpSummary;
    let s6 = render_to_string(&app, 100, 24);
    assert!(s6.contains("Step 6/7"));
    assert!(s6.contains("filesystem"));
    assert!(s6.contains("/tmp/workspace"));

    app.step = Step::Confirm;
    let s7 = render_to_string(&app, 100, 24);
    assert!(s7.contains("Step 7/7"));
    assert!(s7.contains("Open canopy now?"));
}

#[test]
fn no_2j_screen_clear_emitted_in_wizard_sources_or_render() {
    let wizard_src = include_str!("../wizard.rs");
    let wizard_prod = wizard_src.split("mod tests {").next().unwrap();
    assert!(!wizard_prod.contains("clear_wizard_screen"));
    assert!(!wizard_prod.contains("wiz.render()"));

    let tui_src = include_str!("tui.rs");
    let state_src = include_str!("state.rs");
    assert!(!tui_src.contains("\x1b[2J"));
    assert!(!tui_src.contains("2J"));
    assert!(!state_src.contains("\x1b[2J"));
    assert!(!state_src.contains("ratatui"));

    let app = sample_app();
    let rendered = render_to_string(&app, 100, 24);
    assert!(!rendered.contains("\x1b[2J"));
}

#[test]
fn modern_and_classic_themes_both_render_cleanly() {
    let mut app = sample_app();
    app.step = Step::Theme;
    app.theme = "classic".to_string();
    let classic = render_to_string(&app, 100, 24);
    assert!(classic.contains("┌"));

    app.theme = "modern".to_string();
    let modern = render_to_string(&app, 100, 24);
    assert!(!modern.contains("┌"));
    assert!(modern.contains("Modern (borderless)"));
}
