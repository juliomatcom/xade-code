//! Opening, creating, importing, forking and renaming sessions.

use super::*;

/// A store read that failed in a background task: the user sees it, with the cause.
pub(super) fn read_failed(bridge: &Bridge, what: &str, e: &xade_store::StoreError) {
    let report = ErrorReport::new((crate::i18n::t().app.err_read)(what), e.to_string());
    bridge.send(UiMsg::Report(report));
}

/// Lists `root_path` in the sidebar and refreshes the list; returns its workspace id.
pub(super) async fn add_workspace(
    writer: &WriterHandle,
    reader: &StoreReader,
    bridge: &Bridge,
    root_path: PathBuf,
    gen_counter: &std::sync::atomic::AtomicU64,
) -> Option<(u64, WorkspaceId, Vec<Workspace>)> {
    let display_name = root_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| root_path.display().to_string());
    let added = writer.send(WriteOp::UpsertWorkspace(Workspace {
        id: WorkspaceId::new(),
        root_path: root_path.clone(),
        display_name,
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    }));
    if let Err(e) = added {
        let report = ErrorReport::new(crate::i18n::t().app.err_add_folder, e.to_string());
        bridge.send(UiMsg::Report(report));
        return None;
    }
    xade_runtime::flush(writer).await;
    // Taken after the flush, right before the read, so generation order matches snapshot order.
    let generation = gen_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    match reader.list_workspaces().await {
        Ok(ws) => {
            let id = ws.iter().find(|w| w.root_path == root_path).map(|w| w.id);
            bridge.send(UiMsg::Workspaces(generation, ws.clone()));
            id.map(|id| (generation, id, ws))
        }
        Err(e) => {
            read_failed(bridge, crate::i18n::t().app.err_read_workspaces, &e);
            None
        }
    }
}

impl App {
    pub fn refresh_workspaces(&self) {
        let (reader, bridge, gen_counter) = (
            self.reader.clone(),
            self.bridge.clone(),
            self.workspaces_gen.clone(),
        );
        self.rt.spawn(async move {
            // Taken right before the read so generation order matches SQLite snapshot order.
            let generation = gen_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            match reader.list_workspaces().await {
                Ok(ws) => bridge.send(UiMsg::Workspaces(generation, ws)),
                Err(e) => read_failed(&bridge, crate::i18n::t().app.err_read_workspaces, &e),
            }
        });
    }

    /// Lists or searches sessions for the current scope, query and page.
    pub fn refresh_cards(&mut self) {
        self.home.generation += 1;
        let generation = self.home.generation;
        let (scope, origin, query, page) = (
            self.home.scope,
            self.home.origin,
            self.home.search.trim().to_string(),
            self.home.page,
        );
        let (writer, reader, bridge) = (
            self.writer.clone(),
            self.reader.clone(),
            self.bridge.clone(),
        );
        self.rt.spawn(async move {
            xade_runtime::flush(&writer).await;
            let res = if query.is_empty() {
                reader
                    .list_sessions(scope, origin, page, home::PAGE_SIZE)
                    .await
            } else {
                reader
                    .search(scope, origin, query, page, home::PAGE_SIZE)
                    .await
            };
            match res {
                Ok(page) => bridge.send(UiMsg::Cards { generation, page }),
                Err(e) => read_failed(&bridge, crate::i18n::t().app.err_read_sessions, &e),
            }
        });
        let expanded: Vec<WorkspaceId> = self.home.sidebar_expanded.iter().copied().collect();
        for ws_id in expanded {
            self.refresh_sidebar_sessions(ws_id);
        }
    }

    /// Lists the latest stored standalone sessions and multi-sessions of `workspace_id` for the
    /// sidebar's Sessions tab: only what it shows plus the next Show more.
    pub fn refresh_sidebar_sessions(&mut self, workspace_id: WorkspaceId) {
        let entry = self
            .home
            .sidebar_sessions_gen
            .entry(workspace_id)
            .or_insert(0);
        *entry += 1;
        let generation = *entry;
        // Live and open ones may fill the first rows without counting as recent. One more row
        // than the next step tells whether anything is left after it.
        let live = self
            .sessions
            .values()
            .filter(|vm| {
                vm.session.workspace_id == workspace_id && vm.session.multi_session_id.is_none()
            })
            .count()
            + self
                .multi_sessions
                .values()
                .filter(|mvm| mvm.multi.workspace_id == workspace_id)
                .count();
        let open = self
            .layout
            .all_kinds()
            .filter(|kind| matches!(kind, WindowKind::Session(_) | WindowKind::MultiSession(_)))
            .count();
        let rows = self.home.recent_shown(workspace_id) + home::SIDEBAR_RECENT_STEP + 1;
        let limit = u32::try_from(rows + live + open).unwrap_or(u32::MAX);
        let (writer, reader, bridge) = (
            self.writer.clone(),
            self.reader.clone(),
            self.bridge.clone(),
        );
        self.rt.spawn(async move {
            xade_runtime::flush(&writer).await;
            let res = reader
                .list_sessions(Some(workspace_id), None, 0, limit)
                .await;
            match res {
                Ok(page) => bridge.send(UiMsg::SidebarSessions {
                    generation,
                    workspace_id,
                    cards: page.items,
                }),
                Err(e) => read_failed(&bridge, crate::i18n::t().app.err_read_sessions, &e),
            }
        });
    }

