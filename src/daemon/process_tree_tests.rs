//! Tests for per-node subreaper process-tree cleanup.
//!
//! Uses only `sh`/`sleep` stub processes and temp directories; never touches
//! `~/.canopy`.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use tempfile::tempdir;

use super::*;

#[cfg(target_os = "linux")]
struct KillGuard(std::process::Child);

#[cfg(target_os = "linux")]
impl Drop for KillGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(target_os = "linux")]
fn wait_for_pid_file(path: &Path) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(content) = fs::read_to_string(path) {
            if let Ok(pid) = content.trim().parse::<u32>() {
                return pid;
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for pid file {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(target_os = "linux")]
fn wait_until_pid_gone(pid: u32, max_wait: Duration) -> bool {
    let deadline = Instant::now() + max_wait;
    loop {
        if crate::daemon::process_wait::pid_is_gone(pid) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(target_os = "linux")]
fn sh_command(script: &str) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new("sh");
    cmd.arg("-c").arg(script);
    cmd.process_group(0);
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    cmd
}

#[cfg(target_os = "linux")]
fn spawn_unrelated_sleeper() -> KillGuard {
    let child = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .expect("spawn unrelated sleeper");
    KillGuard(child)
}

#[cfg(target_os = "linux")]
#[test]
fn stat_parser_handles_parens_and_spaces_and_matches_proc_self() {
    let synthetic =
        "1234 (weird (comm) name) S 42 99 100 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 777654 0 0";
    let parsed = crate::daemon::process_wait::stat_state_ppid_pgrp_start(synthetic);
    assert_eq!(parsed, Some(('S', 42, 99, 777654)));

    let self_stat = fs::read_to_string("/proc/self/stat").expect("read /proc/self/stat");
    let (state, ppid, pgrp, start) =
        crate::daemon::process_wait::stat_state_ppid_pgrp_start(&self_stat)
            .expect("parse /proc/self/stat");
    assert!(matches!(state, 'R' | 'S' | 'D' | 'T' | 't'));
    assert!(ppid > 0);
    assert!(pgrp > 0);
    assert!(start > 0);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn term_ignoring_child_is_killed_after_grace_and_unrelated_survives() {
    let dir = tempdir().unwrap();
    let pid_file = dir.path().join("child.pid");
    let unrelated = spawn_unrelated_sleeper();
    let unrelated_pid = unrelated.0.id();

    let script = format!(
        "(trap '' TERM; echo $$ > '{}'; exec sleep 60) & wait",
        pid_file.display()
    );
    let mut sub = spawn_with_subreaper(&mut sh_command(&script)).expect("spawn subreaper");
    let child_pid = wait_for_pid_file(&pid_file);

    // Give the trap-ignoring grandchild a moment to settle under the shim.
    tokio::time::sleep(Duration::from_millis(150)).await;

    let start = Instant::now();
    sub.cleanup_and_reap(NODE_KILL_GRACE).await;
    let elapsed = start.elapsed();

    assert!(
        elapsed >= Duration::from_millis(2700),
        "SIGTERM-ignoring child must receive the grace before SIGKILL (elapsed={elapsed:?})"
    );
    assert!(
        elapsed < Duration::from_secs(6),
        "cleanup must finish promptly after SIGKILL (elapsed={elapsed:?})"
    );
    assert!(
        wait_until_pid_gone(child_pid, Duration::from_secs(1)),
        "SIGTERM-ignoring child pid {child_pid} must be gone after cleanup"
    );
    assert!(
        !crate::daemon::process_wait::pid_is_gone(unrelated_pid),
        "unrelated process pid {unrelated_pid} must survive"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn setsid_double_fork_grandchild_is_gone_on_fast_exit() {
    let dir = tempdir().unwrap();
    let pid_file = dir.path().join("orphan.pid");
    let unrelated = spawn_unrelated_sleeper();
    let unrelated_pid = unrelated.0.id();

    // Launch a grandchild in a new session via setsid inside a double fork,
    // then exit immediately while the grandchild stays alive.
    let script = format!(
        "(setsid sh -c 'echo $$ > \"{}\"; exec sleep 60' </dev/null >/dev/null 2>&1 &); exit 0",
        pid_file.display()
    );
    let mut sub = spawn_with_subreaper(&mut sh_command(&script)).expect("spawn subreaper");
    let status = sub.wait().await.expect("wait fast exit");
    assert!(status.success());

    let orphan_pid = wait_for_pid_file(&pid_file);
    assert!(
        !crate::daemon::process_wait::pid_is_gone(orphan_pid),
        "orphan must still be alive before cleanup"
    );

    sub.cleanup_and_reap(NODE_KILL_GRACE).await;

    assert!(
        wait_until_pid_gone(orphan_pid, Duration::from_secs(1)),
        "setsid orphan pid {orphan_pid} must be gone after normal completion cleanup"
    );
    assert!(
        !crate::daemon::process_wait::pid_is_gone(unrelated_pid),
        "unrelated process pid {unrelated_pid} must survive"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn setsid_grandchild_is_gone_on_timeout() {
    let dir = tempdir().unwrap();
    let pid_file = dir.path().join("timeout_orphan.pid");
    let unrelated = spawn_unrelated_sleeper();
    let unrelated_pid = unrelated.0.id();

    let script = format!(
        "setsid sh -c 'echo $$ > \"{}\"; exec sleep 60' </dev/null >/dev/null 2>&1 & sleep 60",
        pid_file.display()
    );
    let mut sub = spawn_with_subreaper(&mut sh_command(&script)).expect("spawn subreaper");
    let orphan_pid = wait_for_pid_file(&pid_file);

    let timed_out = tokio::time::timeout(Duration::from_millis(200), sub.wait())
        .await
        .is_err();
    assert!(timed_out, "expected node wait to time out");

    sub.cleanup_and_reap(NODE_KILL_GRACE).await;

    assert!(
        wait_until_pid_gone(orphan_pid, Duration::from_secs(1)),
        "setsid orphan pid {orphan_pid} must be gone after timeout cleanup"
    );
    assert!(
        !crate::daemon::process_wait::pid_is_gone(unrelated_pid),
        "unrelated process pid {unrelated_pid} must survive"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn setsid_grandchild_is_gone_on_interrupt() {
    let dir = tempdir().unwrap();
    let pid_file = dir.path().join("interrupt_orphan.pid");
    let unrelated = spawn_unrelated_sleeper();
    let unrelated_pid = unrelated.0.id();

    let script = format!(
        "setsid sh -c 'echo $$ > \"{}\"; exec sleep 60' </dev/null >/dev/null 2>&1 & sleep 60",
        pid_file.display()
    );
    let mut sub = spawn_with_subreaper(&mut sh_command(&script)).expect("spawn subreaper");
    let shim_pid = sub.id().expect("shim pid");
    let orphan_pid = wait_for_pid_file(&pid_file);

    // Simulate interrupt_run / terminate_run_row calling the blocking killer.
    let task = tokio::task::spawn_blocking(move || {
        terminate_process_tree_blocking(shim_pid, NODE_KILL_GRACE);
    });
    task.await.expect("blocking terminate");
    sub.cleanup_and_reap(NODE_KILL_GRACE).await;

    assert!(
        wait_until_pid_gone(orphan_pid, Duration::from_secs(1)),
        "setsid orphan pid {orphan_pid} must be gone after interrupt"
    );
    assert!(
        !crate::daemon::process_wait::pid_is_gone(unrelated_pid),
        "unrelated process pid {unrelated_pid} must survive"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn fast_exit_with_no_descendants_costs_no_extra_wait() {
    let mut sub = spawn_with_subreaper(&mut sh_command("exit 0")).expect("spawn subreaper");
    let status = sub.wait().await.expect("wait fast exit");
    assert!(status.success());

    let start = Instant::now();
    sub.cleanup_and_reap(NODE_KILL_GRACE).await;
    let elapsed = start.elapsed();

    assert!(
        elapsed < Duration::from_millis(500),
        "node with no descendants must finish immediately (elapsed={elapsed:?})"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn nonexistent_executable_returns_not_found_without_deadlock() {
    let mut cmd = tokio::process::Command::new("/nonexistent/canopy-missing-binary-xyz");
    let err = spawn_with_subreaper(&mut cmd)
        .err()
        .expect("missing binary must fail");
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn bad_shebang_returns_not_found_without_deadlock() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    let script = dir.path().join("bad.sh");
    fs::write(&script, "#!/nonexistent/canopy-missing-interp\necho hi\n").unwrap();
    let mut perms = fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&script, perms).unwrap();

    let mut cmd = tokio::process::Command::new(&script);
    let err = spawn_with_subreaper(&mut cmd)
        .err()
        .expect("script with missing interpreter must fail without deadlocking");
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn relative_executable_in_current_dir_and_custom_path_spawn() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    let script = dir.path().join("tool.sh");
    fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
    let mut perms = fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&script, perms).unwrap();

    // Relative path resolved against `cmd.current_dir`, not the daemon cwd.
    let mut rel_cmd = tokio::process::Command::new("./tool.sh");
    rel_cmd.current_dir(dir.path());
    let mut rel_sub = spawn_with_subreaper(&mut rel_cmd).expect("relative path in current_dir");
    assert!(rel_sub.wait().await.expect("wait relative").success());
    rel_sub.cleanup_and_reap(NODE_KILL_GRACE).await;

    // Bare name resolved against the command's overridden PATH env var.
    let mut path_cmd = tokio::process::Command::new("tool.sh");
    path_cmd.env("PATH", dir.path());
    let mut path_sub = spawn_with_subreaper(&mut path_cmd).expect("bare name in custom PATH");
    assert!(path_sub.wait().await.expect("wait custom path").success());
    path_sub.cleanup_and_reap(NODE_KILL_GRACE).await;
}
