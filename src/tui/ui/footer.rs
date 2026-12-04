//! Footer rendering — context-sensitive key hints + version.

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use super::theme::Theme;
use crate::tui::app::types::{AgentEntry, App, AutomationKind, Focus, ProjectTab, SidebarLayer};
use crate::tui::event::focused_child_claimed_keyboard;

pub(super) fn draw_footer(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    // The Knowledge arm of `footer_hints` wins over the playground check, so
    // hoisting the check here must keep the same precedence: an agent-face
    // playground footer only replaces the normal hints when the sidebar is
    // not on the Knowledge layer.
    if matches!(app.focus, Focus::Agent)
        && app.sidebar_layer != SidebarLayer::Knowledge
        && app.playground_active
    {
        return draw_footer_playground(frame, area, app, theme);
    }
    let hints = footer_hints(app);
    let spans = footer_hint_spans(&hints, theme);
    frame.render_widget(Paragraph::new(Line::from(spans)), area);

    let version = if app.daemon_version.is_empty() {
        String::new()
    } else {
        format!(" v{} ", app.daemon_version)
    };
    // A hub notice (e.g. protocol mismatch) preempts the update notice.
    let notice = app.hub_notice.as_deref().map(|notice| format!(" {notice}"));
    let notice = notice.unwrap_or_else(|| {
        app.update_available
            .as_deref()
            .map(|tag| format!(" canopy {tag} available — run canopy update"))
            .unwrap_or_default()
    });
    draw_footer_right(frame, area, &version, &notice, theme);
}

/// Hint pairs for the current focus.
fn footer_hints(app: &App) -> Vec<(&'static str, &'static str)> {
    match app.focus {
        Focus::Home => footer_hints_home(app),
        Focus::Preview => footer_hints_preview(app),
        Focus::NewAgentDialog => vec![
            ("↑↓", "fields"),
            ("←→", "cycle"),
            ("Space", "pick/enter"),
            ("Enter", "confirm"),
            ("Esc", "cancel"),
        ],
        Focus::LaunchpadDialog => vec![
            ("Tab/←→", "toggle"),
            ("type", "mission"),
            ("Enter", "confirm"),
            ("Esc", "cancel"),
        ],
        Focus::Agent if app.sidebar_layer == SidebarLayer::Knowledge => {
            footer_hints_agent_knowledge(app)
        }
        Focus::Agent => footer_hints_agent(app),
        Focus::ContextTransfer => vec![
            ("↑↓", "select"),
            ("Tab/Enter", "next step"),
            ("Esc", "cancel"),
        ],
        Focus::RagTransfer => vec![("↑↓", "select"), ("Enter", "transfer"), ("Esc", "cancel")],
        Focus::PromptTemplateDialog => vec![
            ("↑↓", "fields"),
            ("⇧↑↓←→", "cursor"),
            ("Ctrl+S", "send"),
            ("Ctrl+A/X", "add/memory/remove"),
            ("Ctrl+L", "recall last"),
            ("Esc", "cancel"),
        ],
        Focus::GraphEditorDialog => vec![
            ("type", "edit"),
            ("←→", "cursor"),
            ("Enter", "newline"),
            ("Ctrl+S", "save"),
            ("Esc", "cancel"),
        ],
        Focus::GraphFormDialog => vec![
            ("Tab/↑↓", "field"),
            ("←→", "trigger"),
            ("Enter", "save"),
            ("Esc", "cancel"),
        ],
        Focus::ProjectRelationDialog => vec![
            ("↑↓", "select"),
            ("←→", "relation"),
            ("Enter", "confirm"),
            ("Esc", "cancel"),
        ],
        Focus::KnowledgeDialog => vec![
            ("Tab", "field"),
            ("Space", "toggle kind"),
            ("Enter", "next/save"),
            ("Esc", "cancel"),
        ],
        Focus::KnowledgeViewer => vec![("↑↓/PgUp PgDn", "scroll"), ("e", "edit"), ("Esc", "close")],
    }
}

/// Hint pairs for the home face.
fn footer_hints_home(_app: &App) -> Vec<(&'static str, &'static str)> {
    let mut h = vec![("↑↓", "select"), ("n", "new")];
    h.push(("Shift+←→", "panels"));
    h.push(("F10", "preview"));
    h.push(("F1", "hub"));
    h
}

/// Hint pairs for the preview face — playground, knowledge layer, or main sidebar.
fn footer_hints_preview(app: &App) -> Vec<(&'static str, &'static str)> {
    if app.playground_active {
        return vec![
            ("type", "search"),
            ("↑↓", "results"),
            ("Enter", "search/open"),
            ("Shift+↑↓", "agents"),
            ("Ctrl+T", "transfer"),
            ("Esc", "close"),
        ];
    }
    if app.sidebar_layer == SidebarLayer::Knowledge {
        return footer_hints_preview_knowledge(app);
    }
    footer_hints_preview_main(app)
}

