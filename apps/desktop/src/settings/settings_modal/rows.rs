//! The rows of the Settings window: the shared row layout, one control per setting, and the
//! Colors and Shortcuts tabs.

use egui::RichText;

use super::draft::{color_id, shortcut_id};
use super::items::{self, Setting, Tab, COLOR_GROUPS};
use super::{Act, State};
use crate::app::App;
use crate::i18n::Locale;
use crate::settings::config::{self, SendMode};
use crate::settings::theme::{self, Mode};
use crate::sound::Sound;
use crate::ui::{controls, icons};

/// The shell shown as the placeholder when the system's cannot be told.
const FALLBACK_SHELL: &str = if cfg!(windows) {
    "pwsh.exe"
} else {
    "/bin/zsh"
};

/// The side of the reset button's square, which is kept even while it is hidden so the
/// controls stay in line from row to row.
const RESET_SIZE: f32 = 24.0;

/// A flat ghost icon button that puts a setting back: nothing at rest but the muted glyph, a soft
/// fill on hover or press and an accent outline for keyboard focus. Hidden (but still taking
/// its room) while `visible` is false. True when clicked.
fn reset_button(ui: &mut egui::Ui, visible: bool) -> bool {
    let sense = if visible {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(egui::Vec2::splat(RESET_SIZE), sense);
    if !visible {
        return false;
    }
    let tip = crate::i18n::t().settings.sm_reset_tip;
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), tip));
    let active = resp.is_pointer_button_down_on() || resp.hovered() || resp.has_focus();
    if ui.is_rect_visible(rect) {
        let radius = egui::CornerRadius::same(theme::BUTTON_RADIUS);
        if active {
            let fill = if resp.is_pointer_button_down_on() {
                theme::bg_selected()
            } else {
                theme::bg_hover()
            };
            ui.painter().rect_filled(rect, radius, fill);
        }
        if resp.has_focus() {
            ui.painter().rect_stroke(
                rect,
                radius,
                egui::Stroke::new(1.0, theme::accent()),
                egui::StrokeKind::Inside,
            );
        }
        let color = if active {
            theme::text()
        } else {
            theme::text_muted()
        };
        controls::paint_centered_glyph(ui, rect, icons::RETRY, 13.0, color);
    }
    resp.on_hover_text(tip).clicked()
}

/// Where a row's text lies, and what it says.
struct Row<'a> {
    title: &'a str,
    key: &'a str,
    desc: &'a str,
    error: Option<&'a str>,
    /// Shows the reset button.
    changed: bool,
}

/// Draws a row: the title with its settings.json key and the description on the left, the
/// control on the right. True when its reset button was clicked.
fn row(ui: &mut egui::Ui, r: Row<'_>, control: impl FnOnce(&mut egui::Ui)) -> bool {
    let mut reset = false;
    let left = (ui.available_width() * 0.46).clamp(170.0, 340.0);
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(left, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(left);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(RichText::new(r.title).strong());
                    ui.label(
                        RichText::new(r.key)
                            .monospace()
                            .small()
                            .color(theme::text_muted()),
                    );
                });
                if !r.desc.is_empty() {
                    ui.label(RichText::new(r.desc).small().color(theme::text_muted()));
                }
            },
        );
        ui.add_space(12.0);
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                reset = reset_button(ui, r.changed);
                control(ui);
            });
            if let Some(e) = r.error {
                ui.label(RichText::new(e).small().color(theme::danger()));
            }
        });
    });
    ui.add_space(2.0);
    ui.separator();
    reset
}

/// The width a text input takes in the space left in the row.
fn field_width(ui: &egui::Ui) -> f32 {
    (ui.available_width() - 8.0).clamp(90.0, 300.0)
}

fn text_field(ui: &mut egui::Ui, text: &mut String, hint: &str, width: f32) -> egui::Response {
    ui.add(
        egui::TextEdit::singleline(text)
            .hint_text(hint)
            .desired_width(width),
    )
}

