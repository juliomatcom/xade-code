//! JSON wire protocol carried over the `"xade-v1"` DataChannel (each message is chunked).
//! Covers both single sessions and multi-sessions. Timestamps are unix seconds.

use serde::{Deserialize, Serialize};
use xade_core::ids::ProviderId;
use xade_core::model::SessionStatus;

pub const PROTOCOL_VERSION: u32 = 5;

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
}

/// A model a new single session can start on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteModel {
    pub id: String,
    pub label: String,
}

/// A ready agent CLI a new single session can run on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteProvider {
    pub id: ProviderId,
    pub name: String,
    /// Its models, in its own order; empty when it lists none.
    #[serde(default)]
    pub models: Vec<RemoteModel>,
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
            thinking: None,
            tool_name: Some("Bash".into()),
            tool_use_id: Some("t1".into()),
            tool_payload: None,
            is_error: false,
            created_at: 1_700_000_000,
            sender_handle: None,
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
}
