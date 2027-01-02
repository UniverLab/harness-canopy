use super::*;
use crate::db::Database;
use crate::remote::auth::DeviceCodeInfo;
use crate::remote::panel::{DeviceView, PairView, RemoteView, TrustedView};
use crate::tui::app::hub::HubTab;
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use std::sync::mpsc;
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

fn remote_app() -> App {
    let mut app = test_app();
    app.hub_open = true;
    app.hub.tab = HubTab::Remote;
    app
}

fn device(id: &str, label: &str, live: bool) -> DeviceView {
    DeviceView {
        id: id.to_string(),
        label: label.to_string(),
        paired_at: "2026-09-30T09:05:00Z".to_string(),
        last_seen: Some("2026-10-01T10:00:00Z".to_string()),
        live,
    }
}

fn unseen_device(id: &str, label: &str) -> DeviceView {
    DeviceView {
        id: id.to_string(),
        label: label.to_string(),
        paired_at: "2026-09-15T08:30:00Z".to_string(),
        last_seen: None,
        live: false,
    }
}

#[test]
fn device_line_shows_a_placeholder_for_a_missing_paired_at() {
    let theme = Theme::classic();
    let view = DeviceView {
        id: "bfcba2b742a807bb".to_string(),
        label: "laptop".to_string(),
        paired_at: String::new(),
        last_seen: None,
        live: false,
    };
    let line = device_line(&view, &theme, false, 120);
    let text: String = line
        .spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect();
    assert!(text.contains("paired ?"), "{text}");
}