/// A heading above a group of rows.
fn heading(ui: &mut egui::Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(theme::title(text, 14.0));
    ui.add_space(2.0);
}

/// How many rows of `tab` the search keeps (all of them when `query` is empty).
fn count(state: &State, tab: Tab, query: &str) -> usize {
    let keep = |hit: bool| query.is_empty() || hit;
    match tab {
        Tab::Colors => {
            COLOR_GROUPS
                .iter()
                .flat_map(|(_, keys)| keys.iter())
                .filter(|k| keep(items::color_matches(k, query)))
                .count()
                + usize::from(keep(items::background_matches(query)))
                + usize::from(keep(items::effect_matches(query)))
                + usize::from(keep(items::containers_match(query)))
                + usize::from(keep(items::glow_matches(query)))
        }
        Tab::Shortcuts => state
            .shortcuts
            .iter()
            .filter(|r| keep(shortcut_matches(state, r, query)))
            .count(),
        _ => {
            Setting::ALL
                .iter()
                .filter(|s| s.tab() == tab && keep(items::setting_matches(**s, query)))
                .count()
                + usize::from(tab == Tab::General && keep(worktrees_match(query)))
        }
    }
}

fn worktrees_match(query: &str) -> bool {
    let t = &crate::i18n::t().settings;
    items::matches(query, &[t.sm_worktrees, t.sm_worktrees_desc, "worktrees"])
}

fn shortcut_matches(state: &State, r: &super::ShortcutRow, query: &str) -> bool {
    let keys = state.draft.text(&shortcut_id(r.name));
    items::matches(query, &[r.title.get(), r.name, keys])
}

/// The rows of the active category, or of every category with a match while searching.
pub(super) fn content(ui: &mut egui::Ui, app: &mut App, state: &mut State, act: &mut Act) {
    let query = state.query();
    if query.is_empty() {
        tab_rows(ui, app, state, state.tab, "", act);
        return;
    }
    let mut any = false;
    for tab in Tab::ALL {
        if count(state, tab, &query) == 0 {
            continue;
        }
        any = true;
        ui.add_space(8.0);
        ui.label(theme::title(tab.label(), 16.0));
        tab_rows(ui, app, state, tab, &query, act);
    }
    if !any {
        ui.add_space(12.0);
        ui.label(RichText::new(crate::i18n::t().settings.sm_no_results).color(theme::text_muted()));
    }
}

fn tab_rows(
    ui: &mut egui::Ui,
    app: &mut App,
    state: &mut State,
    tab: Tab,
    query: &str,
    act: &mut Act,
) {
    let t = &crate::i18n::t().settings;
    match tab {
        Tab::Colors => colors(ui, state, query),
        Tab::Shortcuts => shortcuts(ui, state, query),
        Tab::Voice => {
            // The model and language are picked in the setup itself, which saves them at once;
            // the draft follows so Save never puts the old ones back.
            crate::app::dialogs::voice::body(app, ui);
            let live = app.latest_config();
            state
                .draft
                .sync_voice(&live.voice_model, &live.voice_language);
            state.voice_shown = true;
            ui.add_space(12.0);
            setting(ui, state, Setting::VoiceCliPath, act);
        }
        _ => {
            let mut group = None;
            for s in Setting::ALL {
                if s.tab() == tab && (query.is_empty() || items::setting_matches(s, query)) {
                    // Once, over the first of its rows shown.
                    if s.group() != group {
                        group = s.group();
                        if let Some(title) = group {
                            heading(ui, title);
                        }
                    }
                    setting(ui, state, s, act);
                }
            }
            if tab == Tab::General {
                worktrees_row(ui, app, query);
            }
            let button = match tab {
                Tab::Remote => Some((t.sm_open_remote, Act::OpenRemote)),
                _ => None,
            };
            if let Some((label, ask)) = button {
                if ui.button(label).clicked() {
                    *act = ask;
                }
            }
        }
    }
}

