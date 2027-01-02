//! Canopy Agent Hub — TUI for monitoring and managing agents.
//!
//! Reads the daemon's `SQLite` database in read-only mode (WAL allows
//! concurrent readers) and displays background_agents, watchers, and their logs
//! in a card-based sidebar with a live log panel.

pub(crate) mod agent;
mod announcement_panel;
mod app;
mod atmosphere;
mod brians_brain;
mod clipboard;
pub(crate) mod context_transfer;
mod event;
mod gamification;
pub(crate) mod hints;
#[cfg(test)]
mod hints_tests;
pub mod keymap_reference;
pub(crate) mod link_copy;
#[cfg(test)]
mod link_copy_tests;
pub(crate) mod logging;
pub(crate) mod mcp_client;
#[cfg(unix)]
pub(crate) mod orphan_watchdog;
mod panic_hook;
pub(crate) mod perf_log;
pub(crate) mod prompt_templates;
pub(crate) mod selection;
pub(crate) mod terminal_history;
pub(crate) mod toast;
pub(crate) mod ui;
mod whimsg;

pub(crate) use ui::truncate_str_keep_tail;
// The daemon resumes sessions on its own (see `crate::sessions::resume`), so
// the resume-args builder is re-exported for that one non-TUI consumer.
#[cfg(test)]
pub(crate) use app::session_resume::build_resumed_session_args;
pub(crate) use app::session_resume::build_session_resume_args;
// CH3: the graph engine enqueues interactive hook messages with a canonical
// promptbuilder-equivalent state — the builder types live here, so they are
// re-exported for that one non-TUI consumer rather than making `app` public.
pub(crate) use app::dialog::PersistedBuilderState;
#[cfg(test)]
pub(crate) use app::dialog::SimplePromptDialog;
// The hub catalog lists the New dialog's CLIs, so the dialog's CLI list and
// label helpers are re-exported for that one non-TUI consumer rather than
// making `app` public.
pub(crate) use app::dialog::new_agent::{available_clis_for_catalog, cli_label};

use anyhow::{Context, Result};
use ratatui::crossterm::{
    event::{
        DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
        EnableFocusChange, EnableMouseCapture, KeyboardEnhancementFlags,
        PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::{
        disable_raw_mode, enable_raw_mode, supports_keyboard_enhancement, EnterAlternateScreen,
        LeaveAlternateScreen,
    },
};
use std::io;
use std::sync::Arc;

use crate::db::Database;
use crate::domain::db_paths::live_database_path;

use crate::tui::app::types::App;
use event::run_event_graph;

/// Entry point for `canopy tui`.
pub fn run_tui() -> Result<()> {
    // The orphan watchdog ticks from here, before the first terminal touch
    // (raw mode, the keyboard-enhancement query, the alternate screen): when
    // the terminal closes during start-up the main thread spins at 100% CPU
    // inside those calls, so a watchdog spawned after them would never run.
    #[cfg(unix)]
    crate::tui::agent::pty::install_signal_handlers();
    #[cfg(unix)]
    orphan_watchdog::spawn();
    panic_hook::install_panic_hook();
    crate::domain::notification::register_aumid();
    crate::domain::notification::clear_stale_notifications();
    let data_dir = crate::ensure_data_dir()?;
    let tighten_root = data_dir.clone();
    std::thread::spawn(move || {
        crate::state_dir::tighten_tree(&tighten_root);
    });
    let db_path = live_database_path(&data_dir);

    if !db_path.exists() {
        eprintln!("Daemon not running — starting it automatically…");
        auto_start_daemon(&data_dir)?;
        // Wait briefly for the daemon to create the database
        for _ in 0..20 {
            if db_path.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        if !db_path.exists() {
            anyhow::bail!(
                "Daemon started but database not found at {}.\nCheck logs: {}",
                db_path.display(),
                crate::daemon::log_source::resolve_log_source_live(&data_dir).hint()
            );
        }
    }

    let db = Arc::new(Database::new_safe(&db_path, &data_dir).context("Failed to open database")?);
    let home = dirs::home_dir().unwrap_or_default();
    // FR2: the TUI's periodic config reloads are served from memory; the
    // watcher thread re-reads config.toml when it changes (FR3).
    crate::domain::config_cache::watch(&home.join(".canopy"));
    let canopy_config = crate::domain::canopy_config::CanopyConfig::load(&home.join(".canopy"));
    let mut app = App::new(Arc::clone(&db), &data_dir, &canopy_config)?;
    // FR2: the slow-tick snapshot and the node-tail resolver each own a
    // database connection on their own thread from here on; the initial
    // `App::new` refresh above ran synchronously without them.
    app.snapshot_worker = Some(crate::tui::app::snapshot::SnapshotWorker::spawn(
        &db_path, &data_dir,
    ));
    app.node_tail_worker = Some(crate::tui::app::dialog::NodeTailWorker::spawn(
        &db_path, &data_dir,
    ));
    app.version_notice = crate::tui::app::version_check::check_daemon_version(&db);

    // The hub owns every session now: closing the TUI only closes the
    // WebSocket (see `App::cleanup`); the SIGHUP handler was installed at
    // the top of this function. Attach the live sessions.
    // Reap bridge sidecars whose owning process died without cleaning up
    app.reconcile_bridge_sessions();
    // Attach the daemon hub's live sessions: the daemon resumes them and
    // delivers scheduled sends, the TUI only shows what the hub runs.
    app.connect_session_hub();
    // Load orphaned sessions for TUI visibility
    if let Ok(orphaned) = app.db.get_orphaned_sessions() {
        app.orphaned_sessions = orphaned;
        app.reindex_sessions();
    }

    // Setup terminal
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste,
        EnableFocusChange
    )?;

    // Enable Kitty keyboard enhancement if supported — allows Shift+Enter
    // disambiguation. Where unsupported, Ctrl+S remains the fallback send key.
    let ke_supported = supports_keyboard_enhancement().unwrap_or(false);
    if ke_supported {
        execute!(
            stdout,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )?;
    }
    app.keyboard_enhancement_active = ke_supported;

    let backend = ratatui::backend::CrosstermBackend::new(stdout);
    let mut terminal = ratatui::Terminal::new(backend)?;

    // Run
    let result = run_event_graph(&mut terminal, &mut app);

    // Restore terminal — always, even on error
    disable_raw_mode()?;
    if ke_supported {
        execute!(terminal.backend_mut(), PopKeyboardEnhancementFlags)?;
    }
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture,
        DisableBracketedPaste,
        DisableFocusChange
    )?;
    terminal.show_cursor()?;
    // Clear lingering toasts from the Windows Action Center only after the
    // terminal is back with the shell, and without waiting for PowerShell.
    crate::domain::notification::clear_notifications_detached();

    result
}

/// Try to start the daemon process automatically.
///
/// CB72: never kills — if anything (managed daemon or orphan alike) already
/// holds the port, there is nothing to start; otherwise the shared start
/// prefers the installed unit and only detaches a raw `canopy serve` when
/// no unit/manager exists to own it.
fn auto_start_daemon(data_dir: &std::path::Path) -> Result<()> {
    let port = crate::resolve_port(None);
    if crate::daemon::process::resolve_port_pid(port).is_some() {
        return Ok(());
    }
    let exe = std::env::current_exe()?;
    crate::daemon::daemon_start::start_daemon_live(
        port,
        crate::daemon::daemon_start::StartIntent::Auto,
        &exe,
        None,
        data_dir,
    )
    .map(|_| ())
}
