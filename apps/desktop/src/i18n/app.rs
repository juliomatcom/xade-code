//! The words of the app frame, its dialogs and error reports (`app/`), with their English.

/// One field per text: `&'static str` when fixed, `fn` when built from values.
pub struct Strings {
    /// Title of the rewind dialog.
    pub rewind_title: &'static str,
    /// Rewind dialog: how many of the user's messages (with their replies) are erased.
    pub rewind_body: fn(usize) -> String,
    /// Rewind dialog: the working-tree changes are undone too.
    pub rewind_files_intro: &'static str,
    /// Rewind dialog: nothing in the working tree changes.
    pub rewind_no_files: &'static str,
    /// Rewind dialog: a file the turns created, which is removed.
    pub rewind_file_delete: fn(&str) -> String,
    /// Rewind dialog: a file the turns deleted, which comes back.
    pub rewind_file_recreate: fn(&str) -> String,
    /// Rewind dialog: a file the turns edited, which is restored.
    pub rewind_file_restore: fn(&str) -> String,
    /// Rewind dialog: files changed since by something else, which are overwritten.
    pub rewind_external_warning: fn(usize) -> String,
    /// Rewind dialog: the plan changed while the dialog was open.
    pub rewind_replanned: &'static str,
    /// Rewind dialog: files that cannot be put back.
    pub rewind_unreadable: fn(usize) -> String,
    /// Rewind dialog: what the rewind does not do.
    pub rewind_note: &'static str,
    /// Button confirming the rewind.
    pub rewind_button: &'static str,
    /// Error: some files could not be restored (restored count, failures).
    pub rewind_apply_failed: fn(usize, &str) -> String,
    /// Error: files were restored but the history was not erased.
    pub rewind_history_failed: fn(&str) -> String,
    /// Button cancelling a dialog.
    pub dialog_cancel: &'static str,
    /// Button closing a dialog.
    pub dialog_close: &'static str,
    /// Quit dialog body when nothing runs any more.
    pub quit_none_running: &'static str,
    /// Quit dialog body when one session runs.
    pub quit_one_running: &'static str,
    /// Quit dialog body when several sessions run.
    pub quit_many_running: fn(usize) -> String,
    /// Title of the quit dialog.
    pub quit_title: &'static str,
    /// Button confirming the quit.
    pub quit_button: &'static str,
    /// Title of the close-busy-session confirm dialog.
    pub close_busy_title: &'static str,
    /// Close dialog body when a single session is still running.
    pub close_busy_one: &'static str,
    /// Close dialog body when several sessions are still running.
    pub close_busy_many: fn(usize) -> String,
    /// Button confirming closing a running session.
    pub close_busy_button: &'static str,
    /// Title shown for an untitled multi-session in the delete dialog.
    pub delete_untitled_multi: &'static str,
    /// Title shown for an untitled session in the delete dialog.
    pub delete_untitled_session: &'static str,
    /// What Claude Code keeps of a session, deleted with it.
    pub delete_history_claude: &'static str,
    /// What Antigravity keeps of a session, deleted with it.
    pub delete_history_antigravity: &'static str,
    /// What Codex keeps of a session, deleted with it.
    pub delete_history_codex: &'static str,
    /// What OpenCode keeps of a session, deleted with it.
    pub delete_history_opencode: &'static str,
    /// What Grok keeps of a session, deleted with it.
    pub delete_history_grok: &'static str,
    /// Delete dialog body for a session whose CLI history is deleted too.
    pub delete_session_body: fn(&str, &str) -> String,
    /// Delete dialog body for a session whose CLI keeps its own copy (Copilot).
    pub delete_session_body_kept: fn(&str) -> String,
    /// Delete dialog title for a team.
    pub delete_team_title: &'static str,
    /// Delete dialog body for a team.
    pub delete_team_body: fn(&str) -> String,
    /// Delete dialog title for a multi-session.
    pub delete_multi_title: &'static str,
    /// Delete dialog body for a multi-session.
    pub delete_multi_body: fn(&str) -> String,
    /// Delete dialog title for a session.
    pub delete_session_title: &'static str,
    /// Button confirming the deletion.
    pub delete_button: &'static str,
    /// About dialog label: version.
    pub about_version: &'static str,
    /// About dialog: a newer version exists.
    pub about_available: fn(&str) -> String,
    /// About dialog: the app is current.
    pub about_up_to_date: &'static str,
    /// About dialog label: commit.
    pub about_commit: &'static str,
    /// About dialog update button, without the link icon.
    pub about_update_to: fn(&str) -> String,
    /// Update dialog title.
    pub update_title: &'static str,
    /// Update dialog install button (version).
    pub update_install: fn(&str) -> String,
    /// Update dialog while the installer runs (version).
    pub update_installing: fn(&str) -> String,
    /// Update dialog once installed (version).
    pub update_installed: fn(&str) -> String,
    /// Update dialog button that restarts into the new version.
    pub update_restart: &'static str,
    /// Update dialog button that closes it until later.
    pub update_later: &'static str,
    /// Update dialog button after a failed install.
    pub update_retry: &'static str,
    /// Update dialog link to the install page after a failed install.
    pub update_manual: &'static str,
    /// Update dialog link to the release page.
    pub update_release_notes: &'static str,
    /// Update dialog warning shown before a restart while sessions are working.
    pub update_busy_warning: &'static str,
    /// Support dialog title.
    pub support_title: &'static str,
    /// Support dialog: what the project is.
    pub support_intro: &'static str,
    /// Support button: star the repository.
    pub support_star: &'static str,
    /// Support dialog: the X section's note (say hi, share).
    /// Support dialog: the X section's note (say hi, share).
    pub support_follow_note: &'static str,
    /// Support button: follow on X.
    pub support_follow_x: &'static str,
    /// Support button: copy the website link.
    pub support_copy_link: &'static str,
    /// Support button after the link was copied.
    pub support_copied: &'static str,
    /// Support button: post about Xade Code on X.
    pub support_share_x: &'static str,
    /// Support dialog: other ways to help.
    pub support_feedback_note: &'static str,
    /// Support button: open the issue tracker.
    pub support_feedback: &'static str,
    /// Help dialog title.
    pub help_title: &'static str,
    /// Help button: report a bug.
    pub help_report_bug: &'static str,
    /// Help button: open the logs folder.
    pub help_open_logs: &'static str,
    /// Help button: open the data folder.
    pub help_open_data: &'static str,
    /// Help button and key label: open settings.
    pub help_open_settings: &'static str,
    /// Help button: restore the defaults.
    pub help_restore_defaults: &'static str,
    /// Help button: show the shortcuts.
    pub help_show_shortcuts: &'static str,
    /// Key label of the Auto button.
    pub help_auto_button: &'static str,
    /// Stand-in for the data folder path when unknown.
    pub help_data_folder: &'static str,
    /// Help question: report a bug.
    pub help_q_report: &'static str,
    /// Help answer: report a bug.
    pub help_a_report: &'static str,
    /// Help question: where the logs are.
    pub help_q_logs: &'static str,
    /// Help answer: where the logs are.
    pub help_a_logs: fn(&str) -> String,
    /// Help question: where the data is.
    pub help_q_data: &'static str,
    /// Help answer: where the data is.
    pub help_a_data: fn(&str) -> String,
    /// Help question: delete a session.
    pub help_q_delete: &'static str,
    /// Help answer: delete a session.
    pub help_a_delete: &'static str,
    /// Help question: remove a folder.
    pub help_q_remove_folder: &'static str,
    /// Help answer: remove a folder.
    pub help_a_remove_folder: &'static str,
    /// Help question: reset the settings.
    pub help_q_reset: &'static str,
    /// Help answer: reset the settings, given the open-settings label with its key.
    pub help_a_reset: fn(&str) -> String,
    /// Help question: cache expired.
    pub help_q_cache: &'static str,
    /// Help answer: cache expired.
    pub help_a_cache: &'static str,
    /// Help question: yellow dot.
    pub help_q_yellow_dot: &'static str,
    /// Help answer: yellow dot.
    pub help_a_yellow_dot: &'static str,
    /// Help question: terminal sessions missing.
    pub help_q_terminal: &'static str,
    /// Help answer: terminal sessions missing.
    pub help_a_terminal: &'static str,
    /// Help question: send while working.
    pub help_q_send_while: &'static str,
    /// Help answer: send while working, given the two send keys.
    pub help_a_send_while: fn(&str, &str) -> String,
    /// Help question: what Auto does.
    /// Help question about Computer Use.
    pub help_q_computer: &'static str,
    /// Its answer, with the emergency stop shortcut.
    pub help_a_computer: fn(&str) -> String,
    pub help_q_auto: &'static str,
    /// Help answer: what Auto does, given the Auto button label with its key.
    pub help_a_auto: fn(&str) -> String,
    /// Help question: where the shortcuts are.
    pub help_q_shortcuts: &'static str,
    /// Help answer: where the shortcuts are.
    pub help_a_shortcuts: &'static str,
    /// What's new dialog title.
    pub whats_new_title: &'static str,
    /// What's new note: the appearance settings were reset.
    pub whats_new_reset: &'static str,
    /// What's new button: copy the backup path.
    pub whats_new_copy_path: &'static str,
    /// What's new button: open the backup.
    pub whats_new_open_backup: &'static str,
    /// Release notes: a version's heading (version).
    pub release_version: fn(&str) -> String,
    /// Release notes: the day a version came out, in full.
    pub release_date: fn(chrono::NaiveDate) -> String,
    /// Release notes section: what is new.
    pub release_new: &'static str,
    /// Release notes section: what got better.
    pub release_improvements: &'static str,
    /// Release notes section: what was fixed.
    pub release_fixes: &'static str,
    /// Provider state: the CLI is not installed.
    pub status_not_installed: &'static str,
    /// Provider state: the CLI is not signed in.
    pub status_not_signed_in: &'static str,
    /// Provider state: working.
    pub status_ok: &'static str,
    /// Provider state: working, with the account label.
    pub status_ok_account: fn(&str) -> String,
    /// Provider state: still checking.
    pub status_checking: &'static str,
    /// Local provider state: nothing set up yet.
    pub status_not_set_up: &'static str,
    /// Local AI line while the hardware is detected.
    pub status_detecting_hardware: &'static str,
    /// Local AI piece: present.
    pub status_installed: &'static str,
    /// Local AI piece: missing.
    pub status_not_installed_piece: &'static str,
    /// Local AI: no models.
    pub status_no_models: &'static str,
    /// Local AI: one model.
    pub status_one_model: &'static str,
    /// Local AI: several models.
    pub status_n_models: fn(usize) -> String,
    /// Local AI line naming the pieces in place.
    pub status_local_pieces: fn(&str, &str, &str) -> String,
    /// Title of the status dialog.
    pub status_title: &'static str,
    /// Button opening the Local models screen.
    pub status_manage_models: &'static str,
    /// Button rechecking a provider.
    pub status_retry: &'static str,
    /// Status dialog button: update one provider's CLI.
    pub status_update: &'static str,
    /// Status dialog button: update every installed CLI.
    pub status_update_all: &'static str,
    /// Shown in a provider's row while its CLI updates.
    pub status_updating: &'static str,
    /// A CLI update that failed, with the provider's name and the reason.
    pub status_update_failed: fn(&str, &str) -> String,
    /// Prefix of a Local AI detail line.
    pub status_local_line: fn(&str) -> String,
    /// Error dialog button: copy the report.
    pub err_copy: &'static str,
    /// Error dialog button: open a GitHub issue.
    pub err_open_issue: &'static str,
    /// Error dialog button: dismiss.
    pub err_dismiss: &'static str,
    /// Error dialog: how many more errors wait.
    pub err_more: fn(usize) -> String,
    /// Title of an unexpected error.
    pub err_generic: &'static str,
    /// Title: a multi-session could not be opened.
    pub err_open_multi: &'static str,
    /// Title: a stored session could not be opened.
    pub err_open_session: &'static str,
    /// Title of a failed provider change.
    pub err_switch_provider: &'static str,
    /// Error details about a session: the labels of its title, agent CLI, folder and id.
    pub err_detail_name: &'static str,
    pub err_detail_agent: &'static str,
    pub err_detail_folder: &'static str,
    pub err_detail_id: &'static str,
    /// Title: a memory file could not be opened.
    pub err_open_memory: &'static str,
    /// Title: the team instructions could not be opened.
    pub err_open_instructions: &'static str,
    /// Title: a page could not be opened in the browser.
    pub err_open_browser: &'static str,
    /// Title: a folder could not be listed.
    pub err_list_files: &'static str,
    /// Title: a file could not be opened.
    pub err_open_file: &'static str,
    /// Error title: a window saved at the last exit could not be reopened (the reason follows).
    pub err_restore_window: &'static str,
    /// Title: a file could not be saved.
    pub err_save_file: &'static str,
    /// The app reopened by itself because its window could no longer be drawn.
    pub reopened_title: &'static str,
    /// What that means for the user's work.
    pub reopened_body: &'static str,
    /// Added when unsaved files were copied (the folder they are in).
    pub reopened_kept: fn(&str) -> String,
    /// It failed again at once, and closes (the logs folder).
    pub gave_up_title: &'static str,
    pub gave_up_body: fn(&str) -> String,
    /// Title: a Markdown file could not be formatted; its text is as typed.
    pub err_format_file: &'static str,
    /// Warning: a pasted image could not be saved.
    pub err_save_image: fn(&str) -> String,
    /// Title: saving stopped working.
    pub err_saving_disabled: &'static str,
    /// Body of the saving-disabled error, given the cause.
    pub err_saving_disabled_body: fn(&str) -> String,
    /// Title: a store read failed, given what was read.
    pub err_read: fn(&str) -> String,
    /// What could not be read: the usage limits.
    pub err_read_usage: &'static str,
    /// What could not be read: the sessions.
    pub err_read_sessions: &'static str,
    /// What could not be read: the workspaces.
    pub err_read_workspaces: &'static str,
    /// What could not be read: the last provider.
    pub err_read_last_provider: &'static str,
    /// What could not be read: the teams last used.
    pub err_read_last_team: &'static str,
    /// Title: a folder could not be added.
    pub err_add_folder: &'static str,
    /// Title: a workspace could not be closed.
    pub err_close_workspace: &'static str,
    /// Warning: a workspace must be selected first.
    pub warn_select_workspace: &'static str,
    /// Warning: no provider is available.
    pub warn_no_provider: &'static str,
    /// Warning: a window must be focused to search in it.
    pub warn_focus_window: &'static str,
    /// Warning: an unsaved file cannot be revealed.
    pub warn_save_before_reveal: &'static str,
    /// Warning: a file is outside every open workspace.
    pub warn_not_in_workspace: &'static str,
    /// Warning: files must be dropped on a session window.
    pub warn_drop_files: &'static str,
    /// Warning: a folder was dropped outside a session window.
    pub warn_drop_folder: &'static str,
    /// Local check: the session's working folder is missing (path).
    pub local_check_bad_cwd: fn(&str) -> String,
    /// Local check: the process could not start (the reason).
    pub local_check_start_failed: fn(&str, &str) -> String,
    /// Local check: the shell could not run the command (exit code 126 or 127).
    pub local_check_exit_cannot_run: fn(&str, i32) -> String,
    /// Local check failed with a detail line.
    pub local_check_exit_detail: fn(&str, &str) -> String,
    /// Local check: a failed row's rerun ended without a clear pass or fail (check name).
    pub local_check_no_verdict: fn(&str) -> String,
    /// Warning: Local AI is still checking.
    pub warn_local_checking: &'static str,
    /// Warning: a Local chat needs a folder.
    pub warn_local_needs_folder: &'static str,
    /// Name used for a provider that is not installed.
    pub provider_fallback: &'static str,
    /// Why a provider is unavailable, given its name and the cause.
    pub provider_unavailable: fn(&str, &str) -> String,
    /// Loading overlay at startup.
    pub loading: &'static str,
    /// Loading overlay while quitting.
    pub loading_saving: &'static str,
    /// Loading overlay while changing the theme.
    pub loading_theme: &'static str,
    /// Warning: the settings were restored to the defaults.
    pub settings_restored: &'static str,
    /// Save dialog title of the backup export.
    pub backup_export_title: &'static str,
    /// Open dialog title of the backup import.
    pub backup_import_title: &'static str,
    /// File type name of a backup.
    pub backup_filter: &'static str,
    /// Backup import: the check failed unexpectedly.
    pub backup_check_stopped: fn(&str) -> String,
    /// Warning: the backup was saved.
    pub backup_saved: fn(&str, usize, usize) -> String,
    /// Title: the backup export failed.
    pub backup_export_failed: &'static str,
    /// Title: the backup import failed.
    pub backup_import_failed: &'static str,
    /// Warning: the backup was imported.
    pub backup_imported: fn(u32, u32, u32) -> String,
    /// Title: the backup was imported but some files were not written.
    pub backup_imported_partial: &'static str,
    /// Warning: the theme could not be saved.
    pub theme_not_saved: fn(&str) -> String,
    /// Warning: the text size could not be saved.
    pub font_size_not_saved: fn(&str) -> String,
    /// Title of the dialog that asks which model and effort a diff review uses; the argument is
    /// the reviewing provider's name.
    pub review_modal_title: fn(&str) -> String,
    /// Label of its model picker.
    pub review_modal_model: &'static str,
    /// Label of its thinking effort picker.
    pub review_modal_effort: &'static str,
    /// Its primary button, which starts the review.
    pub review_modal_start: &'static str,
    /// Its scope line while the review covers the session's own files; the argument is how many.
    pub review_modal_scope_session: fn(usize) -> String,
    /// Its scope line while the review covers the whole working tree.
    pub review_modal_scope_all: &'static str,
    /// Its toggle for the whole working tree.
    pub review_modal_all: &'static str,
    /// The repository a review reads: name, branch, and the superproject when a submodule.
    pub review_modal_repo: fn(&str, Option<&str>, Option<&str>) -> String,
    /// Note after archiving: worktrees that stayed, with path and reason (joined list).
    pub archive_worktrees_kept: fn(&str) -> String,
}

