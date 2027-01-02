use super::harnesses::PickerState;
use super::rag::RagStage;
use super::state::{KeyCode, Step, WizardApp};
use super::tui::render_wizard;
use crate::domain::canopy_config::CanopyConfig;
use crate::setup_module::harness_list::{HarnessEntry, HarnessInstallStatus};
use crate::setup_module::models::{InstallCommand, Platform};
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
    assert!(s1.contains("Step 1/5"));
    assert!(s1.contains("Select Platforms"));
    assert!(s1.contains("claude"));
    assert!(s1.contains("Space toggle"));
    assert!(s1.contains("Enter next"));
    assert!(s1.contains("Esc cancel"));

    app.step = Step::Temp;
    let s2 = render_to_string(&app, 100, 24);
    assert!(s2.contains("Step 2/5"));
    assert!(s2.contains("Celsius"));
    assert!(s2.contains("Fahrenheit"));
    assert!(s2.contains("Esc back"));

    app.step = Step::Confirm;
    let s5 = render_to_string(&app, 100, 24);
    assert!(s5.contains("Step 5/5"));
    assert!(s5.contains("filesystem"));
    assert!(s5.contains("/tmp/workspace"));
    assert!(s5.contains("Open canopy now?"));
    assert!(
        s5.contains("Announcements: on"),
        "the final screen must show the announcements setting it keeps"
    );
    assert!(
        !s5.contains("Receive UniverLab announcements"),
        "announcements are not asked"
    );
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

const LONG_DOCS_URL: &str =
    "https://docs.example.test/platform-00/sign-in-and-install-guide/for-the-command-line-harness-v2";

/// `count` platforms named `platform-NN`; every third one is installed.
/// `platform-00` carries a long documentation link.
fn many_platforms_app(count: usize) -> WizardApp {
    let entries = (0..count)
        .map(|i| {
            let mut platform = test_platform(&format!("platform-{i:02}"));
            if i == 0 {
                platform.docs_url = Some(LONG_DOCS_URL.to_string());
            } else {
                platform.free_tier = None;
            }
            let status = if i % 3 == 0 {
                HarnessInstallStatus::Installed
            } else {
                HarnessInstallStatus::NotInstalled
            };
            HarnessEntry {
                platform,
                status,
                binary_path: None,
            }
        })
        .collect();
    let picker = PickerState::from_entries_offline(entries);
    WizardApp::from_picker_offline(&CanopyConfig::default(), picker, true)
}

/// The detail panel's text as one run: its column only (the table sits
/// beside it on a wide screen), with whitespace and border glyphs removed,
/// so a link that wraps across rows still reads as one word.
fn detail_text(screen: &str) -> String {
    detail_text_from(screen, detail_start(screen))
}

/// Character column where the detail panel begins, found from its title.
fn detail_start(screen: &str) -> usize {
    screen
        .lines()
        .find_map(|line| {
            line.find("Selected platform")
                .map(|byte| line[..byte].chars().count())
        })
        .expect("detail panel is on screen")
}

fn detail_text_from(screen: &str, start: usize) -> String {
    screen
        .lines()
        .flat_map(|line| line.chars().skip(start))
        .filter(|c| !c.is_whitespace() && *c != '│')
        .collect()
}

#[test]
fn all_twenty_one_platforms_are_visible_when_they_fit() {
    let app = many_platforms_app(21);
    let screen = render_to_string(&app, 200, 50);
    for i in 0..21 {
        let name = format!("platform-{i:02}");
        assert!(screen.contains(&name), "{name} missing at 200x50");
    }
    assert!(!screen.contains("below"), "nothing should scroll at 200x50");
    assert!(screen.contains("Installed"), "table header missing");
    assert!(
        screen.contains("✔ installed"),
        "installed symbol and word missing"
    );
    assert!(
        screen.contains("✘ not installed"),
        "missing symbol and word missing"
    );
    assert!(
        screen.contains("not recorded"),
        "unrecorded free tier not worded for a person"
    );
    assert!(
        !screen.contains("unknown"),
        "a bare unknown reached the screen"
    );
}

