//! Host frames: the hub's side of session protocol v1, parsed by
//! [`parse_host_frame`]. Split from `protocol.rs`, which keeps the client
//! frames and the frame builders; `protocol` re-exports [`HostFrame`] and
//! [`parse_host_frame`] so existing importers keep working.

use serde::{Deserialize, Deserializer};

use super::catalog::{
    CatalogCli, CatalogData, CatalogPreset, CatalogProject, CatalogSkill, ScheduledPromptItem,
};
use super::graphs::{GraphState, GraphSummary};
use super::protocol::{SessionItem, ShelfComment, ShelfItem, ToastNotification};
use crate::sessions::graph_drawing::GraphDrawing;

/// One frame sent by the hub, parsed by [`parse_host_frame`].
#[derive(Debug)]
pub enum HostFrame {
    Hello {
        proto: u32,
        host_label: String,
    },
    Sessions {
        req: String,
        items: Vec<SessionItem>,
    },
    Snapshot {
        id: String,
        cols: u16,
        rows: u16,
        seq: u64,
        data: Vec<u8>,
    },
    Out {
        id: String,
        seq: u64,
        data: Vec<u8>,
    },
    Exited {
        id: String,
        code: i32,
    },
    /// `foreground{id,shell}`: the PTY's foreground group changed. `shell`
    /// is true when the shell's own group holds it again.
    Foreground {
        id: String,
        shell: bool,
    },
    /// `resized{id,cols,rows,remote?}`: the session's size changed. Only
    /// `remote: true` marks a size a remote owner device holds (see
    /// `session_hub`); the TUI never infers ownership from the sizes.
    /// `remote_name` is that device's label, when it has one.
    Resized {
        id: String,
        cols: u16,
        rows: u16,
        remote: bool,
        remote_name: Option<String>,
    },
    /// `size_released{id}`: the sizing device let go (or vanished). The TUI
    /// clears the remote size and re-asserts its own pane size.
    SizeReleased {
        id: String,
    },
    SessionAdded {
        item: Box<SessionItem>,
    },
    SessionRemoved {
        id: String,
    },
    /// `session_renamed{id,name}`: a session's display name changed.
    SessionRenamed {
        id: String,
        name: String,
    },
    Spawned {
        req: String,
        id: String,
    },
    Ok {
        req: String,
    },
    Error {
        req: Option<String>,
        code: String,
        message: String,
    },
    /// `shelf{req,id?,items}`: one shelf's listing, newest first.
    Shelf {
        req: String,
        id: Option<String>,
        items: Vec<ShelfItem>,
    },
    /// `shelf_comments{req,file_id,comments}`: a file's review comments, oldest first.
    ShelfComments {
        req: String,
        file_id: String,
        comments: Vec<ShelfComment>,
    },
    /// `shelf_added{item}`: broadcast when any shelf gains a file.
    ShelfAdded {
        item: Box<ShelfItem>,
    },
    /// `shelf_removed{file_id}`: broadcast when any shelf loses a file
    /// (delete, prune, retention, orphan sweep).
    ShelfRemoved {
        file_id: String,
    },
    /// `file{req,file_id,part,data,last}`: one base64 chunk of a `shelf_get`
    /// response, at most 12 KiB raw per part.
    File {
        req: String,
        file_id: String,
        part: u32,
        data: Vec<u8>,
        last: bool,
    },
    /// `composed{req,text}`: the answer to `compose`.
    Composed {
        req: String,
        // Remote clients consume the composed text; the TUI parses it for
        // protocol completeness but never sends `compose` itself.
        #[allow(dead_code)]
        text: String,
    },
    /// `scheduled{req,item}`: the answer to `prompt_schedule`.
    Scheduled {
        req: String,
        // Remote clients consume the schedule; the TUI parses it for
        // protocol completeness but never sends `prompt_schedule` itself.
        #[allow(dead_code)]
        item: ScheduledPromptItem,
    },
    /// `scheduled_list{req,id,items}`: the answer to `scheduled_list`.
    ScheduledList {
        req: String,
        #[allow(dead_code)]
        id: String,
        #[allow(dead_code)]
        items: Vec<ScheduledPromptItem>,
    },
    /// `catalog{req,clis,projects,presets,skills}`: the answer to `catalog`.
    Catalog {
        req: String,
        // Remote clients consume the catalog; the TUI parses it for
        // protocol completeness but never sends `catalog` itself.
        #[allow(dead_code)]
        data: CatalogData,
    },
    /// `graphs{req,graphs}`: the answer to `graphs` — the remote graph
    /// list, ordered running/paused/failed/completed by last activity.
    Graphs {
        req: String,
        // Remote clients consume the graph list; the TUI parses it for
        // protocol completeness but never sends `graphs` itself.
        #[allow(dead_code)]
        graphs: Vec<GraphSummary>,
    },
    /// `graph{req,id,document,state}`: the first answer to `graph_watch` —
    /// the graph's catalogue-plate document plus its live state. Boxed so
    /// the frame enum stays small (see `SessionAdded`).
    Graph {
        req: String,
        // Parsed for protocol completeness and the round-trip tests; only
        // remote clients actually consume the drawing.
        #[allow(dead_code)]
        id: String,
        #[allow(dead_code)]
        document: Box<GraphDrawing>,
        #[allow(dead_code)]
        state: Box<GraphState>,
    },
    /// `graph_state{id,state}`: a `graph_watch` push, sent only when the
    /// state differs from the last one on this connection.
    GraphState {
        #[allow(dead_code)]
        id: String,
        #[allow(dead_code)]
        state: Box<GraphState>,
    },
    /// `toast{id,event_id,title,body,event_at,snooze_minutes}`: global calendar
    /// reminder toast broadcast by the daemon scheduler.
    Toast(ToastNotification),
    /// Any frame this build does not know: parsed so a newer host can talk
    /// to an older client (and vice versa), then ignored.
    Unknown,
}

