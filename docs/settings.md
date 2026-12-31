# Settings

Xade Code reads `settings.json` from its data folder (`<data dir>/xade/`, or `XADE_DATA_DIR`). Cmd+, (Ctrl+, off macOS) or the gear at the top right opens the Settings window: every setting with its default and an explanation, a search across all of them, colors and shortcuts included; **Save** applies and writes your changes, **Cancel** discards them, and **Open settings.json** opens the file itself. Edits to the file apply live. A key you leave out keeps its default, an unknown key is ignored, and a bad value shows a warning in the status bar and keeps every default. Right-click the gear to restore the defaults (the old file is kept as `settings.json.bak`).

## Configure with AI

Describe the settings you want changed in plain language and let a model edit `settings.json` for you. Open the panel from **Configure with AI…** or **Theme > Make with AI** in the top-left menu, the settings gear's right-click menu, the **Configure with AI** button in the Settings footer, or by typing `/config [request]` in a chat. `/config` works even with `shared_memory` off and is never queued while a session runs; in a Multi-Session prefix it with a member handle (`#member /config ...`).

- **Preview and save:** visual changes (`theme`, `theme_light`, `theme_abyss`, `theme_sunset`, `theme_blood`, `theme_custom`, `theme_mode`, `animations_3d`, `font_family`, `code_font_family`, `font_size`, `language`, `show_whitespace`, `word_wrap`, `show_fps`, `input_break_all` and `terminal_transparency`) preview live in the app; everything else applies on **Save**. **Undo** reverts the last turn, **Discard** drops every unsaved change, and **Save** writes the merged changes to `settings.json` while keeping unknown keys.
- **Transcript:** each reply explains the change and lists its old → new diffs, tagging changes that apply on Save; expand a reply to inspect them. Earlier turns stay in context. When you ask for a setting Xade Code does not support yet, the reply includes a button to open a GitHub feature request.
- **Model:** pick any available provider and model (a lightweight model is plenty for settings edits). The last choice is remembered in `ai_settings_prefs.json` beside `settings.json`.
- **Safety:** Xade Code tells the model not to use tools and runs it read-only in an empty temporary folder; your current settings are sent to the chosen provider. Replies are validated against the settings schema and color contrast before previewing. A bad `settings.json` disables **Ask** and **Save** and shows the file error.
- **Keys:** **Enter** sends, **Shift+Enter** adds a new line. With the panel focused, **Esc** closes an open picker, stops a running request, or reverts and closes the panel.

## General keys

