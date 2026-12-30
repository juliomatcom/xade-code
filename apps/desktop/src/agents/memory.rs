//! Shared memory as the windows see it: what the files hold (as the runtime last reported, never
//! read here), and what the user did with the cards. One `SharedMemory` lives in the egui context,
//! so every chat draws its cards from it.

pub mod card;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;
use uuid::Uuid;
use xade_core::memory::{check_secret, normalize_content, validate_key};
use xade_core::{
    parse_memory_slash_cmd, split_memory_segments, MemoryEntry, MemoryMode, MemoryOp,
    MemoryRejectReason, MemoryScope, MemorySegment, MemoryTag, MultiSessionId, SessionId, TeamId,
    WorkspaceId,
};
use xade_runtime::{
    ManagerCmd, MemoryRefusal, MemorySnapshot, MemorySource, MemoryUpdate, TeamRef,
};

use crate::workspace::WindowKind;

/// How long the answer to a `/remember` or `/forget` stays above the message box.
pub const NOTICE_TTL: Duration = Duration::from_secs(10);

/// Where a chat works: what picks its workspace and team memory.
pub use xade_runtime::MemoryPlace as Place;

/// A tag's card: the id of the text it is in, and its place among that text's tags.
pub type CardId = (Uuid, usize);

/// One key of one scope, with the workspace or team that scope belongs to.
type Target = (MemoryScope, Option<WorkspaceId>, Option<TeamId>, String);

fn target(scope: MemoryScope, place: &Place, key: &str) -> Target {
    let workspace_id = (scope == MemoryScope::Workspace).then_some(place.workspace_id);
    let team_id = place
        .team
        .as_ref()
        .filter(|_| scope == MemoryScope::Team)
        .map(|t| t.id);
    (scope, workspace_id, team_id, key.to_string())
}

/// The last change to a key, so it can be taken back.
#[derive(Debug, Clone)]
struct Undo {
    previous: Option<String>,
    applied: Option<String>,
}

/// What a tag's card shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardState {
    /// The file's content is not known yet.
    Loading,
    /// The file says what the tag asked.
    Applied {
        can_undo: bool,
    },
    /// Waits for the user; `current` is what the key holds now.
    Proposal {
        current: Option<String>,
    },
    /// An older workspace `mode="save"` tag whose key now holds a newer value; never offers to
    /// overwrite it with the stale text.
    Superseded {
        current: String,
    },
    Dismissed {
        /// Taken back with Undo, rather than never accepted.
        undone: bool,
    },
    Refused(MemoryRejectReason),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Saved(String),
    Removed,
    /// `/forget` of a key the scope does not have.
    Missing,
    Refused(MemoryRejectReason),
}

/// The answer to a command, shown in the window it was typed in.
#[derive(Debug, Clone)]
pub struct Notice {
    pub place: Place,
    pub scope: MemoryScope,
    pub key: String,
    pub outcome: Outcome,
    pub at: Instant,
    pub can_undo: bool,
}

#[derive(Default)]
pub struct MemoryState {
    enabled: bool,
    global: Option<Vec<MemoryEntry>>,
    workspaces: HashMap<WorkspaceId, Vec<MemoryEntry>>,
    teams: HashMap<TeamId, Vec<MemoryEntry>>,
    /// The saved team of each open multi-session that has one.
    team_links: HashMap<MultiSessionId, TeamRef>,
    /// Cards that asked to save their one-off team, for the app.
    team_saves: Vec<MultiSessionId>,
    /// Cards the user dismissed (false) or undid (true), for this run.
    dismissed: HashMap<CardId, bool>,
    undo: HashMap<Target, Undo>,
    /// Keys whose next update is an Undo, which is not itself undoable.
    undoing: HashSet<Target>,
    refusals: HashMap<Target, MemoryRejectReason>,
    notices: HashMap<WindowKind, Notice>,
    /// Files asked for with Open, for the app to open.
    opens: Vec<(MemoryScope, Place)>,
    cmd_tx: Option<UnboundedSender<ManagerCmd>>,
}

