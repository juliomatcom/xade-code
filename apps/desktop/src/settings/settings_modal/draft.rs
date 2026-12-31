//! The edits of an open Settings window: typed values for toggles and choices, a text buffer for
//! everything typed, and the validation of both through `Config::parse`, so the window accepts
//! exactly what `settings.json` accepts.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use super::items::Setting;
use crate::settings::config::{self, Config};
use crate::settings::keymap::Keymap;
use crate::settings::theme::{
    self, Mode, Palette, BACKGROUND_KEY, CONTAINERS_KEY, EFFECT_KEY, GLOW_KEY,
};

/// The settings typed as text (their id is `Setting::key`).
fn is_text(s: Setting) -> bool {
    !matches!(
        s,
        Setting::Language
            | Setting::RestoreWindows
            | Setting::ShowFps
            | Setting::FinishSound
            | Setting::AttentionSound
            | Setting::ThemeMode
            | Setting::Animations3d
            | Setting::FontSize
            | Setting::TerminalTransparency
            | Setting::SendOnEnter
            | Setting::SendWhileRunning
            | Setting::TeamSendWhileRunning
            | Setting::InputBreakAll
            | Setting::SharedMemory
            | Setting::ChecksByDefault
            | Setting::WordWrap
            | Setting::ShowWhitespace
            | Setting::InsertSpaces
            | Setting::FormatMarkdownOnSave
            | Setting::DisabledTools
            | Setting::PortMapping
    )
}

/// The id of a color's buffer and error: `theme.bg_app`, `theme_light.bg_app`.
pub fn color_id(mode: Mode, key: &str) -> String {
    format!("{}.{key}", mode.block())
}

/// The id of a shortcut's buffer and error: `shortcuts.new_session`.
pub fn shortcut_id(name: &str) -> String {
    format!("shortcuts.{name}")
}

#[derive(Clone, Debug)]
pub struct Draft {
    /// The values that are not typed; its text-typed fields, colors and shortcuts are stale
    /// (`json` overlays the buffers).
    pub cfg: Config,
    text: BTreeMap<String, String>,
    /// Each buffer as last validated, so only an edited one is checked again.
    checked: BTreeMap<String, String>,
    errors: BTreeMap<String, String>,
    /// Why the shortcuts cannot be saved together, when each is fine alone.
    clash: Option<String>,
}

impl Draft {
    pub fn from_config(cfg: &Config) -> Draft {
        let mut text = BTreeMap::new();
        let path = |p: &std::path::Path| p.to_string_lossy().into_owned();
        let mut put = |id: &str, value: String| {
            text.insert(id.to_string(), value);
        };
        put(
            "terminal_shell",
            cfg.terminal_shell.as_deref().map(path).unwrap_or_default(),
        );
        put("font_family", cfg.font_family.clone().unwrap_or_default());
        put("code_font_family", cfg.code_font_family.clone());
        put(
            "max_broadcast_hops",
            cfg.max_broadcast_hops
                .map_or_else(String::new, |n| n.to_string()),
        );
        put("editor.tab_size", cfg.tab_size.to_string());
        put("fork_handoff_prompt", path(&cfg.fork_handoff_prompt));
        put("fork_resume_prompt", path(&cfg.fork_resume_prompt));
        put("diff_review_prompt", path(&cfg.diff_review_prompt));
        put("voice.model", cfg.voice_model.clone());
        put("voice.language", cfg.voice_language.clone());
        put(
            "voice.cli_path",
            cfg.voice_cli_path.clone().unwrap_or_default(),
        );
        put("remote.udp_port", cfg.remote_udp_port.to_string());
        put(
            "remote.worker_url",
            cfg.remote_worker_url.clone().unwrap_or_default(),
        );
        for mode in Mode::ALL {
            let palette = cfg.palette_of(mode);
            put(
                &color_id(mode, BACKGROUND_KEY),
                palette.background_image.clone().unwrap_or_default(),
            );
            put(
                &color_id(mode, EFFECT_KEY),
                palette.effect.clone().unwrap_or_default(),
            );
            put(
                &color_id(mode, CONTAINERS_KEY),
                palette.message_containers.to_string(),
            );
            put(
                &color_id(mode, GLOW_KEY),
                palette.message_box_glow.to_string(),
            );
            for (key, hex) in palette.entries() {
                put(&color_id(mode, key), hex);
            }
        }
        let bound = cfg.shortcuts.export();
        for (name, _) in crate::settings::keymap::default_shortcuts() {
            put(
                &shortcut_id(name),
                bound.get(name).cloned().unwrap_or_default(),
            );
        }
        Draft {
            cfg: cfg.clone(),
            checked: text.clone(),
            text,
            errors: BTreeMap::new(),
            clash: None,
        }
    }

