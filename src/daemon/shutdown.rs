use anyhow::Result;
use std::sync::Arc;

use crate::daemon::port_holder::serve_bind_error;
use crate::db::Database;

/// Binds, logs the listening address, and serves until the shutdown signal
/// cancels `ct`. A stranger holding the port is named, never cleared.
pub(crate) async fn bind_and_serve(
    router: axum::Router,
    port: u16,
    ct: tokio_util::sync::CancellationToken,
    sessions: &crate::sessions::ws::SessionsState,
) -> Result<()> {
    let bind_addr = format!("127.0.0.1:{port}");

    // F-13: never clear the port — `daemon start` quotes the ERROR line as
    // the fatal line. `serve_bind_error` logs it and maps other errors.
    let tcp_listener = tokio::net::TcpListener::bind(&bind_addr)
        .await
        .map_err(|e| serve_bind_error(port, e, crate::daemon::process::resolve_port_pid(port)))?;

    tracing::info!(
        "Streamable HTTP MCP server listening on http://{}/mcp",
        bind_addr
    );

    let hub = sessions.hub.clone();
    let shutdown = {
        let ct = ct.clone();
        async move {
            await_shutdown(shutdown_signal(), &hub, &ct).await;
        }
    };
    serve_with_connection_grace(
        tcp_listener,
        router,
        shutdown,
        crate::daemon::process::SHUTDOWN_CONNECTION_GRACE,
    )
    .await
}

/// Serve `router` until `shutdown` fires, then bound the connection drain:
/// connections still open `connection_grace` after the signal are dropped
/// (the serve future is released) so no client can hold the daemon alive.
/// Without the bound, `with_graceful_shutdown` alone waits for open
/// connections — including idle keep-alive ones — with no limit.
pub(crate) async fn serve_with_connection_grace<F>(
    listener: tokio::net::TcpListener,
    router: axum::Router,
    shutdown: F,
    connection_grace: std::time::Duration,
) -> Result<()>
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    let fired = Arc::new(tokio::sync::Notify::new());
    let fired_by_signal = Arc::clone(&fired);
    // `with_graceful_shutdown` is only `IntoFuture`, so drive it from an
    // `async` block (a real future) the `select!` can poll.
    let mut serve = Box::pin(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                shutdown.await;
                fired_by_signal.notify_waiters();
            })
            .await
    });
    tokio::select! {
        result = &mut serve => {
            result?;
        }
        () = async {
            fired.notified().await;
            tokio::time::sleep(connection_grace).await;
        } => {
            tracing::warn!(
                "connections still open {}s after the shutdown signal; dropping them",
                connection_grace.as_secs()
            );
        }
    }
    Ok(())
}

/// Bound on waiting for session CLIs to exit after sending them `SIGHUP`
/// at daemon stop. Survivors past this grace are killed.
pub(crate) const SESSION_SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_secs(3);

/// The stop sequence at the signal edge: mark the hub as shutting down,
/// run one final live-conversation sync while session CLIs are still alive,
/// send `SIGHUP` to every session child and wait up to
/// [`SESSION_SHUTDOWN_GRACE`] (killing survivors), then cancel the serve
/// loop. Setting the flag first is what keeps the PTY children that die
/// during the drain from finishing their rows, so the next start resumes
/// them. `signal` is a parameter so a test can drive the order with a stub
/// instead of a real SIGTERM.
pub(crate) async fn await_shutdown<F>(
    signal: F,
    hub: &crate::sessions::SessionHub,
    ct: &tokio_util::sync::CancellationToken,
) where
    F: std::future::Future<Output = ()>,
{
    signal.await;
    hub.set_shutting_down();
    tracing::info!("Shutdown signal received");
    let hub_for_stop = hub.clone();
    let _ = tokio::task::spawn_blocking(move || {
        crate::sessions::live_conversation_sync::sync_live_conversation_ids(hub_for_stop.db());
        crate::sessions::hub::shutdown_sessions_with_grace(&hub_for_stop, SESSION_SHUTDOWN_GRACE);
    })
    .await;
    ct.cancel();
}

async fn shutdown_signal() {
    let ctrl_c = tokio::signal::ctrl_c();

    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm =
            signal(SignalKind::terminate()).expect("failed to install SIGTERM handler");

        tokio::select! {
            _ = ctrl_c => {},
            _ = sigterm.recv() => {},
        }
    }

    #[cfg(not(unix))]
    {
        ctrl_c.await.ok();
    }
}

