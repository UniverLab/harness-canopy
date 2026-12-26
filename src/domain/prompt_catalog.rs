//! Loading the [`PromptCatalog`] the hub resolves draft choices against.
//!
//! The sources mirror the TUI pickers exactly: registered projects from the
//! database (the Project picker), `*.md` files under
//! `<canopy_dir>/prompts/nodes/` (graph-node presets, for hub-side draft
//! composition), and directory skills plus the configured skill store
//! (the Skills picker). Read fresh on every load — no caching — so an
//! external edit shows up immediately, exactly like the pickers.

use std::collections::HashSet;
use std::path::Path;

use crate::db::Database;

use super::prompt_draft::{
    format_project_block, PresetEntry, ProjectEntry, PromptCatalog, SkillEntry,
};

impl PromptCatalog {
    /// Load the full catalog: projects from `db`, presets from
    /// `<canopy_dir>/prompts/nodes/`, skills from `workdir`'s
    /// `.agents/skills` plus the global one and the store configured in
    /// `canopy_dir`.
    pub fn load(db: &Database, workdir: &Path, canopy_dir: &Path) -> anyhow::Result<PromptCatalog> {
        Ok(PromptCatalog {
            presets: collect_node_prompt_entries(&super::prompts::nodes_dir(canopy_dir)),
            skills: collect_skill_entries(workdir, canopy_dir),
            projects: load_project_entries(db)?,
        })
    }
}

fn load_project_entries(db: &Database) -> anyhow::Result<Vec<ProjectEntry>> {
    let mut entries: Vec<ProjectEntry> = db
        .list_projects()?
        .into_iter()
        .map(|project| ProjectEntry {
            hash: project.hash.clone(),
            name: project.name.clone(),
            path: project.path.clone(),
            block: format_project_block(&project),
        })
        .collect();
    entries.sort_by(|left, right| left.name.cmp(&right.name).then(left.path.cmp(&right.path)));
    Ok(entries)
}

/// Collect graph-node prompt presets: every `*.md` file under `dir`
/// (typically `~/.canopy/prompts/nodes/`), sorted by name, with the file's
/// first non-empty line as the preview. A missing directory yields an empty
/// list rather than an error; an unreadable file is skipped rather than
/// aborting the whole listing.
pub(crate) fn collect_node_prompt_entries(dir: &Path) -> Vec<PresetEntry> {
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries: Vec<PresetEntry> = read_dir
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().extension().and_then(|e| e.to_str()) == Some("md"))
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_stem()?.to_str()?.to_string();
            let content = std::fs::read_to_string(&path).ok()?;
            let preview = content
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or("")
                .to_string();
            Some(PresetEntry {
                name,
                preview,
                content,
            })
        })
        .collect();
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    entries
}

/// Collect skills from the project directory, the global directory and the
/// configured store. The store is the single source of truth: a disk skill
/// whose name the store carries is skipped (the store entry wins), and a
/// disk skill that is not a redirect stub is skipped too, so a stale
/// installed copy can never shadow the store. Redirect stubs surface as
/// `canopy:<name>` entries pointing at the store fetch.
pub(crate) fn collect_skill_entries(workdir: &Path, canopy_dir: &Path) -> Vec<SkillEntry> {
    let config = super::canopy_config::CanopyConfig::load(canopy_dir);
    let store = crate::dynamic_skills::SkillStore::from_config(canopy_dir, &config.skills);
    let store_list = store.list_local();
    let store_names: HashSet<String> = store_list.iter().map(|skill| skill.name.clone()).collect();
    let mut entries: Vec<SkillEntry> = Vec::new();
    let project = workdir.join(".agents").join("skills");
    scan_skill_dir(&project, &store_names, &mut entries);
    if let Some(global) = dirs::home_dir().map(|h| h.join(".agents").join("skills")) {
        if global != project {
            scan_skill_dir(&global, &store_names, &mut entries);
        }
    }
    for skill in &store_list {
        entries.push(SkillEntry {
            name: skill.name.clone(),
            label: format!("canopy:{}", skill.name),
        });
    }
    entries
}

/// Add one directory's redirect stubs: every subdirectory holding skill
/// instructions contributes `canopy:<name>` iff its name is not in the
/// store set (the store entry already covers it) and its `SKILL.md` is a
/// redirect stub. Plain stale copies contribute nothing.
fn scan_skill_dir(dir: &Path, store_names: &HashSet<String>, out: &mut Vec<SkillEntry>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(raw_name) = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        if store_names.contains(&raw_name) {
            continue;
        }
        if crate::skills_module::find_skill_instructions(&path).is_none() {
            continue;
        }
        if !crate::skills_module::is_redirect_stub(&path) {
            continue;
        }
        out.push(SkillEntry {
            name: raw_name.clone(),
            label: format!("canopy:{raw_name}"),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_skill(dir: &Path, body: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), body).unwrap();
    }

    #[test]
    fn catalog_prefers_store_over_stale_disk_copy() {
        let work = tempfile::tempdir().unwrap();
        let canopy = tempfile::tempdir().unwrap();
        write_skill(
            &work.path().join(".agents/skills/texforge"),
            "stale disk copy",
        );
        write_skill(
            &canopy.path().join("cache/skills/texforge"),
            "---\ndescription: \"Texforge skill.\"\n---\n# texforge\n",
        );

        let entries = collect_skill_entries(work.path(), canopy.path());

        let named: Vec<&SkillEntry> = entries
            .iter()
            .filter(|entry| entry.name == "texforge")
            .collect();
        assert_eq!(named.len(), 1, "store entry wins, disk copy adds nothing");
        assert_eq!(named[0].label, "canopy:texforge");
        assert!(!entries.iter().any(|entry| entry.label == "skill:texforge"));
    }

    #[test]
    fn redirect_stub_surfaces_as_canopy_entry() {
        let work = tempfile::tempdir().unwrap();
        let canopy = tempfile::tempdir().unwrap();
        write_skill(
            &work.path().join(".agents/skills/beta"),
            &crate::skills_module::redirect_stub("beta"),
        );

        let entries = collect_skill_entries(work.path(), canopy.path());

        assert!(entries
            .iter()
            .any(|entry| entry.name == "beta" && entry.label == "canopy:beta"));
        assert!(!entries.iter().any(|entry| entry.label == "skill:beta"));
    }
}
