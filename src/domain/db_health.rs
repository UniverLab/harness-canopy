//! Pure decision logic for the daemon's daily database health routine
//! (`daemon::health_routine`): the recorded status shape and the cadence
//! decision ("is it due yet"). No I/O — the daemon layer gathers facts
//! (integrity results, disk space, busy state) and persists this status via
//! `StateRepository`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// The `daemon_state` key the routine's last-known status is persisted
/// under (see `StateRepository::get_state`/`set_state`).
pub const STATE_KEY: &str = "db_health_status";

/// The daily cadence (decision 1 in the health-routine spec): a run is due
/// once this many seconds have passed since the last one.
pub const HEALTH_CHECK_INTERVAL_SECS: i64 = 24 * 60 * 60;

/// 72 hours, in seconds: the ceiling on how long the daily routine will defer
/// to a busy daemon (running graphs / attached TUI) before FR2 forces a run
/// anyway. Mirrors [`HEALTH_CHECK_INTERVAL_SECS`] (24h): the routine tries
/// daily, but must never be deferred forever.
pub const MAX_HEALTH_DEFERRAL: i64 = 72 * 60 * 60;

/// What the most recent completed run found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DbHealthOutcome {
    /// `integrity_check` was `ok` and the backup was written and verified.
    Passed,
    /// `integrity_check` found a problem — no backup was attempted
    /// (decision: a backup taken from a corrupt source would overwrite the
    /// last good one).
    IntegrityFailed,
    /// The source was healthy, but the newly written backup failed its own
    /// `integrity_check` (or the write/rename itself failed) — discarded,
    /// previous backup left in place.
    BackupVerificationFailed,
    /// The source was healthy, but there wasn't enough free disk space to
    /// safely attempt a `VACUUM INTO` copy — skipped, previous backup left
    /// in place.
    BackupSkippedInsufficientDiskSpace,
}

/// Persisted record of the health routine's state, round-tripped through
/// `daemon_state` as JSON under [`STATE_KEY`]. Every field is optional/empty
/// by default so a fresh install (never run) round-trips to "never run"
/// rather than needing a sentinel value.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DbHealthStatus {
    /// When the routine last actually ran to completion (as opposed to
    /// being skipped for busy-ness). `None` means "never run" — distinct
    /// from `Some(outcome) == Passed`, which means "ran and passed".
    pub last_run_at: Option<DateTime<Utc>>,
    pub outcome: Option<DbHealthOutcome>,
    /// When the routine last ended with [`DbHealthOutcome::Passed`]. Runs that
    /// did not pass carry it over unchanged, so doctor's "has not passed for"
    /// age (FR6) is measured from the last pass, not the last attempt.
    pub last_passed_at: Option<DateTime<Utc>>,
    /// When the current run of failures began: the `last_run_at` of the first
    /// non-passing run after the last pass. Cleared by a pass. It anchors
    /// FR6's "has not passed for" when the routine has never passed.
    pub unpassed_since: Option<DateTime<Utc>>,
    /// The raw `integrity_check` verdict from the last completed run
    /// (`"ok"` or the problem rows it reported).
    pub integrity_result: Option<String>,
    /// `foreign_key_check` violations from the last completed run. Always
    /// reported, never fatal (decision 3).
    pub foreign_key_violations: Vec<String>,
    /// Where the verified backup lives, once one has ever been written.
    pub backup_path: Option<String>,
    /// The most recent time the routine was due but skipped because the
    /// daemon wasn't idle.
    pub last_skip_at: Option<DateTime<Utc>>,
    /// Why it was skipped (the busy reasons, e.g. "1 graph(s) currently
    /// running").
    pub last_skip_reason: Option<String>,
    /// Number of consecutive busy-skip deferrals since the last *completed*
    /// run. A completed run (any outcome) resets this to 0; a busy skip
    /// increments it. Backstops FR2: when this is non-zero for ≥ 72h the
    /// daemon forces a run anyway.
    #[serde(default)]
    pub deferred_count: u32,
    /// First busy-skip timestamp since the last completed run (`None` when
    /// the routine is either pristine or has completed at least once since
    /// the last skip). The 72h deadline in FR2 is measured from here.
    pub first_deferred_at: Option<DateTime<Utc>>,
    /// True when the most recent *completed* run was forced while the daemon
    /// was busy by the FR2 72h override. Always false for idle-path and
    /// on-demand runs.
    #[serde(default)]
    pub ran_while_busy: bool,
}

