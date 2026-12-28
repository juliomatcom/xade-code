//! The words of files, editor, find, diff and git (`workspace/`), with their English.

/// One field per text: `&'static str` when fixed, `fn` when built from values.
pub struct Strings {
    /// Accepts a code change under review.
    pub diff_accept: &'static str,
    /// Accepts a code change and turns auto mode on.
    pub diff_accept_auto: &'static str,
    /// Rejects a code change under review.
    pub diff_cancel: &'static str,
    /// Closes the diff or git changes window.
    pub diff_close: &'static str,
    /// Separator of one edit among several (index from 1, total).
    pub diff_edit_of: fn(usize, usize) -> String,
    /// Separator of one hunk among several (index from 1, total).
    pub diff_hunk_of: fn(usize, usize) -> String,
    /// Opens a file in Xade Code's editor.
    pub diff_open_in_xade: &'static str,
    /// Title of the diff review window (relative path).
    pub diff_review_title: fn(&str) -> String,
    /// A diff that is too large to show.
    pub diff_too_large: &'static str,
    /// Separator replacing unchanged lines (count).
    pub diff_unchanged: fn(usize) -> String,
    /// Replaces a git conflict block with both sides, current first.
    pub editor_accept_both: &'static str,
    /// Replaces a git conflict block with its current (HEAD) side.
    pub editor_accept_current: &'static str,
    /// Replaces a git conflict block with its incoming side.
    pub editor_accept_incoming: &'static str,
    /// Keeps an editor open when asked to save.
    pub editor_cancel: &'static str,
    /// A file could not be opened (name, error).
    pub editor_cannot_open: fn(&str, &str) -> String,
    /// Bar warning that the open file changed on disk.
    pub editor_changed_on_disk: &'static str,
    /// Hover text of the close button of an editor.
    pub editor_close_file: &'static str,
    /// Header count of git conflict blocks in the file (count).
    pub editor_conflicts: fn(usize) -> String,
    /// Closes an editor discarding its changes.
    pub editor_dont_save: &'static str,
    /// Reformats a Markdown file in the editor.
    pub editor_format: &'static str,
    /// Keeps the editor's text over the file changed on disk.
    pub editor_keep_mine: &'static str,
    /// Overlay while a file loads.
    pub editor_loading_file: &'static str,
    /// Overlay while the Markdown preview loads.
    pub editor_loading_preview: &'static str,
    /// Reload of an editor that has no file.
    pub editor_no_file_to_reload: &'static str,
    /// Toggle showing a Markdown file rendered.
    pub editor_preview: &'static str,
    /// Reloads the file changed on disk.
    pub editor_reload: &'static str,
    /// Menu entry revealing the file in the sidebar tree.
    pub editor_reveal_in_sidebar: &'static str,
    /// Saves the editor's file.
    pub editor_save: &'static str,
    /// Title asking to save before closing (file name).
    pub editor_save_changes_title: fn(&str) -> String,
    /// Hover text of a menu entry that needs a saved file.
    pub editor_save_first: &'static str,
    /// A file is larger than the limit (name, MB).
    pub editor_too_large: fn(&str, u64) -> String,
    /// Warns that closing loses the unsaved changes.
    pub editor_unsaved_hint: &'static str,
    /// Hint of the find-in-window input.
    pub find_hint: &'static str,
    /// Find-in-window without matches.
    pub find_no_results: &'static str,
    /// Find-in-window with no window to search.
    pub find_no_window: &'static str,
    /// The base version of a file could not be read.
    pub git_base_failed: &'static str,
    /// The base version of a file could not be read (error).
    pub git_base_failed_why: fn(&str) -> String,
    /// Reading the base version of a file timed out.
    pub git_base_timed_out: &'static str,
    /// A file that cannot be diffed as text.
    pub git_diff_binary: &'static str,
    /// The diff task was cancelled.
    pub git_diff_cancelled: &'static str,
    /// Git changes while loading.
    pub git_loading: &'static str,
    /// Git changes when git is not installed.
    pub git_missing_hint: &'static str,
    /// Hover text of the missing git hint (download address).
    pub git_missing_tip: fn(&str) -> String,
    /// A path that is a submodule or nested repository.
    pub git_nested_repo: &'static str,
    /// Git changes without changes.
    pub git_no_changes: &'static str,
    /// A changed file whose content does not differ.
    pub git_no_diff: &'static str,
    /// Git changes in a folder that is not a repository.
    pub git_not_a_repo: &'static str,
    /// Reloads the git changes.
    pub git_refresh: &'static str,
    /// Badge of a file with unpushed and uncommitted changes.
    pub git_scope_both: &'static str,
    /// Badge of a file with uncommitted changes.
    pub git_scope_uncommitted: &'static str,
    /// Badge of a file with unpushed commits.
    pub git_scope_unpushed: &'static str,
    /// Heading of the uncommitted files (count).
    pub git_section_uncommitted: fn(usize) -> String,
    /// Heading of the unpushed commits' files (count).
    pub git_section_unpushed: fn(usize) -> String,
    /// Git changes detail with no file selected.
    pub git_select_file: &'static str,
    /// `git status` failed without saying why.
    pub git_status_failed: &'static str,
    /// Count of changed files.
    pub git_summary: fn(usize) -> String,
    /// Count of changed files against an upstream (count, label).
    pub git_summary_vs: fn(usize, &str) -> String,
    /// A git command timed out.
    pub git_timed_out: &'static str,
    /// Title of the git changes window (folder name).
    pub git_title: fn(&str) -> String,
    /// Label of the changes against the upstream branch (its name).
    pub git_vs_upstream: fn(&str) -> String,
    /// File tree dialogs and failures (New, Rename, Delete to the Trash, Copy, Paste).
    pub file_bad_name: &'static str,
    pub file_copy_failed: &'static str,
    pub file_create_button: &'static str,
    pub file_create_failed: &'static str,
    pub file_delete_body: &'static str,
    pub file_delete_button: &'static str,
    pub file_delete_failed: &'static str,
    pub file_delete_title: fn(&str) -> String,
    pub file_exists: &'static str,
    pub file_into_itself: &'static str,
    /// Title of the New file dialog (the folder's name).
    pub file_new_title: fn(&str) -> String,
    pub file_no_session: &'static str,
    pub file_nothing_to_paste: &'static str,
    pub file_paste_failed: &'static str,
    pub file_rename_button: &'static str,
    pub file_rename_failed: &'static str,
    pub file_rename_title: fn(&str) -> String,
    /// Title of the New folder dialog (the parent folder's name).
    pub folder_new_title: fn(&str) -> String,
    /// Copies the full path of a file or folder.
    pub path_copy_full: &'static str,
    /// Copies the path relative to the workspace.
    pub path_copy_relative: &'static str,
    /// Shows a file or folder in the system file manager.
    pub path_view_in_explorer: &'static str,
    /// File tree menu items.
    pub tree_attach: &'static str,
    pub tree_copy: &'static str,
    pub tree_cut: &'static str,
    pub tree_delete: &'static str,
    pub tree_new_file: &'static str,
    pub tree_new_folder: &'static str,
    pub tree_paste: &'static str,
    pub tree_rename: &'static str,
    /// Opens the git changes of a folder.
    pub tree_git_changes: &'static str,
    /// Opens a terminal in a folder.
    pub tree_open_terminal: &'static str,
    /// Note of a listing cut short (entries left out).
    pub tree_more: fn(usize) -> String,
    /// Shown while the session of a window opens.
    pub workspace_opening_session: &'static str,
    /// Terminal window: its title until the shell is known, close tooltip, states and menu.
    pub term_title: &'static str,
    pub term_close: &'static str,
    pub term_starting: &'static str,
    pub term_killed: &'static str,
    /// Followed by the reason.
    pub term_err_spawn: &'static str,
    pub term_copy: &'static str,
    pub term_paste: &'static str,
    pub term_clear: &'static str,
    /// Title of the error when a file cannot be reloaded.
    pub workspace_reload_failed: &'static str,
}

