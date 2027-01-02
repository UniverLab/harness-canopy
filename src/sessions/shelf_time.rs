//! Local-time formatting shared by shelf surfaces (CLI and TUI).

use chrono::{DateTime, Local};

/// Parse `created_at` as RFC 3339, convert it to the local timezone, and
/// format it with `fmt`. Returns the raw string when parsing fails.
pub fn format_shelf_local(created_at: &str, fmt: &str) -> String {
    DateTime::parse_from_rfc3339(created_at)
        .map(|dt| dt.with_timezone(&Local).format(fmt).to_string())
        .unwrap_or_else(|_| created_at.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_instant_equal() {
        let utc = "2026-06-01T22:34:00Z";
        let bogota = "2026-06-01T17:34:00-05:00";
        assert_eq!(
            format_shelf_local(utc, "%H:%M"),
            format_shelf_local(bogota, "%H:%M")
        );
        assert_eq!(
            format_shelf_local(utc, "%Y-%m-%d %H:%M"),
            format_shelf_local(bogota, "%Y-%m-%d %H:%M")
        );

        let utc_next_day = "2026-06-02T01:15:00Z";
        let bogota_prev_day = "2026-06-01T20:15:00-05:00";
        assert_eq!(
            format_shelf_local(utc_next_day, "%Y-%m-%d %H:%M"),
            format_shelf_local(bogota_prev_day, "%Y-%m-%d %H:%M")
        );
    }

    #[test]
    fn fallback_raw() {
        assert_eq!(format_shelf_local("not-a-date", "%H:%M"), "not-a-date");
        assert_eq!(
            format_shelf_local("not-a-date", "%Y-%m-%d %H:%M"),
            "not-a-date"
        );
    }

    #[test]
    fn fmt_passthrough() {
        let hhmm = format_shelf_local("2026-06-01T22:34:00Z", "%H:%M");
        assert_eq!(hhmm.chars().count(), 5, "expected HH:MM, got {hhmm:?}");
        assert_eq!(hhmm.as_bytes()[2], b':', "expected HH:MM, got {hhmm:?}");

        let expected = DateTime::parse_from_rfc3339("2026-06-01T22:34:00Z")
            .unwrap()
            .with_timezone(&Local)
            .format("%Y-%m-%d %H:%M")
            .to_string();
        assert_eq!(
            format_shelf_local("2026-06-01T22:34:00Z", "%Y-%m-%d %H:%M"),
            expected
        );
    }
}
