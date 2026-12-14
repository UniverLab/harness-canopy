use ratatui::crossterm::event::{KeyCode, KeyModifiers};

use super::handle_key;
use super::terminal_warp::sync_terminal_warp_buffer_from_pty;
use crate::tui::app::dialog::{PromptTab, RAW_SECTION_ID};
use crate::tui::app::types::{AgentEntry, App, Focus};

// ── Paste handling (bracketed paste) ─────────────────────────────────

/// Normalize all line-ending conventions (`\r\n`, bare `\r`) to `\n`.
/// Bracketed-paste terminals and Windows clipboards routinely deliver line
/// breaks as `\r\n` or bare `\r`; treating anything but `\n` as "not a
/// newline" silently drops line breaks instead of preserving them.
fn normalize_line_endings(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Handle pasted text — uses bracketed paste to send text to the PTY without
/// triggering multiple Enter key presses. Preserves newlines for code/YAML/etc.
pub fn handle_paste(app: &mut App, text: &str) {
    match app.focus {
        Focus::Agent => {
            let (is_terminal, idx) = match app.selected_agent() {
                Some(AgentEntry::Interactive(idx)) => (false, *idx),
                Some(AgentEntry::Terminal(idx)) => (true, *idx),
                _ => return,
            };

            let agent = if is_terminal {
                app.terminal_agents.get_mut(idx)
            } else {
                app.interactive_agents.get_mut(idx)
            };
            if let Some(agent) = agent {
                agent.refresh_warp_command_state();
                let bypass = agent.should_bypass_warp_input();
                if agent.warp_mode && !bypass && !agent.warp_passthrough {
                    // Warp prompt editing: insert into input buffer at cursor
                    // (preserves newlines until Enter submits the command).
                    if let Ok(mut buf) = agent.input_buffer.lock() {
                        let pos = agent.warp_cursor.min(buf.len());
                        buf.insert_str(pos, text);
                        agent.warp_cursor = pos + text.len();
                    }
                } else {
                    // Direct to the PTY — wizards, passthrough, and non-warp
                    // sessions alike. Bracketed markers only when the child
                    // program actually enabled bracketed paste mode.
                    let _ = agent.paste_to_pty(text);
                    if agent.warp_mode && agent.warp_passthrough && !bypass {
                        sync_terminal_warp_buffer_from_pty(app, idx, 35);
                    }
                }
            }
        }
        Focus::NewAgentDialog | Focus::PromptTemplateDialog => {
            // Normalize FIRST so the inserted text carries real newlines
            // regardless of the clipboard's line-ending convention.
            let text = normalize_line_endings(text);
            // A paste of dropped image files attaches them instead of
            // inserting text (drag-and-drop from a file manager arrives as
            // bracketed-paste paths).
            let image_paths = crate::tui::clipboard::parse_image_path_paste(&text);
            if !image_paths.is_empty() && app.simple_prompt_dialog.is_some() {
                attach_dropped_images(app, &image_paths);
            } else {
                insert_builder_paste(app, &text);
            }
            // New-agent dialog has its own prompt input box; route pasted text
            // there too. Newlines are preserved as hard breaks (the renderer
            // wraps with `prompt_visual_line_count` math).
            if let Some(dialog) = &mut app.new_agent_dialog {
                super::new_agent_dialog::insert_prompt_text(dialog, &text);
            }
        }
        _ => {
            // For other contexts, simulate typing each char (no newlines)
            let clean = text.replace('\n', " ").replace('\r', "");
            for c in clean.chars() {
                let _ = handle_key(app, KeyCode::Char(c), KeyModifiers::NONE);
            }
        }
    }
}

/// Insert pasted text into the builder's focused section verbatim, so the
/// cursor, arrows, Enter and Backspace keep working on the real text right
/// away. On the Raw tab the paste lands in the raw buffer instead of
/// whichever Normal section was focused before the tab switch.
fn insert_builder_paste(app: &mut App, text: &str) {
    let field_width = super::prompt_template::prompt_field_width(app);
    if let Some(dialog) = &mut app.simple_prompt_dialog {
        // On the Raw tab the focused-section mapper would resolve a Normal
        // section; the raw buffer lives outside `enabled_sections`, so it
        // needs its own target.
        let target = if dialog.active_tab == PromptTab::Raw {
            Some(RAW_SECTION_ID.to_string())
        } else {
            // Resolve the focused section through the offset-aware mapper
            // (focus index 0 is the send control, sections start at 1).
            // Indexing enabled_sections[focused_section] directly pasted
            // into the NEXT section — never where the cursor was.
            dialog.focused_section_name().map(str::to_string)
        };
        if let Some(section_name) = target {
            dialog.insert_paste_at_cursor(&section_name, text, field_width);
        }
    }
}

/// Attach dropped image files to the open builder. The first failure
/// (unreadable file, over the cap, shelf rejection) stops the batch with an
/// inline error.
fn attach_dropped_images(app: &mut App, paths: &[std::path::PathBuf]) {
    let db = app.db.clone();
    let shelf_dir = app.data_dir.join("shelf");
    let session_key = app.current_prompt_session_key();
    let Some(dialog) = app.simple_prompt_dialog.as_mut() else {
        return;
    };
    dialog.attach_error = None;
    for path in paths {
        // The parse guarantees an image extension; the fallback is unreachable.
        let ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("png")
            .to_ascii_lowercase();
        // Refuse an over-cap file before reading it: `ShelfStore::insert`
        // checks the length first for the same reason, and a dropped file of
        // any size must never be pulled into memory whole just to reject it.
        if let Ok(len) = std::fs::metadata(path).map(|meta| meta.len()) {
            if len > crate::sessions::shelf::MAX_FILE_BYTES {
                dialog.attach_error = Some(format!(
                    "{} is {len} bytes; the shelf accepts at most {}",
                    path.display(),
                    crate::sessions::shelf::MAX_FILE_BYTES
                ));
                break;
            }
        }
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) => {
                dialog.attach_error = Some(format!("{}: {e}", path.display()));
                break;
            }
        };
        if let Err(error) = crate::tui::app::dialog::attach_image_bytes(
            &db,
            &shelf_dir,
            &session_key,
            &mut dialog.attachments,
            &bytes,
            &ext,
        ) {
            dialog.attach_error = Some(error);
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;
    use crate::tui::app::dialog::{PromptTab, RAW_SECTION_ID};
    use std::sync::Arc;
    use tempfile::tempdir;

    fn test_db() -> Arc<Database> {
        let path = crate::test_support::temp_db_path();
        Arc::new(Database::new(&path).expect("create test db"))
    }

    /// Regression guard: paste must land in the FOCUSED section. The old
    /// code indexed `enabled_sections[focused_section]` without the +1
    /// send-control offset, so pasting while editing the first section
    /// dumped the text into the section below it.
    #[test]
    fn prompt_builder_paste_lands_in_the_focused_section() {
        let db = test_db();
        let data_dir = tempdir().expect("create data dir");
        let mut app = App::new(
            Arc::clone(&db),
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .expect("create app");

        let mut dialog = crate::tui::app::dialog::SimplePromptDialog::new();
        dialog.add_section_with_content("context", String::new());
        dialog.focused_section = 1; // first section (instruction_1)
        app.simple_prompt_dialog = Some(dialog);
        app.focus = Focus::PromptTemplateDialog;

        handle_paste(&mut app, "pasted-here");

        let dialog = app.simple_prompt_dialog.as_ref().unwrap();
        assert_eq!(dialog.get_section_content("instruction_1"), "pasted-here");
        assert_eq!(dialog.get_section_content("context_1"), "");
    }

    /// A large paste lands verbatim in the focused section, at the cursor,
    /// with the cursor parked at the end of the pasted text.
    #[test]
    fn prompt_builder_large_paste_inserts_real_text_in_focused_section() {
        let db = test_db();
        let data_dir = tempdir().expect("create data dir");
        let mut app = App::new(
            Arc::clone(&db),
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .expect("create app");

        let mut dialog = crate::tui::app::dialog::SimplePromptDialog::new();
        dialog.add_section_with_content("context", String::new());
        dialog.focused_section = 1;
        app.simple_prompt_dialog = Some(dialog);
        app.focus = Focus::PromptTemplateDialog;

        let big = "line one\nline two\nline three\n";
        handle_paste(&mut app, big);

        let dialog = app.simple_prompt_dialog.as_ref().unwrap();
        assert_eq!(dialog.get_section_content("instruction_1"), big);
        assert_eq!(dialog.cursor("instruction_1"), big.chars().count());
        assert_eq!(dialog.get_section_content("context_1"), "");
    }

    /// Pasted text is editable the moment it lands: Up/Down/Left/Right,
    /// Enter and Backspace all operate on the real pasted lines with no
    /// expand step in between.
    #[test]
    fn prompt_builder_pasted_text_is_immediately_editable() {
        let db = test_db();
        let data_dir = tempdir().expect("create data dir");
        let mut app = App::new(
            Arc::clone(&db),
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .expect("create app");

        app.focus = Focus::PromptTemplateDialog;
        app.simple_prompt_dialog = Some(crate::tui::app::dialog::SimplePromptDialog::new());

        handle_paste(&mut app, "line one\nline two\nline three");

        let dialog = app.simple_prompt_dialog.as_mut().unwrap();
        assert_eq!(dialog.cursor("instruction_1"), 28);
        dialog.move_cursor_up("instruction_1", 80);
        assert!(dialog.cursor("instruction_1") < 28);
        dialog.move_cursor_down("instruction_1", 80);
        assert_eq!(dialog.cursor("instruction_1"), 26);
        dialog.move_cursor_right("instruction_1", 80);
        dialog.move_cursor_right("instruction_1", 80);
        assert_eq!(dialog.cursor("instruction_1"), 28);
        dialog.move_cursor_left("instruction_1", 80);
        assert_eq!(dialog.cursor("instruction_1"), 27);
        dialog.move_cursor_right("instruction_1", 80);
        assert_eq!(dialog.cursor("instruction_1"), 28);
        dialog.insert_newline_at_cursor("instruction_1", 80);
        assert_eq!(
            dialog.get_section_content("instruction_1"),
            "line one\nline two\nline three\n"
        );
        dialog.backspace_at_cursor("instruction_1", 80);
        assert_eq!(
            dialog.get_section_content("instruction_1"),
            "line one\nline two\nline three"
        );
    }

    /// Key events through `handle_key` (Home/End, arrows, Enter, Backspace,
    /// typing) act on the pasted text immediately with no expand step.
    #[test]
    fn prompt_builder_keys_act_on_pasted_text_via_event_handler() {
        let db = test_db();
        let data_dir = tempdir().expect("create data dir");
        let mut app = App::new(
            Arc::clone(&db),
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .expect("create app");
        app.focus = Focus::PromptTemplateDialog;
        app.simple_prompt_dialog = Some(crate::tui::app::dialog::SimplePromptDialog::new());

        handle_paste(&mut app, "alpha\nbeta\ngamma");
        assert_eq!(
            app.simple_prompt_dialog
                .as_ref()
                .unwrap()
                .cursor("instruction_1"),
            16
        );

        handle_key(&mut app, KeyCode::Home, KeyModifiers::NONE).unwrap();
        assert_eq!(
            app.simple_prompt_dialog
                .as_ref()
                .unwrap()
                .cursor("instruction_1"),
            11
        );
        handle_key(&mut app, KeyCode::End, KeyModifiers::NONE).unwrap();
        assert_eq!(
            app.simple_prompt_dialog
                .as_ref()
                .unwrap()
                .cursor("instruction_1"),
            16
        );
        handle_key(&mut app, KeyCode::Up, KeyModifiers::NONE).unwrap();
        handle_key(&mut app, KeyCode::Down, KeyModifiers::NONE).unwrap();
        handle_key(&mut app, KeyCode::End, KeyModifiers::NONE).unwrap();
        handle_key(&mut app, KeyCode::Left, KeyModifiers::NONE).unwrap();
        handle_key(&mut app, KeyCode::Right, KeyModifiers::NONE).unwrap();
        handle_key(&mut app, KeyCode::Enter, KeyModifiers::NONE).unwrap();
        handle_key(&mut app, KeyCode::Char('!'), KeyModifiers::NONE).unwrap();
        handle_key(&mut app, KeyCode::Backspace, KeyModifiers::NONE).unwrap();
        handle_key(&mut app, KeyCode::Backspace, KeyModifiers::NONE).unwrap();

        let dialog = app.simple_prompt_dialog.as_ref().unwrap();
        assert_eq!(
            dialog.get_section_content("instruction_1"),
            "alpha\nbeta\ngamma"
        );
        assert_eq!(dialog.cursor("instruction_1"), 16);
    }

    /// On the Raw tab a paste lands in the raw buffer, not in whichever
    /// Normal section was focused before the tab switch.
    #[test]
    fn prompt_builder_paste_on_raw_tab_lands_in_raw_section() {
        let db = test_db();
        let data_dir = tempdir().expect("create data dir");
        let mut app = App::new(
            Arc::clone(&db),
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .expect("create app");

        let mut dialog = crate::tui::app::dialog::SimplePromptDialog::new();
        dialog.set_tab(PromptTab::Raw);
        app.simple_prompt_dialog = Some(dialog);
        app.focus = Focus::PromptTemplateDialog;

        handle_paste(&mut app, "line one\nline two");

        let dialog = app.simple_prompt_dialog.as_ref().unwrap();
        assert_eq!(dialog.active_tab, PromptTab::Raw);
        assert_eq!(
            dialog.get_section_content(RAW_SECTION_ID),
            "line one\nline two"
        );
        assert_eq!(dialog.get_section_content("instruction_1"), "");
    }

    /// Home/End act on the raw buffer immediately after a Raw-tab paste:
    /// Home jumps to the start of the current logical line, End to its end.
    #[test]
    fn prompt_builder_raw_tab_home_end_act_on_pasted_text() {
        let db = test_db();
        let data_dir = tempdir().expect("create data dir");
        let mut app = App::new(
            Arc::clone(&db),
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .expect("create app");

        let mut dialog = crate::tui::app::dialog::SimplePromptDialog::new();
        dialog.set_tab(PromptTab::Raw);
        app.simple_prompt_dialog = Some(dialog);
        app.focus = Focus::PromptTemplateDialog;

        handle_paste(&mut app, "line one\nline two");
        // "line one" is chars 0..8, '\n' at 8, "line two" at 9..17.
        fn raw_cursor(app: &App) -> usize {
            app.simple_prompt_dialog
                .as_ref()
                .unwrap()
                .cursor(RAW_SECTION_ID)
        }
        assert_eq!(raw_cursor(&app), 17);

        handle_key(&mut app, KeyCode::Home, KeyModifiers::NONE).unwrap();
        assert_eq!(raw_cursor(&app), 9);
        handle_key(&mut app, KeyCode::End, KeyModifiers::NONE).unwrap();
        assert_eq!(raw_cursor(&app), 17);
        handle_key(&mut app, KeyCode::Left, KeyModifiers::NONE).unwrap();
        assert_eq!(raw_cursor(&app), 16);
        handle_key(&mut app, KeyCode::Backspace, KeyModifiers::NONE).unwrap();
        assert_eq!(
            app.simple_prompt_dialog
                .as_ref()
                .unwrap()
                .get_section_content(RAW_SECTION_ID),
            "line one\nline to"
        );
    }

    /// A paste outside the builder leaves the builder untouched: with no
    /// agent selected the agent-focus path is a no-op.
    #[test]
    fn agent_focus_paste_without_agent_leaves_builder_untouched() {
        let db = test_db();
        let data_dir = tempdir().expect("create data dir");
        let mut app = App::new(
            Arc::clone(&db),
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .expect("create app");

        let mut dialog = crate::tui::app::dialog::SimplePromptDialog::new();
        dialog.set_section_content("instruction_1", "keep".to_string());
        app.simple_prompt_dialog = Some(dialog);
        app.focus = Focus::Agent;

        handle_paste(&mut app, "line one\nline two");

        let dialog = app.simple_prompt_dialog.as_ref().unwrap();
        assert_eq!(dialog.get_section_content("instruction_1"), "keep");
    }

    /// B30 regression: a paste whose line breaks arrive as bare `\r` (common
    /// with bracketed paste) or `\r\n` (Windows clipboards) must preserve
    /// newlines identically to a `\n`-delimited paste — not have them
    /// silently deleted.
    #[test]
    fn prompt_builder_paste_preserves_line_breaks_regardless_of_line_ending() {
        let variants: [(&str, &str); 3] = [
            ("lf", "line one\nline two\nline three"),
            ("crlf", "line one\r\nline two\r\nline three"),
            ("cr", "line one\rline two\rline three"),
        ];

        let mut resolved_contents = Vec::new();
        let mut displayed_contents = Vec::new();

        for (_label, text) in variants {
            let db = test_db();
            let data_dir = tempdir().expect("create data dir");
            let mut app = App::new(
                Arc::clone(&db),
                data_dir.path(),
                &crate::domain::canopy_config::CanopyConfig::default(),
            )
            .expect("create app");
            app.focus = Focus::PromptTemplateDialog;
            app.simple_prompt_dialog = Some(crate::tui::app::dialog::SimplePromptDialog::new());

            handle_paste(&mut app, text);

            let dialog = app.simple_prompt_dialog.as_ref().unwrap();
            let displayed = dialog.get_section_content("instruction_1");
            assert_eq!(
                displayed, "line one\nline two\nline three",
                "multi-line paste must land verbatim"
            );
            let resolved = dialog
                .section_content_for_build("instruction_1")
                .unwrap()
                .to_string();
            assert_eq!(
                resolved, "line one\nline two\nline three",
                "resolved content should have normalized newlines"
            );

            let composed = dialog
                .build_prompt_with_resolved_resources(&db, data_dir.path())
                .expect("build prompt");
            // push_xml_item indents every content line with four spaces.
            assert!(
                composed.contains("line one\n    line two\n    line three"),
                "composed prompt should preserve line breaks"
            );

            displayed_contents.push(displayed);
            resolved_contents.push(composed);
        }

        assert_eq!(displayed_contents[0], displayed_contents[1]);
        assert_eq!(displayed_contents[1], displayed_contents[2]);
        assert_eq!(resolved_contents[0], resolved_contents[1]);
        assert_eq!(resolved_contents[1], resolved_contents[2]);
    }

    /// B30 regression: a single-line paste with a trailing `\r` (or `\r\n`)
    /// is normalized to a plain newline and inserted verbatim — no stray
    /// carriage return survives.
    #[test]
    fn single_line_paste_with_cr_stays_inline_and_clean() {
        let db = test_db();
        let data_dir = tempdir().expect("create data dir");
        let mut app = App::new(
            Arc::clone(&db),
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .expect("create app");
        app.focus = Focus::PromptTemplateDialog;
        app.simple_prompt_dialog = Some(crate::tui::app::dialog::SimplePromptDialog::new());

        handle_paste(&mut app, "single line\r");

        let dialog = app.simple_prompt_dialog.as_ref().unwrap();
        assert_eq!(dialog.get_section_content("instruction_1"), "single line\n");
    }

    /// A paste of dropped image files attaches them instead of inserting
    /// text (drag-and-drop from a file manager arrives as bracketed-paste
    /// paths).
    #[test]
    fn prompt_builder_path_paste_attaches_images_not_text() {
        let db = test_db();
        let data_dir = tempdir().expect("create data dir");
        let mut app = App::new(
            Arc::clone(&db),
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .expect("create app");
        app.focus = Focus::PromptTemplateDialog;
        app.simple_prompt_dialog = Some(crate::tui::app::dialog::SimplePromptDialog::new());

        let shot = data_dir.path().join("shot.png");
        std::fs::write(
            &shot,
            [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x42],
        )
        .expect("write image fixture");

        handle_paste(&mut app, &shot.to_string_lossy());

        let dialog = app.simple_prompt_dialog.as_ref().unwrap();
        assert_eq!(dialog.attachments.len(), 1);
        assert_eq!(dialog.get_section_content("instruction_1"), "");
        assert!(dialog.attach_error.is_none());
        // …and a later text paste still inserts text, leaving chips alone.
        handle_paste(&mut app, "hello");

        let dialog = app.simple_prompt_dialog.as_ref().unwrap();
        assert_eq!(dialog.get_section_content("instruction_1"), "hello");
        assert_eq!(dialog.attachments.len(), 1);
    }

    /// An over-cap dropped image is refused with an inline error: nothing
    /// attaches and nothing is inserted as text either (the paste was an
    /// image drop, not text).
    #[test]
    fn prompt_builder_oversize_drop_is_rejected_with_an_inline_error() {
        let db = test_db();
        let data_dir = tempdir().expect("create data dir");
        let mut app = App::new(
            Arc::clone(&db),
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .expect("create app");
        app.focus = Focus::PromptTemplateDialog;
        app.simple_prompt_dialog = Some(crate::tui::app::dialog::SimplePromptDialog::new());

        // Sparse: the length trips the cap without writing 20 MiB.
        let big = data_dir.path().join("big.png");
        let file = std::fs::File::create(&big).expect("create fixture");
        file.set_len(crate::sessions::shelf::MAX_FILE_BYTES + 1)
            .expect("stretch fixture");
        drop(file);

        handle_paste(&mut app, &big.to_string_lossy());

        let dialog = app.simple_prompt_dialog.as_ref().unwrap();
        assert!(dialog.attachments.is_empty());
        assert_eq!(dialog.get_section_content("instruction_1"), "");
        let error = dialog.attach_error.as_deref().expect("inline error");
        assert!(
            error.contains(&crate::sessions::shelf::MAX_FILE_BYTES.to_string()),
            "names the cap: {error}"
        );
    }

    /// A paste of non-image paths stays text: only all-image pastes attach.
    #[test]
    fn prompt_builder_non_image_path_paste_stays_text() {
        let db = test_db();
        let data_dir = tempdir().expect("create data dir");
        let mut app = App::new(
            Arc::clone(&db),
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .expect("create app");
        app.focus = Focus::PromptTemplateDialog;
        app.simple_prompt_dialog = Some(crate::tui::app::dialog::SimplePromptDialog::new());

        let notes = data_dir.path().join("notes.txt");
        std::fs::write(&notes, b"not an image").expect("write fixture");

        handle_paste(&mut app, &notes.to_string_lossy());

        let dialog = app.simple_prompt_dialog.as_ref().unwrap();
        assert!(dialog.attachments.is_empty());
        assert!(
            dialog
                .get_section_content("instruction_1")
                .contains("notes.txt"),
            "the path should be inserted as text"
        );
    }

    /// B30 regression: the new-agent dialog's paste path must apply the same
    /// normalization instead of stripping bare `\r` line breaks outright.
    #[test]
    fn new_agent_dialog_paste_preserves_cr_only_line_breaks() {
        let db = test_db();
        let data_dir = tempdir().expect("create data dir");
        let mut app = App::new(
            Arc::clone(&db),
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .expect("create app");
        app.focus = Focus::NewAgentDialog;
        app.new_agent_dialog = Some(crate::tui::app::dialog::NewAgentDialog::new(None));

        handle_paste(&mut app, "first line\rsecond line");

        let dialog = app.new_agent_dialog.as_ref().unwrap();
        assert_eq!(dialog.prompt, "first line\nsecond line");
    }
}
