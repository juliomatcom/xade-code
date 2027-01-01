//! Theme tokens, dark and light; the only place that names colors. Each one can be overridden in
//! settings.json: the `theme` block for dark, `theme_light`,
//! `theme_abyss`, `theme_sunset`, `theme_blood`, `theme_circuit` and `theme_custom` for the others.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, RwLock};

use egui::class::{ClassName, HasClasses as _};
use egui::theme::{DefaultStyle, StyleProvider};
use egui::widget_style::{ButtonStyle, StyleArgs, WidgetState};
use egui::{
    Button, Color32, CornerRadius, FontId, RichText, Stroke, TextStyle, Theme, UiKind, Visuals,
};
use serde_json::{Map, Value};

use crate::settings::{background, config};
use crate::ui::effects;

/// Whether a picture shows behind the windows (`background::set`).
static PICTURE: AtomicBool = AtomicBool::new(false);
/// How much of its own color a surface keeps over the picture.
pub(crate) const GLASS: f32 = 0.6;
/// The same over a bright scene ([`bright_scene`]).
pub(crate) const GLASS_BRIGHT: f32 = 0.82;
/// The same for the result card, nearly opaque over a background picture.
const CARD_GLASS: f32 = 0.94;
/// The result card on a light theme, where nearly opaque reads as a plain white box: close to
/// the bubbles beside it, and as see-through as its status colors stay readable.
const LIGHT_CARD_GLASS: f32 = 0.65;
/// The same for a selected segment, which often lies on a see-through button group.
const ACTIVE_GLASS: f32 = 0.4;

pub(crate) fn set_picture(shown: bool) {
    PICTURE.store(shown, Ordering::Relaxed);
}

/// The result card's fill, one surface for the picture's underside, row and expanded lists:
/// `bg_card` see-through while a window background picture shows (barely on a dark theme),
/// otherwise solid `bg_card`.
pub fn card_fill() -> Color32 {
    let picture = PICTURE.load(Ordering::Relaxed);
    let palette = PALETTE.read().unwrap_or_else(|e| e.into_inner()).1.clone();
    card_fill_for(&palette, picture)
}

fn card_fill_for(palette: &Palette, picture: bool) -> Color32 {
    if picture {
        let keep = if is_light(palette.bg_card) {
            LIGHT_CARD_GLASS
        } else {
            CARD_GLASS
        };
        palette.bg_card.gamma_multiply(keep)
    } else {
        palette.bg_card
    }
}

/// Fill behind floating picture controls: black at 60% in every theme (they sit on a picture).
pub fn overlay_fill() -> Color32 {
    Color32::from_rgba_unmultiplied(0, 0, 0, 153)
}

/// Fill behind the selected segment of a floating Before/After toggle: black at 85%.
pub fn overlay_selected_fill() -> Color32 {
    Color32::from_rgba_unmultiplied(0, 0, 0, 217)
}

/// Icons and text of floating picture controls: white in every theme.
pub fn overlay_text() -> Color32 {
    Color32::WHITE
}

/// `fill` for a card, bubble, code block or message box in a window's body: see-through while a
/// picture shows behind the window. Never for popups and modals, which cover other content.
pub fn glass(fill: Color32) -> Color32 {
    if PICTURE.load(Ordering::Relaxed) {
        fill.gamma_multiply(glass_strength())
    } else {
        fill
    }
}

/// How much of its own color such a fill keeps: more over a bright scene.
pub(crate) fn glass_strength() -> f32 {
    if bright_scene() {
        GLASS_BRIGHT
    } else {
        GLASS
    }
}

/// Whether the scene of Circuit is behind the app, also in a custom theme made from it.
pub(crate) fn bright_scene() -> bool {
    let palette = PALETTE.read().unwrap_or_else(|e| e.into_inner());
    palette.1.effect.as_deref() == Some(effects::BUILTIN_CIRCUIT)
}

/// Whether the messages of a chat lie on boxes (`message_containers`).
pub fn message_containers() -> bool {
    let palette = PALETTE.read().unwrap_or_else(|e| e.into_inner());
    palette.1.message_containers
}

/// Whether a soft accent light surrounds the message box (`message_box_glow`).
pub fn message_box_glow() -> bool {
    let palette = PALETTE.read().unwrap_or_else(|e| e.into_inner());
    palette.1.message_box_glow
}

/// Gives the text drawn in `ui` from here on the color of the user's messages.
pub fn user_text(ui: &mut egui::Ui) {
    let visuals = ui.visuals_mut();
    visuals.override_text_color = Some(text_user());
    // Bold text takes this one.
    visuals.widgets.active.fg_stroke.color = text_user();
}

/// The fill of a button at rest: `bg_button`, see-through over a picture.
pub fn button_fill() -> Color32 {
    glass(bg_button())
}

/// The fill of an active tab or a selected segment: `bg_active`, see-through over a picture unless
/// the color already is.
pub fn active_fill() -> Color32 {
    let fill = bg_active();
    if fill.is_opaque() && PICTURE.load(Ordering::Relaxed) {
        fill.gamma_multiply(ACTIVE_GLASS)
    } else {
        fill
    }
}

/// The fill and outline of a selected button in the bars: the theme's own color for it with no
/// outline, or else `fill` and `outline`.
pub fn selected_button(fill: Color32, outline: Color32) -> (Color32, Stroke) {
    let own = bg_button_selected();
    if own.a() > 0 {
        (own, Stroke::NONE)
    } else {
        (fill, Stroke::new(1.0, outline))
    }
}

/// One sRGB channel as linear light, for WCAG luminance.
pub(crate) fn linear_channel(v: u8) -> f32 {
    let v = f32::from(v) / 255.0;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// Hex of `c` as written in settings.json: `#rrggbb`, or `#rrggbbaa` when not opaque.
pub(crate) fn to_hex(c: Color32) -> String {
    // `Color32` stores premultiplied alpha; settings.json holds the straight color.
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    if a == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}

/// `#rrggbb` or `#rrggbbaa` (the `#` is optional, any case).
pub(crate) fn parse_hex(text: &str) -> Option<Color32> {
    let digits = text.trim().trim_start_matches('#');
    if !matches!(digits.len(), 6 | 8) || !digits.is_ascii() {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&digits[i..i + 2], 16).ok();
    let (r, g, b) = (byte(0)?, byte(2)?, byte(4)?);
    Some(match digits.len() {
        6 => Color32::from_rgb(r, g, b),
        _ => Color32::from_rgba_unmultiplied(r, g, b, byte(6)?),
    })
}

/// Which preset is shown (`theme_mode` in settings.json).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Mode {
    #[default]
    Dark,
    Light,
    /// Deep-sea colors with a picture behind the windows.
    Abyss,
    /// The light colors with a sunset glow behind the windows.
    Sunset,
    /// Black and crimson with veins behind the windows.
    Blood,
    Circuit,
    /// The user's own theme, where Configure with AI puts the colors it makes. Dark or light by
    /// its colors.
    Custom,
}

impl Mode {
    pub const ALL: [Mode; 7] = [
        Mode::Dark,
        Mode::Light,
        Mode::Abyss,
        Mode::Sunset,
        Mode::Blood,
        Mode::Circuit,
        Mode::Custom,
    ];

    /// The `theme_mode` value in settings.json.
    pub fn key(self) -> &'static str {
        match self {
            Mode::Dark => "dark",
            Mode::Light => "light",
            Mode::Abyss => "abyss",
            Mode::Sunset => "sunset",
            Mode::Blood => "blood",
            Mode::Circuit => "circuit",
            Mode::Custom => "custom",
        }
    }

    /// The name the menu shows.
    pub fn label(self) -> &'static str {
        match self {
            Mode::Dark => crate::i18n::t().settings.theme_dark,
            Mode::Light => crate::i18n::t().settings.theme_light,
            Mode::Abyss => crate::i18n::t().settings.theme_abyss,
            Mode::Sunset => crate::i18n::t().settings.theme_sunset,
            Mode::Blood => crate::i18n::t().settings.theme_blood,
            Mode::Circuit => crate::i18n::t().settings.theme_circuit,
            Mode::Custom => crate::i18n::t().settings.theme_custom,
        }
    }

    /// The settings.json object holding this preset's colors.
    pub fn block(self) -> &'static str {
        match self {
            Mode::Dark => "theme",
            Mode::Light => "theme_light",
            Mode::Abyss => "theme_abyss",
            Mode::Sunset => "theme_sunset",
            Mode::Blood => "theme_blood",
            Mode::Circuit => "theme_circuit",
            Mode::Custom => "theme_custom",
        }
    }

    fn egui(self) -> Theme {
        match self {
            Mode::Dark | Mode::Abyss | Mode::Blood | Mode::Circuit | Mode::Custom => Theme::Dark,
            Mode::Light | Mode::Sunset => Theme::Light,
        }
    }
}

