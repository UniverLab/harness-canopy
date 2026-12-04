//! Ready prompts for interactive sessions (tabs + F5 menu).
//!
//! The set is the prompt builder (a special action item) followed by
//! canopy's five built-in prompts — shipped in the binary as static
//! constants, inserted as-is — followed by every `*.md` file under
//! `<canopy_dir>/prompts/quick/`, named by its file stem and sorted
//! alphabetically. A user file whose stem matches a built-in name overrides
//! that built-in's body while keeping its built-in slot; other user files
//! appear after the built-ins.

use std::path::Path;

/// Tab label of the prompt-builder action item.
pub const BUILDER_NAME: &str = "Builder";

/// Fixed one-line preview of the prompt-builder action item in the F5 menu.
pub const BUILDER_PREVIEW: &str = "Open the interactive prompt builder";

/// Built-in ready prompts, shipped in the binary and inserted as-is.
pub const CONTEXT_BODY: &str = "Read the Canopy skill (`canopy skill`) and gather full workspace context (recent git history, project structure, and `intelligence_get_context`), then summarize what matters for the next step.";
pub const SAVE_BODY: &str = "Distill durable facts, patterns, and decisions from this session and persist them to Canopy Intelligence (`intelligence_upsert`), then report what was saved.";
pub const SCHEDULE_BODY: &str = "Schedule an event or reminder in Canopy Calendar (`calendar`) or a session follow-up (`scheduled_prompts`); ask for the time/delay and details if not yet provided.";
pub const GRAPH_BODY: &str = "Review `canopy skill get canopy-graph-design` and design or audit a reusable Canopy graph for the current recurring workflow.";
pub const TUTOR_BODY: &str = "Switch into tutor mode (`canopy skill get tutor`): align on my current understanding with a few targeted questions first, then teach step by step through questions rather than lecturing.";

fn builtin_slots() -> Vec<(&'static str, &'static str)> {
    vec![
        ("context", CONTEXT_BODY),
        ("save", SAVE_BODY),
        ("schedule", SCHEDULE_BODY),
        ("graph", GRAPH_BODY),
        ("tutor", TUTOR_BODY),
    ]
}

/// One entry of the ready-prompt set: the prompt builder (which opens the
/// builder dialog instead of inserting text) or a named prompt body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickItem {
    Builder,
    Prompt { name: String, body: String },
}

impl QuickItem {
    /// Tab/menu label (`Builder` for the action item, the stem for prompts).
    pub fn name(&self) -> &str {
        match self {
            QuickItem::Builder => BUILDER_NAME,
            QuickItem::Prompt { name, .. } => name,
        }
    }

    /// Insertable body, `None` for the builder action item.
    pub fn body(&self) -> Option<&str> {
        match self {
            QuickItem::Builder => None,
            QuickItem::Prompt { body, .. } => Some(body),
        }
    }

    /// One-line menu preview: the fixed builder string, or the prompt's
    /// first non-empty trimmed line truncated with `…` to `max_width`.
    pub fn preview(&self, max_width: usize) -> String {
        match self {
            QuickItem::Builder => truncate_preview(BUILDER_PREVIEW, max_width),
            QuickItem::Prompt { body, .. } => {
                let first = body
                    .lines()
                    .map(str::trim)
                    .find(|line| !line.is_empty())
                    .unwrap_or("");
                truncate_preview(first, max_width)
            }
        }
    }
}

fn truncate_preview(text: &str, max_width: usize) -> String {
    if text.chars().count() <= max_width {
        return text.to_string();
    }
    if max_width <= 1 {
        return String::new();
    }
    let kept: String = text.chars().take(max_width.saturating_sub(1)).collect();
    format!("{kept}…")
}

