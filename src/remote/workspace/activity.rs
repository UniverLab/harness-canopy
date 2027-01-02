//! Activity-log entries for the `workspace` tool: every call, and every
//! trust-mode change, lands in the project's activity log.

use serde_json::Value;

use crate::db::Database;

/// Source label for workspace entries in the activity log.
const SOURCE: &str = "workspace";

/// Append one workspace event to the project's activity log. A failed write
/// is dropped: it must not turn a served call into an error.
pub fn record(
    db: &Database,
    project_path: &str,
    token_id: &str,
    kind: &str,
    message: &str,
    payload: Option<&Value>,
) {
    let payload = payload.map(Value::to_string);
    let _ = db.insert_activity_log_entry(
        project_path,
        SOURCE,
        Some(token_id),
        kind,
        message,
        payload.as_deref(),
    );
}
