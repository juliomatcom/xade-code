//! Settings, backups, theme and update checks.

use super::*;
use crate::ui::effects;

impl App {
    /// Re-reads `settings.json` when its mtime changed (checked every `config::POLL`).
    pub(super) fn reload_config(&mut self, ctx: &egui::Context) {
        if self.config_watch.is_none() {
            return;
        }
        ctx.request_repaint_after(config::POLL);
        self.poll_config(Instant::now());
    }

    /// Starts a check of `settings.json` off the UI thread when one is due at `now`. The result
    /// comes back as `UiMsg::ConfigChecked`, waking the UI only when the file changed.
    pub(super) fn poll_config(&mut self, now: Instant) {
        let Some(watch) = self.config_watch.as_mut() else {
            return;
        };
        if !watch.due(now) {
            return;
        }
        let (path, known) = (watch.path().to_path_buf(), watch.known());
        let bridge = self.bridge.clone();
        self.rt.spawn_blocking(move || {
            let mtime = config::mtime(&path);
            if mtime == known {
                bridge.send_silent(UiMsg::ConfigChecked {
                    mtime,
                    loaded: None,
                });
            } else {
                let loaded = Some(Box::new(config::load(&path)));
                bridge.send(UiMsg::ConfigChecked { mtime, loaded });
            }
        });
    }

    /// Records a finished `settings.json` check and applies the file when it changed.
    pub(super) fn on_config_checked(
        &mut self,
        mtime: Option<SystemTime>,
        loaded: Option<Box<(Config, Option<String>)>>,
    ) {
        if let Some(watch) = self.config_watch.as_mut() {
            watch.landed(mtime);
        }
        let Some((next, error)) = loaded.map(|b| *b) else {
            return;
        };
        tracing::info!("settings.json reloaded");
        self.disk_config = next.clone();
        self.disk_config_error = error.clone();
        if let Some(e) = error {
            if let Some(state) = self.ai_settings.as_mut() {
                state.scroll_to_end = true;
            }
            self.warn(e);
        }
        if self.has_active_patches() {
            self.preview_ai_settings();
        } else {
            self.change_config(next);
        }
        self.send_team_settings();
    }

    /// Tells the manager team broadcast settings: the hop cap and mid-turn steering.
    pub(super) fn send_team_settings(&self) {
        let _ = self.cmd_tx.send(ManagerCmd::SetMaxBroadcastHops(
            self.config.max_broadcast_hops,
        ));
        let _ = self.cmd_tx.send(ManagerCmd::SetTeamSteer(
            self.config.team_send_while_running == crate::settings::config::SendMode::Steer,
        ));
    }

    /// Creates the missing default prompt files off the UI thread.
    pub(super) fn seed_default_prompts(&self) {
        let Some(dir) = self
            .config_watch
            .as_ref()
            .and_then(|w| w.path().parent().map(Path::to_path_buf))
        else {
            return;
        };
        self.rt
            .spawn_blocking(move || config::ensure_default_prompts(&dir));
    }

    /// Sends the built-in rich output and checks instructions to the manager once, at startup.
    pub(super) fn send_core_instructions(&self) {
        let _ = self.cmd_tx.send(ManagerCmd::SetPreamble(Some(
            config::BUNDLED_RICH_OUTPUT_PROMPT.trim().to_string(),
        )));
        let _ = self.cmd_tx.send(ManagerCmd::SetChecksPrompt(Some(
            config::BUNDLED_CHECKS_PROMPT.trim().to_string(),
        )));
    }

    /// Rewrites `settings.json` with the defaults; the watcher applies them within `POLL`.
    pub fn restore_default_settings(&mut self) {
        let Some(path) = self.config_watch.as_ref().map(|w| w.path().to_path_buf()) else {
            return;
        };
        match config::restore_defaults(&path) {
            Ok(()) => self.warn(crate::i18n::t().app.settings_restored),
            Err(e) => self.warn(e),
        }
    }

    /// Where the files a backup covers are.
    pub(super) fn backup_paths(&self) -> backup::BackupPaths {
        let settings = self.config_watch.as_ref().map_or_else(
            || self.memory_dir.with_file_name("settings.json"),
            |w| w.path().to_path_buf(),
        );
        backup::BackupPaths {
            settings,
            teams_dir: self.memory_dir.with_file_name("teams"),
            memory_dir: self.memory_dir.clone(),
            schedules: self.memory_dir.with_file_name("schedules.json"),
            prompts_dir: self.memory_dir.with_file_name("prompts"),
            review_prefs: self.review_prefs_path.clone(),
        }
    }

