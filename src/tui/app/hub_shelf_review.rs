//! Review helpers for the hub's Shelf tab: filter state, comment box state,
//! mouse hit-test actions, timestamp parsing/formatting, and display badges.

use crate::sessions::protocol::ShelfItem;

/// Which subset of shelf files the Shelf tab shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ShelfFilter {
    #[default]
    All,
    Unseen,
    Changes,
}

impl ShelfFilter {
    pub(crate) const ALL: [ShelfFilter; 3] =
        [ShelfFilter::All, ShelfFilter::Unseen, ShelfFilter::Changes];

    /// Cycle `All -> Unseen -> Changes -> All`.
    pub(crate) fn next(self) -> Self {
        match self {
            ShelfFilter::All => ShelfFilter::Unseen,
            ShelfFilter::Unseen => ShelfFilter::Changes,
            ShelfFilter::Changes => ShelfFilter::All,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            ShelfFilter::All => "All",
            ShelfFilter::Unseen => "Unseen",
            ShelfFilter::Changes => "Changes",
        }
    }

    pub(crate) fn matches(self, item: &ShelfItem) -> bool {
        match self {
            ShelfFilter::All => true,
            ShelfFilter::Unseen => !item.seen,
            ShelfFilter::Changes => item.decision.as_deref() == Some("changes_requested"),
        }
    }
}

/// Multi-line comment editor state while `c` or `r` is open.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct ShelfCommentBox {
    pub buf: String,
    /// Optional timestamp text (`ss`, `m:ss`, or `h:mm:ss`) for audio/video files.
    pub media_time: String,
    /// Whether typing targets `media_time` instead of `buf`.
    pub focus_time: bool,
    /// Short validation or submit error message shown inside the box.
    pub err: Option<String>,
    /// When `true` (`r`), sending also records decision `"changes_requested"`.
    pub decide_on_send: bool,
}

/// Clickable controls rendered inside the Shelf tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShelfMouseAction {
    Open,
    Approve,
    Changes,
    Comment,
    Mark,
    MarkSession,
    Delete,
    CopyPath,
    ConfirmYes,
    ConfirmNo,
    CommentSend,
    CommentCancel,
    CommentBody,
    CommentTime,
}

/// Whether `mime` is an audio or video type that accepts timestamped comments.
pub(crate) fn is_media_mime(mime: &str) -> bool {
    mime.starts_with("video/") || mime.starts_with("audio/")
}

/// Parse an optional media timestamp in `ss`, `m:ss`, or `h:mm:ss` form.
/// Only ASCII digits are allowed; blank input returns `Ok(None)`.
pub(crate) fn parse_shelf_timestamp(input: &str) -> Result<Option<i64>, &'static str> {
    const MSG: &str = "Use ss, m:ss, or h:mm:ss";
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let parts: Vec<&str> = trimmed.split(':').collect();
    let parse_digits = |s: &str| -> Result<i64, &'static str> {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(MSG);
        }
        s.parse::<i64>().map_err(|_| MSG)
    };
    let total = match parts.as_slice() {
        [sec] => parse_digits(sec)?,
        [min, sec] => {
            if sec.len() != 2 {
                return Err(MSG);
            }
            let m = parse_digits(min)?;
            let s = parse_digits(sec)?;
            if s >= 60 {
                return Err(MSG);
            }
            m.checked_mul(60)
                .and_then(|v| v.checked_add(s))
                .ok_or(MSG)?
        }
        [hour, min, sec] => {
            if min.len() != 2 || sec.len() != 2 {
                return Err(MSG);
            }
            let h = parse_digits(hour)?;
            let m = parse_digits(min)?;
            let s = parse_digits(sec)?;
            if m >= 60 || s >= 60 {
                return Err(MSG);
            }
            h.checked_mul(3600)
                .and_then(|v| v.checked_add(m.checked_mul(60)?))
                .and_then(|v| v.checked_add(s))
                .ok_or(MSG)?
        }
        _ => return Err(MSG),
    };
    Ok(Some(total))
}

/// Format seconds as `m:ss` (or `h:mm:ss` at or above one hour).
pub(crate) fn format_shelf_timestamp(sec: i64) -> String {
    let sec = sec.max(0);
    if sec >= 3600 {
        format!("{}:{:02}:{:02}", sec / 3600, (sec % 3600) / 60, sec % 60)
    } else {
        format!("{}:{:02}", sec / 60, sec % 60)
    }
}

