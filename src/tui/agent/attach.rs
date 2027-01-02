//! Attach paths for hub sessions: open the stream, take the snapshot, size it.
//!
//! Split out of `agent::mod` to keep every production file within the
//! file-size gate. Callers keep using `InteractiveAgent::attach_item*`.

use anyhow::Result;
use ratatui::style::Color;

use crate::domain::models::Cli;
use crate::sessions::client::{with_active, SessionStream};
use crate::sessions::protocol::SessionItem;

use super::InteractiveAgent;

impl InteractiveAgent {
    /// Attach to a hub session, optionally skipping the initial `resize`
    /// frame (used when running inside a Canopy session and this session is
    /// not shown in the content panel).
    pub(crate) fn attach_item_with_resize(
        item: &SessionItem,
        cli: Cli,
        accent_color: Color,
        cols: u16,
        rows: u16,
        send_resize: bool,
    ) -> Result<Self> {
        let endpoint = with_active(|active| (active.url.clone(), active.token.clone()));
        if item.status == "exited" {
            return Self::attach_failed_item(item, cli, accent_color);
        }
        let endpoint =
            endpoint.ok_or_else(|| anyhow::anyhow!("not connected to the session hub"))?;
        let (stream, rx) = SessionStream::open(&endpoint.0, &endpoint.1, &item.id)
            .map_err(|e| anyhow::anyhow!("cannot attach to session '{}': {e}", item.id))?;
        let mut agent = Self::from_item(item, cli, accent_color, stream);
        agent.wait_for_snapshot(&rx)?;
        agent.spawn_stream_reader(rx);
        if send_resize {
            agent.resize(cols, rows);
        }
        Ok(agent)
    }

    /// Build a non-attached placeholder for the session this TUI runs inside:
    /// no WebSocket opens and no `attach`, `resize`, or `input` frame is ever
    /// sent, while the session stays visible in the Live list.
    pub(crate) fn own_session_placeholder(
        item: &SessionItem,
        cli: Cli,
        accent_color: Color,
    ) -> Self {
        let stream = crate::sessions::client::SessionSend::detached_placeholder(&item.id);
        let mut agent = Self::from_item(item, cli, accent_color, stream);
        agent.warp_mode = false;
        agent
    }
}