    /// Asks where to save, then writes the backup off the UI thread.
    pub fn export_backup(&self) {
        let job = self.export_job();
        let name = format!(
            "xade-backup-{}.json",
            chrono::Local::now().format("%Y-%m-%d")
        );
        self.rt.spawn(async move {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title(crate::i18n::t().app.backup_export_title)
                .set_file_name(name)
                .add_filter("Xade backup", &["json"])
                .save_file()
                .await
            else {
                return;
            };
            job.run(file.path().to_path_buf()).await;
        });
    }

    /// Writes the backup to `target` off the UI thread, with no dialog.
    pub fn export_backup_to(&self, target: PathBuf) {
        let job = self.export_job();
        self.rt.spawn(job.run(target));
    }

    fn export_job(&self) -> ExportJob {
        ExportJob {
            writer: self.writer.clone(),
            reader: self.reader.clone(),
            bridge: self.bridge.clone(),
            paths: self.backup_paths(),
        }
    }

    /// Asks for a backup file and checks it off the UI thread; a good one waits for the user's
    /// confirmation in `pending_import`.
    pub fn import_backup(&self) {
        let (rt, bridge) = (self.rt.clone(), self.bridge.clone());
        self.rt.spawn(async move {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title(crate::i18n::t().app.backup_import_title)
                .add_filter("Xade backup", &["json"])
                .pick_file()
                .await
            else {
                return;
            };
            validate_backup(rt, bridge, file.path().to_path_buf()).await;
        });
    }

    /// Checks the backup at `path` off the UI thread, with no dialog; a good one waits for the
    /// user's confirmation in `pending_import`.
    pub fn import_backup_from(&self, path: PathBuf) {
        self.rt
            .spawn(validate_backup(self.rt.clone(), self.bridge.clone(), path));
    }

    /// Applies the confirmed backup off the UI thread.
    pub fn confirm_import(&mut self) {
        let Some(backup_modal::PendingImport::Confirm(validated)) = self.pending_import.take()
        else {
            return;
        };
        let (writer, bridge) = (self.writer.clone(), self.bridge.clone());
        let paths = self.backup_paths();
        self.rt.spawn_blocking(move || {
            bridge.send(UiMsg::BackupImported(backup::apply_import(
                &writer, *validated, &paths,
            )));
        });
    }

    pub(super) fn on_backup_exported(
        &mut self,
        result: Result<(PathBuf, backup::ExportSummary), String>,
    ) {
        match result {
            Ok((path, s)) => self.warn((crate::i18n::t().app.backup_saved)(
                &path.display().to_string(),
                s.sessions,
                s.multi_sessions,
            )),
            Err(e) => self.report(ErrorReport::new(
                crate::i18n::t().app.backup_export_failed,
                e,
            )),
        }
    }

    pub(super) fn on_backup_validated(&mut self, result: Result<backup::ValidatedBackup, String>) {
        match result {
            Ok(validated) => {
                self.pending_import =
                    Some(backup_modal::PendingImport::Confirm(Box::new(validated)))
            }
            Err(e) => {
                tracing::warn!(reason = %e, "backup import refused");
                self.pending_import = Some(backup_modal::PendingImport::Refused(e));
            }
        }
    }

    pub(super) fn on_backup_imported(&mut self, result: Result<backup::ImportOutcome, String>) {
        let outcome = match result {
            Ok(outcome) => outcome,
            Err(e) => {
                return self.report(ErrorReport::new(
                    crate::i18n::t().app.backup_import_failed,
                    e,
                ))
            }
        };
        let c = outcome.counts;
        self.warn((crate::i18n::t().app.backup_imported)(
            c.sessions_added,
            c.multi_sessions_added,
            c.sessions_skipped + c.multi_sessions_skipped,
        ));
        if !outcome.warnings.is_empty() {
            self.report(ErrorReport::new(
                crate::i18n::t().app.backup_imported_partial,
                outcome.warnings.join("\n"),
            ));
        }
        self.refresh_workspaces();
        self.refresh_cards();
        self.list_teams();
        if outcome.settings_replaced {
            self.reload_settings_now();
        }
        if outcome.schedules_added > 0 {
            let _ = self.cmd_tx.send(ManagerCmd::ReloadSchedules);
        }
        if let Some(prefs) = outcome.updated_review_prefs {
            self.review_prefs = prefs;
        }
    }

