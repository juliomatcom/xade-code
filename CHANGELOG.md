# Changelog

## 0.76.2 - 2027-01-02

### Improvements 🙌
- **Nothing under the reply while an agent writes**: the working lines, and the empty space they used to hold, are gone while any agent is writing its reply. They come back a second after the text stops.

## 0.76.1 - 2027-01-01

### New ✨
- **Xade Code as an app on your phone**: on Android, the phone page offers to install itself, so it opens from your home screen in its own window. If you dismiss the offer, it stays in the page menu, and the website menu offers it too.
- **A light theme on the phone**: the page now follows your phone's light or dark setting, and you can pick Light or Dark in the page menu, for example to read outdoors.

### Improvements 🙌
- **A new chat on the phone is no longer a blank page**: it greets you with the icon of the CLI you are talking to, or of every teammate with its role, like the desktop does.
- **More room for the chat on the phone**: the top bar and the team tabs are a little shorter, and messages fade out smoothly at the top and bottom of the chat instead of being cut off.
- **Less text fades away on the phone**: the fade at the top and bottom of the chat is much shorter.
- **A cleaner phone menu**: items are grouped in a clearer order, with simple icons that show at once.

### Bug Fixes 🐛
- **The start buttons no longer look pressed**: the solo and team buttons in the top bar are now plain buttons of their own, instead of looking like switches that are turned on.
- **A new chat on the phone keeps updating**: switching away and back before your first message no longer leaves it stuck, with your message and the reply only showing after reopening it.
- **Your message shows as soon as you send it from the phone**: it no longer takes seconds to appear while the CLI starts.

## 0.76.0 - 2027-01-01

### New ✨
- **Start a solo session or your team with one click each**: the top bar now has two buttons side by side, one named after your model and one after your team. The team button starts the team you last used in that project, and its arrow starts another one. The arrow beside the solo button opens the same model picker as the message box, and the next sessions start on what you pick. The sidebar, the **+** beside tabs and the phone's New chat work the same way, and New chat on the phone now shows and sets the thinking level too. On the desktop, **Cmd+Shift+N** now starts your last team instead of opening the dialog. If a team member's CLI or model is not available, the team opens in the dialog so you can change it.

### Improvements 🙌
- **A clearer first launch**: if you already used a CLI before installing Xade, new sessions start on the one you used last instead of the first one installed, and the session list shows an **Open a folder** button until a project is open. The model you pick beside the solo button is now remembered after a restart, even if you have not sent a message yet.
- **Square menus everywhere**: the highlighted row in menus, dropdowns and right-click menus is now a plain rectangle that matches the menu around it. The team menus use the same rows and check mark as the model picker.
- **A slimmer header on the phone web app**: the three bars are now two. The session title and the connection dot share the top bar, Auto is a rocket icon, and Close session is in the menu.
- **The phone web app shows the same working line as the desktop**: each working agent gets a line with its hopping icon, what it is doing and for how long, in place of the old “Thinking…” text and jumping icon.

### Bug Fixes 🐛
- **Phone web app background no longer breaks after reopening the browser**: the animated grid could come back shrunk into a corner, with grey bars and dashed lines across the screen.

## 0.75.3 - 2027-01-01

### Improvements 🙌
- **See what each agent is doing while it works**: each working agent gets its own line with its jumping icon, with its name and role in a team, what it is doing and for how long. It steps aside while the reply is streaming, and its space is kept, so the chat no longer jumps while an agent thinks, runs tools and replies.
- **A team's Lead can steer a working teammate mid-turn**: with `<broadcast to="@handle" steer="true">`, the Lead can stop or correct work in progress or announce a change even when messages between team agents are set to Queue.
- **Teammates report back to the Lead**: when a teammate finishes a turn from the Lead without broadcasting, it gets one reminder to send its results or blockers to the Lead. The reminder stays out of the Team feed and does not count as a broadcast round.
- **Checks through pipes report the real result**: a failing test behind `| tail`, `| grep` or another pipe stays red instead of turning green, and a filtered check that ran no tests no longer passes. This works on Linux, macOS (including `zsh`), and Windows, and tool cards show which shell engine ran each command (`Bash (brush)`, `Bash (mvdan)`, or `Bash (host)`). When Xade cannot verify all checks for a session (an unsupported agent or **Verify checks** turned off in Settings), the result card shows a small info icon explaining why.

### Bug Fixes 🐛
- **Accept & Enable Auto now takes effect during the same turn in OpenCode**: clicking **Accept & Enable Auto** mid-turn stops further permission prompts right away instead of waiting for the next turn, while still respecting any `deny` rules in your OpenCode config.
- **Windows check commands are recognized more reliably**: checks invoked through Windows paths or `.exe`/`.cmd`/`.bat` suffixes are now detected on result cards, and models are instructed to report the exact command they ran verbatim so quoting mismatches no longer break verification.

## 0.74.2 - 2026-12-30

### Bug Fixes 🐛
- **Long pasted logs and file paths no longer push chat text past the left edge.**

## 0.74.1 - 2026-12-30

### Bug Fixes 🐛
- **The file tree no longer stays yellow** after you commit from a terminal, an agent or another session. A slow `git status` also no longer clears the colors of files that are still changed.

## 0.74.0 - 2026-12-30

### New ✨
- **Team roles and Lead routing**: give members of a saved team a role such as Lead, Planner, Builder, Reviewer or Researcher, or type your own. A team with a Lead has teammates report to the Lead, lets the Lead assign work to teammates by name, and opens chats with the Lead selected in **To:**. The Teams dialog gains a **Role** column, a **Duplicate** button for members, a **What the team is told** preview for instructions, a hint when roles have no Lead, and warnings for handles that are not in the team.
- **Team styles and starter templates**: choose **Lead directs**, **Plan together first**, or **Open discussion** for a saved team in its Members tab, with a small picture showing who talks to whom. **Lead directs** has the Lead hand out the work, **Plan together first** has the Lead, Planner and Reviewer agree on a plan before Builders start, and **Open discussion** lets teammates message each other directly by name even when the team has a Lead. **New** now opens starter templates (**Lead + Builder**, **Lead + Reviewer + Builder**, **Parallel Builders**, **Brainstorm**, and **Blank**) that fill an editable draft. A team's style is kept when it is saved, edited or copied and is carried into each chat started from it. In a Multi-Session, the Lead's tab now comes right after **Team**, and an empty Team chat shows its members as large icons with a small star on the Lead and a role badge below each member.
- **New Multi-Session starts with a Lead + Builder**: a new Multi-Session chat now opens with the **Lead + Builder** starter template already chosen, so messages sent without naming a teammate go to the Lead. Pick **Blank** under **Starter templates** in the New Multi-Session dialog for the old setup where everyone sees unaddressed messages; you can also switch templates, edit each member's role, and set the team's style and Builder copies there.
- **Shorter handles, and your own instructions for one-off teams**: members of new teams are now called `@opus` or `@sonnet`, with a number only on repeats (`@opus-2`); teams you already saved keep their handles. You can also rename members in the New Multi-Session dialog, and pick **Blank** there to write instructions for that chat only.
- **Builders work in their own copies**: each Builder in a team can now work in a separate copy of your project (a git worktree), so Builders never overwrite each other. Turn on **Builders use their own copy** in the team's Members tab or in the New Multi-Session dialog; it turns on by itself with two or more Builders. When a Builder's work is ready, the Lead lands it or you click **Land** on its Result Card: the changes arrive in your main folder uncommitted, and your commits and branches are never touched. If the work conflicts, your main folder stays as it was and the Builder gets the conflict to fix. Ignored files such as `.env` and `node_modules` are not copied.
- **Free the space the copies use**: the copies live in `<Xade data folder>/worktrees`. Remove one from its landed Result Card, or clean up all of them in **Settings > General**, which also shows their disk space. Work that has not landed is never deleted.
- **Save images from the chat**: point at any picture in a conversation, such as an attachment, a drawing or a screenshot in a result card, and click the download button in its top right corner to save it where you want. The full-size view has the same button.
- **Automatic checks after a clean turn**: in projects that use git, when a turn changes supported files and the model did not already check them, Xade runs `xade check` on those files and shows the result on the turn's card. Files the model already checked are skipped, Helm and Jinja templates are skipped, and a failure only appears on the card with its Fix button; the model is never messaged automatically.

## 0.73.0 - 2026-12-29

### New ✨
- **Change provider inside a session**: pick a model from another provider in the model button and the same session continues there with the conversation so far. Switching back to an earlier provider resumes its own conversation with only the messages it missed. **Configure with AI** uses the same button.
- **Model and thinking in one button**: the button under the message box now shows the agent, model and thinking level together (such as **Opus · High**). Click it to search models and adjust thinking effort with a slider that shifts to yellow on High and red above High.

## 0.72.0 - 2026-12-29

### New ✨
- **Drag and drop files**: drag files or folders from the sidebar or your file manager (including on Wayland) onto a chat window or tab to attach them, or drop a text file or image onto any other window to open it in a new tab.
- **Message box glow**: a wide, soft halo of the theme's accent color lights up the background behind the box you type in, and draws back once the chat has started. It is on in every theme but Circuit; turn it on or off for any theme in **Settings > Colors**.

### Improvements 🙌
- **A blacker Dark theme**: the sidebar, files, terminals and the Git, Usage and database windows now share the background's black, so chats stand out. Colors you picked yourself stay as they are.

### Bug Fixes 🐛
- **Hidden sidebar**: the right edge of the narrow icon bar is no longer cut off.
- **Readable greeting**: the line that welcomes you to an empty chat now sits on the same glass backing as messages when **Message containers** is on, so it stays legible over a busy background such as Circuit.

## 0.71.1 - 2026-12-29

### Bug Fixes 🐛
- **Right-aligned message bubbles**: in themes with message boxes, such as Circuit, short messages you send now hug their text on the right instead of stretching across the chat column.

## 0.71.0 - 2026-12-29

### New ✨
- **Circuit theme**: a dark circuit board behind the app shows how busy your computer is. The processor's blocks rise with its load, memory and graphics card fill with bubbling liquid, the fans speed up with your local models, and each provider with an open session has its own server, whose line moves while it answers. Colors go from green to yellow to red as a part, or a provider's 5-hour quota, fills up. Choose it in the **Theme** menu.
- **Themes that know your computer**: any moving effect, also one you ask **Configure with AI** for, can now show the load of the processor, memory and graphics card, and what each provider is doing. The numbers stay on your computer and are never saved.

## 0.70.2 - 2026-12-28

### Bug Fixes 🐛
- **Chats stay inside their column**: a shader with many sliders no longer pushes the messages after it past the edge of the window. Its sliders now continue on the next line.

## 0.70.1 - 2026-12-28