/// The preset and palette in use; replaced when settings.json is (re)loaded.
static PALETTE: LazyLock<RwLock<(Mode, Palette)>> =
    LazyLock::new(|| RwLock::new((Mode::default(), Palette::default())));

pub fn set_palette(mode: Mode, palette: Palette) {
    let mode = match mode {
        Mode::Sunset => Mode::Light,
        Mode::Custom if is_light(palette.bg_window) => Mode::Light,
        Mode::Custom => Mode::Dark,
        preset => preset,
    };
    *PALETTE.write().unwrap_or_else(|e| e.into_inner()) = (mode, palette);
}

/// Whether `background` calls for dark text.
pub fn is_light(background: Color32) -> bool {
    let luminance = 0.2126 * linear_channel(background.r())
        + 0.7152 * linear_channel(background.g())
        + 0.0722 * linear_channel(background.b());
    // Black and white text stand out equally at this luminance.
    luminance > 0.179
}

/// The preset the interface looks like: `Light` for Sunset, and `Dark` or `Light` for the custom
/// theme by its colors.
pub fn mode() -> Mode {
    PALETTE.read().unwrap_or_else(|e| e.into_inner()).0
}

/// The key of a theme block that is not a color: the picture behind windows.
pub const BACKGROUND_KEY: &str = "background_image";
/// The key of a theme block that names its effect (`ui::effects`).
pub const EFFECT_KEY: &str = "effect";
/// The key of a theme block that says whether the messages of a chat lie on boxes.
pub const CONTAINERS_KEY: &str = "message_containers";
/// The key of a theme block that says whether the message box glows.
pub const GLOW_KEY: &str = "message_box_glow";

/// What Abyss changes from the dark preset.
const ABYSS: &[(&str, &str)] = &[
    ("bg_app", "#03090d"),
    ("bg_sidebar", "#02060a"),
    ("bg_status", "#03090d"),
    ("bg_panel", "#0c1d26"),
    ("bg_window", "#061118"),
    ("bg_selected", "#0c4650"),
    ("bg_row_selected", "#22d3c524"),
    ("bg_file", "#050e14"),
    ("bg_raised", "#0b1a22"),
    ("bg_card", "#1a242a"),
    ("bg_hover", "#132a35"),
    ("bg_button", "#0b1a22"),
    ("bg_terminal", "#040c12"),
    ("border", "#9fe8f01f"),
    ("border_strong", "#2b5260"),
    ("border_light", "#7fa3ad"),
    ("border_card", "#d9e8ec47"),
    ("text", "#d9e8ec"),
    ("text_user", "#a8f5ea"),
    ("text_muted", "#8ba6b0"),
    ("text_ignored", "#66808a"),
    ("accent", "#14a3a0"),
    ("accent_fill", "#0b7274"),
    ("accent_hover", "#22c7bd"),
    ("ok", "#4fd8c0"),
    ("ok_bg", "#0d3a3a"),
    ("indicator_ok", "#4fd8c0"),
    ("indicator_spinner", "#4fd8c0"),
    ("indicator_active", "#14a3a0"),
    ("indicator_idle", "#8ba6b0"),
    ("indicator_track", "#2b5260"),
    ("cache_fresh", "#5cc0b4"),
    ("whitespace", "#1f3640"),
    ("broadcast_bg", "#1b1830"),
    ("broadcast_border", "#54497f"),
];

/// What Blood changes from the dark preset.
const BLOOD: &[(&str, &str)] = &[
    ("bg_app", "#0a0a0a"),
    ("bg_sidebar", "#070707"),
    ("bg_status", "#090909"),
    ("bg_panel", "#141414"),
    ("bg_window", "#0c0c0c"),
    ("bg_selected", "#4b1a26"),
    ("bg_row_selected", "#dc1c3924"),
    ("bg_file", "#090909"),
    ("bg_raised", "#191816"),
    ("bg_card", "#1c1c1c"),
    ("bg_hover", "#222222"),
    ("bg_button", "#191816"),
    ("bg_button_selected", "#7d1526"),
    ("bg_terminal", "#0a0a0a"),
    ("border", "#262626"),
    ("border_strong", "#505050"),
    ("border_light", "#a8a195"),
    ("border_card", "#f1f1f147"),
    ("text", "#f2f2f2"),
    ("text_user", "#ffc2ca"),
    ("text_muted", "#a2a2a2"),
    ("text_ignored", "#686868"),
    ("accent", "#dc1f3a"),
    ("accent_fill", "#b81830"),
    ("accent_hover", "#f23652"),
    ("ok", "#9ccb7e"),
    ("ok_bg", "#1f2e17"),
    ("warn", "#d1bc8c"),
    ("warn_bg", "#2b2416"),
    ("danger", "#ff4258"),
    ("indicator_ok", "#9ccb7e"),
    ("indicator_spinner", "#9ccb7e"),
    ("indicator_active", "#dc1f3a"),
    ("indicator_warn", "#d1bc8c"),
    ("indicator_danger", "#ff4258"),
    ("indicator_idle", "#8a8a8a"),
    ("indicator_track", "#505050"),
    ("cache_fresh", "#9ccb7e"),
    ("find_match", "#db203b38"),
    ("find_current", "#ff4258"),
    ("find_block", "#dd223c26"),
    ("whitespace", "#343434"),
    ("diff_add_bg", "#202e18"),
    ("diff_del_bg", "#3b141c"),
    ("broadcast_bg", "#1c1215"),
    ("broadcast_border", "#5a2236"),
    ("chart_orange", "#d1bc8c"),
    ("chart_aqua", "#9ccb7e"),
    ("chart_yellow", "#c08a9b"),
    ("chart_magenta", "#ff4258"),
    ("chart_green", "#86b36a"),
    ("chart_violet", "#a8a195"),
];

/// What Circuit changes from the dark preset: the greens of a board, with success told from the
/// accent by its cooler tone.
const CIRCUIT: &[(&str, &str)] = &[
    ("bg_app", "#070907"),
    ("bg_sidebar", "#050705"),
    ("bg_status", "#070907"),
    ("bg_panel", "#101410"),
    ("bg_window", "#0a0c0a"),
    ("bg_selected", "#2b3f0c"),
    ("bg_row_selected", "#76b90026"),
    ("bg_file", "#080a08"),
    ("bg_raised", "#141814"),
    ("bg_card", "#181c18"),
    ("bg_hover", "#1e241d"),
    ("bg_button", "#141814"),
    ("bg_button_selected", "#35520a"),
    ("bg_terminal", "#080a08"),
    ("border", "#232a22"),
    ("border_strong", "#4c5a48"),
    ("border_light", "#9fae9a"),
    ("border_card", "#eef3ec47"),
    ("text", "#eef2ec"),
    ("text_user", "#d3f59a"),
    ("text_muted", "#a3ada0"),
    ("text_ignored", "#6d776a"),
    ("accent", "#76b900"),
    ("accent_fill", "#76b900"),
    ("accent_hover", "#8fd614"),
    ("on_accent", "#0a0f02"),
    ("ok", "#5fd6a0"),
    ("ok_bg", "#12301f"),
    ("warn", "#e3b341"),
    ("warn_bg", "#31270e"),
    ("danger", "#ff5a52"),
    ("indicator_ok", "#5fd6a0"),
    ("indicator_spinner", "#76b900"),
    ("indicator_active", "#76b900"),
    ("indicator_warn", "#e3b341"),
    ("indicator_danger", "#ff5a52"),
    ("indicator_idle", "#869082"),
    ("indicator_track", "#3d493a"),
    ("cache_fresh", "#8dbb6a"),
    ("find_match", "#76b90038"),
    ("find_current", "#8fd614"),
    ("find_block", "#76b90024"),
    ("whitespace", "#2f362e"),
    ("diff_add_bg", "#173322"),
    ("diff_del_bg", "#43191b"),
    ("broadcast_bg", "#10170f"),
    ("broadcast_border", "#3f5c22"),
    ("chart_green", "#76b900"),
    ("chart_aqua", "#2fb391"),
];

