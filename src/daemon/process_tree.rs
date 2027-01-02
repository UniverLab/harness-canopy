//! Per-node process-tree lifecycle and termination.
//!
//! On Linux, graph node commands are spawned inside a tiny
//! `PR_SET_CHILD_SUBREAPER` shim process so that even a fast-exiting child
//! that double-forked or called `setsid` stays reparented to the node's own
//! shim until cleanup finishes. Descendants are discovered by `/proc`
//! ancestry (BFS from the shim or root pid) and terminated with `SIGTERM`,
//! then `SIGKILL` after [`NODE_KILL_GRACE`] for survivors.
//!
//! On non-Linux Unix targets this falls back to `killpg` on the node's
//! process group.

#[cfg(target_os = "linux")]
use std::collections::{HashMap, VecDeque};
#[cfg(target_os = "linux")]
use std::fs::File;
use std::io;
#[cfg(target_os = "linux")]
use std::io::Read;
#[cfg(target_os = "linux")]
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

/// Grace period between `SIGTERM` and `SIGKILL` when ending a node's
/// process tree.
pub(crate) const NODE_KILL_GRACE: Duration = Duration::from_secs(3);

/// Poll interval while waiting for `SIGTERM`ed processes to exit.
#[cfg(target_os = "linux")]
const TERM_POLL: Duration = Duration::from_millis(50);

/// Poll interval while waiting for `SIGKILL`ed survivors to disappear.
#[cfg(target_os = "linux")]
const KILL_POLL: Duration = Duration::from_millis(25);

/// Upper bound on waiting for `SIGKILL`ed survivors to disappear.
#[cfg(target_os = "linux")]
const KILL_WAIT_CAP: Duration = Duration::from_secs(1);

/// Active subreaper shims keyed by shim PID -> write end of the `done` pipe.
/// Dropping the `File` sends EOF to the shim's `done_rd`, letting it exit.
#[cfg(target_os = "linux")]
static SUBREAPERS: LazyLock<Mutex<HashMap<u32, File>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// A spawned node process wrapped in a per-node subreaper shim (on Linux).
///
/// Always call [`Self::cleanup_and_reap`] before reporting the node finished.
/// If dropped without calling it, `Drop` spawns a background tree-kill and
/// releases the shim so no orphan outlives the handle.
pub(crate) struct SubreaperChild {
    pub(crate) child: tokio::process::Child,
    #[cfg(target_os = "linux")]
    shim_pid: Option<u32>,
    #[cfg(target_os = "linux")]
    status_rx: Option<File>,
    finished: bool,
}

impl SubreaperChild {
    /// The PID recorded for this node run (the subreaper shim PID on Linux,
    /// or the direct child PID elsewhere).
    pub(crate) fn id(&self) -> Option<u32> {
        self.child.id()
    }

    /// Wait for the wrapped node process (the grandchild on Linux) to exit.
    pub(crate) async fn wait(&mut self) -> io::Result<std::process::ExitStatus> {
        #[cfg(target_os = "linux")]
        {
            if let Some(status_rx) = self.status_rx.take() {
                return read_exit_status(status_rx).await;
            }
        }
        self.child.wait().await
    }

    /// Terminate any surviving descendants (SIGTERM -> `grace` -> SIGKILL),
    /// release the subreaper shim, and reap the shim process. Returns
    /// immediately with no wait when no descendants are alive.
    pub(crate) async fn cleanup_and_reap(&mut self, grace: Duration) {
        if self.finished {
            return;
        }
        self.finished = true;
        if let Some(pid) = self.id() {
            terminate_process_tree(pid, grace).await;
        }
        #[cfg(target_os = "linux")]
        {
            if let Some(pid) = self.shim_pid {
                finish_subreaper(pid);
            }
            let _ = self.child.wait().await;
        }
    }
}

