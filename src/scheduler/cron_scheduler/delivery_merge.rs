//! Rendering and packing merged scheduled-send deliveries.
//!
//! Pure text logic only: ordering parts, separators, and the size caps. The
//! origin header of each part comes from `delivery_header`; the delivery task
//! in `scheduled_prompts` resolves display names and performs the single
//! paste-and-submit write.

use super::delivery_header;
use crate::db::scheduled_prompts::ScheduledPrompt;

/// Most parts one merged message may hold (FR5).
pub(crate) const MAX_PARTS_PER_MESSAGE: usize = 20;
/// Most bytes one merged message may hold, separators and headers included
/// (FR5).
pub(crate) const MAX_MESSAGE_BYTES: usize = 64 * 1024;

/// Registry default for `scheduler.delivery_merge_window_s`, read here so
/// the delivery entry point and the scheduler agree on one number.
pub(crate) fn default_merge_window_s() -> u64 {
    u64::try_from(crate::domain::settings::default_int(
        "scheduler.delivery_merge_window_s",
    ))
    .unwrap_or(60)
}

/// One due send plus the display names the delivery task resolved for it.
pub(crate) struct ResolvedPart<'a> {
    pub send: &'a ScheduledPrompt,
    /// Name of the session the send is delivered to (never its id).
    pub destination_name: String,
    pub graph_name: Option<String>,
    pub session_name: Option<String>,
    pub agent_name: Option<String>,
}

/// Order parts `fire_at`-first, ties by `created_at`, then by id so sends
/// sharing one truncated second still come out deterministically.
pub(crate) fn sort_parts(parts: &mut [ResolvedPart<'_>]) {
    parts.sort_by(|a, b| {
        (a.send.fire_at, a.send.created_at, &a.send.id).cmp(&(
            b.send.fire_at,
            b.send.created_at,
            &b.send.id,
        ))
    });
}

/// One part's block: separator, then the delivered text (header and body).
pub(crate) fn render_block(index: usize, total: usize, part: &ResolvedPart<'_>) -> String {
    format!(
        "--- delivery {} of {} ---\n{}",
        index + 1,
        total,
        delivery_header::delivered_text(part)
    )
}

/// Join blocks into one message.
pub(crate) fn render_message(blocks: &[String]) -> String {
    blocks.join("\n")
}

/// Split block indices into consecutive messages holding at most
/// `MAX_PARTS_PER_MESSAGE` parts and `MAX_MESSAGE_BYTES` bytes each,
/// preserving order. A single part larger than the byte cap goes alone in
/// its own message, never split and never truncated.
pub(crate) fn pack_blocks(blocks: &[String]) -> Vec<Vec<usize>> {
    let mut messages: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    let mut current_len: usize = 0;
    for (index, block) in blocks.iter().enumerate() {
        if !current.is_empty() && !block_fits(&current, current_len, block.len()) {
            messages.push(std::mem::take(&mut current));
            current_len = 0;
        }
        current.push(index);
        current_len += block.len() + usize::from(current.len() > 1);
    }
    if !current.is_empty() {
        messages.push(current);
    }
    messages
}

/// Whether `block_len` still fits the open message: room for one more part
/// and the joined bytes (including this block's joining newline) within the
/// byte cap.
fn block_fits(current: &[usize], current_len: usize, block_len: usize) -> bool {
    current.len() < MAX_PARTS_PER_MESSAGE && current_len + 1 + block_len <= MAX_MESSAGE_BYTES
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(id: &str, prompt: &str) -> ScheduledPrompt {
        let at = chrono::Utc::now();
        ScheduledPrompt {
            id: id.to_string(),
            prompt: prompt.to_string(),
            target_session_id: "sess".to_string(),
            workdir: None,
            fire_at: at,
            created_at: at,
            builder_state: None,
            provenance: None,
        }
    }

    fn part<'a>(send: &'a ScheduledPrompt) -> ResolvedPart<'a> {
        ResolvedPart {
            send,
            destination_name: "worker".to_string(),
            graph_name: None,
            session_name: None,
            agent_name: None,
        }
    }

    #[test]
    fn parts_sort_by_fire_at_then_created_at() {
        let mut first = send("id-b", "first");
        first.fire_at = chrono::Utc::now() - chrono::Duration::minutes(2);
        let mut second = send("id-a", "second");
        second.fire_at = chrono::Utc::now() - chrono::Duration::minutes(1);
        let mut parts = [part(&second), part(&first)];
        sort_parts(&mut parts);
        assert_eq!(parts[0].send.prompt, "first");
        assert_eq!(parts[1].send.prompt, "second");
    }

    #[test]
    fn merged_message_has_one_header_per_block() {
        let a = send("a", "AAA");
        let b = send("b", "BBB");
        let parts = [part(&a), part(&b)];
        let blocks: Vec<String> = parts
            .iter()
            .enumerate()
            .map(|(i, p)| render_block(i, parts.len(), p))
            .collect();
        let message = render_message(&blocks);
        assert!(message.contains("--- delivery 1 of 2 ---"));
        assert!(message.contains("--- delivery 2 of 2 ---"));
        assert_eq!(message.matches(" → worker\n").count(), 2);
        assert!(message.find("AAA").expect("first") < message.find("BBB").expect("second"));
    }

    #[test]
    fn twenty_five_parts_pack_into_twenty_plus_five() {
        let blocks: Vec<String> = (0..25).map(|i| format!("block-{i}")).collect();
        let packed = pack_blocks(&blocks);
        assert_eq!(packed.len(), 2);
        assert_eq!(packed[0].len(), 20);
        assert_eq!(packed[1].len(), 5);
        assert_eq!(packed[0][0], 0);
        assert_eq!(packed[1][0], 20);
    }

    #[test]
    fn message_over_sixty_four_kib_starts_a_new_message() {
        let big = "x".repeat(40 * 1024);
        let blocks = vec![big.clone(), big];
        let packed = pack_blocks(&blocks);
        assert_eq!(packed.len(), 2, "two 40 KiB parts never share a message");
    }

    #[test]
    fn oversize_single_part_goes_alone_and_intact() {
        let big = "y".repeat(100 * 1024);
        let blocks = vec!["small".to_string(), big.clone(), "tail".to_string()];
        let packed = pack_blocks(&blocks);
        assert_eq!(packed.len(), 3);
        assert_eq!(packed[1], vec![1]);
        let message = render_message(
            &packed[1]
                .iter()
                .map(|i| blocks[*i].clone())
                .collect::<Vec<_>>(),
        );
        assert_eq!(message, big);
    }
}
