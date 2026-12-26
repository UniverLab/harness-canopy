//! Registry-health check: every registered project is re-examined on disk.
//!
//! A project whose directory still exists is `ok` (any stale candidate is
//! cleared); one whose directory is gone becomes `missing_path` with an
//! optional remap candidate. The check never deletes a project or any of its
//! Intelligence nodes — history stays intact so `project remap` can re-key it
//! later. Only the `ok` → `missing_path` transition writes a warn-level
//! activity entry, so later checks never repeat the warning.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::db::Database;
use crate::domain::project::{HEALTH_MISSING, HEALTH_OK};

/// A project whose stored health state changed during
/// [`Database::check_project_health`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectHealthTransition {
    pub hash: String,
    pub path: String,
    pub previous_status: String,
    pub new_status: String,
    pub remap_candidate: Option<String>,
}

impl Database {
    /// Walk every registered project in hash order, refresh its health row,
    /// and return the rows whose status changed. Best-effort per row: the
    /// scan roots only decide the candidate, never whether a project counts
    /// as missing.
    pub fn check_project_health(
        &self,
        scan_roots: &[PathBuf],
    ) -> Result<Vec<ProjectHealthTransition>> {
        let mut projects = self.list_projects()?;
        projects.sort_by(|a, b| a.hash.cmp(&b.hash));
        let now = chrono::Utc::now().timestamp();
        let mut transitions = Vec::new();
        for project in &projects {
            if Path::new(&project.path).exists() {
                if project.is_missing() {
                    self.mark_project_ok(&project.hash, now)?;
                    transitions.push(ProjectHealthTransition {
                        hash: project.hash.clone(),
                        path: project.path.clone(),
                        previous_status: project.health_status.clone(),
                        new_status: HEALTH_OK.to_string(),
                        remap_candidate: None,
                    });
                } else if project.remap_candidate.is_some() {
                    self.mark_project_ok(&project.hash, now)?;
                } else {
                    self.touch_project_checked(&project.hash, now)?;
                }
            } else {
                let candidate = suggest_remap_candidate(&project.path, scan_roots);
                if !project.is_missing() {
                    self.mark_project_missing(&project.hash, candidate.as_deref(), now)?;
                    self.log_missing_project(&project.path, candidate.as_deref());
                    transitions.push(ProjectHealthTransition {
                        hash: project.hash.clone(),
                        path: project.path.clone(),
                        previous_status: project.health_status.clone(),
                        new_status: HEALTH_MISSING.to_string(),
                        remap_candidate: candidate,
                    });
                } else {
                    self.refresh_missing_candidate(&project.hash, candidate.as_deref(), now)?;
                }
            }
        }
        Ok(transitions)
    }

    /// Every project currently considered missing, in hash order.
    pub fn missing_projects(&self) -> Result<Vec<crate::domain::project::Project>> {
        let mut projects = self.list_projects()?;
        projects.retain(|p| p.is_missing());
        projects.sort_by(|a, b| a.hash.cmp(&b.hash));
        Ok(projects)
    }

    fn mark_project_ok(&self, hash: &str, now: i64) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow::anyhow!("Lock poisoned: {}", e))?;
        conn.execute(
            "UPDATE projects SET health_status = 'ok', last_checked_at = ?2,
             remap_candidate = NULL WHERE hash = ?1",
            rusqlite::params![hash, now],
        )?;
        Ok(())
    }

    fn touch_project_checked(&self, hash: &str, now: i64) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow::anyhow!("Lock poisoned: {}", e))?;
        conn.execute(
            "UPDATE projects SET last_checked_at = ?2 WHERE hash = ?1",
            rusqlite::params![hash, now],
        )?;
        Ok(())
    }

    fn mark_project_missing(&self, hash: &str, candidate: Option<&str>, now: i64) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow::anyhow!("Lock poisoned: {}", e))?;
        conn.execute(
            "UPDATE projects SET health_status = 'missing_path', last_checked_at = ?2,
             remap_candidate = ?3 WHERE hash = ?1",
            rusqlite::params![hash, now, candidate],
        )?;
        Ok(())
    }

    fn refresh_missing_candidate(
        &self,
        hash: &str,
        candidate: Option<&str>,
        now: i64,
    ) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow::anyhow!("Lock poisoned: {}", e))?;
        conn.execute(
            "UPDATE projects SET last_checked_at = ?2, remap_candidate = ?3
             WHERE hash = ?1",
            rusqlite::params![hash, now, candidate],
        )?;
        Ok(())
    }

    /// One warn-level activity entry for a newly missing project. Best-effort:
    /// a logging failure must never fail the health check itself.
    fn log_missing_project(&self, path: &str, candidate: Option<&str>) {
        let message = match candidate {
            Some(target) => {
                format!("Project directory {path} is missing; candidate remap target: {target}")
            }
            None => format!("Project directory {path} is missing"),
        };
        if let Err(e) =
            self.insert_activity_log_entry(path, "project-health", None, "warn", &message, None)
        {
            tracing::warn!("Could not log missing project {path}: {e}");
        }
    }
}

