//! `App`: all UI state, the event bridge, and the shared shell (top bar, status bar, sidebar).

pub mod dialogs;
pub mod errors;
pub mod voice;

mod ai_settings;
pub(crate) mod auto_check;
mod changes_review;
mod database;
mod events;
mod files;
mod frame;
mod git;
pub(crate) mod local_check;
mod marks;
mod msg;
mod preview;
pub(crate) mod provider_switch;
mod providers;
pub(crate) use providers::next_model_of;
use providers::FIRST_IMPORT_WAIT;
mod restore;
mod rewind;
mod session_vm;
mod sessions;
pub(crate) use sessions::create_session;
mod settings;
#[cfg(test)]
mod stub;
#[cfg(test)]
mod tests;
mod usage;
mod windows;

use std::collections::{HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use egui_commonmark::CommonMarkCache;
use time::OffsetDateTime;
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use xade_core::{
    AgentProvider, Delivery, Effort, MemoryScope, Message, ModelOption, MultiSessionId,
    ProviderError, ProviderEvent, ProviderId, QuotaGroup, QuotaKind, QuotaWindow, Role,
    RunningSession, SavedTeam, Session, SessionId, SessionStatus, TeamId, TeamMessageKind,
    Workspace, WorkspaceId,
};
use xade_runtime::git::{git_status, GitState};
use xade_runtime::{AppEvent, AppEventKind, ManagerCmd, MemoryStore, TeamStore, TtftEvent};
use xade_store::{CardTarget, Page, SessionCard, StoreReader, WriteOp, WriterHandle};

use crate::agents::computer::{Computer, ComputerMsg};
use crate::agents::memory::{self, SharedMemory};
use crate::agents::running::{self, PendingOpen};
use crate::agents::teams::modal::{self, TeamsModal};
use crate::app::dialogs::about;
use crate::app::dialogs::delete::{self, PendingDelete, PendingDeleteTarget};
use crate::app::dialogs::quit;
use crate::app::dialogs::whats_new::{self, WhatsNew};
use crate::app::errors::{ErrorQueue, ErrorReport, ModalAction};
use crate::chat::canvas;
use crate::chat::composer;
use crate::chat::media::{self, MediaCache};
use crate::chat::rich::blocks::RichBlocksCache;
use crate::chat::rich::message;
use crate::chat::rich::path_links::PathLinks;
use crate::chat::session_picker::{self, PickerState};
use crate::chat::shader::{ShaderAction, ShaderOwner};
use crate::settings::backup;
use crate::settings::backup_modal;
use crate::settings::config::{self, Config};
use crate::settings::keymap::{self, Action, Chord};
use crate::settings::keymaps_modal;
use crate::settings::settings_modal;
use crate::settings::{background, theme};
use crate::ui::file_picker::{self, FilePicker};
use crate::ui::loading;
use crate::windows::database::DatabaseVm;
use crate::windows::guide::GuideVm;
use crate::windows::home::HomeState;
use crate::windows::multi::modal::{self as multi_modal, MultiCreateState};
use crate::windows::multi::{MultiSessionVm, MultiTab};
use crate::windows::preview::{PreviewId, PreviewVm};
use crate::windows::saved::Saved;
use crate::windows::usage::UsageVm;
use crate::windows::{home, status_bar};
use crate::workspace::diff::model::{is_code_change, DiffData};
use crate::workspace::editor::{self, CloseChoice, EditorId, Editors, SaveOutcome};
use crate::workspace::file_tree::{self, FileTree, Listing, TreeAction};
use crate::workspace::layout::{PaneId, SplitDir, WorkspaceLayout};
use crate::workspace::terminal::{pty, TerminalId, TerminalVm, Terminals};
use crate::workspace::{Tiling, WindowKind};
use crate::{logging, workspace};
use xade_proof::{newest_edit_time, LastEdit};

use crate::windows::changes_review_window::{ChangesReviewId, ChangesReviewWindowVm};
use crate::windows::git::GitWindowVm;
pub use files::{CutFile, FileChange};
pub use git::GitScan;
use git::RepoEntry;
pub use msg::{Bridge, UiMsg};
pub use rewind::{
    finish_turn, send_after_snapshot, set_snapshot_wait, PendingRewind, PreSnap, RewindState,
};
pub(crate) use session_vm::new_message;
use session_vm::{flush_live_before_steer, live_status, mark_sent};
pub use session_vm::{
    push_user_message, DiffState, PendingPermission, SessionVm, TokenRateReading, TtftReading,
    TtftState,
};
use sessions::{add_workspace, read_failed};
#[cfg(test)]
pub(crate) use stub::StubProvider;

/// The only provider that reports quota so far; the runtime's quota event carries no provider.
/// A second one adds its id to that event and replaces this constant where it is read.
pub(crate) const QUOTA_PROVIDER: ProviderId = ProviderId::Claude;
/// How often a provider is asked for its quota; a finished turn asks again sooner.
const QUOTA_POLL: Duration = Duration::from_secs(300);
const GIT_REFRESH: Duration = Duration::from_secs(5);
/// Minimum gap between git/editor refreshes while a team member streams.
pub(super) const TEAM_REFRESH_MIN: Duration = Duration::from_millis(300);
/// A running-set change re-imports at most this often.
const RUNNING_IMPORT_GAP: Duration = Duration::from_secs(30);
/// How long a warning stays in the status bar.
const WARNING_TTL: Duration = Duration::from_secs(10);
const LOG_TAIL_LINES: usize = 50;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    Home,
    Workspace,
}

/// How long quitting waits for the sessions to end.
const SHUTDOWN_LIMIT: Duration = Duration::from_secs(5);

/// Quitting: the sessions end behind the loading overlay, and the window closes after them.
#[derive(Default)]
struct Quit {
    /// The sessions ended, or `SHUTDOWN_LIMIT` passed.
    done: bool,
    /// The frame the overlay was first drawn in.
    shown: Option<u64>,
    /// The window was told to close.
    closing: bool,
}

/// A config with another theme, applied once the loading overlay is on screen: the frame after
/// rebuilds the font atlas and highlights open files again, which can take seconds.
struct PendingTheme {
    config: Config,
    /// The frame the overlay was first drawn in.
    shown: Option<u64>,
    /// The theme's picture, once asked for: the overlay stays until it is here.
    picture: Option<PendingPicture>,
}

struct PendingPicture {
    request: background::Request,
    asked: Instant,
    loaded: Option<Result<egui::ColorImage, String>>,
}

/// Worktree removals started by archiving a chat, waiting for their answers.
struct ArchiveSweep {
    pending: HashSet<SessionId>,
    kept: Vec<(PathBuf, String)>,
}