/// What Sunset changes from the light preset: darker text, which lies right on the picture in the
/// bars and the sidebar.
const SUNSET: &[(&str, &str)] = &[
    ("bg_card", "#ffffff"),
    ("text_user", "#4d0b36"),
    ("text_muted", "#2b323b"),
    ("text_ignored", "#3a424c"),
    ("accent", "#02432f"),
    ("ok", "#02432f"),
    ("warn", "#4f3100"),
    ("danger", "#7a0c14"),
];

/// Declares every color once: the key it has in settings.json's theme blocks (also the name of
/// the function that reads it) and its dark and light defaults.
macro_rules! palette {
    ($($(#[$doc:meta])* $name:ident = $dark:literal, $light:literal;)*) => {
        #[derive(Clone, Debug, PartialEq)]
        pub struct Palette {
            $(pub $name: Color32,)*
            /// The picture behind windows: a file, a web address or a shipped one; `None` is the
            /// plain `bg_window`.
            pub background_image: Option<String>,
            /// The effect drawn on the UI: a shipped one or a WGSL file.
            pub effect: Option<String>,
            /// Whether the messages of a chat lie on boxes.
            pub message_containers: bool,
            /// Whether a soft accent light surrounds the message box.
            pub message_box_glow: bool,
        }

        impl Default for Palette {
            fn default() -> Self {
                Palette::preset(Mode::Dark)
            }
        }

        impl Palette {
            /// The shipped colors of `mode`.
            pub fn preset(mode: Mode) -> Palette {
                let pick = |dark, light| {
                    let hex = match mode {
                        Mode::Dark | Mode::Abyss | Mode::Blood | Mode::Circuit | Mode::Custom => dark,
                        Mode::Light | Mode::Sunset => light,
                    };
                    parse_hex(hex).unwrap_or(Color32::MAGENTA)
                };
                let mut palette = Palette {
                    $($name: pick($dark, $light),)*
                    background_image: None,
                    effect: match mode {
                        Mode::Blood => Some(effects::BUILTIN_BLOOD.to_string()),
                        Mode::Circuit => Some(effects::BUILTIN_CIRCUIT.to_string()),
                        _ => None,
                    },
                    // Its scene is too bright and busy for text with nothing behind it.
                    message_containers: mode == Mode::Circuit,
                    // Circuit's scene already lights up the chat.
                    message_box_glow: mode != Mode::Circuit,
                };
                let (changes, picture) = match mode {
                    Mode::Abyss => (ABYSS, Some(background::BUILTIN_ABYSS)),
                    Mode::Sunset => (SUNSET, Some(background::BUILTIN_SUNSET)),
                    Mode::Blood => (BLOOD, Some(background::BUILTIN_BLOOD)),
                    Mode::Circuit => (CIRCUIT, Some(background::BUILTIN_CIRCUIT)),
                    Mode::Dark | Mode::Light | Mode::Custom => (&[][..], None),
                };
                for (key, hex) in changes {
                    palette.set_color(key, parse_hex(hex).unwrap_or(Color32::MAGENTA));
                }
                palette.background_image = picture.map(str::to_string);
                palette
            }

            /// Every color of `mode`'s preset as hex, keyed as in settings.json and in the order
            /// declared.
            pub fn default_entries(mode: Mode) -> Vec<(&'static str, String)> {
                let defaults = Palette::preset(mode);
                vec![$((stringify!($name), to_hex(defaults.$name)),)*]
            }

            /// Every color as hex, keyed as in settings.json and in the order declared.
            pub fn entries(&self) -> Vec<(&'static str, String)> {
                vec![$((stringify!($name), to_hex(self.$name)),)*]
            }

            /// The color named `key` (a settings.json key), if there is one.
            pub fn color(&self, key: &str) -> Option<Color32> {
                match key {
                    $(stringify!($name) => Some(self.$name),)*
                    _ => None,
                }
            }

            /// Sets the color named `key`; false when no color has that name.
            pub fn set_color(&mut self, key: &str, color: Color32) -> bool {
                match key {
                    $(stringify!($name) => self.$name = color,)*
                    _ => return false,
                }
                true
            }

            /// `mode`'s block of settings.json: colors missing from `map` keep the preset's;
            /// unknown keys are ignored.
            pub fn parse(mode: Mode, map: &Map<String, Value>) -> Result<Palette, String> {
                let preset = Palette::preset(mode);
                let mut palette = preset.clone();
                let block = mode.block();
                $(
                    if let Some(value) = map.get(stringify!($name)) {
                        let text = value.as_str().ok_or_else(|| {
                            format!("{block}.{} must be a hex color like \"#1a1919\"", stringify!($name))
                        })?;
                        palette.$name = parse_hex(text).ok_or_else(|| {
                            format!("{block}.{}: \"{}\" is not a hex color (#rrggbb)", stringify!($name), text)
                        })?;
                    }
                )*
                if !map.contains_key("bg_card") && palette.bg_window != preset.bg_window {
                    let tint = if is_light(palette.bg_window) {
                        Color32::BLACK
                    } else {
                        Color32::WHITE
                    };
                    let [r, g, b, _] = tint.to_srgba_unmultiplied();
                    palette.bg_card =
                        palette.bg_window.blend(Color32::from_rgba_unmultiplied(r, g, b, 20));
                }
                // On dark themes an indicator the block leaves out follows its base color when
                // the block recolors it, so recoloring `ok` or `accent` recolors the shapes too.
                // Light themes keep the light preset's, as their base colors are the dark ones
                // text needs.
                let light = matches!(mode, Mode::Light | Mode::Sunset)
                    || (mode == Mode::Custom && is_light(palette.bg_window));
                if !light {
                    for (key, base_key, base) in [
                        ("indicator_ok", "ok", palette.ok),
                        ("indicator_spinner", "ok", palette.ok),
                        ("indicator_active", "accent", palette.accent),
                        ("indicator_warn", "warn", palette.warn),
                        ("indicator_danger", "danger", palette.danger),
                        ("indicator_idle", "text_muted", palette.text_muted),
                        ("indicator_track", "border_strong", palette.border_strong),
                    ] {
                        if !map.contains_key(key) && map.contains_key(base_key) {
                            palette.set_color(key, base);
                        }
                    }
                } else if mode == Mode::Custom {
                    let light = Palette::preset(Mode::Light);
                    for key in [
                        "indicator_ok",
                        "indicator_spinner",
                        "indicator_active",
                        "indicator_warn",
                        "indicator_danger",
                        "indicator_idle",
                        "indicator_track",
                    ] {
                        if !map.contains_key(key) {
                            palette.set_color(key, light.color(key).unwrap_or(Color32::MAGENTA));
                        }
                    }
                }
                if !map.contains_key("border_card") && palette.text != preset.text {
                    let [r, g, b, _] = palette.text.to_srgba_unmultiplied();
                    palette.border_card = Color32::from_rgba_unmultiplied(r, g, b, 0x47);
                }
                // The preset's color for the user's messages goes with the preset's text.
                if !map.contains_key("text_user") && palette.text != preset.text {
                    palette.text_user = palette.text;
                }
                for (key, field) in [
                    (CONTAINERS_KEY, &mut palette.message_containers),
                    (GLOW_KEY, &mut palette.message_box_glow),
                ] {
                    match map.get(key) {
                        None => {}
                        Some(Value::Bool(on)) => *field = *on,
                        Some(_) => return Err(format!("{block}.{key} must be true or false")),
                    }
                }
                for (key, field, takes) in [
                    (
                        BACKGROUND_KEY,
                        &mut palette.background_image,
                        "a file path or a web address",
                    ),
                    (
                        EFFECT_KEY,
                        &mut palette.effect,
                        "a shipped effect or a file path",
                    ),
                ] {
                    match map.get(key) {
                        None => {}
                        Some(Value::Null) => *field = None,
                        Some(Value::String(s)) => {
                            let s = s.trim();
                            *field = (!s.is_empty()).then(|| s.to_string());
                        }
                        Some(_) => return Err(format!("{block}.{key} must be null, {takes}")),
                    }
                }
                Ok(palette)
            }
        }

        $(
            $(#[$doc])*
            pub fn $name() -> Color32 {
                PALETTE.read().unwrap_or_else(|e| e.into_inner()).1.$name
            }
        )*
    };
}

palette! {
    /// The canvas behind the panes, the sidebar panel, the top bar and the status bar.
    bg_app = "#0c0d0f", "#e3e5e9";
    /// Left sidebar panel fill: darker than `bg_window` in both modes; the canvas color in dark.
    bg_sidebar = "#0c0d0f", "#e9ebee";
    /// Bottom status bar fill: the canvas.
    bg_status = "#0c0d0f", "#e3e5e9";
    bg_panel = "#161a20", "#d8dce1";
    /// Session window frame and body.
    bg_window = "#17181b", "#f7f8fa";
    /// Selected toggles, targets and text: a jade tint.
    bg_selected = "#0b4a39", "#c9e6da";
    /// Faint fill of a selected row in the sidebar: the workspace and the focused file.
    bg_row_selected = "#10b98124", "#05966924";
    /// Frame and body of every window that is not a chat (files, terminals, Git, usage and the
    /// like); the canvas color in dark.
    bg_file = "#0c0d0f", "#f3f4f6";
    /// Inputs, the message box, chips and popups.
    bg_raised = "#1d1e22", "#ffffff";
    /// The result card at the end of a turn, and its files list.
    #[allow(dead_code)] // Read through `card_fill`, not as a standalone palette helper.
    bg_card = "#292a2d", "#e4e5e6";
    /// Hover fill, one step away from `bg_raised` and `bg_button`.
    bg_hover = "#26272c", "#dde1e6";
    /// Fill of a chip-like button at rest (dropdown triggers, toggles).
    bg_button = "#1d1e22", "#ffffff";
    /// The selected button of the top bar and the sidebar; clear for the neutral lift each has.
    bg_button_selected = "#00000000", "#00000000";
    /// The active tab pill and the selected segment of a segmented control: a lift over whatever
    /// it sits on.
    bg_active = "#ffffff14", "#ffffff";
    /// Faint fill behind inline code.
    bg_code_inline = "#ffffff12", "#0000000f";
    /// Tool and command cards and code blocks in the chat: darker than the window around them.
    bg_terminal = "#111214", "#eceef1";
    /// Hairlines and the borders of modals and menus.
    border = "#ffffff17", "#c0c5cd";
    /// Border of the message input: clearly visible against `bg_hover`.
    border_strong = "#3a3b41", "#8d949f";
    /// High-contrast outline of the user's message bubbles.
    #[allow(dead_code)] // Kept for user themes and docs after the bubbles dropped their outline.
    border_light = "#bfb9b9", "#9aa1ab";
    /// The outline of the result card.
    border_card = "#d6dae147", "#161a1f47";
    text = "#d6dae1", "#161a1f";
    /// The user's own messages in a chat.
    text_user = "#b5e8d3", "#17407a";
    text_muted = "#8a93a1", "#4a535e";
    /// Sidebar names of files and folders that `.gitignore` excludes: dimmer than `text`.
    text_ignored = "#6f7785", "#5b636e";
    /// Brand jade; links, focus and tab lines, and accent-colored text.
    accent = "#059669", "#03684c";
    /// Fill of primary buttons: darker than `accent`, so `on_accent` stays readable.
    accent_fill = "#047857", "#047857";
    /// Hover and active fills of accent widgets.
    accent_hover = "#10b981", "#065f46";
    /// Text on primary buttons.
    on_accent = "#ffffff", "#ffffff";
    ok = "#34d399", "#046b4a";
    /// Muted fill behind OK-colored text (e.g. Auto: ON), avoiding a glowing solid mint.
    ok_bg = "#123b2f", "#c7e6d8";
    warn = "#d29922", "#805000";
    /// Muted fill behind warning-colored text (the Computer Use pill while on).
    warn_bg = "#3a2d0e", "#f5e6bf";
    danger = "#f85149", "#b81e28";
    /// Status dots, spinners, rings, usage bars and the checks shield: a small shape needs a lighter color than
    /// text does, or it reads as black on a light theme. Ready, passed or plenty left.
    indicator_ok = "#34d399", "#059669";
    /// Working session spinners (tabs, sidebar, and session loading).
    indicator_spinner = "#34d399", "#059669";
    /// At work: loading spinners, the dot of a streaming session and of an unsaved file.
    indicator_active = "#059669", "#059669";
    /// Waiting on you, or getting full.
    indicator_warn = "#d29922", "#b7791f";
    /// Failed, full or recording.
    indicator_danger = "#f85149", "#d1383d";
    /// Nothing going on.
    indicator_idle = "#8a93a1", "#8a93a1";
    /// The unfilled part of a ring.
    indicator_track = "#3a3b41", "#c0c5cd";
    /// Prompt-cache "N min left" text: a muted jade readable on card fills.
    cache_fresh = "#4fae8e", "#196b4e";
    /// Find (Cmd+F) in files: every match (a faint tint), then the current word (jade, black text).
    find_match = "#cdf3e035", "#05966938";
    find_current = "#34d399", "#34d399";
    /// Find (Cmd+F) in chats: the tint behind the current message only.
    find_block = "#cdf3e02a", "#05966924";
    /// Markers for spaces and tabs in file windows (when `show_whitespace` is on): barely there.
    whitespace = "#34353a", "#bcc1ca";
    /// The line the cursor is on in file windows: a faint band across the text.
    current_line = "#ffffff0d", "#0000000b";
    diff_add_bg = "#1a3d2a", "#c9e9d2";
    diff_del_bg = "#4b1d22", "#f2d1ce";
    /// Model-to-model broadcast container fill and border in Multi-Session views.
    broadcast_bg = "#141d29", "#dae5f5";
    broadcast_border = "#2a4463", "#7ca2d4";
    /// Behind SVGs in chat and canvases in the browser: dark strokes and text stay readable.
    media_bg = "#ffffff", "#ffffff";
    claude = "#d97757", "#a14726";
    /// Usage charts, one per provider. Neighbours in this order stay apart for color-blind
    /// readers: change them together.
    chart_blue = "#5193da", "#537fbb";
    chart_orange = "#c0784e", "#ae5829";
    chart_aqua = "#0aa78f", "#0b8f77";
    chart_yellow = "#ad7c21", "#976c0f";
    chart_magenta = "#be7093", "#c1688d";
    chart_green = "#62934e", "#468249";
    chart_violet = "#897eca", "#716ab6";
}

/// QR code colors: fixed in both themes, since cameras read dark modules on a light ground.
pub const QR_LIGHT: Color32 = Color32::WHITE;
pub const QR_DARK: Color32 = Color32::BLACK;

/// Corner radii, one scale (`conventions.md`): modals, menus, popups and chart marks stay square.
/// Chips, badges and tab pills.
pub const CHIP_RADIUS: u8 = 8;
/// Buttons, dropdown triggers and segmented controls.
pub const BUTTON_RADIUS: u8 = 8;
/// Text inputs, tool rows, cards, code blocks and media.
pub const CARD_RADIUS: u8 = 10;
/// The message box: wider than the buttons it holds.
pub const MESSAGE_BOX_RADIUS: u8 = 14;
/// Panes and the sidebar panel.
pub const PANE_RADIUS: u8 = 14;

/// A pane child's fill along the pane's bottom edge: rounded only where the pane is, inside its
/// 1 pt ring.
pub fn pane_bottom_radius() -> CornerRadius {
    CornerRadius {
        nw: 0,
        ne: 0,
        sw: PANE_RADIUS - 1,
        se: PANE_RADIUS - 1,
    }
}

/// Class of a button drawn as a list row: square, with a faint fill when selected and no outline.
pub const ROW_CLASS: ClassName = ClassName::from_static("xade::row");

/// Class of a ghost icon button: no fill at rest, the hover fill under the pointer and the active
/// fill while pressed, without an outline.
pub const GHOST_CLASS: ClassName = ClassName::from_static("xade::ghost");

/// Class of a Stop button: a faint danger tint, with a soft danger border on hover and press.
pub const STOP_CLASS: ClassName = ClassName::from_static("xade::stop");

/// Class of a guest-review Stop button: a faint warn tint, with a soft warn border on hover and
/// press.
pub const WARN_STOP_CLASS: ClassName = ClassName::from_static("xade::warn_stop");

/// Class of a secondary action button (Fork, Continue as multi-session): the neutral button
/// fill at rest and the hover fill under the pointer, with a resting outline and a stronger one
/// on hover.
pub const SECONDARY_CLASS: ClassName = ClassName::from_static("xade::secondary");

/// Class of a pill button (`controls::pill_button`), made to the measure of a badge.
pub const PILL_CLASS: ClassName = ClassName::from_static("xade::pill");

/// Inside every badge and pill button.
pub const PILL_PADDING: egui::Vec2 = egui::vec2(8.0, 2.0);

/// Class of a button with its own fill: no outline at rest, a stronger outline on hover and press.
pub const TINTED_CLASS: ClassName = ClassName::from_static("xade::tinted");

/// egui's button look, rounded. Neutral text buttons are filled chips with a faint outline at
/// rest and a stronger one on hover; buttons with their own fill wear [`TINTED_CLASS`] and show
/// an outline only on hover or press. Menus, rows and ghost chrome stay borderless. Buttons are
/// styled here, not through the widget visuals, which text inputs and menus share.
struct ButtonLook;

impl StyleProvider<ButtonStyle> for ButtonLook {
    fn style(&mut self, args: &StyleArgs<'_>) -> ButtonStyle {
        let mut style: ButtonStyle = DefaultStyle.style(args);
        // `DefaultStyle` uses `TextStyle::Body`, which `chat_text` swaps for the taller chat
        // font; keep labels on `TextStyle::Button` so buttons inside chat messages stay centered.
        let color = style.atom_layout.text_style.color;
        style.atom_layout.text_style =
            egui::widget_style::TextVisuals::new(args.style, TextStyle::Button, color);
        let frame = &mut style.atom_layout.frame;
        let idle = matches!(
            args.state,
            WidgetState::Inactive | WidgetState::Noninteractive
        );
        let in_menu = args
            .stack
            .iter()
            .any(|node| matches!(node.kind(), Some(UiKind::Menu | UiKind::Popup)));
        // Menus and dropdowns are square, their rows' highlight too.
        let radius = CornerRadius::same(if in_menu { 0 } else { BUTTON_RADIUS });
        let tinted = args.classes.has_class(TINTED_CLASS.as_str());
        if tinted {
            frame.stroke.color = match args.state {
                WidgetState::Inactive | WidgetState::Noninteractive => Color32::TRANSPARENT,
                WidgetState::Hovered | WidgetState::Active => border_strong(),
            };
        } else if !in_menu {
            // Only the color: the width keeps the layout still on hover.
            // `Button::selectable` and frame-less buttons hide their frame at rest with a
            // transparent fill; keep them borderless. egui also reports an `add_enabled(false, _)`
            // button as `Inactive`, so it keeps the resting border, dimmed by egui.
            frame.stroke.color = match args.state {
                WidgetState::Noninteractive => Color32::TRANSPARENT,
                WidgetState::Inactive => {
                    if frame.fill == button_fill() {
                        border()
                    } else {
                        Color32::TRANSPARENT
                    }
                }
                WidgetState::Hovered | WidgetState::Active => border_strong(),
            };
        } else if idle {
            // Menu items stay borderless at rest; their hover look is egui's own.
            frame.stroke.color = Color32::TRANSPARENT;
        }
        if args.classes.has_class(ROW_CLASS.as_str()) {
            frame.stroke.color = Color32::TRANSPARENT;
            frame.corner_radius = radius;
            if args.classes.has_class(Button::CLASS_SELECTED.as_str()) {
                frame.fill = bg_row_selected();
            }
            return style;
        }
        if args.classes.has_class(GHOST_CLASS.as_str()) {
            frame.stroke.color = Color32::TRANSPARENT;
            frame.fill = if idle {
                Color32::TRANSPARENT
            } else if matches!(args.state, WidgetState::Hovered) {
                bg_hover()
            } else {
                active_fill()
            };
        }
        frame.corner_radius = radius;
        if args.classes.has_class(PILL_CLASS.as_str()) {
            style.atom_layout.min_size = egui::Vec2::ZERO;
            style.atom_layout.text_style =
                egui::widget_style::TextVisuals::new(args.style, TextStyle::Small, text_muted());
            let frame = &mut style.atom_layout.frame;
            frame.inner_margin = PILL_PADDING.into();
            frame.corner_radius = CornerRadius::same(CHIP_RADIUS);
            return style;
        }
        if args.classes.has_class(STOP_CLASS.as_str()) {
            frame.stroke.color = if idle {
                Color32::TRANSPARENT
            } else {
                danger().gamma_multiply(0.5)
            };
            frame.fill = danger().gamma_multiply(if idle { 0.12 } else { 0.2 });
        }
        if args.classes.has_class(WARN_STOP_CLASS.as_str()) {
            frame.stroke.color = if idle {
                Color32::TRANSPARENT
            } else {
                warn().gamma_multiply(0.5)
            };
            frame.fill = warn().gamma_multiply(if idle { 0.12 } else { 0.2 });
        }
        if args.classes.has_class(SECONDARY_CLASS.as_str()) {
            frame.stroke.color = match args.state {
                WidgetState::Noninteractive => Color32::TRANSPARENT,
                WidgetState::Inactive => border(),
                WidgetState::Hovered | WidgetState::Active => border_strong(),
            };
            frame.fill = if idle { button_fill() } else { bg_hover() };
        }
        style
    }
}

/// Applied once at startup; `refresh` then follows the configured preset.
pub fn apply(ctx: &egui::Context) {
    // Cmd+= and friends change the text size (`Action::ZoomIn`); egui's own page zoom would also
    // answer Cmd++ and rescale everything.
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
    ctx.replace_widget_theme::<ButtonStyle>(ButtonLook);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 4.0);
        // Scrollbar handles read `widgets.*.bg_fill` (our accent color) rather than `fg_stroke`.
        s.spacing.scroll.foreground_color = false;
    });
    // The default fonts from the first frame, so icons and the named families always exist;
    // `settings.json` may then pick another family.
    let defaults = config::font_definitions(Some(config::BUNDLED_FONT), config::MONO_FONT);
    ctx.set_fonts(defaults.0);
    refresh(ctx);
    set_font_size(ctx, config::DEFAULT_FONT_SIZE);
}

