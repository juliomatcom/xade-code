//! Pure engine behind Configure with AI: prompt building, reply parsing, schema validation,
//! patch merging, contrast checks, visual-patch filtering and config diffs.

use std::path::Path;

use std::collections::{BTreeMap, BTreeSet};

use egui::Color32;
use serde_json::{Map, Value};

use crate::settings::config::{config_json_value, defaults_schema, Config};
use crate::settings::theme::{self, Mode, Palette};
use crate::ui::effects::Current;

/// Top-level settings keys applied to the live app as a visual preview before Save.
pub const VISUAL_KEYS: &[&str] = &[
    "theme",
    "theme_light",
    "theme_abyss",
    "theme_sunset",
    "theme_blood",
    "theme_circuit",
    "theme_custom",
    "theme_mode",
    "animations_3d",
    "font_family",
    "code_font_family",
    "font_size",
    "language",
    "show_whitespace",
    "word_wrap",
    "show_fps",
    "input_break_all",
    "terminal_transparency",
];

/// Whether `path` (a top-level key or a dotted nested path) is part of the visual preview.
pub fn is_visual_key(path: &str) -> bool {
    let top = path.split('.').next().unwrap_or(path);
    VISUAL_KEYS.contains(&top)
}

/// Parses `/config [request]`: `Some("")` for bare `/config`, `Some(request)` for `/config <text>`,
/// and `None` for anything else such as `/configx`.
pub fn parse_config_slash_cmd(text: &str) -> Option<&str> {
    let text = text.trim_start();
    let rest = text.strip_prefix("/config")?;
    if rest.is_empty() {
        return Some("");
    }
    if rest.starts_with(char::is_whitespace) {
        Some(rest.trim())
    } else {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeatureRequest {
    pub title: String,
    pub body: String,
}

/// A `/config [request]` command from a chat composer: the request (None when bare) and the
/// session's fallback provider/model/effort.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigCommand {
    pub request: Option<String>,
    pub fallback: Option<(xade_core::ProviderId, String, xade_core::Effort)>,
}

/// A pre-filled GitHub feature request URL anchored to this repository. Title and body are
/// redacted and percent-encoded; the title is capped at 120 characters and the encoded URL is
/// capped like the error report URL.
pub fn feature_request_url(req: &FeatureRequest) -> String {
    const TITLE_CHARS: usize = 120;
    let base = format!("{}/issues/new", env!("CARGO_PKG_REPOSITORY"));
    let home = dirs::home_dir();
    let title = crate::app::errors::redact(&req.title, home.as_deref());
    let title: String = title.chars().take(TITLE_CHARS).collect();
    let body = crate::app::errors::redact(&req.body, home.as_deref());
    crate::app::errors::build_url(&base, &title, &body, crate::app::errors::MAX_URL_LEN)
}

#[derive(Clone, Debug, PartialEq)]
pub struct AiReply {
    pub changes: Map<String, Value>,
    pub note: String,
    pub feature_request: Option<FeatureRequest>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeDiff {
    pub path: String,
    pub old: String,
    pub new: String,
    pub visual: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnSummary {
    pub request: String,
    pub note: String,
    pub undone: bool,
}

/// How a reply gives `background_image`; `background::resolve_reply` turns it into a file.
const BACKGROUND_RULES: &str = "\
- `background_image` in a theme block is the picture behind windows. In a reply it can be: \
`\"search:<2 to 4 English words>\"` for a photo or artwork from the internet (Xade searches openly licensed images and downloads one; never invent an image address; for a dark theme add a word such as night or dark), \
a complete `<svg ...>` string you draw yourself, a web address or file path the user gave you, `\"builtin:abyss\"` (dark jellyfish), `\"builtin:sunset\"` (soft sunset glow in a blue sky), `\"builtin:blood\"` (crimson veins on black), `\"builtin:circuit\"` (a dark green computer board), or null for a plain color.\n\
- Set `background_image` when the user asks for a background, and with every whole new theme unless they want it plain. Use a search when they want a photo, a real subject or something from the internet; otherwise draw an SVG in the theme's own colors.\n\
- A drawn background is `viewBox=\\\"0 0 1600 1000\\\"` with `preserveAspectRatio=\\\"xMidYMid slice\\\"`, fills the whole canvas, uses gradients, blur and simple shapes, has no text, scripts or external images, and stays under 6000 characters. Keep it calm, and close to `bg_window` near the bottom, where the message box is.\n\
- Xade itself dims the picture so text stays readable; do not promise how bright it looks, and do not repeat the image credit, which Xade adds to the note.\n\
- If the user wants another picture, search again with the same words to get the next result, or other words for a different subject.\n\n";

/// How a reply gives `effect`; `resolve_effects` turns its code into a file.
const EFFECT_RULES: &str = "\
- `effect` in a theme block is the moving effect drawn on the UI. In a reply it can be the complete WGSL code of one, as a JSON string (Xade checks it and saves it to a file), a shipped name (`\"builtin:blood\"`, `\"builtin:circuit\"`, `\"builtin:embers\"`, `\"builtin:stars\"`), a file path the user gave you, or null for none.\n\
- Users call these 3D surfaces, 3D effects or animations. Write one when they ask for something that moves, drips, falls, burns or glows on a part of the app, and find that part in the table of \"3D surfaces and effects\". For a whole new theme set it to null, unless they want one or the current effect still suits it.\n\
- To change the current effect, start from its code below, change only what was asked, keep what it does on the other surfaces, and send the whole new code. If it does not work, fix the error given with it; if it is too slow, do less for every pixel: fewer `splash`, `fbm` and layers, and return early where nothing is drawn.\n\
- If `animations_3d` is false and they want to see an effect, also set it to true and say so in the note. To only turn effects off, set it to false and keep `effect`.\n\
- When they ask what can be animated or changed, leave `changes` empty and list the surfaces in the note in plain words, with two short requests they could make.\n\
- A part of the app that is not in the table cannot be drawn on: say so, offer the nearest surface that is, and fill `feature_request`.\n\
- Follow \"Write your own effect\" in the documentation exactly: only the functions, constants and `fx` values listed there exist, loops are refused, and `active` is a reserved word in WGSL. Prefer the helpers: `hang` for liquid that gathers under a border before it drips, `impact` for a drop landing on one and `run_off` for liquid that gathers on a border, creeps to the nearer side and drips off, or `puddle` when several drops fill it first. Liquid gathers slowly before it moves.\n\
- It must look right in any window, from a small one to an ultrawide: place things by a surface, or with `fit` and `stretch`, never at fixed positions.\n\
- The window, the sidebar, the background and the switch in the top bar (`quota`) run on a clock of their own, so never try to time one with another. For several things on one of them, such as every project or message, give each its own delay from `hash21`, so they do not move in step.\n\
- Give it `@every` with a rest at least as long as the run, unless the user wants it never to stop or it is `@on background`, such as a sky, rain or fog, which looks broken when it comes and goes: keep that slow, sparse and cheap to draw. \"Background\" with something that moves is `effect`; a still picture is `background_image`, and both can be on together, unless the effect is a whole scene of its own: then add `@replaces background_image`. Keep it small and subtle: people read and type over it. Use `fx.accent` or a color of the theme.\n\
- An effect can show how busy the computer is (`fx.load`, `fx.flow`, `core_band`, `usage_color`) and what each provider does (`fx.providers`, `provider_place`, `provider_logo`). Draw a value of -1 unlit, and move things by `fx.flow`, never by `fx.time` times a load. Under a bright scene that fills the whole app, set `message_containers` to true, so chats stay readable over it.\n\n";

/// Blocking: turns the effects the reply `raw` gives into files of the data folder. One that does
/// not work rejects the whole reply, so the model gets the error and tries again; on its
/// `last_try` the effect is left out and the note says why.
pub fn resolve_effects(raw: String, data_dir: &Path, last_try: bool) -> String {
    let Ok(mut reply) = serde_json::from_str::<Value>(extract_json(&raw)) else {
        return raw;
    };
    let mut failed = None;
    for mode in Mode::ALL {
        let Some(block) = reply
            .get_mut("changes")
            .and_then(|c| c.get_mut(mode.block()))
            .and_then(Value::as_object_mut)
        else {
            continue;
        };
        let Some(given) = block.get(theme::EFFECT_KEY).and_then(Value::as_str) else {
            continue;
        };
        match crate::ui::effects::keep(given.trim(), data_dir) {
            Ok(path) => {
                block.insert(theme::EFFECT_KEY.into(), path.into());
            }
            Err(e) if !last_try => {
                let error = format!("{}.{}: {e}", mode.block(), theme::EFFECT_KEY);
                return serde_json::json!({ REJECTED_KEY: error }).to_string();
            }
            Err(e) => {
                block.remove(theme::EFFECT_KEY);
                failed = Some(e);
            }
        }
        if block.is_empty() {
            if let Some(changes) = reply.get_mut("changes").and_then(Value::as_object_mut) {
                changes.remove(mode.block());
            }
        }
    }
    if let (Some(error), Some(reply)) = (failed, reply.as_object_mut()) {
        let note = reply.get("note").and_then(Value::as_str).unwrap_or("");
        let why = (crate::i18n::t().settings.effect_failed)(&error);
        let note = format!("{note}\n{why}").trim().to_string();
        reply.insert("note".into(), note.into());
    }
    reply.to_string()
}

/// Set by `resolve_effects` in place of a reply: why it cannot be used.
const REJECTED_KEY: &str = "rejected";

/// The prompt for one Configure with AI turn, embedding the docs, current settings, defaults
/// schema, previous turns and the optional retry error.
pub fn build_prompt(
    current_json: &str,
    defaults_json: &str,
    current_mode: Mode,
    current_effect: Option<&Current>,
    history: &[TurnSummary],
    request: &str,
    retry_error: Option<&str>,
) -> String {
    let mut out = String::new();
    out.push_str("You are the settings assistant inside Xade Code. Configure settings.json for the user.\n\n");
    out.push_str("Rules:\n");
    out.push_str(
        "- Answer only from the settings documentation and schema below. Do not use any tools.\n",
    );
    out.push_str("- Reply with one JSON object and nothing else: {\"changes\": {...}, \"note\": \"...\", \"feature_request\": {\"title\": \"...\", \"body\": \"...\"} | null}.\n");
    out.push_str("- \"changes\" is a partial settings.json object with only the keys to change. Leave it empty ({}) for questions or clarifications.\n");
    out.push_str(
        "- \"note\" is a short user-facing explanation, including questions or clarifications.\n",
    );
    out.push_str("- \"feature_request\" is null unless the user asks for a setting or capability Xade does not support (or only partly supports). Then explain in \"note\" that it is not supported yet, recommend opening a feature request or issue on GitHub, and fill \"title\" and \"body\" concisely with no personal details, no file paths and no current settings. A feature request can appear alone or together with changes for a partly supported request.\n");
    out.push_str(
        "- To reset a key to its default, send the default value from the schema below.\n",
    );
    out.push_str("- `null` is a literal value (for example a key whose default is null), never a delete instruction.\n");
    out.push_str(
        "- Colors, `background_image`, `effect`, `message_containers` and `message_box_glow` always go in `theme_custom`, with `\"theme_mode\": \"custom\"`: it is the user's own theme, and Dark, Light, Abyss, Sunset Light, Blood and Circuit stay as they are. Colors you leave out keep what the user sees now (the current theme block below). Send another theme block only to put it back to its defaults.\n",
    );
    out.push_str(
        "- Code syntax highlighting uses fixed themes per mode; it is not configurable.\n",
    );
    out.push_str("- All changes are proposals until the user presses Save; never claim in the note that something was saved.\n");
    out.push_str("- Every changed key must exist in the defaults schema, with the exact key name and block nesting.\n");
    out.push_str("- When asked for a whole theme, set every color in the block that should change (backgrounds, `text`, `text_user`, `text_muted`, `text_ignored`, borders, accents, selection and diff colors), not just a few.\n");
    out.push_str("- `message_containers` in a theme block is true or false: the boxes, bubbles or containers behind chat messages. Set it to true when they ask for them, and to false to remove them or make them transparent. Without them give `text_user` a soft tint that is easy to tell from `text`, unless they want one color, as the boxes no longer tell their messages from the replies.\n");
    out.push_str("- `message_box_glow` in a theme block is true or false: the wide, soft halo of the `accent` color behind the message box.\n");
    out.push_str(BACKGROUND_RULES);
    out.push_str(EFFECT_RULES);
    out.push_str("## Settings documentation\n\n");
    out.push_str(include_str!("../../../../docs/settings.md"));
    out.push_str("\n\n## Current mode\n\n");
    out.push_str(current_mode.block());
    out.push_str(" (");
    out.push_str(current_mode.key());
    out.push_str(")\n\n");
    push_effect(&mut out, current_effect);
    out.push_str("## Current settings.json\n\n```json\n");
    out.push_str(current_json);
    out.push_str("\n```\n\n## Defaults schema (all valid keys)\n\n```json\n");
    out.push_str(defaults_json);
    out.push_str("\n```\n\n");
    if !history.is_empty() {
        out.push_str("## Earlier turns\n\n");
        for turn in history {
            out.push_str("- Request: ");
            out.push_str(&turn.request);
            out.push_str("\n  Note: ");
            out.push_str(&turn.note);
            if turn.undone {
                out.push_str(" (undone)");
            }
            out.push('\n');
        }
        out.push('\n');
    }
    out.push_str("## Current request\n\n");
    out.push_str(request);
    out.push_str("\n\nReturn the JSON object now.");
    if let Some(error) = retry_error {
        out.push_str("\n\nYour previous reply was rejected with this error: ");
        out.push_str(error);
        out.push_str("\nFix it and return the JSON object only.");
    }
    out
}

/// The effect in use with its code, so a change starts from it, or an example when there is none.
fn push_effect(out: &mut String, current: Option<&Current>) {
    out.push_str("## Current effect\n\n");
    let code = match current {
        Some(current) => {
            out.push_str(&format!("`effect` is `{}`.", current.name));
            if !current.shown {
                out.push_str(" It is not shown, because `animations_3d` is false.");
            }
            if let Some(problem) = &current.problem {
                out.push_str(&format!(" It does not work: {problem}."));
            }
            match &current.code {
                Some(_) if current.name == crate::ui::effects::BUILTIN_CIRCUIT => {
                    out.push_str(" It is a scene with pictures of its own, so its code cannot be changed: keep it by its name, or write another effect. The code of builtin:blood, as an example:");
                    crate::ui::effects::BLOOD
                }
                Some(code) => {
                    out.push_str(" Its code:");
                    code.as_str()
                }
                None => {
                    out.push_str(" Its code could not be read, so ask before replacing it. The code of builtin:blood, as an example:");
                    crate::ui::effects::BLOOD
                }
            }
        }
        None => {
            out.push_str("None is on. The code of builtin:blood, as an example:");
            crate::ui::effects::BLOOD
        }
    };
    out.push_str("\n\n```wgsl\n");
    out.push_str(code);
    out.push_str("\n```\n\n");
}

/// Extracts the JSON object from `raw`: first `{` to last `}`, which also handles fenced
/// replies and code fences inside string values.
pub(crate) fn extract_json(raw: &str) -> &str {
    let trimmed = raw.trim();
    match (trimmed.find('{'), trimmed.rfind('}')) {
        (Some(start), Some(end)) if start < end => &trimmed[start..=end],
        _ => trimmed,
    }
}

/// Parses the model's JSON reply.
pub fn parse_reply(raw: &str) -> Result<AiReply, String> {
    let value: Value = serde_json::from_str(extract_json(raw))
        .map_err(|e| format!("reply is not valid JSON ({e})"))?;
    let obj = value.as_object().ok_or("reply must be a JSON object")?;
    if let Some(error) = obj.get(REJECTED_KEY).and_then(Value::as_str) {
        return Err(error.to_owned());
    }
    let changes = match obj.get("changes") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => return Err("changes must be an object".into()),
    };
    let note = match obj.get("note") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(_) => return Err("note must be a string".into()),
    };
    let feature_request = match obj.get("feature_request") {
        None | Some(Value::Null) => None,
        Some(Value::Object(map)) => {
            let title = map
                .get("title")
                .and_then(Value::as_str)
                .ok_or("feature_request.title must be a string")?;
            let body = map
                .get("body")
                .and_then(Value::as_str)
                .ok_or("feature_request.body must be a string")?;
            let title = title.trim();
            if title.is_empty() {
                return Err("feature_request.title must not be empty".into());
            }
            Some(FeatureRequest {
                title: title.to_string(),
                body: body.trim().to_string(),
            })
        }
        Some(_) => return Err("feature_request must be an object or null".into()),
    };
    if changes.is_empty() && note.trim().is_empty() && feature_request.is_none() {
        return Err("reply has no changes, note or feature request".into());
    }
    Ok(AiReply {
        changes,
        note,
        feature_request,
    })
}

/// What `into_custom` made of a reply.
pub struct CustomTheme {
    /// The palette the custom theme starts from.
    pub base: Palette,
    /// The reply's changes with only the colors it named, for `check_contrast`.
    pub asked: Map<String, Value>,
}

/// Moves the colors `changes` sets for the theme in use into `theme_custom` and switches to it, so
/// the shipped themes stay as they are. The rest of the custom theme is what the user sees now.
/// `None` when `changes` makes no theme; putting a shipped one back to its defaults is not one.
pub fn into_custom(changes: &mut Map<String, Value>, current: &Config) -> Option<CustomTheme> {
    let asked_mode = changes.get("theme_mode").and_then(Value::as_str);
    let mode = Mode::ALL
        .into_iter()
        .find(|m| asked_mode == Some(m.key()))
        .unwrap_or(current.theme_mode);
    let custom = Mode::Custom.block();
    let source = if changes.contains_key(custom) {
        custom
    } else {
        mode.block()
    };
    let Some(Value::Object(colors)) = changes.get(source) else {
        return None;
    };
    if colors.is_empty() || (source != custom && resets(colors, mode)) {
        return None;
    }
    let colors = colors.clone();
    let seen = if source == custom {
        current.theme_mode
    } else {
        mode
    };
    let mut base = current.palette_of(seen).clone();
    // A light theme asked for on a dark one (or the reverse) starts from the preset that suits it.
    let window = colors
        .get("bg_window")
        .and_then(Value::as_str)
        .and_then(theme::parse_hex);
    if let Some(window) = window.filter(|w| theme::is_light(*w) != theme::is_light(base.bg_window))
    {
        base = Palette::preset(if theme::is_light(window) {
            Mode::Light
        } else {
            Mode::Dark
        });
    }
    changes.remove(source);
    changes.insert("theme_mode".into(), Mode::Custom.key().into());
    let mut asked = changes.clone();
    asked.insert(custom.into(), Value::Object(colors.clone()));
    let mut whole: Map<String, Value> = base
        .entries()
        .into_iter()
        .map(|(key, hex)| (key.to_string(), hex.into()))
        .collect();
    whole.insert(
        theme::BACKGROUND_KEY.into(),
        base.background_image.clone().into(),
    );
    whole.insert(theme::EFFECT_KEY.into(), base.effect.clone().into());
    whole.insert(theme::CONTAINERS_KEY.into(), base.message_containers.into());
    whole.insert(theme::GLOW_KEY.into(), base.message_box_glow.into());
    // The user's messages follow the text color unless they had one of their own.
    if let Some(text) = colors.get("text").filter(|_| base.text_user == base.text) {
        whole.insert("text_user".into(), text.clone());
    }
    whole.extend(colors);
    changes.insert(custom.into(), Value::Object(whole));
    Some(CustomTheme { base, asked })
}

/// Whether every value of `colors` is what `mode` ships with.
fn resets(colors: &Map<String, Value>, mode: Mode) -> bool {
    let preset = Palette::preset(mode);
    Palette::parse(mode, colors).is_ok_and(|palette| palette == preset)
}

/// Recursively rejects keys in `patch` that are not in `schema` (a defaults `config_json` map).
pub fn validate_keys(
    patch: &Map<String, Value>,
    schema: &Map<String, Value>,
) -> Result<(), String> {
    validate_keys_at(patch, schema, "")
}

fn validate_keys_at(
    patch: &Map<String, Value>,
    schema: &Map<String, Value>,
    prefix: &str,
) -> Result<(), String> {
    for (key, value) in patch {
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        let Some(expected) = schema.get(key) else {
            return Err(format!("unknown setting `{path}`"));
        };
        if let Value::Object(schema_child) = expected {
            let Value::Object(child) = value else {
                return Err(format!("`{path}` must be an object of settings"));
            };
            validate_keys_at(child, schema_child, &path)?;
        }
    }
    Ok(())
}

/// Deep-merges `patch` into `base`. Nested objects merge key by key; `null` is stored literally.
pub fn merge_patch(base: &mut Map<String, Value>, patch: &Map<String, Value>) {
    for (key, value) in patch {
        match (base.get_mut(key), value) {
            (Some(Value::Object(base_obj)), Value::Object(patch_obj)) => {
                merge_patch(base_obj, patch_obj);
            }
            _ => {
                base.insert(key.clone(), value.clone());
            }
        }
    }
}

const TEXT_MIN_CONTRAST: f32 = 4.5;
const MUTED_TEXT_MIN_CONTRAST: f32 = 3.0;
const ON_ACCENT_MIN_CONTRAST: f32 = 3.0;
const TEXT_BACKGROUNDS: &[&str] = &[
    "bg_app",
    "bg_sidebar",
    "bg_panel",
    "bg_window",
    "bg_file",
    "bg_raised",
    "bg_card",
    "bg_button",
];
/// Behind the user's messages, with and without containers.
const USER_TEXT_BACKGROUNDS: &[&str] = &["bg_window", "bg_hover"];
const ACCENT_BACKGROUNDS: &[&str] = &["accent", "accent_fill", "danger"];

/// Checks contrast only for color pairs touched by `patch`'s theme blocks.
/// Alpha-filled keys (`bg_active`, `bg_row_selected`, `bg_code_inline`) are never checked.
/// Reports every failing pair (and any touched non-opaque checked color, once) in one error.
pub fn check_contrast(cfg: &Config, patch: &Map<String, Value>) -> Result<(), String> {
    let mut errors = Vec::new();
    for (block, palette) in Mode::ALL.map(|mode| (mode.block(), cfg.palette_of(mode))) {
        let Some(Value::Object(touched)) = patch.get(block) else {
            continue;
        };
        for key in ["text", "text_user", "text_muted", "on_accent"]
            .into_iter()
            .chain(TEXT_BACKGROUNDS.iter().copied())
            .chain(ACCENT_BACKGROUNDS.iter().copied())
        {
            if !touched.contains_key(key) {
                continue;
            }
            if let Some(color) = palette.color(key) {
                if color.to_srgba_unmultiplied()[3] < 255 {
                    errors.push(format!(
                        "{block}.{key} must be opaque (no alpha) to check contrast"
                    ));
                }
            }
        }
        let touched_key = |key: &str| touched.contains_key(key);
        let opaque = |color: Color32| color.to_srgba_unmultiplied()[3] == 255;
        for (fg_key, min_contrast, backgrounds) in [
            ("text", TEXT_MIN_CONTRAST, TEXT_BACKGROUNDS),
            ("text_user", TEXT_MIN_CONTRAST, USER_TEXT_BACKGROUNDS),
            ("text_muted", MUTED_TEXT_MIN_CONTRAST, TEXT_BACKGROUNDS),
        ] {
            for bg in backgrounds {
                if !(touched_key(fg_key) || touched_key(bg)) {
                    continue;
                }
                let Some(fg_color) = palette.color(fg_key) else {
                    continue;
                };
                let Some(bg_color) = palette.color(bg) else {
                    continue;
                };
                if !(opaque(fg_color) && opaque(bg_color)) {
                    continue;
                }
                check_pair(
                    block,
                    fg_key,
                    fg_color,
                    bg,
                    bg_color,
                    min_contrast,
                    &mut errors,
                );
            }
        }
        for bg in ACCENT_BACKGROUNDS {
            if !(touched_key("on_accent") || touched_key(bg)) {
                continue;
            }
            let Some(fg_color) = palette.color("on_accent") else {
                continue;
            };
            let Some(bg_color) = palette.color(bg) else {
                continue;
            };
            if !(opaque(fg_color) && opaque(bg_color)) {
                continue;
            }
            check_pair(
                block,
                "on_accent",
                fg_color,
                bg,
                bg_color,
                ON_ACCENT_MIN_CONTRAST,
                &mut errors,
            );
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

#[allow(clippy::too_many_arguments)]
fn check_pair(
    block: &str,
    fg_key: &str,
    fg: Color32,
    bg_key: &str,
    bg: Color32,
    min: f32,
    errors: &mut Vec<String>,
) {
    let ratio = contrast_ratio(fg, bg);
    if ratio + f32::EPSILON < min {
        errors.push(format!(
            "{block}.{fg_key} ({}) on {block}.{bg_key} ({}) has contrast {ratio:.2}, needs at least {min:.1}",
            theme::to_hex(fg),
            theme::to_hex(bg)
        ));
    }
}

/// WCAG relative luminance contrast ratio between two opaque sRGB colors.
fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    fn luminance(c: Color32) -> f32 {
        let [r, g, b, _] = c.to_srgba_unmultiplied();
        let channel = |v: u8| {
            let s = f32::from(v) / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
    }
    let (x, y) = (luminance(a), luminance(b));
    let (hi, lo) = if x >= y { (x, y) } else { (y, x) };
    (hi + 0.05) / (lo + 0.05)
}

/// Validates every patch's keys, merges them onto `base_json`, and parses the result with
/// `Config::parse`. Contrast is checked separately when a model reply arrives, not on preview
/// or Save.
pub fn apply_and_validate(
    base_json: &str,
    patches: &[&Map<String, Value>],
) -> Result<(Config, Value), String> {
    let schema = defaults_schema();
    let base: Value =
        serde_json::from_str(base_json).map_err(|e| format!("settings.json is invalid ({e})"))?;
    let Value::Object(mut merged) = base else {
        return Err("settings.json must be a JSON object".into());
    };
    for patch in patches {
        validate_keys(patch, &schema)?;
        merge_patch(&mut merged, patch);
    }
    let value = Value::Object(merged);
    let text =
        serde_json::to_string(&value).map_err(|e| format!("could not serialize settings ({e})"))?;
    let cfg = Config::parse(&text)?;
    Ok((cfg, value))
}

/// The visual-preview subset of `patch`: only keys that can be applied in memory before Save.
pub fn filter_visual_patch(patch: &Map<String, Value>) -> Map<String, Value> {
    patch
        .iter()
        .filter(|(key, _)| is_visual_key(key))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// Pairs of parsed configs compared via their `config_json`, so clamped values are exact and
/// no-op changes disappear. Nested objects are flattened into dotted paths.
pub fn diff_configs(before: &Config, after: &Config) -> Vec<ChangeDiff> {
    let mut old = BTreeMap::new();
    let mut new = BTreeMap::new();
    flatten_config(&config_json_value(before), "", &mut old);
    flatten_config(&config_json_value(after), "", &mut new);
    let mut paths = BTreeSet::new();
    paths.extend(old.keys().cloned());
    paths.extend(new.keys().cloned());
    let mut out = Vec::new();
    for path in paths {
        let old_value = old.get(&path);
        let new_value = new.get(&path);
        if old_value == new_value {
            continue;
        }
        out.push(ChangeDiff {
            visual: is_visual_key(&path),
            old: old_value.map_or_else(String::new, render_value),
            new: new_value.map_or_else(String::new, render_value),
            path,
        });
    }
    out
}

fn flatten_config(value: &Value, prefix: &str, out: &mut BTreeMap<String, Value>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                flatten_config(child, &path, out);
            }
        }
        other if !prefix.is_empty() => {
            out.insert(prefix.to_string(), other.clone());
        }
        _ => {}
    }
}

fn render_value(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Array(_) | Value::Object(_) => value.to_string(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::settings::config::SendMode;

    fn theme_patch(mode: Mode, keys: &[&str]) -> Map<String, Value> {
        let entries = keys.iter().map(|k| (k.to_string(), Value::from("#000000")));
        let mut block = Map::new();
        for (k, v) in entries {
            block.insert(k, v);
        }
        let mut patch = Map::new();
        patch.insert(mode.block().to_string(), Value::Object(block));
        patch
    }

    fn custom(changes: &str, current: &Config) -> (Config, Option<CustomTheme>) {
        let mut changes = serde_json::from_str(changes).unwrap();
        let made = into_custom(&mut changes, current);
        let base = config_json_value(current).to_string();
        (apply_and_validate(&base, &[&changes]).unwrap().0, made)
    }

    #[test]
    fn an_effect_that_fails_is_retried_then_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let reply = |code: &str| {
            serde_json::json!({
                "changes": {"theme_custom": {"effect": code, "text": "#ffffff"}}, "note": "Done."
            })
            .to_string()
        };
        let bad = reply("fn effect(p: vec2f) -> vec4f { return nope; }");
        let error = parse_reply(&resolve_effects(bad.clone(), dir.path(), false)).unwrap_err();
        assert!(error.contains("theme_custom.effect: line 1"), "{error}");
        let last = parse_reply(&resolve_effects(bad, dir.path(), true)).unwrap();
        assert_eq!(
            Value::Object(last.changes),
            serde_json::json!({"theme_custom": {"text": "#ffffff"}})
        );
        assert!(last.note.starts_with("Done.\n"), "{}", last.note);
        let good = reply(crate::ui::effects::BLOOD);
        let good = parse_reply(&resolve_effects(good, dir.path(), false)).unwrap();
        let path = good.changes["theme_custom"]["effect"].as_str().unwrap();
        assert!(path.starts_with("effects/"), "{path}");
        assert_eq!(
            resolve_effects("no json".into(), dir.path(), false),
            "no json"
        );
    }

    #[test]
    fn a_reply_removes_the_message_containers_of_any_theme() {
        for mode in Mode::ALL {
            let current = Config {
                theme_mode: mode,
                ..Config::default()
            };
            let reply = r##"{"theme_custom":{"message_containers":false}}"##;
            let (after, _) = custom(reply, &current);
            assert_eq!(after.theme_mode, Mode::Custom);
            let expected = Palette {
                message_containers: false,
                ..Palette::preset(mode)
            };
            assert_eq!(after.theme_custom, expected, "{mode:?}");
        }
        // They come back the same way, over a custom theme that had none.
        let current = custom(r#"{"theme_custom":{"message_containers":false}}"#, &{
            Config::default()
        });
        let (after, _) = custom(
            r#"{"theme_custom":{"message_containers":true}}"#,
            &current.0,
        );
        assert!(after.theme_custom.message_containers);
    }

    #[test]
    fn the_users_messages_follow_new_text_unless_they_had_a_color() {
        let reply = r##"{"theme_custom":{"text":"#ffeedd"}}"##;
        let mut plain = Config {
            theme_mode: Mode::Dark,
            ..Config::default()
        };
        plain.theme.text_user = plain.theme.text;
        let (dark, _) = custom(reply, &plain);
        let text = Color32::from_rgb(0xff, 0xee, 0xdd);
        assert_eq!(dark.theme_custom.text_user, text);
        // Again, over the custom theme that made.
        let (again, _) = custom(r##"{"theme_custom":{"text":"#eeeeee"}}"##, &dark);
        assert_eq!(again.theme_custom.text_user, again.theme_custom.text);
        // A dark theme made light gets the color that suits it.
        let light = r##"{"theme_custom":{"bg_window":"#ffffff","text":"#111111"}}"##;
        let (light, _) = custom(light, &dark);
        let user = Palette::preset(Mode::Light).text_user;
        assert_eq!(light.theme_custom.text_user, user);
        let blood = Config {
            theme_mode: Mode::Blood,
            ..Config::default()
        };
        let (blood, _) = custom(reply, &blood);
        assert_eq!(
            blood.theme_custom.text_user,
            Palette::preset(Mode::Blood).text_user
        );
        let mut patch = theme_patch(Mode::Dark, &["text_user"]);
        let (cfg, _) = apply_and_validate("{}", &[&patch]).unwrap();
        let error = check_contrast(&cfg, &patch).unwrap_err();
        assert!(error.contains("theme.text_user"), "{error}");
        patch.clear();
        assert!(check_contrast(&cfg, &patch).is_ok());
    }

    #[test]
    fn colors_from_a_reply_become_the_custom_theme() {
        let abyss = Config {
            theme_mode: Mode::Abyss,
            ..Config::default()
        };
        // Whichever block the model picks: only the custom theme changes, from what is on screen.
        for block in ["theme_abyss", "theme_custom"] {
            let reply = format!(r##"{{"{block}":{{"accent":"#ff00aa"}}}}"##);
            let (after, made) = custom(&reply, &abyss);
            let mut expected = Palette::preset(Mode::Abyss);
            expected.accent = Color32::from_rgb(255, 0, 170);
            assert_eq!(after.theme_mode, Mode::Custom);
            assert_eq!(after.theme_custom, expected);
            assert_eq!(after.theme_abyss, abyss.theme_abyss);
            let made = made.unwrap();
            assert_eq!(made.base, abyss.theme_abyss);
            assert_eq!(made.asked["theme_custom"].as_object().unwrap().len(), 1);
            // The next change builds on the custom theme.
            let (next, _) = custom(r##"{"theme_custom":{"text":"#ffffff"}}"##, &after);
            assert_eq!(next.theme_custom.accent, expected.accent);
        }
        // A light theme asked for on a dark one is filled in from Light.
        let (light, _) = custom(r##"{"theme_custom":{"bg_window":"#ffeeff"}}"##, &abyss);
        assert_eq!(light.theme_custom.text, Palette::preset(Mode::Light).text);
        assert_eq!(light.theme_custom.background_image, None);
    }

    #[test]
    fn replies_that_make_no_theme_leave_the_custom_one_alone() {
        let mut abyss = Config {
            theme_mode: Mode::Abyss,
            ..Config::default()
        };
        abyss.theme_abyss.accent = Color32::RED;
        let (after, made) = custom(r#"{"theme_mode":"light","font_size":15}"#, &abyss);
        assert!(made.is_none());
        assert_eq!(after.theme_mode, Mode::Light);
        // Putting a shipped theme back to its defaults stays in its own block.
        let reset = theme::to_hex(Palette::preset(Mode::Abyss).accent);
        let reply = format!(r#"{{"theme_abyss":{{"accent":"{reset}"}}}}"#);
        let (after, made) = custom(&reply, &abyss);
        assert!(made.is_none());
        assert_eq!(after.theme_mode, Mode::Abyss);
        assert_eq!(after.theme_abyss, Palette::preset(Mode::Abyss));
    }

    #[test]
    fn built_in_presets_pass_every_contrast_pair() {
        let cfg = Config::default();
        for mode in Mode::ALL {
            let keys: Vec<&str> = ["text", "text_muted", "on_accent"]
                .into_iter()
                .chain(TEXT_BACKGROUNDS.iter().copied())
                .chain(ACCENT_BACKGROUNDS.iter().copied())
                .collect();
            let patch = theme_patch(mode, &keys);
            assert!(
                check_contrast(&cfg, &patch).is_ok(),
                "{mode:?}: {:?}",
                check_contrast(&cfg, &patch)
            );
        }
    }

    #[test]
    fn contrast_rejects_a_bg_card_that_matches_text() {
        let mut cfg = Config::default();
        cfg.theme.bg_card = cfg.theme.text;
        let patch: Map<String, Value> = serde_json::json!({"theme": {"bg_card": "#d6dae1"}})
            .as_object()
            .unwrap()
            .clone();
        let err = check_contrast(&cfg, &patch).unwrap_err();
        assert!(err.contains("theme.bg_card"), "{err}");
    }

    #[test]
    fn contrast_checks_only_touched_pairs() {
        let mut cfg = Config::default();
        // An unrelated weak pair in the user's theme: black text on a black canvas.
        cfg.theme.text = Color32::BLACK;
        cfg.theme.bg_app = Color32::BLACK;
        // Touching only `accent` must check `on_accent` on `accent`, not `text` on `bg_app`.
        let patch = theme_patch(Mode::Dark, &["accent"]);
        // Default accent is readable with white; use a safe accent value explicitly.
        cfg.theme.accent = Color32::from_rgb(0x03, 0x68, 0x4c);
        assert_eq!(check_contrast(&cfg, &patch), Ok(()));
        // A readable Matrix palette passes all pairs in one go.
        let mut matrix = Config::default();
        for block in [&mut matrix.theme, &mut matrix.theme_light] {
            for bg in TEXT_BACKGROUNDS {
                assert!(block.set_color(bg, Color32::BLACK));
            }
            for bg in ACCENT_BACKGROUNDS {
                assert!(block.set_color(bg, Color32::BLACK));
            }
            assert!(block.set_color("text", Color32::from_rgb(0, 0xff, 0)));
            assert!(block.set_color("text_muted", Color32::from_rgb(0, 0xff, 0)));
            assert!(block.set_color("on_accent", Color32::from_rgb(0, 0xff, 0)));
        }
        let dark_keys: Vec<&str> = ["text", "text_muted", "on_accent"]
            .into_iter()
            .chain(TEXT_BACKGROUNDS.iter().copied())
            .chain(ACCENT_BACKGROUNDS.iter().copied())
            .collect();
        let patch = theme_patch(Mode::Dark, &dark_keys);
        assert_eq!(check_contrast(&matrix, &patch), Ok(()));
        // Unreadable black-on-black fails.
        let mut dark = Config::default();
        dark.theme.text = Color32::BLACK;
        dark.theme.bg_app = Color32::BLACK;
        let patch = theme_patch(Mode::Dark, &["text"]);
        let err = check_contrast(&dark, &patch).unwrap_err();
        assert!(
            err.contains("theme.text") && err.contains("theme.bg_app"),
            "{err}"
        );
        // Muted text needs only 3.0, but black-on-black still fails it.
        let mut muted = Config::default();
        muted.theme.text_muted = Color32::BLACK;
        muted.theme.bg_app = Color32::BLACK;
        let patch = theme_patch(Mode::Dark, &["text_muted"]);
        let err = check_contrast(&muted, &patch).unwrap_err();
        assert!(
            err.contains("theme.text_muted")
                && err.contains("theme.bg_app")
                && err.contains("needs at least 3.0"),
            "{err}"
        );
        // A visible background counts as touched for muted text too.
        let patch = theme_patch(Mode::Dark, &["bg_app"]);
        let err = check_contrast(&muted, &patch).unwrap_err();
        assert!(err.contains("theme.text_muted"), "{err}");
        // Unreadable white-on-white primary button fails.
        let mut light = Config::default();
        light.theme_light.on_accent = Color32::WHITE;
        light.theme_light.accent_fill = Color32::WHITE;
        let patch = theme_patch(Mode::Light, &["accent_fill"]);
        let err = check_contrast(&light, &patch).unwrap_err();
        assert!(
            err.contains("theme_light.on_accent") && err.contains("theme_light.accent_fill"),
            "{err}"
        );
        // Multiple bad pairs are all reported in one error for a single retry.
        let mut multiple = Config::default();
        multiple.theme.text = Color32::BLACK;
        multiple.theme.bg_app = Color32::BLACK;
        multiple.theme.on_accent = Color32::WHITE;
        multiple.theme.accent = Color32::WHITE;
        let patch = theme_patch(Mode::Dark, &["text", "on_accent"]);
        let err = check_contrast(&multiple, &patch).unwrap_err();
        assert!(
            err.contains("theme.text") && err.contains("theme.on_accent"),
            "{err}"
        );
        assert!(err.matches("needs at least").count() >= 2, "{err}");
        // A transparent checked color is rejected once, not once per pair.
        let mut transparent = Config::default();
        assert!(transparent
            .theme
            .set_color("text", Color32::from_rgba_unmultiplied(0, 255, 0, 0)));
        let patch = theme_patch(Mode::Dark, &["text"]);
        let err = check_contrast(&transparent, &patch).unwrap_err();
        assert!(
            err.contains("opaque") && err.contains("theme.text"),
            "{err}"
        );
        assert_eq!(err.matches("theme.text must be opaque").count(), 1, "{err}");
        // An untouched translucent background skips its ratio instead of blocking changes.
        let mut translucent_bg = Config::default();
        assert!(translucent_bg
            .theme
            .set_color("bg_panel", Color32::from_rgba_unmultiplied(0, 0, 0, 128)));
        let patch = theme_patch(Mode::Dark, &["text"]);
        assert_eq!(check_contrast(&translucent_bg, &patch), Ok(()));
        // A touched translucent background is reported once.
        let patch = theme_patch(Mode::Dark, &["bg_panel"]);
        let err = check_contrast(&translucent_bg, &patch).unwrap_err();
        assert_eq!(
            err.matches("theme.bg_panel must be opaque").count(),
            1,
            "{err}"
        );
    }

    #[test]
    fn contrast_is_not_run_on_preview_or_save() {
        let patch: Map<String, Value> =
            serde_json::from_str(r##"{"theme":{"text":"#00000000"}}"##).unwrap();
        // `apply_and_validate` used for preview/Save parses without rejecting contrast.
        let (cfg, _) = apply_and_validate("{}", &[&patch]).unwrap();
        assert!(check_contrast(&cfg, &patch).unwrap_err().contains("opaque"));
    }

    #[test]
    fn parse_reply_handles_json_objects_fences_and_optional_fields() {
        let raw = r#"{"changes":{"font_size":15.5},"note":"Larger text.","feature_request":null}"#;
        let reply = parse_reply(raw).unwrap();
        assert_eq!(reply.changes.get("font_size"), Some(&Value::from(15.5)));
        assert_eq!(reply.note, "Larger text.");
        assert_eq!(reply.feature_request, None);

        let fenced = "Sure:\n```json\n{\"changes\":{},\"note\":\"No change needed.\"}\n```\n";
        let reply = parse_reply(fenced).unwrap();
        assert!(reply.changes.is_empty());
        assert_eq!(reply.note, "No change needed.");

        // A fence inside a string value does not truncate bare or fenced JSON.
        let bare_with_fence =
            parse_reply(r#"{"changes":{"show_fps":true},"note":"Use ```json\ncode\n``` fences."}"#)
                .unwrap();
        assert_eq!(bare_with_fence.note, "Use ```json\ncode\n``` fences.");
        assert_eq!(
            bare_with_fence.changes.get("show_fps"),
            Some(&Value::Bool(true))
        );
        let fenced_with_fence = parse_reply(
            "```json\n{\"changes\":{\"show_fps\":true},\"note\":\"Use ``` inside\"}\n```",
        )
        .unwrap();
        assert_eq!(fenced_with_fence.note, "Use ``` inside");
        assert_eq!(
            fenced_with_fence.changes.get("show_fps"),
            Some(&Value::Bool(true))
        );

        let alone = parse_reply(
            r#"{"changes":{},"note":"Not supported.","feature_request":{"title":" Add X ","body":" Please add X. "}}"#,
        )
        .unwrap();
        assert_eq!(
            alone.feature_request,
            Some(FeatureRequest {
                title: "Add X".into(),
                body: "Please add X.".into(),
            })
        );

        let both = parse_reply(
            r#"{"changes":{"show_fps":true},"note":"Partly.","feature_request":{"title":"T","body":"B"}}"#,
        )
        .unwrap();
        assert_eq!(both.changes.get("show_fps"), Some(&Value::Bool(true)));
        assert!(both.feature_request.is_some());

        assert!(parse_reply("not json").is_err());
        assert!(parse_reply("[]").is_err());
        assert!(parse_reply(r#"{"changes":[]}"#).is_err());
        assert!(parse_reply(r#"{"feature_request":{"title":"T"}}"#).is_err());
        assert!(parse_reply("```json\n{\"changes\":\n```").is_err());
        // A reply with nothing in it is an error, not a silent empty success.
        assert!(parse_reply("{}").is_err());
        assert!(parse_reply(r#"{"font_size":15}"#).is_err());
        assert!(parse_reply(r#"{"changes":{},"note":"   ","feature_request":null}"#).is_err());
    }

    #[test]
    fn feature_request_url_is_anchored_redacted_and_capped() {
        let req = FeatureRequest {
            title: "Add a setting".into(),
            body: "Please add it. Mail jane@example.com".into(),
        };
        let url = feature_request_url(&req);
        assert!(
            url.starts_with(&format!("{}/issues/new?", env!("CARGO_PKG_REPOSITORY"))),
            "{url}"
        );
        assert!(url.contains("title=Add%20a%20setting"));
        assert!(!url.contains("jane@example.com"));
        assert!(url.contains("%3Cemail%3E"));

        if let Some(home) = dirs::home_dir() {
            let home_text = home.to_string_lossy().into_owned();
            let req = FeatureRequest {
                title: format!("Fix {home_text}/secret"),
                body: format!("Opened {}", home.display()),
            };
            let url = feature_request_url(&req);
            assert!(!url.contains(&home_text), "{url}");
            assert!(url.contains("~"), "{url}");
        }

        let body: String = (0..1200).map(|i| format!("é\u{1F600}{i} ")).collect();
        let req = FeatureRequest {
            title: "Capped".into(),
            body,
        };
        let url = feature_request_url(&req);
        assert!(
            url.len() <= crate::app::errors::MAX_URL_LEN,
            "{}",
            url.len()
        );
        assert!(
            url.len() > crate::app::errors::MAX_URL_LEN - 20,
            "{}",
            url.len()
        );
        assert!(url.ends_with("%5Btruncated%5D"), "{url}");
        assert!(!url.contains(' ') && !url.contains('\n'));

        // A long multibyte title is capped at 120 characters on a char boundary.
        let title = "é".repeat(200);
        let req = FeatureRequest {
            title,
            body: "Body".into(),
        };
        let url = feature_request_url(&req);
        let expected = crate::app::errors::percent_encode(&"é".repeat(120));
        assert!(
            url.starts_with(&format!(
                "{}/issues/new?title={expected}&body=",
                env!("CARGO_PKG_REPOSITORY")
            )),
            "{url}"
        );
    }

    #[test]
    fn parse_config_slash_cmd_distinguishes_bare_text_and_other_commands() {
        assert_eq!(parse_config_slash_cmd("/config"), Some(""));
        assert_eq!(parse_config_slash_cmd("/config   "), Some(""));
        assert_eq!(
            parse_config_slash_cmd("/config make it blue"),
            Some("make it blue")
        );
        assert_eq!(
            parse_config_slash_cmd("  /config\tset font_size 16"),
            Some("set font_size 16")
        );
        assert_eq!(parse_config_slash_cmd("/configx"), None);
        assert_eq!(parse_config_slash_cmd("/remember x"), None);
    }

    #[test]
    fn validate_keys_accepts_schema_keys_and_rejects_unknown_nested_keys() {
        let schema = defaults_schema();
        let valid: Map<String, Value> = serde_json::from_str(
            r##"{"font_size":15,"theme":{"bg_app":"#000000"},"theme_light":{"text":"#ffffff"},"remote":{"udp_port":47832,"worker_url":""},"voice":{"cli_path":null},"editor":{"tab_size":4},"local_ai":{"disabled_tools":[]},"shortcuts":{"new_session":"cmd+alt+n"}}"##,
        )
        .unwrap();
        assert_eq!(validate_keys(&valid, &schema), Ok(()));

        for (bad, needle) in [
            (r#"{"nope":true}"#, "nope"),
            (
                r##"{"theme":{"not_a_color":"#000000"}}"##,
                "theme.not_a_color",
            ),
            (r#"{"remote":{"udp_port":1,"bad":true}}"#, "remote.bad"),
            (r#"{"voice":{"bad":null}}"#, "voice.bad"),
            (r#"{"editor":{"bad":1}}"#, "editor.bad"),
            (
                r#"{"shortcuts":{"no_such_action":"cmd+j"}}"#,
                "shortcuts.no_such_action",
            ),
        ] {
            let patch: Map<String, Value> = serde_json::from_str(bad).unwrap();
            let err = validate_keys(&patch, &schema).unwrap_err();
            assert!(err.contains(needle), "{bad}: {err}");
        }
        // Block keys must stay objects so `null` can never wipe a whole block.
        for (bad, needle) in [
            (r#"{"remote":null}"#, "remote"),
            (r#"{"theme":null}"#, "theme"),
            (r#"{"shortcuts":null}"#, "shortcuts"),
            (r#"{"theme":5}"#, "theme"),
        ] {
            let patch: Map<String, Value> = serde_json::from_str(bad).unwrap();
            let err = validate_keys(&patch, &schema).unwrap_err();
            assert!(err.contains(needle), "{bad}: {err}");
        }
        // Scalar nulls stay literal values.
        let scalar_null: Map<String, Value> =
            serde_json::from_str(r#"{"terminal_shell":null,"voice":{"cli_path":null}}"#).unwrap();
        assert_eq!(validate_keys(&scalar_null, &schema), Ok(()));
    }

    #[test]
    fn merge_patch_preserves_nulls_and_untouched_siblings() {
        let mut base: Map<String, Value> = serde_json::from_str(
            r##"{"terminal_shell":"/bin/zsh","editor":{"insert_spaces":true,"tab_size":2},"theme":{"bg_app":"#111111","text":"#ffffff"}}"##,
        )
        .unwrap();
        let patch: Map<String, Value> = serde_json::from_str(
            r##"{"terminal_shell":null,"editor":{"tab_size":4},"theme":{"bg_app":"#222222"}}"##,
        )
        .unwrap();
        merge_patch(&mut base, &patch);
        assert_eq!(base.get("terminal_shell"), Some(&Value::Null));
        assert_eq!(base["editor"]["insert_spaces"], Value::Bool(true));
        assert_eq!(base["editor"]["tab_size"], Value::from(4));
        assert_eq!(base["theme"]["bg_app"], Value::from("#222222"));
        assert_eq!(base["theme"]["text"], Value::from("#ffffff"));
    }

    #[test]
    fn filter_visual_patch_keeps_only_preview_keys() {
        let patch: Map<String, Value> = serde_json::from_str(
            r##"{"theme":{"bg_app":"#000000"},"theme_light":{"bg_app":"#ffffff"},"theme_mode":"light","font_family":"Menlo","code_font_family":"Courier","font_size":16,"language":"es","show_whitespace":false,"word_wrap":false,"show_fps":true,"input_break_all":false,"terminal_transparency":20,"restore_windows":false,"terminal_shell":"/bin/zsh","voice":{"cli_path":null},"shortcuts":{"new_session":"cmd+alt+n"},"remote":{"udp_port":47832},"send_on_enter":false,"editor":{"tab_size":4}}"##,
        )
        .unwrap();
        let visual = filter_visual_patch(&patch);
        for key in [
            "theme",
            "theme_light",
            "theme_mode",
            "font_family",
            "code_font_family",
            "font_size",
            "language",
            "show_whitespace",
            "word_wrap",
            "show_fps",
            "input_break_all",
            "terminal_transparency",
        ] {
            assert!(visual.contains_key(key), "{key}");
            assert!(is_visual_key(key));
        }
        for key in [
            "restore_windows",
            "terminal_shell",
            "voice",
            "shortcuts",
            "remote",
            "send_on_enter",
            "editor",
        ] {
            assert!(!visual.contains_key(key), "{key}");
            assert!(!is_visual_key(key));
            assert!(!is_visual_key(&format!("{key}.nested")));
        }
        assert!(is_visual_key("theme.bg_app"));
    }

    #[test]
    fn diff_configs_uses_parsed_values_and_tags_visual_keys() {
        let before = Config::default();
        let after = Config::parse(
            r#"{"font_size":2,"show_fps":true,"restore_windows":false,"theme_mode":"light","editor":{"tab_size":4}}"#,
        )
        .unwrap();
        let diffs = diff_configs(&before, &after);
        let find = |path: &str| diffs.iter().find(|d| d.path == path);
        let font = find("font_size").unwrap();
        assert_eq!(
            (font.old.as_str(), font.new.as_str(), font.visual),
            ("13.5", "9.0", true),
            "clamped value, not the raw 2"
        );
        assert!(find("show_fps").unwrap().visual);
        assert!(find("theme_mode").unwrap().visual);
        assert_eq!(find("theme_mode").unwrap().old, "dark");
        assert_eq!(find("theme_mode").unwrap().new, "light");
        assert!(!find("restore_windows").unwrap().visual);
        let tab = find("editor.tab_size").unwrap();
        assert_eq!(
            (tab.old.as_str(), tab.new.as_str(), tab.visual),
            ("2", "4", false)
        );

        // A file naming the defaults parses to the defaults: no diffs at all.
        let unchanged =
            Config::parse(r##"{"theme":{"bg_app":"#0c0d0f"},"font_size":13.5}"##).unwrap();
        assert!(diff_configs(&before, &unchanged).is_empty());

        // A semantic no-op in a different spelling also yields no diff.
        let same = Config {
            send_while_running: SendMode::Queue,
            ..Config::default()
        };
        assert!(diff_configs(&before, &same).is_empty());
    }

    #[test]
    fn every_default_schema_key_is_documented() {
        fn collect(prefix: &str, map: &Map<String, Value>, keys: &mut Vec<String>) {
            for (key, value) in map {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                keys.push(path.clone());
                if let Value::Object(child) = value {
                    collect(&path, child, keys);
                }
            }
        }
        let docs = include_str!("../../../../docs/settings.md");
        let mut keys = Vec::new();
        collect("", &defaults_schema(), &mut keys);
        let documented = |path: &str| {
            let key = path.rsplit('.').next().unwrap_or(path);
            if matches!(
                key,
                "focus_window_2"
                    | "focus_window_3"
                    | "focus_window_4"
                    | "focus_window_5"
                    | "focus_window_6"
                    | "focus_window_7"
                    | "focus_window_8"
            ) {
                return true;
            }
            let suffix = format!(".{key}");
            docs.split('`').skip(1).step_by(2).any(|span| {
                let span = span.trim();
                span == key || span == path || span.ends_with(&suffix)
            })
        };
        let missing: Vec<&String> = keys.iter().filter(|path| !documented(path)).collect();
        assert!(
            missing.is_empty(),
            "docs/settings.md is missing keys: {missing:?}"
        );
    }

    fn effect_part(current: Option<&Current>) -> String {
        let prompt = build_prompt("{}", "{}", Mode::Blood, current, &[], "slower", None);
        let (_, after) = prompt.split_once("## Current effect").unwrap();
        after
            .split_once("## Current settings.json")
            .unwrap()
            .0
            .to_owned()
    }

    #[test]
    fn the_model_gets_the_effect_in_use_even_when_it_is_off_or_broken() {
        let mut current = Current {
            name: "effects/mine.wgsl".into(),
            code: Some("fn effect() {} // mine".into()),
            problem: None,
            shown: true,
        };
        let part = effect_part(Some(&current));
        assert!(part.contains("effects/mine.wgsl") && part.contains("// mine"));
        assert!(!part.contains("animations_3d") && !part.contains("does not work"));
        current.shown = false;
        current.problem = Some("line 1: no honey".into());
        let part = effect_part(Some(&current));
        assert!(part.contains("`animations_3d` is false"), "{part}");
        assert!(part.contains("line 1: no honey") && part.contains("// mine"));
        current.code = None;
        assert!(effect_part(Some(&current)).contains("ask before replacing it"));
        let example = effect_part(None);
        assert!(example.contains("None is on") && example.contains(crate::ui::effects::BLOOD));
    }
}
