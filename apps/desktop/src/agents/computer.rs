//! Computer Use in the app: the controller, the stop shortcut and the dialog behind the
//! composer's pill. Everything that touches the driver runs off the UI thread.

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use egui::RichText;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use xade_computer::{ComputerController, ControlMode, Preflight, Settings};
use xade_core::{ComputerMcpSpec, ProviderId, SessionId, SessionStatus};
use xade_runtime::ManagerCmd;

use crate::app::{App, Bridge, UiMsg};
use crate::settings::theme;
use crate::ui::icons;

/// Width of one column; the dialog is two of them plus the gap.
const COLUMN_WIDTH: f32 = 340.0;
const COLUMN_GAP: f32 = 20.0;
/// Width of the dialog's content.
const WIDTH: f32 = COLUMN_WIDTH * 2.0 + COLUMN_GAP;
const STRIP_SIZE: [f32; 2] = [460.0, 40.0];
/// Longest session title in the strip, so the app and mode after it stay in view.
const STRIP_TITLE: usize = 18;
/// Distance of the Stop strip from the top of the screen.
const STRIP_TOP: f32 = 36.0;
/// Shown before the download starts.
const DOWNLOAD_MB: u32 = if cfg!(target_os = "macos") { 66 } else { 31 };
/// The system asks for the driver's permissions, and the dialog lists them.
const HAS_PERMISSIONS: bool = cfg!(target_os = "macos");
const REQUEST: &str = "computer_use_request";
const DOCS_URL: &str = "https://github.com/juliomatcom/xade-code/blob/main/docs/computer-use.md";

/// The emergency stop, as the keyboard shows it.
pub(crate) fn stop_chord() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌃⌥⇧K"
    } else {
        "Ctrl+Alt+Shift+K"
    }
}

/// A click on a session's pill, taken by the next frame.
pub(crate) fn request_open(ctx: &egui::Context, session: SessionId) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique(REQUEST), session));
}

fn take_request(ctx: &egui::Context) -> Option<SessionId> {
    ctx.data_mut(|d| d.remove_temp::<SessionId>(egui::Id::unique(REQUEST)))
}

/// Results of the background work.
pub enum ComputerMsg {
    Preflight(Result<Preflight, String>),
    Progress(u64, u64),
    Installed(Result<(), String>),
    Enabled(SessionId, Result<ComputerMcpSpec, String>),
    /// The stop shortcut took control back from this session.
    Stopped(SessionId),
}

struct Download {
    cancel: Arc<AtomicBool>,
    done: u64,
    total: u64,
}

struct Dialog {
    session: SessionId,
    settings: Settings,
    /// `None` while checking.
    ready: Option<Result<Preflight, String>>,
    download: Option<Download>,
    enabling: bool,
    error: Option<String>,
}

pub(crate) struct Computer {
    pub controller: ComputerController,
    dialog: Option<Dialog>,
    /// Sessions whose provider process has, or is getting, the tool.
    attached: HashSet<SessionId>,
    /// Registered with the first enable; kept for the rest of the run.
    hotkey: Option<GlobalHotKeyManager>,
    shortcut: bool,
}

impl Computer {
    /// Starts nothing.
    pub fn new(data_dir: &Path) -> Self {
        Self::with(ComputerController::new(data_dir), true)
    }

    /// Over `controller`; `shortcut` registers the system-wide stop (tests must not).
    pub fn with(controller: ComputerController, shortcut: bool) -> Self {
        Computer {
            controller,
            dialog: None,
            attached: HashSet::new(),
            hotkey: None,
            shortcut,
        }
    }

    /// The session closed.
    pub fn forget(&mut self, session: SessionId) {
        self.controller.forget(session);
        self.attached.remove(&session);
        if self.dialog.as_ref().is_some_and(|d| d.session == session) {
            self.dialog = None;
        }
    }

