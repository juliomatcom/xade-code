//! The words of local models, teams, memory and running sessions (`agents/`), with their English.

/// One field per text: `&'static str` when fixed, `fn` when built from values.
pub struct Strings {
    /// Teams dialog title.
    pub teams_title: &'static str,
    /// Button that stays on the unsaved team.
    pub teams_keep_editing: &'static str,
    /// Button that drops unsaved team edits.
    pub teams_discard: &'static str,
    /// Warning beside the leave buttons.
    pub teams_unsaved: &'static str,
    /// Empty teams list.
    pub teams_list_empty: &'static str,
    /// List row of a team not yet saved.
    pub teams_new_unsaved: &'static str,
    /// Button that starts a new team.
    pub teams_new: &'static str,
    /// Button that copies the picked team.
    pub teams_copy: &'static str,
    /// Tooltip of the copy button.
    pub teams_copy_hint: &'static str,
    /// Button that deletes the picked team.
    pub teams_delete: &'static str,
    /// Detail pane text when no team is picked.
    pub teams_intro: &'static str,
    /// Accessible name of the team name field.
    pub teams_rename_field: &'static str,
    /// Heading of a team not yet saved.
    pub teams_new_heading: &'static str,
    /// Members tab.
    pub teams_tab_members: &'static str,
    /// Instructions tab.
    pub teams_tab_instructions: &'static str,
    /// Memory tab.
    pub teams_tab_memory: &'static str,
    /// Hint of the new team name field.
    pub teams_name_hint: &'static str,
    /// Accessible name of the new team name field.
    pub teams_name_field: &'static str,
    /// Note under a member whose model is not available.
    pub teams_member_unavailable: &'static str,
    /// Button that adds a member.
    pub teams_add_model: &'static str,
    /// Save button of the teams tabs.
    pub teams_save: &'static str,
    /// Checkbox: each Builder works in its own git worktree.
    pub teams_builders_worktrees: &'static str,
    /// Muted note under that checkbox when it is on.
    pub teams_builders_worktrees_note: &'static str,
    /// Tooltip when the checkbox is disabled for lack of a Builder.
    pub teams_builders_worktrees_no_builder: &'static str,
    /// Accessible name of a roster row's lead toggle, with the row's handle.
    pub teams_member_lead: fn(&str) -> String,
    /// Tooltip of a roster row's lead toggle.
    pub teams_member_lead_tip: &'static str,
    /// Column header: member role.
    pub teams_role_col: &'static str,
    /// Accessible name of a roster row's role menu, with the row's handle.
    pub teams_role_field: fn(&str) -> String,
    /// Role menu entry that clears a member's role.
    pub teams_role_none: &'static str,
    /// Role menu text field for a role not in the built-in list.
    pub teams_role_other: &'static str,
    /// Built-in role name: Lead.
    pub teams_role_lead: &'static str,
    /// Built-in role name: Planner.
    pub teams_role_planner: &'static str,
    /// Built-in role name: Builder.
    pub teams_role_builder: &'static str,
    /// Built-in role name: Reviewer.
    pub teams_role_reviewer: &'static str,
    /// Built-in role name: Researcher.
    pub teams_role_researcher: &'static str,
    /// Muted hint under the members list when roles exist but none is Lead.
    pub teams_no_lead_hint: &'static str,
    /// Team style name: Lead directs.
    pub teams_style_lead_directs: &'static str,
    /// Team style name: Plan together first.
    pub teams_style_plan_first: &'static str,
    /// Team style name: Open discussion.
    pub teams_style_open_discussion: &'static str,
    /// One-line meaning of Lead directs.
    pub teams_style_lead_directs_hint: &'static str,
    /// One-line meaning of Plan together first.
    pub teams_style_plan_first_hint: &'static str,
    /// One-line meaning of Open discussion.
    pub teams_style_open_discussion_hint: &'static str,
    /// Hint when a saved style needs a Lead and the team has none.
    pub teams_style_needs_lead: &'static str,
    /// Template name: Lead + Builder.
    pub teams_template_lead_builder: &'static str,
    /// Template name: Lead + Reviewer + Builder.
    pub teams_template_lead_reviewer_builder: &'static str,
    /// Template name: Parallel Builders.
    pub teams_template_parallel_builders: &'static str,
    /// Template name: Brainstorm.
    pub teams_template_brainstorm: &'static str,
    /// Template name: Blank.
    pub teams_template_blank: &'static str,
    /// One-line description of the Lead + Builder template.
    pub teams_template_lead_builder_hint: &'static str,
    /// One-line description of the Lead + Reviewer + Builder template.
    pub teams_template_lead_reviewer_builder_hint: &'static str,
    /// One-line description of the Parallel Builders template.
    pub teams_template_parallel_builders_hint: &'static str,
    /// One-line description of the Brainstorm template.
    pub teams_template_brainstorm_hint: &'static str,
    /// One-line description of the Blank template.
    pub teams_template_blank_hint: &'static str,
    /// Grouped flow chip label, with the role and how many it stands for.
    pub teams_role_group: fn(&str, usize) -> String,
    /// Accessible name of a roster row's duplicate button, with the row's handle.
    pub teams_duplicate: fn(&str) -> String,
    /// Button that retries loading the team.
    pub teams_retry: &'static str,
    /// Shown while the team files load.
    pub teams_loading: &'static str,
    /// Warning when instructions.md changed on disk.
    pub teams_instructions_conflict: &'static str,
    /// Button that reloads the file after a conflict.
    pub teams_reload: &'static str,
    /// Tooltip of the reload button.
    pub teams_reload_hint: &'static str,
    /// Button that overwrites the file after a conflict.
    pub teams_overwrite: &'static str,
    /// Tooltip of the overwrite button.
    pub teams_overwrite_hint: &'static str,
    /// Hint of the empty team instructions editor.
    pub teams_instructions_hint: &'static str,
    /// Accessible name of the team instructions editor.
    pub teams_instructions_field: &'static str,
    /// The chip of the part of the instructions every member reads.
    pub teams_instructions_everyone: &'static str,
    /// Hint of the empty block of one member, with its handle.
    pub teams_instructions_member_hint: fn(&str) -> String,
    /// A block whose handle no member has: its chip's tip and its empty editor's hint.
    pub teams_instructions_orphan: &'static str,
    /// Toggle showing what the team is told to its members and models.
    pub teams_preview_toggle: &'static str,
    /// Muted note under the preview.
    pub teams_preview_note: &'static str,
    /// Preview shown while the team has no roles or instructions.
    pub teams_preview_empty: &'static str,
    /// Warning line listing handles not in the team (joined list).
    pub teams_unknown_handles: fn(&str) -> String,
    /// One unknown handle, with a close match when there is one.
    pub teams_unknown_handle: fn(&str, Option<&str>) -> String,
    /// Button that opens the file in the editor.
    pub teams_open_editor: &'static str,
    /// Tooltip of the disabled open button.
    pub teams_save_first: &'static str,
    /// Starts a session of the selected team, and its tip with the workspace it starts in.
    pub teams_start: &'static str,
    pub teams_start_tip: fn(&str) -> String,
    /// Note beside the instructions buttons.
    pub teams_instructions_note: &'static str,
    pub teams_instructions_override_note: &'static str,
    /// Warning when the team memory changed on disk.
    pub teams_memory_conflict: &'static str,
    /// Memory size line when over the cap (used and cap in KB).
    pub teams_memory_over: fn(f32, f32) -> String,
    /// Memory size line within the cap (used and cap in KB).
    pub teams_memory_status: fn(f32, f32) -> String,
    /// Hint of the empty team memory editor.
    pub teams_memory_hint: &'static str,
    /// Accessible name of the team memory editor.
    pub teams_memory_field: &'static str,
    /// Note beside the memory buttons.
    pub teams_memory_note: &'static str,
    /// Warning when a team cannot start for lack of a provider.
    pub teams_no_provider: &'static str,
    /// Line for a memory change that was undone.
    pub memory_undone: &'static str,
    /// Line for a dismissed memory proposal.
    pub memory_dismissed: &'static str,
    /// A memory line: a state, then the memory key.
    pub memory_with_key: fn(&str, &str) -> String,
    /// Title of a proposal to forget a note (the scope).
    pub memory_forget_question: fn(&str) -> String,
    /// Title of a proposal to save a note (the scope).
    pub memory_save_question: fn(&str) -> String,
    /// Badge of a memory proposal.
    pub memory_badge_proposal: &'static str,
    /// Badge of a memory card or notice.
    pub memory_badge: &'static str,
    /// Title when memory was proposed for a team that is not saved.
    pub memory_not_saved_team: &'static str,
    /// State of a note that was forgotten.
    pub memory_forgotten: &'static str,
    /// State of a note that was saved.
    pub memory_remembered: &'static str,
    /// State of a note that changed after the proposal.
    pub memory_changed_since: &'static str,
    /// Scope name on a memory card (the scope).
    pub memory_scope_label: fn(&str) -> String,
    /// Line with the note a proposal replaces.
    pub memory_replaces: fn(&str) -> String,
    /// Line with the note as it is now.
    pub memory_now: fn(&str) -> String,
    /// Button that accepts forgetting a note.
    pub memory_forget: &'static str,
    /// Button that accepts saving a note.
    pub memory_save: &'static str,
    /// Button that dismisses a memory proposal.
    pub memory_dismiss: &'static str,
    /// Button that undoes a memory change.
    pub memory_undo: &'static str,
    /// Button that opens the memory file.
    pub memory_open: &'static str,
    /// Button that saves the multi-session team.
    pub memory_save_team: &'static str,
    /// Notice when a note to forget does not exist (scope, key).
    pub memory_missing: fn(&str, &str) -> String,
    /// Cache label once the prompt cache is gone.
    pub cache_expired: &'static str,
    /// Cache label with minutes left.
    pub cache_fresh: fn(i64) -> String,
    /// Running-elsewhere state: working.
    pub running_busy: &'static str,
    /// Running-elsewhere state: waiting.
    pub running_idle: &'static str,
    /// Tooltip of the running-elsewhere dot (location, state).
    pub running_tooltip: fn(&str, &str) -> String,
    /// Title of the confirm dialog for a session that runs elsewhere.
    pub running_confirm_title: &'static str,
    /// Body of that dialog (where it runs).
    pub running_confirm_body: fn(&str) -> String,
    /// Button that opens the session anyway.
    pub running_open_anyway: &'static str,
    /// Button that cancels opening it.
    pub running_cancel: &'static str,
    /// Error when a repo has no build of the quantization (repo, quant).
    pub local_variant_not_found: fn(&str, &str) -> String,
    /// Install stage: OpenCode.
    pub local_installing_opencode: &'static str,
    /// Install stage: llama-server.
    pub local_installing_runtime: &'static str,
    /// Install stage: resolving a repo (short name).
    pub local_resolving: fn(&str) -> String,
    /// Install stage: downloading a model (short name, variant).
    pub local_downloading: fn(&str, &str) -> String,
    /// Install stage before any work.
    pub local_starting: &'static str,
    /// Fetch failure when a repo has no GGUF models (owner, repo).
    pub local_no_gguf: fn(&str, &str) -> String,
    /// Local Models dialog title.
    pub local_title: &'static str,
    /// Shown when Local AI cannot run.
    pub local_unavailable: &'static str,
    /// Shown while hardware is detected.
    pub local_detecting_hardware: &'static str,
    /// Installed tab with nothing installed.
    pub local_tab_installed: &'static str,
    /// Installed tab with a count.
    pub local_tab_installed_count: fn(usize) -> String,
    /// Browse tab.
    pub local_tab_browse: &'static str,
    /// Attribution under the dialog (the runtimes' names).
    pub local_powered_by: fn(&str) -> String,
    /// Button that dismisses an error.
    pub local_dismiss: &'static str,
    /// Cancel button (download, delete confirm).
    pub local_cancel: &'static str,
    /// Download detail for a multi-file model (file, files, bytes line).
    pub local_file_progress: fn(usize, usize, &str) -> String,
    /// Shown while the previous download stops.
    pub local_stopping: &'static str,
    /// Fit pill: runs well.
    pub local_fit_compatible: &'static str,
    /// Fit pill: runs slower.
    pub local_fit_slower: &'static str,
    /// Fit pill: does not fit.
    pub local_fit_too_large: &'static str,
    /// Link to the model page.
    pub local_docs: &'static str,
    /// Pill of an installed model.
    pub local_ready: &'static str,
    /// Install button.
    pub local_install: &'static str,
    /// Pill of the best variant.
    pub local_recommended: &'static str,
    /// Heading of the curated list.
    pub local_recommended_title: &'static str,
    /// Shown while the fit is computed.
    pub local_checking_fit: &'static str,
    /// Shown when no curated model fits.
    pub local_none_fit: &'static str,
    /// Checkbox that shows models too large.
    pub local_show_too_large: &'static str,
    /// Heading of the HuggingFace box.
    pub local_hf_title: &'static str,
    /// Hint of the HuggingFace input.
    pub local_hf_hint: &'static str,
    /// Button that fetches a HuggingFace repo.
    pub local_fetch: &'static str,
    /// Shown while a repo is fetched.
    pub local_fetching: &'static str,
    /// Variant size line for a multi-file build (size, files).
    pub local_variant_files: fn(&str, usize) -> String,
    /// Installed tab when empty.
    pub local_nothing_installed: &'static str,
    /// Button that confirms a delete.
    pub local_confirm: &'static str,
    /// Button that starts a delete.
    pub local_delete: &'static str,
    /// Button that starts a chat with the model.
    pub local_new_chat: &'static str,
    /// Composer pill while Computer Use is off for the session.
    pub computer_pill_off: &'static str,
    /// Composer pill while Computer Use is on.
    pub computer_pill_on: &'static str,
    /// Tooltip of that pill.
    pub computer_pill_tip: &'static str,
    /// Computer Use dialog title.
    pub computer_title: &'static str,
    /// What the feature does.
    pub computer_intro: &'static str,
    /// When Computer Use is the right vs. wrong tool.
    pub computer_when_to_use: &'static str,
    /// What is and is not kept.
    pub computer_privacy: &'static str,
    /// Model security profile row in the Computer Use dialog.
    pub computer_safety_label: &'static str,
    pub computer_safety_good: &'static str,
    pub computer_safety_good_hint: &'static str,
    pub computer_safety_medium: &'static str,
    pub computer_safety_medium_hint: &'static str,
    pub computer_safety_low: &'static str,
    pub computer_safety_low_hint: &'static str,
    /// The emergency stop shortcut.
    pub computer_stop_hint: fn(&str) -> String,
    /// While the driver and permissions are checked.
    pub computer_checking: &'static str,
    /// Linux Wayland sessions.
    pub computer_wayland: &'static str,
    /// Driver version and size before downloading it.
    pub computer_driver_missing: fn(&str, u32) -> String,
    pub computer_download: &'static str,
    pub computer_cancel_download: &'static str,
    /// The installed driver's version.
    pub computer_ready: fn(&str) -> String,
    /// Above the macOS permission states.
    pub computer_permissions: &'static str,
    pub computer_accessibility: &'static str,
    pub computer_screen_recording: &'static str,
    pub computer_granted: &'static str,
    pub computer_not_granted: &'static str,
    pub computer_open_settings: &'static str,
    pub computer_recheck: &'static str,
    /// Heading of the two control modes.
    pub computer_mode: &'static str,
    pub computer_background: &'static str,
    pub computer_background_hint: &'static str,
    pub computer_foreground: &'static str,
    pub computer_foreground_hint: &'static str,
    /// The same, where touching the mouse is not detected (Windows, Linux).
    pub computer_foreground_hint_other: &'static str,
    /// Heading above the screenshots option.
    pub computer_vision_heading: &'static str,
    pub computer_screenshots: &'static str,
    pub computer_screenshots_hint: &'static str,
    /// What the session's Auto mode means for actions.
    pub computer_auto_on: &'static str,
    pub computer_auto_off: &'static str,
    pub computer_enable: &'static str,
    /// The enable button while the driver starts.
    pub computer_enabling: &'static str,
    pub computer_disable: &'static str,
    pub computer_cancel: &'static str,
    /// Link to the Computer Use docs on GitHub.
    pub computer_docs: &'static str,
    /// Status bar warning when the stop shortcut is taken.
    pub computer_hotkey_failed: fn(&str) -> String,
    /// The Stop strip: session title, app, and mode.
    pub computer_strip: fn(&str, &str, &str) -> String,
    pub computer_strip_background: &'static str,
    pub computer_strip_foreground: &'static str,
    /// In the strip before an app is chosen.
    pub computer_strip_no_app: &'static str,
    /// In the strip for a session with no title yet.
    pub computer_untitled: &'static str,
    /// The strip's button, with the shortcut.
    pub computer_stop: fn(&str) -> String,
}

