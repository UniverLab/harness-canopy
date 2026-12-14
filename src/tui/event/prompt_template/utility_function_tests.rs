use super::*;

/// should_send_on_shift_enter requires both conditions
#[test]
fn should_send_on_shift_enter_both_required() {
    assert!(!should_send_on_shift_enter(false, false));
    assert!(!should_send_on_shift_enter(true, false));
    assert!(!should_send_on_shift_enter(false, true));
    assert!(should_send_on_shift_enter(true, true));
}

/// normalize_prompt_char_input passes through chars with no modifiers
#[test]
fn normalize_prompt_char_input_no_modifiers() {
    assert_eq!(
        normalize_prompt_char_input('a', KeyModifiers::empty()),
        Some('a')
    );
    assert_eq!(
        normalize_prompt_char_input('Z', KeyModifiers::empty()),
        Some('Z')
    );
}

/// normalize_prompt_char_input passes through chars with only SHIFT
#[test]
fn normalize_prompt_char_input_shift_only() {
    assert_eq!(
        normalize_prompt_char_input('a', KeyModifiers::SHIFT),
        Some('a')
    );
    assert_eq!(
        normalize_prompt_char_input('Z', KeyModifiers::SHIFT),
        Some('Z')
    );
}

/// normalize_prompt_char_input returns None for CTRL alone
#[test]
fn normalize_prompt_char_input_ctrl_alone() {
    assert_eq!(
        normalize_prompt_char_input('a', KeyModifiers::CONTROL),
        None
    );
}

/// normalize_prompt_char_input normalizes AltGr chars (Ctrl+Alt)
#[test]
fn normalize_prompt_char_input_altgr() {
    let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
    assert_eq!(normalize_prompt_char_input('q', altgr), Some('@'));
    assert_eq!(normalize_prompt_char_input('Q', altgr), Some('@'));
    assert_eq!(normalize_prompt_char_input('2', altgr), Some('@'));
    // Other chars pass through
    assert_eq!(normalize_prompt_char_input('x', altgr), Some('x'));
}

/// normalize_altgr_char maps known AltGr sequences
#[test]
fn normalize_altgr_char_mappings() {
    assert_eq!(normalize_altgr_char('q'), '@');
    assert_eq!(normalize_altgr_char('Q'), '@');
    assert_eq!(normalize_altgr_char('2'), '@');
}

/// normalize_altgr_char passes through other characters
#[test]
fn normalize_altgr_char_passthrough() {
    assert_eq!(normalize_altgr_char('a'), 'a');
    assert_eq!(normalize_altgr_char('Z'), 'Z');
    assert_eq!(normalize_altgr_char('1'), '1');
    assert_eq!(normalize_altgr_char('@'), '@');
}

/// normalize_prompt_char_input with all modifier combinations
#[test]
fn normalize_prompt_char_input_all_combinations() {
    let alt_only = KeyModifiers::ALT;
    let super_only = KeyModifiers::SUPER;

    // Alt alone: None
    assert_eq!(normalize_prompt_char_input('a', alt_only), None);
    // Super alone: None
    assert_eq!(normalize_prompt_char_input('a', super_only), None);
    // Shift+Ctrl: None (not treated specially)
    assert_eq!(
        normalize_prompt_char_input('a', KeyModifiers::SHIFT | KeyModifiers::CONTROL),
        None
    );
}
