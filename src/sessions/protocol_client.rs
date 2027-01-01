//! Client frames split from `protocol.rs` for the file-size gate: every
//! JSON text frame the daemon WebSocket accepts.

use crate::domain::prompt_draft::PromptDraft;

use super::protocol_graph::GraphControlAction;
use super::protocol_guests::GuestGrantEntry;
use super::protocol_spawn::SpawnExt;
use super::protocol_tunnel::HttpReqArgs;

/// A parsed client frame.
#[derive(Debug)]
pub enum ClientFrame {
    List {
        req: String,
    },
    Attach {
        id: String,
        /// Encodings the client can read (`"deflate"`); empty for a client
        /// that sends no `accept`, which gets the raw snapshot.
        accept: Vec<String>,
    },
    Detach {
        id: String,
    },
    Input {
        id: String,
        data: Vec<u8>,
    },
    Prompt {
        req: String,
        id: String,
        text: String,
    },
    /// `quick_prompt{req,id,text}`: one quick prompt, submitted as one
    /// message only when the session holds no unsent input.
    QuickPrompt {
        req: String,
        id: String,
        text: String,
    },
    /// `quick_prompts{req}`: the names and descriptions of the quick prompts
    /// (remote bridge only; the local socket answers `bad_request`).
    QuickPrompts {
        req: String,
    },
    /// `quick_prompt{req,id,name}`: deliver the named quick prompt's body,
    /// submitted by the host (remote bridge only).
    QuickPromptNamed {
        req: String,
        id: String,
        name: String,
    },
    /// `prompt{req,id,draft}`: build the text hub-side, then deliver it like
    /// [`ClientFrame::Prompt`].
    PromptDraft {
        req: String,
        id: String,
        draft: PromptDraft,
    },
    /// `prompt_schedule{req,id,draft,fire_at}`: build the text hub-side and
    /// store it for delivery at `fire_at` (RFC 3339); the host answers
    /// `scheduled`.
    PromptSchedule {
        req: String,
        id: String,
        draft: PromptDraft,
        fire_at: String,
    },
    /// `scheduled_list{req,id}`: the session's pending schedules, soonest
    /// first; the host answers `scheduled_list`.
    ScheduledList {
        req: String,
        id: String,
    },
    /// `scheduled_cancel{req,id,schedule_id}`: drop one pending schedule;
    /// the host answers `ok`.
    ScheduledCancel {
        req: String,
        id: String,
        schedule_id: String,
    },
    Resize {
        id: String,
        cols: u16,
        rows: u16,
    },
    /// `resize_release{id}`: this device stops sizing the session (its pane
    /// is gone or it is leaving); the host re-asserts its own size. No
    /// answer frame.
    ResizeRelease {
        id: String,
    },
    Spawn {
        req: String,
        kind: String,
        cli: String,
        model: Option<String>,
        workdir: String,
        name: Option<String>,
        prompt: Option<String>,
        ext: Box<SpawnExt>,
    },
    Kill {
        req: String,
        id: String,
    },
    /// `shelf_list{req,id?}`: one shelf's items (`id` absent = host shelf).
    ShelfList {
        req: String,
        id: Option<String>,
    },
    /// `shelf_get{req,file_id,from_part?}`: stream one file back as `file`
    /// parts, starting at `from_part` when it names a real part.
    ShelfGet {
        req: String,
        file_id: String,
        from_part: Option<u32>,
    },
    /// `shelf_delete{req,file_id}`: remove one file from its shelf; the host
    /// answers `ok` and broadcasts `shelf_removed`.
    ShelfDelete {
        req: String,
        file_id: String,
    },
    /// `shelf_seen{req,file_id}`: mark one shelf file as seen by the owner.
    ShelfSeen {
        req: String,
        file_id: String,
    },
    /// `shelf_comment{req,file_id,body,media_sec?}`: add an owner review comment.
    ShelfComment {
        req: String,
        file_id: String,
        body: String,
        media_sec: Option<i64>,
    },
    /// `shelf_comment_delete{req,file_id,comment_id}`: delete one of the
    /// owner's review comments.
    ShelfCommentDelete {
        req: String,
        file_id: String,
        comment_id: i64,
    },
    /// `shelf_comments{req,file_id}`: list a shelf file's comments oldest first.
    ShelfComments {
        req: String,
        file_id: String,
    },
    /// `shelf_decide{req,file_id,decision?}`: set (`"approved"`/
    /// `"changes_requested"`) or clear (`None`) a shelf file's review
    /// decision.
    ShelfDecide {
        req: String,
        file_id: String,
        decision: Option<String>,
    },
    /// `shelf_put_begin{req,id?,name,size,mime?,sha256}`: reserve an upload
    /// slot; the host answers `shelf_put_ready{req,file_id}` or an error.
    ShelfPutBegin {
        req: String,
        id: Option<String>,
        name: String,
        size: u64,
        mime: Option<String>,
        sha256: String,
    },
    /// `shelf_put_part{file_id,part,data}`: one base64 chunk, numbered from
    /// 0; the host acknowledges every eighth part.
    ShelfPutPart {
        file_id: String,
        part: u64,
        data: Vec<u8>,
    },
    /// `shelf_put_end{file_id}`: verify the checksum and commit the file.
    ShelfPutEnd {
        file_id: String,
    },
    /// `shelf_put_abort{file_id}`: delete the partial upload, no answer.
    ShelfPutAbort {
        file_id: String,
    },
    /// `transcribe{req,mime,part,parts,data_b64}`: one base64 chunk of a
    /// dictation recording, numbered from 0 of `parts`. The host answers
    /// `transcribed{req,text}` once every part has arrived, or an error.
    Transcribe {
        req: String,
        mime: String,
        part: u32,
        parts: u32,
        data: Vec<u8>,
    },
    /// `transcribe_cancel{req}`: drop the parts received and stop the
    /// transcriber if it runs. No answer.
    TranscribeCancel {
        req: String,
    },
    /// `compose{req,draft}`: build the text hub-side and answer `composed`.
    Compose {
        req: String,
        draft: PromptDraft,
    },
    /// `catalog{req}`: answer the builder `catalog`.
    Catalog {
        req: String,
    },
    /// `graphs{req}`: the remote graph list (`graphs` answers).
    Graphs {
        req: String,
    },
    /// `graph_watch{req,id}`: follow one graph — answers `graph` with its
    /// export document and state, then pushes `graph_state` while the state
    /// differs. At most four watches live per connection.
    GraphWatch {
        req: String,
        id: String,
    },
    /// `graph_unwatch{id}`: stop one watch; no answer frame.
    GraphUnwatch {
        id: String,
    },
    /// `guests{req}`: list the trusted logins (remote bridge, owner only).
    Guests {
        req: String,
    },
    /// `guest_permission{req,login,session,write,expires_at?}`: set one named
    /// session's write permission, or the all-sessions grant's when
    /// `session` is empty. `expires_at` absent keeps the stored time limit,
    /// empty or null clears it, and an RFC 3339 timestamp sets it.
    GuestPermission {
        req: String,
        login: String,
        session: String,
        write: bool,
        expires_at: Option<Option<String>>,
    },
    /// `guest_sessions{req,login,all,sessions,expires_at?}`: replace a
    /// guest's grant. `expires_at` behaves as in `guest_permission`.
    GuestSessions {
        req: String,
        login: String,
        all: bool,
        sessions: Vec<GuestGrantEntry>,
        expires_at: Option<Option<String>>,
    },
    /// `guest_expiry{req,login,expires_at?}`: set a guest's time limit
    /// without touching its grant. Absent keeps it; empty or null clears
    /// it; an RFC 3339 timestamp sets it.
    GuestExpiry {
        req: String,
        login: String,
        expires_at: Option<Option<String>>,
    },
    /// `guest_remove{req,login}`: forget a guest's grant (or its pending
    /// invitation) and close its live connections at once.
    GuestRemove {
        req: String,
        login: String,
    },
    /// `graph_control{req,id,action}`: pause or continue one graph
    /// (`action` is `"pause"` or `"continue"`). Owner-only on the remote
    /// bridge; the local socket answers every peer. Success is `ok`; the
    /// state change itself reaches watchers through the `graph_state` poll.
    GraphControl {
        req: String,
        id: String,
        action: GraphControlAction,
    },
    /// `resumable_list{req}`: the recorded conversations the picker offers,
    /// newest first. Owner-only on the remote bridge.
    ResumableList {
        req: String,
    },
    /// `session_resume{req,id}`: relaunch one recorded conversation under its
    /// own id. Owner-only on the remote bridge.
    SessionResume {
        req: String,
        id: String,
    },
    /// `dir_list{req,path?}`: list one directory's subdirectories for the
    /// New dialog's folder picker. `path` absent, empty, `~` or `~/…` means
    /// the host home or a path under it. Owner-only on the remote bridge.
    DirList {
        req: String,
        path: Option<String>,
    },
    /// `host.metrics{req}`: one host-metrics frame. Remote-only: the local
    /// socket answers `error{code:"forbidden"}`. Owner-only on the remote
    /// bridge.
    HostMetrics {
        req: String,
    },
    /// `host.metrics.watch{interval_s?}`: push the metrics frame every N
    /// seconds (clamped to 5..=60, default 10). Remote-only, owner-only on
    /// the remote bridge.
    HostMetricsWatch {
        interval_s: Option<u64>,
    },
    /// `host.metrics.unwatch`: stop the metrics push; no answer frame.
    /// Remote-only.
    HostMetricsUnwatch,
    /// `toast_dismiss{req,event_id}`: dismiss a calendar reminder toast.
    ToastDismiss {
        req: String,
        event_id: String,
    },
    /// `toast_snooze{req,event_id,minutes?}`: snooze a calendar reminder toast
    /// (default 5 minutes).
    ToastSnooze {
        req: String,
        event_id: String,
        minutes: Option<u32>,
    },
    /// `push_key{req}`: ask for the host's VAPID public key; the host
    /// answers `push_key{req,key}`. Owner-only on the remote bridge.
    PushKey {
        req: String,
    },
    /// `push_subscribe{req,endpoint,p256dh,auth}`: store this device's
    /// push subscription, replacing a previous one; the host answers
    /// `ok{req}` and sends one `push_enabled` confirmation. Owner-only on
    /// the remote bridge.
    PushSubscribe {
        req: String,
        endpoint: String,
        p256dh: String,
        auth: String,
    },
    /// `push_unsubscribe{req}`: delete this device's subscription; the
    /// host answers `ok{req}`. Owner-only on the remote bridge.
    PushUnsubscribe {
        req: String,
    },
    /// `push_prefs{req}`: ask for this device's choice per push kind; the
    /// host answers `push_prefs{req,kinds}`. Works subscribed or not.
    /// Owner-only on the remote bridge.
    PushPrefs {
        req: String,
    },
    /// `push_prefs_set{req,kinds}`: set one or more kinds of this device to
    /// on or off, leaving the others as they were; the host answers the full
    /// `push_prefs{req,kinds}`. Owner-only on the remote bridge.
    PushPrefsSet {
        req: String,
        kinds: Vec<(String, bool)>,
    },
    /// `notifications_list{req,before?}`: one page of the notification
    /// centre, newest first; `before` is the id of the last item received.
    /// Owner-only on the remote bridge.
    NotificationsList {
        req: String,
        before: Option<i64>,
    },
    /// `notifications_read{req,id}` or `{req,all:true}`: mark one or every
    /// notification read; the host answers `ok{req}`. Owner-only.
    NotificationsRead {
        req: String,
        id: Option<i64>,
        all: bool,
    },
    /// `tunnel_ports{req}`: list the forwarded loopback ports; the host
    /// answers `tunnel_list`. Owner-only on the remote bridge.
    TunnelPorts {
        req: String,
    },
    /// `tunnel_open{req,port}`: forward one loopback port; the host answers
    /// `tunnel_list`, or `error` with `invalid_port`/`unreachable`/`too_many`.
    /// Owner-only on the remote bridge.
    TunnelOpen {
        req: String,
        port: u16,
    },
    /// `tunnel_close{req,port}`: drop one forward; the host answers
    /// `tunnel_list`. Owner-only on the remote bridge.
    TunnelClose {
        req: String,
        port: u16,
    },
    /// `http_req{id,port,method,path,headers?,body_chunk?,last?}`: one
    /// loopback request. Answers `http_res`, `http_body`* and `http_err`.
    /// Owner-only on the remote bridge. Boxed so the variant stays small,
    /// like [`ClientFrame::Spawn`]'s extras.
    HttpReq(Box<HttpReqArgs>),
    /// `http_cancel{id}`: close one in-flight request's loopback socket.
    /// Owner-only on the remote bridge; no answer frame.
    HttpCancel {
        id: String,
    },
}