impl Drop for SubreaperChild {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        #[cfg(target_os = "linux")]
        let pid = self.shim_pid.or_else(|| self.child.id());
        #[cfg(not(target_os = "linux"))]
        let pid = self.child.id();

        let Some(pid) = pid else {
            return;
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                terminate_process_tree(pid, NODE_KILL_GRACE).await;
            });
        } else {
            std::thread::spawn(move || {
                terminate_process_tree_blocking(pid, NODE_KILL_GRACE);
            });
        }
    }
}

/// Spawn `cmd` under a per-node `PR_SET_CHILD_SUBREAPER` shim on Linux.
///
/// The shim holds no stdio pipes (it closes all fds except its private
/// status/done pipes via `close_range`), ignores `TERM`/`INT`/`HUP`, waits
/// for the exec'd node process, writes its 4-byte raw wait status to
/// `status_wr`, closes `status_wr`, then blocks until `done_rd` hits EOF
/// before exiting with code 0.
#[cfg(target_os = "linux")]
pub(crate) fn spawn_with_subreaper(
    cmd: &mut tokio::process::Command,
) -> io::Result<SubreaperChild> {
    use std::os::unix::io::IntoRawFd;

    precheck_executable(cmd.as_std())?;

    let (status_rd, status_wr) = create_cloexec_pipe()?;
    let (done_rd, done_wr) = create_cloexec_pipe()?;
    let status_wr_fd = status_wr.into_raw_fd();
    let done_rd_fd = done_rd.into_raw_fd();

    cmd.kill_on_drop(false);
    // SAFETY: `pre_exec` runs after fork in the shim process before exec.
    // The closure calls only async-signal-safe libc functions and syscalls
    // (`prctl`, `fork`, `syscall(SYS_close_range)`, `signal`, `waitpid`,
    // `write`, `read`, `close`, `_exit`).
    unsafe {
        cmd.pre_exec(move || run_subreaper_pre_exec(status_wr_fd, done_rd_fd));
    }

    let spawn_result = cmd.spawn();

    // Parent always closes its copies of the shim-only ends.
    unsafe {
        libc::close(status_wr_fd);
        libc::close(done_rd_fd);
    }

    let child = spawn_result?;
    let shim_pid = child.id();
    if let Some(pid) = shim_pid {
        if let Ok(mut map) = SUBREAPERS.lock() {
            map.insert(pid, done_wr);
        }
    }

    Ok(SubreaperChild {
        child,
        shim_pid,
        status_rx: Some(status_rd),
        finished: false,
    })
}

/// Non-Linux fallback: spawn the command directly without a subreaper shim.
#[cfg(not(target_os = "linux"))]
pub(crate) fn spawn_with_subreaper(
    cmd: &mut tokio::process::Command,
) -> io::Result<SubreaperChild> {
    cmd.kill_on_drop(false);
    let child = cmd.spawn()?;
    Ok(SubreaperChild {
        child,
        finished: false,
    })
}

