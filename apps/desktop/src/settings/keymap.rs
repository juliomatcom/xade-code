//! The single source of keyboard shortcuts: the dispatcher (`App::run_action`), the keymaps
//! modal and the button tooltips all read the current `Keymap`, built from the defaults below
//! and the `shortcuts` block of `settings.json`.

use std::sync::{Arc, LazyLock, PoisonError, RwLock};
use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers};

mod chord;
mod defs;
mod labels;
mod send;
#[cfg(test)]
mod tests;

pub use chord::*;
pub use defs::*;
pub use labels::*;
pub use send::*;

/// How long the second key of a chord may take.
pub const CHORD_TIMEOUT: Duration = Duration::from_millis(1500);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    NewSession,
    NewMultiSession,
    NewTerminal,
    NewFile,
    OpenFile,
    Save,
    SaveAs,
    OpenPicker,
    SearchSessions,
    QuickOpen,
    RevealInSidebar,
    CollapseTree,
    Find,
    Send,
    /// While a turn runs: queue instead of steer, or the reverse.
    SendOther,
    Stop,
    CloseWindow,
    FocusWindow(u8),
    NextWindow,
    PrevWindow,
    Maximize,
    ToggleSidebar,
    Retile,
    ToggleView,
    ToggleAuto,
    /// Starts voice input in the focused chat, or stops it and transcribes.
    ToggleVoice,
    Shortcuts,
    OpenSettings,
    /// Makes the text one point larger.
    ZoomIn,
    /// Makes the text one point smaller.
    ZoomOut,
    /// Back to the default text size.
    ZoomReset,
    CloseModal,
    /// Debug builds only: panics in the UI handler, to try the crash safety net.
    #[cfg(debug_assertions)]
    DebugPanic,
    /// Debug builds only: kills the store writer thread.
    #[cfg(debug_assertions)]
    DebugKillWriter,
}

