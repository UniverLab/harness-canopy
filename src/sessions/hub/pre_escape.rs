//! Pre-escape for scheduled-send delivery: a lone Escape byte written ahead
//! of the prompt when an agent session's PTY has been quiet, so an idle
//! overlay or menu is dismissed before the prompt lands.
//!
//! The write goes straight to the session's PTY writer, never through
//! [`HubSession::write_to_pty`]: an Escape is daemon output, not a user
//! keystroke, so it must not touch [`ComposeState`](super::compose_guard::ComposeState).

use std::io::Write;
use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::domain::models::Cli;
use crate::sessions::compose_guard::Delivery;
use crate::sessions::write_submitted_prompt;

use super::raw_prompt::write_raw_prompt;
use super::{HubSession, SessionKind};

/// The lone Escape byte dismissing an idle overlay before the prompt.
pub(crate) const PRE_ESCAPE_BYTE: u8 = 0x1b;
/// How long delivery pauses after the Escape so the target CLI can settle.
pub(crate) const PRE_ESCAPE_SETTLE: Duration = Duration::from_millis(150);

/// Write one Escape byte, flush, and wait `settle` (skipped when zero, so
/// tests never sleep for the real settle window).
pub(crate) fn write_pre_escape(writer: &mut impl Write, settle: Duration) -> std::io::Result<()> {
    writer.write_all(&[PRE_ESCAPE_BYTE])?;
    writer.flush()?;
    if !settle.is_zero() {
        std::thread::sleep(settle);
    }
    Ok(())
}

impl HubSession {
    /// When the PTY last emitted output, if the lock is readable.
    pub fn last_output_at(&self) -> Option<DateTime<Utc>> {
        self.state.lock().ok().map(|out| out.last_output_at)
    }

    /// Whether the PTY has been quiet for at least `quiet_threshold`: only
    /// ever true for an agent session with a recorded output stamp older
    /// than the threshold. A zero threshold (disabled), a terminal session,
    /// a missing stamp, and clock skew (a future stamp) all read as busy.
    pub(crate) fn is_pty_quiet(&self, quiet_threshold: Duration, now: DateTime<Utc>) -> bool {
        if quiet_threshold.is_zero() {
            return false;
        }
        if self.kind != SessionKind::Agent {
            return false;
        }
        let Some(last) = self.last_output_at() else {
            return false;
        };
        let Ok(threshold) = chrono::Duration::from_std(quiet_threshold) else {
            return false;
        };
        now.signed_duration_since(last) >= threshold
    }

    /// [`Self::prompt_if_idle`] with an optional pre-escape: when idle and
    /// `pre_escape`, one Escape byte (plus the settle window) is written
    /// ahead of the submitted prompt, under the same writer lock. Composing
    /// sessions hold with nothing written, exactly like [`Self::prompt_if_idle`].
    pub(crate) fn prompt_if_idle_with_pre_escape(
        &self,
        text: &str,
        pre_escape: bool,
    ) -> anyhow::Result<Delivery> {
        if !pre_escape {
            return self.prompt_if_idle(text);
        }
        let bracketed = self.bracketed_paste_enabled();
        let spec = Cli::new(self.cli.as_str()).paste_submit_spec();
        let mut writer = self
            .writer
            .lock()
            .map_err(|_| anyhow::anyhow!("pty writer lock poisoned"))?;
        if self.user_is_composing() {
            return Ok(Delivery::Held);
        }
        if pre_escape {
            write_pre_escape(&mut *writer, PRE_ESCAPE_SETTLE)?;
        }
        write_submitted_prompt(&mut *writer, text, bracketed, spec)?;
        #[cfg(test)]
        self.record_written_prompt(text);
        Ok(Delivery::Delivered)
    }

    /// [`Self::prompt_raw_if_idle`] with an optional pre-escape: same
    /// ordering guarantees as [`Self::prompt_if_idle_with_pre_escape`], on
    /// the raw (never bracketed-paste wrapped) path.
    pub(crate) fn prompt_raw_if_idle_with_pre_escape(
        &self,
        text: &str,
        pre_escape: bool,
    ) -> anyhow::Result<Delivery> {
        if !pre_escape {
            return self.prompt_raw_if_idle(text);
        }
        let spec = Cli::new(self.cli.as_str()).paste_submit_spec();
        let mut writer = self
            .writer
            .lock()
            .map_err(|_| anyhow::anyhow!("pty writer lock poisoned"))?;
        if self.user_is_composing() {
            return Ok(Delivery::Held);
        }
        if pre_escape {
            write_pre_escape(&mut *writer, PRE_ESCAPE_SETTLE)?;
        }
        write_raw_prompt(&mut *writer, text, spec)?;
        #[cfg(test)]
        self.record_written_prompt(text);
        Ok(Delivery::Delivered)
    }

