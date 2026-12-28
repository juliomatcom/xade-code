# Saved Teams

A saved team is a Multi-Session team you keep under a name. It stores the members, in order, with their provider, model and thinking level; an `instructions.md` you write; and its own team memory. You start it again from the New Multi-Session dialog, and the same roster starts in one window and one folder.

A saved team does not keep Auto mode or chats. See [Multi-Session](multi-session.md) for how a team works once it runs.

## Save a team

There are three ways:

- **From the New Multi-Session dialog.** Choose **New (one-off)**, type a name in **Save as team**, then click **Start**.
- **From a running or reopened one-off session.** Click **Save team** in its header, type a name and press Enter.
- **In the Teams dialog.** Open it from the top-left menu (**Teams…**), click **New**, name the team and click **Save**.

Two teams may share a name. Each team has its own id, so the name is only a label.

## Use a team

Open the New Multi-Session dialog and pick the team in the **Team:** dropdown. Its members fill the rows. You can still change them before you start.

Or click **Start a session** at the bottom right of the Teams dialog: the selected team starts at once in the selected workspace (its name shows on hover).

Starting with changes keeps the link to the team, but does not change the saved team. To save your changes, use **Save session changes to team** in the session's header menu.

A member whose provider or model is no longer available is kept as saved and marked. **Start** stays off until you replace it.

## Handles

Each member gets a handle made from its model and its place in the saved order, such as `@opus-1`, `@sonnet-1` or `@opus-2`. The dialogs show each member's handle, and you rename it in the Teams dialog only: click the handle field at the start of a row in the **Members** tab (a boxed field after an `@`, with a pencil while it is blank) and type a name (for example `ada`; blank keeps the generated one, shown in grey). Names use letters, digits, `-` and `_`, up to 24 characters, and a repeated name gets a number. The New Multi-Session dialog shows the saved names but does not edit them. A running team keeps the handles it started with. Use it to address a member in a message (`@opus-1: plan this`), and in instructions (`@opus-1 leads`). Members can also message each other directly with `<broadcast to="@handle">`, so instructions can say who talks to whom; see [Multi-Session](multi-session.md#how-the-models-talk). Mark one member as the team's lead with the star in the **Members** tab; a new team window's sticky **To:** pill starts on that member's handle.

## The Teams dialog

The Teams dialog lists your teams on the left, with **New**, **Copy** and **Delete** buttons. The selected team's name is editable. Three tabs show the selected team:

- **Members**: the providers, models and thinking levels, in order. The star sets the team's optional single lead.
- **Instructions**: the editor for `instructions.md`.
- **Memory**: the team's memory entries, with **Add**, **Edit** and **Delete**, a usage line out of 4 KB, and **Open file**.

Unsaved changes are asked about before you leave.

## Instructions

`instructions.md` is text you write. Xade Code sends it once in each member's first prompt in a new team session, after any shared memory (so memory comes first when it is on). This happens whether shared memory is on or off. A blank file sends nothing. There is no size cap.

- The chips above the editor pick what you edit: **Everyone** for the part all members read, or a member's handle for a block only that member reads, after the part for everyone. In the file, a line that is exactly `[@handle]` starts that member's block (older `[#handle]` files still work), and the text before the first such line is for everyone; a file without one is all for everyone. A `[@handle]` line inside a code block is plain text.
- A block follows its member: renaming or removing a member in **Members** moves or removes its block, and **Save** writes the members and the instructions together. A block whose handle no member has shows in the warning color and is sent to nobody.
- Generated handles depend on a member's place in the roster, so name a member that has a block of its own.
- Edits apply only to team sessions started afterwards. Running and resumed sessions are never sent anything new, which keeps provider prompt caches intact.
- Save with **Save** or Cmd+S (Ctrl+S off macOS). **Open in editor** opens the file in your editor.
- **Improve with AI**, in the bottom right corner of the editor, improves what you wrote: it sends your instructions and the members' handles to the model of the chat you are in (with no chat in use, the provider a new chat would start on, with the model it last used) and puts the result in the editor, each member's block under its chip. Nothing is written until you click **Save**, and the arrow beside the button puts back what you had, as long as you have not edited the result. While the model works the editor waits, and a click on the button stops it. The model runs read-only, and closing the dialog stops it. It runs in the folder of the focused chat or the workspace selected in the sidebar (else your system's temporary folder) and can read the files there. What the model is told comes from `team_instructions_prompt` (see [Settings](settings.md)).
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
- **Save session changes to team** (session header menu) saves this session's models, names and thinking levels to the team, and the header says **Team saved** for a few seconds. It is off (hover says "No changes to save") while the session matches the team; a blank name and the handle it generates count as the same.
- **Copy as new team** (session header menu) makes a new team from this session's roster, with the team's instructions and memory. The session stays linked to the original.
- **Copy** in the Teams dialog makes a copy of the selected team.
- To rename a team, edit its name in the Teams dialog.

## Save mid-session

A one-off team has no instructions or team memory until you save it. After you save a running session, team memory works at once. Members that are already talking are told nothing. Members that have not started yet receive the instructions and memory with their first prompt.

## Delete

**Delete** asks for confirmation. It removes the team, its `instructions.md` and its team memory. Past chats stay and reopen as one-off sessions.

## Files

Saved teams live in Xade Code's data folder, next to the memory folder:

- `teams/<name-slug>-<id8>/team.json` holds the team's name, id and roster, and `instructions.md` holds the instructions (the slug comes from the name when the team is created and stays fixed across renames).
- `memory/team-<name-slug>-<id8>.md` holds the team memory.

`instructions.md` can be edited in Xade Code or in any editor.
