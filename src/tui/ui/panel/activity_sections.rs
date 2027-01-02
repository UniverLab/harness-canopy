//! Upcoming-schedule and recent-activity sections for the `Activity`
//! panel face. Kept out of `sync.rs` so that file stays under the
//! repo's file-size limit; all data comes from in-memory `App` state
//! refreshed on the TUI tick (no DB or network I/O while drawing).

use chrono::{DateTime, Local, Utc};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::domain::graphs::GraphStatus;
use crate::domain::models::RunStatus;
use crate::tui::app::hub_calendar::{CalendarItemKind, TimelineItem};
use crate::tui::app::types::App;
use crate::tui::ui::theme::Theme;
use crate::tui::ui::truncate_str;

/// Hours of future schedule the Upcoming section covers.
const UPCOMING_HORIZON_HOURS: i64 = 48;
/// Maximum upcoming items shown in one panel.
const UPCOMING_LIMIT: usize = 5;

/// Up to [`UPCOMING_LIMIT`] soonest timeline items across the next 48
/// hours. Pinned `[missed]` runs sort first even when their fire time
/// already passed, so a missed run is never hidden by the time window.
pub(super) fn upcoming_items(app: &App) -> Vec<&TimelineItem> {
    let now = Utc::now();
    let horizon = now + chrono::Duration::hours(UPCOMING_HORIZON_HOURS);
    let mut items: Vec<&TimelineItem> = app
        .hub
        .calendar
        .timeline
        .iter()
        .filter(|item| item.pinned || (item.at >= now && item.at <= horizon))
        .collect();
    items.sort_by(|a, b| b.pinned.cmp(&a.pinned).then_with(|| a.at.cmp(&b.at)));
    items.truncate(UPCOMING_LIMIT);
    items
}

/// Compact `HH:MM · summary` rows, newest first, merged from in-memory
/// state only: finished spec runs, completed/failed/blocked graphs,
/// started interactive and terminal sessions, and fired calendar
/// reminders.
pub(super) fn recent_rows(app: &App) -> Vec<String> {
    let mut stamped: Vec<(i64, String)> = Vec::new();
    for run in &app.recent_runs {
        let at = run.finished_at.unwrap_or(run.started_at);
        let summary = run
            .summary
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| run.background_agent_id.clone());
        let run_summary = format!("run {} {summary}", run_status_label(&run.status));
        stamped.push((at.timestamp(), format!("{} · {run_summary}", hhmm(at))));
    }
    for graph in &app.graphs {
        if let Some(done_at) = graph.completed_at {
            let verb = match graph.status {
                GraphStatus::Failed => "failed",
                _ => "completed",
            };
            stamped.push((
                done_at.timestamp(),
                format!("{} · graph {} {}", hhmm(done_at), graph.name, verb),
            ));
        }
    }
    for event in &app.recent_activity_events {
        stamped.push((
            event.at.timestamp(),
            format!("{} · {}", hhmm(event.at), event.summary),
        ));
    }
    for agent in app
        .interactive_agents
        .iter()
        .map(|agent| (agent.started_at, agent.name.as_str()))
        .chain(
            app.terminal_agents
                .iter()
                .map(|agent| (agent.started_at, agent.name.as_str())),
        )
    {
        stamped.push((
            agent.0.timestamp(),
            format!("{} · session started: {}", hhmm(agent.0), agent.1),
        ));
    }
    stamped.sort_by_key(|a| std::cmp::Reverse(a.0));
    stamped.into_iter().map(|(_, row)| row).collect()
}

fn run_status_label(status: &RunStatus) -> &'static str {
    match status {
        RunStatus::Pending => "pending",
        RunStatus::InProgress => "running",
        RunStatus::Success => "ok",
        RunStatus::Error => "failed",
        RunStatus::Timeout => "timeout",
        RunStatus::Missed => "missed",
    }
}

fn hhmm(at: DateTime<Utc>) -> String {
    at.with_timezone(&Local).format("%H:%M").to_string()
}

