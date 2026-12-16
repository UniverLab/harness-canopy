pub(crate) fn args_contain_flag(args: &str, flag: &str) -> bool {
    args.split_whitespace().any(|arg| arg == flag)
}

pub(crate) fn append_flag_if_missing(
    base_args: Option<&str>,
    yolo_flag: Option<&str>,
    should_include_yolo: bool,
) -> Option<String> {
    let base = base_args.map(str::trim).filter(|args| !args.is_empty());

    match (base, yolo_flag, should_include_yolo) {
        (Some(args), Some(flag), true) if !args_contain_sequence(args, flag) => {
            Some(format!("{args} {flag}"))
        }
        (Some(args), _, _) => Some(args.to_string()),
        (None, Some(flag), true) => Some(flag.to_string()),
        (None, _, _) => None,
    }
}

/// Remove every occurrence of the token `sequence` from `args`.
fn strip_sequence_tokens(args: &str, sequence: &str) -> String {
    let wanted: Vec<&str> = sequence.split_whitespace().collect();
    if wanted.is_empty() {
        return args.trim().to_string();
    }
    let mut kept = Vec::new();
    let tokens: Vec<&str> = args.split_whitespace().collect();
    let mut at = 0;
    while at < tokens.len() {
        if tokens[at..].starts_with(&wanted) {
            at += wanted.len();
        } else {
            kept.push(tokens[at]);
            at += 1;
        }
    }
    kept.join(" ")
}

/// Collapse repeated whole-token flags to their first occurrence, preserving
/// order. Only tokens starting with `-` are deduplicated; values (like
/// conversation ids) pass through untouched.
fn dedup_flag_tokens(args: &str) -> String {
    let mut seen = std::collections::HashSet::new();
    let mut kept = Vec::new();
    for token in args.split_whitespace() {
        if token.starts_with('-') && !seen.insert(token) {
            continue;
        }
        kept.push(token);
    }
    kept.join(" ")
}

fn join_args(base_args: Option<&str>, extra_args: Option<&str>) -> Option<String> {
    match (
        base_args.map(str::trim).filter(|args| !args.is_empty()),
        extra_args.map(str::trim).filter(|args| !args.is_empty()),
    ) {
        (Some(base), Some(extra)) => Some(format!("{base} {extra}")),
        (Some(base), None) => Some(base.to_string()),
        (None, Some(extra)) => Some(extra.to_string()),
        (None, None) => None,
    }
}

fn args_contain_sequence(args: &str, sequence: &str) -> bool {
    let args_tokens: Vec<_> = args.split_whitespace().collect();
    let sequence_tokens: Vec<_> = sequence.split_whitespace().collect();
    !sequence_tokens.is_empty()
        && args_tokens
            .windows(sequence_tokens.len())
            .any(|window| window == sequence_tokens.as_slice())
}

use crate::db::session::InteractiveSession;

/// Metadata-only view of a resumable session for the picker: enough to tell
/// rows apart (name, harness, recency) and enough to actually relaunch it
/// (working_dir, original args) without reading a session's full history.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ResumableSession {
    pub id: String,
    pub name: String,
    pub cli: String,
    pub last_active: String,
    pub working_dir: String,
    pub args: Option<String>,
    /// The harness's own conversation identifier for this session, when it was
    /// recorded. Relaunching it reports this value so the reactivated row
    /// keeps (or records) it; the resume finds the source row by its canopy
    /// id, never by this value.
    pub harness_conversation_id: Option<String>,
}

impl From<&InteractiveSession> for ResumableSession {
    fn from(session: &InteractiveSession) -> Self {
        Self {
            id: session.id.clone(),
            name: session.name.clone(),
            cli: session.cli.clone(),
            last_active: session.started_at.clone(),
            working_dir: session.working_dir.clone(),
            args: session.args.clone(),
            harness_conversation_id: session.harness_conversation_id.clone(),
        }
    }
}

/// Navigation state for the session-resume picker. Index/scroll math is
/// delegated to the shared selection model (`tui::selection`) rather than
/// reimplemented here.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SessionResumePicker {
    pub sessions: Vec<ResumableSession>,
    pub index: usize,
    pub scroll: usize,
    /// When true, a final `"other…"` row follows `sessions` to open the
    /// harness's own resume picker (`resume_args`).
    pub allow_other: bool,
}

