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
