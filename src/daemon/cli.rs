use anyhow::Result;

use clap::Subcommand;

use crate::application::ports::{AgentRepository, StateRepository};
use crate::daemon::daemon_start::{restart_daemon_live, start_daemon_live, StartIntent, StartPath};
use crate::daemon::log_source::{self, LogSource};
use crate::daemon::port_holder::{
    holder_command, holder_message, port_in_use, start_decision, StartDecision,
};
use crate::daemon::process::{
    diagnose_daemon, is_process_running, read_pid, remove_pid_file, resolve_port_pid, send_signal,
    service_manager_facts, service_manager_stop, service_unit_installed, should_stop_via_manager,
    CommandRunner, DaemonState, RealRunner,
};

#[cfg(target_os = "linux")]
use crate::daemon::process::{is_service_enabled, is_systemd_available};

use crate::daemon::health_routine;
use crate::daemon::service_install;
use crate::daemon::service_reconcile;
use crate::db::Database;
use crate::domain::db_health::DbHealthOutcome;
use crate::domain::db_paths::{database_path, live_database_path};

#[derive(Subcommand)]
pub(crate) enum DaemonAction {
    /// Start the daemon in the background.
    Start,
    /// Stop the running daemon.
    Stop,
    /// Show daemon process status and agent counts.
    Status,
    /// Restart the daemon (stop then start).
    Restart,
    /// Print the last 50 lines of the running daemon's own log (the systemd
    /// journal under the unit, the log file otherwise).
    Logs,
    /// Install the daemon as a system service.
    InstallService,
    /// Remove the daemon system service.
    UninstallService,
    /// Run the daily database integrity check and backup routine now,
    /// instead of waiting for the daemon to find an idle moment.
    HealthCheck,
}

pub(crate) async fn handle_daemon_action(
    action: DaemonAction,
    port_override: Option<u16>,
) -> Result<()> {
    let data_dir = crate::ensure_data_dir()?;

    match action {
        DaemonAction::Start => handle_start(&data_dir, port_override).await,
        DaemonAction::Stop => handle_stop(&data_dir).await,
        DaemonAction::Status => handle_status(&data_dir),
        DaemonAction::Restart => handle_restart(&data_dir, port_override).await,
        DaemonAction::Logs => handle_logs(&data_dir),
        DaemonAction::InstallService => handle_install_service(port_override),
        DaemonAction::UninstallService => handle_uninstall_service(),
        DaemonAction::HealthCheck => handle_health_check(&data_dir),
    }
}

/// The port a running daemon last recorded itself on, falling back to
/// `resolve_port(None)` (env var or default) when the database doesn't
/// exist yet or has no `port` state — the same fallback `handle_status`
/// always used before it also needed this to check who holds the port.
///
/// Gated on the db file already existing: `Database::new` creates and
/// seeds a fresh database as a side effect when the path is missing, and a
/// read-only status/stop check must not do that on a machine that has
/// never started the daemon. Never waits either: a migration in progress
/// means falling back, not hanging the status check.
pub(crate) fn configured_port(data_dir: &std::path::Path) -> u16 {
    let db_path = live_database_path(data_dir);
    db_path
        .exists()
        .then(|| Database::new_safe_nowait(&db_path, data_dir).ok())
        .flatten()
        .and_then(|db| db.get_state("port").ok().flatten())
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| crate::resolve_port(None))
}

