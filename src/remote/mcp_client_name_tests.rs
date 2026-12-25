//! The client-name cleaner. Each test breaks when its rule regresses: a
//! control, direction or zero-width character kept, the ends not trimmed, or
//! the 128 cut applied before the filtering.

use super::mcp_client_name::clean_client_name;

#[test]
fn control_characters_are_removed() {
    assert_eq!(clean_client_name("a\u{0000}b\u{001F}c\u{007F}d"), "abcd");
    assert_eq!(clean_client_name("a\u{0080}b\u{009F}c"), "abc");
    assert_eq!(clean_client_name("line\nbreak\ttab\r"), "linebreaktab");
}

#[test]
fn direction_changing_and_zero_width_characters_are_removed() {
    assert_eq!(clean_client_name("a\u{061C}b"), "ab");
    assert_eq!(
        clean_client_name("a\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}b"),
        "ab"
    );
    assert_eq!(
        clean_client_name("a\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}b"),
        "ab"
    );
    assert_eq!(
        clean_client_name("a\u{2060}\u{2061}\u{2062}\u{2063}\u{2064}b"),
        "ab"
    );
    assert_eq!(
        clean_client_name("a\u{2066}\u{2067}\u{2068}\u{2069}b"),
        "ab"
    );
    assert_eq!(clean_client_name("\u{FEFF}a\u{FEFF}b"), "ab");
}

#[test]
fn the_ends_are_trimmed_after_filtering() {
    assert_eq!(clean_client_name("\u{202E}ab\n"), "ab");
    assert_eq!(clean_client_name("  \u{200B} claude \u{FEFF} "), "claude");
}

#[test]
fn a_name_is_cut_to_128_characters_after_the_filtering() {
    let padded = format!("{}{}", "\u{0001}".repeat(127), "a".repeat(200));
    let cleaned = clean_client_name(&padded);
    assert_eq!(cleaned.chars().count(), 128);
    assert_eq!(cleaned, "a".repeat(128));
}

#[test]
fn a_non_ascii_letter_counts_as_one_character() {
    let cleaned = clean_client_name(&"é".repeat(200));
    assert_eq!(cleaned.chars().count(), 128);
    assert!(cleaned.chars().all(|c| c == 'é'));
}

#[test]
fn an_ordinary_name_passes_unchanged() {
    assert_eq!(clean_client_name("claude-desktop"), "claude-desktop");
    assert_eq!(clean_client_name("Ünïcode café 数据"), "Ünïcode café 数据");
}