/// Relative `when` label for an upcoming item: `HH:MM` for overdue
/// (missed) items, `in Nm` under an hour, `in Nh` under a day,
/// `in Nd` beyond that.
fn upcoming_when(at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = (at - now).num_seconds();
    if secs <= 0 {
        return hhmm(at);
    }
    if secs < 3600 {
        return format!("in {}m", (secs / 60).max(1));
    }
    if secs < 86_400 {
        return format!("in {}h", secs / 3600);
    }
    format!("in {}d", secs / 86_400)
}

fn section_header(title: &str, theme: &Theme) -> Line<'static> {
    Line::from(Span::styled(
        title.to_string(),
        Style::default()
            .fg(theme.dim_text)
            .add_modifier(Modifier::BOLD),
    ))
}

/// Render the Upcoming section (header + one compact line per item)
/// into `area`. Missed items highlight their badge in the warning
/// colour; everything else stays dim.
pub(super) fn draw_upcoming(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let now = Utc::now();
    let items = upcoming_items(app);
    let width = area.width as usize;
    let mut lines = vec![section_header("upcoming", theme)];
    let capacity = area.height.saturating_sub(1) as usize;
    for item in items.into_iter().take(capacity) {
        let missed = matches!(item.kind, CalendarItemKind::MissedRun { .. });
        let badge_style = if missed {
            Style::default().fg(theme.warning)
        } else {
            Style::default().fg(theme.dim_text)
        };
        let text = format!(
            "{} · {} {}",
            upcoming_when(item.at, now),
            item.tag,
            item.title
        );
        let line = truncate_str(&text, width);
        // Re-split the truncated line so the badge keeps its colour:
        // the badge starts after the `when · ` prefix.
        let prefix_len = format!("{} · ", upcoming_when(item.at, now))
            .chars()
            .count();
        let badge_len = item
            .tag
            .chars()
            .count()
            .min(line.chars().count().saturating_sub(prefix_len));
        let (head, tail) = split_at_char(&line, prefix_len + badge_len);
        let (head_plain, badge) = split_at_char(head, prefix_len);
        lines.push(Line::from(vec![
            Span::styled(head_plain.to_string(), Style::default().fg(theme.dim_text)),
            Span::styled(badge.to_string(), badge_style),
            Span::raw(tail.to_string()),
        ]));
    }
    frame.render_widget(Paragraph::new(lines), area);
}

/// Render the Recent section (header + reverse-chronological rows)
/// into `area`, filling whatever height the caller gives it.
pub(super) fn draw_recent(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let rows = recent_rows(app);
    let width = area.width as usize;
    let mut lines = vec![section_header("recent", theme)];
    let capacity = area.height.saturating_sub(1) as usize;
    for row in rows.into_iter().take(capacity) {
        lines.push(Line::from(Span::styled(
            truncate_str(&row, width),
            Style::default().fg(theme.dim_text),
        )));
    }
    frame.render_widget(Paragraph::new(lines), area);
}

/// Split `s` at char boundary `at` (clamped to `s.len()` in chars).
fn split_at_char(s: &str, at: usize) -> (&str, &str) {
    let at = at.min(s.chars().count());
    let byte = s.char_indices().nth(at).map_or(s.len(), |(i, _)| i);
    s.split_at(byte)
}

/// Whether one graph earns an Activity card: active (`Running`,
/// `Pausing`, `AwaitingApproval`) or blocked — the same condition
/// `draw_activity_graph_cards` renders on — else the selected graph when
/// it resolves. `activity_panel_state` is always `Some` for a non-empty
/// workdir, so it must not stand in for this check.
fn is_card_graph(app: &App, graph: &crate::domain::graphs::Graph) -> bool {
    matches!(
        graph.status,
        GraphStatus::Running | GraphStatus::Pausing | GraphStatus::AwaitingApproval
    ) || app
        .graph_sidebar_meta
        .get(&graph.id)
        .is_some_and(|meta| meta.blocked)
}

/// Whether the selected graph resolves to a card (the fallback
/// `draw_activity_graph_cards` renders when no graph is active).
fn has_selected_graph(app: &App) -> bool {
    app.selected_graph_id
        .as_deref()
        .is_some_and(|id| app.graphs.iter().any(|g| g.id == id))
}

