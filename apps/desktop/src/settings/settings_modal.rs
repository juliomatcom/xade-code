//! The Settings window: every `settings.json` setting in one modal with a draft the user saves
//! or cancels, a search over all of them, and a rail of categories.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use egui::class::HasClasses as _;
use egui::RichText;

use crate::app::App;
use crate::settings::config::Config;
use crate::settings::keymap::{self, Group, Show, Title};
use crate::settings::theme::{self, Mode};
use crate::sound::Sound;
use crate::ui::{controls, icons};

mod draft;
mod items;
mod rows;
#[cfg(test)]
mod tests;

pub use draft::Draft;
pub use items::{Setting, Tab};

/// Width of the category rail.
const RAIL_WIDTH: f32 = 184.0;
/// Space between the rail and the rows.
const GAP: f32 = 14.0;

/// One shortcut the Shortcuts tab lists.
struct ShortcutRow {
    group: Group,
    name: &'static str,
    title: Title,
}

/// What the window asks of the app after a frame.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    None,
    Cancel,
    Save,
    OpenJson,
    Restore,
    OpenRemote,
    OpenAiSettings,
    /// A prompt file as typed (relative to the data folder unless absolute).
    OpenFile(String),
    PlaySound(Sound),
}

/// An open Settings window.
pub struct State {
    draft: Draft,
    /// The config the window opened on, to tell unsaved edits.
    baseline: Draft,
    /// The defaults the reset buttons and the "changed" marks compare with.
    defaults: Draft,
    search: String,
    tab: Tab,
    colors_mode: Mode,
    confirm_restore: bool,
    /// The tool the Local AI tab is about to add.
    new_tool: String,
    shortcuts: Vec<ShortcutRow>,
    /// The shell terminals start when `terminal_shell` is blank, looked up once on opening.
    default_shell: String,
    /// The sounds of this computer, once the search that began on opening is over.
    system_sounds: Arc<OnceLock<Vec<String>>>,
    focus_search: bool,
    /// Cmd+S while the window is open.
    save_requested: bool,
    /// Why the last Save did not go through, when no row says.
    save_error: Option<String>,
    /// The Voice setup is on screen this frame (set while its rows are drawn).
    voice_shown: bool,
    /// The Voice setup was looked at (engine, microphone) since it came on screen.
    voice_prepared: bool,
}

impl State {
    pub fn from_config(cfg: &Config) -> State {
        let km = keymap::Keymap::default();
        let shortcuts = keymap::GROUPS
            .iter()
            .flat_map(|g| {
                km.bindings()
                    .iter()
                    .filter(move |b| b.group == *g && b.show != Show::Hidden)
            })
            .filter_map(|b| {
                Some(ShortcutRow {
                    group: b.group,
                    name: b.name?,
                    title: b.title,
                })
            })
            .collect();
        State {
            draft: Draft::from_config(cfg),
            baseline: Draft::from_config(cfg),
            defaults: Draft::from_config(&Config::default()),
            search: String::new(),
            tab: Tab::General,
            colors_mode: cfg.theme_mode,
            confirm_restore: false,
            new_tool: String::new(),
            shortcuts,
            default_shell: crate::workspace::terminal::pty::resolved_shell(None),
            system_sounds: Arc::default(),
            focus_search: true,
            save_requested: false,
            save_error: None,
            voice_shown: false,
            voice_prepared: false,
        }
    }

    /// Where the search for the sounds of this computer puts them.
    pub(crate) fn system_sounds(&self) -> Arc<OnceLock<Vec<String>>> {
        self.system_sounds.clone()
    }

    /// Whether the Voice setup is on screen, so a microphone test may run.
    pub fn voice_prepared(&self) -> bool {
        self.voice_prepared
    }

    /// Whether the draft has edits not yet saved.
    pub fn has_unsaved_changes(&self) -> bool {
        self.draft.differs_from(&self.baseline)
    }

    /// Lets go of the microphone when the window closes.
    pub(crate) fn leave_voice(&mut self, app: &mut App) {
        if std::mem::take(&mut self.voice_prepared) {
            app.stop_mic_test();
        }
    }

    /// The search as matched: trimmed and lowercase; empty when not searching.
    fn query(&self) -> String {
        self.search.trim().to_lowercase()
    }

    pub fn draft(&self) -> &Draft {
        &self.draft
    }