### Improvements 🙌
- **No boxes behind messages**: chats in every theme now show only the text, with yours on the right in a color of its own. Bring the boxes back with **Message containers** in **Settings > Colors**.
- **Softer sun in Sunset Light**: the middle of the picture is less bright, so text over it is easier to read.

### Bug Fixes 🐛
- **Blood no longer breaks the app on computers without Vulkan**: where Xade draws with OpenGL, as in many Linux virtual machines, moving effects stay off and the theme's picture shows instead.
- **Theme previews follow your message color**: changing only that color now updates the picture in the **Theme** menu.

## 0.70.0 - 2026-12-28

### New ✨
- **Color for selected buttons**: a theme can now color the selected buttons of the top bar and the sidebar, in **Settings > Colors**, `settings.json` or with **Configure with AI**. In Blood they are red.

### Improvements 🙌
- **Easier to read chats**: in every theme, messages, team chats and the message box now share one centered column instead of stretching across a wide window.
- **Matching pills**: small badges and buttons in chats, such as **Show all** and **Steering**, now have the same size and neutral look.

### Bug Fixes 🐛
- **Your messages stay on the right**: in themes without message boxes, such as Blood, short messages with a badge, a list or an attached image no longer jump to the left, and team messages follow the same rule.

## 0.69.0 - 2026-12-28

### New ✨
- **Moving themes**: a theme can now draw 3D effects on the app: its background, the sidebar, projects, sessions, tabs, chats, the message box and the quota charts. Ask **Configure with AI** for one ("make honey drip from my tabs", "fill my background with moving stars"), pick a ready-made one in **Settings > Colors > Effect**, or write your own.
- **Blood comes alive**: a heart beats behind the app and pumps through long veins, while blood gathers under your quota charts and the selected session, drips and splashes.
- **Chats without message boxes**: any theme can remove the boxes behind messages and give yours a color of their own, in **Settings > Colors**, `settings.json` or with **Configure with AI**. Blood does both.

### Improvements 🙌
- **One switch for 3D animations**: **Settings > Appearance > 3D animations** turns off every effect and the check vessel, whatever the theme. It replaces the check vessel setting and keeps your choice.
- **Sending while running, in one place**: the Queue or Steer settings for single sessions and teams now sit together in **Settings > Chat**.

### Bug Fixes 🐛
- **Graphics problems no longer close the app**: Xade recovers from graphics errors, and when it cannot, it reopens once and keeps a copy of your unsaved files.

## 0.68.0 - 2026-12-28

