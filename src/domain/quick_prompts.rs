//! Ready prompts for interactive sessions (tiles + F5 menu).
//!
//! The set is canopy's seven built-in prompts — shipped in the binary as
//! static constants, inserted as-is — followed by every `*.md` file under
//! `<canopy_dir>/prompts/quick/`, named by its file stem and sorted
//! alphabetically. A user file whose stem matches a built-in name overrides
//! that built-in's description and body while keeping its built-in slot;
//! other user files appear after the built-ins.

use std::collections::HashMap;
use std::path::Path;

/// Built-in ready-prompt descriptions (used in hover tooltips and the F5 menu).
pub const CONTEXT_DESC: &str = "Get oriented before acting";
pub const SAVE_DESC: &str = "Persist what this session learned";
pub const SCHEDULE_DESC: &str = "Schedule a reminder or follow-up";
pub const GRAPH_DESC: &str = "Turn this workflow into a graph";
pub const TUTOR_DESC: &str = "Learn one topic, then a 3-question check";
pub const RECAP_DESC: &str = "Short recap for a phone";
pub const HANDOFF_DESC: &str = "Hand this work to another session";

/// Built-in ready prompts, shipped in the binary and inserted as-is.
pub const CONTEXT_BODY: &str = "Get oriented in this workspace before you change anything: load the light Canopy context (`intelligence_get_context` with scope light), read the project's AGENTS.md or CLAUDE.md, the last 10 commits and `git status`. Deliver a report of at most five lines: what this project is, what changed recently, what is in progress, and the one open question that blocks the next step. Change nothing.";
pub const SAVE_BODY: &str = "Persist what this session learned that a future session will need. Before writing, search Intelligence (`intelligence_search`) and update an existing entry instead of adding a duplicate. Save only facts, decisions with their reason, and lessons from mistakes; never transient state, what git already records, or secrets. Deliver the list of every entry you saved or updated, with its id.";
pub const SCHEDULE_BODY: &str = "Schedule a follow-up. If I gave a time, use it; otherwise ask me once for when and what. A message for a session goes through `scheduled_prompts`; a dated event goes to the Canopy calendar. Deliver the confirmation: what was scheduled, its id, and the exact time in my local time and in UTC.";
pub const GRAPH_BODY: &str = "Turn the workflow we just repeated into a Canopy graph. Read the graph-design skill first. Deliver a design: the nodes (deterministic checks first, agents only where judgement is needed), the edges with their conditions, the crews and the hooks. Wait for my OK before creating anything.";
pub const TUTOR_BODY: &str = "Teach me one topic in at most eight short turns. Read the tutor skill first. Ask me which topic if I have not said it, and place my level with at most three questions. Teach one idea per turn, each ending in one question I answer. Then deliver a three-question check on the topic, grade my answers right or wrong with the correct answer for each, and close with two lists: what I can now explain, and what to learn next.";
pub const RECAP_BODY: &str = "Deliver a recap of this session for someone reading on a phone, in the language we are speaking: what is done (with ids, links or paths), what is running, what is blocked and why, and the decisions waiting for me. Problems first, then the rest. Short bullets, no preamble.";
pub const HANDOFF_BODY: &str = "Hand this work to another session with canopy's handoff. Write it so the receiving session can continue without asking me anything: the goal, the current state with exact ids, branches and paths, what is running and how it reports back, the rules in force, and the next three steps in order. If canopy's tools are here, save it with `session` (action `handoff_save`: goal, state, running_work, report_back, rules, steps as exactly three strings, in_seconds 0 so it delivers now). If I have not named the receiving session, list the live sessions with `session` (action `list`), ask me once which one receives it, and wait; then pass target_session_name. If canopy's tools are not available, write the handoff to a file the next session will read and say its path. End by stating the handoff id or file path and the session that received it.";

fn builtin_slots() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        ("context", CONTEXT_DESC, CONTEXT_BODY),
        ("schedule", SCHEDULE_DESC, SCHEDULE_BODY),
        ("save", SAVE_DESC, SAVE_BODY),
        ("graph", GRAPH_DESC, GRAPH_BODY),
        ("tutor", TUTOR_DESC, TUTOR_BODY),
        ("recap", RECAP_DESC, RECAP_BODY),
        ("handoff", HANDOFF_DESC, HANDOFF_BODY),
    ]
}

/// One entry of the ready-prompt set: a named prompt body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickItem {
    Prompt {
        name: String,
        description: String,
        body: String,
    },
}

impl QuickItem {
    /// Tile/menu label (the prompt's file stem).
    pub fn name(&self) -> &str {
        let QuickItem::Prompt { name, .. } = self;
        name
    }

    /// One-line description used by tile hover and the F5 menu.
    pub fn description(&self) -> &str {
        let QuickItem::Prompt { description, .. } = self;
        description
    }

