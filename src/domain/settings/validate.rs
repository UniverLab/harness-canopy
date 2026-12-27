//! CM51: validation of a setting value against its [`SettingDef`].
//!
//! Every refusal names the key, the rejected value and the valid range, and
//! nothing is written when a value is refused.

use std::path::Path;

use super::{DurationUnit, Kind, SettingDef};

/// Validate `value` against `def`. `Ok(())` means the value may be written.
pub fn validate_value(def: &SettingDef, value: &toml_edit::Value) -> Result<(), String> {
    match def.kind {
        Kind::Bool => require_bool(def.key, value),
        Kind::Int { min, max } => require_int(def, value, min, max),
        Kind::Float { min, max } => require_float(def.key, value, min, max),
        Kind::Enum { options } => require_enum(def.key, value, options),
        Kind::String => require_string(def.key, value),
        Kind::ChronoFormat => require_chrono_format(def.key, value),
        Kind::Duration { unit, min, max } => require_duration(def, value, unit, min, max),
        Kind::PathList => require_path_list(def.key, value),
        Kind::StringList => require_string_list(def.key, value),
        // Structured values are validated by parsing the file, not here.
        Kind::Structured => Ok(()),
    }
}

/// Parse a value typed on the command line or sent over MCP. TOML syntax is
/// tried first; for a String or Enum setting whatever the user typed is the
/// string value, so `canopy config set theme modern` works unquoted.
pub fn parse_cli_value(def: &SettingDef, raw: &str) -> Result<toml_edit::Value, String> {
    if let Ok(value) = raw.parse::<toml_edit::Value>() {
        return Ok(value);
    }
    match def.kind {
        Kind::String | Kind::Enum { .. } | Kind::ChronoFormat => {
            Ok(toml_edit::Value::from(raw.to_string()))
        }
        _ => Err(format!(
            "{}: \"{}\" is not valid for {}",
            def.key,
            raw,
            def.kind_label()
        )),
    }
}

/// The value as it appears in an error message.
fn shown(value: &toml_edit::Value) -> String {
    value.to_string()
}

fn require_bool(key: &str, value: &toml_edit::Value) -> Result<(), String> {
    if value.as_bool().is_some() {
        return Ok(());
    }
    Err(format!("{key}: {} is not a boolean", shown(value)))
}

fn require_int(
    def: &SettingDef,
    value: &toml_edit::Value,
    min: i64,
    max: i64,
) -> Result<(), String> {
    let key = def.key;
    let Some(number) = value.as_integer() else {
        return Err(format!("{key}: {} is not a whole number", shown(value)));
    };
    if key == "rag_max_file_mb" {
        // One definition of the ceiling: reuse the validator the wizard and
        // doctor already share.
        if crate::domain::canopy_config::validate_rag_max_file_mb(number.max(0) as u32).is_err() {
            return Err(range_error(key, number, min, max, ""));
        }
        return Ok(());
    }
    if number < min || number > max {
        return Err(range_error(key, number, min, max, ""));
    }
    Ok(())
}

fn require_float(key: &str, value: &toml_edit::Value, min: f64, max: f64) -> Result<(), String> {
    let number = value
        .as_float()
        .or_else(|| value.as_integer().map(|n| n as f64));
    let Some(number) = number else {
        return Err(format!("{key}: {} is not a number", shown(value)));
    };
    if number < min || number > max {
        return Err(format!(
            "{key}: {number} is out of range; valid range is {min}..={max}"
        ));
    }
    Ok(())
}

fn require_enum(
    key: &str,
    value: &toml_edit::Value,
    options: &'static [&'static str],
) -> Result<(), String> {
    let valid = options.join(", ");
    if let Some(text) = value.as_str() {
        if options.contains(&text) {
            return Ok(());
        }
        return Err(format!(
            "{key}: \"{text}\" is not valid; expected one of {valid}"
        ));
    }
    Err(format!(
        "{key}: {} is not valid; expected one of {valid}",
        shown(value)
    ))
}