impl MemoryState {
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }

    /// The workspaces whose memory is known.
    pub fn workspaces(&self) -> Vec<WorkspaceId> {
        self.workspaces.keys().copied().collect()
    }

    pub fn on_snapshot(&mut self, snapshot: MemorySnapshot) {
        self.global = Some(snapshot.global);
        self.workspaces
            .insert(snapshot.workspace_id, snapshot.workspace);
        if let Some(id) = snapshot.team_id {
            self.teams.insert(id, snapshot.team);
        }
    }

    pub fn forget_team(&mut self, id: TeamId) {
        self.teams.remove(&id);
    }

    pub fn set_team_links(&mut self, links: HashMap<MultiSessionId, TeamRef>) {
        self.team_links = links;
    }

    pub fn team_of(&self, multi_id: MultiSessionId) -> Option<TeamRef> {
        self.team_links.get(&multi_id).cloned()
    }

    pub fn request_team_save(&mut self, multi_id: MultiSessionId) {
        self.team_saves.push(multi_id);
    }

    pub fn take_team_saves(&mut self) -> Vec<MultiSessionId> {
        std::mem::take(&mut self.team_saves)
    }

    /// Records a written change; `window` is where the answer to a command shows.
    pub fn on_updated(&mut self, update: MemoryUpdate, window: Option<(WindowKind, Place)>) {
        let key = (
            update.scope,
            update.workspace_id,
            update.team_id,
            update.key.clone(),
        );
        match (update.workspace_id, update.team_id) {
            (Some(id), _) => {
                self.workspaces.insert(id, update.entries);
            }
            (None, Some(id)) => {
                self.teams.insert(id, update.entries);
            }
            (None, None) => self.global = Some(update.entries),
        }
        self.refusals.remove(&key);
        let undone = self.undoing.remove(&key);
        if !undone && update.changed {
            let undo = Undo {
                previous: update.previous_content,
                applied: update.content.clone(),
            };
            self.undo.insert(key, undo);
        }
        if let (MemorySource::Command, Some((window, place))) = (update.source, window) {
            let outcome = match update.content {
                Some(content) => Outcome::Saved(content),
                None if update.changed => Outcome::Removed,
                None => Outcome::Missing,
            };
            let notice = Notice {
                place,
                scope: update.scope,
                key: update.key,
                outcome,
                at: Instant::now(),
                can_undo: update.changed,
            };
            self.notices.insert(window, notice);
        }
    }

    pub fn on_rejected(&mut self, refusal: MemoryRefusal, window: Option<(WindowKind, Place)>) {
        let key = (
            refusal.scope,
            refusal.workspace_id,
            refusal.team_id,
            refusal.key.clone(),
        );
        self.undoing.remove(&key);
        self.refusals.insert(key, refusal.reason);
        if let (MemorySource::Command, Some((window, place))) = (refusal.source, window) {
            let notice = Notice {
                place,
                scope: refusal.scope,
                key: refusal.key,
                outcome: Outcome::Refused(refusal.reason),
                at: Instant::now(),
                can_undo: false,
            };
            self.notices.insert(window, notice);
        }
    }

    fn current(&self, scope: MemoryScope, place: &Place, key: &str) -> Option<Option<&str>> {
        let entries = match scope {
            MemoryScope::Global => self.global.as_ref(),
            MemoryScope::Workspace => self.workspaces.get(&place.workspace_id),
            MemoryScope::Team => self.teams.get(&place.team.as_ref()?.id),
        }?;
        // A repeated key reads as its first line, like the writer treats it.
        let found = entries.iter().find(|e| e.key == key);
        Some(found.map(|e| e.content.as_str()))
    }

    /// Derived from the file, so a reopened chat never offers to save what is already saved.
    pub fn card(&self, place: &Place, id: CardId, tag: &MemoryTag) -> CardState {
        let wanted = match check(tag) {
            Ok(wanted) => wanted,
            Err(reason) => return CardState::Refused(reason),
        };
        if tag.scope() == MemoryScope::Team && place.team.is_none() {
            return CardState::Refused(MemoryRejectReason::NotASavedTeam);
        }
        let Some(current) = self.current(tag.scope(), place, tag.key()) else {
            return CardState::Loading;
        };
        let target = target(tag.scope(), place, tag.key());
        if current == wanted.as_deref() {
            let can_undo = self
                .undo
                .get(&target)
                .is_some_and(|u| u.applied.as_deref() == current);
            return CardState::Applied { can_undo };
        }
        if let Some(&undone) = self.dismissed.get(&id) {
            return CardState::Dismissed { undone };
        }
        if let Some(&reason) = self.refusals.get(&target) {
            return CardState::Refused(reason);
        }
        if let (
            Some(now),
            MemoryTag::Save {
                mode: MemoryMode::Save,
                scope: MemoryScope::Workspace,
                ..
            },
        ) = (current, tag)
        {
            return CardState::Superseded {
                current: now.to_string(),
            };
        }
        CardState::Proposal {
            current: current.map(str::to_string),
        }
    }

    /// The notice above `window`'s message box while it lasts.
    pub fn notice(&mut self, window: WindowKind) -> Option<Notice> {
        if self.notices.get(&window)?.at.elapsed() >= NOTICE_TTL {
            self.notices.remove(&window);
        }
        self.notices.get(&window).cloned()
    }

    pub fn clear_notice(&mut self, window: WindowKind) {
        self.notices.remove(&window);
    }

    fn send(&self, session_id: Option<SessionId>, scope: MemoryScope, place: &Place, op: MemoryOp) {
        let cmd = ManagerCmd::ApplyMemoryOp {
            session_id,
            scope,
            place: place.clone(),
            op,
        };
        if self
            .cmd_tx
            .as_ref()
            .and_then(|tx| tx.send(cmd).ok())
            .is_none()
        {
            tracing::warn!("memory change dropped: the session manager is gone");
        }
    }

    /// The user accepted a proposal.
    pub fn accept(&mut self, session_id: Option<SessionId>, place: &Place, tag: &MemoryTag) {
        let target = target(tag.scope(), place, tag.key());
        self.refusals.remove(&target);
        self.send(session_id, tag.scope(), place, tag.op());
    }

    pub fn dismiss(&mut self, id: CardId) {
        self.dismissed.insert(id, false);
    }

    /// Puts back what the key held before its last change.
    pub fn undo(
        &mut self,
        session_id: Option<SessionId>,
        place: &Place,
        scope: MemoryScope,
        key: &str,
        card: Option<CardId>,
    ) {
        let target = target(scope, place, key);
        let Some(undo) = self.undo.remove(&target) else {
            return;
        };
        let key = key.to_string();
        let op = match undo.previous {
            Some(content) => MemoryOp::Upsert { key, content },
            None => MemoryOp::Delete { key },
        };
        self.undoing.insert(target);
        if let Some(card) = card {
            self.dismissed.insert(card, true);
        }
        self.send(session_id, scope, place, op);
    }

    pub fn open(&mut self, scope: MemoryScope, place: Place) {
        self.opens.push((scope, place));
    }

    pub fn take_opens(&mut self) -> Vec<(MemoryScope, Place)> {
        std::mem::take(&mut self.opens)
    }
}

