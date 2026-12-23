//! Translates between the app's events and commands and the Remote Relay wire protocol.
//! Pure state plus `async` store reads: it returns the frames to send and never touches the
//! network, so the pairing task owns the connection.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use uuid::Uuid;
use xade_core::computer::{holds_screenshot, is_computer_call, stored_input, stored_output};
use xade_core::{
    Delivery, Message, MultiSessionId, ProviderEvent, ProviderId, Role, Session, SessionId,
    SessionStatus, TeamId, TeamMessage, TeamMessageKind, WorkspaceId,
};
use xade_remote::{
    ClientMsg, HostMsg, OlderCursor, OlderPage, RemoteDelta, RemoteMemberSnapshot,
    RemoteMemberSummary, RemoteMessage, RemotePermission, RemoteRole, RemoteSessionSummary,
    RemoteStatus, RemoteTeamMessage, SessionKind, MAX_FRAME_SIZE, PROTOCOL_VERSION,
};
use xade_runtime::{AppEvent, AppEventKind, ManagerCmd};
use xade_store::{SessionCard, StoreReader, WriterHandle};

/// Most recent messages a snapshot carries.
const SNAPSHOT_MESSAGES: usize = 300;
/// Messages a snapshot or an older page carries per thread: the phone loads more as it scrolls up.
const PAGE: usize = 50;
/// Most threads one `LoadOlder` pages back (a team's feed and its members).
const MAX_CURSORS: usize = 16;
/// A snapshot has to cross a possibly lossy link in one piece, so it stays small: 1 MiB, far
/// under the 4 MiB frame cap.
const SNAPSHOT_BYTES: usize = 1024 * 1024;
/// Longest text, tool input or thinking a snapshot carries per message; live updates are whole.
const SNAPSHOT_FIELD: usize = 64 * 1024;
const LIST_SIZE: u32 = 100;
/// Room left in a frame for what the budget does not count (live text, permissions).
const FRAME_MARGIN: usize = 256 * 1024;
const MIN_BUDGET: usize = 16 * 1024;
/// How long a phone's New chat waits for the session to appear before it is told it failed.
const CREATE_TIMEOUT: Duration = Duration::from_secs(20);

/// What a phone asked to start, until the app reports it created.
enum Target {
    Single(ProviderId),
    Multi(TeamId),
}

struct Creating {
    request_id: String,
    workspace_id: WorkspaceId,
    target: Target,
    until: Instant,
}

/// A session the desktop already had open when sharing started.
pub struct SeedSession {
    pub id: SessionId,
    pub status: SessionStatus,
    pub pending: Option<RemotePermission>,
}

pub struct SeedMulti {
    pub id: MultiSessionId,
    /// Each member with its team handle.
    pub members: Vec<(SeedSession, String)>,
}

#[derive(Default)]
pub struct Seed {
    pub singles: Vec<SeedSession>,
    pub multis: Vec<SeedMulti>,
}

#[derive(Clone)]
pub struct Deps {
    pub reader: StoreReader,
    pub writer: WriterHandle,
    pub cmd_tx: tokio::sync::mpsc::UnboundedSender<ManagerCmd>,
}

struct Live {
    status: SessionStatus,
    live_text: String,
    live_thinking: Option<u32>,
    pending: Vec<RemotePermission>,
    /// The team and handle of a multi-session member.
    member_of: Option<(MultiSessionId, String)>,
    /// Calls of the `computer` tool in flight: their results hold screenshots.
    computer_calls: HashSet<String>,
}

impl Live {
    fn new(status: SessionStatus) -> Self {
        Self {
            status,
            live_text: String::new(),
            live_thinking: None,
            pending: Vec::new(),
            member_of: None,
            computer_calls: HashSet::new(),
        }
    }
}

#[derive(Default)]
struct MultiLive {
    members: Vec<SessionId>,
    paused: Option<u32>,
}

pub struct Relay {
    deps: Deps,
    live: HashMap<SessionId, Live>,
    multis: HashMap<MultiSessionId, MultiLive>,
    subscribed: Option<(Uuid, SessionKind)>,
    /// Keys of messages the last snapshot already holds, by session, so their live echo is not
    /// sent twice. A session's keys go when its turn ends or a new prompt starts one.
    skip: HashSet<(Uuid, String)>,
    dirty: bool,
    uploads: super::upload::Uploads,
    launch: tokio::sync::watch::Receiver<super::Launch>,
    /// New sessions the phone asked for, oldest first; matched to the next one created alike.
    creating: Vec<Creating>,
    /// The phone's recordings on their way to text.
    voice: super::voice::Dictations,
}

fn status_of(live: Option<&Live>) -> RemoteStatus {
    live.map_or(RemoteStatus::Closed, |l| RemoteStatus::from(&l.status))
}

fn role(r: Role) -> RemoteRole {
    match r {
        Role::User => RemoteRole::User,
        Role::Assistant => RemoteRole::Assistant,
        Role::ToolCall => RemoteRole::ToolCall,
        Role::ToolResult => RemoteRole::ToolResult,
        Role::System => RemoteRole::System,
    }
}

/// Wire form of a stored message, exactly as persisted.
pub fn remote_message(m: &Message) -> RemoteMessage {
    let text = if m.role == Role::Assistant {
        xade_core::checks::plain_text(&m.content_text)
    } else {
        m.content_text.clone()
    };
    RemoteMessage {
        id: m.id.to_string(),
        seq: m.seq,
        role: role(m.role),
        text,
        thinking: m.thinking_text.clone(),
        tool_name: m.tool_name.clone(),
        tool_use_id: m.tool_use_id.clone(),
        tool_payload: m.tool_payload_json.clone(),
        is_error: m.is_error,
        created_at: m.created_at.unix_timestamp(),
        sender_handle: m.sender_handle.clone(),
    }
}

fn remote_team_message(m: &TeamMessage) -> RemoteTeamMessage {
    let (sender_handle, targets) = match &m.kind {
        TeamMessageKind::User { target, .. } => (None, target.iter().cloned().collect()),
        TeamMessageKind::Broadcast {
            sender_handle,
            targets,
            ..
        } => (Some(sender_handle.clone()), targets.clone()),
    };
    let text = match m.kind {
        TeamMessageKind::Broadcast { .. } => xade_core::checks::plain_text(&m.content_text),
        TeamMessageKind::User { .. } => m.content_text.clone(),
    };
    RemoteTeamMessage {
        id: m.id.to_string(),
        seq: m.seq,
        sender_handle,
        targets,
        text,
        created_at: m.created_at.unix_timestamp(),
    }
}

/// Identity of a message for the snapshot/live overlap: stored messages and their live echo
/// share it (a user message by id, the rest by role, tool call and text).
fn key(m: &RemoteMessage) -> String {
    match m.role {
        RemoteRole::User => format!("id:{}", m.id),
        r => format!(
            "{r:?}|{}|{}",
            m.tool_use_id.as_deref().unwrap_or(""),
            m.text
        ),
    }
}

fn tail_keys(messages: &[RemoteMessage]) -> impl Iterator<Item = String> + '_ {
    let from = messages
        .iter()
        .rposition(|m| m.role == RemoteRole::User)
        .unwrap_or(0);
    messages[from..].iter().map(key)
}

fn live_message(role: RemoteRole, text: String, at: time::OffsetDateTime) -> RemoteMessage {
    let text = if role == RemoteRole::Assistant {
        xade_core::checks::plain_text(&text)
    } else {
        text
    };
    RemoteMessage {
        id: Uuid::new_v4().to_string(),
        seq: 0,
        role,
        text,
        thinking: None,
        tool_name: None,
        tool_use_id: None,
        tool_payload: None,
        is_error: false,
        created_at: at.unix_timestamp(),
        sender_handle: None,
    }
}

/// What a message adds to a frame: every text field plus a little for the JSON around them.
fn weight(m: &RemoteMessage) -> usize {
    m.text.len()
        + m.tool_payload.as_ref().map_or(0, String::len)
        + m.thinking.as_ref().map_or(0, String::len)
        + 256
}

fn team_weight(m: &RemoteTeamMessage) -> usize {
    m.text.len() + 256
}

/// Drops the oldest items until the rest weigh at most `budget`, always keeping the newest one.
fn trim<T>(items: &mut Vec<T>, budget: usize, weigh: impl Fn(&T) -> usize) -> usize {
    if items.len() > SNAPSHOT_MESSAGES {
        items.drain(..items.len() - SNAPSHOT_MESSAGES);
    }
    let mut size: usize = items.iter().map(&weigh).sum();
    while size > budget && items.len() > 1 {
        size -= weigh(&items.remove(0));
    }
    size
}

/// Cuts `s` to at most `max` bytes on a character boundary.
fn clip(s: &mut String, max: usize) {
    if s.len() > max {
        let mut end = max;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
    }
}

/// Keeps a thread's newest messages within `budget` bytes. A single message that alone is over
/// budget has its text fields cut, so the result always fits.
fn fit_within(messages: &mut Vec<RemoteMessage>, budget: usize) {
    for m in messages.iter_mut() {
        clip(&mut m.text, SNAPSHOT_FIELD);
        if let Some(p) = m.tool_payload.as_mut() {
            clip(p, SNAPSHOT_FIELD / 4);
        }
        if let Some(t) = m.thinking.as_mut() {
            clip(t, SNAPSHOT_FIELD / 4);
        }
    }
    if trim(messages, budget, weight) > budget {
        if let Some(m) = messages.last_mut() {
            let each = budget.saturating_sub(256) / 3;
            clip(&mut m.text, each);
            if let Some(p) = m.tool_payload.as_mut() {
                clip(p, each);
            }
            if let Some(t) = m.thinking.as_mut() {
                clip(t, each);
            }
        }
    }
}

