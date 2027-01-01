//! Parse helpers for the host-metrics, toast and shelf-get client frames.
//! `parse_client_frame` in `protocol.rs` routes to them.

use serde_json::Value;

use super::{bad_request, opt_u64_field, req_field, str_field, ClientFrame, FrameError};

pub(super) fn parse_host_metrics_frame(
    value: &Value,
    frame: &str,
) -> Result<ClientFrame, FrameError> {
    match frame {
        "host.metrics" => {
            let req = req_field(value, frame)?;
            Ok(ClientFrame::HostMetrics { req })
        }
        "host.metrics.watch" => {
            let interval_s = opt_u64_field(value, frame, "interval_s")?;
            Ok(ClientFrame::HostMetricsWatch { interval_s })
        }
        _ => Ok(ClientFrame::HostMetricsUnwatch),
    }
}

pub(super) fn parse_toast_frame(value: &Value, frame: &str) -> Result<ClientFrame, FrameError> {
    let req = req_field(value, frame)?;
    let event_id = str_field(value, frame, "event_id")?;
    if frame == "toast_dismiss" {
        return Ok(ClientFrame::ToastDismiss { req, event_id });
    }
    let minutes = opt_u64_field(value, frame, "minutes")?
        .map(|m| {
            u32::try_from(m)
                .map_err(|_| bad_request(None, format!("{frame}: field 'minutes' out of range")))
        })
        .transpose()?;
    Ok(ClientFrame::ToastSnooze {
        req,
        event_id,
        minutes,
    })
}

/// Parse a `shelf_get` frame: `from_part` resumes at that part, while an
/// absent or `null` field (or one naming no real part, settled by the
/// sender) means the whole file from part 0.
pub(super) fn parse_shelf_get_frame(value: &Value, frame: &str) -> Result<ClientFrame, FrameError> {
    let req = req_field(value, frame)?;
    let file_id = str_field(value, frame, "file_id")?;
    let from_part = opt_u64_field(value, frame, "from_part")?
        .map(|part| {
            u32::try_from(part)
                .map_err(|_| bad_request(None, format!("{frame}: field 'from_part' out of range")))
        })
        .transpose()?;
    Ok(ClientFrame::ShelfGet {
        req,
        file_id,
        from_part,
    })
}

/// Parse one shelf review frame (`shelf_seen`, `shelf_comment`,
/// `shelf_comments`, `shelf_decide`).
pub(super) fn parse_shelf_review_frame(
    value: &Value,
    frame: &str,
) -> Result<ClientFrame, FrameError> {
    let req = req_field(value, frame)?;
    let file_id = str_field(value, frame, "file_id")?;
    match frame {
        "shelf_seen" => Ok(ClientFrame::ShelfSeen { req, file_id }),
        "shelf_comments" => Ok(ClientFrame::ShelfComments { req, file_id }),
        "shelf_comment" => {
            let body = str_field(value, frame, "body")?;
            let media_sec = opt_u64_field(value, frame, "media_sec")?
                .map(|s| {
                    i64::try_from(s).map_err(|_| {
                        bad_request(None, format!("{frame}: field 'media_sec' out of range"))
                    })
                })
                .transpose()?;
            Ok(ClientFrame::ShelfComment {
                req,
                file_id,
                body,
                media_sec,
            })
        }
        "shelf_decide" => {
            let decision = super::opt_str_field(value, frame, "decision")?;
            Ok(ClientFrame::ShelfDecide {
                req,
                file_id,
                decision,
            })
        }
        _ => Err(bad_request(Some(req), format!("unknown frame '{frame}'"))),
    }
}