/// Release a subreaper shim by dropping its `done_tx` pipe write end.
#[cfg(target_os = "linux")]
pub(crate) fn finish_subreaper(pid: u32) {
    let removed = SUBREAPERS.lock().ok().and_then(|mut map| map.remove(&pid));
    drop(removed);
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn finish_subreaper(_pid: u32) {}

#[cfg(target_os = "linux")]
fn is_subreaper(pid: u32) -> bool {
    SUBREAPERS
        .lock()
        .map(|map| map.contains_key(&pid))
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn create_cloexec_pipe() -> io::Result<(File, File)> {
    use std::os::unix::io::FromRawFd;

    let mut fds = [0 as libc::c_int; 2];
    let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    let read_end = unsafe { File::from_raw_fd(fds[0]) };
    let write_end = unsafe { File::from_raw_fd(fds[1]) };
    Ok((read_end, write_end))
}

/// Check that the command's program resolves to an executable file (and any
/// `#!` interpreter exists and is executable) before spawning the shim. This
/// avoids the deadlock where Rust's `Command::spawn` waits for the shim after
/// the grandchild fails `execvp` (before the parent has dropped `done_wr`).
#[cfg(target_os = "linux")]
fn precheck_executable(cmd: &std::process::Command) -> io::Result<()> {
    use std::path::{Path, PathBuf};

    let program = cmd.get_program();
    let cwd = cmd.get_current_dir();
    let path = Path::new(program);
    if path.components().count() > 1 || path.is_absolute() {
        let resolved = if path.is_relative() {
            cwd.map_or_else(|| path.to_path_buf(), |dir| dir.join(path))
        } else {
            path.to_path_buf()
        };
        return check_exec_path(&resolved, cwd, 0);
    }
    let path_env = match cmd
        .get_envs()
        .find(|(key, _)| *key == std::ffi::OsStr::new("PATH"))
    {
        Some((_, Some(val))) => Some(val.to_os_string()),
        Some((_, None)) => None,
        None => std::env::var_os("PATH"),
    };
    if let Some(paths) = path_env {
        let mut saw_permission_denied = false;
        for dir in std::env::split_paths(&paths) {
            let candidate = if dir.as_os_str().is_empty() {
                cwd.map_or_else(|| PathBuf::from(program), |base| base.join(program))
            } else {
                dir.join(program)
            };
            match check_exec_path(&candidate, cwd, 0) {
                Ok(()) => return Ok(()),
                Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                    saw_permission_denied = true;
                }
                Err(_) => {}
            }
        }
        if saw_permission_denied {
            return Err(io::Error::from_raw_os_error(libc::EACCES));
        }
    }
    Err(io::Error::from_raw_os_error(libc::ENOENT))
}

#[cfg(target_os = "linux")]
fn check_exec_path(
    path: &std::path::Path,
    cwd: Option<&std::path::Path>,
    depth: u8,
) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    if depth > 4 {
        return Err(io::Error::from_raw_os_error(libc::ELOOP));
    }
    let meta = std::fs::metadata(path)?;
    if meta.is_dir() {
        return Err(io::Error::from_raw_os_error(libc::EACCES));
    }
    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
    let rc = unsafe { libc::access(c_path.as_ptr(), libc::X_OK) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    check_shebang(path, cwd, depth)
}

#[cfg(target_os = "linux")]
fn check_shebang(
    path: &std::path::Path,
    cwd: Option<&std::path::Path>,
    depth: u8,
) -> io::Result<()> {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    let Ok(mut file) = File::open(path) else {
        // Execute-only binaries cannot be opened for reading but can still exec.
        return Ok(());
    };
    let mut buf = [0u8; 256];
    let Ok(n) = file.read(&mut buf) else {
        return Ok(());
    };
    let header = &buf[..n];
    if !header.starts_with(b"#!") {
        return Ok(());
    }
    let line = header[2..].split(|&b| b == b'\n').next().unwrap_or(&[]);
    let trimmed = match line.iter().position(|&b| b != b' ' && b != b'\t') {
        Some(idx) => &line[idx..],
        None => return Err(io::Error::from_raw_os_error(libc::ENOEXEC)),
    };
    let interp_bytes = trimmed
        .split(|&b| b == b' ' || b == b'\t' || b == b'\r')
        .next()
        .unwrap_or(&[]);
    if interp_bytes.is_empty() {
        return Err(io::Error::from_raw_os_error(libc::ENOEXEC));
    }
    let interp = Path::new(OsStr::from_bytes(interp_bytes));
    let resolved = if interp.is_relative() {
        cwd.map_or_else(|| interp.to_path_buf(), |dir| dir.join(interp))
    } else {
        interp.to_path_buf()
    };
    check_exec_path(&resolved, cwd, depth + 1)
}

/// Runs inside the direct child (the shim) before `exec`. Forks once: the
/// grandchild returns `Ok(())` to proceed with `exec`, while the shim
/// becomes the subreaper and never returns.
#[cfg(target_os = "linux")]
unsafe fn run_subreaper_pre_exec(
    status_wr_fd: libc::c_int,
    done_rd_fd: libc::c_int,
) -> io::Result<()> {
    if libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) != 0 {
        return Err(io::Error::last_os_error());
    }
    let grandchild = libc::fork();
    if grandchild < 0 {
        return Err(io::Error::last_os_error());
    }
    if grandchild == 0 {
        libc::close(status_wr_fd);
        libc::close(done_rd_fd);
        return Ok(());
    }
    run_shim_loop(grandchild, status_wr_fd, done_rd_fd);
}