/// The Worktrees maintenance row: cleanup button, disk size and the last kept-folder list.
fn worktrees_row(ui: &mut egui::Ui, app: &mut App, query: &str) {
    let t = &crate::i18n::t().settings;
    if !(query.is_empty() || worktrees_match(query)) {
        return;
    }
    let left = (ui.available_width() * 0.46).clamp(170.0, 340.0);
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(left, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(left);
                ui.label(RichText::new(t.sm_worktrees).strong());
                ui.label(
                    RichText::new(t.sm_worktrees_desc)
                        .small()
                        .color(theme::text_muted()),
                );
            },
        );
        ui.add_space(12.0);
        // Nothing to reset here: it only keeps the control under the other rows' controls.
        reset_button(ui, false);
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                let button = ui.add_enabled(
                    !app.worktrees_cleaning,
                    egui::Button::new(t.sm_worktrees_clean),
                );
                if button.clicked() && !app.worktrees_cleaning {
                    app.worktrees_cleaning = true;
                    let _ = app.cmd_tx.send(xade_runtime::ManagerCmd::CleanWorktrees);
                }
                let size = app
                    .worktrees_size
                    .map(|b| {
                        crate::chat::rich::blocks::format_bytes(b.min(usize::MAX as u64) as usize)
                    })
                    .unwrap_or_else(|| "\u{2026}".to_string());
                ui.label(RichText::new(size).small().color(theme::text_muted()));
            });
            if let Some((removed, kept)) = &app.worktrees_cleaned {
                if *removed == 0 && kept.is_empty() {
                    ui.label(
                        RichText::new(t.sm_worktrees_none)
                            .small()
                            .color(theme::text_muted()),
                    );
                } else {
                    let header = if kept.is_empty() {
                        (t.sm_worktrees_removed)(*removed)
                    } else {
                        (t.sm_worktrees_removed_kept)(*removed, kept.len())
                    };
                    ui.label(RichText::new(header).small().color(theme::text_muted()));
                    for (path, reason) in kept {
                        // The chat and the Builder tell it apart; the tooltip has the full path.
                        let names: Vec<_> = path.iter().rev().take(2).collect();
                        let short = names
                            .iter()
                            .rev()
                            .map(|name| name.to_string_lossy())
                            .collect::<Vec<_>>()
                            .join("/");
                        ui.horizontal(|ui| {
                            let link = ui
                                .add(
                                    egui::Label::new(
                                        RichText::new(short).small().color(theme::accent()),
                                    )
                                    .sense(egui::Sense::click()),
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text(path.display().to_string());
                            if link.clicked() {
                                crate::logging::open_dir(path);
                            }
                            ui.label(
                                RichText::new(format!("\u{00b7} {reason}"))
                                    .small()
                                    .color(theme::text_muted()),
                            );
                        });
                    }
                }
            }
        });
    });
    ui.add_space(2.0);
    ui.separator();
}

/// The 3D animations toggle: off and disabled when this window has no usable GPU for them,
/// without touching the saved setting.
pub(super) fn animations_3d_control(ui: &mut egui::Ui, on: &mut bool) {
    let t = &crate::i18n::t().settings;
    if crate::chat::vessel::gpu_available() {
        controls::checkbox(ui, on, t.sm_enabled);
        return;
    }
    let mut off = false;
    let response = ui
        .add_enabled_ui(false, |ui| controls::checkbox(ui, &mut off, t.sm_enabled))
        .inner
        .on_disabled_hover_text(t.sm_animations_3d_unavailable);
    let _ = response;
    ui.label(
        RichText::new(t.sm_animations_3d_unavailable)
            .small()
            .color(theme::text_muted()),
    );
}

