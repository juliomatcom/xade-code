//! The default shortcut table.

use super::*;

/// A binding as shipped: static metadata plus the default keys as `settings.json` text.
pub(super) struct Def {
    pub(super) name: Option<&'static str>,
    pub(super) action: Action,
    pub(super) group: Group,
    pub(super) title: Title,
    pub(super) keys: &'static str,
    pub(super) show: Show,
}

pub(super) const fn row(
    name: &'static str,
    action: Action,
    group: Group,
    title: Title,
    keys: &'static str,
) -> Def {
    Def {
        name: Some(name),
        action,
        group,
        title,
        keys,
        show: Show::Row,
    }
}

pub(super) const fn focus(name: &'static str, n: u8, keys: &'static str) -> Def {
    Def {
        name: Some(name),
        action: Action::FocusWindow(n),
        group: Group::Layout,
        title: Title::new(|t| t.keymap_focus_window),
        keys,
        show: if n == 1 {
            Show::Through(Action::FocusWindow(9))
        } else {
            Show::Hidden
        },
    }
}

/// A binding `settings.json` cannot change.
pub(super) const fn fixed(action: Action, group: Group, title: Title, keys: &'static str) -> Def {
    Def {
        name: None,
        action,
        group,
        title,
        keys,
        show: Show::Row,
    }
}

/// A fixed binding the keymaps modal never lists.
#[cfg(debug_assertions)]
pub(super) const fn hidden(action: Action, keys: &'static str) -> Def {
    Def {
        show: Show::Hidden,
        ..fixed(action, Group::General, Title::new(|_| "Debug"), keys)
    }
}