impl SessionResumePicker {
    pub fn new(sessions: Vec<ResumableSession>) -> Self {
        Self {
            sessions,
            index: 0,
            scroll: 0,
            allow_other: false,
        }
    }

    pub fn with_other(sessions: Vec<ResumableSession>) -> Self {
        Self {
            sessions,
            index: 0,
            scroll: 0,
            allow_other: true,
        }
    }

    pub fn total_rows(&self) -> usize {
        self.sessions.len() + usize::from(self.allow_other)
    }

    pub fn move_selection(&mut self, forward: bool, visible_rows: usize) {
        let (index, scroll) = crate::tui::selection::move_selection(
            self.index,
            self.scroll,
            self.total_rows(),
            visible_rows,
            forward,
        );
        self.index = index;
        self.scroll = scroll;
    }

    pub fn selected(&self) -> Option<&ResumableSession> {
        self.sessions.get(self.index)
    }
}

pub(crate) fn build_resumed_session_args(
    original_args: Option<&str>,
    interactive_args: Option<&str>,
    resume_args: Option<&str>,
    session_resume_cmd: Option<&str>,
    yolo_flag: Option<&str>,
    harness_conversation_id: Option<&str>,
) -> Option<String> {
    let original_args = original_args.map(str::trim).filter(|args| !args.is_empty());
    let inter_args = interactive_args
        .map(str::trim)
        .filter(|args| !args.is_empty());
    let resume_args = resume_args.map(str::trim).filter(|args| !args.is_empty());
    let session_resume_cmd = session_resume_cmd
        .map(str::trim)
        .filter(|args| !args.is_empty());
    let conversation_id = harness_conversation_id
        .map(str::trim)
        .filter(|id| !id.is_empty());
    let had_yolo = yolo_flag
        .is_some_and(|flag| original_args.is_some_and(|args| args_contain_sequence(args, flag)));

    // Resume by identity: the stored harness conversation id rebuilds the
    // resume command line at every startup (`resume <uuid>`), so each
    // session relaunches its own conversation instead of the workspace's
    // newest one. A stale resume fragment in the original args (a `resume
    // --last` recorded before args were preserved) is stripped in favor of
    // the rebuilt identity sequence — it names the wrong session.
    if let (Some(cmd), Some(id)) = (session_resume_cmd, conversation_id) {
        let resume_seq = format!("{cmd} {id}");
        if original_args.is_some_and(|args| args_contain_sequence(args, &resume_seq)) {
            return finish(original_args, yolo_flag, had_yolo);
        }
        let stripped = original_args.or(inter_args).map(|args| {
            let mut cleaned = args.to_string();
            if let Some(resume) = resume_args {
                cleaned = strip_sequence_tokens(&cleaned, resume);
            }
            strip_sequence_tokens(&cleaned, cmd)
        });
        let base_args = join_args(stripped.as_deref(), Some(&resume_seq));
        return finish(base_args.as_deref(), yolo_flag, had_yolo);
    }

    // A bare `session_resume_cmd` alone (`claude --resume`) opens the
    // harness's conversation picker instead of resuming anything: a session
    // with no recorded id relaunches its own command line with the resume
    // token stripped, and records its fresh conversation id on launch.
    let bare_resume_cmd = match (session_resume_cmd, conversation_id) {
        (Some(cmd), None) if resume_args == session_resume_cmd => Some(cmd),
        _ => None,
    };
    if let Some(cmd) = bare_resume_cmd {
        let stripped = original_args
            .or(inter_args)
            .map(|args| strip_sequence_tokens(args, cmd));
        let base_args = stripped.filter(|args| !args.trim().is_empty());
        return finish(base_args.as_deref(), yolo_flag, had_yolo);
    }

    let already_resume_args = original_args.is_some_and(|args| {
        resume_args.is_some_and(|resume| args_contain_sequence(args, resume))
            || session_resume_cmd.is_some_and(|cmd| args_contain_sequence(args, cmd))
    });

    let base_args = if already_resume_args {
        original_args.map(str::to_string)
    } else if resume_args.is_some() {
        join_args(original_args.or(inter_args), resume_args)
    } else {
        original_args.or(inter_args).map(str::to_string)
    };

    finish(base_args.as_deref(), yolo_flag, had_yolo)
}