    /// Takes the voice model and language the Voice setup saved on its own, with nothing left to
    /// validate or to write back over them.
    pub fn sync_voice(&mut self, model: &str, language: &str) {
        for (id, value) in [("voice.model", model), ("voice.language", language)] {
            self.text.insert(id.to_string(), value.to_string());
            self.checked.insert(id.to_string(), value.to_string());
            self.errors.remove(id);
        }
        self.cfg.voice_model = model.to_string();
        self.cfg.voice_language = language.to_string();
    }

    pub fn text(&self, id: &str) -> &str {
        self.text.get(id).map_or("", String::as_str)
    }

    pub fn text_mut(&mut self, id: &str) -> &mut String {
        self.text.entry(id.to_string()).or_default()
    }

    /// The color `key` of `mode` as typed, the preset's when the text is not a color.
    pub fn color(&self, mode: Mode, key: &str) -> egui::Color32 {
        theme::parse_hex(self.text(&color_id(mode, key)))
            .or_else(|| Palette::preset(mode).color(key))
            .unwrap_or(egui::Color32::MAGENTA)
    }

    pub fn set_color(&mut self, mode: Mode, key: &str, color: egui::Color32) {
        *self.text_mut(&color_id(mode, key)) = theme::to_hex(color);
    }

    pub fn error(&self, id: &str) -> Option<&str> {
        self.errors.get(id).map(String::as_str)
    }

    pub fn errors(&self) -> &BTreeMap<String, String> {
        &self.errors
    }

    pub fn clash(&self) -> Option<&str> {
        self.clash.as_deref()
    }

    pub fn is_valid(&self) -> bool {
        self.errors.is_empty() && self.clash.is_none()
    }

    /// The value a buffer stands for in settings.json; `None` leaves a blank shortcut out, so the
    /// default applies.
    fn value(&self, id: &str, text: &str) -> Option<Value> {
        Some(match id {
            "max_broadcast_hops" if text.trim().is_empty() => Value::Null,
            "max_broadcast_hops" | "editor.tab_size" | "remote.udp_port" => text
                .trim()
                .parse::<u64>()
                .map_or_else(|_| Value::from(text), Value::from),
            "font_family" | "code_font_family" if text.trim().is_empty() => Value::Null,
            _ if id.ends_with(CONTAINERS_KEY) || id.ends_with(GLOW_KEY) => text
                .parse::<bool>()
                .map_or_else(|_| Value::from(text), Value::from),
            _ if id.starts_with("shortcuts.") && text.trim().is_empty() => return None,
            _ => Value::from(text),
        })
    }

    /// The whole settings object the draft stands for.
    fn json(&self) -> Map<String, Value> {
        let mut map = config::config_json(&self.cfg);
        for (id, text) in &self.text {
            set_path(&mut map, id, self.value(id, text));
        }
        map
    }