    /// Applies `settings.json` now rather than at the next poll, off the UI thread.
    pub(super) fn reload_settings_now(&self) {
        let path = self.backup_paths().settings;
        let bridge = self.bridge.clone();
        self.rt.spawn_blocking(move || {
            let mtime = config::mtime(&path);
            let loaded = Some(Box::new(config::load(&path)));
            bridge.send(UiMsg::ConfigChecked { mtime, loaded });
        });
    }

    /// Applies `next`, behind the loading overlay when it changes the theme.
    pub(super) fn change_config(&mut self, next: Config) {
        let ctx = self.bridge.ctx.clone();
        match &mut self.pending_theme {
            Some(pending) => pending.config = next,
            None if next.theme_mode != self.config.theme_mode => {
                self.pending_theme = Some(PendingTheme {
                    config: next,
                    shown: None,
                    picture: None,
                });
            }
            None => self.apply_config(&ctx, next),
        }
        ctx.request_repaint();
    }

    /// The background picture `config`'s theme asks for.
    fn background_request(&self, config: &Config) -> Option<background::Request> {
        self.palette_request(config.palette())
    }

    fn palette_request(&self, palette: &theme::Palette) -> Option<background::Request> {
        Some(background::Request {
            source: palette.background_image.clone()?,
            data_dir: self.review_prefs_path.parent()?.to_path_buf(),
            window: palette.bg_window,
            text: palette.text,
            user: palette.text_user,
            muted: palette.text_muted,
        })
    }

    /// The small picture for `palette`'s preview in the Theme menu, once loaded. The first ask
    /// loads it off the UI thread; until it is ready (or if it cannot be had) the preview is the
    /// palette alone.
    pub(crate) fn theme_preview_picture(
        &self,
        ctx: &egui::Context,
        palette: &theme::Palette,
    ) -> Option<egui::TextureHandle> {
        let request = self.palette_request(palette)?;
        let key = background::preview_key(&request);
        if let Some(texture) = background::preview(ctx, key) {
            return Some(texture);
        }
        if background::preview_ask(ctx, key) {
            let bridge = self.bridge.clone();
            self.rt.spawn_blocking(move || {
                let result = background::load_preview(&request);
                bridge.send(UiMsg::ThemePreviewLoaded { key, result });
            });
        }
        None
    }

    /// Loads the theme's background picture off the UI thread when it, or the colors it must suit,
    /// changed. The plain color shows meanwhile, then the picture fades in.
    pub(super) fn sync_background(&mut self, ctx: &egui::Context) {
        let request = self.background_request(&self.config);
        if request == self.window_background {
            return;
        }
        self.window_background = request.clone();
        background::set(ctx, None);
        if let Some(request) = request {
            self.load_background(request);
        }
    }

    /// Switches to the effect of the theme in use, not shown while 3D animations are off.
    pub(super) fn sync_effect(&self, ctx: &egui::Context) {
        let source = self.config.palette().effect.as_deref();
        let data_dir = self.review_prefs_path.parent().map(Path::to_path_buf);
        effects::set(
            ctx,
            source,
            self.config.animations_3d,
            data_dir.unwrap_or_default(),
        );
    }

    fn load_background(&self, request: background::Request) {
        let bridge = self.bridge.clone();
        self.rt.spawn_blocking(move || {
            let result = background::load(&request);
            bridge.send(UiMsg::BackgroundLoaded {
                request: Box::new(request),
                result,
            });
        });
    }

    pub(super) fn on_background_loaded(
        &mut self,
        request: &background::Request,
        result: Result<egui::ColorImage, String>,
    ) {
        let waiting = self.pending_theme.as_mut().and_then(|p| p.picture.as_mut());
        if let Some(picture) = waiting.filter(|p| p.request == *request) {
            picture.loaded = Some(result);
            return;
        }
        if self.window_background.as_ref() != Some(request) {
            return;
        }
        match result {
            Ok(image) => background::set(&self.bridge.ctx, Some(image)),
            Err(e) => self.warn((crate::i18n::t().settings.background_failed)(&e)),
        }
    }

