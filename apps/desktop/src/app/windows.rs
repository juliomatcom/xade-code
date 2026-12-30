//! Workspace windows, folders, focus and quitting.

use super::*;
use crate::windows::saved::{Label, Labels};

/// How long an "open in new window" waits for its window before the next one is a plain tab.
const NEW_WINDOW_LIFE: Duration = Duration::from_secs(15);

/// Longest session title kept in the window list and in error reports.
const MAX_LABEL_TITLE: usize = 120;

fn short_title(title: &str) -> String {
    title.chars().take(MAX_LABEL_TITLE).collect()
}

/// One `Name: value` line per fact known, the id always.
fn details(id: uuid::Uuid, label: Option<Label>) -> String {
    let t = &crate::i18n::t().app;
    let label = label.unwrap_or_default();
    let id = id.to_string();
    [
        (t.err_detail_name, label.title),
        (t.err_detail_agent, label.agent),
        (t.err_detail_folder, label.folder),
        (t.err_detail_id, id),
    ]
    .into_iter()
    .filter(|(_, value)| !value.is_empty())
    .map(|(name, value)| format!("{name}: {value}"))
    .collect::<Vec<_>>()
    .join("\n")
}

impl App {
    pub fn add_directory(&self) {
        let (writer, reader, bridge, gen_counter) = (
            self.writer.clone(),
            self.reader.clone(),
            self.bridge.clone(),
            self.workspaces_gen.clone(),
        );
        self.rt.spawn(async move {
            let Some(folder) = rfd::AsyncFileDialog::new().pick_folder().await else {
                return;
            };
            add_workspace(
                &writer,
                &reader,
                &bridge,
                folder.path().to_path_buf(),
                &gen_counter,
            )
            .await;
        });
    }

    /// The guide's last step: pick a folder, then `open_folder` it.
    pub fn open_chosen_folder(&self) {
        let (writer, reader, bridge, gen_counter) = (
            self.writer.clone(),
            self.reader.clone(),
            self.bridge.clone(),
            self.workspaces_gen.clone(),
        );
        self.rt.spawn(async move {
            let Some(folder) = rfd::AsyncFileDialog::new().pick_folder().await else {
                return;
            };
            let root = folder.path().to_path_buf();
            if let Some((generation, id, ws)) =
                add_workspace(&writer, &reader, &bridge, root, &gen_counter).await
            {
                bridge.send(UiMsg::OpenWorkspace(generation, id, ws));
            }
        });
    }

    /// `xade <path>`: adds the folder like Add Directory, then selects it and starts a session.
    pub(super) fn open_folder(&self, root_path: PathBuf) {
        let (writer, reader, bridge, gen_counter) = (
            self.writer.clone(),
            self.reader.clone(),
            self.bridge.clone(),
            self.workspaces_gen.clone(),
        );
        self.rt.spawn(async move {
            if let Some((generation, id, ws)) =
                add_workspace(&writer, &reader, &bridge, root_path, &gen_counter).await
            {
                bridge.send(UiMsg::OpenWorkspace(generation, id, ws));
            } else {
                bridge.send(UiMsg::OpenWorkspaceFailed);
            }
        });
    }

    /// Takes a workspace out of the sidebar; its sessions stay on Home.
    pub fn close_workspace(&mut self, id: WorkspaceId) {
        if self.home.scope == Some(id) {
            self.home.scope = None;
            self.home.page = 0;
            self.refresh_cards();
        }
        let (writer, reader, bridge, gen_counter) = (
            self.writer.clone(),
            self.reader.clone(),
            self.bridge.clone(),
            self.workspaces_gen.clone(),
        );
        self.rt.spawn(async move {
            if let Err(e) = writer.send(WriteOp::CloseWorkspace(id)) {
                let report =
                    ErrorReport::new(crate::i18n::t().app.err_close_workspace, e.to_string());
                return bridge.send(UiMsg::Report(report));
            }
            xade_runtime::flush(&writer).await;
            // Taken after the flush, right before the read, so generation order matches snapshot order.
            let generation = gen_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            match reader.list_workspaces().await {
                Ok(ws) => bridge.send(UiMsg::Workspaces(generation, ws)),
                Err(e) => read_failed(&bridge, crate::i18n::t().app.err_read_workspaces, &e),
            }
        });
    }

    pub fn window_exists(&self, kind: WindowKind) -> bool {
        match kind {
            WindowKind::Session(id) => self.sessions.contains_key(&id),
            WindowKind::MultiSession(id) => self.multi_sessions.contains_key(&id),
            WindowKind::Editor(id) => self.editors.map.contains_key(&id),
            WindowKind::Terminal(id) => self.terminals.contains(id),
            WindowKind::Guide => self.guide.is_some(),
            WindowKind::Database => self.database.is_some(),
            WindowKind::Usage => self.usage.is_some(),
            WindowKind::Git => self.git_window.is_some(),
            WindowKind::ChangesReview(id) => self.changes_review_windows.contains_key(&id),
            WindowKind::Preview(id) => self.previews.contains_key(&id),
        }
    }