/// The resume args for any session: a Claude session whose stored id is dead
/// (absent or not on disk) relaunches with the bare resume flag, which opens
/// Claude's conversation picker for its workdir. Every other session keeps
/// [`build_resumed_session_args`] exactly.
pub(crate) fn build_session_resume_args(
    cli: &str,
    original_args: Option<&str>,
    interactive_args: Option<&str>,
    resume_args: Option<&str>,
    session_resume_cmd: Option<&str>,
    yolo_flag: Option<&str>,
    harness_conversation_id: Option<&str>,
) -> Option<String> {
    let dead_claude = crate::domain::models::Cli::from_str(cli).as_str() == "claude"
        && crate::sessions::claude_conversation::is_dead_claude_id(harness_conversation_id);
    if dead_claude {
        return build_dead_claude_args(
            original_args,
            interactive_args,
            resume_args,
            session_resume_cmd,
            yolo_flag,
        );
    }
    build_resumed_session_args(
        original_args,
        interactive_args,
        resume_args,
        session_resume_cmd,
        yolo_flag,
        harness_conversation_id,
    )
}

/// The launch line of a Claude session with a dead conversation id: the
/// original args with any resume fragment (the resume command token and the
/// value that follows it) removed, then the bare resume flag, then the yolo
/// flag once when the session had it. Never carries a conversation id.
pub(crate) fn build_dead_claude_args(
    original_args: Option<&str>,
    interactive_args: Option<&str>,
    resume_args: Option<&str>,
    session_resume_cmd: Option<&str>,
    yolo_flag: Option<&str>,
) -> Option<String> {
    let original_args = original_args.map(str::trim).filter(|args| !args.is_empty());
    let inter_args = interactive_args
        .map(str::trim)
        .filter(|args| !args.is_empty());
    let resume_args = resume_args.map(str::trim).filter(|args| !args.is_empty());
    let session_resume_cmd = session_resume_cmd
        .map(str::trim)
        .filter(|args| !args.is_empty());
    let had_yolo = yolo_flag
        .is_some_and(|flag| original_args.is_some_and(|args| args_contain_sequence(args, flag)));

    let mut base = original_args.or(inter_args).map(str::to_string);
    for fragment in [resume_args, session_resume_cmd].into_iter().flatten() {
        base = base.map(|args| strip_resume_fragment(&args, fragment));
    }
    let base_args = join_args(base.as_deref(), resume_args);
    finish(base_args.as_deref(), yolo_flag, had_yolo)
}

/// Remove every occurrence of `sequence` together with the single value
/// token that follows it, when that token is not a flag. A stale
/// `--resume <dead id>` therefore leaves no id behind.
fn strip_resume_fragment(args: &str, sequence: &str) -> String {
    let wanted: Vec<&str> = sequence.split_whitespace().collect();
    if wanted.is_empty() {
        return args.trim().to_string();
    }
    let tokens: Vec<&str> = args.split_whitespace().collect();
    let mut kept = Vec::new();
    let mut at = 0;
    while at < tokens.len() {
        if tokens[at..].starts_with(&wanted) {
            at += wanted.len();
            if tokens.get(at).is_some_and(|next| !next.starts_with('-')) {
                at += 1;
            }
        } else {
            kept.push(tokens[at]);
            at += 1;
        }
    }
    kept.join(" ")
}

/// Append the yolo flag when the original args carried it, then collapse
/// repeated flags so a relaunched command line is stable under relaunch:
/// every whole-token flag appears once, in first-occurrence order.
fn finish(base_args: Option<&str>, yolo_flag: Option<&str>, had_yolo: bool) -> Option<String> {
    append_flag_if_missing(base_args, yolo_flag, had_yolo)
        .map(|args| dedup_flag_tokens(&args))
        .filter(|args| !args.is_empty())
}

#[cfg(test)]
mod resume_picker_tests {
    use super::*;

    // ── ResumableSession::from ──────────────────────────────────

