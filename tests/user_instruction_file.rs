//! Source guard: the canopy-block injection code must not hardcode any
//! harness user instruction file path; paths come only from the registry.

use std::path::Path;

#[test]
fn canopy_block_source_contains_no_hardcoded_harness_paths() {
    let instruction_file_src = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/domain/instruction_file.rs"),
    )
    .expect("read src/domain/instruction_file.rs");

    // Scan the whole file: the canopy block, the amend, the legacy stripping
    // and the injection functions all live there.
    let forbidden = [
        concat!(".claude/", "CLAUDE.md"),
        concat!(".codex/", "AGENTS.md"),
        concat!(".gemini/", "GEMINI.md"),
        concat!(".config/", "opencode"),
        concat!(".kiro/", "steering"),
    ];
    for needle in &forbidden {
        assert!(
            !instruction_file_src.contains(needle),
            "canopy-block code must not hardcode harness path {needle}"
        );
    }
}