    /// The window shown in the focused pane.
    pub fn focused(&self) -> Option<WindowKind> {
        self.layout.focused_kind()
    }

    /// The saved form of a window, if it can be reopened (the guide and unsaved files cannot).
    fn saved_of(&self, kind: WindowKind) -> Option<Saved> {
        match kind {
            // A session nothing was sent to is not in the store: there is nothing to reopen.
            WindowKind::Session(id) => (!self.unstored.contains(&id)).then_some(Saved::Session(id)),
            WindowKind::MultiSession(id) => Some(Saved::MultiSession(id)),
            WindowKind::Editor(id) => self.editors.map.get(&id)?.path.clone().map(Saved::File),
            WindowKind::Terminal(id) => self
                .terminals
                .get(id)
                .map(|vm| Saved::Terminal(vm.cwd.clone())),
            WindowKind::Database => Some(Saved::Database),
            WindowKind::Usage => Some(Saved::Usage),
            WindowKind::Git => Some(Saved::Git),
            WindowKind::ChangesReview(_) => Some(Saved::ChangesReview),
            WindowKind::Preview(_) => None,
            WindowKind::Guide => None,
        }
    }

    /// Adds a window: into its saved pane while restoring, in a pane of its own when an "open in
    /// new window" asked for it, else as a tab of the focused pane. Returns true when a restore
    /// plan placed it.
    pub(crate) fn add_window(&mut self, kind: WindowKind) -> bool {
        if self.layout.contains_kind(kind) {
            // Already open: "open in new window" moves it out of a shared pane.
            if let Some(dir) = self.take_new_window() {
                let panes = self.layout.panes.len();
                self.layout.open_in_new_window(kind, dir);
                self.retile_if_needed(panes);
                self.save_windows();
            }
            return false;
        }
        // The guide has done its job once a chat opens.
        let chat = matches!(kind, WindowKind::Session(_) | WindowKind::MultiSession(_));
        if chat && self.guide.take().is_some() {
            self.layout.remove_kind(WindowKind::Guide);
        }
        let panes = self.layout.panes.len();
        let saved = self.saved_of(kind);
        let planned = match (self.restore_plan.as_mut(), saved) {
            (Some(plan), Some(saved)) => plan.place(&mut self.layout, kind, &saved),
            _ => false,
        };
        if !planned {
            match self.take_new_window() {
                Some(dir) => {
                    self.layout.open_in_new_window(kind, dir);
                }
                None => {
                    self.layout.add_tab(kind);
                }
            }
        }
        if self.restore_plan.as_ref().is_some_and(|p| p.is_done()) {
            self.restore_plan = None;
        }
        self.retile_if_needed(panes);
        self.save_windows();
        planned
    }

    /// Tiles after a window opened: always for a new pane or while tiling is on. A tab added
    /// to a pane of free-floating windows leaves them where they are.
    fn retile_if_needed(&mut self, panes_before: usize) {
        if self.tiling.auto || self.layout.panes.len() != panes_before {
            self.tiling.retile();
        }
    }

    /// The direction of a waiting "open in new window", used up here.
    fn take_new_window(&mut self) -> Option<Option<SplitDir>> {
        self.pending_new_window
            .take()
            .filter(|(_, at)| at.elapsed() < NEW_WINDOW_LIFE)
            .map(|(dir, _)| dir)
    }

    /// Makes the next window that opens a pane of its own, split toward `dir` (or the default
    /// direction), instead of a tab of the focused pane.
    pub fn request_new_window(&mut self, dir: Option<SplitDir>) {
        self.pending_new_window = Some((dir, Instant::now()));
    }