/// Propose a remap target for a missing project path: a directory with the
/// same basename that contains a `.git` entry, found among the children of
/// the former parent directory and the direct children of each scan root (no
/// recursion). Exactly one match proposes it; zero or several propose
/// nothing — ambiguity never guesses.
fn suggest_remap_candidate(missing_path: &str, scan_roots: &[PathBuf]) -> Option<String> {
    let missing = Path::new(missing_path);
    let basename = missing.file_name()?;
    let mut matches = BTreeSet::new();
    if let Some(parent) = missing.parent() {
        collect_basename_matches(parent, basename, missing, &mut matches);
    }
    for root in scan_roots {
        collect_basename_matches(root, basename, missing, &mut matches);
    }
    if matches.len() == 1 {
        matches.into_iter().next()
    } else {
        None
    }
}

/// Insert `dir`'s direct children named `basename` (other than `missing`
/// itself) that contain a `.git` entry into `matches`.
fn collect_basename_matches(
    dir: &Path,
    basename: &std::ffi::OsStr,
    missing: &Path,
    matches: &mut BTreeSet<String>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name() != basename {
            continue;
        }
        let path = entry.path();
        if path.as_os_str() == missing.as_os_str() {
            continue;
        }
        if !path.is_dir() || !path.join(".git").exists() {
            continue;
        }
        matches.insert(path.to_string_lossy().to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::project::Project;

    fn test_db() -> Database {
        let dir = tempfile::tempdir().unwrap();
        Database::new(&dir.path().join("test.db")).unwrap()
    }

    fn register(db: &Database, path: impl AsRef<str>) -> Project {
        let path = path.as_ref();
        let project = Project {
            hash: format!("hash-{}", path.replace('/', "-")),
            path: path.to_string(),
            name: path.to_string(),
            description: None,
            tags: None,
            indexed_at: None,
            created_at: chrono::Utc::now().timestamp(),
            health_status: HEALTH_OK.to_string(),
            last_checked_at: None,
            remap_candidate: None,
        };
        db.upsert_project(&project).unwrap();
        project
    }

    #[test]
    fn existing_directory_stays_ok_and_records_check_time() {
        let db = test_db();
        let dir = tempfile::tempdir().unwrap();
        register(&db, dir.path().to_string_lossy());

        let transitions = db.check_project_health(&[]).unwrap();

        assert!(transitions.is_empty());
        let stored = db.list_projects().unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].health_status, HEALTH_OK);
        assert!(stored[0].last_checked_at.is_some());
        assert!(stored[0].remap_candidate.is_none());
    }

    #[test]
    fn deleted_directory_becomes_missing_with_no_candidate() {
        let db = test_db();
        let missing = "/definitely/does/not/exist/proj".to_string();
        let project = register(&db, &missing);

        let transitions = db.check_project_health(&[]).unwrap();

        assert_eq!(transitions.len(), 1);
        assert_eq!(transitions[0].hash, project.hash);
        assert_eq!(transitions[0].previous_status, HEALTH_OK);
        assert_eq!(transitions[0].new_status, HEALTH_MISSING);
        assert_eq!(transitions[0].remap_candidate, None);
        let stored = db.get_project(&project.hash).unwrap().unwrap();
        assert!(stored.is_missing());
        assert!(stored.last_checked_at.is_some());
        assert_eq!(stored.remap_candidate, None);
    }

    #[test]
    fn moved_project_finds_git_sibling_under_scan_root() {
        let db = test_db();
        let roots = tempfile::tempdir().unwrap();
        let target = roots.path().join("moved-proj");
        std::fs::create_dir_all(target.join(".git")).unwrap();
        let missing = roots.path().join("old-parent").join("moved-proj");
        register(&db, missing.to_string_lossy());

        let transitions = db
            .check_project_health(&[roots.path().to_path_buf()])
            .unwrap();

        assert_eq!(transitions.len(), 1);
        let candidate = transitions[0].remap_candidate.clone().unwrap();
        assert_eq!(
            candidate,
            target.to_string_lossy().to_string(),
            "the scan root's direct child with the same basename wins"
        );
        let stored = db.get_project(&transitions[0].hash).unwrap().unwrap();
        assert_eq!(stored.remap_candidate.as_deref(), Some(candidate.as_str()));
    }

    #[test]
    fn ambiguous_candidates_leave_candidate_empty() {
        let db = test_db();
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        for root in [&first, &second] {
            std::fs::create_dir_all(root.path().join("dup-proj").join(".git")).unwrap();
        }
        let missing = first.path().join("elsewhere").join("dup-proj");
        register(&db, missing.to_string_lossy());

        let transitions = db
            .check_project_health(&[first.path().to_path_buf(), second.path().to_path_buf()])
            .unwrap();

        assert_eq!(transitions.len(), 1);
        assert_eq!(transitions[0].remap_candidate, None);
        assert!(db.missing_projects().unwrap()[0].remap_candidate.is_none());
    }

    #[test]
    fn restored_directory_returns_to_ok_and_clears_candidate() {
        let db = test_db();
        let outer = tempfile::tempdir().unwrap();
        let path = outer.path().join("back-proj");
        register(&db, path.to_string_lossy());
        assert_eq!(db.check_project_health(&[]).unwrap().len(), 1);

        std::fs::create_dir_all(&path).unwrap();
        let transitions = db.check_project_health(&[]).unwrap();

        assert_eq!(transitions.len(), 1);
        assert_eq!(transitions[0].previous_status, HEALTH_MISSING);
        assert_eq!(transitions[0].new_status, HEALTH_OK);
        let stored = db.get_project(&transitions[0].hash).unwrap().unwrap();
        assert!(!stored.is_missing());
        assert_eq!(stored.remap_candidate, None);
    }

    #[test]
    fn repeat_checks_log_only_one_warning() {
        let db = test_db();
        register(&db, "/gone/missing-proj");

        db.check_project_health(&[]).unwrap();
        db.check_project_health(&[]).unwrap();

        let entries = db
            .list_activity_log_entries("/gone/missing-proj", 10)
            .unwrap();
        let warnings: Vec<_> = entries
            .iter()
            .filter(|e| e.source == "project-health" && e.kind == "warn")
            .collect();
        assert_eq!(
            warnings.len(),
            1,
            "later checks must not repeat the warning"
        );
    }

    #[test]
    fn missing_projects_lists_only_missing_in_hash_order() {
        let db = test_db();
        let dir = tempfile::tempdir().unwrap();
        register(&db, dir.path().to_string_lossy());
        register(&db, "/gone/proj-b");
        register(&db, "/gone/proj-a");
        db.check_project_health(&[]).unwrap();

        let missing = db.missing_projects().unwrap();

        assert_eq!(missing.len(), 2);
        assert!(missing.iter().all(|p| p.is_missing()));
        let hashes: Vec<_> = missing.iter().map(|p| p.hash.clone()).collect();
        let mut sorted = hashes.clone();
        sorted.sort();
        assert_eq!(hashes, sorted);
        let _ = dir;
    }

    #[test]
    fn non_git_basename_match_is_not_a_candidate() {
        let db = test_db();
        let roots = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(roots.path().join("plain-proj")).unwrap();
        register(
            &db,
            roots
                .path()
                .join("old")
                .join("plain-proj")
                .to_string_lossy(),
        );

        let transitions = db
            .check_project_health(&[roots.path().to_path_buf()])
            .unwrap();

        assert_eq!(transitions.len(), 1);
        assert_eq!(transitions[0].remap_candidate, None);
    }

    #[test]
    fn stale_candidate_on_ok_project_clears_silently() {
        let db = test_db();
        let dir = tempfile::tempdir().unwrap();
        let project = register(&db, dir.path().to_string_lossy());
        db.refresh_missing_candidate(&project.hash, Some("/elsewhere"), 1)
            .unwrap();

        let transitions = db.check_project_health(&[]).unwrap();

        assert!(
            transitions.is_empty(),
            "clearing a stale candidate is not a status transition"
        );
        let stored = db.get_project(&project.hash).unwrap().unwrap();
        assert_eq!(stored.health_status, HEALTH_OK);
        assert_eq!(stored.remap_candidate, None);
    }
}