    /// The workspace a sidebar card belongs to, from live state or cached cards.
    fn target_workspace(&self, target: CardTarget) -> Option<WorkspaceId> {
        match target {
            CardTarget::Session(id) => self
                .sessions
                .get(&id)
                .map(|vm| vm.session.workspace_id)
                .or_else(|| {
                    self.home
                        .cards
                        .iter()
                        .find(|c| c.target == target)
                        .map(|c| c.workspace_id)
                })
                .or_else(|| {
                    self.home
                        .sidebar_sessions
                        .values()
                        .flatten()
                        .find(|c| c.target == target)
                        .map(|c| c.workspace_id)
                }),
            CardTarget::Multi(id) => self
                .multi_sessions
                .get(&id)
                .map(|m| m.multi.workspace_id)
                .or_else(|| {
                    self.home
                        .cards
                        .iter()
                        .find(|c| c.target == target)
                        .map(|c| c.workspace_id)
                })
                .or_else(|| {
                    self.home
                        .sidebar_sessions
                        .values()
                        .flatten()
                        .find(|c| c.target == target)
                        .map(|c| c.workspace_id)
                }),
        }
    }

    /// Archives or unarchives a session or multi-session, closes its idle open window when
    /// archiving, and refreshes both Home cards and the expanded sidebar list.
    pub fn set_archived(&mut self, target: CardTarget, archived: bool) {
        let ws_id = self.target_workspace(target);
        match target {
            CardTarget::Session(id) => {
                if let Some(vm) = self.sessions.get_mut(&id) {
                    vm.session.archived = archived;
                }
            }
            CardTarget::Multi(id) => {
                if let Some(mvm) = self.multi_sessions.get_mut(&id) {
                    mvm.multi.archived = archived;
                }
            }
        }
        let sent = match target {
            CardTarget::Session(id) => self
                .writer
                .send(WriteOp::SetSessionArchived { id, archived }),
            CardTarget::Multi(id) => self
                .writer
                .send(WriteOp::SetMultiSessionArchived { id, archived }),
        };
        if let Err(e) = sent {
            tracing::error!(error = %e, "could not archive session");
        }
        if archived {
            let kind = match target {
                CardTarget::Session(id) => WindowKind::Session(id),
                CardTarget::Multi(id) => WindowKind::MultiSession(id),
            };
            if self.layout.contains_kind(kind) && !self.is_kind_busy(kind) {
                self.close_tabs(vec![kind]);
            }
            self.archive_worktree_sessions(target);
        }
        self.refresh_cards();
        if let Some(ws_id) = ws_id {
            self.refresh_sidebar_sessions(ws_id);
        }
    }

    /// Commits an inline sidebar rename, patching live state and cached cards before the
    /// store/runtime write and a refresh.
    pub(crate) fn commit_sidebar_rename(&mut self, target: CardTarget, title: String) {
        self.home.sidebar_renaming = None;
        let title = title.trim().to_string();
        if title.is_empty() {
            return;
        }
        let mut changed = false;
        match target {
            CardTarget::Session(id) => {
                if let Some(vm) = self.sessions.get_mut(&id) {
                    if vm.session.title != title {
                        vm.session.title.clone_from(&title);
                        changed = true;
                    }
                }
                for card in self
                    .home
                    .cards
                    .iter_mut()
                    .chain(
                        self.home
                            .sidebar_sessions
                            .values_mut()
                            .flat_map(|cards| cards.iter_mut()),
                    )
                    .filter(|c| c.session_id() == Some(id))
                {
                    if card.title != title {
                        card.title.clone_from(&title);
                        changed = true;
                    }
                }
                if self.sessions.contains_key(&id) {
                    let _ = self.cmd_tx.send(ManagerCmd::Rename {
                        session_id: id,
                        title: title.clone(),
                    });
                } else {
                    let _ = self.writer.send(WriteOp::UpdateSession {
                        id,
                        title: Some(title.clone()),
                        provider_session_id: None,
                        model_id: None,
                        effort: None,
                        auto_mode: None,
                        checks_enabled: None,
                        checks_announced: None,
                        instructed_session: None,
                        preview_snippet: None,
                        usage: None,
                    });
                }
            }
            CardTarget::Multi(id) => {
                if let Some(mvm) = self.multi_sessions.get_mut(&id) {
                    if mvm.multi.title != title {
                        mvm.multi.title.clone_from(&title);
                        changed = true;
                    }
                }
                for card in self
                    .home
                    .cards
                    .iter_mut()
                    .chain(
                        self.home
                            .sidebar_sessions
                            .values_mut()
                            .flat_map(|cards| cards.iter_mut()),
                    )
                    .filter(|c| c.multi_id() == Some(id))
                {
                    if card.title != title {
                        card.title.clone_from(&title);
                        changed = true;
                    }
                }
                let _ = self.writer.send(WriteOp::UpdateMultiSessionTitle {
                    id,
                    title: title.clone(),
                });
                if self.multi_sessions.contains_key(&id) {
                    let _ = self.cmd_tx.send(ManagerCmd::RenameMulti {
                        multi_id: id,
                        title,
                    });
                }
            }
        }
        if changed {
            self.refresh_cards();
            let expanded: Vec<WorkspaceId> = self.home.sidebar_expanded.iter().copied().collect();
            for ws_id in expanded {
                self.refresh_sidebar_sessions(ws_id);
            }
        }
    }

