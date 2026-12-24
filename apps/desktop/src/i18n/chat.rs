//! The words of conversations, the composer and rich output (`chat/`), with their English.

/// One field per text: `&'static str` when fixed, `fn` when built from values.
pub struct Strings {
    /// Paths that could not be found, comma-joined.
    pub attach_not_found: fn(&str) -> String,
    /// An image attached to a message was moved or deleted (file name).
    pub attachment_image_missing: fn(&str) -> String,
    /// A pasted image could not be saved (the error).
    pub attach_save_failed: fn(&str) -> String,
    /// Label over a user message broadcast from another session (sender handle).
    pub bubble_broadcast_from: fn(&str) -> String,
    /// Button on a sent message that rewinds the session to it.
    pub bubble_rewind: &'static str,
    /// Tooltip of the rewind button.
    pub bubble_rewind_tip: &'static str,
    /// Label over a broadcast segment of an assistant message.
    pub bubble_broadcast_to: &'static str,
    /// Label over a broadcast segment addressed to specific teammates (`#a, #b`).
    pub bubble_broadcast_to_members: fn(&str) -> String,
    /// Delivery badge of a message waiting for the turn to end.
    pub bubble_queued: &'static str,
    /// Delivery badge of a message sent into the running turn.
    pub bubble_steering: &'static str,
    /// Collapses a long user message.
    pub bubble_show_less: &'static str,
    /// Expands a long user message (line count).
    pub bubble_show_all: fn(usize) -> String,
    /// A canvas path that is not a file (path).
    pub canvas_not_a_file: fn(&str) -> String,
    /// The canvas folder is not private to the user.
    pub canvas_not_private: &'static str,
    /// The system opener could not start (program, error).
    pub canvas_start_failed: fn(&str, &str) -> String,
    /// The canvas page could not be written (error).
    pub canvas_write_failed: fn(&str) -> String,
    /// Title of the changed-files card from edit tool calls (file count).
    pub changes_edits: fn(usize) -> String,
    /// Tooltip of the card's review button.
    pub changes_review_tip: &'static str,
    /// Tag on a review a provider wrote about the working tree.
    pub review_badge: &'static str,
    /// Beside that tag: what the review spent, the argument being the formatted token count.
    pub review_tokens: fn(&str) -> String,
    /// Title of the block below a review that holds the prompt its reviewer suggests.
    pub suggested_prompt_title: &'static str,
    /// Its button, which puts that prompt in the message box.
    pub suggested_prompt_use: &'static str,
    /// Title of the changed-files card from the working tree (file count).
    pub changes_tree: fn(usize) -> String,
    /// Tag beside a changed file another session may also have changed.
    pub changes_shared: &'static str,
    /// Tooltip of that tag.
    pub changes_shared_tip: &'static str,
    /// Background agents still running after the turn (count).
    pub chat_agents_running: fn(u32) -> String,
    /// Hover text of the provider mark when the provider is unknown.
    pub composer_agent: &'static str,
    /// Hover text of the attach button.
    pub composer_attach_tip: &'static str,
    /// Auto mode pill, off.
    pub composer_auto_off: &'static str,
    /// Auto mode pill, on.
    pub composer_auto_on: &'static str,
    /// Hover text of the cancel button of a queued message.
    pub composer_cancel_queued: &'static str,
    /// Model menu entry opening the local models window.
    pub composer_manage_local: &'static str,
    /// Warning that a changed setting applies to the next turn.
    pub composer_next_turn: &'static str,
    /// Input hint while a turn runs (send key).
    pub composer_placeholder_queue: fn(&str) -> String,
    /// Input hint while idle (send key).
    pub composer_placeholder_send: fn(&str) -> String,
    /// Input hint while the model streams (the keys hint).
    pub composer_placeholder_streaming: fn(&str) -> String,
    /// Title of the messages waiting above the input.
    pub composer_queued: &'static str,
    /// Accessible name of the send button.
    pub composer_send: &'static str,
    /// Button of a queued message: send it into the running turn now.
    pub composer_steer: &'static str,
    /// Hover text of a queued message's Steer button.
    pub composer_steer_tip: &'static str,
    /// Hover text of Steer while the turn is not reading messages.
    pub composer_steer_waiting: &'static str,
    /// Hover text of the stop button.
    pub composer_stop: &'static str,
    pub composer_stop_review: fn(&str) -> String,
    /// Hover text of the thinking effort menu.
    pub composer_thinking_tip: &'static str,
    /// Hover text of the send button while a turn runs.
    pub composer_tip_queue: &'static str,
    /// Send button hover text in queue mode (key for the other mode).
    pub composer_tip_queue_or_steer: fn(&str) -> String,
    /// Send button hover text in steer mode (key for the other mode).
    pub composer_tip_steer_or_queue: fn(&str) -> String,
    /// When the model last answered (relative time).
    pub conversation_last_reply: fn(&str) -> String,
    /// Progress line while the model thinks (token estimate).
    pub conversation_thinking: fn(u64) -> String,
    /// Thinking effort level.
    pub effort_default: &'static str,
    /// Thinking effort level.
    pub effort_high: &'static str,
    /// Thinking effort level.
    pub effort_low: &'static str,
    /// Thinking effort level.
    pub effort_max: &'static str,
    /// Thinking effort level.
    pub effort_medium: &'static str,
    /// Thinking effort level.
    pub effort_xhigh: &'static str,
    /// Heading of the collapsible details of an error.
    pub error_details: &'static str,
    /// Image failure: the decoder crashed.
    pub media_decoder_crashed: &'static str,
    /// Image failure: unsupported address scheme.
    pub media_http_only: &'static str,
    /// Image failure: the path is not a file.
    pub media_not_a_file: &'static str,
    /// Image failure: the path is outside the workspace.
    pub media_outside_workspace: &'static str,
    /// Image failure: larger than the limit (MB).
    pub media_too_large: fn(usize) -> String,
    /// Image failure: too many pixels to decode.
    pub media_too_many_pixels: &'static str,
    /// Mention popup while the files are listed.
    pub mention_listing: &'static str,
    /// Mention popup without a match.
    pub mention_none: &'static str,
    /// Context meter with no usage yet.
    pub meters_ctx_empty: &'static str,
    /// Context meter when the window size is unknown (tokens used).
    pub meters_ctx_unknown: fn(&str) -> String,
    /// Context meter (tokens used, window size, percent used).
    pub meters_ctx_usage: fn(&str, &str, f64) -> String,
    /// Appends that metrics update when the turn completes (the text so far).
    pub meters_updating: fn(&str) -> String,
    /// Token totals (input, output, cache read).
    pub meters_usage: fn(&str, &str, &str) -> String,
    /// Estimated output speed (tokens per second).
    pub meters_rate: fn(u32) -> String,
    /// Tooltip of a live token-rate reading.
    pub meters_rate_tip_live: &'static str,
    /// Tooltip of the last token-rate reading once it is no longer live.
    pub meters_rate_tip_last: &'static str,
    /// Time to first output label.
    pub meters_ttft_label: &'static str,
    /// Tooltip of a time-to-first-output reading.
    pub meters_ttft_tip: &'static str,
    /// Warning that sending resends the context at full price (tokens).
    pub note_cache_expired: fn(&str) -> String,
    /// The thinking effort changed (from, to).
    pub note_effort_changed: fn(&str, &str) -> String,
    /// The model changed (from, to).
    pub note_model_changed: fn(&str, &str) -> String,
    /// Warning that the next message resends the context (changes joined by `; `, tokens).
    pub note_resend: fn(&str, &str) -> String,
    /// Badge of a multi-session card.
    pub picker_multi_badge: &'static str,
    /// Title of an untitled multi-session card.
    pub picker_new_multi: &'static str,
    /// Title of an untitled session card.
    pub picker_new_session: &'static str,
    /// Session picker without results.
    pub picker_none: &'static str,
    /// Badge of a session card that is open.
    pub picker_open_badge: &'static str,
    /// Session picker search hint.
    pub picker_search_hint: &'static str,
    /// Session picker title.
    pub picker_title: &'static str,
    /// Streaming card of a canvas without title.
    pub rich_building_canvas: &'static str,
    /// Streaming card of a canvas (title).
    pub rich_building_canvas_titled: fn(&str) -> String,
    /// Streaming card of a shader without title.
    pub rich_building_shader: &'static str,
    /// Streaming card of a shader (title).
    pub rich_building_shader_titled: fn(&str) -> String,
    /// Badge of a shader card.
    pub rich_shader_badge: &'static str,
    /// Title of a shader that has none.
    pub rich_shader_title: &'static str,
    /// Starts the shader.
    pub rich_shader_run: &'static str,
    /// Stops the running shader.
    pub rich_shader_stop: &'static str,
    /// Badge when the shader runs on a CPU renderer.
    pub rich_shader_software: &'static str,
    /// Tooltip of the software badge.
    pub rich_shader_software_tip: &'static str,
    /// Hint in the viewport while the shader is not running: a click starts it.
    pub rich_shader_idle: &'static str,
    /// Shown when the shader process exits without an error message.
    pub rich_shader_exited: &'static str,
    /// Shown when the shader returns a frame with an invalid size.
    pub rich_shader_bad_frame: &'static str,
    /// Shown when the worker channel closes without an event.
    pub rich_shader_worker_disconnected: &'static str,
    /// No usable GPU and software fallback failed.
    pub rich_shader_error_no_gpu: &'static str,
    /// A shader startup, init, or frame timeout.
    pub rich_shader_error_timeout: &'static str,
    /// The child crashed, a protocol error happened, or the worker disconnected.
    pub rich_shader_error_crashed: &'static str,
    /// The child process could not be started.
    pub rich_shader_error_start: &'static str,
    /// Button under a fixable shader error: drafts a fix request.
    pub rich_shader_fix: &'static str,
    /// Button in a rendered shader's header: attaches a PNG snapshot.
    pub rich_shader_capture: &'static str,
    /// Composer draft asking to fix a shader (title, fenced error).
    pub rich_shader_fix_draft: fn(&str, &str) -> String,
    /// Error in a Fix draft that names the shader by its first source line (error, line).
    pub rich_shader_fix_first_line: fn(&str, &str) -> String,
    /// Toggle showing the raw error text.
    pub rich_shader_details: &'static str,
    /// Toggle hiding the raw error text.
    pub rich_shader_hide_details: &'static str,
    /// Badge of a canvas card.
    pub rich_canvas_badge: &'static str,
    /// Title of a canvas that has none.
    pub rich_canvas_title: &'static str,
    /// Closes the image lightbox.
    pub rich_close: &'static str,
    /// Streaming card of an SVG.
    pub rich_drawing_visual: &'static str,
    /// Hides the source of a canvas or SVG.
    pub rich_hide_source: &'static str,
    /// An image could not be loaded (reason).
    pub rich_image_failed: fn(&str) -> String,
    /// Placeholder of an image that loads.
    pub rich_loading_image: &'static str,
    /// Opens a canvas in the browser.
    pub rich_open: &'static str,
    /// Opens the address of a web image.
    pub rich_open_url: &'static str,
    /// A canvas was opened in the browser.
    pub rich_opened: &'static str,
    /// A canvas is opening in the browser.
    pub rich_opening: &'static str,
    /// Placeholder of an SVG that renders.
    pub rich_rendering_svg: &'static str,
    /// Retries a failed image.
    pub rich_retry: &'static str,
    /// Shows the source of a canvas or SVG.
    pub rich_show_source: &'static str,
    /// Opens an image in the lightbox.
    pub rich_zoom: &'static str,
    /// Hover text of the subagent pill when its window is open.
    pub subagent_close_tip: &'static str,
    /// Hover text of the subagent pill when its window is closed.
    pub subagent_open_tip: &'static str,
    /// Subagent pill (running count).
    pub subagent_running: fn(usize) -> String,
    /// Summary of a group of tool calls (count).
    pub tool_group_count: fn(usize) -> String,
    /// Failure count of a group of tool calls.
    pub tool_group_failed: fn(usize) -> String,
    /// Button reviewing a code change awaiting approval.
    pub tool_review: &'static str,
    /// Name of the card of a question the model asked.
    pub tool_question: &'static str,
    /// A question of that card that got no answer.
    pub tool_no_answer: &'static str,
    /// Shows the whole output of a tool call.
    pub tool_show_all: &'static str,
    /// Search input hint inside the model picker popup.
    pub model_search_hint: &'static str,
    /// Shown inside the model picker when no model matches.
    pub model_search_empty: &'static str,
}