pub struct App {
    pub view: View,
    pub home: HomeState,
    /// The view and focused window last reflected in the sidebar's project focus.
    pub(crate) last_synced_focus: Option<(View, Option<WindowKind>)>,
    /// The one markdown cache every window draws with: building it loads the syntax and theme
    /// sets, too slow to do per window.
    pub md_cache: CommonMarkCache,
    pub sessions: HashMap<SessionId, SessionVm>,
    pub multi_sessions: HashMap<MultiSessionId, MultiSessionVm>,
    pub multi_create: Option<MultiCreateState>,
    /// The New Multi-Session draft set aside while an editor opened from the Teams dialog.
    pub(crate) multi_create_parked: Option<MultiCreateState>,
    /// The open windows: tabbed panes placed by a split tree, with focus and maximize.
    pub layout: WorkspaceLayout,
    /// Where the open windows are saved; `None` for a launch with a path, which leaves the plain window's list alone.
    windows_file: Option<PathBuf>,
    windows_saved: crate::windows::saved::SavedLayout,
    /// The chat names last written with it.
    window_labels: crate::windows::saved::Labels,
    /// Sessions created here that nothing was sent to yet, so the store does not hold them.
    unstored: HashSet<SessionId>,
    /// Stored sessions asked to open and not yet answered.
    opening: HashSet<SessionId>,
    /// Chats closed while still loading; their late answer must not bring the tab back.
    abandoned: HashSet<Saved>,
    /// Where saved panes go while their windows are still opening.
    restore_plan: Option<restore::RestorePlan>,
    /// An "open in new window" waiting for its window: the next one opens in a pane of its own
    /// (split toward the direction, or the default one) instead of as a tab.
    pub pending_new_window: Option<(Option<SplitDir>, Instant)>,
    /// Restored windows still opening; one that fails is dropped quietly instead of reported.
    restoring: HashSet<Saved>,
    /// Terminals reopened from the saved windows whose shell has not reported yet: one that
    /// fails to start is closed and reported instead of kept with a banner.
    restoring_terminals: HashSet<TerminalId>,
    /// The windows file whose restore waits for a provider still running its preflight.
    deferred_restore: Option<PathBuf>,
    /// True when `deferred_restore` has at least one saved window to reopen (cached once so
    /// `draw` never touches disk).
    deferred_restore_has_saved: bool,
    /// True while an initial `xade <path>` workspace is still being registered on startup.
    opening_initial_workspace: bool,
    /// When the app started; caps `startup_loading` so Home can never stay hidden if a task dies.
    started_at: Instant,
    /// When this process started; checks from earlier runs read as stale.
    pub(crate) app_started_at: OffsetDateTime,
    /// Newest edit seen in each workspace root, by root path.
    pub(crate) workspace_last_edit: HashMap<PathBuf, LastEdit>,
    /// Workspace roots whose tree print is running now; one at a time per root.
    tree_print_inflight: Arc<std::sync::Mutex<HashSet<PathBuf>>>,
    /// Workspace roots whose tree print timed out in this run.
    tree_print_timeouts: Arc<std::sync::Mutex<HashSet<PathBuf>>>,
    /// Workspace roots whose first tree print has finished, with any result (UI thread only).
    tree_print_tried: HashSet<PathBuf>,
    /// An initial `xade <path>` session waiting for providers still running their preflight,
    /// recording the target workspace in case `home.scope` changes while waiting.
    deferred_new_session: Option<WorkspaceId>,
    /// True once the initial `UiMsg::LastProvider` lookup has finished.
    last_provider_loaded: bool,
    pub editors: Editors,
    pub terminals: Terminals,
    pub tree: FileTree,
    /// The "Get started" window while it is open.
    pub guide: Option<GuideVm>,
    /// The Database window while it is open.
    pub database: Option<DatabaseVm>,
    /// The Usage window while it is open.
    pub usage: Option<UsageVm>,
    /// The startup checks have reported and the guide was opened if none passed or no sessions exist.
    guide_offered: bool,
    /// The first import of the run finished, so the stored session count is final.
    first_import_done: bool,
    /// Last quota window per provider and kind, in draw order (session before weekly).
    pub quota: Vec<(ProviderId, QuotaWindow)>,
    /// Quota providers report on request (`AgentProvider::quota`), by provider.
    pub provider_quota: HashMap<ProviderId, Vec<QuotaGroup>>,
    /// When each provider's quota was last asked for, and which asks are still out.
    quota_checked: HashMap<ProviderId, Instant>,
    quota_inflight: HashSet<ProviderId>,
    pub cmd_tx: UnboundedSender<ManagerCmd>,
    pub rt: Handle,
    pub git: HashMap<PathBuf, GitState>,
    /// The repo around a folder inside a workspace (a nested repo or submodule wins over the
    /// folders above it), by the folder asked about.
    repo_cache: HashMap<PathBuf, RepoEntry>,
    /// The repo a workspace last worked in, shown when the workspace itself is no repo.
    workspace_repo: HashMap<WorkspaceId, PathBuf>,
    /// Changed paths of every cached repo in or under a workspace root, for the tree.
    pub git_changed: HashMap<PathBuf, HashSet<PathBuf>>,
    /// The Git window, while it is open.
    pub git_window: Option<GitWindowVm>,
    /// The open Changes Review windows.
    pub changes_review_windows: HashMap<ChangesReviewId, ChangesReviewWindowVm>,
    next_changes_review: u64,
    /// The open preview windows (canvases and pictures), never saved to windows.txt.
    pub(crate) previews: HashMap<PreviewId, PreviewVm>,
    next_preview: u64,
    /// What the repo scan of each workspace found.
    pub git_scans: HashMap<WorkspaceId, GitScan>,
    git_scan_gen: u64,
    /// Errors waiting for the modal; see `report`.
    pub errors: ErrorQueue,
    /// A non-fatal notice for the status bar, with when it appeared.
    warning: Option<(String, Instant)>,
    /// Where the log files live; `None` in headless tests.
    pub(crate) log_dir: Option<PathBuf>,
    /// What the graphics card reported about this window.
    pub(crate) graphics: crate::graphics::Health,
    pub providers: Vec<Arc<dyn AgentProvider>>,
    pub writer: WriterHandle,
    pub reader: StoreReader,
    pub tiling: Tiling,
    /// Pane to bring to the front on the next frame.
    pub raise: Option<PaneId>,
    /// The tab being dragged between windows.
    pub tab_drag: Option<crate::workspace::tab_drag::TabDrag>,
    /// The file being dragged from the sidebar onto a chat.
    pub file_drag: Option<crate::workspace::file_drag::FileDrag>,
    /// This frame's pane geometry, back to front, for drop hit testing.
    pub pane_geoms: Vec<crate::workspace::tab_drag::PaneGeom>,
    /// This frame's sidebar rectangle; drops over it are ignored.
    pub sidebar_rect: egui::Rect,
    /// This frame's central canvas rectangle, highlighted when a drop opens a new file window.
    pub drop_canvas_rect: egui::Rect,
    /// Wayland drag-and-drop state from `smithay-clipboard`, when on Wayland.
    pub(crate) wayland_dnd:
        Option<Arc<std::sync::Mutex<crate::workspace::wayland_dnd::WaylandDndState>>>,
    pub config: Config,
    /// The settings.json config on disk, the base for the AI Settings preview and Save.
    pub(crate) disk_config: Config,
    pub(crate) font_size_saver: std::sync::Arc<config::FontSizeSaver>,
    /// Why the last settings.json read failed, if it did; disables AI Settings Ask and Save.
    pub(crate) disk_config_error: Option<String>,
    /// The Configure with AI panel while it is open.
    pub(crate) ai_settings: Option<ai_settings::AiSettingsState>,
    /// Monotonic epoch counter for AI Settings asks, kept here so closing/reopening cannot
    /// collide with an old reply.
    pub(crate) ai_settings_epoch: u64,
    /// Live-reload watcher of `settings.json`; absent in headless tests.
    config_watch: Option<config::Watch>,
    pub chord: Chord,
    pub fps: crate::windows::status_bar::FpsMeter,
    pub sidebar_visible: bool,
    /// Width of the right sidebar panel, shared with the workspace splitter.
    pub sidebar_width: f32,
    pub keymaps_open: bool,
    /// The Settings window, while it is open.
    pub settings_modal: Option<settings_modal::State>,
    /// Last `CleanWorktrees` result: folders removed and folders kept with their reasons.
    pub(crate) worktrees_cleaned: Option<(usize, Vec<(PathBuf, String)>)>,
    /// A `CleanWorktrees` command is running.
    pub(crate) worktrees_cleaning: bool,
    /// Bytes under `<data>/worktrees`, counted off the UI thread; `None` until the first answer.
    pub(crate) worktrees_size: Option<u64>,
    /// One worktree size count is running; a second is never started at once.
    worktrees_size_running: bool,
    /// A refresh was asked while one was running; start again when it ends.
    worktrees_size_pending: bool,
    /// Bumped per count so a late answer after a new one is dropped.
    worktrees_size_gen: u64,
    /// Archive cleanup waiting for `RemoveWorktree` answers, so one note can list what stayed.
    archive_sweep: Option<ArchiveSweep>,
    /// A Start is preparing worktrees; the loading overlay says so until MultiCreated or an error.
    pub(crate) preparing_worktrees: bool,
    pub about_open: bool,
    /// The Update dialog and how far the update has got.
    pub update_modal: crate::app::dialogs::update::UpdateModal,
    pub support_open: bool,
    /// Remote Relay: phone control over the local network.
    pub remote: crate::remote::Remote,
    pub status_open: bool,
    /// The Local provider, when the app has one: what the Local screens manage.
    pub local: Option<Arc<xade_local::LocalProvider>>,
    /// Set by the Status and guide buttons to open the Local models screen.
    pub open_local_models: bool,
    /// The Local models screen's state, and whether it is showing.
    pub local_models: crate::agents::local_models::LocalModelsVm,
    pub local_models_open: bool,
    /// The git changes modal, when open.
    pub git_modal: Option<crate::workspace::git::modal::GitModal>,
    git_list_gen: u64,
    git_diff_gen: u64,
    /// The running Changes Review analysis, branch listing and AI calls of each window.
    pr_tasks: HashMap<ChangesReviewId, changes_review::PrTasks>,
    /// Monotonic counter for workspace-list reads so a stale read cannot overwrite a newer one.
    workspaces_gen: Arc<std::sync::atomic::AtomicU64>,
    applied_workspaces_gen: u64,
    pub help_open: bool,
    /// The release notes dialog.
    pub whats_new: WhatsNew,
    /// The Cmd+F bar, when open.
    pub find: Option<crate::workspace::find::FindState>,
    /// The session picker, when open.
    pub picker: Option<PickerState>,
    picker_generation: u64,
    /// The file quick-open, when open.
    pub file_picker: Option<FilePicker>,
    /// Sessions running outside Xade Code, by provider session id.
    pub running: HashMap<String, RunningSession>,
    /// Awaiting confirmation to open a session that is running elsewhere.
    pub pending_open: Option<PendingOpen>,
    /// Awaiting confirmation to delete a session forever.
    pub pending_delete: Option<PendingDelete>,
    /// The rewind dialog's content, while it is open.
    pub pending_rewind: Option<PendingRewind>,
    /// Sessions being rewound: their runtime actor closing is not the session going away.
    pub(crate) rewinding: HashSet<SessionId>,
    /// The dialog asking which model and effort a Changes Review AI review runs on, when open.
    pub pr_ai_modal: Option<crate::app::dialogs::changes_review_ai::PrAiModal>,
    /// The dialog asking which model and effort a diff review runs on, when open.
    pub review_modal: Option<crate::app::dialogs::review::ReviewModal>,
    /// The model and effort last used for a review, by reviewing provider.
    pub review_prefs: crate::app::dialogs::review::ReviewPrefs,
    /// Where `review_prefs` is kept, beside `settings.json`.
    pub(crate) review_prefs_path: PathBuf,
    /// The chat focused last, kept while a file or terminal has focus.
    pub last_chat: Option<WindowKind>,
    /// The file tree entry waiting to be moved by Paste.
    cut: Option<CutFile>,
    /// A file tree entry being renamed or awaiting its delete confirmation.
    pub pending_file: Option<crate::app::dialogs::file_action::PendingFile>,
    /// Awaiting confirmation to quit while sessions are mid-turn.
    pub pending_quit: bool,
    /// Tabs awaiting confirmation before closing because at least one session is mid-turn.
    pub pending_close_tabs: Option<Vec<WindowKind>>,
    /// Set once quitting started.
    quit: Option<Quit>,
    /// A theme change waiting for the loading overlay to be on screen.
    pending_theme: Option<PendingTheme>,
    /// The system CJK font, once a locale needed it (`UiMsg::CjkFont`); kept for later rebuilds.
    cjk_font: Option<Arc<egui::FontData>>,
    /// Whether the CJK font was asked for, so it is looked up at most once.
    cjk_requested: bool,
    /// A checked backup file waiting for the user to confirm its import, or a refusal warning.
    pub pending_import: Option<backup_modal::PendingImport>,
    /// Text selected in a chat and where the pointer left it: the Copy / Quote popup.
    pub selection_menu: Option<crate::ui::selection_menu::Pending>,
    running_checked: Option<Instant>,
    tree_checked: Option<Instant>,
    running_inflight: bool,
    /// What the last running poll found, so an unchanged one does not wake the UI.
    running_last: (Vec<RunningSession>, Vec<running::TranscriptStat>),
    /// Provider session ids of fork snapshot turns running now; Xade Code's own, so they never count
    /// as sessions running elsewhere.
    throwaways: HashSet<String>,
    running_polled: bool,
    running_import_due: bool,
    running_import_at: Option<Instant>,
    /// Sessions closed for a reload; each reopens when the import that follows finishes.
    reloading: HashSet<SessionId>,
    /// Sessions being opened from Home with Cmd+click: they get a window but no view switch.
    background: HashSet<SessionId>,
    /// Multi-sessions opened from Home with Cmd+click (no view switch).
    background_multi: HashSet<MultiSessionId>,
    pub(crate) events_rx: Receiver<UiMsg>,
    pub(crate) bridge: Bridge,
    git_inflight: HashSet<PathBuf>,
    git_stale: HashSet<PathBuf>,
    git_started: HashMap<PathBuf, Instant>,
    git_throttled: HashSet<PathBuf>,
    /// The one turn background git reads take, first come first served.
    git_queue: Arc<tokio::sync::Semaphore>,
    /// Queued reads that have not started: `refresh_git` may still take them over.
    git_waiting: Arc<std::sync::Mutex<HashSet<PathBuf>>>,
    /// Folders the last tick queued and that have not answered yet.
    git_round: HashSet<PathBuf>,
    editors_refresh_pending: bool,
    git_dir: Option<PathBuf>,
    git_checked: Instant,
    /// Verified startup release check outcome; `None` while in flight or if check failed.
    pub update_status: Option<crate::settings::update::UpdateStatus>,
    /// The pictures chat shows, shared by every window.
    pub(crate) media: MediaCache,
    /// Live canvas picks waiting for element details or their timeout before drafting.
    pub(crate) pending_points: Vec<crate::chat::point::PendingPoint>,
    /// The picture asked for behind windows; one loaded for anything else is dropped.
    pub(crate) window_background: Option<background::Request>,
    /// Every scheduled task, as last reported.
    pub(crate) schedules: Vec<xade_core::ScheduledTask>,
    /// The Schedules dialog, while open.
    pub(crate) schedules_modal: Option<crate::agents::schedules::modal::SchedulesModal>,
    /// Every saved team, as last reported.
    pub(crate) saved_teams: Vec<SavedTeam>,
    /// The Teams dialog, while open.
    pub(crate) teams_modal: Option<TeamsModal>,
    /// The saved team the Teams dialog last showed; it opens there again.
    pub(crate) last_team: Option<TeamId>,
    /// Shared memory as the chats show it.
    pub(crate) memory: SharedMemory,
    /// The folder of the memory files, beside `settings.json`.
    memory_dir: PathBuf,
    /// The turn records rewind restores from, under `rewind/` beside `settings.json`.
    pub(crate) rewind_store: Arc<crate::chat::rewind_store::RewindStore>,
    /// Computer Use.
    pub(crate) computer: Computer,
    /// Voice input: the microphone, the transcription queue and the speech engine.
    pub(crate) voice: voice::VoiceApp,
}