/// Terminate every graph node run's process on the machine (B12), so a
/// graceful daemon shutdown never leaves a `mimo run`/check process behind
/// the way an abandoned timeout used to. Correct only because it is called
/// exactly once, at daemon shutdown, from the sole process that ever holds
/// the daemon lock — at that
/// point every `Running` node run in the database genuinely is this
/// process's own, so scanning all of them needs no ownership filter. Any
/// caller without that guarantee (a bridge, an embedded stdio server, a CLI
/// subcommand) must never call this; see the module-level invariant that
/// only the daemon lifecycle process may act on graphs globally.
/// Callers reach this through the daemon's HTTP entry point.
/// `SIGTERM`s every process up front, then polls until all are gone or the
/// shared [`KILL_GRACE`](crate::daemon::process::KILL_GRACE) elapses, and
/// only then `SIGKILL`s the survivors — awaited inline (unlike the detached
/// [`terminate_process_group_async`](crate::daemon::process::terminate_process_group_async)
/// used elsewhere) because the daemon process is about to exit, so a
/// detached grace-kill task would never get to fire, and a *sequential*
/// terminate-and-wait per process would multiply the shutdown delay by the
/// number of processes instead of bounding it by one grace period total.
/// With no live runs — or all of them dead soon after the signal — this
/// returns without sleeping the grace.
///
/// CB82: the shutdown flag is already set before this runs, so rows still
/// `Running` here are ones whose dispatch died without finalizing — they are
/// marked `interrupted` (not `terminated`) so the same output-based check
/// covers late completions from both the engine finalizer and this sweep.
pub(crate) async fn terminate_all_running_node_processes_at_shutdown(db: &Database) {
    let Ok(runs) = db.list_all_running_graph_runs() else {
        return;
    };
    if runs.is_empty() {
        return;
    }

    let pids: Vec<i64> = runs
        .iter()
        .filter_map(|run| run.pid.filter(|pid| *pid > 0))
        .collect();
    reap_process_groups(&pids).await;

    // CB84: after the SIGKILL pass, best-effort end every run's harness
    // session concurrently — the opencode v2 service-side session keeps
    // ticking after the client process group is gone, so this is the only
    // way to stop it. One detached task per run so they run in parallel (and
    // in parallel with the DB finalization below), each with its own 30s
    // timeout: total wall time stays inside the existing KILL_GRACE budget
    // plus at most 30s.
    for run in &runs {
        let Some(platform) = run.executed_platform.clone() else {
            continue;
        };
        let workdir = db
            .get_graph(&run.graph_id)
            .ok()
            .flatten()
            .map(|g| g.workdir)
            .unwrap_or_default();
        let run = run.clone();
        tokio::spawn(async move {
            crate::graph_engine::end_harness_session(&platform, &run, &workdir).await;
        });
    }

    for run in &runs {
        let _ = db.update_graph_run_result(
            &run.id,
            crate::domain::graphs::GraphRunStatus::Fail,
            Some(&serde_json::json!({ "interrupted": true, "reason": "daemon shutdown" })),
            Some(chrono::Utc::now()),
        );
    }
}

/// `SIGTERM` every process group in `pids` up front, return as soon as all
/// groups are gone, and `SIGKILL` only the survivors once `KILL_GRACE` has
/// passed. A group counts as gone only when no member is left, so a child
/// that outlives its leader keeps the sweep waiting.
pub(crate) async fn reap_process_groups(pids: &[i64]) {
    reap_process_groups_with_grace(pids, crate::daemon::process::KILL_GRACE).await;
}

