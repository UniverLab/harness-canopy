//! PTY I/O and sizing for [`HubSession`]: stdin writes, pasted prompts,
//! compose state, the shrink-safe resize path, and the `list` row view.
//! Split from `hub.rs` for the file-size gate.

use std::io::Write;

use portable_pty::PtySize;

use crate::domain::models::Cli;
use crate::sessions::protocol::SessionItem;

use super::{SessionStatus, DEFAULT_COLS, DEFAULT_ROWS};
use crate::sessions::compose_guard::Delivery;
use crate::sessions::{preserve_rows_on_shrink, write_submitted_prompt};

impl super::HubSession {
    /// Send raw bytes to the session's PTY stdin.
    pub fn write_to_pty(&self, data: &[u8]) -> anyhow::Result<()> {
        if let Ok(mut compose) = self.compose.lock() {
            compose.observe(data);
        }
        if let Ok(mut w) = self.writer.lock() {
            w.write_all(data)?;
            w.flush()?;
        }
        // A line that starts a program changes the foreground group; the
        // shell takes it back when the program exits.
        if data.iter().any(|b| matches!(b, b'\r' | b'\n')) {
            self.publish_foreground();
        }
        Ok(())
    }

    /// Whether the child enabled bracketed-paste mode.
    pub fn bracketed_paste_enabled(&self) -> bool {
        self.state
            .try_lock()
            .map(|out| out.parser.screen().bracketed_paste())
            .unwrap_or(false)
    }

    /// Deliver `text` as a SUBMITTED prompt through the shared paste path,
    /// honoring the child's bracketed-paste mode and this CLI's submit spec.
    pub fn prompt(&self, text: &str) -> anyhow::Result<()> {
        let bracketed = self.bracketed_paste_enabled();
        let spec = Cli::new(self.cli.as_str()).paste_submit_spec();
        let mut writer = self
            .writer
            .lock()
            .map_err(|_| anyhow::anyhow!("pty writer lock poisoned"))?;
        write_submitted_prompt(&mut *writer, text, bracketed, spec)?;
        #[cfg(test)]
        self.record_written_prompt(text);
        Ok(())
    }

    /// Whether the user is composing a prompt: a dirty line, or any
    /// keystroke in the last two seconds.
    pub fn user_is_composing(&self) -> bool {
        self.compose
            .lock()
            .map(|state| state.is_composing())
            .unwrap_or(false)
    }

    /// Instant of the most recent keystroke seen on this session.
    pub fn last_keystroke(&self) -> Option<std::time::Instant> {
        self.compose
            .lock()
            .ok()
            .and_then(|state| state.last_keystroke())
    }

    /// Deliver `text` only while the user is idle (else [`Delivery::Held`]);
    /// explicit prompts stay on [`Self::prompt`].
    pub fn prompt_if_idle(&self, text: &str) -> anyhow::Result<Delivery> {
        let bracketed = self.bracketed_paste_enabled();
        let spec = Cli::new(self.cli.as_str()).paste_submit_spec();
        let mut writer = self
            .writer
            .lock()
            .map_err(|_| anyhow::anyhow!("pty writer lock poisoned"))?;
        if self.user_is_composing() {
            return Ok(Delivery::Held);
        }
        write_submitted_prompt(&mut *writer, text, bracketed, spec)?;
        #[cfg(test)]
        self.record_written_prompt(text);
        Ok(Delivery::Delivered)
    }

    /// Submit a quick prompt as one message, unless the session holds input
    /// the user has not sent: then nothing is written and the result is
    /// [`Delivery::Held`]. The check and the write share the writer lock, so
    /// a keystroke cannot land between them. Multi-line text is normalised
    /// to `\n` and always sent bracketed, so it arrives as one paste. A plain
    /// terminal session gets the paste without the submit key: it is
    /// inserted, and the user sends it.
    pub fn quick_prompt_if_clear(&self, text: &str) -> anyhow::Result<Delivery> {
        let bracketed = self.bracketed_paste_enabled();
        let spec = Cli::new(self.cli.as_str()).paste_submit_spec();
        let mut writer = self
            .writer
            .lock()
            .map_err(|_| anyhow::anyhow!("pty writer lock poisoned"))?;
        let has_unsent = self
            .compose
            .lock()
            .map(|state| state.has_unsent_input())
            // A poisoned state cannot prove the line is clean: hold instead.
            .unwrap_or(true);
        if has_unsent {
            return Ok(Delivery::Held);
        }
        let text = text.replace("\r\n", "\n");
        let bracketed = bracketed || text.contains('\n');
        if self.kind == super::SessionKind::Terminal {
            write_inserted_text(&mut *writer, &text, bracketed)?;
        } else {
            write_submitted_prompt(&mut *writer, &text, bracketed, spec)?;
        }
        Ok(Delivery::Delivered)
    }