    /// Shared vertical splitter in the gap right of the sidebar; dragging resizes the sidebar and
    /// immediately re-tiles the workspace panes without debounce.
    pub(crate) fn sidebar_splitter(
        &mut self,
        ctx: &egui::Context,
        sidebar_rect: egui::Rect,
        max_w: f32,
    ) {
        let gap_x = sidebar_rect.right() + 5.0;
        let hit = egui::Rect::from_min_max(
            egui::pos2(gap_x - 6.0, sidebar_rect.top() + 4.0),
            egui::pos2(gap_x + 6.0, sidebar_rect.bottom() - 10.0),
        );
        let id = egui::Id::unique("sidebar_splitter");
        let resp = egui::Area::new(id)
            .order(egui::Order::Middle)
            .fixed_pos(hit.min)
            .interactable(true)
            .show(ctx, |ui| {
                let (_, resp) = ui.allocate_exact_size(hit.size(), egui::Sense::click_and_drag());
                if resp.hovered() || resp.dragged() {
                    let line = egui::Rect::from_min_max(
                        egui::pos2(gap_x - 1.0, hit.top()),
                        egui::pos2(gap_x + 1.0, hit.bottom()),
                    );
                    ui.painter().rect_filled(line, 1.0, theme::accent());
                }
                resp
            })
            .inner
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
        if resp.double_clicked() {
            self.sidebar_width = home::SIDEBAR_DEFAULT;
            self.tiling.retile_immediate(self.sidebar_width + 10.0);
        } else if resp.dragged() {
            if let Some(p) = ctx.pointer_interact_pos() {
                self.sidebar_width = (p.x - 5.0).clamp(home::SIDEBAR_MIN, max_w);
                self.tiling.retile_immediate(self.sidebar_width + 10.0);
            }
        }
        ctx.move_to_top(egui::LayerId::new(egui::Order::Middle, id));
    }

    /// True when `kind` is a session or multi-session with a turn streaming or awaiting approval,
    /// or background agents still running (closing stops them too).
    pub(crate) fn is_kind_busy(&self, kind: WindowKind) -> bool {
        let busy = |vm: &SessionVm| {
            matches!(
                vm.shown_status(),
                SessionStatus::Streaming | SessionStatus::NeedsApproval
            )
        };
        match kind {
            WindowKind::Session(id) => self.sessions.get(&id).is_some_and(busy),
            WindowKind::MultiSession(id) => self
                .sessions
                .values()
                .any(|vm| vm.session.multi_session_id == Some(id) && busy(vm)),
            _ => false,
        }
    }

    /// Closes the tabs `kinds`. If any is a running session, asks for confirmation first;
    /// otherwise closes clean tabs at once and prompts for the first dirty editor.
    pub(crate) fn close_tabs(&mut self, kinds: Vec<WindowKind>) {
        if kinds.iter().any(|&k| self.is_kind_busy(k)) {
            self.pending_close_tabs = Some(kinds);
            return;
        }
        self.close_tabs_forced(kinds);
    }

    /// Confirms a pending busy-session close.
    pub fn confirm_close_tabs(&mut self) {
        if let Some(kinds) = self.pending_close_tabs.take() {
            self.close_tabs_forced(kinds);
        }
    }

    /// Closes `kinds` without re-checking for busy sessions; dirty editors still prompt.
    fn close_tabs_forced(&mut self, kinds: Vec<WindowKind>) {
        let mut first_dirty = None;
        for kind in kinds {
            match kind {
                WindowKind::Editor(id) if self.editors.map.get(&id).is_some_and(|vm| vm.dirty) => {
                    first_dirty.get_or_insert(id);
                }
                WindowKind::Session(id) => self.close_session(id),
                WindowKind::MultiSession(id) => self.close_multi_session(id),
                WindowKind::Editor(id) => self.request_close_editor(id),
                WindowKind::Terminal(id) => self.close_terminal(id),
                WindowKind::Guide => self.close_guide(),
                WindowKind::Database => self.close_database(),
                WindowKind::Usage => self.close_usage(),
                WindowKind::Git => self.close_git_window(),
                WindowKind::ChangesReview(id) => self.close_changes_review_window(id),
                WindowKind::Preview(id) => self.close_preview_window(id),
            }
        }
        if let Some(id) = first_dirty {
            self.focus(WindowKind::Editor(id));
            self.request_close_editor(id);
        }
    }

    /// Moves a tab of `pane` into a window of its own, split toward `dir` (default: the side the
    /// pane's shape suggests).
    pub(crate) fn move_tab_to_window(
        &mut self,
        pane: PaneId,
        kind: WindowKind,
        dir: Option<SplitDir>,
    ) {
        let dir = dir.unwrap_or_else(|| self.layout.default_dir(pane));
        if !self.tiling.auto {
            self.layout.rebuild_tree_from_rects();
        }
        if self
            .layout
            .move_tab_to_new_window(pane, kind, dir)
            .is_some()
        {
            self.activate(kind);
            self.request_composer_focus(kind);
            self.tiling.retile();
            self.save_windows();
        }
    }

    /// Closes every tab of `pane`.
    pub fn close_pane(&mut self, pane: PaneId) {
        let tabs = self.layout.pane(pane).map(|p| p.tabs.clone());
        self.close_tabs(tabs.unwrap_or_default());
    }