/// The hub tab bar label: `Shelf (<n>)` while any file is unseen.
pub(crate) fn shelf_tab_label(unseen_count: usize) -> String {
    if unseen_count > 0 {
        format!("Shelf ({unseen_count})")
    } else {
        "Shelf".to_string()
    }
}

/// Format a comment's RFC 3339 timestamp as local `%Y-%m-%d %H:%M`, falling
/// back to the raw string when unparseable.
pub(crate) fn comment_date(created_at: &str) -> String {
    crate::sessions::shelf_time::format_shelf_local(created_at, "%Y-%m-%d %H:%M")
}

/// Sign and word for a review decision (never conveyed by colour alone).
pub(crate) fn decision_badge(decision: Option<&str>) -> Option<(&'static str, &'static str)> {
    match decision {
        Some("approved") => Some(("✓", "approved")),
        Some("changes_requested") => Some(("✎", "changes")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_shelf_timestamp_accepts_ss_mss_hmmss_and_blank() {
        assert_eq!(parse_shelf_timestamp(""), Ok(None));
        assert_eq!(parse_shelf_timestamp("   "), Ok(None));
        assert_eq!(parse_shelf_timestamp("0"), Ok(Some(0)));
        assert_eq!(parse_shelf_timestamp("45"), Ok(Some(45)));
        assert_eq!(parse_shelf_timestamp("90"), Ok(Some(90)));
        assert_eq!(parse_shelf_timestamp("1:05"), Ok(Some(65)));
        assert_eq!(parse_shelf_timestamp("12:34"), Ok(Some(754)));
        assert_eq!(parse_shelf_timestamp("1:02:03"), Ok(Some(3723)));
    }

    #[test]
    fn parse_shelf_timestamp_rejects_invalid_formats() {
        for bad in [
            "-1", "abc", "1:5", "1:2:03", "1:02:3", "1:60", "1:2:60", "1:60:00", ":30", "1:",
            "1:2:3:4", "1.5", "1a:02",
        ] {
            let err = parse_shelf_timestamp(bad).expect_err(bad);
            assert_eq!(err, "Use ss, m:ss, or h:mm:ss", "input {bad:?}");
        }
    }

    #[test]
    fn format_shelf_timestamp_formats_minutes_and_hours() {
        assert_eq!(format_shelf_timestamp(0), "0:00");
        assert_eq!(format_shelf_timestamp(65), "1:05");
        assert_eq!(format_shelf_timestamp(3723), "1:02:03");
        assert_eq!(format_shelf_timestamp(-5), "0:00");
    }

    #[test]
    fn shelf_tab_label_only_shows_count_when_nonzero() {
        assert_eq!(shelf_tab_label(0), "Shelf");
        assert_eq!(shelf_tab_label(3), "Shelf (3)");
    }

    #[test]
    fn comment_date_formats_rfc3339_and_falls_back() {
        let expected = chrono::DateTime::parse_from_rfc3339("2026-04-10T14:35:22Z")
            .unwrap()
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M")
            .to_string();
        assert_eq!(comment_date("2026-04-10T14:35:22Z"), expected);
        assert_eq!(comment_date("raw-date"), "raw-date");
    }

    #[test]
    fn comment_date_same_instant_matches_fixed_offset() {
        assert_eq!(
            comment_date("2026-06-01T22:34:00Z"),
            comment_date("2026-06-01T17:34:00-05:00")
        );
        assert_eq!(
            comment_date("2026-06-02T01:15:00Z"),
            comment_date("2026-06-01T20:15:00-05:00")
        );
    }

    #[test]
    fn filter_cycles_all_unseen_changes() {
        let f = ShelfFilter::All;
        assert_eq!(f.label(), "All");
        let f = f.next();
        assert_eq!(f, ShelfFilter::Unseen);
        assert_eq!(f.label(), "Unseen");
        let f = f.next();
        assert_eq!(f, ShelfFilter::Changes);
        assert_eq!(f.label(), "Changes");
        assert_eq!(f.next(), ShelfFilter::All);
    }
}