    /// Insertable body.
    pub fn body(&self) -> Option<&str> {
        let QuickItem::Prompt { body, .. } = self;
        Some(body)
    }

    /// One-line menu preview: the item's description truncated with `…` to `max_width`.
    pub fn preview(&self, max_width: usize) -> String {
        truncate_preview(self.description(), max_width)
    }
}

pub(crate) fn truncate_preview(text: &str, max_width: usize) -> String {
    if text.chars().count() <= max_width {
        return text.to_string();
    }
    if max_width <= 1 {
        return String::new();
    }
    let kept: String = text.chars().take(max_width.saturating_sub(1)).collect();
    format!("{kept}…")
}

/// Parse a user quick-prompt file into `(description, body)`.
///
/// When the file begins with `---`...`---` front-matter, a `description:`
/// field inside it supplies the description (trimmed, outer matching `"`/`'`
/// stripped) and the front-matter block plus leading line breaks are stripped
/// from `body`; otherwise the description falls back to the first non-empty
/// trimmed line of the body.
pub fn parse_quick_file(s: &str) -> (String, String) {
    if let Some((header, body)) = split_front_matter(s) {
        let desc = front_matter_description(header)
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| first_non_empty_line(body));
        return (desc, body.to_string());
    }
    (first_non_empty_line(s), s.to_string())
}

fn split_front_matter(s: &str) -> Option<(&str, &str)> {
    let after_open = s
        .strip_prefix("---\n")
        .or_else(|| s.strip_prefix("---\r\n"))?;
    let mut offset = 0;
    for line in after_open.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']).trim();
        if trimmed == "---" {
            let header = &after_open[..offset];
            let rest = &after_open[offset + line.len()..];
            let body = rest.trim_start_matches(['\r', '\n']);
            return Some((header, body));
        }
        offset += line.len();
    }
    None
}

fn front_matter_description(header: &str) -> Option<String> {
    for line in header.lines() {
        let Some(rest) = line.trim().strip_prefix("description:") else {
            continue;
        };
        let trimmed = rest.trim();
        let unquoted = strip_matching_quotes(trimmed).trim();
        if !unquoted.is_empty() {
            return Some(unquoted.to_string());
        }
    }
    None
}

fn strip_matching_quotes(s: &str) -> &str {
    let bytes = s.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        return &s[1..s.len() - 1];
    }
    s
}

fn first_non_empty_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .to_string()
}

/// Load the full set: the seven built-ins (a `quick/<name>.md` file
/// overrides the matching built-in's description and body in place), then
/// every other `quick/*.md` file sorted by stem.
pub fn load(canopy_dir: &Path) -> Vec<QuickItem> {
    let dir = crate::domain::prompts::quick_dir(canopy_dir);
    let mut overrides = read_quick_dir(&dir);
    let slots = builtin_slots();
    let mut items = Vec::new();
    for (name, desc, body) in &slots {
        let (description, body) = overrides
            .remove(*name)
            .unwrap_or_else(|| ((*desc).to_string(), (*body).to_string()));
        items.push(QuickItem::Prompt {
            name: (*name).to_string(),
            description,
            body,
        });
    }
    let mut extra: Vec<(String, (String, String))> = overrides.into_iter().collect();
    extra.sort_by(|left, right| left.0.cmp(&right.0));
    for (name, (description, body)) in extra {
        items.push(QuickItem::Prompt {
            name,
            description,
            body,
        });
    }
    items
}

/// The item named `name` in the current set (the same order and rules as
/// [`load`]), or `None` for an unknown name.
pub fn find(canopy_dir: &Path, name: &str) -> Option<QuickItem> {
    load(canopy_dir)
        .into_iter()
        .find(|item| item.name() == name)
}

