//! Shelf review client frame parsing.
//!
//! Split from `protocol_parse` for the file-size gate: the `shelf_seen`,
//! `shelf_comment`, `shelf_comment_delete`, `shelf_comments` and
//! `shelf_decide` frames parse here, and `protocol` routes to them.

use serde_json::Value;

use super::super::{bad_request, opt_str_field, req_field, str_field, ClientFrame, FrameError};

/// Parse one shelf review frame (`shelf_seen`, `shelf_comment`,
/// `shelf_comment_delete`, `shelf_comments`, `shelf_decide`).
/// `media_sec` and `comment_id` arrive as JSON numbers; a negative
/// `media_sec` is refused here, before the store ever sees it.
pub(crate) fn parse_shelf_review_frame(
    value: &Value,
    frame: &str,
) -> Result<ClientFrame, FrameError> {
    let req = req_field(value, frame)?;
    let file_id = str_field(value, frame, "file_id")?;
    match frame {
        "shelf_seen" => Ok(ClientFrame::ShelfSeen { req, file_id }),
        "shelf_comment_delete" => {
            let comment_id = match value.get("comment_id") {
                Some(Value::Number(n)) => n.as_i64().ok_or_else(|| {
                    bad_request(None, format!("{frame}: field 'comment_id' out of range"))
                })?,
                Some(Value::Null) | None => {
                    return Err(bad_request(
                        None,
                        format!("{frame}: missing field 'comment_id'"),
                    ));
                }
                Some(_) => {
                    return Err(bad_request(
                        None,
                        format!("{frame}: field 'comment_id' must be a number"),
                    ));
                }
            };
            Ok(ClientFrame::ShelfCommentDelete {
                req,
                file_id,
                comment_id,
            })
        }
        "shelf_comments" => Ok(ClientFrame::ShelfComments { req, file_id }),
        "shelf_comment" => {
            let body = str_field(value, frame, "body")?;
            let media_sec = match value.get("media_sec") {
                Some(Value::Number(n)) => Some(n.as_i64().ok_or_else(|| {
                    bad_request(None, format!("{frame}: field 'media_sec' out of range"))
                })?),
                Some(Value::Null) | None => None,
                Some(_) => {
                    return Err(bad_request(
                        None,
                        format!("{frame}: field 'media_sec' must be a number"),
                    ));
                }
            };
            if media_sec.is_some_and(|s| s < 0) {
                return Err(bad_request(
                    None,
                    format!("{frame}: field 'media_sec' must be non-negative"),
                ));
            }
            Ok(ClientFrame::ShelfComment {
                req,
                file_id,
                body,
                media_sec,
            })
        }
        "shelf_decide" => {
            let decision = opt_str_field(value, frame, "decision")?;
            Ok(ClientFrame::ShelfDecide {
                req,
                file_id,
                decision,
            })
        }
        _ => Err(bad_request(Some(req), format!("unknown frame '{frame}'"))),
    }
}