fn require_string(key: &str, value: &toml_edit::Value) -> Result<(), String> {
    let Some(text) = value.as_str() else {
        return Err(format!("{key}: {} is not a string", shown(value)));
    };
    if key == "remote.host_label" {
        return require_host_label(key, text);
    }
    if key == "remote.stun_fallback" {
        return require_stun_fallback(key, text);
    }
    if key == "remote.relay_url" {
        return crate::domain::remote_config::validate_relay_url(text);
    }
    Ok(())
}

/// A host label must carry no control characters, and a non-empty label
/// must carry more than whitespace. `""` stays legal — the registry
/// default means the hostname — and length is not capped here: an overlong
/// label truncates at send time.
fn require_host_label(key: &str, label: &str) -> Result<(), String> {
    // Debug-format the label: a control-character rejection would otherwise
    // echo raw control bytes (newline, escape) into the message.
    if label.chars().any(|c| c.is_control()) {
        return Err(format!(
            "{key}: {label:?} is not valid; a host label must not contain control characters"
        ));
    }
    if !label.is_empty() && label.trim().is_empty() {
        return Err(format!(
            "{key}: {label:?} is not valid; a host label must not be blank (empty means the hostname)"
        ));
    }
    Ok(())
}

/// A STUN fallback is empty (no fallback) or a `stun:`/`stuns:` URL with
/// a non-empty host.
fn require_stun_fallback(key: &str, text: &str) -> Result<(), String> {
    if text.is_empty() {
        return Ok(());
    }
    for prefix in ["stun:", "stuns:"] {
        if let Some(rest) = text.strip_prefix(prefix) {
            if !rest.is_empty() {
                return Ok(());
            }
        }
    }
    Err(format!("{key} must be empty or a stun: / stuns: URL"))
}

fn require_chrono_format(key: &str, value: &toml_edit::Value) -> Result<(), String> {
    use chrono::format::{Item, StrftimeItems};
    use std::fmt::Write;
    let Some(text) = value.as_str() else {
        return Err(format!("{key}: {} is not a string", shown(value)));
    };
    let invalid = || format!("{key}: \"{text}\" is not a valid chrono format");
    if StrftimeItems::new(text).any(|item| matches!(item, Item::Error)) {
        return Err(invalid());
    }
    // Formatting an invalid format panics through `to_string()`; write into a
    // String and check the fmt::Result instead.
    let instant = chrono::NaiveDate::from_ymd_opt(2026, 1, 2)
        .and_then(|d| d.and_hms_opt(3, 4, 5))
        .expect("fixed instant is valid");
    let mut out = String::new();
    write!(out, "{}", instant.format(text)).map_err(|_| invalid())?;
    Ok(())
}

fn require_duration(
    def: &SettingDef,
    value: &toml_edit::Value,
    unit: DurationUnit,
    min: u64,
    max: u64,
) -> Result<(), String> {
    let key = def.key;
    let Some(number) = value.as_integer() else {
        return Err(format!("{key}: {} is not a whole number", shown(value)));
    };
    if number < min as i64 || number > max as i64 {
        return Err(range_error(
            key,
            number,
            min as i64,
            max as i64,
            unit.label(),
        ));
    }
    Ok(())
}

fn require_path_list(key: &str, value: &toml_edit::Value) -> Result<(), String> {
    let Some(entries) = value.as_array() else {
        return Err(format!("{key}: {} is not a list of paths", shown(value)));
    };
    for entry in entries.iter() {
        let Some(path) = entry.as_str() else {
            return Err(format!("{key}: {} is not a path", shown(entry)));
        };
        if !Path::new(path).is_dir() {
            return Err(format!("{key}: \"{path}\" is not a directory"));
        }
    }
    Ok(())
}

/// A list of non-empty strings: a program and its arguments.
fn require_string_list(key: &str, value: &toml_edit::Value) -> Result<(), String> {
    let Some(entries) = value.as_array() else {
        return Err(format!("{key}: {} is not a list of strings", shown(value)));
    };
    for entry in entries.iter() {
        let Some(text) = entry.as_str() else {
            return Err(format!("{key}: {} is not a string", shown(entry)));
        };
        if text.trim().is_empty() {
            return Err(format!("{key}: an empty entry is not allowed"));
        }
    }
    Ok(())
}