fn read_quick_dir(dir: &Path) -> HashMap<String, (String, String)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return HashMap::new();
    };
    let mut out = HashMap::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("md") {
            continue;
        }
        let Some(stem) = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        if let Ok(raw) = std::fs::read_to_string(&path) {
            out.insert(stem, parse_quick_file(&raw));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_order_is_builtins() {
        let dir = tempfile::tempdir().unwrap();
        let items = load(dir.path());
        let names: Vec<&str> = items.iter().map(QuickItem::name).collect();
        assert_eq!(
            names,
            vec!["context", "schedule", "save", "graph", "tutor", "recap", "handoff"]
        );
    }

    #[test]
    fn builtins_have_exact_descriptions_bodies_and_no_canopy_skill_cli() {
        let dir = tempfile::tempdir().unwrap();
        let items = load(dir.path());
        let prompts: Vec<(&str, &str, &str)> = items
            .iter()
            .map(|item| {
                let QuickItem::Prompt {
                    name,
                    description,
                    body,
                } = item;
                (name.as_str(), description.as_str(), body.as_str())
            })
            .collect();
        assert_eq!(
            prompts,
            vec![
                ("context", CONTEXT_DESC, CONTEXT_BODY),
                ("schedule", SCHEDULE_DESC, SCHEDULE_BODY),
                ("save", SAVE_DESC, SAVE_BODY),
                ("graph", GRAPH_DESC, GRAPH_BODY),
                ("tutor", TUTOR_DESC, TUTOR_BODY),
                ("recap", RECAP_DESC, RECAP_BODY),
                ("handoff", HANDOFF_DESC, HANDOFF_BODY),
            ]
        );
        for (name, desc, body) in &prompts {
            assert!(!desc.is_empty(), "{name} description must not be empty");
            assert!(
                !body.contains("canopy skill"),
                "{name} body must not shell out to `canopy skill`: {body}"
            );
        }
        assert!(CONTEXT_BODY.contains("intelligence_get_context"));
        assert!(SAVE_BODY.contains("intelligence_search"));
        assert!(SCHEDULE_BODY.contains("scheduled_prompts"));
        assert!(GRAPH_BODY.contains("Read the graph-design skill first"));
        assert!(TUTOR_BODY.contains("Read the tutor skill first"));
        assert!(RECAP_BODY.contains("reading on a phone"));
        assert!(HANDOFF_BODY.contains("next three steps in order"));
        assert!(HANDOFF_BODY.contains("`session` (action `handoff_save`"));
        assert!(HANDOFF_BODY.contains("`session` (action `list`)"));
        assert!(HANDOFF_BODY.contains("target_session_name"));
        assert!(HANDOFF_BODY.contains("ask me once"));
    }

    #[test]
    fn user_file_matching_builtin_overrides_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let quick = crate::domain::prompts::quick_dir(dir.path());
        std::fs::create_dir_all(&quick).unwrap();
        std::fs::write(quick.join("context.md"), "my context text").unwrap();

        let items = load(dir.path());
        let names: Vec<&str> = items.iter().map(QuickItem::name).collect();
        assert_eq!(
            names,
            vec!["context", "schedule", "save", "graph", "tutor", "recap", "handoff"]
        );
        let context = items.iter().find(|item| item.name() == "context").unwrap();
        assert_eq!(context.body(), Some("my context text"));
        assert_eq!(context.description(), "my context text");
    }

    #[test]
    fn other_user_files_appear_after_builtins_sorted() {
        let dir = tempfile::tempdir().unwrap();
        let quick = crate::domain::prompts::quick_dir(dir.path());
        std::fs::create_dir_all(&quick).unwrap();
        std::fs::write(quick.join("zebra.md"), "z").unwrap();
        std::fs::write(quick.join("apple.md"), "a").unwrap();

        let items = load(dir.path());
        let names: Vec<&str> = items.iter().map(QuickItem::name).collect();
        assert_eq!(
            names,
            vec![
                "context", "schedule", "save", "graph", "tutor", "recap", "handoff", "apple",
                "zebra"
            ]
        );
    }

    #[test]
    fn user_file_front_matter_description_is_used_and_stripped_from_body() {
        let raw =
            "---\ndescription: \"Check PR readiness\"\n---\n\nInspect the diff.\nList blockers.\n";
        let (desc, body) = parse_quick_file(raw);
        assert_eq!(desc, "Check PR readiness");
        assert_eq!(body, "Inspect the diff.\nList blockers.\n");

        let single_quoted = "---\r\ndescription: 'Single quoted'\r\n---\r\nLine 1\r\n";
        let (desc_sq, body_sq) = parse_quick_file(single_quoted);
        assert_eq!(desc_sq, "Single quoted");
        assert_eq!(body_sq, "Line 1\r\n");
    }

    #[test]
    fn user_file_without_description_falls_back_to_first_line() {
        let (desc, body) = parse_quick_file("\n  hello world  \nsecond line");
        assert_eq!(desc, "hello world");
        assert_eq!(body, "\n  hello world  \nsecond line");

        let fm_no_desc = "---\ntitle: ignored\n---\nFirst body line\nSecond line";
        let (desc2, body2) = parse_quick_file(fm_no_desc);
        assert_eq!(desc2, "First body line");
        assert_eq!(body2, "First body line\nSecond line");
    }

    #[test]
    fn prompt_preview_uses_description() {
        let item = QuickItem::Prompt {
            name: "x".to_string(),
            description: "short summary".to_string(),
            body: "different body".to_string(),
        };
        assert_eq!(item.preview(80), "short summary");
    }

    #[test]
    fn preview_truncates_with_ellipsis() {
        let item = QuickItem::Prompt {
            name: "x".to_string(),
            description: "abcdefghij".to_string(),
            body: "abcdefghij".to_string(),
        };
        assert_eq!(item.preview(5), "abcd…");
        assert_eq!(item.preview(10), "abcdefghij");
    }
}
