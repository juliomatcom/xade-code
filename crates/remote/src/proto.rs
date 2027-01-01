//! JSON wire protocol carried over the `"xade-v1"` DataChannel (each message is chunked).
//! Covers both single sessions and multi-sessions. Timestamps are unix seconds.

use serde::{Deserialize, Serialize};
use xade_core::ids::ProviderId;
use xade_core::model::{Effort, SessionStatus};

pub const PROTOCOL_VERSION: u32 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    Single,
    Multi,
}

/// Wire form of `SessionStatus`; the error text travels as a `RemoteDelta::Error`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteStatus {
    Closed,
    Starting,
    Idle,
    Streaming,
    NeedsApproval,
    Error,
}

impl From<&SessionStatus> for RemoteStatus {
    fn from(s: &SessionStatus) -> Self {
        match s {
            SessionStatus::Closed => Self::Closed,
            SessionStatus::Starting => Self::Starting,
            SessionStatus::Idle => Self::Idle,
            SessionStatus::Streaming => Self::Streaming,
            SessionStatus::NeedsApproval => Self::NeedsApproval,
            SessionStatus::Error(_) => Self::Error,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteRole {
    User,
    Assistant,
    ToolCall,
    ToolResult,
    System,
}

/// An open desktop workspace a new session can start in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteWorkspace {
    pub id: String,
    pub name: String,
    /// The saved team to offer first here; absent from older desktops and with no team.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_team: Option<String>,
}

/// A model a new single session can start on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteModel {
    pub id: String,
    pub label: String,
    /// Its thinking levels, `default` first; absent from older desktops and with no choice.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<Effort>,
}

/// A ready agent CLI a new single session can run on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteProvider {
    pub id: ProviderId,
    pub name: String,
    /// Its models, in its own order; empty when it lists none.
    #[serde(default)]
    pub models: Vec<RemoteModel>,
    /// The model and thinking level its next solo session starts with; absent from older desktops.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_effort: Option<Effort>,
}