/// The title/description/control row of setting `s`.
fn setting(ui: &mut egui::Ui, state: &mut State, s: Setting, act: &mut Act) {
    let t = &crate::i18n::t().settings;
    let State {
        draft,
        defaults,
        new_tool,
        default_shell,
        system_sounds,
        ..
    } = state;
    let key = s.key();
    let error = draft.error(key).map(str::to_owned);
    let changed = !draft.same(s, defaults);
    let reset = row(
        ui,
        Row {
            title: s.title(),
            key,
            desc: s.desc(),
            error: error.as_deref(),
            changed,
        },
        |ui| match s {
            Setting::Language => {
                let label = draft.cfg.language.map_or(t.language_auto, Locale::label);
                egui::ComboBox::from_id_salt("sm_language")
                    .selected_text(label)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut draft.cfg.language, None, t.language_auto);
                        for l in Locale::ALL {
                            ui.selectable_value(&mut draft.cfg.language, Some(l), l.label());
                        }
                    });
            }
            Setting::RestoreWindows => {
                controls::checkbox(ui, &mut draft.cfg.restore_windows, t.sm_enabled);
            }
            Setting::ShowFps => {
                controls::checkbox(ui, &mut draft.cfg.show_fps, t.sm_enabled);
            }
            Setting::FinishSound | Setting::AttentionSound => {
                let value = if s == Setting::FinishSound {
                    &mut draft.cfg.finish_sound
                } else {
                    &mut draft.cfg.attention_sound
                };
                let system = system_sounds.get().map_or(&[][..], Vec::as_slice);
                sound_control(ui, key, value, system, act);
            }
            Setting::SendOnEnter => {
                controls::checkbox(ui, &mut draft.cfg.send_on_enter, t.sm_enabled);
            }
            Setting::InputBreakAll => {
                controls::checkbox(ui, &mut draft.cfg.input_break_all, t.sm_enabled);
            }
            Setting::SharedMemory => {
                controls::checkbox(ui, &mut draft.cfg.shared_memory, t.sm_enabled);
            }
            Setting::ChecksByDefault => {
                controls::checkbox(ui, &mut draft.cfg.checks_by_default, t.sm_enabled);
            }
            Setting::Animations3d => {
                animations_3d_control(ui, &mut draft.cfg.animations_3d);
            }
            Setting::WordWrap => {
                controls::checkbox(ui, &mut draft.cfg.word_wrap, t.sm_enabled);
            }
            Setting::ShowWhitespace => {
                controls::checkbox(ui, &mut draft.cfg.show_whitespace, t.sm_enabled);
            }
            Setting::InsertSpaces => {
                controls::checkbox(ui, &mut draft.cfg.insert_spaces, t.sm_enabled);
            }
            Setting::FormatMarkdownOnSave => {
                controls::checkbox(ui, &mut draft.cfg.format_markdown_on_save, t.sm_enabled);
            }
            Setting::PortMapping => {
                controls::checkbox(ui, &mut draft.cfg.remote_port_mapping, t.sm_enabled);
            }
            Setting::ThemeMode => {
                egui::ComboBox::from_id_salt("sm_theme_mode")
                    .selected_text(draft.cfg.theme_mode.label())
                    .show_ui(ui, |ui| {
                        for m in Mode::ALL {
                            ui.selectable_value(&mut draft.cfg.theme_mode, m, m.label());
                        }
                    });
            }
            Setting::SendWhileRunning => {
                send_mode_toggle(ui, &mut draft.cfg.send_while_running, t);
            }
            Setting::TeamSendWhileRunning => {
                send_mode_toggle(ui, &mut draft.cfg.team_send_while_running, t);
            }
            Setting::FontSize => {
                ui.spacing_mut().slider_width = 150.0;
                ui.add(
                    egui::Slider::new(&mut draft.cfg.font_size, 9.0..=28.0)
                        .step_by(0.5)
                        .fixed_decimals(1),
                );
            }
            Setting::TerminalTransparency => {
                ui.spacing_mut().slider_width = 150.0;
                let range = 0..=config::MAX_TERMINAL_TRANSPARENCY;
                ui.add(egui::Slider::new(&mut draft.cfg.terminal_transparency, range).suffix("%"));
            }
            Setting::TerminalShell => {
                ui.vertical(|ui| {
                    let w = field_width(ui);
                    let shell = default_shell.as_str();
                    let hint = if shell.is_empty() {
                        FALLBACK_SHELL
                    } else {
                        shell
                    };
                    text_field(ui, draft.text_mut(key), hint, w);
                    let typed = draft.text(key).trim();
                    let active = if typed.is_empty() {
                        shell.to_string()
                    } else {
                        xade_core::proc::expand_home(typed).display().to_string()
                    };
                    ui.label(
                        RichText::new((t.sm_terminal_shell_using)(&active))
                            .small()
                            .color(theme::text_muted()),
                    );
                });
            }
            Setting::FontFamily | Setting::CodeFontFamily => {
                let w = field_width(ui);
                text_field(ui, draft.text_mut(key), t.sm_blank_default, w);
            }
            Setting::MaxBroadcastHops => {
                text_field(ui, draft.text_mut(key), t.sm_blank_off, 110.0);
            }
            Setting::TabSize | Setting::UdpPort => {
                text_field(ui, draft.text_mut(key), "", 90.0);
            }
            Setting::WorkerUrl => {
                let w = field_width(ui);
                text_field(ui, draft.text_mut(key), t.sm_blank_off, w);
            }
            Setting::VoiceCliPath => {
                let w = field_width(ui);
                text_field(ui, draft.text_mut(key), t.sm_blank_auto, w);
            }
            Setting::ForkHandoffPrompt | Setting::ForkResumePrompt | Setting::DiffReviewPrompt => {
                ui.vertical(|ui| prompt_file(ui, draft, key, act));
            }
            // Drawn by the Voice setup, not as rows.
            Setting::VoiceModel | Setting::VoiceLanguage => {}
            Setting::DisabledTools => {
                ui.vertical(|ui| {
                    disabled_tools(ui, &mut draft.cfg.local_ai_disabled_tools, new_tool)
                });
            }
        },
    );
    if reset {
        draft.reset(s, defaults);
    }
}

