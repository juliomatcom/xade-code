//! What the Settings window lists: its categories, every plain setting with its texts, the color
//! groups, and the search over all of them.

use crate::i18n::settings::Strings;

/// A category of the left rail.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tab {
    General,
    Appearance,
    Colors,
    Chat,
    Editor,
    Prompts,
    Voice,
    LocalAi,
    Remote,
    Shortcuts,
}

impl Tab {
    pub const ALL: [Tab; 10] = [
        Tab::General,
        Tab::Appearance,
        Tab::Colors,
        Tab::Chat,
        Tab::Editor,
        Tab::Prompts,
        Tab::Voice,
        Tab::LocalAi,
        Tab::Remote,
        Tab::Shortcuts,
    ];

    /// The glyph in front of the category in the rail.
    pub fn icon(self) -> &'static str {
        use crate::ui::icons;
        match self {
            Tab::General => icons::SETTINGS,
            Tab::Appearance => icons::WHATS_NEW,
            Tab::Colors => icons::THEME,
            Tab::Chat => icons::OPEN_SESSION,
            Tab::Editor => icons::FILE,
            Tab::Prompts => icons::QUOTE,
            Tab::Voice => icons::MIC,
            Tab::LocalAi => icons::WORKSPACE,
            Tab::Remote => icons::REMOTE_RELAY,
            Tab::Shortcuts => icons::SHORTCUTS,
        }
    }

    pub fn label(self) -> &'static str {
        let t = &crate::i18n::t().settings;
        match self {
            Tab::General => t.sm_tab_general,
            Tab::Appearance => t.sm_tab_appearance,
            Tab::Colors => t.sm_tab_colors,
            Tab::Chat => t.sm_tab_chat,
            Tab::Editor => t.sm_tab_editor,
            Tab::Prompts => t.sm_tab_prompts,
            Tab::Voice => t.sm_tab_voice,
            Tab::LocalAi => t.sm_tab_local_ai,
            Tab::Remote => t.sm_tab_remote,
            Tab::Shortcuts => t.sm_tab_shortcuts,
        }
    }
}

/// A text of the settings table, read when shown so it follows the language.
pub type Text = fn(&Strings) -> &'static str;

/// A setting that is one row with its own control (the colors and shortcuts are rows of their
/// own tabs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    Language,
    RestoreWindows,
    TerminalShell,
    ShowFps,
    FinishSound,
    AttentionSound,
    ThemeMode,
    Animations3d,
    FontFamily,
    CodeFontFamily,
    FontSize,
    TerminalTransparency,
    SendOnEnter,
    InputBreakAll,
    SharedMemory,
    ChecksByDefault,
    MaxBroadcastHops,
    SendWhileRunning,
    TeamSendWhileRunning,
    WordWrap,
    ShowWhitespace,
    InsertSpaces,
    TabSize,
    FormatMarkdownOnSave,
    ForkHandoffPrompt,
    ForkResumePrompt,
    DiffReviewPrompt,
    VoiceModel,
    VoiceLanguage,
    VoiceCliPath,
    DisabledTools,
    UdpPort,
    PortMapping,
    WorkerUrl,
}

impl Setting {
    pub const ALL: [Setting; 34] = [
        Setting::Language,
        Setting::RestoreWindows,
        Setting::TerminalShell,
        Setting::ShowFps,
        Setting::FinishSound,
        Setting::AttentionSound,
        Setting::ThemeMode,
        Setting::Animations3d,
        Setting::FontFamily,
        Setting::CodeFontFamily,
        Setting::FontSize,
        Setting::TerminalTransparency,
        Setting::SendOnEnter,
        Setting::InputBreakAll,
        Setting::SharedMemory,
        Setting::ChecksByDefault,
        Setting::MaxBroadcastHops,
        Setting::SendWhileRunning,
        Setting::TeamSendWhileRunning,
        Setting::WordWrap,
        Setting::ShowWhitespace,
        Setting::InsertSpaces,
        Setting::TabSize,
        Setting::FormatMarkdownOnSave,
        Setting::ForkHandoffPrompt,
        Setting::ForkResumePrompt,
        Setting::DiffReviewPrompt,
        Setting::VoiceModel,
        Setting::VoiceLanguage,
        Setting::VoiceCliPath,
        Setting::DisabledTools,
        Setting::UdpPort,
        Setting::PortMapping,
        Setting::WorkerUrl,
    ];

