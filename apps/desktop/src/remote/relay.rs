//! Translates between the app's events and commands and the Remote Relay wire protocol.
//! Pure state plus `async` store reads: it returns the frames to send and never touches the
//! network, so the pairing task owns the connection.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use uuid::Uuid;
use xade_core::computer::{holds_screenshot, is_computer_call, stored_input, stored_output};
use xade_core::{
    Delivery, Message, MultiSessionId, ProviderEvent, ProviderId, Role, Session, SessionId,
    SessionStatus, TeamId, TeamMessage, TeamMessageKind, WorkspaceId,
};
use xade_remote::{
    ClientMsg, HostMsg, OlderCursor, OlderPage, RemoteCard, RemoteCardCheck, RemoteCardFile,
    RemoteCheckStatus, RemoteDelta, RemoteMemberSnapshot, RemoteMemberSummary, RemoteMessage,
    RemoteOwner, RemotePermission, RemoteRole, RemoteSessionSummary, RemoteStatus,
    RemoteTeamMessage, SessionKind, MAX_FRAME_SIZE, PROTOCOL_VERSION,
};
use xade_runtime::write_ledger::Owner;
use xade_runtime::{AppEvent, AppEventKind, ManagerCmd};
use xade_store::{SessionCard, StoreReader, WriterHandle};

use crate::chat::canvas::SnapshotPixels;
use crate::chat::changes_summary::{self, FileChange};
use crate::chat::conversation::{
    card_kind, final_card_kinds, finished_turns, tree_in_turn, TurnCardKind,
};
use crate::chat::media::MediaKey;
use crate::chat::result_card::ResultCardCache;
use crate::chat::rewind_store::RewindStore;
use crate::chat::turn_files::TurnChanges;
use crate::workspace::changes_review::risk::is_docs_path;
use xade_proof::CheckStatus;

use super::image::{ImageDelivery, ImageMap, ImageService};
use super::{millis, StaleTimes};

/// Most recent messages a snapshot carries.
const SNAPSHOT_MESSAGES: usize = 300;
/// Most files one remote card carries; the rest are counted in `files_more`.
const CARD_FILES: usize = 50;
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
    pub workspace_id: WorkspaceId,
    pub status: SessionStatus,
    pub auto_mode: bool,
    pub provider: ProviderId,
    pub pending: Option<RemotePermission>,
    /// Tool calls whose background command has not ended.
    pub running_checks: HashSet<String>,
}

pub struct SeedMulti {
    pub id: MultiSessionId,
    pub workspace_id: WorkspaceId,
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
    pub rewind: Arc<RewindStore>,
    pub snapshots: SnapshotPixels,
}

struct Live {
    status: SessionStatus,
    auto_mode: bool,
    provider: Option<ProviderId>,
    /// The workspace whose folder relative image paths resolve against.
    workspace_id: Option<WorkspaceId>,
    live_text: String,
    live_thinking: Option<u32>,
    pending: Vec<RemotePermission>,
    /// The team and handle of a multi-session member.
    member_of: Option<(MultiSessionId, String)>,
    /// Calls of the `computer` tool in flight: their results hold screenshots.
    computer_calls: HashSet<String>,
    /// Tool calls whose background command has not ended.
    running_checks: HashSet<String>,
    /// The provider started a turn on its own; its first assistant/tool message starts a card turn.
    pending_turn_start: bool,
}

impl Live {
    fn new(status: SessionStatus) -> Self {
        Self {
            status,
            auto_mode: false,
            provider: None,
            workspace_id: None,
            live_text: String::new(),
            live_thinking: None,
            pending: Vec::new(),
            member_of: None,
            computer_calls: HashSet::new(),
            running_checks: HashSet::new(),
            pending_turn_start: false,
        }
    }

    /// Whether the last stored turn is still running for card planning: once a provider-started
    /// turn is pending its first message, the previous turn is already finished.
    fn planning_busy(&self) -> bool {
        !self.pending_turn_start
            && matches!(
                self.status,
                SessionStatus::Streaming | SessionStatus::NeedsApproval
            )
    }
}

#[derive(Default)]
struct MultiLive {
    members: Vec<SessionId>,
    workspace_id: Option<WorkspaceId>,
    paused: Option<u32>,
}