/// A saved team a new multi-session can start from; `handles` in roster order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteTeam {
    pub id: String,
    pub name: String,
    pub handles: Vec<String>,
    pub providers: Vec<ProviderId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteMemberSummary {
    pub session_id: String,
    pub handle: String,
    pub provider: ProviderId,
    pub model_id: String,
    pub status: RemoteStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSessionSummary {
    pub id: String,
    pub kind: SessionKind,
    pub is_open: bool,
    pub title: String,
    pub workspace: String,
    /// `None` for multi-sessions (see `members`).
    pub provider: Option<ProviderId>,
    pub status: RemoteStatus,
    #[serde(default)]
    pub members: Vec<RemoteMemberSummary>,
    pub pending_permissions: u32,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteMessage {
    pub id: String,
    pub seq: i64,
    pub role: RemoteRole,
    pub text: String,
    /// Assistant text with its checks block removed, when that differs from `text`; the page
    /// shows `body` for a turn that has a card.
    #[serde(default)]
    pub body: Option<String>,
    /// Opaque ids of the images a user message attaches (`#path` mentions, or `@path` in old
    /// chats, protocol 6).
    #[serde(default)]
    pub images: Vec<String>,
    #[serde(default)]
    pub thinking: Option<String>,
    #[serde(default)]
    pub tool_name: Option<String>,
    #[serde(default)]
    pub tool_use_id: Option<String>,
    #[serde(default)]
    pub tool_payload: Option<String>,
    #[serde(default)]
    pub is_error: bool,
    pub created_at: i64,
    /// Teammate that broadcast it, for messages delivered into a member session.
    #[serde(default)]
    pub sender_handle: Option<String>,
    /// Whether this message begins an autonomous turn (started by the provider without a user
    /// prompt).
    #[serde(default)]
    pub starts_turn: bool,
}

/// Status of one check row on a phone card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteCheckStatus {
    Passed,
    PassedReported,
    Failed,
    NotConfirmed,
    NotRun,
    Ran,
    /// Its background command has not ended (protocol 7).
    Running,
    /// Its background command ended with no result (protocol 7).
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteCardCheck {
    pub status: RemoteCheckStatus,
    pub name: String,
    pub description: String,
    /// When Xade observed the check start, unix milliseconds; `None` when never observed.
    #[serde(default)]
    pub started_at: Option<i64>,
    /// When Xade observed the check end, unix milliseconds; `None` when never observed.
    #[serde(default)]
    pub ended_at: Option<i64>,
}

/// Whose change a file on a phone card is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteOwner {
    Own,
    Shared,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteCardFile {
    /// Relative to the session folder.
    pub path: String,
    pub added: usize,
    pub removed: usize,
    pub owner: RemoteOwner,
}

/// The result card of one finished turn, sent with a snapshot/page or live (protocol 6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteCard {
    /// The message that started the turn: a user message, or an assistant/tool message for an
    /// autonomous turn.
    pub prompt_id: String,
    /// The highest message `seq` of the turn, to place the card when the prompt is not loaded.
    pub end_seq: i64,
    #[serde(default)]
    pub checks: Vec<RemoteCardCheck>,
    #[serde(default)]
    pub checks_off: bool,
    #[serde(default)]
    pub files: Vec<RemoteCardFile>,
    /// Files beyond the 50 carried in `files`.
    #[serde(default)]
    pub files_more: usize,
    /// Total added lines over every file the turn changed, before the 50-file cut.
    #[serde(default)]
    pub added: usize,
    /// Total removed lines over every file the turn changed, before the 50-file cut.
    #[serde(default)]
    pub removed: usize,
    /// Image id of the card's picture (protocol 6), the After side of a Before/After pair.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
    /// Image id of the Before side when `picture` is a Before/After pair (protocol 6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture_before: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteTeamMessage {
    pub id: String,
    pub seq: i64,
    /// `None` when the user sent it.
    pub sender_handle: Option<String>,
    /// Empty means the whole team.
    #[serde(default)]
    pub targets: Vec<String>,
    pub text: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotePermission {
    pub request_id: String,
    /// The session that asked (a member's own session in a multi-session).
    pub session_id: String,
    pub tool_name: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteMemberSnapshot {
    pub session_id: String,
    pub handle: String,
    pub status: RemoteStatus,
    pub messages: Vec<RemoteMessage>,
    #[serde(default)]
    pub live_text: Option<String>,
    #[serde(default)]
    pub live_thinking: Option<u32>,
    #[serde(default)]
    pub pending_permissions: Vec<RemotePermission>,
    /// Older messages are stored than the snapshot carries (since protocol 3).
    #[serde(default)]
    pub has_older: bool,
    /// Cards of the member's finished turns in this page (since protocol 6).
    #[serde(default)]
    pub cards: Vec<RemoteCard>,
    /// Auto mode of the member's session (since protocol 8).
    #[serde(default)]
    pub auto_mode: bool,
    /// The member's CLI and team role, for the greeting of an empty chat. Older desktops leave
    /// them out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<ProviderId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

/// Where to page back from in one thread of an open session: `thread` is a member's session id,
/// or `None` for a single session's messages or a multi-session's Team feed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OlderCursor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
    /// The oldest stored `seq` the phone holds; the page holds what came before it.
    pub before_seq: i64,
}

/// One page back of a thread, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OlderPage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
    #[serde(default)]
    pub messages: Vec<RemoteMessage>,
    #[serde(default)]
    pub team_messages: Vec<RemoteTeamMessage>,
    /// Cards of the finished turns ending in this page (since protocol 6).
    #[serde(default)]
    pub cards: Vec<RemoteCard>,
    pub has_older: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RemoteDelta {
    StatusChanged {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        member_id: Option<String>,
        status: RemoteStatus,
    },
    TextDelta {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        member_id: Option<String>,
        delta: String,
    },
    ThinkingDelta {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        member_id: Option<String>,
        tokens: u32,
    },
    MessageAdded {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        member_id: Option<String>,
        message: RemoteMessage,
    },
    /// A finished turn's card, built from the saved turn log (since protocol 6).
    Card {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        member_id: Option<String>,
        card: RemoteCard,
    },
    /// The time (unix milliseconds) before which passing checks are out of date: the later of
    /// the desktop start and the workspace's last edit. Since protocol 6.
    StaleBefore {
        at: i64,
        #[serde(default)]
        files_before: Option<i64>,
    },
    TeamMessageAdded {
        message: RemoteTeamMessage,
    },
    BroadcastPaused {
        paused: bool,
        hops: u32,
    },
    PermissionRequested {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        member_id: Option<String>,
        request: RemotePermission,
    },
    PermissionResolved {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        member_id: Option<String>,
        request_id: String,
    },
    AutoModeChanged {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        member_id: Option<String>,
        auto_mode: bool,
    },
    TurnComplete {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        member_id: Option<String>,
    },
    Error {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        member_id: Option<String>,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostMsg {
    /// The desktop ended the link on purpose; the page closes at once instead of waiting.
    Disconnect {
        reason: String,
    },
    /// Sent every few seconds while connected so the page can tell a silent link from a quiet one.
    Ping,
    Hello {
        xade_version: String,
        protocol_version: u32,
        /// Keys the relay channel on reconnect so an already-approved phone can re-establish
        /// WebRTC without scanning a new QR code or asking for Allow again.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reconnect_token: Option<String>,
        /// Whether the desktop can turn speech into text now (since protocol 4); absent from an
        /// older desktop, which has no voice input. A change is sent as a fresh `hello` (with the
        /// sessions and launchers), which every page version already handles.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        voice_ready: Option<bool>,
    },
    Sessions {
        items: Vec<RemoteSessionSummary>,
    },
    SessionSnapshot {
        id: String,
        kind: SessionKind,
        messages: Vec<RemoteMessage>,
        #[serde(default)]
        cards: Vec<RemoteCard>,
        /// Unix milliseconds before which passing checks are out of date (since protocol 6).
        #[serde(default)]
        stale_before: Option<i64>,
        /// Unix milliseconds before which passing checks are out of date for non-lockfile edits.
        #[serde(default)]
        files_before: Option<i64>,
        #[serde(default)]
        live_text: Option<String>,
        #[serde(default)]
        live_thinking: Option<u32>,
        #[serde(default)]
        pending_permissions: Vec<RemotePermission>,
        #[serde(default)]
        team_messages: Vec<RemoteTeamMessage>,
        #[serde(default)]
        member_snapshots: Vec<RemoteMemberSnapshot>,
        #[serde(default)]
        broadcast_paused: Option<u32>,
        /// Older messages are stored than `messages` holds (since protocol 3: a snapshot is the
        /// newest page; `LoadOlder` pages back).
        #[serde(default)]
        has_older: bool,
        #[serde(default)]
        team_has_older: bool,
        /// Auto mode of a single session (since protocol 8); always false for a multi-session.
        #[serde(default)]
        auto_mode: bool,
        /// The CLI of a single session: a new one is not in `Sessions` until its first message.
        /// Older desktops leave it out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<ProviderId>,
    },
    SessionEvent {
        id: String,
        kind: SessionKind,
        event: RemoteDelta,
    },
    /// A finished upload: `mention` is the `#path` token that points the agent at the file.
    Uploaded {
        upload_id: String,
        mention: String,
    },
    UploadFailed {
        upload_id: String,
        error: String,
    },
    /// What a new session can start with; sent after `Sessions` and again when it changes.
    /// Since protocol 3.
    Launchers {
        workspaces: Vec<RemoteWorkspace>,
        providers: Vec<RemoteProvider>,
        teams: Vec<RemoteTeam>,
        /// The CLI to offer first; absent from older desktops.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next_provider: Option<ProviderId>,
    },
    /// The session a `NewSession` or `NewMulti` started; the phone subscribes to it.
    Created {
        request_id: String,
        id: String,
        kind: SessionKind,
    },
    CreateFailed {
        request_id: String,
        error: String,
    },
    /// The pages a `LoadOlder` asked for.
    Older {
        id: String,
        kind: SessionKind,
        pages: Vec<OlderPage>,
    },
    /// The text of a `Transcribe`: the phone puts it in its own input and never sends it by
    /// itself. Since protocol 4.
    Transcribed {
        job_id: String,
        text: String,
    },
    TranscribeFailed {
        job_id: String,
        error: String,
    },
    /// A picture for a `LoadImage`, base64 bytes and its pixel size. Since protocol 6.
    Image {
        image_id: String,
        full: bool,
        width: u32,
        height: u32,
        mime: String,
        data: String,
    },
    /// The image id is unknown, outside what the relay may read, or could not be loaded.
    /// Since protocol 6.
    ImageFailed {
        image_id: String,
        /// Which size failed: full-screen view or inline preview.
        #[serde(default)]
        full: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    Subscribe {
        id: String,
        kind: SessionKind,
    },
    /// Sends a user message. In a multi-session a leading `@handle:` targets one member (for
    /// desktops before protocol 5 the page sends `#handle:` instead); file mentions are
    /// `#path`. Since protocol 2; `@handle:` since protocol 5.
    Send {
        id: String,
        kind: SessionKind,
        text: String,
        #[serde(default)]
        steer: bool,
    },
    Interrupt {
        id: String,
        kind: SessionKind,
    },
    RespondPermission {
        session_id: String,
        request_id: String,
        allow: bool,
        #[serde(default)]
        enable_auto: bool,
    },
    /// Turns Auto mode on or off for one session. Since protocol 8.
    SetAutoMode {
        session_id: String,
        on: bool,
    },
    ResumeBroadcasts {
        multi_id: String,
    },
    /// Liveness probe sent by the phone after waking from a long background pause.
    Ping,
    /// The phone's page went to the background: the desktop stops app traffic at once (shows
    /// Reconnecting) so nothing unacknowledged backs off its SCTP retransmissions meanwhile.
    Pause,
    /// The page is in front again: the desktop re-sends `Hello` and the session list.
    Resume,
    /// One piece of a file the phone attaches, sent in order (`index` from 0 to `total - 1`,
    /// `data` base64). The desktop saves it for the agent to read and answers `Uploaded`.
    /// Since protocol 2.
    Upload {
        upload_id: String,
        name: String,
        index: u32,
        total: u32,
        data: String,
    },
    /// Starts a single session in an open workspace on a ready CLI: on `model` when given, else
    /// with that CLI's last model, effort and Auto mode. Answered by `Created` or `CreateFailed`.
    /// Since protocol 3.
    NewSession {
        request_id: String,
        workspace_id: String,
        provider: ProviderId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// The thinking level for `model`; ignored without one. Older phones leave it out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<Effort>,
    },
    /// Starts a multi-session in an open workspace from a saved team. Since protocol 3.
    NewMulti {
        request_id: String,
        workspace_id: String,
        team_id: String,
    },
    /// Pages back the open session's threads from their cursors; answered by `Older`. Since
    /// protocol 3.
    LoadOlder {
        id: String,
        kind: SessionKind,
        cursors: Vec<OlderCursor>,
    },
    /// Closes an open session or multi-session on the desktop, its window included; it stays
    /// in the recent list. Since protocol 3.
    Close {
        id: String,
        kind: SessionKind,
    },
    /// One piece of a recording to turn into text, sent in order (`index` from 0 to `total - 1`,
    /// `data` base64 of the bytes of one 16 kHz mono 16-bit WAV file). It is held in memory only,
    /// never saved or attached to a session. Answered by `Transcribed` or `TranscribeFailed`.
    /// Since protocol 4.
    Transcribe {
        job_id: String,
        index: u32,
        total: u32,
        data: String,
    },
    /// Drops the recording `job_id` and stops its transcription. Since protocol 4.
    CancelTranscribe {
        job_id: String,
    },
    /// Loads a picture the relay named by its opaque id. `full` asks for the large view.
    /// Since protocol 6.
    LoadImage {
        image_id: String,
        #[serde(default)]
        full: bool,
    },
    /// The phone user explicitly ended the session: stop sharing and invalidate reconnect.
    Disconnect,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn msg() -> RemoteMessage {
        RemoteMessage {
            id: "m1".into(),
            seq: 3,
            role: RemoteRole::ToolCall,
            text: "ls".into(),
            body: None,
            images: Vec::new(),
            thinking: None,
            tool_name: Some("Bash".into()),
            tool_use_id: Some("t1".into()),
            tool_payload: None,
            is_error: false,
            created_at: 1_700_000_000,
            sender_handle: None,
            starts_turn: false,
        }
    }

    #[test]
    fn host_messages_round_trip_with_snake_case_tags() {
        let summary = RemoteSessionSummary {
            id: "s".into(),
            kind: SessionKind::Multi,
            is_open: true,
            title: "T".into(),
            workspace: "w".into(),
            provider: None,
            status: RemoteStatus::NeedsApproval,
            members: vec![RemoteMemberSummary {
                session_id: "m".into(),
                handle: "sonnet".into(),
                provider: ProviderId::Claude,
                model_id: "claude-sonnet-5-5".into(),
                status: RemoteStatus::Idle,
            }],
            pending_permissions: 1,
            updated_at: 5,
        };
        let msgs = vec![
            HostMsg::Disconnect {
                reason: "disconnected".into(),
            },
            HostMsg::Ping,
            HostMsg::Hello {
                xade_version: "0.29.2".into(),
                protocol_version: PROTOCOL_VERSION,
                reconnect_token: Some("0123456789abcdef0123456789abcdef".into()),
                voice_ready: Some(true),
            },
            HostMsg::Transcribed {
                job_id: "j".into(),
                text: "hello there".into(),
            },
            HostMsg::TranscribeFailed {
                job_id: "j".into(),
                error: "no engine".into(),
            },
            HostMsg::Sessions {
                items: vec![summary],
            },
            HostMsg::SessionSnapshot {
                id: "s".into(),
                kind: SessionKind::Single,
                messages: vec![msg()],
                cards: vec![RemoteCard {
                    prompt_id: "u1".into(),
                    end_seq: 3,
                    checks: vec![RemoteCardCheck {
                        status: RemoteCheckStatus::Failed,
                        name: "e2e".into(),
                        description: "Opens a session".into(),
                        started_at: Some(1_700_000_000_000),
                        ended_at: Some(1_700_000_001_000),
                    }],
                    checks_off: false,
                    files: vec![RemoteCardFile {
                        path: "src/a.rs".into(),
                        added: 4,
                        removed: 2,
                        owner: RemoteOwner::Shared,
                    }],
                    files_more: 1,
                    added: 4,
                    removed: 2,
                    picture: None,
                    picture_before: None,
                }],
                stale_before: Some(1_700_000_000_000),
                files_before: Some(1_700_000_000_000),
                live_text: Some("x".into()),
                live_thinking: Some(4),
                pending_permissions: vec![],
                team_messages: vec![RemoteTeamMessage {
                    id: "t".into(),
                    seq: 1,
                    sender_handle: None,
                    targets: vec![],
                    text: "go".into(),
                    created_at: 1,
                }],
                member_snapshots: vec![],
                broadcast_paused: Some(2),
                has_older: false,
                team_has_older: false,
                auto_mode: true,
                provider: Some(ProviderId::Codex),
            },
            HostMsg::SessionEvent {
                id: "s".into(),
                kind: SessionKind::Single,
                event: RemoteDelta::AutoModeChanged {
                    member_id: None,
                    auto_mode: true,
                },
            },
            HostMsg::SessionEvent {
                id: "s".into(),
                kind: SessionKind::Multi,
                event: RemoteDelta::AutoModeChanged {
                    member_id: Some("m".into()),
                    auto_mode: false,
                },
            },
            HostMsg::SessionEvent {
                id: "s".into(),
                kind: SessionKind::Multi,
                event: RemoteDelta::PermissionRequested {
                    member_id: Some("m".into()),
                    request: RemotePermission {
                        request_id: "r".into(),
                        session_id: "m".into(),
                        tool_name: "Edit".into(),
                        summary: "edit a.rs".into(),
                    },
                },
            },
        ];
        for m in msgs {
            let s = serde_json::to_string(&m).unwrap();
            assert_eq!(serde_json::from_str::<HostMsg>(&s).unwrap(), m);
        }
        assert_eq!(
            serde_json::to_string(&HostMsg::Ping).unwrap(),
            r#"{"type":"ping"}"#
        );
        assert_eq!(
            serde_json::to_string(&HostMsg::Disconnect { reason: "x".into() }).unwrap(),
            r#"{"type":"disconnect","reason":"x"}"#
        );
    }

    #[test]
    fn wire_shape_is_stable() {
        let v = serde_json::to_value(HostMsg::SessionEvent {
            id: "s".into(),
            kind: SessionKind::Single,
            event: RemoteDelta::TextDelta {
                member_id: None,
                delta: "hi".into(),
            },
        })
        .unwrap();
        assert_eq!(
            v,
            json!({"type":"session_event","id":"s","kind":"single",
                   "event":{"type":"text_delta","delta":"hi"}})
        );
        let c: ClientMsg = serde_json::from_value(
            json!({"type":"respond_permission","session_id":"a","request_id":"b","allow":true}),
        )
        .unwrap();
        assert_eq!(
            c,
            ClientMsg::RespondPermission {
                session_id: "a".into(),
                request_id: "b".into(),
                allow: true,
                enable_auto: false
            }
        );
    }

    #[test]
    fn client_messages_round_trip_and_unknown_type_errors() {
        for m in [
            ClientMsg::Subscribe {
                id: "a".into(),
                kind: SessionKind::Single,
            },
            ClientMsg::Send {
                id: "a".into(),
                kind: SessionKind::Multi,
                text: "@neon: hi".into(),
                steer: true,
            },
            ClientMsg::Interrupt {
                id: "a".into(),
                kind: SessionKind::Multi,
            },
            ClientMsg::ResumeBroadcasts {
                multi_id: "a".into(),
            },
            ClientMsg::Transcribe {
                job_id: "j".into(),
                index: 1,
                total: 3,
                data: "UklGRg==".into(),
            },
            ClientMsg::CancelTranscribe { job_id: "j".into() },
            ClientMsg::LoadImage {
                image_id: "i1".into(),
                full: true,
            },
            ClientMsg::SetAutoMode {
                session_id: "a".into(),
                on: true,
            },
            ClientMsg::Disconnect,
        ] {
            let s = serde_json::to_string(&m).unwrap();
            assert_eq!(serde_json::from_str::<ClientMsg>(&s).unwrap(), m);
        }
        assert!(serde_json::from_str::<ClientMsg>(r#"{"type":"nope"}"#).is_err());
    }

    #[test]
    fn voice_fields_are_absent_from_an_older_hello_and_stable_on_the_wire() {
        // A desktop before protocol 4 sends no `voice_ready`; a phone reads that as no voice.
        let old: HostMsg = serde_json::from_value(json!({
            "type":"hello","xade_version":"0.35.0","protocol_version":3
        }))
        .unwrap();
        assert!(matches!(
            old,
            HostMsg::Hello {
                voice_ready: None,
                ..
            }
        ));
        let none = serde_json::to_value(HostMsg::Hello {
            xade_version: "1".into(),
            protocol_version: 4,
            reconnect_token: None,
            voice_ready: None,
        })
        .unwrap();
        assert!(none.get("voice_ready").is_none());
        assert_eq!(
            serde_json::to_value(HostMsg::TranscribeFailed {
                job_id: "j".into(),
                error: "e".into()
            })
            .unwrap(),
            json!({"type":"transcribe_failed","job_id":"j","error":"e"})
        );
        let c: ClientMsg = serde_json::from_value(
            json!({"type":"transcribe","job_id":"j","index":0,"total":1,"data":"AA=="}),
        )
        .unwrap();
        assert_eq!(
            c,
            ClientMsg::Transcribe {
                job_id: "j".into(),
                index: 0,
                total: 1,
                data: "AA==".into()
            }
        );
    }

    #[test]
    fn card_delta_and_older_pages_carry_cards_and_old_pages_still_parse() {
        let card = RemoteCard {
            prompt_id: "u1".into(),
            end_seq: 8,
            checks: vec![],
            checks_off: true,
            files: vec![RemoteCardFile {
                path: "notes.md".into(),
                added: 1,
                removed: 0,
                owner: RemoteOwner::Unknown,
            }],
            files_more: 0,
            added: 1,
            removed: 0,
            picture: Some("i1".into()),
            picture_before: Some("i0".into()),
        };
        let delta = HostMsg::SessionEvent {
            id: "s".into(),
            kind: SessionKind::Multi,
            event: RemoteDelta::Card {
                member_id: Some("m".into()),
                card: card.clone(),
            },
        };
        let json = serde_json::to_value(&delta).unwrap();
        assert_eq!(json["event"]["type"], "card");
        assert_eq!(json["event"]["card"]["checks_off"], true);
        assert_eq!(json["event"]["card"]["files"][0]["owner"], "unknown");
        assert_eq!(json["event"]["card"]["added"], 1);
        assert_eq!(json["event"]["card"]["picture"], "i1");
        assert_eq!(json["event"]["card"]["picture_before"], "i0");
        assert_eq!(serde_json::from_value::<HostMsg>(json).unwrap(), delta);

        let stale = HostMsg::SessionEvent {
            id: "s".into(),
            kind: SessionKind::Multi,
            event: RemoteDelta::StaleBefore {
                at: 1_700_000_000_000,
                files_before: Some(1_700_000_000_000),
            },
        };
        let value = serde_json::to_value(&stale).unwrap();
        assert_eq!(
            value["event"],
            json!({"type":"stale_before","at":1_700_000_000_000i64,"files_before":1_700_000_000_000i64})
        );
        assert_eq!(serde_json::from_value::<HostMsg>(value).unwrap(), stale);
        let page = OlderPage {
            thread: None,
            messages: vec![],
            team_messages: vec![],
            cards: vec![card],
            has_older: true,
        };
        assert_eq!(
            serde_json::to_value(&page).unwrap()["cards"][0]["prompt_id"],
            "u1"
        );

        // Snapshot and message JSON written for protocol 4 still parses.
        let old: HostMsg = serde_json::from_value(json!({
            "type":"session_snapshot","id":"s","kind":"single",
            "messages":[{"id":"m","seq":1,"role":"assistant","text":"hi","created_at":1}],
            "has_older":false
        }))
        .unwrap();
        assert!(matches!(
            old,
            HostMsg::SessionSnapshot { cards, messages, stale_before: None, auto_mode: false, .. } if cards.is_empty() && messages[0].body.is_none()
        ));
        let old_page: OlderPage = serde_json::from_value(json!({
            "messages":[],"team_messages":[],"has_older":false
        }))
        .unwrap();
        assert!(old_page.cards.is_empty());
        let old_member: RemoteMemberSnapshot = serde_json::from_value(json!({
            "session_id":"m","handle":"a","status":"idle","messages":[]
        }))
        .unwrap();
        assert!(old_member.cards.is_empty());
        assert!(!old_member.auto_mode);
    }

    #[test]
    fn image_messages_round_trip_and_old_snapshots_stay_plain() {
        let msg = RemoteMessage {
            id: "u1".into(),
            seq: 1,
            role: RemoteRole::User,
            text: "see this".into(),
            body: None,
            images: vec!["i1".into(), "i2".into()],
            thinking: None,
            tool_name: None,
            tool_use_id: None,
            tool_payload: None,
            is_error: false,
            created_at: 1,
            sender_handle: None,
            starts_turn: false,
        };
        let snapshot = HostMsg::SessionSnapshot {
            id: "s".into(),
            kind: SessionKind::Single,
            messages: vec![msg],
            cards: vec![],
            stale_before: None,
            files_before: None,
            live_text: None,
            live_thinking: None,
            pending_permissions: vec![],
            team_messages: vec![],
            member_snapshots: vec![],
            broadcast_paused: None,
            has_older: false,
            team_has_older: false,
            auto_mode: false,
            provider: None,
        };
        let json = serde_json::to_value(&snapshot).unwrap();
        assert_eq!(
            json["messages"][0]["images"],
            serde_json::json!(["i1", "i2"])
        );
        assert_eq!(serde_json::from_value::<HostMsg>(json).unwrap(), snapshot);
        // A protocol-4 message has no `images`; it reads as empty.
        let old: RemoteMessage = serde_json::from_value(serde_json::json!({
            "id":"m","seq":1,"role":"user","text":"hi","created_at":1
        }))
        .unwrap();
        assert!(old.images.is_empty());

        let full = HostMsg::Image {
            image_id: "i1".into(),
            full: true,
            width: 4,
            height: 2,
            mime: "image/png".into(),
            data: "AAAA".into(),
        };
        let s = serde_json::to_string(&full).unwrap();
        assert_eq!(serde_json::from_str::<HostMsg>(&s).unwrap(), full);
        let failed = HostMsg::ImageFailed {
            image_id: "i9".into(),
            full: true,
        };
        let s = serde_json::to_string(&failed).unwrap();
        assert_eq!(serde_json::from_str::<HostMsg>(&s).unwrap(), failed);
        let ask: ClientMsg = serde_json::from_value(serde_json::json!({
            "type":"load_image","image_id":"i1","full":false
        }))
        .unwrap();
        assert_eq!(
            ask,
            ClientMsg::LoadImage {
                image_id: "i1".into(),
                full: false
            }
        );
    }

    #[test]
    fn status_maps_from_core() {
        assert_eq!(
            RemoteStatus::from(&SessionStatus::Error("x".into())),
            RemoteStatus::Error
        );
        assert_eq!(
            serde_json::to_string(&RemoteStatus::NeedsApproval).unwrap(),
            "\"needs_approval\""
        );
    }

    #[test]
    fn old_json_without_files_before_and_ended_at_still_parses() {
        let old_check: RemoteCardCheck = serde_json::from_value(json!({
            "status": "passed",
            "name": "tests",
            "description": "",
            "started_at": 1_000
        }))
        .unwrap();
        assert_eq!(old_check.started_at, Some(1_000));
        assert_eq!(old_check.ended_at, None);

        let old_snapshot: HostMsg = serde_json::from_value(json!({
            "type": "session_snapshot",
            "id": "s",
            "kind": "single",
            "messages": [],
            "stale_before": 1_000
        }))
        .unwrap();
        match old_snapshot {
            HostMsg::SessionSnapshot {
                stale_before,
                files_before,
                auto_mode,
                ..
            } => {
                assert_eq!(stale_before, Some(1_000));
                assert_eq!(files_before, None);
                assert!(!auto_mode);
            }
            other => panic!("not a snapshot: {other:?}"),
        }

        // Protocol 7 member snapshots have no `auto_mode`; they read as off.
        let old_member: RemoteMemberSnapshot = serde_json::from_value(json!({
            "session_id": "m",
            "handle": "a",
            "status": "idle",
            "messages": []
        }))
        .unwrap();
        assert!(!old_member.auto_mode);

        let old_delta: HostMsg = serde_json::from_value(json!({
            "type": "session_event",
            "id": "s",
            "kind": "single",
            "event": {"type": "stale_before", "at": 1_000}
        }))
        .unwrap();
        match old_delta {
            HostMsg::SessionEvent {
                event: RemoteDelta::StaleBefore { at, files_before },
                ..
            } => {
                assert_eq!(at, 1_000);
                assert_eq!(files_before, None);
            }
            other => panic!("not a stale delta: {other:?}"),
        }

        let new_delta = HostMsg::SessionEvent {
            id: "s".into(),
            kind: SessionKind::Single,
            event: RemoteDelta::StaleBefore {
                at: 2_000,
                files_before: Some(1_000),
            },
        };
        let value = serde_json::to_value(&new_delta).unwrap();
        assert_eq!(
            value["event"],
            json!({"type":"stale_before","at":2_000,"files_before":1_000})
        );
        assert_eq!(serde_json::from_value::<HostMsg>(value).unwrap(), new_delta);

        let new_check = RemoteCardCheck {
            status: RemoteCheckStatus::Passed,
            name: "tests".into(),
            description: String::new(),
            started_at: Some(1_000),
            ended_at: Some(2_000),
        };
        let value = serde_json::to_value(&new_check).unwrap();
        assert_eq!(value["ended_at"], 2_000);
        assert_eq!(
            serde_json::from_value::<RemoteCardCheck>(value).unwrap(),
            new_check
        );
    }
}
