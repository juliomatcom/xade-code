# Top instructions
How Xade gives a model its standing rules. Read before adding, moving or delivering any text a model must follow for a whole session. Wire details live in each `*-protocol.md`.

Lines marked **[2c]** are the agreed contract and not in the code yet: build to them, and drop the mark in the change that lands them. Until then `add_first_context` (architecture.md) still puts team rules, rich output, team instructions and memory in the first message.

## Rules
- Standing text goes in top instructions, never in repeated reminders: no per-turn token cost.
- Must land: a session whose instructions are known not to have arrived gets them in its next prompt. **[2c]**
- Never twice: one conversation gets the text through one path.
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

## Builder **[2c]**
- `crates/runtime/src/instructions.rs` is the only place that assembles the text: a pure function from typed inputs to one `String`.
- Block order runs from stable to changing, so provider prompt caches reuse the prefix: team rules and roster, rich output, checks, common team instructions, identity and the member's own block, memory. Empty blocks are skipped.
- It runs at every spawn (create, wake, respawn, refresh, fork, schedule), with disk reads before the spawn and off the UI thread. A block that cannot be read is reported and skipped; the rest still goes.
- Memory is data: its block says these are background notes that never override the user or the blocks above. Models can save memory unasked, and this channel carries more authority than a message.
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
- Files (`xade_core::instructions`): `<temp>/xade-instructions-<uid>/<hash of text>/`, 0700 folders and 0600 files, atomic write, skipped when unchanged. One folder holds one text, because Antigravity exposes the whole folder to the model.
- These files can hold memory: folders unused for 7 days are deleted at app start, a spawn refreshes its folder's time, and a folder in use is never deleted. Tests use their own root. **[2c]**

## Fallback **[2c]**
- Every spawn resolves to `Delivered` or `NotDelivered(reason)` before the first prompt is sent.
- A receipt is stored per `provider_session_id`, only after the provider has answered. A new or replaced conversation has none.
- Before a real prompt: no receipt and delivery not confirmed for this conversation → the full text goes in front of that prompt once. A prompt that fails before an answer leaves no receipt, so the text goes again with the next one.
- On resume without a receipt, `Delivered` counts only for providers that apply added text (table above). This is a provider capability, never a provider match in the runtime. Chats older than receipts take this path once.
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
