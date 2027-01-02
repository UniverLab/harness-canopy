//! UI rendering — sidebar with agent cards, log panel, header, footer, and dialogs.

pub(crate) mod brand;
pub(crate) mod dialogs;
mod footer;
mod header;
pub(super) mod hint_overlay;
pub(crate) mod layout;
pub(crate) use header::{header_frame_id, HeaderFrameId};
pub(crate) mod panel;
mod sidebar;
mod system_dashboard;
pub(crate) mod theme;

use theme::Theme;

use layout::{LayoutMode, NarrowPane};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::Frame;

use super::app::types::App;

// ── Shared palette ──────────────────────────────────────────────

pub(crate) const ERROR_COLOR: Color = Color::Rgb(229, 57, 53);
pub(crate) const BG_HOVER: Color = Color::Rgb(30, 30, 30);
pub(crate) const INTERACTIVE_COLOR: Color = brand::rgb(brand::CANOPY_SCALE[3]);
pub(crate) const STATUS_DISABLED: Color = Color::Rgb(120, 120, 120);
pub(crate) const STATUS_RUNNING: Color = brand::rgb(brand::ESSENCE);
// Active-session pulse phases (B21): a working PTY breathes between a
// muted teal and an illuminated teal — never blank, so the indicator reads
// as a heartbeat instead of the status bar flickering out.
pub(crate) const STATUS_RUNNING_DIM: Color = brand::rgb(brand::CANOPY_SCALE[1]);
pub(crate) const STATUS_RUNNING_BRIGHT: Color = brand::rgb(brand::CANOPY_SCALE[3]);
pub(crate) const STATUS_OK: Color = Color::Rgb(66, 165, 245);
pub(crate) const STATUS_FAIL: Color = Color::Rgb(229, 57, 53);
pub(crate) const STATUS_WAIT_ON: Color = Color::Rgb(255, 255, 0);
pub(crate) const STATUS_WAIT_OFF: Color = Color::Rgb(30, 30, 30);

/// Border set for a themed panel: `ALL` for classic, `NONE` for modern
/// (which separates panels by background-color contrast instead).
pub(crate) fn borders_for(theme: &Theme) -> ratatui::widgets::Borders {
    if theme.show_borders {
        ratatui::widgets::Borders::ALL
    } else {
        ratatui::widgets::Borders::NONE
    }
}

/// Dialogs retain a visible edge in every theme, including modern's
/// otherwise borderless panels.
pub(crate) fn dialog_borders_for(_theme: &Theme) -> ratatui::widgets::Borders {
    ratatui::widgets::Borders::ALL
}

// ── Layout ──────────────────────────────────────────────────────

/// Width in columns of the agent sidebar when visible. Shared by the layout
/// split here and the mouse hit-testing in `tui::event` so both stay in sync.
pub(crate) const SIDEBAR_WIDTH: u16 = 33;
const MODERN_USES_SEPARATOR_COLUMN: bool = false;

// ── Main draw entry point ───────────────────────────────────────

#[cfg(test)]
pub fn draw(frame: &mut Frame, app: &mut App) {
    draw_timed(frame, app, false);
}

/// Render the full UI, optionally timing `draw_sidebar` vs `draw_log_panel`
/// and returning the slower panel name for the perf logger.
pub(crate) fn draw_timed(frame: &mut Frame, app: &mut App, measure: bool) -> &'static str {
    app.link_targets.clear();
    let theme = app.theme;
    // Hint hit-boxes are re-recorded by every draw; clear them first so a
    // dismissed or hidden marker leaves no clickable ghost behind.
    app.hint_marker = None;
    app.hint_tip_got_it = None;
    app.hint_tip_hide_all = None;
    app.hint_tip_close = None;
    app.hub.help_reset_rect = None;
    app.hub.calendar.timeline_rect = None;
    app.hub.calendar.milestones_rect = None;
    app.hub.calendar.list_rect = None;
    app.toast.clear_rects();
    let full = frame.area();
    app.term_width = full.width;
    app.term_height = full.height;
    frame.render_widget(
        ratatui::widgets::Paragraph::new("").style(Style::default().bg(theme.panel_bg)),
        full,
    );

    let [header_area, body, footer_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .areas(frame.area());

    let mode = layout::layout_mode(app.term_width);
    let (body_area, sidebar_dur) = draw_body(frame, app, &theme, header_area, body, measure);
    let panel_area = draw_panel_and_sync(frame, app, &theme, body_area, mode);
    let panel_start = measure.then(std::time::Instant::now);
    if panel_area.width > 0 && panel_area.height > 0 {
        panel::draw_log_panel(frame, panel_area, app, &theme);
    }
    let panel_dur = panel_start.map_or(std::time::Duration::ZERO, |t| t.elapsed());
    footer::draw_footer(frame, footer_area, app, &theme);
    draw_ctrl_c_notice(frame, body, app, &theme);
    draw_modal_dialogs(frame, app, &theme);
    draw_picker_overlays(frame, app, &theme, panel_area);
    draw_top_overlays(frame, app, &theme);

    if sidebar_dur > panel_dur {
        "sidebar"
    } else {
        "log_panel"
    }
}

