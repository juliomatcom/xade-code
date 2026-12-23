//! Button glyphs (checked by `glyphs_exist`). Drawn by the app's icon font:
//! Phosphor's codepoints moved to U+10xxxx, which no text font uses. After adding one, rebuild the
//! font with `scripts/subset-icons.py`.

pub const PLUS: &str = "\u{10E3D4}"; // plus
pub const NEW_SESSION: &str = "\u{10E34C}"; // note-pencil
pub const ADD_DIR: &str = "\u{10E258}"; // folder-plus
pub const TILE: &str = "\u{10E464}"; // squares-four
pub const HOME: &str = "\u{10E466}"; // stack
pub const DATABASE: &str = "\u{10E1DE}"; // database
pub const USAGE: &str = "\u{10E152}"; // chart-bar-horizontal, stood up by subset-icons.py
pub const WORKSPACE: &str = "\u{10E560}"; // desktop
pub const STOP: &str = "\u{10E46C}"; // stop
pub const PAUSE: &str = "\u{10E39E}"; // pause
pub const CLOSE: &str = "\u{10E4F6}"; // x
pub const COLLAPSE: &str = "\u{10E32A}"; // minus
pub const MAXIMIZE: &str = "\u{10E45E}"; // square
pub const ZOOM: &str = "\u{10E0A6}"; // arrows-out-simple
pub const RESTORE: &str = "\u{10E1CC}"; // copy-simple
pub const APPROVE: &str = "\u{10E182}"; // check
pub const DENY: &str = "\u{10E3DE}"; // prohibit
pub const ACCEPT: &str = APPROVE;
pub const CANCEL: &str = CLOSE;
pub const VSCODE: &str = "\u{10E5DE}"; // arrow-square-out
pub const EXTERNAL_LINK: &str = VSCODE;
pub const REVIEW: &str = "\u{10E30C}"; // magnifying-glass
pub const SEARCH: &str = REVIEW;
pub const RETRY: &str = "\u{10E094}"; // arrows-clockwise
pub const PREV: &str = "\u{10E138}"; // caret-left
pub const NEXT: &str = "\u{10E13A}"; // caret-right
pub const AUTO: &str = "\u{10E3FE}"; // rocket-launch
pub const IMPROVEMENTS: &str = AUTO;
pub const MENU: &str = "\u{10E2F0}"; // list
pub const ABOUT: &str = "\u{10E2CE}"; // info
/// A terminal: providers are CLIs.
pub const PROVIDERS: &str = "\u{10EAE8}"; // terminal-window
pub const STATUS: &str = PROVIDERS;
pub const TERMINAL: &str = PROVIDERS;
pub const GUIDE: &str = "\u{10E0E6}"; // book-open
pub const HELP: &str = "\u{10E3E8}"; // question
pub const OPEN_SESSION: &str = "\u{10E17C}"; // chats
pub const COMMENT: &str = OPEN_SESSION;
pub const REWIND: &str = "\u{10E1A0}"; // clock-counter-clockwise
pub const SHORTCUTS: &str = "\u{10E2D8}"; // keyboard
pub const SETTINGS: &str = "\u{10E270}"; // gear
pub const THEME: &str = "\u{10E6C8}"; // palette
pub const WARNING: &str = "\u{10E4E0}"; // warning
pub const COPY: &str = "\u{10E1CA}"; // copy
pub const QUOTE: &str = "\u{10E660}"; // quotes
pub const BUG: &str = "\u{10E5F4}"; // bug
pub const TRASH: &str = "\u{10E4A6}"; // trash
pub const EXIT: &str = CLOSE;
pub const FORK: &str = "\u{10E27E}"; // git-fork
pub const GIT_BRANCH: &str = "\u{10E278}"; // git-branch
pub const DIFF_REVIEW: &str = "\u{10E27C}"; // git-diff
pub const CHANGES_REVIEW: &str = "\u{10E220}"; // eye
pub const MULTI: &str = "\u{10E4D6}"; // users
pub const WHATS_NEW: &str = "\u{10E6A2}"; // sparkle
pub const FOLDER: &str = "\u{10E24A}"; // folder
pub const FOLDER_OPEN: &str = "\u{10E256}"; // folder-open
pub const FILE: &str = "\u{10E23A}"; // file-text
pub const MEMORY: &str = GUIDE;
pub const COLLAPSED: &str = NEXT;
pub const EXPANDED: &str = "\u{10E136}"; // caret-down
pub const COLLAPSE_TREE: &str = "\u{10ED4C}"; // minus-square
pub const ARCHIVE: &str = COLLAPSE_TREE;
pub const SUPPORT: &str = "\u{10E2A8}"; // heart
pub const REMOTE_RELAY: &str = "\u{10E1E0}"; // device-mobile
pub const SECURE: &str = "\u{10E40C}"; // shield-check
pub const STAR: &str = "\u{10E46A}"; // star
pub const COMPUTER: &str = "\u{10E1DC}"; // cursor
pub const SCHEDULE: &str = "\u{10E19A}"; // clock
pub const MIC: &str = "\u{10E326}"; // microphone
pub const ATTACH: &str = "\u{10E39A}"; // paperclip
pub const NEW_FILE: &str = "\u{10E236}"; // file-plus
pub const CUT: &str = "\u{10EAE0}"; // scissors
pub const PASTE: &str = "\u{10E196}"; // clipboard
pub const RENAME: &str = "\u{10E3B4}"; // pencil-simple
pub const LINK: &str = "\u{10E2E2}"; // link