    /// Lists or searches every session for the picker's query.
    pub fn refresh_picker(&mut self) {
        let Some(picker) = &self.picker else { return };
        self.picker_generation += 1;
        let generation = self.picker_generation;
        let query = picker.query.trim().to_string();
        let (reader, bridge) = (self.reader.clone(), self.bridge.clone());
        self.rt.spawn(async move {
            let size = session_picker::PAGE_SIZE;
            let res = if query.is_empty() {
                reader.list_sessions(None, None, 0, size).await
            } else {
                reader.search(None, None, query, 0, size).await
            };
            match res {
                Ok(page) => bridge.send(UiMsg::PickerCards { generation, page }),
                Err(e) => read_failed(&bridge, crate::i18n::t().app.err_read_sessions, &e),
            }
        });
    }

    /// Imports every provider's history; one run at a time, finished by the `ImportDone` that
    /// leaves no provider pending.
    pub fn start_import(&mut self) {
        if self.home.importing {
            return;
        }
        self.home.importing = self.cmd_tx.send(ManagerCmd::Import).is_ok();
    }

    /// Imports one provider's history, e.g. once it became available; the manager runs it after
    /// any read of that provider already going.
    pub(super) fn import_provider(&mut self, id: ProviderId) {
        if self.cmd_tx.send(ManagerCmd::ImportProvider(id)).is_ok() {
            self.home.importing = true;
        }
    }

    /// The Refresh button: re-checks the providers that failed (so a fresh login shows without a
    /// restart), imports every provider's history now and re-reads the lists, the running
    /// sessions included, without waiting for their timers.
    pub fn refresh_sessions(&mut self) {
        self.recheck_providers();
        self.start_import();
        self.refresh_workspaces();
        self.refresh_cards();
        self.running_checked = None;
    }

    /// Polls running sessions every `running::POLL`; one poll in flight at a time.
    pub(super) fn poll_running(&mut self) {
        let due = self
            .running_checked
            .is_none_or(|t| t.elapsed() >= running::POLL);
        if !due || self.running_inflight {
            return;
        }
        if self.providers.is_empty() {
            return;
        }
        let providers = self.providers.clone();
        self.running_checked = Some(Instant::now());
        self.running_inflight = true;
        let live = self.live_provider_ids();
        let jobs: Vec<running::TranscriptJob> = self
            .sessions
            .values()
            .filter(|vm| live_status(&vm.status))
            .filter_map(|vm| {
                Some(running::TranscriptJob {
                    id: vm.session.id,
                    provider_session_id: vm.session.provider_session_id.clone()?,
                    path: vm.sync.transcript.path.clone(),
                })
            })
            .collect();
        let bridge = self.bridge.clone();
        let last = self.running_last.clone();
        self.rt.spawn_blocking(move || {
            let found = providers
                .iter()
                .flat_map(|p| p.running_sessions())
                .collect();
            let list = running::exclude_own(found, &live, running::is_own_process);
            let transcripts = running::stat_transcripts(jobs);
            let unchanged = (&list, &transcripts) == (&last.0, &last.1);
            let msg = UiMsg::Running { list, transcripts };
            if unchanged {
                bridge.send_silent(msg);
            } else {
                bridge.send(msg);
            }
        });
    }

