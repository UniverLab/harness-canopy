//! Sessions owned by the daemon: PTY spawning, the session hub, and the
//! WebSocket protocol that serves hub sessions to clients.
//!
//! The TUI still spawns its own PTYs in this spec; only the shared spawn and
//! parser helpers live here (see [`spawn`]), so both sides build identical
//! children and handle their parsers identically.

pub mod antigravity_conversation;
pub mod auth;
pub mod catalog;
pub mod claude_conversation;
pub mod client;
pub mod compose_guard;
pub mod conversation_id;
pub mod dir_list;
pub mod foreground;
pub mod graph_drawing;
pub mod graphs;
pub mod host_frame;
pub mod hub;
pub mod hub_command;
pub mod hub_event;
pub mod hub_shelf;
pub mod hub_shutdown;
pub mod live_conversation_sync;
pub mod muse_conversation;
pub mod outbound;
pub mod protocol;
pub mod protocol_dir;
pub mod protocol_resume;
pub mod rename;
pub mod resume;
pub mod shelf;
pub mod shelf_confine;
pub mod shelf_feedback;
pub(crate) mod shelf_path;
pub mod shelf_time;
pub mod shelf_upload;
pub(crate) mod snapshot_deflate;
pub mod spawn;
pub mod ws;
pub(crate) mod ws_toast;

pub use hub::{
    FirstPrompt, HubEvent, HubSession, OutputReceiver, SessionHub, SessionKind, SessionStatus,
    SpawnRequest,
};
pub use shelf_confine::confine;
pub use spawn::{
    agent_args_string, build_agent_cmd, build_terminal_cmd, default_terminal_shell,
    format_accent_rgb, parse_accent_rgb, preserve_rows_on_shrink, resolve_spawn_workdir,
    spawn_identity, with_yolo, write_submitted_prompt, yolo_flag_for, AgentSpawnSpec,
    TerminalSpawnSpec, VT_SCROLLBACK_LINES,
};

#[cfg(test)]
mod tests;
