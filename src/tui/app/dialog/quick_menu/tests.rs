use super::*;
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use std::sync::{Arc, Mutex};

fn test_app() -> (App, tempfile::TempDir) {
    let path = crate::test_support::temp_db_path();
    let db = Arc::new(crate::db::Database::new(&path).expect("create test db"));
    let data_dir = tempfile::tempdir().expect("create data dir");
    let app = App::new(
        db,
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("create app");
    (app, data_dir)
}

fn write_quick_files(data_dir: &std::path::Path, names: &[&str]) {
    let quick = crate::domain::prompts::quick_dir(data_dir);
    std::fs::create_dir_all(&quick).unwrap();
    for name in names {
        std::fs::write(
            quick.join(format!("{name}.md")),
            format!("body of {name}\n"),
        )
        .unwrap();
    }
}

fn attach_cat_session(app: &mut App) -> tokio::sync::mpsc::UnboundedReceiver<String> {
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
    app.interactive_agents[0].test_sink = Some(Arc::new(Mutex::new(Vec::new())));
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    app.interactive_agents[0].stream =
        crate::sessions::client::SessionSend::detached("session-under-test", tx);
    rx
}

/// Texts of the `quick_prompt` frames the harness stream was sent so far.
fn quick_texts(rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> Vec<String> {
    std::iter::from_fn(|| rx.try_recv().ok())
        .map(|frame| serde_json::from_str::<serde_json::Value>(&frame).unwrap())
        .filter(|frame| frame["t"] == "quick_prompt")
        .map(|frame| frame["text"].as_str().unwrap().to_string())
        .collect()
}

fn render_menu_text(app: &mut App, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    let theme = Theme::classic();
    terminal
        .draw(|frame| draw_quick_menu(frame, app, &theme))
        .unwrap();
    let buffer = terminal.backend().buffer().clone();
    let mut text = String::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            text.push_str(buffer[(x, y)].symbol());
        }
        text.push('\n');
    }
    text
}

fn prompt_item(name: &str) -> QuickItem {
    QuickItem::Prompt {
        name: name.to_string(),
        description: "b".to_string(),
        body: "b".to_string(),
    }
}

fn draw_tiles(app: &mut App, outer: Rect, width: u16, height: u16) -> ratatui::buffer::Buffer {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    let theme = Theme::classic();
    terminal
        .draw(|frame| draw_quick_tiles(frame, outer, app, &theme))
        .unwrap();
    terminal.backend().buffer().clone()
}

#[test]
fn layout_tiles_one_per_row_when_they_fit() {
    let items = vec![prompt_item("context"), prompt_item("schedule")];
    let layout = layout_tiles(&items, 5);
    assert_eq!(layout.tiles, vec![(0, 0), (1, 1)]);
    assert_eq!(layout.hidden, 0);
}

#[test]
fn layout_tiles_overflow_takes_the_last_row() {
    let items = vec![
        prompt_item("context"),
        prompt_item("save"),
        prompt_item("schedule"),
        prompt_item("tutor"),
    ];
    // Three rows for four items: rows 0-1 are letter tiles, the last
    // row is the "+2" overflow tile.
    let layout = layout_tiles(&items, 3);
    assert_eq!(layout.tiles, vec![(0, 0), (1, 1)]);
    assert_eq!(layout.hidden, 2);
}

#[test]
fn layout_tiles_empty_without_rows_or_items() {
    let items = vec![prompt_item("context")];
    assert_eq!(
        layout_tiles(&items, 0),
        TileLayout {
            tiles: Vec::new(),
            hidden: 0,
        }
    );
    assert_eq!(
        layout_tiles(&[], 5),
        TileLayout {
            tiles: Vec::new(),
            hidden: 0,
        }
    );
}

#[test]
fn layout_tiles_caps_tiles_at_nine() {
    let items: Vec<QuickItem> = (1..=11).map(|n| prompt_item(&format!("p{n}"))).collect();
    let layout = layout_tiles(&items, 20);
    let expected: Vec<(usize, u16)> = (0..9).map(|i| (i, i as u16)).collect();
    assert_eq!(layout.tiles, expected);
    assert_eq!(layout.hidden, 2);
}