    /// Whether the pending theme can show at once: its picture, asked for here, is loaded, not
    /// needed, or slower than anyone should wait for (a download).
    pub(super) fn pending_theme_ready(&mut self) -> bool {
        const LONGEST_WAIT: Duration = Duration::from_secs(6);
        let Some(pending) = &self.pending_theme else {
            return false;
        };
        let request = self.background_request(&pending.config);
        let Some(request) = request.filter(|r| self.window_background.as_ref() != Some(r)) else {
            return true;
        };
        match &pending.picture {
            Some(p) if p.request == request => {
                p.loaded.is_some() || p.asked.elapsed() > LONGEST_WAIT
            }
            _ => {
                self.load_background(request.clone());
                if let Some(pending) = &mut self.pending_theme {
                    pending.picture = Some(PendingPicture {
                        request,
                        asked: Instant::now(),
                        loaded: None,
                    });
                }
                false
            }
        }
    }

    /// Applies the pending theme together with its picture. One still loading fades in later.
    pub(super) fn apply_pending_theme(&mut self, ctx: &egui::Context) {
        let Some(PendingTheme {
            config, picture, ..
        }) = self.pending_theme.take()
        else {
            return;
        };
        let wanted = self.background_request(&config);
        let picture = picture
            .filter(|p| wanted.as_ref() == Some(&p.request) && self.window_background != wanted);
        let Some(picture) = picture else {
            self.apply_config(ctx, config);
            return;
        };
        // Already loaded or on its way: applying the config must not ask for it again.
        self.window_background = Some(picture.request);
        self.apply_config(ctx, config);
        match picture.loaded {
            Some(Ok(image)) => background::set_at_once(ctx, image),
            Some(Err(e)) => {
                background::set(ctx, None);
                self.warn((crate::i18n::t().settings.background_failed)(&e));
            }
            None => background::set(ctx, None),
        }
    }

    /// Switches to the `mode` preset and records it in `settings.json` off the UI thread.
    pub fn set_theme_mode(&mut self, mode: theme::Mode) {
        let old_disk = self.disk_config.theme_mode;
        let next = {
            let latest = self
                .pending_theme
                .as_ref()
                .map_or(&self.config, |p| &p.config);
            (latest.theme_mode != mode).then(|| Config {
                theme_mode: mode,
                ..latest.clone()
            })
        };
        self.disk_config.theme_mode = mode;
        let stripped = self.strip_ai_patch_key("theme_mode");
        if let Some(next) = next {
            self.change_config(next);
        }
        if old_disk == mode && !stripped {
            return;
        }
        let Some(path) = self.config_watch.as_ref().map(|w| w.path().to_path_buf()) else {
            return;
        };
        let bridge = self.bridge.clone();
        self.rt.spawn_blocking(move || {
            if let Err(e) = config::save_theme_mode(&path, mode) {
                bridge.send(UiMsg::Warn((crate::i18n::t().app.theme_not_saved)(
                    &e.to_string(),
                )));
            }
        });
    }

    /// Steps the text size for a zoom shortcut; at the end of the range it does nothing.
    pub fn zoom_font(&mut self, zoom: config::FontZoom) {
        let size = zoom.apply(self.latest_config().font_size);
        if size != self.latest_config().font_size {
            self.set_font_size(size);
        }
    }

    /// Applies the text `size` and records it in `settings.json` off the UI thread, changing only
    /// the `font_size` key.
    pub fn set_font_size(&mut self, size: f32) {
        let old_disk = self.disk_config.font_size;
        let next = {
            let latest = self.latest_config();
            (latest.font_size != size).then(|| Config {
                font_size: size,
                ..latest.clone()
            })
        };
        self.disk_config.font_size = size;
        let stripped = self.strip_ai_patch_key("font_size");
        if let Some(next) = next {
            self.change_config(next);
        }
        if old_disk == size && !stripped {
            return;
        }
        let Some(path) = self.config_watch.as_ref().map(|w| w.path().to_path_buf()) else {
            return;
        };
        let bridge = self.bridge.clone();
        let saver = self.font_size_saver.clone();
        saver.request(size);
        self.rt.spawn_blocking(move || {
            if let Err(e) = saver.save(&path) {
                bridge.send(UiMsg::Warn((crate::i18n::t().app.font_size_not_saved)(&e)));
            }
        });
    }