    /// Provider session ids Xade Code runs itself: its live sessions and its fork snapshot turns.
    pub(super) fn live_provider_ids(&self) -> HashSet<String> {
        self.sessions
            .values()
            .filter(|vm| live_status(&vm.status))
            .filter_map(|vm| vm.session.provider_session_id.clone())
            .chain(self.throwaways.iter().cloned())
            .collect()
    }

    /// Stores a poll: the fork state of Xade Code's live sessions, the other sessions as running
    /// elsewhere, and a queued re-import when that set changed.
    pub(super) fn on_running(
        &mut self,
        list: Vec<RunningSession>,
        transcripts: Vec<running::TranscriptStat>,
    ) {
        self.running_inflight = false;
        self.running_last = (list.clone(), transcripts.clone());
        let own = self.live_provider_ids();
        for vm in self.sessions.values_mut() {
            vm.sync.elsewhere = running::elsewhere(
                vm.session.provider_session_id.as_deref(),
                live_status(&vm.status),
                &list,
            )
            .map(|r| r.location.clone());
        }
        for t in transcripts {
            if let Some(vm) = self.sessions.get_mut(&t.id) {
                vm.sync.transcript.path = t.path;
                vm.sync.transcript.mtime = t.mtime;
            }
        }
        let next: HashMap<String, RunningSession> = list
            .into_iter()
            .filter(|r| !own.contains(&r.provider_session_id))
            .map(|r| (r.provider_session_id.clone(), r))
            .collect();
        let changed =
            next.len() != self.running.len() || next.keys().any(|k| !self.running.contains_key(k));
        // The first poll is the baseline; startup already imports.
        if changed {
            tracing::info!(running = next.len(), "running sessions changed");
        }
        if changed && self.running_polled {
            self.running_import_due = true;
        }
        self.running_polled = true;
        self.running = next;
    }

    /// Closes a session and reopens it once an import has brought in what other processes wrote.
    pub fn reload_session(&mut self, id: SessionId) {
        self.close_session(id);
        self.reloading.insert(id);
        self.start_import();
    }

    /// Runs the queued re-import once the 30 s gap has passed and no import is in flight.
    pub(super) fn run_due_import(&mut self) {
        let gap_over = self
            .running_import_at
            .is_none_or(|t| t.elapsed() >= RUNNING_IMPORT_GAP);
        if self.running_import_due && !self.home.importing && gap_over {
            self.running_import_due = false;
            self.running_import_at = Some(Instant::now());
            self.start_import();
        }
    }

    /// The process running this session outside Xade Code, unless Xade Code has it live itself.
    pub fn running_for(&self, card: &SessionCard) -> Option<&RunningSession> {
        let id = card.session_id()?;
        if self.is_live(id) {
            return None;
        }
        self.running.get(card.provider_session_id.as_deref()?)
    }

    /// Opens a card's session or multi-session, asking first when a standalone session is running
    /// elsewhere.
    pub fn request_open(&mut self, card: &SessionCard, background: bool) {
        match card.target {
            xade_store::CardTarget::Session(id) => match self.running_for(card) {
                Some(r) => {
                    self.pending_open = Some(PendingOpen {
                        id,
                        location: r.location.clone(),
                        background,
                    });
                }
                None => self.open_confirmed(id, background),
            },
            xade_store::CardTarget::Multi(mid) => {
                if background {
                    self.open_multi_session_background(mid);
                } else {
                    self.open_multi_session(mid);
                }
            }
        }
    }

    /// Asks for confirmation before deleting a card's session or multi-session.
    pub fn request_delete(&mut self, card: &SessionCard) {
        let target = match card.target {
            xade_store::CardTarget::Session(id) => PendingDeleteTarget::Session(id),
            xade_store::CardTarget::Multi(id) => PendingDeleteTarget::Multi(id),
        };
        self.pending_delete = Some(PendingDelete {
            target,
            title: card.title.clone(),
            provider: card.provider_id,
        });
    }

    /// Opens the "New Multi-Session" dialog for the currently selected workspace.
    pub fn open_multi_create(&mut self) {
        // Another Xade Code window may have saved teams since the list was read.
        self.list_teams();
        // Left for an editor from the Teams dialog: the draft comes back as it was.
        if let Some(parked) = self.multi_create_parked.take() {
            self.multi_create = Some(parked);
            return;
        }
        self.multi_create = self.new_multi_draft();
    }

    /// A New Multi-Session draft for the selected workspace; `None` without one that is open, or
    /// without a provider.
    fn new_multi_draft(&self) -> Option<MultiCreateState> {
        let ws_id = self.home.scope?;
        let ws = self
            .home
            .workspaces
            .iter()
            .find(|w| w.id == ws_id && w.is_open)?;
        MultiCreateState::default_for(self, ws_id, ws.root_path.clone())
    }