    pub fn draft_mut(&mut self) -> &mut Draft {
        &mut self.draft
    }

    pub fn set_search(&mut self, text: &str) {
        self.search = text.to_string();
    }

    pub fn tab(&self) -> Tab {
        self.tab
    }

    pub fn set_tab(&mut self, tab: Tab) {
        self.tab = tab;
    }

    /// Asks the next frame to save, as Cmd+S does.
    pub fn request_save(&mut self) {
        self.save_requested = true;
    }

    /// Whether the category has a value that cannot be saved.
    fn tab_has_error(&self, tab: Tab) -> bool {
        let of = |id: &str| match id.split_once('.') {
            Some((block, _)) if block.starts_with("theme") => Tab::Colors,
            Some(("shortcuts", _)) => Tab::Shortcuts,
            _ => Setting::ALL
                .iter()
                .find(|s| s.key() == id)
                .map_or(Tab::General, |s| s.tab()),
        };
        self.draft.errors().keys().any(|id| of(id) == tab)
            || (tab == Tab::Shortcuts && self.draft.clash().is_some())
    }

    /// Validates the draft and returns the config to apply, or records why not.
    pub fn build(&mut self) -> Option<Config> {
        match self.draft.build() {
            Ok(cfg) => Some(cfg),
            Err(e) => {
                self.save_error = Some(e);
                None
            }
        }
    }
}

/// Draws the window while `app.settings_modal` is set.
pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(mut state) = app.settings_modal.take() else {
        return;
    };
    state.draft.recheck();
    state.voice_shown = false;
    let act = draw(app, &mut state, ctx);
    match act {
        Act::None => {
            // The setup is looked at when it comes on screen, and the microphone let go of
            // when it leaves.
            if state.voice_shown && !state.voice_prepared {
                app.prepare_voice_ui();
                state.voice_prepared = true;
            } else if !state.voice_shown {
                state.leave_voice(app);
            }
            app.settings_modal = Some(state);
        }
        Act::PlaySound(sound) => {
            app.play_sound(&sound);
            app.settings_modal = Some(state);
        }
        Act::Cancel => state.leave_voice(app),
        Act::Save => match state.build() {
            Some(cfg) => {
                state.leave_voice(app);
                app.save_settings(cfg);
            }
            None => app.settings_modal = Some(state),
        },
        Act::OpenJson => {
            state.leave_voice(app);
            app.open_settings_json();
        }
        Act::Restore => {
            state.leave_voice(app);
            app.restore_default_settings();
        }
        Act::OpenRemote => {
            state.leave_voice(app);
            app.remote.open = true;
        }
        Act::OpenAiSettings => {
            if state.has_unsaved_changes() {
                app.settings_modal = Some(state);
            } else {
                state.leave_voice(app);
                if !app.open_ai_settings(None) {
                    app.settings_modal = Some(state);
                }
            }
        }
        Act::OpenFile(file) => {
            state.leave_voice(app);
            app.open_prompt_file(&file);
        }
    }
}

fn draw(app: &mut App, state: &mut State, ctx: &egui::Context) -> Act {
    let screen = ctx.content_rect();
    let width = (screen.width() - 80.0).clamp(520.0, 880.0);
    let height = (screen.height() - 100.0).clamp(420.0, 700.0);
    let mut act = Act::None;
    let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let resp = crate::ui::modal(ctx, egui::Id::unique("settings_modal")).show(ctx, |ui| {
        ui.set_width(width);
        ui.set_max_width(width);
        header(ui, state, &mut act);
        ui.add_space(8.0);
        let footer = 40.0;
        let body = (height - 76.0 - footer).max(160.0);
        let pane = (width - RAIL_WIDTH - GAP).max(200.0);
        let down = egui::Layout::top_down(egui::Align::Min);
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(egui::vec2(RAIL_WIDTH, body), down, |ui| {
                rail(ui, state, body)
            });
            ui.add_space(GAP);
            ui.allocate_ui_with_layout(egui::vec2(pane, body), down, |ui| {
                ui.set_width(pane);
                ui.set_max_width(pane);
                egui::ScrollArea::vertical()
                    .id_salt("settings_rows")
                    .max_height(body)
                    .auto_shrink([false, false])
                    .show(ui, |ui| rows::content(ui, app, state, &mut act));
            });
        });
        ui.add_space(6.0);
        footer_bar(ui, state, &mut act);
    });
    if resp.should_close() && esc {
        // Esc first clears a search, then closes.
        if state.search.is_empty() {
            act = Act::Cancel;
        } else {
            state.search.clear();
        }
    }
    if std::mem::take(&mut state.save_requested) {
        act = Act::Save;
    }
    act
}