/// Whether the Graphs section has any card to show: an active graph, a
/// subagent card, or the selected-graph fallback (see [`is_card_graph`]).
fn has_graph_cards(app: &App) -> bool {
    if app.graphs.iter().any(|g| is_card_graph(app, g)) {
        return true;
    }
    if !app.subagent_cards.is_empty() {
        return true;
    }
    has_selected_graph(app)
}

/// Rows the Graphs section wants: one header row plus one 6-row card
/// per card graph (or the single selected graph card) plus one 6-row
/// card per subagent run.
fn graphs_need(app: &App) -> u16 {
    let active = app.graphs.iter().filter(|g| is_card_graph(app, g)).count();
    let graph_cards = if active > 0 {
        active
    } else if has_selected_graph(app) {
        1
    } else {
        0
    };
    1 + (graph_cards + app.subagent_cards.len()) as u16 * super::graph_cards::CARD_HEIGHT
}

/// Stack Graphs / Upcoming / Recent vertically inside `area` for
/// `PanelFace::Activity`. Empty sections vanish so live sections claim
/// the height; below 10 rows only the highest-priority non-empty
/// section renders full-height; all empty renders `no activity`.
pub(super) fn draw_activity_stack(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    app.last_activity_rect = Some(area);
    let (has_graphs, upcoming_count, has_recent) = {
        let upcoming = upcoming_items(app);
        let recent = recent_rows(app);
        (has_graph_cards(app), upcoming.len(), !recent.is_empty())
    };
    let show_upcoming = upcoming_count > 0;
    if !has_graphs && !show_upcoming && !has_recent {
        super::sync::draw_panel_placeholder(frame, area, "no activity", theme);
        return;
    }
    if area.height < 10 {
        if has_graphs {
            draw_graphs_section(frame, area, app, theme);
        } else if show_upcoming {
            draw_upcoming(frame, area, app, theme);
        } else {
            draw_recent(frame, area, app, theme);
        }
        return;
    }
    let h = area.height;
    let graphs_h = if has_graphs {
        graphs_need(app).min(h * 45 / 100).max(4).min(h)
    } else {
        0
    };
    let upcoming_h = if show_upcoming {
        (upcoming_count as u16 + 1).min(h * 30 / 100).max(2)
    } else {
        0
    };
    let mut y = area.y;
    if graphs_h > 0 {
        let rect = Rect::new(area.x, y, area.width, graphs_h.min(h));
        draw_graphs_section(frame, rect, app, theme);
        y += rect.height;
    }
    if upcoming_h > 0 && y < area.y + h {
        let rest = area.y + h - y;
        let rect = Rect::new(area.x, y, area.width, upcoming_h.min(rest));
        draw_upcoming(frame, rect, app, theme);
        y += rect.height;
    }
    if has_recent && y < area.y + h {
        draw_recent(
            frame,
            Rect::new(area.x, y, area.width, area.y + h - y),
            app,
            theme,
        );
    }
}