fn draw(app: &mut App, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    let theme = Theme::classic();
    terminal
        .draw(|frame| {
            super::super::hub::draw_hub(frame, app, &theme);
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

/// The rendered buffer as rows of cell symbols, for geometry assertions.
fn draw_grid(app: &mut App, width: u16, height: u16) -> Vec<Vec<String>> {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    let theme = Theme::classic();
    terminal
        .draw(|frame| {
            super::super::hub::draw_hub(frame, app, &theme);
        })
        .unwrap();
    let buffer = terminal.backend().buffer().clone();
    let mut grid = Vec::new();
    for y in 0..buffer.area.height {
        let mut row = Vec::new();
        for x in 0..buffer.area.width {
            row.push(buffer[(x, y)].symbol().to_string());
        }
        grid.push(row);
    }
    grid
}

/// Recompute the pair overlay's inner rect the way `draw_pair_overlay`
/// does, so centering asserts measure against centered geometry.
fn pair_overlay_inner(pair: &PairView, width: u16, height: u16) -> Rect {
    let qr_lines: Vec<&str> = pair.qr.lines().collect();
    let code_line = format!("Pairing code: {}", pair.code);
    let countdown = pair_countdown(pair.expires_at, chrono::Utc::now().timestamp());
    let content_width = code_line
        .chars()
        .count()
        .max(pair.link.chars().count())
        .max(qr_width(&qr_lines))
        .max(countdown.chars().count());
    let frame_area = Rect::new(0, 0, width, height);
    let box_width = ((content_width + 4) as u16).min(frame_area.width.saturating_sub(2));
    let box_height = (qr_lines.len() as u16 + 6).min(frame_area.height);
    let area = centered_box(box_width, box_height, frame_area);
    Block::default()
        .borders(crate::tui::ui::dialog_borders_for(&Theme::classic()))
        .inner(area)
}

/// The x of the first non-blank cell of `row` within `inner`'s columns.
fn content_x(row: &[String], inner: Rect) -> u16 {
    (inner.x..inner.x + inner.width)
        .find(|x| !row[*x as usize].trim().is_empty())
        .expect("row has content")
}

/// Every row state renders at both sizes.
#[test]
fn remote_tab_renders_each_row_state_at_both_sizes() {
    for (width, height) in [(80u16, 24u16), (120u16, 40u16)] {
        // Signed out, off.
        let mut app = remote_app();
        let text = draw(&mut app, width, height);
        assert!(text.contains("Remote"), "tab bar: {text}");
        assert!(text.contains("not signed in"), "{width}x{height}: {text}");
        assert!(text.contains("Remote control"), "{width}x{height}: {text}");
        assert!(text.contains("Relay"), "{width}x{height}: {text}");
        assert!(text.contains("Pair a device"), "{width}x{height}: {text}");
        assert!(text.contains("Devices (0)"), "{width}x{height}: {text}");
        assert!(text.contains('▸'), "cursor marker: {text}");

        // Signed in, on, connected.
        let mut app = remote_app();
        app.hub.remote.view = RemoteView {
            signed_in: true,
            login: Some("octocat".to_string()),
            enabled: true,
            relay_url: "https://remote.univerlab.org".to_string(),
            relay: "connected".to_string(),
            live_devices: vec!["bfcba2b742a807bb".to_string()],
            devices: vec![
                device("bfcba2b742a807bb", "laptop", true),
                unseen_device("aabbccddeeff0011", "tablet"),
            ],
            trusted: Vec::new(),
        };
        let text = draw(&mut app, width, height);
        assert!(
            text.contains("signed in as octocat"),
            "{width}x{height}: {text}"
        );
        assert!(text.contains("connected"), "{width}x{height}: {text}");
        assert!(text.contains("laptop"), "{width}x{height}: {text}");
        assert!(
            text.contains("bfcba2b742a807bb"),
            "{width}x{height}: {text}"
        );
        assert!(text.contains("live"), "{width}x{height}: {text}");
        let local_hhmm = |ts: &str| {
            chrono::DateTime::parse_from_rfc3339(ts)
                .unwrap()
                .with_timezone(&chrono::Local)
                .format("%H:%M")
                .to_string()
        };
        assert!(
            text.contains(&format!("last seen {}", local_hhmm("2026-10-01T10:00:00Z"))),
            "{width}x{height}: {text}"
        );
        assert!(
            text.contains(&format!("paired {}", local_hhmm("2026-09-30T09:05:00Z"))),
            "{width}x{height}: {text}"
        );
        assert!(text.contains("tablet"), "{width}x{height}: {text}");
        assert!(
            text.contains(&format!("paired {}", local_hhmm("2026-09-15T08:30:00Z"))),
            "{width}x{height}: {text}"
        );
        assert!(text.contains("never"), "{width}x{height}: {text}");

        // Token rejected.
        let mut app = remote_app();
        app.hub.remote.view.signed_in = true;
        app.hub.remote.view.login = Some("octocat".to_string());
        app.hub.remote.view.relay = "token rejected: sign in again".to_string();
        let text = draw(&mut app, width, height);
        assert!(
            text.contains("token rejected: sign in again"),
            "{width}x{height}: {text}"
        );

        // Connecting.
        let mut app = remote_app();
        app.hub.remote.view.signed_in = true;
        app.hub.remote.view.enabled = true;
        app.hub.remote.view.relay = "connecting".to_string();
        let text = draw(&mut app, width, height);
        assert!(text.contains("connecting"), "{width}x{height}: {text}");
    }
}

#[test]
fn github_row_shows_the_waiting_code_and_url() {
    let mut app = remote_app();
    let (_tx, rx) = mpsc::channel();
    app.hub.remote.login = LoginFlow::Waiting {
        code: Some(DeviceCodeInfo {
            user_code: "ABCD-1234".to_string(),
            verification_uri_complete: None,
        }),
        rx,
    };
    for (width, height) in [(80u16, 24u16), (120u16, 40u16)] {
        let text = draw(&mut app, width, height);
        assert!(text.contains("ABCD-1234"), "{width}x{height}: {text}");
        assert!(
            text.contains("https://github.com/login/device"),
            "{width}x{height}: {text}"
        );
    }
}

#[test]
fn revoke_confirm_and_footer_hint_render() {
    let mut app = remote_app();
    app.hub.remote.view.devices = vec![device("bfcba2b742a807bb", "laptop", false)];
    app.hub.remote.revoke_confirm = Some("bfcba2b742a807bb".to_string());
    let text = draw(&mut app, 120, 40);
    assert!(
        text.contains("Revoke laptop?  y = confirm  n = cancel"),
        "{text}"
    );
    assert!(
        text.contains("d disconnect") && text.contains("r revoke"),
        "footer names both keys: {text}"
    );
}

#[test]
fn pair_overlay_shows_code_link_qr_and_countdown_at_both_sizes() {
    let qr = crate::remote::qr::render_level(
        "https://remote.univerlab.org/pair#7K3QH-M9P2X",
        qrcode::EcLevel::L,
    )
    .expect("qr");
    let qr_line_count = qr.lines().count();
    assert_eq!(qr_line_count, 17);
    for (width, height) in [(80u16, 24u16), (120u16, 40u16)] {
        let mut app = remote_app();
        app.hub.remote.pair = Some(PairView {
            code: "7K3QH-M9P2X".to_string(),
            link: "https://remote.univerlab.org/pair#7K3QH-M9P2X".to_string(),
            expires_at: chrono::Utc::now().timestamp() + 570,
            qr: qr.clone(),
        });
        app.hub.remote.pair_open = true;
        let text = draw(&mut app, width, height);
        assert!(text.contains("7K3QH-M9P2X"), "{width}x{height}: {text}");
        assert!(
            text.contains("https://remote.univerlab.org/pair#7K3QH-M9P2X"),
            "{width}x{height}: {text}"
        );
        assert!(
            text.contains("Expires in 9:"),
            "{width}x{height}: countdown: {text}"
        );
        assert!(text.contains("Esc hide"), "{width}x{height}: {text}");
        let targets: Vec<&str> = app
            .link_targets
            .items
            .iter()
            .map(|(_, shown)| shown.as_str())
            .collect();
        assert_eq!(
            targets,
            [
                "7K3QH-M9P2X",
                "https://remote.univerlab.org/pair#7K3QH-M9P2X"
            ],
            "{width}x{height}"
        );
        // The whole QR fits: every symbol line renders unclipped.
        let qr_rendered = qr
            .lines()
            .filter(|line| !line.trim().is_empty())
            .filter(|line| text.contains(line.trim_end()))
            .count();
        let qr_symbols = qr.lines().filter(|line| !line.trim().is_empty()).count();
        assert_eq!(
            qr_rendered, qr_symbols,
            "{width}x{height}: the QR fits unclipped: {text}"
        );

        // Every row is centered in the dialog's inner area.
        let grid = draw_grid(&mut app, width, height);
        let pair = app.hub.remote.pair.as_ref().expect("pair");
        let inner = pair_overlay_inner(pair, width, height);
        let inner_w = usize::from(inner.width);
        let qr_lines: Vec<&str> = pair.qr.lines().collect();
        let qr_line_w = qr_lines[0].chars().count();
        assert!(
            qr_lines
                .iter()
                .all(|line| line.chars().count() == qr_line_w),
            "{width}x{height}: the QR block has one width"
        );
        let code_row = truncate(&format!("Pairing code: {}", pair.code), inner_w);
        let link_row = truncate(&pair.link, inner_w);
        let countdown_row = truncate(
            &pair_countdown(pair.expires_at, chrono::Utc::now().timestamp()),
            inner_w,
        );
        for (name, y, expected) in [
            ("code", inner.y, code_row.as_str()),
            ("link", inner.y + 1, link_row.as_str()),
            (
                "countdown",
                inner.y + 2 + qr_lines.len() as u16,
                countdown_row.as_str(),
            ),
            (
                "hint",
                inner.y + 3 + qr_lines.len() as u16,
                "Esc hide — the code stays valid",
            ),
        ] {
            let row_w = expected.chars().count() as u16;
            let pad = content_x(&grid[usize::from(y)], inner) - inner.x;
            assert_eq!(
                pad,
                (inner.width - row_w) / 2,
                "{width}x{height}: the {name} row is centered"
            );
            let start = usize::from(inner.x + pad);
            let rendered: String = grid[usize::from(y)][start..start + usize::from(row_w)].concat();
            if name == "countdown" {
                // A second may tick between the draw and this recompute.
                assert_eq!(
                    rendered.chars().count(),
                    usize::from(row_w),
                    "{width}x{height}: the countdown keeps its width"
                );
                assert!(
                    rendered.starts_with("Expires in 9:"),
                    "{width}x{height}: the countdown text: {rendered}"
                );
            } else {
                assert_eq!(
                    rendered, expected,
                    "{width}x{height}: the {name} row text: {rendered}"
                );
            }
        }
        for (index, line) in qr_lines.iter().enumerate() {
            let y = inner.y + 2 + index as u16;
            if line.trim().is_empty() {
                // All-quiet-zone lines render as background: centering is
                // vacuous, so the row must simply be blank.
                let start = usize::from(inner.x);
                assert!(
                    grid[usize::from(y)][start..start + inner_w]
                        .iter()
                        .all(|cell| cell.trim().is_empty()),
                    "{width}x{height}: QR line {index} is blank"
                );
                continue;
            }
            // The quiet zone pads the line; the pad below is the line's
            // start, recovered past its leading blanks.
            let leading = line.chars().take_while(|c| *c == ' ').count() as u16;
            let pad = content_x(&grid[usize::from(y)], inner) - inner.x - leading;
            assert_eq!(
                pad,
                (inner.width - qr_line_w as u16) / 2,
                "{width}x{height}: QR line {index} is centered as a unit"
            );
            let start = usize::from(inner.x + pad);
            let rendered: String = grid[usize::from(y)][start..start + qr_line_w].concat();
            assert_eq!(
                rendered, *line,
                "{width}x{height}: QR line {index} sits exactly at its pad"
            );
        }
    }
}

#[test]
fn pair_refusal_wraps_the_full_fix_on_a_narrow_frame() {
    // The longest refusal must keep its fix visible at 80 columns: no
    // truncation ellipsis, and the status pointer survives intact.
    let error = "remote is on but not connected to the relay yet (state: token rejected: sign in again); wait a few seconds and retry, or check 'canopy remote status'";
    let mut app = remote_app();
    app.hub.remote.pair_error = Some(error.to_string());
    app.hub.remote.pair_open = true;
    let text = draw(&mut app, 80, 24);
    assert!(!text.contains('…'), "nothing truncates: {text}");
    // Wrapping may split a phrase across rows, so assert on fragments.
    for word in [
        "remote is on but not connected",
        "token rejected:",
        "sign in again",
        "wait a few seconds and retry",
        "check 'canopy remote",
        "status'",
        "Esc hide",
    ] {
        assert!(text.contains(word), "{word}: {text}");
    }
    // A short refusal still fits on one line next to the hint.
    let mut app = remote_app();
    app.hub.remote.pair_error = Some("not signed in: run 'canopy remote login'".to_string());
    app.hub.remote.pair_open = true;
    let text = draw(&mut app, 120, 40);
    assert!(
        text.contains("not signed in: run 'canopy remote login'"),
        "{text}"
    );
    assert!(text.contains("Esc hide"), "{text}");
}

#[test]
fn wrap_refusal_fills_rows_without_breaking_words() {
    assert_eq!(wrap_refusal("a b c", 5), vec!["a b c".to_string()]);
    assert_eq!(
        wrap_refusal("a b c", 3),
        vec!["a b".to_string(), "c".to_string()]
    );
    assert_eq!(
        wrap_refusal("abcdefghij", 4),
        vec!["abcd".to_string(), "efgh".to_string(), "ij".to_string()]
    );
    assert_eq!(wrap_refusal("", 4), vec![String::new()]);
}

#[test]
fn trusted_section_lists_grants_and_the_form_overlay_edits_one() {
    let mut app = remote_app();
    app.hub.remote.view.trusted = vec![
        TrustedView {
            write_all: false,
            session_permissions: vec![("alpha".to_string(), false), ("beta".to_string(), true)],
            login: "guest".to_string(),
            all_sessions: false,
            sessions: vec!["alpha".to_string(), "beta".to_string()],
            upload: true,
            connected: true,
        },
        TrustedView {
            write_all: false,
            session_permissions: Vec::new(),
            login: "auditor".to_string(),
            all_sessions: true,
            sessions: Vec::new(),
            upload: false,
            connected: false,
        },
    ];
    let text = draw(&mut app, 120, 40);
    assert!(text.contains("Trusted (2)"), "{text}");
    assert!(text.contains("guest"), "{text}");
    assert!(text.contains("alpha:v, beta:w"), "{text}");
    assert!(text.contains("auditor"), "{text}");
    assert!(text.contains("all sessions (view)"), "{text}");
    assert!(text.contains("connected"), "{text}");
    assert!(text.contains("offline"), "{text}");
    assert!(text.contains("upload"), "{text}");

    // The form overlay floats over the tab with its six stops.
    app.hub.remote.trust.open_new();
    app.hub.remote.trust.login = "guest".to_string();
    let text = draw(&mut app, 120, 40);
    assert!(text.contains("Trust a GitHub profile"), "{text}");
    assert!(text.contains("User: guest"), "{text}");
    assert!(text.contains("Sessions:"), "{text}");
    assert!(text.contains("All sessions:"), "{text}");
    assert!(text.contains("Upload:"), "{text}");
    assert!(text.contains("Write:"), "{text}");
    assert!(text.contains("Write sessions:"), "{text}");
    assert!(text.contains("Enter save"), "{text}");

    // The remove confirmation pins above the message line.
    app.hub.remote.trust.close();
    app.hub.remote.trust_remove_confirm = Some("guest".to_string());
    let text = draw(&mut app, 120, 40);
    assert!(text.contains("Forget guest and kick its guests?"), "{text}");
}

#[test]
fn pair_countdown_spells_expiry() {
    assert_eq!(pair_countdown(1000, 430), "Expires in 9:30");
    assert_eq!(pair_countdown(1000, 999), "Expires in 0:01");
    assert_eq!(
        pair_countdown(1000, 1000),
        "Expired — Enter on Pair a device for a new code"
    );
    assert_eq!(
        pair_countdown(1000, 2000),
        "Expired — Enter on Pair a device for a new code"
    );
}
