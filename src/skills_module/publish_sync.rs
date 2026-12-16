//! Keeps the published `skills/canopy/SKILL.md` (installed by `npx skills add`)
//! in step with the baked template `canopy_skill.md`.
//!
//! The published copy is the template with the `canopy_version` line removed,
//! because that line is only meaningful once the binary renders it.

const TEMPLATE: &str = include_str!("canopy_skill.md");
const PUBLISHED: &str = include_str!("../../skills/canopy/SKILL.md");
const VERSION_LINE: &str = "canopy_version: {{VERSION}}";

/// The template with every `canopy_version: {{VERSION}}` line dropped,
/// keeping the remaining line endings intact.
fn template_without_version_line(template: &str) -> String {
    template
        .split_inclusive('\n')
        .filter(|line| line.trim_end_matches(['\r', '\n']) != VERSION_LINE)
        .collect()
}

fn normalise(text: &str) -> String {
    text.replace("\r\n", "\n")
}

#[test]
fn published_skill_matches_baked_template() {
    let expected = normalise(&template_without_version_line(TEMPLATE));
    let actual = normalise(PUBLISHED);
    assert_eq!(
        actual, expected,
        "skills/canopy/SKILL.md has drifted from src/skills_module/canopy_skill.md: \
         regenerate the published copy by removing the `{VERSION_LINE}` line from the template"
    );
}
