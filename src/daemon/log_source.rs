//! Where the running daemon actually writes its log.
//!
//! Since the daemon became a systemd user service (`canopy.service`, with no
//! file redirection in the unit) its tracing output goes to the user journal:
//! `journalctl --user -u canopy.service` carries today's lines. Only a
//! detached `canopy serve` spawn — or launchd's `StandardOutPath` on macOS —
//! writes `~/.canopy/daemon.log`.
//!
//! `canopy daemon logs` used to print that file unconditionally. A file left
//! behind when the unit was installed in November 2025 kept being shown as if
//! it were current, three weeks stale, and a delivery bug was misread as "no
//! logs" because of it. This module picks the daemon's real log from the
//! service-manager state canopy already reads when it starts the daemon, and
//! never guesses from the file's age.

use anyhow::Result;
use std::path::{Path, PathBuf};

use super::process::{CommandRunner, SYSTEMD_UNIT_NAME};

/// How many lines `canopy daemon logs` shows, unchanged by this module.
pub(crate) const LOG_LINES: usize = 50;

/// The name of the file a detached spawn (or launchd) writes inside the data
/// dir. Anything under a different name is not this daemon's log.
pub(crate) const DAEMON_LOG_NAME: &str = "daemon.log";

/// The service manager that owns the daemon, when one is installed.
///
/// Only the platform's own manager is ever passed in: Linux means systemd,
/// macOS means launchd.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ManagerKind {
    /// Linux systemd user unit (`canopy.service`).
    Systemd,
    /// macOS launchd agent (`com.canopy.plist`).
    Launchd,
}

/// Which log the running daemon writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LogSource {
    /// The installed systemd user unit's journal.
    Journal,
    /// A file the daemon writes itself (detached spawn, or launchd).
    File(PathBuf),
}

/// Everything [`resolve_log_source`] looks at, injected so tests never ask the
/// real service manager anything. These are the same facts `daemon status`
/// and the start path already gather — never the candidate file's age.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LogSourceFacts<'a> {
    /// The manager installed for canopy; `None` when none is installed.
    pub(crate) manager: Option<ManagerKind>,
    /// Is that manager's binary usable right now?
    pub(crate) manager_available: bool,
    /// The PID the manager owns for the unit; `None` while it runs nothing.
    pub(crate) manager_pid: Option<u32>,
    /// The live PID holding the daemon's port; `None` when nothing listens.
    pub(crate) port_pid: Option<u32>,
    /// The data dir a detached spawn writes its log into.
    pub(crate) data_dir: &'a Path,
}

/// Pick the source from manager facts: the journal only for a unit-managed
/// daemon, the file otherwise (detached spawn, launchd, or an orphan holding
/// the port while the unit is installed).
pub(crate) fn resolve_log_source(facts: &LogSourceFacts<'_>) -> LogSource {
    if journal_is_the_daemons_log(facts) {
        LogSource::Journal
    } else {
        LogSource::File(facts.data_dir.join(DAEMON_LOG_NAME))
    }
}

/// systemd's journal is the daemon's own log only when systemd is usable, the
/// unit is installed, and the listener on the port is the unit's process. An
/// orphan detached spawn holding the port writes the file, not the journal.
fn journal_is_the_daemons_log(facts: &LogSourceFacts<'_>) -> bool {
    if facts.manager != Some(ManagerKind::Systemd) || !facts.manager_available {
        return false;
    }
    match facts.port_pid {
        Some(occupant) => facts.manager_pid == Some(occupant),
        // Nothing listens: the journal still holds the last run's output,
        // which is exactly what a user asking for logs wants to see.
        None => true,
    }
}

/// The production resolver: live manager facts, the platform's manager
/// availability, and the port occupant of the configured port.
pub(crate) fn resolve_log_source_live(data_dir: &Path) -> LogSource {
    let facts = super::process::service_manager_facts();
    resolve_log_source(&LogSourceFacts {
        manager: facts.and_then(|f| manager_kind(f.name)),
        manager_available: super::daemon_start::manager_available(),
        manager_pid: facts.and_then(|f| f.pid),
        port_pid: super::process::resolve_port_pid(super::cli::configured_port(data_dir)),
        data_dir,
    })
}

