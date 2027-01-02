use super::*;

/// `session_send_file`: copy files onto the session shelf.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SessionSendFileParams {
    /// Absolute paths of the files to copy onto the shelf, 1 to 10 per
    /// call. Each path must exist and be a regular file of at most 20 MiB;
    /// any type is accepted, and content sniffing only decides how it is
    /// displayed. Only paths inside the calling session's workdir, the
    /// target session's workdir when `session_id` names a resolvable
    /// session, or the shelf directory are accepted (a caller with no
    /// session and no explicit target may only send from the shelf
    /// directory); anything else fails with code `forbidden`
    /// (`not_found`, `not_a_file`, `too_large`, `io` for the
    /// other per-path failures).
    pub paths: Vec<String>,
    /// Optional caption stored with every file of this call, at most 500
    /// characters.
    pub caption: Option<String>,
    /// Id of the session whose shelf receives the files. Omit to shelve
    /// under your own session; a caller with no session shelves on the
    /// host shelf.
    pub session_id: Option<String>,
}

/// `session_list_files`: list one session shelf.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SessionListFilesParams {
    /// Id of the session whose shelf to list. Omit to list your own
    /// session's shelf; a caller with no session lists the host shelf.
    pub session_id: Option<String>,
}

/// `session_read_file`: read one shelf file by id.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SessionReadFileParams {
    /// The `file_id` of the shelf file to read.
    pub file_id: String,
}

/// `shelf` `delete`: remove one file of the caller's own session by id.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SessionDeleteFileParams {
    /// The `file_id` of the shelf file to delete for good.
    pub file_id: String,
}

/// `shelf` `feedback`: read the owner's review of sent files, when the
/// owner asks. No MCP tool, no CLI command inside a Canopy session and no
/// graph node can create or change a seen mark, a comment or a decision:
/// only the owner's surfaces (the hub, `canopy shelf open` in a terminal
/// outside a Canopy session, and the paired owner's viewer) write them.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SessionShelfFeedbackParams {
    /// The `file_id` of one shelf file to read the review of. Omit it to
    /// read every file of `session_id`, or of the calling session.
    pub file_id: Option<String>,
    /// Id of the session whose sent files to read. Omit it (with no
    /// `file_id`) for every file the calling session sent; a caller with no
    /// session reads the host shelf.
    pub session_id: Option<String>,
    /// Only what the calling session has not read yet. What the sending
    /// session reads this way is taken out of its pending message, and a
    /// message left empty is not sent.
    pub new_only: Option<bool>,
}
