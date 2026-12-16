//! Crew composition (`crew_includes`): a crew keeps its own members plus an
//! ordered `includes` list of other crews. Its effective members are its own
//! members followed by each included crew's effective members (recursive),
//! de-duplicated by `(platform, model)` keeping the first occurrence, then
//! renumbered `position` 0..n.
//!
//! All SQL for `crew_includes` lives here; `super` owns the `crews` rows and
//! calls in at its read/write/delete sites. The include graph is acyclic
//! (validated on every write), so the recursion below always terminates; a
//! visiting-stack guard stays as a backstop.

use std::collections::{HashMap, HashSet, VecDeque};

use anyhow::{anyhow, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction};

use crate::domain::crews::{CrewMember, CREW_MIN_MEMBERS};

/// At most 8 direct includes in one list (spec).
pub const MAX_DIRECT_INCLUDES: usize = 8;

/// An include chain is at most 4 levels deep (spec).
pub const MAX_INCLUDE_DEPTH: usize = 4;

/// Ordered ids of the crews `crew_id` directly includes.
pub(in crate::db) fn include_ids_in(conn: &Connection, crew_id: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT included_crew_id FROM crew_includes WHERE crew_id = ?1 ORDER BY position ASC",
    )?;
    let rows = stmt.query_map(params![crew_id], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
}

/// Ordered names of the crews `crew_id` directly includes.
pub(in crate::db) fn include_names_in(conn: &Connection, crew_id: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT c.name FROM crew_includes i JOIN crews c ON c.id = i.included_crew_id
         WHERE i.crew_id = ?1 ORDER BY i.position ASC",
    )?;
    let rows = stmt.query_map(params![crew_id], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
}

/// Names of the crews that directly include `crew_id`, ordered by name.
/// Used by the crew-removal refusal.
pub(in crate::db) fn direct_includer_names_in(
    conn: &Connection,
    crew_id: &str,
) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT c.name FROM crew_includes i JOIN crews c ON c.id = i.crew_id
         WHERE i.included_crew_id = ?1 ORDER BY c.name ASC",
    )?;
    let rows = stmt.query_map(params![crew_id], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
}

/// Every crew that transitively includes `crew_id` (directly or through
/// another includer), as `(id, name)` ordered by name, excluding `crew_id`
/// itself. Used by version fan-out and eager ensemble sync.
pub(in crate::db) fn transitive_includers_in(
    conn: &Connection,
    crew_id: &str,
) -> Result<Vec<(String, String)>> {
    let mut seen: HashSet<String> = HashSet::from([crew_id.to_string()]);
    let mut queue = VecDeque::from([crew_id.to_string()]);
    let mut ids = Vec::new();
    while let Some(current) = queue.pop_front() {
        let mut stmt =
            conn.prepare("SELECT crew_id FROM crew_includes WHERE included_crew_id = ?1")?;
        let rows = stmt.query_map(params![current], |row| row.get::<_, String>(0))?;
        for row in rows {
            let id = row?;
            if seen.insert(id.clone()) {
                queue.push_back(id.clone());
                ids.push(id);
            }
        }
    }
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let name: String =
            conn.query_row("SELECT name FROM crews WHERE id = ?1", params![id], |row| {
                row.get(0)
            })?;
        out.push((id, name));
    }
    out.sort_by(|a, b| a.1.cmp(&b.1));
    Ok(out)
}