pub const EN: Strings = Strings {
    diff_accept: "Accept",
    diff_accept_auto: "Accept & Enable Auto",
    diff_cancel: "Cancel",
    diff_close: "Close",
    diff_edit_of: |i, total| format!("Edit {i} of {total}"),
    diff_hunk_of: |i, total| format!("Hunk {i} of {total}"),
    diff_open_in_xade: "Open in Xade Code",
    diff_review_title: |path| format!("Review File Changes: {path}"),
    diff_too_large: "File too large to diff",
    diff_unchanged: |n| format!("{n} unchanged lines"),
    editor_accept_both: "Accept both",
    editor_accept_current: "Accept current",
    editor_accept_incoming: "Accept incoming",
    editor_cancel: "Cancel",
    editor_cannot_open: |name, e| format!("Cannot open {name}: {e}"),
    editor_changed_on_disk: "Changed on disk",
    editor_close_file: "Close file",
    editor_conflicts: |n| format!("{n} {}", if n == 1 { "conflict" } else { "conflicts" }),
    editor_dont_save: "Don't Save",
    editor_format: "Format",
    editor_keep_mine: "Keep mine",
    editor_loading_file: "Loading file\u{2026}",
    editor_loading_preview: "Loading preview\u{2026}",
    editor_no_file_to_reload: "no file to reload",
    editor_preview: "Preview",
    editor_reload: "Reload",
    editor_reveal_in_sidebar: "Reveal in sidebar",
    editor_save: "Save",
    editor_save_changes_title: |name| format!("Save changes to {name}?"),
    editor_save_first: "Save this file first",
    editor_too_large: |name, mb| format!("{name} is larger than {mb} MB"),
    editor_unsaved_hint: "Your changes are lost if you don't save them.",
    find_hint: "Find in window",
    find_no_results: "No results",
    find_no_window: "No window",
    git_base_failed: "Could not read base version",
    git_base_failed_why: |e| format!("Could not read base version: {e}"),
    git_base_timed_out: "Timed out reading base version",
    git_diff_binary: "Binary, unreadable or too large to diff",
    git_diff_cancelled: "Diff task cancelled",
    git_loading: "Loading\u{2026}",
    git_missing_hint: "Git is not installed \u{2014} install it to see changes",
    git_missing_tip: |url| {
        format!("Xade Code uses git for branch and change info. Install it, then restart Xade Code ({url}).")
    },
    git_nested_repo: "Submodule or nested repository",
    git_no_changes: "No local changes",
    git_no_diff: "No content differences",
    git_not_a_repo: "Not a git repository",
    git_refresh: "Refresh",
    git_scope_both: "Unpushed + uncommitted",
    git_scope_uncommitted: "Uncommitted",
    git_scope_unpushed: "Unpushed",
    git_section_uncommitted: |n| format!("UNCOMMITTED ({n})"),
    git_section_unpushed: |n| format!("UNPUSHED COMMITS ({n})"),
    git_select_file: "Select a file",
    git_status_failed: "git status failed",
    git_summary: |n| format!("{n} {}", if n == 1 { "file" } else { "files" }),
    git_summary_vs: |n, label| {
        format!(
            "{n} {} \u{b7} {label}",
            if n == 1 { "file" } else { "files" }
        )
    },
    git_timed_out: "git command timed out",
    git_title: |name| format!("Git changes: {name}"),
    git_vs_upstream: |upstream| format!("vs {upstream}"),
    file_bad_name: "That is not a valid file name",
    file_copy_failed: "Could not copy the file",
    file_create_button: "Create",
    file_create_failed: "Could not create",
    file_delete_body: "It moves to the Trash, so you can restore it.",
    file_delete_button: "Move to Trash",
    file_delete_failed: "Could not delete",
    file_delete_title: |name| format!("Delete {name}?"),
    file_exists: "Something with that name already exists",
    file_into_itself: "A folder cannot be pasted into itself",
    file_new_title: |dir| format!("New file in {dir}"),
    file_no_session: "Open a session first, then attach",
    file_nothing_to_paste: "Nothing to paste: copy a file first",
    file_paste_failed: "Could not paste",
    file_rename_button: "Rename",
    file_rename_failed: "Could not rename",
    file_rename_title: |name| format!("Rename {name}"),
    folder_new_title: |dir| format!("New folder in {dir}"),
    path_copy_full: "Copy full path",
    path_copy_relative: "Copy relative path",
    path_view_in_explorer: "View in explorer",
    tree_attach: "Attach to current session",
    tree_copy: "Copy",
    tree_cut: "Cut",
    tree_delete: "Delete",
    tree_new_file: "New file",
    tree_new_folder: "New folder",
    tree_paste: "Paste",
    tree_rename: "Rename",
    tree_git_changes: "Git changes",
    tree_open_terminal: "Open in terminal",
    tree_more: |n| format!("\u{2026} {n} more"),
    term_title: "Terminal",
    term_close: "Close terminal",
    term_starting: "Starting shell\u{2026}",
    term_killed: "The shell was killed",
    term_err_spawn: "The shell did not start",
    term_copy: "Copy",
    term_paste: "Paste",
    term_clear: "Clear",
    workspace_opening_session: "Opening session\u{2026}",
    workspace_reload_failed: "Could not reload the file",
};
