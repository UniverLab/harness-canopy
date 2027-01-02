use crate::setup_module::mcp_migrate::{migrate_canopy_entries, MigrationOutcome};
use crate::setup_module::models::{resolve_config_path, CanonicalServers, Platform};
use crate::setup_module::platform_adapter::{
    extract_all_mcp_configs, print_mcp_matrix, run_install_our_servers_report,
    run_install_our_servers_with_fs_root_report,
};
use anyhow::Result;
use std::path::Path;

/// Run the interactive MCP setup/management step.
pub(crate) fn run_sync_step(
    home: &Path,
    selected: &[&Platform],
    canonical: &CanonicalServers,
) -> Result<Option<String>> {
    if selected.is_empty() {
        return Ok(None);
    }

    println!("  \x1b[1mMCP Manager\x1b[0m");
    println!("  ─────────────────────────────────────────────");
    println!();

    let skipped = run_install_our_servers_report(home, selected, canonical)?;
    finish_sync_step(home, selected, skipped.len())
}

/// Run the MCP setup step with a pre-selected filesystem root (used after the TUI wizard).
pub(crate) fn run_sync_step_with_fs_root(
    home: &Path,
    selected: &[&Platform],
    canonical: &CanonicalServers,
    fs_dir: &str,
) -> Result<Option<String>> {
    if selected.is_empty() {
        return Ok(None);
    }
    let skipped = run_install_our_servers_with_fs_root_report(home, selected, canonical, fs_dir)?;
    finish_sync_step(home, selected, skipped.len())
}

fn finish_sync_step(
    home: &Path,
    selected: &[&Platform],
    skipped_count: usize,
) -> Result<Option<String>> {
    report_migration_results(home, selected);

    let all_configs = extract_all_mcp_configs(home, selected);
    if !all_configs.is_empty() {
        print_mcp_matrix(&all_configs);
    }

    if skipped_count == 0 {
        Ok(Some("\x1b[32m✓\x1b[0m MCP servers updated".to_string()))
    } else {
        Ok(Some(format!(
            "\x1b[33m⚠\x1b[0m MCP servers updated ({skipped_count} skipped)"
        )))
    }
}

fn report_migration_results(home: &Path, selected: &[&Platform]) {
    for (platform, outcome) in selected.iter().zip(migrate_canopy_entries(home, selected)) {
        let path = resolve_config_path(home, &platform.config_path);
        match outcome {
            MigrationOutcome::Legacy => println!(
                "  {}: rewritten to canopy bridge (backup {}.canopy-bak)",
                platform.name,
                path.display()
            ),
            MigrationOutcome::Unparsable => println!(
                "  {}: needs attention: cannot parse {}",
                platform.name,
                path.display()
            ),
            MigrationOutcome::Skipped => println!(
                "  {}: skipped migrating canopy (see message above)",
                platform.name
            ),
            MigrationOutcome::Current | MigrationOutcome::NoEntry => {}
        }
    }
}

/// Refresh the embedded `canopy` skill and remove skill copies earlier
/// versions installed (harness symlinks, Essential Pack directories, the
/// old MCP store). Runs best-effort so a network error never blocks setup
/// completion. `force_skills` also removes copies whose local content was
/// edited; without it, edited copies are kept.
pub(crate) fn run_essential_skills_step(
    home: &Path,
    selected: &[&Platform],
    force_skills: bool,
) -> String {
    // Write the embedded `canopy` skill into the configured harnesses
    // in-process (same function `canopy skill install` runs later).
    let owned: Vec<Platform> = selected.iter().map(|p| (*p).clone()).collect();
    for line in crate::skills_module::install_for_home(home, &owned, false) {
        tracing::info!("canopy skill: {line}");
    }

    match crate::skills_module::cleanup::GithubCatalogSource::new() {
        Ok(source) => {
            let store_names = crate::skills_module::cleanup::store_names_for(home);
            let lines = crate::skills_module::cleanup::run_skills_cleanup(
                home,
                &owned,
                force_skills,
                &source,
                &store_names,
            );
            log_skills_cleanup_lines(&lines);
        }
        Err(error) => tracing::warn!("Skills cleanup skipped: {error}"),
    }

    "\x1b[32m✓\x1b[0m Skills: legacy copies cleaned".to_string()
}

/// Send cleanup lines to the log. Setup never prints these on the terminal:
/// they are diagnostics for canopy's log, not setup output.
fn log_skills_cleanup_lines(lines: &[String]) {
    for line in lines {
        tracing::info!("Skills cleanup: {line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Minimal subscriber that records event messages for assertions.
    struct CapturedEvents(Arc<Mutex<Vec<String>>>);

    struct MessageVisitor(Option<String>);

    impl tracing::field::Visit for MessageVisitor {
        fn record_debug(&mut self, _field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            self.0 = Some(format!("{value:?}"));
        }
    }

    impl tracing::Subscriber for CapturedEvents {
        fn enabled(&self, _meta: &tracing::Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }

        fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

        fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

        fn event(&self, event: &tracing::Event<'_>) {
            let mut visitor = MessageVisitor(None);
            event.record(&mut visitor);
            if let Some(message) = visitor.0 {
                self.0.lock().expect("capture lock").push(message);
            }
        }

        fn enter(&self, _span: &tracing::span::Id) {}

        fn exit(&self, _span: &tracing::span::Id) {}
    }

    fn sample_cleanup_lines() -> Vec<String> {
        vec![
            "skills cleanup: removed 0 symlinks".to_string(),
            "skills cleanup: removed 0 old store skills".to_string(),
        ]
    }

    #[test]
    fn skills_cleanup_lines_reach_the_log() {
        let captured: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let subscriber = CapturedEvents(Arc::clone(&captured));
        let _guard = tracing::dispatcher::set_default(&tracing::Dispatch::new(subscriber));
        log_skills_cleanup_lines(&sample_cleanup_lines());
        let captured = captured.lock().expect("capture lock");
        assert_eq!(captured.len(), 2, "each line logs once: {captured:?}");
        assert!(
            captured.iter().all(|line| line.contains("skills cleanup")),
            "log keeps the lines: {captured:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn skills_cleanup_prints_nothing_on_stdout() {
        use std::os::unix::io::{AsRawFd, FromRawFd};

        let mut pipe_fds = [0i32; 2];
        assert_eq!(unsafe { libc::pipe(pipe_fds.as_mut_ptr()) }, 0);
        let stdout_fd = std::io::stdout().as_raw_fd();
        let saved_stdout = unsafe { libc::dup(stdout_fd) };
        assert!(saved_stdout >= 0, "dup failed");
        std::io::Write::flush(&mut std::io::stdout()).unwrap();
        assert_eq!(unsafe { libc::dup2(pipe_fds[1], stdout_fd) }, stdout_fd);
        unsafe { libc::close(pipe_fds[1]) };

        log_skills_cleanup_lines(&sample_cleanup_lines());

        std::io::Write::flush(&mut std::io::stdout()).unwrap();
        unsafe { libc::dup2(saved_stdout, stdout_fd) };
        unsafe { libc::close(saved_stdout) };

        let mut output = String::new();
        let mut reader = unsafe { std::fs::File::from_raw_fd(pipe_fds[0]) };
        use std::io::Read as _;
        let _ = reader.read_to_string(&mut output);
        assert!(
            output.is_empty(),
            "cleanup must not print on the terminal: {output:?}"
        );
    }
}
