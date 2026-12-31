//! The words of settings, theme, shortcuts, backup and updates (`settings/`), with their English.

/// One field per text: `&'static str` when fixed, `fn` when built from values.
pub struct Strings {
    /// The menu item that holds the language list.
    pub language: &'static str,
    /// The language list's first entry: follow the system.
    pub language_auto: &'static str,
    /// Warning when the choice could not be written to settings.json (the reason follows).
    pub language_not_saved: fn(&str) -> String,
    /// Shortcut description: New session in the selected workspace.
    pub keymap_new_session: &'static str,
    /// Shortcut description: New multi-session in the selected workspace.
    pub keymap_new_multi_session: &'static str,
    pub keymap_new_terminal: &'static str,
    /// Shortcut description: New file.
    pub keymap_new_file: &'static str,
    /// Shortcut description: Open file.
    pub keymap_open_file: &'static str,
    /// Shortcut description: Save the focused file.
    pub keymap_save: &'static str,
    /// Shortcut description: Save the focused file as.
    pub keymap_save_as: &'static str,
    /// Shortcut description: Open session picker.
    pub keymap_open_picker: &'static str,
    /// Shortcut description: Search sessions.
    pub keymap_search_sessions: &'static str,
    /// Shortcut description: Open file by name or path.
    pub keymap_quick_open: &'static str,
    /// Shortcut description: Reveal file in sidebar.
    pub keymap_reveal_in_sidebar: &'static str,
    /// Shortcut description: Collapse file tree.
    pub keymap_collapse_tree: &'static str,
    /// Shortcut description: Close the focused window.
    pub keymap_close_window: &'static str,
    /// Shortcut description: Send prompt.
    pub keymap_send: &'static str,
    /// Shortcut description: Send the other way while running (queue / steer).
    pub keymap_send_other: &'static str,
    /// Shortcut description: Stop the current turn.
    pub keymap_stop: &'static str,
    /// Shortcut description: Toggle Auto mode (focused session).
    pub keymap_toggle_auto: &'static str,
    /// Shortcut description: Dictate (voice input, focused session).
    pub keymap_toggle_voice: &'static str,
    /// Shortcut description: Next tab of the focused window.
    pub keymap_next_window: &'static str,
    /// Shortcut description: Previous tab of the focused window.
    pub keymap_prev_window: &'static str,
    /// Shortcut description: Maximize / restore the focused window.
    pub keymap_maximize: &'static str,
    /// Shortcut description: Re-tile windows.
    pub keymap_retile: &'static str,
    /// Shortcut description: Toggle the sidebar.
    pub keymap_toggle_sidebar: &'static str,
    /// Shortcut description: Find in the focused window.
    pub keymap_find: &'static str,
    /// Shortcut description: Home / Workspace.
    pub keymap_toggle_view: &'static str,
    /// Shortcut description: Keyboard shortcuts.
    pub keymap_shortcuts: &'static str,
    /// Shortcut description: Open settings.
    pub keymap_open_settings: &'static str,
    /// Shortcut description: Make the text larger.
    pub keymap_zoom_in: &'static str,
    /// Shortcut description: Make the text smaller.
    pub keymap_zoom_out: &'static str,
    /// Shortcut description: Reset the text size.
    pub keymap_zoom_reset: &'static str,
    /// Shortcut description: Close a modal.
    pub keymap_close_modal: &'static str,
    /// Shortcut description: Show tab 1-9 of the focused window.
    pub keymap_focus_window: &'static str,
    /// Shortcut group: sessions.
    pub keymap_group_sessions: &'static str,
    /// Shortcut group: files.
    pub keymap_group_files: &'static str,
    /// Shortcut group: chat.
    pub keymap_group_chat: &'static str,
    /// Shortcut group: layout.
    pub keymap_group_layout: &'static str,
    /// Shortcut group: general.
    pub keymap_group_general: &'static str,
    /// Keyboard shortcuts dialog title.
    pub keymaps_title: &'static str,
    /// Footer of the shortcuts dialog.
    pub keymaps_hint: &'static str,
    /// Theme menu entry: dark.
    pub theme_dark: &'static str,
    /// Theme menu entry: light.
    pub theme_light: &'static str,
    /// The deep-sea theme with a picture behind the windows; a name, kept in most languages.
    pub theme_abyss: &'static str,
    /// The light theme with a sunset glow behind the windows.
    pub theme_sunset: &'static str,
    /// The black and crimson theme.
    pub theme_blood: &'static str,
    pub theme_circuit: &'static str,
    /// Theme menu entry: the user's own theme.
    pub theme_custom: &'static str,
    /// Composer hint verb: queue the message.
    pub send_queue: &'static str,
    /// Composer hint verb: steer the running turn.
    pub send_steer: &'static str,
    /// Composer hint while a turn runs (key, verb, other key, other verb).
    pub send_running_hint: fn(&str, &str, &str, &str) -> String,
    /// Title of the dialog for a file that cannot be imported.
    pub backup_refused_title: &'static str,
    /// Button that closes the refusal.
    pub backup_ok: &'static str,
    /// Import summary: when and by which version (time, version).
    pub backup_exported: fn(&str, &str) -> String,
    /// Import summary: workspaces, sessions and multi-sessions to add.
    pub backup_adds: fn(usize, usize, usize) -> String,
    /// Import summary: teams and memory files added only where missing.
    pub backup_adds_if_none: fn(usize, usize, usize) -> String,
    /// Import summary: the backup replaces settings.
    pub backup_settings_replace: &'static str,
    /// Import summary: the backup has no settings.
    pub backup_settings_none: &'static str,
    /// Title of the import confirmation.
    pub backup_confirm_title: &'static str,
    /// Note of the import confirmation.
    pub backup_kept_note: &'static str,
    /// Button that imports the backup.
    pub backup_import: &'static str,
    /// Button that cancels the import.
    pub backup_cancel: &'static str,
    /// Export error: the database could not be read (reason).
    pub backup_err_read_conversations: fn(&str) -> String,
    /// Export error: the backup could not be encoded (reason).
    pub backup_err_encode: fn(&str) -> String,
    /// Backup error: a file could not be written (path, reason).
    pub backup_err_write: fn(&str, &str) -> String,
    /// Export error: the worker died (reason).
    pub backup_err_export_stopped: fn(&str) -> String,
    /// Backup error: a file could not be read (path, reason).
    pub backup_err_read: fn(&str, &str) -> String,
    /// Refusal: the file is not valid JSON.
    pub backup_corrupt: &'static str,
    /// Refusal: the file is not a backup.
    pub backup_not_a_backup: &'static str,
    /// Refusal: no format version.
    pub backup_no_format_version: &'static str,
    /// Refusal: made by a newer format (found, supported).
    pub backup_newer_format: fn(u64, u64) -> String,
    /// Refusal: no database version.
    pub backup_no_schema_version: &'static str,
    /// Refusal: made by a newer database (found, supported).
    pub backup_newer_schema: fn(u64, u64) -> String,
    /// Refusal: the content does not fit (reason).
    pub backup_incompatible: fn(&str) -> String,
    /// Refusal: the settings inside are invalid (reason).
    pub backup_settings_invalid: fn(&str) -> String,
    /// Refusal: the backup is inconsistent (what is wrong).
    pub backup_damaged: fn(&str) -> String,
    /// Damage detail: a workspace appears twice.
    pub backup_damaged_workspace_twice: &'static str,
    /// Damage detail: a multi-session appears twice.
    pub backup_damaged_multi_twice: &'static str,
    /// Damage detail: a multi-session points at a missing workspace.
    pub backup_damaged_multi_no_workspace: &'static str,
    /// Damage detail: a session appears twice.
    pub backup_damaged_session_twice: &'static str,
    /// Damage detail: a session points at a missing workspace.
    pub backup_damaged_session_no_workspace: &'static str,
    /// Damage detail: a member session points at a missing multi-session.
    pub backup_damaged_member_no_multi: &'static str,
    /// Damage detail: a multi-session has a member without a unique name.
    pub backup_damaged_member_name: &'static str,
    /// Damage detail: a message points at a missing session.
    pub backup_damaged_message_no_session: &'static str,
    /// Damage detail: a session repeats a message position.
    pub backup_damaged_message_position: &'static str,
    /// Damage detail: a team message points at a missing multi-session.
    pub backup_damaged_team_message_no_multi: &'static str,
    /// Damage detail: a team feed repeats a position.
    pub backup_damaged_feed_position: &'static str,
    /// Refusal: a file has an unsafe name (the name).
    pub backup_unsafe_name: fn(&str) -> String,
    /// Refusal: a team inside is invalid (reason).
    pub backup_team_invalid: fn(&str) -> String,
    pub backup_review_prefs_invalid: fn(&str) -> String,
    /// Import error: the database is gone (reason).
    pub backup_db_unavailable: fn(&str) -> String,
    /// Import error: the database stopped midway.
    pub backup_db_stopped: &'static str,
    /// Import error: nothing was changed (reason).
    pub backup_import_failed: fn(&str) -> String,
    /// Import warning: the old settings could not be kept (file, reason).
    pub backup_settings_not_kept: fn(&str, &str) -> String,
    /// Import warning: the settings could not be written (reason).
    pub backup_settings_not_imported: fn(&str) -> String,
    // ----- the Settings window (`settings/settings_modal.rs`) -----
    pub sm_title: &'static str,
    pub sm_search_hint: &'static str,
    pub sm_search_clear: &'static str,
    pub sm_no_results: &'static str,
    pub sm_tab_general: &'static str,
    pub sm_tab_appearance: &'static str,
    pub sm_tab_colors: &'static str,
    pub sm_tab_chat: &'static str,
    pub sm_tab_editor: &'static str,
    pub sm_tab_prompts: &'static str,
    pub sm_tab_voice: &'static str,
    pub sm_tab_local_ai: &'static str,
    pub sm_tab_remote: &'static str,
    pub sm_tab_shortcuts: &'static str,
    pub sm_has_errors: &'static str,
    pub sm_reset_tip: &'static str,
    pub sm_open_json: &'static str,
    pub sm_restore: &'static str,
    pub sm_restore_confirm: &'static str,
    pub sm_confirm: &'static str,
    pub sm_cancel: &'static str,
    pub sm_save: &'static str,
    pub sm_fix_errors: &'static str,
    pub sm_enabled: &'static str,
    pub sm_open_file: &'static str,
    pub sm_queue: &'static str,
    pub sm_steer: &'static str,
    pub sm_add: &'static str,
    pub sm_remove_tip: &'static str,
    pub sm_tool_hint: &'static str,
    pub sm_preset: &'static str,
    pub sm_open_remote: &'static str,
    pub sm_shortcut_hint: &'static str,
    pub sm_unbound_hint: &'static str,
    pub sm_blank_default: &'static str,
    pub sm_blank_auto: &'static str,
    pub sm_blank_system: &'static str,
    pub sm_blank_off: &'static str,
    pub sm_colors_reset_preset: &'static str,
    pub sm_color_hex_hint: &'static str,
    pub sm_group_surfaces: &'static str,
    pub sm_group_text: &'static str,
    pub sm_group_accent: &'static str,
    pub sm_group_editor: &'static str,
    pub sm_group_charts: &'static str,
    pub sm_group_sending: &'static str,
    pub sm_language: &'static str,
    pub sm_language_desc: &'static str,
    pub sm_restore_windows: &'static str,
    pub sm_restore_windows_desc: &'static str,
    pub sm_terminal_shell: &'static str,
    pub sm_terminal_shell_desc: &'static str,
    pub sm_show_fps: &'static str,
    pub sm_show_fps_desc: &'static str,
    pub sm_finish_sound: &'static str,
    pub sm_finish_sound_desc: &'static str,
    pub sm_attention_sound: &'static str,
    pub sm_attention_sound_desc: &'static str,
    /// Tooltip of the bell that plays the chosen sound.
    pub sm_sound_play: &'static str,
    pub sm_sound_off: &'static str,
    pub sm_sound_bell: &'static str,
    pub sm_sound_chime: &'static str,
    pub sm_sound_marimba: &'static str,
    pub sm_sound_fanfare: &'static str,
    pub sm_sound_doorbell: &'static str,
    pub sm_sound_knock: &'static str,
    /// Heading of the sounds found on this computer, in the list of sounds.
    pub sm_sound_system: &'static str,
    pub sm_theme_mode: &'static str,
    pub sm_theme_mode_desc: &'static str,
    pub sm_font_family: &'static str,
    pub sm_font_family_desc: &'static str,
    pub sm_code_font_family: &'static str,
    pub sm_code_font_family_desc: &'static str,
    pub sm_font_size: &'static str,
    pub sm_font_size_desc: &'static str,
    pub sm_terminal_transparency: &'static str,
    pub sm_terminal_transparency_desc: &'static str,
    pub sm_send_on_enter: &'static str,
    pub sm_send_on_enter_desc: &'static str,
    pub sm_send_while_running: &'static str,
    pub sm_send_while_running_desc: &'static str,
    pub sm_input_break_all: &'static str,
    pub sm_input_break_all_desc: &'static str,
    pub sm_shared_memory: &'static str,
    pub sm_shared_memory_desc: &'static str,
    /// Setting: checks on by default for new chats.
    pub sm_checks_by_default: &'static str,
    /// Explanation of `checks_by_default`.
    pub sm_checks_by_default_desc: &'static str,
    pub sm_team_send_while_running: &'static str,
    pub sm_team_send_while_running_desc: &'static str,
    pub sm_max_broadcast_hops: &'static str,
    pub sm_max_broadcast_hops_desc: &'static str,
    pub sm_word_wrap: &'static str,
    pub sm_word_wrap_desc: &'static str,
    pub sm_show_whitespace: &'static str,
    pub sm_show_whitespace_desc: &'static str,
    pub sm_insert_spaces: &'static str,
    pub sm_insert_spaces_desc: &'static str,
    pub sm_tab_size: &'static str,
    pub sm_tab_size_desc: &'static str,
    pub sm_format_on_save: &'static str,
    pub sm_format_on_save_desc: &'static str,
    pub sm_fork_handoff_prompt: &'static str,
    pub sm_fork_handoff_prompt_desc: &'static str,
    pub sm_fork_resume_prompt: &'static str,
    pub sm_fork_resume_prompt_desc: &'static str,
    pub sm_diff_review_prompt: &'static str,
    pub sm_diff_review_prompt_desc: &'static str,
    pub sm_voice_model: &'static str,
    pub sm_voice_model_desc: &'static str,
    pub sm_voice_language: &'static str,
    pub sm_voice_language_desc: &'static str,
    pub sm_voice_cli_path: &'static str,
    pub sm_voice_cli_path_desc: &'static str,
    pub sm_disabled_tools: &'static str,
    pub sm_disabled_tools_desc: &'static str,
    pub sm_udp_port: &'static str,
    pub sm_udp_port_desc: &'static str,
    pub sm_port_mapping: &'static str,
    pub sm_port_mapping_desc: &'static str,
    pub sm_worker_url: &'static str,
    pub sm_worker_url_desc: &'static str,
    /// Settings window: the failure to write settings.json (reason).
    pub sm_save_failed: fn(&str) -> String,
    /// Settings window: the shell terminals start, under the Terminal shell input (the path).
    pub sm_terminal_shell_using: fn(&str) -> String,
    /// Settings window: what a color token paints, by its settings.json key.
    pub sm_color_desc: fn(&str) -> &'static str,
    /// Colors tab: the picture behind windows.
    pub sm_background: &'static str,
    pub sm_background_desc: &'static str,
    pub sm_background_hint: &'static str,
    pub sm_effect: &'static str,
    pub sm_effect_desc: &'static str,
    pub sm_effect_hint: &'static str,
    pub sm_containers: &'static str,
    pub sm_containers_desc: &'static str,
    pub sm_glow: &'static str,
    pub sm_glow_desc: &'static str,
    pub sm_animations_3d: &'static str,
    pub sm_animations_3d_desc: &'static str,
    /// Why 3D animations cannot be turned on on this computer.
    pub sm_animations_3d_unavailable: &'static str,
    /// The theme's effect could not be used (why).
    pub effect_failed: fn(&str) -> String,
    /// The picture behind windows could not be shown (why).
    pub background_failed: fn(&str) -> String,
    /// Configure with AI: a reply's background could not be had (why).
    pub ai_background_failed: fn(&str) -> String,
    /// Configure with AI: no picture was found (the words searched).
    pub ai_background_none: fn(&str) -> String,
    /// Configure with AI: a found picture's title, author and license.
    pub ai_background_credit: fn(&str, &str, &str) -> String,
    /// Configure with AI panel title.
    pub ai_title: &'static str,
    /// Configure with AI: chip while visual preview patches are active.
    pub ai_live_preview: &'static str,
    /// Configure with AI: input hint.
    pub ai_input_hint: &'static str,
    /// Configure with AI: model picker hover hint.
    pub ai_model_hint: &'static str,
    /// Configure with AI: send button.
    pub ai_ask: &'static str,
    /// Configure with AI: stop button while a request runs.
    pub ai_stop: &'static str,
    /// Configure with AI: undo last active patch.
    pub ai_undo: &'static str,
    /// Configure with AI: revert all active patches.
    pub ai_revert: &'static str,
    /// Configure with AI: save button.
    pub ai_save: &'static str,
    /// Configure with AI: saved confirmation.
    pub ai_saved: &'static str,
    /// Configure with AI: working indicator while a request runs.
    pub ai_working: &'static str,
    /// Configure with AI: undone entry badge.
    pub ai_undone: &'static str,
    /// Configure with AI: empty transcript hint.
    pub ai_empty: &'static str,
    /// Configure with AI: requests the empty panel offers to start from.
    pub ai_examples: [&'static str; 5],
    /// Configure with AI: hover text of Save with pending changes (how many).
    pub ai_save_changes: fn(usize) -> String,
    /// Configure with AI: feature request link button.
    pub ai_open_feature_request: &'static str,
    /// Configure with AI: list of changes when active (total, on Save).
    pub ai_changes_active: fn(usize, usize) -> String,
    /// Configure with AI: tag on changes that apply on Save.
    pub ai_on_save: &'static str,
    /// Configure with AI: active change count.
    pub ai_active_changes: fn(usize) -> String,
    /// Configure with AI: temporary folder could not be created (reason).
    pub ai_temp_dir_failed: fn(&str) -> String,
    /// Configure with AI: the request stopped unexpectedly.
    pub ai_request_stopped: &'static str,
    /// Configure with AI: settings.json is not available.
    pub ai_settings_unavailable: &'static str,
    /// Configure with AI: the model's colors stayed unreadable after a retry.
    pub ai_error_contrast: &'static str,
    /// Configure with AI: the model's reply was not valid JSON or named an unknown setting.
    pub ai_error_reply: &'static str,
    /// Settings window: button that opens the Configure with AI panel.
    pub sm_configure_ai: &'static str,
    /// Settings window: why the Configure with AI button is disabled while edits are unsaved.
    pub sm_configure_ai_unsaved_tip: &'static str,
    /// Settings window: the Worktrees maintenance row.
    pub sm_worktrees: &'static str,
    pub sm_worktrees_desc: &'static str,
    pub sm_worktrees_clean: &'static str,
    pub sm_worktrees_none: &'static str,
    pub sm_worktrees_removed: fn(usize) -> String,
    pub sm_worktrees_removed_kept: fn(usize, usize) -> String,
}

pub const EN: Strings = Strings {
    language: "Language",
    sm_title: "Settings",
    sm_search_hint: "Search settings, descriptions, or keys…",
    sm_search_clear: "Clear search",
    sm_no_results: "No settings match your search.",
    sm_tab_general: "General",
    sm_tab_appearance: "Appearance",
    sm_tab_colors: "Colors",
    sm_tab_chat: "Chat & Agents",
    sm_tab_editor: "Editor",
    sm_tab_prompts: "Prompts",
    sm_tab_voice: "Voice",
    sm_tab_local_ai: "Local AI",
    sm_tab_remote: "Remote Relay",
    sm_tab_shortcuts: "Shortcuts",
    sm_has_errors: "Some values here are invalid",
    sm_reset_tip: "Reset to the default",
    sm_open_json: "Open settings.json",
    sm_restore: "Restore defaults",
    sm_restore_confirm: "Back up the current file to settings.json.bak and restore the defaults?",
    sm_confirm: "Confirm",
    sm_cancel: "Cancel",
    sm_save: "Save",
    sm_fix_errors: "Fix the invalid values to save.",
    sm_enabled: "Enabled",
    sm_open_file: "Open file",
    sm_queue: "Queue",
    sm_steer: "Steer",
    sm_add: "Add",
    sm_remove_tip: "Remove",
    sm_tool_hint: "Tool name or pattern, e.g. web*",
    sm_preset: "Preset",
    sm_open_remote: "Open Remote Relay…",
    sm_shortcut_hint: "e.g. cmd+shift+n, or cmd+k cmd+m",
    sm_unbound_hint: "default",
    sm_blank_default: "blank = default",
    sm_blank_auto: "blank = auto-detect",
    sm_blank_system: "blank = system default",
    sm_blank_off: "blank = off",
    sm_colors_reset_preset: "Reset preset colors",
    sm_color_hex_hint: "#rrggbb",
    sm_group_surfaces: "Surfaces",
    sm_group_text: "Borders & text",
    sm_group_accent: "Accent & status",
    sm_group_editor: "Editor & diff",
    sm_group_charts: "Charts",
    sm_group_sending: "Sending while a turn runs",
    sm_language: "Language",
    sm_language_desc: "The language of the interface. Auto follows your system's language; the default is Auto.",
    sm_restore_windows: "Restore windows",
    sm_restore_windows_desc: "Remembers every window you have open when you quit (sessions, files, terminals, Git, Usage and Database) and reopens them in their panes when Xade starts. On by default.",
    sm_terminal_shell: "Terminal shell",
    sm_terminal_shell_desc: "The program new terminal windows run, as a path or a program name. Blank uses your system's shell.",
    sm_show_fps: "Show frame rate",
    sm_show_fps_desc: "Shows the frame rate in the status bar. Off by default.",
    sm_finish_sound: "Finish sound",
    sm_finish_sound_desc: "Plays when an agent finishes in a session you are not looking at, and a green bell marks that session until you open it. Bell by default.",
    sm_attention_sound: "Needs-you sound",
    sm_attention_sound_desc: "Plays when a session you are not looking at waits for your approval or your answer, and an amber bell marks it until you reply. Doorbell by default.",
    sm_sound_play: "Play the sound",
    sm_sound_off: "Off",
    sm_sound_bell: "Bell",
    sm_sound_chime: "Chime",
    sm_sound_marimba: "Marimba",
    sm_sound_fanfare: "Fanfare",
    sm_sound_doorbell: "Doorbell",
    sm_sound_knock: "Knock",
    sm_sound_system: "On this computer",
    sm_theme_mode: "Theme",
    sm_theme_mode_desc: "Which colors are shown. Abyss also has a picture behind the windows. Dark by default.",
    sm_font_family: "Interface font",
    sm_font_family_desc: "The font of the interface and chat: a bundled family or one installed on this computer. Blank uses the default, Inter.",
    sm_code_font_family: "Code font",
    sm_code_font_family_desc: "The font of code and file windows: a bundled family or an installed one. Blank uses the default, JetBrains Mono.",
    sm_font_size: "Font size",
    sm_font_size_desc: "The size of the interface text in points, from 9 to 28. The default is 13.5.",
    sm_terminal_transparency: "Terminal transparency",
    sm_terminal_transparency_desc: "How much of the background picture, or of a theme's moving background, shows through terminal windows, from 0% (solid) to 80%. It changes nothing in a theme with neither. The default is 40%.",
    sm_send_on_enter: "Send with Enter",
    sm_send_on_enter_desc: "Plain Enter sends your message and Shift+Enter adds a new line. Off swaps them. On by default.",
    sm_send_while_running: "Your messages",
    sm_send_while_running_desc: "What happens to a message you send while a turn runs, in single and team sessions. Queue holds it until the turn ends; Steer sends it at once and the agent folds it into the running turn. Queue by default.",
    sm_input_break_all: "Break long words anywhere",
    sm_input_break_all_desc: "Lets the message box break a long word at any letter instead of overflowing. On by default.",
    sm_shared_memory: "Shared memory",
    sm_shared_memory_desc: "Lets sessions share the notes kept in the memory folder. On by default.",
    sm_checks_by_default: "Checks on by default",
    sm_checks_by_default_desc: "New sessions and teams run the smallest relevant tests, builds and linters after code changes and report them on the result card. Each chat can toggle this in its composer. On by default.",
    sm_team_send_while_running: "Messages between team agents",
    sm_team_send_while_running_desc: "The same for agents of a team writing to each other while a turn runs. Queue holds their messages; Steer lets one correct a working teammate at once, and ordinary messages still wait. Queue by default.",
    sm_max_broadcast_hops: "Max broadcast hops",
    sm_max_broadcast_hops_desc: "How many agent-to-agent broadcasts a team may chain in a row before it pauses, from 1 to 1000. Leave it blank to turn the limit off (the default).",
    sm_word_wrap: "Word wrap",
    sm_word_wrap_desc: "Wraps long lines in file windows instead of scrolling sideways. On by default.",
    sm_show_whitespace: "Show whitespace",
    sm_show_whitespace_desc: "Marks every space and tab in file windows. On by default.",
    sm_insert_spaces: "Tab inserts spaces",
    sm_insert_spaces_desc: "Tab types spaces instead of a tab character in file windows. On by default.",
    sm_tab_size: "Tab size",
    sm_tab_size_desc: "How many spaces Tab inserts when it types spaces, from 1 to 8. The default is 2.",
    sm_format_on_save: "Format Markdown on save",
    sm_format_on_save_desc: "Saving a Markdown file tidies the lines you changed and leaves the rest alone. On by default.",
    sm_fork_handoff_prompt: "Fork hand-off prompt",
    sm_fork_handoff_prompt_desc: "The file with the prompt a fork asks the original agent to write its hand-off with. Relative to the data folder unless absolute.",
    sm_fork_resume_prompt: "Fork resume prompt",
    sm_fork_resume_prompt_desc: "The file whose text follows a fork's hand-off so the new agent continues the conversation. Relative to the data folder unless absolute.",
    sm_diff_review_prompt: "Diff review prompt",
    sm_diff_review_prompt_desc: "The file with the instructions a diff review's reviewer gets. Relative to the data folder unless absolute.",
    sm_voice_model: "Speech model",
    sm_voice_model_desc: "The speech model for voice input: a preset or the path of a ggml model file. The default is a preset sized for most computers.",
    sm_voice_language: "Speech language",
    sm_voice_language_desc: "The language you speak to voice input: auto to detect it, or a code such as en. Auto by default.",
    sm_voice_cli_path: "Whisper program",
    sm_voice_cli_path_desc: "The whisper-cli program that transcribes your voice. Blank looks for it in the usual folders.",
    sm_disabled_tools: "Disabled tools",
    sm_disabled_tools_desc: "Tools new Local AI sessions are not allowed to use, which keeps the agent's prompt small. A name or a pattern with *. Defaults to the subagent, web and skill tools.",
    sm_udp_port: "UDP port",
    sm_udp_port_desc: "The fixed port the Remote Relay listens on, for a router port-forward rule: 0, or from 1024 to 65535. 0 picks a free one each time (the default).",
    sm_port_mapping: "Router port mapping",
    sm_port_mapping_desc: "Asks your router to forward the Remote Relay's port (UPnP, then NAT-PMP) so a phone can reach it. On by default.",
    sm_worker_url: "Relay answer URL",
    sm_worker_url_desc: "Where the phone posts its sealed answer when you pair: an http(s) address. Blank turns it off. Defaults to Xade's own.",
    sm_save_failed: |e| format!("Could not save settings ({e})"),
    sm_terminal_shell_using: |shell| format!("Currently using: {shell}"),
    sm_color_desc: color_desc,
    sm_background: "Background image",
    sm_background_desc: "A picture behind chats and other windows, dimmed so text stays readable. Files and diffs stay plain. Configure with AI can find or draw one.",
    sm_background_hint: "File or web address",
    sm_effect: "Effect",
    sm_effect_desc: "What the theme draws behind the text of the whole app, the quota charts, tabs, chats, the message box, the sidebar and its sessions: builtin:blood, builtin:circuit, builtin:embers, builtin:stars or a shader file of your own. Configure with AI can write or change one for you. Empty for none.",
    sm_effect_hint: "builtin:embers or a .wgsl file",
    sm_containers: "Message containers",
    sm_containers_desc: "The boxes behind the messages of a chat. Without them only the text shows, with yours on the right in a color of its own, and a moving background is dimmed softly around it. Off by default.",
    sm_glow: "Message box glow",
    sm_glow_desc: "A wide, soft halo of the accent color behind the message box. On by default in every theme but Circuit.",
    sm_animations_3d: "3D animations",
    sm_animations_3d_desc: "Moving effects drawn by your graphics card, in every theme: the crystal vessel on check cards and effects such as Blood's drips. Off shows none of them. Ask Configure with AI to change or add an effect. On by default.",
    sm_animations_3d_unavailable: "Not supported by this graphics driver",
    effect_failed: |reason| format!("Theme effect not shown: {reason}"),
    background_failed: |reason| format!("Background image not shown: {reason}"),
    ai_background_failed: |reason| format!("The background image could not be added: {reason}"),
    ai_background_none: |query| format!("no pictures found for \"{query}\""),
    ai_background_credit: |title, author, license| {
        format!("Image: \"{title}\" by {author} ({license}), found with Openverse.")
    },
    language_auto: "Auto (system)",
    language_not_saved: |reason| format!("Language not saved: {reason}"),
    keymap_new_session: "New session in the selected workspace",
    keymap_new_multi_session: "New multi-session in the selected workspace",
    keymap_new_terminal: "New terminal",
    keymap_new_file: "New file",
    keymap_open_file: "Open file",
    keymap_save: "Save the focused file",
    keymap_save_as: "Save the focused file as",
    keymap_open_picker: "Open session picker",
    keymap_search_sessions: "Search sessions",
    keymap_quick_open: "Open file by name or path",
    keymap_reveal_in_sidebar: "Reveal file in sidebar",
    keymap_collapse_tree: "Collapse file tree",
    keymap_close_window: "Close the focused tab (and its window with the last one)",
    keymap_send: "Send prompt",
    keymap_send_other: "Send the other way while running (queue / steer)",
    keymap_stop: "Stop the current turn",
    keymap_toggle_auto: "Toggle Auto mode (focused session)",
    keymap_toggle_voice: "Dictate: start or stop voice input (focused session)",
    keymap_next_window: "Next tab of the focused window",
    keymap_prev_window: "Previous tab of the focused window",
    keymap_maximize: "Maximize / restore the focused window",
    keymap_retile: "Re-tile windows",
    keymap_toggle_sidebar: "Toggle the sidebar",
    keymap_find: "Find in the focused window",
    keymap_toggle_view: "Home / Workspace",
    keymap_shortcuts: "Keyboard shortcuts",
    keymap_open_settings: "Open settings",
    keymap_zoom_in: "Zoom in (larger text)",
    keymap_zoom_out: "Zoom out (smaller text)",
    keymap_zoom_reset: "Reset the text size",
    keymap_close_modal: "Close a modal",
    keymap_focus_window: "Show tab 1-9 of the focused window",
    keymap_group_sessions: "Sessions",
    keymap_group_files: "Files",
    keymap_group_chat: "Chat",
    keymap_group_layout: "Layout",
    keymap_group_general: "General",
    keymaps_title: "Keyboard shortcuts",
    keymaps_hint: "Press ? outside a text field to open this list.",
    theme_dark: "Dark",
    theme_light: "Light",
    theme_abyss: "Abyss",
    theme_sunset: "Sunset Light",
    theme_blood: "Blood",
    theme_circuit: "Circuit",
    theme_custom: "Custom",
    send_queue: "queue",
    send_steer: "steer",
    send_running_hint: |key, verb, other_key, other_verb| {
        format!("{key} to {verb}, {other_key} to {other_verb}")
    },
    backup_refused_title: "Cannot import this file",
    backup_ok: "OK",
    backup_exported: |at, version| format!("Exported {at} by Xade Code {version}."),
    backup_adds: |workspaces, sessions, multis| {
        format!(
            "{}, {} and {} to add.",
            plural(workspaces, "workspace", "workspaces"),
            plural(sessions, "session", "sessions"),
            plural(multis, "multi-session", "multi-sessions"),
        )
    },
    backup_adds_if_none: |teams, files, schedules| {
        format!(
            "{}, {}, {}: added only where you have none.",
            plural(teams, "saved team", "saved teams"),
            plural(files, "memory file", "memory files"),
            plural(schedules, "scheduled task", "scheduled tasks"),
        )
    },
    backup_settings_replace:
        "Settings replace your current ones; the current file is kept as settings.json.bak.",
    backup_settings_none: "This backup has no settings; yours stay as they are.",
    backup_confirm_title: "Import backup?",
    backup_kept_note:
        "Anything already in Xade Code is kept. Importing the same file again adds nothing.",
    backup_import: "Import",
    backup_cancel: "Cancel",
    backup_err_read_conversations: |e| format!("Could not read the conversations: {e}"),
    backup_err_encode: |e| format!("Could not encode the backup: {e}"),
    backup_err_write: |path, e| format!("Could not write {path}: {e}"),
    backup_err_export_stopped: |e| format!("The export stopped unexpectedly: {e}"),
    backup_err_read: |path, e| format!("Could not read {path}: {e}"),
    backup_corrupt: "The selected file is corrupt or not a valid JSON backup.",
    backup_not_a_backup: "This file is not a Xade Code backup.",
    backup_no_format_version:
        "This backup has no valid format version, so Xade Code cannot tell how to read it.",
    backup_newer_format: |version, supported| {
        format!(
            "This backup uses format version {version}, newer than this Xade Code understands \
             ({supported}). Update Xade Code to import it."
        )
    },
    backup_no_schema_version:
        "This backup has no valid database version, so Xade Code cannot tell how to read it.",
    backup_newer_schema: |schema, supported| {
        format!(
            "This backup was made with a newer database version ({schema}) than this Xade Code \
             supports ({supported}). Update Xade Code to import it."
        )
    },
    backup_incompatible: |e| {
        format!("This backup is damaged or incompatible, so nothing was imported ({e}).")
    },
    backup_settings_invalid: |e| format!("The settings in this backup are invalid ({e})."),
    backup_damaged: |what| format!("This backup is damaged ({what}), so nothing was imported."),
    backup_damaged_workspace_twice: "a workspace appears twice",
    backup_damaged_multi_twice: "a multi-session appears twice",
    backup_damaged_multi_no_workspace: "a multi-session points at a missing workspace",
    backup_damaged_session_twice: "a session appears twice",
    backup_damaged_session_no_workspace: "a session points at a missing workspace",
    backup_damaged_member_no_multi: "a member session points at a missing multi-session",
    backup_damaged_member_name: "a multi-session has a member without a unique name",
    backup_damaged_message_no_session: "a message points at a missing session",
    backup_damaged_message_position: "a session repeats a message position",
    backup_damaged_team_message_no_multi: "a team message points at a missing multi-session",
    backup_damaged_feed_position: "a team feed repeats a position",
    backup_unsafe_name: |key| {
        format!(
            "This backup holds a file with an unsafe name (\"{key}\"), so nothing was imported."
        )
    },
    backup_team_invalid: |e| format!("A team in this backup is invalid ({e})."),
    backup_review_prefs_invalid: |e| {
        format!("The diff review choices in this backup are invalid ({e}).")
    },
    backup_db_unavailable: |e| format!("The database is not available: {e}"),
    backup_db_stopped: "The database stopped before the import finished.",
    backup_import_failed: |e| format!("The import failed and nothing was changed ({e})."),
    backup_settings_not_kept: |bak, e| {
        format!("Settings were not imported: cannot keep {bak} ({e})")
    },
    backup_settings_not_imported: |e| format!("Settings were not imported ({e})"),
    ai_title: "Configure with AI",
    ai_live_preview: "Live preview",
    ai_input_hint: "Describe a settings change…",
    ai_model_hint: "A fast, lightweight model is plenty for settings — no need for a frontier model.",
    ai_ask: "Ask",
    ai_stop: "Stop",
    ai_undo: "Undo last change",
    ai_revert: "Discard all changes",
    ai_save: "Save",
    ai_saved: "Saved",
    ai_working: "Asking the model…",
    ai_undone: "Undone",
    ai_empty: "What would you like to change?",
    ai_examples: [
        "Create a Matrix theme",
        "Put a misty forest behind my windows",
        "Make honey drip from my tabs",
        "Make the text larger",
        "Fill my background with moving stars",
    ],
    ai_save_changes: |n| format!("Save {}", plural(n, "change", "changes")),
    ai_open_feature_request: "Open feature request on GitHub",
    ai_on_save: "on Save",
    ai_changes_active: |total, on_save| {
        if on_save > 0 {
            format!(
                "{} · {on_save} {}",
                plural(total, "change", "changes"),
                "on Save"
            )
        } else {
            plural(total, "change", "changes")
        }
    },
    ai_active_changes: |n| plural(n, "change", "changes"),
    ai_temp_dir_failed: |e| format!("Could not create a temporary folder ({e})."),
    ai_request_stopped: "The request stopped unexpectedly.",
    ai_settings_unavailable: "settings.json is not available",
    ai_error_contrast: "The model's colors were too hard to read, even after a retry. Try rephrasing.",
    ai_error_reply: "The model's answer could not be used. Try rephrasing.",
    sm_configure_ai: "Configure with AI",
    sm_configure_ai_unsaved_tip: "Save or discard your changes first.",
    sm_worktrees: "Worktrees",
    sm_worktrees_desc: "Builders' own copies of your projects. Removes the ones with nothing left to land.",
    sm_worktrees_clean: "Clean up worktrees",
    sm_worktrees_none: "Nothing to clean up.",
    sm_worktrees_removed: |n| format!("Removed {n}."),
    sm_worktrees_removed_kept: |removed, kept| format!("Removed {removed}. Kept {kept}:"),
};

/// `1 session`, `2 sessions`: the English plural rule.
fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// What the color `key` paints in the interface, for the Settings window.
fn color_desc(key: &str) -> &'static str {
    match key {
        "bg_app" => "Behind everything else: the app's background.",
        "bg_sidebar" => "The left sidebar.",
        "bg_status" => "The bottom status bar.",
        "bg_panel" => "The area that holds the windows, and panels.",
        "bg_window" => "Session windows: their frame and body.",
        "bg_selected" => "Selected toggles, targets and text.",
        "bg_row_selected" => "A faint fill behind the selected row in the sidebar.",
        "bg_file" => "File windows: their frame and body.",
        "bg_raised" => "Raised surfaces such as dialogs and inputs.",
        "bg_card" => "The result card at the end of a turn, and its files list.",
        "bg_hover" => "The fill under the pointer.",
        "bg_button" => "A button at rest.",
        "bg_button_selected" => "The selected buttons of the top bar and the sidebar. Fully transparent for a neutral look.",
        "bg_code_inline" => "A faint fill behind inline code.",
        "bg_terminal" => "Tool and command cards, and code blocks in chat.",
        "border" => "Borders and dividers.",
        "border_strong" => "Borders that must stand out, such as the message box.",
        "border_light" => "The outline of your message bubbles.",
        "border_card" => "The outline of the result card.",
        "text" => "Normal text.",
        "text_user" => "Your own messages in a chat.",
        "text_muted" => "Secondary text and hints.",
        "text_ignored" => "Names of files that .gitignore excludes.",
        "accent" => "The brand color: links, focus lines and accent text.",
        "accent_fill" => "The fill of primary buttons.",
        "accent_hover" => "Hover and pressed fills of accent widgets.",
        "on_accent" => "Text on primary buttons.",
        "ok" => "Success text and marks.",
        "ok_bg" => "The muted fill behind success text.",
        "warn" => "Warning text and marks.",
        "warn_bg" => "The muted fill behind warning text.",
        "danger" => "Errors and destructive actions.",
        "indicator_ok" => {
            "The checks shield, and dots, rings and bars: ready, passed or plenty left."
        }
        "indicator_spinner" => "Spinners for active sessions (tabs, sidebar and loading).",
        "indicator_active" => "Loading spinners and the dots of what is at work or unsaved.",
        "indicator_warn" => "Dots, spinners and bars: waiting on you, or getting full.",
        "indicator_danger" => "Dots and bars: failed, full or recording.",
        "indicator_idle" => "Dots with nothing going on.",
        "indicator_track" => "The unfilled part of a ring.",
        "cache_fresh" => "The \"minutes left\" text of the prompt cache.",
        "find_match" => "Every match of Find in a file.",
        "find_current" => "The current match of Find in a file.",
        "find_block" => "The message the current Find match is in, in chat.",
        "whitespace" => "The marks for spaces and tabs in file windows.",
        "current_line" => "The line the cursor is on in file windows.",
        "diff_add_bg" => "Added lines in a diff.",
        "diff_del_bg" => "Removed lines in a diff.",
        "broadcast_bg" => "The fill of model-to-model messages in a team.",
        "broadcast_border" => "The border of model-to-model messages in a team.",
        "media_bg" => "Behind pictures and canvases in chat.",
        "claude" => "The Claude mark and accents.",
        "chart_blue" | "chart_orange" | "chart_aqua" | "chart_yellow" | "chart_magenta"
        | "chart_green" | "chart_violet" => {
            "One of the colors of the usage charts, one per provider."
        }
        _ => "",
    }
}
