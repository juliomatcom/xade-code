//! The settings file: paths, defaults, edits, loading and the mtime watch.

use super::*;

/// The settings file; a pre-rename `config.json` is moved to it when `settings.json` is absent.
pub fn path(data_dir: &Path) -> PathBuf {
    let new = data_dir.join("settings.json");
    let old = data_dir.join("config.json");
    if old.exists() && !new.exists() {
        match std::fs::rename(&old, &new) {
            Ok(()) => tracing::info!("config.json renamed to settings.json"),
            Err(e) => tracing::warn!(error = %e, "could not rename config.json"),
        }
    }
    new
}

/// The settings file as first written: every key with its default value, related keys together and
/// the nested blocks last.
pub(super) fn defaults_json() -> String {
    fn value(v: impl Into<Value>) -> String {
        v.into().to_string()
    }
    let shortcuts = keymap::default_shortcuts();
    json_object([
        ("font_family", value(BUNDLED_FONT)),
        ("code_font_family", value(MONO_FONT)),
        ("font_size", value(DEFAULT_FONT_SIZE)),
        ("show_whitespace", value(true)),
        ("word_wrap", value(true)),
        ("show_fps", value(false)),
        ("finish_sound", value(Sound::Bell.key())),
        ("attention_sound", value(Sound::Doorbell.key())),
        ("restore_windows", value(true)),
        ("terminal_shell", value(Value::Null)),
        (
            "terminal_transparency",
            value(super::DEFAULT_TERMINAL_TRANSPARENCY),
        ),
        ("shared_memory", value(true)),
        ("checks_by_default", value(true)),
        ("input_break_all", value(true)),
        ("send_on_enter", value(true)),
        ("send_while_running", value("queue")),
        ("team_send_while_running", value("queue")),
        ("fork_handoff_prompt", value(DEFAULT_FORK_PROMPT_FILE)),
        ("fork_resume_prompt", value(DEFAULT_FORK_RESUME_PROMPT_FILE)),
        ("diff_review_prompt", value(DEFAULT_DIFF_REVIEW_PROMPT_FILE)),
        ("language", value(language_key(None))),
        ("theme_mode", value(Mode::default().key())),
        ("animations_3d", value(true)),
        (
            "editor",
            json_object([
                ("insert_spaces", value(true)),
                ("tab_size", value(2)),
                ("format_markdown_on_save", value(true)),
            ]),
        ),
        (
            "remote",
            json_object([("udp_port", value(0)), ("port_mapping", value(true))]),
        ),
        (
            "voice",
            json_object([
                ("cli_path", value(Value::Null)),
                ("model", value(DEFAULT_MODEL_ID)),
                ("language", value("auto")),
            ]),
        ),
        (
            "local_ai",
            json_object([(
                "disabled_tools",
                value(Value::from(DEFAULT_DISABLED_TOOLS.to_vec())),
            )]),
        ),
        (
            "shortcuts",
            json_object(shortcuts.into_iter().map(|(k, v)| (k, value(v)))),
        ),
        (Mode::Dark.block(), colors_json(Mode::Dark)),
        (Mode::Light.block(), colors_json(Mode::Light)),
        (Mode::Abyss.block(), colors_json(Mode::Abyss)),
        (Mode::Sunset.block(), colors_json(Mode::Sunset)),
        (Mode::Blood.block(), colors_json(Mode::Blood)),
        (Mode::Circuit.block(), colors_json(Mode::Circuit)),
        (Mode::Custom.block(), colors_json(Mode::Custom)),
    ])
}

/// `mode`'s default colors as the block settings.json holds them.
pub(super) fn colors_json(mode: Mode) -> String {
    let entries = Palette::default_entries(mode);
    let preset = Palette::preset(mode);
    json_object(
        [
            (
                BACKGROUND_KEY,
                Value::from(preset.background_image).to_string(),
            ),
            (EFFECT_KEY, Value::from(preset.effect).to_string()),
            (CONTAINERS_KEY, preset.message_containers.to_string()),
            (GLOW_KEY, preset.message_box_glow.to_string()),
        ]
        .into_iter()
        .chain(
            entries
                .into_iter()
                .map(|(key, hex)| (key, Value::from(hex).to_string())),
        ),
    )
}

