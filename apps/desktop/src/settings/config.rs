//! User settings in `<data dir>/settings.json`: parsing, creation, live-reload polling and the
//! font and colors the file names. The color keys and defaults live in `theme.rs`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use egui::{FontData, FontDefinitions, FontFamily};
use serde_json::Value;

use xade_local::DEFAULT_DISABLED_TOOLS;

use crate::i18n::Locale;
use crate::settings::keymap::{self, Keymap};
use crate::settings::theme::{Mode, Palette, BACKGROUND_KEY, CONTAINERS_KEY, EFFECT_KEY, GLOW_KEY};
use crate::sound::Sound;
use crate::voice::models::DEFAULT_MODEL_ID;

mod file;
mod fonts;
mod prompts;
#[cfg(test)]
mod tests;

pub use file::*;
pub use fonts::*;
pub use prompts::*;

pub const DEFAULT_FONT_SIZE: f32 = 13.5;
/// The UI family shipped inside the app (Inter, SIL OFL) and the default `font_family`; it needs
/// no install.
pub const BUNDLED_FONT: &str = "Inter";
const INTER_DATA: &[u8] = include_bytes!("../../../../assets/fonts/Inter-Regular.ttf");
const INTER_SEMIBOLD_DATA: &[u8] = include_bytes!("../../../../assets/fonts/Inter-SemiBold.ttf");
/// The family of code and file windows (JetBrains Mono, SIL OFL), shipped too.
pub const MONO_FONT: &str = "JetBrains Mono";
pub const MONO_FONT_DATA: &[u8] =
    include_bytes!("../../../../assets/fonts/JetBrainsMono-Regular.ttf");
/// The glyphs `icons.rs` names (a Phosphor subset, MIT), at codepoints no text font uses.
const ICON_FONT: &str = "Xade Icons";
const ICON_FONT_DATA: &[u8] = include_bytes!("../../../../assets/fonts/XadeIcons.ttf");
const SEMIBOLD_FONT: &str = "Inter SemiBold";
const CHAT_FONT: &str = "Inter Chat";
/// The code font with the vertical metrics of `CHAT_FONT`, for inline code in chat.
const CHAT_CODE_FONT: &str = "JetBrains Mono Chat";
/// A row of chat text in ems; Inter's own is 1.21.
const CHAT_ROW_EM: f32 = 1.45;
/// The prompt a fork asks the source provider to write its state hand-off with (shipped in the
/// app, copied to `DEFAULT_FORK_PROMPT_FILE` on first run).
pub const BUNDLED_FORK_PROMPT: &str = include_str!("../../../../assets/prompts/fork-handoff.md");
/// Where the prompt file lives by default, relative to the data dir.
pub const DEFAULT_FORK_PROMPT_FILE: &str = "prompts/fork-handoff.md";
/// The preamble after a fork's hand-off file that makes the new provider continue the
/// conversation instead of discussing the hand-off (same handling as the fork prompt).
pub const BUNDLED_FORK_RESUME_PROMPT: &str =
    include_str!("../../../../assets/prompts/fork-resume.md");
pub const DEFAULT_FORK_RESUME_PROMPT_FILE: &str = "prompts/fork-resume.md";
/// What a diff review's reviewer is told to do (same handling as the fork prompt).
pub const BUNDLED_DIFF_REVIEW_PROMPT: &str = xade_runtime::BUNDLED_DIFF_REVIEW_PROMPT;
pub const DEFAULT_DIFF_REVIEW_PROMPT_FILE: &str = "prompts/diff-review.md";
/// What chat can render, part of every session's top instructions (bundled, no setting and no file
/// copy).
pub const BUNDLED_RICH_OUTPUT_PROMPT: &str =
    include_str!("../../../../assets/prompts/rich-output.md");