/// The workspace root of a session, falling back to its folder while the workspace list is empty.
pub(crate) fn workspace_root_for(
    workspaces: &[Workspace],
    workspace_id: WorkspaceId,
    fallback: &Path,
) -> PathBuf {
    workspaces
        .iter()
        .find(|w| w.id == workspace_id)
        .map_or_else(|| fallback.to_path_buf(), |w| w.root_path.clone())
}

/// Where a session's checks, edits and tree prints live: its worktree folder for a Builder in
/// one, else the workspace root.
pub(crate) fn check_root(workspaces: &[Workspace], vm: &SessionVm) -> PathBuf {
    if vm.session.worktree_path.is_some() {
        vm.cwd.clone()
    } else {
        workspace_root_for(workspaces, vm.session.workspace_id, &vm.cwd)
    }
}

/// The workspace root containing `path`, else a session folder holding it.
pub(crate) fn workspace_root_containing(
    workspaces: &[Workspace],
    sessions: &HashMap<SessionId, SessionVm>,
    path: &Path,
) -> Option<PathBuf> {
    fn consider(best: &mut Option<PathBuf>, path: &Path, root: &Path) {
        if path.starts_with(root)
            && best
                .as_ref()
                .is_none_or(|b| root.as_os_str().len() > b.as_os_str().len())
        {
            *best = Some(root.to_path_buf());
        }
    }
    let mut best: Option<PathBuf> = None;
    for w in workspaces {
        consider(&mut best, path, &w.root_path);
    }
    if best.is_none() {
        for vm in sessions.values() {
            consider(&mut best, path, &vm.cwd);
        }
    }
    best
}

/// Stats a finished turn's changed files off the UI thread and reports the newest edit time.
pub(crate) fn spawn_turn_edit_scan(
    rt: &Handle,
    bridge: &Bridge,
    root: PathBuf,
    changes: &crate::chat::turn_files::TurnChanges,
) {
    let arrival = OffsetDateTime::now_utc();
    let untracked = changes.untracked;
    if changes.files.is_empty() {
        if untracked {
            bridge.send(UiMsg::WorkspaceEditTime {
                root,
                at: LastEdit {
                    files: Some(arrival),
                    locks: None,
                    tree: None,
                },
            });
        }
        return;
    }
    let files: Vec<(PathBuf, bool)> = changes
        .files
        .iter()
        .map(|f| {
            (
                f.path.clone(),
                f.new_state == crate::chat::turn_files::FileState::Missing,
            )
        })
        .collect();
    let bridge = bridge.clone();
    rt.spawn(async move {
        let at = tokio::task::spawn_blocking(move || newest_edit_time(&files, arrival))
            .await
            .unwrap_or(LastEdit {
                files: Some(arrival),
                locks: None,
                tree: None,
            });
        let at = if untracked {
            LastEdit {
                files: Some(at.files.map_or(arrival, |files| files.max(arrival))),
                locks: at.locks,
                tree: None,
            }
        } else {
            at
        };
        bridge.send(UiMsg::WorkspaceEditTime { root, at });
    });
}

impl App {
    /// Raises `root`'s last edit time, never moving it backwards.
    pub(crate) fn note_workspace_edit(&mut self, root: impl Into<PathBuf>, at: OffsetDateTime) {
        self.merge_workspace_edit(
            root.into(),
            LastEdit {
                files: Some(at),
                locks: None,
                tree: None,
            },
        );
    }

    fn merge_workspace_edit(&mut self, root: PathBuf, at: LastEdit) {
        self.workspace_last_edit
            .entry(root)
            .and_modify(|old| *old = old.merge(at))
            .or_insert(at);
    }

    pub(crate) fn note_tree_print_timeout(&self, root: PathBuf) {
        self.tree_print_timeouts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(root);
    }

    pub(crate) fn tree_print_timed_out(&self, root: &Path) -> bool {
        self.tree_print_timeouts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(root)
    }

    #[allow(clippy::too_many_arguments)]
    fn on_check_print(
        &mut self,
        session: SessionId,
        tool_use_id: String,
        root: PathBuf,
        taken_at: OffsetDateTime,
        call_started_at: OffsetDateTime,
        late: bool,
        before: Result<xade_proof::TreePrint, xade_proof::PrintError>,
        after: Result<xade_proof::TreePrint, xade_proof::PrintError>,
    ) {
        if matches!(before, Err(xade_proof::PrintError::TimedOut))
            || matches!(after, Err(xade_proof::PrintError::TimedOut))
        {
            self.note_tree_print_timeout(root.clone());
        }
        let Ok(after) = after else {
            return;
        };
        if let Ok(before) = before {
            let edited_after_start = late
                && self
                    .workspace_last_edit
                    .get(&root)
                    .and_then(|edit| edit.newest())
                    .is_some_and(|at| at > call_started_at);
            if before.files == after.files && !edited_after_start {
                let text = after.to_text();
                if let Some(vm) = self.sessions.get_mut(&session) {
                    if let Some(result) = vm.messages.iter_mut().rev().find(|m| {
                        m.role == Role::ToolResult
                            && m.tool_use_id.as_deref() == Some(tool_use_id.as_str())
                    }) {
                        xade_core::set_tree_print(&mut result.tool_payload_json, &text);
                    }
                    vm.result_cards = Default::default();
                    vm.has_tree_print = true;
                }
                let _ = self.writer.send(WriteOp::SetTreePrint {
                    session_id: session,
                    tool_use_id,
                    print: text,
                });
            }
        }
        self.merge_workspace_edit(
            root,
            LastEdit {
                tree: Some((after, taken_at)),
                ..Default::default()
            },
        );
    }

