//! Query telemetry: one row per Intelligence read, a 30-day purge, and the
//! digest the gardener's planning step reads as input.
//!
//! A "hit" is a node that appeared in a response. Events are append-only
//! until the health routine purges rows older than [`QUERY_RETENTION_DAYS`].

use std::collections::{BTreeSet, HashMap, HashSet};

use rusqlite::{params, Connection, OptionalExtension};

use super::maintenance::PROJECT_KIND;
use super::*;

/// Events and hit windows older than this many days are ignored or purged.
pub const QUERY_RETENTION_DAYS: i64 = 30;
/// A pair of nodes must come back together in at least this many distinct queries.
const CO_ACCESS_MIN_QUERIES: usize = 3;
const DIGEST_LIMIT: usize = 10;
const DEAD_LIMIT: usize = 20;
pub(super) const RETENTION_SECS: i64 = QUERY_RETENTION_DAYS * 86_400;

/// One recorded read. `hit_count` is the number of nodes in the response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryEvent {
    pub project_hash: String,
    pub tool: String,
    pub query_text: String,
    pub seed_nodes: Vec<String>,
    pub visited_nodes: Vec<String>,
    pub traversed_edges: Vec<String>,
    pub hit_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HitCount {
    pub node_id: String,
    pub hits: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoAccessPair {
    pub first: String,
    pub second: String,
    pub queries: usize,
}

/// Read-only planning input for the gardener, scoped to one project.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryDigest {
    pub project_hash: String,
    pub top_queried: Vec<HitCount>,
    pub co_access: Vec<CoAccessPair>,
    pub dead_nodes: Vec<String>,
    /// True once telemetry has covered [`QUERY_RETENTION_DAYS`]. Until then
    /// `dead_nodes` is empty: a short history cannot prove a node unread.
    pub window_complete: bool,
}

impl Database {
    /// Append one query event stamped `now` (unix seconds).
    pub fn record_query_event(&self, event: &QueryEvent, now: i64) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        conn.execute(
            "INSERT INTO intelligence_query_events
                (project_hash, tool, query_text, seed_nodes, visited_nodes, traversed_edges, hit_count, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                event.project_hash,
                event.tool,
                event.query_text,
                serde_json::to_string(&event.seed_nodes)?,
                serde_json::to_string(&event.visited_nodes)?,
                serde_json::to_string(&event.traversed_edges)?,
                event.hit_count as i64,
                now,
            ],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO query_telemetry_meta (id, first_event_at) VALUES (1, ?1)",
            params![now],
        )?;
        Ok(())
    }

    /// Delete events older than [`QUERY_RETENTION_DAYS`] relative to `now`.
    /// Returns the number of rows removed.
    pub fn purge_query_events(&self, now: i64) -> Result<u64> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let removed = conn.execute(
            "DELETE FROM intelligence_query_events WHERE created_at < ?1",
            params![now - RETENTION_SECS],
        )?;
        Ok(removed as u64)
    }

    /// Digest of the last [`QUERY_RETENTION_DAYS`] for one project: most
    /// queried nodes, co-accessed pairs without a direct edge, and active
    /// nodes nobody has hit in that window. Dead nodes are listed only once
    /// the window is complete (see [`window_complete`]).
    pub fn telemetry_digest(&self, project_hash: &str, now: i64) -> Result<TelemetryDigest> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let since = now - RETENTION_SECS;
        let sets = without_project_nodes(
            &conn,
            project_hash,
            recent_visited_sets(&conn, project_hash, since)?,
        )?;
        let hits = count_hits(&sets);
        let complete = window_complete(&conn, now)?;
        let dead_nodes = if complete {
            dead_active_nodes(&conn, project_hash, &hits, since)?
        } else {
            Vec::new()
        };
        Ok(TelemetryDigest {
            project_hash: project_hash.to_string(),
            top_queried: top_hits(&hits, DIGEST_LIMIT),
            co_access: co_access_pairs(&conn, &sets)?,
            dead_nodes,
            window_complete: complete,
        })
    }
}