    fn register_stop(&mut self, bridge: Bridge) -> Result<(), String> {
        if self.hotkey.is_some() || !self.shortcut {
            return Ok(());
        }
        let manager = GlobalHotKeyManager::new().map_err(|e| e.to_string())?;
        let key = HotKey::new(
            Some(Modifiers::CONTROL | Modifiers::ALT | Modifiers::SHIFT),
            Code::KeyK,
        );
        manager.register(key).map_err(|e| e.to_string())?;
        let controller = self.controller.clone();
        // Control is taken back right here, whether or not a frame is coming.
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            if event.id == key.id() && event.state == HotKeyState::Pressed {
                if let Some(session) = controller.stop() {
                    bridge.send(UiMsg::Computer(ComputerMsg::Stopped(session)));
                }
            }
        }));
        self.hotkey = Some(manager);
        Ok(())
    }
}

impl App {
    /// The Stop strip follows the controller, which changes off the UI thread.
    pub(crate) fn watch_computer(&self, ctx: &egui::Context) {
        let ctx = ctx.clone();
        self.computer
            .controller
            .on_change(move || ctx.request_repaint());
    }

    /// Opens the dialog a pill asked for.
    pub(crate) fn poll_computer(&mut self, ctx: &egui::Context) {
        let Some(session) = take_request(ctx) else {
            return;
        };
        let Some(vm) = self.sessions.get(&session) else {
            return;
        };
        let settings = self
            .computer
            .controller
            .settings(session)
            .unwrap_or(Settings {
                mode: ControlMode::Background,
                // Local models have no vision yet.
                allow_screenshots: vm.session.provider_id != ProviderId::Local,
            });
        self.computer.dialog = Some(Dialog {
            session,
            settings,
            ready: None,
            download: None,
            enabling: false,
            error: None,
        });
        self.check_computer();
    }

