//! Flicker-free `ratatui` alternate-screen UI for `canopy setup`.

use super::harnesses::{
    format_picker_row, handle_install_selected, handle_login_selected, poll_login_checks,
    VISIBLE_ROWS,
};
use super::rag::{local_embeddings_model_choices, RagStage};
use super::state::{AppOutcome, KeyCode, Step, WizardApp};
use super::{ANNOUNCEMENTS_PROMPT, THEME_OPTION_CLASSIC, THEME_OPTION_MODERN};
use crate::domain::canopy_config::{TemperatureUnit, RAG_MAX_FILE_MB_CEILING};
use crate::setup_module::dir_browser::DirBrowserState;
use crate::setup_module::login::RawModeGuard;
use crate::tui::ui::theme::Theme;
use anyhow::Result;
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::cursor::{Hide, Show};
use ratatui::crossterm::event::{self, Event, KeyCode as CrosstermKey, KeyEventKind, KeyModifiers};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Gauge, List, ListItem, Paragraph, Wrap};
use ratatui::{Frame, Terminal};
use std::io::{self, Write};
use std::time::Duration;

/// Outer alternate-screen + raw-mode guard; restores terminal on any exit.
struct WizardScreenGuard {
    _raw: RawModeGuard,
}

impl WizardScreenGuard {
    fn enter() -> Result<Self> {
        let raw = RawModeGuard::enter();
        execute!(io::stdout(), EnterAlternateScreen, Hide)?;
        Ok(Self { _raw: raw })
    }
}

impl Drop for WizardScreenGuard {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
        let _ = io::stdout().flush();
    }
}

/// Suspends raw mode and alternate screen around external subprocesses
/// (`login.rs` / `install.rs`) and restores them on drop.
pub(in crate::setup_module::wizard) struct SuspendGuard;

impl SuspendGuard {
    pub(in crate::setup_module::wizard) fn enter() -> Result<Self> {
        let _ = disable_raw_mode();
        execute!(io::stdout(), LeaveAlternateScreen, Show)?;
        io::stdout().flush()?;
        Ok(Self)
    }
}

impl Drop for SuspendGuard {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        // A dead terminal stays dead: re-enabling raw mode or writing the
        // alternate-screen sequence would block or fail against it.
        #[cfg(unix)]
        if crate::tui::agent::pty::SIGHUP_RECEIVED.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let _ = execute!(io::stdout(), EnterAlternateScreen, Hide);
        let _ = enable_raw_mode();
        let _ = io::stdout().flush();
    }
}

/// Run the interactive `ratatui` setup wizard on the alternate screen.
pub(in crate::setup_module::wizard) fn run_wizard_tui(mut app: WizardApp) -> Result<WizardApp> {
    // Same orphan contract as the TUI: the watchdog ticks before the first
    // terminal touch, and a lost terminal ends the process through the
    // normal cancel path (`WizardScreenGuard` restores on the way out).
    #[cfg(unix)]
    crate::tui::agent::pty::install_signal_handlers();
    #[cfg(unix)]
    crate::tui::orphan_watchdog::spawn();
    let _screen = WizardScreenGuard::enter()?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;

    loop {
        #[cfg(unix)]
        if crate::tui::agent::pty::SIGHUP_RECEIVED.load(std::sync::atomic::Ordering::Relaxed) {
            anyhow::bail!("Setup cancelled");
        }
        poll_login_checks(&mut app.picker);
        terminal.draw(|frame| render_wizard(frame, &app))?;
        let Some(key) = poll_next_key()? else {
            continue;
        };
        if key.code == CrosstermKey::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            anyhow::bail!("Setup cancelled");
        }
        match app.apply_key(map_key(key.code)) {
            AppOutcome::Continue => {}
            AppOutcome::Done => return Ok(app),
            AppOutcome::Cancelled => anyhow::bail!("Setup cancelled"),
            AppOutcome::InstallPlatform => run_suspended_picker(&mut terminal, &mut app, true)?,
            AppOutcome::LoginPlatform => run_suspended_picker(&mut terminal, &mut app, false)?,
        }
    }
}