    /// Switches the interface to `language` (`None` follows the system) and records it in
    /// `settings.json` off the UI thread.
    pub fn set_language(&mut self, language: Option<crate::i18n::Locale>) {
        let old_disk = self.disk_config.language;
        let next = {
            let latest = self
                .pending_theme
                .as_ref()
                .map_or(&self.config, |p| &p.config);
            (latest.language != language).then(|| Config {
                language,
                ..latest.clone()
            })
        };
        self.disk_config.language = language;
        let stripped = self.strip_ai_patch_key("language");
        if let Some(next) = next {
            self.change_config(next);
        }
        if old_disk == language && !stripped {
            return;
        }
        let Some(path) = self.config_watch.as_ref().map(|w| w.path().to_path_buf()) else {
            return;
        };
        let bridge = self.bridge.clone();
        self.rt.spawn_blocking(move || {
            if let Err(e) = config::save_language(&path, language) {
                bridge.send(UiMsg::Warn((crate::i18n::t().settings.language_not_saved)(
                    &e,
                )));
            }
        });
    }

    /// The `settings.json` being watched, if any (none in tests).
    pub fn settings_path(&self) -> Option<std::path::PathBuf> {
        self.config_watch.as_ref().map(|w| w.path().to_path_buf())
    }

    /// The settings in effect, including a theme change still being shown.
    pub(crate) fn latest_config(&self) -> &Config {
        self.pending_theme
            .as_ref()
            .map_or(&self.config, |p| &p.config)
    }

    /// The `<data folder>/worktrees` folder the Settings row measures and cleans.
    pub(crate) fn worktrees_path(&self) -> PathBuf {
        self.memory_dir
            .parent()
            .unwrap_or(Path::new("."))
            .join("worktrees")
    }

    /// Counts the bytes under `<data>/worktrees` off the UI thread, one count at a time.
    pub(crate) fn refresh_worktrees_size(&mut self) {
        if self.worktrees_size_running {
            self.worktrees_size_pending = true;
            return;
        }
        self.worktrees_size_running = true;
        self.worktrees_size_gen += 1;
        let generation = self.worktrees_size_gen;
        let dir = self.worktrees_path();
        let bridge = self.bridge.clone();
        self.rt.spawn_blocking(move || {
            let bytes = xade_runtime::worktree::size(&dir);
            bridge.send(UiMsg::WorktreesSize { generation, bytes });
        });
    }

    pub(crate) fn on_worktrees_size(&mut self, generation: u64, bytes: u64) {
        if generation != self.worktrees_size_gen {
            return;
        }
        self.worktrees_size_running = false;
        if self.settings_modal.is_some() {
            self.worktrees_size = Some(bytes);
            if std::mem::take(&mut self.worktrees_size_pending) {
                self.refresh_worktrees_size();
            }
        } else {
            self.worktrees_size_pending = false;
        }
    }

    /// Opens the Settings window on the settings in effect; one already open keeps its edits.
    /// With active AI Settings patches or a request/save running, focuses the AI panel instead.
    pub fn open_settings(&mut self) {
        let focus_panel = self.ai_settings.as_ref().is_some_and(|state| {
            state.has_active_patches() || state.in_flight.is_some() || state.saving
        });
        if focus_panel {
            if let Some(state) = self.ai_settings.as_mut() {
                state.focus_panel = true;
            }
            return;
        }
        if self.settings_modal.is_some() {
            return;
        }
        let latest = self
            .pending_theme
            .as_ref()
            .map_or(&self.config, |p| &p.config);
        let state = settings_modal::State::from_config(latest);
        let sounds = state.system_sounds();
        self.rt
            .spawn_blocking(move || sounds.get_or_init(crate::sound::files::names).len());
        self.settings_modal = Some(state);
        self.worktrees_cleaned = None;
        self.refresh_worktrees_size();
    }

