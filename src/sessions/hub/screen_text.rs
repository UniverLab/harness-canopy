//! Plain-text snapshot of a hub session's visible screen.
//!
//! Split from `hub.rs` for the file-size gate. Reads the live vt100 state
//! under the parser lock: visible rows only, no scrollback, and the parser's
//! scrollback offset is never changed. Strictly read-only.

use super::HubSession;

impl HubSession {
    /// Current visible screen as plain text: one entry per visible row,
    /// trailing spaces trimmed per row and trailing blank rows dropped.
    /// No ANSI, no scrollback, no paging; the parser state is untouched.
    pub fn screen_text(&self) -> String {
        let Ok(out) = self.state.lock() else {
            return String::new();
        };
        let screen = out.parser.screen();
        let (_, cols) = screen.size();
        let mut rows: Vec<String> = screen
            .rows(0, cols)
            .map(|row| row.trim_end().to_string())
            .collect();
        while rows.last().is_some_and(|row| row.is_empty()) {
            rows.pop();
        }
        rows.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;
    use crate::sessions::{SessionHub, SessionKind, SpawnRequest};
    use std::sync::Arc;

    fn spawn_session(name: &str) -> (tempfile::TempDir, Arc<SessionHub>, Arc<HubSession>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Arc::new(Database::new(&dir.path().join("test.db")).expect("test database"));
        let hub = Arc::new(SessionHub::with_broadcast_capacity(
            Arc::clone(&db),
            "test-host".to_string(),
            256,
        ));
        let session = hub
            .spawn(&SpawnRequest {
                kind: SessionKind::Agent,
                cli: "cat".to_string(),
                model: None,
                workdir: "/tmp".to_string(),
                name: Some(name.to_string()),
                prompt: None,
                interactive_args: None,
                fallback_args: None,
                model_flag: None,
                id: None,
                harness_conversation_id: None,
                accent: None,
                yolo: false,
                preserve_args: false,
            })
            .expect("spawn cat session");
        (dir, hub, session)
    }

    #[test]
    fn screen_text_returns_plain_rows_without_ansi_or_blank_tail() {
        let (_dir, hub, session) = spawn_session("screen-plain");
        session.ingest_chunk(b"\x1b[31mred\x1b[0m\r\nplain   \r\n\r\n");
        assert_eq!(session.screen_text(), "red\nplain");
        let _ = hub.kill(&session.id);
    }

    #[test]
    fn screen_text_excludes_rows_scrolled_out_of_view() {
        let (_dir, hub, session) = spawn_session("screen-scroll");
        let mut fed = Vec::new();
        for n in 0..30 {
            fed.extend(format!("line{n:02}\r\n").bytes());
        }
        session.ingest_chunk(&fed);
        let text = session.screen_text();
        assert!(text.contains("line29"), "{text}");
        assert!(!text.contains("line00"), "{text}");
        let _ = hub.kill(&session.id);
    }
}
