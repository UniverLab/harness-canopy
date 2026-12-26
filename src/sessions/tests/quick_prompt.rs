//! Hub-side quick prompts: delivered as one submitted message on a clear
//! line, held with nothing written while the user has unsent input.

use std::time::{Duration, Instant};

use super::{agent_spawn, terminal_spawn, test_db, test_hub};
use crate::sessions::compose_guard::Delivery;

/// Collect every output chunk the PTY produces within `window`.
fn output_for(
    rx: &mut tokio::sync::broadcast::Receiver<(u64, Vec<u8>)>,
    window: Duration,
) -> Vec<u8> {
    let mut seen = Vec::new();
    let deadline = Instant::now() + window;
    while Instant::now() < deadline {
        match rx.try_recv() {
            Ok((_, chunk)) => seen.extend_from_slice(&chunk),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    seen
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn quick_prompt_is_held_with_nothing_written_while_input_is_unsent() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&agent_spawn("cat", "/tmp")).expect("spawn cat");
    let (_snapshot, mut rx) = session.attach().expect("attach");
    session.write_to_pty(b"typed").expect("type");
    let echoed = output_for(&mut rx, Duration::from_millis(500));
    assert!(contains(&echoed, b"typed"), "typing echoes: {echoed:?}");

    let delivery = session
        .quick_prompt_if_clear("quick-held")
        .expect("quick prompt");
    assert_eq!(delivery, Delivery::Held);
    let after = output_for(&mut rx, Duration::from_millis(800));
    assert!(
        !contains(&after, b"quick-held"),
        "a held quick prompt writes nothing: {after:?}"
    );
    let _ = hub.kill(&session.id);
}

#[test]
fn quick_prompt_on_a_clear_line_is_submitted_as_one_message() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub.spawn(&agent_spawn("cat", "/tmp")).expect("spawn cat");
    let (_snapshot, mut rx) = session.attach().expect("attach");

    let delivery = session
        .quick_prompt_if_clear("quick-sent")
        .expect("quick prompt");
    assert_eq!(delivery, Delivery::Delivered);
    let echoed = output_for(&mut rx, Duration::from_secs(3));
    assert!(
        contains(&echoed, b"quick-sent"),
        "prompt arrives: {echoed:?}"
    );
    let _ = hub.kill(&session.id);
}

#[test]
fn quick_prompt_frame_round_trips_multi_line_text() {
    use crate::sessions::protocol::{parse_client_frame, quick_prompt_frame, ClientFrame};
    let wire = quick_prompt_frame("r1", "s1", "first\nsecond");
    let frame = parse_client_frame(&wire).expect("quick_prompt parses");
    assert!(matches!(
        frame,
        ClientFrame::QuickPrompt { ref req, ref id, ref text }
            if req == "r1" && id == "s1" && text == "first\nsecond"
    ));
}

#[test]
fn quick_prompt_without_text_is_rejected() {
    use crate::sessions::protocol::parse_client_frame;
    let bare = r#"{"t":"quick_prompt","req":"r","id":"x"}"#;
    assert!(parse_client_frame(bare).is_err());
}

#[test]
fn named_quick_prompt_frames_parse_beside_the_text_form() {
    use crate::sessions::protocol::{parse_client_frame, ClientFrame};
    let list = parse_client_frame(r#"{"t":"quick_prompts","req":"q1"}"#).expect("list parses");
    assert!(matches!(list, ClientFrame::QuickPrompts { ref req } if req == "q1"));
    let named = parse_client_frame(r#"{"t":"quick_prompt","req":"n1","id":"s1","name":"recap"}"#)
        .expect("named parses");
    assert!(matches!(
        named,
        ClientFrame::QuickPromptNamed { ref req, ref id, ref name }
            if req == "n1" && id == "s1" && name == "recap"
    ));
    let text = parse_client_frame(r#"{"t":"quick_prompt","req":"t1","id":"s1","text":"hi"}"#)
        .expect("text form still parses");
    assert!(matches!(text, ClientFrame::QuickPrompt { .. }));
}

#[test]
fn quick_prompt_in_a_plain_terminal_is_inserted_and_not_submitted() {
    let (db, _dir) = test_db();
    let hub = test_hub(&db);
    let session = hub
        .spawn(&terminal_spawn("cat", "/tmp"))
        .expect("spawn terminal cat");
    let (_snapshot, mut rx) = session.attach().expect("attach");

    let delivery = session
        .quick_prompt_if_clear("quick-term")
        .expect("quick prompt");
    assert_eq!(delivery, Delivery::Delivered);
    // The tty echoes the typed text once; a submit would make cat print it again.
    let echoed = output_for(&mut rx, Duration::from_secs(2));
    let count = echoed
        .windows(b"quick-term".len())
        .filter(|w| *w == b"quick-term")
        .count();
    assert_eq!(count, 1, "inserted once, never submitted: {echoed:?}");
    let _ = hub.kill(&session.id);
}