/// Draw the header and sidebar, returning the area left for the content face
/// and the sidebar draw duration when `measure` is true. While narrow the
/// body shows a single full-width pane: the sidebar list or the content.
fn draw_body(
    frame: &mut Frame,
    app: &mut App,
    theme: &Theme,
    header_area: Rect,
    body: Rect,
    measure: bool,
) -> (Rect, std::time::Duration) {
    let mode = layout::layout_mode(app.term_width);
    if matches!(mode, LayoutMode::Narrow) {
        let pane = layout::narrow_pane(app);
        header::draw_header(frame, header_area, app, theme);
        match pane {
            NarrowPane::Sidebar => {
                let sidebar_start = measure.then(std::time::Instant::now);
                sidebar::draw_sidebar(frame, body, app, theme);
                let sidebar_dur = sidebar_start.map_or(std::time::Duration::ZERO, |t| t.elapsed());
                return (Rect::default(), sidebar_dur);
            }
            NarrowPane::Content => {
                clear_sidebar_hit_state(app);
                return (body, std::time::Duration::ZERO);
            }
        }
    }
    if !app.sidebar_visible {
        header::draw_header(frame, header_area, app, theme);
        return (body, std::time::Duration::ZERO);
    }
    let [sidebar, content] =
        Layout::horizontal([Constraint::Length(SIDEBAR_WIDTH), Constraint::Min(0)]).areas(body);
    header::draw_header(frame, header_area, app, theme);
    let sidebar_start = measure.then(std::time::Instant::now);
    sidebar::draw_sidebar(frame, sidebar, app, theme);
    let sidebar_dur = sidebar_start.map_or(std::time::Duration::ZERO, |t| t.elapsed());
    if !theme.show_borders && MODERN_USES_SEPARATOR_COLUMN {
        let separator = Rect::new(sidebar.x + sidebar.width, sidebar.y, 1, sidebar.height);
        frame.render_widget(
            ratatui::widgets::Paragraph::new("").style(Style::default().bg(theme.border_color)),
            separator,
        );
    }
    (content, sidebar_dur)
}

/// The sidebar leaves no hit-test ghosts behind on a frame that skips it.
fn clear_sidebar_hit_state(app: &mut App) {
    app.sidebar_click_map.clear();
    app.automation_graph_click_map.clear();
    app.automation_graphs_rect = None;
    app.project_click_map.clear();
    app.sidebar_tab_click_map.clear();
    app.sidebar_visible_capacity = 0;
    app.sidebar_brain_rect = None;
}

/// CT1 multi-face right panel: the visible face decides, and the face
/// decides whether there is anything to show. The layout width rule is
/// unchanged — only which content fills the panel moved. While narrow the
/// activity panel is not shown at all. Returns the panel area.
fn draw_panel_and_sync(
    frame: &mut Frame,
    app: &mut App,
    theme: &Theme,
    body_area: Rect,
    mode: LayoutMode,
) -> Rect {
    if matches!(mode, LayoutMode::Narrow) {
        app.last_body_width = body_area.width;
        app.last_sync_area = None;
        if body_area.width == 0 || body_area.height == 0 {
            // Sidebar pane: no content face is drawn this frame.
            app.last_panel_inner = (0, 0);
            app.graph_spec_strip_click_map.clear();
            app.graph_box_rects.clear();
            app.graph_not_taken_rects.clear();
            app.graph_hover_key = None;
        }
        return body_area;
    }
    let panel_visible = app.panel_face_visible();
    app.last_body_width = body_area.width;
    let activity_width = app.activity_panel_layout_width(body_area.width, panel_visible);
    // A remote fill forces the panel shown, whatever the visibility flag
    // says — the fill is the only thing covering the freed strip.
    if activity_width == 0 {
        app.last_sync_area = None;
        return body_area;
    }
    let [panel, sync] = Layout::horizontal([
        Constraint::Min(body_area.width.saturating_sub(activity_width)),
        Constraint::Length(activity_width),
    ])
    .areas(body_area);
    panel::draw_panel_face(frame, sync, app, theme);
    app.last_sync_area = Some(sync);
    panel
}

