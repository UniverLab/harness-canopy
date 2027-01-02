//! Delivery-merge behaviour: due sends for one session inside one window
//! arrive as a single message (FR8). Uses the real hub with `cat` sessions,
//! the same stub the delivery task's own tests use.

use crate::db::Database;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::db::scheduled_prompts::ScheduledPromptProvenance;
use crate::scheduler::cron_scheduler::held_sends::HeldTracker;
use crate::scheduler::cron_scheduler::scheduled_prompts::{
    deliver_due_at, deliver_due_scheduled_prompts_with_window, DeliveryOptions,
};
use crate::sessions::{SessionHub, SessionKind, SpawnRequest};

fn test_db() -> (Arc<Database>, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::new(&dir.path().join("test.db")).expect("test database");
    (Arc::new(db), dir)
}

fn test_hub(db: &Arc<Database>) -> SessionHub {
    SessionHub::with_broadcast_capacity(Arc::clone(db), "test-host".to_string(), 256)
}

fn agent_spawn(cli: &str) -> SpawnRequest {
    SpawnRequest {
        kind: SessionKind::Agent,
        cli: cli.to_string(),
        model: None,
        workdir: "/tmp".to_string(),
        name: None,
        prompt: None,
        interactive_args: None,
        fallback_args: None,
        model_flag: None,
        id: None,
        harness_conversation_id: None,
        accent: None,
        yolo: false,
        preserve_args: false,
    }
}

fn whole_seconds_ago(secs: i64) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp(chrono::Utc::now().timestamp() - secs, 0)
        .expect("whole-second timestamp")
}

fn due_send(
    db: &Database,
    id: &str,
    prompt: &str,
    session_id: &str,
    fire_at: chrono::DateTime<chrono::Utc>,
    provenance: Option<&ScheduledPromptProvenance>,
) {
    db.insert_scheduled_prompt(
        id,
        prompt,
        session_id,
        Some("/tmp"),
        fire_at,
        None,
        provenance,
    )
    .expect("insert scheduled send");
}

fn due_ids(db: &Database) -> Vec<String> {
    db.list_due_scheduled_prompts(chrono::Utc::now())
        .expect("list due")
        .iter()
        .map(|send| send.id.clone())
        .collect()
}

fn wait_for_output(session: &crate::sessions::HubSession, needle: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let contents = session.test_contents().unwrap_or_default();
        if contents.contains(needle) {
            return contents;
        }
        // The live view can tear mid-line or scroll past under parallel
        // load; the scrollback-backed text is the stable oracle.
        let all = session.test_all_text().unwrap_or_default();
        if all.contains(needle) {
            return all;
        }
        assert!(
            Instant::now() < deadline,
            "output never arrived: expected {needle:?} in {contents:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn named_graph(id: &str, name: &str) -> crate::domain::graphs::Graph {
    use crate::domain::graphs::{Graph, GraphStatus};
    Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode: crate::domain::graphs::ApprovalMode::Gate,
        infra_node_id: None,
        id: id.into(),
        name: name.into(),
        description: None,
        workdir: "/tmp".into(),
        status: GraphStatus::Draft,
        trigger: None,
        created_at: chrono::Utc::now(),
        started_at: None,
        completed_at: None,
        autorun_at: None,
        auto_continue_at: None,
        auto_continue_action: None,
        active_run_queue_id: None,
        hooks: std::collections::BTreeMap::new(),
        require_spec_type: false,
        spec_review_mode: Default::default(),
        enabled: true,
        enable_at: None,
        expires_at: None,
    }
}

/// Two sends 10 s apart arrive as one message, in order, with separators
/// and origin lines.
#[test]
fn two_sends_ten_seconds_apart_arrive_as_one_ordered_message() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&agent_spawn("cat")).expect("spawn cat session");
    super::ready_fixture(&session);
    db.insert_graph(&named_graph("g-merge", "merge-graph"))
        .expect("insert graph");

    due_send(
        &db,
        "ss-first",
        "merge-first-AAA",
        &session.id,
        whole_seconds_ago(120),
        Some(&ScheduledPromptProvenance::hook("g-merge", "on_failed")),
    );
    due_send(
        &db,
        "ss-second",
        "merge-second-BBB",
        &session.id,
        whole_seconds_ago(110),
        None,
    );

    deliver_due_scheduled_prompts_with_window(&db, &hub, &mut HeldTracker::new(), 60, 600);

    assert!(due_ids(&db).is_empty(), "a merged group is consumed");
    let contents = wait_for_output(&session, "--- delivery 2 of 2 ---");
    assert!(contents.contains("--- delivery 1 of 2 ---"), "{contents:?}");
    assert!(
        contents.contains(&format!(
            "graph merge-graph → {}\nmerge-first-AAA",
            session.name()
        )),
        "{contents:?}"
    );
    assert!(
        contents.contains(&format!("you → {}\n", session.name())),
        "{contents:?}"
    );
    let first = contents.find("merge-first-AAA").expect("first echoed");
    let second = contents.find("merge-second-BBB").expect("second echoed");
    assert!(first < second, "parts stay in fire_at order: {contents:?}");
    let _ = hub.kill(&session.id);
}