/// Hint pairs for the preview face's knowledge sidebar layer.
fn footer_hints_preview_knowledge(_app: &App) -> Vec<(&'static str, &'static str)> {
    let mut h = vec![
        ("↑↓", "highlight"),
        ("Enter", "open project"),
        ("type", "filter"),
        ("Ctrl+R", "relation"),
        ("Shift+←→", "tab"),
    ];
    h.push(("Esc", "home"));
    h
}

/// Hint pairs for the preview face's automation / project sidebar.
fn footer_hints_preview_main(app: &App) -> Vec<(&'static str, &'static str)> {
    let on_graph = app.sidebar_layer == SidebarLayer::Automation
        && app.automation_kind == AutomationKind::Graph;
    let is_bg = matches!(app.selected_agent(), Some(AgentEntry::Agent(_)));
    // CT24: on the graph face, Enter/Esc are how manual mode is
    // reached/left, so advertise them; the spec strip keeps plain
    // `Enter focus` (it is driven by Tab/←→, not Enter/Esc).
    let mut h: Vec<(&'static str, &'static str)> =
        if on_graph && app.graph_live_focus == crate::tui::app::types::GraphLiveFocus::Graph {
            if app.graph_live_follow {
                vec![("↑↓", "nav"), ("Enter", "manual"), ("Shift+←→", "tab")]
            } else {
                vec![("↑↓", "nav"), ("Esc", "auto"), ("Shift+←→", "tab")]
            }
        } else {
            vec![("↑↓", "nav"), ("Enter", "focus"), ("Shift+←→", "tab")]
        };
    if on_graph && app.graph_live_focus == crate::tui::app::types::GraphLiveFocus::Graph {
        h.push(("←→", "graph ↑↓"));
    }
    if on_graph {
        push_graph_run_hints(&mut h, app);
    } else if is_bg {
        h.push(("e", "edit"));
        h.push(("d", "toggle"));
        h.push(("F4", "delete"));
        h.push(("r", "rerun"));
    }
    h.push(("n", "new"));
    h.push(("Esc", "home"));
    h
}

/// Graph run-time controls — they apply only to the live (non-archived)
/// list, because an archived graph is inert until restored.
fn push_graph_run_hints(h: &mut Vec<(&'static str, &'static str)>, app: &App) {
    if !app.graph_view_archived {
        if let Some(lp) = app.selected_graph() {
            for action in crate::tui::app::dialog::available_graph_actions(lp.status) {
                h.push((action.key(), action.label()));
            }
            h.push(("U", "autorun"));
        }
    }
    h.push(("e", "edit"));
    if app.graph_view_archived {
        h.push(("R", "restore"));
        h.push(("F4", "delete forever"));
    } else {
        h.push(("F4", "archive"));
    }
    h.push((
        "A",
        if app.graph_view_archived {
            "graphs"
        } else if app.archived_graph_count > 0 {
            "archived"
        } else {
            "archive"
        },
    ));
}

/// Hint pairs for the knowledge sidebar layer while an agent is selected.
fn footer_hints_agent_knowledge(app: &App) -> Vec<(&'static str, &'static str)> {
    let mut h = vec![
        ("Tab/]/[", "tab"),
        ("Shift+←→", "tab"),
        ("o/b/k/h", "jump tab"),
        ("↑↓", "nav list"),
    ];
    if app.project_focus == Some(ProjectTab::Knowledge) {
        h.push(("/", "filter"));
    }
    h.push(("Esc", "back"));
    h
}

/// Hint pairs for a selected agent — pty sessions or plain background agents.
fn footer_hints_agent(app: &App) -> Vec<(&'static str, &'static str)> {
    let is_pty = matches!(
        app.selected_agent(),
        Some(AgentEntry::Interactive(_)) | Some(AgentEntry::Terminal(_))
    );
    if !is_pty {
        return footer_hints_agent_plain(app);
    }
    let child_claimed = focused_child_claimed_keyboard(app);
    footer_hints_agent_pty(app, child_claimed)
}