impl DbHealthStatus {
    pub fn from_json(s: &str) -> Self {
        serde_json::from_str(s).unwrap_or_default()
    }

    pub fn to_json(&self) -> String {
        // A `Vec`/`Option`-only struct always serializes; a failure here
        // would be a programmer error (e.g. a non-finite float), not a
        // runtime condition to recover from.
        serde_json::to_string(self).expect("DbHealthStatus always serializes")
    }
}

/// Is a run due? `None` (never run) is always due. Otherwise, due once
/// [`HEALTH_CHECK_INTERVAL_SECS`] have elapsed since `last_run_at`.
///
/// Note this only looks at `last_run_at`, not `last_skip_at` — a run that
/// was skipped for busy-ness stays due (and is re-evaluated on the next
/// poll) rather than waiting out a fresh 24h window from the skip.
pub fn is_due(last_run_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    match last_run_at {
        None => true,
        Some(t) => now.signed_duration_since(t).num_seconds() >= HEALTH_CHECK_INTERVAL_SECS,
    }
}

/// Records a completed run over the stored status `prior`, keeping the pass
/// anchors: a pass sets `last_passed_at` and clears `unpassed_since`; any other
/// outcome keeps the last pass (a status written before `last_passed_at`
/// existed counts its own `Passed` run as that pass) and starts
/// `unpassed_since` at the first failure of the run.
pub fn with_pass_record(prior: &DbHealthStatus, mut next: DbHealthStatus) -> DbHealthStatus {
    if next.outcome == Some(DbHealthOutcome::Passed) {
        next.last_passed_at = next.last_run_at;
        next.unpassed_since = None;
        return next;
    }
    let legacy_pass = (prior.outcome == Some(DbHealthOutcome::Passed))
        .then_some(prior.last_run_at)
        .flatten();
    next.last_passed_at = prior.last_passed_at.or(legacy_pass);
    next.unpassed_since = match next.last_passed_at {
        Some(_) => None,
        None => prior.unpassed_since.or(next.last_run_at),
    };
    next
}

/// The time FR6 measures "has not passed for" from: the last pass, else the
/// start of the current run of failures. `None` when neither is recorded.
pub fn pass_anchor(status: &DbHealthStatus) -> Option<DateTime<Utc>> {
    status.last_passed_at.or(status.unpassed_since).or_else(|| {
        (status.outcome == Some(DbHealthOutcome::Passed))
            .then_some(status.last_run_at)
            .flatten()
    })
}

