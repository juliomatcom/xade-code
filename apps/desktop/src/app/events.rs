//! Shortcuts and actions, and the handlers of UI messages and runtime events.

use super::*;

impl App {
    /// Whether `action` would do something now; the menu greys out the ones that would not.
    pub fn action_enabled(&self, action: Action) -> bool {
        let in_workspace = self.view == View::Workspace;
        let focused = self.focused().filter(|k| self.window_exists(*k));
        match action {
            Action::NewSession | Action::NewMultiSession => {
                self.home.scope.is_some() && self.new_provider().is_some()
            }
            Action::Save | Action::SaveAs => matches!(focused, Some(WindowKind::Editor(_))),
            Action::RevealInSidebar => {
                in_workspace
                    && matches!(
                        focused,
                        Some(WindowKind::Editor(id))
                            if self.editors.map.get(&id).is_some_and(|vm| vm.path.is_some())
                    )
            }
            Action::CollapseTree => self.tree.has_expanded(),
            Action::Find | Action::CloseWindow | Action::Maximize => {
                in_workspace && focused.is_some()
            }
            Action::NextWindow | Action::PrevWindow => self
                .layout
                .focused_pane
                .and_then(|id| self.layout.pane(id))
                .is_some_and(|p| p.tabs.len() > 1),
            Action::Retile => in_workspace && !self.layout.is_empty(),
            Action::ToggleView => in_workspace || !self.layout.is_empty(),
            Action::Stop => {
                let streaming = |vm: &SessionVm| vm.status == SessionStatus::Streaming;
                match (self.focused_session(), self.focused_multi_session()) {
                    (Some(id), _) => self.sessions.get(&id).is_some_and(streaming),
                    (None, Some(mid)) => self
                        .sessions
                        .values()
                        .any(|vm| vm.session.multi_session_id == Some(mid) && streaming(vm)),
                    (None, None) => false,
                }
            }
            Action::ToggleAuto => self
                .auto_target()
                .is_some_and(|id| self.sessions.contains_key(&id)),
            Action::ToggleVoice => self.voice_toggle_enabled(),
            Action::ZoomIn | Action::ZoomOut | Action::ZoomReset => {
                let zoom = match action {
                    Action::ZoomIn => config::FontZoom::In,
                    Action::ZoomOut => config::FontZoom::Out,
                    _ => config::FontZoom::Reset,
                };
                let size = self.latest_config().font_size;
                zoom.apply(size) != size
            }
            _ => true,
        }
    }

    /// The session Auto mode toggles: the focused one, or the member tab a multi-session shows.
    pub(super) fn auto_target(&self) -> Option<SessionId> {
        self.focused_session().or_else(|| {
            let mid = self.focused_multi_session()?;
            match self.multi_sessions.get(&mid)?.active_tab {
                MultiTab::Member(sid) => Some(sid),
                MultiTab::Team => None,
            }
        })
    }

    /// The sessions the checks switch covers: the focused one, or every member of the focused team.
    pub(crate) fn checks_targets(&self) -> Vec<SessionId> {
        if let Some(id) = self.focused_session() {
            return vec![id];
        }
        self.focused_multi_session()
            .and_then(|mid| self.multi_sessions.get(&mid))
            .map(|vm| vm.member_ids.clone())
            .unwrap_or_default()
    }

    /// Flips the checks switch of `checks_targets`; a team with any member off turns all on.
    pub(crate) fn toggle_checks(&mut self) {
        let targets = self.checks_targets();
        let on = !targets.iter().all(|id| {
            self.sessions
                .get(id)
                .is_some_and(|vm| vm.session.checks_enabled)
        });
        for session_id in targets {
            if let Some(vm) = self.sessions.get_mut(&session_id) {
                vm.session.checks_enabled = on;
            }
            let _ = self
                .cmd_tx
                .send(ManagerCmd::SetChecksEnabled { session_id, on });
        }
    }

    /// Runs one shortcut. Actions that need a focused session do nothing without one.
    pub fn run_action(&mut self, action: Action) {
        let focused = self.focused_session();
        let focused_editor = match self.focused() {
            Some(WindowKind::Editor(id)) if self.editors.map.contains_key(&id) => Some(id),
            _ => None,
        };
        let in_workspace = self.view == View::Workspace;
        match action {
            Action::NewSession => {
                if self.home.scope.is_none() {
                    self.warn(crate::i18n::t().app.warn_select_workspace);
                } else {
                    self.new_session();
                }
            }
            Action::NewMultiSession => {
                if self.home.scope.is_none() {
                    self.warn(crate::i18n::t().app.warn_select_workspace);
                } else if self.selectable_providers().is_empty() {
                    self.warn(crate::i18n::t().app.warn_no_provider);
                } else {
                    self.new_team_session();
                }
            }
            Action::NewTerminal => self.open_terminal(),
            Action::NewFile => self.new_editor(),
            Action::OpenFile => self.open_file_dialog(),
            Action::Save | Action::SaveAs => {
                if let Some(id) = focused_editor {
                    self.save_editor(id, action == Action::SaveAs, false);
                }
            }
            Action::OpenPicker => {
                if self.picker.take().is_none() {
                    self.picker = Some(PickerState::default());
                    self.refresh_picker();
                }
            }
            Action::SearchSessions => {
                self.view = View::Home;
                self.home.focus_search = true;
            }
            Action::Find => match (&mut self.find, self.layout.focused_kind()) {
                (_, None) => self.warn(crate::i18n::t().app.warn_focus_window),
                (Some(f), _) => f.refocus(),
                (None, _) => self.find = Some(crate::workspace::find::FindState::new()),
            },
            Action::QuickOpen => {
                if self.file_picker.take().is_none() {
                    self.open_file_picker();
                }
            }
            Action::RevealInSidebar => {
                if let (true, Some(id)) = (in_workspace, focused_editor) {
                    match self.editors.map.get(&id).and_then(|vm| vm.path.clone()) {
                        Some(path) => {
                            self.home.sidebar_tab = crate::windows::home::SidebarTab::Files;
                            self.reveal_file_in_sidebar(&path);
                        }
                        None => self.warn(crate::i18n::t().app.warn_save_before_reveal),
                    }
                }
            }
            Action::CollapseTree => self.collapse_file_tree(),
            Action::Stop => {
                if let Some(vm) = focused.and_then(|id| self.sessions.get(&id)) {
                    if vm.status == SessionStatus::Streaming {
                        let _ = self.cmd_tx.send(ManagerCmd::Interrupt {
                            session_id: vm.session.id,
                        });
                    }
                } else if let Some(mid) = self.focused_multi_session() {
                    let _ = self
                        .cmd_tx
                        .send(ManagerCmd::InterruptMultiAll { multi_id: mid });
                }
            }
            Action::CloseWindow => {
                if let (true, Some(kind)) = (in_workspace, self.focused()) {
                    if self.window_exists(kind) {
                        self.close_tabs(vec![kind]);
                    }
                }
            }
            Action::FocusWindow(n) => {
                // The n-th tab of the focused pane.
                let kind = self
                    .layout
                    .focused_pane
                    .and_then(|id| self.layout.pane(id))
                    .and_then(|p| p.tabs.get(usize::from(n).saturating_sub(1)).copied());
                if let Some(kind) = kind.filter(|k| self.window_exists(*k)) {
                    self.focus(kind);
                }
            }
            Action::NextWindow | Action::PrevWindow => {
                let delta = if action == Action::NextWindow { 1 } else { -1 };
                let kind = self.layout.focused_pane.and_then(|id| {
                    let many = self.layout.pane(id).is_some_and(|p| p.tabs.len() > 1);
                    many.then(|| self.layout.cycle_tab(id, delta)).flatten()
                });
                if let Some(kind) = kind {
                    self.focus(kind);
                }
            }
            Action::Maximize => {
                if let (true, Some(id)) = (in_workspace, self.layout.focused_pane) {
                    self.layout.maximized_pane =
                        (self.layout.maximized_pane != Some(id)).then_some(id);
                    self.tiling.retile();
                    self.raise = Some(id);
                }
            }
            Action::ToggleSidebar => self.set_sidebar_visible(!self.sidebar_visible),
            Action::Retile => self.retile(),
            Action::ToggleView => {
                if in_workspace {
                    self.view = View::Home;
                    self.refresh_cards();
                } else if !self.layout.is_empty() {
                    self.view = View::Workspace;
                }
            }
            Action::ToggleAuto => {
                let target = self.auto_target();
                if let Some(vm) = target.and_then(|id| self.sessions.get_mut(&id)) {
                    vm.session.auto_mode = !vm.session.auto_mode;
                    let _ = self.cmd_tx.send(ManagerCmd::SetAutoMode {
                        session_id: vm.session.id,
                        on: vm.session.auto_mode,
                    });
                }
            }
            Action::ToggleVoice => self.toggle_voice(),
            Action::Shortcuts => self.keymaps_open = !self.keymaps_open,
            #[cfg(debug_assertions)]
            Action::DebugPanic => panic!("forced panic (debug key)"),
            #[cfg(debug_assertions)]
            Action::DebugKillWriter => {
                let _ = self.writer.send(WriteOp::Poison);
            }
            Action::OpenSettings => self.open_settings(),
            Action::ZoomIn => self.zoom_font(config::FontZoom::In),
            Action::ZoomOut => self.zoom_font(config::FontZoom::Out),
            Action::ZoomReset => self.zoom_font(config::FontZoom::Reset),
            // Handled by the composer and the modals themselves.
            Action::Send | Action::SendOther | Action::CloseModal => {}
        }
    }

