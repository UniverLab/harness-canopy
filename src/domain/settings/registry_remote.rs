//! CM51: the `remote.*` settings, kept out of `registry.rs` so that file stays
//! inside the lab's size limit. Iterate them through `settings::base_settings`.

use super::{Apply, DefaultValue, Group, Kind, SettingDef};

/// Every `remote.*` setting: owner-only remote control and Remote MCP.
pub static REMOTE_REGISTRY: &[SettingDef] = &[
    SettingDef {
        key: "remote.enabled",
        kind: Kind::Bool,
        default: DefaultValue::Literal("false"),
        group: Group::General,
        description: "Whether this host accepts owner-only remote control via the relay.",
        apply: Apply::Hot,
        wizard: false,
    },
    SettingDef {
        key: "remote.relay_url",
        kind: Kind::String,
        default: DefaultValue::Literal("\"https://remote.univerlab.org\""),
        group: Group::General,
        description: "Relay URL for owner-only remote control.",
        apply: Apply::NextRun,
        wizard: false,
    },
    SettingDef {
        key: "remote.github_client_id",
        kind: Kind::String,
        default: DefaultValue::Literal("\"Ov23liVCfE58kUb3ssDy\""),
        group: Group::General,
        description: "Public Client ID of UniverLab's \"Canopy Remote\" OAuth App (device flow, identity only).",
        apply: Apply::NextRun,
        wizard: false,
    },
    SettingDef {
        key: "remote.host_label",
        kind: Kind::String,
        default: DefaultValue::Literal("\"\""),
        description: "Label shown for this host; empty means the hostname.",
        group: Group::General,
        apply: Apply::NextRun,
        wizard: false,
    },
    SettingDef {
        key: "remote.shelf_max_file_mb",
        kind: Kind::Int { min: 1, max: 1024 },
        default: DefaultValue::Literal("20"),
        description: "Largest file a remote upload may send onto a session shelf, in MiB.",
        group: Group::General,
        apply: Apply::NextRun,
        wizard: false,
    },
    SettingDef {
        key: "remote.stun_fallback",
        kind: Kind::String,
        default: DefaultValue::Literal("\"\""),
        description: "STUN fallback server used when the relay returns no ICE servers (replaces the previous hard-coded default stun:stun.l.google.com:19302). Empty means no fallback. See docs/network-and-privacy.md.",
        group: Group::General,
        apply: Apply::Hot,
        wizard: false,
    },
    SettingDef {
        key: "remote.transcribe_command",
        kind: Kind::StringList,
        default: DefaultValue::Literal("[]"),
        description: "Program and arguments that transcribe a dictation recording for the Remote. Canopy appends the audio file's path, runs it without a shell, and reads the text from stdout. Empty turns dictation off. The audio goes wherever this command sends it. See docs/network-and-privacy.md.",
        group: Group::General,
        apply: Apply::Hot,
        wizard: false,
    },
    SettingDef {
        key: "remote.mcp_autoconnect",
        kind: Kind::Bool,
        default: DefaultValue::Literal("false"),
        description: "Keep the daemon connected to the Remote relay for Remote MCP without a QR session, with backoff on failure. Off by default.",
        group: Group::General,
        apply: Apply::NextRun,
        wizard: false,
    },
    SettingDef {
        key: "remote.mcp_oauth",
        kind: Kind::StringList,
        default: DefaultValue::Literal("[]"),
        description: "Scopes an OAuth grant from the Remote relay may use on this computer (read, orchestrate). Empty, the default, refuses every OAuth call. Set with `canopy remote mcp oauth`. See docs/network-and-privacy.md.",
        group: Group::General,
        apply: Apply::Hot,
        wizard: false,
    },
];