/// Load the full set: the builder, the five built-ins (a
/// `quick/<name>.md` file overrides the matching built-in's body in place),
/// then every other `quick/*.md` file sorted by stem.
pub fn load(canopy_dir: &Path) -> Vec<QuickItem> {
    let dir = crate::domain::prompts::quick_dir(canopy_dir);
    let overrides = read_quick_dir(&dir);
    let mut items = vec![QuickItem::Builder];
    for (name, body) in builtin_slots() {
        let body = overrides
            .get(name)
            .cloned()
            .unwrap_or_else(|| body.to_string());
        items.push(QuickItem::Prompt {
            name: name.to_string(),
            body,
        });
    }
    let mut extra: Vec<(String, String)> = overrides
        .into_iter()
        .filter(|(name, _)| !builtin_slots().iter().any(|(slot, _)| slot == name))
        .collect();
    extra.sort_by(|left, right| left.0.cmp(&right.0));
    for (name, body) in extra {
        items.push(QuickItem::Prompt { name, body });
    }
    items
}

fn read_quick_dir(dir: &Path) -> std::collections::HashMap<String, String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return std::collections::HashMap::new();
    };
    let mut out = std::collections::HashMap::new();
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
        if let Ok(body) = std::fs::read_to_string(&path) {
            out.insert(stem, body);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_order_is_builder_then_builtins() {
        let dir = tempfile::tempdir().unwrap();
        let items = load(dir.path());
        let names: Vec<&str> = items.iter().map(QuickItem::name).collect();
        assert_eq!(
            names,
            vec!["Builder", "context", "save", "schedule", "graph", "tutor",]
        );
    }

    #[test]
    fn builtins_contain_the_daily_driver_instructions() {
        let dir = tempfile::tempdir().unwrap();
        let items = load(dir.path());
        let prompts: Vec<(&str, &str)> = items
            .iter()
            .filter_map(|item| Some((item.name(), item.body()?)))
            .collect();
        assert_eq!(
            prompts,
            vec![
                ("context", CONTEXT_BODY),
                ("save", SAVE_BODY),
                ("schedule", SCHEDULE_BODY),
                ("graph", GRAPH_BODY),
                ("tutor", TUTOR_BODY),
            ]
        );
        assert!(CONTEXT_BODY.contains("recent git history, project structure"));
        assert!(CONTEXT_BODY.contains("intelligence_get_context"));
        assert!(SAVE_BODY.contains("intelligence_upsert"));
        assert!(SCHEDULE_BODY.contains("calendar") && SCHEDULE_BODY.contains("scheduled_prompts"));
        assert!(GRAPH_BODY.contains("canopy skill get canopy-graph-design"));
        assert!(TUTOR_BODY.contains("targeted questions first"));
    }

    #[test]
    fn user_file_matching_builtin_overrides_body_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let quick = crate::domain::prompts::quick_dir(dir.path());
        std::fs::create_dir_all(&quick).unwrap();
        std::fs::write(quick.join("context.md"), "my context text").unwrap();

        let items = load(dir.path());
        let names: Vec<&str> = items.iter().map(QuickItem::name).collect();
        assert_eq!(
            names,
            vec!["Builder", "context", "save", "schedule", "graph", "tutor",]
        );
        let context = items.iter().find(|item| item.name() == "context").unwrap();
        assert_eq!(context.body(), Some("my context text"));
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
            vec!["Builder", "context", "save", "schedule", "graph", "tutor", "apple", "zebra",]
        );
    }

    #[test]
    fn builder_preview_is_fixed_and_prompt_preview_is_first_line() {
        assert_eq!(
            QuickItem::Builder.preview(80),
            "Open the interactive prompt builder"
        );
        let item = QuickItem::Prompt {
            name: "x".to_string(),
            body: "\n  hello world  \nsecond line".to_string(),
        };
        assert_eq!(item.preview(80), "hello world");
    }

    #[test]
    fn preview_truncates_with_ellipsis() {
        let item = QuickItem::Prompt {
            name: "x".to_string(),
            body: "abcdefghij".to_string(),
        };
        assert_eq!(item.preview(5), "abcd…");
        assert_eq!(item.preview(10), "abcdefghij");
    }
}