/// True when the meta row exists and telemetry has run for at least
/// [`QUERY_RETENTION_DAYS`] since its first event. Purging never moves it.
fn window_complete(conn: &Connection, now: i64) -> Result<bool> {
    let first: Option<i64> = conn
        .query_row(
            "SELECT first_event_at FROM query_telemetry_meta WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    Ok(first.is_some_and(|first| now - first >= RETENTION_SECS))
}

/// Visited-node sets of every event for `project_hash` since `since`, one
/// deduplicated set per event. Corrupt JSON reads as an empty set.
pub(super) fn recent_visited_sets(
    conn: &Connection,
    project_hash: &str,
    since: i64,
) -> Result<Vec<BTreeSet<String>>> {
    let mut stmt = conn.prepare(
        "SELECT visited_nodes FROM intelligence_query_events
         WHERE project_hash = ?1 AND created_at >= ?2",
    )?;
    let rows = stmt.query_map(params![project_hash, since], |row| row.get::<_, String>(0))?;
    Ok(rows
        .filter_map(|row| row.ok())
        .map(|json| {
            let ids: Vec<String> = serde_json::from_str(&json).unwrap_or_default();
            ids.into_iter().collect()
        })
        .collect())
}

/// The visited sets with the project's `project`-kind node ids removed, so
/// the planner never sees them through telemetry.
fn without_project_nodes(
    conn: &Connection,
    project_hash: &str,
    sets: Vec<BTreeSet<String>>,
) -> Result<Vec<BTreeSet<String>>> {
    let mut stmt =
        conn.prepare("SELECT id FROM intelligence_nodes WHERE project_hash = ?1 AND kind = ?2")?;
    let project_ids: HashSet<String> = stmt
        .query_map(params![project_hash, PROJECT_KIND], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(sets
        .into_iter()
        .map(|set| {
            set.into_iter()
                .filter(|id| !project_ids.contains(id))
                .collect()
        })
        .collect())
}

/// Hits per node: the number of distinct events that returned it.
pub(super) fn count_hits(sets: &[BTreeSet<String>]) -> HashMap<String, usize> {
    let mut hits: HashMap<String, usize> = HashMap::new();
    for set in sets {
        for id in set {
            *hits.entry(id.clone()).or_default() += 1;
        }
    }
    hits
}

/// Hits in the window per node id, for the light snapshot ranking.
pub(super) fn recent_hit_counts(
    conn: &Connection,
    project_hash: &str,
    since: i64,
) -> Result<HashMap<String, usize>> {
    Ok(count_hits(&recent_visited_sets(conn, project_hash, since)?))
}

#[cfg(test)]
impl Database {
    /// Test helper: every stored event, oldest first.
    pub(crate) fn stored_query_events_for_tests(&self) -> Result<Vec<QueryEvent>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let mut stmt = conn.prepare(
            "SELECT project_hash, tool, query_text, seed_nodes, visited_nodes, traversed_edges, hit_count
             FROM intelligence_query_events ORDER BY id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, i64>(6)?,
            ))
        })?;
        let mut events = Vec::new();
        for row in rows {
            let (project_hash, tool, query_text, seeds, visited, edges, hits) = row?;
            events.push(QueryEvent {
                project_hash,
                tool,
                query_text,
                seed_nodes: serde_json::from_str(&seeds)?,
                visited_nodes: serde_json::from_str(&visited)?,
                traversed_edges: serde_json::from_str(&edges)?,
                hit_count: hits as usize,
            });
        }
        Ok(events)
    }
}

fn top_hits(hits: &HashMap<String, usize>, limit: usize) -> Vec<HitCount> {
    let mut ranked: Vec<HitCount> = hits
        .iter()
        .map(|(id, count)| HitCount {
            node_id: id.clone(),
            hits: *count,
        })
        .collect();
    ranked.sort_by(|a, b| b.hits.cmp(&a.hits).then(a.node_id.cmp(&b.node_id)));
    ranked.truncate(limit);
    ranked
}

/// Pairs returned together in at least [`CO_ACCESS_MIN_QUERIES`] distinct
/// events with no edge in either direction. Ranked by query count, then ids.
fn co_access_pairs(conn: &Connection, sets: &[BTreeSet<String>]) -> Result<Vec<CoAccessPair>> {
    let mut counts: HashMap<(&str, &str), usize> = HashMap::new();
    for set in sets {
        let ids: Vec<&str> = set.iter().map(String::as_str).collect();
        for (i, first) in ids.iter().enumerate() {
            for second in &ids[i + 1..] {
                *counts.entry((first, second)).or_default() += 1;
            }
        }
    }
    let mut candidates: Vec<(&str, &str, usize)> = counts
        .into_iter()
        .filter(|(_, queries)| *queries >= CO_ACCESS_MIN_QUERIES)
        .map(|((first, second), queries)| (first, second, queries))
        .collect();
    candidates.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(b.0)).then(a.1.cmp(b.1)));

    let mut pairs = Vec::new();
    for (first, second, queries) in candidates {
        if !has_direct_edge(conn, first, second)? {
            pairs.push(CoAccessPair {
                first: first.to_string(),
                second: second.to_string(),
                queries,
            });
        }
        if pairs.len() == DIGEST_LIMIT {
            break;
        }
    }
    Ok(pairs)
}

fn has_direct_edge(conn: &Connection, a: &str, b: &str) -> Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM intelligence_edges
         WHERE (from_node_id = ?1 AND to_node_id = ?2) OR (from_node_id = ?2 AND to_node_id = ?1)",
        params![a, b],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

/// Active nodes of the project created at or before `created_before` (at
/// least [`QUERY_RETENTION_DAYS`] old), with no hit in the window. Oldest
/// creation first.
fn dead_active_nodes(
    conn: &Connection,
    project_hash: &str,
    hits: &HashMap<String, usize>,
    created_before: i64,
) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT id FROM intelligence_nodes
         WHERE project_hash = ?1 AND lifecycle = 'active' AND created_at <= ?2
           AND kind <> 'project'
         ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt.query_map(params![project_hash, created_before], |row| {
        row.get::<_, String>(0)
    })?;
    Ok(rows
        .filter_map(|row| row.ok())
        .filter(|id| !hits.contains_key(id))
        .take(DEAD_LIMIT)
        .collect())
}

#[cfg(test)]
#[path = "telemetry_tests.rs"]
mod tests;