/// Map the manager name `process::service_manager_facts` reports onto the
/// journal-vs-file distinction.
fn manager_kind(name: &str) -> Option<ManagerKind> {
    match name {
        "systemd" => Some(ManagerKind::Systemd),
        "launchd" => Some(ManagerKind::Launchd),
        _ => None,
    }
}

/// The command a user runs to see the unit's journal.
pub(crate) fn journal_command() -> String {
    format!("journalctl --user -u {SYSTEMD_UNIT_NAME}")
}

/// The argv used to read the journal: the unit, the line count, and
/// `--no-pager` so the output is plain text instead of `less`.
pub(crate) fn journal_args(lines: usize) -> Vec<String> {
    vec![
        "--user".to_string(),
        "-u".to_string(),
        SYSTEMD_UNIT_NAME.to_string(),
        "-n".to_string(),
        lines.to_string(),
        "--no-pager".to_string(),
    ]
}

impl LogSource {
    /// Human label naming the source the lines came from.
    pub(crate) fn label(&self) -> String {
        match self {
            LogSource::Journal => format!("systemd journal ({})", journal_command()),
            LogSource::File(path) => format!("file {}", path.display()),
        }
    }

    /// The "where are the logs" hint printed after `daemon start`, by the
    /// TUI, and by failed-start diagnostics.
    pub(crate) fn hint(&self) -> String {
        match self {
            LogSource::Journal => journal_command(),
            LogSource::File(path) => format!("canopy daemon logs ({})", path.display()),
        }
    }
}

/// The last `lines` lines of `source`. A failed journal read is an error, never
/// a fallback to the stale file beside it.
pub(crate) fn read_lines(
    source: &LogSource,
    runner: &dyn CommandRunner,
    lines: usize,
) -> Result<Vec<String>> {
    match source {
        LogSource::Journal => read_journal(runner, lines),
        LogSource::File(path) => read_file_tail(path, lines),
    }
}

fn read_journal(runner: &dyn CommandRunner, lines: usize) -> Result<Vec<String>> {
    let args = journal_args(lines);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = runner.run_capture("journalctl", &refs).ok_or_else(|| {
        anyhow::anyhow!(
            "could not read the systemd journal ({}); it is the daemon's log, \
             so no file is shown instead",
            journal_command()
        )
    })?;
    Ok(last_lines(&output, lines))
}

fn read_file_tail(path: &Path, lines: usize) -> Result<Vec<String>> {
    Ok(last_lines(&std::fs::read_to_string(path)?, lines))
}

/// The last `lines` lines of `text`, so both readers share one truncation
/// rule (the journal command already asks for `lines`, but a wrapper that
/// returns more must not print more).
fn last_lines(text: &str, lines: usize) -> Vec<String> {
    let all: Vec<&str> = text.lines().collect();
    let start = all.len().saturating_sub(lines);
    all[start..]
        .iter()
        .map(|line| (*line).to_string())
        .collect()
}

/// The note shown instead of a `daemon.log` that is not the running daemon's
/// log; `None` when that file does not exist at all.
pub(crate) fn stale_file_note(path: &Path) -> Option<String> {
    let metadata = std::fs::metadata(path).ok()?;
    Some(describe_stale_file(path, metadata.modified().ok()))
}

/// Pure form of [`stale_file_note`], so the wording and the timestamp are
/// testable without touching a real file. It names the file and its
/// last-modified time and never quotes a line of its contents.
pub(crate) fn describe_stale_file(path: &Path, modified: Option<std::time::SystemTime>) -> String {
    let when = modified
        .map(format_modified)
        .unwrap_or_else(|| "unknown time".to_string());
    format!(
        "Note: {} is an old log left by a detached daemon, not the running \
         daemon's log (last modified {when}); its contents are not shown.",
        path.display()
    )
}