    /// Starts a session of a saved team in the selected workspace, or as the "New Multi-Session"
    /// dialog under Teams says (its workspace and title). Returns false, saying why, when it
    /// cannot start.
    pub(crate) fn start_team(&mut self, team: &SavedTeam) -> bool {
        let Some(mut dialog) = self.multi_create.take().or_else(|| self.new_multi_draft()) else {
            let t = &crate::i18n::t().app;
            self.warn(if self.selectable_providers().is_empty() {
                t.warn_no_provider
            } else {
                t.warn_select_workspace
            });
            return false;
        };
        dialog.pick(Some(team));
        self.start_multi(dialog);
        true
    }

    /// The saved team the team button starts in `ws`: the one last used there, else last used
    /// anywhere, else the first saved one.
    pub(crate) fn next_team(&self, ws: Option<WorkspaceId>) -> Option<&SavedTeam> {
        let usable = |id: TeamId| self.saved_team(id).filter(|t| !t.members.is_empty());
        let last = &self.home.last_teams;
        last.iter()
            .filter(|(id, _)| Some(*id) == ws)
            .chain(last)
            .find_map(|(_, team)| usable(*team))
            .or_else(|| self.saved_teams.iter().find(|t| !t.members.is_empty()))
    }

    /// Remembers `team` as the one last used in `ws`.
    pub(crate) fn note_team_used(&mut self, ws: WorkspaceId, team: Option<TeamId>) {
        let Some(team) = team else {
            return;
        };
        self.home.last_teams.retain(|(id, _)| *id != ws);
        self.home.last_teams.insert(0, (ws, team));
    }

    /// Starts the selected workspace's `next_team`, or opens the new-team dialog when none is
    /// saved.
    pub(crate) fn new_team_session(&mut self) {
        match self.next_team(self.home.scope).map(|t| t.id) {
            Some(id) => self.start_saved_team(id),
            None => self.open_multi_create(),
        }
    }

    /// Starts a session of saved team `id` in the selected workspace. A team with a member that
    /// cannot run here opens in the new-team dialog instead, which marks that member.
    pub(crate) fn start_saved_team(&mut self, id: TeamId) {
        let Some(team) = self.saved_team(id).cloned() else {
            return;
        };
        let providers = self.selectable_providers();
        let ready = team.members.iter().all(|m| {
            crate::windows::multi::modal::usable(self, &providers, m.provider_id, &m.model_id)
        });
        if !ready {
            if let Some(mut draft) = self.new_multi_draft() {
                draft.pick(Some(&team));
                self.multi_create = Some(draft);
                return;
            }
        }
        // Says why when there is no workspace or provider.
        self.start_team(&team);
    }

    /// Chooses what the next solo sessions start on, across restarts.
    pub(crate) fn pick_solo(&mut self, choice: composer::ModelChoice) {
        self.home.provider_pick = Some(choice.0);
        let (provider, model_id, effort) = choice.clone();
        let _ = self.writer.send(WriteOp::SaveSoloPick {
            provider,
            model_id,
            effort,
        });
        self.note_model_choice(choice);
    }

    /// Opens the multi-session dialog pre-filled from an existing single session.
    pub fn open_promote_multi(&mut self, session_id: SessionId) {
        let Some(vm) = self.sessions.get(&session_id) else {
            return;
        };
        self.multi_create = MultiCreateState::from_session(self, vm);
    }

    /// Opens a stored multi-session and focuses its composite window.
    pub fn open_multi_session(&mut self, id: MultiSessionId) {
        self.background_multi.remove(&id);
        self.abandoned.remove(&Saved::MultiSession(id));
        if !self.multi_sessions.contains_key(&id) {
            let _ = self.cmd_tx.send(ManagerCmd::OpenMulti { multi_id: id });
        }
        self.focus(WindowKind::MultiSession(id));
    }

    /// Opens a stored multi-session as a window without leaving Home.
    pub fn open_multi_session_background(&mut self, id: MultiSessionId) {
        self.abandoned.remove(&Saved::MultiSession(id));
        if self.multi_sessions.contains_key(&id) {
            self.add_window(WindowKind::MultiSession(id));
        } else if self.background_multi.insert(id) {
            let _ = self.cmd_tx.send(ManagerCmd::OpenMulti { multi_id: id });
        }
    }

    pub fn close_multi_session(&mut self, id: MultiSessionId) {
        let _ = self.cmd_tx.send(ManagerCmd::CloseMulti { multi_id: id });
        if !self.multi_sessions.contains_key(&id) {
            self.abandon(Saved::MultiSession(id));
        }
        self.drop_multi_session(id);
    }

