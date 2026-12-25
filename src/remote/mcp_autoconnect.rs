//! `canopy remote mcp autoconnect on|off|status`: the `remote.mcp_autoconnect`
//! setting. When on, the daemon's relay supervisor ([`super::relay`]) keeps
//! dialing `/ws/host` for Remote MCP without a QR session. The dial loop,
//! its jittered backoff and the token re-sync on every reconnect all live in
//! the relay; this module only stores the flag and reports it.

use anyhow::Result;
use clap::Subcommand;

use crate::domain::canopy_config::CanopyConfig;
use crate::domain::settings::writer::write_keys;

/// `canopy remote mcp autoconnect …`
#[derive(Subcommand, Debug, Clone, Copy)]
pub enum AutoconnectAction {
    /// Keep the daemon connected to the relay for Remote MCP.
    On,
    /// Stop reconnecting in the background.
    Off,
    /// Show whether autoconnect is on.
    Status,
}

/// Run one autoconnect subcommand against the config file.
pub fn handle_autoconnect(action: AutoconnectAction) -> Result<()> {
    let data_dir = crate::ensure_data_dir()?;
    match action {
        AutoconnectAction::On => set_flag(&data_dir, true),
        AutoconnectAction::Off => set_flag(&data_dir, false),
        AutoconnectAction::Status => {
            let on = CanopyConfig::load(&data_dir).remote.mcp_autoconnect;
            println!("mcp autoconnect: {}", if on { "on" } else { "off" });
            if on && crate::remote::auth::load_identity(&data_dir).is_none() {
                println!("next dial: waiting for sign-in");
            } else if on {
                println!("next dial: relay supervisor dials /ws/host with backoff");
            }
            Ok(())
        }
    }
}

fn set_flag(data_dir: &std::path::Path, on: bool) -> Result<()> {
    write_keys(
        data_dir,
        &[("remote.mcp_autoconnect", Some(toml_edit::Value::from(on)))],
    )?;
    println!("mcp autoconnect: {}", if on { "on" } else { "off" });
    Ok(())
}
