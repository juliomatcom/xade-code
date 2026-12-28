//! The host state and operations of Configure with AI: the on-disk config baseline, the patch
//! stack, live visual preview, Undo/Revert, Save and the Ask task.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value};
use tokio::sync::{mpsc::UnboundedSender, oneshot, watch};
use xade_core::{Effort, ProviderId};
use xade_runtime::ManagerCmd;

use super::App;
use crate::app::dialogs::review::initial_choice;
use crate::app::msg::UiMsg;
use crate::settings::ai::{self, AiReply, ChangeDiff, FeatureRequest, TurnSummary};
use crate::settings::background;
use crate::settings::config::{self, config_json, defaults_schema, Config};

/// One turn in the AI Settings transcript.
pub(crate) struct AiSettingsEntry {
    pub request: String,
    pub note: String,
    pub patch: Map<String, Value>,
    pub diffs: Vec<ChangeDiff>,
    pub feature_request: Option<FeatureRequest>,
    pub undone: bool,
    pub expanded: bool,
}

impl AiSettingsEntry {
    pub(crate) fn new(request: String, reply: &AiReply, diffs: Vec<ChangeDiff>) -> Self {
        Self {
            request,
            note: reply.note.clone(),
            patch: reply.changes.clone(),
            diffs,
            feature_request: reply.feature_request.clone(),
            undone: false,
            expanded: false,
        }
    }

    pub(crate) fn is_active(&self) -> bool {
        !self.undone && !self.patch.is_empty()
    }
}

/// What kind of failure the panel is showing, so model reply errors can read as one sentence
/// while the full detail stays in a hover and in the retry prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AiSettingsErrorKind {
    Plain,
    Reply,
    Contrast,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AiSettingsError {
    pub kind: AiSettingsErrorKind,
    pub detail: String,
}

impl AiSettingsError {
    pub(crate) fn plain(detail: impl Into<String>) -> Self {
        Self {
            kind: AiSettingsErrorKind::Plain,
            detail: detail.into(),
        }
    }

    pub(crate) fn reply(detail: impl Into<String>) -> Self {
        Self {
            kind: AiSettingsErrorKind::Reply,
            detail: detail.into(),
        }
    }

    pub(crate) fn contrast(detail: impl Into<String>) -> Self {
        Self {
            kind: AiSettingsErrorKind::Contrast,
            detail: detail.into(),
        }
    }
}

/// One in-flight ask, tagged with the epoch of the panel turn that started it.
pub(crate) struct AiSettingsJob {
    pub epoch: u64,
    pub request: String,
    pub retried: bool,
    pub abort: tokio::task::AbortHandle,
}

impl AiSettingsJob {
    pub(crate) fn abort(&self) {
        self.abort.abort();
    }
}

/// The Configure with AI panel state while it is open; dropping it drops `temp_dir`.
pub(crate) struct AiSettingsState {
    pub provider: ProviderId,
    pub model_id: String,
    pub effort: Effort,
    pub temp_dir: Option<tempfile::TempDir>,
    pub searches: Arc<Mutex<background::Searches>>,
    pub input: String,
    pub focus_input: bool,
    pub focus_panel: bool,
    pub entries: Vec<AiSettingsEntry>,
    pub in_flight: Option<AiSettingsJob>,
    pub error: Option<AiSettingsError>,
    pub saved_note: bool,
    pub saving: bool,
    /// Set when a transcript entry, request or error arrives; the panel scrolls to it once.
    pub scroll_to_end: bool,
}

impl AiSettingsState {
    pub(crate) fn new(provider: ProviderId, model_id: String, effort: Effort) -> Self {
        Self {
            provider,
            model_id,
            effort,
            temp_dir: None,
            searches: Arc::default(),
            input: String::new(),
            focus_input: false,
            focus_panel: false,
            entries: Vec::new(),
            in_flight: None,
            error: None,
            saved_note: false,
            saving: false,
            scroll_to_end: false,
        }
    }