/// What the scope should hold for the key once `tag` is applied, or why it never can.
fn check(tag: &MemoryTag) -> Result<Option<String>, MemoryRejectReason> {
    let wanted = match tag {
        MemoryTag::Save { content, .. } => {
            let content = normalize_content(content)?;
            check_secret(&content)?;
            Some(content)
        }
        MemoryTag::Forget { .. } => None,
    };
    validate_key(tag.key())?;
    Ok(wanted)
}

#[derive(Clone, Default)]
pub struct SharedMemory(Arc<Mutex<MemoryState>>);

fn context_id() -> egui::Id {
    egui::Id::unique("shared_memory")
}

impl SharedMemory {
    /// Creates the app's memory view and puts it in `ctx` for the chats.
    pub fn install(ctx: &egui::Context, cmd_tx: UnboundedSender<ManagerCmd>) -> Self {
        let shared = Self::default();
        shared.lock().cmd_tx = Some(cmd_tx);
        ctx.data_mut(|d| d.insert_temp(context_id(), shared.clone()));
        shared
    }

    /// The one in `ctx` while shared memory is on; chats show plain text without it.
    pub fn active(ctx: &egui::Context) -> Option<Self> {
        ctx.data(|d| d.get_temp::<Self>(context_id()))
            .filter(|s| s.lock().enabled())
    }

    pub fn lock(&self) -> MutexGuard<'_, MemoryState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Whether Xade Code answers `text` itself (`/remember`, `/forget`) instead of the model.
pub fn is_command(ctx: &egui::Context, text: &str) -> bool {
    SharedMemory::active(ctx).is_some() && parse_memory_slash_cmd(text).is_some()
}

/// The id part `index` of a split message is drawn under.
fn part_id(id: Uuid, index: usize) -> Uuid {
    Uuid::from_u128(id.as_u128() ^ ((index as u128 + 1) << 96))
}

/// A piece of an assistant text as the chat draws it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    /// Markdown, drawn under this id.
    Text(Uuid, String),
    Card(CardId, MemoryTag),
}