/// Fits a team and all its members into one `budget`: a quarter for the team feed, the rest
/// shared evenly, so the whole snapshot stays under it however many members there are.
fn fit_multi(
    team: &mut Vec<RemoteTeamMessage>,
    members: &mut [&mut Vec<RemoteMessage>],
    budget: usize,
) {
    let team_size = trim(team, budget / 4, team_weight);
    let each = budget.saturating_sub(team_size) / members.len().max(1);
    for m in members {
        fit_within(m, each);
    }
}

/// The newest `PAGE` of `items` (oldest first) stored before `before`, all of them when `None`.
/// A page never starts on a tool result whose call is just before it. True when older remain.
fn page_of<T: Clone>(
    items: &[T],
    before: Option<i64>,
    seq: impl Fn(&T) -> i64,
    is_result: impl Fn(&T) -> bool,
) -> (Vec<T>, bool) {
    let end = before.map_or(items.len(), |b| {
        items
            .iter()
            .position(|m| seq(m) >= b)
            .unwrap_or(items.len())
    });
    let mut start = end.saturating_sub(PAGE);
    while start > 0 && is_result(&items[start]) {
        start -= 1;
    }
    (items[start..end].to_vec(), start > 0)
}

fn message_page(items: &[RemoteMessage], before: Option<i64>) -> (Vec<RemoteMessage>, bool) {
    page_of(
        items,
        before,
        |m| m.seq,
        |m| m.role == RemoteRole::ToolResult,
    )
}

fn team_page(items: &[RemoteTeamMessage], before: Option<i64>) -> (Vec<RemoteTeamMessage>, bool) {
    page_of(items, before, |m| m.seq, |_| false)
}

/// Builds a snapshot at `SNAPSHOT_BYTES`, halving the budget until its JSON fits one frame
/// (escaping can make the JSON larger than the text it carries).
fn within_frame(mut make: impl FnMut(usize) -> HostMsg) -> HostMsg {
    let mut budget = SNAPSHOT_BYTES;
    loop {
        let msg = make(budget);
        let bytes = serde_json::to_vec(&msg).map_or(0, |v| v.len());
        if bytes <= MAX_FRAME_SIZE - FRAME_MARGIN || budget <= MIN_BUDGET {
            return msg;
        }
        budget /= 2;
    }
}

impl Relay {
    pub fn new(
        deps: Deps,
        seed: Seed,
        launch: tokio::sync::watch::Receiver<super::Launch>,
    ) -> Self {
        let mut relay = Self {
            deps,
            live: HashMap::new(),
            multis: HashMap::new(),
            subscribed: None,
            skip: HashSet::new(),
            dirty: false,
            uploads: super::upload::Uploads::new(crate::chat::attach::dir()),
            launch,
            creating: Vec::new(),
            voice: super::voice::Dictations::off(),
        };
        for s in seed.singles {
            relay.seed(s, None);
        }
        for m in seed.multis {
            let mut live = MultiLive::default();
            for (s, handle) in m.members {
                live.members.push(s.id);
                relay.seed(s, Some((m.id, handle)));
            }
            relay.multis.insert(m.id, live);
        }
        relay
    }

    fn seed(&mut self, s: SeedSession, member_of: Option<(MultiSessionId, String)>) {
        let mut live = Live::new(s.status);
        live.pending.extend(s.pending);
        live.member_of = member_of;
        self.live.insert(s.id, live);
    }

    pub fn open_count(&self) -> usize {
        self.live.values().filter(|l| l.member_of.is_none()).count() + self.multis.len()
    }

    /// Whether the sidebar list changed since it was last taken.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// Has the phone's recordings transcribed by `voice` (the desktop's voice input).
    pub fn with_voice(mut self, voice: super::voice::Dictations) -> Self {
        self.voice = voice;
        self
    }

    pub fn hello(&self, reconnect_token: Option<String>) -> HostMsg {
        HostMsg::Hello {
            xade_version: env!("CARGO_PKG_VERSION").into(),
            protocol_version: PROTOCOL_VERSION,
            reconnect_token,
            voice_ready: Some(self.voice.ready()),
        }
    }

    pub fn clear_subscription(&mut self) {
        self.subscribed = None;
        self.skip.clear();
        self.uploads.clear();
        // A recording whose answer has nowhere to go is not worth transcribing.
        self.voice.clear();
    }

    // ---- new sessions ----

    /// What the phone can start a new session with.
    pub fn launchers(&self) -> HostMsg {
        self.launch.borrow().wire()
    }

    /// Fails the phone's requests no session answered in time.
    pub fn expire_creates(&mut self) -> Vec<HostMsg> {
        let now = Instant::now();
        let (gone, kept) = std::mem::take(&mut self.creating)
            .into_iter()
            .partition(|c| c.until <= now);
        self.creating = kept;
        gone.into_iter()
            .map(|c: Creating| {
                tracing::warn!(request_id = %c.request_id, "remote: new session did not start in time");
                create_failed(c.request_id, "the session did not start in time")
            })
            .collect()
    }

    /// The open workspace `id` names, with its folder.
    fn open_workspace(&self, id: &str) -> Option<(WorkspaceId, std::path::PathBuf)> {
        let uuid = id.parse::<Uuid>().ok()?;
        self.launch
            .borrow()
            .workspaces
            .iter()
            .find(|w| w.id.0 == uuid)
            .map(|w| (w.id, w.root_path.clone()))
    }

    async fn new_session(
        &mut self,
        request_id: String,
        workspace_id: &str,
        provider: ProviderId,
        model: Option<String>,
    ) -> Vec<HostMsg> {
        let Some((ws_id, cwd)) = self.open_workspace(workspace_id) else {
            return vec![create_failed(
                request_id,
                "that workspace is not open on the desktop",
            )];
        };
        let ready = self
            .launch
            .borrow()
            .providers
            .iter()
            .find(|p| p.id() == provider)
            .cloned();
        let Some(ready) = ready else {
            return vec![create_failed(
                request_id,
                "that CLI is not ready on the desktop",
            )];
        };
        // A CLI that lists its models only starts on one of them.
        if let Some(m) = &model {
            let models = ready.models();
            if !models.is_empty() && !models.iter().any(|o| &o.id == m) {
                return vec![create_failed(
                    request_id,
                    "that model is not offered by that CLI",
                )];
            }
        }
        let (cmd_tx, reader) = (self.deps.cmd_tx.clone(), self.deps.reader.clone());
        if !crate::app::create_session(cmd_tx, reader, ws_id, cwd, ready, model).await {
            return vec![create_failed(
                request_id,
                "pick a model for that CLI on the desktop first",
            )];
        }
        tracing::info!(%request_id, ?provider, "remote: phone started a session");
        self.creating.push(Creating {
            request_id,
            workspace_id: ws_id,
            target: Target::Single(provider),
            until: Instant::now() + CREATE_TIMEOUT,
        });
        Vec::new()
    }

    fn new_multi(&mut self, request_id: String, workspace_id: &str, team_id: &str) -> Vec<HostMsg> {
        let Some((ws_id, cwd)) = self.open_workspace(workspace_id) else {
            return vec![create_failed(
                request_id,
                "that workspace is not open on the desktop",
            )];
        };
        let start = {
            let launch = self.launch.borrow();
            let team = team_id
                .parse::<Uuid>()
                .ok()
                .and_then(|id| launch.teams.iter().find(|t| t.id.0 == id));
            match team {
                None => Err("that team is no longer saved on the desktop"),
                Some(t) if t.members.is_empty() => Err("that team has no members"),
                Some(t)
                    if !t
                        .members
                        .iter()
                        .all(|m| launch.providers.iter().any(|p| p.id() == m.provider_id)) =>
                {
                    Err("a CLI of that team is not ready on the desktop")
                }
                Some(t) => Ok((t.id, crate::agents::teams::team_specs(t))),
            }
        };
        let (team, members) = match start {
            Ok(s) => s,
            Err(e) => return vec![create_failed(request_id, e)],
        };
        let _ = self.deps.cmd_tx.send(ManagerCmd::CreateMulti {
            workspace_id: ws_id,
            cwd,
            title: String::new(),
            members,
            team_id: Some(team),
        });
        tracing::info!(%request_id, "remote: phone started a multi-session");
        self.creating.push(Creating {
            request_id,
            workspace_id: ws_id,
            target: Target::Multi(team),
            until: Instant::now() + CREATE_TIMEOUT,
        });
        Vec::new()
    }

    /// Answers the oldest request that `matches` the session just created.
    fn created(
        &mut self,
        workspace_id: WorkspaceId,
        matches: impl Fn(&Target) -> bool,
        id: Uuid,
        kind: SessionKind,
    ) -> Vec<HostMsg> {
        let Some(at) = self
            .creating
            .iter()
            .position(|c| c.workspace_id == workspace_id && matches(&c.target))
        else {
            return Vec::new();
        };
        let c = self.creating.remove(at);
        vec![HostMsg::Created {
            request_id: c.request_id,
            id: id.to_string(),
            kind,
        }]
    }