pub struct Relay {
    deps: Deps,
    live: HashMap<SessionId, Live>,
    multis: HashMap<MultiSessionId, MultiLive>,
    subscribed: Option<(Uuid, SessionKind)>,
    /// The subscribed session's card folder and last stale-before value sent, for change deltas.
    subscribed_stale: Option<(PathBuf, i64, i64)>,
    /// Keys of messages the last snapshot already holds, by session, so their live echo is not
    /// sent twice. A session's keys go when its turn ends or a new prompt starts one.
    skip: HashSet<(Uuid, String)>,
    /// Tool calls that ended since [`Relay::refresh_checks`] last sent their cards.
    ended_checks: HashMap<SessionId, HashSet<String>>,
    dirty: bool,
    uploads: super::upload::Uploads,
    launch: tokio::sync::watch::Receiver<super::Launch>,
    /// Start and last-edit times that make checks out of date.
    stale: tokio::sync::watch::Receiver<StaleTimes>,
    /// New sessions the phone asked for, oldest first; matched to the next one created alike.
    creating: Vec<Creating>,
    /// The phone's recordings on their way to text.
    voice: super::voice::Dictations,
    /// Opaque image ids of the subscribed session; cleared with the subscription.
    images: Arc<Mutex<ImageMap>>,
    /// One-at-a-time picture loader with a bounded queue.
    image_service: ImageService,
    /// Receives finished pictures for the link's select loop; taken by the session run.
    image_rx: Option<tokio::sync::mpsc::UnboundedReceiver<ImageDelivery>>,
    /// Workspace roots learned from the launch watch and store.
    known_roots: HashMap<WorkspaceId, PathBuf>,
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

/// The assistant text a message carries: plain checks list for the fallback, and the body with
/// the checks block removed when it differs.
fn checks_text(text: &str) -> (String, Option<String>) {
    let plain = xade_core::checks::plain_text(text);
    let stripped = xade_core::checks::strip_checks(text);
    let body = (stripped != plain).then_some(stripped);
    (plain, body)
}

/// Rewrites every Markdown image and top-level `svg` fence to an opaque `xade-image:` URL.
/// Uses the Markdown parser, so code samples stay as they are.
fn rewrite_markdown_images(text: &str, cwd: &Path, images: &mut ImageMap) -> String {
    if !text.contains("![") && !text.contains("```") && !text.contains("~~~") {
        return text.to_string();
    }
    struct PendingImage {
        start: usize,
        end: usize,
        dest: String,
        alt: String,
    }
    struct Replacement {
        range: Range<usize>,
        text: String,
    }
    let escape = |s: &str| {
        s.replace('\\', "\\\\")
            .replace('[', "\\[")
            .replace(']', "\\]")
            .replace(['\n', '\r'], " ")
    };
    let opts = pulldown_cmark::Options::ENABLE_TABLES
        | pulldown_cmark::Options::ENABLE_STRIKETHROUGH
        | pulldown_cmark::Options::ENABLE_TASKLISTS;
    let mut depth = 0usize;
    let mut pending_image: Option<PendingImage> = None;
    let mut pending_svg: Option<(String, String)> = None;
    let mut replacements = Vec::new();
    for (event, range) in pulldown_cmark::Parser::new_ext(text, opts).into_offset_iter() {
        match event {
            pulldown_cmark::Event::Start(tag) => {
                match &tag {
                    pulldown_cmark::Tag::Image { dest_url, .. } => {
                        pending_image = Some(PendingImage {
                            start: range.start,
                            end: range.end,
                            dest: dest_url.to_string(),
                            alt: String::new(),
                        });
                    }
                    pulldown_cmark::Tag::CodeBlock(pulldown_cmark::CodeBlockKind::Fenced(info))
                        if depth == 0 =>
                    {
                        let info = info.as_ref().trim();
                        let (lang, rest) =
                            info.split_once(char::is_whitespace).unwrap_or((info, ""));
                        if lang.eq_ignore_ascii_case("svg") {
                            let title = if rest.trim().is_empty() {
                                "SVG".to_string()
                            } else {
                                rest.trim().to_string()
                            };
                            pending_svg = Some((title, String::new()));
                        }
                    }
                    _ => {}
                }
                depth += 1;
            }
            pulldown_cmark::Event::End(tag_end) => {
                depth = depth.saturating_sub(1);
                match tag_end {
                    pulldown_cmark::TagEnd::Image => {
                        if let Some(p) = pending_image.take() {
                            let key = MediaKey::image(&p.dest, cwd);
                            let id = images.add(key, None, cwd);
                            replacements.push(Replacement {
                                range: p.start..p.end,
                                text: format!("![{}](xade-image:{id})", escape(&p.alt)),
                            });
                        }
                    }
                    pulldown_cmark::TagEnd::CodeBlock => {
                        if let Some((title, source)) = pending_svg.take() {
                            let source = source.trim().to_string();
                            if !source.is_empty() {
                                let hash = crate::chat::rich::blocks::source_hash(&source);
                                let id = images.add(MediaKey::Svg(hash), Some(source), cwd);
                                replacements.push(Replacement {
                                    range,
                                    text: format!("![{}](xade-image:{id})", escape(&title)),
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
            pulldown_cmark::Event::Text(t) => {
                if let Some(p) = pending_image.as_mut() {
                    p.alt.push_str(&t);
                } else if let Some((_, source)) = pending_svg.as_mut() {
                    source.push_str(&t);
                }
            }
            pulldown_cmark::Event::Code(t) => {
                if let Some(p) = pending_image.as_mut() {
                    p.alt.push_str(&t);
                }
            }
            pulldown_cmark::Event::SoftBreak | pulldown_cmark::Event::HardBreak => {
                if let Some(p) = pending_image.as_mut() {
                    p.alt.push(' ');
                }
            }
            _ => {}
        }
    }
    if replacements.is_empty() {
        return text.to_string();
    }
    replacements.sort_by_key(|r| r.range.start);
    let mut out = String::with_capacity(text.len());
    let mut at = 0usize;
    for r in replacements {
        if r.range.start < at || r.range.end > text.len() {
            continue;
        }
        out.push_str(&text[at..r.range.start]);
        out.push_str(&r.text);
        at = r.range.end;
    }
    out.push_str(&text[at..]);
    out
}

fn assistant_text(text: &str, cwd: &Path, images: &mut ImageMap) -> (String, Option<String>) {
    let text = xade_core::format_land_tags(text);
    let plain = xade_core::checks::plain_text(&text);
    let stripped = xade_core::checks::strip_checks(&text);
    let differs = stripped != plain;
    let plain = rewrite_markdown_images(&plain, cwd, images);
    let stripped = rewrite_markdown_images(&stripped, cwd, images);
    (plain, differs.then_some(stripped))
}

/// Drops subagent shell records from a payload sent to the phone, leaving payloads without them
/// unchanged.
fn phone_payload(payload: Option<String>) -> Option<String> {
    let payload = payload?;
    if !payload.contains(xade_core::SUBAGENT_SHELL_KEY) {
        return Some(payload);
    }
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&payload) else {
        return Some(payload);
    };
    let Some(object) = value.as_object_mut() else {
        return Some(payload);
    };
    if object.remove(xade_core::SUBAGENT_SHELL_KEY).is_none() {
        return Some(payload);
    }
    Some(value.to_string())
}

/// Wire form of a stored message, exactly as persisted, with pictures behind opaque ids.
pub fn remote_message(m: &Message, cwd: &Path, images: &mut ImageMap) -> RemoteMessage {
    let (text, body) = if m.role == Role::Assistant {
        assistant_text(&m.content_text, cwd, images)
    } else {
        (m.content_text.clone(), None)
    };
    let attached = if m.role == Role::User {
        crate::chat::rich::message::attached_images(&m.content_text)
            .into_iter()
            .filter_map(|dest| {
                let key = MediaKey::image(dest, cwd);
                (!matches!(key, MediaKey::Outside(_))).then(|| images.add(key, None, cwd))
            })
            .collect()
    } else {
        Vec::new()
    };
    RemoteMessage {
        id: m.id.to_string(),
        seq: m.seq,
        role: role(m.role),
        text,
        body,
        images: attached,
        thinking: m.thinking_text.clone(),
        tool_name: m.tool_name.clone(),
        tool_use_id: m.tool_use_id.clone(),
        tool_payload: phone_payload(m.tool_payload_json.clone()),
        is_error: m.is_error,
        created_at: m.created_at.unix_timestamp(),
        sender_handle: m.sender_handle.clone(),
        starts_turn: m.starts_turn,
    }
}

fn remote_team_message(m: &TeamMessage, cwd: &Path, images: &mut ImageMap) -> RemoteTeamMessage {
    let (sender_handle, targets) = match &m.kind {
        TeamMessageKind::User { target, .. } => (None, target.iter().cloned().collect()),
        TeamMessageKind::Broadcast {
            sender_handle,
            targets,
            ..
        } => (Some(sender_handle.clone()), targets.clone()),
    };
    let base = match m.kind {
        TeamMessageKind::Broadcast { .. } => xade_core::checks::plain_text(&m.content_text),
        TeamMessageKind::User { .. } => m.content_text.clone(),
    };
    let text = rewrite_markdown_images(&base, cwd, images);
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

/// Keys of the stored tail the snapshot holds, computed with the same rewrite live echoes get.
fn tail_keys(messages: &[Message], cwd: &Path, images: &mut ImageMap) -> HashSet<String> {
    let from = messages
        .iter()
        .rposition(|m| m.role == Role::User)
        .unwrap_or(0);
    messages[from..]
        .iter()
        .map(|m| key(&remote_message(m, cwd, images)))
        .collect()
}

fn live_message(role: RemoteRole, text: String, at: time::OffsetDateTime) -> RemoteMessage {
    let (text, body) = if role == RemoteRole::Assistant {
        checks_text(&text)
    } else {
        (text, None)
    };
    RemoteMessage {
        id: Uuid::new_v4().to_string(),
        seq: 0,
        role,
        text,
        body,
        images: Vec::new(),
        thinking: None,
        tool_name: None,
        tool_use_id: None,
        tool_payload: None,
        is_error: false,
        created_at: at.unix_timestamp(),
        sender_handle: None,
        starts_turn: false,
    }
}

fn live_assistant_message(
    text: &str,
    at: time::OffsetDateTime,
    cwd: &Path,
    images: &mut ImageMap,
) -> RemoteMessage {
    let (text, body) = assistant_text(text, cwd, images);
    RemoteMessage {
        id: Uuid::new_v4().to_string(),
        seq: 0,
        role: RemoteRole::Assistant,
        text,
        body,
        images: Vec::new(),
        thinking: None,
        tool_name: None,
        tool_use_id: None,
        tool_payload: None,
        is_error: false,
        created_at: at.unix_timestamp(),
        sender_handle: None,
        starts_turn: false,
    }
}

/// What a message adds to a frame: every text field plus a little for the JSON around them.
fn weight(m: &RemoteMessage) -> usize {
    m.text.len()
        + m.body.as_ref().map_or(0, String::len)
        + m.tool_payload.as_ref().map_or(0, String::len)
        + m.thinking.as_ref().map_or(0, String::len)
        + 256
}

fn team_weight(m: &RemoteTeamMessage) -> usize {
    m.text.len() + 256
}

fn card_weight(c: &RemoteCard) -> usize {
    let checks: usize = c
        .checks
        .iter()
        .map(|ch| ch.name.len() + ch.description.len() + 64)
        .sum();
    let files: usize = c.files.iter().map(|f| f.path.len() + 48).sum();
    checks
        + files
        + c.prompt_id.len()
        + c.picture.as_ref().map_or(0, String::len)
        + c.picture_before.as_ref().map_or(0, String::len)
        + 256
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

fn clip_message(m: &mut RemoteMessage) {
    clip(&mut m.text, SNAPSHOT_FIELD);
    if let Some(b) = m.body.as_mut() {
        clip(b, SNAPSHOT_FIELD);
    }
    if let Some(p) = m.tool_payload.as_mut() {
        clip(p, SNAPSHOT_FIELD / 4);
    }
    if let Some(t) = m.thinking.as_mut() {
        clip(t, SNAPSHOT_FIELD / 4);
    }
}

fn clip_card(card: &mut RemoteCard) {
    clip(&mut card.prompt_id, 128);
    for check in &mut card.checks {
        clip(&mut check.name, SNAPSHOT_FIELD / 4);
        clip(&mut check.description, SNAPSHOT_FIELD / 4);
    }
    for file in &mut card.files {
        clip(&mut file.path, SNAPSHOT_FIELD / 4);
    }
    if let Some(p) = card.picture.as_mut() {
        clip(p, 1024);
    }
    if let Some(p) = card.picture_before.as_mut() {
        clip(p, 1024);
    }
}

/// Drops cards whose turn ended before the oldest message still carried.
fn prune_cards(messages: &[RemoteMessage], cards: &mut Vec<RemoteCard>) {
    match messages.first() {
        Some(first) => cards.retain(|c| c.end_seq >= first.seq),
        None => cards.clear(),
    }
}

/// Keeps a thread's newest messages and cards within `budget` bytes. A single message that
/// alone is over budget has its text fields cut, so the result always fits.
fn fit_thread(messages: &mut Vec<RemoteMessage>, cards: &mut Vec<RemoteCard>, budget: usize) {
    for m in messages.iter_mut() {
        clip_message(m);
    }
    for c in cards.iter_mut() {
        clip_card(c);
    }
    if messages.len() > SNAPSHOT_MESSAGES {
        messages.drain(..messages.len() - SNAPSHOT_MESSAGES);
    }
    let total = |messages: &[RemoteMessage], cards: &[RemoteCard]| {
        messages.iter().map(weight).sum::<usize>() + cards.iter().map(card_weight).sum::<usize>()
    };
    while !messages.is_empty() && messages.len() > 1 && total(messages, cards) > budget {
        messages.remove(0);
        prune_cards(messages, cards);
    }
    prune_cards(messages, cards);
    while !cards.is_empty() && total(messages, cards) > budget {
        cards.remove(0);
    }
    if total(messages, cards) > budget {
        if let Some(m) = messages.last_mut() {
            let each = budget.saturating_sub(256) / 3;
            clip(&mut m.text, each);
            if let Some(b) = m.body.as_mut() {
                clip(b, each);
            }
            if let Some(p) = m.tool_payload.as_mut() {
                clip(p, each);
            }
            if let Some(t) = m.thinking.as_mut() {
                clip(t, each);
            }
        }
    }
}

/// Keeps a thread's newest messages within `budget` bytes (no cards).
#[cfg(test)]
fn fit_within(messages: &mut Vec<RemoteMessage>, budget: usize) {
    let mut cards = Vec::new();
    fit_thread(messages, &mut cards, budget);
}

/// Fits a team and all its members into one `budget`: a quarter for the team feed, the rest
/// shared evenly, so the whole snapshot stays under it however many members there are.
fn fit_multi(
    team: &mut Vec<RemoteTeamMessage>,
    members: &mut [(&mut Vec<RemoteMessage>, &mut Vec<RemoteCard>)],
    budget: usize,
) {
    let team_size = trim(team, budget / 4, team_weight);
    let each = budget.saturating_sub(team_size) / members.len().max(1);
    for (messages, cards) in members {
        fit_thread(messages, cards, each);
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

#[cfg(test)]
fn message_page(items: &[RemoteMessage], before: Option<i64>) -> (Vec<RemoteMessage>, bool) {
    page_of(
        items,
        before,
        |m| m.seq,
        |m| m.role == RemoteRole::ToolResult,
    )
}

fn raw_message_page(items: &[Message], before: Option<i64>) -> (Vec<Message>, bool) {
    page_of(items, before, |m| m.seq, |m| m.role == Role::ToolResult)
}

fn raw_team_page(items: &[TeamMessage], before: Option<i64>) -> (Vec<TeamMessage>, bool) {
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

fn remote_check_status(status: CheckStatus) -> RemoteCheckStatus {
    match status {
        CheckStatus::Passed => RemoteCheckStatus::Passed,
        CheckStatus::PassedReported => RemoteCheckStatus::PassedReported,
        CheckStatus::Failed => RemoteCheckStatus::Failed,
        CheckStatus::NotConfirmed => RemoteCheckStatus::NotConfirmed,
        CheckStatus::NotRun => RemoteCheckStatus::NotRun,
        CheckStatus::Ran => RemoteCheckStatus::Ran,
        CheckStatus::OutOfDate => RemoteCheckStatus::NotConfirmed,
        CheckStatus::Running => RemoteCheckStatus::Running,
        CheckStatus::Stopped => RemoteCheckStatus::Stopped,
    }
}

/// Card files relative to the session folder, at most `CARD_FILES`; the rest are counted, and
/// the added/removed totals cover every file before the cut.
fn remote_card_files(
    files: &[FileChange],
    cwd: &Path,
) -> (Vec<RemoteCardFile>, usize, usize, usize) {
    let mut out = Vec::new();
    let mut added = 0usize;
    let mut removed = 0usize;
    let mut total = 0usize;
    for f in files {
        let owner = match f.owner {
            Owner::Own => RemoteOwner::Own,
            Owner::Shared => RemoteOwner::Shared,
            Owner::Unknown => RemoteOwner::Unknown,
            Owner::Other => continue,
        };
        total += 1;
        added += f.added;
        removed += f.removed;
        if out.len() >= CARD_FILES {
            continue;
        }
        let rel = f.path.strip_prefix(cwd).unwrap_or(&f.path);
        out.push(RemoteCardFile {
            path: rel.to_string_lossy().replace('\\', "/"),
            added: f.added,
            removed: f.removed,
            owner,
        });
    }
    let more = total.saturating_sub(out.len());
    (out, more, added, removed)
}

/// The picture a card shows, following the desktop's choice for its mode.
fn card_picture(
    kind: TurnCardKind,
    data: &crate::chat::result_card::TurnResultData,
    cwd: &Path,
    images: &mut ImageMap,
) -> (Option<String>, Option<String>) {
    match kind {
        TurnCardKind::Full => {
            if let Some(ba) = data.shown_before_after() {
                return (
                    Some(images.add(ba.after.clone(), None, cwd)),
                    Some(images.add(ba.before.clone(), None, cwd)),
                );
            }
            data.shown_last_visual().map_or((None, None), |(key, _)| {
                (Some(images.add(key.clone(), None, cwd)), None)
            })
        }
        TurnCardKind::PictureOnly => {
            if let Some(ba) = data.before_after.as_ref() {
                return (
                    Some(images.add(ba.after.clone(), None, cwd)),
                    Some(images.add(ba.before.clone(), None, cwd)),
                );
            }
            data.last_visual
                .as_ref()
                .map_or((None, None), |(key, _, source)| {
                    (Some(images.add(key.clone(), source.clone(), cwd)), None)
                })
        }
        TurnCardKind::Row | TurnCardKind::Framed => (None, None),
    }
}

/// The cards for all finished turns of `messages` that get one, oldest first.
#[allow(clippy::too_many_arguments)]
fn cards_for_thread(
    session: &Session,
    messages: &[Message],
    cwd: &Path,
    changes: &HashMap<Uuid, TurnChanges>,
    busy: bool,
    images: &mut ImageMap,
    keep: Option<&HashSet<i64>>,
    running: &HashSet<String>,
) -> Vec<RemoteCard> {
    struct Fact {
        start: usize,
        end: usize,
        kind: Option<TurnCardKind>,
        reported: bool,
        files: Vec<FileChange>,
    }
    let mut result_cards = ResultCardCache::default();
    let mut facts = Vec::new();
    let mut state = xade_proof::CheckState::default();
    for (start, end) in finished_turns(messages, busy) {
        let turn = &messages[start..=end];
        let files = match tree_in_turn(turn, changes) {
            Some((_, saved)) => saved.files.iter().map(FileChange::from).collect(),
            None => changes_summary::turn_changes(turn, cwd),
        };
        let has_files = !files.is_empty();
        let code_changed = files.iter().any(|f| !is_docs_path(&f.path));
        let data = result_cards.get(turn, &mut state, cwd, session.provider_id, running, None);
        let kind = card_kind(has_files, code_changed, data, data.has_any_picture());
        facts.push(Fact {
            start,
            end,
            kind,
            reported: data.reported || data.background || data.ran_checks(),
            files,
        });
    }
    let decisions: Vec<(Option<TurnCardKind>, bool)> =
        facts.iter().map(|f| (f.kind, f.reported)).collect();
    let kinds = final_card_kinds(&decisions);
    let mut cards = Vec::new();
    for (fact, kind) in facts.into_iter().zip(kinds) {
        let Some(kind) = kind else { continue };
        let turn = &messages[fact.start..=fact.end];
        let prompt_id = messages[fact.start].id.to_string();
        let end_seq = turn.iter().map(|m| m.seq).max().unwrap_or(0);
        if keep.is_some_and(|keep| !keep.contains(&end_seq)) {
            continue;
        }
        let data = result_cards.get_cached(turn, cwd, session.provider_id, running, None);
        let show_checks = matches!(kind, TurnCardKind::Full | TurnCardKind::Row);
        let checks = if show_checks {
            data.checks
                .iter()
                .map(|row| RemoteCardCheck {
                    status: remote_check_status(row.status),
                    name: row.name.clone(),
                    description: row.description.clone(),
                    started_at: row.started_at.map(millis),
                    ended_at: row.ended_at.map(millis),
                })
                .collect()
        } else {
            Vec::new()
        };
        let checks_off = show_checks && (data.checks_off || !session.checks_enabled);
        let (files, files_more, added, removed) = remote_card_files(&fact.files, cwd);
        let (picture, picture_before) = card_picture(kind, data, cwd, images);
        cards.push(RemoteCard {
            prompt_id,
            end_seq,
            checks,
            checks_off,
            files,
            files_more,
            added,
            removed,
            picture,
            picture_before,
        });
    }
    cards
}

impl Relay {
    pub fn new(
        deps: Deps,
        seed: Seed,
        launch: tokio::sync::watch::Receiver<super::Launch>,
    ) -> Self {
        let (_, stale) = tokio::sync::watch::channel(StaleTimes::default());
        let snapshots = deps.snapshots.clone();
        let (image_tx, image_rx) = tokio::sync::mpsc::unbounded_channel();
        let image_service = ImageService::new(image_tx, snapshots);
        let mut relay = Self {
            deps,
            live: HashMap::new(),
            multis: HashMap::new(),
            subscribed: None,
            subscribed_stale: None,
            skip: HashSet::new(),
            ended_checks: HashMap::new(),
            dirty: false,
            uploads: super::upload::Uploads::new(crate::chat::attach::dir()),
            launch,
            stale,
            creating: Vec::new(),
            voice: super::voice::Dictations::off(),
            images: Arc::new(Mutex::new(ImageMap::default())),
            image_service,
            image_rx: Some(image_rx),
            known_roots: HashMap::new(),
        };
        for s in seed.singles {
            relay.seed(s, None);
        }
        for m in seed.multis {
            let mut live = MultiLive {
                workspace_id: Some(m.workspace_id),
                ..Default::default()
            };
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
        live.auto_mode = s.auto_mode;
        live.provider = Some(s.provider);
        live.workspace_id = Some(s.workspace_id);
        live.pending.extend(s.pending);
        live.running_checks = s.running_checks;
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

    /// Reads the UI thread's start and last-edit times from this watch channel.
    pub fn with_stale(mut self, stale: tokio::sync::watch::Receiver<StaleTimes>) -> Self {
        self.stale = stale;
        self
    }

    fn stale_before(&self, cwd: &Path) -> i64 {
        self.stale.borrow().before(cwd)
    }

    fn files_before(&self, cwd: &Path) -> i64 {
        self.stale.borrow().files_before(cwd)
    }

    /// The visited session's stale times changed; send the delta only when either value changed.
    pub fn on_stale_changed(&mut self) -> Vec<HostMsg> {
        let Some((sub, kind)) = self.subscribed else {
            return Vec::new();
        };
        let Some((cwd, prev, prev_files)) = self.subscribed_stale.clone() else {
            return Vec::new();
        };
        let at = self.stale_before(&cwd);
        let files = self.files_before(&cwd);
        if at == prev && files == prev_files {
            return Vec::new();
        }
        self.subscribed_stale = Some((cwd, at, files));
        vec![HostMsg::SessionEvent {
            id: sub.to_string(),
            kind,
            event: RemoteDelta::StaleBefore {
                at,
                files_before: Some(files),
            },
        }]
    }

    /// Every known workspace folder, open ones first, for card paths and edits.
    async fn workspace_roots(&mut self) -> HashMap<WorkspaceId, PathBuf> {
        let mut roots: HashMap<WorkspaceId, PathBuf> = self
            .launch
            .borrow()
            .workspaces
            .iter()
            .map(|w| (w.id, w.root_path.clone()))
            .collect();
        match self.deps.reader.list_workspaces().await {
            Ok(all) => {
                for w in all {
                    roots.entry(w.id).or_insert(w.root_path);
                }
            }
            Err(e) => tracing::warn!(error = %e, "remote: listing workspaces for cards failed"),
        }
        for (id, root) in &roots {
            self.known_roots.insert(*id, root.clone());
        }
        roots
    }

    fn cwd_for_workspace(&self, id: WorkspaceId) -> PathBuf {
        if let Some(root) = self.known_roots.get(&id) {
            return root.clone();
        }
        self.launch
            .borrow()
            .workspaces
            .iter()
            .find(|w| w.id == id)
            .map(|w| w.root_path.clone())
            .unwrap_or_default()
    }

    fn session_cwd(&self, sid: SessionId) -> PathBuf {
        self.live
            .get(&sid)
            .and_then(|l| l.workspace_id)
            .map_or_else(PathBuf::new, |id| self.cwd_for_workspace(id))
    }

    fn multi_cwd(&self, mid: MultiSessionId) -> PathBuf {
        self.multis
            .get(&mid)
            .and_then(|m| m.workspace_id)
            .map_or_else(PathBuf::new, |id| self.cwd_for_workspace(id))
    }

    fn lock_images(&self) -> std::sync::MutexGuard<'_, ImageMap> {
        self.images.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Cards of `session`'s finished turns, reading the saved turn log and computing the cards
    /// in one blocking task.
    async fn thread_cards(
        &self,
        session: Session,
        messages: Vec<Message>,
        roots: &HashMap<WorkspaceId, PathBuf>,
        busy: bool,
        keep: Option<HashSet<i64>>,
    ) -> Vec<RemoteCard> {
        let store = self.deps.rewind.clone();
        let cwd = roots
            .get(&session.workspace_id)
            .cloned()
            .unwrap_or_default();
        let images = Arc::clone(&self.images);
        let running = self
            .live
            .get(&session.id)
            .map(|l| l.running_checks.clone())
            .unwrap_or_default();
        match tokio::task::spawn_blocking(move || {
            let id = session.id;
            let turns = store.read_turns(id);
            let changes: HashMap<Uuid, TurnChanges> =
                store.turn_changes(id, &turns).into_iter().collect();
            let mut images = images.lock().unwrap_or_else(|e| e.into_inner());
            cards_for_thread(
                &session,
                &messages,
                &cwd,
                &changes,
                busy,
                &mut images,
                keep.as_ref(),
                &running,
            )
        })
        .await
        {
            Ok(cards) => cards,
            Err(e) => {
                tracing::warn!(error = %e, "remote: reading turn cards failed");
                Vec::new()
            }
        }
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
        self.subscribed_stale = None;
        self.skip.clear();
        self.lock_images().clear();
        self.image_service.clear();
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
        effort: Option<xade_core::Effort>,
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
        // Without a model: what the desktop's own button would start.
        let choice = match model {
            Some(model) => Some((model, effort.unwrap_or_default())),
            None => {
                let launch = self.launch.borrow();
                let at = launch.providers.iter().position(|p| p.id() == provider);
                let next = at.map(|i| launch.next_model(i, &ready.models()));
                next.filter(|(model, _)| !model.is_empty())
            }
        };
        if !crate::app::create_session(cmd_tx, reader, ws_id, cwd, ready, choice).await {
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

            setup: None,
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
        let roots = self.workspace_roots().await;
        let subscribed_stale;
        let msg = match kind {
            SessionKind::Single => {
                let sid = SessionId(id);
                let (session, stored) = match self.deps.reader.load_session(sid).await {
                    Ok((session, stored)) => (Some(session), stored),
                    // A new session is stored with its first message: until then it is empty.
                    Err(xade_store::StoreError::NotFound) if self.live.contains_key(&sid) => {
                        (None, Vec::new())
                    }
                    Err(e) => return Err(e.to_string()),
                };
                let cwd = session
                    .as_ref()
                    .and_then(|s| roots.get(&s.workspace_id).cloned())
                    .unwrap_or_default();
                let stale_before = self.stale_before(&cwd);
                let files_before = self.files_before(&cwd);
                let (raw_page, older) = raw_message_page(&stored, None);
                let page_seqs: HashSet<i64> = raw_page.iter().map(|m| m.seq).collect();
                let (tail, page): (HashSet<String>, Vec<RemoteMessage>) = {
                    self.image_service.clear();
                    let mut images = self.lock_images();
                    images.clear();
                    let tail = tail_keys(&stored, &cwd, &mut images);
                    let page = raw_page
                        .iter()
                        .map(|m| remote_message(m, &cwd, &mut images))
                        .collect();
                    (tail, page)
                };
                skip.extend(tail.into_iter().map(|k| (id, k)));
                let live = self.live.get(&sid);
                let auto_mode = live
                    .map(|l| l.auto_mode)
                    .or_else(|| session.as_ref().map(|s| s.auto_mode))
                    .unwrap_or(false);
                let provider = session
                    .as_ref()
                    .map(|s| s.provider_id)
                    .or_else(|| live.and_then(|l| l.provider));
                let busy = live.is_some_and(Live::planning_busy);
                let page_cards = match session {
                    Some(session) => {
                        self.thread_cards(session, stored, &roots, busy, Some(page_seqs))
                            .await
                    }
                    None => Vec::new(),
                };
                let live_text = live.map(|l| l.live_text.clone()).filter(|t| !t.is_empty());
                let live_thinking = live.and_then(|l| l.live_thinking);
                let pending = live.map(|l| l.pending.clone()).unwrap_or_default();
                let snapshot = within_frame(|budget| {
                    let mut messages = page.clone();
                    let mut cards = page_cards.clone();
                    fit_thread(&mut messages, &mut cards, budget);
                    let has_older = older || messages.len() < page.len();
                    HostMsg::SessionSnapshot {
                        id: id.to_string(),
                        kind,
                        messages,
                        cards,
                        stale_before: Some(stale_before),
                        files_before: Some(files_before),
                        live_text: live_text.clone(),
                        live_thinking,
                        pending_permissions: pending.clone(),
                        team_messages: Vec::new(),
                        member_snapshots: Vec::new(),
                        broadcast_paused: None,
                        has_older,
                        team_has_older: false,
                        auto_mode,
                        provider,
                    }
                });
                subscribed_stale = Some((cwd, stale_before, files_before));
                snapshot
            }
            SessionKind::Multi => {
                let mid = MultiSessionId(id);
                let loaded = self
                    .deps
                    .reader
                    .load_multi_session(mid)
                    .await
                    .map_err(|e| e.to_string())?;
                let cwd = roots
                    .get(&loaded.multi.workspace_id)
                    .cloned()
                    .unwrap_or_default();
                let stale_before = self.stale_before(&cwd);
                let files_before = self.files_before(&cwd);
                let (raw_team, team_older) = raw_team_page(&loaded.team_messages, None);
                let team: Vec<RemoteTeamMessage> = {
                    self.image_service.clear();
                    let mut images = self.lock_images();
                    images.clear();
                    raw_team
                        .iter()
                        .map(|m| remote_team_message(m, &cwd, &mut images))
                        .collect()
                };
                let paused = self.multis.get(&mid).and_then(|m| m.paused);
                let mut members = Vec::new();
                let roles = loaded.multi.roles;
                for (session, stored) in loaded.members {
                    let session_id = session.id;
                    let handle = session.agent_handle.clone().unwrap_or_default();
                    let provider = session.provider_id;
                    let role = roles
                        .iter()
                        .find(|r| r.handle.eq_ignore_ascii_case(&handle))
                        .map(|r| r.role.trim().to_owned())
                        .filter(|role| !role.is_empty());
                    let member_cwd = roots
                        .get(&session.workspace_id)
                        .cloned()
                        .unwrap_or_else(|| cwd.clone());
                    let (raw_page, has_older) = raw_message_page(&stored, None);
                    let page_seqs: HashSet<i64> = raw_page.iter().map(|m| m.seq).collect();
                    let (tail, page): (HashSet<String>, Vec<RemoteMessage>) = {
                        let mut images = self.lock_images();
                        let tail = tail_keys(&stored, &member_cwd, &mut images);
                        let page = raw_page
                            .iter()
                            .map(|m| remote_message(m, &member_cwd, &mut images))
                            .collect();
                        (tail, page)
                    };
                    skip.extend(tail.into_iter().map(|k| (session_id.0, k)));
                    let live = self.live.get(&session_id);
                    let status = status_of(live);
                    let auto_mode = live.map(|l| l.auto_mode).unwrap_or(session.auto_mode);
                    let busy = live.is_some_and(Live::planning_busy);
                    let live_text = live.map(|l| l.live_text.clone()).filter(|t| !t.is_empty());
                    let live_thinking = live.and_then(|l| l.live_thinking);
                    let pending = live.map(|l| l.pending.clone()).unwrap_or_default();
                    let page_cards = self
                        .thread_cards(session, stored, &roots, busy, Some(page_seqs))
                        .await;
                    members.push(RemoteMemberSnapshot {
                        session_id: session_id.0.to_string(),
                        handle,
                        status,
                        has_older,
                        messages: page,
                        cards: page_cards,
                        live_text,
                        live_thinking,
                        pending_permissions: pending,
                        auto_mode,
                        provider: Some(provider),
                        role,
                    });
                }
                let snapshot = within_frame(|budget| {
                    let mut team_messages = team.clone();
                    let mut message_cols: Vec<Vec<RemoteMessage>> =
                        members.iter().map(|m| m.messages.clone()).collect();
                    let mut card_cols: Vec<Vec<RemoteCard>> =
                        members.iter().map(|m| m.cards.clone()).collect();
                    {
                        let mut threads: Vec<(&mut Vec<RemoteMessage>, &mut Vec<RemoteCard>)> =
                            message_cols.iter_mut().zip(card_cols.iter_mut()).collect();
                        fit_multi(&mut team_messages, &mut threads, budget);
                    }
                    let mut member_snapshots = members.clone();
                    for (i, member) in member_snapshots.iter_mut().enumerate() {
                        member.messages = std::mem::take(&mut message_cols[i]);
                        member.cards = std::mem::take(&mut card_cols[i]);
                        member.has_older |= member.messages.len() < members[i].messages.len();
                    }
                    let team_has_older = team_older || team_messages.len() < team.len();
                    HostMsg::SessionSnapshot {
                        id: id.to_string(),
                        kind,
                        messages: Vec::new(),
                        cards: Vec::new(),
                        stale_before: Some(stale_before),
                        files_before: Some(files_before),
                        live_text: None,
                        live_thinking: None,
                        pending_permissions: Vec::new(),
                        team_messages,
                        member_snapshots,
                        broadcast_paused: paused,
                        has_older: false,
                        team_has_older,
                        auto_mode: false,
                        provider: None,
                    }
                });
                subscribed_stale = Some((cwd, stale_before, files_before));
                snapshot
            }
        };
        self.subscribed = Some((id, kind));
        self.subscribed_stale = subscribed_stale;
        self.skip = skip;
        Ok(msg)
    }

    /// One page back of each thread a cursor names, oldest first, all within one frame.
    async fn older(&mut self, id: &str, kind: SessionKind, cursors: Vec<OlderCursor>) -> HostMsg {
        let empty = |id: &str| HostMsg::Older {
            id: id.to_string(),
            kind,
            pages: Vec::new(),
        };
        let Ok(uuid) = id.parse::<Uuid>() else {
            return empty(id);
        };
        xade_runtime::flush(&self.deps.writer).await;
        let roots = self.workspace_roots().await;
        // Every thread of the session, as stored, with its folder.
        let mut threads: HashMap<Option<String>, (Session, Vec<Message>, PathBuf)> = HashMap::new();
        let mut team: Vec<TeamMessage> = Vec::new();
        let mut multi_cwd = PathBuf::new();
        match kind {
            SessionKind::Single => match self.deps.reader.load_session(SessionId(uuid)).await {
                Ok((session, stored)) => {
                    let cwd = roots
                        .get(&session.workspace_id)
                        .cloned()
                        .unwrap_or_default();
                    threads.insert(None, (session, stored, cwd));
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
                        multi_cwd = roots
                            .get(&loaded.multi.workspace_id)
                            .cloned()
                            .unwrap_or_default();
                        team = loaded.team_messages;
                        for (session, stored) in loaded.members {
                            let cwd = roots
                                .get(&session.workspace_id)
                                .cloned()
                                .unwrap_or_else(|| multi_cwd.clone());
                            threads.insert(Some(session.id.0.to_string()), (session, stored, cwd));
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
        struct PageJob {
            cursor: OlderCursor,
            messages: Vec<RemoteMessage>,
            cards: Vec<RemoteCard>,
            team_messages: Vec<RemoteTeamMessage>,
            older: bool,
        }
        let mut pages: Vec<PageJob> = Vec::new();
        for cursor in cursors {
            let before = Some(cursor.before_seq);
            if kind == SessionKind::Multi && cursor.thread.is_none() {
                let (raw_team, older) = raw_team_page(&team, before);
                let team_messages = {
                    let mut images = self.lock_images();
                    raw_team
                        .iter()
                        .map(|m| remote_team_message(m, &multi_cwd, &mut images))
                        .collect()
                };
                pages.push(PageJob {
                    cursor,
                    messages: Vec::new(),
                    cards: Vec::new(),
                    team_messages,
                    older,
                });
            } else if let Some((session, stored, cwd)) = threads.get(&cursor.thread) {
                let (raw_page, older) = raw_message_page(stored, before);
                let page_seqs: HashSet<i64> = raw_page.iter().map(|m| m.seq).collect();
                let messages = {
                    let mut images = self.lock_images();
                    raw_page
                        .iter()
                        .map(|m| remote_message(m, cwd, &mut images))
                        .collect()
                };
                let busy = self.live.get(&session.id).is_some_and(Live::planning_busy);
                let cards = self
                    .thread_cards(
                        session.clone(),
                        stored.clone(),
                        &roots,
                        busy,
                        Some(page_seqs.clone()),
                    )
                    .await
                    .into_iter()
                    .filter(|card| page_seqs.contains(&card.end_seq))
                    .collect();
                pages.push(PageJob {
                    cursor,
                    messages,
                    cards,
                    team_messages: Vec::new(),
                    older,
                });
            } else {
                pages.push(PageJob {
                    cursor,
                    messages: Vec::new(),
                    cards: Vec::new(),
                    team_messages: Vec::new(),
                    older: false,
                });
            }
        }
        within_frame(|budget| {
            let each = budget / pages.len().max(1);
            let pages = pages
                .iter()
                .map(|page| {
                    let (mut messages, mut page_cards, mut team_messages) = (
                        page.messages.clone(),
                        page.cards.clone(),
                        page.team_messages.clone(),
                    );
                    fit_thread(&mut messages, &mut page_cards, each);
                    trim(&mut team_messages, each, team_weight);
                    OlderPage {
                        thread: page.cursor.thread.clone(),
                        has_older: page.older
                            || messages.len() < page.messages.len()
                            || team_messages.len() < page.team_messages.len(),
                        messages,
                        team_messages,
                        cards: page_cards,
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

    /// Queues one picture for the phone without waiting for it. Unknown ids, pictures outside
    /// the session folder and a full queue fail at once.
    fn load_image(&self, image_id: String, full: bool) -> Vec<HostMsg> {
        let Some(entry) = self.lock_images().get(&image_id) else {
            return vec![HostMsg::ImageFailed { image_id, full }];
        };
        if matches!(entry.key, MediaKey::Outside(_)) {
            return vec![HostMsg::ImageFailed { image_id, full }];
        }
        if self
            .image_service
            .enqueue(image_id.clone(), full, entry)
            .is_err()
        {
            return vec![HostMsg::ImageFailed { image_id, full }];
        }
        Vec::new()
    }

    /// Takes the receiver of finished pictures, for the session's select loop.
    pub fn take_image_rx(&mut self) -> Option<tokio::sync::mpsc::UnboundedReceiver<ImageDelivery>> {
        self.image_rx.take()
    }

    /// A finished picture, kept only while it still belongs to the current subscription.
    pub fn accept_image(&self, delivery: ImageDelivery) -> Option<HostMsg> {
        (self.subscribed.is_some() && self.image_service.accepts(delivery.generation))
            .then_some(delivery.msg)
    }

    /// A turn just ended (with its prompt id, if any), so the subscribed phone can get its
    /// card. Nothing happens unless `sid` belongs to the open subscription.
    pub async fn on_turn_recorded(
        &mut self,
        sid: SessionId,
        prompt_id: Option<Uuid>,
    ) -> Vec<HostMsg> {
        let Some((sub, kind)) = self.subscribed else {
            return Vec::new();
        };
        let member = self.live.get(&sid).and_then(|l| l.member_of.as_ref());
        let subscribed = match (kind, member) {
            (SessionKind::Single, None) => sub == sid.0,
            (SessionKind::Multi, Some((mid, _))) => sub == mid.0,
            _ => false,
        };
        if !subscribed {
            return Vec::new();
        }
        xade_runtime::flush(&self.deps.writer).await;
        let Ok((session, stored)) = self.deps.reader.load_session(sid).await else {
            return Vec::new();
        };
        let roots = self.workspace_roots().await;
        let last_end_seq = finished_turns(&stored, false)
            .last()
            .copied()
            .map(|(start, end)| stored[start..=end].iter().map(|m| m.seq).max().unwrap_or(0));
        let cards = self
            .thread_cards(session, stored, &roots, false, None)
            .await;
        let card = if let Some(prompt_id) = prompt_id {
            cards
                .into_iter()
                .find(|c| c.prompt_id == prompt_id.to_string())
        } else {
            let Some(end_seq) = last_end_seq else {
                return Vec::new();
            };
            cards.into_iter().rev().find(|c| c.end_seq == end_seq)
        };
        let Some(card) = card else {
            return Vec::new();
        };
        self.event_for(sid, |member_id| RemoteDelta::Card { member_id, card })
    }

    /// Sends again the cards of turns whose background checks ended.
    pub async fn refresh_checks(&mut self) -> Vec<HostMsg> {
        let mut out = Vec::new();
        for (sid, ended) in std::mem::take(&mut self.ended_checks) {
            if !self.subscribed_to(sid) {
                continue;
            }
            xade_runtime::flush(&self.deps.writer).await;
            let Ok((session, stored)) = self.deps.reader.load_session(sid).await else {
                continue;
            };
            let busy = self.live.get(&sid).is_some_and(Live::planning_busy);
            let ends: HashSet<i64> = finished_turns(&stored, busy)
                .into_iter()
                .map(|(start, end)| &stored[start..=end])
                .filter(|turn| {
                    turn.iter()
                        .any(|m| m.tool_use_id.as_ref().is_some_and(|id| ended.contains(id)))
                })
                .filter_map(|turn| turn.iter().map(|m| m.seq).max())
                .collect();
            if ends.is_empty() {
                continue;
            }
            let roots = self.workspace_roots().await;
            let cards = self
                .thread_cards(session, stored, &roots, busy, Some(ends))
                .await;
            for card in cards {
                out.extend(self.event_for(sid, |member_id| RemoteDelta::Card { member_id, card }));
            }
        }
        out
    }

    /// The session's process is gone: its running background checks ended with it.
    fn stop_checks(&mut self, sid: SessionId) {
        let Some(l) = self.live.get_mut(&sid) else {
            return;
        };
        if !l.running_checks.is_empty() {
            let stopped = std::mem::take(&mut l.running_checks);
            self.ended_checks.entry(sid).or_default().extend(stopped);
        }
    }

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
            ClientMsg::SetAutoMode { session_id, on } => {
                if let Ok(uuid) = session_id.parse::<Uuid>() {
                    let _ = self.deps.cmd_tx.send(ManagerCmd::SetAutoMode {
                        session_id: SessionId(uuid),
                        on,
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
                effort,
            } => {
                self.new_session(request_id, &workspace_id, provider, model, effort)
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
                    self.subscribed_stale = None;
                    self.skip.clear();
                    self.lock_images().clear();
                    self.image_service.clear();
                }
                Vec::new()
            }
            ClientMsg::LoadOlder { id, kind, cursors } => {
                vec![self.older(&id, kind, cursors).await]
            }
            ClientMsg::LoadImage { image_id, full } => self.load_image(image_id, full),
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
        let live = self.live.entry(s.id).or_insert_with(|| {
            let mut live = Live::new(SessionStatus::Idle);
            if let (Some(mid), Some(handle)) = (s.multi_session_id, s.agent_handle.clone()) {
                live.member_of = Some((mid, handle));
            }
            live
        });
        live.auto_mode = s.auto_mode;
        live.provider = Some(s.provider_id);
        live.workspace_id = Some(s.workspace_id);
    }

    fn register_multi(
        &mut self,
        id: MultiSessionId,
        workspace_id: WorkspaceId,
        members: &[&Session],
    ) {
        let entry = self.multis.entry(id).or_default();
        entry.members = members.iter().map(|s| s.id).collect();
        entry.workspace_id = Some(workspace_id);
        for s in members {
            self.register_session(s);
        }
        self.dirty = true;
    }

    fn subscribed_to(&self, sid: SessionId) -> bool {
        let Some((sub, kind)) = self.subscribed else {
            return false;
        };
        match self.live.get(&sid).and_then(|l| l.member_of.as_ref()) {
            None => kind == SessionKind::Single && sub == sid.0,
            Some((mid, _)) => kind == SessionKind::Multi && sub == mid.0,
        }
    }

    pub fn on_event(&mut self, ev: AppEvent) -> Vec<HostMsg> {
        let AppEvent { session_id, kind } = ev;
        match (session_id, kind) {
            (Some(sid), AppEventKind::Status(status)) => {
                self.dirty = true;
                if status == SessionStatus::Closed {
                    self.stop_checks(sid);
                    let is_member = self.live.get(&sid).is_some_and(|l| l.member_of.is_some());
                    let cleared = if is_member {
                        if let Some(l) = self.live.get_mut(&sid) {
                            l.status = status;
                            std::mem::take(&mut l.pending)
                        } else {
                            Vec::new()
                        }
                    } else {
                        self.live.remove(&sid).map_or_else(Vec::new, |l| l.pending)
                    };
                    let mut out = Vec::new();
                    for p in cleared {
                        out.extend(self.event_for(sid, |member_id| {
                            RemoteDelta::PermissionResolved {
                                member_id,
                                request_id: p.request_id,
                            }
                        }));
                    }
                    return out;
                }
                let Some(l) = self.live.get_mut(&sid) else {
                    return Vec::new();
                };
                let mut out = Vec::new();
                let cleared: Vec<_> = if matches!(
                    status,
                    SessionStatus::NeedsApproval | SessionStatus::Streaming
                ) {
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
            (Some(sid), AppEventKind::AutonomousTurn) => {
                if let Some(l) = self.live.get_mut(&sid) {
                    l.pending_turn_start = true;
                }
                Vec::new()
            }
            (Some(sid), AppEventKind::Provider(p, at)) => self.on_provider(sid, p, at),
            (Some(_), AppEventKind::TokenRate(_)) => Vec::new(),
            (Some(_), AppEventKind::Ttft(_)) => Vec::new(),
            (Some(_), AppEventKind::TurnBase(_)) => Vec::new(),
            (Some(sid), AppEventKind::UserMessage { message }) => {
                if message.role == Role::User && Delivery::of(&message) != Some(Delivery::Steered) {
                    if let Some(l) = self.live.get_mut(&sid) {
                        l.pending_turn_start = false;
                    }
                }
                if !self.subscribed_to(sid) {
                    self.skip.retain(|(s, _)| *s != sid.0);
                    return Vec::new();
                }
                let cwd = self.session_cwd(sid);
                let m = {
                    let mut images = self.lock_images();
                    remote_message(&message, &cwd, &mut images)
                };
                self.message_event(sid, m)
            }
            (Some(sid), AppEventKind::MemberMessage(message)) => {
                if message.role == Role::User && Delivery::of(&message) != Some(Delivery::Steered) {
                    if let Some(l) = self.live.get_mut(&sid) {
                        l.pending_turn_start = false;
                    }
                }
                if !self.subscribed_to(sid) {
                    return Vec::new();
                }
                let cwd = self.session_cwd(sid);
                let m = {
                    let mut images = self.lock_images();
                    remote_message(&message, &cwd, &mut images)
                };
                self.message_event(sid, m)
            }
            (
                Some(sid),
                AppEventKind::PermissionResolved {
                    request_id,
                    auto_enabled,
                },
            ) => {
                let mut auto_changed = false;
                if let Some(l) = self.live.get_mut(&sid) {
                    l.pending.retain(|p| p.request_id != request_id);
                    if auto_enabled {
                        l.auto_mode = true;
                        auto_changed = true;
                    }
                }
                self.dirty = true;
                let mut out = self.event_for(sid, |member_id| RemoteDelta::PermissionResolved {
                    member_id,
                    request_id,
                });
                if auto_changed {
                    out.extend(
                        self.event_for(sid, |member_id| RemoteDelta::AutoModeChanged {
                            member_id,
                            auto_mode: true,
                        }),
                    );
                }
                out
            }
            (Some(sid), AppEventKind::AutoModeChanged { on }) => {
                let Some(l) = self.live.get_mut(&sid) else {
                    return Vec::new();
                };
                l.auto_mode = on;
                self.event_for(sid, |member_id| RemoteDelta::AutoModeChanged {
                    member_id,
                    auto_mode: on,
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
            (_, AppEventKind::SessionOpened { session, .. })
            | (_, AppEventKind::ProviderSwitched { session, .. }) => {
                self.register_session(&session);
                self.dirty = true;
                Vec::new()
            }
            (_, AppEventKind::MultiCreated { multi, members }) => {
                let refs: Vec<&Session> = members.iter().collect();
                self.register_multi(multi.id, multi.workspace_id, &refs);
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
                self.register_multi(multi.id, multi.workspace_id, &refs);
                Vec::new()
            }
            (_, AppEventKind::MultiPromoted { multi, members, .. }) => {
                let refs: Vec<&Session> = members.iter().map(|(s, _)| s).collect();
                self.register_multi(multi.id, multi.workspace_id, &refs);
                Vec::new()
            }
            (_, AppEventKind::MultiClosed { multi_id })
            | (_, AppEventKind::MultiDeleted { multi_id, .. }) => {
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
                let cwd = self.multi_cwd(multi_id);
                let message = {
                    let mut images = self.lock_images();
                    remote_team_message(&message, &cwd, &mut images)
                };
                vec![HostMsg::SessionEvent {
                    id: multi_id.0.to_string(),
                    kind: SessionKind::Multi,
                    event: RemoteDelta::TeamMessageAdded { message },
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
        let cwd = self.session_cwd(sid);
        let subscribed = self.subscribed_to(sid);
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
                let starts_turn = std::mem::take(&mut l.pending_turn_start);
                if !subscribed {
                    return Vec::new();
                }
                let mut m = {
                    let mut images = self.lock_images();
                    live_assistant_message(&text, at, &cwd, &mut images)
                };
                m.starts_turn = starts_turn;
                self.message_event(sid, m)
            }
            ProviderEvent::ToolUse {
                tool_use_id,
                name,
                input_json,
            } => {
                l.live_text.clear();
                let starts_turn = std::mem::take(&mut l.pending_turn_start);
                let mut m = live_message(RemoteRole::ToolCall, String::new(), at);
                m.starts_turn = starts_turn;
                // Typed text may be a password: the live frame carries what is stored.
                m.tool_payload =
                    phone_payload(Some(if is_computer_call(&name, &input_json, true) {
                        l.computer_calls.insert(tool_use_id.clone());
                        stored_input(&input_json)
                    } else {
                        input_json
                    }));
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
                if xade_core::is_background_result(payload.as_deref()) {
                    l.running_checks.insert(tool_use_id.clone());
                }
                let mut m = live_message(RemoteRole::ToolResult, text, at);
                m.tool_use_id = Some(tool_use_id);
                m.is_error = is_error;
                m.tool_payload = phone_payload(payload);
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
                l.pending_turn_start = false;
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
            ProviderEvent::TaskEnded { tool_use_id, .. } => {
                l.running_checks.remove(&tool_use_id);
                self.ended_checks
                    .entry(sid)
                    .or_default()
                    .insert(tool_use_id);
                Vec::new()
            }
            ProviderEvent::Exited { .. } => {
                l.pending_turn_start = false;
                self.stop_checks(sid);
                Vec::new()
            }
            // Started, Status, Quota (never sent), ToolInputDelta and Subagent stay on the
            // desktop.
            _ => Vec::new(),
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.image_service.close();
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
            body: None,
            images: Vec::new(),
            thinking: Some("h".repeat(payload / 2)),
            tool_name: Some("Bash".into()),
            tool_use_id: None,
            tool_payload: Some("p".repeat(payload)),
            is_error: false,
            created_at: 1,
            sender_handle: None,
            starts_turn: false,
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
        let mut cards: Vec<Vec<RemoteCard>> = (0..8).map(|_| Vec::new()).collect();
        let mut refs: Vec<(&mut Vec<RemoteMessage>, &mut Vec<RemoteCard>)> =
            threads.iter_mut().zip(cards.iter_mut()).collect();
        fit_multi(&mut team, &mut refs, SNAPSHOT_BYTES);
        let total: usize = team.iter().map(team_weight).sum::<usize>()
            + threads.iter().flatten().map(weight).sum::<usize>()
            + cards.iter().flatten().map(card_weight).sum::<usize>();
        assert!(total <= SNAPSHOT_BYTES, "{total}");
        let msg = HostMsg::SessionSnapshot {
            id: "m".into(),
            kind: SessionKind::Multi,
            messages: Vec::new(),
            cards: Vec::new(),
            stale_before: None,
            files_before: None,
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
                    cards: Vec::new(),
                    live_text: None,
                    live_thinking: None,
                    pending_permissions: Vec::new(),
                    has_older: false,
                    auto_mode: false,
                    provider: None,
                    role: None,
                })
                .collect(),
            broadcast_paused: None,
            has_older: false,
            team_has_older: false,
            auto_mode: false,
            provider: None,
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
                cards: Vec::new(),
                stale_before: None,
                files_before: None,
                live_text: None,
                live_thinking: None,
                pending_permissions: Vec::new(),
                team_messages: Vec::new(),
                member_snapshots: Vec::new(),
                broadcast_paused: None,
                has_older: false,
                team_has_older: false,
                auto_mode: false,
                provider: None,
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
        let rewind = Arc::new(RewindStore::new(dir.path().join("rewind")));
        let mut relay = Relay::new(
            Deps {
                reader,
                writer,
                cmd_tx,
                rewind,
                snapshots: Default::default(),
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
    fn subagent_shell_payloads_are_stripped_for_the_phone() {
        use serde_json::Value;
        let mut payload =
            Some(r#"{"content":[{"type":"content"}],"xadeBackgroundEnd":"completed"}"#.into());
        let runs = vec![xade_core::SubagentShell {
            command: "cargo test".into(),
            started_at: 1,
            is_error: false,
            output: "ok".into(),
            cut: false,
            shell_run: None,
        }];
        xade_core::set_subagent_shell(&mut payload, &runs);
        let payload = payload.unwrap();
        let (mut r, sid, _dir) = relay();
        let sent = provider(
            &mut r,
            sid,
            ProviderEvent::ToolResult {
                tool_use_id: "t1".into(),
                output: "done".into(),
                is_error: false,
                structured_json: Some(payload.clone()),
            },
        );
        let live = sent[0].tool_payload.clone().expect("live payload");
        assert!(!live.contains(xade_core::SUBAGENT_SHELL_KEY));
        let value: Value = serde_json::from_str(&live).unwrap();
        assert_eq!(value["content"][0]["type"], "content");
        assert_eq!(value[xade_core::BACKGROUND_END_KEY], "completed");

        let m = Message {
            id: Uuid::new_v4(),
            session_id: SessionId::new(),
            seq: 1,
            role: Role::ToolResult,
            content_text: "done".into(),
            thinking_text: None,
            tool_name: Some("Task".into()),
            tool_use_id: Some("t1".into()),
            tool_payload_json: Some(payload),
            is_error: false,
            created_at: time::OffsetDateTime::now_utc(),
            provider_id: None,
            sender_handle: None,
            starts_turn: false,
        };
        let wire = remote_message(&m, Path::new("/w"), &mut ImageMap::default());
        let stored = wire.tool_payload.expect("stored payload");
        assert!(!stored.contains(xade_core::SUBAGENT_SHELL_KEY));
        let value: Value = serde_json::from_str(&stored).unwrap();
        assert_eq!(value["content"][0]["type"], "content");

        let plain = r#"{ "k" : 1 }"#;
        let mut plain_msg = m;
        plain_msg.tool_payload_json = Some(plain.into());
        assert_eq!(
            remote_message(&plain_msg, Path::new("/w"), &mut ImageMap::default())
                .tool_payload
                .as_deref(),
            Some(plain)
        );
        let sent = provider(
            &mut r,
            sid,
            ProviderEvent::ToolResult {
                tool_use_id: "t2".into(),
                output: "fine".into(),
                is_error: false,
                structured_json: Some(plain.into()),
            },
        );
        assert_eq!(sent[0].tool_payload.as_deref(), Some(plain));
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
            role: String::new(),
        };
        let team = xade_core::SavedTeam {
            id: TeamId::new(),
            name: "pair".into(),
            members: vec![member("opus"), member("sonnet")],
            style: None,
            builders_use_worktrees: false,
            bare_handles: true,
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
            next_teams: vec![Some(team.id)],
            next_provider: Some(ProviderId::Claude),
            last_models: vec![Some(("opus".into(), xade_core::Effort::High))],
        };
        let (tx, rx) = tokio::sync::watch::channel(launch);
        let rewind = Arc::new(RewindStore::new(dir.path().join("rewind")));
        let relay = Relay::new(
            Deps {
                reader,
                writer,
                cmd_tx,
                rewind,
                snapshots: Default::default(),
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
            worktree_path: None,
            worktree_landed_at: None,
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
            next_provider,
        } = l.relay.launchers()
        else {
            panic!("not launchers");
        };
        assert_eq!(workspaces.len(), 1);
        assert_eq!(workspaces[0].id, l.ws.0.to_string());
        assert_eq!(providers[0].id, ProviderId::Claude);
        assert_eq!(teams[0].name, "pair");
        assert_eq!(teams[0].handles.len(), 2);
        assert_eq!(workspaces[0].next_team, Some(teams[0].id.clone()));
        assert_eq!(next_provider, Some(ProviderId::Claude));
        assert_eq!(providers[0].next_model.as_deref(), Some("opus"));
        assert!(
            providers[0]
                .models
                .iter()
                .any(|m| m.efforts.len() > 1 && m.efforts[0] == xade_core::Effort::Default),
            "the phone can choose a thinking level"
        );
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
                effort: None,
            })
            .await;
        assert!(out.is_empty());
        match l.cmds.try_recv().expect("create") {
            ManagerCmd::Create {
                workspace_id,
                provider,
                model_id,
                effort,
                ..
            } => {
                // No model asked for: the one on the desktop's own button.
                assert_eq!(
                    (model_id.as_str(), effort),
                    ("opus", xade_core::Effort::High)
                );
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
            roles: Vec::new(),
            style: None,

            inline_instructions: None,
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
                effort: None,
            },
            ClientMsg::NewSession {
                request_id: "x".into(),
                workspace_id: ws.clone(),
                provider: ProviderId::Codex,
                model: None,
                effort: None,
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
                effort: None,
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
            [HostMsg::SessionSnapshot { id: got, messages, provider: Some(ProviderId::Claude), .. }]
                if *got == id && messages.is_empty()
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
        let models = xade_claude::ClaudeProvider::new().models();
        let thinks =
            |m: &&xade_core::ModelOption| m.effort_levels.contains(&xade_core::Effort::High);
        let model = models
            .iter()
            .find(thinks)
            .expect("a thinking model")
            .id
            .clone();
        let ask = |model: &str| ClientMsg::NewSession {
            request_id: "m".into(),
            workspace_id: l.ws.0.to_string(),
            provider: ProviderId::Claude,
            model: Some(model.into()),
            effort: Some(xade_core::Effort::High),
        };
        let (good, bad) = (ask(&model), ask("no-such-model"));
        assert!(l.relay.on_client(good).await.is_empty());
        match l.cmds.try_recv().expect("create") {
            ManagerCmd::Create {
                model_id, effort, ..
            } => assert_eq!((model_id, effort), (model, xade_core::Effort::High)),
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
            starts_turn: false,
        };
        let mut images = ImageMap::default();
        let wire = remote_message(&m, Path::new("/w"), &mut images);
        assert_eq!(wire.text, "Done.\n\nFailed: e2e, Opens a session");
        assert_eq!(wire.body.as_deref(), Some("Done.\n"));
        let live = live_message(
            RemoteRole::Assistant,
            m.content_text.clone(),
            time::OffsetDateTime::now_utc(),
        );
        assert_eq!(live.text, wire.text);
        assert_eq!(live.body, wire.body);
        // A reply without a checks block carries no separate body.
        assert_eq!(
            remote_message(
                &Message {
                    content_text: "Plain answer".into(),
                    ..m
                },
                Path::new("/w"),
                &mut images,
            )
            .body,
            None
        );
    }

    fn card_message(sid: SessionId, seq: i64, role: Role, text: &str) -> Message {
        Message {
            id: Uuid::new_v4(),
            session_id: sid,
            seq,
            role,
            content_text: text.into(),
            thinking_text: None,
            tool_name: None,
            tool_use_id: None,
            tool_payload_json: None,
            is_error: false,
            created_at: time::OffsetDateTime::now_utc(),
            provider_id: None,
            sender_handle: None,
            starts_turn: false,
        }
    }

    fn card_file(
        cwd: &Path,
        name: &str,
        added: usize,
        removed: usize,
        owner: Owner,
    ) -> crate::chat::turn_files::TurnFile {
        crate::chat::turn_files::TurnFile {
            path: cwd.join(name),
            added,
            removed,
            old: "a\n".into(),
            new: "b\n".into(),
            old_state: crate::chat::turn_files::FileState::Text("a\n".into()),
            new_state: crate::chat::turn_files::FileState::Text("b\n".into()),
            owner,
            ..Default::default()
        }
    }

    #[test]
    fn a_finished_turn_card_carries_checks_files_and_owner_tags() {
        let cwd = Path::new("/w");
        let sid = SessionId::new();
        let session = created_session(WorkspaceId::new(), ProviderId::Claude);
        let prompt = Uuid::new_v4();
        let messages = vec![
            Message {
                id: prompt,
                ..card_message(sid, 1, Role::User, "change it")
            },
            card_message(
                sid,
                2,
                Role::Assistant,
                "Done.\n\n```checks\nfail | e2e | Opens a session | npm run e2e\npass | linter | No style | cargo fmt\n```",
            ),
            card_message(sid, 3, Role::User, "just check"),
            card_message(
                sid,
                4,
                Role::Assistant,
                "Checked.\n\n```checks\npass | unit | Unit tests | cargo test\n```",
            ),
        ];
        let mut changes = HashMap::new();
        changes.insert(
            prompt,
            TurnChanges {
                prompt_id: Some(prompt),
                files: vec![
                    card_file(cwd, "src/a.rs", 4, 2, Owner::Shared),
                    card_file(cwd, "notes.md", 1, 0, Owner::Unknown),
                ],
                ..Default::default()
            },
        );
        let cards = cards_for_thread(
            &session,
            &messages,
            cwd,
            &changes,
            false,
            &mut ImageMap::default(),
            None,
            &HashSet::new(),
        );
        assert_eq!(cards.len(), 1, "the checks-only turn has no card");
        let card = &cards[0];
        assert_eq!(card.prompt_id, prompt.to_string());
        assert_eq!(card.end_seq, 2);
        assert_eq!(card.files.len(), 2);
        assert_eq!(card.files[0].path, "src/a.rs");
        assert_eq!((card.files[0].added, card.files[0].removed), (4, 2));
        assert_eq!(card.files[0].owner, RemoteOwner::Shared);
        assert_eq!(card.files[1].path, "notes.md");
        assert_eq!(card.files[1].owner, RemoteOwner::Unknown);
        assert_eq!(card.files_more, 0);
        assert_eq!((card.added, card.removed), (5, 2));
        assert_eq!(card.checks.len(), 2);
        assert!(card.checks.iter().any(|c| c.name == "e2e"
            && c.status == RemoteCheckStatus::Failed
            && c.description == "Opens a session"));
        assert!(!card.checks_off);
        assert_eq!(card.picture, None);
    }

    #[test]
    fn phone_cards_stay_split_across_an_autonomous_turn() {
        let cwd = Path::new("/w");
        let sid = SessionId::new();
        let session = created_session(WorkspaceId::new(), ProviderId::Claude);
        let prompt = Uuid::new_v4();
        let autonomous = Uuid::new_v4();
        let messages = vec![
            Message {
                id: prompt,
                ..card_message(sid, 1, Role::User, "run checks")
            },
            card_message(
                sid,
                2,
                Role::Assistant,
                "Started.\n\n```checks\nfail | e2e | Opens a session | npm run e2e\n```",
            ),
            Message {
                id: autonomous,
                starts_turn: true,
                ..card_message(sid, 3, Role::ToolCall, "")
            },
            card_message(sid, 4, Role::Assistant, "Follow-up edit done."),
        ];
        let mut changes = HashMap::new();
        changes.insert(
            prompt,
            TurnChanges {
                prompt_id: Some(prompt),
                files: vec![card_file(cwd, "lib.rs", 1, 0, Owner::Own)],
                ..Default::default()
            },
        );
        changes.insert(
            autonomous,
            TurnChanges {
                prompt_id: Some(autonomous),
                files: vec![card_file(cwd, "follow_up.rs", 1, 0, Owner::Own)],
                ..Default::default()
            },
        );
        let cards = cards_for_thread(
            &session,
            &messages,
            cwd,
            &changes,
            false,
            &mut ImageMap::default(),
            None,
            &HashSet::new(),
        );
        assert_eq!(cards.len(), 2, "autonomous turn starts a second card");
        assert_eq!(cards[0].prompt_id, prompt.to_string());
        assert_eq!(cards[0].end_seq, 2);
        assert_eq!(cards[0].files[0].path, "lib.rs");
        assert_eq!(cards[0].checks[0].name, "e2e");
        assert_eq!(cards[1].prompt_id, autonomous.to_string());
        assert_eq!(cards[1].end_seq, 4);
        assert_eq!(cards[1].files[0].path, "follow_up.rs");
    }

    #[test]
    fn an_autonomous_turn_marks_the_first_live_message_and_resets() {
        let (mut r, sid, _dir) = relay();
        let sent = provider(
            &mut r,
            sid,
            ProviderEvent::AssistantText {
                text: "first reply".into(),
            },
        );
        assert!(!sent[0].starts_turn);

        let _ = r.on_event(AppEvent {
            session_id: Some(sid),
            kind: AppEventKind::AutonomousTurn,
        });
        let sent = provider(
            &mut r,
            sid,
            ProviderEvent::ToolUse {
                tool_use_id: "follow".into(),
                name: "Bash".into(),
                input_json: r#"{"command":"echo inspect-bg"}"#.into(),
            },
        );
        assert!(sent[0].starts_turn, "first live message starts the turn");
        let sent = provider(
            &mut r,
            sid,
            ProviderEvent::AssistantText {
                text: "follow-up".into(),
            },
        );
        assert!(!sent[0].starts_turn, "later live messages do not start it");

        let _ = r.on_event(AppEvent {
            session_id: Some(sid),
            kind: AppEventKind::AutonomousTurn,
        });
        let mut steered = card_message(sid, 20, Role::User, "steer");
        steered.tool_name = Some(Delivery::Steered.tag().to_string());
        let _ = r.on_event(AppEvent {
            session_id: Some(sid),
            kind: AppEventKind::UserMessage { message: steered },
        });
        let sent = provider(
            &mut r,
            sid,
            ProviderEvent::AssistantText {
                text: "steered follow-up".into(),
            },
        );
        assert!(
            sent[0].starts_turn,
            "a steered prompt does not clear the autonomous flag"
        );

        let _ = r.on_event(AppEvent {
            session_id: Some(sid),
            kind: AppEventKind::AutonomousTurn,
        });
        let _ = provider(
            &mut r,
            sid,
            ProviderEvent::TurnComplete {
                usage: Default::default(),
                is_error: false,
                interrupted: false,
            },
        );
        let sent = provider(
            &mut r,
            sid,
            ProviderEvent::AssistantText {
                text: "after turn".into(),
            },
        );
        assert!(!sent[0].starts_turn, "TurnComplete clears the flag");

        let _ = r.on_event(AppEvent {
            session_id: Some(sid),
            kind: AppEventKind::AutonomousTurn,
        });
        let _ = r.on_event(AppEvent {
            session_id: Some(sid),
            kind: AppEventKind::UserMessage {
                message: card_message(sid, 10, Role::User, "next"),
            },
        });
        let sent = provider(
            &mut r,
            sid,
            ProviderEvent::AssistantText {
                text: "after prompt".into(),
            },
        );
        assert!(!sent[0].starts_turn, "a user message clears the flag");
    }

    #[test]
    fn cards_keep_fifty_files_and_report_the_rest_as_files_more() {
        let cwd = Path::new("/w");
        let sid = SessionId::new();
        let session = created_session(WorkspaceId::new(), ProviderId::Claude);
        let prompt = Uuid::new_v4();
        let messages = vec![
            Message {
                id: prompt,
                ..card_message(sid, 1, Role::User, "many files")
            },
            card_message(sid, 2, Role::Assistant, "Done."),
        ];
        let files: Vec<_> = (0..55)
            .map(|i| card_file(cwd, &format!("src/f{i}.rs"), 1, 0, Owner::Own))
            .collect();
        let mut changes = HashMap::new();
        changes.insert(
            prompt,
            TurnChanges {
                prompt_id: Some(prompt),
                files,
                ..Default::default()
            },
        );
        let cards = cards_for_thread(
            &session,
            &messages,
            cwd,
            &changes,
            false,
            &mut ImageMap::default(),
            None,
            &HashSet::new(),
        );
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].files.len(), CARD_FILES);
        assert_eq!(cards[0].files_more, 5);
        assert_eq!((cards[0].added, cards[0].removed), (55, 0));
        assert_eq!(cards[0].files[44].path, "src/f44.rs");
    }

    #[test]
    fn an_edit_tool_call_makes_a_card_without_a_saved_log() {
        let cwd = Path::new("/w");
        let sid = SessionId::new();
        let session = created_session(WorkspaceId::new(), ProviderId::Claude);
        let prompt = Uuid::new_v4();
        let input = r#"{"file_path":"/w/src/a.rs","old_string":"a","new_string":"b\nc"}"#;
        let messages = vec![
            Message {
                id: prompt,
                ..card_message(sid, 1, Role::User, "edit")
            },
            Message {
                tool_name: Some("Edit".into()),
                tool_use_id: Some("call1".into()),
                tool_payload_json: Some(input.into()),
                ..card_message(sid, 2, Role::ToolCall, "")
            },
            Message {
                tool_name: Some("Edit".into()),
                tool_use_id: Some("call1".into()),
                tool_payload_json: Some("{}".into()),
                ..card_message(sid, 3, Role::ToolResult, "ok")
            },
            card_message(sid, 4, Role::Assistant, "Done."),
        ];
        let cards = cards_for_thread(
            &session,
            &messages,
            cwd,
            &HashMap::new(),
            false,
            &mut ImageMap::default(),
            None,
            &HashSet::new(),
        );
        assert_eq!(cards.len(), 1, "edits outside git still get a card");
        assert_eq!(cards[0].files.len(), 1);
        assert_eq!(cards[0].files[0].path, "src/a.rs");
        assert_eq!(cards[0].files[0].owner, RemoteOwner::Own);
        assert_eq!((cards[0].added, cards[0].removed), (2, 1));
    }

    #[test]
    fn an_older_background_check_keeps_its_checks_without_a_report() {
        let cwd = Path::new("/w");
        let sid = SessionId::new();
        let session = created_session(WorkspaceId::new(), ProviderId::Claude);
        let tool = |seq, name: &str, id: &str, role, payload: &str| Message {
            tool_name: Some(name.into()),
            tool_use_id: Some(id.into()),
            tool_payload_json: Some(payload.into()),
            ..card_message(sid, seq, role, "")
        };
        let edit = r#"{"file_path":"/w/src/a.rs","old_string":"a","new_string":"b"}"#;
        let messages = vec![
            card_message(sid, 1, Role::User, "build"),
            tool(2, "Edit", "e1", Role::ToolCall, edit),
            tool(3, "Edit", "e1", Role::ToolResult, "{}"),
            tool(
                4,
                "Bash",
                "c1",
                Role::ToolCall,
                r#"{"command":"cargo test"}"#,
            ),
            tool(
                5,
                "Bash",
                "c1",
                Role::ToolResult,
                r#"{"backgroundTaskId":"b1"}"#,
            ),
            card_message(sid, 6, Role::Assistant, "Started."),
            card_message(sid, 7, Role::User, "again"),
            tool(8, "Edit", "e2", Role::ToolCall, edit),
            tool(9, "Edit", "e2", Role::ToolResult, "{}"),
            card_message(sid, 10, Role::Assistant, "Done."),
        ];
        let cards = cards_for_thread(
            &session,
            &messages,
            cwd,
            &HashMap::new(),
            false,
            &mut ImageMap::default(),
            None,
            &HashSet::from(["c1".to_string()]),
        );
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].checks.len(), 1);
        assert_eq!(cards[0].checks[0].status, RemoteCheckStatus::Running);
    }

    #[test]
    fn a_checks_started_at_is_sent_in_millis() {
        let cwd = Path::new("/w");
        let sid = SessionId::new();
        let session = created_session(WorkspaceId::new(), ProviderId::Claude);
        let prompt = Uuid::new_v4();
        let started = time::OffsetDateTime::UNIX_EPOCH + time::Duration::seconds(100);
        let mut call = card_message(sid, 2, Role::ToolCall, "");
        call.tool_name = Some("Bash".into());
        call.tool_use_id = Some("c1".into());
        call.tool_payload_json = Some(r#"{"command":"cargo test"}"#.into());
        call.created_at = started;
        let mut result = card_message(
            sid,
            3,
            Role::ToolResult,
            "test result: ok. 3 passed; 0 failed",
        );
        result.tool_name = Some("Bash".into());
        result.tool_use_id = Some("c1".into());
        let messages = vec![
            Message {
                id: prompt,
                ..card_message(sid, 1, Role::User, "run")
            },
            call,
            result,
            card_message(
                sid,
                4,
                Role::Assistant,
                "Done.\n\n```checks\npass | unit | Unit tests | cargo test\n```",
            ),
        ];
        let mut changes = HashMap::new();
        changes.insert(
            prompt,
            TurnChanges {
                prompt_id: Some(prompt),
                files: vec![card_file(cwd, "src/a.rs", 1, 0, Owner::Own)],
                ..Default::default()
            },
        );
        let cards = cards_for_thread(
            &session,
            &messages,
            cwd,
            &changes,
            false,
            &mut ImageMap::default(),
            None,
            &HashSet::new(),
        );
        assert_eq!(cards.len(), 1);
        let check = &cards[0].checks[0];
        assert_eq!(check.name, "unit");
        assert_eq!(check.status, RemoteCheckStatus::Passed);
        assert_eq!(check.started_at, Some(super::millis(started)));
    }

    #[test]
    fn checks_with_no_file_change_do_not_make_a_card() {
        let sid = SessionId::new();
        let session = created_session(WorkspaceId::new(), ProviderId::Claude);
        let messages = vec![
            card_message(sid, 1, Role::User, "check only"),
            card_message(
                sid,
                2,
                Role::Assistant,
                "Done.\n\n```checks\npass | unit | Unit tests | cargo test\n```",
            ),
        ];
        assert!(cards_for_thread(
            &session,
            &messages,
            Path::new("/w"),
            &HashMap::new(),
            false,
            &mut ImageMap::default(),
            None,
            &HashSet::new()
        )
        .is_empty());
    }

    #[test]
    fn a_no_file_turn_with_a_check_that_ran_gets_a_card_and_demotes_an_older_one_to_a_row() {
        let sid = SessionId::new();
        let session = created_session(WorkspaceId::new(), ProviderId::Claude);
        let tool = |seq, name: &str, id: &str, role, payload: &str| Message {
            tool_name: Some(name.into()),
            tool_use_id: Some(id.into()),
            tool_payload_json: Some(payload.into()),
            ..card_message(sid, seq, role, "")
        };
        let messages = vec![
            card_message(sid, 1, Role::User, "test"),
            tool(
                2,
                "Bash",
                "c1",
                Role::ToolCall,
                r#"{"command":"cargo test"}"#,
            ),
            tool(
                3,
                "Bash",
                "c1",
                Role::ToolResult,
                "test result: ok. 1 passed; 0 failed",
            ),
            card_message(sid, 4, Role::Assistant, "done"),
            card_message(sid, 5, Role::User, "check"),
            tool(
                6,
                "Bash",
                "c2",
                Role::ToolCall,
                r#"{"command":"cargo test"}"#,
            ),
            tool(
                7,
                "Bash",
                "c2",
                Role::ToolResult,
                "test result: ok. 1 passed; 0 failed",
            ),
            card_message(
                sid,
                8,
                Role::Assistant,
                "done\n\n```checks\npass | tests | Tests | cargo test\n```",
            ),
        ];
        let cards = cards_for_thread(
            &session,
            &messages,
            Path::new("/w"),
            &HashMap::new(),
            false,
            &mut ImageMap::default(),
            None,
            &HashSet::new(),
        );
        assert_eq!(cards.len(), 2);
        assert_eq!(
            cards[0].checks.len(),
            1,
            "the older no-file turn stays a checks row"
        );
        assert!(cards[0].files.is_empty());
        assert_eq!(
            cards[1].checks.len(),
            1,
            "the newer turn takes the full card"
        );
        assert!(cards[1].files.is_empty());
    }

    #[tokio::test]
    async fn a_recorded_turn_sends_its_card_only_to_the_subscribed_session() {
        let (mut relay, _sid, dir) = relay();
        let ws = WorkspaceId::new();
        let root = dir.path().to_path_buf();
        let session = {
            let mut s = created_session(ws, ProviderId::Claude);
            s.workspace_id = ws;
            s
        };
        let sid = session.id;
        let prompt = Uuid::new_v4();
        let messages = vec![
            Message {
                id: prompt,
                ..card_message(sid, 1, Role::User, "edit it")
            },
            card_message(
                sid,
                2,
                Role::Assistant,
                "Done.\n\n```checks\nfail | e2e | Opens a session | npm run e2e\n```",
            ),
        ];
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::UpsertWorkspace(xade_core::Workspace {
                id: ws,
                root_path: root.clone(),
                display_name: "repo".into(),
                last_opened_at: time::OffsetDateTime::now_utc(),
                is_open: true,
            }))
            .unwrap();
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::InsertSessionWithMessages { session, messages })
            .unwrap();
        relay.deps.rewind.record_turn(
            sid,
            Some(prompt),
            2,
            &[card_file(&root, "src/a.rs", 3, 1, Owner::Unknown)],
        );
        relay.live.insert(sid, Live::new(SessionStatus::Idle));
        let out = relay
            .on_client(ClientMsg::Subscribe {
                id: sid.0.to_string(),
                kind: SessionKind::Single,
            })
            .await;
        let [HostMsg::SessionSnapshot { cards, .. }] = out.as_slice() else {
            panic!("no snapshot: {out:?}");
        };
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].prompt_id, prompt.to_string());
        let out = relay
            .on_client(ClientMsg::LoadOlder {
                id: sid.0.to_string(),
                kind: SessionKind::Single,
                cursors: vec![OlderCursor {
                    thread: None,
                    before_seq: 3,
                }],
            })
            .await;
        let [HostMsg::Older { pages, .. }] = out.as_slice() else {
            panic!("no older page: {out:?}");
        };
        assert_eq!(pages[0].cards.len(), 1);
        relay.clear_subscription();
        assert!(
            relay.on_turn_recorded(sid, Some(prompt)).await.is_empty(),
            "nothing is sent while unsubscribed"
        );

        relay.subscribed = Some((sid.0, SessionKind::Single));
        let out = relay.on_turn_recorded(sid, Some(prompt)).await;
        let [HostMsg::SessionEvent {
            event:
                RemoteDelta::Card {
                    member_id: None,
                    card,
                },
            ..
        }] = out.as_slice()
        else {
            panic!("no card: {out:?}");
        };
        assert_eq!(card.prompt_id, prompt.to_string());
        assert_eq!(card.end_seq, 2);
        assert_eq!(card.files[0].path, "src/a.rs");
        assert_eq!(card.files[0].owner, RemoteOwner::Unknown);
        assert_eq!((card.files[0].added, card.files[0].removed), (1, 1));
        assert_eq!(card.checks[0].name, "e2e");
        assert_eq!(card.checks[0].status, RemoteCheckStatus::Failed);
    }

    #[tokio::test]
    async fn an_ended_background_check_sends_its_card_again() {
        let (mut relay, _sid, dir) = relay();
        let ws = WorkspaceId::new();
        let session = created_session(ws, ProviderId::Claude);
        let sid = session.id;
        let tool = |seq, role, payload: &str| Message {
            tool_name: Some("Bash".into()),
            tool_use_id: Some("call-1".into()),
            tool_payload_json: Some(payload.into()),
            ..card_message(sid, seq, role, "")
        };
        let prompt = Uuid::new_v4();
        let messages = vec![
            Message {
                id: prompt,
                ..card_message(sid, 1, Role::User, "run it")
            },
            tool(2, Role::ToolCall, r#"{"command":"cargo test"}"#),
            tool(3, Role::ToolResult, r#"{"backgroundTaskId":"b1"}"#),
            card_message(
                sid,
                4,
                Role::Assistant,
                "Started.\n\n```checks\npass | tests | All | cargo test\n```",
            ),
        ];
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::UpsertWorkspace(xade_core::Workspace {
                id: ws,
                root_path: dir.path().to_path_buf(),
                display_name: "repo".into(),
                last_opened_at: time::OffsetDateTime::now_utc(),
                is_open: true,
            }))
            .unwrap();
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::InsertSessionWithMessages { session, messages })
            .unwrap();
        // A turn gets a card for the files it changed.
        let files = [card_file(dir.path(), "src/a.rs", 1, 0, Owner::Own)];
        relay.deps.rewind.record_turn(sid, Some(prompt), 4, &files);
        // Sharing starts while the check runs: the desktop seeds what it knows.
        let seeded = SeedSession {
            id: sid,
            workspace_id: ws,
            status: SessionStatus::Idle,
            auto_mode: false,
            provider: ProviderId::Claude,
            pending: None,
            running_checks: HashSet::from(["call-1".to_string()]),
        };
        relay.seed(seeded, None);
        let out = relay
            .on_client(ClientMsg::Subscribe {
                id: sid.0.to_string(),
                kind: SessionKind::Single,
            })
            .await;
        let [HostMsg::SessionSnapshot { cards, .. }] = out.as_slice() else {
            panic!("no snapshot: {out:?}");
        };
        assert_eq!(cards[0].checks[0].status, RemoteCheckStatus::Running);
        assert!(relay.refresh_checks().await.is_empty(), "nothing ended");

        let status = |out: &[HostMsg]| match out {
            [HostMsg::SessionEvent {
                event: RemoteDelta::Card { card, .. },
                ..
            }] => card.checks[0].status,
            other => panic!("no card: {other:?}"),
        };
        // The process goes while the check runs.
        relay.on_provider(
            sid,
            ProviderEvent::Exited { code: Some(1) },
            time::OffsetDateTime::now_utc(),
        );
        assert_eq!(
            status(&relay.refresh_checks().await),
            RemoteCheckStatus::Stopped
        );

        relay
            .deps
            .writer
            .send(xade_store::WriteOp::SetBackgroundEnd {
                session_id: sid,
                tool_use_id: "call-1".into(),
                end: xade_core::TaskEnd::Failed,
            })
            .unwrap();
        relay.on_provider(
            sid,
            ProviderEvent::TaskEnded {
                tool_use_id: "call-1".into(),
                end: xade_core::TaskEnd::Failed,
            },
            time::OffsetDateTime::now_utc(),
        );
        assert_eq!(
            status(&relay.refresh_checks().await),
            RemoteCheckStatus::Failed
        );
    }

    #[tokio::test]
    async fn refresh_checks_while_an_autonomous_turn_is_pending_keeps_turn_ones_card() {
        let (mut relay, _sid, dir) = relay();
        let ws = WorkspaceId::new();
        let session = created_session(ws, ProviderId::Claude);
        let sid = session.id;
        let tool = |seq, role, payload: &str| Message {
            tool_name: Some("Bash".into()),
            tool_use_id: Some("call-1".into()),
            tool_payload_json: Some(payload.into()),
            ..card_message(sid, seq, role, "")
        };
        let prompt = Uuid::new_v4();
        let messages = vec![
            Message {
                id: prompt,
                ..card_message(sid, 1, Role::User, "run it")
            },
            tool(2, Role::ToolCall, r#"{"command":"cargo test"}"#),
            tool(3, Role::ToolResult, r#"{"backgroundTaskId":"b1"}"#),
            card_message(
                sid,
                4,
                Role::Assistant,
                "Started.\n\n```checks\npass | tests | All | cargo test\n```",
            ),
        ];
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::UpsertWorkspace(xade_core::Workspace {
                id: ws,
                root_path: dir.path().to_path_buf(),
                display_name: "repo".into(),
                last_opened_at: time::OffsetDateTime::now_utc(),
                is_open: true,
            }))
            .unwrap();
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::InsertSessionWithMessages { session, messages })
            .unwrap();
        let files = [card_file(dir.path(), "src/a.rs", 1, 0, Owner::Own)];
        relay.deps.rewind.record_turn(sid, Some(prompt), 4, &files);
        let mut live = Live::new(SessionStatus::Streaming);
        live.pending_turn_start = true;
        relay.live.insert(sid, live);
        relay.subscribed = Some((sid.0, SessionKind::Single));
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::SetBackgroundEnd {
                session_id: sid,
                tool_use_id: "call-1".into(),
                end: xade_core::TaskEnd::Completed,
            })
            .unwrap();
        relay.on_provider(
            sid,
            ProviderEvent::TaskEnded {
                tool_use_id: "call-1".into(),
                end: xade_core::TaskEnd::Completed,
            },
            time::OffsetDateTime::now_utc(),
        );
        let out = relay.refresh_checks().await;
        let [HostMsg::SessionEvent {
            event: RemoteDelta::Card { card, .. },
            ..
        }] = out.as_slice()
        else {
            panic!("Turn 1's card must still be sent: {out:?}");
        };
        assert_eq!(card.prompt_id, prompt.to_string());
        assert_eq!(card.end_seq, 4);
        assert_eq!(card.files[0].path, "src/a.rs");
        assert_eq!(card.checks.len(), 1);
        assert_eq!(card.checks[0].name, "tests");
    }

    #[tokio::test]
    async fn a_members_recorded_turn_sends_a_member_card() {
        let (mut relay, _sid, dir) = relay();
        let ws = WorkspaceId::new();
        let root = dir.path().to_path_buf();
        let mid = MultiSessionId::new();
        let mut session = created_session(ws, ProviderId::Claude);
        session.agent_handle = Some("neon".into());
        let sid = session.id;
        let prompt = Uuid::new_v4();
        let messages = vec![
            Message {
                id: prompt,
                ..card_message(sid, 1, Role::User, "edit it")
            },
            card_message(sid, 2, Role::Assistant, "Done."),
        ];
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::UpsertWorkspace(xade_core::Workspace {
                id: ws,
                root_path: root.clone(),
                display_name: "repo".into(),
                last_opened_at: time::OffsetDateTime::now_utc(),
                is_open: true,
            }))
            .unwrap();
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::InsertSessionWithMessages { session, messages })
            .unwrap();
        relay.deps.rewind.record_turn(
            sid,
            Some(prompt),
            2,
            &[card_file(&root, "src/a.rs", 1, 0, Owner::Own)],
        );
        let mut live = Live::new(SessionStatus::Idle);
        live.member_of = Some((mid, "neon".into()));
        relay.live.insert(sid, live);
        relay.subscribed = Some((mid.0, SessionKind::Multi));
        let out = relay.on_turn_recorded(sid, Some(prompt)).await;
        let [HostMsg::SessionEvent {
            id,
            event:
                RemoteDelta::Card {
                    member_id: Some(member),
                    card,
                },
            ..
        }] = out.as_slice()
        else {
            panic!("no member card: {out:?}");
        };
        assert_eq!(*id, mid.0.to_string());
        assert_eq!(*member, sid.0.to_string());
        assert_eq!(card.files[0].path, "src/a.rs");
    }

    #[tokio::test]
    async fn snapshot_stale_before_follows_edits_and_restarts() {
        let (relay, _sid, dir) = relay();
        let ws = WorkspaceId::new();
        let root = dir.path().join("repo");
        let session = {
            let mut s = created_session(ws, ProviderId::Claude);
            s.workspace_id = ws;
            s
        };
        let sid = session.id;
        let messages = vec![
            card_message(sid, 1, Role::User, "hi"),
            card_message(sid, 2, Role::Assistant, "done"),
        ];
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::UpsertWorkspace(xade_core::Workspace {
                id: ws,
                root_path: root.clone(),
                display_name: "repo".into(),
                last_opened_at: time::OffsetDateTime::now_utc(),
                is_open: true,
            }))
            .unwrap();
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::InsertSessionWithMessages { session, messages })
            .unwrap();
        let (tx, rx) = tokio::sync::watch::channel(StaleTimes {
            app_started_at: 1_000,
            edits: HashMap::new(),
            files: HashMap::new(),
        });
        let mut relay = relay.with_stale(rx);
        let subscribe = || ClientMsg::Subscribe {
            id: sid.0.to_string(),
            kind: SessionKind::Single,
        };
        let stale_of = |msg: &HostMsg| match msg {
            HostMsg::SessionSnapshot { stale_before, .. } => *stale_before,
            other => panic!("not a snapshot: {other:?}"),
        };
        let out = relay.on_client(subscribe()).await;
        assert_eq!(stale_of(&out[0]), Some(1_000), "before any edit");

        let mut edits = HashMap::new();
        edits.insert(root.clone(), 2_000);
        tx.send(StaleTimes {
            app_started_at: 1_000,
            edits: edits.clone(),
            files: HashMap::new(),
        })
        .unwrap();
        let out = relay.on_client(subscribe()).await;
        assert_eq!(stale_of(&out[0]), Some(2_000), "after an edit");

        tx.send(StaleTimes {
            app_started_at: 3_000,
            edits,
            files: HashMap::new(),
        })
        .unwrap();
        let out = relay.on_client(subscribe()).await;
        assert_eq!(stale_of(&out[0]), Some(3_000), "after a restart");
    }

    #[tokio::test]
    async fn a_stale_delta_goes_only_to_the_subscribed_session_and_only_on_change() {
        let (relay, _sid, dir) = relay();
        let ws = WorkspaceId::new();
        let root = dir.path().join("repo");
        let session = {
            let mut s = created_session(ws, ProviderId::Claude);
            s.workspace_id = ws;
            s
        };
        let sid = session.id;
        let messages = vec![
            card_message(sid, 1, Role::User, "hi"),
            card_message(sid, 2, Role::Assistant, "done"),
        ];
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::UpsertWorkspace(xade_core::Workspace {
                id: ws,
                root_path: root.clone(),
                display_name: "repo".into(),
                last_opened_at: time::OffsetDateTime::now_utc(),
                is_open: true,
            }))
            .unwrap();
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::InsertSessionWithMessages { session, messages })
            .unwrap();
        let (tx, rx) = tokio::sync::watch::channel(StaleTimes {
            app_started_at: 1_000,
            edits: HashMap::new(),
            files: HashMap::new(),
        });
        let mut relay = relay.with_stale(rx);
        assert!(
            relay.on_stale_changed().is_empty(),
            "nothing while unsubscribed"
        );
        relay
            .on_client(ClientMsg::Subscribe {
                id: sid.0.to_string(),
                kind: SessionKind::Single,
            })
            .await;
        assert!(
            relay.on_stale_changed().is_empty(),
            "the snapshot already carries this value"
        );

        let mut other = HashMap::new();
        other.insert(PathBuf::from("/some/other/workspace"), 9_000);
        tx.send(StaleTimes {
            app_started_at: 1_000,
            edits: other,
            files: HashMap::new(),
        })
        .unwrap();
        assert!(
            relay.on_stale_changed().is_empty(),
            "another workspace's edit does not change this session"
        );

        let mut edits = HashMap::new();
        edits.insert(root.clone(), 2_000);
        tx.send(StaleTimes {
            app_started_at: 1_000,
            edits: edits.clone(),
            files: HashMap::new(),
        })
        .unwrap();
        let out = relay.on_stale_changed();
        let [HostMsg::SessionEvent {
            id,
            kind,
            event: RemoteDelta::StaleBefore { at, .. },
        }] = out.as_slice()
        else {
            panic!("no stale delta: {out:?}");
        };
        assert_eq!(id, &sid.0.to_string());
        assert_eq!(*kind, SessionKind::Single);
        assert_eq!(*at, 2_000);
        assert!(relay.on_stale_changed().is_empty(), "only on change");

        // A team shares its workspace time; the delta carries no member id.
        let mid = MultiSessionId::new();
        relay.subscribed = Some((mid.0, SessionKind::Multi));
        relay.subscribed_stale = Some((root.clone(), 2_000, 1_000));
        edits.insert(root.clone(), 3_000);
        tx.send(StaleTimes {
            app_started_at: 1_000,
            edits: edits.clone(),
            files: HashMap::new(),
        })
        .unwrap();
        let out = relay.on_stale_changed();
        let [HostMsg::SessionEvent {
            id,
            kind,
            event: RemoteDelta::StaleBefore { at, .. },
        }] = out.as_slice()
        else {
            panic!("no team stale delta: {out:?}");
        };
        assert_eq!(id, &mid.0.to_string());
        assert_eq!(*kind, SessionKind::Multi);
        assert_eq!(*at, 3_000);
        relay.clear_subscription();
        edits.insert(root, 4_000);
        tx.send(StaleTimes {
            app_started_at: 1_000,
            edits,
            files: HashMap::new(),
        })
        .unwrap();
        assert!(relay.on_stale_changed().is_empty());
    }

    #[tokio::test]
    async fn a_recorded_turn_sends_its_card_when_a_newer_prompt_is_already_stored() {
        let (mut relay, _sid, dir) = relay();
        let ws = WorkspaceId::new();
        let root = dir.path().to_path_buf();
        let session = {
            let mut s = created_session(ws, ProviderId::Claude);
            s.workspace_id = ws;
            s
        };
        let sid = session.id;
        let prompt_a = Uuid::new_v4();
        let prompt_b = Uuid::new_v4();
        let messages = vec![
            Message {
                id: prompt_a,
                ..card_message(sid, 1, Role::User, "first")
            },
            card_message(sid, 2, Role::Assistant, "First done."),
            Message {
                id: prompt_b,
                ..card_message(sid, 3, Role::User, "queued next")
            },
        ];
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::UpsertWorkspace(xade_core::Workspace {
                id: ws,
                root_path: root.clone(),
                display_name: "repo".into(),
                last_opened_at: time::OffsetDateTime::now_utc(),
                is_open: true,
            }))
            .unwrap();
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::InsertSessionWithMessages { session, messages })
            .unwrap();
        relay.deps.rewind.record_turn(
            sid,
            Some(prompt_a),
            2,
            &[card_file(&root, "src/a.rs", 1, 0, Owner::Own)],
        );
        relay.live.insert(sid, Live::new(SessionStatus::Idle));
        relay.subscribed = Some((sid.0, SessionKind::Single));
        // The newer queued prompt B is already stored, so the last turn is B's.
        let out = relay.on_turn_recorded(sid, Some(prompt_a)).await;
        let [HostMsg::SessionEvent {
            event: RemoteDelta::Card { card, .. },
            ..
        }] = out.as_slice()
        else {
            panic!("no card for turn A: {out:?}");
        };
        assert_eq!(card.prompt_id, prompt_a.to_string());
        assert_eq!(card.end_seq, 2);
        assert!(
            relay.on_turn_recorded(sid, Some(prompt_b)).await.is_empty(),
            "prompt B has no card yet"
        );
    }

    #[test]
    fn fit_thread_counts_cards_in_its_budget() {
        let messages: Vec<RemoteMessage> = (1..=5)
            .map(|i| RemoteMessage {
                id: format!("m{i}"),
                seq: i,
                role: RemoteRole::User,
                text: "x".repeat(100),
                body: None,
                images: Vec::new(),
                thinking: None,
                tool_name: None,
                tool_use_id: None,
                tool_payload: None,
                is_error: false,
                created_at: 1,
                sender_handle: None,
                starts_turn: false,
            })
            .collect();
        let card = RemoteCard {
            prompt_id: "p".into(),
            end_seq: 5,
            checks: vec![],
            checks_off: false,
            files: (0..CARD_FILES)
                .map(|i| RemoteCardFile {
                    path: format!("src/{i}.rs"),
                    added: 1,
                    removed: 0,
                    owner: RemoteOwner::Own,
                })
                .collect(),
            files_more: 0,
            added: CARD_FILES,
            removed: 0,
            picture: None,
            picture_before: None,
        };
        let budget = 4096;
        let mut msgs = messages;
        let mut cards = vec![card];
        fit_thread(&mut msgs, &mut cards, budget);
        let total: usize =
            msgs.iter().map(weight).sum::<usize>() + cards.iter().map(card_weight).sum::<usize>();
        assert!(total <= budget, "{total}");
        assert!(msgs.iter().any(|m| m.seq == 5), "newest message kept");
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
                starts_turn: false,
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

    async fn next_image(rx: &mut tokio::sync::mpsc::UnboundedReceiver<ImageDelivery>) -> HostMsg {
        tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("image result in time")
            .expect("image channel open")
            .msg
    }

    fn test_png(path: &Path, width: u32, height: u32) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        ::image::RgbaImage::from_pixel(width, height, ::image::Rgba([20, 140, 220, 255]))
            .save(path)
            .unwrap();
    }

    fn xade_ids(text: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut rest = text;
        while let Some(at) = rest.find("xade-image:") {
            rest = &rest[at + "xade-image:".len()..];
            let end = rest
                .find(|c: char| !c.is_ascii_alphanumeric())
                .unwrap_or(rest.len());
            if end > 0 {
                out.push(rest[..end].to_string());
            }
        }
        out
    }

    fn relay_for_db(dir: &Path) -> Relay {
        let db = dir.join("xade.db");
        let writer = xade_store::StoreWriter::spawn(&db).expect("writer");
        let reader = StoreReader::open(&db).expect("reader");
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let rewind = Arc::new(RewindStore::new(dir.join("rewind")));
        Relay::new(
            Deps {
                reader,
                writer,
                cmd_tx,
                rewind,
                snapshots: Default::default(),
            },
            Seed::default(),
            tokio::sync::watch::channel(super::super::Launch::default()).1,
        )
    }

    #[test]
    fn markdown_images_and_svgs_rewrite_behind_opaque_ids_and_code_stays() {
        let dir = tempfile::tempdir().unwrap();
        test_png(&dir.path().join("before.png"), 4, 2);
        let cwd = dir.path();
        let sid = SessionId::new();
        let mut images = ImageMap::default();
        let prompt = Uuid::new_v4();
        let text = "Look @before.png\n\nDone.\n\n![Before](before.png)\n\n```svg Chart\n<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 4 2\"><rect width=\"1\" height=\"1\"/></svg>\n```\n\n```rust\nlet markdown = \"![not an image](before.png)\";\n```\n\n```checks\npass | unit | Unit tests | cargo test\n```";
        let user = Message {
            id: prompt,
            session_id: sid,
            seq: 1,
            role: Role::User,
            content_text: "see @before.png".into(),
            thinking_text: None,
            tool_name: None,
            tool_use_id: None,
            tool_payload_json: None,
            is_error: false,
            created_at: time::OffsetDateTime::now_utc(),
            provider_id: None,
            sender_handle: None,
            starts_turn: false,
        };
        let user_wire = remote_message(&user, cwd, &mut images);
        assert_eq!(user_wire.images.len(), 1);
        let entry = images.get(&user_wire.images[0]).expect("attachment id");
        assert_eq!(entry.key, MediaKey::File(cwd.join("before.png")));

        let assistant = Message {
            id: Uuid::new_v4(),
            session_id: sid,
            seq: 2,
            role: Role::Assistant,
            content_text: text.into(),
            thinking_text: None,
            tool_name: None,
            tool_use_id: None,
            tool_payload_json: None,
            is_error: false,
            created_at: time::OffsetDateTime::now_utc(),
            provider_id: None,
            sender_handle: None,
            starts_turn: false,
        };
        let wire = remote_message(&assistant, cwd, &mut images);
        assert!(wire.text.contains("![Before](xade-image:"), "{}", wire.text);
        assert!(wire.text.contains("![Chart](xade-image:"), "{}", wire.text);
        assert!(
            wire.text.contains("![not an image](before.png)"),
            "{}",
            wire.text
        );
        assert!(!wire.text.contains("![Before](before.png)"));
        let ids = xade_ids(&wire.text);
        assert_eq!(ids.len(), 2);
        for id in &ids {
            assert!(!id.contains('/') && !id.contains('.') && !id.contains("before"));
            assert!(images.get(id).is_some());
        }
        let body = wire.body.as_deref().unwrap();
        assert!(body.contains("![Before](xade-image:"));
        assert!(body.contains("![not an image](before.png)"));
        assert!(body.contains("![Chart](xade-image:"));
        let svg_id = xade_ids(body)[1].clone();
        let svg_entry = images.get(&svg_id).unwrap();
        assert!(matches!(svg_entry.key, MediaKey::Svg(_)));
        assert!(svg_entry.source.as_deref().unwrap().contains("<svg"));

        // Team broadcasts rewrite the same way.
        let team = TeamMessage {
            id: Uuid::new_v4(),
            multi_session_id: MultiSessionId::new(),
            seq: 1,
            kind: TeamMessageKind::Broadcast {
                sender_handle: "neon".into(),
                sender_provider: ProviderId::Grok,
                targets: vec!["opus".into()],
                delivery: None,
                requested: Vec::new(),
            },
            content_text: "![Chart](before.png)".into(),
            created_at: time::OffsetDateTime::now_utc(),
        };
        let team_wire = remote_team_message(&team, cwd, &mut images);
        assert!(team_wire.text.contains("![Chart](xade-image:"));
        assert!(!team_wire.text.contains("before.png"));

        // Live final assistant text gets ids too; tool results never do.
        let live = live_assistant_message(
            "![Live](before.png)",
            time::OffsetDateTime::now_utc(),
            cwd,
            &mut images,
        );
        assert!(live.text.contains("![Live](xade-image:"));
        let brackets = rewrite_markdown_images(r"![a \[b](before.png)", cwd, &mut images);
        assert!(
            brackets.contains("![a \\[b](xade-image:"),
            "escaped alt: {brackets}"
        );
        let before_tool = images.len();
        let tool = Message {
            role: Role::ToolResult,
            content_text: "![Shot](before.png)\n\n```svg\n<svg/>\n```".into(),
            ..assistant
        };
        let tool_wire = remote_message(&tool, cwd, &mut images);
        assert_eq!(tool_wire.text, "![Shot](before.png)\n\n```svg\n<svg/>\n```");
        assert!(tool_wire.images.is_empty());
        assert_eq!(images.len(), before_tool, "tool results map no image");
    }

    #[tokio::test]
    async fn load_image_answers_pixels_and_refuses_unknown_outside_and_cleared_ids() {
        let dir = tempfile::tempdir().unwrap();
        let ws = WorkspaceId::new();
        let root = dir.path().join("repo");
        test_png(&root.join("before.png"), 6, 4);
        let session = {
            let mut s = created_session(ws, ProviderId::Claude);
            s.workspace_id = ws;
            s
        };
        let sid = session.id;
        let prompt = Uuid::new_v4();
        let messages = vec![
            Message {
                id: prompt,
                ..card_message(sid, 1, Role::User, "look")
            },
            card_message(
                sid,
                2,
                Role::Assistant,
                "![pic](before.png)\n\n![secret](/etc/hosts)",
            ),
        ];
        let relay = relay_for_db(dir.path());
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::UpsertWorkspace(xade_core::Workspace {
                id: ws,
                root_path: root.clone(),
                display_name: "repo".into(),
                last_opened_at: time::OffsetDateTime::now_utc(),
                is_open: true,
            }))
            .unwrap();
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::InsertSessionWithMessages { session, messages })
            .unwrap();
        let mut relay = relay;
        let mut image_rx = relay.take_image_rx().expect("image receiver");
        relay.live.insert(sid, Live::new(SessionStatus::Idle));
        let out = relay
            .on_client(ClientMsg::Subscribe {
                id: sid.0.to_string(),
                kind: SessionKind::Single,
            })
            .await;
        let [HostMsg::SessionSnapshot { messages, .. }] = out.as_slice() else {
            panic!("no snapshot");
        };
        let text = &messages[1].text;
        assert!(text.contains("![pic](xade-image:"));
        assert!(text.contains("![secret](xade-image:"));
        assert!(!text.contains("before.png"));
        assert!(!text.contains("/etc/hosts"));
        let ids = xade_ids(text);
        let good = ids[0].clone();
        let outside = ids[1].clone();
        for id in [&good, &outside] {
            assert!(!id.contains('/') && !id.contains('.'));
        }
        let queued = relay
            .on_client(ClientMsg::LoadImage {
                image_id: good.clone(),
                full: false,
            })
            .await;
        assert!(queued.is_empty(), "load is queued, not answered inline");
        let reply = next_image(&mut image_rx).await;
        let HostMsg::Image {
            image_id,
            full,
            width,
            height,
            mime,
            data,
        } = reply
        else {
            panic!("no image: {reply:?}");
        };
        assert_eq!(image_id, good);
        assert!(!full);
        assert_eq!((width, height), (6, 4));
        assert_eq!(mime, "image/jpeg");
        assert!(!data.is_empty());
        // Full asks for the same opaque id.
        assert!(relay
            .on_client(ClientMsg::LoadImage {
                image_id: good.clone(),
                full: true,
            })
            .await
            .is_empty());
        assert!(matches!(
            next_image(&mut image_rx).await,
            HostMsg::Image { full: true, .. }
        ));
        // A path outside the session folder never reads.
        let outside_reply = relay
            .on_client(ClientMsg::LoadImage {
                image_id: outside,
                full: false,
            })
            .await;
        assert!(matches!(
            outside_reply.as_slice(),
            [HostMsg::ImageFailed { .. }]
        ));
        // Unknown ids fail.
        let unknown = relay
            .on_client(ClientMsg::LoadImage {
                image_id: "no-such-image".into(),
                full: false,
            })
            .await;
        assert!(matches!(unknown.as_slice(), [HostMsg::ImageFailed { .. }]));
        // Clearing the subscription forgets every id.
        relay.clear_subscription();
        let cleared = relay
            .on_client(ClientMsg::LoadImage {
                image_id: good,
                full: false,
            })
            .await;
        assert!(matches!(cleared.as_slice(), [HostMsg::ImageFailed { .. }]));
    }

    #[test]
    fn a_cards_picture_follows_the_desktop_choice_and_before_after_pairs_carry_two_ids() {
        let cwd = Path::new("/w");
        let sid = SessionId::new();
        let session = created_session(WorkspaceId::new(), ProviderId::Claude);
        let prompt = Uuid::new_v4();
        let messages = vec![
            Message {
                id: prompt,
                ..card_message(sid, 1, Role::User, "change")
            },
            card_message(
                sid,
                2,
                Role::Assistant,
                "Done.\n\n![Before fix](before.png)\n\n![After fix](after.png)\n\n```checks\npass | unit | Unit tests | cargo test\n```",
            ),
        ];
        let mut changes = HashMap::new();
        changes.insert(
            prompt,
            TurnChanges {
                prompt_id: Some(prompt),
                files: vec![card_file(cwd, "src/a.rs", 1, 0, Owner::Own)],
                ..Default::default()
            },
        );
        let mut images = ImageMap::default();
        let cards = cards_for_thread(
            &session,
            &messages,
            cwd,
            &changes,
            false,
            &mut images,
            None,
            &HashSet::new(),
        );
        assert_eq!(cards.len(), 1);
        let card = &cards[0];
        let after = card.picture.as_ref().expect("After picture");
        let before = card.picture_before.as_ref().expect("Before picture");
        assert_eq!(
            images.get(after).unwrap().key,
            MediaKey::File(cwd.join("after.png"))
        );
        assert_eq!(
            images.get(before).unwrap().key,
            MediaKey::File(cwd.join("before.png"))
        );

        // PictureOnly cards take the last visual, including an SVG fence.
        let svg_prompt = Uuid::new_v4();
        let svg_messages = vec![
            Message {
                id: svg_prompt,
                ..card_message(sid, 1, Role::User, "draw")
            },
            card_message(
                sid,
                2,
                Role::Assistant,
                "```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 4 2\"><rect width=\"1\" height=\"1\"/></svg>\n```\n\n```checks\npass | unit | Unit tests | cargo test\n```",
            ),
        ];
        let mut images = ImageMap::default();
        let cards = cards_for_thread(
            &session,
            &svg_messages,
            cwd,
            &HashMap::new(),
            false,
            &mut images,
            None,
            &HashSet::new(),
        );
        assert_eq!(cards.len(), 1);
        let picture = cards[0].picture.as_ref().expect("SVG picture");
        assert!(matches!(images.get(picture).unwrap().key, MediaKey::Svg(_)));
        assert!(cards[0].picture_before.is_none());
    }

    #[tokio::test]
    async fn snapshot_images_are_kept_per_page_and_survive_older_pages() {
        let dir = tempfile::tempdir().unwrap();
        let ws = WorkspaceId::new();
        let root = dir.path().join("repo");
        test_png(&root.join("a.png"), 4, 3);
        let session = {
            let mut s = created_session(ws, ProviderId::Claude);
            s.workspace_id = ws;
            s
        };
        let sid = session.id;
        let prompt = Uuid::new_v4();
        let messages = vec![
            Message {
                id: prompt,
                ..card_message(sid, 1, Role::User, "look")
            },
            card_message(sid, 2, Role::Assistant, "![a](a.png)"),
            card_message(sid, 3, Role::User, "more"),
        ];
        let relay = relay_for_db(dir.path());
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::UpsertWorkspace(xade_core::Workspace {
                id: ws,
                root_path: root.clone(),
                display_name: "repo".into(),
                last_opened_at: time::OffsetDateTime::now_utc(),
                is_open: true,
            }))
            .unwrap();
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::InsertSessionWithMessages { session, messages })
            .unwrap();
        let mut relay = relay;
        let mut image_rx = relay.take_image_rx().expect("image receiver");
        relay.live.insert(sid, Live::new(SessionStatus::Idle));
        let out = relay
            .on_client(ClientMsg::Subscribe {
                id: sid.0.to_string(),
                kind: SessionKind::Single,
            })
            .await;
        let [HostMsg::SessionSnapshot { messages: page, .. }] = out.as_slice() else {
            panic!("no snapshot");
        };
        assert_eq!(page.len(), 3, "{out:?}");
        let id = xade_ids(&page[1].text)[0].clone();
        assert!(relay
            .on_client(ClientMsg::LoadImage {
                image_id: id.clone(),
                full: false
            })
            .await
            .is_empty());
        assert!(matches!(
            next_image(&mut image_rx).await,
            HostMsg::Image { .. }
        ));
        let older = relay
            .on_client(ClientMsg::LoadOlder {
                id: sid.0.to_string(),
                kind: SessionKind::Single,
                cursors: vec![OlderCursor {
                    thread: None,
                    before_seq: 3,
                }],
            })
            .await;
        let [HostMsg::Older { pages, .. }] = older.as_slice() else {
            panic!("no older");
        };
        assert_eq!(pages[0].messages.len(), 2);
        assert!(pages[0].messages[1].text.contains("xade-image:"));
    }

    #[tokio::test]
    async fn a_stalled_image_does_not_block_ping_and_clearing_drops_its_late_result() {
        use std::io::Read;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (accepted_tx, accepted_rx) = tokio::sync::oneshot::channel::<()>();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let _ = accepted_tx.send(());
                let _ = release_rx.recv_timeout(Duration::from_secs(5));
                drop(stream);
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let mut relay = relay_for_db(dir.path());
        relay.subscribed = Some((Uuid::new_v4(), SessionKind::Single));
        let id = relay.lock_images().add(
            MediaKey::Url(format!("http://{addr}/stall")),
            None,
            Path::new("/w"),
        );
        let mut image_rx = relay.take_image_rx().expect("image receiver");
        let started = Instant::now();
        let queued = relay
            .on_client(ClientMsg::LoadImage {
                image_id: id.clone(),
                full: false,
            })
            .await;
        assert!(queued.is_empty());
        assert!(
            started.elapsed() < Duration::from_millis(250),
            "LoadImage returned at once: {:?}",
            started.elapsed()
        );
        // The stalled request reaches the server and waits there.
        tokio::time::timeout(Duration::from_secs(2), accepted_rx)
            .await
            .expect("server saw the request")
            .expect("server accepted");
        // The waiting queue is bounded: extra requests fail at once instead of piling up.
        for _ in 0..crate::remote::image::MAX_IMAGE_QUEUE {
            assert!(relay
                .on_client(ClientMsg::LoadImage {
                    image_id: id.clone(),
                    full: false,
                })
                .await
                .is_empty());
        }
        assert!(matches!(
            relay
                .on_client(ClientMsg::LoadImage {
                    image_id: id,
                    full: false,
                })
                .await
                .as_slice(),
            [HostMsg::ImageFailed { full: false, .. }]
        ));
        let started = Instant::now();
        let pong = relay.on_client(ClientMsg::Ping).await;
        assert_eq!(pong, vec![HostMsg::Ping]);
        assert!(
            started.elapsed() < Duration::from_millis(250),
            "Ping answered at once: {:?}",
            started.elapsed()
        );
        // Clearing the subscription drops the queued/in-flight job's late result.
        relay.clear_subscription();
        drop(release_tx);
        assert!(
            tokio::time::timeout(Duration::from_millis(400), image_rx.recv())
                .await
                .is_err(),
            "late result was dropped"
        );
        server.join().unwrap();
    }

    #[tokio::test]
    async fn a_lockfile_only_edit_sends_the_delta_and_leaves_files_before_alone() {
        let (relay, _sid, dir) = relay();
        let ws = WorkspaceId::new();
        let root = dir.path().join("repo");
        let session = {
            let mut s = created_session(ws, ProviderId::Claude);
            s.workspace_id = ws;
            s
        };
        let sid = session.id;
        let messages = vec![
            card_message(sid, 1, Role::User, "hi"),
            card_message(sid, 2, Role::Assistant, "done"),
        ];
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::UpsertWorkspace(xade_core::Workspace {
                id: ws,
                root_path: root.clone(),
                display_name: "repo".into(),
                last_opened_at: time::OffsetDateTime::now_utc(),
                is_open: true,
            }))
            .unwrap();
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::InsertSessionWithMessages { session, messages })
            .unwrap();
        let (tx, rx) = tokio::sync::watch::channel(StaleTimes {
            app_started_at: 1_000,
            edits: HashMap::new(),
            files: HashMap::new(),
        });
        let mut relay = relay.with_stale(rx);
        let out = relay
            .on_client(ClientMsg::Subscribe {
                id: sid.0.to_string(),
                kind: SessionKind::Single,
            })
            .await;
        let [HostMsg::SessionSnapshot {
            stale_before,
            files_before,
            ..
        }] = out.as_slice()
        else {
            panic!("no snapshot: {out:?}");
        };
        assert_eq!(*stale_before, Some(1_000));
        assert_eq!(*files_before, Some(1_000));

        let mut edits = HashMap::new();
        edits.insert(root.clone(), 2_000);
        tx.send(StaleTimes {
            app_started_at: 1_000,
            edits: edits.clone(),
            files: HashMap::new(),
        })
        .unwrap();
        let out = relay.on_stale_changed();
        let [HostMsg::SessionEvent {
            event: RemoteDelta::StaleBefore { at, files_before },
            ..
        }] = out.as_slice()
        else {
            panic!("no stale delta: {out:?}");
        };
        assert_eq!(*at, 2_000);
        assert_eq!(*files_before, Some(1_000), "a lockfile-only edit");

        let mut files = HashMap::new();
        files.insert(root.clone(), 3_000);
        edits.insert(root, 3_000);
        tx.send(StaleTimes {
            app_started_at: 1_000,
            edits,
            files,
        })
        .unwrap();
        let out = relay.on_stale_changed();
        let [HostMsg::SessionEvent {
            event: RemoteDelta::StaleBefore { at, files_before },
            ..
        }] = out.as_slice()
        else {
            panic!("no stale delta: {out:?}");
        };
        assert_eq!(*at, 3_000);
        assert_eq!(*files_before, Some(3_000), "a source edit");
    }

    #[test]
    fn a_skipped_turn_advances_check_state_for_a_kept_card() {
        let cwd = Path::new("/w");
        let sid = SessionId::new();
        let session = created_session(WorkspaceId::new(), ProviderId::Claude);
        let prompt1 = Uuid::new_v4();
        let prompt2 = Uuid::new_v4();
        let base = time::OffsetDateTime::UNIX_EPOCH + time::Duration::seconds(100);
        let mut cd_call = card_message(sid, 2, Role::ToolCall, "");
        cd_call.tool_name = Some("Bash".into());
        cd_call.tool_use_id = Some("c1".into());
        cd_call.tool_payload_json = Some(r#"{"command":"cd /other"}"#.into());
        cd_call.created_at = base;
        let mut cd_result = card_message(sid, 3, Role::ToolResult, "");
        cd_result.tool_name = Some("Bash".into());
        cd_result.tool_use_id = Some("c1".into());
        cd_result.created_at = base + time::Duration::seconds(1);
        let mut test_call = card_message(sid, 6, Role::ToolCall, "");
        test_call.tool_name = Some("Bash".into());
        test_call.tool_use_id = Some("c2".into());
        test_call.tool_payload_json = Some(r#"{"command":"cargo test"}"#.into());
        test_call.created_at = base + time::Duration::seconds(10);
        let mut test_result = card_message(
            sid,
            7,
            Role::ToolResult,
            "test result: ok. 1 passed; 0 failed",
        );
        test_result.tool_name = Some("Bash".into());
        test_result.tool_use_id = Some("c2".into());
        test_result.created_at = base + time::Duration::seconds(11);
        let mut reply = card_message(
            sid,
            8,
            Role::Assistant,
            "Done.\n\n```checks\npass | tests | Tests | cd /other && cargo test\n```",
        );
        reply.created_at = base + time::Duration::seconds(12);
        let messages = vec![
            Message {
                id: prompt1,
                ..card_message(sid, 1, Role::User, "first")
            },
            cd_call,
            cd_result,
            card_message(sid, 4, Role::Assistant, "Moved."),
            Message {
                id: prompt2,
                ..card_message(sid, 5, Role::User, "test")
            },
            test_call,
            test_result,
            reply,
        ];
        let mut changes = HashMap::new();
        changes.insert(
            prompt1,
            TurnChanges {
                prompt_id: Some(prompt1),
                files: vec![card_file(cwd, "first.rs", 1, 0, Owner::Own)],
                ..Default::default()
            },
        );
        changes.insert(
            prompt2,
            TurnChanges {
                prompt_id: Some(prompt2),
                files: vec![card_file(cwd, "second.rs", 1, 0, Owner::Own)],
                ..Default::default()
            },
        );
        let keep = HashSet::from([8_i64]);
        let cards = cards_for_thread(
            &session,
            &messages,
            cwd,
            &changes,
            false,
            &mut ImageMap::default(),
            Some(&keep),
            &HashSet::new(),
        );
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].prompt_id, prompt2.to_string());
        assert_eq!(cards[0].checks.len(), 1);
        assert_eq!(cards[0].checks[0].name, "tests");
        assert_eq!(
            cards[0].checks[0].status,
            RemoteCheckStatus::Passed,
            "the skipped turn still carried Claude into /other"
        );
    }

    fn permission(sid: SessionId, id: &str) -> RemotePermission {
        RemotePermission {
            request_id: id.into(),
            session_id: sid.0.to_string(),
            tool_name: "Edit".into(),
            summary: "edit a.rs".into(),
        }
    }

    #[test]
    fn pending_permissions_survive_streaming_and_clear_on_idle() {
        let (mut r, sid, _dir) = relay();
        let live = r.live.get_mut(&sid).unwrap();
        live.status = SessionStatus::NeedsApproval;
        live.pending = vec![permission(sid, "r1"), permission(sid, "r2")];
        let ev = |kind| AppEvent {
            session_id: Some(sid),
            kind,
        };
        let resolved = |out: &[HostMsg]| -> Vec<String> {
            out.iter()
                .filter_map(|m| match m {
                    HostMsg::SessionEvent {
                        event: RemoteDelta::PermissionResolved { request_id, .. },
                        ..
                    } => Some(request_id.clone()),
                    _ => None,
                })
                .collect()
        };
        // One answered request goes; the other banner stays.
        let out = r.on_event(ev(AppEventKind::PermissionResolved {
            request_id: "r1".into(),
            auto_enabled: false,
        }));
        assert_eq!(resolved(&out), ["r1"]);
        assert_eq!(r.live[&sid].pending.len(), 1);
        assert_eq!(r.live[&sid].pending[0].request_id, "r2");
        // Streaming keeps the banner.
        let out = r.on_event(ev(AppEventKind::Status(SessionStatus::Streaming)));
        assert!(resolved(&out).is_empty());
        assert_eq!(r.live[&sid].pending.len(), 1);
        // Idle clears it and tells the phone.
        let out = r.on_event(ev(AppEventKind::Status(SessionStatus::Idle)));
        assert_eq!(resolved(&out), ["r2"]);
        assert!(r.live[&sid].pending.is_empty());
    }

    #[test]
    fn auto_mode_change_delta_and_permission_auto_echo() {
        let (mut r, sid, _dir) = relay();
        let ev = |kind| AppEvent {
            session_id: Some(sid),
            kind,
        };
        let out = r.on_event(ev(AppEventKind::AutoModeChanged { on: true }));
        assert_eq!(
            out,
            [HostMsg::SessionEvent {
                id: sid.0.to_string(),
                kind: SessionKind::Single,
                event: RemoteDelta::AutoModeChanged {
                    member_id: None,
                    auto_mode: true,
                },
            }]
        );
        assert!(r.live[&sid].auto_mode);
        let out = r.on_event(ev(AppEventKind::AutoModeChanged { on: false }));
        assert!(matches!(
            out.as_slice(),
            [HostMsg::SessionEvent {
                event: RemoteDelta::AutoModeChanged {
                    member_id: None,
                    auto_mode: false,
                },
                ..
            }]
        ));
        assert!(!r.live[&sid].auto_mode);
        // A session the relay does not hold is ignored.
        let out = r.on_event(AppEvent {
            session_id: Some(SessionId::new()),
            kind: AppEventKind::AutoModeChanged { on: true },
        });
        assert!(out.is_empty());
        // Approving with Auto resolves the request and echoes the Auto change.
        let out = r.on_event(ev(AppEventKind::PermissionResolved {
            request_id: "r1".into(),
            auto_enabled: true,
        }));
        assert!(matches!(
            out.as_slice(),
            [
                HostMsg::SessionEvent {
                    event: RemoteDelta::PermissionResolved { .. },
                    ..
                },
                HostMsg::SessionEvent {
                    event: RemoteDelta::AutoModeChanged {
                        member_id: None,
                        auto_mode: true,
                    },
                    ..
                }
            ]
        ));
        assert!(r.live[&sid].auto_mode);
    }

    #[tokio::test]
    async fn multi_member_auto_mode_delta_is_addressed_to_the_member() {
        let (mut relay, _sid, _dir) = relay();
        let mid = MultiSessionId(Uuid::new_v4());
        let sid = SessionId::new();
        let mut live = Live::new(SessionStatus::Idle);
        live.member_of = Some((mid, "neon".into()));
        relay.live.insert(sid, live);
        relay.subscribed = Some((mid.0, SessionKind::Multi));
        let out = relay.on_event(AppEvent {
            session_id: Some(sid),
            kind: AppEventKind::AutoModeChanged { on: true },
        });
        assert_eq!(
            out,
            [HostMsg::SessionEvent {
                id: mid.0.to_string(),
                kind: SessionKind::Multi,
                event: RemoteDelta::AutoModeChanged {
                    member_id: Some(sid.0.to_string()),
                    auto_mode: true,
                },
            }]
        );
        assert!(relay.live[&sid].auto_mode);
        // A non-live member is ignored.
        let out = relay.on_event(AppEvent {
            session_id: Some(SessionId::new()),
            kind: AppEventKind::AutoModeChanged { on: true },
        });
        assert!(out.is_empty());
    }

    #[tokio::test]
    async fn snapshot_auto_mode_comes_from_live_then_stored_session() {
        let (mut relay, _sid, _dir) = relay();
        let ws = WorkspaceId::new();
        let root = std::env::temp_dir();
        let mut session = created_session(ws, ProviderId::Claude);
        session.auto_mode = true;
        let sid = session.id;
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::UpsertWorkspace(xade_core::Workspace {
                id: ws,
                root_path: root,
                display_name: "repo".into(),
                last_opened_at: time::OffsetDateTime::now_utc(),
                is_open: true,
            }))
            .unwrap();
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::InsertSessionWithMessages {
                session,
                messages: Vec::new(),
            })
            .unwrap();
        let subscribe = || ClientMsg::Subscribe {
            id: sid.0.to_string(),
            kind: SessionKind::Single,
        };
        let auto_of = |msg: &HostMsg| match msg {
            HostMsg::SessionSnapshot { auto_mode, .. } => *auto_mode,
            other => panic!("not a snapshot: {other:?}"),
        };
        // No live entry: the stored session's Auto state is used.
        let out = relay.on_client(subscribe()).await;
        assert!(auto_of(&out[0]));
        // A live session overrides it.
        let mut live = Live::new(SessionStatus::Idle);
        live.auto_mode = false;
        relay.live.insert(sid, live);
        let out = relay.on_client(subscribe()).await;
        assert!(!auto_of(&out[0]));
        // The runtime event refreshes the live state for later snapshots.
        relay.on_event(AppEvent {
            session_id: Some(sid),
            kind: AppEventKind::AutoModeChanged { on: true },
        });
        let out = relay.on_client(subscribe()).await;
        assert!(auto_of(&out[0]));
    }

    #[tokio::test]
    async fn multi_snapshot_has_each_members_cli_role_and_live_then_stored_auto_mode() {
        let (mut relay, _sid, _dir) = relay();
        let ws = WorkspaceId::new();
        let mid = MultiSessionId(Uuid::new_v4());
        let now = time::OffsetDateTime::now_utc();
        let multi = xade_core::MultiSession {
            id: mid,
            workspace_id: ws,
            title: "team".into(),
            preview_snippet: String::new(),
            created_at: now,
            updated_at: now,
            team_id: None,
            archived: false,
            roles: vec![xade_core::MemberRole {
                handle: "Neon".into(),
                role: "Lead".into(),
            }],
            style: None,

            inline_instructions: None,
        };
        let mut member = created_session(ws, ProviderId::Claude);
        member.multi_session_id = Some(mid);
        member.agent_handle = Some("neon".into());
        member.auto_mode = true;
        let sid = member.id;
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::UpsertWorkspace(xade_core::Workspace {
                id: ws,
                root_path: std::env::temp_dir(),
                display_name: "repo".into(),
                last_opened_at: now,
                is_open: true,
            }))
            .unwrap();
        relay
            .deps
            .writer
            .send(xade_store::WriteOp::InsertMultiSession {
                multi,
                members: vec![member],
            })
            .unwrap();
        let subscribe = || ClientMsg::Subscribe {
            id: mid.0.to_string(),
            kind: SessionKind::Multi,
        };
        let auto_of = |msg: &HostMsg| match msg {
            HostMsg::SessionSnapshot {
                member_snapshots, ..
            } => member_snapshots[0].auto_mode,
            other => panic!("not a snapshot: {other:?}"),
        };
        // No live entry: the stored member's Auto state is used.
        let out = relay.on_client(subscribe()).await;
        assert!(auto_of(&out[0]));
        match &out[0] {
            HostMsg::SessionSnapshot {
                member_snapshots, ..
            } => {
                assert_eq!(member_snapshots[0].provider, Some(ProviderId::Claude));
                assert_eq!(member_snapshots[0].role.as_deref(), Some("Lead"));
            }
            other => panic!("not a snapshot: {other:?}"),
        }
        // A live member overrides it.
        let mut live = Live::new(SessionStatus::Idle);
        live.member_of = Some((mid, "neon".into()));
        live.auto_mode = false;
        relay.live.insert(sid, live);
        let out = relay.on_client(subscribe()).await;
        assert!(!auto_of(&out[0]));
    }

    #[tokio::test]
    async fn phone_auto_toggle_forwards_to_runtime_and_waits_for_echo() {
        let mut l = launching();
        let sid = Uuid::new_v4();
        let out = l
            .relay
            .on_client(ClientMsg::SetAutoMode {
                session_id: sid.to_string(),
                on: true,
            })
            .await;
        assert!(out.is_empty());
        match l.cmds.try_recv().expect("set auto mode") {
            ManagerCmd::SetAutoMode { session_id, on } => {
                assert_eq!(session_id, SessionId(sid));
                assert!(on);
            }
            _ => panic!("not a set auto mode"),
        }
    }
}