/// `text`, a settings file, with the fonts and both color blocks at today's defaults; everything
/// else stays as written. A key the file lacks already means the default; the update's new keys
/// are also written beside a related one, where they can be found.
pub fn reset_appearance(text: &str) -> Result<String, String> {
    serde_json::from_str::<serde_json::Map<String, Value>>(text)
        .map_err(|e| format!("settings.json is invalid ({e})"))?;
    // Indented as a value of the top-level object.
    let block = |mode| colors_json(mode).replace('\n', "\n  ");
    let defaults = [
        ("font_family", Value::from(BUNDLED_FONT).to_string()),
        ("code_font_family", Value::from(MONO_FONT).to_string()),
        (Mode::Dark.block(), block(Mode::Dark)),
        (Mode::Light.block(), block(Mode::Light)),
        (Mode::Abyss.block(), block(Mode::Abyss)),
        (Mode::Sunset.block(), block(Mode::Sunset)),
        (Mode::Blood.block(), block(Mode::Blood)),
        (Mode::Circuit.block(), block(Mode::Circuit)),
    ];
    let mut out = defaults
        .iter()
        .fold(text.to_string(), |text, (key, value)| {
            replace_values(&text, key, value)
        });
    let new_keys = [
        ("code_font_family", Value::from(MONO_FONT), "font_family"),
        ("word_wrap", Value::from(true), "show_whitespace"),
    ];
    for (key, value, beside) in new_keys {
        if top_level_values(&out, key).is_empty() {
            if let Some(span) = top_level_values(&out, beside).pop() {
                out.insert_str(span.end, &format!(",\n  \"{key}\": {value}"));
            }
        }
    }
    Ok(out)
}

/// `text`, a settings file, with the colors that earlier versions wrote as defaults moved to
/// today's; a color the user picked stays.
pub fn with_new_colors(text: &str) -> Result<String, String> {
    const OLD: [(Mode, &str, &[&str]); 3] = [
        (Mode::Dark, "bg_sidebar", &["#131417", "#08090a"]),
        (Mode::Dark, "bg_file", &["#131416"]),
        (Mode::Light, "bg_sidebar", &["#eff1f3"]),
    ];
    let object: serde_json::Map<String, Value> =
        serde_json::from_str(text).map_err(|e| format!("settings.json is invalid ({e})"))?;
    let mut out = text.to_string();
    for (mode, key, old) in OLD {
        let saved = object.get(mode.block()).and_then(|block| block.get(key));
        let is_old = saved
            .and_then(Value::as_str)
            .is_some_and(|hex| old.iter().any(|old| hex.eq_ignore_ascii_case(old)));
        let new = Palette::default_entries(mode)
            .into_iter()
            .find(|(k, _)| *k == key);
        if let (true, Some((_, new)), Some(span)) =
            (is_old, new, top_level_values(&out, mode.block()).pop())
        {
            let block = replace_values(&out[span.clone()], key, &Value::from(new).to_string());
            out.replace_range(span, &block);
        }
    }
    Ok(out)
}

/// `text`, a settings file, with `new_terminal` added to a `shortcuts` block written before there
/// was one, and `new_multi_session` moved off the shortcut it takes. A file that needs nothing
/// comes back unchanged.
pub fn with_terminal_keys(text: &str) -> Result<String, String> {
    const MULTI: &str = "new_multi_session";
    const TERMINAL: &str = "new_terminal";
    let object: serde_json::Map<String, Value> =
        serde_json::from_str(text).map_err(|e| format!("settings.json is invalid ({e})"))?;
    let Some(Value::Object(shortcuts)) = object.get("shortcuts") else {
        return Ok(text.to_string());
    };
    if shortcuts.contains_key(TERMINAL) {
        return Ok(text.to_string());
    }
    let multi = shortcuts.get(MULTI).and_then(Value::as_str);
    let moving = multi.is_some_and(|keys| keys.eq_ignore_ascii_case("cmd+shift+t"));
    // The new defaults, unless the user's own bindings are in the way: a clash would void the
    // whole block.
    let multi_choices: &[Option<&str>] = if moving {
        &[Some("cmd+shift+n"), None]
    } else {
        &[None]
    };
    let choice = ["cmd+shift+t", "cmd+alt+t"].iter().find_map(|terminal| {
        multi_choices.iter().find_map(|multi| {
            let mut next = shortcuts.clone();
            next.insert(TERMINAL.into(), Value::from(*terminal));
            if let Some(multi) = multi {
                next.insert(MULTI.into(), Value::from(*multi));
            }
            keymap::Keymap::parse(&next)
                .is_ok()
                .then_some((*terminal, *multi))
        })
    });
    let (Some((terminal, multi)), Some(span)) = (choice, top_level_values(text, "shortcuts").pop())
    else {
        return Ok(text.to_string());
    };
    let mut block = text[span.clone()].to_string();
    if let Some(multi) = multi {
        block = replace_values(&block, MULTI, &Value::from(multi).to_string());
    }
    match top_level_values(&block, MULTI).pop() {
        Some(at) => block.insert_str(
            at.end,
            &format!(",\n    \"{TERMINAL}\": {}", Value::from(terminal)),
        ),
        None => block = with_string_key(&block, TERMINAL, terminal)?,
    }
    let mut out = text.to_string();
    out.replace_range(span, &block);
    if !object.contains_key("terminal_shell") {
        let line = "\"terminal_shell\": null";
        match top_level_values(&out, "restore_windows").pop() {
            Some(at) => out.insert_str(at.end, &format!(",\n  {line}")),
            None => {
                let open = out.find('{').ok_or("settings.json is not an object")? + 1;
                out.insert_str(open, &format!("\n  {line},"));
            }
        }
    }
    Ok(out)
}