pub(super) static DEFS: &[Def] = &[
    row(
        "new_session",
        Action::NewSession,
        Group::Sessions,
        Title::new(|t| t.keymap_new_session),
        "cmd+t",
    ),
    row(
        "new_multi_session",
        Action::NewMultiSession,
        Group::Sessions,
        Title::new(|t| t.keymap_new_multi_session),
        "cmd+shift+n",
    ),
    row(
        "new_terminal",
        Action::NewTerminal,
        Group::Sessions,
        Title::new(|t| t.keymap_new_terminal),
        "cmd+shift+t",
    ),
    row(
        "new_file",
        Action::NewFile,
        Group::Files,
        Title::new(|t| t.keymap_new_file),
        "cmd+n",
    ),
    row(
        "open_file",
        Action::OpenFile,
        Group::Files,
        Title::new(|t| t.keymap_open_file),
        "cmd+o",
    ),
    row(
        "save",
        Action::Save,
        Group::Files,
        Title::new(|t| t.keymap_save),
        "cmd+s",
    ),
    row(
        "save_as",
        Action::SaveAs,
        Group::Files,
        Title::new(|t| t.keymap_save_as),
        "cmd+shift+s",
    ),
    row(
        "open_picker",
        Action::OpenPicker,
        Group::Sessions,
        Title::new(|t| t.keymap_open_picker),
        "cmd+shift+p",
    ),
    row(
        "search_sessions",
        Action::SearchSessions,
        Group::Sessions,
        Title::new(|t| t.keymap_search_sessions),
        "cmd+shift+f",
    ),
    row(
        "quick_open",
        Action::QuickOpen,
        Group::Files,
        Title::new(|t| t.keymap_quick_open),
        "cmd+p",
    ),
    row(
        "reveal_in_sidebar",
        Action::RevealInSidebar,
        Group::Files,
        Title::new(|t| t.keymap_reveal_in_sidebar),
        "cmd+shift+r",
    ),
    row(
        "collapse_tree",
        Action::CollapseTree,
        Group::Files,
        Title::new(|t| t.keymap_collapse_tree),
        "cmd+shift+c",
    ),
    row(
        "close_window",
        Action::CloseWindow,
        Group::Sessions,
        Title::new(|t| t.keymap_close_window),
        "cmd+w",
    ),
    row(
        "send",
        Action::Send,
        Group::Chat,
        Title::new(|t| t.keymap_send),
        "cmd+enter",
    ),
    row(
        "send_other",
        Action::SendOther,
        Group::Chat,
        Title::new(|t| t.keymap_send_other),
        "cmd+shift+enter",
    ),
    row(
        "stop",
        Action::Stop,
        Group::Chat,
        Title::new(|t| t.keymap_stop),
        "cmd+period",
    ),
    row(
        "toggle_auto",
        Action::ToggleAuto,
        Group::Chat,
        Title::new(|t| t.keymap_toggle_auto),
        "cmd+shift+a",
    ),
    row(
        "toggle_voice",
        Action::ToggleVoice,
        Group::Chat,
        Title::new(|t| t.keymap_toggle_voice),
        "cmd+shift+m",
    ),
    focus("focus_window_1", 1, "cmd+1"),
    focus("focus_window_2", 2, "cmd+2"),
    focus("focus_window_3", 3, "cmd+3"),
    focus("focus_window_4", 4, "cmd+4"),
    focus("focus_window_5", 5, "cmd+5"),
    focus("focus_window_6", 6, "cmd+6"),
    focus("focus_window_7", 7, "cmd+7"),
    focus("focus_window_8", 8, "cmd+8"),
    focus("focus_window_9", 9, "cmd+9"),
    row(
        "next_window",
        Action::NextWindow,
        Group::Layout,
        Title::new(|t| t.keymap_next_window),
        "ctrl+tab",
    ),
    row(
        "prev_window",
        Action::PrevWindow,
        Group::Layout,
        Title::new(|t| t.keymap_prev_window),
        "ctrl+shift+tab",
    ),
    row(
        "maximize",
        Action::Maximize,
        Group::Layout,
        Title::new(|t| t.keymap_maximize),
        "cmd+k cmd+m",
    ),
    row(
        "retile",
        Action::Retile,
        Group::Layout,
        Title::new(|t| t.keymap_retile),
        "cmd+r",
    ),
    row(
        "toggle_sidebar",
        Action::ToggleSidebar,
        Group::Layout,
        Title::new(|t| t.keymap_toggle_sidebar),
        "cmd+b",
    ),
    row(
        "find",
        Action::Find,
        Group::General,
        Title::new(|t| t.keymap_find),
        "cmd+f",
    ),
    row(
        "toggle_view",
        Action::ToggleView,
        Group::General,
        Title::new(|t| t.keymap_toggle_view),
        "cmd+shift+h",
    ),
    row(
        "shortcuts",
        Action::Shortcuts,
        Group::General,
        Title::new(|t| t.keymap_shortcuts),
        "cmd+k cmd+s",
    ),
    row(
        "open_settings",
        Action::OpenSettings,
        Group::General,
        Title::new(|t| t.keymap_open_settings),
        "cmd+comma",
    ),
    row(
        "zoom_in",
        Action::ZoomIn,
        Group::General,
        Title::new(|t| t.keymap_zoom_in),
        "cmd+equals",
    ),
    row(
        "zoom_out",
        Action::ZoomOut,
        Group::General,
        Title::new(|t| t.keymap_zoom_out),
        "cmd+minus",
    ),
    row(
        "zoom_reset",
        Action::ZoomReset,
        Group::General,
        Title::new(|t| t.keymap_zoom_reset),
        "cmd+0",
    ),
    fixed(
        Action::CloseModal,
        Group::General,
        Title::new(|t| t.keymap_close_modal),
        "escape",
    ),
    #[cfg(debug_assertions)]
    hidden(Action::DebugPanic, "cmd+shift+alt+p"),
    #[cfg(debug_assertions)]
    hidden(Action::DebugKillWriter, "cmd+shift+alt+w"),
];

/// The default keys of every configurable action, group by group: the order of the `shortcuts`
/// block of a new settings.json.
pub fn default_shortcuts() -> Vec<(&'static str, &'static str)> {
    GROUPS
        .iter()
        .flat_map(|group| DEFS.iter().filter(move |d| d.group == *group))
        .filter_map(|d| Some((d.name?, d.keys)))
        .collect()
}