impl HostFrame {
    /// The request id this frame answers, when it answers one.
    pub fn req(&self) -> Option<&str> {
        match self {
            HostFrame::Sessions { req, .. }
            | HostFrame::Spawned { req, .. }
            | HostFrame::Shelf { req, .. }
            | HostFrame::ShelfComments { req, .. }
            | HostFrame::File { req, .. }
            | HostFrame::Composed { req, .. }
            | HostFrame::Scheduled { req, .. }
            | HostFrame::ScheduledList { req, .. }
            | HostFrame::Catalog { req, .. }
            | HostFrame::Graphs { req, .. }
            | HostFrame::Graph { req, .. }
            | HostFrame::Ok { req } => Some(req),
            HostFrame::Error { req, .. } => req.as_deref(),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum HostFrameWire {
    Hello {
        proto: u32,
        host_label: String,
    },
    Sessions {
        req: String,
        items: Vec<SessionItem>,
    },
    Snapshot {
        id: String,
        cols: u16,
        rows: u16,
        seq: u64,
        #[serde(deserialize_with = "de_b64")]
        data: Vec<u8>,
    },
    Out {
        id: String,
        seq: u64,
        #[serde(deserialize_with = "de_b64")]
        data: Vec<u8>,
    },
    Exited {
        id: String,
        code: i32,
    },
    Foreground {
        id: String,
        shell: bool,
    },
    Resized {
        id: String,
        cols: u16,
        rows: u16,
        /// Absent on frames from older daemons: read as a local size.
        #[serde(default)]
        remote: bool,
        /// Absent when the holding device has no label.
        #[serde(default)]
        remote_name: Option<String>,
    },
    SizeReleased {
        id: String,
    },
    SessionAdded {
        item: SessionItem,
    },
    SessionRemoved {
        id: String,
    },
    SessionRenamed {
        id: String,
        name: String,
    },
    Spawned {
        req: String,
        id: String,
    },
    Ok {
        req: String,
    },
    Error {
        req: Option<String>,
        code: String,
        message: String,
    },
    Shelf {
        req: String,
        #[serde(default)]
        id: Option<String>,
        items: Vec<ShelfItem>,
    },
    ShelfComments {
        req: String,
        file_id: String,
        comments: Vec<ShelfComment>,
    },
    ShelfAdded {
        item: ShelfItem,
    },
    ShelfRemoved {
        file_id: String,
    },
    File {
        req: String,
        file_id: String,
        part: u32,
        #[serde(deserialize_with = "de_b64")]
        data: Vec<u8>,
        last: bool,
    },
    Composed {
        req: String,
        text: String,
    },
    Scheduled {
        req: String,
        item: ScheduledPromptItem,
    },
    ScheduledList {
        req: String,
        id: String,
        items: Vec<ScheduledPromptItem>,
    },
    Catalog {
        req: String,
        clis: Vec<CatalogCli>,
        projects: Vec<CatalogProject>,
        presets: Vec<CatalogPreset>,
        skills: Vec<CatalogSkill>,
        #[serde(default)]
        stt: bool,
    },
    Graphs {
        req: String,
        graphs: Vec<GraphSummary>,
    },
    Graph {
        req: String,
        id: String,
        document: Box<GraphDrawing>,
        state: Box<GraphState>,
    },
    GraphState {
        id: String,
        state: Box<GraphState>,
    },
    Toast(ToastNotification),
    /// Any `t` this build does not recognise: matches everything else, so
    /// an unknown frame from a newer peer parses (and is ignored) instead
    /// of failing the whole text.
    #[serde(other)]
    Unknown,
}

fn de_b64<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
    use base64::Engine as _;
    let encoded = String::deserialize(deserializer)?;
    base64::engine::general_purpose::STANDARD
        .decode(encoded.as_bytes())
        .map_err(serde::de::Error::custom)
}

/// Parse one hub text frame; `Err` carries the serde message.
pub fn parse_host_frame(text: &str) -> Result<HostFrame, String> {
    let wire: HostFrameWire =
        serde_json::from_str(text).map_err(|e| format!("invalid host frame: {e}"))?;
    Ok(match wire {
        HostFrameWire::Hello { proto, host_label } => HostFrame::Hello { proto, host_label },
        HostFrameWire::Sessions { req, items } => HostFrame::Sessions { req, items },
        HostFrameWire::Snapshot {
            id,
            cols,
            rows,
            seq,
            data,
        } => HostFrame::Snapshot {
            id,
            cols,
            rows,
            seq,
            data,
        },
        HostFrameWire::Out { id, seq, data } => HostFrame::Out { id, seq, data },
        HostFrameWire::Exited { id, code } => HostFrame::Exited { id, code },
        HostFrameWire::Foreground { id, shell } => HostFrame::Foreground { id, shell },
        HostFrameWire::Resized {
            id,
            cols,
            rows,
            remote,
            remote_name,
        } => HostFrame::Resized {
            id,
            cols,
            rows,
            remote,
            remote_name,
        },
        HostFrameWire::SizeReleased { id } => HostFrame::SizeReleased { id },
        HostFrameWire::SessionAdded { item } => HostFrame::SessionAdded {
            item: Box::new(item),
        },
        HostFrameWire::SessionRemoved { id } => HostFrame::SessionRemoved { id },
        HostFrameWire::SessionRenamed { id, name } => HostFrame::SessionRenamed { id, name },
        HostFrameWire::Spawned { req, id } => HostFrame::Spawned { req, id },
        HostFrameWire::Ok { req } => HostFrame::Ok { req },
        HostFrameWire::Error { req, code, message } => HostFrame::Error { req, code, message },
        HostFrameWire::Shelf { req, id, items } => HostFrame::Shelf { req, id, items },
        HostFrameWire::ShelfComments {
            req,
            file_id,
            comments,
        } => HostFrame::ShelfComments {
            req,
            file_id,
            comments,
        },
        other => convert_host_frame_tail(other),
    })
}

fn convert_host_frame_tail(wire: HostFrameWire) -> HostFrame {
    match wire {
        HostFrameWire::ShelfAdded { item } => HostFrame::ShelfAdded {
            item: Box::new(item),
        },
        HostFrameWire::ShelfRemoved { file_id } => HostFrame::ShelfRemoved { file_id },
        HostFrameWire::File {
            req,
            file_id,
            part,
            data,
            last,
        } => HostFrame::File {
            req,
            file_id,
            part,
            data,
            last,
        },
        HostFrameWire::Composed { req, text } => HostFrame::Composed { req, text },
        HostFrameWire::Scheduled { req, item } => HostFrame::Scheduled { req, item },
        HostFrameWire::ScheduledList { req, id, items } => {
            HostFrame::ScheduledList { req, id, items }
        }
        HostFrameWire::Graphs { req, graphs } => HostFrame::Graphs { req, graphs },
        HostFrameWire::Graph {
            req,
            id,
            document,
            state,
        } => HostFrame::Graph {
            req,
            id,
            document,
            state,
        },
        HostFrameWire::GraphState { id, state } => HostFrame::GraphState { id, state },
        HostFrameWire::Toast(toast) => HostFrame::Toast(toast),
        HostFrameWire::Catalog {
            req,
            clis,
            projects,
            presets,
            skills,
            stt,
        } => HostFrame::Catalog {
            req,
            data: CatalogData {
                clis,
                projects,
                presets,
                skills,
                stt,
            },
        },
        _ => HostFrame::Unknown,
    }
}