/// A dialog's title.
pub fn title(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text)
        .family(config::semibold_family())
        .strong()
        .size(size)
}

/// Gives the chat messages drawn in `ui` from here on more space between lines, inline code the
/// same rows as the prose, and markdown headings in them a compact size scaled from the body.
pub fn chat_text(ui: &mut egui::Ui) {
    let mut body = TextStyle::Body.resolve(ui.style());
    body.family = config::chat_family();
    let heading = FontId::new(body.size * CHAT_HEADING_SCALE, config::semibold_family());
    let code = FontId::new(
        TextStyle::Monospace.resolve(ui.style()).size,
        config::chat_code_family(),
    );
    let styles = &mut ui.style_mut().text_styles;
    styles.insert(TextStyle::Body, body);
    styles.insert(TextStyle::Monospace, code);
    styles.insert(TextStyle::Heading, heading);
}

/// Document headings (markdown preview) are this many times the body size.
const HEADING_SCALE: f32 = 1.35;
/// Headings inside chat messages: tighter than documents, so they do not dwarf the prose.
const CHAT_HEADING_SCALE: f32 = 1.18;

/// Text styles from the body size: small is 2 pt below it, code 1 pt below, headings
/// `HEADING_SCALE` times above (markdown headings are scaled from `TextStyle::Heading`).
pub fn set_font_size(ctx: &egui::Context, body: f32) {
    ctx.all_styles_mut(|s| {
        s.text_styles
            .insert(TextStyle::Body, FontId::proportional(body));
        s.text_styles
            .insert(TextStyle::Button, FontId::proportional(body));
        s.text_styles
            .insert(TextStyle::Small, FontId::proportional(body - 2.0));
        s.text_styles
            .insert(TextStyle::Monospace, FontId::monospace(body - 1.0));
        s.text_styles.insert(
            TextStyle::Heading,
            FontId::new(body * HEADING_SCALE, config::semibold_family()),
        );
    });
}

