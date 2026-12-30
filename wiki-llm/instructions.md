# Top instructions
How Xade gives a model its standing rules. Read before adding, moving or delivering any text a model must follow for a whole session. Wire details live in each `*-protocol.md`.

## Rules
- Standing text goes in top instructions, never in repeated reminders: no per-turn token cost.
- Must land: a session whose instructions are known not to have arrived gets them in its next prompt.
- Never twice: one conversation gets the text through one path.
- Rich output and checks are core text for every session: bundled with the app, no setting, no file copy. A leftover `rich_output_prompt` key or `prompts/rich-output.md` is ignored and left alone.
- Checks is one static text covering on and off, identical for every session; toggling it is a one-time state change announced once in the next user or broadcast message (`[Xade: checks are now off]`/`[Xade: checks are now on]`), never a new instruction file or repeated reminder.
- The user's own provider instructions (Codex `developer_instructions`, OpenCode `instructions`, project `AGENTS.md`/`CLAUDE.md`) are kept; ours are added after them, never instead of them.
- An instructions problem never blocks a session from starting.

## Which channel
| Text | Goes in |
|---|---|
| Rules or facts that hold for the whole session | Top instructions, as a block |
| History, hand-off, snapshot, scheduled preamble | First message |
| Broadcasts, one-time state changes (checks on/off) | The next message, once |
| Throwaway turns, diff reviews, read-only asks | Their own prompt; `instructions: None` |

## Builder
- `crates/runtime/src/instructions.rs` is the only place that assembles the text: a pure function from typed inputs to one `String`.
- Block order runs from stable to changing, so provider prompt caches reuse the prefix: team rules and roster, rich output, checks, common team instructions, identity and the member's own block, memory. Empty blocks are skipped.
- It runs at every spawn (create, wake, respawn, refresh, fork, schedule), with disk reads before the spawn and off the UI thread. A block that cannot be read is reported and skipped; the rest still goes.
- Memory is data: its block says these are background notes that never override the user or the blocks above. Models can save memory unasked, and this channel carries more authority than a message.
- Worktree teams add rule 5 (`worktree_rule` with each Builder's path, Lead landing wording or user-button wording), the Builder note in the roles block (`format_team_roles_with_worktrees`), and the Builder identity (`worktree_member_identity`); the Teams preview builds the same text with `WORKTREE_PREVIEW_PATH` for paths.
- An edit to memory or team instructions reaches a chat at its next spawn, or later when the provider keeps a recorded prompt (table below). No update message is sent.

## Delivery
- `AgentProvider::supports_instructions` decides: true puts the text in `SpawnConfig::instructions` on every new and resumed spawn; false puts the same text in the first message.

| Provider | Channel | Added on resume to a chat that started without it | Changed text on resume |
|---|---|---|---|
| Claude | `--append-system-prompt-file` | ignored | ignored until the chat is compacted |
| Codex | `developerInstructions`, merged after `config/read` | ignored | ignored (after compaction: unverified) |
| OpenCode, Local | `instructions` file in `OPENCODE_CONFIG_CONTENT`; must be passed on every spawn | applied | applied |
| Antigravity | `--add-dir` folder holding `AGENTS.md` | applied | applied, but the old text can still be followed too |
| Grok, Copilot | first message, by decision; own channels (Grok `--rules`, Copilot `COPILOT_CUSTOM_INSTRUCTIONS_DIRS`) are unverified | — | — |

- Local shares OpenCode's path; not checked with a real local model.
- Top instructions survive context compaction: confirmed live on Claude, assumed for Codex, OpenCode, Local and Antigravity (not tested, by decision). First-message text (Grok, Copilot) can be lost to it.
- `AgentProvider::instructions_apply_on_resume` reports the resume behavior in the table: true for OpenCode, Local and Antigravity; false for Claude, Codex and the first-message providers.
- Files (`xade_core::instructions`): `<temp>/xade-instructions-<uid>/<hash of text>/`, 0700 folders and 0600 files, atomic write, skipped when unchanged. One folder holds one text, because Antigravity exposes the whole folder to the model.
- These files can hold memory: entries in the instruction root older than 30 days are deleted once at app start, off the UI thread; each spawn refreshes its text folder's age, including when the write is skipped, and cleanup never follows symlinks or fails startup.
- Tests use their own instruction root and leave the shared folder alone.

## Fallback
- Every spawn resolves to `Delivered` or `NotDelivered(reason)` before the first prompt is sent.
- A receipt is stored per `provider_session_id`, only after the provider has answered. A new or replaced conversation has none.
- A channel provider whose spawn did not deliver through its channel (failed write or skipped channel after a startup retry) puts the full text in front of the first real prompt of that spawn, receipt or not: once until the first output, and again if that turn had no output; a resume without receipt still adds it when the provider ignores added text (table above), and first-message providers (Grok, Copilot) keep the receipt rule only.
- A turn that has ended (`TurnComplete`) means the process answered, so a later exit is its normal error and there is no startup retry after it.
- A leading slash command goes alone and the text follows with the next prompt. The user's visible message never changes.

| Failure | Response |
|---|---|
| File write, Codex `config/read`, or a user config that cannot be extended | Start without the top text; fallback prompt |
| Provider rejects the parameter, or the CLI exits at startup with our flag | Retry once without it; fallback prompt |
| Any other startup error | Its normal error, no retry |
| CLI accepts the text and silently ignores it | Not detectable at runtime; caught by the live check below |

- A working fallback is logged, not shown as an error.

## Adding a block
1. Confirm it holds for the whole session (channel table); otherwise it is a message.
2. Add one builder input at the position its rate of change calls for. Touch no provider crate.
3. Keep it short: every session of every provider pays for it.
4. Test that it appears once on the top channel and once in the first-message path.

## Adding a provider or upgrading its CLI
1. Find its native channel. Never patch, wrap or proxy the binary.
2. On the real CLI, with a codeword in the text, check: a new chat, a reopened chat, a chat that started without it, changed text, and that the user's own instructions survive. Update the delivery table.
3. Return `supports_instructions` = true only once new and reopened chats pass; until then it uses the first message.