    /// Input meant for Xade Code (an approval, the Stop button) is not the user taking over.
    pub(crate) fn note_computer_input(&self, ctx: &egui::Context) {
        let used = ctx.input(|i| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Key { .. }
                        | egui::Event::Text(_)
                        | egui::Event::PointerMoved(_)
                        | egui::Event::PointerButton { .. }
                        | egui::Event::MouseWheel { .. }
                )
            })
        });
        if used {
            self.computer.controller.expect_input();
        }
    }

    fn check_computer(&mut self) {
        if let Some(dialog) = &mut self.computer.dialog {
            dialog.ready = None;
        }
        let (controller, bridge) = (self.computer.controller.clone(), self.bridge.clone());
        self.rt.spawn_blocking(move || {
            let result = controller.preflight().map_err(|e| e.to_string());
            bridge.send(UiMsg::Computer(ComputerMsg::Preflight(result)));
        });
    }

    fn download_driver(&mut self) {
        let Some(dialog) = &mut self.computer.dialog else {
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        dialog.error = None;
        dialog.download = Some(Download {
            cancel: cancel.clone(),
            done: 0,
            total: 0,
        });
        let (controller, bridge) = (self.computer.controller.clone(), self.bridge.clone());
        self.rt.spawn_blocking(move || {
            let mut percent = 0;
            let result = controller.install(
                &mut |done, total| {
                    // One message per percent, not per chunk.
                    let now = done * 100 / total.max(1);
                    if now != percent {
                        percent = now;
                        bridge.send(UiMsg::Computer(ComputerMsg::Progress(done, total)));
                    }
                },
                &cancel,
            );
            // A cancelled download is already gone from the dialog.
            if !cancel.load(Ordering::Relaxed) {
                let result = result.map_err(|e| e.to_string());
                bridge.send(UiMsg::Computer(ComputerMsg::Installed(result)));
            }
        });
    }

    fn enable_computer(&mut self) {
        let Some(dialog) = &mut self.computer.dialog else {
            return;
        };
        let (session, settings) = (dialog.session, dialog.settings);
        // Already on: the new choices apply to the next call.
        if self.computer.controller.settings(session).is_some() {
            self.computer.controller.update(session, settings);
            self.computer.dialog = None;
            return;
        }
        dialog.enabling = true;
        dialog.error = None;
        let (controller, bridge) = (self.computer.controller.clone(), self.bridge.clone());
        self.rt.spawn_blocking(move || {
            let result = controller
                .enable(session, settings)
                .map_err(|e| e.to_string());
            bridge.send(UiMsg::Computer(ComputerMsg::Enabled(session, result)));
        });
    }

    fn disable_computer(&mut self, session: SessionId) {
        self.computer.controller.disable(session);
        self.computer.dialog = None;
        if let Some(vm) = self.sessions.get_mut(&session) {
            vm.computer_on = false;
            vm.computer_waits = false;
        }
        let _ = self.cmd_tx.send(ManagerCmd::SetComputerUse {
            session_id: session,
            spec: None,
        });
    }

    fn computer_enabled(&mut self, session: SessionId, spec: ComputerMcpSpec) {
        let Some(vm) = self.sessions.get_mut(&session) else {
            // Closed while the driver started.
            self.computer.forget(session);
            return;
        };
        let running = matches!(
            vm.status,
            SessionStatus::Streaming | SessionStatus::NeedsApproval
        );
        vm.computer_on = true;
        // A process that already has the tool takes it back at once.
        vm.computer_waits = running && !self.computer.attached.contains(&session);
        self.computer.attached.insert(session);
        let _ = self.cmd_tx.send(ManagerCmd::SetComputerUse {
            session_id: session,
            spec: Some(spec),
        });
        if self
            .computer
            .dialog
            .as_ref()
            .is_some_and(|d| d.session == session)
        {
            self.computer.dialog = None;
        }
        if let Err(e) = self.computer.register_stop(self.bridge.clone()) {
            self.warn((crate::i18n::t().agents.computer_hotkey_failed)(&e));
        }
    }

    pub(crate) fn on_computer_msg(&mut self, msg: ComputerMsg) {
        match msg {
            ComputerMsg::Preflight(result) => {
                if let Some(dialog) = &mut self.computer.dialog {
                    dialog.ready = Some(result);
                }
            }
            ComputerMsg::Progress(done, total) => {
                if let Some(download) = self.dialog_download() {
                    download.done = done;
                    download.total = total;
                }
            }
            ComputerMsg::Installed(result) => {
                let Some(dialog) = &mut self.computer.dialog else {
                    return;
                };
                dialog.download = None;
                dialog.error = result.err();
                self.check_computer();
            }
            ComputerMsg::Enabled(session, Ok(spec)) => self.computer_enabled(session, spec),
            ComputerMsg::Enabled(session, Err(e)) => match &mut self.computer.dialog {
                Some(dialog) if dialog.session == session => {
                    dialog.enabling = false;
                    dialog.error = Some(e);
                }
                _ => self.warn(e),
            },
            ComputerMsg::Stopped(session) => {
                let _ = self.cmd_tx.send(ManagerCmd::Interrupt {
                    session_id: session,
                });
            }
        }
    }

    fn cancel_download(&mut self) {
        let download = self
            .computer
            .dialog
            .as_mut()
            .and_then(|d| d.download.take());
        if let Some(download) = download {
            download.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn dialog_download(&mut self) -> Option<&mut Download> {
        self.computer.dialog.as_mut()?.download.as_mut()
    }
}

/// `text` cut to `max` characters, with an ellipsis.
fn short(text: &str, max: usize) -> std::borrow::Cow<'_, str> {
    if text.chars().count() <= max {
        return text.into();
    }
    let mut cut: String = text.chars().take(max - 1).collect();
    cut.truncate(cut.trim_end().len());
    cut.push('…');
    cut.into()
}

/// The always-on-top strip with a Stop button, shown while a session drives the computer.
pub(crate) fn stop_strip(app: &mut App, ctx: &egui::Context) {
    let Some(activity) = app.computer.controller.activity() else {
        return;
    };
    let t = &crate::i18n::t().agents;
    let title = app
        .sessions
        .get(&activity.session)
        .map(|vm| vm.session.title.as_str())
        .filter(|title| !title.is_empty())
        .unwrap_or(t.computer_untitled);
    let mode = match activity.mode {
        ControlMode::Background => t.computer_strip_background,
        ControlMode::Foreground => t.computer_strip_foreground,
    };
    let target = activity.app.as_deref().unwrap_or(t.computer_strip_no_app);
    let line = (t.computer_strip)(&short(title, STRIP_TITLE), target, mode);
    let mut builder = egui::ViewportBuilder::default()
        .with_title(t.computer_title)
        .with_inner_size(STRIP_SIZE)
        .with_decorations(false)
        .with_resizable(false)
        .with_taskbar(false)
        // Appearing must not take the keyboard from the app being controlled.
        .with_active(false)
        .with_always_on_top();
    if let Some(screen) = ctx.input(|i| i.viewport().monitor_size) {
        builder = builder.with_position([(screen.x - STRIP_SIZE[0]) / 2.0, STRIP_TOP]);
    }
    let id = egui::ViewportId::from_hash_of("computer_stop_strip");
    let stop = ctx.show_viewport_immediate(id, builder, |ui, _class| {
        let mut stop = false;
        egui::Frame::new()
            .fill(theme::warn_bg())
            .stroke(egui::Stroke::new(1.0, theme::warn()))
            .corner_radius(egui::CornerRadius::same(theme::CARD_RADIUS))
            .inner_margin(8.0)
            .show(ui, |ui| {
                // Fills the strip; fixed, so it is the same where viewports are embedded.
                ui.set_width(STRIP_SIZE[0] - 18.0);
                ui.set_height(STRIP_SIZE[1] - 18.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let label = (t.computer_stop)(stop_chord());
                        stop = ui.add(crate::ui::controls::stop_button(label)).clicked();
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let text = RichText::new(line.as_str()).color(theme::text());
                            ui.add(egui::Label::new(text).truncate());
                        });
                    });
                });
            });
        stop
    });
    if stop {
        if let Some(session) = app.computer.controller.stop() {
            app.on_computer_msg(ComputerMsg::Stopped(session));
        }
    }
}