/// Re-applies the preset and palette to egui's own widgets; call after `set_palette`.
pub fn refresh(ctx: &egui::Context) {
    let mode = mode();
    ctx.set_theme(mode.egui());
    ctx.set_visuals_of(mode.egui(), visuals(mode));
}

fn visuals(mode: Mode) -> Visuals {
    let mut v = match mode {
        Mode::Dark | Mode::Abyss | Mode::Blood | Mode::Circuit | Mode::Custom => Visuals::dark(),
        Mode::Light | Mode::Sunset => Visuals::light(),
    };
    // Subpixel binning blurs vertical stems on 1x/fractional-DPI displays; snap glyphs instead.
    v.text_options.subpixel_binning = false;
    v.panel_fill = bg_panel();
    v.window_fill = bg_raised();
    v.extreme_bg_color = bg_raised();
    v.faint_bg_color = bg_panel();
    v.override_text_color = Some(text());
    v.weak_text_color = Some(text_muted());
    v.hyperlink_color = accent();
    v.code.bg_color = bg_code_inline();
    v.code.corner_radius = CornerRadius::ZERO;
    v.code.margin = egui::Margin::ZERO;
    v.window_stroke = Stroke::new(1.0, border());
    v.window_corner_radius = CornerRadius::ZERO;
    v.menu_corner_radius = CornerRadius::ZERO;
    v.selection.bg_fill = bg_selected();
    v.selection.stroke = Stroke::new(1.0, text());
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = bg_panel();
    w.noninteractive.bg_stroke = Stroke::new(1.0, border());
    w.noninteractive.fg_stroke = Stroke::new(1.0, text());
    for s in [&mut w.inactive, &mut w.open] {
        s.bg_fill = accent();
        s.weak_bg_fill = button_fill();
        s.bg_stroke = Stroke::new(1.0, border());
        s.fg_stroke = Stroke::new(1.0, text());
    }
    w.hovered.bg_fill = accent_hover();
    w.hovered.weak_bg_fill = bg_hover();
    w.hovered.bg_stroke = Stroke::new(1.0, text_muted());
    w.hovered.fg_stroke = Stroke::new(1.0, text());
    w.active.bg_fill = accent_hover();
    w.active.weak_bg_fill = accent_hover();
    w.active.bg_stroke = Stroke::new(1.0, accent_hover());
    w.active.fg_stroke = Stroke::new(1.0, text());
    for s in [
        &mut w.noninteractive,
        &mut w.inactive,
        &mut w.hovered,
        &mut w.active,
        &mut w.open,
    ] {
        // Inputs, checkboxes and combo boxes; modals and menus stay square (set above).
        s.corner_radius = CornerRadius::same(BUTTON_RADIUS);
    }
    v
}