#[test]
fn short_terminals_scroll_and_show_remaining_counts() {
    for (width, height) in [(80, 24), (120, 30)] {
        let mut app = many_platforms_app(21);
        let top = render_to_string(&app, width, height);
        assert!(
            top.contains("below"),
            "{width}x{height}: no below indicator"
        );
        assert!(
            top.contains("platform-00"),
            "{width}x{height}: first row not shown"
        );
        app.picker.cursor = 20;
        let bottom = render_to_string(&app, width, height);
        let last = app.picker.visible()[20];
        let last_name = app.picker.entries[last].platform.name.clone();
        assert!(
            bottom.contains(&last_name),
            "{width}x{height}: last row {last_name} hidden"
        );
        assert!(
            bottom.contains("above"),
            "{width}x{height}: no above indicator"
        );
    }
}

#[test]
fn detail_panel_keeps_long_links_whole_at_every_size() {
    let mut app = many_platforms_app(21);
    let cursor = app
        .picker
        .visible()
        .iter()
        .position(|pos| app.picker.entries[*pos].platform.name == "platform-00")
        .expect("platform-00 is visible");
    app.picker.cursor = cursor;
    for (width, height) in [(80, 24), (120, 30), (200, 50)] {
        let screen = render_to_string(&app, width, height);
        assert!(
            detail_text(&screen).contains(LONG_DOCS_URL),
            "documentation link was cut at {width}x{height}"
        );
    }
}

#[test]
fn wide_terminal_puts_detail_beside_the_table() {
    let app = many_platforms_app(3);
    let wide = render_to_string(&app, 120, 30);
    let narrow = render_to_string(&app, 80, 30);
    // Beside: the table header and the detail panel's title share a row.
    let beside = |screen: &str| {
        screen
            .lines()
            .any(|line| line.contains("Installed") && line.contains("Selected platform"))
    };
    assert!(beside(&wide), "120 columns: detail not beside the table");
    assert!(
        !beside(&narrow),
        "80 columns: detail should sit below the table"
    );
    assert!(
        narrow.contains("Selected platform"),
        "80 columns: detail missing"
    );
    assert!(
        narrow.contains("Sign in:"),
        "80 columns: sign-in line missing"
    );
}

#[test]
fn knowledge_and_summary_steps_show_no_pipe_joined_fields() {
    let mut app = sample_app();
    app.step = Step::Rag;
    app.rag.stage = RagStage::KeepCurrent;
    let rag = render_to_string(&app, 100, 30);
    assert!(
        rag.contains("model:"),
        "RAG keep prompt not labelled per line"
    );
    assert!(!rag.contains(" | "), "RAG keep prompt still joins fields");

    app.step = Step::Confirm;
    let confirm = render_to_string(&app, 100, 30);
    assert!(
        confirm.contains("Platforms:"),
        "summary not labelled per line"
    );
    assert!(!confirm.contains(" | "), "summary still joins fields");
}

/// Every line of the detail panel, collected by paging it from the top.
fn paged_detail_text(app: &mut WizardApp, width: u16, height: u16) -> String {
    // The title scrolls out of view, so the column is taken from the top.
    let start = detail_start(&render_to_string(app, width, height));
    let mut collected = String::new();
    for _ in 0..20 {
        collected.push_str(&detail_text_from(
            &render_to_string(app, width, height),
            start,
        ));
        collected.push('\n');
        app.apply_key(KeyCode::PageDown);
    }
    collected
}

/// A missing platform with an install command, a sign-in command and a
/// long documentation link: the panel's longest case.
fn missing_platform_app() -> WizardApp {
    let mut platform = test_platform("fresh-tool");
    platform.docs_url = Some(LONG_DOCS_URL.to_string());
    platform.login_command = Some("fresh-tool login".to_string());
    platform.install_commands = vec![InstallCommand {
        os: "linux".to_string(),
        command: "npm install -g fresh-tool@latest".to_string(),
        description: "npm package".to_string(),
        requires: vec![],
        source_url: "https://docs.example.test/install".to_string(),
    }];
    let picker = PickerState::from_entries_offline(vec![HarnessEntry {
        platform,
        status: HarnessInstallStatus::NotInstalled,
        binary_path: None,
    }]);
    WizardApp::from_picker_offline(&CanopyConfig::default(), picker, true)
}