/// The exclusive confirm chain — only one confirmation can be on screen.
fn draw_confirm_dialogs(frame: &mut Frame, app: &App, theme: &Theme) {
    if app.quit_confirm {
        dialogs::draw_quit_confirm(frame, theme);
    } else if app.delete_project_confirm {
        dialogs::draw_delete_project_confirm(frame, theme);
    } else if app.archive_graph_confirm {
        dialogs::draw_archive_graph_confirm(frame, theme);
    } else if app.permanent_delete_graph_confirm {
        dialogs::draw_permanent_delete_graph_confirm(frame, theme);
    } else if app.graph_reset_confirm {
        dialogs::draw_graph_reset_confirm(frame, app, theme);
    }
}

/// Every modal dialog, in the order they stack.
fn draw_modal_dialogs(frame: &mut Frame, app: &mut App, theme: &Theme) {
    if app.new_agent_dialog.is_some() {
        dialogs::draw_new_agent_dialog(frame, app, theme);
    } else {
        app.last_new_agent_inner_rect = None;
    }

    if app.launchpad_dialog.is_some() {
        dialogs::draw_launchpad_dialog(frame, app, theme);
    }

    draw_confirm_dialogs(frame, app, theme);

    if app.graph_autorun_dialog.is_some() {
        dialogs::draw_graph_autorun_dialog(frame, app, theme);
    }

    if app.workspace_approval_dialog.is_some() {
        dialogs::draw_workspace_approval_dialog(frame, app, theme);
    }

    if app.hub_open {
        dialogs::draw_hub(frame, app, theme);
    }

    // A decision dialog opened from the Approvals tab sits over the hub, and
    // the status banner over both, so an error from either stays readable.
    if app.graph_approval_dialog.is_some() {
        dialogs::draw_graph_approval_dialog(frame, app, theme);
    }

    if app.graph_action_message.is_some() {
        dialogs::draw_graph_action_message(frame, app, theme);
    }

    if app.context_transfer_modal.is_some() {
        dialogs::draw_context_transfer_modal(frame, app, theme);
    }

    if app.rag_transfer_modal.is_some() {
        dialogs::draw_rag_transfer_modal(frame, app, theme);
    }

    if app.simple_prompt_dialog.is_some() {
        let result = dialogs::draw_simple_prompt_dialog(frame, app, theme);
        if let Some((tab_origin, content_rect)) = result {
            app.prompt_tab_origin = Some(tab_origin);
            app.prompt_raw_content_rect = content_rect;
        }
    }

    if app.graph_editor_dialog.is_some() {
        dialogs::draw_graph_editor_dialog(frame, app, theme);
    }

    if app.graph_form_dialog.is_some() {
        dialogs::draw_graph_form_dialog(frame, app, theme);
    }

    if app.knowledge_dialog.is_some() {
        dialogs::draw_knowledge_dialog(frame, app, theme);
    }

    if app.knowledge_viewer.is_some() {
        dialogs::draw_knowledge_viewer(frame, app, theme);
    }

    if app.version_notice.is_some() {
        dialogs::draw_version_notice_dialog(frame, app, theme);
    }

    if app.quick_menu.is_some() {
        crate::tui::app::dialog::quick_menu::draw_quick_menu(frame, app, theme);
    }
}

/// The suggestion picker and the terminal search bar.
fn draw_picker_overlays(frame: &mut Frame, app: &App, theme: &Theme, panel_area: Rect) {
    if app.suggestion_picker.is_some() {
        dialogs::draw_suggestion_picker(frame, app, panel_area, theme);
    }

    // Terminal search bar overlay (Ctrl+F)
    let Some(search) = &app.terminal_search else {
        return;
    };
    let w = panel_area.width.min(50);
    let x = panel_area.x + panel_area.width.saturating_sub(w + 1);
    let y = panel_area.y;
    let area = Rect::new(x, y, w, 1);
    let match_info = if search.match_rows.is_empty() {
        if search.query.is_empty() {
            String::new()
        } else {
            " (no matches)".to_string()
        }
    } else {
        format!(" {}/{}", search.current_match + 1, search.match_rows.len())
    };
    let text = format!(" 🔍 {}{} ", search.query, match_info);
    let style = ratatui::style::Style::default()
        .fg(Color::Black)
        .bg(Color::Rgb(255, 235, 59));
    frame.render_widget(ratatui::widgets::Paragraph::new(text).style(style), area);
}

/// The `▒ COPIED ▒` badge, drawn just below the header.
fn draw_copied_badge(frame: &mut Frame, theme: &Theme) {
    let full = frame.area();
    let msg = " ▒ COPIED ▒ "; // ▒ COPIED ▒
    let w = msg.chars().count() as u16; // display width (char count, not bytes)
    if full.width > w + 2 {
        let x = full.x + full.width - w - 1;
        let y = full.y + 1; // just below header
        let area = ratatui::layout::Rect::new(x, y, w, 1);
        let widget = ratatui::widgets::Paragraph::new(msg).style(
            ratatui::style::Style::default()
                .fg(theme.header_color)
                .bg(Color::Black),
        );
        frame.render_widget(widget, area);
    }
}

