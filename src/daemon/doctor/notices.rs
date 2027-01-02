//! Doctor's notices (FR4–FR6): registry changes awaiting approval, desktop
//! notifications that cannot be delivered, and a daily health routine that
//! has gone too long without passing. Each one is read-only and silent
//! unless it has something real to say.

use super::*;

/// How long the daily health routine may go without a run before doctor
/// warns (FR6).
const STALE_ROUTINE_AFTER: chrono::Duration = chrono::Duration::hours(48);

/// FR4: registry changes waiting for approval, with the two commands that
/// review and apply them. Silent when nothing is pending.
pub(super) fn report_registry_pending(canopy_dir: &Path, issues: &mut Vec<String>) {
    let count = crate::setup_module::registry_pending::load_pending(canopy_dir).len();
    if count == 0 {
        return;
    }
    println!(" \x1b[33m⚠\x1b[0m {count} registry change(s) waiting for approval");
    issues.push(format!(
        "{count} registry change(s) waiting for approval — review them with \
         'canopy registry pending' and approve with 'canopy registry apply'."
    ));
}

/// FR5: desktop notifications are on but the sender they need is missing,
/// so none will reach the user. Silent when notifications are off, and when
/// they are on and a sender is reachable.
pub(super) fn report_notifications(canopy_dir: &Path, issues: &mut Vec<String>) {
    if !crate::domain::notification::notifications_enabled_in(canopy_dir) {
        return;
    }
    if let Err(reason) = crate::domain::notification::sender_available() {
        println!(" \x1b[33m⚠\x1b[0m Desktop notifications are on but cannot be sent: {reason}");
        issues.push(format!(
            "Desktop notifications are enabled but cannot be sent ({reason}); install the \
             notifier for this platform or turn them off under [notifications]."
        ));
    }
}

/// Whether the routine's last run is older than [`STALE_ROUTINE_AFTER`].
/// Exactly that age is not yet stale.
fn is_stale(when: chrono::DateTime<Utc>, now: chrono::DateTime<Utc>) -> bool {
    now.signed_duration_since(when) > STALE_ROUTINE_AFTER
}

/// FR6: the routine's last run is older than [`STALE_ROUTINE_AFTER`]. Shows
/// the age and why the last attempt was deferred, and the deferral count
/// only in that case. Silent below the threshold.
pub(super) fn report_stale_routine(
    health_status: &DbHealthStatus,
    now: chrono::DateTime<Utc>,
    issues: &mut Vec<String>,
) {
    // FR6: measured from the last pass, or from the start of the current run of
    // failures when the routine has never passed. Silent when neither is recorded.
    let anchor = crate::domain::db_health::pass_anchor(health_status);
    report_stale_since(health_status, anchor, now, issues);
}

/// FR6 for a routine that has never completed: measured from its first
/// deferral. `true` when it warned; below the threshold it stays silent so the
/// caller can show its plain line without the deferral count.
pub(super) fn report_never_completed_stale(
    health_status: &DbHealthStatus,
    now: chrono::DateTime<Utc>,
    issues: &mut Vec<String>,
) -> bool {
    report_stale_since(health_status, health_status.first_deferred_at, now, issues)
}