    pub(super) fn drop_multi_session(&mut self, id: MultiSessionId) {
        let member_ids = self
            .multi_sessions
            .get(&id)
            .map(|vm| vm.member_ids.clone())
            .unwrap_or_default();
        self.media.shaders.stop_owner(ShaderOwner::Multi(id));
        self.media.canvases.live.stop_owner(ShaderOwner::Multi(id));
        self.close_previews_for_owner(ShaderOwner::Multi(id));
        for sid in member_ids {
            self.media.shaders.stop_owner(ShaderOwner::Session(sid));
            self.media
                .canvases
                .live
                .stop_owner(ShaderOwner::Session(sid));
            self.close_previews_for_owner(ShaderOwner::Session(sid));
        }
        self.background_multi.remove(&id);
        self.restoring.remove(&Saved::MultiSession(id));
        if let Some(vm) = self.multi_sessions.remove(&id) {
            for sid in vm.member_ids {
                if let Some(member) = self.sessions.get_mut(&sid) {
                    member.cancel_local_check();
                }
                self.sessions.remove(&sid);
            }
        }
        self.drop_window(WindowKind::MultiSession(id));
    }

    pub fn rename_multi_session(&mut self, id: MultiSessionId, title: String) {
        let title = title.trim().to_string();
        let Some(vm) = self.multi_sessions.get_mut(&id) else {
            return;
        };
        if title.is_empty() || vm.multi.title == title {
            return;
        }
        vm.multi.title.clone_from(&title);
        for card in self
            .home
            .cards
            .iter_mut()
            .filter(|c| c.multi_id() == Some(id))
        {
            card.title.clone_from(&title);
        }
        let _ = self.cmd_tx.send(ManagerCmd::RenameMulti {
            multi_id: id,
            title,
        });
        self.save_windows();
    }

    pub fn open_confirmed(&mut self, id: SessionId, background: bool) {
        if background {
            self.open_session_background(id);
        } else {
            self.open_session(id);
        }
    }

    pub(crate) fn new_session_in(&mut self, ws_id: WorkspaceId) {
        let Some(provider_id) = self.new_provider() else {
            return;
        };
        // Without one yet, the store's last choice; never a model the provider no longer offers.
        let known = self.home.last_models.contains_key(&provider_id);
        let choice =
            known.then(|| self.next_model(provider_id, &self.provider_models(provider_id)));
        self.new_session_with(ws_id, provider_id, choice);
    }

    /// A new chat on a Local model, in the selected folder or else the first open one. `false`
    /// when there is no folder or Local is not ready, after saying why.
    pub(crate) fn new_local_chat(&mut self, model_id: String) -> bool {
        if !self.available(ProviderId::Local) {
            self.warn(crate::i18n::t().app.warn_local_checking);
            return false;
        }
        let ws = self.home.scope.or_else(|| {
            self.home
                .workspaces
                .iter()
                .find(|w| w.is_open)
                .map(|w| w.id)
        });
        let Some(ws_id) = ws else {
            self.warn(crate::i18n::t().app.warn_local_needs_folder);
            return false;
        };
        self.new_session_with(ws_id, ProviderId::Local, Some((model_id, Effort::Default)));
        true
    }

    /// Creates a session in `ws_id` on `provider_id`: on `choice` if given, else with the model,
    /// effort and Auto mode of the last one of that provider, across restarts.
    pub(super) fn new_session_with(
        &mut self,
        ws_id: WorkspaceId,
        provider_id: ProviderId,
        choice: Option<(String, Effort)>,
    ) {
        let Some(provider) = self.provider(provider_id).cloned() else {
            return;
        };
        let Some(ws) = self.home.workspaces.iter().find(|w| w.id == ws_id) else {
            return;
        };
        let (cmd_tx, reader, cwd) = (
            self.cmd_tx.clone(),
            self.reader.clone(),
            ws.root_path.clone(),
        );
        self.rt
            .spawn(create_session(cmd_tx, reader, ws_id, cwd, provider, choice));
    }

    /// Opens a stored session (spawning it when not live) and shows it.
    pub fn open_session(&mut self, id: SessionId) {
        if self.blocked_by_provider(id) {
            return;
        }
        self.background.remove(&id);
        self.abandoned.remove(&Saved::Session(id));
        if !self.is_live(id) {
            self.opening.insert(id);
            let _ = self.cmd_tx.send(ManagerCmd::Open { session_id: id });
        }
        self.focus(WindowKind::Session(id));
    }

    /// Opens a stored session as a window without leaving the current view (Cmd+click on Home).
    pub fn open_session_background(&mut self, id: SessionId) {
        if self.blocked_by_provider(id) {
            return;
        }
        self.abandoned.remove(&Saved::Session(id));
        if self.is_live(id) {
            self.add_window(WindowKind::Session(id));
        } else if self.background.insert(id) {
            self.opening.insert(id);
            let _ = self.cmd_tx.send(ManagerCmd::Open { session_id: id });
        }
    }