    /// Reopens the windows saved by the last plain launch (same panes, tabs and splits) and
    /// keeps saving. With no working provider nothing reopens and nothing is saved, so the list
    /// survives; with `restore_windows` off nothing reopens and the saved list is emptied on the
    /// next change.
    pub(crate) fn restore_windows(&mut self, file: PathBuf) {
        if !self.any_available() {
            // A provider still checking may make it possible once it reports.
            if !self.home.pending.is_empty() {
                self.deferred_restore_has_saved = self.config.restore_windows
                    && !crate::windows::saved::load_layout(&file).panes.is_empty();
                self.deferred_restore = Some(file);
            }
            return;
        }
        self.deferred_restore_has_saved = false;
        let loaded = crate::windows::saved::load_layout(&file);
        let mut saved = loaded.clone();
        let mut pruned = false;
        if self.config.restore_windows {
            // A shell whose folder is gone is left out, reported, and dropped from the list.
            let mut gone = Vec::new();
            for pane in &mut saved.panes {
                pane.retain(|w| match w {
                    Saved::Terminal(dir) if !dir.is_dir() => {
                        gone.push(dir.clone());
                        false
                    }
                    _ => true,
                });
            }
            for dir in &gone {
                tracing::warn!(path = %dir.display(), "skipping restored terminal whose folder does not exist");
                self.report(ErrorReport::new(
                    crate::i18n::t().app.err_restore_window,
                    format!("{}: folder does not exist", dir.display()),
                ));
            }
            pruned = !gone.is_empty();
            saved = saved.normalized();
        }
        self.window_labels = crate::windows::saved::load_labels(&file);
        self.windows_file = Some(file);
        if self.config.restore_windows && !saved.panes.is_empty() {
            self.restore_plan = Some(restore::RestorePlan::new(&saved));
            for w in saved.panes.iter().flat_map(|p| p.tabs.iter()) {
                // These open at once, so the plan alone waits for them.
                match w {
                    Saved::Terminal(cwd) => {
                        let id = self.open_terminal_in(cwd.clone());
                        self.restoring_terminals.insert(id);
                    }
                    Saved::Database => self.open_database(),
                    Saved::Usage => self.open_usage(),
                    Saved::Git => self.open_git_window(),
                    Saved::ChangesReview => self.open_changes_review_restored(),
                    Saved::Session(id) => {
                        self.restoring.insert(w.clone());
                        self.open_session(*id);
                    }
                    Saved::MultiSession(id) => {
                        self.restoring.insert(w.clone());
                        self.open_multi_session(*id);
                    }
                    Saved::File(path) => {
                        self.restoring.insert(w.clone());
                        self.open_path(path.clone());
                    }
                }
            }
            self.finish_restore();
        }
        // What was on disk, so the next change writes the list without what was left out.
        self.windows_saved = loaded;
        if pruned && saved.panes.is_empty() {
            self.save_windows();
        }
    }

    /// Once nothing is left to reopen, the plan has nothing more to place.
    pub(super) fn finish_restore(&mut self) {
        if self.restoring.is_empty() {
            self.restore_plan = None;
        }
    }

    /// The layout as saved: panes of windows that can be reopened, with their splits.
    fn saved_layout(&self) -> crate::windows::saved::SavedLayout {
        use crate::windows::saved::{SavedLayout, SavedPane};
        if !self.config.restore_windows {
            return SavedLayout::default();
        }
        let mut index = std::collections::HashMap::new();
        let mut panes = Vec::new();
        for (i, pane) in self.layout.panes.iter().enumerate() {
            index.insert(pane.id, i);
            let mut tabs = Vec::new();
            let mut active = 0;
            for (t, kind) in pane.tabs.iter().enumerate() {
                if t == pane.active {
                    // The active tab's place among the saved ones (the next one if it is not saved).
                    active = tabs.len();
                }
                if let Some(saved) = self.saved_of(*kind) {
                    tabs.push(saved);
                }
            }
            panes.push(SavedPane { tabs, active });
        }
        let tree = self
            .layout
            .tree
            .as_ref()
            .and_then(|t| restore::to_saved_tree(t, &index));
        let focused = self.layout.focused_pane.and_then(|id| index.get(&id));
        SavedLayout {
            panes,
            tree,
            focused: focused.copied().unwrap_or(0),
        }
        .normalized()
    }

    /// Writes the open windows when they changed (unsaved new files are not kept).
    pub(crate) fn save_windows(&mut self) {
        let Some(file) = self.windows_file.clone() else {
            return;
        };
        let now = self.saved_layout();
        let labels = self.labels_of(&now);
        if now == self.windows_saved && labels == self.window_labels {
            return;
        }
        self.windows_saved = now.clone();
        self.window_labels = labels.clone();
        crate::windows::saved::save_layout_later(&self.rt, file, now, labels);
    }