impl Action {
    /// Handled where the key is read (composer, modals), so the dispatcher leaves it alone.
    fn is_local(self) -> bool {
        matches!(self, Action::Send | Action::SendOther | Action::CloseModal)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Group {
    Sessions,
    Files,
    Chat,
    Layout,
    General,
}

impl Group {
    /// The heading the keymaps modal shows.
    pub fn name(self) -> &'static str {
        let t = &crate::i18n::t().settings;
        match self {
            Group::Sessions => t.keymap_group_sessions,
            Group::Files => t.keymap_group_files,
            Group::Chat => t.keymap_group_chat,
            Group::Layout => t.keymap_group_layout,
            Group::General => t.keymap_group_general,
        }
    }
}

pub const GROUPS: [Group; 5] = [
    Group::Sessions,
    Group::Files,
    Group::Chat,
    Group::Layout,
    Group::General,
];

/// A shortcut's description: read from the settings table when shown, so it follows the language.
#[derive(Clone, Copy)]
pub struct Title(fn(&crate::i18n::settings::Strings) -> &'static str);

impl Title {
    pub const fn new(of: fn(&crate::i18n::settings::Strings) -> &'static str) -> Self {
        Title(of)
    }

    /// The description in the current language.
    pub fn get(self) -> &'static str {
        (self.0)(&crate::i18n::t().settings)
    }
}

/// Compared and printed by its English, so a language cannot change what two titles are.
impl PartialEq for Title {
    fn eq(&self, other: &Self) -> bool {
        (self.0)(&crate::i18n::settings::EN) == (other.0)(&crate::i18n::settings::EN)
    }
}

impl std::fmt::Debug for Title {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", (self.0)(&crate::i18n::settings::EN))
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Stroke {
    pub mods: Modifiers,
    pub key: Key,
}

/// How the modal lists a binding.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Show {
    Row,
    /// One row for a run of bindings, shown as "first ... last" (the last is this action's).
    Through(Action),
    Hidden,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Binding {
    pub action: Action,
    pub group: Group,
    pub title: Title,
    /// The `settings.json` name; `None` for the fixed bindings.
    pub name: Option<&'static str>,
    /// One stroke, or two for a chord.
    pub keys: Vec<Stroke>,
    pub show: Show,
}

fn parse_stroke(text: &str) -> Result<Stroke, String> {
    let parts: Vec<&str> = text.split('+').map(str::trim).collect();
    let (key, mod_parts) = parts.split_last().ok_or("empty shortcut")?;
    let mut mods = Modifiers::NONE;
    for m in mod_parts {
        mods = mods.plus(match m.to_ascii_lowercase().as_str() {
            "cmd" => Modifiers::COMMAND,
            "ctrl" => Modifiers::CTRL,
            "alt" => Modifiers::ALT,
            "shift" => Modifiers::SHIFT,
            _ => return Err(format!("unknown modifier \"{m}\" in \"{text}\"")),
        });
    }
    let mut capitalized = key.to_ascii_lowercase();
    if let Some(first) = capitalized.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    let key = Key::from_name(key)
        .or_else(|| Key::from_name(&capitalized))
        .ok_or_else(|| format!("unknown key \"{key}\" in \"{text}\""))?;
    Ok(Stroke { mods, key })
}

/// One stroke as `settings.json` spells it: "cmd+shift+t".
fn stroke_text(s: &Stroke) -> String {
    let m = s.mods;
    let mut out = String::new();
    for (on, name) in [
        (m.command || m.mac_cmd, "cmd+"),
        (m.ctrl, "ctrl+"),
        (m.alt, "alt+"),
        (m.shift, "shift+"),
    ] {
        if on {
            out.push_str(name);
        }
    }
    out + &s.key.name().to_ascii_lowercase()
}

/// "cmd+t", or two space-separated strokes for a chord ("cmd+k cmd+m").
fn parse_keys(text: &str) -> Result<Vec<Stroke>, String> {
    let keys = text
        .split_whitespace()
        .map(parse_stroke)
        .collect::<Result<Vec<_>, _>>()?;
    match keys.len() {
        1 | 2 => Ok(keys),
        0 => Err("empty shortcut".into()),
        _ => Err(format!("\"{text}\" has more than two keys")),
    }
}

/// Every binding with its effective keys.
#[derive(Clone, PartialEq, Debug)]
pub struct Keymap {
    bindings: Vec<Binding>,
}

impl Default for Keymap {
    fn default() -> Self {
        Keymap::parse(&serde_json::Map::new()).unwrap_or(Keymap {
            bindings: Vec::new(),
        })
    }
}

impl Keymap {
    /// The defaults with `overrides` (action name -> keys text) applied. An unknown action, an
    /// invalid shortcut, two of the user's own bindings on the same keys, or a single key that
    /// also starts a chord is an error. A default the user's own binding takes the keys of is
    /// dropped instead (that action stays unbound), so a shortcut added in a later version never
    /// voids a user's settings.
    pub fn parse(overrides: &serde_json::Map<String, serde_json::Value>) -> Result<Keymap, String> {
        if let Some(name) = overrides
            .keys()
            .find(|n| !DEFS.iter().any(|d| d.name == Some(n.as_str())))
        {
            return Err(format!("shortcuts: unknown action \"{name}\""));
        }
        let mut bindings = Vec::with_capacity(DEFS.len());
        let mut overridden = Vec::with_capacity(DEFS.len());
        for d in DEFS {
            let who = d.name.unwrap_or(d.title.get());
            let text = match d.name.and_then(|n| overrides.get(n)) {
                None => d.keys,
                Some(serde_json::Value::String(s)) => s,
                Some(_) => return Err(format!("shortcuts.{who}: expected a string")),
            };
            overridden.push(d.name.is_some_and(|n| overrides.contains_key(n)));
            let keys = parse_keys(text).map_err(|e| format!("shortcuts.{who}: {e}"))?;
            if d.action.is_local() && keys.len() != 1 {
                return Err(format!("shortcuts.{who}: must be a single key"));
            }
            bindings.push(Binding {
                action: d.action,
                group: d.group,
                title: d.title,
                name: d.name,
                keys,
                show: d.show,
            });
        }
        let mut dropped = vec![false; bindings.len()];
        for (i, a) in bindings.iter().enumerate() {
            for (j, b) in bindings.iter().enumerate().skip(i + 1) {
                if dropped[i] || dropped[j] {
                    continue;
                }
                let clash = a.keys == b.keys
                    || matches!((a.keys.as_slice(), b.keys.as_slice()),
                        ([s], [f, _]) | ([f, _], [s]) if s == f);
                if clash {
                    // The user's own binding can take keys from a default the user could have
                    // rebound, but not from a fixed one (Escape, Enter).
                    let default = if overridden[i] { j } else { i };
                    if overridden[i] != overridden[j] && bindings[default].name.is_some() {
                        dropped[default] = true;
                        tracing::debug!(
                            action = bindings[default].name.unwrap_or("fixed"),
                            "a default shortcut is unbound: your own binding uses its keys"
                        );
                        continue;
                    }
                    return Err(format!(
                        "shortcuts: {} and {} clash (same keys, or one is the start of the other's chord)",
                        a.name.unwrap_or(a.title.get()),
                        b.name.unwrap_or(b.title.get())
                    ));
                }
            }
        }
        let mut index = 0;
        bindings.retain(|_| {
            index += 1;
            !dropped[index - 1]
        });
        Ok(Keymap { bindings })
    }

    /// Every configurable binding as the `shortcuts` block holds it: action name -> keys text
    /// ("cmd+shift+t", "cmd+k cmd+m"). A default another binding took the keys of is absent.
    pub fn export(&self) -> std::collections::BTreeMap<String, String> {
        self.bindings
            .iter()
            .filter_map(|b| {
                let keys: Vec<String> = b.keys.iter().map(stroke_text).collect();
                Some((b.name?.to_string(), keys.join(" ")))
            })
            .collect()
    }

    pub fn bindings(&self) -> &[Binding] {
        &self.bindings
    }

    pub fn find(&self, action: Action) -> Option<&Binding> {
        self.bindings.iter().find(|b| b.action == action)
    }

    /// "⌘N", "⌘K ⌘S" (or "Ctrl+N", "Ctrl+K Ctrl+S" off macOS).
    pub fn label(&self, b: &Binding, mac: bool) -> String {
        let mut text = keys_label(&b.keys, mac);
        if let Show::Through(last) = b.show {
            if let Some(last) = self.find(last) {
                text.push_str(" \u{2026} ");
                text.push_str(&keys_label(&last.keys, mac));
            }
        }
        text
    }
}

/// The keymap in effect, replaced when `settings.json` is (re)applied.
static CURRENT: LazyLock<RwLock<Arc<Keymap>>> =
    LazyLock::new(|| RwLock::new(Arc::new(Keymap::default())));

pub fn current() -> Arc<Keymap> {
    Arc::clone(&CURRENT.read().unwrap_or_else(PoisonError::into_inner))
}

pub fn set_current(keymap: Arc<Keymap>) {
    *CURRENT.write().unwrap_or_else(PoisonError::into_inner) = keymap;
}
