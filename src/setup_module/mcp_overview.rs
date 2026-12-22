//! Readable MCP overview for setup: one sentence plus one row per harness.
//!
//! This replaces the old numbered-column matrix (a server-by-harness grid
//! plus a separate numbered legend), which was hard to scan.

use crate::config::PlatformMcpConfig;

/// Width used when the terminal size cannot be determined.
const FALLBACK_WIDTH: usize = 80;
/// Minimum usable width; anything narrower falls back to [`FALLBACK_WIDTH`].
const MIN_WIDTH: usize = 20;

/// One harness row: display name plus where its MCP config was written.
/// `config_path` is already formatted for display.
pub(crate) struct OverviewHarness<'a> {
    pub name: &'a str,
    pub config_path: &'a str,
}

/// Terminal width in columns, falling back to 80 when it cannot be read.
pub(crate) fn term_width() -> usize {
    let width = ratatui::crossterm::terminal::size()
        .map(|(cols, _)| cols as usize)
        .unwrap_or(FALLBACK_WIDTH);
    if width < MIN_WIDTH {
        FALLBACK_WIDTH
    } else {
        width
    }
}

/// Word-wrap `text` to `width` columns. Words longer than the width are
/// split so no output line exceeds it (long paths still wrap). Never
/// returns an empty vec.
pub(crate) fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut current_len = 0usize;
    for piece in split_long_words(text, width) {
        let piece_len = piece.chars().count();
        if current.is_empty() {
            current.push_str(piece);
            current_len = piece_len;
        } else if current_len + 1 + piece_len <= width {
            current.push(' ');
            current.push_str(piece);
            current_len += 1 + piece_len;
        } else {
            lines.push(std::mem::take(&mut current));
            current.push_str(piece);
            current_len = piece_len;
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// Split each whitespace-separated word into width-sized chunks, so one
/// long path or token cannot overflow the width.
fn split_long_words(text: &str, width: usize) -> Vec<&str> {
    let mut pieces = Vec::new();
    for word in text.split_whitespace() {
        let mut rest = word;
        while rest.chars().count() > width {
            let boundary = rest
                .char_indices()
                .nth(width)
                .map(|(index, _)| index)
                .unwrap_or(rest.len());
            let (head, tail) = rest.split_at(boundary);
            pieces.push(head);
            rest = tail;
        }
        pieces.push(rest);
    }
    pieces
}

/// One row per selected harness: its name and what was configured in it.
/// `servers` is the shared configured server list (names only, never file
/// contents). Wraps to the terminal width.
pub(crate) fn format_mcp_overview(selected: &[OverviewHarness<'_>], servers: &[String]) -> String {
    format_mcp_overview_at_width(selected, servers, term_width())
}

/// [`format_mcp_overview`] with an explicit width, for tests.
pub(crate) fn format_mcp_overview_at_width(
    rows: &[OverviewHarness<'_>],
    servers: &[String],
    width: usize,
) -> String {
    let mut out = String::new();
    for wrapped in wrap("Each listed harness can now use canopy's tools.", width) {
        out.push_str(&wrapped);
        out.push('\n');
    }
    let servers = servers.join(", ");
    for row in rows {
        let line = if servers.is_empty() {
            format!(
                "{}: canopy MCP servers configured in {}",
                row.name, row.config_path
            )
        } else {
            format!(
                "{}: canopy MCP servers configured in {} ({})",
                row.name, row.config_path, servers
            )
        };
        for wrapped in wrap(&line, width) {
            out.push_str(&wrapped);
            out.push('\n');
        }
    }
    out
}

/// Render the overview from extracted platform configs: one row per harness
/// with the servers actually present across the configs.
pub(crate) fn format_mcp_overview_configs(all_configs: &[PlatformMcpConfig]) -> String {
    let servers: Vec<String> = all_configs
        .iter()
        .flat_map(|c| c.servers.iter().map(|s| s.name.clone()))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let rows: Vec<OverviewHarness<'_>> = all_configs
        .iter()
        .map(|c| OverviewHarness {
            name: c.platform.as_str(),
            config_path: c.config_path.as_str(),
        })
        .collect();
    format_mcp_overview(&rows, &servers)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn harness<'a>(name: &'a str, config_path: &'a str) -> OverviewHarness<'a> {
        OverviewHarness { name, config_path }
    }

    fn servers() -> Vec<String> {
        vec![
            "canopy".to_string(),
            "filesystem".to_string(),
            "fetch".to_string(),
        ]
    }

    #[test]
    fn overview_starts_with_meaning_sentence_and_one_row_per_harness() {
        let rows = vec![
            harness("opencode", "~/.config/opencode/opencode.json"),
            harness("claude", "~/.claude.json"),
        ];
        let out = format_mcp_overview_at_width(&rows, &servers(), 120);
        let mut lines = out.lines();
        assert_eq!(
            lines.next().unwrap(),
            "Each listed harness can now use canopy's tools."
        );
        let rest: Vec<&str> = lines.collect();
        assert_eq!(rest.len(), 2);
        assert!(rest[0].starts_with("opencode: canopy MCP servers configured in "));
        assert!(rest[0].contains("(canopy, filesystem, fetch)"));
        assert!(rest[1].starts_with("claude: canopy MCP servers configured in "));
    }

    #[test]
    fn overview_uses_terminal_width_by_default() {
        let rows = vec![harness("opencode", "~/.config/opencode/opencode.json")];
        let out = format_mcp_overview(&rows, &servers());
        assert!(
            out.starts_with("Each listed harness can now use canopy's tools.\n"),
            "{out}"
        );
        assert!(
            out.contains("opencode: canopy MCP servers configured in "),
            "{out}"
        );
    }

    #[test]
    fn overview_has_no_numeric_legend() {
        let rows = vec![harness("opencode", "~/.config/opencode/opencode.json")];
        let out = format_mcp_overview_at_width(&rows, &servers(), 120);
        assert!(!out.contains("Platforms:"), "legend must be gone:\n{out}");
        for line in out.lines().skip(1) {
            assert!(
                line.starts_with("opencode:"),
                "every row names its harness:\n{out}"
            );
        }
    }

    #[test]
    fn overview_wraps_at_given_width() {
        let rows = vec![harness(
            "some-very-long-harness-name",
            "~/.config/somewhere/deeply/nested/configuration-file.json",
        )];
        let out = format_mcp_overview_at_width(&rows, &servers(), 40);
        assert!(out.lines().count() > 2, "long row must wrap:\n{out}");
        for line in out.lines() {
            assert!(
                line.chars().count() <= 40,
                "line exceeds width 40: {line:?}\n{out}"
            );
        }
    }

    #[test]
    fn wrap_short_text_is_one_line() {
        assert_eq!(wrap("hello world", 80), vec!["hello world".to_string()]);
    }

    #[test]
    fn wrap_empty_text_gives_one_empty_line() {
        assert_eq!(wrap("", 40), vec![String::new()]);
    }
}
