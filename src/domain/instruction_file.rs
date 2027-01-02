//! Global instruction files and the idempotent canopy block amend.
//!
//! Sandbox mode is removed: the only surviving mechanism is the injection
//! into each harness global instruction file. The platform registry baseline
//! sidecar (`~/.canopy/registry-baseline.toml`) resolves which file belongs
//! to which harness; missing, symlinked and non-regular files are skipped,
//! so HOME credentials and MCP auth material are never touched.

use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

/// Delimiters of the canopy block inside an instruction file. The block is
/// the only canopy text written there; a file holds exactly one.
pub const PROTOCOL_BEGIN: &str = "<!-- canopy:protocol:begin -->";
pub const PROTOCOL_END: &str = "<!-- canopy:protocol:end -->";

/// Legacy delimiters of the old canopy skill pointer. Never written any more:
/// they are stripped on every write and on uninstall.
const LEGACY_SKILL_BEGIN: &str = "<!-- canopy:skill:begin -->";
const LEGACY_SKILL_END: &str = "<!-- canopy:skill:end -->";

static INSTRUCTION_LOCK: Mutex<()> = Mutex::new(());

/// Idempotently amend `content` with the canopy protocol block. Legacy skill
/// blocks are removed, the first protocol block is replaced in place (the rest
/// of the file is byte-identical, including any newline after the end marker),
/// and any further protocol blocks are removed. Without a block, one is
/// appended at the end after one blank line. Running it twice with the same
/// protocol returns the same string as running it once.
pub fn amend_with_protocol(content: &str, protocol: &str) -> String {
    let without_legacy = remove_all(content, LEGACY_SKILL_BEGIN, LEGACY_SKILL_END);
    let amended = amend_block(&without_legacy, protocol, PROTOCOL_BEGIN, PROTOCOL_END);
    let Some((_, end)) = find_block(&amended, PROTOCOL_BEGIN, PROTOCOL_END) else {
        return amended;
    };
    let tail = &amended[end..];
    let mut cleaned = remove_all(tail, PROTOCOL_BEGIN, PROTOCOL_END);
    if cleaned.is_empty() && tail.ends_with('\n') {
        cleaned.push('\n');
    }
    format!("{}{cleaned}", &amended[..end])
}

/// Remove every canopy block from `content`, the current protocol block and
/// any legacy skill block, returning `None` when neither marker is present.
pub fn remove_canopy_blocks(content: &str) -> Option<String> {
    find_block(content, PROTOCOL_BEGIN, PROTOCOL_END)
        .or_else(|| find_block(content, LEGACY_SKILL_BEGIN, LEGACY_SKILL_END))?;
    let without_legacy = remove_all(content, LEGACY_SKILL_BEGIN, LEGACY_SKILL_END);
    Some(remove_all(&without_legacy, PROTOCOL_BEGIN, PROTOCOL_END))
}

/// Remove every `begin`..`end` block, repeating until none is left.
fn remove_all(content: &str, begin: &str, end: &str) -> String {
    let mut current = content.to_string();
    while let Some((start, span_end)) = find_block(&current, begin, end) {
        current = remove_span(&current, start, span_end);
    }
    current
}

/// Cut the block at `start..span_end` and the blank line added before it.
fn remove_span(content: &str, start: usize, span_end: usize) -> String {
    let before = &content[..start];
    let after = &content[span_end..];
    if after.trim_matches('\n').is_empty() {
        if before.trim_matches('\n').is_empty() {
            return String::new();
        }
        return format!("{}\n", before.trim_end_matches('\n'));
    }
    let after_trimmed = after.strip_prefix('\n').unwrap_or(after);
    if before.is_empty() {
        return after_trimmed.trim_start_matches('\n').to_string();
    }
    if before.ends_with("\n\n") && after_trimmed.starts_with('\n') {
        return format!("{}{}", &before[..before.len() - 1], after_trimmed);
    }
    format!("{before}{after_trimmed}")
}