/// Usage ring and bar color: `indicator_ok` at 0%, `indicator_warn` at 50%, `indicator_danger`
/// at 100%.
pub fn usage_color(fraction: f32) -> Color32 {
    fn lerp(a: Color32, b: Color32, t: f32) -> Color32 {
        let ch = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
        Color32::from_rgb(ch(a.r(), b.r()), ch(a.g(), b.g()), ch(a.b(), b.b()))
    }
    let f = fraction.clamp(0.0, 1.0);
    if f < 0.5 {
        lerp(indicator_ok(), indicator_warn(), f * 2.0)
    } else {
        lerp(indicator_warn(), indicator_danger(), (f - 0.5) * 2.0)
    }
}

/// The 16 ANSI colors of a terminal window, for the dark and the light preset.
pub const ANSI_DARK: [Color32; 16] = [
    Color32::from_rgb(0x2e, 0x2c, 0x2c),
    Color32::from_rgb(0xf8, 0x51, 0x49),
    Color32::from_rgb(0x3f, 0xb9, 0x50),
    Color32::from_rgb(0xd2, 0x99, 0x22),
    Color32::from_rgb(0x58, 0xa6, 0xff),
    Color32::from_rgb(0xbc, 0x8c, 0xff),
    Color32::from_rgb(0x39, 0xc5, 0xcf),
    Color32::from_rgb(0xb1, 0xba, 0xc4),
    Color32::from_rgb(0x6e, 0x76, 0x81),
    Color32::from_rgb(0xff, 0x7b, 0x72),
    Color32::from_rgb(0x56, 0xd3, 0x64),
    Color32::from_rgb(0xe3, 0xb3, 0x41),
    Color32::from_rgb(0x79, 0xc0, 0xff),
    Color32::from_rgb(0xd2, 0xa8, 0xff),
    Color32::from_rgb(0x56, 0xd4, 0xdd),
    Color32::from_rgb(0xf0, 0xf6, 0xfc),
];

pub const ANSI_LIGHT: [Color32; 16] = [
    Color32::from_rgb(0x24, 0x29, 0x2f),
    Color32::from_rgb(0xb8, 0x1e, 0x28),
    Color32::from_rgb(0x04, 0x6b, 0x4a),
    Color32::from_rgb(0x80, 0x50, 0x00),
    Color32::from_rgb(0x05, 0x50, 0xae),
    Color32::from_rgb(0x82, 0x50, 0xdf),
    Color32::from_rgb(0x0b, 0x6e, 0x75),
    Color32::from_rgb(0x57, 0x60, 0x6a),
    Color32::from_rgb(0x6e, 0x77, 0x81),
    Color32::from_rgb(0xcf, 0x22, 0x2e),
    Color32::from_rgb(0x06, 0x7a, 0x53),
    Color32::from_rgb(0x9a, 0x67, 0x00),
    Color32::from_rgb(0x09, 0x69, 0xda),
    Color32::from_rgb(0x99, 0x4c, 0xd1),
    Color32::from_rgb(0x0f, 0x7b, 0x83),
    Color32::from_rgb(0x7d, 0x85, 0x90),
];

/// A terminal cell's color as the program asked for it; `fg` picks which default applies.
pub fn terminal_color(color: vt100::Color, fg: bool) -> Color32 {
    match color {
        vt100::Color::Default if fg => text(),
        vt100::Color::Default => terminal_bg(),
        vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        vt100::Color::Idx(i @ 0..=15) => match mode() {
            Mode::Dark | Mode::Abyss | Mode::Blood | Mode::Circuit | Mode::Custom => {
                ANSI_DARK[usize::from(i)]
            }
            Mode::Light | Mode::Sunset => ANSI_LIGHT[usize::from(i)],
        },
        // The 6×6×6 color cube.
        vt100::Color::Idx(i @ 16..=231) => {
            let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
            let i = i - 16;
            Color32::from_rgb(level(i / 36), level(i / 6 % 6), level(i % 6))
        }
        vt100::Color::Idx(i) => Color32::from_gray(8 + 10 * (i - 232)),
    }
}

pub fn terminal_bg() -> Color32 {
    bg_file()
}

pub fn terminal_cursor() -> Color32 {
    accent()
}

#[cfg(test)]
mod heading_tests {
    use super::*;

    fn size(ctx: &egui::Context, style: &TextStyle) -> f32 {
        ctx.global_style().text_styles[style].size
    }

    #[test]
    fn headings_scale_with_the_body_and_chat_headings_are_tighter() {
        let ctx = egui::Context::default();
        for body in [10.0, config::DEFAULT_FONT_SIZE, 20.0] {
            set_font_size(&ctx, body);
            let heading = size(&ctx, &TextStyle::Heading);
            assert!(heading > body, "{heading} vs {body}");
            assert!((heading - body * HEADING_SCALE).abs() < 1e-4);

            let mut chat = None;
            let full = ctx.run_ui(egui::RawInput::default(), |ui| {
                chat_text(ui);
                chat = Some((
                    TextStyle::Heading.resolve(ui.style()).size,
                    TextStyle::Body.resolve(ui.style()).size,
                ));
            });
            full.drop_without_applying_deltas();
            let (chat_heading, chat_body) = chat.unwrap();
            assert!(chat_heading > chat_body, "{chat_heading} vs {chat_body}");
            assert!(chat_heading < heading, "{chat_heading} vs {heading}");
        }
    }
}

#[cfg(test)]
mod button_font_tests {
    use super::*;

