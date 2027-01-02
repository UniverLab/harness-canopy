//! The slow retry of a 401-refused token: the same token dials again only
//! after [`TOKEN_RETRY_INTERVAL`], a fresh sign-in dials at once, an
//! accepted token clears the error, and nothing dials while disabled or
//! signed out. Each test breaks when its production branch regresses: a
//! skipped cooldown, a per-attempt error rewrite, or a new token made to
//! wait.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::application::ports::StateRepository as _;
use crate::db::Database;
use crate::domain::canopy_config::CanopyConfig;
use crate::remote::auth::{self, GitHubIdentity};
use crate::remote::connection::DevicePeers;
use crate::remote::live::RelayPhase;
use crate::remote::relay::{
    after_phase, apply_wait, next_action, note_token_rejected, record_reconnect,
    record_token_rejected, After, ConnectionRegistry, Decision, Next, RejectedToken, Wait,
    REMOTE_ERROR_KEY, REMOTE_RECONNECT_KEY,
};
use crate::remote::token_retry::TOKEN_RETRY_INTERVAL;
use crate::sessions::ws::SessionsState;
use crate::sessions::SessionHub;

const LOGIN: &str = "octocat";
const OLD_TOKEN: &str = "gho_old";
const NEW_TOKEN: &str = "gho_new";
const REJECT_MESSAGE: &str = "github token rejected: run canopy remote login";

/// One enabled, signed-in host directory with a database and session state.
struct Harness {
    dir: tempfile::TempDir,
    db: Database,
    sessions: Arc<SessionsState>,
    connections: ConnectionRegistry,
    peers: DevicePeers,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Database::new(&dir.path().join("test.db")).expect("database");
        let mut config = CanopyConfig::default();
        config.remote.enabled = true;
        config.save_for_tests(dir.path()).expect("config");
        auth::save_identity(
            dir.path(),
            &GitHubIdentity {
                token: OLD_TOKEN.to_string(),
                login: LOGIN.to_string(),
                id: 1,
            },
        )
        .expect("identity");
        let sessions = SessionsState::for_test(
            SessionHub::new(Arc::new(db.clone()), "test-host".to_string()),
            "test-token".to_string(),
        );
        Self {
            dir,
            db,
            sessions,
            connections: ConnectionRegistry::default(),
            peers: DevicePeers::default(),
        }
    }

    fn set_enabled(&self, enabled: bool) {
        let mut config = CanopyConfig::load(self.dir.path());
        config.remote.enabled = enabled;
        config.save_for_tests(self.dir.path()).expect("config");
    }

    fn sign_in(&self, token: &str) {
        auth::save_identity(
            self.dir.path(),
            &GitHubIdentity {
                token: token.to_string(),
                login: LOGIN.to_string(),
                id: 1,
            },
        )
        .expect("identity");
    }

    fn decide(&self, rejected: Option<&RejectedToken>, now: Instant) -> Next {
        next_action(&Decision {
            data_dir: self.dir.path(),
            db: &self.db,
            rejected,
            rejected_label: None,
            connections: &self.connections,
            sessions: &self.sessions,
            peers: &self.peers,
            now,
        })
    }

    fn error(&self) -> String {
        self.db
            .get_state(REMOTE_ERROR_KEY)
            .expect("state")
            .unwrap_or_default()
    }
}

fn is_wait(next: &Next, wait: Wait) -> bool {
    matches!(next, Next::Wait(found) if *found == wait)
}

#[test]
fn same_token_waits_out_its_cooldown() {
    let harness = Harness::new();
    let now = Instant::now();
    let mut rejected = None;
    note_token_rejected(&harness.db, &mut rejected, OLD_TOKEN.to_string(), now);
    let rejected = rejected.expect("rejected");
    assert_eq!(rejected.next_retry, now + TOKEN_RETRY_INTERVAL);

    // Just before the cooldown expires the same token still waits, and the
    // wait still reports the token as rejected.
    let waiting = harness.decide(
        Some(&rejected),
        now + TOKEN_RETRY_INTERVAL - Duration::from_secs(1),
    );
    assert!(is_wait(&waiting, Wait::Rejected), "same token must wait");
    if let Next::Wait(wait) = waiting {
        assert_eq!(
            crate::remote::relay::wait_phase(&wait),
            RelayPhase::TokenRejected
        );
    }

    // Past the cooldown the same token dials again: retries are unlimited.
    let retry = harness.decide(
        Some(&rejected),
        now + TOKEN_RETRY_INTERVAL + Duration::from_secs(1),
    );
    assert!(
        matches!(retry, Next::Connect { .. }),
        "same token must retry after its cooldown"
    );
}

