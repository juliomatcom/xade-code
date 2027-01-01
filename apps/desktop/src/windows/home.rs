//! Home view and the shell panels it shares with the workspace view (top bar, sidebar).

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use egui::class::HasClasses as _;
use egui::{Align, Layout, RichText};
use egui_commonmark::CommonMarkCache;
use time::OffsetDateTime;
use xade_core::{
    MemoryScope, ProviderError, ProviderId, QuotaGroup, QuotaKind, QuotaWindow, SessionOrigin,
    SessionStatus, Workspace, WorkspaceId,
};
use xade_store::SessionCard;

use crate::agents::running;
use crate::agents::teams::modal::Tab;
use crate::app::{App, View};
use crate::chat::rich::markdown::markdown;
use crate::settings::keymap::{self, Action};
use crate::settings::theme;
use crate::ui::controls;
use crate::ui::icons;
use crate::workspace::file_tree::{self, TreeAction};
use crate::workspace::WindowKind;

mod cards;
mod quota;
mod sidebar;
#[cfg(test)]
mod tests;
mod top_bar;

pub use cards::*;
pub(crate) use quota::providers_at_work;
use quota::*;
pub use sidebar::*;
pub use top_bar::*;

/// The home grid is `GRID` x `GRID` tiles per page.
const GRID: usize = 3;
pub const PAGE_SIZE: u32 = (GRID * GRID) as u32;
/// Recent sessions a sidebar project lists at first, and how many each Show more adds.
pub const SIDEBAR_RECENT: usize = 3;
pub const SIDEBAR_RECENT_STEP: usize = 5;
pub const SEARCH_DEBOUNCE: Duration = Duration::from_millis(150);
const CARD_GAP: f32 = 12.0;
const CARD_PAD: f32 = 12.0;
const ROW_GAP: f32 = 4.0;
pub const SIDEBAR_DEFAULT: f32 = 276.0;
pub const SIDEBAR_MIN: f32 = 268.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SidebarTab {
    #[default]
    Sessions,
    Files,
}

#[derive(Default)]
pub struct HomeState {
    pub sidebar_tab: SidebarTab,
    /// Which workspaces are expanded in the Sessions tab.
    pub sidebar_expanded: std::collections::HashSet<WorkspaceId>,
    /// Stored sessions per workspace, for the Sessions tab.
    pub sidebar_sessions: HashMap<WorkspaceId, Vec<SessionCard>>,
    pub sidebar_sessions_gen: HashMap<WorkspaceId, u64>,
    /// Recent sessions a workspace lists after Show more; `SIDEBAR_RECENT` with no entry.
    pub sidebar_recent_shown: HashMap<WorkspaceId, usize>,
    /// Inline rename of a sidebar session or multi-session: target and draft title.
    pub sidebar_renaming: Option<(xade_store::CardTarget, String)>,
    pub workspaces: Vec<Workspace>,
    /// `None` is "All Workspaces".
    pub scope: Option<WorkspaceId>,
    pub search: String,
    pub search_changed_at: Option<Instant>,
    /// Focus the top-bar search input on the next frame (set by `Action::SearchSessions`).
    pub focus_search: bool,
    /// Zero-based.
    pub page: u32,
    pub cards: Vec<SessionCard>,
    pub total: u64,
    /// Bumped per query; stale results are dropped.
    pub generation: u64,
    /// Each provider's preflight; a provider with no entry (and not pending) counts as available.
    pub preflight: HashMap<ProviderId, Result<(), ProviderError>>,
    /// Providers whose startup preflight still runs in the background.
    pub pending: std::collections::HashSet<ProviderId>,
    /// The provider chosen in the top bar for new sessions, kept across restarts.
    pub provider_pick: Option<ProviderId>,
    /// Provider of the latest session, the default for new ones.
    pub last_provider: Option<ProviderId>,
    /// The model and thinking level last chosen on each provider, for its next solo session.
    pub last_models: HashMap<ProviderId, (String, xade_core::Effort)>,
    /// The saved team last used in each workspace, latest first; may name deleted teams.
    pub last_teams: Vec<(WorkspaceId, xade_core::TeamId)>,
    /// `None` lists every origin.
    pub origin: Option<SessionOrigin>,
    pub importing: bool,
    /// Providers whose CLI update is running.
    pub cli_updating: std::collections::HashSet<ProviderId>,
    /// Why each provider's last CLI update failed.
    pub cli_update_errors: HashMap<ProviderId, String>,
}

impl HomeState {
    pub fn recent_shown(&self, workspace_id: WorkspaceId) -> usize {
        self.sidebar_recent_shown
            .get(&workspace_id)
            .copied()
            .unwrap_or(SIDEBAR_RECENT)
    }
}