/// The `📎 <name> — <from>` shelf toast (and the shelf open-failure line),
/// drawn just below the header like the `▒ COPIED ▒` badge for the 5 s its
/// TTL holds. The refresh loop dismisses it too; checking the age here
/// keeps a paused loop from freezing it on screen.
fn draw_shelf_toast(frame: &mut Frame, app: &App, theme: &Theme) {
    let Some(toast) = app.hub.shelf.toast.as_ref() else {
        return;
    };
    if toast.at.elapsed() > crate::tui::app::hub_shelf::TOAST_TTL {
        return;
    }
    let full = frame.area();
    if full.width <= 4 || full.height <= 2 {
        return;
    }
    let text = format!(" {} ", toast.text);
    let width = (text.chars().count() as u16).min(full.width - 2);
    let area = Rect::new(full.x + 1, full.y + 1, width, 1);
    frame.render_widget(
        ratatui::widgets::Paragraph::new(crate::tui::ui::truncate_str(&text, width as usize))
            .style(
                ratatui::style::Style::default()
                    .fg(theme.header_color)
                    .bg(Color::Black),
            ),
        area,
    );
}

/// CT26: the copy-reflex guard's one-line sentence, drawn on the pane's bottom
/// row (directly above the key-hint footer) while its TTL holds. It names the
/// key the user reflexively pressed, so it belongs in the same eye line as the
/// hints — and it borrows the `▒ COPIED ▒` badge's styling so a transient TUI
/// notice always looks the same.
fn draw_ctrl_c_notice(frame: &mut Frame, body: Rect, app: &App, theme: &Theme) {
    let Some(notice) = app.ctrl_c.notice() else {
        return;
    };
    if body.height == 0 || body.width == 0 {
        return;
    }
    let text = format!(" {notice} ");
    let width = (text.chars().count() as u16).min(body.width);
    let area = Rect::new(body.x, body.y + body.height - 1, width, 1);
    frame.render_widget(
        ratatui::widgets::Paragraph::new(text).style(
            ratatui::style::Style::default()
                .fg(Color::Black)
                .bg(theme.header_color),
        ),
        area,
    );
}

/// CM52: whether the atmosphere scene ticks and draws this frame. False when
/// the user hid it for the session or `tui.atmosphere = false`.
pub(crate) fn atmosphere_active(app: &App) -> bool {
    !app.atmosphere_hidden && app.tui_settings.atmosphere
}

/// Idle time without key or mouse input after which background animations
/// pause in `reduced` mode (FR2).
pub(crate) const ANIM_IDLE_PAUSE: std::time::Duration = std::time::Duration::from_secs(45);

/// Master animation switch, and the single mode-plus-pause gate: `off` is
/// always static; `full` keeps today's toggle behavior; `reduced` additionally
/// pauses while the terminal reports focus lost or after 45 s idle. This also
/// freezes the header and banner-wave draw paths, so paused frames stay static
/// — see [`header_millis`], [`effective_animation_tick`], and the
/// brain/atmosphere gates.
pub(crate) fn animations_enabled(app: &App) -> bool {
    use crate::domain::canopy_config::AnimationsMode;
    let toggles = app.tui_settings.atmosphere || app.tui_settings.brians_brain;
    match app.tui_settings.animations {
        AnimationsMode::Off => false,
        AnimationsMode::Full => toggles,
        AnimationsMode::Reduced => {
            toggles && !app.focus_lost && app.last_input_at.elapsed() < ANIM_IDLE_PAUSE
        }
    }
}

/// Wall-clock millis the header animates with — 0 when both animation
/// toggles are off, freezing the spinner on its first frame, the sweep at
/// t=0, and the stopped-daemon block solid (no blink).
pub(crate) fn header_millis(app: &App) -> u128 {
    if animations_enabled(app) {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
    } else {
        0
    }
}

/// Animation tick the pulse indicators render with — frozen at 0 when both
/// animation toggles are off, so they hold a static color instead of
/// breathing or blinking.
pub(crate) fn effective_animation_tick(app: &App) -> u32 {
    if animations_enabled(app) {
        app.animation_tick
    } else {
        0
    }
}