    /// The settings.json key (`block.key` for a nested one), which is also the id of its text
    /// buffer and of its error.
    pub fn key(self) -> &'static str {
        match self {
            Setting::Language => "language",
            Setting::RestoreWindows => "restore_windows",
            Setting::TerminalShell => "terminal_shell",
            Setting::ShowFps => "show_fps",
            Setting::FinishSound => "finish_sound",
            Setting::AttentionSound => "attention_sound",
            Setting::ThemeMode => "theme_mode",
            Setting::Animations3d => "animations_3d",
            Setting::FontFamily => "font_family",
            Setting::CodeFontFamily => "code_font_family",
            Setting::FontSize => "font_size",
            Setting::TerminalTransparency => "terminal_transparency",
            Setting::SendOnEnter => "send_on_enter",
            Setting::SendWhileRunning => "send_while_running",
            Setting::InputBreakAll => "input_break_all",
            Setting::SharedMemory => "shared_memory",
            Setting::ChecksByDefault => "checks_by_default",
            Setting::TeamSendWhileRunning => "team_send_while_running",
            Setting::MaxBroadcastHops => "max_broadcast_hops",
            Setting::WordWrap => "word_wrap",
            Setting::ShowWhitespace => "show_whitespace",
            Setting::InsertSpaces => "editor.insert_spaces",
            Setting::TabSize => "editor.tab_size",
            Setting::FormatMarkdownOnSave => "editor.format_markdown_on_save",
            Setting::ForkHandoffPrompt => "fork_handoff_prompt",
            Setting::ForkResumePrompt => "fork_resume_prompt",
            Setting::DiffReviewPrompt => "diff_review_prompt",
            Setting::VoiceModel => "voice.model",
            Setting::VoiceLanguage => "voice.language",
            Setting::VoiceCliPath => "voice.cli_path",
            Setting::DisabledTools => "local_ai.disabled_tools",
            Setting::UdpPort => "remote.udp_port",
            Setting::PortMapping => "remote.port_mapping",
            Setting::WorkerUrl => "remote.worker_url",
        }
    }

    /// The heading over the settings that are two sides of one choice; they are next to each other
    /// in `ALL`.
    pub fn group(self) -> Option<&'static str> {
        matches!(
            self,
            Setting::SendWhileRunning | Setting::TeamSendWhileRunning
        )
        .then_some(crate::i18n::t().settings.sm_group_sending)
    }

    pub fn tab(self) -> Tab {
        match self {
            Setting::Language
            | Setting::RestoreWindows
            | Setting::TerminalShell
            | Setting::ShowFps
            | Setting::FinishSound
            | Setting::AttentionSound => Tab::General,
            Setting::ThemeMode
            | Setting::Animations3d
            | Setting::FontFamily
            | Setting::CodeFontFamily
            | Setting::FontSize
            | Setting::TerminalTransparency => Tab::Appearance,
            Setting::SendOnEnter
            | Setting::SendWhileRunning
            | Setting::InputBreakAll
            | Setting::SharedMemory
            | Setting::ChecksByDefault
            | Setting::TeamSendWhileRunning
            | Setting::MaxBroadcastHops => Tab::Chat,
            Setting::WordWrap
            | Setting::ShowWhitespace
            | Setting::InsertSpaces
            | Setting::TabSize
            | Setting::FormatMarkdownOnSave => Tab::Editor,
            Setting::ForkHandoffPrompt | Setting::ForkResumePrompt | Setting::DiffReviewPrompt => {
                Tab::Prompts
            }
            Setting::VoiceModel | Setting::VoiceLanguage | Setting::VoiceCliPath => Tab::Voice,
            Setting::DisabledTools => Tab::LocalAi,
            Setting::UdpPort | Setting::PortMapping | Setting::WorkerUrl => Tab::Remote,
        }
    }

    fn texts(self) -> (Text, Text) {
        match self {
            Setting::Language => (|t| t.sm_language, |t| t.sm_language_desc),
            Setting::RestoreWindows => (|t| t.sm_restore_windows, |t| t.sm_restore_windows_desc),
            Setting::TerminalShell => (|t| t.sm_terminal_shell, |t| t.sm_terminal_shell_desc),
            Setting::ShowFps => (|t| t.sm_show_fps, |t| t.sm_show_fps_desc),
            Setting::FinishSound => (|t| t.sm_finish_sound, |t| t.sm_finish_sound_desc),
            Setting::AttentionSound => (|t| t.sm_attention_sound, |t| t.sm_attention_sound_desc),
            Setting::ThemeMode => (|t| t.sm_theme_mode, |t| t.sm_theme_mode_desc),
            Setting::Animations3d => (|t| t.sm_animations_3d, |t| t.sm_animations_3d_desc),
            Setting::FontFamily => (|t| t.sm_font_family, |t| t.sm_font_family_desc),
            Setting::CodeFontFamily => (|t| t.sm_code_font_family, |t| t.sm_code_font_family_desc),
            Setting::FontSize => (|t| t.sm_font_size, |t| t.sm_font_size_desc),
            Setting::TerminalTransparency => (
                |t| t.sm_terminal_transparency,
                |t| t.sm_terminal_transparency_desc,
            ),
            Setting::SendOnEnter => (|t| t.sm_send_on_enter, |t| t.sm_send_on_enter_desc),
            Setting::SendWhileRunning => (
                |t| t.sm_send_while_running,
                |t| t.sm_send_while_running_desc,
            ),
            Setting::InputBreakAll => (|t| t.sm_input_break_all, |t| t.sm_input_break_all_desc),
            Setting::SharedMemory => (|t| t.sm_shared_memory, |t| t.sm_shared_memory_desc),
            Setting::ChecksByDefault => {
                (|t| t.sm_checks_by_default, |t| t.sm_checks_by_default_desc)
            }
            Setting::TeamSendWhileRunning => (
                |t| t.sm_team_send_while_running,
                |t| t.sm_team_send_while_running_desc,
            ),
            Setting::MaxBroadcastHops => (
                |t| t.sm_max_broadcast_hops,
                |t| t.sm_max_broadcast_hops_desc,
            ),
            Setting::WordWrap => (|t| t.sm_word_wrap, |t| t.sm_word_wrap_desc),
            Setting::ShowWhitespace => (|t| t.sm_show_whitespace, |t| t.sm_show_whitespace_desc),
            Setting::InsertSpaces => (|t| t.sm_insert_spaces, |t| t.sm_insert_spaces_desc),
            Setting::TabSize => (|t| t.sm_tab_size, |t| t.sm_tab_size_desc),
            Setting::FormatMarkdownOnSave => {
                (|t| t.sm_format_on_save, |t| t.sm_format_on_save_desc)
            }
            Setting::ForkHandoffPrompt => (
                |t| t.sm_fork_handoff_prompt,
                |t| t.sm_fork_handoff_prompt_desc,
            ),
            Setting::ForkResumePrompt => (
                |t| t.sm_fork_resume_prompt,
                |t| t.sm_fork_resume_prompt_desc,
            ),
            Setting::DiffReviewPrompt => (
                |t| t.sm_diff_review_prompt,
                |t| t.sm_diff_review_prompt_desc,
            ),
            Setting::VoiceModel => (|t| t.sm_voice_model, |t| t.sm_voice_model_desc),
            Setting::VoiceLanguage => (|t| t.sm_voice_language, |t| t.sm_voice_language_desc),
            Setting::VoiceCliPath => (|t| t.sm_voice_cli_path, |t| t.sm_voice_cli_path_desc),
            Setting::DisabledTools => (|t| t.sm_disabled_tools, |t| t.sm_disabled_tools_desc),
            Setting::UdpPort => (|t| t.sm_udp_port, |t| t.sm_udp_port_desc),
            Setting::PortMapping => (|t| t.sm_port_mapping, |t| t.sm_port_mapping_desc),
            Setting::WorkerUrl => (|t| t.sm_worker_url, |t| t.sm_worker_url_desc),
        }
    }

    pub fn title(self) -> &'static str {
        (self.texts().0)(&crate::i18n::t().settings)
    }

    pub fn desc(self) -> &'static str {
        (self.texts().1)(&crate::i18n::t().settings)
    }
}