    pub(crate) fn has_active_patches(&self) -> bool {
        self.entries.iter().any(AiSettingsEntry::is_active)
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct AiSettingsPref {
    provider: ProviderId,
    model_id: String,
    effort: Effort,
}

/// Reads `ai_settings_prefs.json`; a missing or invalid file is `None`.
pub(crate) fn load_ai_settings_prefs(path: &Path) -> Option<(ProviderId, String, Effort)> {
    let text = std::fs::read_to_string(path).ok()?;
    let pref: AiSettingsPref = serde_json::from_str(&text).ok()?;
    Some((pref.provider, pref.model_id, pref.effort))
}

/// Writes `ai_settings_prefs.json` whole, through a temp file.
pub(crate) fn save_ai_settings_prefs(
    path: &Path,
    provider: ProviderId,
    model_id: &str,
    effort: Effort,
) -> std::io::Result<()> {
    let pref = AiSettingsPref {
        provider,
        model_id: model_id.to_string(),
        effort,
    };
    let text = serde_json::to_string_pretty(&pref).map_err(std::io::Error::other)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

async fn ask_once(
    cmd_tx: &UnboundedSender<ManagerCmd>,
    provider: ProviderId,
    model_id: &str,
    effort: Effort,
    cwd: PathBuf,
    prompt: String,
) -> Result<String, String> {
    let t = &crate::i18n::t().windows;
    let (reply, answer) = oneshot::channel();
    let (_keep_open, cancel) = watch::channel(false);
    cmd_tx
        .send(ManagerCmd::AskReadOnly {
            provider,
            model_id: Some(model_id.to_string()),
            effort: Some(effort),
            cwd,
            prompt,
            cancel,
            reply,
        })
        .map_err(|_| t.pr_ai_shutdown.to_string())?;
    answer
        .await
        .map_err(|_| crate::i18n::t().settings.ai_request_stopped.to_string())?
        .map(|out| out.text)
}

fn restore_request_input(state: &mut AiSettingsState, request: String) {
    if state.input.trim().is_empty() {
        state.input = request;
        state.focus_input = true;
    }
}

impl App {
    /// The file beside `settings.json` that remembers the panel's provider, model and effort.
    pub(crate) fn ai_settings_prefs_path(&self) -> PathBuf {
        self.review_prefs_path
            .with_file_name("ai_settings_prefs.json")
    }

    /// Opens the Configure with AI panel on the remembered choice, else `fallback`'s provider
    /// and choice, else the first available provider's default. Closes Settings unless its draft
    /// has unsaved edits.
    pub(crate) fn open_ai_settings(
        &mut self,
        fallback: Option<(ProviderId, String, Effort)>,
    ) -> bool {
        if self.ai_settings.is_some() {
            if let Some(state) = self.ai_settings.as_mut() {
                state.focus_input = true;
                state.focus_panel = true;
            }
            return true;
        }
        if self
            .settings_modal
            .as_ref()
            .is_some_and(|state| state.has_unsaved_changes())
        {
            return false;
        }
        if let Some(mut state) = self.settings_modal.take() {
            state.leave_voice(self);
        }
        let saved = load_ai_settings_prefs(&self.ai_settings_prefs_path());
        let available: Vec<ProviderId> = self
            .visible_providers()
            .into_iter()
            .filter(|id| self.available(*id))
            .collect();
        let saved_ok = saved.filter(|(provider, model, effort)| {
            available.contains(provider)
                && self.provider(*provider).is_some_and(|p| {
                    let models = p.models();
                    let fallback_levels = p.effort_levels();
                    let (picked_model, picked_effort) = initial_choice(
                        &models,
                        &fallback_levels,
                        p.default_model(),
                        Some(&(model.clone(), *effort)),
                    );
                    picked_model == *model && picked_effort == *effort
                })
        });
        let (provider, choice) = if let Some((provider, model, effort)) = saved_ok {
            (provider, Some((model, effort)))
        } else if let Some((provider, model, effort)) =
            fallback.filter(|(provider, _, _)| available.contains(provider))
        {
            (provider, Some((model, effort)))
        } else if let Some(provider) = available.first().copied() {
            (provider, None)
        } else {
            self.warn(crate::i18n::t().app.warn_no_provider);
            return false;
        };
        let Some(p) = self.provider(provider).cloned() else {
            self.warn(crate::i18n::t().app.warn_no_provider);
            return false;
        };
        let (model_id, effort) = initial_choice(
            &p.models(),
            &p.effort_levels(),
            p.default_model(),
            choice.as_ref(),
        );
        let mut state = AiSettingsState::new(provider, model_id, effort);
        state.focus_input = true;
        state.focus_panel = true;
        self.ai_settings = Some(state);
        true
    }

    /// Handles `/config [request]`: opens or focuses the panel, auto-sends when idle and valid,
    /// otherwise fills or appends to the input.
    pub(crate) fn handle_config_command(
        &mut self,
        request: Option<&str>,
        fallback: Option<(ProviderId, String, Effort)>,
    ) {
        let Some(text) = request.map(str::trim).filter(|text| !text.is_empty()) else {
            if self.open_ai_settings(fallback) {
                if let Some(state) = self.ai_settings.as_mut() {
                    state.focus_input = true;
                    state.focus_panel = true;
                }
            }
            return;
        };
        if !self.open_ai_settings(fallback) {
            return;
        }
        if let Some(state) = self.ai_settings.as_mut() {
            state.focus_panel = true;
        }
        let idle = self
            .ai_settings
            .as_ref()
            .is_some_and(|state| state.in_flight.is_none() && !state.saving);
        let input_empty = self
            .ai_settings
            .as_ref()
            .is_some_and(|state| state.input.trim().is_empty());
        if idle
            && input_empty
            && self.disk_config_error.is_none()
            && self.start_ai_settings_request(text.to_string())
        {
            return;
        }
        if let Some(state) = self.ai_settings.as_mut() {
            if state.input.trim().is_empty() {
                state.input = text.to_string();
            } else {
                if !state.input.ends_with('\n') {
                    state.input.push('\n');
                }
                state.input.push_str(text);
            }
            state.focus_input = true;
        }
    }

    /// Saves the panel's provider, model and effort for next time.
    pub(crate) fn remember_ai_settings_choice(&self) {
        let Some(state) = self.ai_settings.as_ref() else {
            return;
        };
        let path = self.ai_settings_prefs_path();
        let (provider, model_id, effort) = (state.provider, state.model_id.clone(), state.effort);
        self.rt.spawn_blocking(move || {
            if let Err(e) = save_ai_settings_prefs(&path, provider, &model_id, effort) {
                tracing::warn!(error = %e, "could not save ai_settings_prefs.json");
            }
        });
    }

    /// The base config for AI Settings: `disk_config` plus every active patch, in order.
    pub(super) fn ai_base(&self) -> Result<(Config, String), String> {
        let base = Value::Object(config_json(&self.disk_config)).to_string();
        let patches: Vec<&Map<String, Value>> = self
            .ai_settings
            .as_ref()
            .map(|state| {
                state
                    .entries
                    .iter()
                    .filter(|entry| entry.is_active())
                    .map(|entry| &entry.patch)
                    .collect()
            })
            .unwrap_or_default();
        let (cfg, value) = ai::apply_and_validate(&base, &patches)?;
        Ok((cfg, value.to_string()))
    }

    /// Starts a request from the panel input or `/config`.
    pub(super) fn start_ai_settings_request(&mut self, request: String) -> bool {
        let request = request.trim().to_string();
        if request.is_empty() || self.disk_config_error.is_some() {
            return false;
        }
        let Some(state) = self.ai_settings.as_ref() else {
            return false;
        };
        if state.saving || state.in_flight.is_some() {
            return false;
        }
        self.ai_settings_epoch = self.ai_settings_epoch.wrapping_add(1);
        let epoch = self.ai_settings_epoch;
        if let Some(state) = self.ai_settings.as_mut() {
            state.error = None;
            state.saved_note = false;
            state.focus_panel = true;
        }
        if !self.spawn_ai_settings_request(epoch, request, false, None) {
            return false;
        }
        if let Some(state) = self.ai_settings.as_mut() {
            state.input.clear();
        }
        true
    }

    fn spawn_ai_settings_request(
        &mut self,
        epoch: u64,
        request: String,
        retried: bool,
        retry_error: Option<&str>,
    ) -> bool {
        let Some(state) = self.ai_settings.as_ref() else {
            return false;
        };
        let (provider, model_id, effort) = (state.provider, state.model_id.clone(), state.effort);
        let history: Vec<TurnSummary> = state
            .entries
            .iter()
            .map(|entry| TurnSummary {
                request: entry.request.clone(),
                note: entry.note.clone(),
                undone: entry.undone,
            })
            .collect();
        let (_, base_json) = match self.ai_base() {
            Ok(base) => base,
            Err(error) => {
                if let Some(state) = self.ai_settings.as_mut() {
                    state.error = Some(AiSettingsError::plain(error));
                    state.in_flight = None;
                    state.scroll_to_end = true;
                }
                return false;
            }
        };
        let defaults = Value::Object(defaults_schema()).to_string();
        let current_mode = self.latest_config().theme_mode;
        let prompt = ai::build_prompt(
            &base_json,
            &defaults,
            current_mode,
            crate::ui::effects::current().as_ref(),
            &history,
            &request,
            retry_error,
        );
        let cwd = {
            let Some(state) = self.ai_settings.as_mut() else {
                return false;
            };
            if state.temp_dir.is_none() {
                match tempfile::TempDir::new() {
                    Ok(dir) => state.temp_dir = Some(dir),
                    Err(e) => {
                        state.error = Some(AiSettingsError::plain((crate::i18n::t()
                            .settings
                            .ai_temp_dir_failed)(
                            &e.to_string()
                        )));
                        state.in_flight = None;
                        state.scroll_to_end = true;
                        return false;
                    }
                }
            }
            state.temp_dir.as_ref().map(|d| d.path().to_path_buf())
        };
        let Some(cwd) = cwd else {
            return false;
        };
        let searches = self
            .ai_settings
            .as_ref()
            .map(|state| Arc::clone(&state.searches))
            .unwrap_or_default();
        let data_dir = self.review_prefs_path.parent().map(Path::to_path_buf);
        let cmd_tx = self.cmd_tx.clone();
        let bridge = self.bridge.clone();
        let handle = self.rt.spawn(async move {
            let mut result = ask_once(&cmd_tx, provider, &model_id, effort, cwd, prompt).await;
            if let (Ok(raw), Some(dir)) = (&result, data_dir) {
                let raw = raw.clone();
                // An effect or picture the reply asks for is fetched or saved before the preview.
                result = tokio::task::spawn_blocking(move || {
                    let raw = ai::resolve_effects(raw, &dir, retried);
                    background::resolve_reply(raw, &dir, &searches)
                })
                .await
                .map_err(|e| e.to_string());
            }
            bridge.send(UiMsg::AiSettingsResult { epoch, result });
        });
        if let Some(state) = self.ai_settings.as_mut() {
            state.in_flight = Some(AiSettingsJob {
                epoch,
                request,
                retried,
                abort: handle.abort_handle(),
            });
            state.scroll_to_end = true;
        }
        true
    }

    /// Aborts a running ask; its queued answer is then dropped as stale.
    pub(super) fn stop_ai_settings(&mut self) {
        if let Some(state) = self.ai_settings.as_mut() {
            if let Some(job) = state.in_flight.take() {
                job.abort();
                restore_request_input(state, job.request);
            }
            state.error = None;
        }
    }

    /// Validates a raw reply, pushing the entry and previewing; failures go to one retry.
    pub(super) fn on_ai_settings_result(&mut self, epoch: u64, result: Result<String, String>) {
        let Some((request, retried)) = self
            .ai_settings
            .as_ref()
            .and_then(|state| state.in_flight.as_ref())
            .filter(|job| job.epoch == epoch)
            .map(|job| (job.request.clone(), job.retried))
        else {
            return;
        };
        if self.disk_config_error.is_some() {
            if let Some(state) = self.ai_settings.as_mut() {
                state.in_flight = None;
                state.error = None;
                restore_request_input(state, request);
            }
            return;
        }
        let raw = match result {
            Ok(raw) => raw,
            Err(error) => {
                if let Some(state) = self.ai_settings.as_mut() {
                    state.in_flight = None;
                    state.error = Some(AiSettingsError::plain(error));
                    state.scroll_to_end = true;
                    restore_request_input(state, request);
                }
                return;
            }
        };
        match self.process_ai_reply(&request, &raw) {
            Ok(entry) => {
                if let Some(state) = self.ai_settings.as_mut() {
                    state.in_flight = None;
                    state.error = None;
                    state.entries.push(entry);
                    state.scroll_to_end = true;
                }
                self.preview_ai_settings();
            }
            Err(error) => {
                if !retried {
                    if self.spawn_ai_settings_request(
                        epoch,
                        request.clone(),
                        true,
                        Some(&error.detail),
                    ) {
                        return;
                    }
                    if let Some(state) = self.ai_settings.as_mut() {
                        restore_request_input(state, request);
                    }
                    return;
                }
                if let Some(state) = self.ai_settings.as_mut() {
                    state.in_flight = None;
                    state.error = Some(error);
                    state.scroll_to_end = true;
                    restore_request_input(state, request);
                }
            }
        }
    }

    fn process_ai_reply(
        &self,
        request: &str,
        raw: &str,
    ) -> Result<AiSettingsEntry, AiSettingsError> {
        let mut reply = ai::parse_reply(raw).map_err(AiSettingsError::reply)?;
        let (mut base_cfg, base_json) = self.ai_base().map_err(AiSettingsError::plain)?;
        let custom = ai::into_custom(&mut reply.changes, &base_cfg);
        let (after_cfg, _) = ai::apply_and_validate(&base_json, &[&reply.changes])
            .map_err(AiSettingsError::reply)?;
        let asked = custom.as_ref().map_or(&reply.changes, |c| &c.asked);
        ai::check_contrast(&after_cfg, asked).map_err(AiSettingsError::contrast)?;
        // Listed against what the user sees now, not against an older custom theme.
        if let Some(custom) = custom {
            base_cfg.theme_custom = custom.base;
        }
        let diffs = ai::diff_configs(&base_cfg, &after_cfg);
        let mut entry = AiSettingsEntry::new(request.to_string(), &reply, diffs);
        if entry.diffs.is_empty() {
            entry.patch.clear();
        }
        Ok(entry)
    }

    /// Whether the AI Settings panel currently has any active patch to preview or save.
    pub(crate) fn has_active_patches(&self) -> bool {
        self.ai_settings
            .as_ref()
            .is_some_and(AiSettingsState::has_active_patches)
    }

    /// Applies the active visual patches on top of the on-disk config, without touching disk.
    pub(super) fn preview_ai_settings(&mut self) {
        let patches: Vec<Map<String, Value>> = {
            let Some(state) = self.ai_settings.as_ref() else {
                return;
            };
            state
                .entries
                .iter()
                .filter(|entry| entry.is_active())
                .map(|entry| ai::filter_visual_patch(&entry.patch))
                .filter(|patch| !patch.is_empty())
                .collect()
        };
        let base = Value::Object(config_json(&self.disk_config)).to_string();
        let refs: Vec<&Map<String, Value>> = patches.iter().collect();
        let (preview, _) = match ai::apply_and_validate(&base, &refs) {
            Ok(result) => result,
            Err(error) => {
                if let Some(state) = self.ai_settings.as_mut() {
                    state.error = Some(AiSettingsError::plain(error));
                    state.scroll_to_end = true;
                }
                return;
            }
        };
        self.change_config(preview);
    }

    /// Marks the last entry with an active patch undone and re-projects the visual preview.
    pub(super) fn undo_ai_settings(&mut self) {
        if self.ai_settings.as_ref().is_some_and(|state| state.saving) {
            return;
        }
        let Some(state) = self.ai_settings.as_mut() else {
            return;
        };
        let Some(entry) = state
            .entries
            .iter_mut()
            .rev()
            .find(|entry| entry.is_active())
        else {
            return;
        };
        entry.undone = true;
        state.saved_note = false;
        self.preview_ai_settings();
    }

    /// Clears the active patches and restores the on-disk config.
    pub(super) fn revert_ai_settings(&mut self) {
        if self.ai_settings.as_ref().is_some_and(|state| state.saving) {
            return;
        }
        if let Some(state) = self.ai_settings.as_mut() {
            for entry in &mut state.entries {
                if entry.is_active() {
                    entry.undone = true;
                }
            }
            state.saved_note = false;
            state.error = None;
        }
        let disk = self.disk_config.clone();
        self.change_config(disk);
    }

    /// Aborts an ask, reverts any active preview and closes the panel state (and its temp dir).
    pub(super) fn close_ai_settings(&mut self) {
        if self.ai_settings.as_ref().is_some_and(|state| state.saving) {
            return;
        }
        let had_active = self.has_active_patches();
        if let Some(state) = self.ai_settings.as_mut() {
            if let Some(job) = state.in_flight.take() {
                job.abort();
            }
        }
        if had_active {
            self.revert_ai_settings();
        }
        self.ai_settings = None;
    }

    /// Re-reads `settings.json`, applies all active patches in order, validates and writes it,
    /// then reports the result as `UiMsg::AiSettingsSaved`.
    pub(super) fn save_ai_settings(&mut self) {
        if self.disk_config_error.is_some() {
            return;
        }
        let Some(path) = self.settings_path() else {
            if let Some(state) = self.ai_settings.as_mut() {
                state.error = Some(AiSettingsError::plain(
                    crate::i18n::t()
                        .settings
                        .ai_settings_unavailable
                        .to_string(),
                ));
                state.scroll_to_end = true;
            }
            return;
        };
        let patches: Vec<Map<String, Value>> = {
            let Some(state) = self.ai_settings.as_ref() else {
                return;
            };
            if state.saving || state.in_flight.is_some() {
                return;
            }
            let patches: Vec<Map<String, Value>> = state
                .entries
                .iter()
                .filter(|entry| entry.is_active())
                .map(|entry| entry.patch.clone())
                .collect();
            if patches.is_empty() {
                return;
            }
            patches
        };
        if let Some(state) = self.ai_settings.as_mut() {
            state.saving = true;
            state.error = None;
            state.saved_note = false;
        }
        let bridge = self.bridge.clone();
        self.rt.spawn_blocking(move || {
            let result = (|| -> Result<Config, String> {
                let text = match std::fs::read_to_string(&path) {
                    Ok(text) => text,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => "{}".to_string(),
                    Err(e) => return Err(format!("cannot read settings ({e})")),
                };
                let refs: Vec<&Map<String, Value>> = patches.iter().collect();
                let (saved, _) = ai::apply_and_validate(&text, &refs)?;
                config::save_config(&path, &saved)?;
                Ok(saved)
            })();
            bridge.send(UiMsg::AiSettingsSaved(Box::new(result)));
        });
    }

    /// Applies the finished Save; failures keep every active patch intact.
    pub(super) fn on_ai_settings_saved(&mut self, result: Result<Config, String>) {
        let saved = match result {
            Ok(saved) => {
                let Some(state) = self.ai_settings.as_mut() else {
                    return;
                };
                state.saving = false;
                state.error = None;
                state.saved_note = true;
                state.scroll_to_end = true;
                for entry in &mut state.entries {
                    if entry.is_active() {
                        entry.patch.clear();
                    }
                }
                Some(saved)
            }
            Err(error) => {
                let Some(state) = self.ai_settings.as_mut() else {
                    return;
                };
                state.saving = false;
                state.error = Some(AiSettingsError::plain(error));
                state.saved_note = false;
                state.scroll_to_end = true;
                None
            }
        };
        if let Some(saved) = saved {
            self.disk_config = saved.clone();
            self.disk_config_error = None;
            self.change_config(saved);
            self.send_team_settings();
        }
    }

    /// Removes `key` from every active patch after an app-menu change already wrote it.
    /// Returns whether any active patch contained `key`.
    pub(super) fn strip_ai_patch_key(&mut self, key: &str) -> bool {
        let mut stripped = false;
        if let Some(state) = self.ai_settings.as_mut() {
            for entry in &mut state.entries {
                if entry.is_active() && entry.patch.remove(key).is_some() {
                    stripped = true;
                    entry.diffs.retain(|diff| diff.path != key);
                }
            }
        }
        stripped
    }

    /// Records a config written by the Settings window as the new on-disk baseline.
    pub(super) fn note_disk_config(&mut self, next: Config) {
        self.disk_config = next;
        self.disk_config_error = None;
    }
}