/// What the buttons asked for.
enum Asked {
    Download,
    CancelDownload,
    OpenSettings,
    Recheck,
    Enable,
    Disable,
    Close,
}

/// Draws the dialog when it is open.
pub(crate) fn show(app: &mut App, ctx: &egui::Context) {
    let Some(dialog) = app.computer.dialog.as_mut() else {
        return;
    };
    let session = dialog.session;
    let Some((auto, provider, model)) = app.sessions.get(&session).map(|vm| {
        (
            vm.session.auto_mode,
            vm.session.provider_id,
            vm.session.model_id.as_str(),
        )
    }) else {
        app.computer.dialog = None;
        return;
    };
    let active = app.computer.controller.settings(session).is_some();
    let mut asked = None;
    let response = crate::ui::modal(ctx, egui::Id::unique("computer_use")).show(ctx, |ui| {
        ui.set_width(WIDTH);
        body(ui, dialog, auto, provider, model, active, &mut asked);
    });
    if asked.is_none() && response.should_close() {
        asked = Some(Asked::Close);
    }
    match asked {
        None => {}
        Some(Asked::Download) => app.download_driver(),
        Some(Asked::CancelDownload) => app.cancel_download(),
        Some(Asked::OpenSettings) => {
            let (controller, bridge) = (app.computer.controller.clone(), app.bridge.clone());
            app.rt.spawn_blocking(move || {
                if let Err(e) = controller.request_permissions() {
                    bridge.send(UiMsg::Warn(e.to_string()));
                }
            });
        }
        Some(Asked::Recheck) => app.check_computer(),
        Some(Asked::Enable) => app.enable_computer(),
        Some(Asked::Disable) => app.disable_computer(session),
        Some(Asked::Close) => {
            app.cancel_download();
            app.computer.dialog = None;
        }
    }
}

