# Multi-Session

A Multi-Session is a team of models in one window, all working on the same project and sharing one folder unless Builders use their own git worktrees ([Builder worktrees](teams.md#builder-worktrees)). One can plan while others build and test, and they pass work to each other without you copying text between sessions.

![The Team feed: a lead's broadcast, then replies from two teammates](images/multi-session-team.webp)

## Start a team

Select a workspace in the sidebar. The top bar has two buttons side by side: the first starts a solo session with one model, the second a team. Each names what it starts; hover a cut name to see it whole. The arrow beside the solo button opens the same model picker as the message box: what you pick there, or in a solo session's message box, is what the next solo session starts on.

- **Click the team button** (two people), or press Cmd+Shift+N (Ctrl+Shift+N off macOS), to start the saved team you last used in this workspace. With no saved team it reads **New team** and opens the dialog below.
- **Click its arrow** to start another saved team, set up a **New team…** or manage your teams.
- The same button is on each open project in the sidebar. The **+** beside a team's tab starts that team again; right-click it for a solo session.
- If a member's CLI or model is not available, the team opens in the dialog instead, with that member marked, so you can change it.

![The New Team Session dialog with three members](images/multi-session-new.webp)

To keep a team for next time, save it; see [Saved Teams](teams.md).

- Each row is one member: provider, model, thinking level and Auto. Members can mix providers, use only one, or repeat a model. The **Role** column gives a member a role or makes it the Lead (see [Roles and the Lead](teams.md#roles-and-the-lead)).
- Each member gets a handle from its model name, such as `@opus` or `@sonnet`; a repeat gets a number (`@opus-2`). Click the handle field to type your own (see [Handles](teams.md#handles)).
- **Starter templates** set the roles and the style for you; a new chat starts with **Lead + Builder**. Pick **Blank** for no roles, and write your own **Instructions** for the team if you want. They are kept with the chat, and move to the team's instructions if you save it as a team.
- **Builders use their own copy (git worktree)** appears when a member has the Builder role (it turns on by itself with two or more); see [Work folders](#work-folders).
- The members, their models and their handles are fixed once the team starts. Thinking level and Auto can still be changed. The style is fixed too (see [Styles](teams.md#styles)); choose it before starting.
- The title is optional; without one, your first message names the team.
- **Auto starts on for every member.** Turn it off in the dialog to approve tool calls and review code changes before they are applied.

## Send messages

- A message targets the **To:** pill: **All** by default, or the chat's **Lead** role on a new or reopened window. Without a Lead role, a saved team's star lead still sets the initial target. The pill stays selected across sends until you pick another.
- Start it with `@handle:` to send it to one for that message only, for example `@opus: plan this and hand off the tests`, without moving the pill. Typing `@` suggests handles, and the **To:** buttons under the box set the sticky target.
- If a member is busy, your message follows the [`send_while_running` setting](settings.md#general-keys): it is queued, or it steers the running turn. Cmd+Enter (or `send_other` when `send_on_enter` is `false`) does the other one.
- Click a **Queued** pill on a waiting Team feed prompt or broadcast to **Steer** it now: working members read it mid-turn, idle ones start a turn, and members still starting or waiting for approval keep it queued.

## How the models talk

- A member's normal reply is shown only to you. Its teammates do not see it.
- To reach the team, a member wraps text in `<broadcast>...</broadcast>`. Every other running member receives it. The Team feed shows it in a bluish box marked **Model-to-model**.
- To reach only some teammates, put their handles in the tag: `<broadcast to="@sonnet, @neon">...</broadcast>`. Only those members receive it, and the Team feed and the sender's message show who it went to (`@opus → @sonnet`). Handles are written with `@`; `#` is for files. Unknown or ambiguous handles, or a sender mixed with unknown names, send it to the whole team; a `to` naming only the sender keeps the message in the Team feed addressed to the sender and delivers it to nobody. Handles match exactly, by a unique prefix, or within one edit for four or more characters. A numbered handle that does not exist, such as `@opus-3` in a team with `@opus` and `@opus-2`, counts as unknown.
- When a team has a **Lead** role, routing follows its style. Under **Lead directs** and **Plan together first**, every other member's broadcast goes to the Lead, whatever name it carries; a broadcast the member aimed at another teammate is rerouted, keeps the names in the Team feed (`@flash → @neon (for @opus)`), and tells the Lead to forward it if needed. Under **Open discussion**, a member who names teammates sends the broadcast directly to exactly those named (not to the Lead), while one that names nobody still reaches only the Lead; the Lead's own rules do not change. The Lead's broadcasts go only to the teammates it names; one that names no teammate stays in the Team feed (`@neon · not delivered, no teammate named`) and reaches nobody, and Xade Code sends the Lead one reminder to name a teammate. If the Lead is in Error, waiting reports stay queued and arrive after its next turn. A chat without a Lead role uses the rules above unchanged. See [Roles and the Lead](teams.md#roles-and-the-lead) and [Styles](teams.md#styles).
- Xade Code explains these rules, the team's style and who is on the team in each member's first prompt. It adds no tools or MCP servers to your CLIs. When to broadcast is each model's own call.
- By default, broadcasts are delivered when the sender's turn ends, not mid-turn. An ordinary broadcast never interrupts a busy member: it waits until that recipient's turn ends, and several waiting ones arrive together. A team's Lead can always use `<broadcast to="@handle" steer="true">` to stop or correct a working teammate mid-turn or announce a change, even with [`team_send_while_running`](settings.md#general-keys) set to `"queue"`. With that setting set to `"steer"` (off by default), other teammates can use it too; ordinary broadcasts still wait, rerouted messages never steer, and the setting applies fully to new teams. An `Idle` target starts a normal turn immediately (counting a hop); open teams pick up the Lead syntax on the next teammate message.
- When a teammate finishes a turn started by the Lead without broadcasting, Xade Code sends it one reminder to report results or blockers to the Lead. The reminder is not stored in the Team feed and counts no hop; it waits while background work or queued messages run and while broadcasts are paused, and it is not repeated after a silent reminder turn, an interrupt or an ordinary user message. Leadless teams never send it.
- Broadcast rounds are not limited by default. To make delivery pause after a run of agent-to-agent broadcasts without a message from you, set [`max_broadcast_hops`](settings.md#general-keys) to a whole number from 1 to 1000; clicking **Resume broadcasts** or sending a message continues. Relaying through a Lead uses more hops—one for the member's report and another when the Lead forwards it—so a low cap can pause a Lead team sooner.

## Follow the work

- **Team** shows your messages, every reply and every broadcast, including replies still being written.
- Each **@handle** tab shows that member's own conversation with its tool calls and code changes. There you can change its thinking level or Auto, see how full its context is, and stop just that member. Cmd+Shift+A toggles Auto for the open tab. The tabs run **Team**, then the chat's Lead with a star, then the rest in roster order (without a Lead, roster order only).
- When a member waits for approval, the Team tab shows a **Review @handle** button.
- **Stop All**, or Cmd+period, stops every member and drops queued messages and broadcasts.

![A member's tab: the broadcast it received, then its tool calls](images/multi-session-member.webp)

## Work folders

By default all members work in the same working tree, with no separate copies or branches. Xade Code asks them to agree on who edits which files and who runs git, but it does not enforce it. Give each member its own part of the task.

When the team has **Builders use their own copy (git worktree)** on (see [Builder worktrees](teams.md#builder-worktrees)), each **Builder** works in its own git worktree under `<Xade data folder>/worktrees/<chat>/<handle>`. Everyone else works in the main folder, and Shared Memory belongs to the main folder. Ignored files such as `.env` and `node_modules` are not copied, so a Builder installs or builds what it needs.

- **Builder cards**: a Builder's Result Card says whether that turn's files are still in its worktree or have landed in the main folder. Its checks run in its worktree, so a green check there is proof for its copy, not the main folder.
- **Lead landing**: only the Lead can land, by writing `<land>@builder-1</land>` (several: `<land>@a, @b</land>`) in its reply. The tag appears in chat as a short landing line. Xade Code copies the changes into the main folder uncommitted and answers the Lead with the result, and the landed files appear on the Lead's own card. Landing never commits and never changes your HEAD, index or branches.
- **Conflicts**: if a Builder's work conflicts with the main folder, nothing is landed; the Builder's worktree gets the latest main files with conflict markers, and the result says which files conflict. Ask the Builder to fix them, then land again.
- **Landing by button**: on a Builder's latest unlanded card, when it is idle, a **Land** button does the same as the Lead's tag. It is refused while the Builder is still working, and a conflict shows under the card.
- **Removing a worktree**: on a Builder's latest landed card, when idle and its folder exists, a trash button removes the worktree and its ignored files to free disk space. The chat stays, its history stays, and the folder is made again at the same path if the Builder works again. A worktree with unlanded work is kept with the reason.
- **Cleanup**: **Settings > General** shows the **Worktrees** row with the disk space used and **Clean up worktrees**, which removes worktrees with nothing left to land (and orphaned folders) and keeps one with unlanded work, in use, or from a project that cannot be checked, listing each kept folder with its path and reason. Archiving a chat also tries to remove its worktrees and tells you which stayed.

Every member is a separate session with your provider, so a team uses quota faster than one session does.

## Saved teams

- A team is one card on Home, showing its members' handles. Its members are not listed on their own.
- Search covers the team's title, your messages and the broadcasts.
- Teams left open come back when Xade Code restarts, like other windows (see `restore_windows`).
- To rename a team, click its title.
- Deleting a team from its Home card also deletes its members' conversations from their providers.
- A member cannot be forked, renamed or deleted on its own.
