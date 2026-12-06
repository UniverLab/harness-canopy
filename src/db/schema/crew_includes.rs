//! Crew composition storage (`crew_includes`): one row per direct include,
//! `(crew_id, position)` ordered. Included crews are referenced by id, so
//! renames need no touch-up; deletion of an included crew is refused at the
//! crew-removal layer, never by the foreign key.

use anyhow::Result;
use rusqlite::Connection;

/// Base-schema DDL for `crew_includes`, shared by the fresh-database batch
/// and the migration for pre-existing databases.
pub(in crate::db) const CREW_INCLUDES_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS crew_includes (
        crew_id TEXT NOT NULL REFERENCES crews(id) ON DELETE CASCADE,
        position INTEGER NOT NULL,
        included_crew_id TEXT NOT NULL REFERENCES crews(id),
        PRIMARY KEY (crew_id, position)
    );
    CREATE INDEX IF NOT EXISTS idx_crew_includes_included
        ON crew_includes(included_crew_id);";

/// Create the `crew_includes` table on databases that predate it. Guarded
/// `CREATE TABLE IF NOT EXISTS` — a no-op on a fresh database (already in
/// `BASE_SCHEMA_BATCHES`) and on an already-migrated one.
pub(in crate::db) fn migrate_crew_includes_table(conn: &Connection) -> Result<()> {
    conn.execute_batch(CREW_INCLUDES_SCHEMA)
        .map_err(|e| anyhow::anyhow!("Migration failed: {e}"))?;
    Ok(())
}