/// `text`, a valid JSON object, with every value of the top-level `key` replaced by `value`.
pub(super) fn replace_values(text: &str, key: &str, value: &str) -> String {
    let mut out = text.to_string();
    // Back to front, so earlier spans keep their positions.
    for span in top_level_values(text, key).into_iter().rev() {
        out.replace_range(span, value);
    }
    out
}

/// A pretty-printed object that keeps the order given (a `serde_json::Value` object sorts its
/// keys). Each value is already JSON text.
pub(super) fn json_object<'a>(entries: impl IntoIterator<Item = (&'a str, String)>) -> String {
    let lines: Vec<String> = entries
        .into_iter()
        .map(|(key, value)| {
            // JSON strings hold no raw newline, so this only indents nested lines.
            let value = value.replace('\n', "\n  ");
            format!("  {}: {value}", Value::from(key))
        })
        .collect();
    format!("{{\n{}\n}}", lines.join(",\n"))
}

/// A managed key's value as `settings.json` holds it: a plain JSON value, or a block whose keys
/// keep the order given.
pub(crate) enum Managed {
    Value(Value),
    Block(Vec<(String, Value)>),
}

/// `size` as JSON without the digits an `f32` widened to `f64` would add (14.3, not
/// 14.300000190734863).
fn f32_value(size: f32) -> Value {
    format!("{size}")
        .parse::<f64>()
        .ok()
        .and_then(serde_json::Number::from_f64)
        .map_or(Value::Null, Value::Number)
}