### New ✨
- **Remote Auto toggle**: the Remote Relay page now has an Auto switch in the session header, so you can turn Auto on or off from your phone and see the same state on the desktop.
- **Team target pills on the phone**: in a multi-model team, a row of pills above the message box (`All` or a teammate's `@handle`) lets you aim prompts at one member without typing the prefix, staying selected until you change it.

### Bug Fixes 🐛
- **Several permission prompts on the phone**: answering one permission no longer hides the others still waiting, so the agent no longer gets stuck.

## 0.67.0 - 2026-12-28

### New ✨
- **Blood theme**: a new black and crimson theme with faint veins behind your windows. Pick it from **Theme** in the top-left menu.

## 0.66.0 - 2026-12-28

### New ✨
- **Run all checks in one click**: a Play button next to the check counts on the latest card runs every check that is not green, one after another. Click its spinner to cancel.

### Improvements 🙌
- **Clear liquid in the check vessel**: the part that used to look empty (checks that are out of date, skipped, not run or still running) now holds clear, bubbling liquid that swirls into the green and red, and all liquid fills the whole height of the vessel.

## 0.65.1 - 2026-12-27

### Bug Fixes 🐛
- **Checks in temporary folders recognized on macOS**: a check that reaches your workspace through `/tmp`, `/var` or `/etc` instead of `/private/tmp`, `/private/var` or `/private/etc` (or the other way around) is no longer marked as running in a different folder.

## 0.65.0 - 2026-12-27

### Improvements 🙌
- **Proportional check vessel with underwater sway and directional flow**: the check card's crystal vessel now splits into equal parts per check—green for confirmed passes, red for failures, and empty for skipped, stale, unconfirmed, or running checks. It flows in the direction of change as checks update (rightward as green grows, leftward as red takes over) and keeps flowing when full of one color, while partial or mixed vessels sway and simmer gently.
- **Check cards show the folder and branch where checks ran**: expanded check cards now show the folder and git branch captured when the checks ran inline on the footer row, so switching branches later never rewrites older cards.

### Bug Fixes 🐛
- **Accurate check validation and Play reruns across git worktrees**: checks run in another worktree or external folder now show an amber folder mark, skip workspace-root freshness checks (while still flagging same-turn edits under that folder), and run Play in the right directory (reporting a missing folder cleanly if the worktree was deleted). Running checks in the main checkout when all edits were made in a worktree now warns instead of counting as green.

## 0.64.0 - 2026-12-27

### New ✨
- **Mid-turn team corrections**: turn on **Team sending while running → Steer** in **Settings > Chat** (off by default) and a teammate can send `<broadcast to="@handle" steer="true">` to correct a working teammate mid-turn instead of waiting for its turn to end. Steered messages, and queued prompts, show a clear padded **Steering** / **Queued** badge in the Team feed and member tabs; ordinary team broadcasts still wait.
- **Steer any waiting team message**: click the **Queued** pill on a waiting Team feed prompt or broadcast to send it now—working teammates read it mid-turn, idle ones start, and the pill changes to **Steer** on hover.

### Bug Fixes 🐛
- **Exact conversation copy**: copying selected text from a conversation now copies only the highlighted characters, without pulling in adjacent words or inserting extra spaces around formatted text.

## 0.63.3 - 2026-12-27

### Fixes 🐞
- **Faster diffs for files with very long lines**: opening a file diff with very long lines (such as prose Markdown or minified files) no longer freezes the app, while still highlighting changed words.

## 0.63.2 - 2026-12-27

### Improvements 🙌
- **Expanded check cards show who ran the checks and when**: when a turn ran checks, the bottom row of its expanded card shows the CLI icon, exact model, completion date and time, and when you last reran one with Play.
- **Fix failed drafts into the message box**: clicking **Fix failed** now places its prompt in the composer so you can edit it before sending, instead of sending immediately.
- **Realistic GPU crystal check vessel**: the card vessel now renders as a full-width 3D glass tube with flowing liquid, swirling color transitions when a result changes, and 60 fps motion while focused (30 fps unfocused); if the graphics driver cannot draw it, the vessel is hidden and its setting is disabled.

### Fixes 🐞
- **Play finds your shell tools on macOS and Linux**: local check reruns now pick up tools installed through your shell setup (such as `cargo`, Homebrew, `nvm`, or `mise`) when Xade is opened as a desktop app, and show the failing command's error directly under the check with an **Ask agent to run it** fallback button when a check cannot be started locally.
- **Replaying checks from subfolders works reliably**: check instructions now ask agents to report commands that run from the workspace root (with `cd <dir> &&` when run in a subfolder), so clicking Play no longer fails when a check belongs to a subpackage. Check matching also avoids duplicate failed rows and prevents a passing check in one subfolder from marking another subfolder green.
- **Rewind button text alignment**: centered the **Rewind** button label beside message timestamps.

## 0.63.1 - 2026-12-27

### Improvements 🙌
- **Play runs checks directly without spending a turn**: clicking the Play button on a check row now runs the command directly in Xade (using the session's folder and Xade's built-in validator for plain `xade check` commands) instead of sending a message to the agent. Results persist across restarts, clicking the spinner cancels a running check, clicking the row opens the fresh output, and skipped checks without a command no longer show a Play button.
- **Out-of-date check tooltips explain why**: hovering an out-of-date check now states whether source files changed, only lockfiles changed, or the result couldn't be confirmed after a restart.
- **Every turn that ran checks gets the full card**: the newest turn that ran checks now shows the crystal vessel, Play, and Fix failed—even if it changed only docs or no files.

## 0.63.0 - 2026-12-26

### New ✨
- **Run any non-green check in one click**: when the agent is idle, the latest result card shows a quiet play button on every check that has not passed (failed, out of date, not run, or unconfirmed). Clicking it asks the agent that produced the card to run just that check, swaps the play button for a spinner while it runs, and updates the row in place with the new result without touching your draft. **Fix failed** now uses the same muted style at rest and turns green on hover.

### Improvements 🙌
- **Single nonstop crystal check vessel**: the latest result card now displays one crystal check vessel at the bottom of its first row (visible whether open or closed, instead of one per check row) so expanded check lists stay compact. It flows continuously while visible with ~90% filled rippling waves, turns green when all finished checks pass, red when any fails, empty when out of date or loading, holds smoothly at half-full while a check runs, and mixes smoothly left-to-right on color changes.
- **Loading checks on startup**: after a restart, result cards show **Loading checks…** while Xade compares your working tree instead of briefly flashing passing checks as out of date.

## 0.62.0 - 2026-12-26

### New ✨
- **Check vessels**: in an opened result card, every check row has a crystal tube under it that fills green when the check passed and red when it failed, and stays empty otherwise (skipped, out of date, or not confirmed). The liquid moves while the pointer is over the rows. On by default; turn it off with **Check vessels** in **Settings > Chat**.

### Improvements 🙌
- **Xade signs checked results**: the result card with checks is now signed by the Xade icon, outlined like the agent icons, instead of the shield. It fades while checks are off. The composer's shield switch is unchanged.

## 0.61.0 - 2026-12-25

### New ✨
- **Built-in file checks**: `xade check <paths>` checks Markdown (frontmatter and local links), GitHub Actions workflows, YAML, JSON/JSONC, TOML and shell files, and `xade fmt` formats Markdown files in place (or lists what would change with `--check`). Agents can run the same checks themselves with Xade's built-in `xade_check` tool after editing those files instead of running a whole test suite; it works with Claude, Codex, OpenCode, Antigravity, Copilot and local models. Copilot hasn't been tested live yet, and Grok doesn't have the tool yet.
- **Format Markdown in the editor**: the **Format** button in a Markdown file window formats the buffer with the same formatter as `xade fmt`, including unsaved changes, without saving the file. One undo restores the previous text, and an already formatted file stays clean. Tables are left as you wrote them.
- **Format Markdown on save**: saving a Markdown file now tidies the lines you changed and leaves the rest of the file alone. On by default; turn it off in **Settings > Editor**.

### Bug Fixes 🐛
- **Checks stay green when only timestamps change**: switching a branch away and back, or undoing an edit to the same files, no longer leaves passing checks marked **Out of date**, and quick `xade_check` calls now keep their proof too. Files ignored by git (such as `.env`) are outside this proof.
- **The mic no longer disappears on the phone**: the remote page now keeps the voice button visible while the agent is working and after you have typed something, so you can dictate a follow-up or add to a draft.

## 0.60.0 - 2026-12-25

### New ✨
- **Fix failed checks in one click**: expanded result cards with failing checks now show a **Fix failed** button that asks the agent to re-run them, identify which failures come from the current changes, and fix only those without weakening tests.
- **Click to inspect check output**: click any observed check row in an expanded result card to open its full command and output in an editor window, and hover to see how long the command took.
- **Red-to-green indicator**: when a check fails earlier in a turn and later passes, the expanded row notes `was failing` so you can see the test caught the bug before passing.
- **Subagent checks count as proof**: checks run by foreground Claude subagents in the same workspace are now verified on the turn's result card.

### Improvements 🙌
- **Much faster result cards**: expanding large result cards and scrolling long file lists is significantly smoother.
- **Verified passes survive restarts and catch outside edits**: Xade now fingerprints your working tree in the background when checks pass, so green checks stay green across app restarts when nothing changed and flip to out of date if files are edited outside Xade.
- **Broader check recognition & provider accuracy**: Grok and Copilot shell exit codes are now verified directly, and more linters, typecheckers, and test runners (`cargo fmt --check`, `bun`, `deno`, `eslint`, `biome`, `prettier --check`, `ruff`, `mypy`, `pyright`, `golangci-lint`, `just`, `uv run`, and more) are recognized automatically.

### Bug Fixes 🐛
- **Lockfile updates no longer mark checks out of date**: commands that refresh a lockfile (such as `Cargo.lock`) while running checks keep their passing results fresh on both desktop and phone.
- **More accurate pass/fail verification**: redirected commands (`2>&1`, `&>`) and quoted pipes no longer downgrade verified passes to unconfirmed, passing exit-0 checks aren't falsely marked failed by log text, test runs that execute zero tests no longer pass as green, and **Checks off** is disabled while a session is busy.

## 0.59.0 - 2026-12-25

### New ✨
- **Font zoom shortcuts**: zoom text in, out, or back to default with `Cmd+=`, `Cmd+-`, and `Cmd+0` (or from the **Window** menu), updating `font_size` in `settings.json`.
- **Theme previews**: the **Theme** menu now shows a color swatch beside each theme and a miniature app preview on hover before you switch.
- **File type icons**: files in the sidebar tree and on editor tabs now show distinct icons by file type.
- **Editor gutter change marks**: open files in a git repo show added, modified, and deleted line markers beside the line numbers.
- **One-click merge conflict resolution**: conflict blocks (`<<<<<<<` / `=======` / `>>>>>>>`) in file editors are highlighted with **Accept current**, **Accept incoming**, and **Accept both** buttons (single-step undo, never auto-saves or stages).

### Improvements 🙌
- **Word-level diff highlights**: modified lines in the diff viewer now highlight the changed words instead of scattered characters.
- **Cleaner multi-line check scripts**: multi-line shell commands on the result card now show as a compact `script (N lines)` label instead of a clipped first line or long hover tooltip. Click it to read the full script in a syntax-highlighted editor window.

## 0.58.3 - 2026-12-24

### Improvements 🙌
- **Crisper checks shield**: the checks shield in the chat and next to the message box is now drawn with a high-contrast checkmark so it stays sharp on light and dark themes and over any background picture.
- **More readable preview buttons**: secondary buttons on canvas cards and preview windows now use the regular button size.

## 0.58.2 - 2026-12-24

### Bug Fixes 🐛
- **Result cards stay put**: a finished turn's card no longer disappears when Claude carries on by itself after a background check. If that follow-up changes files, it gets its own card, on your computer and your phone.
- **Checks no longer go out of date by mistake**: deleting or renaming a file before a check starts no longer marks its result as out of date.

## 0.58.1 - 2026-12-24

### Improvements 🙌
- **Checks speak in the chat**: a result card with checks now sits beside a shield, the way a reply sits beside its CLI's logo, and every turn card lines up with the reply above it. The shield has the same black outline as the logos and follows your theme's indicator colors. Turn checks on or off with the shield next to the message box; the one in the chat is no longer a button.
- **Commands easier to read**: in an open result card, each check's command is highlighted on its own background.
- **Bigger checks switch**: the shield next to the message box is larger.

### Bug Fixes 🐛
- **Opening a session keeps your windows**: its tab, or new window, appears at once with a loading spinner, instead of the windows giving way to "Opening session…". A session that cannot be opened closes its tab and says why, and one you close while it loads stays closed.
- **Dots, spinners and rings on light themes**: status dots, loading spinners, the context ring and the usage bars are no longer nearly black or dark gray. Their colors are now theme settings of their own, the `indicator_*` keys under **Settings > Colors**; dark themes look as before.
- **See-through cards on light themes**: over a background picture the result card now lets it through, like the replies around it, instead of looking solid white.
- **One loading ring**: checks still running show a single ring before their count on the result card, on your computer and your phone.

## 0.58.0 - 2026-12-24

### New ✨
- **Background checks report back**: a check still running when a turn ends now spins on the result card, on your computer and your phone, then shows whether it passed or failed.

### Improvements 🙌
- **Checks counted on the result card**: the closed card now counts checks by status (failed, running, passed and so on) instead of listing their names, on your computer and your phone. Hover over it on your computer, or open the card, to see the names. On your computer the card widens to fit the counts, and they scroll sideways only when the window is too narrow (on your phone they scroll when they do not fit). On your computer the open card has a line between checks and files.
- **Cleaner team tabs**: teammate tabs in a team window show the name without the `@`.

## 0.57.2 - 2026-12-24

### Improvements 🙌
- **Tool calls grouped on your phone**: several tool calls in a row show as one row, like on your computer, with failures counted while it is closed.

### Bug Fixes 🐛
- **Fewer false alarms on the result card**: a command printing `failed=0` no longer counts as a failure, and a check run right after a reformat in the same batch is no longer shown as out of date.

## 0.57.1 - 2026-12-24

### Improvements 🙌
- **One icon for review**: the review button at the top of the window now shows the same eye as the one on the result card.

### Bug Fixes 🐛
- **Text stays inside the chat**: scrolling a chat no longer draws a card's title over the tabs and the window header.

## 0.57.0 - 2026-12-24

### New ✨
- **Result cards on your phone**: each finished turn shows its checks, changed files and picture, with a Before/After switch when there is a pair and a count of extra checks hidden on the summary row.
- **Pictures on your phone**: chats, attachments and result cards show the pictures your computer shows. Tap one for full screen; files, live-page snapshots and web images load through your computer with its usual limits, while Computer Use screenshots and tool-result images stay on the desktop.
- **File changes survive a restart**: reopening a chat or team shows the files each turn changed, including changes made by scripts (for turns recorded from this version on).
- **Unknown file changes**: files changed outside a model's tool calls (for example by you, another app or a background process) are marked `unknown` on the result card.

### Improvements 🙌
- **Calmer result card row**: the colored dot alone shows how each check went, next to its plain name. Hover or open the card for the words.
- **Toggle Checks in the menu**: the **Sessions** menu can turn checks on or off for the focused chat or the whole team.

### Bug Fixes 🐛
- **Close is always the X in the top right corner**: zoomed pictures and the diff windows now use the same X as the rest of the app, and **Mark what looks wrong** lines up with it.
- **Whole rings on the result card**: the ring beside a check that has not run is no longer cut on one side, and matches the size of the dots.
- **Remote page shows when it is reconnecting**: coming back to the page now says **Reconnecting…** until your computer answers, instead of **Paused**.

## 0.56.0 - 2026-12-24

### New ✨
- **`@` for models, `#` for files**: type `@` to message one model in a team and `#` to add a file. Saved teams and old chats keep working.

## 0.55.1 - 2026-12-24

### Improvements 🙌
- **Result card**: click anywhere on the summary row to open or close it, with clearer contrast, a cleaner max width on wide windows, and customizable card colors in **Settings > Colors** (`bg_card`, `border_card`).

### Bug Fixes 🐛
- **Checks stay confirmed after a quick follow-up**: sending a message while an agent's checks are still running no longer splits the turn or leaves those checks marked unconfirmed.

## 0.55.0 - 2026-12-24

### New ✨
- **Result card**: when a model changes code, its turn ends with one card: a picture when there is one, the files changed with their added and removed lines, and the checks it ran with a green or red mark. Rows stay collapsed until you open them. A check is green only when Xade saw it pass; one it could not confirm says so.
- **Mark what looks wrong**: open a picture or a live page, click the spot or drag a box around it, and say what to change. Xade drafts a message with the marked picture for you to review and send.
- **Live pages in chat**: small apps and pages a model draws now show as a picture in the conversation. Click one to use it right there, with your mouse and keyboard.
- **Preview window**: open a result's picture or page in its own tab, next to the chat.
- **Checks switch**: the shield button next to the message box turns tests, builds and linters on or off for a chat or a whole team. New chats start with checks on; change that in **Settings > Chat**.

### Improvements 🙌
- **Models keep their instructions in long chats**: team instructions, shared memory and what Xade can show now reach Claude, Codex, OpenCode, Antigravity and Local AI as standing instructions instead of part of your first message.
- **Rich output is built in**: every model now always knows it can draw diagrams, pages and shader views, so the **Rich output note** setting is gone. If you had edited that file, it stays on disk but is no longer used.
- **No limit on team conversations by default**: models in a Multi-Session no longer pause after a set number of rounds. If you had saved a limit it still applies; clear it in **Settings > Chat**.
- **Changed-files cards include shell edits and shared files**: the card now includes files written by shell commands, and marks files another session may also have changed as shared.

### Bug Fixes 🐛
- **Replies no longer break in the middle of a sentence**: with Antigravity, Grok, Copilot and OpenCode, a command finishing while the model was writing could split its text, or a link, into two messages.

## 0.54.0 - 2026-12-23

### Improvements 🙌
- **Sharper model icons on light themes**: each CLI's icon now has the same thin black outline on every theme, and keeps its own colors.

## 0.53.1 - 2026-12-23

### Bug Fixes 🐛
- **Installing and updating work while a release is still publishing**: if the latest release has no build for your computer yet, the installer now downloads the newest one that does.
- **Reopens where you left off**: Xade now comes back on the tab and split pane you last selected. Before, a chat that finished loading later could take over the selection.

## 0.53.0 - 2026-12-22

### New ✨
- **Live shader views in chat**: models can now answer with interactive graphics that run right in the conversation, such as water you can touch, fire, particles or a simulation that explains an idea. Just ask for one, click the picture to run it, then use your mouse and its sliders. It works with every model, in single sessions and Multi-Sessions.
- **Capture and Fix**: **Capture** attaches a picture of a shader view to your next message. When a shader has an error, **Fix** drafts a message asking the model to repair it. Neither sends anything until you do.
- **Safe by design**: a shader view starts only when you click it, runs in its own process without access to your files or the network, and is stopped if it takes too long. Computers without a graphics card can use a software renderer where one is available.

## 0.52.0 - 2026-12-22

### New ✨
- **Configure with AI**: describe the settings you want changed in plain language and preview visual changes live before saving. Open the panel from the top-left menu, the Settings window, or `/config [request]` in any chat (including Multi-Session with `#member /config ...`). Undo, revert or save when ready; when a setting isn't supported yet, open a prefilled GitHub feature request in one click.
- **Background images**: put one picture behind the whole app, from the sidebar to your chats. Ask **Configure with AI** to find one on the internet or draw one to match your theme, or set your own file or web address in **Settings > Colors**. Pictures are dimmed so text stays readable, and **Settings > Appearance > Terminal transparency** sets how much shows through terminals.
- **Abyss theme**: a new deep-sea theme with glowing jellyfish behind your windows. Pick it from **Theme** in the top-left menu.
- **Sunset Light theme**: the light colors with a soft sunset glow fading into blue sky behind the whole app. Pick it from **Theme** in the top-left menu.
- **Clearer model icons**: each CLI's icon now has a thin outline, black on dark themes and white on light ones, so it stands out on every theme and background.
- **Custom theme**: a look you make with **Configure with AI** is saved as **Custom** in the Theme menu, so the built-in themes stay as they were. Start one from **Theme > Make with AI** in the top-left menu.

### Bug Fixes 🐛
- **Remember the active tab per window**: switching tabs by clicking, using shortcuts, or picking an open window now saves the active tab in each pane so Xade reopens on the last tab you were viewing.

## 0.51.4 - 2026-12-22

### Bug Fixes 🐛
- **Update is offered only when it's ready for your computer**: the Install button no longer appears for a new release that doesn't yet have a build for your platform, such as an Apple Silicon build when you're on an Intel Mac.

## 0.51.3 - 2026-12-22

### Bug Fixes 🐛
- **Full-path file links in chat open again**: clicking one now opens the file in the editor, including on macOS when the path's letter case or a linked folder differs from the session's folder, or the file is outside it. A link to a folder opens it in your file manager.

## 0.51.2 - 2026-12-22

### Improvements 🙌
- **More reliable CLI updates**: **Update** now reruns the official installer for Claude Code, Codex, Grok, OpenCode and Copilot when that installer is how you got them, the same as installing again. CLIs installed another way, and Antigravity, still use their own update command.
- **Errors name the session**: when a session fails to open, the error shows its name, agent, folder and ID, ready to copy or report.

### Bug Fixes 🐛
- **No more "session not found" at startup**: a new session you never sent anything to is no longer saved for reopening.

## 0.51.1 - 2026-12-21

### Bug Fixes 🐛
- **OpenCode on macOS closes reliably**: starting several sessions at once could occasionally leave one OpenCode session waiting a few seconds before it closed.

## 0.51.0 - 2026-12-21

### New ✨
- **Live token speed & TTFT meter**: the session footer now shows estimated output speed (`~N tok/s`) and time to first output (`TTFT`) alongside token totals and the context ring while responses stream.

## 0.50.0 - 2026-12-21

### Improvements 🙌
- **Remote Relay stays paired across restarts**: closing and reopening Xade Code keeps your phone paired and resumes listening automatically; only **Disconnect** on either device unpairs it.

## 0.49.1 - 2026-12-21

### Bug Fixes 🐛
- **Session search width**: the search field above the Sessions grid no longer stretches across the whole window.

## 0.49.0 - 2026-12-21

### New ✨
- **Team Lead & sticky recipient**: mark a member as the Lead in a saved team so team chats open addressing them by default, and keep your chosen recipient selected across sends (typing `#handle:` inline still overrides for a single message).
- **Automatic fresh context for long team sessions**: idle team members with very full or expired contexts automatically refresh from a compact snapshot on their next turn, keeping your full chat history visible.
- **Expired cache warning in teams**: a banner above the team message box now warns when one or more teammates' prompt caches have expired.

### Improvements 🙌
- **Much smoother team chat**: eliminated unnecessary team feed rebuilds and batched history saves so multi-agent tool bursts stay responsive as teams scale.
- **Cleaner team handoffs**: broadcasts now wait until an agent finishes its turn before waking teammates, include a compact summary of files changed during that turn, and handle minor handle typos without waking the whole team.
- **More accurate changed-files cards**: files edited and committed within the same turn now show real line counts without affecting Rewind.

## 0.48.0 - 2026-12-21

### New ✨
- **Answer questions inline**: when an agent asks a question, pick from its options, step through multiple questions, type your own answer, or skip right above the message box.
- **Queued messages with Steer**: messages queued while a turn is running now appear above the message box, each with buttons to steer it into the active turn or cancel it.

### Improvements 🙌
- **Clearer release notes**: What's new and the Update dialog now show release dates and group changes under New, Improvements, and Bug Fixes.
- **Roomier message box**: added extra spacing inside the chat composer for more comfortable typing.

## 0.47.4

- **Workspace selected at launch**: when Xade Code reopens your last session, its workspace is now selected in the top bar and expanded in the sidebar.
- **Simpler session times**: sidebar sessions always show how long ago they were active, such as `5m ago` or `2d ago`, like the Sessions grid.
- **Visual polish**: the bottom bar's content is vertically centered, and the sidebar's `OPEN` header matches `RECENT`.

## 0.47.3

- **Clearer Remote Relay button**: the phone button in the top bar now matches the controls beside it, and shows how many devices are connected.
- **Thinner bottom bar**: the status bar takes less height, with the same text and icon sizes, leaving more room for your sessions.
- **Tidier Usage overview**: the cards line up in two even columns, without the pie chart that repeated the provider table. The pie is still in the Providers tab.

## 0.47.2

- **Shorter session lists**: each project in the sidebar shows its 3 latest recent sessions, and the arrow below them adds 5 at a time.
- **Darker sidebar**: the sidebar is now clearly darker than the session windows in both themes. A sidebar color you picked yourself stays.
- **Clearer new session button**: the button on each sidebar project now has the same icon as Session in the top bar.

## 0.47.1

- **Unified top-bar session pill**: grouped `[Provider | Session | Group Session | Terminal | Search]` into one container and moved the session search box into the Sessions view filter row.
- **Steady top-bar dropdowns**: fixed the workspace and provider dropdown widths so switching projects or providers never shifts top-bar items, and synced workspace dropdown changes with the sidebar selection.
- **Sidebar polish**: replaced folder icons on `Sessions` projects with a workspace cube, split open vs. recent sessions under `OPEN` / `RECENT` headers, added a live shared sidebar splitter and compact collapsed rail, kept expanded projects open when switching between sessions, and brightened active pills in light mode.

## 0.47.0

- **Sidebar tabs (`Sessions` and `Files`)**: the left sidebar now opens on a `Sessions` tab by default, with a segmented pill at the top to switch between `Sessions` and `Files`.
- **Synced project focus**: opening or focusing a window automatically expands its project in both `Sessions` and `Files` without changing the active sidebar tab, and closing the last window collapses all projects and trees.
- **Live session indicators & provider icons**: active projects and running sessions show a spinner beside their names, and each session row displays its provider icon(s) side-by-side, saved team name when applicable, and last-message date.
- **Session archive & context menu**: right-click any sidebar session to open, open in a new window, rename, archive (hidden from the sidebar and Sessions grid while staying searchable), or delete.

## 0.46.2

- **Fix**: a phone connected to Remote Relay comes back by itself after switching from Wi-Fi to mobile data. The phone waits until it knows its new address before sending it, and the computer answers with its own current address, so neither depends on what the QR code said.
- **Fix**: reconnecting from the phone works again after the computer slept or changed network connection for a moment, and in browsers that cannot save the pairing (while the tab stays open).

## 0.46.1

- **Fix**: a quote or a second paragraph inside a list item now starts on its own line in chats, instead of being squeezed in beside the text before it.

## 0.46.0

- **Sharper dialogs**: dialogs are now square floating sheets with a deeper shadow, a thin colored strip along the top edge that marks destructive confirmations and warnings, and an icon Close button. The main button now sits on the right, with Cancel to its left.
- **Buttons read as clickable**: neutral buttons across the app show a faint outline at rest and a clearer one on hover; tinted and filled buttons stay clean until hovered.

## 0.45.0

- **Instructions per member**: a team's instructions have a part for everyone and a block for each member, picked with the chips above the editor. Each member is sent the common part and only its own block.
- **Instructions while creating a team**: write a new team's instructions before its first save; Save keeps the members and the instructions together.
- **Start a session from Teams**: a button at the bottom right of the Teams dialog starts the selected team at once, in the selected workspace.
- **Member names are easier to find**: in the Teams dialog the handle is a visible field with a pencil, under a row of column titles.
- **Saving a session to its team is clearer**: Update team is now Save session changes to team, it is off when nothing changed, and the header says Team saved when it worked.
- **Fix**: Open in editor in the Teams dialog no longer discards a New Multi-Session you were filling in, asks about unsaved changes first, and Teams reopens on the team you were editing.
- **Fix**: saving a session to its team keeps the member names you chose.
- **Fix**: the `#` member picker keeps names side by side instead of breaking them over several lines.
- **Lighter attach button**: the `+` in the message box has thinner lines.

## 0.44.2

- **Refresh moved to the Sessions view**: the Refresh button sits at the end of the session filter row instead of the bottom of the sidebar.
- **Pager spacing**: the Prev / Next row no longer touches the session cards.
- **Bigger attach button**: the `+` in the message box is a third larger.

## 0.44.1

- **Multi-session tabs float over the chat**: the Team and member tabs sit on a see-through bar, and the chat scrolls behind it with a soft fade below.
- **Member settings in the tab**: the row under a member tab is gone. Each member tab has a `⋮` menu with its model, thinking level, auto mode and Stop.

## 0.44.0

- **A new look**: windows are rounded cards on a darker background, with room between them; the focused window has a thin green ring. The sidebar is a rounded panel, and buttons, chips, tool calls, code blocks and the message box are softer and borderless. Dialogs and menus stay square.
- **Your colors and font are reset once**: to apply the new look, this update moves the `theme`, `theme_light` and font settings to the new defaults. Your previous `settings.json` is backed up next to it, so you can copy your own colors back.
- **Tidier top bar**: the session buttons, Sessions / Workspace and the search field are pills of one height; the search field shows its shortcut. Tile, Shortcuts and Settings are plain icons.
- **Usage at a glance**: each quota meter shows the session window's percentage beside its bar. A CLI that reports no usage is no longer shown there.
- **Tabs as pills**: the close button shows on the active or hovered tab only. Maximize, collapse and close are in the `⋮` menu at the right of each window's tab bar (also on a right click of the bar).
- **Attach inside the message box**: the `+` button sits at the bottom-left of the message box, in single and multi-session chats.
- **Multi-session tabs on the right**: the Team and member tabs sit at the right of the window.
- **Cleaner status bar**: the workspace, branch and changes are one chip on the left (click it for the Git window); the CLIs are on the right as grey icons with a health dot. Your account name shows only when you hover a CLI.
- **Fix**: moving the cursor into an `@file` mention with the arrow keys or a click no longer opens the file picker; it opens only while you type the mention.
- **Fix**: hovering a window's edge no longer draws a white line.
- **Fix**: typing `#` in a multi-session chat shows the member list as a popup over the chat, instead of pushing the chat and the message box around.

## 0.43.4

- **Background agents keep the session lit**: when Claude launches an agent in the background, the session's status dot stays green until the agent finishes, and the chat shows how many agents are still running. You can keep chatting meanwhile: the chat box offers Send, not Stop. A model or effort change made while an agent runs waits for it to finish instead of stopping it. Closing the session or quitting while an agent runs now asks first, since it stops the agent.

## 0.43.3

- **PR Reviewer is now Changes Review**: the window, its menu entry and its tab use the new name. A saved window layout that still has the old name opens the window as before.
- **Plain buttons in window bars**: the Review, Fork and Continue as multi-session buttons in a session window's bar, the Save team button in the Multi window's bar, the review button on the turn card, and Analyze and Review all in the Changes Review bar no longer have the green tint; they look like every other button.

## 0.43.2

- **Changes Review, several windows**: each **Menu → Changes Review** click opens another window, like terminals, so you can keep one review while you look at another. A window stays on the repository you picked, the repository list shows every workspace's repositories, and the sidebar no longer switches it for you.
- **Changes Review, pull request description**: the description is shown, formatted, as soon as the pull request is loaded, before any AI review.
- **Changes Review, boxes stay a sensible size**: with only a few changed files, the map no longer stretches them to fill the window.
- **Changes Review, comment on a finding**: a finding that points at a line has a comment icon at its right edge (in the findings list and in the file panel). It opens a popup with the finding's text to edit, and **Post comment** (or `Cmd/Ctrl+Enter`) posts it as a comment on that line of the pull request, from your GitHub account. A posted finding shows a check, and GitHub's refusal, such as a line outside the diff, is shown in the popup so you can fix it and try again.
- **Changes Review, full findings**: the AI's findings, reasons and summary are no longer cut short with "…"; findings show in full, wrapped, in the list and the panel.

## 0.43.1

- **Turn changes only list your own edits**: after a turn, the changes card no longer shows files that another session edited in the same folder at the same time. It lists the files this session's edit tools changed, and a review scoped to the session follows the same list. Files changed only through a shell command are not listed.

## 0.43.0

- **Changes Review** replaces Blast Radius: open **Menu → Changes Review** to see what a working tree, two branches or a GitHub pull request changes, as a map of every changed file sized by how much of it changed, with a risk marker on each. Click a file to read its diff beside it, and drag the dividers to give the map, the findings or the diff more room. The Blast Radius buttons on the turn card, the session header and the Git window are gone.
  - **AI review on demand**: **Review all with AI** sends the whole change to a model in one go and gets back a summary of why the change is made and how it works, a risk rating for every file and what could break; **Review this file** goes deeper on one. Findings point at the exact lines in the diff, and nothing runs until you click. When the review finishes, the map switches to **Risk** if anything was found.
  - **GitHub pull requests**: paste a link and press Enter to analyze it. The title and a badge (open, draft, merged or closed) are always shown, and the AI also reads the description, comments, reviews, commits and failing checks, and mentions and links the important ones.
  - **Approve from Xade**: **Approve** asks you to confirm, then approves the pull request through the `gh` CLI. It shows when you already approved, and explains what went wrong if GitHub refuses.
- **Narrower session search**: the search field in the top bar is a third shorter.

## 0.42.0

- **Rename team members**: in the **Teams** dialog, each member's handle is now an editable field on the **Members** tab. Type a name such as `ada` and address that member as `#ada: …` or in `<broadcast to="#ada">`; leave it blank to keep the generated handle. The name is saved with the team and used whenever it starts.

## 0.41.2

- **Blast Radius**: review code changes at a glance through an interactive 2D impact schematic showing modified symbols (with signature and deletion risk badges), direct references, and covering tests alongside a live diff inspector.
  - **Quick modal**: click the Blast Radius icon right before **Review** on any turn's changes card, session header, or Git changes dialog to inspect impact immediately, jump to any line in the editor, or send a targeted follow-up into your chat box (`Ask in chat`).
  - **Dedicated Blast Radius window**: open **Menu → Blast Radius** (or click the Blast Radius icon on any repository in the **Git** window) to inspect your working tree, compare any two branches or refs via searchable branch pickers, switch across recursively discovered repositories, or analyze a GitHub pull request.
  - **AI Review overlay**: click **AI Review** to pick a provider, model, and effort level and overlay an expandable plain-English summary with recommendation badge (`APPROVE` / `NEEDS REVIEW` / `REQUEST CHANGES`), categorized clickable findings (`CRITICAL` / `MEDIUM` / `MINOR`), per-symbol findings, caller impact notes, and one-click Markdown copy.
- **Searchable model picker**: model dropdowns in single sessions, multi-session chats, the multi-session dialog, and review dialogs now open a searchable picker so you can filter large provider model lists by typing.

## 0.40.0

- **Settings window**: clicking **Settings** in the menu, the top-bar gear icon, or pressing `Cmd/Ctrl+,` now opens a searchable Settings modal covering all preferences across ten categories (General, Appearance, Colors, Chat & Agents, Editor, Prompts, Voice, Local AI, Remote Relay, and Shortcuts), with plain-language explanations for every option, per-setting reset buttons, **Save** / **Cancel**, **Restore defaults**, and direct access to **Open `settings.json`**.
- **Remember all open windows**: when **Restore windows** is enabled (on by default), Xade now remembers and reopens terminals, Git, Usage, and Database windows alongside sessions, multi-sessions, and files, preserving their panes and tabs. Any window or terminal that can no longer be reopened is closed cleanly with a clear notification.
- **Voice models table**: the speech-to-text model list in Voice setup and Settings now lays out models, descriptions, sizes, and actions in aligned columns.

## 0.39.0

- **Usage window**: a new **Usage** menu item opens your history over 7, 30 or 90 days or a year, for all providers or one. **Overview** shows cost, tokens, cache reads, prompts and active days; **Cost**, **Providers**, **Workspaces** and **Activity** go into detail. Everything is counted on your computer, from sessions created in Xade Code.
- **Estimated cost**: what your turns would cost at API prices, for providers whose CLI reports it. It is counted from this version on, and it is not a bill.
- **Token counts corrected**: Claude's input now includes the tokens it writes to its cache, OpenCode's counts include cache writes and thinking, and Copilot and Grok no longer count cache reads as new input. Saved Copilot and Grok totals are corrected on first start.
- **Git menu item**: it now sits below **Files**.

## 0.38.1

- **Sessions toggle**: the top bar's **Home** toggle now reads **Sessions**, translated into Spanish, Polish and Traditional Chinese too.
- **Directories heading**: the sidebar heading that read **Workspaces** now reads **Directories**, translated in the same three languages.
- **Git repositories window**: the grey toolbar strip under its title is gone. **Refresh** now sits centred in the window's header bar, and the scanning spinner and partial-scan warning moved up into that header.
- **Media files in diffs**: git diffs of images, video and audio files now say so straight away instead of trying to load the file.
- **Workspace menu**: right-clicking a workspace row in the sidebar now offers **New Multi-Session** beside **New Session**, and **Open in terminal** moves up to sit with them at the top of the menu.
- **macOS 13.3 minimum**: the macOS app now requires macOS 13.3 or later, up from 12.0, because its bundled voice-input program needs a system routine that only exists from 13.3. On macOS 12, dictation could crash.

## 0.38.0

- **Nested git repos and submodules**: workspaces without a root git repository (or with submodules inside) now detect the repository of the file you open, save, or edit. The status bar, Git changes dialog, and sidebar highlights follow that repository automatically.
- **Git repositories window**: a new **Git** menu item and **Repos** button in the status bar open a live tree of every git repository found in your selected workspace, with branch, change bars, and expandable modified files. Clicking a repository or file opens its diff directly; other open workspaces appear below and scan on click.
- **Open in terminal & menu icons**: right-clicking any folder or workspace row in the sidebar now offers **Open in terminal**, and every context menu item carries an icon.
- **Horizontal scroll in diffs**: side-by-side diffs now scroll horizontally together with trackpad swipe, Shift+wheel, or a scrollbar while keeping line numbers pinned.

## 0.37.2

- **Dictate while the model works**: the microphone stays in the chat box during a turn, in a session and in a team, so a follow-up can be spoken and then queued or steered. It used to give way to a Send button that was disabled anyway.
- **Nothing left running after quit**: Xade now ends every process still under it as the last step of quitting, including the ones a CLI started itself. On macOS an orphan was adopted by the system, which then reported Xade as running in the background.

## 0.37.1

- **Window splits**: splitting a tab right or down (from the tab menu or by dragging to a window edge) now always tiles into the split layout even after windows were moved or resized by hand.

## 0.37.0

- **Tabbed windows**: each window has a tab bar. New sessions, multi-sessions, files and terminals open as tabs of the focused window, **+** adds a session, and a window closes with its last tab. A tab's right-click menu moves it to a window of its own, splits it right or down, or closes it and the others.
- **Drag tabs**: drag a tab to reorder it, onto another window's tabs or middle to join it, onto an edge of a window to split it, or away from every window to give it a window of its own. Esc cancels.
- **Open in new window**: a session card and a file in the sidebar offer it in their right-click menu, and the Sessions menu has **New session in new window**.
- **Resizable tiles**: drag the gap between two tiles to change their split, and double-click it to reset. Maximize and Tile keep working, and Tile now keeps the arrangement you made by hand.
- **Layout restore**: your windows reopen in the same tabs and splits. Opening a tab in a maximized window keeps it maximized.
- **Shortcuts**: Cmd/Ctrl+W closes the active tab, Cmd/Ctrl+1…9 and Ctrl+Tab switch tabs of the focused window.

## 0.36.1

- **Automatic `whisper-cli` setup**: the engine is bundled in the macOS app, installs with one click from the Voice dialog on Linux and Windows, and a model download installs it first when none is present.
- **Recording controls**: **×** discards a recording and **✓** (Done — transcribe) stops and transcribes, on desktop and phone. The input shows "Opening microphone…" while the mic opens, and the waveform fills wide windows.
- **Live microphone diagnostics**: the **Voice…** menu item and **Test microphone** show the default input's device, level and live status, with clearer no-audio, zeros-only and nothing-heard errors.
- **Multichannel audio interfaces**: interfaces with more than two channels are recorded from their first channel.
- **Clearer local-voice copy**: the Voice dialog states that audio stays on your machine, with no API keys or fees, works offline, and phone dictation stays on your local network.

## 0.36.0

- **Local voice input**: a mic button in the composer records your speech, transcribes it on your computer with whisper.cpp, and appends the text to your prompt. Nothing is sent automatically. **Stop** or **×** (Esc) ends a recording, **Retry** repeats a failed transcription, and Cmd/Ctrl+Shift+M toggles recording.
- **Setup and models**: the **Voice input** dialog finds `whisper-cli` and downloads a model with one click, verified by SHA-256. A **Voice** row in Status opens it.
- **Voice from your phone**: with voice set up on the desktop, the Remote page shows the mic. Its transcript returns to the phone only (protocol 4, so update both the desktop and the page).
- **Voice settings**: `voice.cli_path`, `voice.model` and `voice.language`, and the `toggle_voice` shortcut.
- **Shortcut defaults**: a custom shortcut that takes the keys of a new default now unbinds that default, instead of invalidating the whole `shortcuts` block.
- **Voice… menu item and microphone test**: the top-left menu opens the Voice dialog at any time, where **Test microphone** shows the default input's device, level and live status.
- **Clearer voice errors**: a device that sends no audio, a microphone that only records zeros, and a recording with nothing heard each say so.
- **Multichannel audio interfaces**: interfaces with more than two channels are recorded from their first channel instead of coming out as silence.

## 0.35.2

- **Fuller backups**: backups now include your custom prompt files (fork, diff review and rich output) and your diff review model and effort choices. Importing never replaces a prompt you changed, or a review choice you already made; older backups still import as before.
- **Imported scheduled tasks start working right away**: tasks restored from a backup are active at once, with no restart needed, and the import confirmation now lists how many scheduled tasks it brings.

## 0.35.1

- **macOS app bundle fix**: downloaded `Xade.app` bundles are now properly ad-hoc signed so macOS no longer rejects them as damaged; open Xade once and allow it under **System Settings → Privacy & Security → Open Anyway**, or install with `install.sh`.

## 0.35.0

- **Scheduled tasks**: open **Schedules** from the app menu to run prompts once, every N minutes, daily, or on chosen weekdays while Xade is open and your computer is on. Pick the workspace, provider, model, thinking effort, and Auto permissions (on by default).
- **Unattended runs with clear outcomes**: scheduled tasks run in the background without interrupting your open windows and appear in Home with a clock icon and a **Running**, **Success**, **Blocked**, or **Failed** badge (missed runs when the computer was off show **Failed**). Open any scheduled session to read the report and continue chatting normally.

## 0.34.0

- **Database window**: open **Database** from the top-left menu to inspect local storage, SQLite engine metrics, table row counts, and a live schema diagram in a workspace window that refreshes automatically while you work, with one-click **Export backup**.

## 0.33.1

- **Relay-only pairing**: the phone always sends its answer through the encrypted relay; the "Send over Wi-Fi" and "Reconnect over Wi-Fi" buttons and the desktop's local pairing listener are gone. Copy/paste stays as a fallback under "Trouble connecting?".
- **Faster dead-link detection**: the phone page checks the link every few seconds and shows Reconnecting… within about 5 s of losing it, instead of after 20+ s.
- **Try again**: reconnecting gives up after 3 minutes instead of retrying forever; Try again starts it over through the relay.

## 0.33.0

- **Pair and reconnect your phone on Wi-Fi or mobile data (5G/4G)**: no copy/paste and, usually, no router port forward. The phone sends its connection details, end-to-end encrypted, through the Xade Code relay (relay.xadecode.workers.dev, a Cloudflare Worker), and your computer connects to it. Chats and session data still go only over the direct encrypted peer-to-peer link; the relay never sees them and can't read what it passes on.
- **Turn the relay off or run your own**: set `"remote": {"worker_url": ""}` in `settings.json` to turn it off, or run your own (source in `worker/`) and set its URL; the phone follows whatever Xade Code uses. If the relay can't be reached, copy, share and Send over Wi-Fi work as before.
- **Router guide diagram**: the port-forward guide has a diagram showing why only your computer's port needs a rule.
- **Clearer phone privacy wording**: the phone page now says plainly what passes through the relay.

## 0.32.1

- **Choose the model and close chats from your phone**: a new chat started from the phone lets you pick its model (defaulting to the last one you used), and a red × with a confirmation closes a session from the phone, which also closes its window on the desktop. A new session opens right away, even before its first message.
- **Long chats open fast on the phone**: the newest 50 messages load first, and scrolling up loads earlier ones, with a "Loading earlier messages…" indicator.
- **Progress for large sessions**: opening a large session shows a percentage progress bar instead of a premature "could not load" warning.
- **Phone and desktop version check**: the phone page warns when its version differs from the desktop's and says which side to update.
- **Easier pairing**: Copy answer is now the main way to pair, and works on Wi-Fi and mobile data. "Send over Wi-Fi instead" is a secondary option, hidden when the phone reports mobile data. The page no longer claims the phone must be on the same local network.
- **Remote Relay polish**: the phone menu has a "Xade Code" link to the site, and clicking New code in the relay dialog shows a spinner until the new QR code is ready.

## 0.32.0

- **Start new chats from your phone**: the new pencil at the top of the Remote Relay page starts a session in any of your open workspaces, on a ready CLI with the model, effort and Auto mode you last used with it, or a Multi-Session from one of your saved teams; it opens on the phone and appears on the desktop, even while Xade Code is minimized.
- **Attach files from your phone**: the paperclip at the bottom left of the composer sends files (up to 50 MB each) to Xade Code, which adds them to your message as `@path`, like a desktop attachment.
- **`#` member picking on the phone**: in a Multi-Session, typing `#` suggests the members' handles, as on the desktop.
- The phone page's top bar now reads logo, new chat, open chats, with larger touch targets.

## 0.31.4

- **Remote Relay resumes in a second or two after the phone wakes**: the page tells Xade Code when it goes to the background and when it is back, so the desktop pauses at once and resumes the same connection (same mobile port) with your open chat re-subscribed, instead of dropping a live link while its data catches up. When reconnecting fails, the phone page and the relay dialog link to new step-by-step docs for forwarding one UDP port on your router.

## 0.31.3

- **Remote Relay keeps your phone's connection through pauses**: when the phone is minimized, locked or switched away, Xade Code keeps its connection open and keeps calling it until it comes back or you click **Disconnect**, and the page resumes that same connection so it keeps its mobile port. Also: automatic router port forwarding (UPnP / NAT-PMP), a fixed UDP port saved in `settings.json` (`remote.udp_port`) after the first successful handshake, the addresses and ports in use plus an encryption note in the relay dialog, live connect progress and link metrics, and no early ICE checks lost while pairing.

## 0.31.2

- **Automatic Remote Relay reconnect on Wi-Fi and mobile data (5G/4G)**: Xade Code now keeps NAT pinholes warm with 15 s keepalives while your phone is paused, resumes seamlessly if your carrier changes your NAT port, and lets a reloaded or reopened phone browser dial back to your computer automatically with zero taps (falling back to the 1-tap **Reconnect** button on Wi-Fi if a router or carrier blocks direct dial-back).

## 0.31.1

- **Persistent Remote Relay sessions on mobile**: Remote Relay sessions now survive phone minimization, screen locks, and mobile OS background tab kills until you explicitly click **Disconnect** on either device. Short app switches stay connected automatically with a 90 s ICE grace period and instant wake probe; if the mobile OS kills the tab, reopening `xadecode.com/remote` on the same Wi-Fi offers a 1-tap **Reconnect** (pinned to your phone's DTLS identity with rotating reconnect tokens, no QR re-scan or second desktop **Allow**) and returns to your last open chat.

## 0.31.0

- **Xade is now Xade Code**: the app, site and docs use the new name, the website moved to xadecode.com, and updates are announced on [@xadecode](https://x.com/xadecode) on X.
- **Agent Teams in the site menu**: the website's Highlights menu now includes Agent Teams.

## 0.30.2

- **Reliable Remote Relay over mobile data & slow links**: fixed manual copy/paste pairing over 5G and Wi-Fi (pre-open ICE backoff no longer mutes the channel, and the desktop DTLS timer starts fresh when you paste the answer), added an explicit **Disconnect** farewell + 25 s liveness watchdog so the phone updates immediately when desktop disconnects, kept phone screens awake via Screen Wake Lock while connected, and added a built-in how-it-works walkthrough in the desktop Remote Relay modal.

## 0.30.1

- **Cleaner Antigravity replies**: internal `<update_steps_note />` markers emitted by Antigravity are now stripped outside code blocks instead of appearing in chat or splitting into standalone messages in Team feeds.
- **Stable live Team feed ordering**: model-to-model broadcast bubbles now stay in order below the member reply that sent them while streaming live, matching the saved transcript order.

## 0.30.0

- **Xade Remote Relay**: control your Xade sessions from a phone or any browser on the same local network at `https://xade.pro/remote/`. Click the phone icon in the top bar (or **Remote Relay** in the menu), start sharing and scan the QR code. You pair on your local network, then the link is a direct, encrypted peer-to-peer connection: no account and no cloud relay. A single STUN lookup (`stun.cloudflare.com`) finds each side's public address; no session data goes through any server. To connect over mobile data, switch the phone to mobile data before scanning and paste or share the answer into Xade; switching networks mid-session ends the link, so scan again.
- **Safe pairing**: the phone and Xade each show a 4-digit code, and nothing is shared until you click **Allow** on the computer. If the codes differ, or the phone shows none, click **Reject**. Xade tells you if the phone cannot be reached after 20 seconds.
- **Full session access from the phone**: list open and recent sessions, read transcripts as they stream, send prompts, steer or stop a running turn, and work in Multi-Sessions with the Team feed, member tabs and **Resume broadcasts**.
- **Permissions in sync**: approve, deny or approve with Auto from the phone, and the desktop clears its prompt and shows Auto on. Computer Use typed text and screenshots are never sent to the phone.
- **Stays awake while connected**: your computer will not go idle-sleep while a phone is attached. On macOS, allow the Local Network prompt the first time.

## 0.29.2

- **Copilot model picker**: Xade now lists every model your Copilot plan offers, with each model's thinking levels, read when Xade starts without spending a premium request; Copilot Free still shows Auto.

## 0.29.1

- **Disk-backed rewind checkpoints**: rewind checkpoints are now stored on disk per session (`<data dir>/rewind/<session>/`, deduplicated by content hash with owner-only permissions) instead of holding full file text in memory. Rewind now survives closing a window or restarting Xade, automatically cleans up unreferenced blobs on rewind, and removes session checkpoints when a session is deleted.
- **Smooth rewind fade-out animation**: erased messages now fade out smoothly from bottom to top instead of snapping away, respecting reduced-motion settings.
- **Distinct top-bar icons**: updated **Home** (`stack`), **Open Session** (`chats`), and **Session** (`note-pencil`) so **Rewind** keeps its counter-clockwise icon exclusively.

## 0.29.0

- **Per-message turn rewind**: click **Rewind** on any tracked user message in a single Xade session inside a git repository to restore only the files changed from that turn onward (leaving unrelated working-tree edits untouched), erase those turns from chat and history, and reset the provider session so you can start fresh from that point. A confirmation dialog lists every file to restore, delete, or recreate and warns if any file was also edited outside those turns.
- **Direct member-to-member team messaging**: teammates in a Multi-Session can now message specific members (`<broadcast to="#handle">`) instead of waking the whole team. Directed messages appear as `#sender → #target` in the Team feed while unaddressed teammates stay idle.
- **Configurable broadcast hop limit**: increased the default team broadcast auto-delivery limit from 12 to 20 rounds and made it configurable via `max_broadcast_hops` in `settings.json`.
- **Preview agent scratch images**: images written under Antigravity's artifact/scratch folders now render inline in chat without triggering macOS privacy prompts.

## 0.28.3

- **Review dialog shows the repository**: the diff review dialog now names the repository being reviewed, with its branch (or short commit on a detached HEAD) and the parent project when it is a submodule.
- **Roomier review dialog**: the dialog is wider, with Model and Thinking effort side by side, so the empty-diff warning fits on one line.
- **Centered dialog buttons**: the action buttons at the bottom of dialogs (review, quit, delete, update, backup, file actions and more) are now centered.
- **Session header actions on the right**: Review and Fork moved to the right of the session header; the multi-session button now sits beside the model name.

## 0.28.2

- **Inline warning in the diff review dialog**: starting a guest diff review when there are no uncommitted changes (or outside a git repo) now keeps the review dialog open with an inline warning banner instead of closing silently.
- **More breathing room between scroll arrows**: increased the spacing between the top/bottom scroll arrows in chat and file windows.

## 0.28.1

- **Open link in browser from right-click menu**: right-clicking any part of a web link—or selecting a URL and right-clicking—in chats, Markdown previews, or text editors now offers **Open link in browser**.
- **Calmer empty-diff notice**: asking for a guest diff review when there are no uncommitted changes (or outside a git repo) now shows a quiet status-bar warning instead of opening the error report dialog.

## 0.28.0

- **Session-scoped diff reviews & custom prompt**: guest diff reviews now default to only the files changed in the current session (with an option in the review dialog to review all uncommitted changes, and the git changes dialog defaulting to the whole tree). The review instructions are now editable via `diff_review_prompt` (`prompts/diff-review.md`) in `settings.json`, and reviewers can read surrounding repository files for context while staying read-only.
- **Suggested prompt card & review token usage**: guest reviews now display how many tokens they spent (with an In/Out/Cached breakdown on hover) beside the **DIFF REVIEW** badge, and any suggested follow-up prompt appears in a **Suggested prompt** card below the review with a **Use prompt** button instead of overwriting your message box.
- **Jump to `file:line` & editor current-line highlight**: clicking a local file link with a line number (such as `README.md:137` or `#L137`) opens the file, focuses the editor, places the cursor on that line, and scrolls it into view. Text editors now paint a subtle `current_line` highlight band behind the active line (customizable in `settings.json`).
- **Shortcut hints on window controls**: hovering Close and Maximize/Restore buttons now shows their configured keyboard shortcuts.

## 0.27.0

- **One-click guest diff review**: ask any available agent to review all uncommitted changes in the workspace at any point from a session's header button, right-click menu, a turn's changes card, or the git diff dialogs. Pick the model and thinking effort in a quick modal (remembered per provider); the reviewer runs in an isolated read-only turn with its hopping CLI icon, posts its findings under its own avatar with a **DIFF REVIEW** badge, and leaves immediately.
- **Automatic review handoff and suggested prompt**: when a guest review finishes, your session's agent automatically receives the findings on your next message, and any suggested follow-up prompt pre-fills an empty message box so you can review and press Enter.
- **Cleaner diff modals**: removed the **Open in VS Code** button from the file diff and git changes modals.

## 0.26.0

- **Team message status**: messages in a team chat now say whether they were Queued or are Steering a running turn, and the label is kept after a restart.
- **Crisper text and icons**: icons draw sharper at the normal text size, buttons in chat keep the button font, and inline code now sits on the same line as the text around it, in paragraphs, lists and links.
- **Fork and Multi-session buttons**: both are jade buttons with their icon centered, and Fork and Continue as Multi-Session are also in the Sessions menu.
- **Cleaner light theme**: buttons and dropdowns are white with a soft outline instead of flat grey, and the right-click text menu no longer shows grey boxes on its items. Note: if you customised the light theme colors in settings, restore defaults to see the new look.
- **Visible focus in the message box**: the message box border turns jade while you type, and is quiet otherwise, in both themes.
- **Small fixes**: the attach `+` is centered, and the Close button in the Keyboard shortcuts dialog sits in its top right corner.

## 0.25.0

- **One X section in Support**: the Support dialog now has a single section for X, with **Connect on X**, **Copy link** and **Share on X** side by side under one short note, instead of two separate sections.

## 0.24.7

- **Add folder button**: the sidebar has a new row above **Workspaces** with a button that adds a folder as a workspace, next to the collapse-all button. The hide-sidebar arrow sits at the far end of the row, centered in its button.
- **Sharper icons**: icons at the normal text size, such as the folders in the file tree, are drawn crisper on high-resolution screens.

## 0.24.6

- **Fresher light theme**: surfaces now step clearly from the sidebar to the chat, and the message box and cards are white so they stand out. Selected rows are softer, ignored files are easier to read, and Send and other primary buttons stay readable when hovered.
- **Clearer Send and Stop buttons**: the Send arrow stays visible while it is dimmed, and the Stop square is now filled red.

## 0.24.5

- **Steadier Computer Use dialog**: on macOS its buttons no longer move when the driver check finishes, so a quick click on **Disable** is not missed.

## 0.24.4

- **Say hi on X**: the Support dialog now has a short hello and a **Connect on X** button that opens the developer's X profile, in place of the newsletter signup.
- **Newsletter page removed**: the website no longer has a newsletter page or signup form, and its footer links to X instead. The privacy page is updated: the site now loads no third-party scripts.
- **Remote Relay button paused**: the phone button in the top bar is greyed out until Remote Relay is ready.

## 0.24.3

- **Welcome screen in new chats**: a new chat now opens with the icon of the CLI in use and a short greeting; a new team chat shows each member's CLI icon in a row with a hint below. It is just a visual hello: it is never saved and disappears with your first message.
- **Lighter website**: the animation in "Open source, built in the open" is now a light matrix-code GIF of the Xade logo.

## 0.24.2

- **Text selection fix**: selecting several lines in a chat or a Markdown preview now highlights just the text: no more hidden first letters, stray blocks on blank lines and lists, or thin gaps between words.
- **Easier text selection**: start a selection from the blank space beside a line in a chat or a Markdown preview and it begins at the nearest letter; drag past the end of a line and its last letters are included.
- **Calmer missing pictures**: a picture that cannot be shown in a Markdown preview is now a quiet placeholder frame instead of a red warning sign; hover it to see why.
- **Session search opens Home**: clicking **Search sessions** in the top bar now takes you to Home, where the results are shown.
- **Sidebar polish**: the selected workspace is now highlighted across the full width of the sidebar, like the files below it, and the whole row can be clicked.
- **Smaller Send and Stop buttons**: both are smaller and sit in the bottom right corner of the message box, leaving more room to write; the box keeps its size. In a team chat the Stop button now just says **All**.
- **Send arrow**: the Send button now shows the familiar up arrow instead of a hammer, and the hammer animation after sending is gone.

## 0.24.1

- **Horizontal image carousel in chats**: consecutive images in assistant replies now sit side by side in the same horizontal scrollable strip as user-attached pictures, with bottom clearance so the scrollbar never overlaps the **Zoom** buttons.

## 0.24.0

- **In-app updates with one-click restart**: clicking the update badge in the status bar or **Update** in About now opens an Update dialog showing the version jump and release notes, installs the update in the background on macOS, Linux and Windows, and offers **Restart Xade** when ready (with safe rollback if an install fails).
- **Attached image previews in chat**: pictures you attach or paste into a message now render inline in your chat bubble with click-to-zoom lightbox support, and degrade cleanly to a quiet note if the file is later removed.
- **Faster clipboard image paste & loading indicator**: pasting screenshots encodes much faster, and the message box shows a pixelated shimmer while an image is being attached so you never accidentally send before it lands.
- **Symlink support in the file tree & quick open**: symlinked folders now expand in the sidebar and work with Reveal in Sidebar; symlinked files open cleanly, keep their link when saved, and show up in Cmd+P and `@` mentions.
- **Fixes & polish**: markdown headings in chat messages now scale cleanly with your configured font size (no longer oversized at smaller font sizes), and zooming large images shows a smooth top-center spinner while the full-resolution picture loads.

## 0.23.0

- **File window & Markdown Preview right-click menu**: right-click in file windows and Markdown previews to **Copy**, **Find selected text** (opens Find prefilled with your selection), **Quote** into your chat, or **Search with Google**. Editable files also offer **Cut** and **Paste** (when the clipboard holds text), both supporting Undo (`Cmd/Ctrl+Z`).
- **Update CLIs from Status**: update individual agent CLIs or click **Update all** directly from the Status dialog, with automatic version refresh when done.
- **Two-column dialogs & consistent Close**: Keyboard Shortcuts and Computer Use now use a two-column layout so they fit comfortably on screen, and non-confirmation dialogs place **Close** consistently in the top-right corner.
- **Editor Tab indentation setting**: pressing `Tab` in file windows now inserts 2 spaces by default; configure `"editor": { "insert_spaces": true, "tab_size": 2 }` in `settings.json` to change the width or use tabs.
- **Fixes**: Find in long chats and Markdown previews now highlights and scrolls accurately to every match; typing multiple lines in the chat box no longer makes the first line blink; and per-turn file change summaries only list files modified inside the session's workspace.

## 0.22.1

- **File tree right-click menu**: right-click a file or folder for **Attach to current session**, **New file**, **New folder**, **Cut**, **Copy**, **Paste**, **Rename** (open file windows follow the new name), and **Delete** (asks first, then moves to the Trash). Paste never overwrites and works with Finder or your system file manager. Items are grouped, and workspace rows can also create and paste.
- **No attachment size or type limit**: attaching files is no longer restricted by size or type. Xade passes the file path to the agent.
- **Chat Copy / Quote fixes**: the Copy / Quote popup that appeared after selecting chat text is removed. Right-click in a chat to Copy / Quote the selected text, which stays selected; the menu also has **Search with Google** for the selected text (opens in the browser); with nothing selected they are greyed out. This also works while a file or terminal has focus, and Quote goes to the chat you clicked.
- **Keyboard shortcuts in menus and a Support link**: menus show keyboard shortcuts where one works (New session, chat Copy, terminal Copy / Paste). A GitHub icon in the bottom-right of the status bar opens the **Support Xade** dialog (tooltip "Support Xade").
- **Multi-session review findings**: new teams are told to broadcast review findings to their teammates.
- **Top bar and composer polish**: the Remote Relay button moves into the centered Home / Workspace group in the top bar, the Computer Use cursor icon is straightened, and the Auto and Computer Use buttons under the message box have larger icons, with a slightly larger CLI logo.

## 0.22.0

- **Opt-in Computer Use (host desktop control)**: let a single session inspect windows, click, type, scroll, and press keys in native apps and already-logged-in browser windows with zero VM or Docker dependency, powered by pinned `cua-driver` `v0.52.0` (MIT, downloaded on demand). Click **Computer: OFF** right after **Auto** to configure **Background** (non-focus-stealing) vs. **OS cursor** mode, toggle **Allow screenshots** (off by default for Local AI text models), check model security tier and macOS `CuaDriver.app` permissions, and stop control anytime via `⌃⌥⇧K` / `Ctrl+Alt+Shift+K` or the always-on-top Stop strip. Works with Claude Code, Codex (`≥ 0.171`), OpenCode, GitHub Copilot, and Local AI; macOS is the main target, with Windows and Linux X11 in preview. See [docs/computer-use.md](docs/computer-use.md).

## 0.21.0

- **Embedded terminal windows**: open real interactive shells inside Xade right next to your chats and files with `Cmd+Shift+T` (`Ctrl+Shift+T` on Linux/Windows) or from the Sessions menu. Configure any shell path via `"terminal_shell"` in `settings.json` (defaults to your login shell on Unix or PowerShell/`cmd` on Windows), with full ANSI 16/256/truecolor support, dark/light theme matching, 10k-line scrollback, drag selection/copy, bracketed paste, and clean child reaping on close or quit. See [docs/terminal.md](docs/terminal.md).
- **Shortcut update**: **New multi-session** moved from `Cmd/Ctrl+Shift+T` to `Cmd/Ctrl+Shift+N` (existing `settings.json` files are migrated automatically on launch).

## 0.20.1

- **Top bar fix**: at the minimum window size the top bar no longer overlaps in Spanish, Polish and Traditional Chinese; the search field now shrinks to make room for the view toggle and buttons.
- **Community files**: added a code of conduct, contributing guide, security policy, and issue and pull request templates.

## 0.20.0

- **Multilingual UI (English, Spanish, Polish, Traditional Chinese)**: Xade now speaks English, Spanish, Polish, and Traditional Chinese out of the box. Pick a language from the app menu (**Language**) or set `"language"` in `settings.json` (`"auto"` follows your OS locale and falls back to English), with off-thread system CJK font fallback for Traditional Chinese.
- **Local AI catalog update**: switched `Qwen4 35B A3B Uncensored` to the `AD-IQ3_S` build so it fits comfortably on 48 GB Apple Silicon Macs.

## 0.19.0

- **Zero-Config Local AI provider**: run both the open-weight GGUF model and the coding agent 100% locally with 1-click setup—no API keys, terminal commands, or JSON config. Open **Local models…** (or pick **Local AI** from the provider dropdown) to browse a hardware-ranked catalog (`Qwen3`, `Devstral Small 2507`, `GLM-4`, `Inkling 2 Mini`, and more) or fetch any HuggingFace GGUF repo. Xade automatically installs and checksum-verifies `llama-server` and `opencode`, shows live model-load and prompt-prefill progress, and reaps `llama-server` cleanly on idle or quit. See [docs/local.md](docs/local.md).

## 0.18.1

- **ACP provider consistency**: unified shared protocol, process shutdown, and permission handling across Antigravity, OpenCode, Grok, and GitHub Copilot so improvements apply consistently across all four providers.
- **File links in chat**: markdown links to local files (including `file://` links) now open in a Xade editor window instead of the system browser.

## 0.18.0

- **GitHub Copilot CLI provider**: Xade can now run sessions on `copilot`, next to Claude Code, Codex, Antigravity, OpenCode and Grok. Pick it on Home, fork to and from it, or add it to a Multi-Session team. Auto off asks before edits and shell commands and holds even if your environment sets `COPILOT_ALLOW_ALL` or `COPILOT_ASSISTED_APPROVAL`; edits open in the diff viewer. See [docs/copilot.md](docs/copilot.md).

## 0.17.1

- **Grok Build CLI provider**: Xade can now run sessions on `grok`, next to Claude Code, Codex, Antigravity and OpenCode. Pick it on Home, fork to and from it, or add it to a Multi-Session team. Auto off asks before edits and risky commands and holds even if your Grok config auto-approves; edits open in the diff viewer. See [docs/grok.md](docs/grok.md).
- **Unpushed changes in the Git modal**: when your branch is ahead of its upstream, the Git changes modal now includes unpushed commits alongside uncommitted changes, separates them into **UNCOMMITTED** and **UNPUSHED COMMITS** sections, and badges each file (`Uncommitted`, `Unpushed`, or `Unpushed + uncommitted`).
- **Inline & invisible-character diff highlights**: the diff viewer highlights changed character spans on paired lines and renders changed invisible characters (spaces `·`, tabs `→`, CR `↵`, NBSP `⍽`, BOM/zero-width markers) plus trailing whitespace visibly.
- **Status bar polish**: non-zero git ahead/behind and uncommitted change counts now highlight in the modified color, and clicking the active providers cluster opens the Status modal.

## 0.16.1

Fewer macOS folder-access prompts:

- **Xade stays in your workspace**: Xade no longer checks paths or loads images outside the session's workspace (temp folders, where pasted screenshots and agent scratch images live, still work), and the git status no longer scans a parent repository such as dotfiles in your home folder. This stops "Xade would like to access files in your Downloads / Desktop / Documents folder" prompts caused by paths mentioned in chat. Files the agent CLIs read are still prompted on Xade's behalf.

## 0.16.0

Backup export/import and faster workspace session creation:

- **Export & Import Backup**: use **Export Backup…** and **Import Backup…** in the top-left menu to save or restore your settings, sessions, multi-sessions, saved teams, and memory files as a single portable JSON file across machines. Corrupt or incompatible backup files are rejected with a clear message before anything is modified; valid imports show a confirmation summary, merge sessions idempotently without losing existing history, and keep your previous settings as `settings.json.bak`.
- **Workspace right-click New Session**: **New Session** is now the first item in a sidebar workspace's right-click menu, selecting that workspace and starting a session directly in it.

## 0.15.0

Git changes modal, sidebar `.gitignore` dimming, CLI versions in Status, and sidebar/status polish:

- **Git changes modal**: click the status bar's git section, **View → Git Changes**, or right-click any workspace or folder in the sidebar (**Git changes**) to browse uncommitted changes in a flat file tree on the left (scoped to that folder when opened from a subfolder) and inspect each file's side-by-side HEAD-vs-working-tree diff on the right, with **Open in Xade** and **Open in VS Code**.
- **Dimmed ignored files in the sidebar**: files and folders excluded by `.gitignore`, `.git/info/exclude`, or global gitignore draw dimmer in the sidebar tree (customizable via the `text_ignored` theme key in `settings.json`).
- **Installed CLI versions in Status**: the Status modal now shows each installed provider CLI's version (`claude`, `agy`, `codex`, `opencode`) alongside its status.
- **Workspace Memory shortcut**: right-click any workspace row in the sidebar and choose **Memory** to open that workspace's memory file directly.
- **Friendly missing-git message & secondary update pill**: when `git` is not installed, the app runs normally and shows an amber install hint linking to git-scm.com; the status bar's **Update available** pill now uses the neutral secondary button style.

## 0.14.0

Promote solo chats to Multi-Session, live activity ring on metrics, and smoother non-Claude startup:

- **Continue any session as Multi-Session**: click the team icon in any idle single session's header to add more models and move into a new Multi-Session carrying the prior user and assistant messages (without tool calls), while keeping the original conversation untouched.
- **Working activity ring on metrics**: while a turn runs, an orbiting accent arc animates around the context window ring (keeping your current context usage visible underneath) to show metrics will update when the turn completes.
- **Non-Claude startup fix**: all provider preflights now run concurrently in the background, and Home waits for pending checks before showing any error banner—fixing the spurious Claude error on OpenCode-only (and other non-Claude) setups.

## 0.13.1

Windows x86_64 support:

- **Windows release**: native `xade.exe` (x86_64) with embedded app icon, no background console window, and a PowerShell installer (`scripts/install.ps1`) that installs into `%LOCALAPPDATA%\Programs\Xade`, adds a Start Menu shortcut and updates your user PATH.
- **Cross-platform process and CLI lookup**: unified child-process lifecycle, home directory lookup (`%USERPROFILE%`) and `.exe`/`.cmd` binary resolution across Claude Code, Codex, Antigravity, OpenCode and VS Code.

## 0.13.0

Teams and shared memory across all four CLIs:

- **Shared Memory** (on by default; toggle `shared_memory` in `settings.json`): plain Markdown memory files (`global`, per-workspace and per-team, 4 KB per scope) read once on the first prompt of a new session so provider prompt caches stay intact. Models can save or propose changes with inline Undo/Save cards, and `/remember` and `/forget` work with zero tokens.
- **Teams**: save any Multi-Session roster (models and thinking levels, in order) with a user-only `instructions.md` sent first on turn 1 and its own team memory, then reuse or copy it in any workspace.
- **Teams dialog**: manage teams, edit `instructions.md` with conflict detection, and add or edit team memory entries in one place (**Teams…** in the top-left menu, **Manage…** in the Multi dialog, or **Edit team** in a team header).
- **Team chat attachments**: attach files with `+`, paste files or images from the clipboard, and mention files with `@` in Multi-Session chats just like single windows.

## 0.12.1

Three fixes in chat:

- Find draws the current match in the same font and place as the text around it.
- Clicking a link or text no longer opens the Copy / Quote popup; it takes a selection.
- The message box keeps the same space on both sides, whether or not a reply is running.

## 0.12.0

A fresh look:

- Inter for the interface and JetBrains Mono for code and files, with more space between lines in chat. Change either with `font_family` and `code_font_family` in settings.
- The sidebar marks only the file of the focused window.
- File windows wrap long lines; set `word_wrap` to `false` to scroll sideways instead.
- New line icons.
- Rounded buttons without outlines at rest, and a rounded message box.
- Quieter colors: a thin line marks the focused window, Stop is outlined and tabs are underlined.
- These notes now open after each update. Find them again under **What's new** in the top-left menu.