    pub(super) fn is_live(&self, id: SessionId) -> bool {
        self.sessions
            .get(&id)
            .is_some_and(|vm| live_status(&vm.status))
    }

    pub(super) fn build_session_vm(
        &self,
        session: Session,
        messages: Vec<Message>,
        status: SessionStatus,
    ) -> SessionVm {
        let main_cwd = self
            .home
            .workspaces
            .iter()
            .find(|w| w.id == session.workspace_id)
            .map(|w| w.root_path.clone())
            .unwrap_or_default();
        let cwd = session
            .worktree_path
            .clone()
            .unwrap_or_else(|| main_cwd.clone());
        let worktree_exists = session
            .worktree_path
            .as_ref()
            .is_some_and(|path| path.exists());
        let (sent_model, sent_effort) = sent_choice(&session);
        let has_tree_print = messages.iter().any(|m| {
            m.role == Role::ToolResult
                && xade_core::tree_print(m.tool_payload_json.as_deref()).is_some()
        });
        let check_state = xade_proof::CheckState::replay(&messages, session.provider_id, &cwd);
        SessionVm {
            main_cwd,
            cwd,
            worktree_exists,
            worktree_landing: false,
            worktree_removing: false,
            worktree_error: None,
            request_land: false,
            request_remove_worktree: false,
            active_repo: None,
            session,
            status,
            pending_turn_start: false,
            background: 0,
            queued: Default::default(),
            messages,
            live_text: String::new(),
            pre_steer_assistant: Default::default(),
            thinking_tokens: None,
            token_rate: None,
            ttft: None,
            status_text: None,
            pending_permission: None,
            input: String::new(),
            error: None,
            path_links: PathLinks::default(),
            rich_blocks: RichBlocksCache::default(),
            diff: None,
            changes: Default::default(),
            result_cards: Default::default(),
            check_state,
            shell_proxy_inactive: None,
            turn_base: None,
            turn_snapshotting: false,
            rewind: Default::default(),
            checks_changed: None,
            run_checks: false,
            fix_failed: None,
            ask_agent: None,
            turn_clean: None,
            turn_check_state: None,
            turn_checks: Default::default(),
            local_check: None,
            run_local_check: None,
            run_all: None,
            local_check_runs: Vec::new(),
            local_check_error: None,
            turn_models: Vec::new(),
            computer_on: false,
            computer_waits: false,
            background_checks: Default::default(),
            running_checks: Vec::new(),
            prints: Default::default(),
            has_tree_print,
            turn_files: Default::default(),
            sent_model,
            sent_effort,
            sync: Default::default(),
            mention: Default::default(),
            attach_note: None,
            attaching: 0,
            focus_input: false,
            subagent_msgs: Vec::new(),
            view_subagents: false,
            activity: Default::default(),
            switching: None,
            handoff: None,
            fork_preparing: false,
            review_running: None,
            review_cancelling: false,
            review_pick: None,
            reviewers: Vec::new(),
            provider_names: Vec::new(),
            renaming: None,
            scroll_to_end: false,
            scroll_to_message: None,
            transcript: Default::default(),
            row_heights: Default::default(),
        }
    }

    pub(super) fn insert_multi_vm(
        &mut self,
        multi: xade_core::MultiSession,
        members: Vec<(Session, Vec<Message>)>,
        team_messages: Vec<xade_core::TeamMessage>,
    ) {
        let mid = multi.id;
        let cwd = self
            .home
            .workspaces
            .iter()
            .find(|w| w.id == multi.workspace_id)
            .map(|w| w.root_path.clone())
            .unwrap_or_default();
        let mut member_ids = Vec::with_capacity(members.len());
        for (session, messages) in members {
            let sid = session.id;
            member_ids.push(sid);
            let vm = self.build_session_vm(session, messages, SessionStatus::Idle);
            self.sessions.insert(sid, vm);
        }
        let mvm = MultiSessionVm::new(multi, cwd, member_ids, team_messages);
        self.multi_sessions.insert(mid, mvm);
        self.sync_team_links();
        if self.background_multi.remove(&mid) {
            self.add_window(WindowKind::MultiSession(mid));
        } else {
            self.show_arrived(WindowKind::MultiSession(mid));
        }
    }

    pub(crate) fn insert_vm(&mut self, session: Session, messages: Vec<Message>) {
        let id = session.id;
        let vm = self.build_session_vm(session, messages, SessionStatus::Starting);
        self.sessions.insert(id, vm);
        if self.background.remove(&id) {
            self.add_window(WindowKind::Session(id));
        } else {
            self.show_arrived(WindowKind::Session(id));
        }
    }