#[test]
fn tiles_sit_outside_focus_rect() {
    let (mut app, _data) = test_app();
    let outer = Rect::new(0, 1, 20, 5);
    draw_tiles(&mut app, outer, 40, 10);
    assert_eq!(app.quick_tab_click_map.len(), 5);
    for (i, hit) in app.quick_tab_click_map.iter().enumerate() {
        assert_eq!(hit.x0, 20, "tile must sit right of the focus rect");
        assert_eq!(hit.x1, 21);
        assert_eq!(hit.row, outer.y + i as u16);
    }
}

#[test]
fn each_tile_is_single_char_with_background_fill() {
    let (mut app, _data) = test_app();
    let outer = Rect::new(0, 0, 20, 5);
    let buffer = draw_tiles(&mut app, outer, 40, 10);
    let theme = Theme::classic();
    assert_eq!(app.quick_tab_click_map.len(), 5);
    let expected = ["C", "S", "A", "G", "+"];
    for (hit, want) in app.quick_tab_click_map.iter().zip(expected) {
        assert_eq!(hit.x1 - hit.x0, 1, "every tile is one cell wide");
        let cell = &buffer[(hit.x0, hit.row)];
        assert_eq!(cell.symbol(), want);
        assert_eq!(cell.fg, theme.accent_fg, "tile uses accent foreground");
        assert_eq!(cell.bg, theme.header_color, "tile has a solid fill");
    }
}

#[test]
fn narrow_viewport_hides_tiles_without_panic() {
    let (mut app, _data) = test_app();
    app.quick_tab_click_map.push(QuickTabHit {
        index: Some(0),
        row: 0,
        x0: 0,
        x1: 1,
    });
    // outer.right() == frame width: no column exists beside the border.
    let outer = Rect::new(10, 0, 20, 5);
    let buffer = draw_tiles(&mut app, outer, 30, 10);
    assert!(app.quick_tab_click_map.is_empty());
    for y in outer.y..outer.bottom() {
        for x in outer.x..outer.right() {
            assert_eq!(buffer[(x, y)].symbol(), " ");
        }
    }
}

#[test]
fn clicking_overflow_and_letter_tiles_dispatches_actions() {
    use ratatui::crossterm::event::KeyModifiers;
    let (mut app, _data) = test_app();
    let mut rx = attach_cat_session(&mut app);
    let outer = Rect::new(0, 0, 20, 5);
    draw_tiles(&mut app, outer, 40, 10);
    let overflow = *app.quick_tab_click_map.last().unwrap();
    assert_eq!(overflow.index, None);
    let click_at = |column, row| MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::empty(),
    };
    assert!(handle_quick_menu_mouse(
        &mut app,
        &click_at(overflow.x0, overflow.row)
    ));
    assert!(app.quick_menu.is_some());

    // Close menu and click the second tile (index 1) to paste its prompt.
    app.quick_menu = None;
    let second = app.quick_tab_click_map[1];
    assert_eq!(second.index, Some(1));
    assert!(handle_quick_menu_mouse(
        &mut app,
        &click_at(second.x0, second.row)
    ));
    assert_eq!(quick_texts(&mut rx), vec![quick_prompts::SCHEDULE_BODY]);
    assert!(sink_bytes(&app).is_empty());
}

#[test]
fn focus_mode_ui_renders_tiles_on_right_border_and_clears_on_preview() {
    let (mut app, _data) = test_app();
    attach_cat_session(&mut app);
    app.focus = crate::tui::app::types::Focus::Agent;
    app.theme = Theme::classic();

    let backend = TestBackend::new(120, 40);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| crate::tui::ui::draw(frame, &mut app))
        .unwrap();

    let buffer = terminal.backend().buffer().clone();
    assert!(!app.quick_tab_click_map.is_empty());
    let pty_right = app.last_panel_x + app.last_panel_inner.0;
    for (i, hit) in app.quick_tab_click_map.iter().enumerate() {
        assert!(
            hit.x0 >= pty_right,
            "tile x0={} must sit outside PTY inner right={pty_right}",
            hit.x0
        );
        assert_eq!(hit.row, app.last_panel_y + i as u16);
        assert_eq!(buffer[(hit.x0, hit.row)].bg, app.theme.header_color);
    }

    // Switching to Preview must clear quick_tab_click_map.
    app.focus = crate::tui::app::types::Focus::Preview;
    terminal
        .draw(|frame| crate::tui::ui::draw(frame, &mut app))
        .unwrap();
    assert!(app.quick_tab_click_map.is_empty());
}

