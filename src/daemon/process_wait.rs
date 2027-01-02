//! Wait helpers for daemon stop/restart: gone-polling and messages.
//!
//! Split from [`crate::daemon::process`] to keep that module under the
//! file-size gate. [`crate::daemon::process`] re-exports these names so
//! existing `process::...` paths keep working.

/// How long `canopy daemon stop` (and the stop step of `restart`/upgrade)
/// waits for the signalled daemon to disappear before giving up. Longer than
/// the longest bounded shutdown, so a healthy shutdown always finishes
/// inside the wait.
pub(crate) const DAEMON_STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Whether `pid` is gone from the caller's point of view. A process that has
/// exited but not been reaped (a zombie) still answers `kill(pid, 0)`, but
/// there is nothing left to stop, and `daemon stop` must not wait on it.
/// Where the platform lets the state be observed (Linux `/proc`), zombies
/// count as gone; elsewhere this is the negation of the `kill(pid, 0)` check.
pub(crate) fn pid_is_gone(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => process_stat_state(&stat).is_none_or(|state| state == 'Z'),
            Err(_) => true,
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        #[cfg(unix)]
        {
            unsafe { libc::kill(pid as i32, 0) != 0 }
        }
        #[cfg(not(unix))]
        {
            let _ = pid;
            true
        }
    }
}

/// Whether no live member is left in the process group `pgid`. Node
/// processes are spawned as their own group leaders, so the group id is the
/// leader's pid. A leader that exits on `SIGTERM` while a child that ignores
/// it keeps running must not end the sweep, so the sweep checks the whole
/// group. Zombies count as gone, as in [`pid_is_gone`].
pub(crate) fn process_group_is_gone(pgid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        if let Some(alive) = linux_group_has_live_member(pgid) {
            return !alive;
        }
    }
    #[cfg(unix)]
    {
        // SAFETY: `killpg` with signal 0 only probes for the group.
        unsafe { libc::killpg(pgid as i32, 0) != 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = pgid;
        true
    }
}

/// Linux: scan `/proc` for a non-zombie member of `pgid`. `None` when `/proc`
/// cannot be read, so the caller falls back to `killpg`.
#[cfg(target_os = "linux")]
fn linux_group_has_live_member(pgid: u32) -> Option<bool> {
    let entries = std::fs::read_dir("/proc").ok()?;
    let alive = entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit())
        })
        .filter_map(|entry| std::fs::read_to_string(entry.path().join("stat")).ok())
        .any(|stat| {
            stat_state_ppid_pgrp_start(&stat)
                .is_some_and(|(state, _ppid, pgrp, _start)| pgrp == pgid && state != 'Z')
        });
    Some(alive)
}

/// The state letter, parent pid, process-group id, and start time (in clock
/// ticks since boot) out of a `/proc/<pid>/stat` line (`stat` fields 3, 4, 5,
/// and 22). The comm field may contain spaces and parens, so fields are read
/// from after the *last* `)`.
#[cfg(target_os = "linux")]
pub(crate) fn stat_state_ppid_pgrp_start(stat: &str) -> Option<(char, u32, u32, u64)> {
    let close = stat.rfind(')')?;
    let mut fields = stat[close + 1..].split_whitespace();
    let state = fields.next()?.chars().next()?;
    let ppid = fields.next()?.parse().ok()?;
    let pgrp = fields.next()?.parse().ok()?;
    let starttime = fields.nth(16)?.parse().ok()?;
    Some((state, ppid, pgrp, starttime))
}

/// The single-letter process state out of a `/proc/<pid>/stat` line
/// (`R`, `S`, `Z`, ...). The comm field (second, parenthesised) may itself
/// contain spaces and parens, so the state is whatever follows the *last*
/// `)`. `None` when the line has no recognisable shape.
pub(crate) fn process_stat_state(stat: &str) -> Option<char> {
    let close = stat.rfind(')')?;
    stat[close + 1..].split_whitespace().next()?.chars().next()
}

/// The pids in `pids` that still count as present ([`pid_is_gone`]).
fn alive_now(pids: &[u32]) -> Vec<u32> {
    pids.iter()
        .copied()
        .filter(|&pid| !pid_is_gone(pid))
        .collect()
}

/// Wait until every pid in `pids` counts as gone ([`pid_is_gone`]), polling
/// every 250 ms, and return the pids still alive when `timeout` elapses.
/// Returns as soon as all are gone — well before the timeout when the
/// processes die at once. Never signals anything; signalling is the caller's
/// job before this wait.
pub(crate) async fn wait_until_gone(pids: &[u32], timeout: std::time::Duration) -> Vec<u32> {
    const POLL: std::time::Duration = std::time::Duration::from_millis(250);
    let deadline = tokio::time::Instant::now() + timeout;
    let mut remaining = alive_now(pids);
    while !remaining.is_empty() {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            break;
        }
        tokio::time::sleep(std::cmp::min(POLL, deadline - now)).await;
        remaining = alive_now(&remaining);
    }
    remaining
}

/// The blocking twin of [`wait_until_gone`] for the sync upgrade stop step,
/// which has no runtime to sleep on: same polling, same survivors.
pub(crate) fn wait_until_gone_blocking(pids: &[u32], timeout: std::time::Duration) -> Vec<u32> {
    const POLL: std::time::Duration = std::time::Duration::from_millis(250);
    let deadline = std::time::Instant::now() + timeout;
    let mut remaining = alive_now(pids);
    while !remaining.is_empty() {
        let now = std::time::Instant::now();
        if now >= deadline {
            break;
        }
        std::thread::sleep(std::cmp::min(POLL, deadline - now));
        remaining = alive_now(&remaining);
    }
    remaining
}

/// One comma-joined `1, 2` list for the stop/restart messages below.
fn pid_list(pids: &[u32]) -> String {
    pids.iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// What `canopy daemon stop` prints after its [`DAEMON_STOP_WAIT`] wait: the
/// plain confirmation when the daemon is gone, or — when pids are still
/// alive — a still-shutting-down line (never a failure) that says the pid
/// file was kept.
pub(crate) fn stop_completion_message(still_alive: &[u32]) -> String {
    if still_alive.is_empty() {
        return "Daemon stopped".to_string();
    }
    format!(
        "daemon (PID: {}) is still shutting down after {} seconds; pid file kept",
        pid_list(still_alive),
        DAEMON_STOP_WAIT.as_secs()
    )
}

/// The one line `canopy daemon restart` (and the upgrade stop step) prints
/// instead of starting a new daemon when the old one is still alive at the
/// [`DAEMON_STOP_WAIT`] limit.
pub(crate) fn restart_blocked_message(still_alive: &[u32]) -> String {
    format!(
        "daemon (PID: {}) is still shutting down after {} seconds; not starting a new daemon",
        pid_list(still_alive),
        DAEMON_STOP_WAIT.as_secs()
    )
}
