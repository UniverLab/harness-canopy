//! Verdict wakeups: a node run waiting for its verdict parks on
//! [`Database::verdict_notify`] instead of polling its run row. Every
//! in-daemon writer that files a terminal verdict
//! ([`Database::update_graph_run_result`], the startup reconciliation writes,
//! [`Database::settle_graph_approval`])
//! pings it after committing, so a waiter re-checks the row and resolves the
//! moment the verdict lands. A notify that lands with nothing waiting (or
//! before the wait starts) is harmless: waiters always re-check the row
//! under the enable-before-check pattern, and `notify_waiters` wakes only
//! the waiters registered at the time.

use super::Database;

impl Database {
    /// Wake every verdict waiter. Called after a verdict is filed; waiters
    /// re-check their run row, so a stray wakeup changes nothing.
    pub(crate) fn notify_verdict_waiters(&self) {
        self.verdict_notify.notify_waiters();
    }

    /// The `Notify` a verdict wait parks on between row checks.
    pub(crate) fn verdict_notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.verdict_notify.notified()
    }
}