/// [`reap_process_groups`] with an explicit grace so tests can use a short
/// one instead of sleeping the production ten seconds.
pub(crate) async fn reap_process_groups_with_grace(pids: &[i64], grace: std::time::Duration) {
    #[cfg(unix)]
    {
        use crate::daemon::process::{process_group_is_gone, send_signal_to_group};
        let roots: Vec<u32> = pids
            .iter()
            .copied()
            .filter(|&pid| pid > 0)
            .map(|pid| pid as u32)
            .collect();
        let deadline = tokio::time::Instant::now() + grace;
        for pid in pids {
            let _ = send_signal_to_group(*pid as i32, libc::SIGTERM);
        }
        crate::daemon::process_tree::terminate_process_trees(&roots, grace).await;
        const POLL: std::time::Duration = std::time::Duration::from_millis(100);
        loop {
            let alive: Vec<i64> = pids
                .iter()
                .copied()
                .filter(|pid| !process_group_is_gone(*pid as u32))
                .collect();
            if alive.is_empty() {
                return;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                for pid in &alive {
                    let _ = send_signal_to_group(*pid as i32, libc::SIGKILL);
                }
                return;
            }
            tokio::time::sleep(std::cmp::min(POLL, deadline - now)).await;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (pids, grace);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::process::{DAEMON_STOP_WAIT, KILL_GRACE, SHUTDOWN_CONNECTION_GRACE};

    #[test]
    fn shutdown_timeout_constants_agree_with_the_user_guide() {
        assert_eq!(SESSION_SHUTDOWN_GRACE, std::time::Duration::from_secs(3));
        assert_eq!(KILL_GRACE, std::time::Duration::from_secs(10));
        assert_eq!(SHUTDOWN_CONNECTION_GRACE, std::time::Duration::from_secs(5));
        assert_eq!(DAEMON_STOP_WAIT, std::time::Duration::from_secs(30));
        assert!(
            DAEMON_STOP_WAIT > SESSION_SHUTDOWN_GRACE + KILL_GRACE + SHUTDOWN_CONNECTION_GRACE,
            "`stop` must outlast the longest bounded shutdown"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn reap_returns_without_sleeping_when_every_pid_is_dead() {
        let start = tokio::time::Instant::now();
        reap_process_groups_with_grace(
            &[999_999_999, 999_999_998],
            std::time::Duration::from_secs(60),
        )
        .await;
        assert!(
            tokio::time::Instant::now() - start < KILL_GRACE,
            "dead pids must return without sleeping any grace"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn sweep_with_no_running_runs_returns_without_sleeping() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(&dir.path().join("sweep.db")).unwrap();
        let start = tokio::time::Instant::now();
        terminate_all_running_node_processes_at_shutdown(&db).await;
        assert!(
            tokio::time::Instant::now() - start < KILL_GRACE,
            "no live runs must return without sleeping the grace"
        );
    }

    /// A group leader that ignores `SIGTERM` must only be `SIGKILL`ed once
    /// the grace has passed — not before, and without sleeping past it.
    /// `SIGTERM` is ignored in `pre_exec` (before `exec`, so no shell
    /// startup race: a `trap` in the child script could lose to the parent's
    /// signal arriving first), and the ignore disposition survives `exec`.
    #[cfg(unix)]
    #[tokio::test]
    async fn reap_sigkills_a_term_ignoring_group_after_the_grace() {
        use std::os::unix::process::CommandExt;

        // SAFETY: `pre_exec` runs after `fork` in the child; the closure
        // only calls the async-signal-safe `signal` before `exec`.
        let mut child = unsafe {
            std::process::Command::new("sleep")
                .arg("30")
                .process_group(0)
                .pre_exec(|| {
                    libc::signal(libc::SIGTERM, libc::SIG_IGN);
                    Ok(())
                })
                .spawn()
        }
        .expect("spawn a SIGTERM-ignoring sleeper");
        let pid = child.id() as i64;
        let grace = std::time::Duration::from_millis(500);

        let start = std::time::Instant::now();
        reap_process_groups_with_grace(&[pid], grace).await;
        let elapsed = start.elapsed();

        assert!(
            elapsed >= std::time::Duration::from_millis(400),
            "survivors must be SIGKILLed only after the grace, not before ({elapsed:?})"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(8),
            "the grace bounds the wait ({elapsed:?})"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Some(status) = child.try_wait().expect("poll the sleeper") {
                assert!(!status.success(), "SIGKILL must have ended it");
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the sleeper must be gone after the SIGKILL pass"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// The group leader dies on `SIGTERM` but a child that ignores it keeps
    /// running in the group: the sweep must not return on the leader's exit
    /// alone. It waits out the grace, then `SIGKILL`s the group.
    #[cfg(unix)]
    #[tokio::test]
    async fn reap_waits_for_a_group_member_after_the_leader_exits() {
        use std::os::unix::process::CommandExt;

        // The subshell installs its TERM trap before the leader's own sleep
        // ends; the 500 ms wait below keeps the sweep from racing that.
        let mut child = std::process::Command::new("sh")
            .arg("-c")
            .arg("(trap '' TERM; exec sleep 30) & sleep 30")
            .process_group(0)
            .spawn()
            .expect("spawn a leader with a TERM-ignoring child");
        let pid = child.id() as i64;
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        let grace = std::time::Duration::from_millis(1500);
        let start = std::time::Instant::now();
        reap_process_groups_with_grace(&[pid], grace).await;
        let elapsed = start.elapsed();

        assert!(
            elapsed >= std::time::Duration::from_millis(1000),
            "the leader's exit must not end the sweep while its group lives ({elapsed:?})"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if crate::daemon::process::process_group_is_gone(pid as u32) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the TERM-ignoring child must be SIGKILLed with the group (pgid {pid} still alive after 5s)"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        child.wait().expect("reap the leader");
    }

    /// An in-flight request that never finishes must not hold the server
    /// past the connection grace.
    #[tokio::test]
    async fn slow_response_does_not_hold_serve_past_the_connection_grace() {
        use tokio::io::AsyncWriteExt;

        let app = axum::Router::new().route(
            "/slow",
            axum::routing::get(|| async {
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                "done"
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let serve = tokio::spawn(serve_with_connection_grace(
            listener,
            app,
            async move {
                rx.await.ok();
            },
            std::time::Duration::from_millis(300),
        ));

        let mut client = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        client
            .write_all(b"GET /slow HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        let fired = std::time::Instant::now();
        tx.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), serve)
            .await
            .expect("serve must return after the connection grace, not after the 30s handler")
            .expect("serve task stays alive")
            .expect("serve returns cleanly once the drain is bounded");
        let elapsed = fired.elapsed();
        assert!(
            elapsed >= std::time::Duration::from_millis(200),
            "the grace still lets connections drain ({elapsed:?})"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "the 30s handler must not hold the server ({elapsed:?})"
        );
    }
}
