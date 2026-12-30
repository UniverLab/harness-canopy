//! Tests for the Hub Approvals tab: parsing, age labels, the first-load and
//! later-load toast rules, the tab label, the rendered rows, the keys, the
//! decision dialog built from an `approval get`, and the payloads it sends.
//! No daemon is involved: lists are applied by hand.

use chrono::{DateTime, Duration, Utc};
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::KeyCode;
use ratatui::Terminal;

use super::hub_approvals::{
    age_label, approvals_tab_label, decision_for_key, list_error, parse_approvals, ApprovalGet,
    ApprovalItem,
};
use super::types::App;
use crate::db::Database;
use crate::tui::app::dialog::graph_approval::{
    ApprovalDetail, GraphApprovalDecision, GraphApprovalDialog,
};
use crate::tui::mcp_client::DaemonUnreachable;
use crate::tui::ui::theme::Theme;

fn test_app() -> App {
    let path = crate::test_support::temp_db_path();
    let db = std::sync::Arc::new(Database::new(&path).unwrap());
    let data_dir = tempfile::tempdir().unwrap();
    App::new(
        db,
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .unwrap()
}

fn item(id: &str, graph: &str, name: &str, requested_at: DateTime<Utc>) -> ApprovalItem {
    ApprovalItem {
        approval_id: id.to_string(),
        graph_name: graph.to_string(),
        item_name: name.to_string(),
        node_name: "Human Gate".to_string(),
        requested_at,
    }
}

fn ago(minutes: i64) -> DateTime<Utc> {
    Utc::now() - Duration::minutes(minutes)
}

fn render(app: &mut App, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    let theme = Theme::classic();
    terminal
        .draw(|frame| {
            let area = frame.area();
            crate::tui::ui::dialogs::hub_approvals::draw_approvals_tab(frame, app, &theme, area);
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

fn sample_detail() -> ApprovalDetail {
    ApprovalDetail {
        prompt: "Ship it?".to_string(),
        artifacts: vec!["report.md".to_string()],
    }
}

#[test]
fn parse_skips_incomplete_entries_and_names_items() {
    let value = serde_json::json!({"approvals": [
        {"approval_id": "a1", "graph_name": "Deploy", "node_name": "Gate",
         "spec_name": "Spec A", "idea_title": null, "requested_at": "2026-12-30T10:00:00Z"},
        {"approval_id": "a2", "graph_name": "Deploy", "node_name": "Gate",
         "spec_name": null, "idea_title": "Idea B", "requested_at": "2026-12-30T10:00:00Z"},
        {"approval_id": "a3", "graph_name": "Ops", "node_name": "Gate",
         "spec_name": null, "idea_title": null, "requested_at": "2026-12-30T10:00:00Z"},
        {"graph_name": "Ops", "requested_at": "2026-12-30T10:00:00Z"},
        {"approval_id": "a5", "graph_name": "Ops", "requested_at": "not a time"},
        {"approval_id": "a6", "requested_at": "2026-12-30T10:00:00Z"}
    ]});
    let items = parse_approvals(&value).unwrap();
    let names: Vec<(&str, &str)> = items
        .iter()
        .map(|i| (i.approval_id.as_str(), i.item_name.as_str()))
        .collect();
    assert_eq!(
        names,
        vec![("a1", "Spec A"), ("a2", "Idea B"), ("a3", "(unnamed)")]
    );
    assert!(parse_approvals(&serde_json::json!([])).is_none());
}

#[test]
fn age_label_floors_and_never_goes_negative() {
    let now = Utc::now();
    assert_eq!(age_label(now - Duration::seconds(59), now), "now");
    assert_eq!(age_label(now + Duration::minutes(3), now), "now");
    assert_eq!(age_label(now - Duration::minutes(5), now), "5m");
    assert_eq!(age_label(now - Duration::hours(3), now), "3h");
    assert_eq!(age_label(now - Duration::days(2), now), "2d");
}

#[test]
fn tab_label_counts_only_when_something_waits() {
    assert_eq!(approvals_tab_label(0), "Approvals");
    assert_eq!(approvals_tab_label(3), "Approvals (3)");
}

#[test]
fn first_load_announces_one_count_and_marks_all_seen() {
    let mut app = test_app();
    let messages = app.apply_loaded_approvals(vec![
        item("a1", "Deploy", "Spec A", ago(1)),
        item("a2", "Ops", "Idea B", ago(2)),
    ]);
    assert_eq!(messages, vec!["2 approvals waiting".to_string()]);
    assert_eq!(app.approvals.len(), 2);
    assert!(app.approvals_seen.contains("a1") && app.approvals_seen.contains("a2"));
    assert!(app.apply_loaded_approvals(vec![]).is_empty());
}

#[test]
fn first_load_with_nothing_waiting_says_nothing() {
    let mut app = test_app();
    assert!(app.apply_loaded_approvals(vec![]).is_empty());
    assert!(app.approvals_seen_init);
}

#[test]
fn later_load_toasts_each_new_id_once_and_never_repeats_it() {
    let mut app = test_app();
    app.apply_loaded_approvals(vec![item("a1", "Deploy", "Spec A", ago(1))]);

    let a1 = item("a1", "Deploy", "Spec A", ago(1));
    let b2 = item("b2", "Ops", "Idea B", ago(1));
    let messages = app.apply_loaded_approvals(vec![a1.clone(), b2.clone()]);
    assert_eq!(messages, vec!["Approval waiting: Ops · Idea B".to_string()]);

    assert!(app
        .apply_loaded_approvals(vec![a1.clone(), b2.clone()])
        .is_empty());
    // An id that drops out and returns is not announced again.
    assert!(app.apply_loaded_approvals(vec![b2.clone()]).is_empty());
    assert!(app.apply_loaded_approvals(vec![a1, b2]).is_empty());
}

#[test]
fn approval_toasts_have_unique_ids_and_no_snooze() {
    let mut app = test_app();
    app.push_approval_toasts(vec!["one".to_string(), "two".to_string()]);
    assert_eq!(app.toast.len(), 2);
    let first = app.toast.oldest_target().map(|(id, _)| id.to_string());
    assert_eq!(first.as_deref(), Some("approval-1"));
    assert_eq!(app.toast_seq, 2);
    let snooze = app.toast.oldest_target().map(|(_, minutes)| minutes);
    assert_eq!(snooze, Some(0));
}

#[test]
fn unreachable_daemon_and_other_failures_have_their_own_lines() {
    let unreachable = anyhow::Error::new(DaemonUnreachable::new(
        "127.0.0.1:1".to_string(),
        std::io::Error::other("refused"),
    ));
    assert_eq!(
        list_error(&unreachable),
        "daemon unreachable; approvals cannot be listed"
    );
    assert_eq!(
        list_error(&anyhow::anyhow!("boom")),
        "approvals could not be listed: boom"
    );
}

#[test]
fn a_successful_load_clears_the_error_line() {
    let mut app = test_app();
    app.approvals_error = Some("approvals could not be listed: boom".to_string());
    app.apply_loaded_approvals(vec![]);
    assert!(app.approvals_error.is_none());
}

#[test]
fn rows_show_graph_item_node_and_age() {
    let mut app = test_app();
    app.approvals = vec![
        item("a1", "Deploy", "Spec A", ago(0)),
        item("a2", "Ops", "Idea B", ago(5)),
        item("a3", "Deploy", "Spec C", ago(3 * 60)),
        item("a4", "Ops", "Idea D", ago(2 * 24 * 60)),
    ];
    let text = render(&mut app, 100, 10);
    assert!(text.contains("Approvals (4 pending)"), "{text}");
    for needle in [
        "Deploy",
        "Ops",
        "Spec A",
        "Idea B",
        "Human Gate",
        "now",
        "5m",
        "3h",
        "2d",
    ] {
        assert!(text.contains(needle), "missing {needle}: {text}");
    }
    assert!(text.contains('●'));
}

#[test]
fn empty_tab_says_so() {
    let mut app = test_app();
    let text = render(&mut app, 100, 6);
    assert!(text.contains("Approvals (0 pending)"), "{text}");
    assert!(text.contains("No approvals waiting."), "{text}");
}

#[test]
fn failed_load_shows_its_line_above_the_list() {
    let mut app = test_app();
    app.approvals_error = Some("daemon unreachable; approvals cannot be listed".to_string());
    let text = render(&mut app, 100, 6);
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[0].contains("daemon unreachable; approvals cannot be listed"));
    assert!(lines[1].contains("Approvals (0 pending)"));
}

#[test]
fn hub_tab_bar_shows_the_count() {
    let mut app = test_app();
    app.hub_open = true;
    app.hub.tab = crate::tui::app::hub::HubTab::Approvals;
    app.approvals = vec![
        item("a1", "Deploy", "Spec A", ago(1)),
        item("a2", "Ops", "B", ago(1)),
    ];
    let backend = TestBackend::new(140, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    let theme = Theme::classic();
    terminal
        .draw(|frame| crate::tui::ui::dialogs::draw_hub(frame, &mut app, &theme))
        .unwrap();
    let text: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(text.contains("Approvals (2)"), "{text}");
}

#[test]
fn selection_clamps_at_both_ends() {
    let mut app = test_app();
    app.approvals = vec![item("a1", "G", "A", ago(1)), item("a2", "G", "B", ago(1))];
    app.move_approvals_selection(false);
    assert_eq!(app.hub.approvals.selected, 0);
    app.move_approvals_selection(true);
    app.move_approvals_selection(true);
    app.move_approvals_selection(true);
    assert_eq!(app.hub.approvals.selected, 1);
}

#[test]
fn selection_stays_in_range_when_the_list_shrinks() {
    let mut app = test_app();
    app.apply_loaded_approvals(vec![
        item("a1", "G", "A", ago(1)),
        item("a2", "G", "B", ago(1)),
    ]);
    app.hub.approvals.selected = 1;
    app.apply_loaded_approvals(vec![item("a1", "G", "A", ago(1))]);
    assert_eq!(app.hub.approvals.selected, 0);
}

#[test]
fn enter_and_a_approve_and_capital_r_rejects() {
    assert_eq!(
        decision_for_key(KeyCode::Enter),
        Some(GraphApprovalDecision::Approve)
    );
    assert_eq!(
        decision_for_key(KeyCode::Char('a')),
        Some(GraphApprovalDecision::Approve)
    );
    assert_eq!(
        decision_for_key(KeyCode::Char('R')),
        Some(GraphApprovalDecision::Reject)
    );
    assert_eq!(decision_for_key(KeyCode::Char('r')), None);
}

#[test]
fn get_result_opens_the_dialog_with_the_matching_focus() {
    let mut app = test_app();
    let (tx, rx) = std::sync::mpsc::channel();
    app.approval_get_rx = Some(rx);
    tx.send(ApprovalGet {
        item: item("a1", "Deploy", "Spec A", ago(5)),
        decision: GraphApprovalDecision::Reject,
        result: Ok(sample_detail()),
    })
    .unwrap();
    assert!(app.poll_approval_get());
    let dialog = app.graph_approval_dialog.as_ref().expect("dialog opens");
    assert_eq!(dialog.approval_id.as_deref(), Some("a1"));
    assert_eq!(dialog.decision, GraphApprovalDecision::Reject);
    assert_eq!(dialog.graph_name, "Deploy");
    assert_eq!(dialog.prompt, "Ship it?");
    assert_eq!(dialog.artifacts, vec!["report.md".to_string()]);
}

#[test]
fn get_error_shows_the_banner_and_opens_nothing() {
    let mut app = test_app();
    let (tx, rx) = std::sync::mpsc::channel();
    app.approval_get_rx = Some(rx);
    tx.send(ApprovalGet {
        item: item("a1", "Deploy", "Spec A", ago(5)),
        decision: GraphApprovalDecision::Approve,
        result: Err("boom".to_string()),
    })
    .unwrap();
    app.poll_approval_get();
    assert!(app.graph_approval_dialog.is_none());
    let message = app.graph_action_message.as_ref().expect("banner");
    assert!(message.is_error);
    assert_eq!(message.text, "approval could not be read: boom");
}

#[test]
fn approval_payloads_match_the_tool_contract() {
    let mut dialog = GraphApprovalDialog::from_approval(
        &item("a1", "Deploy", "Spec A", ago(5)),
        sample_detail(),
        GraphApprovalDecision::Approve,
    );
    dialog.comment = "  looks good  ".to_string();
    assert_eq!(
        dialog.approval_arguments(),
        serde_json::json!({"action": "approve", "approval_id": "a1", "comment": "looks good"})
    );

    dialog.decision = GraphApprovalDecision::Reject;
    dialog.comment = "   ".to_string();
    assert_eq!(
        dialog.approval_arguments(),
        serde_json::json!({"action": "reject", "approval_id": "a1"})
    );
}

#[test]
fn graph_gate_dialog_keeps_the_graph_control_payload() {
    let pending = crate::db::graphs::PendingApproval {
        run_id: "run-1".to_string(),
        node_id: "node-1".to_string(),
        node_name: "Human Gate".to_string(),
        spec_id: "spec-1".to_string(),
        prompt: "p".to_string(),
        artifacts: vec![],
        requested_at: Utc::now(),
    };
    let dialog = GraphApprovalDialog::from_pending(
        "g1".into(),
        "Deploy".into(),
        pending,
        GraphApprovalDecision::Reject,
    );
    assert!(dialog.approval_id.is_none());
    assert_eq!(
        dialog.approval_arguments(),
        serde_json::json!({"action": "reject", "graph_id": "g1"})
    );
}