/// A lone send is delivered when its window closes, and not before.
#[test]
fn lone_send_waits_for_its_window_close() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&agent_spawn("cat")).expect("spawn cat session");
    super::ready_fixture(&session);
    let fire_at = chrono::DateTime::from_timestamp(chrono::Utc::now().timestamp() + 2, 0)
        .expect("whole-second timestamp");
    due_send(&db, "ss-lone", "lone-prompt", &session.id, fire_at, None);

    // Each pass is judged at an explicit instant — before the send is due,
    // inside its window, and after the window closes — so no wall-clock
    // sleep has to land on either side of the 4-second window edge.
    let due_at = |at: chrono::DateTime<chrono::Utc>| {
        db.list_due_scheduled_prompts(at)
            .expect("list due")
            .iter()
            .map(|send| send.id.clone())
            .collect::<Vec<_>>()
    };
    let opts = DeliveryOptions {
        window_s: 4,
        max_hold_s: 600,
        pre_escape_quiet_s: crate::domain::settings::default_int("scheduler.pre_escape_quiet_s")
            as u64,
    };
    let before_due = fire_at - chrono::Duration::seconds(1);
    deliver_due_at(&db, &hub, &mut HeldTracker::new(), opts, before_due);
    assert!(
        due_at(before_due).is_empty(),
        "nothing is due before fire_at"
    );

    let window_open = fire_at + chrono::Duration::seconds(1);
    deliver_due_at(&db, &hub, &mut HeldTracker::new(), opts, window_open);
    assert_eq!(
        due_at(window_open),
        vec!["ss-lone".to_string()],
        "the window is still open: nothing delivered yet"
    );

    let window_closed = fire_at + chrono::Duration::seconds(5);
    deliver_due_at(&db, &hub, &mut HeldTracker::new(), opts, window_closed);
    assert!(
        due_at(window_closed).is_empty(),
        "the closed window delivers"
    );
    wait_for_output(&session, "lone-prompt");
    let _ = hub.kill(&session.id);
}

/// Window 0 delivers each send separately, exactly as today.
#[test]
fn zero_window_disables_merging() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&agent_spawn("cat")).expect("spawn cat session");
    super::ready_fixture(&session);
    due_send(
        &db,
        "ss-a",
        "zero-first",
        &session.id,
        whole_seconds_ago(120),
        None,
    );
    due_send(
        &db,
        "ss-b",
        "zero-second",
        &session.id,
        whole_seconds_ago(110),
        None,
    );

    let mut held = HeldTracker::new();
    deliver_due_scheduled_prompts_with_window(&db, &hub, &mut held, 0, 600);

    // The first send's echo leaves the session busy: the second is its own
    // send and waits for readiness like any other.
    assert_eq!(due_ids(&db), vec!["ss-b".to_string()], "second send held");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !session
        .test_all_text()
        .unwrap_or_default()
        .contains("zero-first")
    {
        assert!(Instant::now() < deadline, "the first send never landed");
        std::thread::sleep(Duration::from_millis(50));
    }
    session.set_last_output_at_for_test(chrono::Utc::now() - chrono::Duration::seconds(60));
    deliver_due_scheduled_prompts_with_window(&db, &hub, &mut held, 0, 600);

    assert!(due_ids(&db).is_empty(), "both sends are consumed");
    let contents = wait_for_output(&session, "zero-second");
    assert!(contents.contains("zero-first"), "{contents:?}");
    assert!(
        !contents.contains("--- delivery"),
        "no separator without merging: {contents:?}"
    );
    let _ = hub.kill(&session.id);
}