/// The groups the Colors tab lists, each with the color keys it holds.
pub const COLOR_GROUPS: [(Text, &[&str]); 5] = [
    (
        |t| t.sm_group_surfaces,
        &[
            "bg_app",
            "bg_sidebar",
            "bg_status",
            "bg_panel",
            "bg_window",
            "bg_file",
            "bg_raised",
            "bg_card",
            "bg_hover",
            "bg_button",
            "bg_button_selected",
            "bg_active",
            "bg_terminal",
            "bg_code_inline",
            "bg_selected",
            "bg_row_selected",
            "media_bg",
        ],
    ),
    (
        |t| t.sm_group_text,
        &[
            "border",
            "border_strong",
            "border_light",
            "border_card",
            "text",
            "text_user",
            "text_muted",
            "text_ignored",
        ],
    ),
    (
        |t| t.sm_group_accent,
        &[
            "accent",
            "accent_fill",
            "accent_hover",
            "on_accent",
            "ok",
            "ok_bg",
            "warn",
            "warn_bg",
            "danger",
            "cache_fresh",
            "indicator_ok",
            "indicator_spinner",
            "indicator_active",
            "indicator_warn",
            "indicator_danger",
            "indicator_idle",
            "indicator_track",
            "claude",
            "broadcast_bg",
            "broadcast_border",
        ],
    ),
    (
        |t| t.sm_group_editor,
        &[
            "find_match",
            "find_current",
            "find_block",
            "whitespace",
            "current_line",
            "diff_add_bg",
            "diff_del_bg",
        ],
    ),
    (
        |t| t.sm_group_charts,
        &[
            "chart_blue",
            "chart_orange",
            "chart_aqua",
            "chart_yellow",
            "chart_magenta",
            "chart_green",
            "chart_violet",
        ],
    ),
];