#[test]
fn tiles_skip_when_right_panel_abuts_outer_area() {
    let (mut app, _data) = test_app();
    app.last_sync_area = Some(Rect::new(20, 0, 15, 10));
    let outer = Rect::new(0, 0, 20, 5);
    draw_tiles(&mut app, outer, 40, 10);
    assert!(
        app.quick_tab_click_map.is_empty(),
        "tiles must not overwrite the right activity/sync panel"
    );
}

fn press(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
    handle_quick_menu_key(app, code, modifiers).unwrap();
}

fn attach_cat_terminal(app: &mut App) {
    let workdir = app.current_workdir().to_string_lossy().to_string();
    let agent = crate::tui::agent::InteractiveAgent::spawn_terminal(
        "cat",
        &workdir,
        80,
        24,
        Some("terminal-under-test"),
        &[],
        ratatui::style::Color::Reset,
    )
    .expect("spawn cat as a plain terminal");
    app.terminal_agents.push(agent);
    app.agents.push(AgentEntry::Terminal(0));
    app.selected = 0;
    app.terminal_agents[0].test_sink = Some(Arc::new(Mutex::new(Vec::new())));
}

fn terminal_sink_bytes(app: &App) -> Vec<u8> {
    app.terminal_agents[0]
        .test_sink
        .as_ref()
        .unwrap()
        .lock()
        .unwrap()
        .clone()
}

fn sink_bytes(app: &App) -> Vec<u8> {
    app.interactive_agents[0]
        .test_sink
        .as_ref()
        .unwrap()
        .lock()
        .unwrap()
        .clone()
}

#[test]
fn builtin_hotkeys_come_from_names_in_order() {
    let (mut app, _data) = test_app();
    app.open_quick_menu();
    let items = app.quick_menu.as_ref().unwrap().items.clone();
    let names: Vec<&str> = items.iter().map(QuickItem::name).collect();
    assert_eq!(
        names,
        vec!["context", "schedule", "save", "graph", "tutor", "recap", "handoff"]
    );
    assert!(
        names.iter().all(|name| *name != "Builder"),
        "no set item is named Builder"
    );
    assert_eq!(
        hotkeys_for(&items),
        vec![
            Some('c'),
            Some('s'),
            Some('a'),
            Some('g'),
            Some('t'),
            Some('r'),
            Some('h')
        ]
    );
}

#[test]
fn user_files_keep_builtin_letters() {
    let (mut app, data_dir) = test_app();
    write_quick_files(data_dir.path(), &["status", "sync"]);
    app.open_quick_menu();
    let items = app.quick_menu.as_ref().unwrap().items.clone();
    let names: Vec<&str> = items.iter().map(QuickItem::name).collect();
    assert_eq!(
        names,
        vec!["context", "schedule", "save", "graph", "tutor", "recap", "handoff", "status", "sync"]
    );
    let keys = hotkeys_for(&items);
    assert_eq!(
        keys[..7].to_vec(),
        vec![
            Some('c'),
            Some('s'),
            Some('a'),
            Some('g'),
            Some('t'),
            Some('r'),
            Some('h')
        ]
    );
    assert_eq!(keys[7], Some('u'));
    assert_eq!(keys[8], None);
}

#[test]
fn letter_falls_through_taken_letters_and_reserved_y_n() {
    // `any` after a name holding `a`: a taken, n and y reserved.
    assert_eq!(
        index_for_hotkey(&[prompt_item("a"), prompt_item("any")], 'n'),
        None
    );
    // `yarn` once `r` (and `a`) are held: every letter reserved or taken.
    let items = vec![prompt_item("a"), prompt_item("r"), prompt_item("yarn")];
    assert_eq!(index_for_hotkey(&items, 'y'), None);
    assert_eq!(hotkeys_for(&items)[2], None);
    // A free first letter is taken as-is.
    assert_eq!(hotkeys_for(&[prompt_item("zany")]), vec![Some('z')]);
}