/// FR2 pure predicate: true when the routine has been deferred (busy-skipped)
/// for at least [`MAX_HEALTH_DEFERRAL`] seconds since `first_deferred_at`.
/// `None` (never deferred, or the last completed run reset the counter) →
/// false.
pub fn first_deferral_exceeded(status: &DbHealthStatus, now: DateTime<Utc>) -> bool {
    match status.first_deferred_at {
        None => false,
        Some(t) => now.signed_duration_since(t).num_seconds() >= MAX_HEALTH_DEFERRAL,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_due_when_never_run() {
        assert!(is_due(None, Utc::now()));
    }

    #[test]
    fn is_due_false_just_after_a_run() {
        let now = Utc::now();
        assert!(!is_due(Some(now), now));
    }

    #[test]
    fn is_due_false_shortly_before_the_interval_elapses() {
        let now = Utc::now();
        let last_run = now - chrono::Duration::seconds(HEALTH_CHECK_INTERVAL_SECS - 1);
        assert!(!is_due(Some(last_run), now));
    }

    #[test]
    fn is_due_true_once_the_interval_has_elapsed() {
        let now = Utc::now();
        let last_run = now - chrono::Duration::seconds(HEALTH_CHECK_INTERVAL_SECS);
        assert!(is_due(Some(last_run), now));
    }

    #[test]
    fn is_due_true_well_past_the_interval() {
        let now = Utc::now();
        let last_run = now - chrono::Duration::days(30);
        assert!(is_due(Some(last_run), now));
    }

    #[test]
    fn status_json_round_trips() {
        let first_deferred_at = Utc::now();
        let status = DbHealthStatus {
            last_run_at: Some(Utc::now()),
            outcome: Some(DbHealthOutcome::Passed),
            last_passed_at: None,
            unpassed_since: None,
            integrity_result: Some("ok".to_string()),
            foreign_key_violations: vec!["graph_specs rowid=1 -> graphs".to_string()],
            backup_path: Some("/home/user/.canopy/canopy.db.backup".to_string()),
            last_skip_at: None,
            last_skip_reason: None,
            deferred_count: 3,
            first_deferred_at: Some(first_deferred_at),
            ran_while_busy: true,
        };
        let json = status.to_json();
        let round_tripped = DbHealthStatus::from_json(&json);
        assert_eq!(round_tripped.outcome, Some(DbHealthOutcome::Passed));
        assert_eq!(round_tripped.integrity_result, status.integrity_result);
        assert_eq!(
            round_tripped.foreign_key_violations,
            status.foreign_key_violations
        );
        assert_eq!(round_tripped.backup_path, status.backup_path);
        assert_eq!(round_tripped.deferred_count, 3);
        assert_eq!(round_tripped.first_deferred_at, Some(first_deferred_at));
        assert!(round_tripped.ran_while_busy);
    }

    #[test]
    fn status_from_json_defaults_on_garbage() {
        let status = DbHealthStatus::from_json("not json");
        assert!(status.last_run_at.is_none());
        assert!(status.outcome.is_none());
    }

    #[test]
    fn status_from_json_defaults_on_missing_key() {
        // Simulates a fresh install: `get_state` returns `None`, which the
        // caller maps to an empty string / never calls this with — but an
        // empty-object JSON (e.g. from a future schema) must still parse to
        // the "never run" default rather than erroring.
        let status = DbHealthStatus::from_json("{}");
        assert!(status.last_run_at.is_none());
        assert!(status.outcome.is_none());
        assert!(status.foreign_key_violations.is_empty());
        assert_eq!(status.deferred_count, 0);
        assert!(status.first_deferred_at.is_none());
        assert!(!status.ran_while_busy);
    }

    #[test]
    fn status_from_json_fills_defaults_for_new_fields() {
        // A status persisted before CB93 added the deferral fields: every
        // key the older schema wrote is present, the three new keys are
        // absent. `#[serde(default)]` must fill only the missing fields —
        // a missing key must never make serde reject the whole object and
        // hand back `DbHealthStatus::default()`, which would silently drop
        // the recorded run outcome and backup path.
        let json = r#"{
            "last_run_at": "2026-10-01T00:00:00Z",
            "outcome": "passed",
            "integrity_result": "ok",
            "foreign_key_violations": [],
            "backup_path": "/home/user/.canopy/canopy.db.backup",
            "last_skip_at": null,
            "last_skip_reason": null
        }"#;
        let status = DbHealthStatus::from_json(json);

        assert!(status.last_run_at.is_some(), "old field must survive");
        assert_eq!(status.outcome, Some(DbHealthOutcome::Passed));
        assert_eq!(status.integrity_result.as_deref(), Some("ok"));
        assert_eq!(
            status.backup_path.as_deref(),
            Some("/home/user/.canopy/canopy.db.backup")
        );
        assert_eq!(status.deferred_count, 0);
        assert!(status.first_deferred_at.is_none());
        assert!(!status.ran_while_busy);
    }

    #[test]
    fn first_deferral_exceeded_false_before_72h() {
        let now = Utc::now();
        // 71h59m: one minute short of the ceiling.
        let status = DbHealthStatus {
            first_deferred_at: Some(now - chrono::Duration::seconds(MAX_HEALTH_DEFERRAL - 60)),
            ..Default::default()
        };
        assert!(!first_deferral_exceeded(&status, now));
    }

    #[test]
    fn first_deferral_exceeded_true_at_72h() {
        let now = Utc::now();
        let status = DbHealthStatus {
            first_deferred_at: Some(now - chrono::Duration::seconds(MAX_HEALTH_DEFERRAL)),
            ..Default::default()
        };
        assert!(first_deferral_exceeded(&status, now));
    }

    #[test]
    fn first_deferral_exceeded_false_when_never_deferred() {
        let now = Utc::now();
        assert!(!first_deferral_exceeded(&DbHealthStatus::default(), now));
    }
}