/// "bg_app" as "Bg app".
pub fn color_title(key: &str) -> String {
    let mut words = key.replace('_', " ");
    if let Some(first) = words.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    words
}

/// Whether `query` (already lowercase, not empty) is in any of `texts`.
pub fn matches(query: &str, texts: &[&str]) -> bool {
    texts.iter().any(|t| t.to_lowercase().contains(query))
}

/// Whether a plain setting matches the search: its title, description or key.
pub fn setting_matches(s: Setting, query: &str) -> bool {
    matches(query, &[s.title(), s.desc(), s.key()])
}

/// Whether the background picture matches the search.
pub fn background_matches(query: &str) -> bool {
    let t = &crate::i18n::t().settings;
    matches(
        query,
        &[
            t.sm_background,
            t.sm_background_desc,
            crate::settings::theme::BACKGROUND_KEY,
        ],
    )
}

/// Whether the theme's effect matches the search.
pub fn effect_matches(query: &str) -> bool {
    let t = &crate::i18n::t().settings;
    matches(
        query,
        &[
            t.sm_effect,
            t.sm_effect_desc,
            crate::settings::theme::EFFECT_KEY,
        ],
    )
}

/// Whether the message containers match the search.
pub fn containers_match(query: &str) -> bool {
    let t = &crate::i18n::t().settings;
    matches(
        query,
        &[
            t.sm_containers,
            t.sm_containers_desc,
            crate::settings::theme::CONTAINERS_KEY,
        ],
    )
}

/// Whether the message box glow matches the search.
pub fn glow_matches(query: &str) -> bool {
    let t = &crate::i18n::t().settings;
    matches(
        query,
        &[t.sm_glow, t.sm_glow_desc, crate::settings::theme::GLOW_KEY],
    )
}

/// Whether a color matches the search: its name, description or key.
pub fn color_matches(key: &str, query: &str) -> bool {
    let t = &crate::i18n::t().settings;
    matches(query, &[&color_title(key), (t.sm_color_desc)(key), key])
}
