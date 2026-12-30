//! SQLite persistence: one writer thread, async readers, FTS5 search.

mod reader;
mod schema;
mod search;
mod stats;
pub mod throwaway;
mod usage;
mod writer;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use time::OffsetDateTime;
use uuid::Uuid;
use xade_core::{
    Effort, Message, MultiMemberBadge, MultiSession, MultiSessionId, ProviderId, Session,
    SessionId, SessionOrigin, TeamMessage, Workspace, WorkspaceId,
};

pub use reader::{ImportRef, LoadedMultiSession, StoreReader};
pub use schema::SCHEMA_VERSION;
pub use stats::{ColumnInfo, DbStats, ForeignKeyEdge, TableStats};
pub use usage::{ActivityRow, TurnRow, UsageReport};
pub use writer::{PruneCounts, StoreWriter, WriteOp, WriterHandle};

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("database schema version {found} is newer than supported {supported}")]
    SchemaTooNew { found: u32, supported: u32 },
    #[error("session not found")]
    NotFound,
    #[error("store writer has stopped")]
    WriterClosed,
    #[error("blocking task failed: {0}")]
    Task(String),
}

/// A conversation a session left in another provider, resumed when the session returns to it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParkedConversation {
    pub session_id: SessionId,
    pub provider_id: ProviderId,
    pub provider_session_id: String,
    /// The last message it knows; the later ones are handed over on return.
    pub seen_seq: i64,
    /// The last message when it was left. It may hold prompts past `seen_seq` that were never
    /// answered, so a rewind compares against this one.
    pub last_seq: i64,
    /// These follow the conversation, not the session: see the `Session` fields of the same name.
    pub instructed_session: Option<String>,
    pub checks_announced: bool,
    pub reported_cost_usd: Option<f64>,
    pub context_tokens_used: u64,
    pub context_window_max: u64,
    pub sent_model_id: String,
    pub sent_effort: Effort,
    /// It could not be resumed and a new one took its place. Never resumed again: kept because it
    /// may still exist, so that an import skips it and erasing the session or messages reaches it.
    #[serde(default)]
    pub replaced: bool,
}

/// Which conversations a session has besides its current one, and what that one still misses.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Conversations {
    /// The last message the current conversation knows, while it has not answered a hand-off of
    /// the later ones; `None` when it is up to date.
    pub handoff_after: Option<i64>,
    pub parked: Vec<ParkedConversation>,
}

/// Everything a backup file holds of the database: the conversations, not live state (quota).
/// Member sessions of a multi-session are in `sessions`, listed after the standalone ones in
/// roster order.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StoreBackup {
    pub workspaces: Vec<Workspace>,
    pub sessions: Vec<Session>,
    pub messages: Vec<Message>,
    pub multi_sessions: Vec<MultiSession>,
    pub team_messages: Vec<TeamMessage>,
    #[serde(default)]
    pub parked: Vec<ParkedConversation>,
    /// `Conversations::handoff_after` of the sessions that have one.
    #[serde(default)]
    pub handoffs: Vec<(SessionId, i64)>,
    /// Automatic complementary check runs kept per turn.
    #[serde(default)]
    pub turn_checks: Vec<xade_core::TurnCheckRun>,
}

/// What `WriteOp::ImportBackup` did. Standalone sessions are counted in `sessions_*`; the member
/// sessions of a multi-session follow their multi-session's count.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BackupImportCounts {
    pub workspaces_added: u32,
    pub sessions_added: u32,
    pub sessions_skipped: u32,
    pub multi_sessions_added: u32,
    pub multi_sessions_skipped: u32,
}

/// One page of results. `page` is zero-based.
#[derive(Debug, Clone, PartialEq)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total: u64,
    pub page: u32,
    pub page_size: u32,
}

/// Identifies whether a Home/picker card opens a standalone session or a multi-session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CardTarget {
    Session(SessionId),
    Multi(MultiSessionId),
}

impl CardTarget {
    pub fn session_id(self) -> Option<SessionId> {
        match self {
            CardTarget::Session(id) => Some(id),
            CardTarget::Multi(_) => None,
        }
    }

    pub fn multi_id(self) -> Option<MultiSessionId> {
        match self {
            CardTarget::Session(_) => None,
            CardTarget::Multi(id) => Some(id),
        }
    }

    pub fn uuid(self) -> Uuid {
        match self {
            CardTarget::Session(id) => id.0,
            CardTarget::Multi(id) => id.0,
        }
    }
}

/// Home-grid view of a session or multi-session. `excerpt` is set by search when a message matched.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionCard {
    pub target: CardTarget,
    pub workspace_id: WorkspaceId,
    pub title: String,
    pub preview_snippet: String,
    pub model_id: String,
    pub updated_at: OffsetDateTime,
    pub origin: SessionOrigin,
    pub excerpt: Option<String>,
    /// Provider-side id; matches running processes (standalone sessions only).
    pub provider_session_id: Option<String>,
    pub provider_id: ProviderId,
    /// Ordered team roster for multi-session cards; empty for standalone sessions.
    pub members: Vec<MultiMemberBadge>,
    /// Saved team linked to a multi-session card; `None` for standalone or one-off sessions.
    pub team_id: Option<xade_core::TeamId>,
    /// How the scheduled run that started a standalone session is going or ended.
    pub schedule_status: Option<xade_core::ScheduleStatus>,
    /// Hidden from default session listings while remaining searchable.
    pub archived: bool,
}

impl SessionCard {
    pub fn session_id(&self) -> Option<SessionId> {
        self.target.session_id()
    }

    pub fn multi_id(&self) -> Option<MultiSessionId> {
        self.target.multi_id()
    }
}

/// Slices `all` to the requested page; `page_size` of 0 is treated as 1.
pub(crate) fn paginate<T>(all: Vec<T>, page: u32, page_size: u32) -> Page<T> {
    let size = page_size.max(1);
    let total = all.len() as u64;
    let items = all
        .into_iter()
        .skip((page as usize).saturating_mul(size as usize))
        .take(size as usize)
        .collect();
    Page {
        items,
        total,
        page,
        page_size: size,
    }
}