fn amend_block(content: &str, body: &str, begin: &str, end: &str) -> String {
    let block = format!("{begin}\n{body}\n{end}");
    match find_block(content, begin, end) {
        Some((start, span_end)) => {
            let mut out = String::with_capacity(content.len() + block.len());
            out.push_str(&content[..start]);
            out.push_str(&block);
            out.push_str(&content[span_end..]);
            out
        }
        None => {
            let trimmed = content.trim_end_matches('\n');
            if trimmed.is_empty() {
                block
            } else {
                format!("{trimmed}\n\n{block}\n")
            }
        }
    }
}

/// Byte span of an existing delimited block, if present. Both markers must sit
/// at the start of their line. The span is exactly [start of BEGIN, end of END)
/// — the trailing newline after END is deliberately NOT consumed, so replacing
/// the block preserves it and the amend stays idempotent.
fn find_block(content: &str, begin_marker: &str, end_marker: &str) -> Option<(usize, usize)> {
    let mut from = 0;
    while let Some(offset) = content[from..].find(begin_marker) {
        let begin = from + offset;
        let after_begin = begin + begin_marker.len();
        from = after_begin;
        if begin > 0 && !content[..begin].ends_with('\n') {
            continue;
        }
        let end = after_begin + content[after_begin..].find(end_marker)?;
        if end > after_begin && !content[after_begin..end].ends_with('\n') {
            continue;
        }
        return Some((begin, end + end_marker.len()));
    }
    None
}

/// Resolve a relative `user_instruction_file` field against `home`, rejecting
/// empty strings, absolute paths, or any `..` / root / prefix component.
pub(crate) fn resolve_user_instruction_path(home: &Path, rel: &str) -> Option<PathBuf> {
    if rel.is_empty() {
        return None;
    }
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() {
        return None;
    }
    if rel_path.components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return None;
    }
    Some(home.join(rel_path))
}

/// Resolve the harness's user-level instruction file from the cached registry
/// baseline under `home/.canopy`. Returns `None` when the platform is unknown,
/// has no `user_instruction_file`, or the field is empty / unsafe.
pub fn user_instruction_file(cli_name: &str, home: &Path) -> Option<PathBuf> {
    let baseline = crate::domain::registry_baseline::RegistryBaseline::load(&home.join(".canopy"))?;
    let platform = baseline.get_platform(cli_name)?;
    let rel = platform.user_instruction_file.as_deref()?;
    resolve_user_instruction_path(home, rel)
}

/// The Canopy block injected into each harness global instruction file (never
/// into repos or worktrees). It claims nothing about the current folder: it
/// asks for canopy's tools only when the session has them and the work concerns
/// canopy or a project canopy knows. Single source of truth — every injection
/// path and the prompt builder use this, never a copy.
pub fn canopy_protocol_block() -> &'static str {
    "[CANOPY]\n\
     If this session has canopy's tools and the work concerns canopy or a project canopy knows, run get_tools(scope=\"session_start\") first.\n\
     Read the canopy skill with canopy skill. At the start of the task run canopy skill list \
     and load the skills that apply with canopy skill get <name>."
}

/// Redirect message used everywhere sandbox mode used to exist: the CLI,
/// the MCP tool, and the `sandbox: true` run parameter all point here.
pub const SANDBOX_REMOVED_REDIRECT: &str = "sandbox mode removed; protocol is now injected into your harness global instruction file (see docs/global-harness-pil.md)";

/// Ensure the harness's existing regular user-level instruction file carries
/// exactly one canopy block: the current [`canopy_protocol_block`], with any
/// legacy skill block removed. Missing files, symlinks and non-regular files
/// are skipped (never created), so HOME credentials and MCP auth material are
/// untouched. Current copies are left alone.
pub fn ensure_canopy_block(cli_name: &str, home: &Path) {
    let _guard = INSTRUCTION_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let Some(path) = user_instruction_file(cli_name, home) else {
        tracing::debug!(
            cli = cli_name,
            "skipping canopy block: no user_instruction_file"
        );
        return;
    };

    if let Some(meta) = stat_regular_file(&path) {
        amend_canopy_file(&path, meta.permissions());
    }
}