#[cfg(target_os = "linux")]
unsafe fn run_shim_loop(
    grandchild: libc::pid_t,
    status_wr_fd: libc::c_int,
    done_rd_fd: libc::c_int,
) -> ! {
    close_all_except(status_wr_fd, done_rd_fd);
    libc::signal(libc::SIGTERM, libc::SIG_IGN);
    libc::signal(libc::SIGINT, libc::SIG_IGN);
    libc::signal(libc::SIGHUP, libc::SIG_IGN);

    let mut status: libc::c_int = 0;
    loop {
        let waited = libc::waitpid(grandchild, &mut status, 0);
        if waited >= 0 {
            break;
        }
        if *libc::__errno_location() != libc::EINTR {
            break;
        }
    }

    let bytes = status.to_ne_bytes();
    write_all_fd(status_wr_fd, &bytes);
    libc::close(status_wr_fd);
    drain_fd_eof(done_rd_fd);
    libc::close(done_rd_fd);
    libc::_exit(0);
}

#[cfg(target_os = "linux")]
unsafe fn close_all_except(fd_a: libc::c_int, fd_b: libc::c_int) {
    let lo = fd_a.min(fd_b) as u32;
    let hi = fd_a.max(fd_b) as u32;
    if lo > 0 {
        libc::syscall(libc::SYS_close_range, 0u32, lo - 1, 0u32);
    }
    if hi > lo + 1 {
        libc::syscall(libc::SYS_close_range, lo + 1, hi - 1, 0u32);
    }
    libc::syscall(libc::SYS_close_range, hi + 1, u32::MAX, 0u32);
}

#[cfg(target_os = "linux")]
unsafe fn write_all_fd(fd: libc::c_int, mut buf: &[u8]) {
    while !buf.is_empty() {
        let written = libc::write(fd, buf.as_ptr().cast(), buf.len());
        if written > 0 {
            buf = &buf[written as usize..];
        } else if written < 0 && *libc::__errno_location() == libc::EINTR {
            continue;
        } else {
            break;
        }
    }
}

#[cfg(target_os = "linux")]
unsafe fn drain_fd_eof(fd: libc::c_int) {
    let mut buf = [0u8; 16];
    loop {
        let n = libc::read(fd, buf.as_mut_ptr().cast(), buf.len());
        if n == 0 {
            break;
        }
        if n < 0 && *libc::__errno_location() != libc::EINTR {
            break;
        }
    }
}

#[cfg(target_os = "linux")]
async fn read_exit_status(mut status_rx: File) -> io::Result<std::process::ExitStatus> {
    use std::os::unix::process::ExitStatusExt;

    let raw = tokio::task::spawn_blocking(move || {
        let mut buf = [0u8; 4];
        status_rx.read_exact(&mut buf)?;
        Ok::<i32, io::Error>(i32::from_ne_bytes(buf))
    })
    .await
    .map_err(|e| io::Error::other(e.to_string()))??;

    Ok(std::process::ExitStatus::from_raw(raw))
}