    /// Reads this frame's shortcuts, before any widget can take the keys.
    pub(super) fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        self.chord.expire(now);
        let terminal_focused = matches!(
            self.focused(),
            Some(WindowKind::Terminal(id))
                if ctx.memory(|m| m.has_focus(crate::workspace::terminal::view::body_id(id)))
        );
        let actions = ctx.input_mut(|i| keymap::poll(i, &mut self.chord, now, terminal_focused));
        for action in actions {
            if self.settings_modal.is_some() {
                // The Settings window is on top: the shortcut saves it, and the rest wait.
                if action == Action::Save {
                    if let Some(modal) = self.settings_modal.as_mut() {
                        modal.request_save();
                    }
                }
            } else if self.schedules_modal.is_some() {
                // The dialog is on top: the shortcut saves there, and the rest wait.
                if action == Action::Save {
                    self.save_in_schedules_modal();
                }
            } else if self.teams_modal.is_none() {
                self.run_action(action);
            } else if action == Action::Save {
                self.save_in_teams_modal();
            }
        }
        if let Some(left) = self.chord.remaining(now) {
            ctx.request_repaint_after(left);
        }
        let typed_help = ctx.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, egui::Event::Text(t) if t == "?"))
        });
        if typed_help
            && self.teams_modal.is_none()
            && self.schedules_modal.is_none()
            && self.settings_modal.is_none()
            && !ctx.egui_wants_keyboard_input()
        {
            self.keymaps_open = true;
        }
    }

    pub(super) fn on_app_event(&mut self, ev: AppEvent) {
        let AppEvent { session_id, kind } = ev;
        // A fork ends with one of these two for its source; unrelated errors leave it alone.
        match &kind {
            AppEventKind::ForkPreparing { from } => self.set_fork_preparing(*from, true),
            AppEventKind::SessionForked { from, .. } | AppEventKind::ForkFailed { from, .. } => {
                self.set_fork_preparing(*from, false)
            }
            _ => {}
        }
        match (session_id, kind) {
            (
                _,
                AppEventKind::Throwaway {
                    provider_session_id,
                    active,
                },
            ) => {
                if active {
                    self.throwaways.insert(provider_session_id);
                } else {
                    self.throwaways.remove(&provider_session_id);
                }
            }
            (_, AppEventKind::ForkFailed { message, .. }) => {
                self.report(ErrorReport::new(crate::i18n::t().app.err_generic, message))
            }
            (Some(id), AppEventKind::DiffReviewStarted { reviewer }) => {
                if self
                    .review_modal
                    .as_ref()
                    .is_some_and(|m| m.session_id == id)
                {
                    self.review_modal = None;
                }
                if let Some(vm) = self.sessions.get_mut(&id) {
                    vm.review_running = Some(reviewer);
                    vm.review_cancelling = false;
                }
            }
            (Some(id), AppEventKind::DiffReviewReady { message, .. }) => {
                if let Some(vm) = self.sessions.get_mut(&id) {
                    vm.review_running = None;
                    vm.review_cancelling = false;
                    // The suggested prompt waits in the chat, under the review, for a click.
                    vm.messages.push(message);
                }
            }
            (
                Some(id),
                AppEventKind::DiffReviewFailed {
                    message,
                    is_warning,
                    ..
                },
            ) => {
                if is_warning {
                    if let Some(modal) = self.review_modal.as_mut().filter(|m| m.session_id == id) {
                        modal.starting = false;
                        modal.warning = Some(message);
                        if let Some(vm) = self.sessions.get_mut(&id) {
                            vm.review_running = None;
                            vm.review_cancelling = false;
                        }
                        return;
                    }
                } else if self
                    .review_modal
                    .as_ref()
                    .is_some_and(|m| m.session_id == id)
                {
                    self.review_modal = None;
                }
                // A window that is gone (the session closed) has nobody to tell; stopping a review
                // is not an error either.
                let report = self.sessions.get_mut(&id).is_some_and(|vm| {
                    vm.review_running = None;
                    !std::mem::take(&mut vm.review_cancelling)
                });
                if report {
                    if is_warning {
                        self.warn(message);
                    } else {
                        self.report(ErrorReport::new(crate::i18n::t().app.err_generic, message));
                    }
                }
            }
            (_, AppEventKind::Quota(q)) => {
                self.quota.retain(|(_, x)| x.kind != q.kind);
                self.quota.push((QUOTA_PROVIDER, q));
                self.quota
                    .sort_by_key(|(p, q)| (*p as u8, q.kind == QuotaKind::SevenDay));
            }
            (Some(id), AppEventKind::TokenRate(rate)) => {
                if let Some(vm) = self.sessions.get_mut(&id) {
                    vm.token_rate = Some((rate, Some(std::time::Instant::now())));
                }
            }
            (Some(id), AppEventKind::Ttft(ev)) => {
                if let Some(vm) = self.sessions.get_mut(&id) {
                    match ev {
                        TtftEvent::Started => {
                            vm.ttft = Some(TtftState::Waiting(std::time::Instant::now()));
                            vm.token_rate = None;
                        }
                        TtftEvent::Done(secs) => vm.ttft = Some(TtftState::Done(secs)),
                        TtftEvent::Cancelled => vm.ttft = None,
                    }
                }
            }
            (
                _,
                AppEventKind::ImportDone {
                    imported,
                    updated,
                    pending,
                },
            ) => {
                // One per provider; the run is over once none is still being read.
                self.home.importing = pending > 0;
                tracing::info!(imported, updated, pending, "import done");
                if imported > 0 || updated > 0 || pending == 0 {
                    self.refresh_workspaces();
                    self.refresh_cards();
                }
                if pending == 0 {
                    if !self.first_import_done {
                        // A first launch learns here which CLI was used last.
                        self.load_last_provider(Duration::ZERO);
                    }
                    self.first_import_done = true;
                    self.offer_guide();
                    for id in std::mem::take(&mut self.reloading) {
                        self.open_session(id);
                    }
                }
            }
            (_, AppEventKind::Git { dir, state, scan }) => {
                // A timed-out read says nothing: the folder keeps the status it had, or none.
                if state != GitState::TimedOut {
                    if let GitState::Repo { head_oid, .. } = &state {
                        for vm in self.editors.map.values_mut() {
                            vm.marks.head_seen(&dir, head_oid.as_deref());
                        }
                    }
                    let not_a_repo = state == GitState::NotARepo;
                    if self.git.get(&dir) != Some(&state) {
                        self.git.insert(dir.clone(), state);
                        self.rebuild_git_changed();
                    }
                    if not_a_repo {
                        self.check_repo_gone(&dir);
                    }
                }
                // A scan's read must not end a `refresh_git` or a queued one still to answer.
                if !scan {
                    self.git_round.remove(&dir);
                    self.git_inflight.remove(&dir);
                    if self.git_stale.remove(&dir) {
                        self.refresh_git(dir);
                    }
                }
            }
            (Some(id), AppEventKind::Error(msg)) if self.restoring.remove(&Saved::Session(id)) => {
                tracing::warn!(session = %id.0, error = %msg, "skipping restored session that could not be opened");
                let details = self.session_details(id);
                self.opening.remove(&id);
                self.drop_session(id);
                self.finish_restore();
                self.report(
                    ErrorReport::new(crate::i18n::t().app.err_restore_window, msg)
                        .with_details(details),
                );
            }
            (Some(id), AppEventKind::Error(msg)) if self.abandoned.remove(&Saved::Session(id)) => {
                tracing::warn!(session = %id.0, error = %msg, "a session closed while loading failed to open");
            }
            (Some(id), AppEventKind::Error(msg))
                if self
                    .sessions
                    .get(&id)
                    .is_some_and(|vm| vm.worktree_landing || vm.worktree_removing) =>
            {
                // A user Land or Remove result other than success: keep it under the card and
                // let the button respond again.
                if let Some(vm) = self.sessions.get_mut(&id) {
                    vm.worktree_landing = false;
                    vm.worktree_removing = false;
                    vm.worktree_error = Some(msg);
                }
            }
            (id, AppEventKind::Error(msg)) => {
                self.preparing_worktrees = false;
                match id {
                    Some(id) => {
                        if let Some(vm) = self.sessions.get_mut(&id) {
                            vm.running_checks.clear();
                        }
                    }
                    None => {
                        for vm in self.sessions.values_mut() {
                            vm.running_checks.clear();
                        }
                    }
                }
                if let Some(modal) = self.teams_modal.as_mut() {
                    modal.on_error();
                }
                if let Some(modal) = self.schedules_modal.as_mut() {
                    modal.on_error();
                }
                let t = &crate::i18n::t().app;
                let report = match id {
                    Some(id) => {
                        let title = if self.opening.remove(&id) {
                            tracing::warn!(session = %id.0, "session could not be opened");
                            self.background.remove(&id);
                            // No history is coming: its tab would load for ever.
                            let tab = WindowKind::Session(id);
                            if !self.sessions.contains_key(&id) && self.layout.contains_kind(tab) {
                                self.drop_window(tab);
                            }
                            t.err_open_session
                        } else {
                            t.err_generic
                        };
                        ErrorReport::new(title, msg).with_details(self.session_details(id))
                    }
                    None => ErrorReport::new(t.err_generic, msg),
                };
                self.report(report);
            }
            (Some(id), AppEventKind::SessionRewound { messages, .. }) => {
                self.on_session_rewound(id, messages);
            }
            (Some(id), AppEventKind::RewindFailed { error, .. }) => {
                self.on_rewind_failed(id, error);
            }
            (
                _,
                AppEventKind::ProviderSwitched {
                    session,
                    from,
                    handoff,
                },
            ) => self.on_provider_switched(session, from, handoff),
            (_, AppEventKind::ProviderSwitchFailed { session_id, error }) => {
                self.on_provider_switch_failed(session_id, error);
            }
            (Some(id), AppEventKind::HandoffPending(note)) => {
                if let Some(vm) = self.sessions.get_mut(&id) {
                    vm.handoff = Some(note);
                }
            }
            (Some(id), AppEventKind::SessionDeleted { .. }) => {
                let store = self.rewind_store.clone();
                self.rt.spawn_blocking(move || store.delete(id));
                self.drop_session(id);
                self.background.remove(&id);
                self.reloading.remove(&id);
                if self.pending_open.as_ref().is_some_and(|p| p.id == id) {
                    self.pending_open = None;
                }
                self.refresh_workspaces();
                self.refresh_cards();
            }
            (Some(id), AppEventKind::SessionForked { .. }) => {
                self.refresh_workspaces();
                self.refresh_cards();
                self.open_session(id);
            }
            (Some(_), AppEventKind::SessionCreated(s)) => {
                // A scheduled run starts headless: no window until the user opens it.
                if s.schedule_status.is_none() {
                    // Before its window opens, so the saved list leaves it out.
                    self.unstored.insert(s.id);
                    if s.multi_session_id.is_none() {
                        self.note_model_choice((s.provider_id, s.model_id.clone(), s.effort));
                    }
                    self.insert_vm(s, Vec::new());
                }
                self.refresh_workspaces();
                self.refresh_cards();
            }
            (Some(id), AppEventKind::SessionStored) => {
                self.unstored.remove(&id);
                self.save_windows();
                self.refresh_cards();
            }
            (Some(_), AppEventKind::SessionOpened { session, .. })
                if self.abandoned.remove(&Saved::Session(session.id)) => {}
            (Some(_), AppEventKind::SessionOpened { session, messages }) => {
                self.restoring.remove(&Saved::Session(session.id));
                let id = session.id;
                self.opening.remove(&id);
                self.unstored.remove(&id);
                self.insert_vm(session, messages);
                self.load_rewind_log(id);
                self.load_local_check_runs(id);
                self.load_turn_checks(id);
                self.load_turn_models(id);
                self.media.refresh_files();
                self.refresh_workspaces();
            }
            (Some(id), AppEventKind::Status(status)) => {
                let recorder = self.remote.turn_recorder();
                // The turn is over: the computer is free for another session.
                if matches!(
                    status,
                    SessionStatus::Idle | SessionStatus::Closed | SessionStatus::Error(_)
                ) {
                    self.computer.controller.turn_ended(id);
                    if let Some(vm) = self.sessions.get_mut(&id) {
                        vm.computer_waits = false;
                    }
                }
                if status == SessionStatus::Closed {
                    if self
                        .sessions
                        .get(&id)
                        .is_some_and(|vm| vm.session.multi_session_id.is_some())
                    {
                        if let Some(vm) = self.sessions.get_mut(&id) {
                            vm.status = SessionStatus::Closed;
                            vm.background = 0;
                            vm.stop_background();
                            vm.running_checks.clear();
                            vm.cancel_local_check();
                            vm.computer_on = false;
                            vm.turn_base = None;
                        }
                        self.computer.forget(id);
                        return;
                    }
                    // A rewind closes the runtime's actor; the window stays.
                    if self.rewinding.contains(&id) {
                        return;
                    }
                    // An unattended scheduled run closing has no window to drop.
                    if !self.sessions.contains_key(&id)
                        && !self.layout.contains_kind(WindowKind::Session(id))
                    {
                        return;
                    }
                    return self.drop_session(id);
                }
                if let Some(vm) = self.sessions.get_mut(&id) {
                    if status != SessionStatus::NeedsApproval {
                        vm.pending_permission = None;
                    }
                    // The prompt that waited for its snapshot has reached the session (a stray
                    // Idle says nothing about it).
                    if matches!(
                        status,
                        SessionStatus::Starting
                            | SessionStatus::Streaming
                            | SessionStatus::Error(_)
                    ) {
                        vm.rewind.sending = false;
                    }
                    let previous = vm.status.clone();
                    let was_busy = matches!(
                        previous,
                        SessionStatus::Starting
                            | SessionStatus::Streaming
                            | SessionStatus::NeedsApproval
                    );
                    if !was_busy
                        && matches!(&status, SessionStatus::Starting | SessionStatus::Streaming)
                    {
                        vm.activity = crate::ui::working::Activity::turn_started();
                        vm.turn_clean = None;
                        vm.turn_check_state = Some(vm.check_state.clone());
                    }
                    if matches!(&status, SessionStatus::Error(_)) {
                        vm.turn_clean = Some(false);
                    }
                    if status == SessionStatus::Streaming && !was_busy {
                        vm.local_check_error = None;
                        vm.worktree_error = None;
                    }
                    if vm.status == SessionStatus::Idle
                        && status == SessionStatus::Streaming
                        && !matches!(vm.ttft, Some(TtftState::Waiting(_)))
                    {
                        vm.ttft = None;
                        vm.token_rate = None;
                    }
                    vm.status = status;
                    if vm.session.worktree_path.is_some()
                        && matches!(
                            vm.status,
                            SessionStatus::Starting
                                | SessionStatus::Streaming
                                | SessionStatus::Idle
                        )
                    {
                        vm.worktree_exists = vm
                            .session
                            .worktree_path
                            .as_ref()
                            .is_some_and(|path| path.exists());
                    }
                    if matches!(vm.status, SessionStatus::Error(_))
                        || (vm.status == SessionStatus::Idle
                            && matches!(
                                previous,
                                SessionStatus::Streaming | SessionStatus::NeedsApproval
                            ))
                    {
                        vm.running_checks.clear();
                    }
                    if matches!(vm.status, SessionStatus::Idle | SessionStatus::Error(_)) {
                        vm.hold_metrics_at_turn_end();
                    }
                    if matches!(vm.status, SessionStatus::Closed | SessionStatus::Error(_)) {
                        vm.background = 0;
                        vm.stop_background();
                    }
                    if vm.session.multi_session_id.is_some()
                        && matches!(
                            vm.status,
                            SessionStatus::Idle | SessionStatus::Closed | SessionStatus::Error(_)
                        )
                    {
                        vm.turn_base = None;
                    }
                    // A turn that ends in failure, or without its `TurnComplete`, still changed
                    // files: compare them like any other. Team members get TurnFiles from the
                    // runtime actor instead.
                    if vm.session.multi_session_id.is_none() {
                        if (matches!(vm.status, SessionStatus::Error(_))
                            || (vm.status == SessionStatus::Idle && was_busy))
                            && vm.rewind.turn_prompt.is_some()
                        {
                            crate::app::finish_turn(
                                vm,
                                &self.rt,
                                &self.bridge,
                                &self.rewind_store,
                                recorder,
                            );
                        } else if matches!(vm.status, SessionStatus::Error(_)) {
                            vm.turn_snapshotting = false;
                            vm.turn_base = None;
                        }
                        if vm.status == SessionStatus::Streaming && !vm.turn_snapshotting {
                            vm.turn_snapshotting = true;
                            let (dir, bridge) = (vm.cwd.clone(), self.bridge.clone());
                            self.rt.spawn(async move {
                                let base = crate::chat::turn_files::snapshot(&dir).await;
                                bridge.send(UiMsg::TurnBase {
                                    session: id,
                                    base,
                                    before_send: false,
                                });
                            });
                        }
                    }
                    // While the turn's snapshot comparison runs, the queue waits for it.
                    if vm.status == SessionStatus::Idle && !vm.rewind.settling {
                        let ctx = (&self.rt, &self.bridge, &self.cmd_tx);
                        crate::app::rewind::send_queued(vm, None, ctx, self.editors.ide_context());
                    }
                }
            }
            (Some(id), AppEventKind::TurnFiles(mut changes)) => {
                let recorder = self.remote.turn_recorder();
                if let Some(vm) = self.sessions.get_mut(&id) {
                    if vm.session.multi_session_id.is_some() {
                        vm.turn_base = None;
                    }
                    let root = check_root(&self.home.workspaces, vm);
                    spawn_turn_edit_scan(&self.rt, &self.bridge, root, &changes);
                    let prompt_id = vm
                        .messages
                        .iter()
                        .rev()
                        .find(|m| crate::chat::conversation::starts_turn(m))
                        .map(|m| m.id);
                    changes.prompt_id = prompt_id;
                    let recording =
                        !changes.untracked && prompt_id.is_some() && !changes.files.is_empty();
                    if recording {
                        let files = changes.files.clone();
                        let end_seq = vm.messages.iter().map(|m| m.seq).max().unwrap_or(0);
                        let session_id = vm.session.id;
                        let store = self.rewind_store.clone();
                        self.rt.spawn_blocking(move || {
                            store.record_turn(session_id, prompt_id, end_seq, &files);
                            recorder.send(session_id, prompt_id);
                        });
                    } else {
                        recorder.send(vm.session.id, prompt_id);
                    }
                    if let Some(anchor) = vm.messages.last().map(|m| m.id) {
                        changes.drop_others();
                        let turn_clean = vm.turn_clean;
                        let turn_check_state = vm.turn_check_state.clone();
                        crate::app::auto_check::maybe_start(
                            &self.home.workspaces,
                            &self.tree_print_timeouts,
                            &self.throwaways,
                            &self.bridge,
                            id,
                            anchor,
                            turn_clean,
                            turn_check_state,
                            vm,
                            &changes,
                        );
                        if !changes.files.is_empty() {
                            vm.turn_files.insert(anchor, changes);
                        }
                    }
                }
            }
            (Some(id), AppEventKind::TurnBase(base)) => {
                if let Some(vm) = self.sessions.get_mut(&id) {
                    vm.turn_base = Some(base);
                }
            }
            (Some(id), AppEventKind::AutonomousTurn) => {
                if let Some(vm) = self.sessions.get_mut(&id) {
                    vm.pending_turn_start = true;
                }
            }
            (Some(id), AppEventKind::Provider(p, at)) => self.on_provider_event_at(id, p, at),
            (Some(id), AppEventKind::MemberMessage(msg)) => {
                if let Some(vm) = self.sessions.get_mut(&id) {
                    // Only a new user prompt jumps to the end; broadcasts and replies follow `stick_to_bottom`.
                    vm.scroll_to_end |= msg.role == Role::User && msg.sender_handle.is_none();
                    if msg.role == Role::User {
                        if xade_core::Delivery::of(&msg) != Some(xade_core::Delivery::Steered) {
                            vm.pending_turn_start = false;
                        }
                        flush_live_before_steer(vm);
                        mark_sent(vm);
                        vm.local_check_error = None;
                    }
                    vm.messages.push(msg);
                    vm.error = None;
                }
            }
            (Some(id), AppEventKind::MemberRefreshed { .. }) => {
                if let Some(vm) = self.sessions.get_mut(&id) {
                    vm.session.usage.context_tokens_used = 0;
                    let seq = vm.messages.iter().map(|m| m.seq).max().unwrap_or(0) + 1;
                    vm.messages.push(Message {
                        id: uuid::Uuid::new_v4(),
                        session_id: id,
                        seq,
                        role: Role::System,
                        content_text: crate::i18n::t().windows.multi_context_refreshed.into(),
                        thinking_text: None,
                        tool_name: None,
                        tool_use_id: None,
                        tool_payload_json: None,
                        is_error: false,
                        created_at: time::OffsetDateTime::now_utc(),
                        provider_id: None,
                        sender_handle: None,
                        starts_turn: false,
                    });
                }
            }
            (Some(id), AppEventKind::UserMessage { message }) => {
                if let Some(vm) = self.sessions.get_mut(&id) {
                    if message.role == Role::User
                        && xade_core::Delivery::of(&message) != Some(xade_core::Delivery::Steered)
                    {
                        vm.pending_turn_start = false;
                    }
                    // A prompt typed in this window is already shown under the same id.
                    if vm.messages.iter().any(|m| m.id == message.id) {
                        return;
                    }
                    vm.scroll_to_end = true;
                    flush_live_before_steer(vm);
                    mark_sent(vm);
                    if message.role == Role::User {
                        vm.local_check_error = None;
                    }
                    vm.messages.push(message);
                    vm.error = None;
                }
            }
            (
                Some(id),
                AppEventKind::PermissionResolved {
                    request_id,
                    auto_enabled,
                },
            ) => {
                if let Some(vm) = self.sessions.get_mut(&id) {
                    // The actor already turned Auto on; the window only mirrors it.
                    if auto_enabled {
                        vm.session.auto_mode = true;
                    }
                    if let Some(p) = vm
                        .pending_permission
                        .take_if(|p| p.request_id == request_id)
                    {
                        if vm
                            .diff
                            .as_ref()
                            .is_some_and(|d| d.tool_use_id == p.tool_use_id)
                        {
                            vm.diff = None;
                        }
                    }
                }
            }
            (Some(id), AppEventKind::AutoModeChanged { on }) => {
                if let Some(vm) = self.sessions.get_mut(&id) {
                    vm.session.auto_mode = on;
                }
            }
            (Some(id), AppEventKind::ShellProxyStatus(status)) => {
                if let Some(vm) = self.sessions.get_mut(&id) {
                    vm.shell_proxy_inactive = status.inactive_reason();
                }
            }
            (Some(id), AppEventKind::WorktreeLanded { at, files, .. }) => {
                let main_cwd = self.sessions.get_mut(&id).map(|vm| {
                    vm.session.worktree_landed_at = Some(at);
                    vm.worktree_landing = false;
                    vm.worktree_removing = false;
                    vm.worktree_error = None;
                    vm.worktree_exists = true;
                    vm.main_cwd.clone()
                });
                if let Some(root) = main_cwd.filter(|_| !files.is_empty()) {
                    self.note_workspace_edit(root, at);
                }
            }
            (
                _,
                AppEventKind::WorktreeRemoved {
                    session_id,
                    path,
                    kept,
                },
            ) => {
                if let Some(vm) = self.sessions.get_mut(&session_id) {
                    vm.worktree_removing = false;
                    if kept.is_none() {
                        vm.worktree_exists = false;
                        vm.worktree_error = None;
                    } else {
                        vm.worktree_exists = true;
                        vm.worktree_error =
                            kept.as_deref().map(crate::i18n::t().chat.worktree_kept);
                    }
                }
                let sweep_done = if let Some(sweep) = self.archive_sweep.as_mut() {
                    if sweep.pending.remove(&session_id) {
                        if let Some(reason) = kept {
                            sweep.kept.push((path, reason));
                        }
                        sweep.pending.is_empty()
                    } else {
                        false
                    }
                } else {
                    false
                };
                if sweep_done {
                    if let Some(sweep) = self.archive_sweep.take() {
                        if !sweep.kept.is_empty() {
                            let list = sweep
                                .kept
                                .iter()
                                .map(|(path, reason)| format!("{}: {reason}", path.display()))
                                .collect::<Vec<_>>()
                                .join("; ");
                            let msg = (crate::i18n::t().app.archive_worktrees_kept)(&list);
                            self.warn(msg);
                        }
                    }
                }
            }
            (_, AppEventKind::WorktreesCleaned { removed, kept }) => {
                self.worktrees_cleaning = false;
                self.worktrees_cleaned = Some((removed, kept));
                for vm in self.sessions.values_mut() {
                    if let Some(path) = &vm.session.worktree_path {
                        vm.worktree_exists = path.exists();
                    }
                }
                self.refresh_worktrees_size();
            }
            (_, AppEventKind::MultiCreated { multi, members }) => {
                self.preparing_worktrees = false;
                self.note_team_used(multi.workspace_id, multi.team_id);
                let pairs = members.into_iter().map(|s| (s, Vec::new())).collect();
                self.insert_multi_vm(multi, pairs, Vec::new());
                self.refresh_workspaces();
                self.refresh_cards();
            }
            (
                _,
                AppEventKind::MultiPromoted {
                    source_session_id,
                    multi,
                    members,
                    team_messages,
                },
            ) => {
                self.preparing_worktrees = false;
                self.note_team_used(multi.workspace_id, multi.team_id);
                self.insert_multi_vm(multi, members, team_messages);
                self.close_session(source_session_id);
                self.refresh_workspaces();
                self.refresh_cards();
            }
            (_, AppEventKind::MultiOpened { multi, .. })
                if self.abandoned.remove(&Saved::MultiSession(multi.id)) => {}
            (_, AppEventKind::MultiOpenFailed { multi_id, .. })
                if self.abandoned.remove(&Saved::MultiSession(multi_id)) => {}
            (
                _,
                AppEventKind::MultiOpened {
                    multi,
                    members,
                    team_messages,
                },
            ) => {
                self.restoring.remove(&Saved::MultiSession(multi.id));
                let member_ids: Vec<SessionId> =
                    members.iter().map(|(session, _)| session.id).collect();
                self.insert_multi_vm(multi, members, team_messages);
                for sid in member_ids {
                    self.load_rewind_log(sid);
                    self.load_local_check_runs(sid);
                    self.load_turn_checks(sid);
                    self.load_turn_models(sid);
                }
                self.media.refresh_files();
                self.refresh_workspaces();
            }
            (_, AppEventKind::MultiOpenFailed { multi_id, message }) => {
                self.preparing_worktrees = false;
                let was_restoring = self.restoring.remove(&Saved::MultiSession(multi_id));
                let details = self.multi_details(multi_id);
                self.drop_multi_session(multi_id);
                if was_restoring {
                    tracing::warn!(error = %message, "skipping restored multi-session that could not be opened");
                    self.finish_restore();
                }
                let title = if was_restoring {
                    crate::i18n::t().app.err_restore_window
                } else {
                    crate::i18n::t().app.err_open_multi
                };
                self.report(ErrorReport::new(title, message).with_details(details));
            }
            (_, AppEventKind::MultiTeamMessage { multi_id, message }) => {
                if let Some(mvm) = self.multi_sessions.get_mut(&multi_id) {
                    // Only a new user prompt jumps to the end; broadcasts follow `stick_to_bottom`.
                    mvm.scroll_to_end |= matches!(message.kind, TeamMessageKind::User { .. });
                    mvm.team_messages.push(message);
                }
                self.refresh_cards();
            }
            (_, AppEventKind::MultiPendingMessages { multi_id, ids }) => {
                if let Some(mvm) = self.multi_sessions.get_mut(&multi_id) {
                    mvm.pending_messages = ids.into_iter().collect();
                    mvm.feed.invalidate();
                }
            }
            (
                _,
                AppEventKind::MultiTeamMessageDelivery {
                    multi_id,
                    message_id,
                    delivery,
                },
            ) => {
                if let Some(mvm) = self.multi_sessions.get_mut(&multi_id) {
                    if let Some(message) = mvm.team_messages.iter_mut().find(|m| m.id == message_id)
                    {
                        match &mut message.kind {
                            TeamMessageKind::User { delivery: d, .. }
                            | TeamMessageKind::Broadcast { delivery: d, .. } => {
                                *d = Some(delivery);
                            }
                        }
                    }
                    mvm.feed.invalidate();
                }
            }
            (_, AppEventKind::MultiRenamed { multi_id, title }) => {
                if let Some(mvm) = self.multi_sessions.get_mut(&multi_id) {
                    mvm.multi.title.clone_from(&title);
                }
                for card in self
                    .home
                    .cards
                    .iter_mut()
                    .filter(|c| c.multi_id() == Some(multi_id))
                {
                    card.title.clone_from(&title);
                }
            }
            (
                _,
                AppEventKind::MultiBroadcastPaused {
                    multi_id,
                    paused,
                    hops,
                },
            ) => {
                if let Some(mvm) = self.multi_sessions.get_mut(&multi_id) {
                    mvm.broadcasts_paused = paused;
                    mvm.paused_hops = hops;
                }
            }
            (_, AppEventKind::SchedulesUpdated(tasks)) => {
                self.on_schedules_updated(tasks);
                // A card shows how its run is going.
                self.refresh_cards();
            }
            (_, AppEventKind::TeamsListed(teams)) => self.on_teams_listed(teams),
            (_, AppEventKind::TeamSaved(team)) => self.on_team_saved(team),
            (_, AppEventKind::TeamCopied(team)) => self.on_team_copied(team),
            (
                _,
                AppEventKind::TeamDetailLoaded {
                    team_id,
                    instructions,
                    instructions_hash,
                    memory,
                    memory_hash,
                },
            ) => {
                if let Some(modal) = &mut self.teams_modal {
                    modal.on_detail(
                        team_id,
                        instructions,
                        instructions_hash,
                        memory,
                        memory_hash,
                    );
                }
            }
            (_, AppEventKind::TeamDetailFailed { team_id, message }) => {
                if let Some(modal) = &mut self.teams_modal {
                    modal.on_detail_failed(team_id, message);
                }
            }
            (_, AppEventKind::TeamInstructionsSaved { team_id, hash }) => {
                if let Some(modal) = &mut self.teams_modal {
                    modal.on_instructions_saved(team_id, hash);
                }
            }
            (_, AppEventKind::TeamInstructionsConflict { team_id }) => {
                if let Some(modal) = &mut self.teams_modal {
                    modal.on_instructions_conflict(team_id);
                }
            }
            (_, AppEventKind::TeamMemorySaved { team_id, hash }) => {
                if let Some(modal) = &mut self.teams_modal {
                    modal.on_memory_saved(team_id, hash);
                }
            }
            (_, AppEventKind::TeamMemoryConflict { team_id }) => {
                if let Some(modal) = &mut self.teams_modal {
                    modal.on_memory_conflict(team_id);
                }
            }
            (_, AppEventKind::TeamDeleted(id)) => self.on_team_deleted(id),
            (_, AppEventKind::MultiTeamLinked { multi_id, team_id }) => {
                self.on_multi_team_linked(multi_id, team_id);
            }
            (_, AppEventKind::MemorySnapshot(snapshot)) => {
                self.memory.lock().on_snapshot(snapshot);
            }
            (id, AppEventKind::MemoryUpdated(update)) => {
                if let (Some(modal), Some(team_id)) = (&self.teams_modal, update.team_id) {
                    if modal.is_selected(team_id) {
                        let _ = self.cmd_tx.send(ManagerCmd::ReadTeamDetail(team_id));
                    }
                }
                let window = self.memory_window(id, update.multi_id);
                self.memory.lock().on_updated(update, window);
            }
            (id, AppEventKind::MemoryRejected(refusal)) => {
                let window = self.memory_window(id, refusal.multi_id);
                self.memory.lock().on_rejected(refusal, window);
            }
            (_, AppEventKind::MultiClosed { multi_id }) => self.drop_multi_session(multi_id),
            (_, AppEventKind::MultiDeleted { multi_id, members }) => {
                if !members.is_empty() {
                    let store = self.rewind_store.clone();
                    self.rt.spawn_blocking(move || {
                        for member in members {
                            store.delete(member);
                        }
                    });
                }
                self.drop_multi_session(multi_id);
                self.refresh_cards();
                self.refresh_workspaces();
            }
            _ => {}
        }
    }

    #[cfg(test)]
    pub(super) fn on_provider_event(&mut self, id: SessionId, ev: ProviderEvent) {
        self.on_provider_event_at(id, ev, time::OffsetDateTime::now_utc());
    }

    pub(super) fn on_provider_event_at(
        &mut self,
        id: SessionId,
        ev: ProviderEvent,
        at: time::OffsetDateTime,
    ) {
        let Some(vm) = self.sessions.get_mut(&id) else {
            return;
        };
        let turn_recorder = self.remote.turn_recorder();
        let dir = vm.cwd.clone();
        let active_repo = vm.active_repo.clone();
        let workspace_id = vm.session.workspace_id;
        let root = check_root(&self.home.workspaces, vm);
        let mut touched = None;
        let mut refresh_git = false;
        let mut refresh_cards = false;
        let provider = vm.session.provider_id;
        let mut quota_stale = false;
        let mut invalidate_multi = None;
        let mut note_edit: Option<time::OffsetDateTime> = None;
        if matches!(
            ev,
            ProviderEvent::TextDelta(_)
                | ProviderEvent::ThinkingProgress { .. }
                | ProviderEvent::AssistantText { .. }
                | ProviderEvent::ToolUse { .. }
        ) {
            vm.handoff = None;
        }
        match ev {
            ProviderEvent::TextDelta(t) => {
                vm.thinking_tokens = None;
                vm.status_text = None;
                vm.live_text.push_str(&t);
            }
            ProviderEvent::ThinkingProgress { estimated_tokens } => {
                vm.live_text.clear();
                vm.status_text = None;
                vm.thinking_tokens = Some(estimated_tokens);
            }
            ProviderEvent::Status(text) => vm.status_text = Some(text).filter(|t| !t.is_empty()),
            ProviderEvent::AssistantText { text } => {
                vm.live_text.clear();
                vm.thinking_tokens = None;
                vm.status_text = None;
                let starts_turn = std::mem::take(&mut vm.pending_turn_start);
                let updated = vm.pre_steer_assistant.pop_front().is_some_and(|target| {
                    let Some(m) = vm.messages.iter_mut().find(|m| m.id == target) else {
                        return false;
                    };
                    if m.content_text != text || m.created_at != at {
                        m.id = uuid::Uuid::new_v4();
                        m.content_text = text.clone();
                        m.created_at = at;
                        invalidate_multi = vm.session.multi_session_id;
                    }
                    m.starts_turn |= starts_turn;
                    true
                });
                if !updated {
                    let mut m =
                        super::session_vm::new_message_at(vm, Role::Assistant, text, None, at);
                    m.starts_turn = starts_turn;
                    vm.messages.push(m);
                }
            }
            ProviderEvent::ToolUse {
                tool_use_id,
                name,
                input_json,
            } => {
                vm.live_text.clear();
                vm.thinking_tokens = None;
                vm.status_text = None;
                let timed_out = self
                    .tree_print_timeouts
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(&root);
                let spawn_print = dir == root
                    && !timed_out
                    && xade_proof::check_command(&name, &input_json).is_some_and(|command| {
                        let target = xade_proof::tool_check_dir(
                            provider,
                            &name,
                            &input_json,
                            &command,
                            &dir,
                            &vm.check_state,
                        );
                        !xade_proof::is_foreign_dir(&target, &dir)
                    });
                if spawn_print {
                    let cwd = dir.clone();
                    let print_root = root.clone();
                    let timeouts = Arc::clone(&self.tree_print_timeouts);
                    let handle = self.rt.spawn(async move {
                        let result = xade_proof::tree_print(&cwd).await;
                        if matches!(result, Err(xade_proof::PrintError::TimedOut)) {
                            timeouts
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(print_root);
                        }
                        result
                    });
                    vm.prints.insert(tool_use_id.clone(), handle);
                }
                vm.activity.tool_started(&tool_use_id, &name, &input_json);
                let starts_turn = std::mem::take(&mut vm.pending_turn_start);
                let mut m = super::session_vm::new_message_at(
                    vm,
                    Role::ToolCall,
                    String::new(),
                    Some(tool_use_id),
                    at,
                );
                m.starts_turn = starts_turn;
                m.tool_name = Some(name);
                m.tool_payload_json = Some(input_json);
                vm.messages.push(m);
            }
            ProviderEvent::ToolResult {
                tool_use_id,
                output,
                is_error,
                structured_json,
            } => {
                vm.activity.tool_ended(&tool_use_id);
                let call = vm.messages.iter().rev().find(|c| {
                    c.role == Role::ToolCall
                        && c.tool_use_id.as_deref() == Some(tool_use_id.as_str())
                });
                let code_change = !is_error
                    && call
                        .and_then(|c| c.tool_name.as_deref())
                        .is_some_and(is_code_change);
                let branch_target = call.and_then(|call| {
                    let tool = call.tool_name.as_deref()?;
                    let payload = call.tool_payload_json.as_deref().unwrap_or_default();
                    let command = if xade_core::is_check_tool(tool) {
                        xade_proof::check_command(tool, payload)?
                    } else if xade_proof::is_shell_tool(tool) {
                        let (command, _) = xade_proof::call_command(tool, payload)?;
                        xade_proof::is_check(&command).then_some(command)?
                    } else {
                        return None;
                    };
                    let xade_proof::CheckDir::Known(target) = xade_proof::tool_check_dir(
                        provider,
                        tool,
                        payload,
                        &command,
                        &dir,
                        &vm.check_state,
                    ) else {
                        return None;
                    };
                    Some(target)
                });
                if let Some(target) = branch_target {
                    let cwd = dir.clone();
                    let session = id;
                    let tool_id = tool_use_id.clone();
                    let bridge = self.bridge.clone();
                    self.rt.spawn(async move {
                        let branch = xade_runtime::git::branch_for_dir(&cwd, &target).await;
                        bridge.send(UiMsg::CheckBranch {
                            session,
                            tool_use_id: tool_id,
                            branch,
                        });
                    });
                }
                if let Some(call) = call {
                    if let Some(tool) = call.tool_name.as_deref() {
                        vm.check_state.observe_tool_result(
                            provider,
                            tool,
                            call.tool_payload_json.as_deref().unwrap_or_default(),
                            &output,
                            is_error,
                            structured_json.as_deref(),
                            &dir,
                        );
                    }
                }
                if !is_error {
                    touched = vm.touched_path(&tool_use_id);
                }
                let background_result = xade_core::is_background_result(structured_json.as_deref());
                if background_result {
                    vm.background_started(tool_use_id.clone());
                }
                if let Some(handle) = vm.prints.remove(&tool_use_id) {
                    if background_result {
                        if !handle.is_finished() {
                            handle.abort();
                        }
                    } else {
                        let late = !handle.is_finished();
                        let call_started_at = vm
                            .messages
                            .iter()
                            .rev()
                            .find(|m| {
                                m.role == Role::ToolCall
                                    && m.tool_use_id.as_deref() == Some(tool_use_id.as_str())
                            })
                            .map_or(at, |m| m.created_at);
                        let session = id;
                        let tool_id = tool_use_id.clone();
                        let print_root = root.clone();
                        let cwd = dir.clone();
                        let bridge = self.bridge.clone();
                        self.rt.spawn(async move {
                            // A late "before" print still has its own timeout and is awaited.
                            let before = match handle.await {
                                Ok(result) => result,
                                Err(_) => Err(xade_proof::PrintError::Unsupported),
                            };
                            let taken_at = OffsetDateTime::now_utc();
                            let after = if matches!(before, Err(xade_proof::PrintError::TimedOut)) {
                                Err(xade_proof::PrintError::TimedOut)
                            } else {
                                xade_proof::tree_print(&cwd).await
                            };
                            bridge.send(UiMsg::CheckPrint {
                                session,
                                tool_use_id: tool_id,
                                root: print_root,
                                taken_at,
                                call_started_at,
                                late,
                                before,
                                after,
                            });
                        });
                    }
                }
                let mut m = super::session_vm::new_message_at(
                    vm,
                    Role::ToolResult,
                    output,
                    Some(tool_use_id),
                    at,
                );
                m.tool_payload_json = structured_json;
                m.is_error = is_error;
                vm.messages.push(m);
                if code_change {
                    note_edit = Some(at);
                }
                refresh_git = true;
                // An agent edit may have changed an open file.
                self.request_editor_check();
            }
            ProviderEvent::Subagent { event, .. } => match *event {
                ProviderEvent::AssistantText { text } => {
                    let m = new_message(vm, Role::Assistant, text, None);
                    vm.subagent_msgs.push(m);
                }
                ProviderEvent::ToolUse {
                    tool_use_id,
                    name,
                    input_json,
                } => {
                    let mut m = new_message(vm, Role::ToolCall, String::new(), Some(tool_use_id));
                    m.tool_name = Some(name);
                    m.tool_payload_json = Some(input_json);
                    vm.subagent_msgs.push(m);
                }
                ProviderEvent::ToolResult {
                    tool_use_id,
                    output,
                    is_error,
                    structured_json,
                } => {
                    let code_change = !is_error
                        && vm
                            .subagent_msgs
                            .iter()
                            .rev()
                            .find(|c| {
                                c.role == Role::ToolCall
                                    && c.tool_use_id.as_deref() == Some(tool_use_id.as_str())
                            })
                            .and_then(|c| c.tool_name.as_deref())
                            .is_some_and(is_code_change);
                    let mut m = new_message(vm, Role::ToolResult, output, Some(tool_use_id));
                    m.tool_payload_json = structured_json;
                    m.is_error = is_error;
                    vm.subagent_msgs.push(m);
                    if code_change {
                        note_edit = Some(at);
                    }
                }
                _ => {}
            },
            ProviderEvent::PermissionRequest {
                request_id,
                tool_use_id,
                tool_name,
                input_json,
            } => {
                vm.status_text = None;
                let diff = is_code_change(&tool_name)
                    .then(|| DiffData::build(&tool_name, &input_json, None, &vm.cwd))
                    .flatten();
                let question = (tool_name == xade_core::question::TOOL)
                    .then(|| crate::chat::question::QuestionState::new(&input_json))
                    .flatten();
                vm.pending_permission = Some(PendingPermission {
                    request_id,
                    tool_use_id: tool_use_id.clone(),
                    tool_name,
                    input_json,
                    reviewable: diff.is_some(),
                    question,
                });
                let is_active_tab = vm.session.multi_session_id.is_none_or(|mid| {
                    self.layout.focused_kind() == Some(WindowKind::MultiSession(mid))
                        && self
                            .multi_sessions
                            .get(&mid)
                            .is_some_and(|m| m.active_tab == MultiTab::Member(id))
                });
                if is_active_tab {
                    if let Some(data) = diff {
                        vm.diff = Some(DiffState { tool_use_id, data });
                    }
                }
            }
            ProviderEvent::TurnComplete {
                usage,
                is_error,
                interrupted,
            } => {
                let throwaway = vm
                    .session
                    .provider_session_id
                    .as_deref()
                    .is_some_and(|id| self.throwaways.contains(id));
                let review = vm
                    .messages
                    .iter()
                    .rev()
                    .find(|m| m.role == Role::Assistant)
                    .is_some_and(crate::chat::conversation::is_diff_review);
                vm.turn_clean = Some(!is_error && !interrupted && !throwaway && !review);
                vm.pending_turn_start = false;
                vm.clear_prints();
                // The turn may have redrawn a picture the chat shows.
                self.media.refresh_files();
                quota_stale = true;
                if vm.session.multi_session_id.is_none() {
                    crate::app::finish_turn(
                        vm,
                        &self.rt,
                        &self.bridge,
                        &self.rewind_store,
                        turn_recorder,
                    );
                }
                vm.subagent_msgs.clear();
                vm.view_subagents = false;
                vm.sync.transcript.own_write = std::time::SystemTime::now();
                vm.live_text.clear();
                vm.pre_steer_assistant.clear();
                vm.thinking_tokens = None;
                vm.activity.clear_tools();
                vm.hold_metrics_at_turn_end();
                vm.status_text = None;
                if !vm.sent_model.is_empty() {
                    vm.turn_models.push(xade_core::TurnModel {
                        provider_id: vm.session.provider_id,
                        model_id: vm.sent_model.clone(),
                        created_at: at,
                    });
                }
                vm.session.usage.accumulate(&usage);
                refresh_git = true;
                refresh_cards = true;
            }
            ProviderEvent::Error(e) => {
                vm.turn_clean = Some(false);
                vm.status_text = None;
                vm.hold_metrics_at_turn_end();
                vm.error = Some(e);
            }
            ProviderEvent::Exited { .. } => {
                vm.pending_turn_start = false;
                vm.status_text = None;
                vm.hold_metrics_at_turn_end();
                vm.stop_background();
            }
            ProviderEvent::BackgroundAgents { running } => vm.background = running,
            ProviderEvent::TaskEnded { tool_use_id, end } => {
                vm.background_ended(&tool_use_id, end);
            }
            ProviderEvent::Started {
                provider_session_id,
                ..
            } => vm.session.provider_session_id = Some(provider_session_id),
            ProviderEvent::Quota(_) => {}
            ProviderEvent::ToolInputDelta(_) => {}
        }
        if let Some(mid) = invalidate_multi {
            if let Some(multi) = self.multi_sessions.get_mut(&mid) {
                multi.feed.invalidate();
            }
        }
        if let Some(at) = note_edit {
            self.note_workspace_edit(root.clone(), at);
        }
        if let Some(path) = touched {
            // The path may be in a nested repo or submodule: look it up, never above `dir`.
            self.resolve_touched(path, (workspace_id, dir.clone()), id);
        }
        if refresh_git {
            // The repo the session works in, and the folder it started in while that is a repo.
            let cwd_is_repo = matches!(self.git.get(&dir), Some(GitState::Repo { .. }));
            match active_repo {
                Some(repo) if repo != dir => {
                    self.refresh_git(repo);
                    if cwd_is_repo {
                        self.refresh_git(dir);
                    }
                }
                _ => self.refresh_git(dir),
            }
        }
        if refresh_cards {
            self.refresh_cards();
        }
        if quota_stale {
            // The turn used some: ask again at the next frame, unless an ask is out.
            self.quota_checked.remove(&provider);
        }
    }
}

impl App {
    /// Reads a session's completed-turn models off the UI thread.
    pub(crate) fn load_turn_models(&self, id: SessionId) {
        let (reader, bridge) = (self.reader.clone(), self.bridge.clone());
        self.rt.spawn(async move {
            match reader.turn_models(id).await {
                Ok(models) => bridge.send(UiMsg::TurnModels {
                    session: id,
                    models,
                }),
                Err(error) => tracing::warn!(error = %error, "could not read turn models"),
            }
        });
    }

    pub(super) fn on_turn_models(&mut self, session: SessionId, models: Vec<xade_core::TurnModel>) {
        let multi = {
            let Some(vm) = self.sessions.get_mut(&session) else {
                return;
            };
            vm.turn_models = models;
            vm.session.multi_session_id
        };
        if let Some(mid) = multi {
            if let Some(mvm) = self.multi_sessions.get_mut(&mid) {
                mvm.feed.invalidate();
            }
        }
    }
}