    /// Pin the PTY quietness clock for tests, so quietness is deterministic
    /// without sleeping for the real threshold.
    #[cfg(test)]
    pub(crate) fn set_last_output_at_for_test(&self, at: DateTime<Utc>) {
        if let Ok(mut out) = self.state.lock() {
            out.last_output_at = at;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;
    use crate::sessions::{SessionHub, SpawnRequest};
    use std::sync::Arc;
    use std::time::Duration as StdDuration;

    fn test_db() -> (Arc<Database>, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Database::new(&dir.path().join("test.db")).expect("test database");
        (Arc::new(db), dir)
    }

    fn test_hub(db: &Arc<Database>) -> SessionHub {
        SessionHub::with_broadcast_capacity(Arc::clone(db), "test-host".to_string(), 256)
    }

    fn agent_spawn() -> SpawnRequest {
        SpawnRequest {
            kind: SessionKind::Agent,
            cli: "cat".to_string(),
            model: None,
            workdir: "/tmp".to_string(),
            name: None,
            prompt: None,
            interactive_args: None,
            fallback_args: None,
            model_flag: None,
            id: None,
            harness_conversation_id: None,
            accent: None,
            yolo: false,
            preserve_args: false,
        }
    }

    fn terminal_spawn() -> SpawnRequest {
        SpawnRequest {
            kind: SessionKind::Terminal,
            ..agent_spawn()
        }
    }

    fn seconds_ago(now: DateTime<Utc>, secs: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(now.timestamp() - secs, 0).expect("whole-second timestamp")
    }

    #[test]
    fn write_pre_escape_writes_escape_before_prompt_bytes() {
        let mut buf = Vec::new();
        write_pre_escape(&mut buf, StdDuration::ZERO).expect("write escape");
        buf.extend_from_slice(b"hello");
        assert_eq!(&buf[..2], &[PRE_ESCAPE_BYTE, b'h']);
        assert_eq!(buf, b"\x1bhello");
    }

    #[test]
    fn is_pty_quiet_respects_threshold_boundary() {
        let (db, _dir) = test_db();
        let hub = test_hub(&db);
        let session = hub.spawn(&agent_spawn()).expect("spawn cat session");
        let now = Utc::now();
        session.set_last_output_at_for_test(seconds_ago(now, 6));
        assert!(session.is_pty_quiet(StdDuration::from_secs(5), now));
        session.set_last_output_at_for_test(seconds_ago(now, 5));
        assert!(session.is_pty_quiet(StdDuration::from_secs(5), now));
        session.set_last_output_at_for_test(seconds_ago(now, 4));
        assert!(!session.is_pty_quiet(StdDuration::from_secs(5), now));
        let _ = hub.kill(&session.id);
    }

    #[test]
    fn is_pty_quiet_disabled_zero_and_skew_and_terminal() {
        let (db, _dir) = test_db();
        let hub = test_hub(&db);
        let agent = hub.spawn(&agent_spawn()).expect("spawn cat agent");
        let terminal = hub.spawn(&terminal_spawn()).expect("spawn cat terminal");
        let now = Utc::now();
        agent.set_last_output_at_for_test(seconds_ago(now, 3_600));
        assert!(
            !agent.is_pty_quiet(StdDuration::ZERO, now),
            "zero threshold disables pre-escape"
        );
        agent.set_last_output_at_for_test(now + chrono::Duration::seconds(60));
        assert!(
            !agent.is_pty_quiet(StdDuration::from_secs(5), now),
            "clock skew (future stamp) reads as busy"
        );
        terminal.set_last_output_at_for_test(seconds_ago(now, 3_600));
        assert!(
            !terminal.is_pty_quiet(StdDuration::from_secs(5), now),
            "terminal sessions never pre-escape"
        );
        let _ = hub.kill(&agent.id);
        let _ = hub.kill(&terminal.id);
    }

    #[test]
    fn pre_escape_delivery_does_not_mark_compose_state() {
        let (db, _dir) = test_db();
        let hub = test_hub(&db);
        let session = hub.spawn(&agent_spawn()).expect("spawn cat session");
        let now = Utc::now();
        session.set_last_output_at_for_test(seconds_ago(now, 60));
        let (_snapshot, mut rx) = session.attach().expect("attach");
        session
            .prompt_if_idle_with_pre_escape("pre-escape-probe", true)
            .expect("deliver");
        assert!(
            !session.user_is_composing(),
            "daemon Escape + prompt must not dirty the compose state"
        );
        let mut echoed = Vec::new();
        let deadline = std::time::Instant::now() + StdDuration::from_secs(10);
        while !echoed
            .windows(b"pre-escape-probe".len())
            .any(|w| w == b"pre-escape-probe")
        {
            assert!(
                std::time::Instant::now() < deadline,
                "prompt echo never arrived: {echoed:?}"
            );
            match rx.try_recv() {
                Ok((_, chunk)) => echoed.extend_from_slice(&chunk),
                Err(tokio::sync::broadcast::error::TryRecvError::Empty) => {
                    std::thread::sleep(StdDuration::from_millis(20));
                }
                Err(error) => panic!("echo receiver failed: {error:?}"),
            }
        }
        // The PTY echoes the Escape byte as `^[` (caret notation) ahead of
        // the child's own output, so the echo copy leads with those bytes.
        assert_eq!(&echoed[..2], &[0x5e, 0x5b], "escape echo leads: {echoed:?}");
        let _ = hub.kill(&session.id);
    }
}