    /// The names of the chats in `layout`, for the saved list.
    fn labels_of(&self, layout: &crate::windows::saved::SavedLayout) -> Labels {
        layout
            .panes
            .iter()
            .flat_map(|pane| &pane.tabs)
            .filter_map(|saved| match saved {
                Saved::Session(id) => Some((id.0, self.session_label(*id)?)),
                Saved::MultiSession(id) => Some((id.0, self.multi_label(*id)?)),
                _ => None,
            })
            .collect()
    }

    /// What is known about a session, open or not: from its window, its card, else the saved
    /// window list.
    fn session_label(&self, id: SessionId) -> Option<Label> {
        if let Some(vm) = self.sessions.get(&id) {
            return Some(Label {
                agent: self.provider_name(vm.session.provider_id).into(),
                folder: vm.cwd.display().to_string(),
                title: short_title(&vm.session.title),
            });
        }
        self.card_label(|card| card.session_id() == Some(id))
            .or_else(|| self.window_labels.get(&id.0).cloned())
    }

    fn multi_label(&self, id: MultiSessionId) -> Option<Label> {
        if let Some(mvm) = self.multi_sessions.get(&id) {
            return Some(Label {
                agent: String::new(),
                folder: self.workspace_folder(mvm.multi.workspace_id),
                title: short_title(&mvm.multi.title),
            });
        }
        self.card_label(|card| card.multi_id() == Some(id))
            .or_else(|| self.window_labels.get(&id.0).cloned())
    }

    fn card_label(&self, is_it: impl Fn(&SessionCard) -> bool) -> Option<Label> {
        let card = self
            .home
            .cards
            .iter()
            .chain(self.home.sidebar_sessions.values().flatten())
            .find(|card| is_it(card))?;
        Some(Label {
            agent: if card.multi_id().is_some() {
                String::new()
            } else {
                self.provider_name(card.provider_id).into()
            },
            folder: self.workspace_folder(card.workspace_id),
            title: short_title(&card.title),
        })
    }

    fn workspace_folder(&self, id: WorkspaceId) -> String {
        self.home
            .workspaces
            .iter()
            .find(|w| w.id == id)
            .map(|w| w.root_path.display().to_string())
            .unwrap_or_default()
    }

    /// What an error report says about the session it is about.
    pub(super) fn session_details(&self, id: SessionId) -> String {
        details(id.0, self.session_label(id))
    }

    pub(super) fn multi_details(&self, id: MultiSessionId) -> String {
        details(id.0, self.multi_label(id))
    }

    /// The Tile button and shortcut: lays the panes out again. Windows moved by hand give the
    /// layout their positions first, so tiling keeps where they are.
    pub fn retile(&mut self) {
        if !self.tiling.auto {
            self.layout.rebuild_tree_from_rects();
        }
        self.tiling.retile();
        self.save_windows();
    }

    /// Shows `kind`: opens it if needed, makes its tab active and its pane focused, and brings
    /// it into view when another pane is maximized.
    pub fn focus(&mut self, kind: WindowKind) {
        let planned = self.add_window(kind);
        if !planned {
            self.activate(kind);
        }
        self.view = View::Workspace;
        self.request_composer_focus(kind);
    }

    /// Activates the tab of an open window; a maximized other pane hands over to its pane, and
    /// a collapsed pane opens.
    pub(crate) fn activate(&mut self, kind: WindowKind) {
        let Some(id) = self.layout.pane_of(kind) else {
            return;
        };
        self.layout.add_tab(kind);
        if self.layout.maximized_pane.is_some_and(|m| m != id) {
            self.layout.maximized_pane = Some(id);
            self.tiling.retile();
        }
        if let Some(pane) = self.layout.pane_mut(id) {
            pane.collapsed = false;
        }
        self.raise = Some(id);
        self.save_windows();
    }

    pub(crate) fn request_composer_focus(&mut self, kind: WindowKind) {
        match kind {
            WindowKind::Session(id) => {
                if let Some(vm) = self.sessions.get_mut(&id) {
                    if vm.renaming.is_none() {
                        vm.focus_input = true;
                    }
                }
            }
            WindowKind::MultiSession(id) => {
                if let Some(mvm) = self.multi_sessions.get_mut(&id) {
                    if mvm.renaming.is_none() {
                        mvm.focus_input = true;
                    }
                }
            }
            _ => {}
        }
    }

    /// The focused window when it is a live session.
    pub(crate) fn focused_session(&self) -> Option<SessionId> {
        self.focused()
            .and_then(WindowKind::session)
            .filter(|id| self.sessions.contains_key(id))
    }

