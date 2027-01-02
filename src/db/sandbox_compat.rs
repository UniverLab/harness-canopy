use anyhow::Result;

use super::Database;

/// Sandbox mode is removed: `sandbox_runs` is dropped by
/// [`Database::migrate_drop_sandbox_runs`]. This keeps the one mapping
/// helper the rest of the codebase still calls — with no sandbox rows
/// left it is the identity, so workdirs always resolve to themselves.
impl Database {
    pub fn map_workdir_out_of_sandbox(&self, workdir: &str) -> Result<String> {
        Ok(workdir.to_string())
    }
}