/// Discover all live (non-zombie) descendants of `root` by scanning
/// `/proc/*/stat` and doing a BFS over `(pid, ppid)`. Skips `root` itself,
/// pid `<= 1`, and the current process. Returns `(pid, starttime)` pairs.
#[cfg(target_os = "linux")]
pub(crate) fn collect_descendants(root: u32) -> Vec<(u32, u64)> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut children_by_ppid: HashMap<u32, Vec<(u32, u64)>> = HashMap::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let Some((state, ppid, _pgrp, start)) =
            crate::daemon::process_wait::stat_state_ppid_pgrp_start(&stat)
        else {
            continue;
        };
        if state == 'Z' {
            continue;
        }
        children_by_ppid.entry(ppid).or_default().push((pid, start));
    }
    let self_pid = std::process::id();
    let mut result = Vec::new();
    let mut queue = VecDeque::from([root]);
    while let Some(parent) = queue.pop_front() {
        let Some(children) = children_by_ppid.get(&parent) else {
            continue;
        };
        for &(pid, start) in children {
            if pid <= 1 || pid == root || pid == self_pid {
                continue;
            }
            result.push((pid, start));
            queue.push_back(pid);
        }
    }
    result
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn collect_descendants(_root: u32) -> Vec<(u32, u64)> {
    Vec::new()
}

#[cfg(target_os = "linux")]
fn pid_start_if_alive(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (state, _ppid, _pgrp, start) =
        crate::daemon::process_wait::stat_state_ppid_pgrp_start(&stat)?;
    (state != 'Z').then_some(start)
}

#[cfg(target_os = "linux")]
fn pid_alive_with_start(pid: u32, expected_start: u64) -> bool {
    if crate::daemon::process_wait::pid_is_gone(pid) {
        return false;
    }
    pid_start_if_alive(pid) == Some(expected_start)
}

#[cfg(target_os = "linux")]
fn send_sig_if_same(pid: u32, expected_start: u64, sig: libc::c_int) {
    if pid <= 1 || pid == std::process::id() {
        return;
    }
    if pid_alive_with_start(pid, expected_start) {
        // SAFETY: `pid` was just verified live with matching start time.
        unsafe {
            libc::kill(pid as libc::pid_t, sig);
        }
    }
}

#[cfg(target_os = "linux")]
fn collect_initial_targets(roots: &[u32]) -> HashMap<u32, u64> {
    let self_pid = std::process::id();
    let mut targets = HashMap::new();
    for &root in roots {
        if root <= 1 || root == self_pid {
            continue;
        }
        for (pid, start) in collect_descendants(root) {
            targets.insert(pid, start);
        }
        if !is_subreaper(root) {
            if let Some(start) = pid_start_if_alive(root) {
                targets.insert(root, start);
            }
        }
    }
    targets
}