    /// Validates every buffer edited since the last call, and the shortcuts together when one
    /// of them was.
    pub fn recheck(&mut self) {
        let mut shortcuts_changed = false;
        let edited: Vec<String> = self
            .text
            .iter()
            .filter(|(id, text)| self.checked.get(*id) != Some(*text))
            .map(|(id, _)| id.clone())
            .collect();
        for id in edited {
            let text = self.text.get(&id).cloned().unwrap_or_default();
            shortcuts_changed |= id.starts_with("shortcuts.");
            let mut one = Map::new();
            match self.value(&id, &text) {
                Some(value) => set_path(&mut one, &id, Some(value)),
                None => {
                    self.errors.remove(&id);
                    self.checked.insert(id, text);
                    continue;
                }
            }
            match Config::parse(&Value::Object(one).to_string()) {
                Ok(_) => self.errors.remove(&id),
                Err(e) => self.errors.insert(id.clone(), e),
            };
            self.checked.insert(id, text);
        }
        if shortcuts_changed {
            self.clash = None;
            if !self.errors.keys().any(|k| k.starts_with("shortcuts.")) {
                self.clash = self.shortcut_clash();
            }
        }
    }

    /// The clash among the typed shortcuts, if any.
    fn shortcut_clash(&self) -> Option<String> {
        let all = self.json();
        let Some(Value::Object(map)) = all.get("shortcuts") else {
            return None;
        };
        Keymap::parse(map).err()
    }

    /// The config the draft stands for, or why it cannot be saved.
    pub fn build(&mut self) -> Result<Config, String> {
        self.recheck();
        if let Some((_, e)) = self.errors.iter().next() {
            return Err(e.clone());
        }
        if let Some(e) = &self.clash {
            return Err(e.clone());
        }
        Config::parse(&Value::Object(self.json()).to_string())
    }

    // ----- defaults -----

    /// Whether the draft differs from the `other` draft (any typed value or toggle changed).
    pub fn differs_from(&self, other: &Draft) -> bool {
        self.text != other.text || self.cfg != other.cfg
    }

    /// Whether `s` is at the value `d` (the default draft) holds.
    pub fn same(&self, s: Setting, d: &Draft) -> bool {
        let (a, b) = (&self.cfg, &d.cfg);
        let text = || self.text(s.key()) == d.text(s.key());
        match s {
            Setting::Language => a.language == b.language,
            Setting::RestoreWindows => a.restore_windows == b.restore_windows,
            Setting::ShowFps => a.show_fps == b.show_fps,
            Setting::FinishSound => a.finish_sound == b.finish_sound,
            Setting::AttentionSound => a.attention_sound == b.attention_sound,
            Setting::ThemeMode => a.theme_mode == b.theme_mode,
            Setting::Animations3d => a.animations_3d == b.animations_3d,
            Setting::FontSize => a.font_size == b.font_size,
            Setting::TerminalTransparency => a.terminal_transparency == b.terminal_transparency,
            Setting::SendOnEnter => a.send_on_enter == b.send_on_enter,
            Setting::SendWhileRunning => a.send_while_running == b.send_while_running,
            Setting::TeamSendWhileRunning => a.team_send_while_running == b.team_send_while_running,
            Setting::InputBreakAll => a.input_break_all == b.input_break_all,
            Setting::SharedMemory => a.shared_memory == b.shared_memory,
            Setting::ChecksByDefault => a.checks_by_default == b.checks_by_default,
            Setting::WordWrap => a.word_wrap == b.word_wrap,
            Setting::ShowWhitespace => a.show_whitespace == b.show_whitespace,
            Setting::InsertSpaces => a.insert_spaces == b.insert_spaces,
            Setting::FormatMarkdownOnSave => a.format_markdown_on_save == b.format_markdown_on_save,
            Setting::DisabledTools => a.local_ai_disabled_tools == b.local_ai_disabled_tools,
            Setting::PortMapping => a.remote_port_mapping == b.remote_port_mapping,
            _ => text(),
        }
    }