/// The pieces of the text drawn under `id`; `None` when it has no memory tag and draws whole.
pub fn parts(id: Uuid, text: &str) -> Option<Vec<Part>> {
    let segments = split_memory_segments(text);
    if !segments.iter().any(|s| matches!(s, MemorySegment::Tag(_))) {
        return None;
    }
    let mut tags = 0;
    let parts = segments
        .into_iter()
        .enumerate()
        .map(|(i, segment)| match segment {
            MemorySegment::Text(body) => Part::Text(part_id(id, i), body),
            MemorySegment::Tag(tag) => {
                tags += 1;
                Part::Card((id, tags - 1), tag)
            }
        });
    Some(parts.collect())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use xade_core::MemoryMode;

    fn entry(key: &str, content: &str) -> MemoryEntry {
        MemoryEntry {
            key: key.into(),
            content: content.into(),
        }
    }

    fn save(content: &str) -> MemoryTag {
        MemoryTag::Save {
            key: "k".into(),
            scope: MemoryScope::Workspace,
            mode: MemoryMode::Propose,
            content: content.into(),
        }
    }

    fn at(workspace_id: WorkspaceId, team: Option<TeamRef>) -> Place {
        Place {
            workspace_id,
            cwd: "/w".into(),
            worktree: None,
            team,
        }
    }

    fn update(
        workspace_id: WorkspaceId,
        source: MemorySource,
        previous: Option<&str>,
        content: Option<&str>,
    ) -> MemoryUpdate {
        MemoryUpdate {
            scope: MemoryScope::Workspace,
            workspace_id: Some(workspace_id),
            team_id: None,
            multi_id: None,
            source,
            path: PathBuf::new(),
            entries: content.map(|c| entry("k", c)).into_iter().collect(),
            key: "k".into(),
            content: content.map(str::to_string),
            previous_content: previous.map(str::to_string),
            changed: previous != content,
        }
    }

    #[test]
    fn a_card_follows_the_file_and_undo_puts_the_old_value_back() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = egui::Context::default();
        let shared = SharedMemory::install(&ctx, tx);
        assert!(SharedMemory::active(&ctx).is_none());
        shared.lock().set_enabled(true);
        assert!(is_command(&ctx, "/remember x"));

        let ws = WorkspaceId::new();
        let place = Place {
            workspace_id: ws,
            cwd: "/w".into(),
            worktree: None,
            team: None,
        };
        let card: CardId = (Uuid::new_v4(), 0);
        let tag = save("new\nvalue");
        let mut state = shared.lock();
        assert_eq!(state.card(&place, card, &tag), CardState::Loading);
        state.on_snapshot(MemorySnapshot {
            workspace_id: ws,
            global: Vec::new(),
            workspace: vec![entry("k", "old")],
            global_path: PathBuf::new(),
            workspace_path: PathBuf::new(),
            team_id: None,
            team: Vec::new(),
            team_path: None,
        });
        let proposal = CardState::Proposal {
            current: Some("old".into()),
        };
        assert_eq!(state.card(&place, card, &tag), proposal);
        state.accept(None, &place, &tag);
        assert!(matches!(
            rx.try_recv(),
            Ok(ManagerCmd::ApplyMemoryOp { .. })
        ));

        let source = MemorySource::Request;
        state.on_updated(update(ws, source, Some("old"), Some("new value")), None);
        assert_eq!(
            state.card(&place, card, &tag),
            CardState::Applied { can_undo: true }
        );
        state.undo(None, &place, MemoryScope::Workspace, "k", Some(card));
        let Ok(ManagerCmd::ApplyMemoryOp { op, .. }) = rx.try_recv() else {
            panic!("no undo sent");
        };
        assert_eq!(
            op,
            MemoryOp::Upsert {
                key: "k".into(),
                content: "old".into()
            }
        );
        state.on_updated(update(ws, source, Some("new value"), Some("old")), None);
        assert_eq!(
            state.card(&place, card, &tag),
            CardState::Dismissed { undone: true }
        );
        // The undo itself offers none.
        assert_eq!(
            state.card(&place, card, &save("old")),
            CardState::Applied { can_undo: false }
        );
    }

    #[test]
    fn refusals_and_command_answers() {
        let mut state = MemoryState::default();
        let ws = WorkspaceId::new();
        let card: CardId = (Uuid::new_v4(), 0);
        let place = at(ws, None);
        assert_eq!(
            state.card(&place, card, &save("ghp_0123456789abcdef")),
            CardState::Refused(MemoryRejectReason::SecretDetected)
        );
        let window = WindowKind::Session(SessionId::new());
        state.on_updated(
            update(ws, MemorySource::Command, None, None),
            Some((window, place.clone())),
        );
        assert_eq!(state.notice(window).unwrap().outcome, Outcome::Missing);
        state.on_rejected(
            MemoryRefusal {
                scope: MemoryScope::Workspace,
                workspace_id: Some(ws),
                team_id: None,
                multi_id: None,
                source: MemorySource::Command,
                path: PathBuf::new(),
                key: "k".into(),
                reason: MemoryRejectReason::ScopeFull,
            },
            Some((window, place.clone())),
        );
        let full = Outcome::Refused(MemoryRejectReason::ScopeFull);
        assert_eq!(state.notice(window).unwrap().outcome, full);
        assert_eq!(
            state.card(&place, card, &save("x")),
            CardState::Refused(MemoryRejectReason::ScopeFull)
        );
        state.clear_notice(window);
        assert!(state.notice(window).is_none());
    }

    #[test]
    fn superseded_workspace_save_does_not_reoffer_stale_value() {
        let mut state = MemoryState::default();
        let ws = WorkspaceId::new();
        let card: CardId = (Uuid::new_v4(), 0);
        let place = at(ws, None);
        state.on_snapshot(MemorySnapshot {
            workspace_id: ws,
            global: Vec::new(),
            workspace: vec![MemoryEntry {
                key: "k".into(),
                content: "newer".into(),
            }],
            global_path: PathBuf::new(),
            workspace_path: PathBuf::new(),
            team_id: None,
            team: Vec::new(),
            team_path: None,
        });
        let old_save = MemoryTag::Save {
            key: "k".into(),
            scope: MemoryScope::Workspace,
            mode: MemoryMode::Save,
            content: "older".into(),
        };
        assert_eq!(
            state.card(&place, card, &old_save),
            CardState::Superseded {
                current: "newer".into()
            }
        );
        // A proactive proposal to update an existing key still shows as a proposal with Replaces.
        assert_eq!(
            state.card(&place, card, &save("proposed-update")),
            CardState::Proposal {
                current: Some("newer".into())
            }
        );
    }

    #[test]
    fn team_cards_need_a_saved_team_then_propose_save_and_undo() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = egui::Context::default();
        let shared = SharedMemory::install(&ctx, tx);
        let mut state = shared.lock();
        let ws = WorkspaceId::new();
        let card: CardId = (Uuid::new_v4(), 0);
        let tag = MemoryTag::Save {
            key: "k".into(),
            scope: MemoryScope::Team,
            mode: MemoryMode::Save,
            content: "opus leads".into(),
        };
        assert_eq!(
            state.card(&at(ws, None), card, &tag),
            CardState::Refused(MemoryRejectReason::NotASavedTeam)
        );

        let team = TeamRef {
            id: TeamId::new(),
            name: "QA".into(),
        };
        let place = at(ws, Some(team.clone()));
        assert_eq!(state.card(&place, card, &tag), CardState::Loading);
        state.on_snapshot(MemorySnapshot {
            workspace_id: ws,
            global: Vec::new(),
            workspace: Vec::new(),
            global_path: PathBuf::new(),
            workspace_path: PathBuf::new(),
            team_id: Some(team.id),
            team: Vec::new(),
            team_path: None,
        });
        // Even `mode="save"` waits for a click on team memory.
        assert_eq!(
            state.card(&place, card, &tag),
            CardState::Proposal { current: None }
        );
        state.accept(None, &place, &tag);
        assert!(matches!(
            rx.try_recv(),
            Ok(ManagerCmd::ApplyMemoryOp {
                scope: MemoryScope::Team,
                ..
            })
        ));
        let saved = MemoryUpdate {
            scope: MemoryScope::Team,
            workspace_id: None,
            team_id: Some(team.id),
            ..update(ws, MemorySource::Request, None, Some("opus leads"))
        };
        state.on_updated(saved, None);
        assert_eq!(
            state.card(&place, card, &tag),
            CardState::Applied { can_undo: true }
        );
        state.undo(None, &place, MemoryScope::Team, "k", Some(card));
        assert!(matches!(
            rx.try_recv(),
            Ok(ManagerCmd::ApplyMemoryOp {
                op: MemoryOp::Delete { .. },
                ..
            })
        ));
        // Another team's memory is its own.
        let other = at(
            ws,
            Some(TeamRef {
                id: TeamId::new(),
                name: "other".into(),
            }),
        );
        assert_eq!(state.card(&other, card, &tag), CardState::Loading);
        state.forget_team(team.id);
        assert_eq!(state.card(&place, card, &tag), CardState::Loading);
    }

    #[test]
    fn only_text_with_tags_is_split() {
        let id = Uuid::new_v4();
        assert_eq!(parts(id, "plain `<memory>` text"), None);
        let split = parts(
            id,
            "a <forget key=\"k\" scope=\"global\"/> b <forget key=\"j\" scope=\"global\"/>",
        )
        .unwrap();
        assert!(matches!(&split[..], [
            Part::Text(first, _),
            Part::Card((_, 0), _),
            Part::Text(second, _),
            Part::Card((_, 1), _),
        ] if first != second && *first != id));
    }
}