| Key | Default | Meaning |
|---|---|---|
| `font_family` | `"Inter"` | The interface and chat font: `"Inter"` or `"JetBrains Mono"` (both bundled) or an installed family name. |
| `code_font_family` | `"JetBrains Mono"` | The font of code and file windows, with the same choices. |
| `font_size` | `13.5` | Text size, clamped to 9-28. |
| `show_whitespace` | `true` | Mark every space (dot) and tab (dash) in file windows. Colored by `theme.whitespace`. |
| `word_wrap` | `true` | Wrap long lines in file windows at word boundaries; `false` scrolls them sideways. |
| `show_fps` | `false` | Show the frame rate at the right of the status bar. |
| `finish_sound` | `"bell"` | What plays when an agent finishes in a session or multi-session you are not looking at. The app's own sounds are `"bell"`, `"chime"`, `"marimba"`, `"fanfare"`, `"doorbell"` and `"knock"`; `"off"` is silence. `"system:Glass"` plays the sound of that name on your computer: an uncompressed AIFF or WAV file of up to 10 seconds in `~/Library/Sounds`, `/Library/Sounds` or `/System/Library/Sounds` on macOS, in `Media` of the Windows folder, or in `~/.local/share/sounds` or `/usr/share/sounds` on Linux. One that is missing rings the bell instead. A green bell marks the session in the sidebar and on its tab until you open it, also with the sound off. A turn you stop yourself plays nothing. |
| `attention_sound` | `"doorbell"` | What plays when such a session waits for your approval or your answer, with the same choices. An amber bell marks it until you reply. |
| `restore_windows` | `true` | Reopen the windows left open (sessions, multi-sessions, files, terminals, Git, Usage and Database) when Xade Code starts without a path, in the same panes and splits. A terminal reopens as a new shell in its folder, skipped if the folder is gone. |
| `terminal_shell` | `null` | The shell of [terminal windows](terminal.md): a program name or path (`~/` works). `null` is your `$SHELL` on macOS and Linux, and PowerShell or `cmd` on Windows. Applies to terminals opened afterwards. |
| `terminal_transparency` | `40` | How much of the background picture (`background_image`), or of the moving background of a theme such as Blood, shows through terminal windows, in percent: a whole number from `0` (solid) to `80`. Changes nothing in a theme with neither. |
| `shared_memory` | `true` | Shared memory: the memory note and reply tags, and `/remember` and `/forget`. `false` turns them off; the files stay on disk. |
| `checks_by_default` | `true` | Whether new sessions and teams start with checks on: the model runs the smallest relevant tests, builds and linters after code changes and reports them in the result card. Each chat can toggle checks from its composer or card; off skips tests, builds and linters even when project rules ask. Forks copy the source session's choice. |
| `input_break_all` | `true` | The session text box breaks long words anywhere (like CSS `word-break: break-all`), saving space; `false` wraps only at word boundaries. |
| `send_on_enter` | `true` | When `true`, pressing Enter sends the prompt, Shift+Enter inserts a newline, and the `send` shortcut (Cmd+Enter) sends the other way while a turn runs; set to `false` to require `send` (Cmd+Enter) and `send_other` (Cmd+Shift+Enter). |
| `send_while_running` | `"queue"` | Default action when sending while a turn runs: `"queue"` sends it when the turn ends, `"steer"` sends it at once. Press Cmd+Enter (or `send_other` when `send_on_enter` is `false`) to do the other one. |
| `team_send_while_running` | `"queue"` | Whether Multi-Session teammates may send mid-turn corrections with `<broadcast to="@handle" steer="true">`: `"queue"` holds every broadcast until the sender's turn ends, `"steer"` lets a directed broadcast steer a working teammate at once. Ordinary broadcasts still wait. Applies fully to new teams; open teams pick it up for new broadcasts. |
| `max_broadcast_hops` | `null` | How many agent-to-agent broadcast rounds a [Multi-Session](multi-session.md#how-the-models-talk) allows without a message from you before it pauses delivery: a whole number from 1 to 1000, or `null` for no limit (off by default). It is read at startup and when `settings.json` changes. |
| `remote` | see below | [Remote Relay](remote.md) settings. |
| `remote.udp_port` | `0` | UDP port the Remote Relay uses: `0` (pick a free port on each connection) or a whole number from 1024 to 65535. Once a phone connects, the chosen port is saved here so it stays the same. |
| `remote.port_mapping` | `true` | Ask the router to forward that UDP port automatically (UPnP, then NAT-PMP). |
| `remote.worker_url` | `"https://relay.xadecode.workers.dev"` | Relay worker used for pairing and reconnecting over mobile data. Set your own deployment's URL, or `""` to turn it off. |
| `fork_handoff_prompt` | `"prompts/fork-handoff.md"` | File with the prompt a fork asks the source provider to write its state hand-off with. A relative path is relative to the data folder; absolute paths work too. Xade Code creates the default file on first run and never overwrites it, so edit it freely. A missing, empty or unreadable file shows a status-bar warning and the bundled prompt is used. |
| `fork_resume_prompt` | `"prompts/fork-resume.md"` | File with the short instruction placed after the hand-off file in a fork's first prompt, so the new provider continues the conversation instead of talking about the file. Same path rules, first-run file and fallback as `fork_handoff_prompt`. |
| `diff_review_prompt` | `"prompts/diff-review.md"` | File with the instructions the reviewer gets in a one-click diff review: what to look for and how to answer. Xade Code adds your latest requests and the uncommitted diff after it. Keep the line asking for a `<suggested_prompt>` block if you want the review's suggested next prompt to appear below the review with a **Use prompt** button. Same path rules, first-run file and fallback as `fork_handoff_prompt`; it is read each time a review starts, so edits apply at once. |
| `editor` | `{"insert_spaces": true, "tab_size": 2, "format_markdown_on_save": true}` | File window editing. `insert_spaces`: Tab inserts spaces; `false` inserts a tab character (Shift+Tab and other chords are untouched). `tab_size`: how many spaces Tab inserts, a whole number from 1 to 8. `format_markdown_on_save`: saving a Markdown file formats the lines changed since the last save and leaves every other line, all tables and the memory files as they are; a file over 220 KB, or a change over 40 KB, is saved as typed. A key you leave out, or `null` for the block, follows the default. |
| `local_ai` | see below | Local AI settings. `disabled_tools` is the tools Local AI sessions do not get, to keep the prompt small. See [Local AI prompt size](#local-ai-prompt-size). |
| `shortcuts` | see below | Keyboard shortcuts by action name. |
| `language` | `"auto"` | Interface language: `"en"`, `"es"`, `"pl"`, `"zh-TW"`, or `"auto"` for the system's (English when it is not one of these). Applies at once; the menu's Language item writes it. Traditional Chinese uses an installed CJK font (PingFang TC, Microsoft JhengHei, Noto Sans CJK TC…), loaded in the background. |
| `theme_mode` | `"dark"` | `"dark"`, `"light"`, `"abyss"`, `"sunset"`, `"blood"` or `"custom"`. The menu's Theme item writes it. |
| `animations_3d` | `true` | One switch for every 3D animation, whatever the theme: the crystal vessel on result cards with checks (one equal part per check: green liquid for passed, red for failed, and clear for out of date, skipped, not run or still running) and the theme's moving `effect`, such as the dripping blood of Blood. `false` shows the plain card and no effects. It replaces `checks_vessels`, which is still read when this key is missing. |
| `theme` | see below | Dark theme colors by key. |
| `theme_light` | see below | Light theme colors by key. |
| `theme_abyss` | see below | Abyss theme colors by key. |
| `theme_sunset` | see below | Sunset Light theme colors by key. |
| `theme_blood` | see below | Blood theme colors by key. |
| `theme_custom` | see below | Your own theme's colors by key; **Configure with AI** writes them here. |
| `voice` | see below | Voice input settings. |
| `voice.cli_path` | `null` | Path of the `whisper-cli` program (whisper.cpp). `null` uses the `whisper-cli` bundled beside Xade (macOS app), the one Xade installed from the Voice dialog (Linux and Windows), then `whisper-cli` or `whisper-cpp` on PATH, `~/.local/bin`, `/opt/homebrew/bin` and `/usr/local/bin`. |
| `voice.model` | `"small-q5_1"` | A model preset id: `"small-q5_1"`, `"large-v3-turbo-q5_0"` or `"base"`; or the path of a ggml model file. |
| `voice.language` | `"auto"` | `"auto"` or an ISO 639 code such as `"en"`, `"es"`. |

Voice input is 100% local: audio is recorded on the device, transcribed by whisper-cli and never leaves the computer; models download only when you press Download in the Voice input dialog.

## Worktrees

**Settings > General** has a **Worktrees** row showing the disk space used by `<Xade data folder>/worktrees` and a **Clean up worktrees** button. Cleanup removes worktrees with nothing left to land, including orphaned folders whose chat is gone; a worktree with unlanded work, one in use, or one whose project cannot be checked is kept and listed with its path and reason. Nothing is checked with git until you click the button. See [Builder worktrees](teams.md#builder-worktrees) and [Work folders](multi-session.md#work-folders).

## Local AI prompt size

A local model reads the whole prompt itself before it answers, and the agent behind Local AI (OpenCode) describes every tool it has in each request. Left alone, that baseline is about 6k tokens in an empty folder, so every message starts with a long "Reading prompt…" wait. `local_ai.disabled_tools` removes the tools a coding chat rarely needs: subagents, web search and fetch, skills, and the catalog of automation, image and video generation and OpenCode's own session tools. That cuts the baseline by more than half. The agent keeps reading, editing, searching and shell tools.

- **Format.** A block, `"local_ai": {"disabled_tools": ["subagent", "webfetch", "websearch", "skill", "automation*", "generate_*", "opencode*"]}`, which is also the default. The list holds OpenCode permission names; `*` matches any run of characters, such as `"generate_*"`.
- **Only Local AI.** It never changes the OpenCode provider, which keeps all its tools.
- **Change it.** Add or remove names and save; the next Local session uses the list. Running sessions keep theirs.
- **Bring one back.** Remove its name. To get web search back, delete `"websearch"`.
- **Disable nothing.** `[]` gives the agent every tool, at the full prompt cost.
- **Back to the default.** Delete the `disabled_tools` line, or the whole `local_ai` block (or set either to `null`). A key you leave out follows the default, so a later Xade Code version can change the list for you; a copy kept in the file stays as it is.
- **Your own OpenCode rules.** Xade Code puts these rules in front of the ones in your own OpenCode config, so an `allow` there still wins.

## Shared memory

Shared memory keeps notes that every session created in Xade Code can read: Claude Code, Codex, Antigravity, OpenCode, Grok and GitHub Copilot, single sessions and Multi-Session teams alike. It needs no server, account or plugin.

- **Files.** `global.md` holds notes for all workspaces. Each workspace has its own file, `<folder-slug>-<short-id>.md`, whose first line is `# Workspace: <path>`. Each saved team has one more file, `team-<name-slug>-<id8>.md`. They live in a `memory` folder beside `settings.json`. Edit them in Xade Code (top-left menu, Memory) or in any editor.
- **Entries.** Only lines of the form `- key: content` are memory. A key is lowercase words joined by hyphens, up to 40 characters; content is one line, up to 200 characters. Headings and other text are your notes: they are kept and never sent to a model.
- **Limits.** 4 KB of entries per scope. Global and the workspace together hold up to 8 KB, and a saved team's scope adds up to 4 KB, so up to 12 KB in all. A save over the cap is refused with a "Memory full" card; nothing is cut silently. A guard refuses invalid keys and secret-looking text (API keys, tokens, private keys). It is a heuristic, not a guarantee.
- **What is sent, and when.** Memory is read once, when a new conversation starts, and goes in front of its first prompt with a few lines on how to save. Resumed and imported sessions get none. Running sessions do not see later changes; new sessions do. This keeps provider prompt caches intact.
- **Saving.** A model proposes changes in its reply. A workspace save or forget that the model marks as requested by you, in a turn you started, is applied at once, with Undo and Open. Everything else, including any global change and anything started by a teammate's broadcast or by the CLI, shows a card with Save or Dismiss, and nothing is written until you click Save. Forget proposals show a Forget button.
- **Commands.** Typed in the message box and answered by Xade Code without a model call, so they use no tokens: `/remember <text>`, `/remember -g <text>` (global), `/forget <key>`, `/forget -g <key>`, and for the saved team this session uses, `/remember -t <text>` and `/forget -t <key>`, which apply at once. `/remember some-key: text` sets the key; otherwise the key is made from the first words. A confirmation with Undo and Open appears above the box.
- **Teams.** Saved teams keep their members and instructions, and each has its own team memory. See [Saved Teams](teams.md).
- **Menu.** The top-left menu's Memory item opens Global memory or Workspace memory in Xade Code's editor. It works even when `shared_memory` is `false`. Memory, then Team memory, opens the team's memory in the Teams dialog; it is enabled while a saved team's Multi-Session is focused.
- **Other limits.** Undo and Dismiss last until Xade Code closes. Memory reaches only sessions started in Xade Code. There is no search. The files stay on this machine unless you sync them.

## Updates

An update that changes the default look resets `font_family`, `code_font_family`, `theme`, `theme_light`, `theme_abyss`, `theme_sunset` and `theme_blood` once, for everyone, after copying the file to `settings.json.pre-<version>.bak` (numbered if that name is taken). All other keys stay as written. The release notes show the backup's path, then and later under **What's new** in the top-left menu. To get your look back, copy the backup over `settings.json`; it is not reset again. Which notes you have seen is kept in `ui_state.json` beside it.

## Shortcuts

The `shortcuts` object maps an action name to its keys: `"cmd+t"`, or two keys for a chord, `"cmd+k cmd+m"`. `cmd` is Ctrl off macOS; modifiers are `cmd`, `ctrl`, `alt` and `shift`. Two actions cannot share keys, and a single key cannot also start a chord. Esc closing a modal is fixed.

While a [terminal](terminal.md) has the keyboard, a Ctrl key without Shift or Alt goes to its shell instead of running a shortcut, except Ctrl+Tab and Ctrl+1…9. On macOS that leaves every Cmd shortcut working; off macOS, where `cmd` is Ctrl, only shortcuts with Shift, Ctrl+Tab and Ctrl+1…9 work there.

A `settings.json` from before terminal windows is updated once, after a backup: `new_multi_session` moves from `cmd+shift+t` to `cmd+shift+n` and `new_terminal` is added (`cmd+alt+t` if your own shortcuts use `cmd+shift+t`).

While Computer Use is on, `Ctrl+Alt+Shift+K` (`⌃⌥⇧K` on macOS) works from any app: it stops the session controlling your computer. It is fixed, not part of `shortcuts`.

**Sessions**

| Key | Default | Action |
|---|---|---|
| `new_session` | `cmd+t` | New session in the selected workspace |
| `new_multi_session` | `cmd+shift+n` | New multi-session in the selected workspace |
| `new_terminal` | `cmd+shift+t` | New terminal |
| `open_picker` | `cmd+shift+p` | Open session picker |
| `search_sessions` | `cmd+shift+f` | Fuzzy search sessions |
| `close_window` | `cmd+w` | Close the focused tab (its window closes with the last one) |

**Files**

| Key | Default | Action |
|---|---|---|
| `new_file` | `cmd+n` | New file |
| `open_file` | `cmd+o` | Open file |
| `save` | `cmd+s` | Save the focused file |
| `save_as` | `cmd+shift+s` | Save the focused file as |
| `quick_open` | `cmd+p` | Open file by name or path |
| `reveal_in_sidebar` | `cmd+shift+r` | Reveal file in sidebar |
| `collapse_tree` | `cmd+shift+c` | Collapse file tree |

**Chat**

| Key | Default | Action |
|---|---|---|
| `send` | `cmd+enter` | Send prompt |
| `send_other` | `cmd+shift+enter` | Send the other way while running (queue / steer) |
| `stop` | `cmd+period` | Stop the current turn |
| `toggle_auto` | `cmd+shift+a` | Toggle Auto mode (focused session) |
| `toggle_voice` | `cmd+shift+m` | Dictate: start or stop voice input in the focused session (the transcribed text is appended to the composer and never sent automatically) |

**Layout**

| Key | Default | Action |
|---|---|---|
| `next_window` | `ctrl+tab` | Next tab of the focused window |
| `prev_window` | `ctrl+shift+tab` | Previous tab of the focused window |
| `maximize` | `cmd+k cmd+m` | Maximize / restore the focused window |
| `retile` | `cmd+r` | Re-tile windows where they sit (the top bar's Tile button) |
| `toggle_sidebar` | `cmd+b` | Toggle the sidebar (also the arrow at its top) |
| `focus_window_1` … `focus_window_9` | `cmd+1` … `cmd+9` | Show tab 1-9 of the focused window |

**General**

| Key | Default | Action |
|---|---|---|
| `find` | `cmd+f` | Find in the focused window |
| `toggle_view` | `cmd+shift+h` | Home / Workspace |
| `shortcuts` | `cmd+k cmd+s` | Keyboard shortcuts |
| `open_settings` | `cmd+comma` | Open settings |
| `zoom_in` | `cmd+equals` | Make the text one point larger (`font_size`, up to 28) |
| `zoom_out` | `cmd+minus` | Make the text one point smaller (`font_size`, down to 9) |
| `zoom_reset` | `cmd+0` | Back to the default text size |

## Theme

`theme_mode` picks the `dark`, `light`, `abyss`, `sunset`, `blood`, `circuit` or `custom` theme; choose it from the menu's Theme item or here. The `theme` object overrides dark colors, `theme_light` light ones, `theme_abyss` those of Abyss (deep-sea colors with a picture behind the windows; what it does not change is the dark preset's) `theme_sunset` those of Sunset Light (the light colors with darker text and a soft sunset glow fading into blue sky behind the windows), `theme_blood` those of Blood (black and crimson with veins behind the windows; what it does not change is the dark preset's) and `theme_circuit` those of Circuit (black and bright green with a computer at work behind the windows; what it does not change is the dark preset's), as `#rrggbb` (or `#rrggbbaa`) hex by key. Every key is optional. In a dark theme, an `indicator_*` key you leave out follows `ok`, `accent`, `warn`, `danger`, `text_muted` or `border_strong`; light themes keep the values above.

`theme_custom` is your own theme, shown as **Custom** (what it leaves out is the dark preset's). Colors and backgrounds you ask **Configure with AI** for go there, starting from the theme on screen, and switch to it; Dark, Light, Abyss, Sunset Light, Blood and Circuit stay as they are. There is one custom theme, so asking for a new one while another theme is on replaces it. You can also edit it in **Settings > Colors**.

`background_image` in the same objects is one picture behind the whole app window: the bars, the sidebar, the session list, chats and the Guide, Usage, Git and Database windows each show their part of it. It is cropped to fit as the window is resized. Terminals show as much of it as `terminal_transparency` says. Files and diffs stay plain. It is `null` (the plain `bg_window`) in dark and light, `"builtin:abyss"` in Abyss, `"builtin:sunset"` in Sunset Light, `"builtin:blood"` in Blood and `"builtin:circuit"` in Circuit. In the last two the moving `effect` takes its place while 3D animations are on. For a plain theme, set it to `null` or empty the field in **Settings > Colors**.

- **Value:** an image file (PNG, JPEG, WebP, GIF, BMP or SVG, up to 30 MB; a relative path starts at the data folder) or an `http(s)` address, downloaded once.
- **Readability:** the picture is darkened (lightened in the light theme) until text stands out on every part of it. In chats it stays clear in the free space, with a see-through backing behind messages (see `message_containers`). If it cannot be loaded, the plain color stays and the status bar says why.
- **Find or draw one:** ask **Configure with AI**, for example "put a misty forest behind my windows". It searches openly licensed images on [Openverse](https://openverse.org) (only the search words are sent; a few searches a day are allowed) and names the author and license, or draws one in the theme's colors. Ask for another to get the next result.
- **Files:** downloaded and drawn pictures are kept in `backgrounds/` beside `settings.json`; backups do not include them.

`message_containers` in the same objects is `true` or `false`: whether the messages of a chat lie on boxes. It is `true` in Circuit and `false` in every other theme until you change it. Without the boxes, only the text shows: a moving background is dimmed softly around it, with no edges (a picture is already readable everywhere), and `text_user` tells your messages from the replies. Broadcasts between models keep their outline. Code blocks, tool cards and the message box stay as they are. Set it here, in **Settings > Colors**, or ask **Configure with AI** to "put my messages in boxes".

`message_box_glow` in the same objects is `true` or `false`: a wide, soft halo of the `accent` color behind the message box, drawn back to a faint one once the chat has its first message. It is `false` in Circuit and `true` in every other theme until you change it. Set it here, in **Settings > Colors**, or ask **Configure with AI**.

`effect` in the same objects is what moves on the app's surfaces: `"builtin:blood"` in Blood, `"builtin:circuit"` in Circuit, `null` in the others. See [3D surfaces and effects](#3d-surfaces-and-effects).

| Key | Dark default | Light default | Used for |
|---|---|---|---|
| `bg_app` | `#0c0d0f` | `#e3e5e9` | The canvas behind the windows and the sidebar panel; also the top bar. |
| `bg_sidebar` | `#0c0d0f` | `#e9ebee` | The sidebar panel. |
| `bg_status` | `#0c0d0f` | `#e3e5e9` | Bottom status bar fill (the canvas). |
| `bg_panel` | `#161a20` | `#d8dce1` | Main panel behind the Home grid. |
| `bg_window` | `#17181b` | `#f7f8fa` | Session window frame and body. |
| `bg_selected` | `#0b4a39` | `#c9e6da` | Selected toggles and targets, and the background of selected text: a tint of `accent`. |
| `bg_row_selected` | `#10b98124` | `#05966924` | The selected workspace and the focused window's file in the sidebar: a faint, translucent fill. |
| `bg_file` | `#0c0d0f` | `#f3f4f6` | Frame and body of every window that is not a chat: files, terminals, Git, Usage, database and the like. |
| `bg_raised` | `#1d1e22` | `#ffffff` | Inputs, the message box, chips and popups. |
| `bg_card` | `#292a2d` | `#e4e5e6` | The result card at the end of a turn, and its files list. |
| `bg_hover` | `#26272c` | `#dde1e6` | Hover fill and your message bubbles (while `message_containers` is on); one step away from `bg_raised` and `bg_button`. |
| `bg_button` | `#1d1e22` | `#ffffff` | Chip-like buttons and dropdowns at rest. |
| `bg_button_selected` | `#00000000` | `#00000000` | The selected buttons of the top bar and the sidebar (Session, Workspace, Files). Fully transparent for a neutral look; a deep red in Blood and a deep green in Circuit. |
| `bg_active` | `#ffffff14` | `#ffffff` | The active tab and the selected part of a segmented control: a lift over its background. |
| `bg_code_inline` | `#ffffff12` | `#0000000f` | Faint fill behind inline code. |
| `bg_terminal` | `#111214` | `#eceef1` | Tool and command cards and code blocks in the chat: darker than the window around them. |
| `border` | `#ffffff17` | `#c0c5cd` | Hairlines, and the borders of dialogs and menus. |
| `border_strong` | `#3a3b41` | `#8d949f` | Border of the message input: clearly visible against `bg_hover`. |
| `border_light` | `#bfb9b9` | `#9aa1ab` | Outline of memory cards. |
| `border_card` | `#d6dae147` | `#161a1f47` | The outline of the result card. |
| `text` | `#d6dae1` | `#161a1f` | Main text. |
| `text_user` | `#b5e8d3` | `#17407a` | Your own messages in a chat: a pale teal in Abyss, plum in Sunset Light, a pale rose in Blood and a pale lime in Circuit. Follows `text` when you change that and leave this out. |
| `text_muted` | `#8a93a1` | `#4a535e` | Secondary text: hints, labels and timestamps. |
| `text_ignored` | `#6f7785` | `#5b636e` | Sidebar names of files and folders that `.gitignore` excludes: dimmer than `text`. |
| `accent` | `#059669` | `#03684c` | Brand jade; links, the focused window's ring and accent text. |
| `accent_fill` | `#047857` | `#047857` | Fill of primary buttons. |
| `accent_hover` | `#10b981` | `#065f46` | Hover and active fills of accent widgets. |
| `on_accent` | `#ffffff` | `#ffffff` | Text on primary buttons. |
| `ok` | `#34d399` | `#046b4a` | Success: check marks, the Idle status. |
| `ok_bg` | `#123b2f` | `#c7e6d8` | Muted fill behind OK-colored text (e.g. Auto: ON), avoiding a glowing solid mint. |
| `warn` | `#d29922` | `#805000` | Needs approval, steering and files with uncommitted changes. |
| `warn_bg` | `#3a2d0e` | `#f5e6bf` | Muted fill behind warning-colored text (the Computer Use pill while on). |
| `danger` | `#f85149` | `#b81e28` | Errors, failed tool calls, destructive buttons and the Stop tint. |
| `indicator_ok` | `#34d399` | `#059669` | The checks shield, and status dots, rings and usage bars: ready, passed or plenty left. |
| `indicator_spinner` | `#34d399` | `#059669` | Spinners for active sessions (tabs, sidebar and session loading). |
| `indicator_active` | `#059669` | `#059669` | Loading spinners, and the dot of a streaming session or unsaved file. |
| `indicator_warn` | `#d29922` | `#b7791f` | The same shapes when waiting on you or getting full. |
| `indicator_danger` | `#f85149` | `#d1383d` | The same shapes when failed, full or recording. |
| `indicator_idle` | `#8a93a1` | `#8a93a1` | Dots with nothing going on, and the shield while checks are off. |
| `indicator_track` | `#3a3b41` | `#c0c5cd` | The unfilled part of a ring. |
| `cache_fresh` | `#4fae8e` | `#196b4e` | Prompt-cache "N min left" text: a muted jade readable on card fills. |
| `find_match` | `#cdf3e035` | `#05966938` | Words matched by Cmd+F other than the current one (in a file, or inside the current chat message). Translucent, drawn over the text. |
| `find_current` | `#34d399` | `#34d399` | The current Cmd+F word, in files and chats: a jade fill with its text redrawn in black. |
| `find_block` | `#cdf3e02a` | `#05966924` | Cmd+F in a chat: the tint behind the current message (other matching messages are not tinted). |
| `whitespace` | `#34353a` | `#bcc1ca` | Markers for spaces and tabs in file windows (when `show_whitespace` is on): barely there. |
| `current_line` | `#ffffff0d` | `#0000000b` | The line the cursor is on in file windows: a faint band across the text. |
| `diff_add_bg` | `#1a3d2a` | `#c9e9d2` | Added lines in the diff view. |
| `diff_del_bg` | `#4b1d22` | `#f2d1ce` | Removed lines in the diff view. |
| `broadcast_bg` | `#141d29` | `#dae5f5` | Model-to-model broadcast container fill in Multi-Session views. |
| `broadcast_border` | `#2a4463` | `#7ca2d4` | Model-to-model broadcast container border in Multi-Session views. |
| `media_bg` | `#ffffff` | `#ffffff` | Background behind SVGs in chat and behind canvases in the browser. |
| `claude` | `#d97757` | `#a14726` | The Claude origin badge and avatar tint. |
| `chart_blue` | `#5193da` | `#537fbb` | Antigravity in the Usage charts. |
| `chart_orange` | `#c0784e` | `#ae5829` | Claude in the Usage charts. |
| `chart_aqua` | `#0aa78f` | `#0b8f77` | Codex in the Usage charts. |
| `chart_yellow` | `#ad7c21` | `#976c0f` | OpenCode in the Usage charts. |
| `chart_magenta` | `#be7093` | `#c1688d` | Copilot in the Usage charts. |
| `chart_green` | `#62934e` | `#468249` | Local models in the Usage charts. |
| `chart_violet` | `#897eca` | `#716ab6` | Grok in the Usage charts. |

## 3D surfaces and effects

A theme can draw one moving effect on the parts of the app below, behind their text. Name them in your own words to **Configure with AI**; the two code columns are for [writing one yourself](#write-your-own-effect).

| Part of the app | In `@on` and `@needs` | In the code | Drawn with | Active when |
|---|---|---|---|---|
| The background of the whole app, one picture behind bars, Home, the sidebar and windows | `background` | `BACKGROUND` | itself | always |
| The sidebar | `sidebar` | `SIDEBAR` | itself | always |
| A project in the sidebar | `project` | `PROJECT` | `sidebar` | it is the selected one |
| A session in the sidebar | `session` | `SESSION` | `sidebar` | it is the selected one |
| The bar at the bottom of the app | `status_bar` | `STATUS_BAR` | `sidebar` | never |
| A quota chart in the top bar (how much of a subscription is used), one for each provider that reports it | `quota` | `QUOTA` | itself | always |
| The focused chat or other window | `window` | `WINDOW` | itself | always |
| A tab of that window | `tab` | `TAB` | `window` | it is the open one |
| The message box | `message_box` | `MESSAGE_BOX` | `window` | you are typing in it |
| A message of the chat | `message` | `MESSAGE` | `window` | never |

- **Ask for one:** "make honey drip from my tabs", "let snow settle on the message box", "make the selected session glow", "fill my background with moving stars". The model writes the effect, Xade Code checks it, and it previews live. It is kept in `effects/` beside `settings.json` (backups do not include it).
- **Change it:** the model gets the code of the effect in use, even while it is off or does not work, so ask for what should differ: "slower", "gold instead of red", "only in the sidebar", "fix the effect". Like colors, the result goes to your **Custom** theme.
- **Ready-made:** `"builtin:blood"` (a heart beats beside the sidebar and pumps through long veins behind the whole app, in place of the background picture; blood gathers under each quota chart, drips onto the message box of the chat below it, gathers there and runs off its nearer side, or splashes on the bottom bar when there is none; it also gathers under the selected session and drips on the bottom bar), `"builtin:circuit"` (this computer at work, see [below](#the-circuit-theme)), `"builtin:embers"` (sparks rise in the sidebar) and `"builtin:stars"` (a slow sky behind the whole app) work in any theme. All but Circuit follow its `accent` color. Set them in **Settings > Colors > Effect**; empty it for none.
- **Turn them off:** `animations_3d` (**Settings > Appearance > 3D animations**) hides every effect and keeps the theme's `effect`. Effects also rest while another app has the focus: one that never stops stands still, and one that comes and goes is hidden until you return.

### The Circuit theme

A dark computer board behind the whole app shows how busy yours is:

- **Processor**, at the top: four by four glass blocks, higher and brighter as the cores work. Each stands for a share of all your cores.
- **Memory**, beside the sidebar, and **graphics card**, at the bottom: glass vessels filled as far as their memory is used. The fuller one is, the more bubbles rise in it and the faster. The fans turn faster as the card's memory fills and as it works, and glow with its load, so you see a local model at work.
- **Lines** between them move slowly at rest, and get brighter and faster with the load of the part they lead to: the processor's for memory, the card's for the graphics card. A provider's answer moves only the line to its server.
- **Servers** on the right: one for each provider with an open session. It fades in when you start one and out when none is left. Its line moves fast while the provider answers. Local models have none, as they run on your graphics card.
- **Colors** go from green over yellow to red as a part fills up. A server and its line turn yellow and red only with the provider's 5-hour quota, and stay green when it reports none.

On a Mac, the load of the graphics card is what goes beyond drawing the desktop, which alone keeps it awake 40 to 50% of the time. A part your system tells nothing about stays dark: on Windows that is the memory of a graphics card that is not from NVIDIA, on Linux the load and memory of one from neither NVIDIA nor AMD. The values are read twice a second while such an effect shows, stay on your computer and are never saved. With 3D animations off, or on a computer that cannot draw it in time, a still picture shows.

## Write your own effect

Set `effect` in a theme block to a `.wgsl` file (a relative path starts at the data folder). The file has one function, which gets a point of the app window and returns a color and its opacity:

```wgsl
// @on window
// @needs tab message_box
// @every 6 2

fn effect(p: vec2f) -> vec4f {
    let tab = find_surface(TAB, true);
    let y = mix(tab.max.y, find_surface(MESSAGE_BOX, false).min.y, fx.time / 2.0);
    let ball = drop_distance(p, vec2f(tab.min.x + 20.0, y), 4.0, 1.5);
    return vec4f(fx.accent.rgb, ink(ball));
}
```

In the sidebar it works the same way. This one gathers liquid under the selected session and lets one drop fall on the bottom bar:

```wgsl
// @on sidebar
// @needs session status_bar
// @every 10 5

fn effect(p: vec2f) -> vec4f {
    let row = find_surface(SESSION, true);
    let bar = find_surface(STATUS_BAR, false);
    if (row.kind == 0.0) {
        return vec4f(0.0);
    }
    let x = row.min.x + 60.0;
    let fall = (fx.time - 3.0) / 0.6;
    var cover = hang(p, row, x, select(fx.time / 3.0, 0.0, fall > 0.0), 1.0);
    if (fall > 0.0 && fall < 1.0) {
        let y = mix(row.max.y + 6.0, bar.min.y, fall * fall);
        cover = max(cover, ink(drop_distance(p, vec2f(x, y), 4.5, 1.5)));
    }
    cover = max(cover, impact(p, bar, x, fx.time - 3.6, 1.2, fx.cycle));
    return vec4f(fx.accent.rgb, cover);
}
```

- **Lines at the top:** `@on` is where it draws, `window` (the default), `sidebar`, `quota`, `background` or several. `@needs` lists what must be there, or nothing is drawn; it belongs to the `@on` above it, so an effect can ask for `tab` in the window and, after a second `@on sidebar`, for `session` there (`fx.host.kind` tells which one is being drawn). `@every 6 2` runs it for 2 seconds every 6; without it the effect never stops, which redraws the app 30 times a second while it has the focus. Each run starts at a random moment of those seconds. Like `@needs`, it belongs to the `@on` above it. `@replaces background_image`, with `@on background`, hides the background picture while the effect runs; the picture is then what shows with 3D animations off.
- **Clocks:** the window, the sidebar, the background and every quota chart always have a clock each, so what they show is never in step, even with the same numbers. Parts of one of them, such as a tab and the message box, share its clock, so a drop can fall from one and land on the other.
- **Surfaces:** `find_surface(kind, only_active)` gives the first one and `surface_at(kind, p)` the one under a point, with `kind` from the [table](#3d-surfaces-and-effects). Each has `min`, `max`, `radius` and `is_active`, and a `kind` of 0 when there is none. `fx.host` is the one being drawn on. An effect sees up to 32, only those drawn with its `@on`. `STATUS_BAR` is there only for a sidebar effect that `@needs status_bar`, which may then draw down to the bar. `QUOTA` is drawn once for every chart and holds only that one, so `find_surface(QUOTA, true)` is always the right one. It also holds `STATUS_BAR` and, when a chat's message box shows straight below the chart, that `MESSAGE_BOX` and its messages, whether the chat has the focus or not. The user moves windows and may have none, so test the box's `kind` and fall on the bar without it. What you draw passes behind windows in between and shows in a column, 80 points wider than the chart on each side, that opens to all of `fx.host` from 180 points above where it lands, and with no chart nothing is drawn. `BACKGROUND` holds itself and the `SIDEBAR`, open or collapsed, when there is one: it spans the app window, goes over the background picture, and shows wherever nothing covers it.
- **Values:** `fx.time` (seconds since the run began), `fx.cycle` (the number of the run, a seed for `hash21`), `fx.accent`, `fx.danger`, `fx.text`, `fx.background`, and `fx.pixels_per_point` (lines thinner than a pixel, `1.0 / fx.pixels_per_point`, break into dots).
- **How busy the computer is:** each value goes from 0 to 1 and glides from one reading to the next. It is -1 when this computer does not tell, so draw that part unlit, not empty.
  - `fx.load.cpu`, `fx.load.memory`, `fx.load.gpu` and `fx.load.gpu_memory`.
  - `core_count()` is the number of processor cores, up to 64 (0 until known), and `core_load(i)` the load of one, counted from 0.
  - `core_band(i, bands)`: the load of band `i` when all cores are shared out over 4 to 64 bands. Use it for a fixed number of bars or blocks, as computers have different numbers of cores.
  - `usage_color(usage)`: green, yellow from about 0.7 and red from about 0.9, for anything that fills up.
  - `fx.flow` has the same four names: clocks that run as fast as the load is high, so 1 second at full load adds 1. Use them for what moves faster under load, with `fx.time` for what it does at rest: `fract(fx.time * 0.1 + fx.flow.gpu)`. Never multiply `fx.time` by a load, which makes things jump.
- **Providers:** `fx.providers[i]`, with `i` from 0 to 5: Claude, Antigravity, Codex, OpenCode, Grok and Copilot. `provider_logo(i, at)` is the color and opacity of its logo, with `at` from 0 to 1 over a square. Each has:
  - `shown`: 1 with an open session and 0 without, fading for 3 seconds between them.
  - `busy`: 1 while one of its sessions works, and `flow`, the seconds it was.
  - `quota`: how much of its 5-hour quota is used, from 0 to 1, or -1 when it reports none.

  `provider_place(i)` is where one stands among those shown (`x`, from 0) and how many there are (`y`). Both glide as one comes or goes, so place a row of them by it.
- **Fit any window:** what is placed by a surface (`find_surface`) moves with it. Draw a scene or figure of its own with these, never at fixed positions or sizes, so it adapts when the window or the sidebar changes:
  - `fit(p, at, lean, size)`: places a figure on `fx.host`. Its radius is `size` of the host's shorter side, and its middle is at the point `at`, `lean` radii further, but never so near a border that it is cut off. It returns a `Fit`: `p` (the pixel from the middle, where 1 is the radius; draw with it), `size` (the radius in points), and `before` and `after` (how far the host goes to the left and top, and to the right and bottom, measured like `p`).
  - `stretch(x, reach, drawn)`: for what leaves the figure, such as a vein or a branch. Drawn `drawn` long, it ends at `reach`, usually `after.x` of the fit. Use the returned `x` in place of yours.
- **Helpers for shapes:** each distance is negative inside, and `ink(distance)` turns it into opacity.
  - `surface_distance(p, surface)`: to a surface's edge.
  - `drop_distance(p, at, radius, stretch)`: to a drop; a `stretch` above 1 draws its tail out.
- **Helpers for liquid:** each returns opacity, for any `t`.
  - `hang(p, surface, x, full, size)`: liquid under a surface's bottom border, gathering at `x` as `full` goes from 0 to 1. Let a drop go at 1.
  - `impact(p, surface, x, t, size, seed)`: a drop landing on a surface's top border: `splash` with a crown and a wet line.
  - `splash(p, at, t, size, seed)`: droplets thrown up from a point, `t` seconds after an impact.
  - `run_off(p, surface, from_x, t, lasts, size)`: liquid that gathers on a surface's top border at `from_x`, then creeps to the nearer side, drips down it and is gone after `lasts` seconds. Give it 5 seconds or more, so it is seen gathering.
  - `puddle(p, surface, from_x, full, t, lasts, size)`: the same liquid, filled by you. While `t` is negative it rests, `full` from 0 to 1; at 0 it breaks loose and is gone `lasts` seconds later. Raise `full` with every drop that lands.
- **Helpers for borders:** `border_path(p, surface, from_x, side)` gives how far `p` is along the border, from the top at `from_x` round one corner and down, and how far outside it. `nearer_side(surface, x)` is that `side`: -1 left, 1 right.
- **Helpers for noise:** `hash21(p)`, `noise(p)` and `fbm(p)`, from 0 to 1. `cells(p)` gives cells about 1 across, 0 on the walls between them and more towards their middles: webs, skin, cracks.
- **Limits:** no loops, bindings or entry points, and a cap on the work per pixel, so an effect cannot freeze the app. Before it is shown, Xade Code also times it on your graphics card and leaves it off if it would take over 8 ms of a frame on your screen. On a slower computer a `background` effect is first drawn with fewer pixels and enlarged, and left off only if that is not enough. Effects need Vulkan on Linux: with OpenGL only, as in many virtual machines, they stay off and the picture shows. Behind messages it is at most 45% opaque, and 85% as `background`, for small spots only: people read over it. A mistake shows in the status bar with its line.
- **Try changes:** save `settings.json` again to reload the file. Files and diffs never show effects. Terminals show only the one behind the whole app, as much of it as `terminal_transparency` says.