    /// Puts `s` back to the value `d` holds.
    pub fn reset(&mut self, s: Setting, d: &Draft) {
        let (a, b) = (&mut self.cfg, &d.cfg);
        match s {
            Setting::Language => a.language = b.language,
            Setting::RestoreWindows => a.restore_windows = b.restore_windows,
            Setting::ShowFps => a.show_fps = b.show_fps,
            Setting::FinishSound => a.finish_sound = b.finish_sound.clone(),
            Setting::AttentionSound => a.attention_sound = b.attention_sound.clone(),
            Setting::ThemeMode => a.theme_mode = b.theme_mode,
            Setting::Animations3d => a.animations_3d = b.animations_3d,
            Setting::FontSize => a.font_size = b.font_size,
            Setting::TerminalTransparency => a.terminal_transparency = b.terminal_transparency,
            Setting::SendOnEnter => a.send_on_enter = b.send_on_enter,
            Setting::SendWhileRunning => a.send_while_running = b.send_while_running,
            Setting::TeamSendWhileRunning => a.team_send_while_running = b.team_send_while_running,
            Setting::InputBreakAll => a.input_break_all = b.input_break_all,
            Setting::SharedMemory => a.shared_memory = b.shared_memory,
            Setting::ChecksByDefault => a.checks_by_default = b.checks_by_default,
            Setting::WordWrap => a.word_wrap = b.word_wrap,
            Setting::ShowWhitespace => a.show_whitespace = b.show_whitespace,
            Setting::InsertSpaces => a.insert_spaces = b.insert_spaces,
            Setting::FormatMarkdownOnSave => {
                a.format_markdown_on_save = b.format_markdown_on_save;
            }
            Setting::DisabledTools => a.local_ai_disabled_tools = b.local_ai_disabled_tools.clone(),
            Setting::PortMapping => a.remote_port_mapping = b.remote_port_mapping,
            _ => {
                debug_assert!(is_text(s));
                self.reset_text(s.key(), d);
            }
        }
    }

    fn reset_text(&mut self, id: &str, d: &Draft) {
        *self.text_mut(id) = d.text(id).to_string();
    }

    /// Whether the color is at the preset's.
    pub fn color_same(&self, mode: Mode, key: &str, d: &Draft) -> bool {
        let id = color_id(mode, key);
        let (a, b) = (self.text(&id), d.text(&id));
        a == b || theme::parse_hex(a).is_some_and(|c| Some(c) == theme::parse_hex(b))
    }

    pub fn reset_color(&mut self, mode: Mode, key: &str, d: &Draft) {
        self.reset_text(&color_id(mode, key), d);
    }

    /// Every color of `mode` and the rest of its block, back to the preset's.
    pub fn reset_colors(&mut self, mode: Mode, d: &Draft) {
        for (key, _) in Palette::default_entries(mode) {
            self.reset_color(mode, key, d);
        }
        self.reset_color(mode, BACKGROUND_KEY, d);
        self.reset_color(mode, EFFECT_KEY, d);
        self.reset_color(mode, CONTAINERS_KEY, d);
        self.reset_color(mode, GLOW_KEY, d);
    }

    pub fn shortcut_same(&self, name: &str, d: &Draft) -> bool {
        let id = shortcut_id(name);
        self.text(&id) == d.text(&id)
    }

    pub fn reset_shortcut(&mut self, name: &str, d: &Draft) {
        self.reset_text(&shortcut_id(name), d);
    }
}

/// Sets `id` (`block.key` or `key`) in `map`; `None` removes it.
fn set_path(map: &mut Map<String, Value>, id: &str, value: Option<Value>) {
    match id.split_once('.') {
        None => match value {
            Some(v) => {
                map.insert(id.to_string(), v);
            }
            None => {
                map.remove(id);
            }
        },
        Some((block, key)) => {
            let entry = map
                .entry(block.to_string())
                .or_insert_with(|| Value::Object(Map::new()));
            if let Value::Object(inner) = entry {
                set_path(inner, key, value);
            }
        }
    }
}
