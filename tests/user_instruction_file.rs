//! Source guard: the skill-line injection code must not hardcode any
//! harness user instruction file path; paths come only from the registry.

use std::path::Path;

#[test]
fn skill_line_constants_contain_no_hardcoded_harness_paths() {
    let instruction_file_src = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/domain/instruction_file.rs"),
    )
    .expect("read src/domain/instruction_file.rs");

    // Scope to the new skill-block constants and functions (the repo-local
    // precedence machinery is gone with sandbox mode; only the global-file
    // injection remains).
    let consts_start = instruction_file_src
        .find("pub const SKILL_BEGIN")
        .expect("SKILL_BEGIN present");
    let consts_end = instruction_file_src[consts_start..]
        .find("pub fn canopy_protocol_block")
        .map(|off| consts_start + off)
        .expect("canopy_protocol_block present");
    let fns_start = instruction_file_src
        .find("pub fn amend_with_skill_line")
        .expect("amend_with_skill_line present");
    let fns_end = instruction_file_src[fns_start..]
        .find("fn amend_protocol_file")
        .map(|off| fns_start + off)
        .expect("amend_protocol_file present");
    let skill_section = format!(
        "{}\n{}",
        &instruction_file_src[consts_start..consts_end],
        &instruction_file_src[fns_start..fns_end]
    );

    let forbidden = [
        concat!(".claude/", "CLAUDE.md"),
        concat!(".codex/", "AGENTS.md"),
        concat!(".gemini/", "GEMINI.md"),
        concat!(".config/", "opencode"),
        concat!(".kiro/", "steering"),
    ];
    for needle in &forbidden {
        assert!(
            !skill_section.contains(needle),
            "skill-line code must not hardcode harness path {needle}"
        );
    }
}