/// A held group stays unsplit until typing clears, and keeps collecting
/// meanwhile.
#[test]
fn held_group_collects_and_delivers_unsplit() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&agent_spawn("cat")).expect("spawn cat session");
    super::ready_fixture(&session);
    session.write_to_pty(b"abc").expect("type abc");
    due_send(
        &db,
        "ss-h1",
        "held-one",
        &session.id,
        whole_seconds_ago(120),
        None,
    );
    due_send(
        &db,
        "ss-h2",
        "held-two",
        &session.id,
        whole_seconds_ago(110),
        None,
    );

    let mut held = HeldTracker::new();
    deliver_due_scheduled_prompts_with_window(&db, &hub, &mut held, 60, 600);
    assert_eq!(due_ids(&db).len(), 2, "typing holds the whole group");

    due_send(
        &db,
        "ss-h3",
        "held-three",
        &session.id,
        chrono::Utc::now(),
        None,
    );
    deliver_due_scheduled_prompts_with_window(&db, &hub, &mut held, 60, 600);
    assert_eq!(due_ids(&db).len(), 3, "the open group keeps collecting");

    session.write_to_pty(b"\x15").expect("ctrl-u clears");
    std::thread::sleep(Duration::from_millis(2200));
    // The child's echoes re-stamp the PTY clock; pin it back so the release
    // comes from the cleared line, not from outracing them.
    session.set_last_output_at_for_test(chrono::Utc::now() - chrono::Duration::seconds(60));
    deliver_due_scheduled_prompts_with_window(&db, &hub, &mut held, 60, 600);

    assert!(due_ids(&db).is_empty(), "the released group is consumed");
    let contents = wait_for_output(&session, "--- delivery 3 of 3 ---");
    assert!(contents.contains("--- delivery 1 of 3 ---"), "{contents:?}");
    let one = contents.find("held-one").expect("one echoed");
    let two = contents.find("held-two").expect("two echoed");
    let three = contents.find("held-three").expect("three echoed");
    assert!(one < two && two < three, "order kept: {contents:?}");
    let _ = hub.kill(&session.id);
}

/// 25 due parts arrive as a 20-part message then a 5-part message, in order.
#[test]
fn twenty_five_parts_arrive_as_twenty_then_five() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&agent_spawn("cat")).expect("spawn cat session");
    super::ready_fixture(&session);
    for i in 0..25 {
        due_send(
            &db,
            &format!("ss-{i:02}"),
            &format!("merge-part-{i:02}"),
            &session.id,
            whole_seconds_ago(600 - i64::from(i)),
            None,
        );
    }

    let mut held = HeldTracker::new();
    deliver_due_scheduled_prompts_with_window(&db, &hub, &mut held, 60, 600);

    // The first chunk's echo leaves the session busy: the second waits for
    // the next pass like any other send.
    assert_eq!(due_ids(&db).len(), 5, "the first 20 are consumed");
    assert_eq!(
        session.test_written_prompts().len(),
        1,
        "only the first block is written before the session is quiet again"
    );
    for _ in 0..4 {
        std::thread::sleep(Duration::from_millis(150));
        session.set_last_output_at_for_test(chrono::Utc::now() - chrono::Duration::seconds(60));
        deliver_due_scheduled_prompts_with_window(&db, &hub, &mut held, 60, 600);
        if due_ids(&db).is_empty() {
            break;
        }
    }
    assert!(due_ids(&db).is_empty(), "both chunks are consumed");
    let written = session.test_written_prompts();
    assert_eq!(written.len(), 2, "two written blocks: {written:?}");
    for (block, range) in [(&written[0], 0..20), (&written[1], 20..25)] {
        for i in 0..25 {
            let marker = format!("merge-part-{i:02}");
            assert_eq!(
                block.matches(&marker).count(),
                usize::from(range.contains(&i)),
                "{marker} count in {range:?}: {block:?}"
            );
        }
        let positions: Vec<usize> = range
            .clone()
            .map(|i| block.find(&format!("merge-part-{i:02}")).unwrap())
            .collect();
        assert!(
            positions.windows(2).all(|w| w[0] < w[1]),
            "parts out of order in {range:?}: {block:?}"
        );
    }
    let _ = hub.kill(&session.id);
}

/// Wait until `marker` is echoed and the output has stopped growing, then
/// mark the session quiet again, as if the CLI had finished its turn.
fn settle(session: &crate::sessions::HubSession, marker: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut last_len = 0;
    loop {
        let all = session.test_all_text().unwrap_or_default();
        if all.contains(marker) && all.len() == last_len {
            break;
        }
        assert!(Instant::now() < deadline, "{marker} never landed");
        last_len = all.len();
        std::thread::sleep(Duration::from_millis(300));
    }
    session.set_last_output_at_for_test(chrono::Utc::now() - chrono::Duration::seconds(60));
}