    /// The focused window when it is an open multi-session.
    pub(crate) fn focused_multi_session(&self) -> Option<MultiSessionId> {
        match self.focused() {
            Some(WindowKind::MultiSession(id)) if self.multi_sessions.contains_key(&id) => Some(id),
            _ => None,
        }
    }

    /// Opens a terminal window in `target_dir`.
    pub fn open_terminal(&mut self) {
        self.open_terminal_in(self.target_dir());
    }

    /// Opens a terminal window in `cwd`; its shell starts off the UI thread.
    pub fn open_terminal_in(&mut self, cwd: PathBuf) -> TerminalId {
        let shell = self.config.terminal_shell.clone();
        let vm = TerminalVm::new(shell.as_deref(), cwd.clone());
        let shared = vm.shared.clone();
        let id = self.terminals.insert(vm);
        self.focus(WindowKind::Terminal(id));
        let bridge = self.bridge.clone();
        self.rt.spawn_blocking(move || {
            let result = pty::spawn(shell.as_deref(), &cwd, shared, bridge.ctx.clone());
            bridge.send(UiMsg::TerminalReady { id, result });
        });
        id
    }

    /// Closes a terminal window, ending its shell.
    pub fn close_terminal(&mut self, id: TerminalId) {
        self.terminals.remove(id);
        self.drop_window(WindowKind::Terminal(id));
    }

    /// The shell's process id and the visible screen of every terminal window, for the e2e
    /// tests: a terminal is painted, so it has no labels to read.
    pub fn terminal_screens(&self) -> Vec<(Option<u32>, String)> {
        self.terminals.screens()
    }

    pub fn close_session(&mut self, id: SessionId) {
        let _ = self.cmd_tx.send(ManagerCmd::Close { session_id: id });
        if self.opening.remove(&id) {
            self.abandon(Saved::Session(id));
        }
        self.drop_session(id);
    }

    /// Gives up on a chat closed while loading: nothing waits for it any more.
    pub(super) fn abandon(&mut self, chat: Saved) {
        if self.restoring.remove(&chat) {
            self.finish_restore();
        }
        self.abandoned.insert(chat);
    }

    pub(super) fn drop_session(&mut self, id: SessionId) {
        self.media.shaders.stop_owner(ShaderOwner::Session(id));
        self.media
            .canvases
            .live
            .stop_owner(ShaderOwner::Session(id));
        self.close_previews_for_owner(ShaderOwner::Session(id));
        if let Some(vm) = self.sessions.get_mut(&id) {
            vm.cancel_local_check();
        }
        self.sessions.remove(&id);
        self.computer.forget(id);
        self.drop_window(WindowKind::Session(id));
    }

    pub(super) fn drop_window(&mut self, kind: WindowKind) {
        // The shared cache keeps a viewer per drawn block (and Preview search ranges); clearing it
        // drops the closed window's entries, and open windows / an active find rebuild theirs.
        self.md_cache.clear_viewers();
        if let Some(f) = &mut self.find {
            f.invalidate();
        }
        self.layout.remove_kind(kind);
        self.tiling.retile();
        if self.layout.is_empty() {
            self.view = View::Home;
        }
        self.save_windows();
    }

    /// The folder the focused window works in, before any repo lookup, with the workspace it
    /// is in. A session that edited in a nested repo reports that repo.
    pub(super) fn raw_active_dir(&self) -> Option<(PathBuf, Option<(WorkspaceId, PathBuf)>)> {
        let dir = self.raw_context_dir()?;
        let ws = self.workspace_in_dir(&dir);
        Some((dir, ws))
    }

    fn raw_context_dir(&self) -> Option<PathBuf> {
        if self.view == View::Workspace {
            match self.focused() {
                Some(WindowKind::Session(id)) => {
                    if let Some(vm) = self.sessions.get(&id) {
                        return Some(vm.active_repo.clone().unwrap_or_else(|| vm.cwd.clone()));
                    }
                }
                Some(WindowKind::MultiSession(id)) => {
                    if let Some(vm) = self.multi_sessions.get(&id) {
                        return Some(vm.active_repo.clone().unwrap_or_else(|| vm.cwd.clone()));
                    }
                }
                Some(WindowKind::Editor(id)) => {
                    if let Some(vm) = self.editors.map.get(&id) {
                        let parent = vm.path.as_deref().and_then(|p| p.parent());
                        return Some(parent.map_or_else(|| self.target_dir(), PathBuf::from));
                    }
                }
                Some(WindowKind::Terminal(id)) => {
                    if let Some(vm) = self.terminals.get(id) {
                        return Some(vm.cwd.clone());
                    }
                }
                Some(
                    WindowKind::Guide
                    | WindowKind::Database
                    | WindowKind::Usage
                    | WindowKind::Git
                    | WindowKind::ChangesReview(_)
                    | WindowKind::Preview(_),
                )
                | None => {}
            }
        }
        let ws = &self.home.workspaces;
        match self.home.scope {
            Some(id) => ws.iter().find(|w| w.id == id),
            None => ws.iter().find(|w| w.is_open),
        }
        .map(|w| w.root_path.clone())
    }

