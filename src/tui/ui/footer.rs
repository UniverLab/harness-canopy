//! Footer rendering — context-sensitive key hints + version.

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

use super::layout::{LayoutMode, NarrowPane};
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
    let mut hints = footer_hints(app);
    prepend_narrow_lead(app, area.width, &mut hints);
    draw_fitted_footer(
        frame,
        area,
        &hints,
        footer_version(app),
        footer_notice(app),
        theme,
    );
}

/// The version and the notice/hub text for the footer's right side.
fn footer_version(app: &App) -> String {
    if app.daemon_version.is_empty() {
        String::new()
    } else {
        format!(" v{} ", app.daemon_version)
    }
}

fn footer_notice(app: &App) -> String {
    // A hub notice (e.g. protocol mismatch) preempts the update notice.
    app.hub_notice
        .as_deref()
        .map(|notice| format!(" {notice}"))
        .unwrap_or_else(|| {
            app.update_available
                .as_deref()
                .map(|tag| format!(" canopy {tag} available — run canopy update"))
                .unwrap_or_default()
        })
}

/// Narrow panes lead with the key that moves between the two panes: Enter to
/// open from the sidebar list, F10/Esc to go back from the content. Drops
/// duplicate lead keys and inactive sidebar-tab hints on an open graph so
/// narrow hints never contradict each other.
fn prepend_narrow_lead(app: &App, width: u16, hints: &mut Vec<(&'static str, &'static str)>) {
    if !matches!(super::layout::layout_mode(width), LayoutMode::Narrow) {
        return;
    }
    let pane = super::layout::narrow_pane(app);
    let open_graph = pane == NarrowPane::Content
        && app.focus == Focus::Preview
        && app.sidebar_layer == SidebarLayer::Automation
        && app.automation_kind == AutomationKind::Graph
        && app.narrow_content_open;
    let lead = match pane {
        NarrowPane::Sidebar => ("Enter", "open"),
        NarrowPane::Content => {
            let pty = matches!(app.focus, Focus::Agent)
                && matches!(
                    app.selected_agent(),
                    Some(AgentEntry::Interactive(_)) | Some(AgentEntry::Terminal(_))
                );
            let playground_search = app.playground_active && !app.playground_detail_mode;
            if pty || playground_search {
                ("F10", "back")
            } else {
                ("Esc", "back")
            }
        }
    };
    hints.retain(|(key, _)| *key != lead.0);
    if open_graph {
        hints.retain(|(key, _)| *key != "Shift+←→");
        if app.graph_live_follow {
            for (key, desc) in hints.iter_mut() {
                if *key == "↑↓" && *desc == "nav" {
                    *key = "↑↓←→";
                    *desc = "scroll";
                }
            }
        }
    }
    hints.insert(0, lead);
    if open_graph && !app.graph_live_follow {
        hints.retain(|(key, _)| *key != "f");
        hints.insert(1, ("f", "follow"));
    }
}

/// Keep the longest prefix of whole hints that fits, in priority order — a
/// hint is shown whole or not at all. The version is dropped before the
/// hints: the right block only shows what still fits beside the fitted hints,
/// preferring the notice over the version.
fn fit_footer_hints<'a>(
    hints: &'a [(&'static str, &'static str)],
    max_width: u16,
) -> &'a [(&'static str, &'static str)] {
    let max = max_width as usize;
    let mut used = 2usize; // leading padding
    let mut count = 0;
    for (i, (key, desc)) in hints.iter().enumerate() {
        let width = UnicodeWidthStr::width(*key)
            + 1
            + UnicodeWidthStr::width(*desc)
            + if i > 0 { 2 } else { 0 };
        if used + width > max {
            break;
        }
        used += width;
        count += 1;
    }
    &hints[..count]
}

fn footer_hints_width(hints: &[(&'static str, &'static str)]) -> usize {
    let mut used = 2usize; // leading padding
    for (i, (key, desc)) in hints.iter().enumerate() {
        used += UnicodeWidthStr::width(*key)
            + 1
            + UnicodeWidthStr::width(*desc)
            + if i > 0 { 2 } else { 0 };
    }
    used
}

fn draw_fitted_footer(
    frame: &mut Frame,
    area: Rect,
    hints: &[(&'static str, &'static str)],
    version: String,
    notice: String,
    theme: &Theme,
) {
    // The notice (a hub error or the update line) wins over the hint tail:
    // trim low-priority hints until it fits. The version only shows with
    // whatever room is left after both.
    let width = area.width as usize;
    let notice_width = UnicodeWidthStr::width(notice.as_str());
    let mut fitted = fit_footer_hints(hints, area.width);
    while !notice.is_empty()
        && footer_hints_width(fitted) + notice_width > width
        && !fitted.is_empty()
    {
        fitted = &fitted[..fitted.len() - 1];
    }
    let spans = footer_hint_spans(fitted, theme);
    frame.render_widget(Paragraph::new(Line::from(spans)), area);

    let hints_width = footer_hints_width(fitted);
    let version_width = UnicodeWidthStr::width(version.as_str());
    let (version, notice) = if hints_width + version_width + notice_width <= width {
        (version, notice)
    } else if !notice.is_empty() && hints_width + notice_width <= width {
        (String::new(), notice)
    } else {
        (String::new(), String::new())
    };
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
    let right_w = UnicodeWidthStr::width(right_text.as_str());
    let Ok(right_w) = u16::try_from(right_w) else {
        return;
    };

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
    let mut hints = vec![
        ("type", "search"),
        ("↑↓", "results"),
        ("Enter", "search/open"),
        ("Shift+↑↓", "agents"),
        ("Ctrl+T", "transfer"),
        ("F10", "preview"),
        ("Esc", "close"),
    ];
    prepend_narrow_lead(app, area.width, &mut hints);
    draw_fitted_footer(
        frame,
        area,
        &hints,
        footer_version(app),
        footer_notice(app),
        theme,
    );
}

#[cfg(test)]
mod tests;
