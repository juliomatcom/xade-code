//! Messages from background tasks to the UI thread, and the bridge that sends them.

use super::*;

/// Everything background tasks send to `App::logic` through the std channel.
pub enum UiMsg {
    App(Box<AppEvent>),
    Cards {
        generation: u64,
        page: Page<SessionCard>,
    },
    /// One workspace's stored sessions for the sidebar's Sessions tab.
    SidebarSessions {
        generation: u64,
        workspace_id: WorkspaceId,
        cards: Vec<SessionCard>,
    },
    Workspaces(u64, Vec<Workspace>),
    /// A folder to select and start a session in, with the list that holds it: a list read
    /// before it was added can still arrive after `OpenWorkspace` does.
    OpenWorkspace(u64, WorkspaceId, Vec<Workspace>),
    /// `open_folder` at startup failed before `OpenWorkspace` could be sent.
    OpenWorkspaceFailed,
    /// Disk bytes under `<data>/worktrees`, counted off the UI thread.
    WorktreesSize {
        generation: u64,
        bytes: u64,
    },
    /// Sessions of an archived chat that had worktrees, found in the store off the UI thread.
    ArchiveWorktreeSessions(Vec<SessionId>),
    /// One provider's preflight (startup, or its Retry).
    Preflight(ProviderId, Result<(), ProviderError>),
    /// A provider's CLI update finished, with the reason if it failed.
    CliUpdated(ProviderId, Result<(), String>),
    /// Computer Use work finished, or its stop shortcut was pressed.
    Computer(ComputerMsg),
    /// A result for the Local models screen.
    Local(crate::agents::local_models::LocalMsg),
    /// The shell of a terminal window started, or could not.
    TerminalReady {
        id: TerminalId,
        result: Result<pty::Pty, String>,
    },
    /// The store holds no session at all, after the first import.
    NoSessions,
    /// A database statistics read for the Database window, tagged with the request it answers.
    DbStats {
        gen: u64,
        result: Result<xade_store::DbStats, String>,
    },
    /// The Usage window's figures, tagged with the request they answer.
    Usage {
        gen: u64,
        result: Result<xade_store::UsageReport, String>,
    },
    /// Provider of the latest Xade Code session, the default for a new one.
    LastProvider(Option<ProviderId>),
    /// The provider picked for solo sessions in an earlier run.
    SoloPick(ProviderId),
    /// The model and thinking level of each provider's latest solo session.
    LastModels(Vec<crate::chat::composer::ModelChoice>),
    /// The team last used in each workspace, latest first.
    LastTeams(Vec<(WorkspaceId, xade_core::TeamId)>),
    /// The fork prompts, read off the UI thread; `warning` says why a bundled one is used.
    ForkPrompt {
        session: SessionId,
        provider: ProviderId,
        prompt: String,
        resume: String,
        warning: Option<String>,
    },
    /// Quota rows saved by earlier runs.
    SavedQuota(Vec<QuotaWindow>),
    /// A provider's answer to `AgentProvider::quota`.
    ProviderQuota(ProviderId, Result<Vec<QuotaGroup>, ProviderError>),
    /// An error from a background task.
    Report(ErrorReport),
    /// A non-fatal problem from a background task, for the status bar.
    Warn(String),
    /// The system CJK font a locale asked for; `None` when none is installed.
    CjkFont(Option<Arc<egui::FontData>>),
    /// A picture a chat asked for, read and decoded.
    MediaLoaded(media::Loaded),
    /// A canvas or web page handed to the browser, or why not.
    CanvasOpened(canvas::Done),
    PickerCards {
        generation: u64,
        page: Page<SessionCard>,
    },
    /// One `running_sessions` poll, minus Xade Code's own children, with the live sessions'
    /// transcript mtimes.
    Running {
        list: Vec<RunningSession>,
        transcripts: Vec<running::TranscriptStat>,
    },
    /// The working tree when a turn started (`None` outside a git repo).
    TurnBase {
        session: SessionId,
        base: Option<crate::chat::turn_files::Snapshot>,
        /// Taken before the prompt went out, so the turn needs no snapshot of its own.
        before_send: bool,
    },
    /// A reopened session's saved turn log.
    RewindLogLoaded {
        session: SessionId,
        log: Vec<crate::chat::rewind_store::StoredTurn>,
        turn_files: Vec<(uuid::Uuid, crate::chat::turn_files::TurnChanges)>,
    },
    /// What rewinding would do, for the dialog.
    RewindPlanned {
        session: SessionId,
        message_id: uuid::Uuid,
        erased: usize,
        plan: crate::chat::turn_files::RewindPlan,
        /// The plan changed since the dialog was first shown.
        replanned: bool,
    },
    /// The files of a rewind were written back (some may have failed).
    RewindApplied {
        session: SessionId,
        message_id: uuid::Uuid,
        report: crate::chat::turn_files::RewindReport,
    },
    /// A finished turn's anchored changes, with its record when stored.
    TurnFiles {
        session: SessionId,
        anchor: uuid::Uuid,
        changes: crate::chat::turn_files::TurnChanges,
        /// The turn's record, already on disk; `None` when it leaves none.
        stored: Option<crate::chat::rewind_store::StoredTurn>,
        /// The tree as the turn ended: where the next turn starts.
        next_base: Option<crate::chat::turn_files::Snapshot>,
        /// The turn's clean flag captured when it ended.
        turn_clean: Option<bool>,
        /// The turn's check state before it ran, captured when it ended.
        turn_check_state: Option<xade_proof::CheckState>,
    },
    /// Local check reruns stored for a session.
    LocalCheckRuns {
        session: SessionId,
        runs: Vec<xade_core::LocalCheckRun>,
    },
    /// Automatic complementary turn checks stored for a session.
    TurnChecks {
        session: SessionId,
        runs: Vec<xade_core::TurnCheckRun>,
    },
    /// An automatic complementary check finished for a turn anchor.
    AutoCheckDone {
        session: SessionId,
        anchor: uuid::Uuid,
        run: Option<xade_core::TurnCheckRun>,
        /// A working-tree print timed out during the run, even if it left no row.
        timed_out: bool,
    },
    /// Completed turns' models for a session.
    TurnModels {
        session: SessionId,
        models: Vec<xade_core::TurnModel>,
    },
    /// A local check run finished, was cancelled or could not run.
    LocalCheckDone {
        session: SessionId,
        id: String,
        report: crate::app::local_check::LocalCheckReport,
    },
    /// A recognized check's two tree prints finished; the pass stores `after` when unchanged.
    CheckPrint {
        session: SessionId,
        tool_use_id: String,
        root: PathBuf,
        taken_at: OffsetDateTime,
        /// When the check's tool call started; a late "before" print stores nothing when an
        /// edit was recorded after this.
        call_started_at: OffsetDateTime,
        /// The "before" print was still running when the tool result arrived.
        late: bool,
        before: Result<xade_proof::TreePrint, xade_proof::PrintError>,
        after: Result<xade_proof::TreePrint, xade_proof::PrintError>,
    },
    /// The git branch of a recognized check's folder, resolved off the UI thread.
    CheckBranch {
        session: SessionId,
        tool_use_id: String,
        branch: Option<String>,
    },
    /// The newest edit time found in a workspace after a turn's file changes.
    WorkspaceEditTime {
        root: PathBuf,
        at: xade_proof::LastEdit,
    },
    /// A tree print attempt for `root` finished (the first result ends loading).
    TreePrintDone {
        root: PathBuf,
        at: xade_proof::LastEdit,
    },
    /// The repo around `dir`, if any, found off the UI thread. `workspace_id` is the workspace
    /// the folder is in; `session` follows the repo when an agent's edit started the lookup.
    RepoResolved {
        dir: PathBuf,
        workspace_id: Option<WorkspaceId>,
        repo: Option<PathBuf>,
        /// What `repo`'s `.git` says it is.
        kind: Option<crate::workspace::git::discover::RepoKind>,
        session: Option<SessionId>,
    },
    /// A workspace's walk for repos ended; their statuses follow as `Git` events.
    GitDiscovery {
        workspace_id: WorkspaceId,
        gen: u64,
        discovery: crate::workspace::git::discover::Discovery,
    },
    /// The statuses of a workspace's repos are all in.
    GitScanDone {
        workspace_id: WorkspaceId,
        gen: u64,
    },
    /// Whether the `.git` of a repo whose status failed is still there.
    RepoCheckGone {
        dir: PathBuf,
        exists: bool,
    },
    /// The git modal's changed files for `dir`.
    GitChanges {
        generation: u64,
        dir: PathBuf,
        result: Result<
            crate::workspace::git::changes::Changes,
            crate::workspace::git::changes::ListError,
        >,
    },
    /// The diff of one file for the git modal.
    GitDiff {
        generation: u64,
        dir: PathBuf,
        rel: String,
        result: Result<DiffData, String>,
    },
    /// The result of a Changes Review run of window `id`; `gen` is the generation of its `start`.
    PrReviewResult {
        id: crate::windows::changes_review_window::ChangesReviewId,
        gen: u64,
        result: Result<
            crate::workspace::changes_review::Review,
            crate::workspace::changes_review::ReviewError,
        >,
    },
    /// The diff of one file of the Changes Review's review; `gen` is the generation of its run.
    PrDiffResult {
        id: crate::windows::changes_review_window::ChangesReviewId,
        gen: u64,
        path: String,
        result: Result<DiffData, String>,
    },
    /// One batch of the Changes Review's AI triage; dropped unless `epoch` is still the window's.
    PrAiTriage {
        id: crate::windows::changes_review_window::ChangesReviewId,
        epoch: u64,
        reviewer: (xade_core::ProviderId, String),
        result: Result<crate::workspace::changes_review::ai::Triage, String>,
    },
    /// The AI review of one file of the Changes Review; dropped unless `epoch` is still the window's.
    PrAiFile {
        id: crate::windows::changes_review_window::ChangesReviewId,
        epoch: u64,
        reviewer: (xade_core::ProviderId, String),
        path: String,
        result: Result<crate::workspace::changes_review::ai::FileVerdict, String>,
    },
    /// How the approval of a PR sent from the Changes Review ended.
    PrApproved {
        id: crate::windows::changes_review_window::ChangesReviewId,
        url: String,
        result: Result<(), crate::workspace::changes_review::ReviewError>,
    },
    /// How posting a comment on a line of a PR from the Changes Review ended.
    PrCommentPosted {
        id: crate::windows::changes_review_window::ChangesReviewId,
        url: String,
        path: String,
        line: usize,
        result: Result<(), crate::workspace::changes_review::ReviewError>,
    },
    /// The branches the Changes Review's source picker offers.
    PrReviewBranches {
        id: crate::windows::changes_review_window::ChangesReviewId,
        gen: u64,
        branches: crate::workspace::changes_review::BranchList,
    },
    /// The files the quick-open listed, one list per root.
    PickerFiles {
        roots: Vec<PathBuf>,
        files: Vec<Vec<String>>,
    },
    /// A session or multi-session folder's file list for `#` autocomplete.
    Files {
        target: WindowKind,
        files: Vec<String>,
    },
    /// A pasted image was saved, or could not be (shown above the input).
    ImageAttached {
        target: WindowKind,
        result: Result<PathBuf, String>,
    },
    /// Files picked with the attach button.
    Attached {
        target: WindowKind,
        paths: Vec<PathBuf>,
    },
    /// A file picked in the Open File dialog.
    FilePicked(PathBuf),
    /// The file tree's menu changed something on disk.
    FileChanged(crate::app::FileChange),
    /// A file an editor window waits for, read and highlighted off the UI thread.
    FileOpened {
        path: PathBuf,
        content: Result<Box<editor::Loaded>, String>,
    },
    /// An `editor::HighlightJob` finished.
    Highlighted {
        id: EditorId,
        done: Box<editor::Highlighted>,
    },
    /// The text at HEAD an editor's change marks compare with, from load `gen`.
    HeadBase {
        id: EditorId,
        gen: u64,
        base: Box<editor::marks::HeadBase>,
    },
    /// An editor's change marks for its text at `revision` against the base of load `gen`;
    /// `None` when the comparison ran out of time.
    ChangeMarks {
        id: EditorId,
        gen: u64,
        revision: u64,
        marks: Option<Vec<editor::marks::LineMark>>,
    },
    /// A poll of the open files finished; holds only the ones whose mtime changed.
    EditorsChecked(Vec<(EditorId, SystemTime, editor::DiskChange)>),
    /// A poll of `settings.json` finished; `loaded` is the parsed file (and its error) when the
    /// mtime changed.
    ConfigChecked {
        mtime: Option<SystemTime>,
        // Boxed: two palettes make it far larger than any other message.
        loaded: Option<Box<(Config, Option<String>)>>,
    },
    /// The AI Settings Save finished: the saved config, or why it failed.
    AiSettingsSaved(Box<Result<Config, String>>),
    /// One AI Settings ask's raw answer; validation and retry happen when it arrives.
    AiSettingsResult {
        epoch: u64,
        result: Result<String, String>,
    },
    /// The picture behind windows is ready, or why it is not.
    BackgroundLoaded {
        request: Box<crate::settings::background::Request>,
        result: Result<egui::ColorImage, String>,
    },
    /// The small picture of a theme preview (`background::preview_key`) is ready, or why not.
    ThemePreviewLoaded {
        key: u64,
        result: Result<egui::ColorImage, String>,
    },
    /// The sessions ended after a quit, or `SHUTDOWN_LIMIT` passed.
    ShutdownDone,
    /// A folder read for the file tree finished.
    DirListed {
        path: PathBuf,
        result: Result<Listing, String>,
    },
    /// Verified outcome of the startup release check.
    UpdateChecked(crate::settings::update::UpdateStatus),
    /// The in-app update's installer finished, or why it did not.
    AppUpdateDone(Result<(), String>),
    /// Export Backup finished: the file written, or why not.
    BackupExported(Result<(PathBuf, backup::ExportSummary), String>),
    /// A file picked in Import Backup, read and checked in full, or why it was refused.
    BackupValidated(Result<backup::ValidatedBackup, String>),
    /// Import Backup was applied, or refused with nothing changed.
    BackupImported(Result<backup::ImportOutcome, String>),
    /// The speech engine check of request `gen` finished.
    VoiceEngine {
        gen: u64,
        status: voice::EngineStatus,
        /// What runs the transcriptions now, built off the UI thread; `None` when not ready.
        transcriber: Option<Arc<dyn crate::voice::Transcriber>>,
    },
    /// The microphone opened for `owner`'s recording `gen`, or could not.
    VoiceStarted {
        owner: WindowKind,
        gen: u64,
        result: Result<Box<dyn crate::voice::capture::AudioSource>, crate::voice::VoiceError>,
    },
    /// The microphone opened for the setup dialog's test `gen`, or could not.
    VoiceTestStarted {
        gen: u64,
        result: Result<Box<dyn crate::voice::capture::AudioSource>, crate::voice::VoiceError>,
    },
    /// The name of the system's default input device, if it has one.
    VoiceDefaultInput(Option<String>),
    /// The recording `gen` stopped: its audio as a WAV file.
    VoiceRecorded {
        owner: WindowKind,
        gen: u64,
        result: Result<Vec<u8>, crate::voice::VoiceError>,
    },
    /// The text of the recording `gen`, or why there is none.
    VoiceTranscribed {
        owner: WindowKind,
        gen: u64,
        result: Result<String, crate::voice::VoiceError>,
    },
    /// A speech model download moved on or ended.
    VoiceDownload(voice::DownloadMsg),
    /// A model file picked in the voice setup dialog.
    VoiceModelPicked(PathBuf),
    /// A save finished; `revision` is the text version that was written.
    Saved {
        id: EditorId,
        revision: u64,
        outcome: SaveOutcome,
    },
}

/// Sends to the UI thread and wakes it.
#[derive(Clone)]
pub struct Bridge {
    pub(super) tx: Sender<UiMsg>,
    pub(super) ctx: egui::Context,
}

impl Bridge {
    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        let (tx, _rx) = std::sync::mpsc::channel();
        Self {
            tx,
            ctx: egui::Context::default(),
        }
    }

    pub fn send(&self, msg: UiMsg) {
        let _ = self.tx.send(msg);
        self.ctx.request_repaint();
    }

    /// Sends without waking the UI: for a result that changes nothing on screen, handled on the
    /// next frame that comes anyway.
    pub fn send_silent(&self, msg: UiMsg) {
        let _ = self.tx.send(msg);
    }
}