    fn on_check_branch(&mut self, session: SessionId, tool_use_id: String, branch: Option<String>) {
        let Some(branch) = branch else {
            return;
        };
        let Some(vm) = self.sessions.get_mut(&session) else {
            return;
        };
        let mut changed = false;
        if let Some(result) = vm.messages.iter_mut().rev().find(|m| {
            m.role == Role::ToolResult && m.tool_use_id.as_deref() == Some(tool_use_id.as_str())
        }) {
            if xade_core::check_branch(result.tool_payload_json.as_deref()).as_deref()
                != Some(branch.as_str())
            {
                xade_core::set_check_branch(&mut result.tool_payload_json, &branch);
                changed = true;
            }
        }
        if changed {
            vm.result_cards = Default::default();
            let _ = self.writer.send(WriteOp::SetCheckBranch {
                session_id: session,
                tool_use_id,
                branch,
            });
        }
    }

    /// The root a session's checks and edits belong to: its worktree or the workspace root.
    pub(crate) fn check_root(&self, vm: &SessionVm) -> PathBuf {
        check_root(&self.home.workspaces, vm)
    }

    /// The newest edit seen in `workspace_id`'s root (or the session folder when absent).
    pub(crate) fn workspace_last_edit_for(
        &self,
        workspace_id: WorkspaceId,
        fallback: &Path,
    ) -> Option<LastEdit> {
        let root = workspace_root_for(&self.home.workspaces, workspace_id, fallback);
        self.workspace_last_edit.get(&root).copied()
    }

    /// The newest edit seen in `vm`'s own check root.
    pub(crate) fn check_last_edit_for(&self, vm: &SessionVm) -> Option<LastEdit> {
        self.workspace_last_edit.get(&self.check_root(vm)).copied()
    }

    /// Whether `root`'s first tree print has not finished yet, so restored printed passes show
    /// as loading instead of out of date.
    pub(crate) fn tree_print_loading(&self, root: &Path) -> bool {
        !self
            .workspace_last_edit
            .get(root)
            .is_some_and(|edit| edit.tree.is_some())
            && !self.tree_print_tried.contains(root)
            && !self.tree_print_timed_out(root)
    }

    /// Whether a session's restored printed checks are still waiting on the first tree print.
    pub(crate) fn checks_loading_for(&self, workspace_id: WorkspaceId, cwd: &Path) -> bool {
        let root = workspace_root_for(&self.home.workspaces, workspace_id, cwd);
        self.tree_print_loading(&root)
    }

    /// Whether `vm`'s own check root is still waiting on its first tree print.
    pub(crate) fn check_loading_for(&self, vm: &SessionVm) -> bool {
        self.tree_print_loading(&self.check_root(vm))
    }