    /// The directory the status bar describes: the repo around the focused window's folder
    /// once it is known (a nested repo or submodule beats the folders above it), else the
    /// folder itself. Reads only what lookups already cached.
    pub fn active_dir(&self) -> Option<PathBuf> {
        let (raw, ws) = self.raw_active_dir()?;
        match self.repo_cache.get(&raw) {
            Some(RepoEntry::Resolved(Some(repo))) => Some(repo.clone()),
            Some(RepoEntry::Resolved(None)) => {
                // A workspace that is no repo itself shows the repo it last worked in.
                let remembered = ws
                    .filter(|(_, root)| *root == raw)
                    .and_then(|(id, _)| self.workspace_repo.get(&id))
                    .filter(|_| !matches!(self.git.get(&raw), Some(GitState::Repo { .. })));
                Some(remembered.cloned().unwrap_or(raw))
            }
            Some(RepoEntry::Pending) | None => Some(raw),
        }
    }

    /// `active_dir`, unless the lookup for it is still out: git is not asked about a folder
    /// whose repo is unknown.
    pub(super) fn settled_active_dir(&self) -> Option<PathBuf> {
        let (raw, ws) = self.raw_active_dir()?;
        match self.repo_cache.get(&raw) {
            Some(RepoEntry::Pending) => None,
            None if ws.is_some() => None,
            _ => self.active_dir(),
        }
    }

    pub fn workspace_name(&self, id: WorkspaceId) -> String {
        self.home
            .workspaces
            .iter()
            .find(|w| w.id == id)
            .map(|w| w.display_name.clone())
            .unwrap_or_default()
    }

    /// The workspace with the longest root path containing `path`.
    pub fn workspace_for_path(&self, path: &Path) -> Option<WorkspaceId> {
        self.home
            .workspaces
            .iter()
            .filter(|w| path.starts_with(&w.root_path))
            .max_by_key(|w| w.root_path.components().count())
            .map(|w| w.id)
    }

    /// The workspace a focused window works in.
    pub fn workspace_of(&self, kind: WindowKind) -> Option<WorkspaceId> {
        match kind {
            WindowKind::Session(id) => self.sessions.get(&id).map(|vm| vm.session.workspace_id),
            WindowKind::MultiSession(id) => {
                self.multi_sessions.get(&id).map(|m| m.multi.workspace_id)
            }
            WindowKind::Editor(id) => self
                .editors
                .map
                .get(&id)
                .and_then(|e| e.path.as_deref())
                .and_then(|p| self.workspace_for_path(p)),
            WindowKind::Terminal(id) => self
                .terminals
                .get(id)
                .and_then(|t| self.workspace_for_path(&t.cwd)),
            WindowKind::Preview(id) => {
                self.previews
                    .get(&id)
                    .and_then(|vm| match vm.content.owner() {
                        ShaderOwner::Session(sid) => {
                            self.sessions.get(&sid).map(|vm| vm.session.workspace_id)
                        }
                        ShaderOwner::Multi(mid) => self
                            .multi_sessions
                            .get(&mid)
                            .map(|vm| vm.multi.workspace_id),
                        ShaderOwner::None => None,
                    })
            }
            WindowKind::Guide
            | WindowKind::Database
            | WindowKind::Usage
            | WindowKind::Git
            | WindowKind::ChangesReview(_) => None,
        }
    }

    /// A workspace with any live session or multi-session member streaming.
    pub fn workspace_has_running(&self, ws_id: WorkspaceId) -> bool {
        self.sessions.values().any(|vm| {
            vm.session.workspace_id == ws_id && vm.shown_status() == SessionStatus::Streaming
        })
    }

    /// Selects the focused window's parent project without moving or collapsing any already-open
    /// projects in the sidebar. When no windows are open, collapses all projects and trees.
    pub(crate) fn sync_sidebar_focus(&mut self) {
        let current = (self.view, self.focused());
        if self.last_synced_focus == Some(current) {
            return;
        }
        self.last_synced_focus = Some(current);
        let Some(focused) = current.1 else {
            self.home.sidebar_expanded.clear();
            self.home.sidebar_recent_shown.clear();
            self.collapse_file_tree();
            return;
        };
        if self.view != View::Workspace {
            return;
        }
        let Some(ws_id) = self.workspace_of(focused) else {
            // A reopened window has focus before it has loaded: look again next frame.
            self.last_synced_focus = None;
            return;
        };
        if self.home.scope != Some(ws_id) {
            self.home.scope = Some(ws_id);
            self.home.page = 0;
            self.refresh_cards();
        }
        if self.home.sidebar_expanded.is_empty() {
            self.home.sidebar_expanded.insert(ws_id);
        }
        if self.home.sidebar_expanded.contains(&ws_id) {
            self.refresh_sidebar_sessions(ws_id);
        }
    }

