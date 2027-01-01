//! The eframe loop: the frame's update, input drops and drawing.

use super::*;

/// The window that owns a shader card, if any.
fn shader_window(owner: ShaderOwner) -> Option<WindowKind> {
    match owner {
        ShaderOwner::None => None,
        ShaderOwner::Session(id) => Some(WindowKind::Session(id)),
        ShaderOwner::Multi(id) => Some(WindowKind::MultiSession(id)),
    }
}

impl eframe::App for App {
    /// Drains the bridge and runs timers; no painting here.
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let usual = eframe::SurfaceConfig::LOW_LATENCY;
        frame.set_wgpu_surface_config(self.graphics.surface(usual, ctx));
        self.fps.frame_start(Instant::now());
        self.guarded("frame update", |app| {
            app.update(ctx);
            app.sync_sidebar_focus();
        });
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.guarded_ui(ui, Self::draw);
        self.fps.frame_end(Instant::now());
    }

    /// eframe calls this on the window close button and on Cmd+Q (via `exiting`),
    /// possibly twice; a repeat `ShutdownAll` returns at once. A window close has already
    /// waited behind the loading overlay; only a quit that skips it waits here, blocking.
    fn on_exit(&mut self) {
        self.shut_down();
        // Last: whatever asking did not end, including the children a CLI started itself.
        xade_core::proc::kill_descendants();
    }
}

impl App {
    /// The orderly part of quitting: ends only what this app started. Tests close an app with
    /// this, since the sweep in `on_exit` reaches the children of every app in the process.
    pub fn shut_down(&mut self) {
        // First, so nothing that fails below can prevent it.
        if self.graphics.keep_now() {
            self.keep_unsaved();
        }
        xade_core::proc::signal_shutdown();
        self.cancel_local_checks();
        self.remote.exit(&self.rt);
        self.shutdown_voice();
        self.computer.controller.shutdown();
        self.terminals.close_all();
        let dirty = self.editors.map.values().filter(|vm| vm.dirty).count();
        if dirty > 0 {
            tracing::warn!(dirty, "exiting with unsaved editors");
        }
        if !self.quit.as_ref().is_some_and(|q| q.done) {
            let quit_turns = self.take_quit_turns();
            let store = self.rewind_store.clone();
            let (tx, rx) = tokio::sync::oneshot::channel();
            let sent = self.cmd_tx.send(ManagerCmd::ShutdownAll(tx)).is_ok();
            // The timer and the quit records must be built inside the runtime; on this thread
            // there is none.
            self.rt.block_on(async {
                if sent && tokio::time::timeout(SHUTDOWN_LIMIT, rx).await.is_err() {
                    tracing::warn!("sessions did not shut down in time");
                }
                crate::app::rewind::save_quit_turns(quit_turns, store).await;
            });
        }
        self.stop_local_servers();
        self.media.shaders.stop_all();
        self.media.canvases.shutdown();
    }

    /// Writes a copy of every unsaved file to the data folder, as nobody could be asked about
    /// them. The files themselves stay as they are.
    fn keep_unsaved(&self) {
        let Some(dir) = self.data_dir().map(|d| crate::graphics::kept_dir(&d)) else {
            return;
        };
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let unsaved = self.editors.map.values().filter(|vm| vm.dirty);
        for (n, vm) in unsaved.enumerate() {
            let name = vm.path.as_deref().and_then(Path::file_name);
            let name = name.map_or("untitled".into(), |n| n.to_string_lossy());
            let path = dir.join(format!("{now}-{n}-{name}"));
            let written =
                std::fs::create_dir_all(&dir).and_then(|()| editor::write_atomic(&path, &vm.text));
            match written {
                Ok(()) => {
                    self.graphics.note_kept();
                    tracing::info!(path = %path.display(), "kept an unsaved file");
                }
                Err(error) => tracing::error!(%error, "could not keep an unsaved file"),
            }
        }
    }

    fn data_dir(&self) -> Option<PathBuf> {
        self.log_dir.as_deref()?.parent().map(Path::to_path_buf)
    }

    /// Says why the app closed and opened again, and where it copied `kept` unsaved files.
    pub(crate) fn report_reopened(&mut self, kept: u32) {
        let t = &crate::i18n::t().app;
        let dir = self.data_dir().map(|d| crate::graphics::kept_dir(&d));
        let mut body = t.reopened_body.to_owned();
        if let Some(dir) = dir.filter(|_| kept > 0) {
            body = format!("{body} {}", (t.reopened_kept)(&dir.display().to_string()));
        }
        self.report(ErrorReport::new(t.reopened_title, body));
    }

