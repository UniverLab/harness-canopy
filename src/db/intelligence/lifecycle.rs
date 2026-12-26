//! Node lifecycle: archive, supersede and restore.
//!
//! Every operation here either updates `intelligence_nodes.lifecycle` or
//! inserts a `superseded_by` edge. None of them removes a row. A superseded
//! node always points at its replacement through the latest `superseded_by`
//! edge; older edges stay as history.

use super::*;

/// The lifecycle value reads surface by default.
pub const LIFECYCLE_ACTIVE: &str = "active";

/// Lifecycle value of a node that a newer node replaces.
const LIFECYCLE_SUPERSEDED: &str = "superseded";

/// Lifecycle value of a node taken out of reads without a replacement.
const LIFECYCLE_ARCHIVED: &str = "archived";

/// SQL predicate on `intelligence_nodes` that keeps only visible nodes.
/// Literal text, never a bind parameter, so callers' placeholder numbering
/// is untouched.
pub(super) fn lifecycle_filter_sql(include_inactive: bool) -> &'static str {
    if include_inactive {
        "1 = 1"
    } else {
        "lifecycle = 'active'"
    }
}

/// Latest replacement a node points at, read on one connection.
fn superseded_by_target_on(conn: &rusqlite::Connection, id: &str) -> Result<Option<String>> {
    let mut stmt = conn.prepare(
        "SELECT to_node_id FROM intelligence_edges
         WHERE from_node_id = ?1 AND relation = 'superseded_by'
         ORDER BY id DESC LIMIT 1",
    )?;
    let mut rows = stmt.query(rusqlite::params![id])?;
    match rows.next()? {
        Some(row) => Ok(Some(row.get(0)?)),
        None => Ok(None),
    }
}

/// Whether following `superseded_by` replacements from `start` reaches
/// `target`. Bounded by a visited set, so a malformed loop terminates.
pub(super) fn replacement_chain_reaches(
    conn: &rusqlite::Connection,
    start: &str,
    target: &str,
) -> Result<bool> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut cursor = Some(start.to_string());
    while let Some(id) = cursor {
        if id == target {
            return Ok(true);
        }
        if !seen.insert(id.clone()) {
            break;
        }
        cursor = superseded_by_target_on(conn, &id)?;
    }
    Ok(false)
}

pub(super) fn node_on(
    conn: &rusqlite::Connection,
    id: &str,
) -> Result<Option<IntelligenceNodeRecord>> {
    let mut stmt = conn.prepare(
        "SELECT id, kind, status, title, body, metadata, project_hash, session_id, created_at, updated_at, lifecycle
         FROM intelligence_nodes WHERE id = ?1",
    )?;
    let mut rows = stmt.query(rusqlite::params![id])?;
    match rows.next()? {
        Some(row) => Ok(Some(Database::read_intelligence_node(row)?)),
        None => Ok(None),
    }
}

/// Reject a supersede that would be self-referential, cross projects or close
/// a replacement cycle. Runs inside the supersede transaction.
pub(super) fn ensure_supersede_allowed(
    conn: &rusqlite::Connection,
    old: &IntelligenceNodeRecord,
    new: &IntelligenceNodeRecord,
) -> Result<()> {
    if old.id == new.id {
        anyhow::bail!("a node cannot supersede itself: '{}'", old.id);
    }
    if old.project_hash != new.project_hash {
        anyhow::bail!(
            "replacement '{}' belongs to a different project than '{}': supersede only within one project",
            new.id,
            old.id
        );
    }
    if replacement_chain_reaches(conn, &new.id, &old.id)? {
        anyhow::bail!(
            "superseding '{}' by '{}' would create a replacement cycle",
            old.id,
            new.id
        );
    }
    Ok(())
}

impl Database {
    /// Latest replacement of `id`, or `None` when it has never been superseded.
    pub fn intelligence_superseded_by(&self, id: &str) -> Result<Option<String>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        superseded_by_target_on(&conn, id)
    }

    /// Set a node's lifecycle to `active` or `archived`. `superseded` is
    /// refused here: only [`Database::supersede_intelligence_node`] may set
    /// it, since that also records the replacement a superseded node must
    /// point at. Returns `false` if no node has `id`.
    pub fn set_intelligence_lifecycle(&self, id: &str, state: &str) -> Result<bool> {
        validate_lifecycle(state)?;
        if state == LIFECYCLE_SUPERSEDED {
            anyhow::bail!(
                "lifecycle 'superseded' is set only by the supersede operation (intelligence_admin supersede), which records the replacement"
            );
        }
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let rows = conn.execute(
            "UPDATE intelligence_nodes SET lifecycle = ?1 WHERE id = ?2",
            rusqlite::params![state, id],
        )?;
        drop(conn);
        crate::db::gardener_state::note_gardener_touch();
        Ok(rows > 0)
    }

    /// Take a node out of default reads without naming a replacement.
    pub fn archive_intelligence_node(&self, id: &str) -> Result<bool> {
        self.set_intelligence_lifecycle(id, LIFECYCLE_ARCHIVED)
    }

    /// Return a node to `active`. Earlier `superseded_by` edges stay as history.
    pub fn restore_intelligence_node(&self, id: &str) -> Result<bool> {
        self.set_intelligence_lifecycle(id, LIFECYCLE_ACTIVE)
    }

    /// Mark `old_id` superseded by `new_id`: insert a `superseded_by` edge from
    /// the old node to the new one and set the old node's lifecycle, in one
    /// transaction. Rejects a missing node, a self-supersede, a cross-project
    /// replacement and any write that would close a replacement cycle.
    pub fn supersede_intelligence_node(&self, old_id: &str, new_id: &str) -> Result<()> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let tx = conn.transaction()?;
        let old = node_on(&tx, old_id)?
            .ok_or_else(|| anyhow!("no intelligence node with id '{old_id}'"))?;
        let new = node_on(&tx, new_id)?
            .ok_or_else(|| anyhow!("no intelligence node with id '{new_id}'"))?;
        ensure_supersede_allowed(&tx, &old, &new)?;
        let now = Utc::now().timestamp();
        tx.execute(
            "INSERT INTO intelligence_edges (from_node_id, to_node_id, relation, weight, created_at)
             VALUES (?1, ?2, ?3, 1.0, ?4)",
            rusqlite::params![old.id, new.id, SUPERSEDED_BY_RELATION, now],
        )?;
        tx.execute(
            "UPDATE intelligence_nodes SET lifecycle = ?1 WHERE id = ?2",
            rusqlite::params![LIFECYCLE_SUPERSEDED, old.id],
        )?;
        tx.commit()?;
        drop(conn);
        crate::db::gardener_state::note_gardener_touch();
        Ok(())
    }
}