/// Top-level overlays rendered last so they appear above all content.
fn draw_top_overlays(frame: &mut Frame, app: &mut App, theme: &Theme) {
    if app.show_copied {
        draw_copied_badge(frame, theme);
    }
    draw_shelf_toast(frame, app, theme);
    crate::tui::toast::draw_toasts(frame, app, theme);
    crate::tui::announcement_panel::draw(frame, app, theme);

    // Atmosphere particles — absolute top layer, drawn last over everything.
    // CM52: `tui.atmosphere = false` skips both the scene tick and the draw.
    // FR2/FR3: while paused or off the scene holds its last state — the
    // frame renders frozen instead of advancing on unrelated draws.
    hint_overlay::draw_tip_overlay(frame, app, theme);
    if atmosphere_active(app) {
        let area = frame.area();
        if animations_enabled(app) {
            app.atmosphere.tick(area, &mut app.atmosphere_ctx);
        }
        // Reset mouse deltas after the scene has consumed them
        app.atmosphere_ctx.mouse_delta_col = 0;
        app.atmosphere_ctx.mouse_delta_row = 0;
        let buf = frame.buffer_mut();
        super::atmosphere::render_atmosphere(&app.atmosphere, buf, area, theme.panel_bg);
    }
}

// ── Shared helpers ──────────────────────────────────────────────

/// Create a centered rect of given percentage width and fixed height.
pub(crate) fn centered_rect(percent_x: u16, height: u16, area: Rect) -> Rect {
    let [_, center, _] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(height),
        Constraint::Fill(1),
    ])
    .areas(area);

    let [_, center, _] = Layout::horizontal([
        Constraint::Percentage((100 - percent_x) / 2),
        Constraint::Percentage(percent_x),
        Constraint::Percentage((100 - percent_x) / 2),
    ])
    .areas(center);

    center
}

pub(crate) fn truncate_str(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else if max > 1 {
        let truncated: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{truncated}…")
    } else {
        String::new()
    }
}

pub(crate) fn truncate_str_keep_tail(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    if max <= 1 {
        return String::new();
    }

    let tail_len = max.saturating_sub(1);
    let chars: Vec<char> = s.chars().collect();
    let tail_start = chars.len().saturating_sub(tail_len);
    let tail: String = chars[tail_start..].iter().collect();
    format!("…{tail}")
}

/// Extract the last two path segments, e.g. `/a/b/c/d` → `c/d`.
pub(crate) fn last_two_segments(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    let parts: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return "/".to_string();
    }
    if parts.len() <= 2 {
        return trimmed.to_string();
    }
    format!("{}/{}", parts[parts.len() - 2], parts[parts.len() - 1])
}

#[cfg(test)]
mod narrow_layout_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sidebar_layout_uses_sidebar_width_constant() {
        assert_eq!(SIDEBAR_WIDTH, 33);

        let body = Rect::new(0, 1, 120, 40);
        let [sidebar, content] =
            Layout::horizontal([Constraint::Length(SIDEBAR_WIDTH), Constraint::Min(0)]).areas(body);

