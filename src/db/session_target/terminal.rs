//! Terminal-session fallback for target resolution.
//!
//! A target matching no hookable agent session is looked up among live
//! terminal sessions (`terminal_sessions` rows with status `idle`, the set
//! `get_active_terminal_sessions` treats as live), by id and by name.

use super::{ResolveTargetError, ResolvedSessionTarget};
use crate::db::Database;
use crate::sessions::SessionKind;

/// One live terminal session that exactly matches `id`, if any.
pub(super) fn by_id(
    db: &Database,
    id: &str,
) -> Result<Option<ResolvedSessionTarget>, ResolveTargetError> {
    let sessions = db
        .get_active_terminal_sessions()
        .map_err(|e| super::db_err(&e))?;
    Ok(sessions
        .into_iter()
        .find(|s| s.id == id)
        .map(|s| ResolvedSessionTarget {
            id: s.id,
            name: s.name,
            kind: SessionKind::Terminal,
        }))
}

/// Live terminal sessions whose name is exactly `name`, id-sorted.
pub(super) fn by_name(
    db: &Database,
    name: &str,
) -> Result<Vec<(String, String)>, ResolveTargetError> {
    let sessions = db
        .get_active_terminal_sessions()
        .map_err(|e| super::db_err(&e))?;
    let mut matching: Vec<(String, String)> = sessions
        .into_iter()
        .filter(|s| s.name == name)
        .map(|s| (s.id, s.name))
        .collect();
    matching.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(matching)
}

/// Names of every live terminal session, sorted and deduplicated.
pub(super) fn live_names(db: &Database) -> Result<Vec<String>, ResolveTargetError> {
    let sessions = db
        .get_active_terminal_sessions()
        .map_err(|e| super::db_err(&e))?;
    let mut names: Vec<String> = sessions.into_iter().map(|s| s.name).collect();
    names.sort();
    names.dedup();
    Ok(names)
}
