//! Host timezone label shown next to cron schedules.
//!
//! Cron expressions are evaluated in the host's local timezone, so every
//! surface that shows a cron schedule also shows this label. The label
//! reports the offset in effect when it is computed, so across a
//! daylight-saving change it changes with the clock.

/// Format a timezone label from an offset in seconds and an optional IANA
/// zone name: `America/Bogota (UTC-05:00)`, or just `UTC+05:30` when the
/// zone name cannot be read.
pub fn format_label(zone: Option<&str>, offset_seconds: i32) -> String {
    let sign = if offset_seconds < 0 { '-' } else { '+' };
    let abs = offset_seconds.unsigned_abs();
    let offset = format!("UTC{sign}{:02}:{:02}", abs / 3600, abs % 3600 / 60);
    match zone {
        Some(name) => format!("{name} ({offset})"),
        None => offset,
    }
}

/// Current host timezone label, for example `America/Bogota (UTC-05:00)`.
/// Falls back to the bare offset when the zone name cannot be read.
pub fn cron_timezone_label() -> String {
    let offset_seconds = chrono::Local::now().offset().local_minus_utc();
    let zone = iana_time_zone::get_timezone().ok();
    format_label(zone.as_deref(), offset_seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_label_examples() {
        assert_eq!(
            format_label(Some("America/Bogota"), -18000),
            "America/Bogota (UTC-05:00)"
        );
        assert_eq!(format_label(None, 3600), "UTC+01:00");
        assert_eq!(format_label(None, 0), "UTC+00:00");
        assert_eq!(format_label(None, 19800), "UTC+05:30");
        assert_eq!(format_label(None, -12600), "UTC-03:30");
    }
}