pub const EN: Strings = Strings {
    teams_title: "Teams",
    teams_keep_editing: "Keep editing",
    teams_discard: "Discard",
    teams_unsaved: "Unsaved changes.",
    teams_list_empty: "No saved teams yet.",
    teams_new_unsaved: "New team (unsaved)",
    teams_new: "New",
    teams_copy: "Copy",
    teams_copy_hint: "A new team with the same members, instructions and memory",
    teams_delete: "Delete",
    teams_intro: "A team keeps its models, your instructions and its own memory, to reuse in any workspace.",
    teams_rename_field: "Rename team",
    teams_new_heading: "New team",
    teams_tab_members: "Members",
    teams_tab_instructions: "Instructions",
    teams_tab_memory: "Memory",
    teams_name_hint: "What to call this team",
    teams_name_field: "New team name",
    teams_member_unavailable: "Not available here: it is kept as saved until you replace it.",
    teams_add_model: "Add model",
    teams_save: "Save",
    teams_builders_worktrees: "Builders use their own copy (git worktree)",
    teams_builders_worktrees_note: "They can't overwrite each other. Ignored files such as .env and node_modules are not copied.",
    teams_builders_worktrees_no_builder: "Add a member with the Builder role to use worktrees.",
    teams_member_lead: |handle| format!("Team lead @{handle}"),
    teams_member_lead_tip: "Team lead: new prompts open on this member's To: pill. Click again to clear.",
    teams_role_col: "Role",
    teams_role_field: |handle| format!("Role of @{handle}"),
    teams_role_none: "No role",
    teams_role_other: "Other role",
    teams_role_lead: "Lead",
    teams_role_planner: "Planner",
    teams_role_builder: "Builder",
    teams_role_reviewer: "Reviewer",
    teams_role_researcher: "Researcher",
    teams_no_lead_hint: "Tip: give one member the Lead role so teammates report to it.",
    teams_style_lead_directs: "Lead directs",
    teams_style_plan_first: "Plan together first",
    teams_style_open_discussion: "Open discussion",
    teams_style_lead_directs_hint: "The Lead hands out the work; everyone reports to it.",
    teams_style_plan_first_hint: "Lead, Planner and Reviewer agree on a plan before Builders start.",
    teams_style_open_discussion_hint: "Everyone can talk to everyone.",
    teams_style_needs_lead: "Needs a Lead. Until then everyone can message everyone.",
    teams_template_lead_builder: "Lead + Builder",
    teams_template_lead_reviewer_builder: "Lead + Reviewer + Builder",
    teams_template_parallel_builders: "Parallel Builders",
    teams_template_brainstorm: "Brainstorm",
    teams_template_blank: "Blank",
    teams_template_lead_builder_hint: "A Lead plans and hands work to one Builder.",
    teams_template_lead_reviewer_builder_hint: "Plan together first, then one Builder implements.",
    teams_template_parallel_builders_hint: "One Lead hands work to two Builders.",
    teams_template_brainstorm_hint: "Everyone shares ideas with no Lead.",
    teams_template_blank_hint: "Start from scratch with two models.",
    teams_role_group: |role, n| format!("{role} \u{00d7}{n}"),
    teams_duplicate: |handle| format!("Duplicate @{handle}"),
    teams_retry: "Retry",
    teams_loading: "Loading the team",
    teams_instructions_conflict: "instructions.md changed since it was opened here.",
    teams_reload: "Reload",
    teams_reload_hint: "Drop what is typed here and show the file",
    teams_overwrite: "Overwrite",
    teams_overwrite_hint: "Replace the file with what is typed here",
    teams_instructions_hint: "Who does what, who leads, how to work together.\nFor example: @opus-1 leads and reviews; @sonnet-1 implements.",
    teams_instructions_field: "Team instructions",
    teams_instructions_everyone: "Everyone",
    teams_instructions_member_hint: |handle| {
        format!("Only @{handle} reads this, after the part for everyone.")
    },
    teams_instructions_orphan: "No member has this handle, so nobody reads this part. Name a member after it, or clear it.",
    teams_preview_toggle: "What the team is told",
    teams_preview_note: "New chats use this. Xade Code also adds its own team rules.",
    teams_preview_empty: "Nothing yet: add roles or instructions.",
    teams_unknown_handles: |list| format!("Not in this team: {list}"),
    teams_unknown_handle: |handle, close| match close {
        Some(close) => format!("@{handle} (did you mean @{close}?)"),
        None => format!("@{handle}"),
    },
    teams_open_editor: "Open in editor",
    teams_save_first: "Save first",
    teams_start: "Start a session",
    teams_start_tip: |workspace| format!("Start this team now in {workspace}"),
    teams_instructions_note: "Sent at the top of each member's first prompt: new sessions only.",
    teams_instructions_override_note:
        "Instructions you add here override the template's role and style rules; broadcast and system rules always stay.",
    teams_memory_conflict: "Team memory changed since it was opened here.",
    teams_memory_over: |used, cap| format!("{used:.1} / {cap:.0} KB \u{b7} over the 4 KB cap — text past 4 KB is truncated on turn 1"),
    teams_memory_status: |used, cap| {
        format!("{used:.1} / {cap:.0} KB \u{b7} sent on each new team session's first prompt; keep concise and skip secrets")
    },
    teams_memory_hint: "Shared notes this team remembers across sessions (plain markdown).\nFor example: how to run tests, staging access steps, or recurring conventions.",
    teams_memory_field: "Team memory",
    teams_memory_note: "Models can also propose additions here.",
    teams_no_provider: "No provider is available.",
    memory_undone: "Memory change undone",
    memory_dismissed: "Memory proposal dismissed",
    memory_with_key: |what, key| format!("{what} \u{b7} {key}"),
    memory_forget_question: |scope| format!("Forget from {scope} memory?"),
    memory_save_question: |scope| format!("Save to {scope} memory?"),
    memory_badge_proposal: "MEMORY PROPOSAL",
    memory_badge: "MEMORY",
    memory_not_saved_team: "Not a saved team",
    memory_forgotten: "Forgotten",
    memory_remembered: "Remembered",
    memory_changed_since: "Changed since",
    memory_scope_label: |scope| format!("{scope} memory"),
    memory_replaces: |now| format!("Replaces: {now}"),
    memory_now: |now| format!("Now: {now}"),
    memory_forget: "Forget",
    memory_save: "Save",
    memory_dismiss: "Dismiss",
    memory_undo: "Undo",
    memory_open: "Open",
    memory_save_team: "Save team",
    memory_missing: |scope, key| format!("No {scope} memory named \u{201c}{key}\u{201d}"),
    cache_expired: "Expired",
    cache_fresh: |left| format!("Cache \u{b7} {left}m left"),
    running_busy: "busy",
    running_idle: "idle",
    running_tooltip: |location, state| format!("Running in {location} \u{b7} {state}"),
    running_confirm_title: "Session open elsewhere",
    running_confirm_body: |location| {
        format!(
            "This session is running in {location}. If you send messages here and there, the \
             conversation forks: each side only sees its own replies until it reopens the session."
        )
    },
    running_open_anyway: "Open anyway",
    running_cancel: "Cancel",
    local_variant_not_found: |repo, quant| format!("{repo} has no {quant} build that runs here"),
    local_installing_opencode: "Installing OpenCode…",
    local_installing_runtime: "Installing llama-server…",
    local_resolving: |repo| format!("Resolving {repo}\u{2026}"),
    local_downloading: |repo, variant| format!("Downloading {repo} ({variant})\u{2026}"),
    local_starting: "Starting…",
    local_no_gguf: |owner, repo| format!("No GGUF models found in {owner}/{repo}"),
    local_title: "Local Models",
    local_unavailable: "Local models are unavailable.",
    local_detecting_hardware: "Detecting hardware…",
    local_tab_installed: "Installed",
    local_tab_installed_count: |n| format!("Installed ({n})"),
    local_tab_browse: "Browse",
    local_powered_by: |what| format!("Powered by {what}"),
    local_dismiss: "Dismiss",
    local_cancel: "Cancel",
    local_file_progress: |index, count, detail| format!("file {index}/{count} \u{b7} {detail}"),
    local_stopping: "Stopping previous download…",
    local_fit_compatible: "Compatible",
    local_fit_slower: "Slower",
    local_fit_too_large: "Too large",
    local_docs: "Docs",
    local_ready: "Ready",
    local_install: "Install",
    local_recommended: "Recommended",
    local_recommended_title: "Recommended for your hardware",
    local_checking_fit: "Checking what fits…",
    local_none_fit: "No curated model fits this machine.",
    local_show_too_large: "Show models too large for this machine",
    local_hf_title: "Any HuggingFace GGUF",
    local_hf_hint: "owner/repo or HuggingFace URL",
    local_fetch: "Fetch",
    local_fetching: "Fetching…",
    local_variant_files: |size, n| format!("{size} \u{b7} {n} files"),
    local_nothing_installed: "Nothing installed yet.",
    local_confirm: "Confirm",
    local_delete: "Delete",
    local_new_chat: "New chat",
    computer_pill_off: "Computer: OFF",
    computer_pill_on: "Computer: ON",
    computer_pill_tip: "Computer Use: let this session control apps on your computer",
    computer_title: "Computer Use",
    computer_intro: "Lets this session inspect windows, click, type, and press keys in other apps on your computer — never inside Xade Code itself.",
    computer_when_to_use: "If a task has a CLI, API, or Playwright test, Computer Use is the wrong tool — use it for native apps, visual QA, and logged-in UI workflows.",
    computer_privacy: "Privacy: Xade Code strips screenshots and typed text from its local database, but text read from windows stays in chat and your CLI keeps its own history.",
    computer_safety_label: "Model security:",
    computer_safety_good: "Good",
    computer_safety_good_hint: "Built-in defenses against prompt injection and risky on-screen actions.",
    computer_safety_medium: "Medium",
    computer_safety_medium_hint: "Moderate built-in guardrails; keep Auto OFF for sensitive tasks.",
    computer_safety_low: "Dangerous",
    computer_safety_low_hint: "Minimal built-in guardrails; watch closely and keep Auto OFF.",
    computer_stop_hint: |chord| format!("Emergency stop: press {chord} from any app, or click the always-on-top Stop strip while active."),
    computer_checking: "Checking…",
    computer_wayland: "Wayland sessions are not supported yet.",
    computer_driver_missing: |version, mb| format!("The driver (cua-driver {version}) is not installed. About {mb} MB."),
    computer_download: "Download driver",
    computer_cancel_download: "Cancel download",
    computer_ready: |version| format!("Driver ready (v{version})"),
    computer_permissions: "macOS permissions go to Cua Driver, not to Xade Code:",
    computer_accessibility: "Accessibility",
    computer_screen_recording: "Screen Recording",
    computer_granted: "granted",
    computer_not_granted: "not granted",
    computer_open_settings: "Open Settings",
    computer_recheck: "Re-check",
    computer_mode: "Control mode",
    computer_background: "Background (recommended)",
    computer_background_hint: "Sends clicks and keys directly to the target app while you keep using your computer. If an app rejects background input on macOS, Xade Code retries once with the real cursor.",
    computer_foreground: "OS cursor (foreground)",
    computer_foreground_hint: "Moves your real mouse and brings the target window forward. Touching your mouse or keyboard stops it before the next action.",
    computer_foreground_hint_other: "Moves your real mouse and brings the target window forward. Stop it anytime with the Stop strip or shortcut.",
    computer_vision_heading: "What the model sees",
    computer_screenshots: "Allow screenshots",
    computer_screenshots_hint: "By default, the model only reads each window's buttons, labels, and fields as text (accessibility tree). Turn this on to also send a picture of the target window so it can see visual layouts, charts, or custom UIs — uses more tokens; keep off for text-only local models.",
    computer_auto_on: "Auto is ON: actions run without asking.",
    computer_auto_off: "Auto is OFF: you approve each action.",
    computer_enable: "Enable",
    computer_enabling: "Starting…",
    computer_disable: "Disable",
    computer_cancel: "Cancel",
    computer_docs: "Docs",
    computer_hotkey_failed: |error| format!("The stop shortcut could not be registered: {error}"),
    computer_strip: |session, app, mode| format!("{session} · controlling {app} ({mode})"),
    computer_strip_background: "Bg",
    computer_strip_foreground: "OS",
    computer_strip_no_app: "your computer",
    computer_untitled: "New session",
    computer_stop: |chord| format!("Stop ({chord})"),
};