fn muted(text: impl Into<String>) -> RichText {
    RichText::new(text).small().color(theme::text_muted())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModelSafety {
    Good,
    Medium,
    Low,
}

fn model_safety(provider: ProviderId, model: &str) -> ModelSafety {
    match provider {
        ProviderId::Claude | ProviderId::Codex | ProviderId::Copilot => ModelSafety::Good,
        ProviderId::OpenCode => {
            let lower = model.to_ascii_lowercase();
            let frontier = ["claude", "anthropic/", "openai/", "gpt-", "gemini-"]
                .iter()
                .any(|k| lower.contains(k));
            if frontier {
                ModelSafety::Good
            } else {
                ModelSafety::Medium
            }
        }
        ProviderId::Antigravity | ProviderId::Grok => ModelSafety::Medium,
        ProviderId::Local => ModelSafety::Low,
    }
}

fn body(
    ui: &mut egui::Ui,
    dialog: &mut Dialog,
    auto: bool,
    provider: ProviderId,
    model: &str,
    active: bool,
    asked: &mut Option<Asked>,
) {
    let t = &crate::i18n::t().agents;
    if crate::ui::modal_header(
        ui,
        theme::title(icons::with(icons::COMPUTER, t.computer_title), 20.0),
    ) {
        *asked = Some(Asked::Close);
    }
    ui.add_space(6.0);
    ui.separator();
    ui.add_space(8.0);
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(COLUMN_WIDTH);
            ui.label(t.computer_intro);
            ui.label(muted(t.computer_when_to_use));
            ui.add_space(10.0);

            let (badge_label, badge_color, safety_hint) = match model_safety(provider, model) {
                ModelSafety::Good => (
                    t.computer_safety_good,
                    theme::ok(),
                    t.computer_safety_good_hint,
                ),
                ModelSafety::Medium => (
                    t.computer_safety_medium,
                    theme::warn(),
                    t.computer_safety_medium_hint,
                ),
                ModelSafety::Low => (
                    t.computer_safety_low,
                    theme::danger(),
                    t.computer_safety_low_hint,
                ),
            };
            ui.horizontal(|ui| {
                ui.label(t.computer_safety_label);
                crate::ui::controls::badge(ui, badge_label, badge_color);
                if !model.is_empty() {
                    ui.label(muted(model));
                }
            });
            ui.label(muted(safety_hint));
            ui.add_space(4.0);
            if auto {
                ui.label(
                    RichText::new(t.computer_auto_on)
                        .small()
                        .color(theme::warn()),
                );
            } else {
                ui.label(muted(t.computer_auto_off));
            }
            ui.add_space(12.0);

            egui::Frame::new()
                .stroke(egui::Stroke::new(1.0, theme::border()))
                .corner_radius(egui::CornerRadius::same(theme::CARD_RADIUS))
                .inner_margin(12.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    readiness(ui, dialog, asked);
                });
            ui.add_space(14.0);
            egui::Frame::new()
                .fill(theme::warn_bg())
                .stroke(egui::Stroke::new(1.0, theme::warn()))
                .corner_radius(egui::CornerRadius::same(theme::CARD_RADIUS))
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(icons::with(
                            icons::WARNING,
                            &(t.computer_stop_hint)(stop_chord()),
                        ))
                        .small()
                        .color(theme::warn()),
                    );
                });
        });
        ui.add_space(COLUMN_GAP);
        ui.vertical(|ui| {
            ui.set_width(COLUMN_WIDTH);
            ui.label(theme::title(t.computer_mode, 14.0));
            ui.add_space(4.0);
            for (mode, label, hint) in [
                (
                    ControlMode::Background,
                    t.computer_background,
                    t.computer_background_hint,
                ),
                (
                    ControlMode::Foreground,
                    t.computer_foreground,
                    if cfg!(target_os = "macos") {
                        t.computer_foreground_hint
                    } else {
                        t.computer_foreground_hint_other
                    },
                ),
            ] {
                ui.radio_value(&mut dialog.settings.mode, mode, label);
                ui.label(muted(hint));
                ui.add_space(4.0);
            }
            ui.add_space(8.0);

            ui.label(theme::title(t.computer_vision_heading, 14.0));
            ui.add_space(4.0);
            crate::ui::controls::checkbox(
                ui,
                &mut dialog.settings.allow_screenshots,
                t.computer_screenshots,
            );
            ui.label(muted(t.computer_screenshots_hint));
            ui.add_space(12.0);

            ui.label(muted(t.computer_privacy));
        });
    });
    if let Some(error) = &dialog.error {
        ui.add_space(6.0);
        ui.colored_label(theme::danger(), error);
    }
    ui.add_space(14.0);

    let ready = matches!(
        dialog.ready,
        Some(Ok(Preflight::Ready {
            accessibility: true,
            screen_recording: true,
        }))
    );
    crate::ui::modal_actions(ui, |ui| {
        let label = if dialog.enabling {
            t.computer_enabling
        } else {
            t.computer_enable
        };
        let enable = crate::ui::controls::primary_button(label);
        // Changing the choices of an active session needs no new check.
        if ui
            .add_enabled((ready || active) && !dialog.enabling, enable)
            .clicked()
        {
            *asked = Some(Asked::Enable);
        }
        if active {
            if ui.button(t.computer_disable).clicked() {
                *asked = Some(Asked::Disable);
            }
        } else if ui.button(t.computer_cancel).clicked() {
            *asked = Some(Asked::Close);
        }
    });
    ui.add_space(6.0);
    ui.separator();
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(muted((t.local_powered_by)("Cua \u{b7} cua-driver")));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let link = ui.hyperlink_to(RichText::new(t.computer_docs).small(), DOCS_URL);
            if let Some(tex) =
                crate::chat::conversation::company_symbol(ui.ctx(), ProviderId::Copilot)
            {
                let img = egui::Image::new((tex.id(), egui::vec2(13.0, 13.0)))
                    .tint(theme::text_muted())
                    .sense(egui::Sense::click());
                if ui.add(img).on_hover_text(DOCS_URL).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(DOCS_URL));
                }
            }
            let _ = link;
        });
    });
}