    fn session(id: &str, name: &str, cli: &str, started_at: &str) -> InteractiveSession {
        InteractiveSession {
            id: id.to_string(),
            name: name.to_string(),
            cli: cli.to_string(),
            working_dir: "/tmp".to_string(),
            args: None,
            started_at: started_at.to_string(),
            status: "orphaned".to_string(),
            session_type: "interactive".to_string(),
            pid: None,
            boot_id: None,
            harness_conversation_id: None,
        }
    }

    #[test]
    fn resumable_from_interactive_session_carries_identity_and_args() {
        let mut raw = session("s1", "alpha", "claude", "2026-08-19T10:00:00Z");
        raw.args = Some("--resume-me".into());

        let view = ResumableSession::from(&raw);

        assert_eq!(view.id, "s1");
        assert_eq!(view.name, "alpha");
        assert_eq!(view.cli, "claude");
        assert_eq!(view.last_active, "2026-08-19T10:00:00Z");
        assert_eq!(view.working_dir, "/tmp");
        assert_eq!(view.args.as_deref(), Some("--resume-me"));
    }

    // ── SessionResumePicker ─────────────────────────────────────

    // ── append_flag_if_missing: never duplicate ────────────────
    // (dedup lives in `append_flag_if_missing`; these pin its contract)

    #[test]
    fn append_flag_if_missing_never_duplicates_a_present_flag() {
        assert_eq!(
            append_flag_if_missing(Some("--provider echo --yolo"), Some("--yolo"), true).as_deref(),
            Some("--provider echo --yolo"),
            "a present flag stays exactly once"
        );
        assert_eq!(
            append_flag_if_missing(Some("--yolo resume uuid-aaa"), Some("--yolo"), true).as_deref(),
            Some("--yolo resume uuid-aaa"),
            "a resume whose recorded args carry the flag launches it once"
        );
        assert_eq!(
            append_flag_if_missing(Some("--provider echo --yolo2"), Some("--yolo"), true)
                .as_deref(),
            Some("--provider echo --yolo2 --yolo"),
            "only a whole-argument match counts"
        );
        assert_eq!(
            append_flag_if_missing(Some("--provider echo"), Some("--yolo"), true).as_deref(),
            Some("--provider echo --yolo"),
            "a missing flag is still appended once"
        );
        assert_eq!(
            append_flag_if_missing(Some("--provider echo"), Some("--yolo"), false).as_deref(),
            Some("--provider echo"),
            "yolo mode off appends nothing"
        );
        assert_eq!(
            append_flag_if_missing(None, Some("--yolo"), true).as_deref(),
            Some("--yolo"),
            "no base args still yields the flag alone"
        );
        assert_eq!(
            append_flag_if_missing(Some("--provider echo"), None, true).as_deref(),
            Some("--provider echo"),
            "a harness without a yolo flag is unchanged"
        );
    }

    #[test]
    fn picker_selecting_second_row_yields_its_session_id() {
        let rows = vec![
            ResumableSession {
                id: "s1".into(),
                name: "alpha".into(),
                cli: "claude".into(),
                last_active: "2026-08-19T12:00:00Z".into(),
                working_dir: "/tmp".into(),
                args: None,
                harness_conversation_id: None,
            },
            ResumableSession {
                id: "s2".into(),
                name: "beta".into(),
                cli: "codex".into(),
                last_active: "2026-08-19T11:00:00Z".into(),
                working_dir: "/tmp".into(),
                args: None,
                harness_conversation_id: None,
            },
        ];
        let mut picker = SessionResumePicker::new(rows);

        picker.move_selection(true, 6);

        assert_eq!(picker.selected().map(|s| s.id.as_str()), Some("s2"));
    }

    // ── build_resumed_session_args: resume by identity ───────────────

    /// muse-shaped registry config: `resume --last` fallback plus the
    /// `resume <id>` identity command.
    fn muse_args(original: Option<&str>, id: Option<&str>) -> Option<String> {
        build_resumed_session_args(
            original,
            Some("--provider echo"),
            Some("resume --last"),
            Some("resume"),
            Some("--yolo"),
            id,
        )
    }