#[cfg(target_os = "linux")]
fn scan_and_term_new(roots: &[u32], targets: &mut HashMap<u32, u64>) {
    for &root in roots {
        for (pid, start) in collect_descendants(root) {
            if targets.insert(pid, start) != Some(start) {
                send_sig_if_same(pid, start, libc::SIGTERM);
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn retain_alive(targets: &mut HashMap<u32, u64>) {
    targets.retain(|&pid, &mut start| pid_alive_with_start(pid, start));
}

#[cfg(target_os = "linux")]
fn kill_and_finish_roots(roots: &[u32], targets: &mut HashMap<u32, u64>) {
    for (&pid, &start) in targets.iter() {
        send_sig_if_same(pid, start, libc::SIGKILL);
    }
    let kill_deadline = std::time::Instant::now() + KILL_WAIT_CAP;
    loop {
        retain_alive(targets);
        if targets.is_empty() || std::time::Instant::now() >= kill_deadline {
            break;
        }
        let remain = kill_deadline.saturating_duration_since(std::time::Instant::now());
        std::thread::sleep(std::cmp::min(KILL_POLL, remain));
    }
    for &root in roots {
        finish_subreaper(root);
    }
}

/// Terminate every descendant (and non-subreaper root) of `root`.
/// Returns immediately with no wait when nothing is alive.
pub(crate) async fn terminate_process_tree(root: u32, grace: Duration) {
    terminate_process_trees(&[root], grace).await;
}

/// Blocking twin of [`terminate_process_tree`].
pub(crate) fn terminate_process_tree_blocking(root: u32, grace: Duration) {
    terminate_process_trees_blocking(&[root], grace);
}

/// Terminate every descendant (and non-subreaper root) of all `roots`,
/// sharing a single `grace` period across the batch.
pub(crate) async fn terminate_process_trees(roots: &[u32], grace: Duration) {
    #[cfg(target_os = "linux")]
    {
        let mut targets = collect_initial_targets(roots);
        if targets.is_empty() {
            for &root in roots {
                finish_subreaper(root);
            }
            return;
        }
        for (&pid, &start) in &targets {
            send_sig_if_same(pid, start, libc::SIGTERM);
        }
        let deadline = tokio::time::Instant::now() + grace;
        loop {
            scan_and_term_new(roots, &mut targets);
            retain_alive(&mut targets);
            if targets.is_empty() {
                for &root in roots {
                    finish_subreaper(root);
                }
                return;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            tokio::time::sleep(std::cmp::min(TERM_POLL, deadline - now)).await;
        }
        for (&pid, &start) in &targets {
            send_sig_if_same(pid, start, libc::SIGKILL);
        }
        let kill_deadline = tokio::time::Instant::now() + KILL_WAIT_CAP;
        loop {
            retain_alive(&mut targets);
            if targets.is_empty() || tokio::time::Instant::now() >= kill_deadline {
                break;
            }
            let now = tokio::time::Instant::now();
            tokio::time::sleep(std::cmp::min(KILL_POLL, kill_deadline - now)).await;
        }
        for &root in roots {
            finish_subreaper(root);
        }
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        use crate::daemon::process::{process_group_is_gone, send_signal_to_group};
        for &root in roots {
            let _ = send_signal_to_group(root as i32, libc::SIGTERM);
        }
        let deadline = tokio::time::Instant::now() + grace;
        loop {
            if roots.iter().all(|&r| process_group_is_gone(r)) {
                return;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            tokio::time::sleep(std::cmp::min(Duration::from_millis(50), deadline - now)).await;
        }
        for &root in roots {
            let _ = send_signal_to_group(root as i32, libc::SIGKILL);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (roots, grace);
    }
}

/// Blocking twin of [`terminate_process_trees`].
pub(crate) fn terminate_process_trees_blocking(roots: &[u32], grace: Duration) {
    #[cfg(target_os = "linux")]
    {
        let mut targets = collect_initial_targets(roots);
        if targets.is_empty() {
            for &root in roots {
                finish_subreaper(root);
            }
            return;
        }
        for (&pid, &start) in &targets {
            send_sig_if_same(pid, start, libc::SIGTERM);
        }
        let deadline = std::time::Instant::now() + grace;
        loop {
            scan_and_term_new(roots, &mut targets);
            retain_alive(&mut targets);
            if targets.is_empty() {
                for &root in roots {
                    finish_subreaper(root);
                }
                return;
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                break;
            }
            std::thread::sleep(std::cmp::min(TERM_POLL, deadline - now));
        }
        kill_and_finish_roots(roots, &mut targets);
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        use crate::daemon::process::{process_group_is_gone, send_signal_to_group};
        for &root in roots {
            let _ = send_signal_to_group(root as i32, libc::SIGTERM);
        }
        let deadline = std::time::Instant::now() + grace;
        loop {
            if roots.iter().all(|&r| process_group_is_gone(r)) {
                return;
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                break;
            }
            std::thread::sleep(std::cmp::min(Duration::from_millis(50), deadline - now));
        }
        for &root in roots {
            let _ = send_signal_to_group(root as i32, libc::SIGKILL);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (roots, grace);
    }
}

#[cfg(test)]
#[path = "process_tree_tests.rs"]
mod tests;