async fn handle_start(data_dir: &std::path::Path, port_override: Option<u16>) -> Result<()> {
    // A damaged database fails here, before any pid-file handling, spawn or
    // service-manager call, with the backup and the restore command named.
    // Read-only: the damaged file is never touched.
    let db_path = live_database_path(data_dir);
    if let Some(error) = super::db_recovery::probe_database(&db_path) {
        return Err(anyhow::anyhow!(super::db_recovery::damage_message(
            &db_path,
            &error,
            &super::health_routine::backup_path(data_dir),
        )));
    }
    // Believe the pid file only when its pid is alive AND holds the port —
    // a reused pid satisfies the first half and must not stop here.
    let belief_port = port_override.unwrap_or_else(|| configured_port(data_dir));
    if let Some(pid) = super::pid_truth::pid_file_is_live(
        data_dir,
        belief_port,
        &super::process::is_process_running,
        &super::process::resolve_port_pid,
    ) {
        println!("Daemon is already running (PID: {pid})");
        return Ok(());
    }
    if let Some(stale) = read_pid(data_dir) {
        remove_pid_file(data_dir);
        println!("removed a stale pid file (pid {stale})");
    }

    let exe = std::env::current_exe()?;
    let port = crate::resolve_port(port_override);

    // The PID-file check above can miss a daemon that's alive and well but
    // whose PID this invocation doesn't know about yet — e.g. a stale or
    // missing PID file right after `canopy daemon install`. Signalling
    // whatever holds the port and forking a fresh detached `canopy serve`
    // on top of it is exactly how an untracked orphan that the unit can
    // never supersede used to get created (F-13 forbids it now): the fork
    // wins the race for the port, and every subsequent restart of the
    // managed unit fails to bind. If the current occupant is already the
    // service manager's own process, leave it alone instead of replacing it.
    if let Some(manager) = service_manager_facts() {
        if let Some(pid) = resolve_port_pid(port) {
            if manager.pid == Some(pid) {
                println!(
                    "Daemon is already running under {} (PID: {pid})",
                    manager.name
                );
                return Ok(());
            }
        }
    }

    // F-13: the port belongs to a process this daemon did not start — fail
    // clearly naming the holder instead of signalling a stranger. The bind
    // probe after `resolve_port_pid` also sees holders owned by other users,
    // which the `/proc` scan silently skips. This runs before any install,
    // reconcile or spawn side effect, and nothing is signalled here.
    let occupant = resolve_port_pid(port);
    let manager_pid = service_manager_facts().and_then(|m| m.pid);
    if matches!(
        start_decision(
            occupant,
            occupant.is_some() || port_in_use(port),
            false,
            manager_pid
        ),
        StartDecision::Refuse
    ) {
        return Err(anyhow::anyhow!(holder_message(
            port,
            occupant,
            &holder_command
        )));
    }

    install_service_if_needed(&exe, port);

    // CB75 FR1: before the unit is asked to start, make sure its ExecStart
    // still names this binary. An installer that moved the binary (or a unit
    // left behind by a past `cargo install`) otherwise loops 203/EXEC and
    // the only symptom is a port that never opens.
    service_reconcile::reconcile_unit_binary_live(&exe, port);

    // CB72: one shared start for every path — asks systemd/launchd to start
    // the installed unit (and waits for the port) when one exists; only
    // falls back to a direct detached spawn when no unit/manager is there
    // to own the daemon.
    let path = start_daemon_live(port, StartIntent::Explicit, &exe, port_override, data_dir)?;
    println!("{}", start_report(port, path));
    println!(
        "Logs: {}",
        log_source::resolve_log_source_live(data_dir).hint()
    );
    Ok(())
}

/// The one-line result of `canopy daemon start`, naming what actually
/// happened: the unit was started by the service manager, a detached
/// `canopy serve` was spawned, or something already listened and nothing
/// was started.
fn start_report(port: u16, path: StartPath) -> String {
    match path {
        StartPath::AlreadyListening => format!("Daemon already listening on port {port}"),
        StartPath::Managed => format!(
            "Daemon started on port {port} (managed by {})",
            manager_label()
        ),
        StartPath::Detached => format!("Daemon started on port {port} (detached)"),
    }
}

#[cfg(target_os = "linux")]
fn manager_label() -> &'static str {
    "systemd"
}

#[cfg(target_os = "macos")]
fn manager_label() -> &'static str {
    "launchd"
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn manager_label() -> &'static str {
    "service manager"
}