    /// Starts archive cleanup of the worktrees of `target`'s members, loading a closed chat's
    /// members from the store first.
    pub(crate) fn archive_worktree_sessions(&mut self, target: xade_store::CardTarget) {
        match target {
            xade_store::CardTarget::Session(id) => {
                if let Some(vm) = self.sessions.get(&id) {
                    if vm.session.worktree_path.is_some() {
                        self.start_archive_worktree_sweep(vec![id]);
                    }
                } else {
                    let reader = self.reader.clone();
                    let bridge = self.bridge.clone();
                    self.rt.spawn(async move {
                        if let Ok((session, _)) = reader.load_session(id).await {
                            if session.worktree_path.is_some() {
                                bridge.send(UiMsg::ArchiveWorktreeSessions(vec![id]));
                            }
                        }
                    });
                }
            }
            xade_store::CardTarget::Multi(mid) => {
                if let Some(vm) = self.multi_sessions.get(&mid) {
                    let ids: Vec<SessionId> = vm
                        .member_ids
                        .iter()
                        .copied()
                        .filter(|sid| {
                            self.sessions
                                .get(sid)
                                .is_some_and(|m| m.session.worktree_path.is_some())
                        })
                        .collect();
                    if !ids.is_empty() {
                        self.start_archive_worktree_sweep(ids);
                    }
                } else {
                    let reader = self.reader.clone();
                    let bridge = self.bridge.clone();
                    self.rt.spawn(async move {
                        if let Ok(loaded) = reader.load_multi_session(mid).await {
                            let ids: Vec<SessionId> = loaded
                                .members
                                .into_iter()
                                .filter_map(|(m, _)| m.worktree_path.is_some().then_some(m.id))
                                .collect();
                            if !ids.is_empty() {
                                bridge.send(UiMsg::ArchiveWorktreeSessions(ids));
                            }
                        }
                    });
                }
            }
        }
    }

    /// Sends `RemoveWorktree` for each member and collects what stayed for one note.
    pub(crate) fn start_archive_worktree_sweep(&mut self, sessions: Vec<SessionId>) {
        if sessions.is_empty() {
            return;
        }
        let sweep = self.archive_sweep.get_or_insert_with(|| ArchiveSweep {
            pending: HashSet::new(),
            kept: Vec::new(),
        });
        for session_id in sessions {
            if sweep.pending.insert(session_id) {
                let _ = self.cmd_tx.send(ManagerCmd::RemoveWorktree { session_id });
            }
        }
    }

    /// Applies the config the Settings window saved and writes it to `settings.json` off the UI
    /// thread; the file watcher then finds nothing new to apply.
    pub fn save_settings(&mut self, next: Config) {
        self.note_disk_config(next.clone());
        self.change_config(next.clone());
        self.send_team_settings();
        let Some(path) = self.settings_path() else {
            return;
        };
        let bridge = self.bridge.clone();
        self.rt.spawn_blocking(move || {
            if let Err(e) = config::save_config(&path, &next) {
                bridge.send(UiMsg::Warn((crate::i18n::t().settings.sm_save_failed)(&e)));
            }
        });
    }

    /// Opens a prompt file as the Settings window shows it (relative to the data folder unless
    /// absolute) in Xade's editor.
    pub fn open_prompt_file(&mut self, typed: &str) {
        let Some(dir) = self
            .settings_path()
            .and_then(|p| p.parent().map(Path::to_path_buf))
        else {
            return;
        };
        self.open_path(settings_modal::prompt_path(&dir, typed));
    }

    /// Opens `settings.json` in Xade Code's own editor, focusing the window when it is already open.
    pub fn open_settings_json(&mut self) {
        if let Some(path) = self.config_watch.as_ref().map(|w| w.path().to_path_buf()) {
            self.open_path(path);
        }
    }
}

/// What writing a backup needs, so a dialog's task and `export_backup_to` share it.
struct ExportJob {
    writer: WriterHandle,
    reader: StoreReader,
    bridge: Bridge,
    paths: backup::BackupPaths,
}

impl ExportJob {
    async fn run(self, target: PathBuf) {
        let result = backup::export_to_path(&self.writer, &self.reader, &self.paths, &target)
            .await
            .map(|summary| (target, summary));
        self.bridge.send(UiMsg::BackupExported(result));
    }
}

/// Reads and checks the backup at `path` off the UI thread, then hands it to the confirm modal.
async fn validate_backup(rt: Handle, bridge: Bridge, path: PathBuf) {
    let result = rt
        .spawn_blocking(move || backup::read_and_validate(&path))
        .await
        .unwrap_or_else(|e| Err((crate::i18n::t().app.backup_check_stopped)(&e.to_string())));
    bridge.send(UiMsg::BackupValidated(result));
}