/// A single 100 KiB part goes alone in its own message, intact.
#[test]
fn oversize_part_goes_alone_and_intact() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&agent_spawn("cat")).expect("spawn cat session");
    super::ready_fixture(&session);
    let big = format!("BIGSTART{}BIGEND", "z".repeat(100 * 1024));
    due_send(
        &db,
        "ss-big",
        &big,
        &session.id,
        whole_seconds_ago(120),
        None,
    );
    due_send(
        &db,
        "ss-small",
        "tiny-part",
        &session.id,
        whole_seconds_ago(110),
        None,
    );

    let mut held = HeldTracker::new();
    deliver_due_scheduled_prompts_with_window(&db, &hub, &mut held, 60, 600);

    // The oversize part goes alone: the small one is never merged into it,
    // and its echo leaves the session busy, so the small one waits.
    assert_eq!(due_ids(&db), vec!["ss-small".to_string()], "goes alone");
    // The oversize part scrolled far past the live view: assert over all
    // text that it went out intact.
    settle(&session, "BIGEND");
    assert!(
        session
            .test_all_text()
            .unwrap_or_default()
            .contains("BIGSTART"),
        "the oversize write landed"
    );

    deliver_due_scheduled_prompts_with_window(&db, &hub, &mut held, 60, 600);
    assert!(due_ids(&db).is_empty(), "both messages are consumed");
    let contents = wait_for_output(&session, "tiny-part");
    let all = session.test_all_text().unwrap_or_default();
    assert!(all.contains("BIGEND"), "the oversize part is never split");
    assert!(
        all.find("BIGSTART") < all.find("BIGEND"),
        "the oversize part is intact: {contents:?}"
    );
    let _ = hub.kill(&session.id);
}

/// Spec-review and deliver provenances render their origin lines.
#[test]
fn spec_review_and_deliver_origins_render() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&agent_spawn("cat")).expect("spawn cat session");
    super::ready_fixture(&session);
    db.insert_graph(&named_graph("g-9", "review-graph"))
        .expect("insert graph");
    let mut review = ScheduledPromptProvenance::spec_review();
    review.graph_id = "g-9".to_string();
    due_send(
        &db,
        "ss-review",
        "review-body",
        &session.id,
        whole_seconds_ago(120),
        Some(&review),
    );
    due_send(
        &db,
        "ss-deliver",
        "deliver-body",
        &session.id,
        whole_seconds_ago(110),
        Some(&ScheduledPromptProvenance::deliver("g-9", "n-1", "r-1")),
    );

    deliver_due_scheduled_prompts_with_window(&db, &hub, &mut HeldTracker::new(), 60, 600);

    assert!(due_ids(&db).is_empty(), "the group is consumed");
    let contents = wait_for_output(&session, "deliver-body");
    assert!(
        contents.contains(&format!("spec review → {}\nreview-body", session.name())),
        "{contents:?}"
    );
    assert!(
        contents.contains(&format!(
            "graph review-graph → {}\ndeliver-body",
            session.name()
        )),
        "{contents:?}"
    );
    let _ = hub.kill(&session.id);
}

/// A prompt-builder send (no provenance) is stamped `you → <destination>`:
/// no fire time, and the destination is named, never its id.
#[test]
fn builder_origin_is_you_and_destination_is_named() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&agent_spawn("cat")).expect("spawn cat session");
    super::ready_fixture(&session);
    due_send(
        &db,
        "ss-t1",
        "time-one",
        &session.id,
        whole_seconds_ago(3600),
        None,
    );
    due_send(
        &db,
        "ss-t2",
        "time-two",
        &session.id,
        whole_seconds_ago(3500),
        None,
    );

    deliver_due_scheduled_prompts_with_window(&db, &hub, &mut HeldTracker::new(), 60, 600);

    assert!(due_ids(&db).is_empty(), "the group is consumed");
    let contents = wait_for_output(&session, "time-two");
    assert!(
        contents.contains(&format!("you → {}\ntime-one", session.name())),
        "{contents:?}"
    );
    assert!(!contents.contains("scheduled "), "{contents:?}");
    assert!(!contents.contains(&session.id), "{contents:?}");
    let _ = hub.kill(&session.id);
}