/// Hint pairs for a selected pty session (interactive / terminal).
fn footer_hints_agent_pty(app: &App, child_claimed: bool) -> Vec<(&'static str, &'static str)> {
    // While the focused child has claimed the keyboard (alternate
    // screen or Kitty keyboard protocol), every canopy shortcut
    // below yields to it except F1 (hub), F10, the Shift+arrow frame
    // navigation, Ctrl+T, and Shift+F4 (end) — see
    // `agent_focus::RESERVED_FOCUS_KEYS`. Reflect that here so a
    // shortcut that "did nothing" is explainable instead of
    // looking broken.
    let mut h = vec![("F10", "preview"), ("Esc", "home")];
    if child_claimed {
        // Frame navigation stays with canopy even then, so it is
        // still worth showing: only the content shortcuts yield.
        // Shift+F4 is the one session action that also survives a
        // claimed keyboard (see agent_focus::RESERVED_FOCUS_KEYS) —
        // plain F4 still belongs to the child while claimed.
        h.push(("Shift+↑↓", "agents/rag"));
        h.push(("Shift+←→", "tab"));
        h.push(("Ctrl+T", "context"));
        h.push(("Shift+F4", "end"));
    } else {
        h.push(("Shift+↑↓", "agents/rag"));
        h.push(("Ctrl+T", "context"));
        h.push(("F4", "end"));
        h.push(("Shift+←→", "tab"));
    }
    if matches!(app.selected_agent(), Some(AgentEntry::Terminal(_))) {
        h.push(("Tab", "catalog"));
        h.push(("Ctrl+W", "wrap"));
    }
    if matches!(app.selected_agent(), Some(AgentEntry::Interactive(_))) {
        h.push(("Ctrl+B", "prompt"));
    }
    // The plain-drag copy is invisible until you try it. Naming it here is what
    // keeps the user from reaching for Shift — the terminal's own selection,
    // which canopy cannot see — and the fatal Ctrl+C that follows it.
    h.push(("drag", "to copy"));
    h.push(("Ctrl+N", "new"));
    h.push(("F1", "hub"));
    h
}

/// Hint pairs for a selected plain (non-pty) background agent.
fn footer_hints_agent_plain(app: &App) -> Vec<(&'static str, &'static str)> {
    let mut h = vec![("F10", "preview"), ("Esc", "home")];
    if !app.agents_rag_focused {
        h.push(("e", "edit"));
    }
    h.push(("Shift+←→", "tab"));
    h.push(("Ctrl+N", "new"));
    h.push(("F1", "hub"));
    h
}

/// Turn hint pairs into the styled footer spans.
fn footer_hint_spans(hints: &[(&'static str, &'static str)], theme: &Theme) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    spans.push(Span::raw("  "));
    for (i, (key, desc)) in hints.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw("  "));
        }
        spans.push(Span::styled(
            *key,
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::raw(" "));
        spans.push(Span::styled(*desc, Style::default().fg(theme.dim_text)));
    }
    spans
}

/// Render version + update notice on the right side.
fn draw_footer_right(
    frame: &mut Frame,
    area: Rect,
    version: &str,
    update_notice: &str,
    theme: &Theme,
) {
    let right_text = format!("{version}{update_notice}");
    let right_w = right_text.len() as u16;

    if right_w == 0 || area.width <= right_w {
        return;
    }
    let right_area = Rect::new(area.x + area.width - right_w, area.y, right_w, 1);

    let mut right_spans = Vec::new();
    if !version.is_empty() {
        right_spans.push(Span::styled(
            version,
            Style::default()
                .fg(theme.dim_text)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if !update_notice.is_empty() {
        right_spans.push(Span::styled(
            update_notice,
            Style::default()
                .fg(theme.header_color)
                .add_modifier(Modifier::BOLD),
        ));
    }
    let right_p = Paragraph::new(Line::from(right_spans));
    frame.render_widget(right_p, right_area);
}

fn draw_footer_playground(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let hints = [
        ("type", "search"),
        ("↑↓", "results"),
        ("Enter", "search/open"),
        ("Shift+↑↓", "agents"),
        ("Ctrl+T", "transfer"),
        ("F10", "preview"),
        ("Esc", "close"),
    ];

    let mut spans = Vec::new();
    spans.push(Span::raw("  "));
    for (i, (key, desc)) in hints.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw("  "));
        }
        spans.push(Span::styled(
            *key,
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::raw(" "));
        spans.push(Span::styled(*desc, Style::default().fg(theme.dim_text)));
    }

    let version = if app.daemon_version.is_empty() {
        String::new()
    } else {
        format!(" v{} ", app.daemon_version)
    };
    // A hub notice (a failed launch, a dropped hub) preempts the update
    // notice here too: an error must stay visible on every face.
    let notice = app.hub_notice.as_deref().map(|notice| format!(" {notice}"));
    let update_notice = notice.unwrap_or_else(|| {
        app.update_available
            .as_deref()
            .map(|tag| format!(" canopy {tag} available — run canopy update"))
            .unwrap_or_default()
    });

    let hints_line = Line::from(spans);
    frame.render_widget(Paragraph::new(hints_line), area);

    let right_text = format!("{version}{update_notice}");
    if !right_text.is_empty() && area.width > right_text.len() as u16 {
        let right_w = right_text.len() as u16;
        let right_area = Rect::new(area.x + area.width - right_w, area.y, right_w, 1);
        let mut right_spans = Vec::new();
        if !version.is_empty() {
            right_spans.push(Span::styled(
                version,
                Style::default()
                    .fg(theme.dim_text)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        if !update_notice.is_empty() {
            right_spans.push(Span::styled(
                update_notice,
                Style::default()
                    .fg(theme.header_color)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        frame.render_widget(Paragraph::new(Line::from(right_spans)), right_area);
    }
}

#[cfg(test)]
mod tests;