fn install_service_if_needed(_exe: &std::path::Path, _port: u16) {
    #[cfg(target_os = "linux")]
    {
        if !is_systemd_available() {
            return;
        }
        let home = dirs::home_dir().expect("No home directory");
        let service_path = home.join(".config/systemd/user/canopy.service");
        // An old unit without `KillMode=mixed` gets migrated in place here,
        // whether or not it still needs installing/enabling below.
        if service_path.exists() {
            if let Err(e) = service_install::ensure_kill_mode_mixed(&service_path) {
                eprintln!("  ⚠ Could not migrate the service unit: {e}");
            }
            if let Err(e) = service_install::ensure_restart_limits(&service_path) {
                eprintln!("  ⚠ Could not migrate the service unit: {e}");
            }
        }
        let needs_install = !service_path.exists() || !is_service_enabled();
        if !needs_install {
            return;
        }
        print!("  Installing system service... ");
        match service_install::install_service(_exe, _port) {
            Ok(_) => println!("\x1b[32m✅\x1b[0m installed"),
            Err(e) => println!("\x1b[33m⚠\x1b[0m  {}", e),
        }
    }

    #[cfg(target_os = "macos")]
    {
        let home = dirs::home_dir().expect("No home directory");
        let plist_path = home.join("Library/LaunchAgents/com.canopy.plist");
        if plist_path.exists() {
            return;
        }
        print!("  Installing system service... ");
        match service_install::install_service(_exe, _port) {
            Ok(_) => println!("\x1b[32m✅\x1b[0m installed"),
            Err(e) => println!("\x1b[33m⚠\x1b[0m  {}", e),
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (_exe, _port);
    }
}

async fn handle_stop(data_dir: &std::path::Path) -> Result<()> {
    let port = configured_port(data_dir);

    // FR3: when the live daemon IS the unit's MainPID, stop through the
    // manager (`systemctl --user stop` / `launchctl unload`) — signalling
    // that PID directly reads as an unclean exit under `Restart=on-failure`
    // and systemd would respawn it behind the user's back. An orphan
    // (occupant ≠ MainPID) or an unmanaged daemon keeps the signal path
    // below untouched.
    let manager = service_manager_facts();
    let occupant = resolve_port_pid(port);
    if should_stop_via_manager(manager.as_ref(), occupant) {
        let name = manager.map(|m| m.name).unwrap_or("the service manager");
        let stopped = service_manager_stop();
        remove_pid_file(data_dir);
        if stopped {
            println!("Daemon stopped via {name}");
        } else {
            eprintln!("Warning: {name} did not confirm the stop — the daemon may still be running");
        }
        return Ok(());
    }

    // Signal the believed PID-file pid plus the port's real occupant. A
    // stale pid file whose pid the OS reused for an unrelated program is
    // never signalled — belief needs the port match, not just aliveness.
    // An orphaned `canopy serve` that outlived its unit (or was never
    // tracked by one) can hold the port with a stale, missing, or simply
    // different PID file; without checking the port directly, `daemon stop`
    // can never clear it and the only fix is hunting the PID down by hand.
    let raw_pid = read_pid(data_dir);
    let targets = live_stop_targets(data_dir, port);

    if targets.is_empty() {
        if let Some(stale) = raw_pid {
            remove_pid_file(data_dir);
            println!("Daemon is not running (removed a stale pid file, pid {stale})");
        } else {
            println!("Daemon is not running");
            remove_pid_file(data_dir);
        }
        return Ok(());
    }

    for &pid in &targets {
        send_signal(pid);
    }
    let pid_list = targets
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    println!("Sent stop signal to daemon (PID: {pid_list})");

    // Wait up to DAEMON_STOP_WAIT for the daemon to disappear — longer than
    // the longest bounded shutdown drain, so a healthy shutdown always lands
    // inside the wait. Returns as soon as the daemon is gone.
    let still_alive =
        super::process::wait_until_gone(&targets, super::process::DAEMON_STOP_WAIT).await;
    // Only the signalled daemon's confirmed absence removes the pid file:
    // when it is still shutting down, the file stays so a later `start`
    // still sees the previous daemon.
    if still_alive.is_empty() {
        remove_pid_file(data_dir);
    }
    let message = super::process::stop_completion_message(&still_alive);
    if still_alive.is_empty() {
        println!("{message}");
    } else {
        eprintln!("{message}");
    }

    Ok(())
}

/// The pids `handle_stop` would signal for `data_dir`/`port`: the believed
/// PID-file pid plus the port's real occupant. Empty when nothing
/// stop-worthy is live.
pub(crate) fn live_stop_targets(data_dir: &std::path::Path, port: u16) -> Vec<u32> {
    let raw_pid = read_pid(data_dir);
    let believed = super::pid_truth::pid_file_is_live(
        data_dir,
        port,
        &super::process::is_process_running,
        &super::process::resolve_port_pid,
    );
    super::pid_truth::stop_targets(
        raw_pid,
        believed,
        resolve_port_pid(port),
        &super::process::is_process_running,
    )
}

fn handle_status(data_dir: &std::path::Path) -> Result<()> {
    let raw_pid = read_pid(data_dir);
    let state_pid = raw_pid.filter(|&p| is_process_running(p));
    let port = configured_port(data_dir);
    let port_pid = resolve_port_pid(port);
    let manager = service_manager_facts();

    let pid = match diagnose_daemon(state_pid, port_pid, manager.as_ref()) {
        DaemonState::Stopped => {
            println!("Daemon: STOPPED");
            if raw_pid.is_some() {
                remove_pid_file(data_dir);
            }
            return Ok(());
        }
        DaemonState::Discrepancy(d) => {
            // Never print RUNNING here — a healthy version string from a
            // process that isn't the one the service manager actually owns
            // is exactly the lie this command exists to stop telling.
            println!("Daemon: INCONSISTENT");
            for line in d.describe() {
                println!("  {line}");
            }
            if raw_pid.is_some_and(is_process_running) && port_pid.is_none() {
                println!(
                    "Stale pid file: nothing listens on port {port}. Run: canopy daemon start (it removes the stale pid file) or canopy daemon stop."
                );
            }
            return Ok(());
        }
        DaemonState::Running { pid } => pid,
    };

    let Ok(db) = Database::new_safe(&database_path(data_dir), data_dir) else {
        println!("Daemon: RUNNING (PID: {pid})");
        return Ok(());
    };

    let version = db
        .get_state("version")?
        .unwrap_or_else(|| "unknown".to_string());
    let last_start = db
        .get_state("last_start")?
        .unwrap_or_else(|| "unknown".to_string());
    let agents = db.list_agents()?;
    let cron_count = agents.iter().filter(|a| a.is_cron()).count();
    let watch_count = agents.iter().filter(|a| a.is_watch()).count();

    println!("Daemon: RUNNING (PID: {pid})");
    println!("Version: {version}");
    if let Some(warning) = version_mismatch_warning(&version, env!("CARGO_PKG_VERSION")) {
        println!("{warning}");
    }
    println!("Port: {port}");
    println!("Started: {last_start}");
    println!(
        "Agents: {} (cron: {}, watch: {})",
        agents.len(),
        cron_count,
        watch_count
    );
    Ok(())
}

/// The warning `daemon status` prints when the running daemon (the version
/// it recorded at start) is not the version of this CLI; `None` when they
/// match or the daemon's version is unknown.
fn version_mismatch_warning(daemon: &str, cli: &str) -> Option<String> {
    if daemon == cli || daemon == "unknown" {
        return None;
    }
    Some(format!(
        "Warning: the daemon runs {daemon} but this CLI is {cli}; \
         restart it to run this version: canopy daemon restart"
    ))
}

async fn handle_restart(data_dir: &std::path::Path, port_override: Option<u16>) -> Result<()> {
    let exe = std::env::current_exe()?;
    let port = crate::resolve_port(port_override);

    println!("  Restarting daemon...");

    // CB75 FR1: reconcile the unit before touching it, exactly as `start`
    // does — a unit pointing at a binary that no longer exists must be
    // re-rendered and reloaded before a restart can mean anything.
    service_reconcile::reconcile_unit_binary_live(&exe, port);

    // F-13: with a unit installed, refuse to restart over a port occupant
    // that is not the manager's MainPID, naming the holder instead of
    // signalling a stranger. An unidentifiable (other-user) holder falls
    // through here and reaches the stop-then-start fallback, where
    // `handle_start`'s bind probe refuses it all the same.
    if service_unit_installed() {
        let occupant = resolve_port_pid(port);
        let manager_pid = service_manager_facts().and_then(|m| m.pid);
        if let Some(pid) = occupant {
            if Some(pid) != manager_pid {
                return Err(anyhow::anyhow!(holder_message(
                    port,
                    Some(pid),
                    &holder_command
                )));
            }
        }
    }

    // CB75 FR2: with an installed unit this is one daemon-reload + restart
    // and a wait for the port, not the stop-then-start pair below — a failed
    // unit never recovers from being stopped and started again.
    if restart_daemon_live(port, data_dir)? {
        println!("Daemon restarted on port {port} (managed by systemd/launchd)");
        return Ok(());
    }

    // Unmanaged fallback: stop-then-start with a single DAEMON_STOP_WAIT
    // wait total (the same limit as `stop`). The old code called
    // `handle_stop` (which waits the full limit and prints its own
    // still-shutting-down line) and then waited the limit a second time,
    // for up to 60 s and two messages. Signalling quietly here and waiting
    // once keeps one wait and one blocked line naming the pid.
    let manager = service_manager_facts();
    let occupant = resolve_port_pid(port);
    if should_stop_via_manager(manager.as_ref(), occupant) {
        let name = manager.as_ref().map_or("the service manager", |m| m.name);
        if !service_manager_stop() {
            eprintln!("Warning: {name} did not confirm the stop — the daemon may still be running");
        }
        // The pid file stays until the old daemon is confirmed gone, as in
        // `stop`: a refused start must still see the previous daemon.
        let targets = live_stop_targets(data_dir, port);
        let survivors =
            super::process::wait_until_gone(&targets, super::process::DAEMON_STOP_WAIT).await;
        if !survivors.is_empty() {
            return Err(anyhow::anyhow!(super::process::restart_blocked_message(
                &survivors
            )));
        }
        remove_pid_file(data_dir);
        return Box::pin(handle_daemon_action(DaemonAction::Start, port_override)).await;
    }
    let targets = live_stop_targets(data_dir, port);
    if targets.is_empty() {
        if read_pid(data_dir).is_some() {
            remove_pid_file(data_dir);
        }
    } else {
        for &pid in &targets {
            send_signal(pid);
        }
        let survivors =
            super::process::wait_until_gone(&targets, super::process::DAEMON_STOP_WAIT).await;
        if !survivors.is_empty() {
            return Err(anyhow::anyhow!(super::process::restart_blocked_message(
                &survivors
            )));
        }
        remove_pid_file(data_dir);
    }
    Box::pin(handle_daemon_action(DaemonAction::Start, port_override)).await
}

/// `canopy daemon logs`: the last lines of the running daemon's own log.
///
/// The source is the same one the start path resolves (journal under the
/// systemd unit, the file for launchd and detached spawns). A `daemon.log`
/// that is not the daemon's log is noted with its last-modified time and
/// never printed as current.
fn handle_logs(data_dir: &std::path::Path) -> Result<()> {
    let source = log_source::resolve_log_source_live(data_dir);
    for line in rendered_logs(data_dir, &source, &RealRunner, log_source::LOG_LINES)? {
        println!("{line}");
    }
    Ok(())
}

/// The exact lines `canopy daemon logs` prints for `source`: the source
/// label, the stale-file note (journal source only), then the tail. Separate
/// from printing so the output is testable without capturing stdout.
pub(crate) fn rendered_logs(
    data_dir: &std::path::Path,
    source: &LogSource,
    runner: &dyn CommandRunner,
    lines: usize,
) -> Result<Vec<String>> {
    let mut out = vec![format!("Source: {}", source.label())];
    let stale_note = match source {
        LogSource::Journal => {
            log_source::stale_file_note(&data_dir.join(log_source::DAEMON_LOG_NAME))
        }
        LogSource::File(_) => None,
    };
    if let Some(note) = stale_note {
        out.push(note);
    }
    if let LogSource::File(path) = source {
        if !path.exists() {
            out.push(format!("No daemon logs found at {}", path.display()));
            return Ok(out);
        }
    }
    out.extend(log_source::read_lines(source, runner, lines)?);
    Ok(out)
}

fn handle_install_service(port_override: Option<u16>) -> Result<()> {
    let exe = std::env::current_exe()?;
    let port = crate::resolve_port(port_override);
    println!("Installing canopy system service...");
    match service_install::install_service(&exe, port) {
        Ok(_) => {
            println!("\x1b[32m✅\x1b[0m Service installed and enabled");
            Ok(())
        }
        Err(e) => {
            eprintln!("\x1b[31m✗\x1b[0m  Failed: {e}");
            Err(e)
        }
    }
}

/// Run the health routine immediately, bypassing the daemon's idle/24h-due
/// gate (`HealthRoutine::maybe_run`) entirely — that gate exists so the
/// *automatic* daily run never fights the daemon for attention, not to stop
/// an operator who explicitly asked for a check right now. Safe to run
/// alongside a live daemon: `VACUUM INTO` (decision 4 in the health-routine
/// spec) takes a read snapshot and never blocks writers, so this needs no
/// coordination with a running daemon process — it just opens the same
/// database file directly, the way `doctor` and `daemon status` already do.
fn handle_health_check(data_dir: &std::path::Path) -> Result<()> {
    let db_path = live_database_path(data_dir);
    if !db_path.exists() {
        println!(
            "No database found at {} — nothing to check.",
            db_path.display()
        );
        return Ok(());
    }
    let backup_path = health_routine::backup_path(data_dir);
    let db = Database::new_safe(&db_path, data_dir)?;

    println!("Running database health check...");
    let status = health_routine::run_health_check(&db, &db_path, &backup_path);
    health_routine::save_status(&db, &status)?;

    match status.outcome {
        Some(DbHealthOutcome::Passed) => {
            println!("\x1b[32m✓\x1b[0m integrity_check: ok");
            println!(
                "\x1b[32m✓\x1b[0m Backup written and verified: {}",
                status.backup_path.unwrap_or_default()
            );
        }
        Some(DbHealthOutcome::IntegrityFailed) => {
            println!(
                "\x1b[31m✗\x1b[0m integrity_check failed: {}",
                status.integrity_result.unwrap_or_default()
            );
            println!("No backup was attempted — a backup from a corrupt source would overwrite the last good one.");
        }
        Some(DbHealthOutcome::BackupVerificationFailed) => {
            println!("\x1b[32m✓\x1b[0m integrity_check: ok");
            println!(
                "\x1b[31m✗\x1b[0m The new backup failed its own verification and was discarded."
            );
            if let Some(path) = &status.backup_path {
                println!("Previous backup left in place: {path}");
            }
        }
        Some(DbHealthOutcome::BackupSkippedInsufficientDiskSpace) => {
            println!("\x1b[32m✓\x1b[0m integrity_check: ok");
            println!("\x1b[33m⚠\x1b[0m Backup skipped — not enough free disk space.");
            if let Some(path) = &status.backup_path {
                println!("Previous backup left in place: {path}");
            }
        }
        None => println!("\x1b[31m✗\x1b[0m Health check did not complete."),
    }

    if !status.foreign_key_violations.is_empty() {
        println!(
            "\x1b[33m⚠\x1b[0m foreign_key_check found {} violation(s):",
            status.foreign_key_violations.len()
        );
        for violation in &status.foreign_key_violations {
            println!("    {violation}");
        }
        println!("Not fatal — run 'canopy clean' to resolve orphaned rows.");
    }

    Ok(())
}

fn handle_uninstall_service() -> Result<()> {
    println!("Removing canopy system service...");
    match service_install::uninstall_service() {
        Ok(_) => {
            println!("\x1b[32m✅\x1b[0m Service uninstalled");
            Ok(())
        }
        Err(e) => {
            eprintln!("\x1b[31m✗\x1b[0m  Failed: {e}");
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Fake journal: records argv, returns the configured stdout.
    struct FakeJournal {
        calls: RefCell<Vec<(String, Vec<String>)>>,
        output: Option<String>,
    }

    impl FakeJournal {
        fn new(output: Option<String>) -> Self {
            Self {
                calls: RefCell::new(Vec::new()),
                output,
            }
        }

        fn calls(&self) -> Vec<(String, Vec<String>)> {
            self.calls.borrow().clone()
        }
    }

    impl CommandRunner for FakeJournal {
        fn run(&self, _prog: &str, _args: &[&str]) -> bool {
            false
        }

        fn run_capture(&self, prog: &str, args: &[&str]) -> Option<String> {
            self.calls.borrow_mut().push((
                prog.to_string(),
                args.iter().map(|s| (*s).to_string()).collect(),
            ));
            self.output.clone()
        }
    }

    const FIFTY: usize = 50;

    #[test]
    fn live_stop_targets_is_empty_when_nothing_runs() {
        let dir = tempfile::tempdir().unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        assert!(
            live_stop_targets(dir.path(), port).is_empty(),
            "no pid file and nothing listening means nothing to signal"
        );
    }

    #[test]
    fn status_warns_only_when_the_daemon_version_differs() {
        assert_eq!(version_mismatch_warning("3.2.0", "3.2.0"), None);
        assert_eq!(version_mismatch_warning("unknown", "3.2.0"), None);
        let warning =
            version_mismatch_warning("3.1.0", "3.2.0").expect("a mismatch raises the warning");
        assert!(warning.contains("3.1.0"), "{warning}");
        assert!(warning.contains("3.2.0"), "{warning}");
        assert!(warning.contains("canopy daemon restart"), "{warning}");
    }

    #[test]
    fn logs_from_a_file_source_label_it_and_keep_fifty_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.log");
        let content: String = (1..=60).map(|n| format!("file line {n}\n")).collect();
        std::fs::write(&path, content).unwrap();
        let runner = FakeJournal::new(None);

        let out =
            rendered_logs(dir.path(), &LogSource::File(path.clone()), &runner, FIFTY).unwrap();

        assert_eq!(out[0], format!("Source: file {}", path.display()));
        assert_eq!(out.len(), 1 + FIFTY, "the source label plus 50 lines");
        assert_eq!(out[1], "file line 11");
        assert_eq!(out[FIFTY], "file line 60");
        assert!(runner.calls().is_empty(), "a file read runs no command");
    }

    #[test]
    fn logs_from_the_journal_note_the_stale_file_without_printing_it() {
        let dir = tempfile::tempdir().unwrap();
        let stale = dir.path().join("daemon.log");
        std::fs::write(&stale, "STALE line from 2026-11-08\n").unwrap();
        let runner = FakeJournal::new(Some(
            "Dec 04 10:00:01 canopy[7]: INFO serving\nDec 04 10:00:02 canopy[7]: INFO ready\n"
                .to_string(),
        ));

        let out = rendered_logs(dir.path(), &LogSource::Journal, &runner, FIFTY).unwrap();

        assert!(
            out[0].contains("systemd journal")
                && out[0].contains("journalctl --user -u canopy.service"),
            "the source label must name the journal: {}",
            out[0]
        );
        let note = out
            .iter()
            .find(|line| line.contains("not the running daemon's log"))
            .unwrap_or_else(|| panic!("no stale-file note in {out:?}"));
        assert!(note.contains(&stale.display().to_string()), "{note}");
        assert!(note.contains("last modified"), "{note}");
        assert!(
            !out.iter().any(|line| line.contains("STALE line")),
            "the stale file's contents must never be printed as current: {out:?}"
        );
        assert_eq!(out.last().unwrap(), "Dec 04 10:00:02 canopy[7]: INFO ready");
        assert_eq!(
            runner.calls(),
            vec![(
                "journalctl".to_string(),
                vec![
                    "--user".to_string(),
                    "-u".to_string(),
                    "canopy.service".to_string(),
                    "-n".to_string(),
                    "50".to_string(),
                    "--no-pager".to_string(),
                ]
            )]
        );
    }

    #[test]
    fn logs_from_the_journal_never_fall_back_to_the_stale_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("daemon.log"), "STALE line\n").unwrap();
        let runner = FakeJournal::new(None);
        let err = rendered_logs(dir.path(), &LogSource::Journal, &runner, FIFTY)
            .expect_err("an unreadable journal must be an error");
        assert!(
            err.to_string()
                .contains("could not read the systemd journal"),
            "{err}"
        );
    }

    #[test]
    fn logs_from_a_missing_file_say_where_they_looked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.log");
        let runner = FakeJournal::new(None);
        let out =
            rendered_logs(dir.path(), &LogSource::File(path.clone()), &runner, FIFTY).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(
            out[1],
            format!("No daemon logs found at {}", path.display())
        );
    }
}
