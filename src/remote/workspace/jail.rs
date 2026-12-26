//! The project jail for the `workspace` tool.
//!
//! Every path a remote caller names is joined to the registered project
//! root, canonicalized (so `..` and symlinks are resolved), and refused
//! unless it still lies under the root. `read` and `edit` additionally refuse
//! sensitive files by name, whatever their location in the root.

use std::path::{Component, Path, PathBuf};

use crate::domain::project::{Project, HEALTH_MISSING};

/// Files `read` and `edit` never touch, as relative paths and name patterns.
const SENSITIVE_FILES: &[&str] = &[".git/config"];
/// Directories under the root that `read` and `edit` never touch.
const SENSITIVE_DIRS: &[&str] = &[".git/hooks"];

/// The root of a registered, present project. An unregistered project or one
/// marked missing is refused, so a remote caller cannot use a stale path.
pub fn root_for_project(project: Option<Project>) -> Result<PathBuf, String> {
    let project = project.ok_or_else(|| "project is not registered".to_string())?;
    if project.health_status == HEALTH_MISSING {
        return Err("project is marked missing; remap it before using the workspace".to_string());
    }
    let root = PathBuf::from(&project.path);
    root.canonicalize()
        .map_err(|err| format!("project root is not reachable: {err}"))
}

/// Resolve `requested` against `root`. The result is canonical, lies under
/// the canonical root, and exists. Traversal and symlinks that resolve
/// outside the root are refused.
pub fn resolve_in_root(root: &Path, requested: &str) -> Result<PathBuf, String> {
    if requested.trim().is_empty() {
        return Err("a path is required".to_string());
    }
    let canonical_root = root
        .canonicalize()
        .map_err(|err| format!("project root is not reachable: {err}"))?;
    let target = canonical_root.join(requested);
    let resolved = target
        .canonicalize()
        .map_err(|err| format!("cannot resolve '{requested}': {err}"))?;
    if !resolved.starts_with(&canonical_root) {
        return Err(format!("'{requested}' resolves outside the project root"));
    }
    Ok(resolved)
}

/// Refuse a resolved path that names a sensitive file. `rel` is the path
/// relative to the canonical root.
pub fn check_not_sensitive(rel: &Path) -> Result<(), String> {
    let text = rel.to_string_lossy().replace('\\', "/");
    if SENSITIVE_FILES.iter().any(|file| text == *file)
        || SENSITIVE_DIRS
            .iter()
            .any(|dir| text == *dir || text.starts_with(&format!("{dir}/")))
    {
        return Err(format!("'{text}' is a sensitive file and is not available"));
    }
    let name = rel
        .components()
        .next_back()
        .and_then(|part| match part {
            Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .unwrap_or_default();
    if is_sensitive_name(name) {
        return Err(format!("'{name}' is a sensitive file and is not available"));
    }
    Ok(())
}

/// Name patterns: `.env*`, `*.pem`, `*.key`, `id_rsa*`.
fn is_sensitive_name(name: &str) -> bool {
    name.starts_with(".env")
        || name.ends_with(".pem")
        || name.ends_with(".key")
        || name.starts_with("id_rsa")
}

/// Full check for a `read` or `edit` target: containment, then sensitivity.
/// Returns the canonical path on success.
pub fn guarded_file(root: &Path, requested: &str) -> Result<PathBuf, String> {
    let canonical_root = root
        .canonicalize()
        .map_err(|err| format!("project root is not reachable: {err}"))?;
    let resolved = resolve_in_root(root, requested)?;
    let rel = resolved
        .strip_prefix(&canonical_root)
        .map_err(|_| "path is outside the project root".to_string())?;
    check_not_sensitive(rel)?;
    if !resolved.is_file() {
        return Err(format!("'{requested}' is not a regular file"));
    }
    Ok(resolved)
}