#[test]
fn repeated_refusals_keep_the_first_error() {
    let harness = Harness::new();
    let now = Instant::now();
    let mut rejected = None;
    note_token_rejected(&harness.db, &mut rejected, OLD_TOKEN.to_string(), now);
    assert_eq!(harness.error(), REJECT_MESSAGE);
    // A second 401 for the same token restarts the cooldown but leaves the
    // stored error untouched: one error for the first refusal, not one per
    // attempt.
    let later = now + TOKEN_RETRY_INTERVAL + Duration::from_secs(1);
    note_token_rejected(&harness.db, &mut rejected, OLD_TOKEN.to_string(), later);
    assert_eq!(harness.error(), REJECT_MESSAGE);
    let rejected = rejected.expect("rejected");
    assert_eq!(rejected.next_retry, later + TOKEN_RETRY_INTERVAL);
}

#[test]
fn fresh_sign_in_dials_at_once() {
    let harness = Harness::new();
    let now = Instant::now();
    let mut rejected = None;
    note_token_rejected(&harness.db, &mut rejected, OLD_TOKEN.to_string(), now);
    let rejected = rejected.expect("rejected");

    // A new sign-in replaces the identity file; the refused token's
    // cooldown must not hold the new token back.
    harness.sign_in(NEW_TOKEN);
    match harness.decide(Some(&rejected), now) {
        Next::Connect { token, .. } => assert_eq!(token, NEW_TOKEN),
        Next::Wait(wait) => panic!("new token must dial at once, got wait: {wait:?}"),
        Next::HostKeyError(error) => panic!("new token must dial at once: {error}"),
    }
}

#[test]
fn accepted_token_clears_error_and_reconnects() {
    let harness = Harness::new();
    record_token_rejected(&harness.db);
    assert_eq!(harness.error(), REJECT_MESSAGE);

    // A later accepted attempt serves as usual: the error clears and the
    // reconnect instant is recorded for `remote status`.
    record_reconnect(&harness.db);
    assert!(harness.error().is_empty());
    let reconnected = harness
        .db
        .get_state(REMOTE_RECONNECT_KEY)
        .expect("state")
        .unwrap_or_default();
    assert!(!reconnected.is_empty());
    assert_eq!(after_phase(&After::Served), RelayPhase::Connected);

    // With no refused token outstanding, the next decision dials.
    let now = Instant::now();
    assert!(
        matches!(harness.decide(None, now), Next::Connect { .. }),
        "no refused token means dial"
    );
}

#[test]
fn disabled_or_signed_out_never_dials() {
    let harness = Harness::new();
    let now = Instant::now();
    let mut rejected = None;
    note_token_rejected(&harness.db, &mut rejected, OLD_TOKEN.to_string(), now);

    // Disabled keeps the refused token but never dials.
    harness.set_enabled(false);
    let waiting = harness.decide(rejected.as_ref(), now);
    assert!(is_wait(&waiting, Wait::Disabled));
    let mut attempt = 4u32;
    apply_wait(&Wait::Disabled, &mut rejected, &mut None, &mut attempt);
    assert!(rejected.is_some(), "disabled keeps the refused token");
    assert_eq!(attempt, 0);

    // Signed out forgets the refused token and never dials either.
    auth::logout(harness.dir.path()).expect("logout");
    let waiting = harness.decide(rejected.as_ref(), now);
    assert!(is_wait(&waiting, Wait::SignedOut));
    let mut label = Some("some-label".to_string());
    let mut attempt = 4u32;
    apply_wait(&Wait::SignedOut, &mut rejected, &mut label, &mut attempt);
    assert!(rejected.is_none(), "sign-out forgets the refused token");
    assert!(label.is_none());
    assert_eq!(attempt, 0);
    assert_eq!(
        crate::remote::relay::wait_phase(&Wait::SignedOut),
        RelayPhase::Off
    );
    assert_eq!(
        crate::remote::relay::wait_phase(&Wait::Disabled),
        RelayPhase::Off
    );
}

/// Set `remote.mcp_autoconnect` in the harness config.
fn set_mcp_autoconnect(harness: &Harness, on: bool) {
    let mut config = CanopyConfig::load(harness.dir.path());
    config.remote.mcp_autoconnect = on;
    config.save_for_tests(harness.dir.path()).expect("config");
}

#[test]
fn mcp_autoconnect_dials_with_remote_disabled_when_signed_in() {
    let harness = Harness::new();
    harness.set_enabled(false);
    harness.sign_in(NEW_TOKEN);
    set_mcp_autoconnect(&harness, true);
    let now = Instant::now();
    assert!(
        matches!(harness.decide(None, now), Next::Connect { .. }),
        "autoconnect on with remote disabled must dial once signed in"
    );
}

#[test]
fn mcp_autoconnect_off_with_remote_disabled_does_not_dial() {
    let harness = Harness::new();
    harness.set_enabled(false);
    harness.sign_in(NEW_TOKEN);
    set_mcp_autoconnect(&harness, false);
    let waiting = harness.decide(None, Instant::now());
    assert!(is_wait(&waiting, Wait::Disabled));
}

#[test]
fn mcp_autoconnect_on_while_signed_out_waits_for_sign_in() {
    let harness = Harness::new();
    harness.set_enabled(false);
    auth::logout(harness.dir.path()).expect("logout");
    set_mcp_autoconnect(&harness, true);
    let waiting = harness.decide(None, Instant::now());
    assert!(is_wait(&waiting, Wait::SignedOut));
}