#[test]
fn pressing_c_sends_context_as_one_quick_prompt() {
    let (mut app, _data) = test_app();
    let mut rx = attach_cat_session(&mut app);
    app.open_quick_menu();
    let body = app.quick_menu.as_ref().unwrap().items[0]
        .body()
        .unwrap()
        .to_string();
    press(&mut app, KeyCode::Char('c'), KeyModifiers::empty());
    assert!(app.quick_menu.is_none());
    assert_eq!(quick_texts(&mut rx), vec![body]);
    assert!(sink_bytes(&app).is_empty(), "harness input is not typed");
}

#[test]
fn pressing_s_sends_schedule_as_one_quick_prompt() {
    let (mut app, _data) = test_app();
    let mut rx = attach_cat_session(&mut app);
    app.open_quick_menu();
    let body = app.quick_menu.as_ref().unwrap().items[1]
        .body()
        .unwrap()
        .to_string();
    assert_eq!(app.quick_menu.as_ref().unwrap().items[1].name(), "schedule");
    press(&mut app, KeyCode::Char('S'), KeyModifiers::SHIFT);
    assert!(app.quick_menu.is_none());
    assert_eq!(quick_texts(&mut rx), vec![body]);
}

#[test]
fn ctrl_and_alt_letter_do_nothing() {
    let (mut app, _data) = test_app();
    attach_cat_session(&mut app);
    app.open_quick_menu();
    crate::tui::event::handle_key(&mut app, KeyCode::Char('c'), KeyModifiers::CONTROL).unwrap();
    assert!(app.quick_menu.is_some(), "Ctrl+C must not choose");
    crate::tui::event::handle_key(&mut app, KeyCode::Char('c'), KeyModifiers::ALT).unwrap();
    assert!(app.quick_menu.is_some(), "Alt+C must not choose");
    assert!(sink_bytes(&app).is_empty());
}

#[test]
fn unheld_letter_and_digit_do_nothing() {
    let (mut app, _data) = test_app();
    attach_cat_session(&mut app);
    app.open_quick_menu();
    press(&mut app, KeyCode::Char('z'), KeyModifiers::empty());
    assert!(app.quick_menu.is_some(), "unheld letter must not choose");
    press(&mut app, KeyCode::Char('1'), KeyModifiers::empty());
    assert!(app.quick_menu.is_some(), "digit must not choose");
    assert_eq!(app.quick_menu.as_ref().unwrap().selected, 0);
    assert!(sink_bytes(&app).is_empty());
}

#[test]
fn arrows_wrap_and_enter_confirms() {
    let (mut app, _data) = test_app();
    app.open_quick_menu();
    let len = app.quick_menu.as_ref().unwrap().items.len();
    assert!(len >= 6);
    press(&mut app, KeyCode::Up, KeyModifiers::empty());
    assert_eq!(app.quick_menu.as_ref().unwrap().selected, len - 1);
    press(&mut app, KeyCode::Down, KeyModifiers::empty());
    assert_eq!(app.quick_menu.as_ref().unwrap().selected, 0);
    press(&mut app, KeyCode::Enter, KeyModifiers::empty());
    assert!(app.quick_menu.is_none());
}

#[test]
fn extra_items_are_reached_with_arrows_and_enter() {
    let (mut app, data_dir) = test_app();
    write_quick_files(data_dir.path(), &["zeta", "alpha", "m1", "m2", "m3"]);
    let mut rx = attach_cat_session(&mut app);
    app.open_quick_menu();
    let items = app.quick_menu.as_ref().unwrap().items.clone();
    // 7 builtins + 5 user files, extras sorted after builtins.
    assert_eq!(items.len(), 12);
    assert_eq!(items[8].name(), "m1");
    // A digit chooses nothing even past the ninth row.
    press(&mut app, KeyCode::Char('9'), KeyModifiers::empty());
    assert!(app.quick_menu.is_some());
    for _ in 0..8 {
        press(&mut app, KeyCode::Down, KeyModifiers::empty());
    }
    assert_eq!(app.quick_menu.as_ref().unwrap().selected, 8);
    press(&mut app, KeyCode::Enter, KeyModifiers::empty());
    assert!(app.quick_menu.is_none());
    assert_eq!(quick_texts(&mut rx), vec![items[8].body().unwrap()]);
}

#[test]
fn tiles_render_uppercase_letter_and_bullet() {
    let (mut app, data_dir) = test_app();
    write_quick_files(data_dir.path(), &["yarn"]);
    let outer = Rect::new(0, 0, 20, 8);
    let buffer = draw_tiles(&mut app, outer, 40, 10);
    assert_eq!(app.quick_tab_click_map.len(), 8);
    let glyphs: Vec<String> = (0..8)
        .map(|row| buffer[(20, row)].symbol().to_string())
        .collect();
    assert_eq!(glyphs, vec!["C", "S", "A", "G", "T", "R", "H", "•"]);
}

