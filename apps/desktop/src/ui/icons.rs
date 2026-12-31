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
pub const BELL: &str = "\u{10E0CE}"; // bell
pub const STOP: &str = "\u{10E46C}"; // stop
pub const PLAY: &str = "\u{10E3D0}"; // play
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
pub const FILE_ARCHIVE: &str = "\u{10EB2A}"; // file-archive
pub const FILE_AUDIO: &str = "\u{10EA20}"; // file-audio
pub const FILE_C: &str = "\u{10EB32}"; // file-c
pub const FILE_C_SHARP: &str = "\u{10EB30}"; // file-c-sharp
pub const FILE_CODE: &str = "\u{10E914}"; // file-code
pub const FILE_CPP: &str = "\u{10EB2E}"; // file-cpp
pub const FILE_CSS: &str = "\u{10EB34}"; // file-css
pub const FILE_CSV: &str = "\u{10EB1C}"; // file-csv
pub const FILE_DOC: &str = "\u{10EB1E}"; // file-doc
pub const FILE_HTML: &str = "\u{10EB38}"; // file-html
pub const FILE_IMAGE: &str = "\u{10EA24}"; // file-image
pub const FILE_INI: &str = "\u{10EB33}"; // file-ini
pub const FILE_JPG: &str = "\u{10EB1A}"; // file-jpg
pub const FILE_JS: &str = "\u{10EB24}"; // file-js
pub const FILE_JSX: &str = "\u{10EB3A}"; // file-jsx
pub const FILE_LOCK: &str = "\u{10E95C}"; // file-lock
pub const FILE_MD: &str = "\u{10ED50}"; // file-md
pub const FILE_PDF: &str = "\u{10E702}"; // file-pdf
pub const FILE_PNG: &str = "\u{10EB18}"; // file-png
pub const FILE_PPT: &str = "\u{10EB20}"; // file-ppt
pub const FILE_PY: &str = "\u{10EB2C}"; // file-py
pub const FILE_RS: &str = "\u{10EB28}"; // file-rs
pub const FILE_SQL: &str = "\u{10ED4E}"; // file-sql
pub const FILE_SVG: &str = "\u{10ED08}"; // file-svg
pub const FILE_TS: &str = "\u{10EB26}"; // file-ts
pub const FILE_TSX: &str = "\u{10EB3C}"; // file-tsx
pub const FILE_TXT: &str = "\u{10EB35}"; // file-txt
pub const FILE_VIDEO: &str = "\u{10EA22}"; // file-video
pub const FILE_VUE: &str = "\u{10EB3E}"; // file-vue
pub const FILE_XLS: &str = "\u{10EB22}"; // file-xls
pub const FILE_ZIP: &str = "\u{10E958}"; // file-zip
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
pub const DOWNLOAD: &str = "\u{10E20C}"; // download-simple

/// The glyph for a file by its name or path: its extension (any case) or a few exact names pick
/// the type, and anything unknown gets the plain `FILE`. A leading dot alone is not an extension.
pub fn for_file(name: &str) -> &'static str {
    let name = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase();
    if name.ends_with(".lock")
        || matches!(
            name.as_str(),
            "package-lock.json" | "pnpm-lock.yaml" | "bun.lockb"
        )
    {
        return FILE_LOCK;
    }
    if matches!(name.as_str(), "dockerfile" | "makefile" | "justfile") {
        return FILE_CODE;
    }
    let ext = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => ext,
        _ => return FILE,
    };
    match ext {
        "rs" => FILE_RS,
        "ts" | "mts" | "cts" => FILE_TS,
        "tsx" => FILE_TSX,
        "js" | "mjs" | "cjs" => FILE_JS,
        "jsx" => FILE_JSX,
        "py" => FILE_PY,
        "c" | "h" => FILE_C,
        "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" => FILE_CPP,
        "cs" => FILE_C_SHARP,
        "css" | "scss" => FILE_CSS,
        "html" | "htm" => FILE_HTML,
        "vue" => FILE_VUE,
        "md" | "markdown" => FILE_MD,
        "sql" => FILE_SQL,
        "svg" => FILE_SVG,
        "png" => FILE_PNG,
        "jpg" | "jpeg" => FILE_JPG,
        "gif" | "webp" | "bmp" | "ico" | "avif" | "tif" | "tiff" => FILE_IMAGE,
        "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" | "opus" => FILE_AUDIO,
        "mp4" | "mov" | "mkv" | "webm" | "avi" | "m4v" => FILE_VIDEO,
        "pdf" => FILE_PDF,
        "zip" => FILE_ZIP,
        "tar" | "gz" | "tgz" | "bz2" | "xz" | "7z" | "rar" => FILE_ARCHIVE,
        "csv" => FILE_CSV,
        "xls" | "xlsx" => FILE_XLS,
        "doc" | "docx" => FILE_DOC,
        "ppt" | "pptx" => FILE_PPT,
        "ini" | "toml" | "cfg" | "conf" => FILE_INI,
        "txt" | "log" => FILE_TXT,
        "go" | "java" | "kt" | "kts" | "swift" | "rb" | "php" | "sh" | "bash" | "zsh" | "fish"
        | "json" | "jsonc" | "yaml" | "yml" | "xml" | "lua" | "dart" | "scala" | "zig" | "ex"
        | "exs" | "hs" | "pl" | "r" | "ps1" | "bat" | "less" | "sass" | "graphql" | "proto"
        | "tf" => FILE_CODE,
        _ => FILE,
    }
}