fn stat_regular_file(path: &Path) -> Option<std::fs::Metadata> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            tracing::debug!(path = %path.display(), "skipping canopy block: file does not exist");
            return None;
        }
        Err(e) => {
            tracing::warn!(path = %path.display(), "failed to stat user instruction file: {e}");
            return None;
        }
    };
    if let Some(reason) = non_regular_reason(&meta) {
        tracing::debug!(path = %path.display(), "skipping canopy block: {reason}");
        return None;
    }
    Some(meta)
}

fn non_regular_reason(meta: &std::fs::Metadata) -> Option<&'static str> {
    if meta.file_type().is_symlink() {
        Some("target is a symlink")
    } else if !meta.file_type().is_file() {
        Some("target is not a regular file")
    } else {
        None
    }
}

fn amend_canopy_file(path: &Path, permissions: std::fs::Permissions) {
    let existing = match std::fs::read_to_string(path) {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(path = %path.display(), "failed to read user instruction file: {e}");
            return;
        }
    };
    let amended = amend_with_protocol(&existing, canopy_protocol_block());
    if amended == existing {
        return;
    }
    if let Err(e) = write_preserving_permissions(path, &amended, permissions) {
        tracing::warn!(path = %path.display(), "failed to update user instruction file: {e}");
    }
}

