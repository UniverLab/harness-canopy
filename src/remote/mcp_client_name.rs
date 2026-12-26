//! The OAuth client's name as this host stores and prints it.
//!
//! Any program can choose its own name when it registers with the relay, so
//! the name is cleaned before it is stored or printed: control characters and
//! invisible direction-changing or zero-width characters are removed, the ends
//! are trimmed, and the result is cut to [`MAX_CHARS`] code points.

/// Longest client name kept, in Unicode code points.
pub const MAX_CHARS: usize = 128;

/// Whether `c` is dropped from a client name: C0 and C1 controls, DEL, the
/// Arabic letter mark, zero-width and bidi-override characters, word joiner
/// and invisible operators, and the byte-order mark.
fn is_removed(c: char) -> bool {
    matches!(
        c as u32,
        0x00..=0x1F
            | 0x7F..=0x9F
            | 0x061C
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x2069
            | 0xFEFF
    )
}

/// The printable form of a client name: removed characters dropped, the ends
/// trimmed, then at most [`MAX_CHARS`] code points kept.
pub fn clean_client_name(raw: &str) -> String {
    raw.chars()
        .filter(|&c| !is_removed(c))
        .collect::<String>()
        .trim()
        .chars()
        .take(MAX_CHARS)
        .collect()
}