/// Validate the `[internal_model]` section of an already-parsed config:
/// every `[internal_model.overrides.<cap>]` key must name a supported
/// capability or one of its aliases (never both names of one capability),
/// every timeout must be within 1..=600 seconds, `mode` must be `rotate`,
/// `ensemble` or empty, `min_pass` must be 1..=16, and an effective
/// `ensemble` mode needs a crew. Overrides are dynamic keys outside the
/// settings registry, so this whole-config check is the only validation they
/// get; call it from the config load and the `config set` paths. Every
/// refusal names the offending key.
pub fn validate_internal_model(
    config: &crate::domain::canopy_config::CanopyConfig,
) -> Result<(), String> {
    use crate::domain::canopy_config::{canonical_capability, SUPPORTED_CAPABILITIES};
    let model = &config.internal_model;
    check_internal_timeout(
        "internal_model.default.timeout_secs",
        model.default.timeout_secs,
    )?;
    check_mode_and_pass(
        "internal_model.default",
        &model.default.mode,
        model.default.min_pass,
    )?;
    let mut names: Vec<&String> = model.overrides.keys().collect();
    names.sort();
    for name in &names {
        let cap = canonical_capability(name);
        if !SUPPORTED_CAPABILITIES.contains(&cap) {
            return Err(format!(
                "internal_model.overrides.{name} is not valid; expected one of {}",
                SUPPORTED_CAPABILITIES.join(", ")
            ));
        }
        let over = &model.overrides[*name];
        check_internal_timeout(
            &format!("internal_model.overrides.{name}.timeout_secs"),
            over.timeout_secs,
        )?;
        check_mode_and_pass(
            &format!("internal_model.overrides.{name}"),
            &over.mode,
            over.min_pass,
        )?;
        check_alias_pair(model, name, cap)?;
    }
    check_ensemble_has_crew(config)
}

/// Refuse an alias and its canonical capability both set under
/// `[internal_model.overrides]`: they name one capability twice.
fn check_alias_pair(
    model: &crate::domain::canopy_config::InternalModelConfig,
    name: &str,
    cap: &str,
) -> Result<(), String> {
    if name != cap && model.overrides.contains_key(cap) {
        return Err(format!(
            "internal_model.overrides.{name} and internal_model.overrides.{cap} name the same capability; keep one"
        ));
    }
    Ok(())
}

/// Refuse a `mode` outside `rotate`, `ensemble` or empty, and a `min_pass`
/// outside 1..=16. `prefix` names the table the keys sit in.
fn check_mode_and_pass(prefix: &str, mode: &str, min_pass: Option<u32>) -> Result<(), String> {
    use crate::domain::canopy_config::{MIN_PASS_RANGE, MODE_ENSEMBLE, MODE_ROTATE};
    if !mode.is_empty() && mode != MODE_ROTATE && mode != MODE_ENSEMBLE {
        return Err(format!(
            "{prefix}.mode: '{mode}' is not valid; expected {MODE_ROTATE} or {MODE_ENSEMBLE}"
        ));
    }
    if let Some(n) = min_pass {
        if !MIN_PASS_RANGE.contains(&n) {
            return Err(format!(
                "{prefix}.min_pass: {n} is out of range; valid range is 1..=16"
            ));
        }
    }
    Ok(())
}

/// Refuse an effective `ensemble` mode on a capability with no crew. The
/// message names the key the mode came from.
fn check_ensemble_has_crew(
    config: &crate::domain::canopy_config::CanopyConfig,
) -> Result<(), String> {
    use crate::domain::canopy_config::{Source, MODE_ENSEMBLE, SUPPORTED_CAPABILITIES};
    for cap in SUPPORTED_CAPABILITIES {
        let resolved = config.resolve_internal_model(cap);
        if resolved.mode != MODE_ENSEMBLE || !resolved.crew.trim().is_empty() {
            continue;
        }
        let key = match resolved.sources.mode {
            Source::Exception => format!("internal_model.overrides.{cap}.mode"),
            _ => "internal_model.default.mode".to_string(),
        };
        return Err(format!(
            "{key}: mode '{MODE_ENSEMBLE}' needs a crew, and {cap} has none"
        ));
    }
    Ok(())
}