    #[test]
    fn recorded_id_resumes_that_conversation_not_last() {
        let args = muse_args(Some("--provider echo"), Some("uuid-aaa")).unwrap();
        assert_eq!(args, "--provider echo resume uuid-aaa");
        assert!(
            !args.contains("--last"),
            "an identity resume must never carry the shared fallback: {args}"
        );
    }

    #[test]
    fn recorded_id_without_original_args_uses_interactive_args() {
        let args = muse_args(None, Some("uuid-aaa")).unwrap();
        assert_eq!(args, "--provider echo resume uuid-aaa");
    }

    #[test]
    fn stale_last_fallback_in_original_args_is_dropped_for_identity_resume() {
        // A `resume --last` recorded before args were preserved names the
        // wrong session: rebuilding by id drops it instead of appending.
        let args = muse_args(Some("--provider echo resume --last"), Some("uuid-aaa")).unwrap();
        assert_eq!(args, "--provider echo resume uuid-aaa");
        assert_eq!(args.matches("resume").count(), 1);
    }

    #[test]
    fn identity_resume_keeps_the_yolo_flag_once() {
        let args = muse_args(Some("--provider echo --yolo"), Some("uuid-aaa")).unwrap();
        assert_eq!(args, "--provider echo --yolo resume uuid-aaa");
    }

    #[test]
    fn identity_resume_is_idempotent() {
        let args = muse_args(Some("--provider echo resume uuid-aaa"), Some("uuid-aaa")).unwrap();
        assert_eq!(args, "--provider echo resume uuid-aaa");
    }

    #[test]
    fn missing_id_falls_back_to_last() {
        let args = muse_args(Some("--provider echo"), None).unwrap();
        assert_eq!(args, "--provider echo resume --last");
    }

    #[test]
    fn missing_resume_cmd_ignores_the_id() {
        let args = build_resumed_session_args(
            Some("--tui"),
            None,
            Some("--continue"),
            None,
            None,
            Some("uuid-aaa"),
        )
        .unwrap();
        assert_eq!(args, "--tui --continue");
    }

    #[test]
    fn whitespace_id_is_no_id() {
        let args = muse_args(Some("--provider echo"), Some("  ")).unwrap();
        assert_eq!(args, "--provider echo resume --last");
    }

    // ── Claude: bare `--resume` opens the picker, `--resume <id>` resumes ──

    /// Claude-shaped registry config: bare `--resume` as both fallback and
    /// identity command, plus the stacking yolo flag from the incident.
    fn claude_args(original: Option<&str>, id: Option<&str>) -> Option<String> {
        build_resumed_session_args(
            original,
            Some("--chat"),
            Some("--resume"),
            Some("--resume"),
            Some("--dangerously-skip-permissions"),
            id,
        )
    }

    #[test]
    fn claude_without_id_restarts_fresh_without_resume() {
        let args = claude_args(Some("--chat"), None).unwrap();
        assert_eq!(args, "--chat");
        assert!(
            !args.split_whitespace().any(|arg| arg == "--resume"),
            "no bare resume token may survive: {args}"
        );
    }

    #[test]
    fn claude_without_id_strips_a_recorded_bare_resume() {
        let args = claude_args(Some("--chat --resume"), None).unwrap();
        assert_eq!(args, "--chat");
    }

    #[test]
    fn claude_with_id_resumes_that_conversation_once_with_yolo_once() {
        let args = claude_args(
            Some("--chat --dangerously-skip-permissions"),
            Some("uuid-claude-1"),
        )
        .unwrap();
        assert_eq!(
            args,
            "--chat --dangerously-skip-permissions --resume uuid-claude-1"
        );
        assert_eq!(
            args.matches("--dangerously-skip-permissions").count(),
            1,
            "the yolo flag appears once: {args}"
        );
        assert_eq!(args.matches("--resume").count(), 1);
    }

    #[test]
    fn claude_identity_resume_is_stable_across_three_rounds() {
        let first = claude_args(Some("--chat"), Some("uuid-claude-1")).unwrap();
        let second = claude_args(Some(&first), Some("uuid-claude-1")).unwrap();
        let third = claude_args(Some(&second), Some("uuid-claude-1")).unwrap();
        assert_eq!(first, "--chat --resume uuid-claude-1");
        assert_eq!(second, first);
        assert_eq!(third, first);

        let already = "--dangerously-skip-permissions --resume uuid-claude-1";
        let r1 = claude_args(Some(already), Some("uuid-claude-1")).unwrap();
        let r2 = claude_args(Some(&r1), Some("uuid-claude-1")).unwrap();
        let r3 = claude_args(Some(&r2), Some("uuid-claude-1")).unwrap();
        assert_eq!(r1, already);
        assert_eq!(r2, already);
        assert_eq!(r3, already);
    }

