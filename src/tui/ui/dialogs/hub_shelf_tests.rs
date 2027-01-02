use super::*;
use crate::db::Database;
use crate::sessions::protocol::ShelfComment;
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use std::sync::Arc;

fn test_app() -> App {
    let path = crate::test_support::temp_db_path();
    let db = Arc::new(Database::new(&path).unwrap());
    let data_dir = tempfile::tempdir().unwrap();
    App::new(
        db,
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .unwrap()
}

fn item(name: &str, from: &str, created_at: &str, caption: Option<&str>) -> ShelfItem {
    ShelfItem {
        file_id: "0000000000000001".to_string(),
        session_id: None,
        name: name.to_string(),
        mime: "image/png".to_string(),
        size: 2048,
        caption: caption.map(str::to_string),
        from_label: from.to_string(),
        created_at: created_at.to_string(),
        seen: true,
        seen_at: None,
        comment_count: 0,
        decision: None,
        damaged: None,
    }
}

fn draw(app: &mut App, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    let theme = Theme::classic();
    terminal
        .draw(|frame| {
            draw_shelf_tab(frame, app, &theme, frame.area());
        })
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

fn draw_full_hub(app: &mut App, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    let theme = Theme::classic();
    terminal
        .draw(|frame| {
            crate::tui::ui::dialogs::hub::draw_hub(frame, app, &theme);
        })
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

fn local_hhmm(ts: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(ts)
        .unwrap()
        .with_timezone(&chrono::Local)
        .format("%H:%M")
        .to_string()
}

fn local_date(ts: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(ts)
        .unwrap()
        .with_timezone(&chrono::Local)
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

#[test]
fn shelf_tab_lists_items_newest_first_with_their_metadata() {
    let mut app = test_app();
    app.hub.shelf.items = vec![
        item(
            "new.png",
            "ada",
            "2026-01-01T11:05:00Z",
            Some("the newest file"),
        ),
        item("old.png", "host", "2026-01-01T10:00:00Z", None),
    ];

    let text = draw(&mut app, 110, 18);
    assert!(
        text.contains(&local_hhmm("2026-01-01T11:05:00Z")),
        "arrival time: {text}"
    );
    assert!(text.contains("ada"), "sender label: {text}");
    assert!(text.contains("new.png"), "file name: {text}");
    assert!(text.contains("2.0 KiB"), "human size: {text}");
    assert!(text.contains("the newest file"), "caption: {text}");
    assert!(
        text.contains("old.png"),
        "the older item renders too: {text}"
    );
    let new_at = text.find("new.png").expect("new.png renders");
    let old_at = text.find("old.png").expect("old.png renders");
    assert!(new_at < old_at, "newest first: {text}");
}

#[test]
fn shelf_tab_marks_the_selected_row_and_shows_the_confirmation() {
    let mut app = test_app();
    app.hub.shelf.items = vec![
        item("a.png", "host", "2026-01-01T10:00:00Z", None),
        item("b.png", "host", "2026-01-01T11:00:00Z", None),
    ];
    app.hub.shelf.sel = 1;

    let text = draw(&mut app, 100, 18);
    let b_time = local_hhmm("2026-01-01T11:00:00Z");
    let a_time = local_hhmm("2026-01-01T10:00:00Z");
    let b_line = text
        .lines()
        .find(|line| line.contains("b.png") && line.contains(&b_time))
        .expect("b.png renders");
    assert!(
        b_line.contains('▸'),
        "the ▸ marker sits on the selected row: {text}"
    );
    let a_line = text
        .lines()
        .find(|line| line.contains("a.png") && line.contains(&a_time))
        .expect("a.png renders");
    assert!(!a_line.contains('▸'), "only the selected row: {text}");

    app.hub.shelf.delete_confirm = true;
    let text = draw(&mut app, 100, 18);
    assert!(
        text.contains("Delete b.png?  y = confirm  n = cancel"),
        "confirmation line: {text}"
    );
}

#[test]
fn shelf_tab_empty_state_names_the_tool() {
    let mut app = test_app();
    let text = draw(&mut app, 100, 12);
    assert!(text.contains("No shelf files yet"), "{text}");
    assert!(text.contains("`shelf` with action `send`"), "{text}");
}

#[test]
fn human_size_scales_to_the_unit() {
    assert_eq!(human_size(0), "0 B");
    assert_eq!(human_size(1023), "1023 B");
    assert_eq!(human_size(1024), "1.0 KiB");
    assert_eq!(human_size(1536), "1.5 KiB");
    assert_eq!(human_size(20 * 1024 * 1024), "20.0 MiB");
    assert_eq!(human_size(-5), "0 B");
}

#[test]
fn shelf_time_falls_back_to_the_raw_string() {
    assert_eq!(
        shelf_time("2026-01-01T11:05:00Z"),
        local_hhmm("2026-01-01T11:05:00Z")
    );
    assert_eq!(shelf_time("not-a-date"), "not-a-date");
}

#[test]
fn shelf_time_same_instant_matches_fixed_offset() {
    assert_eq!(
        shelf_time("2026-06-01T22:34:00Z"),
        shelf_time("2026-06-01T17:34:00-05:00")
    );
}

#[test]
fn shelf_tab_shows_check_mark_and_multi_delete_confirmation() {
    let mut app = test_app();
    let mut first = item("a.png", "host", "2026-01-01T11:00:00Z", None);
    first.file_id = "0000000000000001".to_string();
    let mut second = item("b.png", "host", "2026-01-01T10:00:00Z", None);
    second.file_id = "0000000000000002".to_string();
    app.hub.shelf.items = vec![first, second];
    app.hub.shelf.marked.insert("0000000000000001".to_string());
    app.hub.shelf.marked.insert("0000000000000002".to_string());
    app.hub.shelf.delete_confirm = true;

    let text = draw(&mut app, 100, 18);
    let a_time = local_hhmm("2026-01-01T11:00:00Z");
    let b_time = local_hhmm("2026-01-01T10:00:00Z");
    let a_line = text
        .lines()
        .find(|line| line.contains("a.png") && line.contains(&a_time))
        .expect("a.png renders");
    let b_line = text
        .lines()
        .find(|line| line.contains("b.png") && line.contains(&b_time))
        .expect("b.png renders");
    assert!(a_line.contains('✓'), "marked row shows ✓: {text}");
    assert!(b_line.contains('✓'), "marked row shows ✓: {text}");
    assert!(
        text.contains("Delete 2 files?  y = confirm  n = cancel"),
        "plural confirmation line: {text}"
    );

    app.hub.shelf.marked.remove("0000000000000002");
    let text = draw(&mut app, 100, 18);
    let b_line = text
        .lines()
        .find(|line| line.contains("b.png") && line.contains(&b_time))
        .expect("b.png renders");
    assert!(!b_line.contains('✓'), "unmarked row hides ✓: {text}");
    assert!(
        text.contains("Delete 1 file?  y = confirm  n = cancel"),
        "singular confirmation line: {text}"
    );
}

#[test]
fn shelf_tab_shows_unseen_comment_count_and_decision_badges() {
    let mut app = test_app();
    let mut unseen = item("unseen.png", "ada", "2026-01-01T12:00:00Z", None);
    unseen.file_id = "0000000000000001".to_string();
    unseen.seen = false;
    unseen.comment_count = 2;
    unseen.decision = Some("changes_requested".to_string());

    let mut approved = item("ok.png", "bob", "2026-01-01T11:00:00Z", None);
    approved.file_id = "0000000000000002".to_string();
    approved.seen = true;
    approved.comment_count = 0;
    approved.decision = Some("approved".to_string());

    app.hub.shelf.items = vec![unseen, approved];

    let text = draw(&mut app, 120, 18);
    let unseen_time = local_hhmm("2026-01-01T12:00:00Z");
    let ok_time = local_hhmm("2026-01-01T11:00:00Z");
    let unseen_line = text
        .lines()
        .find(|l| l.contains("unseen.png") && l.contains(&unseen_time))
        .expect("unseen row");
    assert!(unseen_line.contains('●'), "unseen marker: {unseen_line}");
    assert!(
        unseen_line.contains("2 comments"),
        "comment count: {unseen_line}"
    );
    assert!(
        unseen_line.contains("✎ changes"),
        "changes sign+word: {unseen_line}"
    );

    let ok_line = text
        .lines()
        .find(|l| l.contains("ok.png") && l.contains(&ok_time))
        .expect("approved row");
    assert!(!ok_line.contains('●'), "seen row has no dot: {ok_line}");
    assert!(
        !ok_line.contains("comment"),
        "zero comments omitted: {ok_line}"
    );
    assert!(
        ok_line.contains("✓ approved"),
        "approved sign+word: {ok_line}"
    );
}

#[test]
fn shelf_detail_lists_comments_oldest_first_with_dates_and_time_marks() {
    let mut app = test_app();
    let mut video = item("demo.mp4", "ada", "2026-01-01T12:00:00Z", None);
    video.mime = "video/mp4".to_string();
    video.decision = Some("changes_requested".to_string());
    video.comment_count = 2;
    let fid = video.file_id.clone();
    app.hub.shelf.items = vec![video];
    app.hub.shelf.comments_by_file.insert(
        fid.clone(),
        vec![
            ShelfComment {
                id: 1,
                file_id: fid.clone(),
                body: "First note".to_string(),
                media_sec: Some(65),
                created_at: "2026-01-02T09:15:00Z".to_string(),
                origin: "hub".to_string(),
            },
            ShelfComment {
                id: 2,
                file_id: fid,
                body: "Second note".to_string(),
                media_sec: None,
                created_at: "2026-01-03T14:30:00Z".to_string(),
                origin: "hub".to_string(),
            },
        ],
    );

    let text = draw(&mut app, 110, 20);
    assert!(text.contains("✎ changes"), "detail decision: {text}");
    let first_at = text.find("First note").expect("first comment");
    let second_at = text.find("Second note").expect("second comment");
    assert!(first_at < second_at, "oldest first order: {text}");
    assert!(
        text.contains(&local_date("2026-01-02T09:15:00Z")),
        "first date: {text}"
    );
    assert!(text.contains("[1:05]"), "media timestamp: {text}");
    assert!(
        text.contains(&local_date("2026-01-03T14:30:00Z")),
        "second date: {text}"
    );
}

#[test]
fn hub_tab_bar_shows_unseen_shelf_count() {
    let mut app = test_app();
    app.hub_open = true;
    app.hub.tab = crate::tui::app::hub::HubTab::Shelf;
    let mut a = item("a.png", "host", "2026-01-01T10:00:00Z", None);
    a.file_id = "0000000000000001".to_string();
    a.seen = false;
    let mut b = item("b.png", "host", "2026-01-01T11:00:00Z", None);
    b.file_id = "0000000000000002".to_string();
    b.seen = false;
    app.hub.shelf.items = vec![a, b];

    let text = draw_full_hub(&mut app, 120, 26);
    assert!(text.contains("Shelf (2)"), "tab title count: {text}");
    assert!(text.contains("f filter"), "footer lists f: {text}");
    assert!(text.contains("c comment"), "footer lists c: {text}");
    assert!(text.contains("a approve"), "footer lists a: {text}");
    assert!(text.contains("r changes"), "footer lists r: {text}");
    assert!(text.contains("Y copy"), "footer lists Y: {text}");
    assert!(text.contains("A session"), "footer lists A: {text}");
}

#[test]
fn shelf_approve_confirm_names_file_and_comment_box_shows_time_only_for_media() {
    let mut app = test_app();
    let mut video = item("clip.mp4", "ada", "2026-01-01T12:00:00Z", None);
    video.mime = "video/mp4".to_string();
    app.hub.shelf.items = vec![video];
    app.hub.shelf.approve_confirm = true;

    let text = draw(&mut app, 110, 22);
    assert!(
        text.contains("Approve clip.mp4?  y = confirm  n = cancel"),
        "approve confirm names file: {text}"
    );

    app.hub.shelf.approve_confirm = false;
    app.open_shelf_comment_box(true);
    if let Some(cbox) = app.hub.shelf.comment_box.as_mut() {
        cbox.err = Some("Use ss, m:ss, or h:mm:ss".to_string());
    }
    let text = draw(&mut app, 110, 24);
    assert!(
        text.contains("Time (ss|m:ss|h:mm:ss"),
        "media field: {text}"
    );
    assert!(
        text.contains("Use ss, m:ss, or h:mm:ss"),
        "validation error: {text}"
    );
    assert!(
        text.contains("[Ctrl+S send]") && text.contains("[Esc cancel]"),
        "send/cancel stay clickable: {text}"
    );

    app.hub.shelf.items[0].mime = "image/png".to_string();
    let text = draw(&mut app, 110, 24);
    assert!(
        !text.contains("Time (ss|m:ss|h:mm:ss"),
        "non-media hides time field: {text}"
    );
}

#[test]
fn shelf_comment_box_scrolls_to_latest_lines_and_action_bar_fits_78_cols() {
    let mut app = test_app();
    app.hub.shelf.items = vec![item("a.png", "ada", "2026-01-01T12:00:00Z", None)];
    app.open_shelf_comment_box(false);
    app.hub.shelf.comment_box.as_mut().unwrap().buf = "l1\nl2\nl3\nl4\nl5".to_string();

    let text = draw(&mut app, 78, 22);
    assert!(text.contains("l5"), "latest line visible: {text}");
    assert!(!text.contains("l1"), "oldest line scrolled off: {text}");
    assert!(
        text.contains("[d]del"),
        "delete button fits at 78 cols: {text}"
    );
    assert!(
        text.contains("[Y]copy"),
        "copy button fits at 78 cols: {text}"
    );
}

#[test]
fn shelf_empty_filtered_list_prompts_to_switch_filter() {
    let mut app = test_app();
    app.hub.shelf.items = vec![item("seen.png", "ada", "2026-01-01T12:00:00Z", None)];
    app.set_shelf_filter(ShelfFilter::Unseen);

    let text = draw(&mut app, 100, 14);
    assert!(
        text.contains("No unseen shelf files — press f to switch filter."),
        "empty filter message: {text}"
    );
}
