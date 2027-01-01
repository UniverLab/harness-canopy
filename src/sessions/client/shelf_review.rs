//! Owner-review calls over the hub socket: `shelf_seen`, `shelf_comment`,
//! `shelf_comments` and `shelf_decide`.
//!
//! Split from `client/mod.rs` for the file-size gate.

use super::{new_req, HubClient};
use crate::sessions::protocol::{
    shelf_comment_frame, shelf_comments_frame, shelf_decide_frame, shelf_seen_frame, HostFrame,
    ShelfComment,
};

impl HubClient {
    /// `shelf_seen`: mark one shelf file as seen by the owner.
    pub fn shelf_seen(&self, file_id: &str) -> anyhow::Result<()> {
        let req = new_req();
        match self.request(&req, shelf_seen_frame(&req, file_id))? {
            HostFrame::Ok { .. } => Ok(()),
            other => anyhow::bail!("unexpected shelf_seen answer: {other:?}"),
        }
    }

    /// `shelf_comment`: append an owner comment and return the updated list.
    pub fn shelf_comment(
        &self,
        file_id: &str,
        body: &str,
        media_sec: Option<i64>,
    ) -> anyhow::Result<Vec<ShelfComment>> {
        let req = new_req();
        match self.request(&req, shelf_comment_frame(&req, file_id, body, media_sec))? {
            HostFrame::ShelfComments {
                file_id: echoed,
                comments,
                ..
            } => {
                if echoed != file_id {
                    tracing::debug!("hub answered shelf_comment for {file_id} with {echoed}");
                }
                Ok(comments)
            }
            other => anyhow::bail!("unexpected shelf_comment answer: {other:?}"),
        }
    }

    /// `shelf_comments`: list a shelf file's review comments oldest first.
    pub fn shelf_comments(&self, file_id: &str) -> anyhow::Result<Vec<ShelfComment>> {
        let req = new_req();
        match self.request(&req, shelf_comments_frame(&req, file_id))? {
            HostFrame::ShelfComments {
                file_id: echoed,
                comments,
                ..
            } => {
                if echoed != file_id {
                    tracing::debug!("hub answered shelf_comments for {file_id} with {echoed}");
                }
                Ok(comments)
            }
            other => anyhow::bail!("unexpected shelf_comments answer: {other:?}"),
        }
    }

    /// `shelf_decide`: set (`Some("approved"|"changes_requested")`) or
    /// clear (`None`).
    pub fn shelf_decide(&self, file_id: &str, decision: Option<&str>) -> anyhow::Result<()> {
        let req = new_req();
        match self.request(&req, shelf_decide_frame(&req, file_id, decision))? {
            HostFrame::Ok { .. } => Ok(()),
            other => anyhow::bail!("unexpected shelf_decide answer: {other:?}"),
        }
    }
}