/// Refuse an `[internal_model]` timeout of zero or above the ceiling; an
/// unset timeout (`None`) falls back down the precedence chain.
fn check_internal_timeout(key: &str, timeout: Option<u64>) -> Result<(), String> {
    use crate::domain::canopy_config::MAX_TIMEOUT_SECS;
    let Some(secs) = timeout else {
        return Ok(());
    };
    if secs == 0 || secs > MAX_TIMEOUT_SECS {
        return Err(format!(
            "{key}: {secs} is out of range; valid range is 1..={MAX_TIMEOUT_SECS}"
        ));
    }
    Ok(())
}

fn range_error(key: &str, value: i64, min: i64, max: i64, unit: &str) -> String {
    let suffix = if unit.is_empty() {
        String::new()
    } else {
        format!(" ({unit})")
    };
    format!("{key}: {value} is out of range; valid range is {min}..={max}{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::settings::find;

    fn value(text: &str) -> toml_edit::Value {
        text.parse().expect("valid TOML value")
    }

    #[test]
    fn config_set_refuses_type_and_range_errors() {
        let limit = find("spec_attempt_limit").unwrap();
        let error = validate_value(limit, &value("0")).unwrap_err();
        assert!(error.contains("spec_attempt_limit"), "{error}");
        assert!(error.contains("0 is out of range"), "{error}");
        assert!(error.contains("1..=20"), "{error}");

        let theme = find("theme").unwrap();
        let error = validate_value(theme, &value("\"neon\"")).unwrap_err();
        assert!(error.contains("theme"), "{error}");
        assert!(error.contains("neon"), "{error}");
        assert!(error.contains("classic"), "{error}");

        let threshold = find("similarity_threshold").unwrap();
        let error = validate_value(threshold, &value("\"x\"")).unwrap_err();
        assert!(error.contains("similarity_threshold"), "{error}");
    }

    /// CM52: a chrono format string is accepted only if it formats a fixed
    /// instant; the invalid specifier `%Q` is refused.
    #[test]
    fn chrono_format_is_validated_by_formatting() {
        let def = find("tui.datetime_format").unwrap();
        assert!(validate_value(def, &value("\"%Y-%m-%d %H:%M\"")).is_ok());
        assert!(validate_value(def, &value("\"%d/%m/%Y\"")).is_ok());
        let error = validate_value(def, &value("\"%Q\"")).unwrap_err();
        assert!(error.contains("tui.datetime_format"), "{error}");
        assert!(error.contains("not a valid chrono format"), "{error}");
        // A non-string is refused too.
        assert!(validate_value(def, &value("5")).is_err());

        let time = find("tui.time_format").unwrap();
        assert!(validate_value(time, &value("\"%H:%M\"")).is_ok());
        assert!(validate_value(time, &value("\"%Q\"")).is_err());
    }

    #[test]
    fn config_set_refuses_missing_directory_in_path_list() {
        let dirs = find("rag_personal_dirs").unwrap();
        let error = validate_value(dirs, &value("[\"/does/not/exist\"]")).unwrap_err();
        assert!(error.contains("rag_personal_dirs"), "{error}");
        assert!(error.contains("/does/not/exist"), "{error}");
        assert!(validate_value(dirs, &value("[\"/\"]")).is_ok());
    }

    #[test]
    fn host_label_rejects_control_characters_and_blank_labels() {
        let def = find("remote.host_label").unwrap();
        assert!(validate_value(def, &value("\"\"")).is_ok());
        assert!(validate_value(def, &value("\"home-server\"")).is_ok());
        // An overlong label is legal at save time: it truncates at send.
        assert!(validate_value(def, &value(&format!("\"{}\"", "a".repeat(100)))).is_ok());
        let control = validate_value(def, &value("\"bad\\nlabel\"")).unwrap_err();
        assert!(control.contains("remote.host_label"), "{control}");
        assert!(control.contains("control characters"), "{control}");
        // The rejected label is Debug-escaped: no raw newline reaches the message.
        assert!(!control.contains('\n'), "{control:?}");
        assert!(control.contains("bad\\nlabel"), "{control}");
        let blank = validate_value(def, &value("\"   \"")).unwrap_err();
        assert!(blank.contains("remote.host_label"), "{blank}");
        assert!(blank.contains("blank"), "{blank}");
    }

    #[test]
    fn rag_max_file_mb_uses_the_shared_ceiling_validator() {
        let def = find("rag_max_file_mb").unwrap();
        assert!(validate_value(def, &value("10")).is_ok());
        assert!(validate_value(def, &value("0")).is_err());
        assert!(validate_value(def, &value("101")).is_err());
    }

    #[test]
    fn stun_fallback_accepts_empty_and_stun_urls() {
        let def = find("remote.stun_fallback").unwrap();
        assert!(validate_value(def, &value("\"\"")).is_ok());
        assert!(validate_value(def, &value("\"stun:host:3478\"")).is_ok());
        assert!(validate_value(def, &value("\"stuns:host\"")).is_ok());
    }

    #[test]
    fn stun_fallback_rejects_non_stun_urls_and_bare_scheme() {
        let def = find("remote.stun_fallback").unwrap();
        for raw in ["\"http://x\"", "\"stun:\""] {
            let error = validate_value(def, &value(raw)).unwrap_err();
            assert_eq!(
                error, "remote.stun_fallback must be empty or a stun: / stuns: URL",
                "{error}"
            );
        }
    }

    #[test]
    fn relay_url_accepts_https_wss_and_loopback_only() {
        let def = find("remote.relay_url").unwrap();
        for valid in [
            "\"https://x\"",
            "\"wss://x\"",
            "\"http://localhost:8787\"",
            "\"http://127.0.0.1/\"",
            "\"ws://127.0.0.1\"",
            "\"http://[::1]/\"",
        ] {
            assert!(
                validate_value(def, &value(valid)).is_ok(),
                "expected {valid} to be accepted"
            );
        }
        let expected = "remote.relay_url must use https; plain http is allowed only for localhost";
        for invalid in [
            "\"http://evil.example\"",
            "\"ws://evil\"",
            "\"http://localhost.evil.com\"",
            "\"ftp://x\"",
            "\"x\"",
        ] {
            let error = validate_value(def, &value(invalid)).unwrap_err();
            assert_eq!(error, expected, "for {invalid}: {error}");
        }
    }

    /// The spec review timeout accepts 30..=1800 seconds and rejects
    /// anything outside, naming the key in the error.
    #[test]
    fn spec_review_timeout_range_is_enforced() {
        let def = find("spec_review.timeout_seconds").expect("timeout setting exists");

        for valid in ["30", "1800", "300"] {
            let parsed = parse_cli_value(def, valid).expect(valid);
            assert_eq!(parsed.as_integer(), valid.parse::<i64>().ok());
            assert!(validate_value(def, &parsed).is_ok(), "{valid} accepted");
        }
        for invalid in ["29", "1801"] {
            let parsed = parse_cli_value(def, invalid).expect(invalid);
            let error = validate_value(def, &parsed).unwrap_err();
            assert!(
                error.contains("spec_review.timeout_seconds"),
                "error names the key for {invalid}: {error}"
            );
        }
    }

    #[test]
    fn parse_cli_value_wraps_bare_text_only_for_string_and_enum_kinds() {
        assert_eq!(
            parse_cli_value(find("theme").unwrap(), "modern")
                .unwrap()
                .as_str(),
            Some("modern")
        );
        assert_eq!(
            parse_cli_value(find("embeddings_model").unwrap(), "intfloat/e5")
                .unwrap()
                .as_str(),
            Some("intfloat/e5")
        );
        assert!(parse_cli_value(find("spec_attempt_limit").unwrap(), "abc").is_err());
        assert_eq!(
            parse_cli_value(find("spec_attempt_limit").unwrap(), "7")
                .unwrap()
                .as_integer(),
            Some(7)
        );
    }
}