fn poll_next_key() -> Result<Option<ratatui::crossterm::event::KeyEvent>> {
    if !event::poll(Duration::from_millis(200))? {
        return Ok(None);
    }
    match event::read()? {
        Event::Key(key) if key.kind == KeyEventKind::Press => Ok(Some(key)),
        _ => Ok(None),
    }
}

fn run_suspended_picker(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut WizardApp,
    install: bool,
) -> Result<()> {
    let suspend = SuspendGuard::enter()?;
    let rows = app.picker.visible();
    if install {
        handle_install_selected(&mut app.picker, &rows);
    } else {
        handle_login_selected(&mut app.picker, &rows);
    }
    drop(suspend);
    app.sync_checked();
    terminal.clear()?;
    Ok(())
}

fn map_key(code: CrosstermKey) -> KeyCode {
    match code {
        CrosstermKey::Up => KeyCode::Up,
        CrosstermKey::Down => KeyCode::Down,
        CrosstermKey::Left => KeyCode::Left,
        CrosstermKey::Right => KeyCode::Right,
        CrosstermKey::Char(' ') => KeyCode::Space,
        CrosstermKey::Enter => KeyCode::Enter,
        CrosstermKey::Esc => KeyCode::Esc,
        CrosstermKey::Backspace => KeyCode::Backspace,
        CrosstermKey::Char(c) => KeyCode::Char(c),
        _ => KeyCode::Other,
    }
}

/// Render the full wizard frame (header + gauge, step body, footer hints).
pub(in crate::setup_module::wizard) fn render_wizard(frame: &mut Frame, app: &WizardApp) {
    let theme = Theme::resolve(&app.theme);
    let area = frame.area();
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.panel_bg)),
        area,
    );

    let [header_area, body_area, footer_area] = Layout::vertical([
        Constraint::Length(4),
        Constraint::Min(8),
        Constraint::Length(2),
    ])
    .areas(area);

    render_header(frame, header_area, app, &theme);
    render_body(frame, body_area, app, &theme);
    render_footer(frame, footer_area, app, &theme);
}

fn render_header(frame: &mut Frame, area: Rect, app: &WizardApp, theme: &Theme) {
    let [title_area, gauge_area] =
        Layout::vertical([Constraint::Length(2), Constraint::Length(2)]).areas(area);
    let n = app.step.number();
    let header_line = Line::from(vec![
        Span::styled(
            " Canopy Setup Wizard ",
            Style::default()
                .fg(theme.header_color)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("— Step {}/{}: {}", n, Step::TOTAL, app.step.title()),
            Style::default().fg(theme.text_primary),
        ),
    ]);
    frame.render_widget(Paragraph::new(header_line), title_area);

    let gauge = Gauge::default()
        .gauge_style(Style::default().fg(theme.header_color).bg(theme.sidebar_bg))
        .ratio(n as f64 / Step::TOTAL as f64)
        .label(format!("Step {n}/{}", Step::TOTAL));
    frame.render_widget(gauge, gauge_area);
}

