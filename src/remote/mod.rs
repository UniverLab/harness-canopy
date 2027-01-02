//! Remote control: GitHub identity, the host key, pairing, the device
//! registry, trusted guest profiles and the relay connection.
//!
//! The relay admits only hosts signed in with the same GitHub account. This
//! module holds the `canopy remote login|logout|status|on|off|pair|devices|
//! revoke|invite|invites|uninvite` surface plus the daemon's relay client;
//! trusted GitHub profiles grant guests some or all of the hub's sessions.

pub mod admin_client;
pub mod agent_notify;
#[cfg(test)]
#[path = "agent_notify_tests.rs"]
mod agent_notify_tests;
pub mod auth;
pub mod bridge;
pub mod cli;
pub mod connection;
mod connection_frame;
mod connection_registry;
mod connection_restart;
pub mod devices;
pub mod file_notify;
pub mod guest;
mod guest_allow;
pub mod guest_bind;
pub mod hostkey;
#[cfg(test)]
#[path = "ice_restart_tests.rs"]
mod ice_restart_tests;
pub mod invite;
pub mod label;
pub mod live;
pub mod mcp_autoconnect;
pub mod mcp_client_name;
#[cfg(test)]
#[path = "mcp_client_name_tests.rs"]
mod mcp_client_name_tests;
pub mod mcp_grant_sync;
#[cfg(test)]
#[path = "mcp_grant_sync_tests.rs"]
mod mcp_grant_sync_tests;
pub mod mcp_scope;
pub mod mcp_token_cli;
#[cfg(test)]
#[path = "mcp_token_cli_tests.rs"]
mod mcp_token_cli_tests;
pub mod mcp_token_sync;
#[cfg(test)]
#[path = "mcp_token_sync_tests.rs"]
mod mcp_token_sync_tests;
pub mod mcp_tunnel;
#[cfg(test)]
#[path = "mcp_tunnel_tests.rs"]
mod mcp_tunnel_tests;
pub mod metrics;
pub mod pairing;
pub mod panel;
pub mod peer;
pub mod peer_attempt;
#[cfg(test)]
#[path = "peer_attempt_tests.rs"]
mod peer_attempt_tests;
#[cfg(test)]
#[path = "peer_candidate_filter_tests.rs"]
mod peer_candidate_filter_tests;
mod peer_dns;
mod peer_handler;
pub mod peer_ice;
mod peer_ice_offer;
#[cfg(test)]
mod peer_ice_offer_tests;
mod peer_ice_renew;
#[cfg(test)]
#[path = "peer_late_device_tests.rs"]
mod peer_late_device_tests;
mod peer_live;
mod peer_sdp;
pub mod proxy;
pub mod push_keys;
pub mod push_notify;
pub mod push_send;
pub mod qr;
pub mod reaper;
#[cfg(test)]
#[path = "reconnect_tests.rs"]
mod reconnect_tests;
pub mod relay;
mod relay_offer;
pub mod relay_queue;
pub mod relay_socket;
pub mod removal_notice;
pub mod signaling;
pub mod token_retry;
#[cfg(test)]
#[path = "token_retry_tests.rs"]
mod token_retry_tests;
pub mod transcribe;
#[cfg(test)]
#[path = "transcribe_tests.rs"]
mod transcribe_tests;
pub mod trust;
pub mod tunnel;
pub mod tunnel_http;
#[cfg(test)]
#[path = "tunnel_tests.rs"]
mod tunnel_tests;
#[cfg(test)]
#[path = "tunnel_timeout_tests.rs"]
mod tunnel_timeout_tests;
pub mod workspace;