/// Warns when `since` is more than [`STALE_ROUTINE_AFTER`] old: the age, the
/// reason the last attempt was deferred, and the deferral count. `true` when
/// it warned.
fn report_stale_since(
    health_status: &DbHealthStatus,
    since: Option<chrono::DateTime<Utc>>,
    now: chrono::DateTime<Utc>,
    issues: &mut Vec<String>,
) -> bool {
    let Some(passed) = since else {
        return false;
    };
    if !is_stale(passed, now) {
        return false;
    }
    let age = now.signed_duration_since(passed);
    let age =
        crate::daemon::handler_formatting::format_duration_short(age.to_std().unwrap_or_default());
    let reason = health_status
        .last_skip_reason
        .as_deref()
        .unwrap_or("unknown");
    println!(
        " \x1b[33m⚠\x1b[0m Daily health routine has not passed for {age} (last attempt deferred: {reason})"
    );
    if health_status.deferred_count > 0 {
        println!(
            "     deferred {} times since the last run",
            health_status.deferred_count
        );
    }
    issues.push(format!(
        "The daily database health routine has not passed for {age}; the last attempt was \
         deferred ({reason}). Run 'canopy daemon health-check' to run it now."
    ));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup_module::registry_pending::{save_pending, PendingChange};

    #[test]
    fn routine_is_stale_only_beyond_forty_eight_hours() {
        let now = Utc::now();
        assert!(!is_stale(now - chrono::Duration::hours(48), now));
        assert!(is_stale(now - chrono::Duration::hours(49), now));
        assert!(!is_stale(now - chrono::Duration::hours(2), now));
    }

    #[test]
    fn stale_routine_adds_an_issue_naming_the_reason() {
        let now = Utc::now();
        let status = DbHealthStatus {
            last_passed_at: Some(now - chrono::Duration::hours(60)),
            last_run_at: Some(now),
            last_skip_reason: Some("busy".to_string()),
            deferred_count: 3,
            ..Default::default()
        };
        let mut issues = Vec::new();
        report_stale_routine(&status, now, &mut issues);
        assert_eq!(issues.len(), 1);
        assert!(issues[0].contains("(busy)"), "{issues:?}");
    }

    #[test]
    fn routine_that_runs_but_never_passes_is_measured_from_the_last_pass() {
        // FR6: a fresh attempt must not hide a stale pass.
        let now = Utc::now();
        let status = DbHealthStatus {
            last_passed_at: Some(now - chrono::Duration::hours(72)),
            last_run_at: Some(now - chrono::Duration::minutes(5)),
            outcome: Some(crate::domain::db_health::DbHealthOutcome::IntegrityFailed),
            ..Default::default()
        };
        let mut issues = Vec::new();
        report_stale_routine(&status, now, &mut issues);
        assert_eq!(issues.len(), 1, "{issues:?}");
    }

    #[test]
    fn never_passed_routine_with_no_recorded_failure_start_is_silent() {
        let now = Utc::now();
        let status = DbHealthStatus {
            last_run_at: Some(now - chrono::Duration::hours(90)),
            ..Default::default()
        };
        let mut issues = Vec::new();
        report_stale_routine(&status, now, &mut issues);
        assert!(issues.is_empty());
    }

    #[test]
    fn never_passed_routine_is_measured_from_its_first_failure() {
        let now = Utc::now();
        let status = DbHealthStatus {
            last_run_at: Some(now - chrono::Duration::hours(1)),
            unpassed_since: Some(now - chrono::Duration::hours(72)),
            outcome: Some(crate::domain::db_health::DbHealthOutcome::IntegrityFailed),
            ..Default::default()
        };
        let mut issues = Vec::new();
        report_stale_routine(&status, now, &mut issues);
        assert_eq!(issues.len(), 1, "{issues:?}");
    }

    #[test]
    fn legacy_passed_status_without_pass_anchor_is_measured_from_its_run() {
        let now = Utc::now();
        let status = DbHealthStatus {
            last_run_at: Some(now - chrono::Duration::hours(72)),
            outcome: Some(crate::domain::db_health::DbHealthOutcome::Passed),
            ..Default::default()
        };
        let mut issues = Vec::new();
        report_stale_routine(&status, now, &mut issues);
        assert_eq!(issues.len(), 1, "{issues:?}");
    }

    #[test]
    fn fresh_routine_adds_no_issue() {
        let now = Utc::now();
        let mut issues = Vec::new();
        let status = DbHealthStatus {
            last_passed_at: Some(now - chrono::Duration::hours(3)),
            ..Default::default()
        };
        report_stale_routine(&status, now, &mut issues);
        assert!(issues.is_empty());
    }

    #[test]
    fn never_completed_routine_warns_only_past_the_threshold() {
        let now = Utc::now();
        let old = DbHealthStatus {
            deferred_count: 4,
            first_deferred_at: Some(now - chrono::Duration::hours(60)),
            last_skip_reason: Some("1 graph(s) currently running".to_string()),
            ..Default::default()
        };
        let mut issues = Vec::new();
        assert!(report_never_completed_stale(&old, now, &mut issues));
        assert_eq!(issues.len(), 1, "{issues:?}");

        let fresh = DbHealthStatus {
            first_deferred_at: Some(now - chrono::Duration::hours(3)),
            ..old.clone()
        };
        let mut issues = Vec::new();
        assert!(!report_never_completed_stale(&fresh, now, &mut issues));
        assert!(issues.is_empty());
    }

    #[test]
    fn pending_registry_changes_name_both_commands_with_the_count() {
        let dir = tempfile::TempDir::new().unwrap();
        let change = |field: &str| PendingChange {
            cli: "grok".to_string(),
            field: field.to_string(),
            old: serde_json::json!("a"),
            new: serde_json::json!("b"),
            fetched_at: "2026-12-24T00:00:00Z".to_string(),
        };
        save_pending(dir.path(), &[change("model"), change("binary")]).unwrap();
        let mut issues = Vec::new();
        report_registry_pending(dir.path(), &mut issues);
        assert_eq!(issues.len(), 1);
        assert!(issues[0].contains("2 registry change(s)"), "{issues:?}");
        assert!(issues[0].contains("canopy registry pending"), "{issues:?}");
        assert!(issues[0].contains("canopy registry apply"), "{issues:?}");
    }

    #[test]
    fn no_pending_registry_changes_is_silent() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut issues = Vec::new();
        report_registry_pending(dir.path(), &mut issues);
        assert!(issues.is_empty());
    }

    #[test]
    fn notifications_off_is_silent_even_without_a_sender() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut config = crate::domain::canopy_config::CanopyConfig::default();
        config.notifications.enabled = false;
        config.save_for_tests(dir.path()).unwrap();
        let mut issues = Vec::new();
        report_notifications(dir.path(), &mut issues);
        assert!(issues.is_empty(), "{issues:?}");
    }

    #[test]
    fn empty_embeddings_model_adds_no_issue_and_no_error() {
        let dir = tempfile::TempDir::new().unwrap();
        let config = crate::domain::canopy_config::CanopyConfig {
            embeddings_model: String::new(),
            ..Default::default()
        };
        let mut issues = Vec::new();
        report_embeddings(
            &config,
            &dir.path().join("canopy.db"),
            dir.path(),
            &mut issues,
        );
        assert!(issues.is_empty(), "RAG off is not a problem: {issues:?}");
    }
}