fn render_body(frame: &mut Frame, area: Rect, app: &WizardApp, theme: &Theme) {
    let borders = if theme.show_borders {
        Borders::ALL
    } else {
        Borders::NONE
    };
    let block = Block::default()
        .title(format!(" {} ", app.step.title()))
        .borders(borders)
        .border_style(Style::default().fg(theme.border_color))
        .style(Style::default().bg(theme.panel_bg).fg(theme.text_primary));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    match app.step {
        Step::Platforms => render_platforms(frame, inner, app, theme),
        Step::Temp => render_choice_list(
            frame,
            inner,
            "Temperature unit for sysinfo:",
            &["Celsius (°C)", "Fahrenheit (°F)"],
            usize::from(app.temp == TemperatureUnit::Fahrenheit),
            theme,
        ),
        Step::Announce => render_choice_list(
            frame,
            inner,
            ANNOUNCEMENTS_PROMPT,
            &["Yes, receive announcements", "No, keep announcements off"],
            usize::from(!app.announce),
            theme,
        ),
        Step::Theme => render_choice_list(
            frame,
            inner,
            "TUI theme (live preview):",
            &[THEME_OPTION_CLASSIC, THEME_OPTION_MODERN],
            usize::from(app.theme == "modern"),
            theme,
        ),
        Step::Rag => render_rag(frame, inner, app, theme),
        Step::McpSummary => render_mcp_summary(frame, inner, app, theme),
        Step::Confirm => render_confirm(frame, inner, app, theme),
    }
}

fn render_choice_list(
    frame: &mut Frame,
    area: Rect,
    prompt: &str,
    options: &[&str],
    selected_idx: usize,
    theme: &Theme,
) {
    let prompt_para = Paragraph::new(prompt)
        .style(
            Style::default()
                .fg(theme.text_primary)
                .add_modifier(Modifier::BOLD),
        )
        .wrap(Wrap { trim: true });
    let prompt_rows = u16::try_from(prompt_para.line_count(area.width))
        .unwrap_or(2)
        .max(2)
        .saturating_add(1);
    let [prompt_area, list_area] =
        Layout::vertical([Constraint::Length(prompt_rows), Constraint::Min(3)]).areas(area);
    frame.render_widget(prompt_para, prompt_area);
    let items: Vec<ListItem> = options
        .iter()
        .enumerate()
        .map(|(idx, label)| {
            let active = idx == selected_idx;
            let style = if active {
                Style::default()
                    .bg(theme.selected_bg)
                    .fg(theme.header_color)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.text_primary)
            };
            ListItem::new(format!("{} {label}", if active { "●" } else { "○" })).style(style)
        })
        .collect();
    frame.render_widget(List::new(items), list_area);
}

fn render_platforms(frame: &mut Frame, area: Rect, app: &WizardApp, theme: &Theme) {
    let [filter_area, list_area, status_area] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(4),
        Constraint::Length(2),
    ])
    .areas(area);
    let p = &app.picker;
    let filter_text = if p.filtering {
        format!("Filter: /{}▌", p.filter)
    } else if p.filter.is_empty() {
        "Press / to filter harnesses".to_string()
    } else {
        format!("Filter: /{} (Esc clears)", p.filter)
    };
    frame.render_widget(
        Paragraph::new(filter_text).style(Style::default().fg(theme.warning)),
        filter_area,
    );

    let rows = p.visible();
    let home = dirs::home_dir();
    let max_rows = (list_area.height as usize).clamp(1, VISIBLE_ROWS);
    let scroll = if p.cursor >= max_rows {
        p.cursor - max_rows + 1
    } else {
        0
    };
    let items: Vec<ListItem> = rows
        .iter()
        .enumerate()
        .skip(scroll)
        .take(max_rows)
        .map(|(vis_idx, pos)| {
            let line = format_picker_row(p, *pos, home.as_deref());
            let active = vis_idx == p.cursor;
            let style = if active {
                Style::default()
                    .bg(theme.selected_bg)
                    .fg(theme.header_color)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.text_primary)
            };
            ListItem::new(format!("{} {line}", if active { ">" } else { " " })).style(style)
        })
        .collect();
    frame.render_widget(List::new(items), list_area);

    let summary = format!(
        "{}/{} shown, {} selected{}",
        rows.len(),
        p.entries.len(),
        app.checked.len(),
        if p.free_first {
            " (free tier first)"
        } else {
            ""
        }
    );
    frame.render_widget(
        Paragraph::new(summary).style(Style::default().fg(theme.dim_text)),
        status_area,
    );
}

