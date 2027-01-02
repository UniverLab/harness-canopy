//! The TUI must end within five seconds when its terminal disappears, both
//! during start-up (the raw-mode / keyboard-enhancement window) and once the
//! main screen is drawn. Each case runs the real binary on its own pty with
//! `SIGHUP` ignored — the hangup alone ends nothing — then closes the master
//! end and requires the process to exit. Without the early watchdog (case A)
//! the main thread spins inside terminal start-up; without the stdin poll
//! check (case B) nothing notices the closed master. Each case uses its own
//! `HOME` and daemon port and never touches the user's state.

#[cfg(unix)]
mod unix {
    use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    /// FR4: the process exits within five seconds of losing its terminal.
    const EXIT_DEADLINE: Duration = Duration::from_secs(5);
    /// Case A closes the master while the TUI is still starting up.
    const STARTUP_CLOSE_AFTER: Duration = Duration::from_millis(300);
    /// Case B may wait this long for the daemon to start and the TUI to
    /// draw; the five-second clock starts only once the master closes.
    const DRAW_TIMEOUT: Duration = Duration::from_secs(60);
    /// What crossterm's `EnterAlternateScreen` writes to the pty.
    const ALT_SCREEN_ON: &[u8] = b"\x1b[?1049h";

    struct Harness {
        child: Child,
        master: Option<OwnedFd>,
        home: tempfile::TempDir,
        port: u16,
    }

    impl Harness {
        fn spawn() -> Self {
            let home = tempfile::TempDir::new().expect("temp HOME for orphan test");
            let canopy_dir = home.path().join(".canopy");
            std::fs::create_dir_all(&canopy_dir).expect("seed canopy dir");
            // A configured setup keeps the binary on the TUI path instead of
            // opening the setup wizard; every other setting takes its default.
            std::fs::write(
                canopy_dir.join("config.toml"),
                "configured_at = \"2026-12-17T00:00:00Z\"\n",
            )
            .expect("seed config.toml");

            let port = free_port();

            let mut master: libc::c_int = -1;
            let mut slave: libc::c_int = -1;
            let rc = unsafe {
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                )
            };
            assert_eq!(rc, 0, "openpty failed");
            let stdout_raw = unsafe { libc::dup(slave) };
            assert!(stdout_raw >= 0, "dup slave for stdout failed");
            let stderr_raw = unsafe { libc::dup(slave) };
            assert!(stderr_raw >= 0, "dup slave for stderr failed");
            // The child must not inherit the master side: an inherited
            // master keeps the pty alive after close_terminal, so the slave
            // never hangs up and the orphan watchdog under test sees a
            // healthy terminal forever. CLOEXEC clears these across exec
            // (the stdio dups below are dup2'd onto 0,1,2 first, which
            // clears the flag on the targets).
            for fd in [master, slave, stdout_raw, stderr_raw] {
                let rc = unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
                assert_eq!(rc, 0, "fcntl FD_CLOEXEC failed");
            }

            let mut cmd = Command::new(env!("CARGO_BIN_EXE_canopy"));
            cmd.stdin(Stdio::from(unsafe { OwnedFd::from_raw_fd(slave) }))
                .stdout(Stdio::from(unsafe { OwnedFd::from_raw_fd(stdout_raw) }))
                .stderr(Stdio::from(unsafe { OwnedFd::from_raw_fd(stderr_raw) }))
                .env("HOME", home.path())
                .env("CANOPY_PORT", port.to_string());
            unsafe {
                cmd.pre_exec(|| {
                    // A real closed window delivers SIGHUP, but the process
                    // must not rely on it: ignore it so only the watchdog's
                    // own terminal checks can end the process.
                    libc::signal(libc::SIGHUP, libc::SIG_IGN);
                    Ok(())
                });
            }
            let child = cmd.spawn().expect("spawn canopy TUI on pty");

            Self {
                child,
                master: Some(unsafe { OwnedFd::from_raw_fd(master) }),
                home,
                port,
            }
        }

        fn master_fd(&self) -> libc::c_int {
            self.master.as_ref().expect("master open").as_raw_fd()
        }

        /// Simulate the terminal window closing: no more output can be read
        /// and the slave side hangs up.
        fn close_terminal(&mut self) {
            self.master.take();
        }

        fn wait_for_alt_screen(&self) {
            let start = Instant::now();
            let mut seen = Vec::new();
            loop {
                let mut pfd = libc::pollfd {
                    fd: self.master_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: single valid pollfd; 500 ms timeout never blocks
                // longer than the draw timeout below enforces.
                let rc = unsafe { libc::poll(&mut pfd, 1, 500) };
                if rc > 0 {
                    let mut buf = [0u8; 4096];
                    let n =
                        unsafe { libc::read(self.master_fd(), buf.as_mut_ptr().cast(), buf.len()) };
                    assert!(
                        n > 0,
                        "pty closed before the main screen drew; output: {}",
                        String::from_utf8_lossy(&seen)
                    );
                    #[allow(clippy::cast_sign_loss)]
                    let n = n as usize;
                    seen.extend_from_slice(&buf[..n]);
                    if seen
                        .windows(ALT_SCREEN_ON.len())
                        .any(|w| w == ALT_SCREEN_ON)
                    {
                        return;
                    }
                }
                assert!(
                    start.elapsed() < DRAW_TIMEOUT,
                    "main screen did not draw within {DRAW_TIMEOUT:?}; tail: {}",
                    String::from_utf8_lossy(&seen[seen.len().saturating_sub(2000)..])
                );
            }
        }

        /// Requires the process to have ended within five seconds of `since`.
        fn wait_exit(&mut self, since: Instant) {
            loop {
                match self.child.try_wait().expect("try_wait on TUI") {
                    Some(status) => {
                        eprintln!("orphan TUI exited after {:?}: {status:?}", since.elapsed());
                        return;
                    }
                    None => assert!(
                        since.elapsed() < EXIT_DEADLINE,
                        "TUI still alive {EXIT_DEADLINE:?} after its terminal closed"
                    ),
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            if self.child.try_wait().map(|s| s.is_none()).unwrap_or(false) {
                unsafe { libc::kill(self.child.id() as libc::pid_t, libc::SIGKILL) };
                let _ = self.child.wait();
            }
            // The TUI auto-starts its own daemon under the temp HOME; stop it
            // so nothing leaks into other tests.
            let _ = Command::new(env!("CARGO_BIN_EXE_canopy"))
                .args(["daemon", "stop"])
                .env("HOME", self.home.path())
                .env("CANOPY_PORT", self.port.to_string())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }

    fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0")
            .expect("bind free port")
            .local_addr()
            .expect("free port addr")
            .port()
    }

    #[test]
    fn orphan_tui_exits_when_terminal_closes_during_startup() {
        let mut harness = Harness::spawn();
        std::thread::sleep(STARTUP_CLOSE_AFTER);
        assert!(
            harness.child.try_wait().expect("try_wait").is_none(),
            "TUI exited before its terminal closed"
        );
        let closed = Instant::now();
        harness.close_terminal();
        harness.wait_exit(closed);
    }

    #[test]
    fn orphan_tui_exits_when_terminal_closes_with_main_screen_drawn() {
        let mut harness = Harness::spawn();
        harness.wait_for_alt_screen();
        let closed = Instant::now();
        harness.close_terminal();
        harness.wait_exit(closed);
    }
}