/// Every key the Settings window manages, in the order of `defaults_json` (plus the two keys that
/// file leaves out), as `cfg` says it.
pub(crate) fn managed(cfg: &Config) -> Vec<(&'static str, Managed)> {
    let text = |s: &str| Value::from(s);
    let optional = |s: Option<&str>| s.map_or(Value::Null, Value::from);
    let block = |entries: Vec<(&str, Value)>| {
        Managed::Block(
            entries
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
        )
    };
    let prompt = |p: &Path| Value::from(p.to_string_lossy().into_owned());
    let colors = |palette: &Palette| {
        Managed::Block(
            [
                (
                    BACKGROUND_KEY.to_string(),
                    optional(palette.background_image.as_deref()),
                ),
                (EFFECT_KEY.to_string(), optional(palette.effect.as_deref())),
                (
                    CONTAINERS_KEY.to_string(),
                    palette.message_containers.into(),
                ),
                (GLOW_KEY.to_string(), palette.message_box_glow.into()),
            ]
            .into_iter()
            .chain(
                palette
                    .entries()
                    .into_iter()
                    .map(|(k, hex)| (k.to_string(), Value::from(hex))),
            )
            .collect(),
        )
    };
    let shortcuts = cfg
        .shortcuts
        .export()
        .into_iter()
        .map(|(k, v)| (k, Value::from(v)))
        .collect();
    vec![
        (
            "font_family",
            Managed::Value(optional(cfg.font_family.as_deref())),
        ),
        (
            "code_font_family",
            Managed::Value(text(&cfg.code_font_family)),
        ),
        ("font_size", Managed::Value(f32_value(cfg.font_size))),
        (
            "show_whitespace",
            Managed::Value(cfg.show_whitespace.into()),
        ),
        ("word_wrap", Managed::Value(cfg.word_wrap.into())),
        ("show_fps", Managed::Value(cfg.show_fps.into())),
        (
            "finish_sound",
            Managed::Value(cfg.finish_sound.key().into()),
        ),
        (
            "attention_sound",
            Managed::Value(cfg.attention_sound.key().into()),
        ),
        (
            "restore_windows",
            Managed::Value(cfg.restore_windows.into()),
        ),
        (
            "terminal_shell",
            Managed::Value(cfg.terminal_shell.as_deref().map_or(Value::Null, prompt)),
        ),
        (
            "terminal_transparency",
            Managed::Value(cfg.terminal_transparency.into()),
        ),
        ("shared_memory", Managed::Value(cfg.shared_memory.into())),
        (
            "checks_by_default",
            Managed::Value(cfg.checks_by_default.into()),
        ),
        (
            "input_break_all",
            Managed::Value(cfg.input_break_all.into()),
        ),
        ("send_on_enter", Managed::Value(cfg.send_on_enter.into())),
        (
            "send_while_running",
            Managed::Value(text(match cfg.send_while_running {
                SendMode::Queue => "queue",
                SendMode::Steer => "steer",
            })),
        ),
        (
            "team_send_while_running",
            Managed::Value(text(match cfg.team_send_while_running {
                SendMode::Queue => "queue",
                SendMode::Steer => "steer",
            })),
        ),
        (
            "max_broadcast_hops",
            Managed::Value(cfg.max_broadcast_hops.map_or(Value::Null, Value::from)),
        ),
        (
            "fork_handoff_prompt",
            Managed::Value(prompt(&cfg.fork_handoff_prompt)),
        ),
        (
            "fork_resume_prompt",
            Managed::Value(prompt(&cfg.fork_resume_prompt)),
        ),
        (
            "diff_review_prompt",
            Managed::Value(prompt(&cfg.diff_review_prompt)),
        ),
        ("language", Managed::Value(text(language_key(cfg.language)))),
        ("theme_mode", Managed::Value(text(cfg.theme_mode.key()))),
        ("animations_3d", Managed::Value(cfg.animations_3d.into())),
        (
            "editor",
            block(vec![
                ("insert_spaces", cfg.insert_spaces.into()),
                ("tab_size", cfg.tab_size.into()),
                (
                    "format_markdown_on_save",
                    cfg.format_markdown_on_save.into(),
                ),
            ]),
        ),
        (
            "remote",
            block(vec![
                ("udp_port", cfg.remote_udp_port.into()),
                ("port_mapping", cfg.remote_port_mapping.into()),
                (
                    "worker_url",
                    text(cfg.remote_worker_url.as_deref().unwrap_or("")),
                ),
            ]),
        ),
        (
            "voice",
            block(vec![
                ("cli_path", optional(cfg.voice_cli_path.as_deref())),
                ("model", text(&cfg.voice_model)),
                ("language", text(&cfg.voice_language)),
            ]),
        ),
        (
            "local_ai",
            block(vec![(
                "disabled_tools",
                Value::from(cfg.local_ai_disabled_tools.clone()),
            )]),
        ),
        ("shortcuts", Managed::Block(shortcuts)),
        (Mode::Dark.block(), colors(&cfg.theme)),
        (Mode::Light.block(), colors(&cfg.theme_light)),
        (Mode::Abyss.block(), colors(&cfg.theme_abyss)),
        (Mode::Sunset.block(), colors(&cfg.theme_sunset)),
        (Mode::Blood.block(), colors(&cfg.theme_blood)),
        (Mode::Circuit.block(), colors(&cfg.theme_circuit)),
        (Mode::Custom.block(), colors(&cfg.theme_custom)),
    ]
}

/// `cfg` as the JSON object `Config::parse` reads back to the same settings.
pub fn config_json(cfg: &Config) -> serde_json::Map<String, Value> {
    managed(cfg)
        .into_iter()
        .map(|(key, value)| {
            let value = match value {
                Managed::Value(v) => v,
                Managed::Block(entries) => Value::Object(entries.into_iter().collect()),
            };
            (key.to_string(), value)
        })
        .collect()
}