    // ---- sessions list ----

    pub async fn sessions(&self) -> HostMsg {
        let cards = self
            .deps
            .reader
            .list_sessions(None, None, 0, LIST_SIZE)
            .await
            .map(|p| p.items)
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e, "remote: listing sessions failed");
                Vec::new()
            });
        let workspaces: HashMap<_, _> = self
            .deps
            .reader
            .list_workspaces()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|w| (w.id, w.display_name))
            .collect();
        let mut items: Vec<RemoteSessionSummary> = cards
            .iter()
            .map(|c| {
                self.summary(
                    c,
                    workspaces.get(&c.workspace_id).cloned().unwrap_or_default(),
                )
            })
            .collect();
        // Open first, each group keeping the store's recency order.
        items.sort_by_key(|s| !s.is_open);
        HostMsg::Sessions { items }
    }

    fn summary(&self, c: &SessionCard, workspace: String) -> RemoteSessionSummary {
        let updated_at = c.updated_at.unix_timestamp();
        if let Some(mid) = c.multi_id() {
            let open = self.multis.get(&mid);
            let members: Vec<RemoteMemberSummary> = match open {
                Some(m) => m
                    .members
                    .iter()
                    .filter_map(|sid| {
                        let l = self.live.get(sid)?;
                        let (_, handle) = l.member_of.clone()?;
                        let badge = c.members.iter().find(|b| b.handle == handle);
                        Some(RemoteMemberSummary {
                            session_id: sid.0.to_string(),
                            handle,
                            provider: badge.map_or(c.provider_id, |b| b.provider_id),
                            model_id: badge.map(|b| b.model_id.clone()).unwrap_or_default(),
                            status: RemoteStatus::from(&l.status),
                        })
                    })
                    .collect(),
                None => c
                    .members
                    .iter()
                    .map(|b| RemoteMemberSummary {
                        session_id: String::new(),
                        handle: b.handle.clone(),
                        provider: b.provider_id,
                        model_id: b.model_id.clone(),
                        status: RemoteStatus::Closed,
                    })
                    .collect(),
            };
            let status = if open.is_none() {
                RemoteStatus::Closed
            } else if members
                .iter()
                .any(|m| m.status == RemoteStatus::NeedsApproval)
            {
                RemoteStatus::NeedsApproval
            } else if members.iter().any(|m| m.status == RemoteStatus::Streaming) {
                RemoteStatus::Streaming
            } else {
                RemoteStatus::Idle
            };
            let pending = open.map_or(0, |m| {
                m.members
                    .iter()
                    .filter_map(|s| self.live.get(s))
                    .map(|l| l.pending.len() as u32)
                    .sum()
            });
            return RemoteSessionSummary {
                id: mid.0.to_string(),
                kind: SessionKind::Multi,
                is_open: open.is_some(),
                title: c.title.clone(),
                workspace,
                provider: None,
                status,
                members,
                pending_permissions: pending,
                updated_at,
            };
        }
        let id = c.session_id().unwrap_or(SessionId(Uuid::nil()));
        let live = self.live.get(&id);
        RemoteSessionSummary {
            id: id.0.to_string(),
            kind: SessionKind::Single,
            is_open: live.is_some(),
            title: c.title.clone(),
            workspace,
            provider: Some(c.provider_id),
            status: status_of(live),
            members: Vec::new(),
            pending_permissions: live.map_or(0, |l| l.pending.len() as u32),
            updated_at,
        }
    }

    // ---- snapshots ----

    async fn snapshot(&mut self, id: Uuid, kind: SessionKind) -> Result<HostMsg, String> {
        xade_runtime::flush(&self.deps.writer).await;
        let mut skip = HashSet::new();
        let msg = match kind {
            SessionKind::Single => {
                let sid = SessionId(id);
                let stored = match self.deps.reader.load_session(sid).await {
                    Ok((_, stored)) => stored,
                    // A new session is stored with its first message: until then it is empty.
                    Err(xade_store::StoreError::NotFound) if self.live.contains_key(&sid) => {
                        Vec::new()
                    }
                    Err(e) => return Err(e.to_string()),
                };
                let full: Vec<RemoteMessage> = stored.iter().map(remote_message).collect();
                skip.extend(tail_keys(&full).map(|k| (id, k)));
                let (page, older) = message_page(&full, None);
                let live = self.live.get(&sid);
                let live_text = live.map(|l| l.live_text.clone()).filter(|t| !t.is_empty());
                let live_thinking = live.and_then(|l| l.live_thinking);
                let pending = live.map(|l| l.pending.clone()).unwrap_or_default();
                within_frame(|budget| {
                    let mut messages = page.clone();
                    fit_within(&mut messages, budget);
                    let has_older = older || messages.len() < page.len();
                    HostMsg::SessionSnapshot {
                        id: id.to_string(),
                        kind,
                        messages,
                        live_text: live_text.clone(),
                        live_thinking,
                        pending_permissions: pending.clone(),
                        team_messages: Vec::new(),
                        member_snapshots: Vec::new(),
                        broadcast_paused: None,
                        has_older,
                        team_has_older: false,
                    }
                })
            }
            SessionKind::Multi => {
                let mid = MultiSessionId(id);
                let loaded = self
                    .deps
                    .reader
                    .load_multi_session(mid)
                    .await
                    .map_err(|e| e.to_string())?;
                let mut members = Vec::new();
                for (session, stored) in &loaded.members {
                    let full: Vec<RemoteMessage> = stored.iter().map(remote_message).collect();
                    skip.extend(tail_keys(&full).map(|k| (session.id.0, k)));
                    let (page, has_older) = message_page(&full, None);
                    let live = self.live.get(&session.id);
                    members.push(RemoteMemberSnapshot {
                        session_id: session.id.0.to_string(),
                        handle: session.agent_handle.clone().unwrap_or_default(),
                        status: status_of(live),
                        has_older,
                        messages: page,
                        live_text: live.map(|l| l.live_text.clone()).filter(|t| !t.is_empty()),
                        live_thinking: live.and_then(|l| l.live_thinking),
                        pending_permissions: live.map(|l| l.pending.clone()).unwrap_or_default(),
                    });
                }
                let all_team: Vec<RemoteTeamMessage> = loaded
                    .team_messages
                    .iter()
                    .map(remote_team_message)
                    .collect();
                let (team, team_older) = team_page(&all_team, None);
                let paused = self.multis.get(&mid).and_then(|m| m.paused);
                within_frame(|budget| {
                    let mut team_messages = team.clone();
                    let mut member_snapshots = members.clone();
                    let mut threads: Vec<&mut Vec<RemoteMessage>> = member_snapshots
                        .iter_mut()
                        .map(|m| &mut m.messages)
                        .collect();
                    fit_multi(&mut team_messages, &mut threads, budget);
                    for (m, before) in member_snapshots.iter_mut().zip(&members) {
                        m.has_older |= m.messages.len() < before.messages.len();
                    }
                    let team_has_older = team_older || team_messages.len() < team.len();
                    HostMsg::SessionSnapshot {
                        id: id.to_string(),
                        kind,
                        messages: Vec::new(),
                        live_text: None,
                        live_thinking: None,
                        pending_permissions: Vec::new(),
                        team_messages,
                        member_snapshots,
                        broadcast_paused: paused,
                        has_older: false,
                        team_has_older,
                    }
                })
            }
        };
        self.subscribed = Some((id, kind));
        self.skip = skip;
        Ok(msg)
    }

    /// One page back of each thread a cursor names, oldest first, all within one frame.
    async fn older(&self, id: &str, kind: SessionKind, cursors: Vec<OlderCursor>) -> HostMsg {
        let empty = |id: &str| HostMsg::Older {
            id: id.to_string(),
            kind,
            pages: Vec::new(),
        };
        let Ok(uuid) = id.parse::<Uuid>() else {
            return empty(id);
        };
        xade_runtime::flush(&self.deps.writer).await;
        // Every thread of the session, as stored: `None` is the single thread or the Team feed.
        let mut messages: HashMap<Option<String>, Vec<RemoteMessage>> = HashMap::new();
        let mut team = Vec::new();
        match kind {
            SessionKind::Single => match self.deps.reader.load_session(SessionId(uuid)).await {
                Ok((_, stored)) => {
                    messages.insert(None, stored.iter().map(remote_message).collect());
                }
                Err(e) => {
                    tracing::warn!(error = %e, "remote: loading older messages failed");
                    return empty(id);
                }
            },
            SessionKind::Multi => {
                match self
                    .deps
                    .reader
                    .load_multi_session(MultiSessionId(uuid))
                    .await
                {
                    Ok(loaded) => {
                        team = loaded
                            .team_messages
                            .iter()
                            .map(remote_team_message)
                            .collect();
                        for (session, stored) in &loaded.members {
                            messages.insert(
                                Some(session.id.0.to_string()),
                                stored.iter().map(remote_message).collect(),
                            );
                        }
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "remote: loading older messages failed");
                        return empty(id);
                    }
                }
            }
        }
        let cursors: Vec<OlderCursor> = cursors.into_iter().take(MAX_CURSORS).collect();
        let pages: Vec<(
            OlderCursor,
            Vec<RemoteMessage>,
            Vec<RemoteTeamMessage>,
            bool,
        )> = cursors
            .into_iter()
            .map(|c| {
                let before = Some(c.before_seq);
                if kind == SessionKind::Multi && c.thread.is_none() {
                    let (page, older) = team_page(&team, before);
                    (c, Vec::new(), page, older)
                } else {
                    let thread = messages.get(&c.thread).map_or(&[][..], Vec::as_slice);
                    let (page, older) = message_page(thread, before);
                    (c, page, Vec::new(), older)
                }
            })
            .collect();
        within_frame(|budget| {
            let each = budget / pages.len().max(1);
            let pages = pages
                .iter()
                .map(|(c, msgs, team_msgs, older)| {
                    let (mut messages, mut team_messages) = (msgs.clone(), team_msgs.clone());
                    fit_within(&mut messages, each);
                    trim(&mut team_messages, each, team_weight);
                    OlderPage {
                        thread: c.thread.clone(),
                        has_older: *older
                            || messages.len() < msgs.len()
                            || team_messages.len() < team_msgs.len(),
                        messages,
                        team_messages,
                    }
                })
                .collect();
            HostMsg::Older {
                id: id.to_string(),
                kind,
                pages,
            }
        })
    }

    // ---- client commands ----

    pub async fn on_client(&mut self, msg: ClientMsg) -> Vec<HostMsg> {
        match msg {
            ClientMsg::Subscribe { id, kind } => {
                tracing::info!(?kind, %id, "remote: client subscribed");
                let Ok(uuid) = id.parse::<Uuid>() else {
                    tracing::warn!(%id, "remote: subscribe with an unknown session id");
                    return vec![error_event(&id, kind, None, "unknown session")];
                };
                match self.snapshot(uuid, kind).await {
                    Ok(m) => {
                        let bytes = serde_json::to_vec(&m).map_or(0, |v| v.len());
                        tracing::info!(?kind, %id, bytes, "remote: client subscribed, snapshot ready");
                        vec![m]
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "remote: snapshot failed");
                        vec![error_event(&id, kind, None, "could not load the session")]
                    }
                }
            }
            ClientMsg::Send {
                id,
                kind,
                text,
                steer,
            } => self.send(&id, kind, text, steer),
            ClientMsg::Interrupt { id, kind } => {
                let Ok(uuid) = id.parse::<Uuid>() else {
                    return Vec::new();
                };
                let cmd = match kind {
                    SessionKind::Single => ManagerCmd::Interrupt {
                        session_id: SessionId(uuid),
                    },
                    SessionKind::Multi => ManagerCmd::InterruptMultiAll {
                        multi_id: MultiSessionId(uuid),
                    },
                };
                let _ = self.deps.cmd_tx.send(cmd);
                Vec::new()
            }
            ClientMsg::RespondPermission {
                session_id,
                request_id,
                allow,
                enable_auto,
            } => {
                if let Ok(uuid) = session_id.parse::<Uuid>() {
                    let _ = self.deps.cmd_tx.send(ManagerCmd::RespondPermission {
                        session_id: SessionId(uuid),
                        request_id,
                        allow,
                        enable_auto,
                        updated_input: None,
                    });
                }
                Vec::new()
            }
            ClientMsg::ResumeBroadcasts { multi_id } => {
                if let Ok(uuid) = multi_id.parse::<Uuid>() {
                    let _ = self.deps.cmd_tx.send(ManagerCmd::ResumeMultiBroadcasts {
                        multi_id: MultiSessionId(uuid),
                    });
                }
                Vec::new()
            }
            ClientMsg::NewSession {
                request_id,
                workspace_id,
                provider,
                model,
            } => {
                self.new_session(request_id, &workspace_id, provider, model)
                    .await
            }
            ClientMsg::NewMulti {
                request_id,
                workspace_id,
                team_id,
            } => self.new_multi(request_id, &workspace_id, &team_id),
            ClientMsg::Close { id, kind } => {
                let Ok(uuid) = id.parse::<Uuid>() else {
                    return Vec::new();
                };
                tracing::info!(?kind, %id, "remote: phone closed a session");
                let cmd = match kind {
                    SessionKind::Single => ManagerCmd::Close {
                        session_id: SessionId(uuid),
                    },
                    SessionKind::Multi => ManagerCmd::CloseMulti {
                        multi_id: MultiSessionId(uuid),
                    },
                };
                let _ = self.deps.cmd_tx.send(cmd);
                if self.subscribed.is_some_and(|(s, _)| s == uuid) {
                    self.subscribed = None;
                    self.skip.clear();
                }
                Vec::new()
            }
            ClientMsg::LoadOlder { id, kind, cursors } => {
                vec![self.older(&id, kind, cursors).await]
            }
            ClientMsg::Ping => vec![HostMsg::Ping],
            ClientMsg::Upload {
                upload_id,
                name,
                index,
                total,
                data,
            } => self
                .uploads
                .piece(upload_id, &name, index, total, &data)
                .into_iter()
                .collect(),
            ClientMsg::Transcribe {
                job_id,
                index,
                total,
                data,
            } => self
                .voice
                .piece(job_id, index, total, &data)
                .into_iter()
                .collect(),
            ClientMsg::CancelTranscribe { job_id } => {
                self.voice.cancel(&job_id);
                Vec::new()
            }
            // The host handles pause and resume itself; they never reach the relay.
            ClientMsg::Disconnect | ClientMsg::Pause | ClientMsg::Resume => Vec::new(),
        }
    }

    fn send(&mut self, id: &str, kind: SessionKind, text: String, steer: bool) -> Vec<HostMsg> {
        let Ok(uuid) = id.parse::<Uuid>() else {
            return vec![error_event(id, kind, None, "unknown session")];
        };
        if text.trim().is_empty() {
            return Vec::new();
        }
        match kind {
            SessionKind::Single => {
                let sid = SessionId(uuid);
                let live = self.live.get(&sid);
                let streaming = live.is_some_and(|l| l.status == SessionStatus::Streaming);
                if streaming && !steer {
                    return vec![error_event(
                        id,
                        kind,
                        None,
                        "a turn is running: steer it or interrupt first",
                    )];
                }
                if live.is_none() {
                    let _ = self.deps.cmd_tx.send(ManagerCmd::Open { session_id: sid });
                }
                let _ = self.deps.cmd_tx.send(ManagerCmd::Send {
                    session_id: sid,
                    text,
                    message_id: Some(Uuid::new_v4()),
                    delivery: streaming.then_some(Delivery::Steered),
                    context: None,
                });
            }
            SessionKind::Multi => {
                let mid = MultiSessionId(uuid);
                if !self.multis.contains_key(&mid) {
                    let _ = self
                        .deps
                        .cmd_tx
                        .send(ManagerCmd::OpenMulti { multi_id: mid });
                }
                let _ = self.deps.cmd_tx.send(ManagerCmd::SendMulti {
                    multi_id: mid,
                    text,
                    steer,
                    context: None,
                });
            }
        }
        Vec::new()
    }

    // ---- app events ----

    /// Frames for the subscribed session, addressed as the client knows it.
    fn event_for(
        &self,
        sid: SessionId,
        delta: impl FnOnce(Option<String>) -> RemoteDelta,
    ) -> Vec<HostMsg> {
        let Some((sub, kind)) = self.subscribed else {
            return Vec::new();
        };
        let member_of = self.live.get(&sid).and_then(|l| l.member_of.as_ref());
        let (id, member) = match (kind, member_of) {
            (SessionKind::Single, None) if sub == sid.0 => (sub, None),
            (SessionKind::Multi, Some((mid, _))) if sub == mid.0 => (sub, Some(sid.0.to_string())),
            _ => return Vec::new(),
        };
        vec![HostMsg::SessionEvent {
            id: id.to_string(),
            kind,
            event: delta(member),
        }]
    }

    fn message_event(&mut self, sid: SessionId, message: RemoteMessage) -> Vec<HostMsg> {
        if self.skip.remove(&(sid.0, key(&message))) {
            return Vec::new();
        }
        // A prompt the snapshot did not hold starts a new turn: older keys can no longer match.
        if message.role == RemoteRole::User {
            self.skip.retain(|(s, _)| *s != sid.0);
        }
        self.event_for(sid, |member_id| RemoteDelta::MessageAdded {
            member_id,
            message,
        })
    }

    fn register_session(&mut self, s: &Session) {
        let mut live = Live::new(SessionStatus::Idle);
        if let (Some(mid), Some(handle)) = (s.multi_session_id, s.agent_handle.clone()) {
            live.member_of = Some((mid, handle));
        }
        self.live.entry(s.id).or_insert(live);
    }

    fn register_multi(&mut self, id: MultiSessionId, members: &[&Session]) {
        let entry = self.multis.entry(id).or_default();
        entry.members = members.iter().map(|s| s.id).collect();
        for s in members {
            self.register_session(s);
        }
        self.dirty = true;
    }

    pub fn on_event(&mut self, ev: AppEvent) -> Vec<HostMsg> {
        let AppEvent { session_id, kind } = ev;
        match (session_id, kind) {
            (Some(sid), AppEventKind::Status(status)) => {
                self.dirty = true;
                if status == SessionStatus::Closed {
                    let is_member = self.live.get(&sid).is_some_and(|l| l.member_of.is_some());
                    if is_member {
                        if let Some(l) = self.live.get_mut(&sid) {
                            l.status = status;
                        }
                    } else {
                        self.live.remove(&sid);
                    }
                    return Vec::new();
                }
                let Some(l) = self.live.get_mut(&sid) else {
                    return Vec::new();
                };
                let mut out = Vec::new();
                let cleared: Vec<_> = if status == SessionStatus::NeedsApproval {
                    Vec::new()
                } else {
                    std::mem::take(&mut l.pending)
                };
                l.status = status.clone();
                for p in cleared {
                    out.extend(
                        self.event_for(sid, |member_id| RemoteDelta::PermissionResolved {
                            member_id,
                            request_id: p.request_id,
                        }),
                    );
                }
                out.extend(self.event_for(sid, |member_id| RemoteDelta::StatusChanged {
                    member_id,
                    status: RemoteStatus::from(&status),
                }));
                out
            }
            (Some(sid), AppEventKind::Provider(p, at)) => self.on_provider(sid, p, at),
            (Some(_), AppEventKind::TokenRate(_)) => Vec::new(),
            (Some(_), AppEventKind::Ttft(_)) => Vec::new(),
            (Some(sid), AppEventKind::UserMessage { message }) => {
                let m = remote_message(&message);
                self.message_event(sid, m)
            }
            (Some(sid), AppEventKind::MemberMessage(message)) => {
                let m = remote_message(&message);
                self.message_event(sid, m)
            }
            (Some(sid), AppEventKind::PermissionResolved { request_id, .. }) => {
                if let Some(l) = self.live.get_mut(&sid) {
                    l.pending.retain(|p| p.request_id != request_id);
                }
                self.dirty = true;
                self.event_for(sid, |member_id| RemoteDelta::PermissionResolved {
                    member_id,
                    request_id,
                })
            }
            (Some(sid), AppEventKind::Error(message)) => {
                self.event_for(sid, |member_id| RemoteDelta::Error { member_id, message })
            }
            (_, AppEventKind::SessionCreated(s)) => {
                self.register_session(&s);
                self.dirty = true;
                // A scheduled run is not a chat the phone started or follows.
                if s.multi_session_id.is_some() || s.schedule_status.is_some() {
                    return Vec::new();
                }
                let provider = s.provider_id;
                self.created(
                    s.workspace_id,
                    |t| matches!(t, Target::Single(p) if *p == provider),
                    s.id.0,
                    SessionKind::Single,
                )
            }
            (_, AppEventKind::SessionOpened { session, .. }) => {
                self.register_session(&session);
                self.dirty = true;
                Vec::new()
            }
            (_, AppEventKind::MultiCreated { multi, members }) => {
                let refs: Vec<&Session> = members.iter().collect();
                self.register_multi(multi.id, &refs);
                let Some(team) = multi.team_id else {
                    return Vec::new();
                };
                self.created(
                    multi.workspace_id,
                    |t| matches!(t, Target::Multi(id) if *id == team),
                    multi.id.0,
                    SessionKind::Multi,
                )
            }
            (_, AppEventKind::MultiOpened { multi, members, .. }) => {
                let refs: Vec<&Session> = members.iter().map(|(s, _)| s).collect();
                self.register_multi(multi.id, &refs);
                Vec::new()
            }
            (_, AppEventKind::MultiPromoted { multi, members, .. }) => {
                let refs: Vec<&Session> = members.iter().map(|(s, _)| s).collect();
                self.register_multi(multi.id, &refs);
                Vec::new()
            }
            (_, AppEventKind::MultiClosed { multi_id })
            | (_, AppEventKind::MultiDeleted { multi_id }) => {
                if let Some(m) = self.multis.remove(&multi_id) {
                    for s in m.members {
                        self.live.remove(&s);
                    }
                }
                self.dirty = true;
                Vec::new()
            }
            (_, AppEventKind::SessionDeleted { session_id }) => {
                self.live.remove(&session_id);
                self.dirty = true;
                Vec::new()
            }
            (_, AppEventKind::MultiTeamMessage { multi_id, message }) => {
                self.dirty = true;
                if self.subscribed != Some((multi_id.0, SessionKind::Multi)) {
                    return Vec::new();
                }
                vec![HostMsg::SessionEvent {
                    id: multi_id.0.to_string(),
                    kind: SessionKind::Multi,
                    event: RemoteDelta::TeamMessageAdded {
                        message: remote_team_message(&message),
                    },
                }]
            }
            (
                _,
                AppEventKind::MultiBroadcastPaused {
                    multi_id,
                    paused,
                    hops,
                },
            ) => {
                if let Some(m) = self.multis.get_mut(&multi_id) {
                    m.paused = paused.then_some(hops);
                }
                if self.subscribed != Some((multi_id.0, SessionKind::Multi)) {
                    return Vec::new();
                }
                vec![HostMsg::SessionEvent {
                    id: multi_id.0.to_string(),
                    kind: SessionKind::Multi,
                    event: RemoteDelta::BroadcastPaused { paused, hops },
                }]
            }
            (_, AppEventKind::SessionStored | AppEventKind::MultiRenamed { .. })
            | (_, AppEventKind::SessionRewound { .. }) => {
                self.dirty = true;
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn on_provider(
        &mut self,
        sid: SessionId,
        p: ProviderEvent,
        at: time::OffsetDateTime,
    ) -> Vec<HostMsg> {
        let Some(l) = self.live.get_mut(&sid) else {
            return Vec::new();
        };
        match p {
            ProviderEvent::TextDelta(delta) => {
                l.live_text.push_str(&delta);
                self.event_for(sid, |member_id| RemoteDelta::TextDelta { member_id, delta })
            }
            ProviderEvent::ThinkingProgress { estimated_tokens } => {
                l.live_text.clear();
                let tokens = u32::try_from(estimated_tokens).unwrap_or(u32::MAX);
                l.live_thinking = Some(tokens);
                self.event_for(sid, |member_id| RemoteDelta::ThinkingDelta {
                    member_id,
                    tokens,
                })
            }
            ProviderEvent::AssistantText { text } => {
                l.live_text.clear();
                l.live_thinking = None;
                self.message_event(sid, live_message(RemoteRole::Assistant, text, at))
            }
            ProviderEvent::ToolUse {
                tool_use_id,
                name,
                input_json,
            } => {
                l.live_text.clear();
                let mut m = live_message(RemoteRole::ToolCall, String::new(), at);
                // Typed text may be a password: the live frame carries what is stored.
                m.tool_payload = Some(if is_computer_call(&name, &input_json, true) {
                    l.computer_calls.insert(tool_use_id.clone());
                    stored_input(&input_json)
                } else {
                    input_json
                });
                m.tool_name = Some(name);
                m.tool_use_id = Some(tool_use_id);
                self.message_event(sid, m)
            }
            ProviderEvent::ToolResult {
                tool_use_id,
                output,
                is_error,
                structured_json,
            } => {
                // A `computer` result holds screenshots: only its cleaned text goes out.
                let computer = l.computer_calls.remove(&tool_use_id)
                    || holds_screenshot(&output, structured_json.as_deref());
                let (text, payload) = if computer {
                    (stored_output(&output), None)
                } else {
                    (output, structured_json)
                };
                let mut m = live_message(RemoteRole::ToolResult, text, at);
                m.tool_use_id = Some(tool_use_id);
                m.is_error = is_error;
                m.tool_payload = payload;
                self.message_event(sid, m)
            }
            // A question is answered at the desktop: the phone has no options to pick from.
            ProviderEvent::PermissionRequest { tool_name, .. }
                if tool_name == xade_core::question::TOOL =>
            {
                Vec::new()
            }
            ProviderEvent::PermissionRequest {
                request_id,
                tool_use_id: _,
                tool_name,
                input_json,
            } => {
                let request = RemotePermission {
                    request_id,
                    session_id: sid.0.to_string(),
                    summary: crate::chat::rich::tool_card::summary(&tool_name, &input_json),
                    tool_name,
                };
                l.pending.push(request.clone());
                self.dirty = true;
                self.event_for(sid, |member_id| RemoteDelta::PermissionRequested {
                    member_id,
                    request,
                })
            }
            ProviderEvent::TurnComplete { .. } => {
                l.live_text.clear();
                l.live_thinking = None;
                l.computer_calls.clear();
                self.skip.retain(|(s, _)| *s != sid.0);
                self.dirty = true;
                self.event_for(sid, |member_id| RemoteDelta::TurnComplete { member_id })
            }
            ProviderEvent::Error(message) => {
                self.event_for(sid, |member_id| RemoteDelta::Error { member_id, message })
            }
            // Started, Status, Quota (never sent), ToolInputDelta, Subagent and Exited stay on
            // the desktop.
            _ => Vec::new(),
        }
    }
}

fn create_failed(request_id: String, error: &str) -> HostMsg {
    HostMsg::CreateFailed {
        request_id,
        error: error.into(),
    }
}

fn error_event(id: &str, kind: SessionKind, member_id: Option<String>, message: &str) -> HostMsg {
    HostMsg::SessionEvent {
        id: id.into(),
        kind,
        event: RemoteDelta::Error {
            member_id,
            message: message.into(),
        },
    }
}

#[cfg(test)]
mod tests {
    fn big_message(i: usize, payload: usize) -> RemoteMessage {
        RemoteMessage {
            id: format!("m{i}"),
            seq: i as i64,
            role: RemoteRole::ToolCall,
            text: "t".repeat(1000),
            thinking: Some("h".repeat(payload / 2)),
            tool_name: Some("Bash".into()),
            tool_use_id: None,
            tool_payload: Some("p".repeat(payload)),
            is_error: false,
            created_at: 1,
            sender_handle: None,
        }
    }

    #[test]
    fn fit_counts_tool_payloads_and_thinking() {
        // Text alone is tiny; the payloads are what blow a frame.
        let mut messages: Vec<_> = (0..40).map(|i| big_message(i, 200 * 1024)).collect();
        fit_within(&mut messages, SNAPSHOT_BYTES);
        let size: usize = messages.iter().map(weight).sum();
        assert!(size <= SNAPSHOT_BYTES, "{size}");
        assert!(messages.len() < 40);
        assert_eq!(messages.last().map(|m| m.id.as_str()), Some("m39"));
    }

    #[test]
    fn one_oversize_message_is_cut_to_fit() {
        let mut messages = vec![big_message(0, 8 * 1024 * 1024)];
        fit_within(&mut messages, SNAPSHOT_BYTES);
        assert_eq!(messages.len(), 1);
        assert!(weight(&messages[0]) <= SNAPSHOT_BYTES);
    }

    #[test]
    fn a_large_team_snapshot_stays_under_one_frame() {
        let team_msg = |i: usize| RemoteTeamMessage {
            id: format!("t{i}"),
            seq: i as i64,
            sender_handle: None,
            targets: vec![],
            text: "x".repeat(20_000),
            created_at: 1,
        };
        let mut team: Vec<_> = (0..300).map(team_msg).collect();
        // Eight members, each alone large enough to fill a frame.
        let mut threads: Vec<Vec<RemoteMessage>> = (0..8)
            .map(|_| (0..60).map(|i| big_message(i, 150 * 1024)).collect())
            .collect();
        let mut refs: Vec<&mut Vec<RemoteMessage>> = threads.iter_mut().collect();
        fit_multi(&mut team, &mut refs, SNAPSHOT_BYTES);
        let total: usize = team.iter().map(team_weight).sum::<usize>()
            + threads.iter().flatten().map(weight).sum::<usize>();
        assert!(total <= SNAPSHOT_BYTES, "{total}");
        let msg = HostMsg::SessionSnapshot {
            id: "m".into(),
            kind: SessionKind::Multi,
            messages: Vec::new(),
            live_text: None,
            live_thinking: None,
            pending_permissions: Vec::new(),
            team_messages: team,
            member_snapshots: threads
                .into_iter()
                .enumerate()
                .map(|(i, messages)| RemoteMemberSnapshot {
                    session_id: i.to_string(),
                    handle: format!("a{i}"),
                    status: RemoteStatus::Idle,
                    messages,
                    live_text: None,
                    live_thinking: None,
                    pending_permissions: Vec::new(),
                    has_older: false,
                })
                .collect(),
            broadcast_paused: None,
            has_older: false,
            team_has_older: false,
        };
        let bytes = serde_json::to_vec(&msg).unwrap().len();
        assert!(bytes < MAX_FRAME_SIZE, "{bytes}");
    }

    #[test]
    fn within_frame_halves_the_budget_when_escaping_inflates_the_json() {
        // Control characters serialize to six bytes each, far past the byte count budgeted.
        let full: Vec<RemoteMessage> = (0..20)
            .map(|i| {
                let mut m = big_message(i, 0);
                m.text = "\u{1}".repeat(400 * 1024);
                m
            })
            .collect();
        let msg = within_frame(|budget| {
            let mut messages = full.clone();
            fit_within(&mut messages, budget);
            HostMsg::SessionSnapshot {
                id: "s".into(),
                kind: SessionKind::Single,
                messages,
                live_text: None,
                live_thinking: None,
                pending_permissions: Vec::new(),
                team_messages: Vec::new(),
                member_snapshots: Vec::new(),
                broadcast_paused: None,
                has_older: false,
                team_has_older: false,
            }
        });
        assert!(serde_json::to_vec(&msg).unwrap().len() < MAX_FRAME_SIZE);
    }

    use super::*;

    fn relay() -> (Relay, SessionId, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("dir");
        let db = dir.path().join("xade.db");
        let writer = xade_store::StoreWriter::spawn(&db).expect("writer");
        let reader = StoreReader::open(&db).expect("reader");
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut relay = Relay::new(
            Deps {
                reader,
                writer,
                cmd_tx,
            },
            Seed::default(),
            tokio::sync::watch::channel(super::super::Launch::default()).1,
        );
        let sid = SessionId(Uuid::new_v4());
        relay.live.insert(sid, Live::new(SessionStatus::Idle));
        relay.subscribed = Some((sid.0, SessionKind::Single));
        (relay, sid, dir)
    }

    fn added(frames: Vec<HostMsg>) -> Vec<RemoteMessage> {
        frames
            .into_iter()
            .filter_map(|f| match f {
                HostMsg::SessionEvent {
                    event: RemoteDelta::MessageAdded { message, .. },
                    ..
                } => Some(message),
                _ => None,
            })
            .collect()
    }

    fn provider(r: &mut Relay, sid: SessionId, p: ProviderEvent) -> Vec<RemoteMessage> {
        added(r.on_event(AppEvent {
            session_id: Some(sid),
            kind: AppEventKind::Provider(p, time::OffsetDateTime::now_utc()),
        }))
    }

    #[test]
    fn live_computer_calls_never_carry_typed_text() {
        let (mut r, sid, _dir) = relay();
        let sent = provider(
            &mut r,
            sid,
            ProviderEvent::ToolUse {
                tool_use_id: "t1".into(),
                name: "mcp__computer__computer".into(),
                input_json: r#"{"action":"type","text":"hunter2"}"#.into(),
            },
        );
        let payload = sent[0].tool_payload.clone().unwrap_or_default();
        assert!(!payload.contains("hunter2"), "{payload}");
        assert!(payload.contains("[typed 7 chars]"), "{payload}");
        // A CLI that does not name the server is told apart by the input's shape.
        let sent = provider(
            &mut r,
            sid,
            ProviderEvent::ToolUse {
                tool_use_id: "t2".into(),
                name: "ui".into(),
                input_json: r#"{"action":"type","text":"s3cret"}"#.into(),
            },
        );
        assert!(!sent[0]
            .tool_payload
            .clone()
            .unwrap_or_default()
            .contains("s3cret"));
        // Other tools pass through untouched.
        let sent = provider(
            &mut r,
            sid,
            ProviderEvent::ToolUse {
                tool_use_id: "t3".into(),
                name: "bash".into(),
                input_json: r#"{"command":"ls"}"#.into(),
            },
        );
        assert_eq!(sent[0].tool_payload.as_deref(), Some(r#"{"command":"ls"}"#));
    }

    #[test]
    fn live_screenshots_are_cut_from_results() {
        let (mut r, sid, _dir) = relay();
        let data = "A".repeat(4000);
        provider(
            &mut r,
            sid,
            ProviderEvent::ToolUse {
                tool_use_id: "t1".into(),
                name: "mcp__computer__computer".into(),
                input_json: r#"{"action":"screenshot"}"#.into(),
            },
        );
        let sent = provider(
            &mut r,
            sid,
            ProviderEvent::ToolResult {
                tool_use_id: "t1".into(),
                output: format!("[screenshot 10x10] {data}"),
                is_error: false,
                structured_json: Some(r#"{"image/png":"AAAA"}"#.into()),
            },
        );
        assert!(!sent[0].text.contains(&data));
        assert!(sent[0].tool_payload.is_none());
        // A result that holds a screenshot is cut whatever its call was named.
        let sent = provider(
            &mut r,
            sid,
            ProviderEvent::ToolResult {
                tool_use_id: "other".into(),
                output: "ok".into(),
                is_error: false,
                structured_json: Some(r#"{"type":"image/png","data":"AAAA"}"#.into()),
            },
        );
        assert!(sent[0].tool_payload.is_none());
        // A plain result keeps its payload.
        let sent = provider(
            &mut r,
            sid,
            ProviderEvent::ToolResult {
                tool_use_id: "plain".into(),
                output: "fine".into(),
                is_error: false,
                structured_json: Some(r#"{"k":1}"#.into()),
            },
        );
        assert_eq!(sent[0].tool_payload.as_deref(), Some(r#"{"k":1}"#));
    }

    #[test]
    fn a_repeated_reply_after_an_idle_snapshot_is_not_dropped() {
        let (mut r, sid, _dir) = relay();
        // The snapshot's tail held "Done." and nothing echoes it: the session was idle.
        r.skip.insert((
            sid.0,
            key(&live_message(
                RemoteRole::Assistant,
                "Done.".into(),
                time::OffsetDateTime::now_utc(),
            )),
        ));
        let sent = provider(
            &mut r,
            sid,
            ProviderEvent::TurnComplete {
                usage: Default::default(),
                is_error: false,
                interrupted: false,
            },
        );
        assert!(sent.is_empty());
        let sent = provider(
            &mut r,
            sid,
            ProviderEvent::AssistantText {
                text: "Done.".into(),
            },
        );
        assert_eq!(sent.len(), 1, "the new reply must reach the phone");
    }

    #[test]
    fn a_new_prompt_clears_stale_keys_and_a_known_echo_is_still_skipped() {
        let (mut r, sid, _dir) = relay();
        let tool = live_message(
            RemoteRole::Assistant,
            "Done.".into(),
            time::OffsetDateTime::now_utc(),
        );
        r.skip.insert((sid.0, key(&tool)));
        // The echo of a message the snapshot held is skipped once.
        assert!(added(r.message_event(sid, tool.clone())).is_empty());
        assert_eq!(added(r.message_event(sid, tool.clone())).len(), 1);
        // A prompt the snapshot did not hold ends the stale keys.
        r.skip.insert((sid.0, key(&tool)));
        let mut user = live_message(
            RemoteRole::User,
            "next".into(),
            time::OffsetDateTime::now_utc(),
        );
        user.id = Uuid::new_v4().to_string();
        assert_eq!(added(r.message_event(sid, user)).len(), 1);
        assert_eq!(added(r.message_event(sid, tool)).len(), 1);
    }

    // ---- new sessions from the phone ----

    struct Launching {
        relay: Relay,
        cmds: tokio::sync::mpsc::UnboundedReceiver<ManagerCmd>,
        ws: WorkspaceId,
        team: TeamId,
        _launch: tokio::sync::watch::Sender<super::super::Launch>,
        _dir: tempfile::TempDir,
    }

    /// A relay whose launch offers one open workspace, Claude, and a two-member Claude team.
    fn launching() -> Launching {
        let dir = tempfile::tempdir().expect("dir");
        let db = dir.path().join("xade.db");
        let writer = xade_store::StoreWriter::spawn(&db).expect("writer");
        let reader = StoreReader::open(&db).expect("reader");
        let (cmd_tx, cmds) = tokio::sync::mpsc::unbounded_channel();
        let ws = WorkspaceId::new();
        let member = |model: &str| xade_core::SavedTeamMember {
            provider_id: ProviderId::Claude,
            model_id: model.into(),
            effort: xade_core::Effort::High,
            name: String::new(),
            lead: false,
        };
        let team = xade_core::SavedTeam {
            id: TeamId::new(),
            name: "pair".into(),
            members: vec![member("opus"), member("sonnet")],
        };
        let launch = super::super::Launch {
            workspaces: vec![xade_core::Workspace {
                id: ws,
                root_path: dir.path().to_path_buf(),
                display_name: "repo".into(),
                last_opened_at: time::OffsetDateTime::now_utc(),
                is_open: true,
            }],
            providers: vec![std::sync::Arc::new(xade_claude::ClaudeProvider::new())],
            teams: vec![team.clone()],
        };
        let (tx, rx) = tokio::sync::watch::channel(launch);
        let relay = Relay::new(
            Deps {
                reader,
                writer,
                cmd_tx,
            },
            Seed::default(),
            rx,
        );
        Launching {
            relay,
            cmds,
            ws,
            team: team.id,
            _launch: tx,
            _dir: dir,
        }
    }

    fn created_session(ws: WorkspaceId, provider: ProviderId) -> Session {
        let now = time::OffsetDateTime::now_utc();
        Session {
            id: SessionId::new(),
            workspace_id: ws,
            provider_id: provider,
            provider_session_id: None,
            origin: xade_core::SessionOrigin::Xade,
            title: String::new(),
            preview_snippet: String::new(),
            model_id: "opus".into(),
            effort: xade_core::Effort::Default,
            sent_model_id: String::new(),
            sent_effort: xade_core::Effort::Default,
            auto_mode: false,
            checks_enabled: true,
            checks_announced: true,
            instructed_session: None,
            usage: xade_core::UsageTotals::default(),
            created_at: now,
            updated_at: now,
            multi_session_id: None,
            agent_handle: None,
            schedule_status: None,
            archived: false,
        }
    }

    fn event(kind: AppEventKind) -> AppEvent {
        AppEvent {
            session_id: None,
            kind,
        }
    }

    #[test]
    fn launchers_offer_open_workspaces_ready_clis_and_team_handles() {
        let l = launching();
        let HostMsg::Launchers {
            workspaces,
            providers,
            teams,
        } = l.relay.launchers()
        else {
            panic!("not launchers");
        };
        assert_eq!(workspaces.len(), 1);
        assert_eq!(workspaces[0].id, l.ws.0.to_string());
        assert_eq!(providers[0].id, ProviderId::Claude);
        assert_eq!(teams[0].name, "pair");
        assert_eq!(teams[0].handles.len(), 2);
    }

    #[tokio::test]
    async fn a_phone_session_starts_and_answers_with_its_id() {
        let mut l = launching();
        let out = l
            .relay
            .on_client(ClientMsg::NewSession {
                request_id: "r1".into(),
                workspace_id: l.ws.0.to_string(),
                provider: ProviderId::Claude,
                model: None,
            })
            .await;
        assert!(out.is_empty());
        match l.cmds.try_recv().expect("create") {
            ManagerCmd::Create {
                workspace_id,
                provider,
                ..
            } => {
                assert_eq!(workspace_id, l.ws);
                assert_eq!(provider, ProviderId::Claude);
            }
            _ => panic!("not a create"),
        }
        // A scheduled run in the same workspace is not the answer either.
        let mut scheduled = created_session(l.ws, ProviderId::Claude);
        scheduled.schedule_status = Some(xade_core::ScheduleStatus::Running);
        let out = l
            .relay
            .on_event(event(AppEventKind::SessionCreated(scheduled)));
        assert!(out.is_empty());
        assert_eq!(l.relay.creating.len(), 1);
        // A session somewhere else is not the answer.
        let other = created_session(WorkspaceId::new(), ProviderId::Claude);
        let out = l.relay.on_event(event(AppEventKind::SessionCreated(other)));
        assert!(out.is_empty());
        let mine = created_session(l.ws, ProviderId::Claude);
        let id = mine.id;
        let out = l.relay.on_event(event(AppEventKind::SessionCreated(mine)));
        assert_eq!(
            out,
            vec![HostMsg::Created {
                request_id: "r1".into(),
                id: id.0.to_string(),
                kind: SessionKind::Single,
            }]
        );
        assert!(l.relay.creating.is_empty());
    }

    #[tokio::test]
    async fn a_phone_team_starts_from_its_saved_roster() {
        let mut l = launching();
        let out = l
            .relay
            .on_client(ClientMsg::NewMulti {
                request_id: "r2".into(),
                workspace_id: l.ws.0.to_string(),
                team_id: l.team.0.to_string(),
            })
            .await;
        assert!(out.is_empty());
        match l.cmds.try_recv().expect("create multi") {
            ManagerCmd::CreateMulti {
                workspace_id,
                members,
                team_id,
                ..
            } => {
                assert_eq!(workspace_id, l.ws);
                assert_eq!(team_id, Some(l.team));
                let models: Vec<_> = members.iter().map(|m| m.model_id.as_str()).collect();
                assert_eq!(models, ["opus", "sonnet"]);
                assert!(members.iter().all(|m| m.effort == xade_core::Effort::High));
            }
            _ => panic!("not a multi create"),
        }
        let now = time::OffsetDateTime::now_utc();
        let multi = xade_core::MultiSession {
            id: MultiSessionId(Uuid::new_v4()),
            workspace_id: l.ws,
            title: String::new(),
            preview_snippet: String::new(),
            created_at: now,
            updated_at: now,
            team_id: Some(l.team),
            archived: false,
        };
        let mid = multi.id;
        let out = l.relay.on_event(event(AppEventKind::MultiCreated {
            multi,
            members: Vec::new(),
        }));
        assert_eq!(
            out,
            vec![HostMsg::Created {
                request_id: "r2".into(),
                id: mid.0.to_string(),
                kind: SessionKind::Multi,
            }]
        );
    }

    #[tokio::test]
    async fn unknown_targets_fail_at_once_and_nothing_starts() {
        let mut l = launching();
        let failed = |out: Vec<HostMsg>| matches!(out.as_slice(), [HostMsg::CreateFailed { request_id, .. }] if request_id == "x");
        let ws = l.ws.0.to_string();
        let asks = [
            ClientMsg::NewSession {
                request_id: "x".into(),
                workspace_id: Uuid::new_v4().to_string(),
                provider: ProviderId::Claude,
                model: None,
            },
            ClientMsg::NewSession {
                request_id: "x".into(),
                workspace_id: ws.clone(),
                provider: ProviderId::Codex,
                model: None,
            },
            ClientMsg::NewMulti {
                request_id: "x".into(),
                workspace_id: ws.clone(),
                team_id: Uuid::new_v4().to_string(),
            },
            ClientMsg::NewMulti {
                request_id: "x".into(),
                workspace_id: "not-a-uuid".into(),
                team_id: l.team.0.to_string(),
            },
        ];
        for ask in asks {
            assert!(failed(l.relay.on_client(ask).await));
        }
        assert!(l.cmds.try_recv().is_err());
        assert!(l.relay.creating.is_empty());
    }

    #[tokio::test]
    async fn a_request_nothing_answers_fails_after_the_timeout() {
        let mut l = launching();
        let _ = l
            .relay
            .on_client(ClientMsg::NewSession {
                request_id: "late".into(),
                workspace_id: l.ws.0.to_string(),
                provider: ProviderId::Claude,
                model: None,
            })
            .await;
        assert!(l.relay.expire_creates().is_empty());
        l.relay.creating[0].until = Instant::now();
        assert!(matches!(
            l.relay.expire_creates().as_slice(),
            [HostMsg::CreateFailed { request_id, .. }] if request_id == "late"
        ));
        assert!(l.relay.creating.is_empty());
    }

    #[tokio::test]
    async fn a_new_session_not_stored_yet_opens_empty() {
        let mut l = launching();
        let fresh = created_session(l.ws, ProviderId::Claude);
        let id = fresh.id.0.to_string();
        let _ = l.relay.on_event(event(AppEventKind::SessionCreated(fresh)));
        let out = l
            .relay
            .on_client(ClientMsg::Subscribe {
                id: id.clone(),
                kind: SessionKind::Single,
            })
            .await;
        assert!(matches!(
            out.as_slice(),
            [HostMsg::SessionSnapshot { id: got, messages, .. }] if *got == id && messages.is_empty()
        ));
        // A session that is neither stored nor open is still unknown.
        let out = l
            .relay
            .on_client(ClientMsg::Subscribe {
                id: Uuid::new_v4().to_string(),
                kind: SessionKind::Single,
            })
            .await;
        assert!(matches!(out.as_slice(), [HostMsg::SessionEvent { .. }]));
    }

    #[tokio::test]
    async fn a_phone_session_starts_on_the_model_picked_and_refuses_unknown_ones() {
        use xade_core::AgentProvider;
        let mut l = launching();
        let model = xade_claude::ClaudeProvider::new().models()[0].id.clone();
        let ask = |model: &str| ClientMsg::NewSession {
            request_id: "m".into(),
            workspace_id: l.ws.0.to_string(),
            provider: ProviderId::Claude,
            model: Some(model.into()),
        };
        let (good, bad) = (ask(&model), ask("no-such-model"));
        assert!(l.relay.on_client(good).await.is_empty());
        match l.cmds.try_recv().expect("create") {
            ManagerCmd::Create { model_id, .. } => assert_eq!(model_id, model),
            _ => panic!("not a create"),
        }
        assert!(matches!(
            l.relay.on_client(bad).await.as_slice(),
            [HostMsg::CreateFailed { .. }]
        ));
        assert!(l.cmds.try_recv().is_err());
    }

    #[tokio::test]
    async fn the_phone_closes_a_session_and_a_team_on_the_desktop() {
        let mut l = launching();
        let (sid, mid) = (Uuid::new_v4(), Uuid::new_v4());
        l.relay.subscribed = Some((sid, SessionKind::Single));
        let close = |id: Uuid, kind| ClientMsg::Close {
            id: id.to_string(),
            kind,
        };
        assert!(l
            .relay
            .on_client(close(sid, SessionKind::Single))
            .await
            .is_empty());
        assert!(matches!(
            l.cmds.try_recv(),
            Ok(ManagerCmd::Close { session_id }) if session_id.0 == sid
        ));
        assert!(l.relay.subscribed.is_none());
        assert!(l
            .relay
            .on_client(close(mid, SessionKind::Multi))
            .await
            .is_empty());
        assert!(matches!(
            l.cmds.try_recv(),
            Ok(ManagerCmd::CloseMulti { multi_id }) if multi_id.0 == mid
        ));
    }

    #[test]
    fn phone_shows_checks_as_a_plain_list() {
        let m = Message {
            id: Uuid::new_v4(),
            session_id: SessionId::new(),
            seq: 1,
            role: Role::Assistant,
            content_text: "Done.\n\n```checks\nfail | e2e | Opens a session | npm run e2e\n```"
                .into(),
            thinking_text: None,
            tool_name: None,
            tool_use_id: None,
            tool_payload_json: None,
            is_error: false,
            created_at: time::OffsetDateTime::now_utc(),
            provider_id: None,
            sender_handle: None,
        };
        let wire = remote_message(&m);
        assert_eq!(wire.text, "Done.\n\nFailed: e2e, Opens a session");
        let live = live_message(
            RemoteRole::Assistant,
            m.content_text.clone(),
            time::OffsetDateTime::now_utc(),
        );
        assert_eq!(live.text, wire.text);
    }

    #[test]
    fn a_page_is_the_newest_before_its_cursor_and_keeps_a_result_with_its_call() {
        let mut items: Vec<RemoteMessage> = (1..=120).map(|i| big_message(i, 0)).collect();
        let (page, older) = message_page(&items, None);
        assert_eq!((page.len(), page[0].seq, older), (PAGE, 71, true));
        let (page, older) = message_page(&items, Some(71));
        assert_eq!(
            (
                page.first().map(|m| m.seq),
                page.last().map(|m| m.seq),
                older
            ),
            (Some(21), Some(70), true)
        );
        let (page, older) = message_page(&items, Some(21));
        assert_eq!((page.len(), older), (20, false));
        // A page that would open on a result starts at its call instead.
        items[70].role = RemoteRole::ToolResult;
        let (page, _) = message_page(&items, None);
        assert_eq!(page[0].seq, 70);
    }

    #[tokio::test]
    async fn a_long_session_opens_on_its_newest_page_and_pages_back() {
        let mut l = launching();
        let ws = xade_core::Workspace {
            id: l.ws,
            root_path: l._dir.path().to_path_buf(),
            display_name: "repo".into(),
            last_opened_at: time::OffsetDateTime::now_utc(),
            is_open: true,
        };
        let session = created_session(l.ws, ProviderId::Claude);
        let sid = session.id;
        let messages = (1..=120)
            .map(|i| Message {
                id: Uuid::new_v4(),
                session_id: sid,
                seq: i,
                role: Role::User,
                content_text: format!("m{i}"),
                thinking_text: None,
                tool_name: None,
                tool_use_id: None,
                tool_payload_json: None,
                is_error: false,
                created_at: time::OffsetDateTime::now_utc(),
                provider_id: None,
                sender_handle: None,
            })
            .collect();
        let writer = l.relay.deps.writer.clone();
        writer
            .send(xade_store::WriteOp::UpsertWorkspace(ws))
            .unwrap();
        writer
            .send(xade_store::WriteOp::InsertSessionWithMessages { session, messages })
            .unwrap();
        let id = sid.0.to_string();
        let out = l
            .relay
            .on_client(ClientMsg::Subscribe {
                id: id.clone(),
                kind: SessionKind::Single,
            })
            .await;
        let [HostMsg::SessionSnapshot {
            messages,
            has_older,
            ..
        }] = out.as_slice()
        else {
            panic!("no snapshot: {out:?}");
        };
        assert_eq!(
            (messages.len(), messages[0].seq, *has_older),
            (PAGE, 71, true)
        );
        let mut before = 71;
        let mut seen = PAGE;
        loop {
            let out = l
                .relay
                .on_client(ClientMsg::LoadOlder {
                    id: id.clone(),
                    kind: SessionKind::Single,
                    cursors: vec![OlderCursor {
                        thread: None,
                        before_seq: before,
                    }],
                })
                .await;
            let [HostMsg::Older { pages, .. }] = out.as_slice() else {
                panic!("no page: {out:?}");
            };
            let page = &pages[0];
            seen += page.messages.len();
            before = page.messages[0].seq;
            if !page.has_older {
                break;
            }
        }
        assert_eq!((seen, before), (120, 1));
    }

    #[tokio::test]
    async fn hello_tells_the_phone_whether_voice_works_and_recordings_reach_the_worker() {
        use crate::remote::voice::{Dictations, VoiceLink, VoiceState};
        use crate::voice::{FakeTranscriber, VoiceWorker};
        use base64::Engine;

        let l = launching();
        // A desktop with no voice input wired in is not ready, and refuses a recording.
        let mut relay = l.relay;
        assert!(matches!(
            relay.hello(None),
            HostMsg::Hello {
                voice_ready: Some(false),
                ..
            }
        ));
        let one = |relay_job: &str| ClientMsg::Transcribe {
            job_id: relay_job.into(),
            index: 0,
            total: 1,
            data: "AA==".into(),
        };
        assert!(matches!(
            relay.on_client(one("j")).await.as_slice(),
            [HostMsg::TranscribeFailed { error, .. }] if error == "not_ready"
        ));

        let worker = std::sync::Arc::new(VoiceWorker::new(std::sync::Arc::new(
            FakeTranscriber::new(Ok("spoken".into())),
        )));
        let (_tx, state) = tokio::sync::watch::channel(VoiceState {
            ready: true,
            lang: None,
        });
        let (replies, mut done) = tokio::sync::mpsc::unbounded_channel();
        let link = VoiceLink { worker, state };
        let mut relay = relay.with_voice(Dictations::new(link, replies));
        assert!(matches!(
            relay.hello(None),
            HostMsg::Hello {
                voice_ready: Some(true),
                ..
            }
        ));
        // Not a WAV file: refused before the worker; a real one is answered by job.
        assert!(matches!(
            relay.on_client(one("bad")).await.as_slice(),
            [HostMsg::TranscribeFailed { error, .. }] if error == "invalid_audio"
        ));
        let wav = crate::voice::wav::encode_wav(&vec![5000i16; 1600]);
        let data = base64::engine::general_purpose::STANDARD.encode(wav);
        let sent = ClientMsg::Transcribe {
            job_id: "ok".into(),
            index: 0,
            total: 1,
            data,
        };
        assert!(relay.on_client(sent).await.is_empty());
        let answer = tokio::time::timeout(Duration::from_secs(5), done.recv())
            .await
            .expect("answer in time");
        assert_eq!(
            answer,
            Some(HostMsg::Transcribed {
                job_id: "ok".into(),
                text: "spoken".into()
            })
        );
        relay
            .on_client(ClientMsg::CancelTranscribe {
                job_id: "ok".into(),
            })
            .await;
    }
}