pub const EN: Strings = Strings {
    rewind_title: "Rewind to this message?",
    rewind_body: |n| {
        if n == 1 {
            "This message and everything after it will be erased from the chat, as if it was never sent.".to_string()
        } else {
            format!("This message, the {} after it and all their replies will be erased from the chat, as if they were never sent.", n - 1)
        }
    },
    rewind_files_intro: "Files go back to how they were before it:",
    rewind_no_files: "No files changed since, so only the chat is erased.",
    rewind_file_delete: |p| format!("Remove {p}"),
    rewind_file_recreate: |p| format!("Bring back {p}"),
    rewind_file_restore: |p| format!("Restore {p}"),
    rewind_external_warning: |n| {
        format!("{n} file(s) were also changed by something else since, and will be overwritten:")
    },
    rewind_replanned: "Files changed while this was open. Check the list and confirm again.",
    rewind_unreadable: |n| {
        format!("{n} file(s) were binary or too big to keep, and cannot be put back:")
    },
    rewind_note: "Files are restored first, then the chat is erased.",
    rewind_button: "Rewind",
    rewind_apply_failed: |done, failed| {
        format!("Restored {done} file(s) but could not restore: {failed}. The chat was kept; rewinding again will list the restored files as changed.")
    },
    rewind_history_failed: |e| {
        format!("Files were restored, but the chat could not be erased: {e}")
    },
    dialog_cancel: "Cancel",
    dialog_close: "Close",
    quit_none_running: "No session is running any more.",
    quit_one_running: "1 session is still running. Quitting stops it and cuts its current turn short.",
    quit_many_running: |n| format!("{n} sessions are still running. Quitting stops them and cuts their current turns short."),
    quit_title: "Quit Xade Code?",
    quit_button: "Quit",
    close_busy_title: "Close running session?",
    close_busy_one: "1 session is still running. Closing it stops its current turn.",
    close_busy_many: |n| format!("{n} sessions are still running. Closing them stops their current turns."),
    close_busy_button: "Close",
    delete_untitled_multi: "New team session",
    delete_untitled_session: "New session",
    delete_history_claude: "Claude Code transcript",
    delete_history_antigravity: "Antigravity history",
    delete_history_codex: "Codex history",
    delete_history_opencode: "OpenCode history",
    delete_history_grok: "Grok history",
    delete_session_body: |title, history| format!("\u{201c}{title}\u{201d} will be removed from Xade Code and its {history} will be deleted. This can't be undone."),
    delete_session_body_kept: |title| format!("\u{201c}{title}\u{201d} will be removed from Xade Code. Copilot keeps its own copy in ~/.copilot. This can't be undone."),
    delete_team_title: "Delete team forever?",
    delete_team_body: |name| format!("\u{201c}{name}\u{201d} will be deleted, with its instructions.md and its team memory file. Past chats stay. This can't be undone."),
    delete_multi_title: "Delete multi-session forever?",
    delete_multi_body: |title| format!("\u{201c}{title}\u{201d} and all of its member sessions (plus the CLI transcripts each CLI can delete) will be deleted. This can't be undone."),
    delete_session_title: "Delete session forever?",
    delete_button: "Delete",
    about_version: "Version",
    about_available: |latest| format!("(v{latest} available)"),
    about_up_to_date: "(Up to date)",
    about_commit: "Commit",
    about_update_to: |latest| format!("Update to v{latest}"),
    update_title: "Update Xade Code",
    update_install: |version| format!("Install v{version}"),
    update_installing: |version| format!("Installing v{version}\u{2026}"),
    update_installed: |version| format!("v{version} is installed."),
    update_restart: "Restart Xade Code",
    update_later: "Later",
    update_retry: "Retry",
    update_manual: "Install manually",
    update_release_notes: "Release page",
    update_busy_warning: "Active sessions will be stopped on restart.",
    support_title: "Support Xade Code",
    support_intro: "Xade Code is free, source-available (MITNC-1.0) and independent. If it helps you, here is how to help back.",
    support_star: "Star us on GitHub",
    support_follow_note: "Say hi on X, or share Xade Code with a friend or your team.",
    support_follow_x: "Connect on X",
    support_copy_link: "Copy link",
    support_copied: "Link copied",
    support_share_x: "Share on X",
    support_feedback_note: "Bug reports, ideas and pull requests help too.",
    support_feedback: "Report a bug or suggest a feature",
    help_title: "Help",
    help_report_bug: "Report a bug",
    help_open_logs: "Open logs folder",
    help_open_data: "Open data folder",
    help_open_settings: "Open settings",
    help_restore_defaults: "Restore defaults",
    help_show_shortcuts: "Show shortcuts",
    help_auto_button: "The Auto button",
    help_data_folder: "the data folder",
    help_q_report: "How do I report a bug?",
    help_a_report: "Open an issue on GitHub with what you did, what you expected and the last lines of the log. When Xade Code shows an error, its Open GitHub issue button fills the issue in for you, with your home folder and emails masked.",
    help_q_logs: "Where are the logs?",
    help_a_logs: |data| format!("In {data}/logs, one file per day, the last 7 kept. A crash also writes a crash-*.txt file there."),
    help_q_data: "Where does Xade Code keep my data?",
    help_a_data: |data| format!("Everything lives in {data}: workspace.db (sessions and messages), settings.json, windows.txt (windows to reopen), rewind/ (copies of the files each turn changed, so Rewind can put them back) and the fork prompts. Set XADE_DATA_DIR to use another folder."),
    help_q_delete: "How do I delete a session?",
    help_a_delete: "Use the trash button at the bottom right of its card on Home. It deletes the session and the CLI's own copy of it, and can't be undone. Only sessions started in Xade Code have one; sessions imported from Claude Code or Codex stay as they are in their CLI.",
    help_q_remove_folder: "How do I remove a folder from the sidebar?",
    help_a_remove_folder: "Right-click it and choose Close workspace. Its sessions are kept and it comes back when you open one of them.",
    help_q_reset: "How do I reset my settings?",
    help_a_reset: |open| format!("Restore defaults rewrites settings.json and keeps the old file as settings.json.bak; right-clicking the gear at the top right does the same. {open}: changes apply as soon as you save."),
    help_q_cache: "What does \u{201c}Cache expired\u{201d} mean?",
    help_a_cache: "A session idle for over an hour has lost its prompt cache, so the next message resends the whole conversation at full price. Changing the model or thinking effort does the same.",
    help_q_yellow_dot: "Why does a session have a yellow dot?",
    help_a_yellow_dot: "It is open in another process, such as the CLI in a terminal; the dot pulses while that one is working. Xade Code asks before opening it, because sending from both places mixes up the conversation.",
    help_q_terminal: "My terminal sessions don't show up.",
    help_a_terminal: "Xade Code imports Claude Code and Codex sessions at startup (Antigravity, OpenCode, Grok and Copilot sessions made outside Xade Code are not imported). Click Refresh sessions at the bottom of the sidebar to import new ones now.",
    help_q_send_while: "Can I send while the agent is working?",
    help_a_send_while: |send, other| format!("Yes. {send} sends the default way (queued until the turn ends, or steering when send_while_running is \"steer\" in settings); {other} does the other one."),
    help_q_computer: "What is Computer Use?",
    help_a_computer: |chord| format!(
        "The button after Auto lets a session see and control other apps, never Xade Code itself, with \
         Claude Code, Codex 0.171 or newer, OpenCode, Copilot or Local AI. Windows and Linux X11 \
         are a preview. Background works behind your windows; OS cursor uses your mouse and keyboard. On macOS, \
         grant Accessibility and Screen Recording to Cua Driver, not Xade Code. Xade Code does not save \
         screenshots or what the tool types, but text read from windows is saved with the chat \
         and the CLI keeps its own full history. Press {chord} to stop it."
    ),
    help_q_auto: "What does Auto do?",
    help_a_auto: |button| format!("It approves the session's tool requests, code changes included, without asking. {button} turns it off again."),
    help_q_shortcuts: "Where are the keyboard shortcuts?",
    help_a_shortcuts: "Press ? anywhere outside a text box. Every shortcut can be changed in the shortcuts block of settings.json.",
    whats_new_title: "What's new in Xade Code",
    whats_new_reset: "Your font and colors were reset to the new defaults. Your previous settings are saved here:",
    whats_new_copy_path: "Copy path",
    whats_new_open_backup: "Open backup",
    release_version: |version| format!("Version {version}"),
    release_date: full_date,
    release_new: "New",
    release_improvements: "Improvements",
    release_fixes: "Bug Fixes",
    status_not_installed: "Not installed",
    status_not_signed_in: "Not signed in",
    status_ok: "OK",
    status_ok_account: |label| format!("OK ({label})"),
    status_checking: "Checking\u{2026}",
    status_not_set_up: "Not set up",
    status_detecting_hardware: "Detecting hardware\u{2026}",
    status_installed: "installed",
    status_not_installed_piece: "not installed",
    status_no_models: "no models",
    status_one_model: "1 model",
    status_n_models: |n| format!("{n} models"),
    status_local_pieces: |opencode, runtime, models| format!("OpenCode {opencode}, llama-server {runtime}, {models}"),
    status_title: "Status",
    status_manage_models: "Models",
    status_retry: "Retry",
    status_update: "Update",
    status_update_all: "Update all",
    status_updating: "Updating\u{2026}",
    status_update_failed: |name, reason| format!("{name} update failed: {reason}"),
    status_local_line: |line| format!("Local: {line}"),
    err_copy: "Copy",
    err_open_issue: "Open GitHub issue",
    err_dismiss: "Dismiss",
    err_more: |n| format!("{n} more"),
    err_generic: "Something went wrong",
    err_open_multi: "Could not open the multi-session",
    err_open_session: "Could not open the session",
    err_switch_provider: "Could not change the provider",
    err_detail_name: "Session",
    err_detail_agent: "Agent",
    err_detail_folder: "Folder",
    err_detail_id: "ID",
    err_open_memory: "Could not open the memory file",
    err_open_instructions: "Could not open the instructions",
    err_open_browser: "Could not open it in the browser",
    err_list_files: "Could not list files",
    err_open_file: "Could not open the file",
    err_restore_window: "Could not reopen window",
    err_save_file: "Could not save the file",
    gave_up_title: "Xade Code cannot draw its window",
    gave_up_body: |logs| format!("The graphics card keeps failing. Restarting the computer usually helps. Your chats are saved. The logs are in {logs}"),
    reopened_title: "Xade Code had to reopen",
    reopened_body: "The graphics card stopped drawing the window. Your chats are saved, but replies that were still running have stopped.",
    reopened_kept: |dir| format!("Files with unsaved changes were copied to {dir}"),
    err_format_file: "Could not format the file",
    err_save_image: |e| format!("Could not save the image: {e}"),
    err_saving_disabled: "Saving is disabled",
    err_saving_disabled_body: |reason| format!("{reason}. New messages and sessions are no longer saved; restart Xade Code to recover."),
    err_read: |what| format!("Could not read {what}"),
    err_read_usage: "usage limits",
    err_read_sessions: "sessions",
    err_read_workspaces: "workspaces",
    err_read_last_provider: "last provider",
    err_read_last_team: "teams last used",
    err_add_folder: "Could not add the folder",
    err_close_workspace: "Could not close the workspace",
    warn_select_workspace: "Select a workspace in the sidebar first.",
    warn_no_provider: "No provider is available.",
    warn_focus_window: "Focus a window to search in it.",
    warn_save_before_reveal: "Save this file before revealing it in the sidebar.",
    warn_not_in_workspace: "This file is not inside an open workspace.",
    warn_drop_files: "Drop files on a session window to mention them.",
    warn_drop_folder: "Please select a file — folders cannot be opened in the editor.",
    local_check_bad_cwd: |path| format!("Working folder not found: {path}"),
    local_check_start_failed: |name, error| format!("Could not start {name}: {error}"),
    local_check_exit_cannot_run: |name, code| format!("Could not run {name} (exit code {code})"),
    local_check_exit_detail: |name, detail| format!("Could not run {name}: {detail}"),
    local_check_no_verdict: |name| {
        format!("{name} finished without a clear pass or fail result")
    },
    warn_local_checking: "Local is still checking; try again in a moment.",
    warn_local_needs_folder: "Open a folder first to start a Local chat.",
    provider_fallback: "Provider",
    provider_unavailable: |name, err| format!("{name} is not available: {err}"),
    loading: "Loading\u{2026}",
    loading_saving: "Saving workspaces\u{2026}",
    loading_theme: "Applying theme\u{2026}",
    settings_restored: "Settings restored to defaults (old file kept as settings.json.bak)",
    backup_export_title: "Export Xade Code backup",
    backup_import_title: "Import Xade Code backup",
    backup_filter: "Xade Code backup",
    backup_check_stopped: |e| format!("The check stopped unexpectedly: {e}"),
    backup_saved: |path, sessions, multi| format!("Backup saved to {path} ({sessions} sessions, {multi} multi-sessions)"),
    backup_export_failed: "Export failed",
    backup_import_failed: "Import failed",
    backup_imported: |sessions, multi, skipped| format!("Backup imported: {sessions} sessions and {multi} multi-sessions added, {skipped} skipped as already here"),
    backup_imported_partial: "Backup imported, but some files were not written",
    theme_not_saved: |e| format!("Theme not saved: {e}"),
    font_size_not_saved: |e| format!("Text size not saved: {e}"),
    review_modal_title: |name| format!("Review diff with {name}"),
    review_modal_model: "Model",
    review_modal_effort: "Thinking effort",
    review_modal_start: "Start review",
    review_modal_scope_session: |n| {
        if n == 1 {
            "Scope: 1 file from this session".to_string()
        } else {
            format!("Scope: {n} files from this session")
        }
    },
    review_modal_scope_all: "Scope: all uncommitted changes",
    review_modal_all: "Review all uncommitted changes",
    review_modal_repo: |name, branch, parent| {
        let mut line = format!("Repository: {name}");
        if let Some(p) = parent {
            line.push_str(&format!(" (submodule of {p})"));
        }
        if let Some(b) = branch {
            line.push_str(&format!(" · {b}"));
        }
        line
    },
    archive_worktrees_kept: |list| format!("Archived. Kept worktrees: {list}"),
};

/// `Sunday, December 20th, 2026`.
fn full_date(date: chrono::NaiveDate) -> String {
    use chrono::Datelike as _;
    let day = date.day();
    let ordinal = match (day % 10, day % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{} {day}{ordinal}, {}", date.format("%A, %B"), date.year())
}
