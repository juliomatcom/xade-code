# Saved Teams

A saved team is a Multi-Session team you keep under a name. It stores the members, in order, with their provider, model, thinking level and optional role; an `instructions.md` you write; and its own team memory. You start it again from the New Multi-Session dialog, and the same roster starts in one window and one folder (Builders can work in their own copies, see [Builder worktrees](#builder-worktrees)).

A saved team does not keep Auto mode or chats. See [Multi-Session](multi-session.md) for how a team works once it runs.

## Save a team

There are three ways:

- **From the New Team Session dialog.** Choose **New (one-off)**, type a name in **Save as team**, then click **Start Team**.
- **From a running or reopened one-off session.** Click **Save team** in its header, type a name and press Enter.
- **In the Teams dialog.** Open it from the top-left menu (**Teams…**), click **New**, pick a starter template, name the team and click **Save**. **New** shows five templates: **Lead + Builder**, **Lead + Reviewer + Builder**, **Parallel Builders**, **Brainstorm**, and **Blank**. Picking one fills an editable draft with that template's roles, style and model choices; **Blank** starts with two models and no roles or style, and the named templates start with their name filled in (you can rename it, and two teams may share a name).

Two teams may share a name. Each team has its own id, so the name is only a label.

## Use a team

Click the team button in the top bar to start the team you last used in this workspace, or its arrow to pick another one.

To change a team before it starts, choose **New team…** from that arrow and pick the team in the **Team:** dropdown. Its members fill the rows. You can still change the models, names, roles, thinking levels and style before you start.

Or click **Start a session** at the bottom right of the Teams dialog: the selected team starts at once in the selected workspace (its name shows on hover).

Starting with changes keeps the link to the team, but does not change the saved team. To save your changes, click **Update team** in the dialog, or later use **Save session changes to team** in the session's header menu.

A member whose provider or model is no longer available is kept as saved and marked. **Start** stays off until you replace it.

## Handles

Each member gets a handle made from its model, such as `@opus` or `@sonnet`; a repeated model gets a number in the saved order (`@opus-2`). Teams saved before this naming keep their numbered handles (`@opus-1`). To rename a member, click the handle field at the start of its row, in the Teams dialog or the New Multi-Session dialog, and type a name (for example `ada`; blank keeps the generated one, shown in grey). Names use letters, digits, `-` and `_`, up to 24 characters, and a repeated name gets a number. Renaming a member also updates its `@handle` in the instructions open in the dialog. A running team keeps the handles it started with. Use it to address a member in a message (`@opus: plan this`), and in instructions (`@opus leads`). Members can also message each other directly with `<broadcast to="@handle">`, so instructions can say who talks to whom; see [Multi-Session](multi-session.md#how-the-models-talk).

## Roles and the Lead

Each member can have an optional role, shown in the **Role** column of the **Members** tab after its handle. Pick **No role**, one of the built-in roles (**Lead**, **Planner**, **Builder**, **Reviewer**, **Researcher**), or type your own in **Other role**. Built-in roles are stored in English; the menu labels follow your interface language.

A member with the **Lead** role turns on Lead routing for a chat started from this team:

- Other members message only the Lead; the Lead messages teammates by name.
- A new chat's **To:** pill starts on the Lead. The Lead role wins over the star when both exist.
- A Lead message that names no teammate stays in the Team feed and is not delivered; Xade Code sends the Lead one reminder to name a teammate.
- The roles are copied into a chat when it starts. Editing or deleting the saved team later does not change an open chat.

The Lead can always steer a working teammate with `<broadcast to="@handle" steer="true">` to stop or correct its current work.

When a teammate finishes a turn from the Lead without broadcasting, Xade Code sends it one reminder to report results or blockers back to the Lead. Silent reminder turns are not nudged again, and a team without a Lead never sends this reminder.

The star in the **Members** tab is separate from the Lead role. It still chooses the **To:** pill for a new chat when no member has the Lead role, and it hides while a row has the Lead role. Choosing the Lead role does not change the star, and choosing the star does not add a role. Only one member can have the Lead role at a time.

**Duplicate** (the copy icon before **Remove**) appends a copy of that member at the end of the list, with a new name ending `-2`, `-3`, and so on, and copies its instructions block. It copies the role too, except that a Lead copy gets no role. The original handles stay the same.

When at least one member has a role but none is Lead, a tip under the rows suggests choosing a Lead; **Save** stays available.

## Styles

Each saved team can have a style, picked in the **Members** tab below the rows and the **Save** button. The strip appears when any member has a role or the team has a style. Three thin rows pick it; clicking the row already saved clears it to no style. Beside the picker, a small picture shows who talks to whom, folding same-role teammates into one chip such as **Builder ×2** when there are many and a **+N** chip for the rest.

- **Lead directs** (the default for a team with a Lead): the Lead hands out the work and everyone reports back.
- **Plan together first**: the Lead agrees on a plan with the Planner and Reviewer before Builders start.
- **Open discussion**: everyone can message everyone by name, with or without a Lead.

A style that needs a Lead but has none shows a **Needs a Lead** line until a member gets the Lead role; **Save** stays available. Otherwise the line under the picker explains the picked style. The style is copied into a chat when it starts, resolved from the saved team and its roles (a Lead-dependent style without a Lead falls back to no style); opening or editing the saved team later does not change an open chat.

## Builder worktrees

When a team has at least one **Builder**, the **Members** tab also shows **Builders use their own copy (git worktree)** below the style strip, and the New Multi-Session dialog shows it too, so a one-off team can use it. It turns on by itself when the team has two or more Builders and turns off when it has fewer; clicking it keeps your choice. It is disabled until a member has the Builder role. **Parallel Builders** starts with it on.

With it on, each Builder works in its own git worktree under `<Xade data folder>/worktrees/<chat>/<handle>` instead of the main folder. Together with the roles, the first prompt tells each Builder its own folder and tells the Lead to land its work. Shared memory always belongs to the main folder, and everyone else works there. Ignored files such as `.env` and `node_modules` are not copied into a worktree, so a Builder installs or builds what it needs in its own copy. If the project is not a git repository, or git cannot make the copies, Xade Code says so and the Builders share the main folder.

Landing copies a Builder's changes into the main folder uncommitted: it never commits and never changes your HEAD, index or branches. A conflicting landing changes nothing in the main folder and puts the latest files with conflict markers in the Builder's worktree, so the Builder can fix them and land again. See [Multi-Session](multi-session.md#work-folders) for landing from the chat and removing worktrees.

## The Teams dialog

The Teams dialog lists your teams on the left, with **New**, **Copy** and **Delete** buttons. The selected team's name is editable. Three tabs show the selected team:

- **Members**: the providers, models, thinking levels and roles, in order. Use the **Role** menu to set or clear a role, **Duplicate** to copy a member, and the star to choose a default target when there is no Lead role. Below the rows are the style picker and the team picture.
- **Instructions**: the editor for `instructions.md`, with a preview button.
- **Memory**: the team's memory entries, with **Add**, **Edit** and **Delete**, a usage line out of 4 KB, and **Open file**.

Unsaved changes are asked about before you leave.

## Instructions

`instructions.md` is text you write. Xade Code sends it once in each member's first prompt in a new team session, after any shared memory (so memory comes first when it is on). This happens whether shared memory is on or off. A blank file sends nothing. There is no size cap.

- The chips above the editor pick what you edit: **Everyone** for the part all members read, or a member's handle for a block only that member reads, after the part for everyone. In the file, a line that is exactly `[@handle]` starts that member's block (older `[#handle]` files still work), and the text before the first such line is for everyone; a file without one is all for everyone. A `[@handle]` line inside a code block is plain text.
- A block follows its member: renaming, duplicating or removing a member in **Members** moves, copies or removes its block, and **Save** writes the members and the instructions together. A block whose handle no member has shows in the warning color and is sent to nobody.
- If the instructions mention a handle that is not in the team, a warning line under the chips lists it and suggests a close match when there is one. It does not block saving.
- **What the team is told** switches the editor to a read-only preview of what the selected chip sends, built from the current unsaved members, roles, style and instructions: the Lead rule when there is a Lead (using Open discussion wording when that style applies), the worktree rule and roles block (with `<its own folder>` for a Builder's path) when Builders use their own copy, then the instructions block (and the member's own block). The preview updates as you edit; an orphan shows its warning instead.
- Generated handles depend on a member's place in the roster, so name a member that has a block of its own.
- Edits apply only to team sessions started afterwards. Running and resumed sessions are never sent anything new, which keeps provider prompt caches intact.
- Save with **Save** or Cmd+S (Ctrl+S off macOS). **Open in editor** opens the file in your editor.
- A new team's instructions can be written before its first save; that **Save** writes the team and its instructions together. **Open in editor** and **Memory** wait until the team is saved.
- If the file changed on disk after Xade Code loaded it, choose **Reload** or **Overwrite**; Reload also drops unsaved member edits.
- Xade Code has no tag or command that lets a model change `instructions.md`. A CLI's own file tools could still edit it if you allow that.

## Team memory

Team memory is part of [Shared Memory](settings.md#shared-memory). It uses the same `- key: content` format, with up to 200 characters per entry and a 4 KB cap for the team. It is shared by that team in every workspace.

- A model can only propose a change. The proposal is a card with **Save** or **Forget**, and **Dismiss**. Nothing is written without a click.
- `/remember -t <text>` and `/forget -t <key>` apply at once. Edits in the Teams dialog apply at once too.
- With `shared_memory` off, a saved team still works with its members and instructions. Its team memory is not sent, and the tags and commands are off.

## Update, copy and rename

- **Edit team** (session header menu) opens the Teams dialog on that team.
- **Save session changes to team** (session header menu) saves this session's models, names, thinking levels and roles to the team, and the header says **Team saved** for a few seconds. It keeps the saved roles when the session has none of its own, and keeps the team's saved style and Builder worktree setting. It is off (hover says "No changes to save") while the session matches the team; a blank name and the handle it generates count as the same.
- **Copy as new team** (session header menu) makes a new team from this session's roster, with the team's style, instructions and memory. The session stays linked to the original.
- **Copy** in the Teams dialog makes a copy of the selected team, style and Builder worktree setting included.
- Naming and saving a running chat as a team uses the chat's style.
- To rename a team, edit its name in the Teams dialog.

## Save mid-session

A one-off team has no instructions or team memory until you save it. After you save a running session, team memory works at once. Members that are already talking are told nothing. Members that have not started yet receive the instructions and memory with their first prompt.

## Delete

**Delete** asks for confirmation. It removes the team, its `instructions.md` and its team memory. Past chats stay and reopen as one-off sessions.

## Files

Saved teams live in Xade Code's data folder, next to the memory folder:

- `teams/<name-slug>-<id8>/team.json` holds the team's name, id, roster and optional style, and `instructions.md` holds the instructions (the slug comes from the name when the team is created and stays fixed across renames).
- `memory/team-<name-slug>-<id8>.md` holds the team memory.

`instructions.md` can be edited in Xade Code or in any editor.