    /// Shows or hides the sidebar and immediately re-tiles workspace panes beside it.
    pub fn set_sidebar_visible(&mut self, visible: bool) {
        if self.sidebar_visible == visible {
            return;
        }
        self.sidebar_visible = visible;
        let next_edge = if visible {
            self.sidebar_width + 10.0
        } else {
            60.0
        };
        self.tiling.retile_immediate(next_edge);
    }

    /// Open sessions (standalone and multi-session) in the workspace.
    pub fn live_count(&self, id: WorkspaceId) -> usize {
        let standalone = self
            .sessions
            .values()
            .filter(|vm| vm.session.multi_session_id.is_none() && vm.session.workspace_id == id)
            .count();
        let multi = self
            .multi_sessions
            .values()
            .filter(|mvm| mvm.multi.workspace_id == id)
            .count();
        standalone + multi
    }

    /// Cancels a window close: busy sessions are asked about first, and every close waits for
    /// the sessions to end.
    pub(super) fn guard_close(&mut self, ctx: &egui::Context) {
        let closing = self.quit.as_ref().is_some_and(|q| q.closing);
        if !ctx.input(|i| i.viewport().close_requested()) || closing {
            return;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        if self.quit.is_some() {
            return;
        }
        if self.busy_sessions() > 0 {
            self.pending_quit = true;
        } else {
            self.begin_exit(ctx);
        }
    }

    /// Quits although sessions are busy.
    pub fn confirm_quit(&mut self, ctx: &egui::Context) {
        self.pending_quit = false;
        self.begin_exit(ctx);
    }

    /// Ends the sessions off the UI thread, so the loading overlay keeps moving meanwhile.
    pub(super) fn begin_exit(&mut self, ctx: &egui::Context) {
        self.quit = Some(Quit::default());
        let quit_turns = self.take_quit_turns();
        let store = self.rewind_store.clone();
        xade_core::proc::signal_shutdown();
        self.cancel_local_checks();
        self.terminals.close_all();
        self.shutdown_voice();
        let (tx, rx) = tokio::sync::oneshot::channel();
        // A manager that is gone drops `tx`, which ends the wait at once.
        let _ = self.cmd_tx.send(ManagerCmd::ShutdownAll(tx));
        let bridge = self.bridge.clone();
        self.rt.spawn(async move {
            if tokio::time::timeout(SHUTDOWN_LIMIT, rx).await.is_err() {
                tracing::warn!("sessions did not shut down in time");
            }
            crate::app::rewind::save_quit_turns(quit_turns, store).await;
            bridge.send(UiMsg::ShutdownDone);
        });
        ctx.request_repaint();
    }

    /// Closes the window once the sessions have ended and the overlay has had a frame on
    /// screen. Part of the update, which a hidden window gets too, though it is never drawn.
    pub(super) fn close_after_quit(&mut self, ctx: &egui::Context) {
        let frame = ctx.cumulative_frame_nr();
        let Some(quit) = self.quit.as_mut().filter(|q| q.done && !q.closing) else {
            return;
        };
        if quit.shown.is_none_or(|shown| frame > shown) {
            quit.closing = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            ctx.request_repaint();
        }
    }

    /// Draws the loading overlay while quitting or changing themes, and applies a pending theme
    /// once it is on screen and the theme's picture is loaded. Runs after everything else, so nothing drawn in this frame sees
    /// the new theme.
    pub(super) fn loading_overlay(&mut self, ctx: &egui::Context) {
        let frame = ctx.cumulative_frame_nr();
        if let Some(quit) = self.quit.as_mut() {
            loading::show(ctx, crate::i18n::t().app.loading_saving);
            quit.shown.get_or_insert(frame);
        } else if let Some(pending) = self.pending_theme.as_mut() {
            loading::show(ctx, crate::i18n::t().app.loading_theme);
            let shown = *pending.shown.get_or_insert(frame);
            // A later frame, in a pass egui will not throw away.
            if self.pending_theme_ready() && frame > shown && !ctx.will_discard() {
                self.apply_pending_theme(ctx);
            }
        } else if self.preparing_worktrees {
            loading::show(ctx, crate::i18n::t().windows.mm_preparing_worktrees);
        } else {
            return;
        }
        ctx.request_repaint();
    }
}