#[test]
fn menu_lists_names_letters_and_previews() {
    let (mut app, data_dir) = test_app();
    write_quick_files(data_dir.path(), &["zeta", "yarn"]);
    app.open_quick_menu();
    let text = render_menu_text(&mut app, 80, 24);
    assert!(!text.contains("Builder"), "no menu row names the builder");
    assert!(
        text.contains("C context"),
        "menu letters the builtins: {text}"
    );
    assert!(
        text.contains("S schedule"),
        "menu letters the builtins: {text}"
    );
    assert!(text.contains("zeta"), "menu lists user files: {text}");
    assert!(
        text.contains("body of zeta"),
        "menu previews bodies: {text}"
    );
    assert!(text.contains("• yarn"), "letterless items show •: {text}");
    assert!(
        text.contains("letter choose  ↑↓+Enter pick  Esc close"),
        "footer legend must match exact order and spacing: {text}"
    );
    assert!(!text.contains("1-9"), "no digit span remains: {text}");
    assert!(!text.contains("10+"), "no 10+ span remains: {text}");
}

#[test]
fn choosing_a_prompt_sends_its_text_as_one_message() {
    let (mut app, _data) = test_app();
    let mut rx = attach_cat_session(&mut app);
    app.open_quick_menu();
    let body = app.quick_menu.as_ref().unwrap().items[1]
        .body()
        .unwrap()
        .to_string();
    assert!(!body.is_empty());
    app.choose_quick_item(1);

    assert_eq!(quick_texts(&mut rx), vec![body]);
    assert!(app.quick_menu.is_none());
}

#[test]
fn choosing_a_prompt_in_a_terminal_inserts_without_submit() {
    let (mut app, _data) = test_app();
    attach_cat_terminal(&mut app);
    app.open_quick_menu();
    let body = app.quick_menu.as_ref().unwrap().items[1]
        .body()
        .unwrap()
        .to_string();
    app.choose_quick_item(1);

    assert_eq!(terminal_sink_bytes(&app), body.as_bytes());
    assert!(
        !terminal_sink_bytes(&app).contains(&b'\r'),
        "a plain terminal must never be submitted: {body:?}"
    );
}

#[test]
fn unsent_input_refusal_shows_a_status_message() {
    let (mut app, _data) = test_app();
    app.note_quick_refusal("busy");
    assert!(app.graph_action_message.is_none());
    app.note_quick_refusal("unsent_input");
    let message = app.graph_action_message.as_ref().expect("status message");
    assert!(message.is_error);
    assert!(message
        .text
        .contains("finish or clear the current prompt first"));
}

#[test]
fn ctrl_b_still_opens_the_builder() {
    let (mut app, _data) = test_app();
    attach_cat_session(&mut app);
    app.focus = crate::tui::app::types::Focus::Agent;
    crate::tui::event::handle_key(&mut app, KeyCode::Char('b'), KeyModifiers::CONTROL).unwrap();
    assert!(app.simple_prompt_dialog.is_some());
}

#[test]
fn choice_for_maps_prompts() {
    let items = vec![
        prompt_item("x"),
        QuickItem::Prompt {
            name: "y".to_string(),
            description: "desc".to_string(),
            body: "exact body".to_string(),
        },
    ];
    assert_eq!(
        choice_for(&items, 1),
        Some(QuickChoice::Text("exact body".to_string()))
    );
    assert_eq!(choice_for(&items, 7), None);
}

#[test]
fn refusal_received_on_the_stream_shows_on_the_status_line() {
    let (mut app, _data) = test_app();
    let _rx = attach_cat_session(&mut app);
    app.interactive_agents[0]
        .refusals
        .lock()
        .unwrap()
        .push("unsent_input".to_string());
    app.deliver_quick_refusals();
    let message = app.graph_action_message.as_ref().expect("status message");
    assert!(message
        .text
        .contains("finish or clear the current prompt first"));
    assert!(app.interactive_agents[0]
        .refusals
        .lock()
        .unwrap()
        .is_empty());
}
