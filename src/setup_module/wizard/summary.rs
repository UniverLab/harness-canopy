//! Final setup summary: harnesses ready to use, harnesses that still need a
//! sign-in, harnesses Canopy cannot verify, where the configuration was
//! saved, and the next step. Long lists collapse by count and every line
//! wraps to the terminal width.

use crate::setup_module::mcp_overview::wrap;
use std::path::Path;

/// Lists longer than this collapse to a count plus the first two names.
const MAX_NAMES: usize = 6;

/// Build the final summary in spec order: ready harnesses, harnesses that
/// still need a sign-in (with the sign-in commands), harnesses that cannot be
/// checked, where the configuration was saved, and the next step. Empty
/// groups other than "ready" are left out.
pub(crate) fn build_summary(
    signed_in: &[String],
    needs_sign_in: &[String],
    cannot_check: &[String],
    canopy_dir: &Path,
    width: usize,
) -> String {
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!("Ready to use: {}", summarize_names(signed_in)));
    if !needs_sign_in.is_empty() {
        lines.push(format!(
            "Still needs sign-in: {}. Sign in with `canopy setup --login <name>` for each, then re-check with `canopy setup --check-logins`.",
            summarize_names(needs_sign_in)
        ));
    }
    if !cannot_check.is_empty() {
        lines.push(format!(
            "Canopy cannot verify sign-in for: {}.",
            summarize_names(cannot_check)
        ));
    }
    lines.push(format!(
        "Configuration saved to {}.",
        canopy_dir.join("config.toml").display()
    ));
    lines.push(
        "Next step: install your first graph with `canopy graph install <slug>`, then open it with `canopy`.".to_string(),
    );
    let mut out = String::new();
    for line in lines {
        for wrapped in wrap(&line, width) {
            out.push_str(&wrapped);
            out.push('\n');
        }
    }
    out
}

/// Join names, collapsing long lists to a count plus the first two names.
fn summarize_names(names: &[String]) -> String {
    if names.is_empty() {
        return "(none)".to_string();
    }
    if names.len() <= MAX_NAMES {
        return names.join(", ");
    }
    format!(
        "{} harnesses: {}, {} +{} more",
        names.len(),
        names[0],
        names[1],
        names.len() - 2
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn summary_follows_spec_order() {
        let out = build_summary(
            &names(&["opencode"]),
            &names(&["claude"]),
            &names(&["mystery"]),
            Path::new("/home/user/.canopy"),
            200,
        );
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 5, "{out}");
        assert!(lines[0].starts_with("Ready to use: opencode"), "{out}");
        assert!(lines[1].starts_with("Still needs sign-in: claude"), "{out}");
        assert!(lines[1].contains("canopy setup --login <name>"), "{out}");
        assert!(lines[1].contains("canopy setup --check-logins"), "{out}");
        assert!(
            lines[2].starts_with("Canopy cannot verify sign-in for: mystery"),
            "{out}"
        );
        assert!(
            lines[3].starts_with("Configuration saved to /home/user/.canopy/config.toml"),
            "{out}"
        );
        assert!(lines[4].contains("canopy graph install <slug>"), "{out}");
        assert!(lines[4].contains("`canopy`"), "{out}");
    }

    #[test]
    fn summary_omits_empty_sign_in_and_verify_groups() {
        let out = build_summary(&names(&["opencode"]), &[], &[], Path::new("/tmp/x"), 200);
        assert!(!out.contains("Still needs sign-in"), "{out}");
        assert!(!out.contains("cannot verify"), "{out}");
        assert!(out.contains("Ready to use: opencode"), "{out}");
    }

    #[test]
    fn summary_never_lists_unverifiable_harnesses_as_not_ready() {
        let out = build_summary(&[], &[], &names(&["mystery"]), Path::new("/tmp/x"), 200);
        assert!(out.contains("Ready to use: (none)"), "{out}");
        assert!(
            out.contains("Canopy cannot verify sign-in for: mystery"),
            "{out}"
        );
        assert!(!out.contains("Still needs sign-in"), "{out}");
    }

    #[test]
    fn summary_collapses_long_lists_by_count() {
        let many = names(&["a", "b", "c", "d", "e", "f", "g", "h"]);
        let out = build_summary(&many, &[], &[], Path::new("/tmp/x"), 200);
        assert!(out.contains("8 harnesses: a, b +6 more"), "{out}");
        assert!(!out.contains(", g"), "{out}");
    }

    #[test]
    fn summary_wraps_to_width() {
        let out = build_summary(
            &names(&["opencode", "claude", "codex", "gemini", "qwen"]),
            &names(&["copilot", "kilocode", "rovo"]),
            &names(&["zed", "vim"]),
            Path::new("/home/user/.canopy"),
            40,
        );
        for line in out.lines() {
            assert!(
                line.chars().count() <= 40,
                "line exceeds width 40: {line:?}\n{out}"
            );
        }
    }
}
