//! Read-only classification of a `canopy.db` file candidate.
//!
//! Size is not the test: an earlier version left a 4,096-byte file with a
//! SQLite header and no tables behind, and a length check accepts it as
//! populated. Only the schema counts, so this module opens the file
//! read-only and looks at its tables. It never creates, writes, or deletes
//! anything.

use std::path::Path;

/// What a `canopy.db` path holds, read-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanopyDbState {
    /// No file at the path.
    Missing,
    /// Zero bytes, or a valid SQLite file with no tables (the empty file an
    /// earlier version left behind). Safe to move aside and migrate over.
    Empty,
    /// Holds canopy's schema. Never moved, overwritten, or replaced.
    Canopy,
    /// A readable SQLite file whose tables are not canopy's.
    Foreign,
    /// Cannot be opened or queried, or is damaged. Never treated as empty:
    /// the engine leaves it untouched and reports an error naming it.
    Unreadable,
}

/// Tables that mark a file as canopy's live database. Both must be present;
// a file with tables but missing either one is [`CanopyDbState::Foreign`].
const CANOPY_TABLES: &[&str] = &["projects", "graphs"];

/// Classify the file at `path` without touching it. A missing file is
/// [`CanopyDbState::Missing`]; an unreadable file (permissions, damage, or
/// not a database at all) is [`CanopyDbState::Unreadable`].
pub fn classify_canopy_db(path: &Path) -> CanopyDbState {
    let len = match std::fs::metadata(path) {
        Ok(meta) => meta.len(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return CanopyDbState::Missing;
        }
        Err(_) => return CanopyDbState::Unreadable,
    };
    if len == 0 {
        return CanopyDbState::Empty;
    }
    let Ok(tables) = list_tables(path) else {
        return CanopyDbState::Unreadable;
    };
    if tables.is_empty() {
        return CanopyDbState::Empty;
    }
    if CANOPY_TABLES
        .iter()
        .all(|wanted| tables.iter().any(|found| found == wanted))
    {
        CanopyDbState::Canopy
    } else {
        CanopyDbState::Foreign
    }
}

/// User tables in the SQLite file at `path`, opened read-only. Any failure
/// (not a database, damaged, locked beyond reading) is an `Err`.
fn list_tables(path: &Path) -> anyhow::Result<Vec<String>> {
    let conn =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut stmt = conn.prepare(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
    )?;
    let tables = stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(tables)
}