/// `"{icon} {label}"`.
pub fn with(icon: &str, label: &str) -> String {
    format!("{icon} {label}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::config;

    #[test]
    fn glyphs_exist() {
        let all = [
            PLUS,
            NEW_SESSION,
            REWIND,
            PROVIDERS,
            ADD_DIR,
            TILE,
            HOME,
            DATABASE,
            WORKSPACE,
            STOP,
            PAUSE,
            CLOSE,
            COLLAPSE,
            MAXIMIZE,
            ZOOM,
            RESTORE,
            APPROVE,
            DENY,
            ACCEPT,
            CANCEL,
            VSCODE,
            REVIEW,
            RETRY,
            PREV,
            NEXT,
            AUTO,
            IMPROVEMENTS,
            MENU,
            ABOUT,
            OPEN_SESSION,
            SHORTCUTS,
            SETTINGS,
            WARNING,
            THEME,
            COPY,
            QUOTE,
            BUG,
            TRASH,
            GUIDE,
            HELP,
            FORK,
            GIT_BRANCH,
            DIFF_REVIEW,
            CHANGES_REVIEW,
            MULTI,
            EXIT,
            WHATS_NEW,
            FOLDER,
            FOLDER_OPEN,
            FILE,
            COLLAPSED,
            EXPANDED,
            COLLAPSE_TREE,
            SUPPORT,
            REMOTE_RELAY,
            SECURE,
            STAR,
            COMPUTER,
            SCHEDULE,
            MIC,
            ATTACH,
            NEW_FILE,
            CUT,
            PASTE,
            RENAME,
            LINK,
        ];
        // Every font the app can set, including the one it falls back to when a family fails.
        for family in [None, Some(config::BUNDLED_FONT), Some("No Such Family")] {
            let ctx = egui::Context::default();
            ctx.set_fonts(config::font_definitions(family, config::MONO_FONT).0);
            // Fonts are installed on the first pass.
            ctx.run_pass(egui::RawInput::default(), |_| {})
                .drop_without_applying_deltas();
            let missing: Vec<String> = ctx.fonts_mut(|f| {
                [
                    egui::FontFamily::Proportional,
                    egui::FontFamily::Monospace,
                    config::semibold_family(),
                    config::chat_family(),
                    config::chat_code_family(),
                ]
                .into_iter()
                .flat_map(|fam| {
                    let font = egui::FontId::new(13.5, fam);
                    all.iter()
                        .filter(|g| !f.has_glyphs(&font, g))
                        .map(|g| format!("U+{:04X}", g.chars().next().map_or(0, |c| c as u32)))
                        .collect::<Vec<_>>()
                })
                .collect()
            });
            assert!(missing.is_empty(), "missing glyphs: {missing:?}");
        }
    }
}