    /// Shows a chat whose history just loaded. One that got its tab when the open began stays
    /// where it is: the tab selected since, or restored, is not taken over.
    fn show_arrived(&mut self, kind: WindowKind) {
        if !self.layout.contains_kind(kind) {
            self.focus(kind);
        } else if self.focused() == Some(kind) {
            self.request_composer_focus(kind);
        }
    }

    /// Renames a session: the title shows at once, the store and the runtime follow.
    pub fn rename_session(&mut self, id: SessionId, title: String) {
        let title = title.trim().to_string();
        let Some(vm) = self.sessions.get_mut(&id) else {
            return;
        };
        if title.is_empty() || vm.session.title == title {
            return;
        }
        vm.session.title.clone_from(&title);
        // The card is patched in place: a re-read could land before the store write does.
        for card in self
            .home
            .cards
            .iter_mut()
            .filter(|c| c.session_id() == Some(id))
        {
            card.title.clone_from(&title);
        }
        let _ = self.cmd_tx.send(ManagerCmd::Rename {
            session_id: id,
            title,
        });
        self.save_windows();
    }

    pub(super) fn set_fork_preparing(&mut self, id: SessionId, on: bool) {
        if let Some(vm) = self.sessions.get_mut(&id) {
            vm.fork_preparing = on;
        }
    }

    /// Forks a session to `provider`: reads the hand-off prompt off the UI thread, then sends
    /// `ManagerCmd::Fork`. The session's fork button is off from now until the fork ends.
    pub fn fork_session(&mut self, id: SessionId, provider: ProviderId) {
        self.set_fork_preparing(id, true);
        let dir = self
            .config_watch
            .as_ref()
            .and_then(|w| w.path().parent().map(Path::to_path_buf));
        let path = dir
            .as_ref()
            .map(|dir| dir.join(&self.config.fork_handoff_prompt));
        let resume_path = dir
            .as_ref()
            .map(|dir| dir.join(&self.config.fork_resume_prompt));
        let bridge = self.bridge.clone();
        self.rt.spawn_blocking(move || {
            let (prompt, warning) = config::read_fork_prompt(path.as_deref());
            let (resume, resume_warning) = config::read_fork_resume_prompt(resume_path.as_deref());
            let warning = match (warning, resume_warning) {
                (Some(a), Some(b)) => Some(format!("{a}; {b}")),
                (a, b) => a.or(b),
            };
            bridge.send(UiMsg::ForkPrompt {
                session: id,
                provider,
                prompt,
                resume,
                warning,
            });
        });
    }

    /// Sessions mid-turn or waiting on an approval.
    pub fn busy_sessions(&self) -> usize {
        self.sessions
            .values()
            .filter(|vm| {
                // Background agents count: quitting stops them too.
                matches!(
                    vm.shown_status(),
                    SessionStatus::Streaming | SessionStatus::NeedsApproval
                )
            })
            .count()
    }
}

/// The model and effort the session's conversation last ran with, which a different choice is
/// compared with: the current ones when nothing was sent yet.
pub(super) fn sent_choice(session: &Session) -> (String, xade_core::Effort) {
    if session.sent_model_id.is_empty() {
        (session.model_id.clone(), session.effort)
    } else {
        (session.sent_model_id.clone(), session.sent_effort)
    }
}

/// Sends `ManagerCmd::Create` for a session in `ws_id` on `provider`: on `model` if given, else
/// with the model, effort and Auto mode of the last one of that provider, across restarts. False
/// when there is no model to start on. Shared by the window and Remote Relay.
pub(crate) async fn create_session(
    cmd_tx: tokio::sync::mpsc::UnboundedSender<ManagerCmd>,
    reader: StoreReader,
    ws_id: WorkspaceId,
    cwd: PathBuf,
    provider: Arc<dyn AgentProvider>,
    choice: Option<(String, Effort)>,
) -> bool {
    let provider_id = provider.id();
    let last = reader
        .last_model_choice(provider_id)
        .await
        .unwrap_or_else(|e| {
            tracing::warn!(error = %e, "could not read the last model choice");
            None
        });
    let (model_id, effort, auto_mode) = match (choice, last) {
        (Some((model, effort)), last) => (model, effort, last.is_some_and(|l| l.2)),
        (None, last) => {
            last.unwrap_or((provider.default_model(), xade_core::Effort::Default, false))
        }
    };
    if model_id.is_empty() {
        return false;
    }
    let supported =
        composer::effort_choices(&provider.models(), &model_id, &provider.effort_levels());
    let effort = if supported.contains(&effort) {
        effort
    } else {
        xade_core::Effort::Default
    };
    cmd_tx
        .send(ManagerCmd::Create {
            workspace_id: ws_id,
            cwd,
            provider: provider_id,
            model_id,
            effort,
            auto_mode,
        })
        .is_ok()
}
