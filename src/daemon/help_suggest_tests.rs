//! Pure tests of the `help` Remote and dictation tip: the rules, the question
//! classes and the device count. No database, no files.
use super::*;

fn cfg(enabled: bool, transcriber: &[&str]) -> CanopyConfig {
    let mut cfg: CanopyConfig = toml::from_str("").expect("empty TOML parses");
    cfg.remote.enabled = enabled;
    cfg.remote.transcribe_command = transcriber.iter().map(|s| s.to_string()).collect();
    cfg
}

#[test]
fn a_remote_question_with_the_remote_off_gets_the_pairing_tip() {
    let tip = remote_suggestion("Can I use my phone?", &cfg(false, &[]), 0);
    assert_eq!(tip, Some(TIP_PAIR));
    assert!(tip.unwrap().contains("canopy remote pair"));
}

#[test]
fn a_dictation_question_with_the_remote_off_gets_the_pairing_tip() {
    assert_eq!(
        remote_suggestion("How do I dictate?", &cfg(false, &[]), 0),
        Some(TIP_PAIR)
    );
}

#[test]
fn an_enabled_remote_with_zero_devices_is_not_in_use() {
    assert_eq!(
        remote_suggestion("remote access", &cfg(true, &[]), 0),
        Some(TIP_PAIR)
    );
}

#[test]
fn a_remote_in_use_without_a_transcriber_gets_the_dictation_tip() {
    assert_eq!(
        remote_suggestion("remote access", &cfg(true, &[]), 1),
        Some(TIP_DICTATE)
    );
}

#[test]
fn a_transcriber_of_an_empty_string_still_counts_as_empty() {
    assert_eq!(
        remote_suggestion("remote access", &cfg(true, &[""]), 1),
        Some(TIP_DICTATE)
    );
    assert_eq!(
        remote_suggestion("remote access", &cfg(true, &["   "]), 1),
        Some(TIP_DICTATE)
    );
}

#[test]
fn a_remote_in_use_with_a_transcriber_gets_no_tip() {
    assert_eq!(
        remote_suggestion("remote access", &cfg(true, &["/bin/stt"]), 1),
        None
    );
}

#[test]
fn a_weather_question_gets_no_tip() {
    assert_eq!(
        remote_suggestion("What is the weather?", &cfg(false, &[]), 0),
        None
    );
}

#[test]
fn a_browser_notification_question_gets_no_tip() {
    assert_eq!(
        remote_suggestion("browser notifications", &cfg(false, &[]), 0),
        None
    );
}

#[test]
fn a_spanish_general_question_is_general() {
    assert_eq!(
        remote_suggestion("¿Qué puedo hacer?", &cfg(false, &[]), 0),
        Some(TIP_PAIR)
    );
}

#[test]
fn a_bare_help_gets_no_tip() {
    assert_eq!(remote_suggestion("help", &cfg(false, &[]), 0), None);
}

#[test]
fn a_question_with_movil_is_remote_related() {
    assert_eq!(
        remote_suggestion("¿Funciona desde el móvil?", &cfg(false, &[]), 0),
        Some(TIP_PAIR)
    );
}

#[test]
fn a_nota_de_voz_question_is_dictation_related() {
    assert_eq!(
        remote_suggestion("una nota de voz", &cfg(true, &[]), 1),
        Some(TIP_DICTATE)
    );
}

#[test]
fn a_device_list_error_counts_as_zero_devices() {
    let listed: anyhow::Result<Vec<u8>> = Err(anyhow::anyhow!("db down"));
    assert_eq!(device_count_or_zero(listed), 0);
    assert_eq!(device_count_or_zero(Ok(vec![1u8, 2])), 2);
}