/// The Queue / Steer buttons of a send-mode setting.
fn send_mode_toggle(ui: &mut egui::Ui, value: &mut SendMode, t: &crate::i18n::settings::Strings) {
    for (mode, label) in [(SendMode::Queue, t.sm_queue), (SendMode::Steer, t.sm_steer)] {
        if controls::toggle(ui, *value == mode, label).clicked() {
            *value = mode;
        }
    }
}

/// The list of sounds, the app's own and those of this computer (`system`), and the bell that
/// plays the chosen one; choosing one plays it too.
fn sound_control(
    ui: &mut egui::Ui,
    key: &str,
    value: &mut Sound,
    system: &[String],
    act: &mut Act,
) {
    let t = &crate::i18n::t().settings;
    let before = value.clone();
    egui::ComboBox::from_id_salt(("sm_sound", key))
        .selected_text(value.label().to_string())
        .show_ui(ui, |ui| {
            for sound in Sound::BUILT_IN {
                let label = sound.label().to_string();
                ui.selectable_value(value, sound, label);
            }
            if !system.is_empty() {
                ui.separator();
                ui.label(RichText::new(t.sm_sound_system).small().weak());
                for name in system {
                    ui.selectable_value(value, Sound::System(name.clone()), name);
                }
            }
        });
    let audible = *value != Sound::Off;
    let bell = ui
        .add_enabled(audible, egui::Button::new(icons::BELL))
        .on_hover_text(t.sm_sound_play);
    bell.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, audible, t.sm_sound_play));
    if bell.clicked() || *value != before {
        *act = Act::PlaySound(value.clone());
    }
}

/// A prompt's path and the button that opens it.
fn prompt_file(ui: &mut egui::Ui, draft: &mut super::Draft, key: &str, act: &mut Act) {
    let t = &crate::i18n::t().settings;
    let w = (field_width(ui) - 90.0).max(90.0);
    ui.horizontal(|ui| {
        text_field(ui, draft.text_mut(key), "", w);
        if ui.button(t.sm_open_file).clicked() {
            *act = Act::OpenFile(draft.text(key).to_string());
        }
    });
}