/// The always-on checks report note sent with every new provider conversation (bundled, no
/// setting and no file copy).
pub const BUNDLED_CHECKS_PROMPT: &str = include_str!("../../../../assets/prompts/checks.md");
pub const MIN_FONT_SIZE: f32 = 9.0;
pub const MAX_FONT_SIZE: f32 = 28.0;

/// One zoom shortcut: what it does to the text size.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FontZoom {
    In,
    Out,
    Reset,
}

impl FontZoom {
    /// Points one step in or out changes the size by.
    const STEP: f32 = 1.0;

    /// The size this step takes `current` to, kept within the range `font_size` accepts.
    pub fn apply(self, current: f32) -> f32 {
        match self {
            FontZoom::In => current + Self::STEP,
            FontZoom::Out => current - Self::STEP,
            FontZoom::Reset => DEFAULT_FONT_SIZE,
        }
        .clamp(MIN_FONT_SIZE, MAX_FONT_SIZE)
    }
}
/// How often the file's mtime is checked.
pub const POLL: Duration = Duration::from_secs(2);

/// What sending while a turn runs does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SendMode {
    /// Hold the message and send it when the turn ends.
    #[default]
    Queue,
    /// Send it now; the CLI folds it into the running turn at the next tool boundary.
    Steer,
}