    #[test]
    fn claude_stacked_yolo_and_resume_collapse_to_one_each() {
        let args = claude_args(
            Some(
                "--dangerously-skip-permissions --resume \
                 --dangerously-skip-permissions --dangerously-skip-permissions",
            ),
            Some("uuid-claude-1"),
        )
        .unwrap();
        assert_eq!(
            args,
            "--dangerously-skip-permissions --resume uuid-claude-1"
        );
    }

    #[test]
    fn picker_navigation_wraps_and_never_panics() {
        let rows = vec![
            ResumableSession {
                id: "s1".into(),
                name: "alpha".into(),
                cli: "claude".into(),
                last_active: "2026-08-19T12:00:00Z".into(),
                working_dir: "/tmp".into(),
                args: None,
                harness_conversation_id: None,
            },
            ResumableSession {
                id: "s2".into(),
                name: "beta".into(),
                cli: "codex".into(),
                last_active: "2026-08-19T11:00:00Z".into(),
                working_dir: "/tmp".into(),
                args: None,
                harness_conversation_id: None,
            },
        ];
        let mut picker = SessionResumePicker::new(rows);

        picker.move_selection(false, 6);
        assert_eq!(picker.selected().map(|s| s.id.as_str()), Some("s2"));

        picker.move_selection(true, 6);
        assert_eq!(picker.selected().map(|s| s.id.as_str()), Some("s1"));
    }

    // ── dead Claude conversation ids ─────────────────────────────

    const YOLO: &str = "--dangerously-skip-permissions";

    fn dead_claude(original: Option<&str>) -> Option<String> {
        build_dead_claude_args(
            original,
            Some("--chat"),
            Some("--resume"),
            Some("--resume"),
            Some(YOLO),
        )
    }

    #[test]
    fn dead_claude_relaunch_resumes_the_picker_once_with_yolo_once() {
        let args = dead_claude(Some("--chat --dangerously-skip-permissions")).unwrap();
        assert_eq!(args, "--chat --dangerously-skip-permissions --resume");
        assert_eq!(args.matches("--resume").count(), 1);
        assert_eq!(args.matches(YOLO).count(), 1);
    }

    #[test]
    fn dead_claude_relaunch_drops_a_stale_resume_id() {
        let args = dead_claude(Some(
            "--chat --resume 0badc0de-dead --dangerously-skip-permissions",
        ))
        .unwrap();
        assert!(!args.contains("0badc0de-dead"), "dead id leaked: {args}");
        assert_eq!(args.matches("--resume").count(), 1);
        assert_eq!(args.matches(YOLO).count(), 1);
    }

    #[test]
    fn dead_claude_relaunch_without_original_args_uses_interactive_args() {
        let args = dead_claude(None).unwrap();
        assert_eq!(args, "--chat --resume");
    }

    #[test]
    fn session_resume_args_route_a_dead_claude_id_to_the_picker() {
        let args = build_session_resume_args(
            "claude",
            Some("--chat"),
            Some("--chat"),
            Some("--resume"),
            Some("--resume"),
            Some(YOLO),
            None,
        )
        .unwrap();
        assert_eq!(args, "--chat --resume");
    }

    #[test]
    fn session_resume_args_leave_other_harnesses_unchanged() {
        let via_wrapper = build_session_resume_args(
            "muse",
            Some("--provider echo"),
            Some("--provider echo"),
            Some("resume --last"),
            Some("resume"),
            Some("--yolo"),
            Some("uuid-aaa"),
        );
        let direct = build_resumed_session_args(
            Some("--provider echo"),
            Some("--provider echo"),
            Some("resume --last"),
            Some("resume"),
            Some("--yolo"),
            Some("uuid-aaa"),
        );
        assert_eq!(via_wrapper, direct);
    }
}