fn format_modified(modified: std::time::SystemTime) -> String {
    let local: chrono::DateTime<chrono::Local> = modified.into();
    local.format("%Y-%m-%d %H:%M").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::time::{Duration, UNIX_EPOCH};

    /// Fake journal: records the argv and returns whatever stdout the test
    /// configured, so no real `journalctl` ever runs.
    struct FakeRunner {
        calls: RefCell<Vec<(String, Vec<String>)>>,
        output: Option<String>,
    }

    impl FakeRunner {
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

    impl CommandRunner for FakeRunner {
        fn run(&self, prog: &str, args: &[&str]) -> bool {
            self.calls.borrow_mut().push((
                prog.to_string(),
                args.iter().map(|s| (*s).to_string()).collect(),
            ));
            self.output.is_some()
        }

        fn run_capture(&self, prog: &str, args: &[&str]) -> Option<String> {
            self.calls.borrow_mut().push((
                prog.to_string(),
                args.iter().map(|s| (*s).to_string()).collect(),
            ));
            self.output.clone()
        }
    }

    fn facts<'a>(
        manager: Option<ManagerKind>,
        manager_pid: Option<u32>,
        port_pid: Option<u32>,
        data_dir: &'a Path,
    ) -> LogSourceFacts<'a> {
        LogSourceFacts {
            manager,
            manager_available: true,
            manager_pid,
            port_pid,
            data_dir,
        }
    }

    #[test]
    fn systemd_unit_running_the_port_selects_the_journal() {
        let dir = tempfile::tempdir().unwrap();
        let source = resolve_log_source(&facts(
            Some(ManagerKind::Systemd),
            Some(9),
            Some(9),
            dir.path(),
        ));
        assert_eq!(source, LogSource::Journal);
    }

    #[test]
    fn systemd_unit_with_nothing_listening_still_selects_the_journal() {
        let dir = tempfile::tempdir().unwrap();
        let source = resolve_log_source(&facts(
            Some(ManagerKind::Systemd),
            Some(9),
            None,
            dir.path(),
        ));
        assert_eq!(
            source,
            LogSource::Journal,
            "the journal holds the last run's lines, including its crash"
        );
    }

    #[test]
    fn launchd_selects_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let source = resolve_log_source(&facts(
            Some(ManagerKind::Launchd),
            Some(9),
            Some(9),
            dir.path(),
        ));
        assert_eq!(
            source,
            LogSource::File(dir.path().join("daemon.log")),
            "launchd redirects StandardOutPath to daemon.log, not to a journal"
        );
    }

    #[test]
    fn detached_spawn_selects_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let source = resolve_log_source(&facts(None, None, Some(4242), dir.path()));
        assert_eq!(source, LogSource::File(dir.path().join("daemon.log")));
    }

    #[test]
    fn orphan_listener_under_an_installed_unit_selects_the_file() {
        let dir = tempfile::tempdir().unwrap();
        // The unit is installed but runs nothing; an orphan holds the port.
        let source = resolve_log_source(&facts(
            Some(ManagerKind::Systemd),
            None,
            Some(4242),
            dir.path(),
        ));
        assert_eq!(
            source,
            LogSource::File(dir.path().join("daemon.log")),
            "a listener that is not the unit's process writes the file, not the journal"
        );
        // The unit's own process is not the occupant either.
        let source = resolve_log_source(&facts(
            Some(ManagerKind::Systemd),
            Some(9),
            Some(4242),
            dir.path(),
        ));
        assert_eq!(source, LogSource::File(dir.path().join("daemon.log")));
    }

    #[test]
    fn an_unusable_systemd_selects_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut facts = facts(Some(ManagerKind::Systemd), Some(9), Some(9), dir.path());
        facts.manager_available = false;
        assert_eq!(
            resolve_log_source(&facts),
            LogSource::File(dir.path().join("daemon.log"))
        );
    }

    #[test]
    fn source_hints_name_the_real_log() {
        let journal = LogSource::Journal;
        assert_eq!(journal.hint(), "journalctl --user -u canopy.service");
        assert!(journal
            .label()
            .contains("journalctl --user -u canopy.service"));
        assert!(journal.label().contains("systemd journal"));

        let file = LogSource::File(PathBuf::from("/home/u/.canopy/daemon.log"));
        assert_eq!(
            file.hint(),
            "canopy daemon logs (/home/u/.canopy/daemon.log)"
        );
        assert_eq!(file.label(), "file /home/u/.canopy/daemon.log");
    }

    #[test]
    fn journal_read_asks_for_the_unit_and_fifty_lines() {
        let runner = FakeRunner::new(Some("line\n".to_string()));
        let lines = read_lines(&LogSource::Journal, &runner, LOG_LINES).unwrap();
        assert_eq!(lines, vec!["line".to_string()]);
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
    fn journal_read_keeps_the_last_fifty_lines() {
        let journal: String = (1..=60).map(|n| format!("journal line {n}\n")).collect();
        let runner = FakeRunner::new(Some(journal));
        let lines = read_lines(&LogSource::Journal, &runner, LOG_LINES).unwrap();
        assert_eq!(lines.len(), 50);
        assert_eq!(lines.first().unwrap(), "journal line 11");
        assert_eq!(lines.last().unwrap(), "journal line 60");
    }

    #[test]
    fn a_failed_journal_read_is_an_error_not_the_stale_file() {
        let dir = tempfile::tempdir().unwrap();
        let stale = dir.path().join("daemon.log");
        std::fs::write(&stale, "stale line from three weeks ago\n").unwrap();
        let runner = FakeRunner::new(None);
        let err = read_lines(&LogSource::Journal, &runner, LOG_LINES)
            .expect_err("a journal that cannot be read must not fall back to the file");
        assert!(err
            .to_string()
            .contains("could not read the systemd journal"));
        assert!(!err.to_string().contains("stale line"));
    }

    #[test]
    fn file_read_keeps_the_last_lines_of_that_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.log");
        let content: String = (1..=60).map(|n| format!("file line {n}\n")).collect();
        std::fs::write(&path, content).unwrap();
        let runner = FakeRunner::new(None);
        let lines = read_lines(&LogSource::File(path), &runner, LOG_LINES).unwrap();
        assert_eq!(lines.len(), 50);
        assert_eq!(lines.first().unwrap(), "file line 11");
        assert_eq!(lines.last().unwrap(), "file line 60");
        assert!(runner.calls().is_empty(), "a file read runs no command");
    }

    #[test]
    fn stale_file_note_names_the_file_and_its_modified_time_only() {
        let modified = UNIX_EPOCH + Duration::from_secs(1_760_000_000);
        let expected = chrono::DateTime::<chrono::Local>::from(modified)
            .format("%Y-%m-%d %H:%M")
            .to_string();
        let note = describe_stale_file(Path::new("/home/u/.canopy/daemon.log"), Some(modified));
        assert!(note.contains("/home/u/.canopy/daemon.log"), "{note}");
        assert!(note.contains(&expected), "{note}");
        assert!(note.contains("not the running daemon's log"), "{note}");
        assert!(note.contains("contents are not shown"), "{note}");
    }

    #[test]
    fn stale_file_note_says_unknown_when_the_time_cannot_be_read() {
        let note = describe_stale_file(Path::new("/x/daemon.log"), None);
        assert!(note.contains("unknown time"), "{note}");
    }

    #[test]
    fn stale_file_note_is_absent_when_the_file_does_not_exist() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(stale_file_note(&dir.path().join("daemon.log")), None);
    }

    #[test]
    fn stale_file_note_exists_for_a_file_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.log");
        std::fs::write(&path, "old\n").unwrap();
        let note = stale_file_note(&path).expect("an existing file is noted");
        assert!(note.contains(&path.display().to_string()), "{note}");
        assert!(!note.contains("old\n"), "{note}");
    }

    #[test]
    fn resolution_ignores_the_candidate_files_age() {
        // The same manager facts give the same source whether or not a fresh
        // `daemon.log` exists: the file's age is never the signal.
        let dir = tempfile::tempdir().unwrap();
        let without_file = resolve_log_source(&facts(
            Some(ManagerKind::Systemd),
            Some(9),
            Some(9),
            dir.path(),
        ));
        std::fs::write(dir.path().join("daemon.log"), "just written\n").unwrap();
        let with_file = resolve_log_source(&facts(
            Some(ManagerKind::Systemd),
            Some(9),
            Some(9),
            dir.path(),
        ));
        assert_eq!(without_file, LogSource::Journal);
        assert_eq!(with_file, LogSource::Journal);
    }
}