fn header(ui: &mut egui::Ui, state: &mut State, act: &mut Act) {
    let t = &crate::i18n::t().settings;
    if crate::ui::modal_header(ui, theme::title(t.sm_title, 18.0)) {
        *act = Act::Cancel;
    }
    ui.add_space(4.0);
    // The input comes first with an id of its own, so showing the clear button after the first
    // letter never moves it or takes its focus.
    ui.horizontal(|ui| {
        let search = ui.add(
            egui::TextEdit::singleline(&mut state.search)
                .id(egui::Id::unique("settings_search"))
                .hint_text(t.sm_search_hint)
                .desired_width((ui.available_width() - 40.0).clamp(120.0, 360.0)),
        );
        if std::mem::take(&mut state.focus_search) {
            search.request_focus();
        }
        let clear = ui
            .add_visible(!state.search.is_empty(), egui::Button::new(icons::CLOSE))
            .on_hover_text(t.sm_search_clear);
        if clear.clicked() && !state.search.is_empty() {
            state.search.clear();
            search.request_focus();
        }
    });
}

fn rail(ui: &mut egui::Ui, state: &mut State, height: f32) {
    let searching = !state.query().is_empty();
    egui::Frame::new()
        .fill(theme::bg_sidebar())
        .inner_margin(egui::Margin::same(6))
        .show(ui, |ui| {
            ui.set_min_height(height - 12.0);
            ui.set_width(RAIL_WIDTH - 12.0);
            for tab in Tab::ALL {
                let selected = state.tab == tab && !searching;
                let row = egui::Button::selectable(selected, icons::with(tab.icon(), tab.label()))
                    .truncate()
                    .min_size(egui::vec2(ui.available_width(), 0.0))
                    .with_class(theme::ROW_CLASS);
                let resp = ui.add(row);
                if state.tab_has_error(tab) {
                    let at = egui::pos2(resp.rect.right() - 10.0, resp.rect.center().y);
                    ui.painter()
                        .circle_filled(at, 3.0, theme::indicator_danger());
                    resp.clone()
                        .on_hover_text(crate::i18n::t().settings.sm_has_errors);
                }
                if resp.clicked() {
                    state.tab = tab;
                    state.search.clear();
                }
            }
        });
}

fn footer_bar(ui: &mut egui::Ui, state: &mut State, act: &mut Act) {
    let t = &crate::i18n::t().settings;
    ui.horizontal(|ui| {
        if state.confirm_restore {
            ui.label(RichText::new(t.sm_restore_confirm).color(theme::warn()));
            if ui.add(controls::primary_button(t.sm_confirm)).clicked() {
                *act = Act::Restore;
            }
            if ui.button(t.sm_cancel).clicked() {
                state.confirm_restore = false;
            }
            return;
        }
        if ui.button(t.sm_open_json).clicked() {
            *act = Act::OpenJson;
        }
        let configure = ui
            .add_enabled(
                !state.has_unsaved_changes(),
                egui::Button::new(icons::with(icons::WHATS_NEW, t.sm_configure_ai)),
            )
            .on_disabled_hover_text(t.sm_configure_ai_unsaved_tip);
        if configure.clicked() {
            *act = Act::OpenAiSettings;
        }
        if ui.button(t.sm_restore).clicked() {
            state.confirm_restore = true;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let valid = state.draft.is_valid();
            if ui
                .add_enabled(valid, controls::primary_button(t.sm_save))
                .clicked()
            {
                *act = Act::Save;
            }
            if ui.button(t.sm_cancel).clicked() {
                *act = Act::Cancel;
            }
            if !valid {
                ui.label(
                    RichText::new(t.sm_fix_errors)
                        .small()
                        .color(theme::danger()),
                );
            } else if let Some(e) = &state.save_error {
                ui.label(RichText::new(e).small().color(theme::danger()));
            }
        });
    });
}

/// The folder a relative prompt path is read from.
pub fn prompt_path(data_dir: &std::path::Path, typed: &str) -> PathBuf {
    data_dir.join(typed.trim())
}