/// Every settings key with its default value: the authoritative key schema.
pub(crate) fn defaults_schema() -> serde_json::Map<String, Value> {
    config_json(&Config::default())
}

/// `cfg` as a JSON value object.
pub(crate) fn config_json_value(cfg: &Config) -> Value {
    Value::Object(config_json(cfg))
}

/// Writes `cfg` to the settings file, keeping the keys it does not manage and the order and
/// layout of the rest. A file that does not exist yet is created. Blocking.
pub fn save_config(path: &Path, cfg: &Config) -> Result<(), String> {
    if !path.exists() {
        let text = with_config("{}", cfg)?;
        return std::fs::write(path, text + "\n")
            .map_err(|e| format!("could not write settings ({e})"));
    }
    // The write replaces the file, so a symlinked settings.json is followed first.
    let path = std::fs::canonicalize(path).map_err(|e| format!("cannot read settings ({e})"))?;
    let text = std::fs::read_to_string(&path).map_err(|e| format!("cannot read settings ({e})"))?;
    let next = with_config(&text, cfg)?;
    crate::workspace::editor::write_atomic(&path, &next)
        .map_err(|e| format!("could not write settings ({e})"))
}

/// `text`, a settings file, with every managed key set to `cfg`'s value where it is (or added
/// first); keys it does not manage stay, also inside the blocks. A file that is not a JSON object
/// is an error, never overwritten.
pub(super) fn with_config(text: &str, cfg: &Config) -> Result<String, String> {
    let parse = |text: &str| {
        serde_json::from_str::<serde_json::Map<String, Value>>(text)
            .map_err(|e| format!("settings.json is invalid ({e})"))
    };
    let mut object = parse(text)?;
    let mut out = text.to_string();
    // Back to front: a key the file lacks is added first, so they end up in order.
    for (key, value) in managed(cfg).into_iter().rev() {
        let raw = match value {
            Managed::Value(v) => v.to_string(),
            Managed::Block(mut entries) => {
                // The shortcuts block holds only actions: an unknown name there is an error.
                if key != "shortcuts" {
                    if let Some(Value::Object(old)) = object.get(key) {
                        for (k, v) in old {
                            if !entries.iter().any(|(e, _)| e == k) {
                                entries.push((k.clone(), v.clone()));
                            }
                        }
                    }
                }
                json_object(entries.iter().map(|(k, v)| (k.as_str(), v.to_string())))
            }
        };
        out = with_raw_key(&out, &object, key, &raw)?;
        object = parse(&out)?;
    }
    Ok(out)
}

/// Replaces `path` with the defaults, keeping the old file as `<name>.bak`. The live reload
/// applies them.
pub fn restore_defaults(path: &Path) -> Result<(), String> {
    if path.exists() {
        let mut bak = path.as_os_str().to_owned();
        bak.push(".bak");
        std::fs::copy(path, &bak).map_err(|e| format!("could not back up settings ({e})"))?;
    }
    std::fs::write(path, defaults_json() + "\n")
        .map_err(|e| format!("could not write settings ({e})"))
}

/// Sets `theme_mode` in the settings file, leaving the rest of its text as written. A file that
/// is not a JSON object is left alone. Blocking.
pub fn save_theme_mode(path: &Path, mode: Mode) -> Result<(), String> {
    save_string_key(path, "theme_mode", mode.key())
}

/// Sets `font_size`, leaving the rest of the file's text as written. A file that is not a JSON
/// object is left alone. Blocking.
pub fn save_font_size(path: &Path, size: f32) -> Result<(), String> {
    // The write replaces the file, so a symlinked settings.json is followed first.
    let path = std::fs::canonicalize(path).map_err(|e| format!("cannot read settings ({e})"))?;
    let text = std::fs::read_to_string(&path).map_err(|e| format!("cannot read settings ({e})"))?;
    let next = with_font_size(&text, size)?;
    crate::workspace::editor::write_atomic(&path, &next)
        .map_err(|e| format!("could not write settings ({e})"))
}

/// `text`, a JSON object, with the top-level `font_size` set to `size`.
pub(super) fn with_font_size(text: &str, size: f32) -> Result<String, String> {
    let object: serde_json::Map<String, Value> =
        serde_json::from_str(text).map_err(|e| format!("settings.json is invalid ({e})"))?;
    with_raw_key(text, &object, "font_size", &f32_value(size).to_string())
}