/// Own members of one crew, read inside the caller's transaction (the
/// lock-guarded [`crate::db::Database::crew_own_members`] wraps this).
pub(in crate::db) fn own_members_in(conn: &Connection, crew_id: &str) -> Result<Vec<CrewMember>> {
    let mut stmt = conn.prepare(
        "SELECT position, platform, model, timeout_minutes, infra_retry_limit,
                infra_crash_max_seconds, infra_backoff_seconds, model_ref
         FROM crew_members WHERE crew_id = ?1 ORDER BY position ASC",
    )?;
    let rows = stmt.query_map(params![crew_id], super::read_crew_member_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Effective members of one crew: own members first, then each included
/// crew's effective members in include order, de-duplicated by
/// `(platform, model)` keeping the first occurrence, renumbered 0..n. Each
/// entry carries the name of the crew that owns it (the `from` output).
pub(in crate::db) fn effective_in(
    conn: &Connection,
    crew_id: &str,
) -> Result<Vec<(CrewMember, String)>> {
    let mut out = Vec::new();
    let mut stack = Vec::new();
    collect_in(conn, crew_id, &mut stack, &mut out)?;
    let mut seen = HashSet::new();
    out.retain(|(member, _)| seen.insert((member.platform.clone(), member.model.clone())));
    for (index, (member, _)) in out.iter_mut().enumerate() {
        member.position = index as i64;
    }
    Ok(out)
}

/// Depth of one crew's include chain: a crew with no includes is 1 level,
/// otherwise 1 plus the deepest include. Callers check the bound.
fn depth_in(conn: &Connection, crew_id: &str) -> Result<usize> {
    let mut depth = 1;
    for included in include_ids_in(conn, crew_id)? {
        depth = depth.max(1 + depth_in(conn, &included)?);
    }
    Ok(depth)
}

fn collect_in(
    conn: &Connection,
    crew_id: &str,
    stack: &mut Vec<String>,
    out: &mut Vec<(CrewMember, String)>,
) -> Result<()> {
    if stack.iter().any(|id| id == crew_id) {
        return Ok(());
    }
    stack.push(crew_id.to_string());
    let owner: String = conn.query_row(
        "SELECT name FROM crews WHERE id = ?1",
        params![crew_id],
        |row| row.get(0),
    )?;
    for member in own_members_in(conn, crew_id)? {
        out.push((member, owner.clone()));
    }
    for included in include_ids_in(conn, crew_id)? {
        collect_in(conn, &included, stack, out)?;
    }
    stack.pop();
    Ok(())
}

/// Validate a proposed include-name list for `crew_id`/`crew_name` and return
/// the resolved ids in order. Runs inside the write transaction: existence,
/// no-self, no-duplicate and the count bound are checked here; the rows are
/// written by the caller and the graph checks (acyclic, depth) run on the
/// written rows in [`check_include_graph_in`].
pub(in crate::db) fn validate_include_names(
    tx: &Transaction,
    crew_id: &str,
    crew_name: &str,
    names: &[String],
) -> Result<Vec<String>> {
    let trimmed: Vec<String> = names.iter().map(|name| name.trim().to_string()).collect();
    let mut seen = HashSet::new();
    for name in &trimmed {
        if !seen.insert(name) {
            anyhow::bail!("crew '{crew_name}' includes '{name}' more than once");
        }
    }
    if trimmed.len() > MAX_DIRECT_INCLUDES {
        anyhow::bail!(
            "a crew holds at most {MAX_DIRECT_INCLUDES} includes, got {}",
            trimmed.len()
        );
    }
    let mut ids = Vec::with_capacity(trimmed.len());
    for name in &trimmed {
        let id: Option<String> = tx
            .query_row(
                "SELECT id FROM crews WHERE name = ?1",
                params![name],
                |row| row.get(0),
            )
            .optional()?;
        let Some(id) = id else {
            anyhow::bail!("unknown crew include '{name}'");
        };
        if id == crew_id {
            anyhow::bail!("crew '{crew_name}' cannot include itself");
        }
        ids.push(id);
    }
    Ok(ids)
}

/// Replace the whole direct-include list of `crew_id` (an empty list clears
/// it). The caller validated the names first.
pub(in crate::db) fn write_includes(
    tx: &Transaction,
    crew_id: &str,
    included_ids: &[String],
) -> Result<()> {
    tx.execute(
        "DELETE FROM crew_includes WHERE crew_id = ?1",
        params![crew_id],
    )?;
    for (position, included) in included_ids.iter().enumerate() {
        tx.execute(
            "INSERT INTO crew_includes (crew_id, position, included_crew_id)
             VALUES (?1, ?2, ?3)",
            params![crew_id, position as i64, included],
        )?;
    }
    Ok(())
}

/// Graph checks for a just-written include list: the list must not close a
/// cycle (refused naming the path `a -> b -> a`), and the edited crew plus
/// every crew that transitively includes it must stay within
/// [`MAX_INCLUDE_DEPTH`] levels. Runs in the write transaction, so a refusal
/// rolls the write back.
pub(in crate::db) fn check_include_graph_in(
    tx: &Transaction,
    crew_id: &str,
    crew_name: &str,
) -> Result<()> {
    for included in include_ids_in(tx, crew_id)? {
        if let Some(path) = path_to_in(tx, &included, crew_id)? {
            let mut full = vec![crew_name.to_string()];
            full.extend(path);
            anyhow::bail!("crew include cycle: {}", full.join(" -> "));
        }
    }
    let mut depths = vec![(crew_name.to_string(), depth_in(tx, crew_id)?)];
    for (_, name) in transitive_includers_in(tx, crew_id)? {
        let id: String = tx.query_row(
            "SELECT id FROM crews WHERE name = ?1",
            params![name],
            |row| row.get(0),
        )?;
        depths.push((name, depth_in(tx, &id)?));
    }
    for (name, depth) in depths {
        if depth > MAX_INCLUDE_DEPTH {
            anyhow::bail!("crew '{name}' include chain exceeds {MAX_INCLUDE_DEPTH} levels deep");
        }
    }
    Ok(())
}

/// Names from `from_id` down to `target_id` following include edges
/// (inclusive on both ends), or `None` when unreachable. BFS with a visited
/// set, so it terminates even on a cyclic graph.
fn path_to_in(conn: &Connection, from_id: &str, target_id: &str) -> Result<Option<Vec<String>>> {
    let mut parent: HashMap<String, String> = HashMap::new();
    let mut queue = VecDeque::from([from_id.to_string()]);
    parent.insert(from_id.to_string(), String::new());
    while let Some(current) = queue.pop_front() {
        if current == target_id {
            let mut ids = vec![current];
            while let Some(previous) = parent.get(ids.last().expect("path nonempty")) {
                if previous.is_empty() {
                    break;
                }
                ids.push(previous.clone());
            }
            ids.reverse();
            let mut names = Vec::with_capacity(ids.len());
            for id in ids {
                let name: String =
                    conn.query_row("SELECT name FROM crews WHERE id = ?1", params![id], |row| {
                        row.get(0)
                    })?;
                names.push(name);
            }
            return Ok(Some(names));
        }
        for next in include_ids_in(conn, &current)? {
            if !parent.contains_key(&next) {
                parent.insert(next.clone(), current.clone());
                queue.push_back(next);
            }
        }
    }
    Ok(None)
}

/// Bump `version` (and `updated_at`) on every listed crew and every crew that
/// transitively includes one of them, in the same transaction. The single
/// change counter bound ensembles compare with `crew_version_applied`.
pub(in crate::db) fn bump_crew_and_includers(tx: &Transaction, crew_ids: &[String]) -> Result<()> {
    if crew_ids.is_empty() {
        return Ok(());
    }
    let mut seen = HashSet::new();
    let mut closure: Vec<String> = Vec::new();
    let mut queue = VecDeque::new();
    for id in crew_ids {
        if seen.insert(id.clone()) {
            closure.push(id.clone());
            queue.push_back(id.clone());
        }
    }
    while let Some(current) = queue.pop_front() {
        let mut stmt =
            tx.prepare("SELECT crew_id FROM crew_includes WHERE included_crew_id = ?1")?;
        let rows = stmt.query_map(params![current], |row| row.get::<_, String>(0))?;
        for row in rows {
            let id = row?;
            if seen.insert(id.clone()) {
                closure.push(id.clone());
                queue.push_back(id);
            }
        }
    }
    let placeholders = closure.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    tx.execute(
        &format!(
            "UPDATE crews SET version = version + 1,
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now')
             WHERE id IN ({placeholders})"
        ),
        rusqlite::params_from_iter(closure.iter()),
    )?;
    Ok(())
}

/// The minimum-effective-members refusal, mirroring the
/// `validate_crew_members` message so the bound reads the same.
pub(in crate::db) fn effective_min_error() -> anyhow::Error {
    anyhow!("a crew needs at least {CREW_MIN_MEMBERS} member(s)")
}