    /// The workspace root whose tree print the focused session or team shows, when it has one.
    pub(super) fn shown_tree_print_root(&self) -> Option<PathBuf> {
        if let Some(id) = self.focused_session() {
            let vm = self.sessions.get(&id)?;
            return vm.has_tree_print.then(|| self.check_root(vm));
        }
        let mid = self.focused_multi_session()?;
        let vm = self.multi_sessions.get(&mid)?;
        vm.member_ids.iter().find_map(|sid| {
            self.sessions
                .get(sid)
                .filter(|m| m.has_tree_print)
                .map(|m| self.check_root(m))
        })
    }

    /// The first root still waiting on its first tree print, the focused root first, then the
    /// other sessions with a stored print.
    fn first_loading_tree_print_root(&self) -> Option<PathBuf> {
        let mut roots = Vec::new();
        if let Some(root) = self.shown_tree_print_root() {
            roots.push(root);
        }
        for vm in self.sessions.values() {
            if !vm.has_tree_print {
                continue;
            }
            let root = self.check_root(vm);
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
        roots.into_iter().find(|root| self.tree_print_loading(root))
    }

    /// Takes a fresh tree print of `root` off the UI thread, one at a time per root.
    pub(super) fn refresh_tree_print(&mut self, root: PathBuf, first: bool) {
        if self.tree_print_timed_out(&root)
            || !self
                .tree_print_inflight
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(root.clone())
        {
            return;
        }
        let bridge = self.bridge.clone();
        let timeouts = Arc::clone(&self.tree_print_timeouts);
        self.rt.spawn(async move {
            let started_at = OffsetDateTime::now_utc();
            let at = match xade_proof::tree_print(&root).await {
                Ok(print) => LastEdit {
                    tree: Some((print, started_at)),
                    ..Default::default()
                },
                Err(xade_proof::PrintError::TimedOut) => {
                    // A slow first print at startup must not disable prints for the whole run;
                    // the normal 5 s tick may retry and record a later timeout.
                    if !first {
                        timeouts
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(root.clone());
                    }
                    LastEdit::default()
                }
                Err(xade_proof::PrintError::Unsupported) => LastEdit::default(),
            };
            bridge.send(UiMsg::TreePrintDone { root, at });
        });
    }

    /// Drains the bridge and runs timers; no painting here.
    pub(super) fn update(&mut self, ctx: &egui::Context) {
        if let Some(reason) = self.writer.take_failure() {
            self.report(ErrorReport::new(
                crate::i18n::t().app.err_saving_disabled,
                (crate::i18n::t().app.err_saving_disabled_body)(&reason),
            ));
        }
        // The Status and guide buttons set the flag; the model picker leaves a request.
        if std::mem::take(&mut self.open_local_models)
            | crate::agents::local_models::take_request(ctx)
        {
            self.open_local_models_modal();
        }
        if let Some(choice) = crate::chat::composer::take_model_choice(ctx) {
            self.note_model_choice(choice);
        }
        if let Some((_, at)) = &self.warning {
            let left = WARNING_TTL.saturating_sub(at.elapsed());
            if left.is_zero() {
                self.warning = None;
            } else {
                ctx.request_repaint_after(left);
            }
        }
        if self.quit.is_some() {
            // Only the end of the shutdown matters now: folding session events or polling
            // could rewrite what the next launch restores.
            while let Ok(msg) = self.events_rx.try_recv() {
                if matches!(msg, UiMsg::ShutdownDone) {
                    self.on_msg(msg);
                }
            }
            self.close_after_quit(ctx);
            self.guard_close(ctx);
            return;
        }
        while let Ok(msg) = self.events_rx.try_recv() {
            self.on_msg(msg);
        }
        self.poll_computer(ctx);
        self.poll_voice(ctx);
        for id in self.terminals.poll_exits() {
            self.close_terminal(id);
        }
        let opens = self.memory.lock().take_opens();
        for (scope, place) in opens {
            self.open_memory(scope, Some(place));
        }
        let team_saves = self.memory.lock().take_team_saves();
        for multi_id in team_saves {
            self.start_saving_team(multi_id);
        }
        self.media.shaders.poll_workers(ctx);
        self.media.shaders.handle_escape(ctx);
        self.media.shaders.release_on_click_outside(ctx);
        self.media.canvases.drain_live(ctx);
        self.poll_pending_points(ctx);
        self.media.canvases.live.handle_escape(ctx);
        self.media.canvases.live.release_on_click_outside(ctx);
        self.media.canvases.live.release_if_unfocused(ctx);
        self.guard_close(ctx);
        crate::workspace::tab_drag::cancel_on_escape(self, ctx);
        crate::workspace::file_drag::cancel_on_escape(self, ctx);
        if self.view != View::Workspace {
            self.file_drag = None;
            self.pane_geoms.clear();
        }
        self.handle_shortcuts(ctx);
        self.handle_drops(ctx);
        self.reload_config(ctx);
        self.tick_team_refreshes(ctx);
        self.check_editors(ctx, false);
        self.tick_change_marks(ctx);
        self.poll_running();
        self.poll_provider_quota();
        self.poll_database(ctx);
        self.poll_usage(ctx);
        self.poll_git_window(ctx);
        self.finish_restore();
        self.refresh_tree();
        self.run_due_import();
        // Start the first tree print without waiting for the 5 s git tick, one at a time.
        if self
            .tree_print_inflight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
        {
            if let Some(root) = self.first_loading_tree_print_root() {
                let first = !self.tree_print_tried.contains(&root);
                self.refresh_tree_print(root, first);
            }
        }
        ctx.request_repaint_after(running::POLL);
        if let Some(changed) = self.home.search_changed_at {
            let wait = home::SEARCH_DEBOUNCE.saturating_sub(changed.elapsed());
            if wait.is_zero() {
                self.home.search_changed_at = None;
                self.home.page = 0;
                self.refresh_cards();
            } else {
                ctx.request_repaint_after(wait);
            }
        }
        if let Some((raw, ws)) = self.raw_active_dir() {
            let focused = ctx.input(|i| i.focused);
            let due = focused && self.git_checked.elapsed() >= GIT_REFRESH;
            // A folder in a workspace has its repo looked up once, and again as time passes (a
            // `git init` in it). Until then git is not asked about it.
            let pending = matches!(self.repo_cache.get(&raw), Some(RepoEntry::Pending));
            if ws.is_some() && !pending && (!self.repo_cache.contains_key(&raw) || due) {
                self.resolve_repo(raw, ws, None);
            }
            if let Some(d) = self.settled_active_dir() {
                let changed = self.git_dir.as_ref() != Some(&d);
                if changed || due {
                    self.git_dir = Some(d.clone());
                    if due {
                        // Only the tick restarts the timer: switching windows must not keep
                        // postponing the refresh of the other repos.
                        self.git_checked = Instant::now();
                        // The repos the workspaces last worked in, and every folder the tree
                        // still colours, stay fresh: one round at a time.
                        if self.git_round.is_empty() {
                            let others: std::collections::BTreeSet<PathBuf> = self
                                .workspace_repo
                                .values()
                                .cloned()
                                .chain(self.dirty_cached_repos())
                                .filter(|r| *r != d)
                                .collect();
                            for r in others {
                                self.queue_git_refresh(r);
                            }
                        }
                        if let Some(root) = self.shown_tree_print_root() {
                            let first = !self.tree_print_tried.contains(&root);
                            self.refresh_tree_print(root, first);
                        }
                    }
                    self.refresh_git(d);
                }
            }
            ctx.request_repaint_after(GIT_REFRESH);
        }
    }

    /// Files dropped on the window attach to a chat when dropped on a session, are ignored over
    /// the sidebar, and otherwise open supported files as regular editor windows or tabs.
    pub(super) fn handle_drops(&mut self, ctx: &egui::Context) {
        let wayland_drops = crate::workspace::wayland_dnd::take_drops(&self.wayland_dnd);
        for (pos, paths) in wayland_drops {
            if let Some(hit) = crate::workspace::file_drag::hit_test(
                pos,
                &self.pane_geoms,
                &self.layout,
                self.sidebar_rect,
                self.drop_canvas_rect,
            ) {
                self.apply_file_drop(hit.target, &paths);
            }
        }
        let (dropped, pointer): (Vec<PathBuf>, _) = ctx.input(|i| {
            let files = i.raw.dropped_files.iter();
            (
                files.map(|f| f.path().to_path_buf()).collect(),
                i.pointer.latest_pos(),
            )
        });
        if dropped.is_empty() {
            return;
        }
        let fallback = (self.view == View::Workspace)
            .then(|| self.os_drop_fallback())
            .flatten();
        if let Some(hit) = crate::workspace::file_drag::os_drop_target(
            pointer,
            &self.pane_geoms,
            &self.layout,
            self.sidebar_rect,
            self.drop_canvas_rect,
            fallback,
        ) {
            if !self.apply_file_drop(hit.target, &dropped) {
                self.warn(crate::i18n::t().app.warn_drop_files);
            }
        }
    }

    /// The chat an OS file drop goes to when the pointer says nothing: the focused session,
    /// then a focused multi-session, then the only open chat window.
    pub(crate) fn os_drop_fallback(&self) -> Option<WindowKind> {
        let chat_windows: Vec<WindowKind> = self
            .layout
            .all_kinds()
            .filter(|k| matches!(k, WindowKind::Session(_) | WindowKind::MultiSession(_)))
            .collect();
        let only = (chat_windows.len() == 1).then(|| chat_windows[0]);
        self.focused_session()
            .map(WindowKind::Session)
            .or_else(|| self.focused_multi_session().map(WindowKind::MultiSession))
            .or(only)
    }

    /// True while startup is still waiting to know whether a saved window or initial-workspace
    /// session will open, so Home does not flash before the session appears.
    pub(super) fn startup_loading(&self) -> bool {
        if self.view != View::Home || self.started_at.elapsed() >= Duration::from_secs(30) {
            return false;
        }
        (self.deferred_restore.is_some()
            && self.deferred_restore_has_saved
            && !self.home.pending.is_empty())
            || self.opening_initial_workspace
            || self.deferred_new_session.is_some()
    }

    /// Draws the whole window except the error modal.
    pub(super) fn draw(&mut self, ui: &mut egui::Ui) {
        self.note_computer_input(ui.ctx());
        if crate::ui::effects::wants_providers() {
            crate::ui::effects::set_providers(home::providers_at_work(self));
        }
        if let Some(error) = crate::ui::effects::begin_frame(ui.ctx()) {
            self.warn((crate::i18n::t().settings.effect_failed)(&error));
        }
        // Keeps the editors' galleys valid across views that draw none (Home, a Preview).
        editor::atlas_stamp(ui);
        crate::workspace::find::update(self, ui.ctx());
        // The canvas: panels inset by an outer margin leave it showing around them.
        ui.painter()
            .rect_filled(ui.max_rect(), egui::CornerRadius::ZERO, theme::bg_app());
        background::paint_canvas(ui, ui.max_rect());
        crate::ui::effects::keep_canvas(ui);
        home::top_bar(self, ui);
        match status_bar::show(self, ui) {
            status_bar::Click::None => {}
            status_bar::Click::Status => self.status_open = true,
            status_bar::Click::Git => self.open_git_changes(),
            status_bar::Click::Support => self.support_open = true,
            status_bar::Click::Update => self.open_update_modal(),
        }
        self.sidebar_rect = if self.sidebar_visible {
            let sidebar_max_w = (ui.available_width() * 0.4).max(home::SIDEBAR_MIN);
            let sidebar_rect = home::sidebar(self, ui);
            let ctx = ui.ctx().clone();
            self.sidebar_splitter(&ctx, sidebar_rect, sidebar_max_w);
            sidebar_rect
        } else {
            home::sidebar_collapsed(self, ui)
        };
        // Session windows sit close to the edge, but the Home grid keeps its breathing room.
        let startup_loading = self.startup_loading();
        let margin = match self.view {
            View::Home if startup_loading => egui::Margin::ZERO,
            View::Home => egui::Margin::same(16),
            // The panes sit on the canvas, inset from the window's edge and the sidebar panel.
            View::Workspace => egui::Margin {
                left: 10,
                right: 12,
                top: 4,
                bottom: 4,
            },
        };
        let frame = egui::Frame::new()
            .fill(background::canvas_fill(ui.ctx()))
            .inner_margin(margin);
        let central = egui::CentralPanel::default()
            .frame(frame)
            .show(ui, |ui| match self.view {
                View::Home if startup_loading => {
                    loading::show_over(ui, ui.max_rect(), crate::i18n::t().app.loading);
                }
                View::Home => home::grid(self, ui),
                View::Workspace => workspace::show(self, ui),
            });
        self.drop_canvas_rect = central.response.rect;
        if self.view != View::Workspace {
            crate::workspace::file_drag::drive(self, ui.ctx());
        }
        crate::ui::effects::end_canvas(ui.ctx());
        self.drain_preview_requests();
        let ctx = ui.ctx().clone();
        for (name, script) in crate::chat::checks::take_open_scripts(&ctx) {
            self.open_script_in_new_window(name, script);
        }
        // Read before any dialog draws this frame: a dialog closing on Esc must not let the AI
        // Settings panel's Esc handler close it too.
        let modal_open = ctx.memory(|m| m.top_modal_layer().is_some());
        if modal_open {
            self.media.shaders.release_focus();
        }
        session_picker::show(self, &ctx);
        file_picker::show(self, &ctx);
        running::confirm_modal(self, &ctx);
        modal::show(self, &ctx);
        multi_modal::show(self, &ctx);
        crate::app::dialogs::review::show(self, &ctx);
        crate::app::dialogs::changes_review_ai::show(self, &ctx);
        self.start_clicked_rewinds();
        crate::app::dialogs::rewind::show(self, &ctx);
        // Last, so its question is on top of the dialog that asked it.
        delete::show(self, &ctx);
        crate::app::dialogs::file_action::show(self, &ctx);
        crate::agents::computer::show(self, &ctx);
        crate::agents::computer::stop_strip(self, &ctx);
        backup_modal::show(self, &ctx);
        quit::show(self, &ctx);
        quit::show_close_busy(self, &ctx);
        crate::ui::selection_menu::show(self, &ctx);
        about::show(self, &ctx);
        crate::app::dialogs::update::show(self, &ctx);
        crate::app::dialogs::support::show(self, &ctx);
        crate::remote::show(self, &ctx);
        whats_new::show(self, &ctx);
        crate::app::dialogs::status::show(self, &ctx);
        crate::app::dialogs::voice::show(self, &ctx);
        crate::agents::local_models::modal::show(self, &ctx);
        crate::agents::schedules::modal::show(self, &ctx);
        crate::workspace::git::modal::show(self, &ctx);
        crate::app::dialogs::help::show(self, &ctx);
        settings_modal::show(self, &ctx);
        crate::app::dialogs::ai_settings::show(self, &ctx, modal_open);
        crate::workspace::find::show(self, &ctx);
        self.editor_modal(&ctx);
        if self.keymaps_open && keymaps_modal::show(&ctx, self.config.send_on_enter) {
            self.keymaps_open = false;
        }
        message::lightbox(&ctx, &self.media);
        if ctx.memory(|m| m.top_modal_layer().is_some()) {
            self.media.shaders.release_focus();
        }
        for action in self.media.shaders.take_actions() {
            self.apply_shader_action(action);
        }
        for action in self.media.points.take_actions() {
            self.apply_point_action(action);
        }
        self.run_chat_jobs(&ctx);
    }

    /// Attaches a Point & Fix crop and drafts its description into its owner's composer. A live
    /// canvas pick waits off the UI thread for its element details or the 150 ms timeout first.
    pub(crate) fn apply_point_action(&mut self, action: crate::chat::point::PointAction) {
        match action {
            crate::chat::point::PointAction::Draft {
                owner,
                crop,
                rect,
                is_pin,
                live_source,
            } => {
                if let Some(source_hash) = live_source {
                    let card = crate::chat::canvas::live::LiveCardKey::new(owner, source_hash);
                    let current = self.media.canvases.live.last_good(card);
                    let matches = current.as_deref().is_some_and(|image| {
                        crate::chat::point::matches_current_frame(image, &crop, rect, is_pin)
                    });
                    if !self.media.canvases.live.is_live(card) || !matches {
                        self.apply_point_draft(owner, crop, rect, is_pin, None);
                        return;
                    }
                    let ctx = self.bridge.ctx.clone();
                    let pick = crate::chat::point::ElementPick {
                        x: rect.x,
                        y: rect.y,
                        w: rect.w,
                        h: rect.h,
                        is_pin,
                    };
                    if let Some(reply) =
                        self.media.canvases.live.element_at(card, pick, ctx.clone())
                    {
                        const WAIT: Duration = Duration::from_millis(150);
                        let deadline = Instant::now() + WAIT;
                        self.pending_points
                            .push(crate::chat::point::PendingPoint::new(
                                owner,
                                crop,
                                rect,
                                is_pin,
                                source_hash,
                                reply,
                                deadline,
                            ));
                        ctx.request_repaint_after(WAIT);
                        return;
                    }
                }
                self.apply_point_draft(owner, crop, rect, is_pin, None);
            }
        }
    }

    /// Applies one Point & Fix draft: the crop and text are inserted together, once.
    fn apply_point_draft(
        &mut self,
        owner: ShaderOwner,
        crop: std::sync::Arc<egui::ColorImage>,
        rect: crate::chat::point::NormalizedRect,
        is_pin: bool,
        element: Option<crate::chat::point::PageElement>,
    ) {
        let Some(target) = shader_window(owner) else {
            return;
        };
        self.attach_image_for(target, crop);
        match target {
            WindowKind::Session(id) => {
                if let Some(vm) = self.sessions.get_mut(&id) {
                    crate::chat::point::append_point_draft(
                        &mut vm.input,
                        rect,
                        is_pin,
                        element.as_ref(),
                    );
                    vm.focus_input = true;
                }
            }
            WindowKind::MultiSession(id) => {
                if let Some(vm) = self.multi_sessions.get_mut(&id) {
                    crate::chat::point::append_point_draft(
                        &mut vm.input,
                        rect,
                        is_pin,
                        element.as_ref(),
                    );
                    vm.focus_input = true;
                }
            }
            _ => {}
        }
    }

    /// Resolves pending live canvas picks after their element reply or timeout. A late reply or a
    /// pick whose chat/card closed meanwhile never touches the composer.
    pub(super) fn poll_pending_points(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let pending = std::mem::take(&mut self.pending_points);
        let mut keep = Vec::with_capacity(pending.len());
        let mut earliest: Option<Instant> = None;
        for mut point in pending {
            let owner_open = match point.owner {
                ShaderOwner::None => false,
                ShaderOwner::Session(id) => self.sessions.contains_key(&id),
                ShaderOwner::Multi(id) => self.multi_sessions.contains_key(&id),
            };
            if !owner_open {
                continue;
            }
            let card = crate::chat::canvas::live::LiveCardKey::new(point.owner, point.source_hash);
            if !self.media.canvases.live.is_live(card) {
                self.apply_point_draft(point.owner, point.crop, point.rect, point.is_pin, None);
                continue;
            }
            match point.poll(now) {
                crate::chat::point::PendingPoll::Waiting => {
                    let deadline = point.deadline();
                    earliest = Some(earliest.map_or(deadline, |d| d.min(deadline)));
                    keep.push(point);
                }
                crate::chat::point::PendingPoll::Done(element) => {
                    self.apply_point_draft(
                        point.owner,
                        std::sync::Arc::clone(&point.crop),
                        point.rect,
                        point.is_pin,
                        element,
                    );
                }
                crate::chat::point::PendingPoll::Cancel => {}
            }
        }
        self.pending_points = keep;
        if let Some(deadline) = earliest {
            ctx.request_repaint_after(deadline.saturating_duration_since(now));
        }
    }

    /// Attaches a captured shader frame or drafts a shader fix into its window's composer.
    fn apply_shader_action(&mut self, action: ShaderAction) {
        match action {
            ShaderAction::Capture { owner, image } => {
                if let Some(target) = shader_window(owner) {
                    self.attach_image_for(target, image);
                }
            }
            ShaderAction::Fix {
                owner,
                title,
                error,
            } => {
                let Some(target) = shader_window(owner) else {
                    return;
                };
                match target {
                    WindowKind::Session(id) => {
                        if let Some(vm) = self.sessions.get_mut(&id) {
                            crate::chat::shader::append_fix_draft(&mut vm.input, &title, &error);
                            vm.focus_input = true;
                        }
                    }
                    WindowKind::MultiSession(id) => {
                        if let Some(vm) = self.multi_sessions.get_mut(&id) {
                            crate::chat::shader::append_fix_draft(&mut vm.input, &title, &error);
                            vm.focus_input = true;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// Runs the loads, browser opens and shader pauses the chats asked for this frame.
    pub(super) fn run_chat_jobs(&self, ctx: &egui::Context) {
        self.media.shaders.end_frame(ctx);
        self.media.canvases.live.end_frame(ctx);
        self.media.canvases.drain_live(ctx);
        self.media.canvases.drain_snapshot_results(ctx);
        for job in self.media.canvases.take_jobs() {
            let bridge = self.bridge.clone();
            self.rt.spawn_blocking(move || {
                bridge.send(UiMsg::CanvasOpened(job.run()));
            });
        }
        for save in self.media.take_saves() {
            self.save_image(save);
        }
        for job in self.media.take_jobs() {
            let bridge = self.bridge.clone();
            self.rt.spawn_blocking(move || {
                if let Some(loaded) = job.run() {
                    bridge.send(UiMsg::MediaLoaded(loaded));
                }
            });
        }
    }
}