impl SendMode {
    pub fn other(self) -> SendMode {
        match self {
            SendMode::Queue => SendMode::Steer,
            SendMode::Steer => SendMode::Queue,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// The interface font, a bundled family or an installed one; `None` (never parsed from the
    /// file) keeps egui's default.
    pub font_family: Option<String>,
    /// The font of code and file windows: a bundled family or an installed one.
    pub code_font_family: String,
    pub font_size: f32,
    pub send_while_running: SendMode,
    /// When true, plain Enter sends the prompt and Shift+Enter inserts a newline.
    pub send_on_enter: bool,
    /// Whether the status bar shows the frame rate.
    pub show_fps: bool,
    /// What plays when an agent finishes in a chat the user is not looking at.
    pub finish_sound: Sound,
    /// What plays when such a chat waits for an approval or an answer.
    pub attention_sound: Sound,
    /// Whether file windows mark every space and tab (`theme.whitespace` colors them).
    pub show_whitespace: bool,
    /// Whether file windows wrap long lines instead of scrolling sideways.
    pub word_wrap: bool,
    /// Whether Tab in a file window inserts spaces instead of a tab character.
    pub insert_spaces: bool,
    /// How many spaces Tab inserts when `insert_spaces` is on (1 to 8).
    pub tab_size: usize,
    /// Whether saving a Markdown file formats the lines changed since the last save.
    pub format_markdown_on_save: bool,
    /// Whether the session text box breaks long words anywhere (CSS `word-break: break-all`).
    pub input_break_all: bool,
    /// Whether a plain launch reopens the windows left open (they are saved only while true).
    pub restore_windows: bool,
    /// The shell of terminal windows: a path or program name, `None` for the system's.
    pub terminal_shell: Option<PathBuf>,
    /// How much of the background picture shows through terminal windows, in percent (0 to
    /// `MAX_TERMINAL_TRANSPARENCY`).
    pub terminal_transparency: u8,
    /// Memory that sessions share, kept in `memory/` beside this file.
    pub shared_memory: bool,
    /// Whether new sessions and teams have checks (tests, builds, linters) on.
    pub checks_by_default: bool,
    /// Whether anything animated in 3D is drawn, whatever the theme: the check vessels of result
    /// cards and the theme's effect.
    pub animations_3d: bool,
    /// `local_ai.disabled_tools`: tools new Local AI sessions deny so the agent's prompt stays
    /// small (OpenCode permission actions, `*` allowed). Absent or `null` is
    /// `xade_local::DEFAULT_DISABLED_TOOLS`; `[]` denies nothing. Never reaches the OpenCode
    /// provider.
    pub local_ai_disabled_tools: Vec<String>,
    /// File with the prompt a fork asks the source provider; relative to the data dir unless
    /// absolute.
    pub fork_handoff_prompt: PathBuf,
    /// File with the preamble a fork's first prompt ends its hand-off with; same path rules.
    pub fork_resume_prompt: PathBuf,
    /// File with the instructions a diff review's reviewer gets; same path rules.
    pub diff_review_prompt: PathBuf,
    /// Whether Multi-Session members may steer a working teammate mid-turn with
    /// `<broadcast to="@handle" steer="true">`.
    pub team_send_while_running: SendMode,
    /// Consecutive agent-to-agent broadcast hops a Multi-Session allows before it pauses;
    /// `None` is no limit.
    pub max_broadcast_hops: Option<u32>,
    /// `remote.udp_port`: the Remote Relay's fixed UDP port (for a router port-forward rule);
    /// 0 picks a free one each time.
    pub remote_udp_port: u16,
    /// `remote.port_mapping`: ask the router to forward that port (UPnP, then NAT-PMP).
    pub remote_port_mapping: bool,
    /// `remote.worker_url`: where the phone posts its sealed answer; `""` turns it off (`None`).
    pub remote_worker_url: Option<String>,
    /// `voice.cli_path`: the `whisper-cli` to run; `None` looks for `whisper-cli` and
    /// `whisper-cpp` on the usual folders.
    pub voice_cli_path: Option<String>,
    /// `voice.model`: a preset id (`voice::models::PRESETS`) or the path of a ggml model file.
    pub voice_model: String,
    /// `voice.language`: `"auto"` or a two or three letter ISO 639 code.
    pub voice_language: String,
    pub shortcuts: Arc<Keymap>,
    /// The interface language; `None` is `"auto"`, the system's (`i18n::system_locale`).
    pub language: Option<Locale>,
    /// Which preset is shown.
    pub theme_mode: Mode,
    /// The `theme` block: the dark preset's hex colors by name; missing ones keep their defaults.
    pub theme: Palette,
    /// The `theme_light` block: the same for the light preset.
    pub theme_light: Palette,
    /// The `theme_abyss` block: the same for Abyss.
    pub theme_abyss: Palette,
    /// The `theme_sunset` block: the same for Sunset.
    pub theme_sunset: Palette,
    /// The `theme_blood` block: the same for Blood.
    pub theme_blood: Palette,
    /// The `theme_circuit` block: the same for Circuit.
    pub theme_circuit: Palette,
    /// The `theme_custom` block: the user's own theme, on the dark preset.
    pub theme_custom: Palette,
}

impl Config {
    /// The locale the interface shows: the chosen one, else the system's.
    pub fn locale(&self) -> Locale {
        self.language.unwrap_or_else(crate::i18n::system_locale)
    }

    /// The colors of the preset in use.
    pub fn palette(&self) -> &Palette {
        self.palette_of(self.theme_mode)
    }

    /// The colors of `mode`.
    pub fn palette_of(&self, mode: Mode) -> &Palette {
        match mode {
            Mode::Dark => &self.theme,
            Mode::Light => &self.theme_light,
            Mode::Abyss => &self.theme_abyss,
            Mode::Sunset => &self.theme_sunset,
            Mode::Blood => &self.theme_blood,
            Mode::Circuit => &self.theme_circuit,
            Mode::Custom => &self.theme_custom,
        }
    }
}

const DEFAULT_TERMINAL_TRANSPARENCY: u8 = 40;
/// Past this the terminal's own colors stop being readable over a picture.
pub const MAX_TERMINAL_TRANSPARENCY: u8 = 80;

impl Default for Config {
    fn default() -> Self {
        Config {
            font_family: Some(BUNDLED_FONT.to_string()),
            code_font_family: MONO_FONT.to_string(),
            font_size: DEFAULT_FONT_SIZE,
            send_while_running: SendMode::default(),
            send_on_enter: true,
            show_fps: false,
            finish_sound: Sound::Bell,
            attention_sound: Sound::Doorbell,
            show_whitespace: true,
            word_wrap: true,
            insert_spaces: true,
            format_markdown_on_save: true,
            tab_size: 2,
            input_break_all: true,
            restore_windows: true,
            terminal_shell: None,
            terminal_transparency: DEFAULT_TERMINAL_TRANSPARENCY,
            shared_memory: true,
            checks_by_default: true,
            animations_3d: true,
            local_ai_disabled_tools: DEFAULT_DISABLED_TOOLS
                .iter()
                .map(|t| t.to_string())
                .collect(),
            fork_handoff_prompt: PathBuf::from(DEFAULT_FORK_PROMPT_FILE),
            fork_resume_prompt: PathBuf::from(DEFAULT_FORK_RESUME_PROMPT_FILE),
            diff_review_prompt: PathBuf::from(DEFAULT_DIFF_REVIEW_PROMPT_FILE),
            team_send_while_running: SendMode::Queue,
            max_broadcast_hops: None,
            remote_udp_port: 0,
            remote_port_mapping: true,
            remote_worker_url: Some(xade_remote::worker::DEFAULT_URL.into()),
            voice_cli_path: None,
            voice_model: DEFAULT_MODEL_ID.to_string(),
            voice_language: "auto".to_string(),
            shortcuts: Arc::default(),
            language: None,
            theme_mode: Mode::default(),
            theme: Palette::default(),
            theme_light: Palette::preset(Mode::Light),
            theme_abyss: Palette::preset(Mode::Abyss),
            theme_sunset: Palette::preset(Mode::Sunset),
            theme_blood: Palette::preset(Mode::Blood),
            theme_circuit: Palette::preset(Mode::Circuit),
            theme_custom: Palette::preset(Mode::Custom),
        }
    }
}

impl Config {
    /// Parses schema v1. Missing keys keep their defaults, unknown keys are ignored and
    /// `font_size` is clamped; anything else invalid (including a bad `shortcuts` block) is an
    /// error.
    pub fn parse(text: &str) -> Result<Config, String> {
        let value: Value = serde_json::from_str(text).map_err(|e| format!("invalid JSON ({e})"))?;
        let obj = value.as_object().ok_or("expected a JSON object")?;
        let mut cfg = Config::default();
        // A font key left out, or null, keeps its default.
        let family = |key| match obj.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) if !s.trim().is_empty() => Ok(Some(s.trim().to_string())),
            Some(_) => Err(format!("{key} must be null or a family name")),
        };
        if let Some(name) = family("font_family")? {
            cfg.font_family = Some(name);
        }
        if let Some(name) = family("code_font_family")? {
            cfg.code_font_family = name;
        }
        match obj.get("font_size") {
            None => {}
            Some(Value::Number(n)) => {
                let size = n.as_f64().ok_or("font_size must be a number")? as f32;
                cfg.font_size = size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
            }
            Some(_) => return Err("font_size must be a number".into()),
        }
        match obj.get("send_while_running").and_then(Value::as_str) {
            None if !obj.contains_key("send_while_running") => {}
            Some("queue") => cfg.send_while_running = SendMode::Queue,
            Some("steer") => cfg.send_while_running = SendMode::Steer,
            _ => return Err("send_while_running must be \"queue\" or \"steer\"".into()),
        }
        match obj.get("team_send_while_running").and_then(Value::as_str) {
            None if !obj.contains_key("team_send_while_running") => {}
            Some("queue") => cfg.team_send_while_running = SendMode::Queue,
            Some("steer") => cfg.team_send_while_running = SendMode::Steer,
            _ => return Err("team_send_while_running must be \"queue\" or \"steer\"".into()),
        }
        match obj.get("send_on_enter") {
            None => {}
            Some(Value::Bool(b)) => cfg.send_on_enter = *b,
            Some(_) => return Err("send_on_enter must be true or false".into()),
        }
        match obj.get("show_fps") {
            None => {}
            Some(Value::Bool(b)) => cfg.show_fps = *b,
            Some(_) => return Err("show_fps must be true or false".into()),
        }
        match obj.get("show_whitespace") {
            None => {}
            Some(Value::Bool(b)) => cfg.show_whitespace = *b,
            Some(_) => return Err("show_whitespace must be true or false".into()),
        }
        match obj.get("word_wrap") {
            None => {}
            Some(Value::Bool(b)) => cfg.word_wrap = *b,
            Some(_) => return Err("word_wrap must be true or false".into()),
        }
        match obj.get("terminal_transparency") {
            None => {}
            Some(v) => match v
                .as_u64()
                .filter(|n| *n <= u64::from(MAX_TERMINAL_TRANSPARENCY))
            {
                Some(n) => cfg.terminal_transparency = n as u8,
                None => {
                    return Err(format!(
                        "terminal_transparency must be a whole number from 0 to {MAX_TERMINAL_TRANSPARENCY}"
                    ))
                }
            },
        }
        match obj.get("editor") {
            None | Some(Value::Null) => {}
            Some(Value::Object(block)) => {
                match block.get("insert_spaces") {
                    None => {}
                    Some(Value::Bool(b)) => cfg.insert_spaces = *b,
                    Some(_) => return Err("editor.insert_spaces must be true or false".into()),
                }
                match block.get("format_markdown_on_save") {
                    None => {}
                    Some(Value::Bool(b)) => cfg.format_markdown_on_save = *b,
                    Some(_) => {
                        return Err("editor.format_markdown_on_save must be true or false".into())
                    }
                }
                match block.get("tab_size") {
                    None => {}
                    Some(v) => match v.as_u64().filter(|n| (1..=8).contains(n)) {
                        Some(n) => cfg.tab_size = n as usize,
                        None => {
                            return Err("editor.tab_size must be a whole number from 1 to 8".into())
                        }
                    },
                }
            }
            Some(_) => return Err("editor must be a block of settings".into()),
        }
        match obj.get("input_break_all") {
            None => {}
            Some(Value::Bool(b)) => cfg.input_break_all = *b,
            Some(_) => return Err("input_break_all must be true or false".into()),
        }
        for (key, sound) in [
            ("finish_sound", &mut cfg.finish_sound),
            ("attention_sound", &mut cfg.attention_sound),
        ] {
            if let Some(v) = obj.get(key) {
                *sound = v.as_str().and_then(Sound::from_key).ok_or_else(|| {
                    let names = Sound::BUILT_IN.map(|s| format!("\"{}\"", s.key()));
                    format!(
                        "{key} must be {} or \"system:\" and the name of a sound of this computer",
                        names.join(", ")
                    )
                })?;
            }
        }
        match obj.get("restore_windows") {
            None => {}
            Some(Value::Bool(b)) => cfg.restore_windows = *b,
            Some(_) => return Err("restore_windows must be true or false".into()),
        }
        match obj.get("terminal_shell") {
            None | Some(Value::Null) => {}
            Some(Value::String(s)) => {
                let shell = s.trim();
                cfg.terminal_shell =
                    (!shell.is_empty()).then(|| xade_core::proc::expand_home(shell));
            }
            Some(_) => return Err("terminal_shell must be null or a program path".into()),
        }
        match obj.get("shared_memory") {
            None => {}
            Some(Value::Bool(b)) => cfg.shared_memory = *b,
            Some(_) => return Err("shared_memory must be true or false".into()),
        }
        match obj.get("checks_by_default") {
            None => {}
            Some(Value::Bool(b)) => cfg.checks_by_default = *b,
            Some(_) => return Err("checks_by_default must be true or false".into()),
        }
        match obj.get("animations_3d") {
            // Its name up to 0.67.0, when vessels were all there was: who turned them off stays so.
            None => {
                if let Some(Value::Bool(b)) = obj.get("checks_vessels") {
                    cfg.animations_3d = *b;
                }
            }
            Some(Value::Bool(b)) => cfg.animations_3d = *b,
            Some(_) => return Err("animations_3d must be true or false".into()),
        }
        match obj.get("local_ai") {
            None | Some(Value::Null) => {}
            Some(Value::Object(block)) => match block.get("disabled_tools") {
                None | Some(Value::Null) => {}
                Some(Value::Array(items)) => {
                    let tool = |v: &Value| match v {
                        Value::String(t) if !t.trim().is_empty() => Ok(t.trim().to_string()),
                        _ => Err("local_ai.disabled_tools must be a list of tool names"),
                    };
                    cfg.local_ai_disabled_tools =
                        items.iter().map(tool).collect::<Result<_, _>>()?;
                }
                Some(_) => {
                    return Err("local_ai.disabled_tools must be a list of tool names".into())
                }
            },
            Some(_) => return Err("local_ai must be a block of settings".into()),
        }
        match obj.get("fork_handoff_prompt") {
            None => {}
            Some(Value::String(s)) if !s.trim().is_empty() => {
                cfg.fork_handoff_prompt = PathBuf::from(s.trim());
            }
            Some(_) => return Err("fork_handoff_prompt must be a file path".into()),
        }
        match obj.get("fork_resume_prompt") {
            None => {}
            Some(Value::String(s)) if !s.trim().is_empty() => {
                cfg.fork_resume_prompt = PathBuf::from(s.trim());
            }
            Some(_) => return Err("fork_resume_prompt must be a file path".into()),
        }
        match obj.get("diff_review_prompt") {
            None => {}
            Some(Value::String(s)) if !s.trim().is_empty() => {
                cfg.diff_review_prompt = PathBuf::from(s.trim());
            }
            Some(_) => return Err("diff_review_prompt must be a file path".into()),
        }
        match obj.get("max_broadcast_hops") {
            None | Some(Value::Null) => cfg.max_broadcast_hops = None,
            Some(v) => match v.as_u64().filter(|n| (1..=1000).contains(n)) {
                Some(n) => cfg.max_broadcast_hops = Some(n as u32),
                None => {
                    return Err(
                        "max_broadcast_hops must be null or a whole number from 1 to 1000".into(),
                    )
                }
            },
        }
        match obj.get("remote") {
            None | Some(Value::Null) => {}
            Some(Value::Object(block)) => {
                match block.get("udp_port") {
                    None | Some(Value::Null) => {}
                    Some(v) => {
                        match v.as_u64().filter(|n| *n == 0 || (1024..=65535).contains(n)) {
                            Some(n) => cfg.remote_udp_port = n as u16,
                            None => return Err(
                                "remote.udp_port must be 0 (any free port) or from 1024 to 65535"
                                    .into(),
                            ),
                        }
                    }
                }
                match block.get("port_mapping") {
                    None => {}
                    Some(Value::Bool(b)) => cfg.remote_port_mapping = *b,
                    Some(_) => return Err("remote.port_mapping must be true or false".into()),
                }
                match block.get("worker_url") {
                    None | Some(Value::Null) => {}
                    Some(Value::String(s)) if s.is_empty() => cfg.remote_worker_url = None,
                    Some(Value::String(s))
                        if (s.starts_with("https://") || s.starts_with("http://"))
                            && s.len() <= 200 =>
                    {
                        cfg.remote_worker_url = Some(s.trim_end_matches('/').to_string());
                    }
                    Some(_) => {
                        return Err(
                            "remote.worker_url must be an http(s) URL of up to 200 characters, or \"\" to turn it off"
                                .into(),
                        )
                    }
                }
            }
            Some(_) => return Err("remote must be an object".into()),
        }
        match obj.get("voice") {
            None | Some(Value::Null) => {}
            Some(Value::Object(block)) => {
                match block.get("cli_path") {
                    None | Some(Value::Null) => {}
                    Some(Value::String(s)) => {
                        let path = s.trim();
                        cfg.voice_cli_path = (!path.is_empty()).then(|| path.to_string());
                    }
                    Some(_) => return Err("voice.cli_path must be null or a program path".into()),
                }
                match block.get("model") {
                    None | Some(Value::Null) => {}
                    Some(Value::String(s)) if !s.trim().is_empty() => {
                        cfg.voice_model = s.trim().to_string();
                    }
                    Some(_) => return Err("voice.model must be a model name or a file path".into()),
                }
                match block.get("language") {
                    None | Some(Value::Null) => {}
                    Some(Value::String(s)) if crate::voice::valid_language(s.trim()) => {
                        cfg.voice_language = s.trim().to_string();
                    }
                    Some(_) => {
                        return Err(
                            "voice.language must be \"auto\" or a language code such as \"en\""
                                .into(),
                        )
                    }
                }
            }
            Some(_) => return Err("voice must be a block of settings".into()),
        }
        match obj.get("shortcuts") {
            None => {}
            Some(Value::Object(map)) => cfg.shortcuts = Arc::new(Keymap::parse(map)?),
            Some(_) => return Err("shortcuts must be an object".into()),
        }
        match obj.get("language").map(Value::as_str) {
            None | Some(Some("auto")) => {}
            Some(code) => {
                cfg.language = Some(
                    code.and_then(Locale::from_code)
                        .ok_or("language must be \"auto\", \"en\", \"es\", \"pl\" or \"zh-TW\"")?,
                );
            }
        }
        match obj.get("theme_mode") {
            None => {}
            Some(v) => {
                cfg.theme_mode = Mode::ALL
                    .into_iter()
                    .find(|m| v.as_str() == Some(m.key()))
                    .ok_or("theme_mode must be \"dark\", \"light\", \"abyss\", \"sunset\", \"blood\", \"circuit\" or \"custom\"")?;
            }
        }
        match obj.get("theme") {
            // A string was an old, unused key; it is ignored.
            None | Some(Value::String(_)) => {}
            Some(Value::Object(map)) => cfg.theme = Palette::parse(Mode::Dark, map)?,
            Some(_) => return Err("theme must be an object of hex colors".into()),
        }
        match obj.get("theme_light") {
            None => {}
            Some(Value::Object(map)) => cfg.theme_light = Palette::parse(Mode::Light, map)?,
            Some(_) => return Err("theme_light must be an object of hex colors".into()),
        }
        match obj.get("theme_abyss") {
            None => {}
            Some(Value::Object(map)) => cfg.theme_abyss = Palette::parse(Mode::Abyss, map)?,
            Some(_) => return Err("theme_abyss must be an object of hex colors".into()),
        }
        match obj.get("theme_sunset") {
            None => {}
            Some(Value::Object(map)) => cfg.theme_sunset = Palette::parse(Mode::Sunset, map)?,
            Some(_) => return Err("theme_sunset must be an object of hex colors".into()),
        }
        match obj.get("theme_blood") {
            None => {}
            Some(Value::Object(map)) => cfg.theme_blood = Palette::parse(Mode::Blood, map)?,
            Some(_) => return Err("theme_blood must be an object of hex colors".into()),
        }
        match obj.get("theme_circuit") {
            None => {}
            Some(Value::Object(map)) => cfg.theme_circuit = Palette::parse(Mode::Circuit, map)?,
            Some(_) => return Err("theme_circuit must be an object of hex colors".into()),
        }
        match obj.get("theme_custom") {
            None => {}
            Some(Value::Object(map)) => cfg.theme_custom = Palette::parse(Mode::Custom, map)?,
            Some(_) => return Err("theme_custom must be an object of hex colors".into()),
        }
        Ok(cfg)
    }
}