/// The tools Local AI denies as removable chips, and the input that adds one.
fn disabled_tools(ui: &mut egui::Ui, tools: &mut Vec<String>, new_tool: &mut String) {
    let t = &crate::i18n::t().settings;
    let mut remove = None;
    // A width of its own, so the chips wrap here instead of squeezing into what is left.
    let width = ui.available_width().max(160.0);
    ui.set_width(width);
    ui.set_max_width(width);
    ui.horizontal_wrapped(|ui| {
        for (i, tool) in tools.iter().enumerate() {
            // One button per chip: it reports its whole single-line size, so a chip wraps as a
            // piece and a name never breaks.
            let chip = egui::Button::new(
                RichText::new(format!("{tool}  {}", icons::CLOSE))
                    .small()
                    .monospace()
                    .color(theme::text_muted()),
            )
            .wrap_mode(egui::TextWrapMode::Extend)
            .corner_radius(controls::BADGE_RADIUS);
            if ui.add(chip).on_hover_text(t.sm_remove_tip).clicked() {
                remove = Some(i);
            }
        }
    });
    if let Some(i) = remove {
        tools.remove(i);
    }
    ui.horizontal(|ui| {
        let w = (field_width(ui) - 70.0).max(90.0);
        let input = text_field(ui, new_tool, t.sm_tool_hint, w);
        let enter = input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if (ui.button(t.sm_add).clicked() || enter) && !new_tool.trim().is_empty() {
            let tool = new_tool.trim().to_string();
            if !tools.contains(&tool) {
                tools.push(tool);
            }
            new_tool.clear();
        }
    });
}

/// The Colors tab: the preset to edit, its reset, and a row per color.
fn colors(ui: &mut egui::Ui, state: &mut State, query: &str) {
    let t = &crate::i18n::t().settings;
    let mode = state.colors_mode;
    if query.is_empty() {
        ui.horizontal(|ui| {
            for m in Mode::ALL {
                if controls::toggle(ui, state.colors_mode == m, m.label()).clicked() {
                    state.colors_mode = m;
                }
            }
            if ui.button(t.sm_colors_reset_preset).clicked() {
                state.draft.reset_colors(mode, &state.defaults);
            }
        });
        ui.add_space(4.0);
    }
    if query.is_empty() || items::background_matches(query) {
        let t = &crate::i18n::t().settings;
        let texts = (t.sm_background, t.sm_background_desc, t.sm_background_hint);
        file_row(ui, state, mode, theme::BACKGROUND_KEY, texts);
    }
    if query.is_empty() || items::effect_matches(query) {
        let t = &crate::i18n::t().settings;
        let texts = (t.sm_effect, t.sm_effect_desc, t.sm_effect_hint);
        file_row(ui, state, mode, theme::EFFECT_KEY, texts);
    }
    if query.is_empty() || items::containers_match(query) {
        let t = &crate::i18n::t().settings;
        flag_row(
            ui,
            state,
            mode,
            theme::CONTAINERS_KEY,
            t.sm_containers,
            t.sm_containers_desc,
        );
    }
    if query.is_empty() || items::glow_matches(query) {
        let t = &crate::i18n::t().settings;
        flag_row(ui, state, mode, theme::GLOW_KEY, t.sm_glow, t.sm_glow_desc);
    }
    for (group, keys) in COLOR_GROUPS {
        let shown: Vec<&&str> = keys
            .iter()
            .filter(|k| query.is_empty() || items::color_matches(k, query))
            .collect();
        if shown.is_empty() {
            continue;
        }
        heading(ui, group(t));
        for key in shown {
            color_row(ui, state, mode, key);
        }
    }
}

