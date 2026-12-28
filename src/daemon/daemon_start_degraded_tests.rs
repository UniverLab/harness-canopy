//! `start_daemon` with a `degraded` user manager: the unit is started
//! through the manager and the direct spawn never runs. Moved out of
//! `daemon_start.rs` to keep that file under the code-line limit.

use super::*;
use crate::daemon::systemd_probe;
use std::cell::{Cell, RefCell};

/// Records manager invocations; reports the unit start as successful.
struct RecordingRunner {
    calls: RefCell<Vec<String>>,
    opened: Cell<bool>,
}

impl CommandRunner for RecordingRunner {
    fn run(&self, prog: &str, args: &[&str]) -> bool {
        self.calls
            .borrow_mut()
            .push(format!("{prog} {}", args.join(" ")));
        if args.contains(&"start") {
            self.opened.set(true);
        }
        true
    }
    fn run_capture(&self, _prog: &str, _args: &[&str]) -> Option<String> {
        None
    }
}

#[test]
fn degraded_manager_starts_unit_never_spawns() {
    // `systemctl --user is-system-running` prints `degraded` with exit 1.
    let manager_available =
        systemd_probe::is_systemd_available_from(&|| Some("degraded\n".to_string()));
    assert!(manager_available, "degraded must count as a live manager");

    let runner = RecordingRunner {
        calls: RefCell::new(Vec::new()),
        opened: Cell::new(false),
    };
    let spawned = Cell::new(false);
    let port_open = |_: u16| runner.opened.get();
    let spawn = || {
        spawned.set(true);
        Ok(())
    };
    let deps = StartDeps {
        runner: &runner,
        unit_installed: true,
        manager_available,
        port_open: &port_open,
        spawn_direct: &spawn,
        manager_start_prog: "systemctl".to_string(),
        manager_start_args: ["--user", "start", "canopy.service"]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        polls: 5,
        tick: &|| {},
        diagnose: &StartFailureInfo::default,
    };

    let path = start_daemon(7755, StartIntent::Explicit, &deps)
        .expect("degraded manager must start the unit");

    assert_eq!(path, StartPath::Managed);
    assert_eq!(
        runner.calls.borrow().as_slice(),
        ["systemctl --user start canopy.service"],
        "exactly one manager start, nothing else"
    );
    assert!(!spawned.get(), "the direct spawn must never run");
}
