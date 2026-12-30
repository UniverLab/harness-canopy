//! Plain-text snapshot of a hub session's visible screen.
//!
//! Split from `hub.rs` for the file-size gate. Reads the live vt100 state
//! under the parser lock: visible rows only, no scrollback, and the parser's
//! scrollback offset is never changed. Strictly read-only.

use std::time::Duration;

use chrono::{DateTime, Utc};

use super::HubSession;

/// How long a harness's output must have been quiet before its first
/// prompt goes out: the screen must be drawn AND settled, so the prompt
/// never lands ahead of a startup question the harness is still drawing.
pub(crate) const FIRST_PROMPT_QUIET: Duration = Duration::from_secs(2);

/// Bound, counted from the session's start, after which a drawn screen with
/// no startup question delivers the first prompt even while its output keeps
/// redrawing (an animated start screen never goes quiet). Fixed in code.
pub(crate) const FIRST_PROMPT_BOUND: Duration = Duration::from_secs(15);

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

    /// Whether the visible screen shows a startup question the harness
    /// asks before it is ready for input: the lowercased screen contains
    /// any of this harness's declared patterns (matched as substrings,
    /// never as regex). A harness with no declared patterns never reports
    /// one. Bracketed-paste state is ignored — a harness can enable it
    /// before it draws its trust question.
    pub fn has_startup_question(&self) -> bool {
        let patterns =
            crate::domain::models::Cli::new(self.cli.as_str()).startup_question_patterns();
        if patterns.is_empty() {
            return false;
        }
        let screen = self.screen_text().to_lowercase();
        patterns
            .iter()
            .any(|pattern| screen.contains(&pattern.to_lowercase()))
    }

    /// Whether [`FIRST_PROMPT_BOUND`] has passed since the session started.
    /// Clock skew (a `now` before the start) reads as not yet passed.
    pub(crate) fn bound_passed(&self, now: DateTime<Utc>) -> bool {
        let Ok(bound) = chrono::Duration::from_std(FIRST_PROMPT_BOUND) else {
            return false;
        };
        now.signed_duration_since(self.started_at) >= bound
    }

    /// Whether `limit` has passed since the session started, whatever its
    /// screen shows: a session that never draws still counts. Clock skew
    /// reads as not yet passed.
    pub(crate) fn unready_past(&self, now: DateTime<Utc>, limit: Duration) -> bool {
        let Ok(limit) = chrono::Duration::from_std(limit) else {
            return false;
        };
        now.signed_duration_since(self.started_at) >= limit
    }

    /// Whether the first prompt may go out now: the harness has drawn its
    /// screen, no startup question is on the screen, and either its output
    /// has been quiet for [`FIRST_PROMPT_QUIET`] or [`FIRST_PROMPT_BOUND`]
    /// has passed since the session started (an animated screen never goes
    /// quiet).
    pub fn is_first_prompt_ready(&self, now: DateTime<Utc>) -> bool {
        !self.screen_text().is_empty()
            && !self.has_startup_question()
            && (self.is_pty_quiet(FIRST_PROMPT_QUIET, now) || self.bound_passed(now))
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

    /// A fake named harness: the session keeps `cli` (so its declared
    /// patterns apply) while the child is a stub that never speaks — the
    /// screen is driven entirely through `ingest_chunk`.
    fn spawn_named_harness(
        cli: &str,
        name: &str,
    ) -> (tempfile::TempDir, Arc<SessionHub>, Arc<HubSession>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let stub = dir.path().join("stub-harness");
        std::fs::write(&stub, "#!/bin/sh\nexec sleep 30\n").expect("write stub");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755))
                .expect("chmod stub");
        }
        let db = Arc::new(Database::new(&dir.path().join("test.db")).expect("test database"));
        let hub = Arc::new(SessionHub::with_broadcast_capacity(
            Arc::clone(&db),
            "test-host".to_string(),
            256,
        ));
        hub.set_command_override(&stub.to_string_lossy());
        let session = hub
            .spawn(&SpawnRequest {
                kind: SessionKind::Agent,
                cli: cli.to_string(),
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
            .expect("spawn named-harness session");
        (dir, hub, session)
    }

    fn quiet_at(now: DateTime<Utc>, secs_ago: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(now.timestamp() - secs_ago, 0).expect("whole-second timestamp")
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

    #[test]
    fn startup_question_matches_declared_trust_text_case_insensitively() {
        let (_dir, hub, session) = spawn_named_harness("claude", "screen-trust");
        assert!(
            !session.has_startup_question(),
            "a blank screen asks nothing"
        );
        session.ingest_chunk(b"Welcome back\r\n");
        assert!(
            !session.has_startup_question(),
            "ordinary output is not a startup question"
        );
        session.ingest_chunk(b"\r\nDO YOU TRUST THE CONTENTS OF THIS PROJECT?\r\n");
        assert!(
            session.has_startup_question(),
            "the folder trust question matches: {:?}",
            session.screen_text()
        );
        let _ = hub.kill(&session.id);
    }

    #[test]
    fn patternless_harness_never_reports_a_startup_question() {
        let (_dir, hub, session) = spawn_session("screen-patternless");
        session.ingest_chunk(b"Do you trust the contents of this project?\r\n");
        assert!(
            !session.has_startup_question(),
            "cat declares no patterns, so even the trust text is not a question"
        );
        let _ = hub.kill(&session.id);
    }

    #[test]
    fn first_prompt_waits_for_drawn_quiet_question_free_screen() {
        let (_dir, hub, session) = spawn_named_harness("claude", "screen-ready");
        let now = Utc::now();
        // Fresh spawn: nothing drawn yet.
        assert!(
            !session.is_first_prompt_ready(now),
            "an undrawn screen is not ready"
        );
        // The harness draws its trust question.
        session.ingest_chunk(b"Do you trust the contents of this project? [y/N]\r\n");
        session.set_last_output_at_for_test(quiet_at(now, 60));
        assert!(
            !session.is_first_prompt_ready(Utc::now()),
            "a startup question holds the prompt however quiet the PTY is"
        );
        // The person answers; the harness clears the question and draws
        // its input line.
        session.ingest_chunk(b"\x1b[2J\x1b[H$ ");
        assert_eq!(
            session.screen_text(),
            "$",
            "question must clear: {:?}",
            session.screen_text()
        );
        assert!(
            !session.is_first_prompt_ready(Utc::now()),
            "a freshly drawn screen is not quiet yet"
        );
        session.set_last_output_at_for_test(quiet_at(Utc::now(), 3));
        assert!(
            session.is_first_prompt_ready(Utc::now()),
            "drawn + quiet + question-free is ready"
        );
        let _ = hub.kill(&session.id);
    }

    #[test]
    fn patternless_first_prompt_needs_drawn_and_quiet_only() {
        let (_dir, hub, session) = spawn_session("screen-ready-plain");
        session.ingest_chunk(b"Do you trust the contents of this project?\r\n$ ");
        session.set_last_output_at_for_test(quiet_at(Utc::now(), 3));
        assert!(
            session.is_first_prompt_ready(Utc::now()),
            "without declared patterns the trust text does not hold the prompt"
        );
        let _ = hub.kill(&session.id);
    }

    fn started_plus(session: &HubSession, secs: i64) -> DateTime<Utc> {
        session.started_at + chrono::Duration::seconds(secs)
    }

    #[test]
    fn redrawing_screen_is_ready_once_the_bound_passes() {
        let (_dir, hub, session) = spawn_session("screen-redraw");
        session.ingest_chunk(b"$ ");
        // The animation redraws without pause: output is 0.5 s old at +14 s.
        session.set_last_output_at_for_test(
            session.started_at + chrono::Duration::milliseconds(13_500),
        );
        assert!(
            !session.is_first_prompt_ready(started_plus(&session, 14)),
            "a redrawing screen is not quiet and the bound has not passed"
        );
        // The animation is still redrawing right up to the check: only the
        // bound can deliver the prompt here, not the quiet window.
        session.set_last_output_at_for_test(
            session.started_at + chrono::Duration::milliseconds(15_900),
        );
        assert!(
            session.is_first_prompt_ready(started_plus(&session, 16)),
            "the bound delivers a drawn, question-free screen that never settles"
        );
        let _ = hub.kill(&session.id);
    }

    #[test]
    fn startup_question_beyond_the_bound_still_holds_the_prompt() {
        let (_dir, hub, session) = spawn_named_harness("claude", "screen-question-bound");
        session.ingest_chunk(b"Do you trust the contents of this project? [y/N]\r\n");
        session.set_last_output_at_for_test(session.started_at);
        assert!(
            !session.is_first_prompt_ready(started_plus(&session, 60)),
            "a startup question holds the prompt past the bound"
        );
        assert!(
            session.startup_question_overdue(started_plus(&session, 16)),
            "the question is reported once the bound has passed"
        );
        let _ = hub.kill(&session.id);
    }

    #[test]
    fn screen_settling_inside_the_bound_is_ready_on_quiet_alone() {
        let (_dir, hub, session) = spawn_session("screen-settles");
        session.ingest_chunk(b"$ ");
        session.set_last_output_at_for_test(started_plus(&session, 2));
        assert!(
            session.is_first_prompt_ready(started_plus(&session, 5)),
            "three seconds quiet inside the bound is ready"
        );
        assert!(
            !session.bound_passed(started_plus(&session, 5)),
            "the bound did not decide this"
        );
        let _ = hub.kill(&session.id);
    }

    #[test]
    fn blank_screen_is_never_ready_even_past_the_bound() {
        let (_dir, hub, session) = spawn_session("screen-blank-bound");
        assert!(
            !session.is_first_prompt_ready(started_plus(&session, 60)),
            "an undrawn screen is not ready, whatever the clock says"
        );
        let _ = hub.kill(&session.id);
    }
}