    /// Points shader views at the binary re-run as the sandbox child (tests).
    pub fn set_sandbox_exe(&self, exe: PathBuf) {
        self.media.shaders.set_sandbox_exe(exe);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        rt: Handle,
        cmd_tx: UnboundedSender<ManagerCmd>,
        mut manager_events: UnboundedReceiver<AppEvent>,
        providers: Vec<Arc<dyn AgentProvider>>,
        writer: WriterHandle,
        reader: StoreReader,
        config_path: PathBuf,
        log_dir: PathBuf,
        initial_workspace: Option<PathBuf>,
    ) -> Self {
        theme::apply(&cc.egui_ctx);
        // Which GPU draws the app: a software adapter explains a slow UI.
        if let Some(rs) = cc.wgpu_render_state.as_ref() {
            let info = rs.adapter.get_info();
            tracing::info!(
                adapter = %info.name,
                backend = ?info.backend,
                device_type = ?info.device_type,
                driver = %info.driver,
                "wgpu adapter selected"
            );
        }
        // None is loaded yet, whatever another app of this process showed.
        theme::set_picture(false);
        let vessel_gpu = cc
            .wgpu_render_state
            .as_ref()
            .is_some_and(crate::chat::vessel::init_gpu);
        crate::chat::vessel::set_gpu_available(vessel_gpu);
        // One setting turns both off, so a driver that cannot draw one gets neither.
        if let Some(rs) = cc.wgpu_render_state.as_ref().filter(|_| vessel_gpu) {
            crate::ui::effects::init(rs);
        }
        if !vessel_gpu {
            tracing::info!("vessel GPU unavailable; 3D animations are off");
        }
        cc.egui_ctx
            .add_plugin(crate::ui::selection_menu::SelectionWatcher::default());
        cc.egui_ctx
            .add_plugin(crate::ui::text_drag::TextDrag::default());
        crate::ui::image_placeholder::install(&cc.egui_ctx);
        // Before the first read: an update may rewrite the settings.
        let mut upgrade =
            crate::settings::upgrade::run(&config_path, crate::settings::update::CURRENT_VERSION);
        let upgrade_warning = upgrade.warning.take();
        let (config, config_error) = config::load(&config_path);
        let (tx, events_rx) = std::sync::mpsc::channel();
        let bridge = Bridge {
            tx,
            ctx: cc.egui_ctx.clone(),
        };
        let fwd = bridge.clone();
        let remote = crate::remote::Remote::default();
        let tee = remote.tee.clone();
        rt.spawn(async move {
            while let Some(ev) = manager_events.recv().await {
                // Off the UI thread: a shared phone keeps streaming while the window is hidden.
                if let Some(tx) = tee.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                    let _ = tx.send(ev.clone());
                }
                if matches!(
                    &ev.kind,
                    AppEventKind::Provider(ProviderEvent::TextDelta(_), _)
                        | AppEventKind::TokenRate(_)
                ) {
                    fwd.send_silent(UiMsg::App(Box::new(ev)));
                    fwd.ctx.request_repaint_after(Duration::from_millis(33));
                } else {
                    fwd.send(UiMsg::App(Box::new(ev)));
                }
            }
        });
        // Every provider's preflight runs in the background: not offered, and not an error,
        // until it reports.
        let pending: HashSet<_> = providers.iter().map(|p| p.id()).collect();
        let memory = SharedMemory::install(&cc.egui_ctx, cmd_tx.clone());
        let mut app = App {
            view: View::Home,
            home: HomeState {
                pending: pending.clone(),
                ..HomeState::default()
            },
            last_synced_focus: None,
            md_cache: crate::chat::rich::markdown::new_cache(),
            sessions: HashMap::new(),
            multi_sessions: HashMap::new(),
            multi_create: None,
            multi_create_parked: None,
            layout: WorkspaceLayout::default(),
            windows_file: None,
            windows_saved: Default::default(),
            window_labels: Default::default(),
            unstored: Default::default(),
            opening: Default::default(),
            abandoned: Default::default(),
            restore_plan: None,
            pending_new_window: None,
            tab_drag: None,
            file_drag: None,
            pane_geoms: Vec::new(),
            sidebar_rect: egui::Rect::NOTHING,
            drop_canvas_rect: egui::Rect::NOTHING,
            wayland_dnd: None,
            restoring: HashSet::new(),
            restoring_terminals: HashSet::new(),
            deferred_restore: None,
            deferred_restore_has_saved: false,
            opening_initial_workspace: false,
            started_at: Instant::now(),
            app_started_at: OffsetDateTime::now_utc(),
            workspace_last_edit: HashMap::new(),
            tree_print_inflight: Default::default(),
            tree_print_timeouts: Default::default(),
            tree_print_tried: HashSet::new(),
            deferred_new_session: None,
            last_provider_loaded: false,
            editors: Editors::default(),
            terminals: Terminals::default(),
            tree: FileTree::default(),
            guide: None,
            database: None,
            usage: None,
            guide_offered: false,
            first_import_done: false,
            quota: Vec::new(),
            provider_quota: HashMap::new(),
            quota_checked: HashMap::new(),
            quota_inflight: HashSet::new(),
            cmd_tx,
            rt,
            git: HashMap::new(),
            repo_cache: HashMap::new(),
            workspace_repo: HashMap::new(),
            git_changed: HashMap::new(),
            git_window: None,
            changes_review_windows: HashMap::new(),
            next_changes_review: 0,
            previews: HashMap::new(),
            next_preview: 0,
            git_scans: HashMap::new(),
            git_scan_gen: 0,
            errors: ErrorQueue::default(),
            warning: None,
            log_dir: Some(log_dir),
            graphics: crate::graphics::Health::default(),
            providers,
            writer,
            reader,
            tiling: Tiling::default(),
            raise: None,
            // Holds the family `theme::apply` installed; `apply_config` rebuilds for another.
            config: Config::default(),
            disk_config: config.clone(),
            font_size_saver: Default::default(),
            disk_config_error: config_error.clone(),
            ai_settings: None,
            ai_settings_epoch: 0,
            config_watch: Some(config::Watch::new(config_path.clone())),
            chord: Chord::default(),
            fps: crate::windows::status_bar::FpsMeter::new(),
            sidebar_visible: true,
            sidebar_width: home::SIDEBAR_DEFAULT,
            keymaps_open: false,
            settings_modal: None,
            worktrees_cleaned: None,
            worktrees_cleaning: false,
            worktrees_size: None,
            worktrees_size_running: false,
            worktrees_size_pending: false,
            worktrees_size_gen: 0,
            archive_sweep: None,
            preparing_worktrees: false,
            about_open: false,
            update_modal: Default::default(),
            support_open: false,
            remote,
            status_open: false,
            local: None,
            open_local_models: false,
            local_models: crate::agents::local_models::LocalModelsVm::new(),
            local_models_open: false,
            git_modal: None,
            git_list_gen: 0,
            git_diff_gen: 0,
            pr_tasks: HashMap::new(),
            workspaces_gen: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            applied_workspaces_gen: 0,
            help_open: false,
            whats_new: WhatsNew::new(upgrade),
            find: None,
            picker: None,
            picker_generation: 0,
            file_picker: None,
            running: HashMap::new(),
            pending_open: None,
            pending_delete: None,
            pending_rewind: None,
            rewinding: HashSet::new(),
            review_modal: None,
            pr_ai_modal: None,
            review_prefs: crate::app::dialogs::review::load_prefs(
                &config_path.with_file_name("review_prefs.json"),
            ),
            review_prefs_path: config_path.with_file_name("review_prefs.json"),
            pending_file: None,
            last_chat: None,
            cut: None,
            pending_quit: false,
            pending_close_tabs: None,
            quit: None,
            pending_theme: None,
            cjk_font: None,
            cjk_requested: false,
            pending_import: None,
            selection_menu: None,
            running_checked: None,
            tree_checked: None,
            running_inflight: false,
            running_last: Default::default(),
            throwaways: HashSet::new(),
            running_polled: false,
            running_import_due: false,
            running_import_at: None,
            reloading: HashSet::new(),
            background: HashSet::new(),
            background_multi: HashSet::new(),
            events_rx,
            bridge,
            git_inflight: HashSet::new(),
            git_stale: HashSet::new(),
            git_started: HashMap::new(),
            git_throttled: HashSet::new(),
            git_queue: Arc::new(tokio::sync::Semaphore::new(1)),
            git_waiting: Arc::default(),
            git_round: HashSet::new(),
            editors_refresh_pending: false,
            git_dir: None,
            git_checked: Instant::now(),
            update_status: None,
            media: MediaCache::default(),
            pending_points: Vec::new(),
            window_background: None,
            schedules: Vec::new(),
            schedules_modal: None,
            saved_teams: Vec::new(),
            teams_modal: None,
            last_team: None,
            memory,
            memory_dir: config_path.with_file_name("memory"),
            rewind_store: Arc::new(crate::chat::rewind_store::RewindStore::new(
                config_path.with_file_name("rewind"),
            )),
            computer: Computer::new(config_path.parent().unwrap_or(Path::new("."))),
            voice: voice::VoiceApp::new(
                &cc.egui_ctx,
                config_path.parent().unwrap_or(Path::new(".")).to_path_buf(),
            ),
        };
        for e in [upgrade_warning, config_error].into_iter().flatten() {
            app.warn(e);
        }
        app.apply_config(&cc.egui_ctx, config);
        app.watch_computer(&cc.egui_ctx);
        app.seed_default_prompts();
        app.send_core_instructions();
        app.send_team_settings();
        for id in pending {
            app.retry_preflight(id);
        }
        app.list_teams();
        app.refresh_workspaces();
        app.refresh_cards();
        app.load_saved_quota();
        app.load_last_provider(FIRST_IMPORT_WAIT);
        app.load_last_teams();
        app.load_last_models();
        editor::warm_syntax(&app.rt);
        if let Some(root) = initial_workspace {
            app.opening_initial_workspace = true;
            app.open_folder(root);
        } else {
            app.restore_windows(crate::windows::saved::path(&config_path));
        }
        app.offer_guide();
        app.sweep_rewind_orphans();
        if app.any_available() {
            app.start_import();
        }
        crate::remote::resume_if_saved(&mut app, &cc.egui_ctx);
        app
    }

    /// A bare `App` over a store at `db`, for headless layout tests; starts nothing.
    #[cfg(test)]
    pub fn for_test(ctx: &egui::Context, rt: Handle, db: &std::path::Path) -> Self {
        let (tx, events_rx) = std::sync::mpsc::channel();
        let writer = xade_store::StoreWriter::spawn(db).expect("writer");
        let reader = xade_store::StoreReader::open(db).expect("reader");
        App {
            view: View::Home,
            home: HomeState::default(),
            last_synced_focus: Some((View::Home, None)),
            md_cache: crate::chat::rich::markdown::new_cache(),
            sessions: HashMap::new(),
            multi_sessions: HashMap::new(),
            multi_create: None,
            multi_create_parked: None,
            layout: WorkspaceLayout::default(),
            windows_file: None,
            windows_saved: Default::default(),
            window_labels: Default::default(),
            unstored: Default::default(),
            opening: Default::default(),
            abandoned: Default::default(),
            restore_plan: None,
            pending_new_window: None,
            tab_drag: None,
            file_drag: None,
            pane_geoms: Vec::new(),
            sidebar_rect: egui::Rect::NOTHING,
            drop_canvas_rect: egui::Rect::NOTHING,
            wayland_dnd: None,
            restoring: HashSet::new(),
            restoring_terminals: HashSet::new(),
            deferred_restore: None,
            deferred_restore_has_saved: false,
            opening_initial_workspace: false,
            started_at: Instant::now(),
            app_started_at: OffsetDateTime::now_utc(),
            workspace_last_edit: HashMap::new(),
            tree_print_inflight: Default::default(),
            tree_print_timeouts: Default::default(),
            tree_print_tried: HashSet::new(),
            deferred_new_session: None,
            last_provider_loaded: true,
            editors: Editors::default(),
            terminals: Terminals::default(),
            tree: FileTree::default(),
            guide: None,
            database: None,
            usage: None,
            guide_offered: false,
            first_import_done: false,
            quota: Vec::new(),
            provider_quota: HashMap::new(),
            quota_checked: HashMap::new(),
            quota_inflight: HashSet::new(),
            cmd_tx: tokio::sync::mpsc::unbounded_channel().0,
            rt,
            git: HashMap::new(),
            repo_cache: HashMap::new(),
            workspace_repo: HashMap::new(),
            git_changed: HashMap::new(),
            git_window: None,
            changes_review_windows: HashMap::new(),
            next_changes_review: 0,
            previews: HashMap::new(),
            next_preview: 0,
            git_scans: HashMap::new(),
            git_scan_gen: 0,
            errors: ErrorQueue::default(),
            warning: None,
            log_dir: None,
            graphics: crate::graphics::Health::default(),
            providers: vec![Arc::new(StubProvider::claude())],
            writer,
            reader,
            tiling: Tiling::default(),
            raise: None,
            config: Config::default(),
            disk_config: Config::default(),
            font_size_saver: Default::default(),
            disk_config_error: None,
            ai_settings: None,
            ai_settings_epoch: 0,
            config_watch: None,
            chord: Chord::default(),
            fps: crate::windows::status_bar::FpsMeter::new(),
            sidebar_visible: true,
            sidebar_width: home::SIDEBAR_DEFAULT,
            keymaps_open: false,
            settings_modal: None,
            worktrees_cleaned: None,
            worktrees_cleaning: false,
            worktrees_size: None,
            worktrees_size_running: false,
            worktrees_size_pending: false,
            worktrees_size_gen: 0,
            archive_sweep: None,
            preparing_worktrees: false,
            about_open: false,
            update_modal: Default::default(),
            support_open: false,
            remote: crate::remote::Remote::default(),
            status_open: false,
            local: None,
            open_local_models: false,
            local_models: crate::agents::local_models::LocalModelsVm::new(),
            local_models_open: false,
            git_modal: None,
            git_list_gen: 0,
            git_diff_gen: 0,
            pr_tasks: HashMap::new(),
            workspaces_gen: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            applied_workspaces_gen: 0,
            help_open: false,
            whats_new: WhatsNew {
                open: false,
                releases: Vec::new(),
                backup: None,
            },
            find: None,
            picker: None,
            picker_generation: 0,
            file_picker: None,
            running: HashMap::new(),
            pending_open: None,
            pending_delete: None,
            pending_rewind: None,
            rewinding: HashSet::new(),
            review_modal: None,
            pr_ai_modal: None,
            review_prefs: Default::default(),
            review_prefs_path: db.with_file_name("review_prefs.json"),
            pending_file: None,
            last_chat: None,
            cut: None,
            pending_quit: false,
            pending_close_tabs: None,
            quit: None,
            pending_theme: None,
            cjk_font: None,
            cjk_requested: false,
            pending_import: None,
            selection_menu: None,
            running_checked: None,
            tree_checked: None,
            running_inflight: false,
            running_last: Default::default(),
            throwaways: HashSet::new(),
            running_polled: false,
            running_import_due: false,
            running_import_at: None,
            reloading: HashSet::new(),
            background: HashSet::new(),
            background_multi: HashSet::new(),
            events_rx,
            bridge: Bridge {
                tx,
                ctx: ctx.clone(),
            },
            git_inflight: HashSet::new(),
            git_stale: HashSet::new(),
            git_started: HashMap::new(),
            git_throttled: HashSet::new(),
            git_queue: Arc::new(tokio::sync::Semaphore::new(1)),
            git_waiting: Arc::default(),
            git_round: HashSet::new(),
            editors_refresh_pending: false,
            git_dir: None,
            git_checked: Instant::now(),
            update_status: None,
            media: MediaCache::default(),
            pending_points: Vec::new(),
            window_background: None,
            schedules: Vec::new(),
            schedules_modal: None,
            saved_teams: Vec::new(),
            teams_modal: None,
            last_team: None,
            memory: SharedMemory::default(),
            memory_dir: db.with_file_name("memory"),
            rewind_store: Arc::new(crate::chat::rewind_store::RewindStore::new(
                db.with_file_name("rewind"),
            )),
            computer: Computer::new(db.parent().unwrap_or(Path::new("."))),
            voice: voice::VoiceApp::new(ctx, db.parent().unwrap_or(Path::new(".")).to_path_buf()),
        }
    }

    // ----- errors and warnings -----

    /// Queues an error for the modal (and logs it).
    pub fn report(&mut self, report: ErrorReport) {
        tracing::error!(title = %report.title, message = %report.message, "error reported");
        self.errors.push(report);
    }

    /// Logs a non-fatal problem and shows it in the status bar for `WARNING_TTL`. A warning
    /// that repeats while still shown is not logged again.
    pub fn warn(&mut self, message: impl Into<String>) {
        let message = message.into();
        if self.warning_text() != Some(message.as_str()) {
            tracing::warn!(%message, "warning shown");
        }
        self.warning = Some((message, Instant::now()));
    }

    /// The warning still on display.
    pub fn warning_text(&self) -> Option<&str> {
        self.warning
            .as_ref()
            .filter(|(_, at)| at.elapsed() < WARNING_TTL)
            .map(|(m, _)| m.as_str())
    }

    /// Runs one frame step so that a panic never closes the app: it is logged by the panic hook,
    /// recorded as an error report, and the rest of the step is skipped. Returns whether `f`
    /// finished.
    fn guarded(&mut self, what: &str, f: impl FnOnce(&mut Self)) -> bool {
        match catch_unwind(AssertUnwindSafe(|| f(self))) {
            Ok(()) => true,
            Err(payload) => {
                let msg = xade_core::panic_message(&*payload);
                let report = ErrorReport::new(
                    "Xade Code hit an internal error",
                    format!("A bug stopped part of the {what}: {msg}\nXade is still running."),
                )
                .with_details(logging::take_panic_details().unwrap_or_default());
                self.report(report);
                false
            }
        }
    }

    /// `guarded` for a drawing step: a panic leaves the frame half drawn, so an empty central
    /// panel finishes it. The error modal comes last either way.
    fn guarded_ui(&mut self, ui: &mut egui::Ui, draw: impl FnOnce(&mut Self, &mut egui::Ui)) {
        if !self.guarded("window", |app| draw(app, ui)) {
            egui::CentralPanel::default().show(ui, |_| {});
        }
        self.error_modal(&ui.ctx().clone());
        self.loading_overlay(&ui.ctx().clone());
    }

    /// Shows the first queued error and carries out the button pressed.
    fn error_modal(&mut self, ctx: &egui::Context) {
        let Some((report, count)) = self.errors.current().map(|(r, n)| (r.clone(), n)) else {
            return;
        };
        let action = catch_unwind(AssertUnwindSafe(|| errors::modal(ctx, &self.errors)))
            .unwrap_or_else(|_| {
                tracing::error!("the error modal panicked; dismissing the error");
                ModalAction::Dismiss
            });
        let tail = || {
            let dir = self.log_dir.as_deref();
            dir.map(|d| logging::tail(d, LOG_TAIL_LINES))
                .unwrap_or_default()
        };
        match action {
            ModalAction::None => {}
            ModalAction::Copy => ctx.copy_text(errors::report_text(&report, count, &tail())),
            ModalAction::OpenIssue => {
                let url = errors::issue_url(&report, count, &tail(), dirs::home_dir().as_deref());
                ctx.open_url(egui::OpenUrl::new_tab(url));
            }
            ModalAction::OpenLogs => {
                if let Some(dir) = &self.log_dir {
                    logging::open_dir(dir);
                }
            }
            ModalAction::Dismiss => self.errors.dismiss(),
        }
    }

    // ----- settings.json -----

    /// Applies `next`; fonts are rebuilt only when the family changed (or at startup with one).
    fn apply_config(&mut self, ctx: &egui::Context, next: Config) {
        theme::set_font_size(ctx, next.font_size);
        theme::set_palette(next.theme_mode, next.palette().clone());
        theme::refresh(ctx);
        crate::chat::vessel::set_enabled(next.animations_3d);
        keymap::set_current(next.shortcuts.clone());
        self.memory.lock().set_enabled(next.shared_memory);
        let _ = self
            .cmd_tx
            .send(ManagerCmd::SetMemoryEnabled(next.shared_memory));
        let _ = self
            .cmd_tx
            .send(ManagerCmd::SetChecksByDefault(next.checks_by_default));
        let _ = self
            .cmd_tx
            .send(ManagerCmd::SetShellProxyEnabled(next.shell_proxy_enabled));
        if let Some(local) = &self.local {
            local.set_disabled_tools(next.local_ai_disabled_tools.clone());
        }
        let locale = next.locale();
        crate::i18n::set_locale(locale);
        if locale.needs_cjk_font() {
            self.request_cjk_font();
        }
        if next.font_family != self.config.font_family
            || next.code_font_family != self.config.code_font_family
        {
            self.set_fonts(ctx, &next);
        }
        let voice_changed = (&next.voice_cli_path, &next.voice_model)
            != (&self.config.voice_cli_path, &self.config.voice_model);
        let restore_changed = next.restore_windows != self.config.restore_windows;
        self.config = next;
        self.sync_background(ctx);
        self.sync_effect(ctx);
        if restore_changed {
            // The list on disk follows: emptied when off, written from the open windows when on.
            self.save_windows();
        }
        if voice_changed {
            self.check_voice_engine();
        }
        self.publish_voice_state();
    }

    /// Installs `config`'s fonts, plus the CJK font once it was found.
    fn set_fonts(&mut self, ctx: &egui::Context, config: &Config) {
        let (defs, error) =
            config::font_definitions(config.font_family.as_deref(), &config.code_font_family);
        if let Some(e) = error {
            self.warn(format!("settings.json: {e}"));
        }
        ctx.set_fonts(config::with_cjk(defs, self.cjk_font.as_ref()));
    }

    /// Looks for a system CJK font off the UI thread; it arrives as `UiMsg::CjkFont`.
    fn request_cjk_font(&mut self) {
        if std::mem::replace(&mut self.cjk_requested, true) {
            return;
        }
        let bridge = self.bridge.clone();
        self.rt
            .spawn_blocking(move || bridge.send(UiMsg::CjkFont(config::cjk_font())));
    }

    // ----- background work -----

    /// Checks once on startup (in a detached thread so a slow request never delays quit)
    /// whether a newer release is published.
    pub fn check_for_updates(&self) {
        let bridge = self.bridge.clone();
        if let Err(e) = std::thread::Builder::new()
            .name("xade-update-check".into())
            .spawn(move || {
                if let Some(status) = crate::settings::update::check_latest() {
                    bridge.send(UiMsg::UpdateChecked(status));
                }
            })
        {
            tracing::debug!(error = %e, "could not start update check thread");
        }
    }

    // ----- git changes modal -----

    /// Opens the modal over the active directory's uncommitted changes.
    pub fn open_git_changes(&mut self) {
        if let Some(dir) = self.active_dir() {
            self.open_git_changes_in(dir);
        }
    }

    // ----- actions -----

    pub fn new_session(&mut self) {
        if let Some(ws_id) = self.home.scope {
            self.new_session_in(ws_id);
        }
    }

    // ----- editors -----

    /// Where file dialogs start: the selected workspace, else the focused session, else home.
    pub fn target_dir(&self) -> PathBuf {
        let selected = self
            .home
            .scope
            .and_then(|id| self.home.workspaces.iter().find(|w| w.id == id))
            .map(|w| w.root_path.clone());
        selected
            .or_else(|| {
                self.focused_session()
                    .and_then(|id| self.sessions.get(&id))
                    .map(|vm| vm.cwd.clone())
            })
            .or_else(|| {
                self.focused_multi_session()
                    .and_then(|id| self.multi_sessions.get(&id))
                    .map(|vm| vm.cwd.clone())
            })
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."))
    }

    // ----- event folding -----

    pub(crate) fn on_msg(&mut self, msg: UiMsg) {
        match msg {
            UiMsg::App(ev) => self.on_app_event(*ev),
            UiMsg::Cards { generation, page } => {
                if generation == self.home.generation {
                    self.home.cards = page.items;
                    self.home.total = page.total;
                }
            }
            UiMsg::SidebarSessions {
                generation,
                workspace_id,
                cards,
            } => {
                if self.home.sidebar_sessions_gen.get(&workspace_id).copied() == Some(generation) {
                    self.home.sidebar_sessions.insert(workspace_id, cards);
                }
            }
            UiMsg::PickerCards { generation, page } => {
                if let Some(p) = self
                    .picker
                    .as_mut()
                    .filter(|_| generation == self.picker_generation)
                {
                    p.results = page.items;
                    p.selected = p.selected.min(p.results.len().saturating_sub(1));
                }
            }
            UiMsg::PickerFiles { roots, files } => {
                if let Some(p) = self.file_picker.as_mut().filter(|p| p.has_roots(&roots)) {
                    p.set_files(files);
                }
            }
            UiMsg::Running { list, transcripts } => self.on_running(list, transcripts),
            UiMsg::TurnBase {
                session,
                base,
                before_send,
            } => {
                if let Some(vm) = self.sessions.get_mut(&session) {
                    if before_send {
                        vm.turn_base = base.map(Arc::new);
                        vm.turn_snapshotting = true;
                    } else if vm.turn_snapshotting {
                        // A turn too short to outlive its snapshot has no use for it.
                        vm.turn_base = base.map(Arc::new);
                    }
                }
            }
            UiMsg::RewindPlanned {
                session,
                message_id,
                erased,
                plan,
                replanned,
            } => self.on_rewind_planned(PendingRewind {
                session,
                message_id,
                erased,
                plan,
                replanned,
            }),
            UiMsg::RewindApplied {
                session,
                message_id,
                report,
            } => self.on_rewind_applied(session, message_id, report),
            UiMsg::RewindLogLoaded {
                session,
                log,
                turn_files,
            } => self.on_rewind_log_loaded(session, log, turn_files),
            UiMsg::TurnFiles {
                session,
                anchor,
                changes,
                stored,
                next_base,
                turn_clean,
                turn_check_state,
            } => {
                let ide = self.editors.ide_context();
                if let Some(vm) = self.sessions.get_mut(&session) {
                    let root = check_root(&self.home.workspaces, vm);
                    spawn_turn_edit_scan(&self.rt, &self.bridge, root, &changes);
                    vm.rewind.settling = false;
                    vm.rewind.log.extend(stored);
                    let mut changes = changes;
                    changes.drop_others();
                    crate::app::auto_check::maybe_start(
                        &self.home.workspaces,
                        &self.tree_print_timeouts,
                        &self.throwaways,
                        &self.bridge,
                        session,
                        anchor,
                        turn_clean,
                        turn_check_state,
                        vm,
                        &changes,
                    );
                    if !changes.files.is_empty() {
                        vm.turn_files.insert(anchor, changes);
                    }
                    // Messages queued during the turn waited for this comparison.
                    if vm.status == SessionStatus::Idle {
                        let ctx = (&self.rt, &self.bridge, &self.cmd_tx);
                        rewind::send_queued(vm, next_base, ctx, ide);
                    }
                }
            }
            UiMsg::WorkspaceEditTime { root, at } => {
                if at != LastEdit::default() {
                    self.merge_workspace_edit(root.clone(), at);
                }
                // A tree-only reply (such as a refresh's) must never start another refresh.
                if (at.files.is_some() || at.locks.is_some())
                    && self.shown_tree_print_root().as_deref() == Some(root.as_path())
                {
                    let first = !self.tree_print_tried.contains(&root);
                    self.refresh_tree_print(root, first);
                }
            }
            UiMsg::TreePrintDone { root, at } => {
                self.tree_print_inflight
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&root);
                self.tree_print_tried.insert(root.clone());
                if at != LastEdit::default() {
                    self.merge_workspace_edit(root, at);
                }
            }
            UiMsg::LocalCheckRuns { session, runs } => self.on_local_check_runs(session, runs),
            UiMsg::TurnChecks { session, runs } => self.on_turn_checks(session, runs),
            UiMsg::AutoCheckDone {
                session,
                anchor,
                run,
                timed_out,
            } => self.on_auto_check_done(session, anchor, run, timed_out),
            UiMsg::TurnModels { session, models } => self.on_turn_models(session, models),
            UiMsg::LocalCheckDone {
                session,
                id,
                report,
            } => self.on_local_check_done(session, id, report),
            UiMsg::CheckPrint {
                session,
                tool_use_id,
                root,
                taken_at,
                call_started_at,
                late,
                before,
                after,
            } => self.on_check_print(
                session,
                tool_use_id,
                root,
                taken_at,
                call_started_at,
                late,
                before,
                after,
            ),
            UiMsg::CheckBranch {
                session,
                tool_use_id,
                branch,
            } => self.on_check_branch(session, tool_use_id, branch),
            UiMsg::Files { target, files } => match target {
                WindowKind::Session(id) => {
                    if let Some(vm) = self.sessions.get_mut(&id) {
                        vm.mention.set_files(files);
                    }
                }
                WindowKind::MultiSession(id) => {
                    if let Some(vm) = self.multi_sessions.get_mut(&id) {
                        vm.mention.set_files(files);
                    }
                }
                _ => {}
            },
            UiMsg::ImageAttached { target, result } => {
                match target {
                    WindowKind::Session(id) => {
                        if let Some(vm) = self.sessions.get_mut(&id) {
                            vm.attaching = vm.attaching.saturating_sub(1);
                        }
                    }
                    WindowKind::MultiSession(id) => {
                        if let Some(vm) = self.multi_sessions.get_mut(&id) {
                            vm.attaching = vm.attaching.saturating_sub(1);
                        }
                    }
                    _ => {}
                }
                match result {
                    Ok(path) => {
                        self.on_msg(UiMsg::Attached {
                            target,
                            paths: vec![path],
                        });
                        // The mention lands at the end; put the cursor after it so typed text
                        // never merges into `#path`.
                        match target {
                            WindowKind::Session(id) => {
                                if let Some(vm) = self.sessions.get_mut(&id) {
                                    vm.focus_input = true;
                                }
                            }
                            WindowKind::MultiSession(id) => {
                                if let Some(vm) = self.multi_sessions.get_mut(&id) {
                                    vm.focus_input = true;
                                }
                            }
                            _ => {}
                        }
                    }
                    Err(message) => match target {
                        WindowKind::Session(id) => {
                            if let Some(vm) = self.sessions.get_mut(&id) {
                                composer::set_attach_note(vm, message);
                            }
                        }
                        WindowKind::MultiSession(id) => {
                            if let Some(vm) = self.multi_sessions.get_mut(&id) {
                                vm.attach_note = Some((message, std::time::Instant::now()));
                            }
                        }
                        _ => {}
                    },
                }
            }
            UiMsg::Attached { target, paths } => match target {
                WindowKind::Session(id) => {
                    if let Some(vm) = self.sessions.get_mut(&id) {
                        composer::insert_mentions(vm, &paths);
                    }
                }
                WindowKind::MultiSession(id) => {
                    if let Some(vm) = self.multi_sessions.get_mut(&id) {
                        let before = vm.input.len();
                        if let Some(msg) = composer::append_mentions(&mut vm.input, &vm.cwd, &paths)
                        {
                            vm.attach_note = Some((msg, std::time::Instant::now()));
                        }
                        if vm.input.len() > before {
                            vm.focus_input = true;
                        }
                    }
                }
                _ => {}
            },
            UiMsg::FilePicked(path) => self.open_path(path),
            UiMsg::FileChanged(change) => self.on_file_changed(change),
            UiMsg::FileOpened { path, content } => self.on_file_opened(path, content),
            UiMsg::Highlighted { id, done } => {
                if let Some(vm) = self.editors.map.get_mut(&id) {
                    vm.highlighted(*done);
                }
            }
            UiMsg::HeadBase { id, gen, base } => {
                if let Some(vm) = self.editors.map.get_mut(&id) {
                    vm.marks.base_loaded(gen, *base);
                }
            }
            UiMsg::ChangeMarks {
                id,
                gen,
                revision,
                marks,
            } => {
                if let Some(vm) = self.editors.map.get_mut(&id) {
                    vm.marks.diffed(gen, revision, marks);
                }
            }
            UiMsg::EditorsChecked(changed) => self.on_editors_checked(changed),
            UiMsg::ConfigChecked { mtime, loaded } => self.on_config_checked(mtime, loaded),
            UiMsg::AiSettingsSaved(result) => self.on_ai_settings_saved(*result),
            UiMsg::BackgroundLoaded { request, result } => {
                self.on_background_loaded(&request, result);
            }
            UiMsg::ThemePreviewLoaded { key, result } => {
                if let Err(e) = &result {
                    tracing::debug!("theme preview picture: {e}");
                }
                background::set_preview(&self.bridge.ctx, key, result.ok());
            }
            UiMsg::AiSettingsResult { epoch, result } => self.on_ai_settings_result(epoch, result),
            UiMsg::DirListed { path, result } => self.tree.loaded(&path, result),
            UiMsg::UpdateChecked(status) => self.update_status = Some(status),
            UiMsg::AppUpdateDone(result) => self.on_app_update_done(result),
            UiMsg::RepoResolved {
                dir,
                workspace_id,
                repo,
                kind,
                session,
            } => self.on_repo_resolved(dir, workspace_id, repo, kind, session),
            UiMsg::GitDiscovery {
                workspace_id,
                gen,
                discovery,
            } => self.on_git_discovery(workspace_id, gen, discovery),
            UiMsg::GitScanDone { workspace_id, gen } => self.on_git_scan_done(workspace_id, gen),
            UiMsg::RepoCheckGone { dir, exists } => self.on_repo_check(&dir, exists),
            UiMsg::GitChanges {
                generation,
                dir,
                result,
            } => self.on_git_changes(generation, &dir, result),
            UiMsg::GitDiff {
                generation,
                dir,
                rel,
                result,
            } => {
                if generation == self.git_diff_gen {
                    if let Some(m) = self.git_modal.as_mut().filter(|m| m.dir == dir) {
                        if m.selected.as_deref() == Some(rel.as_str()) {
                            m.diff = Some((rel, result));
                        }
                    }
                }
            }
            UiMsg::PrReviewResult { id, gen, result } => self.on_pr_review_result(id, gen, result),
            UiMsg::PrApproved { id, url, result } => self.on_pr_approved(id, &url, result),
            UiMsg::PrDiffResult {
                id,
                gen,
                path,
                result,
            } => self.on_pr_diff_result(id, gen, path, result),
            UiMsg::PrAiTriage {
                id,
                epoch,
                reviewer,
                result,
            } => self.on_pr_ai_triage(id, epoch, reviewer, result),
            UiMsg::PrAiFile {
                id,
                epoch,
                reviewer,
                path,
                result,
            } => self.on_pr_ai_file(id, epoch, reviewer, path, result),
            UiMsg::PrCommentPosted {
                id,
                url,
                path,
                line,
                result,
            } => self.on_pr_comment_posted(id, &url, &path, line, result),
            UiMsg::PrReviewBranches { id, gen, branches } => {
                self.on_pr_review_branches(id, gen, branches);
            }
            UiMsg::Saved {
                id,
                revision,
                outcome,
            } => self.on_saved(id, revision, outcome),
            UiMsg::Workspaces(generation, ws) => {
                if generation < self.applied_workspaces_gen {
                    return;
                }
                let first_load = self.applied_workspaces_gen == 0;
                self.applied_workspaces_gen = generation;
                if self
                    .home
                    .scope
                    .is_some_and(|s| !ws.iter().any(|w| w.id == s && w.is_open))
                {
                    self.home.scope = None;
                }
                let mut auto_selected = false;
                if first_load && self.home.scope.is_none() {
                    let mut open = ws.iter().filter(|w| w.is_open);
                    if let (Some(only), None) = (open.next(), open.next()) {
                        self.home.scope = Some(only.id);
                        auto_selected = true;
                    }
                }
                self.home.workspaces = ws;
                self.rebuild_git_changed();
                if auto_selected {
                    self.refresh_cards();
                }
            }
            UiMsg::OpenWorkspace(generation, id, ws) => {
                self.opening_initial_workspace = false;
                if generation >= self.applied_workspaces_gen {
                    self.applied_workspaces_gen = generation;
                    self.home.workspaces = ws;
                    self.rebuild_git_changed();
                }
                self.home.scope = Some(id);
                self.home.page = 0;
                self.refresh_cards();
                if self.ready_for_new_session() {
                    self.new_session_in(id);
                } else {
                    self.deferred_new_session = Some(id);
                }
            }
            UiMsg::OpenWorkspaceFailed => {
                self.opening_initial_workspace = false;
            }
            UiMsg::WorktreesSize { generation, bytes } => {
                self.on_worktrees_size(generation, bytes);
            }
            UiMsg::ArchiveWorktreeSessions(sessions) => {
                self.start_archive_worktree_sweep(sessions);
            }
            UiMsg::Preflight(id, result) => {
                match &result {
                    Err(ProviderError::NotInstalled) => {
                        tracing::debug!(provider = ?id, "provider CLI not installed");
                    }
                    Err(e) => {
                        tracing::warn!(provider = ?id, error = %e, "provider preflight failed");
                    }
                    Ok(()) => {}
                }
                let recovered = result.is_ok() && !self.available(id);
                self.home.pending.remove(&id);
                self.home.preflight.insert(id, result);
                if recovered {
                    self.import_provider(id);
                    if let Some(file) = self.deferred_restore.take() {
                        self.deferred_restore_has_saved = false;
                        self.restore_windows(file);
                    }
                } else if self.home.pending.is_empty() {
                    self.deferred_restore_has_saved = false;
                }
                self.maybe_create_deferred_session();
                self.offer_guide();
            }
            UiMsg::CliUpdated(id, result) => {
                self.home.cli_updating.remove(&id);
                match result {
                    Ok(()) => {
                        self.home.cli_update_errors.remove(&id);
                    }
                    Err(reason) => {
                        tracing::warn!(provider = ?id, "CLI update failed");
                        self.home.cli_update_errors.insert(id, reason);
                    }
                }
                // The version and the sign-in may have changed.
                self.retry_preflight(id);
            }
            UiMsg::Local(msg) => self.on_local_msg(msg),
            UiMsg::DbStats { gen, result } => self.on_db_stats(gen, result),
            UiMsg::Usage { gen, result } => self.on_usage(gen, result),
            UiMsg::NoSessions => {
                let opening = self.deferred_new_session.is_some();
                if !opening && self.sessions.is_empty() && self.multi_sessions.is_empty() {
                    self.open_guide();
                }
            }
            UiMsg::ProviderQuota(id, result) => {
                self.quota_inflight.remove(&id);
                match result {
                    Ok(groups) => {
                        self.provider_quota.insert(id, groups);
                    }
                    // Keep what was shown; the next poll tries again.
                    Err(e) => tracing::warn!(provider = ?id, error = %e, "quota unavailable"),
                }
            }
            UiMsg::LastProvider(p) => {
                self.last_provider_loaded = true;
                // A lookup that waited in vain never clears what a later one found.
                self.home.last_provider = p.or(self.home.last_provider);
                self.maybe_create_deferred_session();
            }
            UiMsg::SoloPick(provider) => {
                // A pick made while it was read is newer.
                self.home.provider_pick.get_or_insert(provider);
            }
            UiMsg::LastModels(stored) => {
                // A choice made while they were read is newer.
                for (provider, model, effort) in stored {
                    let known = self.home.last_models.entry(provider);
                    known.or_insert((model, effort));
                }
            }
            UiMsg::LastTeams(stored) => {
                // A team used while the list was read is newer than what was stored.
                for (ws, team) in stored {
                    if !self.home.last_teams.iter().any(|(id, _)| *id == ws) {
                        self.home.last_teams.push((ws, team));
                    }
                }
            }
            UiMsg::Report(report) => self.report(report),
            UiMsg::Warn(message) => self.warn(message),
            UiMsg::VoiceEngine {
                gen,
                status,
                transcriber,
            } => self.on_voice_engine(gen, status, transcriber),
            UiMsg::VoiceStarted { owner, gen, result } => self.on_voice_started(owner, gen, result),
            UiMsg::VoiceTestStarted { gen, result } => self.on_voice_test_started(gen, result),
            UiMsg::VoiceDefaultInput(name) => self.voice.default_input = name,
            UiMsg::VoiceRecorded { owner, gen, result } => {
                self.on_voice_recorded(owner, gen, result)
            }
            UiMsg::VoiceTranscribed { owner, gen, result } => {
                self.on_voice_transcribed(owner, gen, result)
            }
            UiMsg::VoiceDownload(msg) => self.on_voice_download(msg),
            UiMsg::VoiceModelPicked(path) => {
                self.set_voice_model(path.to_string_lossy().into_owned())
            }
            UiMsg::Computer(msg) => self.on_computer_msg(msg),
            UiMsg::CjkFont(Some(font)) => {
                self.cjk_font = Some(font);
                let (ctx, config) = (self.bridge.ctx.clone(), self.config.clone());
                self.set_fonts(&ctx, &config);
            }
            UiMsg::CjkFont(None) => {
                tracing::warn!("no Traditional Chinese font is installed; CJK text may not show")
            }
            UiMsg::BackupExported(result) => self.on_backup_exported(result),
            UiMsg::BackupValidated(result) => self.on_backup_validated(result),
            UiMsg::BackupImported(result) => self.on_backup_imported(result),
            UiMsg::TerminalReady { id, result } => {
                let was_restoring = self.restoring_terminals.remove(&id);
                match (&result, was_restoring) {
                    (Err(e), true) => {
                        // A saved shell that cannot start has nothing to show: close it.
                        if let Some(cwd) = self.terminals.get(id).map(|vm| vm.cwd.clone()) {
                            tracing::warn!(error = %e, "skipping restored terminal that failed to start");
                            self.close_terminal(id);
                            self.report(ErrorReport::new(
                                crate::i18n::t().app.err_restore_window,
                                format!("{}: {e}", cwd.display()),
                            ));
                        }
                    }
                    (Err(e), false) => {
                        tracing::warn!(error = %e, "terminal shell did not start");
                        self.terminals.attach(id, result);
                    }
                    (Ok(_), _) => self.terminals.attach(id, result),
                }
            }
            UiMsg::ShutdownDone => {
                if let Some(quit) = &mut self.quit {
                    quit.done = true;
                }
            }
            UiMsg::MediaLoaded(loaded) => self.media.on_loaded(&self.bridge.ctx, loaded),
            UiMsg::CanvasOpened(done) => self.on_canvas_opened(done),
            UiMsg::ForkPrompt {
                session,
                provider,
                prompt,
                resume,
                warning,
            } => {
                if let Some(w) = warning {
                    self.warn(w);
                }
                let sent = self.cmd_tx.send(ManagerCmd::Fork {
                    session_id: session,
                    provider,
                    handoff_prompt: prompt,
                    resume_prompt: resume,
                });
                if sent.is_err() {
                    if let Some(vm) = self.sessions.get_mut(&session) {
                        vm.fork_preparing = false;
                    }
                }
            }
            UiMsg::SavedQuota(saved) => {
                // A live report may have arrived first; it wins.
                for q in saved {
                    if !self.quota.iter().any(|(_, x)| x.kind == q.kind) {
                        self.quota.push((QUOTA_PROVIDER, q));
                    }
                }
                self.quota
                    .sort_by_key(|(p, q)| (*p as u8, q.kind == QuotaKind::SevenDay));
            }
        }
    }

    /// Kills every llama-server now, whatever idle grace is pending: after the sessions are
    /// shut down and before the runtime stops, which would drop the grace timers and leave the
    /// servers running. Safe to repeat.
    fn stop_local_servers(&self) {
        if let Some(local) = &self.local {
            local.shutdown();
        }
    }
}