    /// Resize the PTY and the parser through the same shrink-safe path the
    /// TUI uses: rows that would fall off go to scrollback first, and both
    /// steps run under one lock acquisition.
    ///
    /// Returns `true` when the size actually changed, so the caller tells
    /// attached connections with a `resized` frame. The check, the PTY resize
    /// and the parser resize all run under the parser lock, so two racing
    /// resizes cannot both report (or both miss) the same change.
    pub fn resize(&self, cols: u16, rows: u16) -> bool {
        let cols = cols.max(1);
        let rows = rows.max(1);
        let Ok(mut out) = self.state.lock() else {
            return false;
        };
        if out.cols == cols && out.rows == rows {
            return false;
        }
        if let Ok(m) = self.master.lock() {
            let _ = m.resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            });
        }
        let old_rows = out.rows;
        preserve_rows_on_shrink(&mut out.parser, old_rows, rows);
        out.parser.screen_mut().set_size(rows, cols);
        out.cols = cols;
        out.rows = rows;
        true
    }

    pub fn status(&self) -> SessionStatus {
        self.status
            .lock()
            .ok()
            .map(|s| *s)
            .unwrap_or(SessionStatus::Running)
    }

    #[cfg(test)]
    pub(super) fn record_written_prompt(&self, text: &str) {
        if let Ok(mut guard) = self.written_prompts.lock() {
            guard.push(text.to_string());
        }
    }

    #[cfg(test)]
    pub(crate) fn test_written_prompts(&self) -> Vec<String> {
        self.written_prompts
            .lock()
            .ok()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn set_status_for_test(&self, status: SessionStatus) {
        if let Ok(mut guard) = self.status.lock() {
            *guard = status;
        }
    }

    /// First non-empty line of the failure detail for a nonzero exit, from the
    /// same in-memory screen source `finish_db_row` uses; `None` otherwise.
    fn failure_line(&self, status: SessionStatus) -> Option<String> {
        let SessionStatus::Exited(code) = status else {
            return None;
        };
        if code == 0 {
            return None;
        }
        let detail = self.exit_detail_text(code);
        crate::sessions::hub_command::failure_first_line(&detail)
    }

    /// The session's metadata row for `list` / `session_added` frames.
    pub fn item(&self) -> SessionItem {
        let (cols, rows, last_output_at) = self
            .state
            .lock()
            .map(|out| (out.cols, out.rows, out.last_output_at))
            .unwrap_or((DEFAULT_COLS, DEFAULT_ROWS, self.started_at));
        let status = self.status();
        let error_detail = self.failure_line(status);
        SessionItem {
            id: self.id.clone(),
            name: self.name(),
            kind: self.kind.as_str().to_string(),
            cli: self.cli.clone(),
            model: self.model.clone(),
            workdir: self.workdir.clone(),
            started_at: self.started_at.to_rfc3339(),
            pid: self.pid,
            cols,
            rows,
            last_output_at: last_output_at.to_rfc3339(),
            status: status.as_str().to_string(),
            exit_code: status.exit_code(),
            foreground_shell: self.foreground_shell.lock().ok().and_then(|f| *f),
            error_detail,
        }
    }
}

/// Insert `text` into the child's input without a submit key: the paste
/// brackets are added when the child enabled bracketed paste (or the text
/// spans lines), so it arrives as one paste either way.
fn write_inserted_text(
    writer: &mut impl Write,
    text: &str,
    bracketed: bool,
) -> std::io::Result<()> {
    if bracketed {
        writer.write_all(format!("\x1b[200~{text}\x1b[201~").as_bytes())?;
    } else {
        writer.write_all(text.as_bytes())?;
    }
    writer.flush()
}