/// The picture behind windows or the effect, typed as a file or a name.
fn file_row(
    ui: &mut egui::Ui,
    state: &mut State,
    mode: Mode,
    key: &'static str,
    (title, desc, hint): (&'static str, &'static str, &'static str),
) {
    let State {
        draft, defaults, ..
    } = state;
    let id = color_id(mode, key);
    let error = draft.error(&id).map(str::to_owned);
    let default = defaults.text(&id);
    let changed = draft.text(&id) != default;
    let reset = row(
        ui,
        Row {
            title,
            key,
            desc,
            error: error.as_deref(),
            changed,
        },
        |ui| {
            ui.add(
                egui::TextEdit::singleline(draft.text_mut(&id))
                    .hint_text(hint)
                    .desired_width(220.0),
            );
        },
    );
    if reset {
        *draft.text_mut(&id) = default.to_string();
    }
}

/// An on/off key of a theme block.
fn flag_row(ui: &mut egui::Ui, state: &mut State, mode: Mode, key: &str, title: &str, desc: &str) {
    let t = &crate::i18n::t().settings;
    let State {
        draft, defaults, ..
    } = state;
    let id = color_id(mode, key);
    let reset = row(
        ui,
        Row {
            title,
            key,
            desc,
            error: None,
            changed: draft.text(&id) != defaults.text(&id),
        },
        |ui| {
            let mut on = draft.text(&id) == "true";
            if controls::checkbox(ui, &mut on, t.sm_enabled).changed() {
                *draft.text_mut(&id) = on.to_string();
            }
        },
    );
    if reset {
        draft.reset_color(mode, key, defaults);
    }
}

fn color_row(ui: &mut egui::Ui, state: &mut State, mode: Mode, key: &str) {
    let t = &crate::i18n::t().settings;
    let State {
        draft, defaults, ..
    } = state;
    let id = color_id(mode, key);
    let error = draft.error(&id).map(str::to_owned);
    let changed = !draft.color_same(mode, key, defaults);
    let title = items::color_title(key);
    let reset = row(
        ui,
        Row {
            title: &title,
            key,
            desc: (t.sm_color_desc)(key),
            error: error.as_deref(),
            changed,
        },
        |ui| {
            let mut color = draft.color(mode, key);
            let before = color;
            egui::color_picker::color_edit_button_srgba(
                ui,
                &mut color,
                egui::color_picker::Alpha::OnlyBlend,
            );
            if color != before {
                draft.set_color(mode, key, color);
            }
            ui.add(
                egui::TextEdit::singleline(draft.text_mut(&id))
                    .hint_text(t.sm_color_hex_hint)
                    .font(egui::TextStyle::Monospace)
                    .desired_width(96.0),
            );
        },
    );
    if reset {
        draft.reset_color(mode, key, defaults);
    }
}

/// The Shortcuts tab: a row per editable binding, grouped.
fn shortcuts(ui: &mut egui::Ui, state: &mut State, query: &str) {
    let t = &crate::i18n::t().settings;
    if let Some(clash) = state.draft.clash() {
        ui.label(RichText::new(clash).small().color(theme::danger()));
    }
    let mut group = None;
    for i in 0..state.shortcuts.len() {
        let r = &state.shortcuts[i];
        if !query.is_empty() && !shortcut_matches(state, r, query) {
            continue;
        }
        let (g, name, title) = (r.group, r.name, r.title.get());
        if group != Some(g) {
            heading(ui, g.name());
            group = Some(g);
        }
        let State {
            draft, defaults, ..
        } = state;
        let id = shortcut_id(name);
        let error = draft.error(&id).map(str::to_owned);
        let changed = !draft.shortcut_same(name, defaults);
        let hint = if defaults.text(&id).is_empty() {
            t.sm_shortcut_hint
        } else {
            defaults.text(&id)
        };
        let reset = row(
            ui,
            Row {
                title,
                key: name,
                desc: "",
                error: error.as_deref(),
                changed,
            },
            |ui| {
                let w = field_width(ui).min(220.0);
                ui.add(
                    egui::TextEdit::singleline(draft.text_mut(&id))
                        .hint_text(hint)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(w),
                );
            },
        );
        if reset {
            draft.reset_shortcut(name, defaults);
        }
    }
}
