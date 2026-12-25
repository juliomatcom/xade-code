# Grok Build CLI protocol (ACP)
Verified against the unified `grok` 2.0.9 with fixtures in `crates/grok/fixtures/` (re-record with `python3 -I crates/grok/scripts/record.py <scenario> <mktemp -d>` after a CLI upgrade; spends a little quota). Fixture lines are `{"dir": "in"|"out"|"meta", "frame": …}`; meta `restart` marks a second process. Integration is ACP (`grok agent --no-leader stdio`, JSON-RPC 2.0, one JSON object per line).

## Binary
- The supported CLI is the unified build: `curl -fsSL https://x.ai/cli/unified/install.sh | bash`, `--version` `grok 2.0.9 (…, public 1.0.100) [unified]`. It links `~/.local/bin/grok` → `~/.grok/bin/grok` → `~/.grok/downloads/agent-host-<ver>`. Its `grok.com` auth method is labelled "Sign in with Cursor"; that is not the legacy Cursor CLI.
- Lookup: `$PATH`, `~/.grok/bin`, `~/.local/bin`, `/opt/homebrew/bin`, `/usr/local/bin`. An older stable `grok` (1.x) earlier on `$PATH` wins; the user removes it.
- The recorder sandboxes with `GROK_HOME=<tmp>` + `GROK_AUTH_PATH=~/.grok/auth.json` (path only, file never read) and refuses a non-`[unified]` binary; Xade never sets either variable.

## Spawn
- `grok agent --no-leader stdio`, cwd = session directory, own process group, environment untouched. `--no-leader` keeps it off the shared `~/.grok/leader.sock` daemon.
- Closing stdin exits 0. Unknown method → `-32601 "Method not found"` (unknown_method).

## Handshake
- `initialize` `{protocolVersion:1, clientCapabilities:{fs:{readTextFile:false,writeTextFile:false}, terminal:false}}` → `agentCapabilities` (`loadSession`, `sessionCapabilities {list,resume,close}`), `authMethods` (`cached_token`, `grok.com`; default `cached_token`), `_meta.agentVersion`. `_meta.modelState` lists only `default` ("Auto"): the real catalog comes with the session.
- No `authenticate` call: the cached sign-in applies by itself (auth). Signed out, `session/new` is `-32000 "Authentication required"`.
- `mcpServers` carries Xade's `computer` server (stdio) when Computer Use is on, else `[]`; unverified against `grok`, so `supports_computer_use` is off.
- `session/new` `{cwd, mcpServers:[]}` → `sessionId` (UUID), `modes` (`default`, `plan`, `ask`; ignored), `models {currentModelId, availableModels[{modelId, _meta.totalContextTokens}], _meta.acceptsUnlistedModelIds}`, `configOptions`. It persists a session even with no prompt (new_only): create lazily on the first prompt.
- `configOptions` has only `model` (e.g. `grok-4.7`; the list depends on the account). There is no effort option: `reasoning_effort` is `-32602 "unknown config option"` (resume_model).
- `session/set_config_option` `{sessionId, configId:"model", value}` → `{configOptions}`. Unknown model → `-32602 "Invalid params"`, data `"Cannot use this model: <id>. Available models: …"`; the session stays usable (bad_model).
- `session/resume` `{sessionId, cwd, mcpServers:[]}` → `modes`, `models`, `configOptions`; no history replay; context and model kept, so only a model that differs from `currentValue` is set. Unknown id → `-32603 "Path not found."`, `data.code:"FS_NOT_FOUND"` (bad_resume).

## Turn
- `session/prompt` → `{stopReason, _meta:{modelId, inputTokens, outputTokens, cachedReadTokens, reasoningTokens, totalTokens, usage:{…}}}`. Usage is under `_meta`, per turn, `inputTokens` includes cache reads, so they are subtracted (two_turns). There is no `usage_update`; the context size is the model's `totalContextTokens`.
- `session/update` kinds used: `agent_message_chunk`, `agent_thought_chunk`, `tool_call`, `tool_call_update`; `session_info_update` and `config_option_update` are ignored.
- Every `_x.ai/*` notification (`session/setup`, `session_notification`, `queue/changed`, `sessions/changed`, `models/update`, `settings/update`, `announcements/update`, `mcp/*`, `session/prompt_complete`) is ignored, and so is a response whose id matches no request (`{"id":"skills-reload",…}`).
- Tool call: `tool_call` carries `title` = tool name, plain `rawInput` and `_meta["x.ai/tool"].name`; updates add `kind` and a human `title`. Names seen: `run_terminal_command`, `search_replace`, `grep`, `read_file`, `glob`.
- Event names (`translate.rs`): `search_replace` → Edit, `run_terminal_command` → Bash, `grep` → Grep; other names pass through (`read_file` and `glob` use `target_file` / `target_directory`, not Claude's keys). Bash results prefer the decoded `output` bytes over `output_for_prompt`.
- Terminal results: `completed`/`failed`. `rawOutput` byte fields (`output`, `stdout`) are arrays of byte values; edits carry `content:[{type:"diff",path,oldText,newText}]` before and after the permission (edit). An integer `rawOutput.exit_code` not timed out or signalled becomes the structured `exit_code` for check trust.
- Steer: a second `session/prompt` mid-turn is queued, not merged: the first resolves `end_turn`, then the second runs and resolves (steer). The turn ends when no prompt is outstanding.
- Cancel: notification `session/cancel` → `stopReason:"cancelled"`, `_meta.cancellationCategory:"MidTurnAbort"`; the process stays usable (interrupt). With a request pending, answer it `{"outcome":{"outcome":"cancelled"}}` first (interrupt_pending_permission).

## Permissions
- `grok agent` starts in ask mode unless the user's `[ui] permission_mode` (`~/.grok/config.toml`) is `auto` or `always-approve`; then no request is sent (user_config_mode).
- `_meta:{yoloMode:false, autoMode:false}` on `session/new` and `session/resume` pins ask mode for that session whatever the config says (user_config_override). Xade sends it on every new and resume, Auto on or off: Auto ON answers each request `allow-once`, so toggling Auto needs no respawn.
- Ask mode gates edits and risky shell commands (`rm -rf`, `curl`, `git init`, `pip`) but runs harmless ones (`echo`, `touch`) unasked (shell_gate). That is Grok's own policy.
- Request `session/request_permission`, **integer** id from 0, `params.toolCall {toolCallId, kind, title, rawInput}`, options `allow-once` (allow_once), `allow-edits-session` (allow_always), `reject-once` (reject_once); picked by `kind`.
- Reject: the tool fails (`_meta.toolNotRun:"rejected"`) and the prompt ends `cancelled`, `cancellationCategory:"PermissionRejected"`: a normal end, not an interrupt (edit_deny).
- Never send `/always-approve`: it saves `ui.permission_mode` into the user's config.

## One-shot commands (run with cwd `/`)
- `grok models`: `You are logged in with <host>.` / `You are not authenticated.`, then `Default model: <id>`, then `  * <id> (default)` / `  - <id>` lines (oneshot).
- `grok usage --json` → `{status:"ok", plan, period, usedPercent, resetsAt, payAsYouGo, partialFailure}`: one monthly-style window, which `QuotaKind` (5 h / 7 d) cannot express yet, so no quota is shown.
- `grok sessions delete <id>` exits 0, also for an unknown id (`Session '<id>' not found.`); a non-zero exit is an error.