fn render_rag(frame: &mut Frame, area: Rect, app: &WizardApp, theme: &Theme) {
    let rag = &app.rag;
    match rag.stage {
        RagStage::KeepCurrent => {
            let dirs = if rag.rag_personal_dirs.is_empty() {
                "(none)".into()
            } else {
                rag.rag_personal_dirs.join(", ")
            };
            let info = format!(
                "Existing RAG: model={} | dirs={} | limit={} MB — Keep this configuration?",
                rag.existing_model, dirs, rag.rag_max_file_mb
            );
            render_choice_list(
                frame,
                area,
                &info,
                &["Yes, keep existing configuration", "No, reconfigure RAG"],
                usize::from(!rag.keep_current),
                theme,
            );
        }
        RagStage::Enable => render_choice_list(
            frame,
            area,
            "Enable personal knowledge indexing (RAG)?",
            &["Yes, enable local RAG indexing", "No, disable RAG"],
            usize::from(!rag.enabled),
            theme,
        ),
        RagStage::Model => {
            let choices = local_embeddings_model_choices();
            let labels: Vec<&str> = choices.iter().map(|(_, l)| *l).collect();
            render_choice_list(
                frame,
                area,
                "Embeddings model (local, no API key required):",
                &labels,
                rag.model_cursor,
                theme,
            );
        }
        RagStage::ConfirmModelChange => render_choice_list(
            frame,
            area,
            "Embeddings model changed — re-indexing required. Continue?",
            &[
                "No, choose a different model",
                "Yes, continue with new model",
            ],
            usize::from(rag.confirm_model_change),
            theme,
        ),
        RagStage::Dirs => render_dir_browser(
            frame,
            area,
            "Personal RAG directories (Space marks, → enters, ← goes up):",
            &rag.dir_browser,
            true,
            rag.error.as_deref(),
            theme,
        ),
        RagStage::MaxFileMb => {
            let err = rag.error.as_deref().unwrap_or("");
            let text = format!(
                "Per-file indexing size limit (MB, ceiling {} MB):\n\n  > {}▌\n\n{}",
                RAG_MAX_FILE_MB_CEILING, rag.max_file_mb_input, err
            );
            frame.render_widget(
                Paragraph::new(text)
                    .style(Style::default().fg(theme.text_primary))
                    .wrap(Wrap { trim: true }),
                area,
            );
        }
    }
}

fn render_dir_browser(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    browser: &DirBrowserState,
    multi: bool,
    err: Option<&str>,
    theme: &Theme,
) {
    let [head, list_area, foot] = Layout::vertical([
        Constraint::Length(3),
        Constraint::Min(4),
        Constraint::Length(2),
    ])
    .areas(area);
    let filter_hint = if browser.filter.is_empty() {
        "type to filter"
    } else {
        &browser.filter
    };
    frame.render_widget(
        Paragraph::new(format!(
            "{title}\nPath: {}  |  Filter: {filter_hint}",
            browser.current.display()
        ))
        .style(Style::default().fg(theme.dim_text)),
        head,
    );
    let max_rows = (list_area.height as usize).max(1);
    let scroll = if browser.cursor >= max_rows {
        browser.cursor - max_rows + 1
    } else {
        0
    };
    let items: Vec<ListItem> = browser
        .subdirs
        .iter()
        .enumerate()
        .skip(scroll)
        .take(max_rows)
        .map(|(idx, name)| {
            let full = browser.current.join(name).to_string_lossy().to_string();
            let mark = if !multi {
                ""
            } else if browser.selected.contains(&full) {
                "☑ "
            } else {
                "☐ "
            };
            let style = if idx == browser.cursor {
                Style::default()
                    .bg(theme.selected_bg)
                    .fg(theme.header_color)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.text_primary)
            };
            ListItem::new(format!(
                "{}{mark}{name}",
                if idx == browser.cursor { "> " } else { "  " }
            ))
            .style(style)
        })
        .collect();
    frame.render_widget(List::new(items), list_area);

    let foot_text = err
        .map(str::to_string)
        .unwrap_or_else(|| format!("Selected directories: {}", browser.selected.len()));
    let foot_color = if err.is_some() {
        theme.error
    } else {
        theme.success
    };
    frame.render_widget(
        Paragraph::new(foot_text).style(Style::default().fg(foot_color)),
        foot,
    );
}

