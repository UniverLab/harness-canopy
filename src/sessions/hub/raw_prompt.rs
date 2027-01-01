//! Raw PTY delivery for [`HubSession`]: writes the prompt bytes verbatim
//! (never bracketed-paste wrapped) followed by the CLI's submit key.

use std::io::Write;

use crate::domain::cli_config::PasteSubmitSpec;
use crate::domain::models::Cli;

use super::super::compose_guard::Delivery;
use super::super::write_submitted_prompt;
use super::HubSession;

/// Write `text` verbatim (never bracketed-paste wrapped) followed by `spec`'s
/// submit keystroke.
pub(crate) fn write_raw_prompt(
    writer: &mut impl Write,
    text: &str,
    spec: PasteSubmitSpec,
) -> std::io::Result<()> {
    write_submitted_prompt(writer, text, false, spec)
}

impl HubSession {
    /// Deliver `text` raw (exact-as-typed, never bracketed-paste wrapped)
    /// regardless of compose state. Used when a held raw send exceeds `max_hold_s`.
    pub fn prompt_raw(&self, text: &str) -> anyhow::Result<()> {
        let spec = Cli::new(self.cli.as_str()).paste_submit_spec();
        let mut writer = self
            .writer
            .lock()
            .map_err(|_| anyhow::anyhow!("pty writer lock poisoned"))?;
        write_raw_prompt(&mut *writer, text, spec)?;
        #[cfg(test)]
        self.record_written_prompt(text);
        Ok(())
    }

    /// Deliver `text` raw only while the user is idle (else [`Delivery::Held`]).
    /// Never wraps `text` in bracketed-paste markers, even when the child
    /// enabled bracketed paste.
    pub fn prompt_raw_if_idle(&self, text: &str) -> anyhow::Result<Delivery> {
        let spec = Cli::new(self.cli.as_str()).paste_submit_spec();
        let mut writer = self
            .writer
            .lock()
            .map_err(|_| anyhow::anyhow!("pty writer lock poisoned"))?;
        if self.user_is_composing() {
            return Ok(Delivery::Held);
        }
        write_raw_prompt(&mut *writer, text, spec)?;
        #[cfg(test)]
        self.record_written_prompt(text);
        Ok(Delivery::Delivered)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn write_raw_prompt_writes_exact_bytes_and_submit_key_without_bracketed_paste() {
        let spec = PasteSubmitSpec {
            settle: Duration::ZERO,
            submit_key: b"\r",
            presses: 1,
        };
        let mut buf = Vec::new();
        write_raw_prompt(&mut buf, "/compact", spec).unwrap();
        assert_eq!(buf, b"/compact\r");
        let text = String::from_utf8_lossy(&buf);
        assert!(!text.contains("\x1b[200~"));
        assert!(!text.contains("\x1b[201~"));
    }
}
