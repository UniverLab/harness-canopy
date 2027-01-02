use super::*;

/// `remote` `set_enabled` action parameters.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RemoteSetEnabledParams {
    /// Turn the relay connection on (`true`) or off (`false`).
    pub enabled: bool,
}

/// `remote` `revoke` action parameters.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RemoteRevokeParams {
    /// Device id to revoke (first 16 hex chars of SHA-256 over its key).
    pub device_id: String,
}

/// `remote` `disconnect` action parameters.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RemoteDisconnectParams {
    /// Device id to disconnect (first 16 hex chars of SHA-256 over its key).
    pub device_id: String,
}

/// `remote` `notify` action parameters.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RemoteNotifyParams {
    /// Short title, 1 to 80 characters of plain text.
    pub title: String,
    /// Short body, 1 to 200 characters of plain text.
    pub body: String,
    /// `needs_you` (a decision only the owner can take), `review_ready` or
    /// `finished` (a long job is done).
    pub kind: String,
}

/// `remote` `trust_set_permission` action parameters: one session's write
/// permission, or the all-sessions permission when `session` is absent.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RemoteTrustSetPermissionParams {
    /// GitHub login of a trusted profile (case-insensitive).
    pub login: String,
    /// Granted session name to change; absent changes the all-sessions
    /// permission.
    #[serde(default)]
    pub session: Option<String>,
    /// Whether the permission writes (`true`) or is view-only (`false`).
    /// A JSON bool or the string `"true"` / `"false"`.
    #[serde(deserialize_with = "bool_or_text")]
    #[schemars(with = "bool")]
    pub write: bool,
}

/// A flag sent as a JSON bool or as the text `true` / `false`.
fn bool_or_text<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Flag {
        Bool(bool),
        Text(String),
    }
    match Flag::deserialize(deserializer)? {
        Flag::Bool(value) => Ok(value),
        Flag::Text(text) => match text.trim() {
            "true" => Ok(true),
            "false" => Ok(false),
            other => Err(serde::de::Error::custom(format!(
                "write must be true or false, got '{other}'"
            ))),
        },
    }
}

/// `remote` `trust_add` action parameters.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RemoteTrustAddParams {
    /// GitHub login to trust (case-insensitive).
    pub login: String,
    /// Grant every session (`true`) or only `sessions` (`false`).
    pub all_sessions: bool,
    /// Granted session names when `all_sessions` is `false`.
    #[serde(default)]
    pub sessions: Option<Vec<String>>,
    /// Allow this profile to upload files into its granted sessions.
    /// Defaults to deny.
    #[serde(default)]
    pub upload: Option<bool>,
    /// Write into every granted session (`true`) or view-only (`false`).
    /// Absent with `write_sessions` absent too: the stored permissions stay
    /// (a new grant is view-only).
    #[serde(default)]
    pub write: Option<bool>,
    /// Granted session names that may be written, beside `write`.
    #[serde(default)]
    pub write_sessions: Option<Vec<String>>,
}

/// `remote` `trust_remove` action parameters.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RemoteTrustRemoveParams {
    /// GitHub login to forget (case-insensitive).
    pub login: String,
}

/// `POST /admin/remote` `tunnel_forward` action parameters.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RemoteTunnelForwardParams {
    /// Loopback port to forward (1024..=65535, must listen now).
    pub port: u16,
}

/// `POST /admin/remote` `tunnel_close` action parameters.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RemoteTunnelCloseParams {
    /// Forwarded port to drop.
    pub port: u16,
}