/// `"{icon} {label}"`.
pub fn with(icon: &str, label: &str) -> String {
    format!("{icon} {label}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::config;

    #[test]
    fn for_file_picks_a_glyph_by_type() {
        let cases = [
            ("main.rs", FILE_RS),
            ("a.ts", FILE_TS),
            ("a.mts", FILE_TS),
            ("a.tsx", FILE_TSX),
            ("a.mjs", FILE_JS),
            ("a.jsx", FILE_JSX),
            ("a.py", FILE_PY),
            ("a.h", FILE_C),
            ("a.hpp", FILE_CPP),
            ("a.cs", FILE_C_SHARP),
            ("a.scss", FILE_CSS),
            ("index.htm", FILE_HTML),
            ("a.vue", FILE_VUE),
            ("README.markdown", FILE_MD),
            ("a.sql", FILE_SQL),
            ("a.svg", FILE_SVG),
            ("a.png", FILE_PNG),
            ("a.jpeg", FILE_JPG),
            ("a.webp", FILE_IMAGE),
            ("a.flac", FILE_AUDIO),
            ("a.mov", FILE_VIDEO),
            ("a.pdf", FILE_PDF),
            ("a.zip", FILE_ZIP),
            ("a.tgz", FILE_ARCHIVE),
            ("a.csv", FILE_CSV),
            ("a.xlsx", FILE_XLS),
            ("a.docx", FILE_DOC),
            ("a.pptx", FILE_PPT),
            ("Cargo.toml", FILE_INI),
            ("a.conf", FILE_INI),
            ("notes.txt", FILE_TXT),
            ("app.log", FILE_TXT),
            ("main.go", FILE_CODE),
            ("package.json", FILE_CODE),
            ("ci.yml", FILE_CODE),
            ("a.sh", FILE_CODE),
            ("Dockerfile", FILE_CODE),
            ("a.unknownext", FILE),
        ];
        for (name, glyph) in cases {
            assert_eq!(for_file(name), glyph, "{name}");
        }
    }

    #[test]
    fn for_file_ignores_case_and_directories() {
        assert_eq!(for_file("MAIN.RS"), FILE_RS);
        assert_eq!(for_file("Photo.JPG"), FILE_JPG);
        assert_eq!(for_file("src/deep/dir.rs/lib.ts"), FILE_TS);
        assert_eq!(for_file("C:\\proj\\a.py"), FILE_PY);
    }

    #[test]
    fn for_file_knows_lock_files_by_name() {
        for name in [
            "Cargo.lock",
            "package-lock.json",
            "pnpm-lock.yaml",
            "yarn.lock",
            "poetry.lock",
            "bun.lockb",
            "web/Cargo.lock",
        ] {
            assert_eq!(for_file(name), FILE_LOCK, "{name}");
        }
    }

    #[test]
    fn for_file_falls_back_to_the_plain_file() {
        // No extension, a bare dotfile, a trailing dot.
        for name in ["LICENSE", ".gitignore", ".env", "src/.bashrc", "weird.", ""] {
            assert_eq!(for_file(name), FILE, "{name}");
        }
        // A dotfile with a real extension keeps it.
        assert_eq!(for_file(".eslintrc.json"), FILE_CODE);
    }

    #[test]
    fn glyphs_exist() {
        let all = [
            BELL,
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
            PLAY,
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
            DOWNLOAD,
            FILE_ARCHIVE,
            FILE_AUDIO,
            FILE_C,
            FILE_C_SHARP,
            FILE_CODE,
            FILE_CPP,
            FILE_CSS,
            FILE_CSV,
            FILE_DOC,
            FILE_HTML,
            FILE_IMAGE,
            FILE_INI,
            FILE_JPG,
            FILE_JS,
            FILE_JSX,
            FILE_LOCK,
            FILE_MD,
            FILE_PDF,
            FILE_PNG,
            FILE_PPT,
            FILE_PY,
            FILE_RS,
            FILE_SQL,
            FILE_SVG,
            FILE_TS,
            FILE_TSX,
            FILE_TXT,
            FILE_VIDEO,
            FILE_VUE,
            FILE_XLS,
            FILE_ZIP,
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