/// Graphs section: one `graphs` header row, then the shared graph
/// cards renderer below it so click hit-testing is unchanged.
fn draw_graphs_section(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    frame.render_widget(
        Paragraph::new(section_header("graphs", theme)),
        Rect::new(area.x, area.y, area.width, 1),
    );
    if area.height > 1 {
        super::graph_cards::draw_activity_graph_cards(
            frame,
            Rect::new(area.x, area.y + 1, area.width, area.height - 1),
            app,
            theme,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::graphs::{Graph, GraphSpec, GraphSpecStatus};
    use crate::domain::models::{Agent, Cli, TriggerType};
    use crate::tui::app::types::AgentEntry;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    fn test_app() -> App {
        let path = crate::test_support::temp_db_path();
        let db = Arc::new(crate::db::Database::new(&path).expect("create test db"));
        let data_dir = tempfile::tempdir().expect("create data dir");
        let dir_path = data_dir.path().to_path_buf();
        crate::test_support::hold(data_dir);
        App::new(
            db,
            &dir_path,
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .expect("create app")
    }

    fn workdir_agent(id: &str, workdir: &str) -> Agent {
        Agent {
            id: id.to_string(),
            prompt: "track activity".to_string(),
            trigger: None,
            cli: Cli::new("opencode"),
            model: None,
            effort: None,
            working_dir: Some(workdir.to_string()),
            enabled: true,
            enable_at: None,
            created_at: Utc::now(),
            log_path: "/tmp/test.log".to_string(),
            timeout_minutes: 15,
            expires_at: None,
            last_run_at: None,
            last_run_ok: None,
            last_triggered_at: None,
            trigger_count: 0,
            action: crate::domain::models::AgentAction::Headless,
        }
    }

    fn make_graph(id: &str, name: &str, status: GraphStatus) -> Graph {
        Graph {
            id: id.to_string(),
            name: name.to_string(),
            description: None,
            workdir: "/tmp/proj".to_string(),
            status,
            trigger: None,
            trigger_prompt: None,
            created_at: Utc::now(),
            started_at: None,
            completed_at: None,
            autorun_at: None,
            auto_continue_at: None,
            auto_continue_action: None,
            active_run_queue_id: None,
            hooks: BTreeMap::new(),
            require_spec_type: false,
            spec_review_mode: Default::default(),
            archived: false,
            paused_by_reconciliation: false,
            allow_dirty_start: false,
            approval_mode: crate::domain::graphs::ApprovalMode::Gate,
            infra_node_id: None,
            enabled: true,
            enable_at: None,
            expires_at: None,
        }
    }

    fn make_run(id: &str) -> crate::domain::models::RunLog {
        crate::domain::models::RunLog {
            id: id.to_string(),
            background_agent_id: "agent-1".to_string(),
            status: RunStatus::Success,
            trigger_type: TriggerType::Manual,
            summary: Some("finished spec FOO-1".to_string()),
            started_at: Utc::now() - chrono::Duration::minutes(30),
            finished_at: Some(Utc::now() - chrono::Duration::minutes(5)),
            exit_code: Some(0),
            timeout_at: None,
            executed_platform: None,
            executed_model: None,
        }
    }

    fn make_item(at: DateTime<Utc>, tag: &str, title: &str, pinned: bool) -> TimelineItem {
        TimelineItem {
            at,
            tag: tag.to_string(),
            title: title.to_string(),
            detail: None,
            pinned,
            kind: crate::tui::app::hub_calendar::CalendarItemKind::Event {
                id: format!("ev-{title}"),
            },
        }
    }

    fn render_stack(app: &mut App, width: u16, height: u16) -> String {
        let theme = Theme::classic();
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                let area = frame.area();
                draw_activity_stack(frame, area, app, &theme);
            })
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let mut out = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                out.push_str(buffer[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn tall_panel_renders_all_three_sections() {
        let mut app = test_app();
        app.agents
            .push(AgentEntry::Agent(workdir_agent("a1", "/tmp/proj")));
        app.graphs = vec![make_graph("g1", "Alpha", GraphStatus::Running)];
        app.hub.calendar.timeline = vec![
            make_item(
                Utc::now() + chrono::Duration::hours(2),
                "[event]",
                "standup",
                false,
            ),
            make_item(
                Utc::now() - chrono::Duration::hours(1),
                "[missed]",
                "nightly",
                true,
            ),
        ];
        app.recent_runs = vec![make_run("r1")];
        let text = render_stack(&mut app, 50, 40);
        assert!(text.contains("graphs"), "missing graphs header:\n{text}");
        assert!(
            text.contains("upcoming"),
            "missing upcoming header:\n{text}"
        );
        assert!(text.contains("recent"), "missing recent header:\n{text}");
        assert!(!text.contains("no activity"), "placeholder leaked:\n{text}");
        assert!(!app.graph_card_click_map.is_empty(), "click map lost");
    }

    #[test]
    fn upcoming_and_recent_without_graphs_has_no_placeholder() {
        let mut app = test_app();
        app.hub.calendar.timeline = vec![make_item(
            Utc::now() + chrono::Duration::hours(3),
            "[event]",
            "planning",
            false,
        )];
        app.recent_runs = vec![make_run("r1")];
        let text = render_stack(&mut app, 50, 30);
        assert!(!text.contains("no activity"), "blank screen:\n{text}");
        assert!(text.contains("upcoming"), "missing upcoming:\n{text}");
        assert!(text.contains("recent"), "missing recent:\n{text}");
        assert!(
            !text.contains("graphs"),
            "empty graphs header shown:\n{text}"
        );
    }

    #[test]
    fn narrow_panel_renders_exactly_one_section() {
        let mut app = test_app();
        app.agents
            .push(AgentEntry::Agent(workdir_agent("a1", "/tmp/proj")));
        app.graphs = vec![make_graph("g1", "Alpha", GraphStatus::Running)];
        app.hub.calendar.timeline = vec![make_item(
            Utc::now() + chrono::Duration::hours(1),
            "[event]",
            "standup",
            false,
        )];
        app.recent_runs = vec![make_run("r1")];
        let text = render_stack(&mut app, 50, 9);
        let sections = ["graphs", "upcoming", "recent"]
            .into_iter()
            .filter(|h| text.contains(h))
            .count();
        assert_eq!(sections, 1, "expected exactly 1 section:\n{text}");
        assert!(
            text.contains("graphs"),
            "narrow fallback must prefer Graphs:\n{text}"
        );
    }

    #[test]
    fn ten_row_activity_panel_keeps_graph_card_clickable() {
        let mut app = test_app();
        app.graphs = vec![make_graph("g1", "Alpha", GraphStatus::Running)];
        let text = render_stack(&mut app, 50, 10);
        assert!(text.contains("Alpha"), "compact graph row missing:\n{text}");
        assert!(
            !app.graph_card_click_map.is_empty(),
            "compact graph row lost click target"
        );
    }

    #[test]
    fn empty_state_renders_no_activity_placeholder() {
        let mut app = test_app();
        let text = render_stack(&mut app, 50, 30);
        assert!(text.contains("no activity"), "missing placeholder:\n{text}");
    }

    fn make_spec(id: &str, graph_id: &str, status: GraphSpecStatus) -> GraphSpec {
        GraphSpec {
            intent: None,
            id: id.to_string(),
            graph_id: Some(graph_id.to_string()),
            name: format!("Spec {id}"),
            description: None,
            position: 1,
            parallelizable: false,
            status,
            started_at: None,
            completed_at: None,
            spec_start_head: None,
            spec_start_dirty: None,
            spec_end_dirty: None,
            spec_end_dirty_paths: None,
            spec_committed_head: None,
            workdir: None,
            completed_via: None,
            completed_via_reason: None,
            completed_via_at: None,
            spec_code: None,
            spec_scope: None,
            spec_type: None,
            review_state: crate::domain::graphs::SpecReviewState::Approved,
            review_findings: None,
            created_by_session: None,
        }
    }

    #[test]
    fn blocked_graph_without_selection_renders_graphs_section() {
        let mut app = test_app();
        app.graphs = vec![make_graph("g1", "BlockedWork", GraphStatus::Paused)];
        app.graph_sidebar_meta.insert(
            "g1".to_string(),
            crate::tui::app::types::GraphSidebarMeta {
                blocked: true,
                ..Default::default()
            },
        );
        let text = render_stack(&mut app, 60, 30);
        assert!(
            text.contains("graphs"),
            "blocked graph needs Graphs header:\n{text}"
        );
        assert!(
            text.contains("BlockedWork"),
            "blocked card missing:\n{text}"
        );
        assert!(!app.graph_card_click_map.is_empty(), "click map lost");
    }

    #[test]
    fn recent_feed_names_every_activity_kind() {
        let mut app = test_app();
        for summary in [
            "spec completed: [FIX-7] login",
            "spec failed: [FIX-8] logout",
            "spec review finished: 2 reviewed, 2 approved",
            "graph completed: grove",
            "graph blocked: grove",
            "session started: demo",
            "session renamed: old → new",
            "calendar reminder: Standup",
        ] {
            app.record_recent_activity(summary);
        }
        let text = render_stack(&mut app, 60, 30);
        for want in [
            "spec completed",
            "spec failed",
            "spec review finished",
            "graph completed",
            "graph blocked",
            "session started",
            "session renamed",
            "calendar reminder",
        ] {
            assert!(text.contains(want), "recent feed missing {want}:\n{text}");
        }
        assert!(!text.contains("no activity"), "placeholder leaked:\n{text}");
    }

    #[test]
    fn run_summary_does_not_infer_spec_review_completion() {
        let mut app = test_app();
        let mut run = make_run("r1");
        run.status = RunStatus::InProgress;
        run.summary = Some("spec review still running".to_string());
        app.recent_runs.push(run);
        let rows = recent_rows(&app);
        assert!(rows.iter().any(|row| row.contains("run running")));
        assert!(
            rows.iter().all(|row| !row.contains("spec review finished")),
            "run text must not be reclassified as a completed review: {rows:?}"
        );
    }

    #[test]
    fn failed_spec_transition_is_recorded_once() {
        let mut app = test_app();
        let graph = make_graph("g1", "Grove", GraphStatus::Running);
        app.db.insert_graph(&graph).expect("insert graph");
        app.db
            .insert_graph_spec(&make_spec(
                "s1",
                "g1",
                crate::domain::graphs::GraphSpecStatus::Running,
            ))
            .expect("insert spec");
        app.graphs = vec![graph];
        app.notify_whimsg_for_graphs();
        assert!(
            recent_rows(&app)
                .iter()
                .all(|row| !row.contains("spec failed")),
            "prime must record nothing"
        );
        app.db
            .update_graph_spec_status("s1", GraphSpecStatus::Failed, None, Some(Utc::now()))
            .expect("fail spec");
        app.notify_whimsg_for_graphs();
        app.notify_whimsg_for_graphs();
        let hits = recent_rows(&app)
            .iter()
            .filter(|row| row.contains("spec failed"))
            .count();
        assert_eq!(hits, 1, "failed spec must appear exactly once");
    }

    #[test]
    fn final_spec_completion_is_recorded_with_graph_completion() {
        let mut app = test_app();
        let graph = make_graph("g1", "Grove", GraphStatus::Running);
        app.db.insert_graph(&graph).expect("insert graph");
        app.db
            .insert_graph_spec(&make_spec(
                "s1",
                "g1",
                crate::domain::graphs::GraphSpecStatus::Running,
            ))
            .expect("insert spec");
        app.graphs = vec![graph];
        app.notify_whimsg_for_graphs();

        app.db
            .update_graph_spec_status("s1", GraphSpecStatus::Completed, None, Some(Utc::now()))
            .expect("complete spec");
        app.graphs[0].status = GraphStatus::Completed;
        app.graphs[0].completed_at = Some(Utc::now());
        app.notify_whimsg_for_graphs();
        app.notify_whimsg_for_graphs();

        let rows = recent_rows(&app);
        assert_eq!(
            rows.iter()
                .filter(|row| row.contains("spec completed: Spec s1"))
                .count(),
            1,
            "final spec completion should be retained once: {rows:?}"
        );
        assert_eq!(
            rows.iter()
                .filter(|row| row.contains("graph Grove completed"))
                .count(),
            1,
            "graph completion should not be duplicated: {rows:?}"
        );
    }

    #[test]
    fn spec_review_prompt_is_recorded_once() {
        let mut app = test_app();
        let provenance = crate::db::scheduled_prompts::ScheduledPromptProvenance::spec_review();
        app.db
            .insert_scheduled_prompt(
                "review-send-1",
                "Spec review finished: 1 reviewed, 1 approved",
                "session-1",
                Some("/tmp/proj"),
                Utc::now(),
                None,
                Some(&provenance),
            )
            .expect("insert review prompt");
        app.notify_whimsg_for_graphs();
        app.notify_whimsg_for_graphs();
        let hits = recent_rows(&app)
            .iter()
            .filter(|row| row.contains("Spec review finished"))
            .count();
        assert_eq!(hits, 1, "review send must appear exactly once");
    }
}