/// Sends for two different sessions are never mixed.
#[test]
fn sessions_are_never_mixed() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let first = hub.spawn(&agent_spawn("cat")).expect("spawn first session");
    super::ready_fixture(&first);
    let second = hub
        .spawn(&agent_spawn("cat"))
        .expect("spawn second session");
    super::ready_fixture(&second);
    due_send(
        &db,
        "ss-a1",
        "session-a-one",
        &first.id,
        whole_seconds_ago(120),
        None,
    );
    due_send(
        &db,
        "ss-a2",
        "session-a-two",
        &first.id,
        whole_seconds_ago(110),
        None,
    );
    due_send(
        &db,
        "ss-b1",
        "session-b-only",
        &second.id,
        whole_seconds_ago(115),
        None,
    );

    deliver_due_scheduled_prompts_with_window(&db, &hub, &mut HeldTracker::new(), 60, 600);

    assert!(due_ids(&db).is_empty(), "both groups are consumed");
    let a = wait_for_output(&first, "session-a-two");
    assert!(a.contains("--- delivery 1 of 2 ---"), "{a:?}");
    assert!(!a.contains("session-b-only"), "no mixing: {a:?}");
    let b = wait_for_output(&second, "session-b-only");
    assert!(
        !b.contains("--- delivery"),
        "a lone send has no separator: {b:?}"
    );
    let _ = hub.kill(&first.id);
    let _ = hub.kill(&second.id);
}

/// A gone target fails each of its rows through the dead-target path.
#[test]
fn dead_target_fails_each_row() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let workdir = "/tmp/delivery-merge-dead-target";
    for (id, prompt) in [("ss-d1", "dead-one"), ("ss-d2", "dead-two")] {
        db.insert_scheduled_prompt(
            id,
            prompt,
            "session-that-no-longer-exists",
            Some(workdir),
            whole_seconds_ago(120),
            None,
            None,
        )
        .expect("insert scheduled send");
    }

    deliver_due_scheduled_prompts_with_window(&db, &hub, &mut HeldTracker::new(), 60, 600);

    assert!(due_ids(&db).is_empty(), "dead rows are consumed");
    let failed = db
        .list_failed_scheduled_prompts_for_workdir(workdir)
        .expect("list failed");
    assert_eq!(failed.len(), 2, "one failed row per send: {failed:?}");
}

/// A scheduled prompt from one named session to another arrives with the
/// engine's `<origin> → <destination>` header, and no id appears in it.
#[test]
fn named_session_to_named_session_is_stamped_once() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let caller = hub.spawn(&agent_spawn("cat")).expect("spawn caller");
    super::ready_fixture(&caller);
    let target = hub.spawn(&agent_spawn("cat")).expect("spawn target");
    super::ready_fixture(&target);
    due_send(
        &db,
        "ss-named",
        "named-body",
        &target.id,
        whole_seconds_ago(120),
        Some(&ScheduledPromptProvenance::agent(&caller.id)),
    );

    // Pre-escape stays off here: with the default quiet window the delivery
    // leads with a lone Escape byte, which `cat` echoes as `^[` and whose
    // output copy the parser consumes as an escape sequence — tearing the
    // header line's first cells (`clitocybe → ...` renders as `litocybe →`
    // or `^[clitocybe → ...`, depending on which copy is on screen). That
    // echo artifact is pre-escape's own suite to cover (part07); this test
    // owns the `<origin> → <destination>` stamp, so it delivers deterministically.
    deliver_due_at(
        &db,
        &hub,
        &mut HeldTracker::new(),
        DeliveryOptions {
            window_s: 0,
            max_hold_s: 600,
            pre_escape_quiet_s: 0,
        },
        chrono::Utc::now(),
    );

    assert!(due_ids(&db).is_empty(), "the send is consumed");
    // Poll the full scrollback: under a loaded gate the PTY echo can lag,
    // so an exact single-snapshot match is flaky.
    let deadline = Instant::now() + Duration::from_secs(30);
    let contents = loop {
        let all = target.test_all_text().unwrap_or_default();
        if all.contains("named-body")
            && all.contains(caller.name().as_str())
            && all.contains(target.name().as_str())
        {
            break all;
        }
        assert!(
            Instant::now() < deadline,
            "stamped send never landed: {all:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    let header = format!("{} → {}", caller.name(), target.name());
    assert!(contents.contains(&header), "{contents:?}");
    assert!(contents.contains("named-body"), "{contents:?}");
    assert!(!contents.contains(&caller.id), "{contents:?}");
    assert!(!contents.contains(&target.id), "{contents:?}");
    let _ = hub.kill(&caller.id);
    let _ = hub.kill(&target.id);
}