pub const EN: Strings = Strings {
    attach_not_found: |names| format!("Not attached, file not found: {names}"),
    attachment_image_missing: |name| format!("{name} \u{2014} image no longer available"),
    attach_save_failed: |e| format!("Could not save the image: {e}"),
    bubble_broadcast_from: |sender| format!("Broadcast from #{sender}"),
    bubble_rewind: "Rewind",
    bubble_rewind_tip:
        "Erase this message and everything after it, and put the files this session changed back.",
    bubble_broadcast_to: "Broadcast to team",
    bubble_broadcast_to_members: |targets| format!("Direct message to {targets}"),
    bubble_queued: "Queued",
    bubble_steering: "Steering",
    bubble_show_less: "Show less",
    bubble_show_all: |total| format!("Show all ({total} lines)"),
    canvas_not_a_file: |path| format!("{path} is not a file"),
    canvas_not_private: "the canvas folder is not private to you",
    canvas_start_failed: |program, e| format!("could not start {program} ({e})"),
    canvas_write_failed: |e| format!("could not write the canvas ({e})"),
    changes_edits: |n| format!("{n} {} changed", if n == 1 { "file" } else { "files" }),
    changes_review_tip: "Have another provider review the uncommitted changes",
    review_badge: "DIFF REVIEW",
    review_tokens: |n| format!("{n} tokens"),
    suggested_prompt_title: "Suggested prompt",
    suggested_prompt_use: "Use prompt",
    changes_tree: |n| {
        format!(
            "{n} {} changed in the working tree",
            if n == 1 { "file" } else { "files" }
        )
    },
    changes_shared: "shared",
    changes_shared_tip:
        "Another session was working here too, so this file may include its changes",
    chat_agents_running: |n| {
        if n == 1 {
            "1 agent running".to_string()
        } else {
            format!("{n} agents running")
        }
    },
    composer_agent: "agent",
    composer_attach_tip: "Attach files (or type @ or drop files here): adds @path mentions",
    composer_auto_off: "Auto: OFF",
    composer_auto_on: "Auto: ON",
    composer_cancel_queued: "Cancel this queued message",
    composer_manage_local: "Manage local models",
    composer_next_turn: "applies to next turn",
    composer_placeholder_queue: |key| format!("Message ({key} to queue)"),
    composer_placeholder_send: |key| format!("Message ({key} to send)"),
    composer_placeholder_streaming: |keys| format!("Message ({keys})"),
    composer_queued: "Queued",
    composer_send: "Send",
    composer_steer: "Steer",
    composer_steer_tip: "Send into the running turn now, without waiting for it to end",
    composer_steer_waiting:
        "The turn is not reading messages right now; this one is sent when it ends",
    composer_stop: "Stop",
    composer_stop_review: |name| format!("Stop review from {name}"),
    composer_thinking_tip: "Thinking",
    composer_tip_queue: "Queue: sent when the turn ends",
    composer_tip_queue_or_steer: |other| {
        format!("Queue: sent when the turn ends ({other} to steer)")
    },
    composer_tip_steer_or_queue: |other| {
        format!("Steer: sent into the running turn ({other} to queue)")
    },
    conversation_last_reply: |ago| format!("Last reply {ago}"),
    conversation_thinking: |n| format!("Thinking\u{2026} ~{n} tokens"),
    effort_default: "Default",
    effort_high: "High",
    effort_low: "Low",
    effort_max: "Max",
    effort_medium: "Medium",
    effort_xhigh: "X-High",
    error_details: "Details",
    media_decoder_crashed: "the decoder crashed",
    media_http_only: "only http and https addresses are supported",
    media_not_a_file: "not a file",
    media_outside_workspace: "it is outside the workspace",
    media_too_large: |mb| format!("larger than {mb} MB"),
    media_too_many_pixels: "too many pixels to decode",
    mention_listing: "Listing files\u{2026}",
    mention_none: "No matching files",
    meters_ctx_empty: "ctx \u{2014}",
    meters_ctx_unknown: |used| format!("ctx {used} / ?"),
    meters_ctx_usage: |used, max, pct| format!("ctx {used} / {max} ({pct:.0}%)"),
    meters_updating: |text| format!("{text} \u{b7} updating when turn completes"),
    meters_usage: |input, output, cache| format!("in {input} · out {output} · cache {cache}"),
    meters_rate: |n| format!("~{n} tok/s"),
    meters_rate_tip_live: "Estimated output speed (live)",
    meters_rate_tip_last: "Estimated output speed (last reading)",
    meters_ttft_label: "TTFT",
    meters_ttft_tip: "Time to first output, thinking included",
    note_cache_expired: |tokens| {
        format!("Cache expired: sending will resend ~{tokens} tokens of context at full price")
    },
    note_effort_changed: |from, to| format!("Thinking effort changed from {from} to {to}"),
    note_model_changed: |from, to| format!("Model changed from {from} to {to}"),
    note_resend: |changes, tokens| {
        format!("{changes}. The next message resends ~{tokens} tokens of context at full price.")
    },
    picker_multi_badge: "Multi",
    picker_new_multi: "New Multi-Session",
    picker_new_session: "New session",
    picker_none: "No sessions found.",
    picker_open_badge: "open",
    picker_search_hint: "Search all sessions",
    picker_title: "Open session",
    rich_building_canvas: "Building canvas\u{2026}",
    rich_building_canvas_titled: |title| format!("Building canvas: {title}\u{2026}"),
    rich_building_shader: "Building shader\u{2026}",
    rich_building_shader_titled: |title| format!("Building shader: {title}\u{2026}"),
    rich_shader_badge: "SHADER",
    rich_shader_title: "Shader",
    rich_shader_run: "Run",
    rich_shader_stop: "Stop",
    rich_shader_software: "Software",
    rich_shader_software_tip: "Running on a CPU renderer (software mode)",
    rich_shader_idle: "Click to run",
    rich_shader_exited: "Shader process exited",
    rich_shader_bad_frame: "Shader returned an invalid frame",
    rich_shader_worker_disconnected: "Worker channel disconnected",
    rich_shader_error_no_gpu: "This device can't run shader views.",
    rich_shader_error_timeout: "The shader took too long and was stopped.",
    rich_shader_error_crashed: "The shader view stopped unexpectedly.",
    rich_shader_error_start: "Couldn't start the shader view.",
    rich_shader_fix: "Fix",
    rich_shader_capture: "Capture",
    rich_shader_fix_draft: |title, error| format!("Fix the shader \"{title}\".\n\n{error}"),
    rich_shader_fix_first_line: |error, line| format!("{error}\nFirst source line: {line}"),
    rich_shader_details: "Details",
    rich_shader_hide_details: "Hide details",
    rich_canvas_badge: "CANVAS",
    rich_canvas_title: "Interactive Canvas",
    rich_close: "Close",
    rich_drawing_visual: "Drawing visual\u{2026}",
    rich_hide_source: "Hide source",
    rich_image_failed: |reason| format!("Could not load image: {reason}"),
    rich_loading_image: "Loading image\u{2026}",
    rich_open: "Open",
    rich_open_url: "Open URL",
    rich_opened: "Opened in browser",
    rich_opening: "Opening\u{2026}",
    rich_rendering_svg: "Rendering SVG\u{2026}",
    rich_retry: "Retry",
    rich_show_source: "Show source",
    rich_zoom: "Zoom",
    subagent_close_tip: "Close the subagent window",
    subagent_open_tip: "Open the subagent chat in its own window",
    subagent_running: |n| {
        if n == 1 {
            "Subagent running".to_string()
        } else {
            format!("{n} subagents running")
        }
    },
    tool_group_count: |n| format!("{n} tool calls"),
    tool_group_failed: |n| format!("{n} failed"),
    tool_review: "Review changes (awaiting approval)",
    tool_question: "Question",
    tool_no_answer: "No answer",
    tool_show_all: "Show all",
    model_search_hint: "Search models",
    model_search_empty: "No matching models",
};