/// Saves of `font_size`, which a held zoom key asks for faster than the disk answers: one write
/// at a time, each of the newest size, so an older one never lands last.
#[derive(Default)]
pub struct FontSizeSaver {
    newest: AtomicU32,
    writing: Mutex<()>,
}

impl FontSizeSaver {
    /// Records `size` as the one to save. Never blocks.
    pub fn request(&self, size: f32) {
        self.newest.store(size.to_bits(), Ordering::SeqCst);
    }

    /// Writes the newest requested size. Blocking.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        save_font_size(path, f32::from_bits(self.newest.load(Ordering::SeqCst)))
    }
}

/// Sets `language` (`None` is `"auto"`) the way `save_theme_mode` sets its key. Blocking.
pub fn save_language(path: &Path, language: Option<Locale>) -> Result<(), String> {
    save_string_key(path, "language", language_key(language))
}

/// The `language` value in settings.json.
pub fn language_key(language: Option<Locale>) -> &'static str {
    language.map_or("auto", Locale::code)
}

/// Sets `remote.udp_port`, keeping the block's other keys. Blocking.
pub fn save_remote_udp_port(path: &Path, port: u16) -> Result<(), String> {
    let path = std::fs::canonicalize(path).map_err(|e| format!("cannot read settings ({e})"))?;
    let text = std::fs::read_to_string(&path).map_err(|e| format!("cannot read settings ({e})"))?;
    let next = with_remote_udp_port(&text, port)?;
    crate::workspace::editor::write_atomic(&path, &next)
        .map_err(|e| format!("could not write settings ({e})"))
}

/// `text` with `remote.udp_port` set to `port`; the `remote` block is rewritten in place (or
/// added first) with its other keys kept.
pub(super) fn with_remote_udp_port(text: &str, port: u16) -> Result<String, String> {
    let object: serde_json::Map<String, Value> =
        serde_json::from_str(text).map_err(|e| format!("settings.json is invalid ({e})"))?;
    let mut block = match object.get("remote") {
        Some(Value::Object(b)) => b.clone(),
        _ => serde_json::Map::new(),
    };
    block.insert("udp_port".into(), Value::from(port));
    let raw = json_object(block.iter().map(|(k, v)| (k.as_str(), v.to_string())));
    with_raw_key(text, &object, "remote", &raw)
}

/// Sets `voice.<key>` (`cli_path`, `model` or `language`; `None` is `null`), keeping the block's
/// other keys. Blocking.
pub fn save_voice_key(path: &Path, key: &str, value: Option<&str>) -> Result<(), String> {
    let path = std::fs::canonicalize(path).map_err(|e| format!("cannot read settings ({e})"))?;
    let text = std::fs::read_to_string(&path).map_err(|e| format!("cannot read settings ({e})"))?;
    let next = with_voice_key(&text, key, value)?;
    crate::workspace::editor::write_atomic(&path, &next)
        .map_err(|e| format!("could not write settings ({e})"))
}

/// `text` with `voice.<key>` set; the `voice` block is rewritten in place (or added first) with its
/// other keys kept.
pub(super) fn with_voice_key(text: &str, key: &str, value: Option<&str>) -> Result<String, String> {
    let object: serde_json::Map<String, Value> =
        serde_json::from_str(text).map_err(|e| format!("settings.json is invalid ({e})"))?;
    let mut block = match object.get("voice") {
        Some(Value::Object(b)) => b.clone(),
        _ => serde_json::Map::new(),
    };
    block.insert(key.into(), value.map_or(Value::Null, Value::from));
    let raw = json_object(block.iter().map(|(k, v)| (k.as_str(), v.to_string())));
    with_raw_key(text, &object, "voice", &raw)
}

fn save_string_key(path: &Path, key: &str, value: &str) -> Result<(), String> {
    // The write replaces the file, so a symlinked settings.json is followed first.
    let path = std::fs::canonicalize(path).map_err(|e| format!("cannot read settings ({e})"))?;
    let text = std::fs::read_to_string(&path).map_err(|e| format!("cannot read settings ({e})"))?;
    let next = with_string_key(&text, key, value)?;
    crate::workspace::editor::write_atomic(&path, &next)
        .map_err(|e| format!("could not write settings ({e})"))
}