/// Height of a passed check, kept free while it runs so the buttons below do not move.
fn ready_height(ui: &egui::Ui) -> f32 {
    let t = &crate::i18n::t().agents;
    let mut lines = vec![(t.computer_ready)(xade_computer::VERSION)];
    if HAS_PERMISSIONS {
        lines.push(t.computer_permissions.to_string());
        for name in [t.computer_accessibility, t.computer_screen_recording] {
            lines.push(format!("{name}: {}", t.computer_granted));
        }
    }
    let gaps = ui.spacing().item_spacing.y * (lines.len() - 1) as f32;
    let text: f32 = lines
        .into_iter()
        .map(|line| {
            egui::WidgetText::from(line)
                .into_galley(ui, None, ui.available_width(), egui::FontSelection::Default)
                .size()
                .y
        })
        .sum();
    // The row with the spinner is the taller one where there is a single line.
    (text + gaps).max(ui.spacing().interact_size.y)
}

/// The driver and, on macOS, its permissions.
fn readiness(ui: &mut egui::Ui, dialog: &Dialog, asked: &mut Option<Asked>) {
    let t = &crate::i18n::t().agents;
    if let Some(download) = &dialog.download {
        let fraction = download.done as f32 / download.total.max(1) as f32;
        ui.add(
            egui::ProgressBar::new(fraction)
                .show_percentage()
                .corner_radius(egui::CornerRadius::ZERO),
        );
        if ui.button(t.computer_cancel_download).clicked() {
            *asked = Some(Asked::CancelDownload);
        }
        return;
    }
    match &dialog.ready {
        None => {
            ui.set_min_height(ready_height(ui));
            ui.horizontal(|ui| {
                crate::ui::spinner(ui, 14.0);
                ui.label(t.computer_checking);
            });
        }
        Some(Err(e)) => {
            ui.colored_label(theme::danger(), e);
            if ui.button(t.computer_recheck).clicked() {
                *asked = Some(Asked::Recheck);
            }
        }
        Some(Ok(Preflight::Wayland)) => {
            ui.colored_label(theme::warn(), t.computer_wayland);
        }
        Some(Ok(Preflight::NeedsDriver)) => {
            ui.label((t.computer_driver_missing)(
                xade_computer::VERSION,
                DOWNLOAD_MB,
            ));
            if ui.button(t.computer_download).clicked() {
                *asked = Some(Asked::Download);
            }
        }
        Some(Ok(Preflight::Ready {
            accessibility,
            screen_recording,
        })) => {
            ui.set_min_height(ready_height(ui));
            ui.colored_label(theme::ok(), (t.computer_ready)(xade_computer::VERSION));
            if !HAS_PERMISSIONS {
                return;
            }
            ui.label(t.computer_permissions);
            for (name, granted) in [
                (t.computer_accessibility, *accessibility),
                (t.computer_screen_recording, *screen_recording),
            ] {
                let (state, color) = if granted {
                    (t.computer_granted, theme::ok())
                } else {
                    (t.computer_not_granted, theme::warn())
                };
                ui.colored_label(color, format!("{name}: {state}"));
            }
            if !(*accessibility && *screen_recording) {
                ui.horizontal(|ui| {
                    if ui.button(t.computer_open_settings).clicked() {
                        *asked = Some(Asked::OpenSettings);
                    }
                    if ui.button(t.computer_recheck).clicked() {
                        *asked = Some(Asked::Recheck);
                    }
                });
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_long_title_is_cut_for_the_strip() {
        assert_eq!(short("Fix it", 18), "Fix it");
        assert_eq!(
            short("Post the v0.22.0 release note to the team", 18),
            "Post the v0.22.0…"
        );
    }

    /// Draws the dialog and returns every text on it.
    fn texts(app: &mut App, ctx: &egui::Context) -> Vec<String> {
        placed_texts(app, ctx).into_iter().map(|(s, _)| s).collect()
    }

    /// Like `texts`, each with its position.
    fn placed_texts(app: &mut App, ctx: &egui::Context) -> Vec<(String, egui::Pos2)> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 800.0),
            )),
            ..Default::default()
        };
        let mut found = Vec::new();
        // A modal measures itself first, and is centered by the size it had a frame ago.
        for _ in 0..3 {
            let mut out = ctx.run_ui(input.clone(), |ui| show(app, ui.ctx()));
            // No renderer takes the font texture here.
            out.textures_delta.clear();
            found = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.pos)),
                    _ => None,
                })
                .collect();
        }
        found
    }

    #[test]
    fn the_dialog_follows_the_preflight_and_the_sessions_auto_mode() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("xade-cu-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
        let vm = crate::chat::composer::test_support::vm(String::new());
        let session = vm.session.id;
        app.sessions.insert(session, vm);

        request_open(&ctx, session);
        app.poll_computer(&ctx);
        let t = &crate::i18n::EN.agents;
        let shown = texts(&mut app, &ctx);
        let title = icons::with(icons::COMPUTER, t.computer_title);
        assert!(shown.iter().any(|s| s == &title), "{shown:?}");
        let powered = (t.local_powered_by)("Cua \u{b7} cua-driver");
        assert!(shown.iter().any(|s| s == &powered), "{shown:?}");
        assert!(shown.iter().any(|s| s == t.computer_checking));
        assert!(shown.iter().any(|s| s == t.computer_auto_off));

        // A passed check does not move the buttons away from a click.
        let button = |app: &mut App| {
            let placed = placed_texts(app, &ctx);
            placed
                .iter()
                .find(|(s, _)| s == t.computer_enable)
                .unwrap()
                .1
        };
        let before = button(&mut app);
        app.on_computer_msg(ComputerMsg::Preflight(Ok(Preflight::Ready {
            accessibility: true,
            screen_recording: true,
        })));
        assert_eq!(before, button(&mut app));

        app.on_computer_msg(ComputerMsg::Preflight(Ok(Preflight::NeedsDriver)));
        let shown = texts(&mut app, &ctx);
        assert!(shown.iter().any(|s| s == t.computer_download), "{shown:?}");

        app.on_computer_msg(ComputerMsg::Preflight(Ok(Preflight::Wayland)));
        assert!(texts(&mut app, &ctx)
            .iter()
            .any(|s| s == t.computer_wayland));

        // Closing the session closes its dialog.
        app.computer.forget(session);
        assert!(texts(&mut app, &ctx).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_safety_classifies_providers_and_models() {
        assert_eq!(
            model_safety(ProviderId::Claude, "claude-sonnet-4-5"),
            ModelSafety::Good
        );
        assert_eq!(model_safety(ProviderId::Codex, "gpt-5"), ModelSafety::Good);
        assert_eq!(
            model_safety(ProviderId::Copilot, "claude-sonnet-4.5"),
            ModelSafety::Good
        );
        assert_eq!(
            model_safety(ProviderId::OpenCode, "anthropic/claude-sonnet-4-5"),
            ModelSafety::Good
        );
        assert_eq!(
            model_safety(ProviderId::OpenCode, "deepseek/deepseek-chat"),
            ModelSafety::Medium
        );
        assert_eq!(
            model_safety(ProviderId::Local, "unsloth/Qwen3-32B:Q4_K_M"),
            ModelSafety::Low
        );
    }
}