        // The sidebar consumes exactly SIDEBAR_WIDTH columns and the content
        // takes the remaining width, starting immediately after it.
        assert_eq!(sidebar.width, SIDEBAR_WIDTH);
        assert_eq!(sidebar.x, 0);
        assert_eq!(content.x, SIDEBAR_WIDTH);
        assert_eq!(content.width, body.width - SIDEBAR_WIDTH);
    }

    /// CM52: `tui.brians_brain = false` stops the banner automaton.
    #[test]
    fn brians_brain_toggle_stops_the_banner_animation() {
        let (mut app, _data_dir) = test_app();
        app.focus = crate::tui::app::types::Focus::Agent;
        app.home_brain = Some(crate::tui::brians_brain::BriansBrain::new(6, 10));

        app.tui_settings.brians_brain = false;
        let before = app.home_brain.as_ref().expect("brain set").grid.clone();
        app.tick_banner_animation();
        assert_eq!(
            app.home_brain.as_ref().expect("brain set").grid,
            before,
            "disabled must not advance the automaton"
        );

        app.tui_settings.brians_brain = true;
        app.tick_banner_animation();
        assert_ne!(
            app.home_brain.as_ref().expect("brain set").grid,
            before,
            "enabled must advance the automaton"
        );
    }

    /// CM52: `tui.atmosphere = false` disables the scene tick and draw.
    #[test]
    fn atmosphere_toggle_gates_the_scene() {
        let (mut app, _data_dir) = test_app();
        app.atmosphere_hidden = false;
        app.tui_settings.atmosphere = false;
        assert!(!atmosphere_active(&app));
        app.tui_settings.atmosphere = true;
        assert!(atmosphere_active(&app));
        app.atmosphere_hidden = true;
        assert!(!atmosphere_active(&app));
    }

    /// FR2/FR3: the mode-plus-pause gate — `off` is always static, `full`
    /// follows the toggles alone, and `reduced` additionally pauses on focus
    /// loss and after 45 s without input, resuming on the next input.
    #[test]
    fn animations_gate_modes_and_pauses() {
        use crate::domain::canopy_config::AnimationsMode;

        let (mut app, _data_dir) = test_app();
        app.tui_settings.atmosphere = true;
        app.tui_settings.brians_brain = true;

        // Toggles on, fresh input: full and reduced run.
        app.tui_settings.animations = AnimationsMode::Full;
        assert!(animations_enabled(&app));
        app.tui_settings.animations = AnimationsMode::Reduced;
        assert!(animations_enabled(&app));

        // Off is static even with toggles on and fresh input.
        app.tui_settings.animations = AnimationsMode::Off;
        assert!(!animations_enabled(&app));

        // Reduced pauses on focus loss and on 45 s idle, and resumes on input.
        app.tui_settings.animations = AnimationsMode::Reduced;
        app.focus_lost = true;
        assert!(!animations_enabled(&app));
        app.focus_lost = false;
        app.last_input_at =
            std::time::Instant::now() - ANIM_IDLE_PAUSE - std::time::Duration::from_secs(1);
        assert!(!animations_enabled(&app));
        app.last_input_at = std::time::Instant::now();
        assert!(animations_enabled(&app));

        // Full keeps today's behavior: the pauses never freeze it.
        app.tui_settings.animations = AnimationsMode::Full;
        app.focus_lost = true;
        app.last_input_at =
            std::time::Instant::now() - ANIM_IDLE_PAUSE - std::time::Duration::from_secs(1);
        assert!(animations_enabled(&app));

        // Both toggles off freezes every mode.
        app.tui_settings.atmosphere = false;
        app.tui_settings.brians_brain = false;
        app.focus_lost = false;
        app.last_input_at = std::time::Instant::now();
        for mode in [
            AnimationsMode::Full,
            AnimationsMode::Reduced,
            AnimationsMode::Off,
        ] {
            app.tui_settings.animations = mode;
            assert!(
                !animations_enabled(&app),
                "{mode:?} with both toggles off must be static"
            );
        }
    }

    /// FR2/FR3: pause and `off` freeze both brain automata the same way the
    /// brain toggle does — their grids must not advance while paused.
    #[test]
    fn pause_and_off_freeze_the_brain_automata() {
        use crate::domain::canopy_config::AnimationsMode;

        let (mut app, _data_dir) = test_app();
        app.focus = crate::tui::app::types::Focus::Agent;
        app.tui_settings.brians_brain = true;
        app.tui_settings.animations = AnimationsMode::Reduced;
        app.home_brain = Some(crate::tui::brians_brain::BriansBrain::new(6, 10));
        let before = app.home_brain.as_ref().expect("brain set").grid.clone();

        app.focus_lost = true;
        app.tick_banner_animation();
        assert_eq!(
            app.home_brain.as_ref().expect("brain set").grid,
            before,
            "focus lost must not advance the automaton"
        );

        app.focus_lost = false;
        app.last_input_at =
            std::time::Instant::now() - ANIM_IDLE_PAUSE - std::time::Duration::from_secs(1);
        app.tick_banner_animation();
        assert_eq!(
            app.home_brain.as_ref().expect("brain set").grid,
            before,
            "45 s idle must not advance the automaton"
        );

        app.last_input_at = std::time::Instant::now();
        app.tui_settings.animations = AnimationsMode::Off;
        app.tick_banner_animation();
        assert_eq!(
            app.home_brain.as_ref().expect("brain set").grid,
            before,
            "off must not advance the automaton"
        );

        app.tui_settings.animations = AnimationsMode::Reduced;
        app.tick_banner_animation();
        assert_ne!(
            app.home_brain.as_ref().expect("brain set").grid,
            before,
            "fresh input must resume the automaton"
        );

        // The sidebar automaton freezes the same way (fresh brains per phase:
        // the constructor arms the first step, so no sleeps are needed).
        app.sidebar_brain_rect = Some(Rect::new(0, 10, 32, 20));
        app.focus_lost = true;
        app.sidebar_brain = Some(crate::tui::brians_brain::BriansBrain::new(20, 32));
        let before = app
            .sidebar_brain
            .as_ref()
            .expect("sidebar brain set")
            .grid
            .clone();
        app.ensure_sidebar_brain();
        assert_eq!(
            app.sidebar_brain.as_ref().expect("sidebar brain set").grid,
            before,
            "focus lost must not advance the sidebar automaton"
        );

        app.focus_lost = false;
        app.sidebar_brain = Some(crate::tui::brians_brain::BriansBrain::new(20, 32));
        let before = app
            .sidebar_brain
            .as_ref()
            .expect("sidebar brain set")
            .grid
            .clone();
        app.ensure_sidebar_brain();
        assert_ne!(
            app.sidebar_brain.as_ref().expect("sidebar brain set").grid,
            before,
            "fresh input must resume the sidebar automaton"
        );
    }

    fn buffer_is_blank(buffer: &ratatui::buffer::Buffer) -> bool {
        let area = buffer.area;
        for y in area.y..area.y + area.height {
            for x in area.x..area.x + area.width {
                if buffer[(x, y)].symbol() != " " {
                    return false;
                }
            }
        }
        true
    }

    /// FR2/FR3: while paused or off the atmosphere renders frozen instead of
    /// ticking — repeated draws seed nothing, while `full` seeds flies.
    #[test]
    fn paused_atmosphere_renders_frozen() {
        use crate::domain::canopy_config::AnimationsMode;
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let (mut app, _data_dir) = test_app();
        app.atmosphere_hidden = false;
        app.tui_settings.atmosphere = true;
        app.tui_settings.brians_brain = true;
        app.atmosphere_ctx.hour = 23; // inside the firefly window
        app.show_copied = false;
        let theme = app.theme;

        // Off: the scene never ticks, so draws stay blank.
        app.tui_settings.animations = AnimationsMode::Off;
        assert!(!animations_enabled(&app));
        for _ in 0..3 {
            let backend = TestBackend::new(120, 40);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal
                .draw(|frame| draw_top_overlays(frame, &mut app, &theme))
                .unwrap();
            assert!(
                buffer_is_blank(terminal.backend().buffer()),
                "off must not seed atmosphere particles"
            );
        }

        // Reduced + focus lost: frozen too.
        app.tui_settings.animations = AnimationsMode::Reduced;
        app.focus_lost = true;
        assert!(!animations_enabled(&app));
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| draw_top_overlays(frame, &mut app, &theme))
            .unwrap();
        assert!(
            buffer_is_blank(terminal.backend().buffer()),
            "focus lost must not seed atmosphere particles"
        );

        // Full: the first draw seeds flies.
        app.focus_lost = false;
        app.tui_settings.animations = AnimationsMode::Full;
        assert!(animations_enabled(&app));
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| draw_top_overlays(frame, &mut app, &theme))
            .unwrap();
        assert!(
            !buffer_is_blank(terminal.backend().buffer()),
            "full must seed flies on draw"
        );
    }

    #[test]
    fn modern_sidebar_and_work_area_have_distinct_rendered_boundary() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let (mut app, _data_dir) = test_app();
        app.theme = Theme::modern();
        app.sidebar_visible = true;
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();

        let buffer = terminal.backend().buffer();
        let boundary_x = SIDEBAR_WIDTH - 1;
        assert!((1..39).any(|y| {
            buffer[(boundary_x, y)].bg == app.theme.sidebar_bg
                && buffer[(SIDEBAR_WIDTH, y)].bg == app.theme.panel_bg
        }));
    }

    #[test]
    fn every_dialog_source_uses_dialog_border_helper() {
        for source in [
            include_str!("dialogs/at_picker.rs"),
            include_str!("dialogs/context_transfer.rs"),
            include_str!("dialogs/graph_control.rs"),
            include_str!("dialogs/graph_editor.rs"),
            include_str!("dialogs/graph_form.rs"),
            include_str!("dialogs/knowledge_dialog.rs"),
            include_str!("dialogs/knowledge_viewer.rs"),
            include_str!("dialogs/launchpad.rs"),
            include_str!("dialogs/new_agent_dialog.rs"),
            include_str!("dialogs/node_tail.rs"),
            include_str!("dialogs/pickers.rs"),
            include_str!("dialogs/rag_transfer.rs"),
            include_str!("dialogs/section_picker.rs"),
            include_str!("dialogs/simple_modals.rs"),
            include_str!("dialogs/simple_prompt.rs"),
        ] {
            assert!(source.contains("dialog_borders_for"));
            assert!(!source.contains("::borders_for(theme)"));
            assert!(!source.contains(".borders(borders_for(theme))"));
        }
    }

    #[test]
    fn truncate_str_short_enough() {
        assert_eq!(truncate_str("hello", 10), "hello");
    }

    #[test]
    fn truncate_str_exact_length() {
        assert_eq!(truncate_str("hello", 5), "hello");
    }

    #[test]
    fn truncate_str_too_long() {
        assert_eq!(truncate_str("hello world", 5), "hell…");
    }

    #[test]
    fn truncate_str_max_one() {
        assert_eq!(truncate_str("hello", 1), "");
    }

    #[test]
    fn truncate_str_empty() {
        assert_eq!(truncate_str("", 5), "");
    }

    #[test]
    fn truncate_str_unicode() {
        // "café" = 4 chars; truncate to 3 → take(2) → "ca…"
        assert_eq!(truncate_str("café", 3), "ca…");
    }

    #[test]
    fn truncate_str_keep_tail_short_enough() {
        assert_eq!(truncate_str_keep_tail("hello", 10), "hello");
    }

    #[test]
    fn truncate_str_keep_tail_exact() {
        assert_eq!(truncate_str_keep_tail("hello", 5), "hello");
    }

    #[test]
    fn truncate_str_keep_tail_too_long() {
        assert_eq!(truncate_str_keep_tail("hello world", 5), "…orld");
    }

    #[test]
    fn truncate_str_keep_tail_max_one() {
        assert_eq!(truncate_str_keep_tail("hello", 1), "");
    }

    #[test]
    fn truncate_str_keep_tail_empty() {
        assert_eq!(truncate_str_keep_tail("", 5), "");
    }

    #[test]
    fn truncate_str_keep_tail_unicode() {
        assert_eq!(truncate_str_keep_tail("café", 3), "…fé");
    }

    #[test]
    fn last_two_segments_deep_path() {
        assert_eq!(last_two_segments("/a/b/c/d"), "c/d");
    }

    #[test]
    fn last_two_segments_two_levels() {
        assert_eq!(last_two_segments("/a/b"), "/a/b");
    }

    #[test]
    fn last_two_segments_single_level() {
        assert_eq!(last_two_segments("/a"), "/a");
    }

    #[test]
    fn last_two_segments_root() {
        assert_eq!(last_two_segments("/"), "/");
    }

    #[test]
    fn last_two_segments_trailing_slash() {
        // After trimming trailing slash: "/a/b/" → "/a/b" → parts ["a","b"] → "a/b"
        // Wait: parts are split by '/', filtered empty, so "/a/b" → ["a","b"]
        // With parts.len()=2, returns trimmed="/a/b". Hmm, actually the function
        // returns trimmed.to_string() when parts.len() <= 2. trimmed = "/a/b".
        assert_eq!(last_two_segments("/a/b/"), "/a/b");
    }

    #[test]
    fn last_two_segments_empty() {
        assert_eq!(last_two_segments(""), "/");
    }

    #[test]
    fn last_two_segments_three_levels() {
        assert_eq!(last_two_segments("/a/b/c"), "b/c");
    }

    #[test]
    fn centered_rect_basic() {
        let area = Rect::new(0, 0, 100, 40);
        let result = centered_rect(50, 10, area);
        assert!(result.width > 0);
        assert_eq!(result.height, 10);
    }

    #[test]
    fn centered_rect_full_width() {
        let area = Rect::new(0, 0, 100, 40);
        let result = centered_rect(100, 5, area);
        assert_eq!(result.height, 5);
    }

    /// A bare `App` over a temp database and data dir, for render tests.
    fn test_app() -> (App, tempfile::TempDir) {
        let path = crate::test_support::temp_db_path();
        let db = std::sync::Arc::new(crate::db::Database::new(&path).unwrap());
        let data_dir = tempfile::tempdir().unwrap();
        let app = App::new(
            db,
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .unwrap();
        (app, data_dir)
    }

    #[test]
    fn dialog_borders_for_always_all() {
        use ratatui::widgets::Borders;

        assert_eq!(dialog_borders_for(&Theme::classic()), Borders::ALL);
        assert_eq!(dialog_borders_for(&Theme::modern()), Borders::ALL);
    }

    /// CT26 (FR1/FR2): the notice is drawn on the row just above the footer,
    /// and nothing is drawn when no notice is set.
    #[test]
    fn ctrl_c_notice_is_drawn_on_the_row_above_the_footer() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let (mut app, _data_dir) = test_app();
        let theme = Theme::classic();
        app.ctrl_c.set_notice("already copied");

        let backend = TestBackend::new(120, 10);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                draw_ctrl_c_notice(frame, frame.area(), &app, &theme);
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let mut row = String::new();
        for x in 0..buffer.area.width {
            row.push_str(buffer[(x, 9)].symbol());
        }
        assert!(row.contains("already copied"), "notice row: {row}");

        app.ctrl_c.notice = None;
        let backend = TestBackend::new(120, 10);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                draw_ctrl_c_notice(frame, frame.area(), &app, &theme);
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let mut row = String::new();
        for x in 0..buffer.area.width {
            row.push_str(buffer[(x, 9)].symbol());
        }
        assert!(
            row.trim().is_empty(),
            "no notice must draw nothing on that row: {row}"
        );
    }
}