/// `text`, a JSON object, with the top-level `key` set to the string `value`: an existing value is
/// replaced where it is (every one, if the key repeats), else the key is added first.
pub(super) fn with_string_key(text: &str, key: &str, value: &str) -> Result<String, String> {
    let object: serde_json::Map<String, Value> =
        serde_json::from_str(text).map_err(|e| format!("settings.json is invalid ({e})"))?;
    with_raw_key(text, &object, key, &Value::from(value).to_string())
}

/// `text` with the top-level `key` set to the JSON `raw`, replaced where it is or added first.
fn with_raw_key(
    text: &str,
    object: &serde_json::Map<String, Value>,
    key: &str,
    raw: &str,
) -> Result<String, String> {
    // Indented as a value of the top-level object.
    let raw = raw.replace('\n', "\n  ");
    if !top_level_values(text, key).is_empty() {
        return Ok(replace_values(text, key, &raw));
    }
    let mut out = text.to_string();
    let open = text.find('{').ok_or("settings.json is not an object")? + 1;
    let comma = if object.is_empty() { "\n" } else { "," };
    out.insert_str(open, &format!("\n  {}: {raw}{comma}", Value::from(key)));
    Ok(out)
}

/// Where the values of the top-level `key` sit in `text`, which must be a valid JSON object.
pub(super) fn top_level_values(text: &str, key: &str) -> Vec<std::ops::Range<usize>> {
    let bytes = text.as_bytes();
    let skip_space = |mut i: usize| {
        while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        i
    };
    let mut found = Vec::new();
    let (mut depth, mut i) = (0usize, 0);
    while i < bytes.len() {
        match bytes[i] {
            b'{' | b'[' => depth += 1,
            b'}' | b']' => depth = depth.saturating_sub(1),
            b'"' => {
                let end = string_end(bytes, i);
                let colon = skip_space(end);
                if depth == 1
                    && bytes.get(colon) == Some(&b':')
                    && serde_json::from_str::<String>(&text[i..end]).is_ok_and(|k| k == key)
                {
                    let start = skip_space(colon + 1);
                    let mut values =
                        serde_json::Deserializer::from_str(&text[start..]).into_iter::<Value>();
                    if values.next().is_some_and(|v| v.is_ok()) {
                        found.push(start..start + values.byte_offset());
                        i = start + values.byte_offset();
                        continue;
                    }
                }
                i = end;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    found
}

/// The index just past the string starting at `bytes[start]` (a quote).
pub(super) fn string_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => return i + 1,
            _ => i += 1,
        }
    }
    bytes.len()
}

/// Reads `path`, writing the defaults first when it does not exist. A bad file yields the
/// defaults and the reason.
pub fn load(path: &Path) -> (Config, Option<String>) {
    if !path.exists() {
        let defaults = defaults_json();
        if let Err(e) = std::fs::write(path, defaults + "\n") {
            tracing::warn!(error = %e, "could not write settings.json");
        }
        return (Config::default(), None);
    }
    let parsed = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read ({e})"))
        .and_then(|text| Config::parse(&text));
    match parsed {
        Ok(cfg) => (cfg, None),
        Err(reason) => {
            tracing::warn!(%reason, "settings.json ignored");
            (Config::default(), Some(format!("settings.json: {reason}")))
        }
    }
}

/// Schedules checks of the file's mtime, at most one per `POLL`; the stat itself is the
/// caller's to run off the UI thread.
pub struct Watch {
    pub(super) path: PathBuf,
    pub(super) mtime: Option<SystemTime>,
    pub(super) checked: Instant,
    pub(super) in_flight: bool,
}

impl Watch {
    pub fn new(path: PathBuf) -> Self {
        let mtime = mtime(&path);
        Watch {
            path,
            mtime,
            checked: Instant::now(),
            in_flight: false,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether a check should start now: one per `POLL`, none while another is in flight.
    pub fn due(&mut self, now: Instant) -> bool {
        if self.in_flight || now.saturating_duration_since(self.checked) < POLL {
            return false;
        }
        self.checked = now;
        self.in_flight = true;
        true
    }

    /// The mtime the last finished check saw.
    pub fn known(&self) -> Option<SystemTime> {
        self.mtime
    }

    /// Records a finished check's mtime and allows the next one.
    pub fn landed(&mut self, mtime: Option<SystemTime>) {
        self.mtime = mtime;
        self.in_flight = false;
    }
}

pub(crate) fn mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}