    #[test]
    fn a_button_in_chat_text_keeps_the_button_font() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut families = Vec::new();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            chat_text(ui);
            ui.add(egui::Button::new("Zoom"));
        });
        fn walk(s: &egui::Shape, v: &mut Vec<egui::FontFamily>) {
            match s {
                egui::Shape::Text(t) => {
                    for sec in &t.galley.job.sections {
                        v.push(sec.format.font_id.family.clone());
                    }
                }
                egui::Shape::Vec(l) => l.iter().for_each(|s| walk(s, v)),
                _ => {}
            }
        }
        out.shapes
            .iter()
            .for_each(|c| walk(&c.shape, &mut families));
        out.textures_delta.clear();
        assert!(!families.is_empty(), "the button drew no text");
        assert!(
            families.iter().all(|f| *f != config::chat_family()),
            "a button label used the chat font: {families:?}"
        );
    }
}

#[cfg(test)]
mod button_stroke_tests {
    use super::*;

    /// The stroke color of the button `build` paints once its state has settled.
    fn stroke_color(build: impl Fn(&mut egui::Ui) -> egui::Response, hovered: bool) -> Color32 {
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut rect = None;
        let mut last = Color32::TRANSPARENT;
        // The style provider reads the previous pass's response, so settle a few frames.
        for pass in 0..4 {
            let events = if hovered && pass > 0 {
                rect.map(|r: egui::Rect| vec![egui::Event::PointerMoved(r.center())])
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let mut full = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(300.0, 120.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let response = build(ui);
                    rect = Some(response.rect);
                },
            );
            let Some(rect) = rect else {
                panic!("the button drew no response");
            };
            fn walk(shape: &egui::Shape, rect: egui::Rect, colors: &mut Vec<Color32>) {
                match shape {
                    egui::Shape::Rect(r) if r.rect == rect => colors.push(r.stroke.color),
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, rect, colors)),
                    _ => {}
                }
            }
            let mut colors = Vec::new();
            full.shapes
                .iter()
                .for_each(|c| walk(&c.shape, rect, &mut colors));
            assert_eq!(colors.len(), 1, "expected one button frame: {colors:?}");
            last = colors[0];
            full.textures_delta.clear();
        }
        last
    }

    #[test]
    fn button_borders_show_at_rest_and_stay_clean_for_tinted_and_menus() {
        assert_eq!(stroke_color(|ui| ui.button("Neutral"), false), border());
        assert_eq!(
            stroke_color(|ui| ui.button("Neutral"), true),
            border_strong()
        );
        assert_eq!(
            stroke_color(
                |ui| {
                    ui.add(
                        egui::Button::new("Tinted")
                            .fill(ok_bg())
                            .with_class(TINTED_CLASS),
                    )
                },
                false
            ),
            Color32::TRANSPARENT
        );
        assert_eq!(
            stroke_color(
                |ui| {
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .ui_stack_info(egui::UiStackInfo::new(egui::UiKind::Menu)),
                        |ui| ui.button("Menu item"),
                    )
                    .inner
                },
                false
            ),
            Color32::TRANSPARENT
        );
        for selected in [false, true] {
            assert_eq!(
                stroke_color(
                    |ui| ui.add(egui::Button::selectable(selected, "Selectable")),
                    false
                ),
                Color32::TRANSPARENT,
                "selectable selected={selected}"
            );
        }
        let rest = stroke_color(|ui| ui.button("Neutral"), false);
        let disabled = stroke_color(
            |ui| ui.add_enabled(false, egui::Button::new("Disabled")),
            false,
        );
        assert!(
            disabled.a() < rest.a() && disabled.a() > 0,
            "disabled stroke {disabled:?} is not fainter than resting {rest:?}"
        );
    }
}

#[cfg(test)]
mod usage_color_tests {
    use super::*;