fn render_mcp_summary(frame: &mut Frame, area: Rect, app: &WizardApp, theme: &Theme) {
    if app.browsing_mcp_root {
        render_dir_browser(
            frame,
            area,
            "Select Filesystem MCP root directory (Enter confirms):",
            &app.mcp_dir_browser,
            false,
            None,
            theme,
        );
        return;
    }
    let mut names: Vec<&str> = app.checked.iter().map(String::as_str).collect();
    names.sort_unstable();
    let servers = if app.canonical_server_names.is_empty() {
        "canopy".to_string()
    } else {
        app.canonical_server_names.join(", ")
    };
    let fs_line = if app.has_filesystem_mcp {
        format!(
            "\n  Filesystem MCP root: {} (press 'b' to change)",
            app.mcp_fs_root
        )
    } else {
        String::new()
    };
    let text = format!(
        "Ready to configure MCP servers, skills, and daemon:\n\n\
         • Platforms ({}): {}\n• Canonical MCP servers: {servers}{fs_line}\n\
         • Essential skills: install/refresh canopy skill & clean legacy copies\n\
         • Daemon/service: restart daemon & ensure service is installed",
        names.len(),
        names.join(", ")
    );
    frame.render_widget(
        Paragraph::new(text)
            .style(Style::default().fg(theme.text_primary))
            .wrap(Wrap { trim: true }),
        area,
    );
}

fn render_confirm(frame: &mut Frame, area: Rect, app: &WizardApp, theme: &Theme) {
    let rag_label = if app.rag.embeddings_model.is_empty() {
        "disabled".to_string()
    } else {
        format!(
            "{} ({} dirs)",
            app.rag.embeddings_model,
            app.rag.rag_personal_dirs.len()
        )
    };
    let summary = format!(
        "Summary: {} platform(s) | Temp: {:?} | Announcements: {} | Theme: {} | RAG: {rag_label}\n\nOpen canopy now?",
        app.checked.len(), app.temp, if app.announce { "on" } else { "off" }, app.theme
    );
    render_choice_list(
        frame,
        area,
        &summary,
        &["Yes, save and open canopy TUI", "No, save and exit"],
        usize::from(!app.open_tui),
        theme,
    );
}

fn render_footer(frame: &mut Frame, area: Rect, app: &WizardApp, theme: &Theme) {
    let hints = match app.step {
        Step::Platforms => " ↑↓ move  Space toggle  i install  l/r login  f free-first  / filter  Enter next  Esc cancel",
        Step::Rag if app.rag.stage == RagStage::Dirs => " ↑↓ move  Space mark  → enter  ← up  type filter  Enter next  Esc back",
        Step::Rag if app.rag.stage == RagStage::MaxFileMb => " 0-9 edit  ↑↓ adjust  Enter next  Esc back",
        Step::McpSummary if app.browsing_mcp_root => " ↑↓ move  → enter  ← up  type filter  Enter select  Esc cancel",
        Step::McpSummary if app.has_filesystem_mcp => " b browse fs root  Enter next  Esc back",
        Step::McpSummary => " Enter next  Esc back",
        Step::Confirm => " ↑↓ choose  Space toggle  Enter finish  Esc back",
        _ => " ↑↓ choose  Space toggle  Enter next  Esc back",
    };
    frame.render_widget(
        Paragraph::new(hints).style(Style::default().fg(theme.dim_text).bg(theme.sidebar_bg)),
        area,
    );
}