fn write_preserving_permissions(
    path: &Path,
    content: &str,
    permissions: std::fs::Permissions,
) -> std::io::Result<()> {
    use std::io::Write;
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "path has no parent")
    })?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(content.as_bytes())?;
    tmp.flush()?;
    tmp.as_file().set_permissions(permissions)?;
    tmp.persist(path).map_err(|e| e.error)?; // lint-pattern
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::setup_module::models::Platform;

    const LEGACY_SKILL_LINE: &str =
        "At the start of every task, use the canopy skill (run: canopy skill).";

    fn platform(instruction_file: Option<&str>, precedence: Vec<&str>) -> Platform {
        Platform {
            name: "claude".to_string(),
            config_path: ".claude/settings.json".to_string(),
            config_format: None,
            toml_array_format: false,
            command_format: "separate".to_string(),
            mcp_servers_key: vec![],
            deprecated_keys: vec![],
            unsupported_keys: vec![],
            fields_mapping: std::collections::HashMap::new(),
            required_fields: std::collections::HashMap::new(),
            required_field_defaults: Default::default(),
            server_extras: std::collections::HashMap::new(),
            skills_dir: None,
            instruction_file: instruction_file.map(str::to_string),
            instruction_precedence: precedence.into_iter().map(str::to_string).collect(),
            user_instruction_file: None,
            provider: None,
            tool_name: None,
            project_paths: Vec::new(),
            docs_url: None,
            free_tier: None,
            free_tier_checked_at: None,
            free_tier_source: None,
            install_paths: Vec::new(),
            install_commands: Vec::new(),
            login_command: None,
            login_check_command: None,
            login_checked_at: None,
            cli: None,
        }
    }

    fn legacy_skill_block(body: &str) -> String {
        format!("{LEGACY_SKILL_BEGIN}\n{body}\n{LEGACY_SKILL_END}")
    }

    #[test]
    fn amend_appends_block_to_empty_content() {
        assert_eq!(
            amend_with_protocol("", "P"),
            "<!-- canopy:protocol:begin -->\nP\n<!-- canopy:protocol:end -->"
        );
    }

    #[test]
    fn amend_appends_after_one_blank_line() {
        let expected =
            "# Rules\n\n<!-- canopy:protocol:begin -->\nP\n<!-- canopy:protocol:end -->\n";
        assert_eq!(amend_with_protocol("# Rules\n", "P"), expected);
        assert_eq!(amend_with_protocol("# Rules", "P"), expected);
    }

    #[test]
    fn amend_replaces_block_in_place() {
        let content =
            "# Rules\n\n<!-- canopy:protocol:begin -->\nOLD\n<!-- canopy:protocol:end -->\n\ntail\n";
        assert_eq!(
            amend_with_protocol(content, "NEW"),
            "# Rules\n\n<!-- canopy:protocol:begin -->\nNEW\n<!-- canopy:protocol:end -->\n\ntail\n"
        );
    }

    #[test]
    fn amend_is_idempotent() {
        let without_block = "# Rules\n";
        let once = amend_with_protocol(without_block, "P");
        assert_eq!(amend_with_protocol(&once, "P"), once);

        let with_block = amend_with_protocol("# Rules\n", "OLD");
        let twice = amend_with_protocol(&with_block, "OLD");
        assert_eq!(twice, with_block);
    }

    #[test]
    fn amend_replaces_stale_block_without_duplicating() {
        let content = amend_with_protocol("# Rules\n", "OLD_PROTOCOL");
        let result = amend_with_protocol(&content, "NEW_PROTOCOL");
        assert_eq!(result.matches(PROTOCOL_BEGIN).count(), 1);
        assert_eq!(result.matches(PROTOCOL_END).count(), 1);
        assert!(result.contains("NEW_PROTOCOL"));
        assert!(!result.contains("OLD_PROTOCOL"));
    }

    #[test]
    fn amend_turns_legacy_skill_block_into_one_protocol_block() {
        let content = format!("# Rules\n\n{}\n", legacy_skill_block(LEGACY_SKILL_LINE));
        let result = amend_with_protocol(&content, "P");
        assert_eq!(
            result,
            "# Rules\n\n<!-- canopy:protocol:begin -->\nP\n<!-- canopy:protocol:end -->\n"
        );
        assert!(!result.contains(LEGACY_SKILL_BEGIN));
    }

    #[test]
    fn amend_with_both_blocks_ends_with_exactly_one_protocol_block() {
        let content = format!(
            "# Rules\n\n{}\n\n{PROTOCOL_BEGIN}\nOLD\n{PROTOCOL_END}\n",
            legacy_skill_block(LEGACY_SKILL_LINE)
        );
        let result = amend_with_protocol(&content, "NEW");
        assert_eq!(result.matches(PROTOCOL_BEGIN).count(), 1);
        assert_eq!(result.matches(PROTOCOL_END).count(), 1);
        assert!(!result.contains(LEGACY_SKILL_BEGIN));
        assert!(result.contains("NEW"));
        assert!(!result.contains("OLD"));
    }

    #[test]
    fn amend_removes_extra_protocol_blocks() {
        let content = format!(
            "# Rules\n\n{PROTOCOL_BEGIN}\nA\n{PROTOCOL_END}\n\n{PROTOCOL_BEGIN}\nB\n{PROTOCOL_END}\n"
        );
        let result = amend_with_protocol(&content, "P");
        assert_eq!(
            result,
            "# Rules\n\n<!-- canopy:protocol:begin -->\nP\n<!-- canopy:protocol:end -->\n"
        );
    }

    #[test]
    fn remove_canopy_blocks_restores_original_content() {
        let original = "# Rules\n\ntail\n";
        let amended = amend_with_protocol(original, canopy_protocol_block());
        assert_eq!(remove_canopy_blocks(&amended).as_deref(), Some(original));
    }

    #[test]
    fn remove_canopy_blocks_strips_legacy_skill_block() {
        let content = format!("# Rules\n\n{}\n", legacy_skill_block(LEGACY_SKILL_LINE));
        assert_eq!(remove_canopy_blocks(&content).as_deref(), Some("# Rules\n"));
    }

    #[test]
    fn remove_canopy_blocks_none_without_marker() {
        assert_eq!(remove_canopy_blocks("# Rules\n"), None);
    }

    #[test]
    fn canopy_protocol_block_claims_nothing_about_the_current_folder() {
        let block = canopy_protocol_block();
        assert!(!block.contains("coordinated by Canopy"));
        assert!(block.contains("If this session has canopy's tools"));
        assert!(block.contains("get_tools(scope=\"session_start\")"));
    }

    #[test]
    fn amend_finds_real_block_after_an_inline_marker_mention() {
        let content = format!(
            "Note: {PROTOCOL_BEGIN} is the marker.\n\n{PROTOCOL_BEGIN}\nOLD\n{PROTOCOL_END}\n"
        );
        let result = amend_with_protocol(&content, "NEW");
        assert!(result.contains("NEW"));
        assert!(!result.contains("OLD"));
        assert_eq!(result.matches(PROTOCOL_END).count(), 1);
        assert_eq!(result.matches(&format!("\n{PROTOCOL_BEGIN}\n")).count(), 1);
    }

    fn write_baseline_with_user_file(home: &Path, cli: &str, user_instruction_file: Option<&str>) {
        let mut p = platform(None, vec![]);
        p.name = cli.to_string();
        p.user_instruction_file = user_instruction_file.map(str::to_string);
        crate::domain::registry_baseline::RegistryBaseline {
            clis: vec![],
            platforms: vec![p],
        }
        .save(&home.join(".canopy"))
        .unwrap();
    }

    fn user_file_with(home: &Path, content: &str) -> PathBuf {
        write_baseline_with_user_file(home, "testcli", Some(".testcli/USER.md"));
        let target = home.join(".testcli/USER.md");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, content).unwrap();
        target
    }

    #[test]
    fn canopy_block_missing_file_and_dir_not_created() {
        let home = tempfile::tempdir().unwrap();
        write_baseline_with_user_file(home.path(), "testcli", Some(".testcli/USER.md"));

        ensure_canopy_block("testcli", home.path());

        assert!(!home.path().join(".testcli").exists());
        assert!(!home.path().join(".testcli/USER.md").exists());
    }

    #[test]
    fn canopy_block_appends_to_existing_file() {
        let home = tempfile::tempdir().unwrap();
        let target = user_file_with(home.path(), "# My Rules\n");

        ensure_canopy_block("testcli", home.path());

        let content = std::fs::read_to_string(&target).unwrap();
        assert_eq!(
            content,
            format!(
                "# My Rules\n\n{PROTOCOL_BEGIN}\n{}\n{PROTOCOL_END}\n",
                canopy_protocol_block()
            )
        );
        assert!(!content.contains("coordinated by Canopy"));
    }

    #[test]
    fn canopy_block_second_call_is_byte_identical() {
        let home = tempfile::tempdir().unwrap();
        let target = user_file_with(home.path(), "# My Rules\n");

        ensure_canopy_block("testcli", home.path());
        let first = std::fs::read(&target).unwrap();
        ensure_canopy_block("testcli", home.path());
        let second = std::fs::read(&target).unwrap();

        assert_eq!(first, second);
    }

    #[test]
    fn canopy_block_replaces_legacy_skill_block_with_one_protocol_block() {
        let home = tempfile::tempdir().unwrap();
        let initial = format!(
            "# Before\n\n{}\n\n# After\n",
            legacy_skill_block(LEGACY_SKILL_LINE)
        );
        let target = user_file_with(home.path(), &initial);

        ensure_canopy_block("testcli", home.path());

        let content = std::fs::read_to_string(&target).unwrap();
        assert_eq!(content.matches(PROTOCOL_BEGIN).count(), 1);
        assert_eq!(content.matches(LEGACY_SKILL_BEGIN).count(), 0);
        assert!(content.starts_with("# Before\n\n"));
        assert!(content.contains("\n\n# After\n"));
    }

    #[cfg(unix)]
    #[test]
    fn canopy_block_skips_symlink() {
        let home = tempfile::tempdir().unwrap();
        write_baseline_with_user_file(home.path(), "testcli", Some(".testcli/USER.md"));
        std::fs::create_dir_all(home.path().join(".testcli")).unwrap();
        let real = home.path().join("real.md");
        std::fs::write(&real, "# Original\n").unwrap();
        let link = home.path().join(".testcli/USER.md");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        ensure_canopy_block("testcli", home.path());

        assert_eq!(std::fs::read_to_string(&real).unwrap(), "# Original\n");
    }

    #[test]
    fn canopy_block_absent_field_leaves_untouched() {
        let home = tempfile::tempdir().unwrap();
        write_baseline_with_user_file(home.path(), "testcli", None);
        let file = home.path().join(".testcli/USER.md");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "# Untouched\n").unwrap();

        assert_eq!(user_instruction_file("testcli", home.path()), None);
        ensure_canopy_block("testcli", home.path());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "# Untouched\n");
    }

    #[test]
    fn canopy_block_rejects_absolute_and_parent_dir_paths() {
        let home = tempfile::tempdir().unwrap();
        write_baseline_with_user_file(home.path(), "abscli", Some("/etc/passwd"));
        assert_eq!(user_instruction_file("abscli", home.path()), None);

        write_baseline_with_user_file(home.path(), "dotcli", Some("../escape.md"));
        assert_eq!(user_instruction_file("dotcli", home.path()), None);

        write_baseline_with_user_file(home.path(), "midcli", Some(".testcli/../../escape.md"));
        assert_eq!(user_instruction_file("midcli", home.path()), None);

        write_baseline_with_user_file(home.path(), "emptycli", Some(""));
        assert_eq!(user_instruction_file("emptycli", home.path()), None);
    }

    #[test]
    fn canopy_block_concurrent_calls_leave_exactly_one_block() {
        let home = tempfile::tempdir().unwrap();
        let target = user_file_with(
            home.path(),
            &format!(
                "# Concurrent\n\n{}\n",
                legacy_skill_block(LEGACY_SKILL_LINE)
            ),
        );

        std::thread::scope(|s| {
            let h1 = s.spawn(|| ensure_canopy_block("testcli", home.path()));
            let h2 = s.spawn(|| ensure_canopy_block("testcli", home.path()));
            h1.join().unwrap();
            h2.join().unwrap();
        });

        let content = std::fs::read_to_string(&target).unwrap();
        assert_eq!(content.matches(PROTOCOL_BEGIN).count(), 1);
        assert_eq!(content.matches(PROTOCOL_END).count(), 1);
        assert_eq!(content.matches(LEGACY_SKILL_BEGIN).count(), 0);
    }

    #[test]
    fn canopy_block_rewrites_stale_protocol_and_leaves_current_alone() {
        let home = tempfile::tempdir().unwrap();
        let target = user_file_with(
            home.path(),
            &format!("# My Rules\n\n{PROTOCOL_BEGIN}\nOLD_PROTOCOL\n{PROTOCOL_END}\n"),
        );

        ensure_canopy_block("testcli", home.path());
        let text = std::fs::read_to_string(&target).unwrap();
        assert_eq!(text.matches(PROTOCOL_BEGIN).count(), 1);
        assert!(text.contains("If this session has canopy's tools"));
        assert!(!text.contains("OLD_PROTOCOL"));

        ensure_canopy_block("testcli", home.path());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), text);
    }

    #[test]
    fn canopy_block_missing_file_is_never_created() {
        let home = tempfile::tempdir().unwrap();
        write_baseline_with_user_file(home.path(), "testcli", Some(".testcli/USER.md"));

        ensure_canopy_block("testcli", home.path());

        assert!(!home.path().join(".testcli").exists());
        assert!(!home.path().join(".testcli/USER.md").exists());
    }
}