#[test]
fn full_detail_panel_is_reachable_for_a_missing_platform_with_commands() {
    for (width, height) in [(80, 24), (120, 30)] {
        let mut app = missing_platform_app();
        let text = paged_detail_text(&mut app, width, height);
        assert!(
            text.contains("Keyshere:"),
            "{width}x{height}: keys line unreachable"
        );
        assert!(
            text.contains(LONG_DOCS_URL),
            "{width}x{height}: docs link unreachable"
        );
    }
}

#[test]
fn table_rows_keep_every_cell_at_each_size() {
    let app = many_platforms_app(21);
    for (width, height) in [(80, 24), (120, 30), (200, 50)] {
        let screen = render_to_string(&app, width, height);
        let rows: Vec<&str> = screen
            .lines()
            .filter(|line| line.contains("[x]") || line.contains("[ ]"))
            .collect();
        assert!(!rows.is_empty(), "{width}x{height}: no table rows shown");
        let columns = table_columns(&screen, width);
        for row in rows {
            let cells = table_cells(row, columns);
            assert_eq!(
                cells.len(),
                5,
                "{width}x{height}: a table cell is missing or joined: {row}"
            );
            assert!(
                ["✔ installed", "✘ not installed", "! not responding"].contains(&cells[2].as_str()),
                "{width}x{height}: installed cell cut or missing: {row}"
            );
            assert!(
                ["yes", "no", "not recorded"].contains(&cells[3].as_str()),
                "{width}x{height}: free-tier cell cut or missing: {row}"
            );
            assert!(
                [
                    "✔ signed in",
                    "✘ not signed in",
                    "– can't check here",
                    "? not checked"
                ]
                .contains(&cells[4].as_str()),
                "{width}x{height}: sign-in cell cut or missing: {row}"
            );
        }
    }
}

/// Columns the table occupies: up to the detail panel when it sits beside
/// the table, else the whole width.
fn table_columns(screen: &str, width: u16) -> usize {
    if width >= 110 {
        detail_start(screen)
    } else {
        usize::from(width)
    }
}

/// The cells of one rendered table row, split on its two-space gaps. The
/// frame's border glyphs are not cells.
fn table_cells(row: &str, columns: usize) -> Vec<String> {
    row.chars()
        .take(columns)
        .filter(|c| *c != '│')
        .collect::<String>()
        .split("  ")
        .map(str::trim)
        .filter(|cell| !cell.is_empty())
        .map(String::from)
        .collect()
}

#[test]
fn overflowing_detail_panel_scrolls_to_its_keys_line() {
    let mut platform = test_platform("fresh-tool");
    platform.docs_url = Some(LONG_DOCS_URL.to_string());
    platform.login_command = Some("fresh-tool login".to_string());
    platform.install_commands = vec![InstallCommand {
        os: "linux".to_string(),
        command: "npm install -g fresh-tool@latest --registry https://registry.example.test/a/very/long/path/that/keeps/going/and/going/for/a/while/yet/again/and/again/until/it/wraps".to_string(),
        description: "npm package".to_string(),
        requires: vec![],
        source_url: "https://docs.example.test/install".to_string(),
    }];
    let picker = PickerState::from_entries_offline(vec![HarnessEntry {
        platform,
        status: HarnessInstallStatus::NotInstalled,
        binary_path: None,
    }]);
    let mut app = WizardApp::from_picker_offline(&CanopyConfig::default(), picker, true);
    let top = render_to_string(&app, 80, 24);
    let start = detail_start(&top);
    assert!(top.contains("PgUp/PgDn scroll"), "overflow hint missing");
    assert!(
        !detail_text_from(&top, start).contains("Keyshere:"),
        "panel does not overflow"
    );
    app.apply_key(KeyCode::PageDown);
    let scrolled = render_to_string(&app, 80, 24);
    assert!(
        detail_text_from(&scrolled, start).contains("Keyshere:"),
        "keys line not reached"
    );
}