    #[test]
    fn endpoints_and_midpoint() {
        assert_eq!(usage_color(0.0), ok());
        assert_eq!(usage_color(0.5), warn());
        assert_eq!(usage_color(1.0), danger());
        assert_eq!(usage_color(2.0), danger());
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod palette_tests {
    use super::*;

    #[test]
    fn the_message_box_glows_in_every_theme_but_circuit_until_one_says_otherwise() {
        for mode in Mode::ALL {
            assert_eq!(
                Palette::preset(mode).message_box_glow,
                mode != Mode::Circuit
            );
        }
        let parse = |mode, json: &str| Palette::parse(mode, &serde_json::from_str(json).unwrap());
        let on = parse(Mode::Light, r#"{"message_box_glow":true}"#).unwrap();
        assert!(on.message_box_glow);
        let off = parse(Mode::Dark, r#"{"message_box_glow":false}"#).unwrap();
        assert!(!off.message_box_glow);
        assert!(parse(Mode::Dark, r#"{"message_box_glow":"yes"}"#).is_err());
    }

    #[test]
    fn only_circuit_has_message_containers_and_any_theme_can_change_that() {
        for mode in Mode::ALL {
            let parse = |json: &str| {
                let block: Map<String, Value> = serde_json::from_str(json).unwrap();
                Palette::parse(mode, &block)
            };
            let preset = Palette::preset(mode);
            assert_eq!(preset.message_containers, mode == Mode::Circuit);
            // The color tells the user's messages from the replies.
            assert_ne!(preset.text_user, preset.text);
            let own = parse(r##"{"text":"#777777"}"##).unwrap();
            assert_eq!(own.text_user, own.text);
            for on in [true, false] {
                let set = parse(&format!(r#"{{"message_containers":{on}}}"#)).unwrap();
                assert_eq!(set.message_containers, on);
            }
            let error = parse(r#"{"message_containers":"no"}"#).unwrap_err();
            assert!(error.contains("must be true or false"), "{error}");
        }
    }

    #[test]
    fn hex_parses_with_or_without_hash_in_any_case_and_with_alpha() {
        assert_eq!(
            parse_hex("#1a1919"),
            Some(Color32::from_rgb(0x1a, 0x19, 0x19))
        );
        assert_eq!(
            parse_hex("1A1919"),
            Some(Color32::from_rgb(0x1a, 0x19, 0x19))
        );
        assert_eq!(
            parse_hex("#ff000080"),
            Some(Color32::from_rgba_unmultiplied(255, 0, 0, 0x80))
        );
        for bad in ["", "#fff", "#12345", "#gggggg", "red", "#1234567", "#é2345"] {
            assert_eq!(parse_hex(bad), None, "{bad}");
        }
        assert_eq!(to_hex(Color32::from_rgb(0x1a, 0x19, 0x19)), "#1a1919");
    }

    #[test]
    fn dark_indicators_are_their_base_colors_and_light_ones_are_lighter() {
        for mode in [Mode::Dark, Mode::Abyss] {
            let p = Palette::preset(mode);
            assert_eq!(
                [
                    p.indicator_ok,
                    p.indicator_spinner,
                    p.indicator_active,
                    p.indicator_warn
                ],
                [p.ok, p.ok, p.accent, p.warn]
            );
            assert_eq!(
                [p.indicator_danger, p.indicator_idle, p.indicator_track],
                [p.danger, p.text_muted, p.border_strong]
            );
        }
        for mode in [Mode::Light, Mode::Sunset] {
            let p = Palette::preset(mode);
            assert!(luminance(p.indicator_ok) > luminance(p.ok));
            assert!(luminance(p.indicator_spinner) > luminance(p.ok));
            assert!(luminance(p.indicator_active) > luminance(p.accent));
        }

        let custom = |json: serde_json::Value| {
            Palette::parse(Mode::Custom, json.as_object().unwrap()).unwrap()
        };
        let dark = custom(serde_json::json!({ "accent": "#112233" }));
        assert_eq!(dark.indicator_active, dark.accent);
        let light = custom(serde_json::json!({ "bg_window": "#ffffff", "accent": "#112233" }));
        assert_eq!(
            light.indicator_active,
            Palette::preset(Mode::Light).indicator_active
        );
    }

    #[test]
    fn the_default_palette_round_trips_through_its_settings_block() {
        for mode in Mode::ALL {
            let map: Map<String, Value> = Palette::default_entries(mode)
                .into_iter()
                .map(|(key, hex)| (key.to_string(), hex.into()))
                .collect();
            assert!(map
                .values()
                .all(|v| v.as_str().is_some_and(|s| s.starts_with('#'))));
            let preset = Palette::preset(mode);
            let pictured = matches!(
                mode,
                Mode::Abyss | Mode::Sunset | Mode::Blood | Mode::Circuit
            );
            assert_eq!(preset.background_image.is_some(), pictured);
            assert_eq!(Palette::parse(mode, &map).unwrap(), preset);
            assert_eq!(Palette::parse(mode, &Map::new()).unwrap(), preset);
            assert!(luminance(preset.bg_sidebar) < luminance(preset.bg_window));
        }
        let p = Palette::default();
        assert_eq!(p, Palette::preset(Mode::Dark));
        assert_eq!(to_hex(p.bg_window), "#17181b");
        // File windows sit a step darker than session windows.
        assert!(luminance(p.bg_file) < luminance(p.bg_window));
    }

    /// WCAG relative luminance of an opaque color.
    fn luminance(c: Color32) -> f32 {
        let linear = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(c.r()) + 0.7152 * linear(c.g()) + 0.0722 * linear(c.b())
    }

    #[test]
    fn sunset_text_is_readable_on_the_sky() {
        let p = Palette::preset(Mode::Sunset);
        // The blue behind the ends of the bottom bar, as drawn.
        let sky = Color32::from_rgb(139, 171, 203);
        let contrast = |c| (luminance(sky) + 0.05) / (luminance(c) + 0.05);
        for c in [p.text, p.text_muted, p.accent, p.ok, p.warn, p.danger] {
            assert!(contrast(c) >= 4.5, "{} {}", to_hex(c), contrast(c));
        }
        assert!(contrast(p.text_ignored) >= 4.0);
    }

    #[test]
    fn the_light_preset_keeps_text_readable_on_its_surfaces() {
        let p = Palette::preset(Mode::Light);
        let contrast = |a, b| {
            let (a, b) = (luminance(a), luminance(b));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        };
        let surfaces = [
            p.bg_app,
            p.bg_sidebar,
            p.bg_status,
            p.bg_panel,
            p.bg_window,
            p.bg_selected,
            p.bg_file,
            p.bg_raised,
            p.bg_hover,
            p.bg_button,
            p.bg_terminal,
            p.diff_add_bg,
            p.diff_del_bg,
            p.broadcast_bg,
        ];
        for bg in surfaces {
            assert!(contrast(p.text, bg) >= 7.0, "text on {}", to_hex(bg));
        }
        for bg in [
            p.bg_app,
            p.bg_sidebar,
            p.bg_window,
            p.bg_raised,
            p.bg_terminal,
        ] {
            for fg in [p.text_muted, p.accent, p.ok, p.warn, p.danger, p.claude] {
                let (fg_hex, bg_hex) = (to_hex(fg), to_hex(bg));
                assert!(contrast(fg, bg) >= 4.4, "{fg_hex} on {bg_hex}");
            }
        }
        assert!(contrast(p.on_accent, p.accent_fill) >= 4.5);
        assert!(contrast(p.on_accent, p.danger) >= 4.5);
        assert!(contrast(p.ok, p.ok_bg) >= 4.0);
        assert!(contrast(p.warn, p.warn_bg) >= 4.0);
    }

    #[test]
    fn the_terminal_colors_are_readable_in_both_presets() {
        for (mode, ansi) in [
            (Mode::Dark, ANSI_DARK),
            (Mode::Light, ANSI_LIGHT),
            (Mode::Abyss, ANSI_DARK),
            (Mode::Blood, ANSI_DARK),
            (Mode::Circuit, ANSI_DARK),
        ] {
            let bg = Palette::preset(mode).bg_file;
            // Black (0 and 8) is meant to sit close to the background.
            for i in (1..8).chain(9..16) {
                let (a, b) = (luminance(ansi[i]), luminance(bg));
                let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(contrast >= 3.0, "{mode:?} ANSI {i}: {contrast}");
            }
        }
    }

    #[test]
    fn card_surface_over_a_background_picture_keeps_text_and_status_colors_readable() {
        let luminance = |c: Color32| {
            0.2126 * linear_channel(c.r())
                + 0.7152 * linear_channel(c.g())
                + 0.0722 * linear_channel(c.b())
        };
        let contrast = |a: Color32, b: Color32| {
            let (a, b) = (luminance(a), luminance(b));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        };
        for mode in [
            Mode::Dark,
            Mode::Light,
            Mode::Abyss,
            Mode::Sunset,
            Mode::Blood,
            Mode::Circuit,
        ] {
            let p = Palette::preset(mode);
            let fill = card_fill_for(&p, true);
            let mut worst = [f32::MAX; 5];
            for g in 0..=255u8 {
                let pixel = Color32::from_rgb(g, g, g);
                if contrast(pixel, p.text) < 4.5 || contrast(pixel, p.text_muted) < 3.0 {
                    continue;
                }
                let over = pixel.blend(fill);
                for (slot, fg) in
                    worst
                        .iter_mut()
                        .zip([p.text, p.text_muted, p.ok, p.warn, p.danger])
                {
                    *slot = slot.min(contrast(fg, over));
                }
            }
            assert!(
                worst[0] >= 4.5 && worst[1] >= 4.5,
                "{mode:?}: text {:.2} muted {:.2}",
                worst[0],
                worst[1]
            );
            for (label, ratio) in ["ok", "warn", "danger"].into_iter().zip(worst[2..].iter()) {
                assert!(*ratio >= 4.0, "{mode:?}: {label} contrast {ratio:.2}");
            }

            let over = p.bg_window.blend(card_fill_for(&p, false));
            let flat: Vec<f32> = [p.text, p.text_muted, p.ok, p.warn, p.danger]
                .into_iter()
                .map(|fg| contrast(fg, over))
                .collect();
            assert!(
                flat[0] >= 4.5 && flat[1] >= 4.5,
                "{mode:?} no picture: text {:.2} muted {:.2}",
                flat[0],
                flat[1]
            );
            for (label, ratio) in ["ok", "warn", "danger"].into_iter().zip(flat[2..].iter()) {
                assert!(
                    *ratio >= 4.0,
                    "{mode:?} no picture: {label} contrast {ratio:.2}"
                );
            }
        }
    }

    #[test]
    fn a_partial_block_overrides_only_what_it_names() {
        let map = serde_json::json!({"bg_window": "#342c2c", "unknown": 1});
        let p = Palette::parse(Mode::Dark, map.as_object().unwrap()).unwrap();
        assert_eq!(p.bg_window, Color32::from_rgb(0x34, 0x2c, 0x2c));
        assert_eq!(p.bg_raised, Palette::default().bg_raised);
    }

    #[test]
    fn saved_themes_get_card_fallbacks_and_explicit_values_win() {
        let map = serde_json::json!({"bg_window": "#f7f8fa", "text": "#101114"});
        let p = Palette::parse(Mode::Custom, map.as_object().unwrap()).unwrap();
        assert_eq!(p.bg_card.to_srgba_unmultiplied()[3], 255);
        assert!(is_light(p.bg_card));
        assert_eq!(
            p.border_card,
            Color32::from_rgba_unmultiplied(0x10, 0x11, 0x14, 0x47)
        );

        let map = serde_json::json!({
            "bg_window": "#f7f8fa",
            "bg_card": "#123456",
            "text": "#101114",
            "border_card": "#abcdef80",
        });
        let p = Palette::parse(Mode::Custom, map.as_object().unwrap()).unwrap();
        assert_eq!(p.bg_card, Color32::from_rgb(0x12, 0x34, 0x56));
        assert_eq!(
            p.border_card,
            Color32::from_rgba_unmultiplied(0xab, 0xcd, 0xef, 0x80)
        );

        let empty = serde_json::Map::new();
        assert_eq!(
            Palette::parse(Mode::Dark, &empty).unwrap(),
            Palette::preset(Mode::Dark)
        );
    }

    #[test]
    fn a_bad_color_names_its_key() {
        let map = serde_json::json!({"accent": "green"});
        let e = Palette::parse(Mode::Dark, map.as_object().unwrap()).unwrap_err();
        assert!(e.contains("theme.accent") && e.contains("green"), "{e}");
        let map = serde_json::json!({"text": 5});
        assert!(Palette::parse(Mode::Dark, map.as_object().unwrap())
            .unwrap_err()
            .contains("theme.text"));
        let map = serde_json::json!({"text": 5});
        assert!(Palette::parse(Mode::Light, map.as_object().unwrap())
            .unwrap_err()
            .contains("theme_light.text"));
    }
}
