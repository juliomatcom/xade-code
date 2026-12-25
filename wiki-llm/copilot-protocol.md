# GitHub Copilot CLI protocol (ACP)
Verified against `copilot` 1.0.121 with fixtures in `crates/copilot/fixtures/` (re-record with `python3 -I crates/copilot/scripts/record.py <scenario> <mktemp -d>` after a CLI upgrade; every prompt spends one premium request, the recorder caps a run at `--max-prompts` 3). Fixture lines are `{"dir": "in"|"out"|"meta", "frame": …}`; `edit_shell_gate`, `env_allow_all_bypass` and `steer_cancel` are verbatim server frames from probe transcripts with regenerated `in` frames. Integration is ACP (`copilot --acp`, JSON-RPC 2.0, one JSON object per line).

## Binary
- Install `curl -fsSL https://gh.io/copilot-install | bash`, sign in with `copilot login`; `--version` prints `GitHub Copilot CLI 1.0.121.` (`parse_version` trims the trailing dot).
- Lookup: `$PATH`, `~/.local/bin`, `/opt/homebrew/bin`, `/usr/local/bin`. Preflight runs `copilot --version` (cwd `/`), then the catalog probe (`probe.rs`) under a temp `COPILOT_HOME` and cwd removed afterwards; the probe never fails preflight; a token only inside `~/.copilot` reads as signed out there and the catalog comes from the first live session.
- Sign-in is the CLI's own (it falls back to `gh auth token`); Xade never reads a token. The recorder fakes signed-out with a stub `gh` first on `PATH`, `COPILOT_HOME=<tmp>` and `COPILOT_GITHUB_TOKEN`/`GH_TOKEN`/`GITHUB_TOKEN` cleared.

## Spawn
- `copilot --acp`, cwd = session directory, own process group. `COPILOT_ALLOW_ALL` and `COPILOT_ASSISTED_APPROVAL` are removed from the child environment (see Permissions).
- Shutdown: close stdin (3 s), SIGTERM the group (2 s), SIGKILL. Unknown method → `-32601` (unknown_method).

## Handshake
- `initialize` needs `clientCapabilities._meta["github.com/copilot"].interactive = true` plus `clientInfo` → `protocolVersion:1`, `agentCapabilities` (`loadSession`, `sessionCapabilities {close,list}`), `authMethods` (`copilot-login`), `agentInfo.version`.
- `session/new` `{cwd, mcpServers:[]}` → `sessionId` (UUID), `configOptions` (`mode`, `allow_all`, and `model` when advertised). It creates `~/.copilot/session-state/<id>/` even with no prompt (set_config), so live sessions call it lazily with the first prompt; the probe's session lives in its temp home.
- Signed out, `session/new` is `-32000 "Authentication required"` (signed_out) → "Copilot is not signed in. Run `copilot login` in a terminal."
- `session/load` `{sessionId, cwd, mcpServers:[]}` replays the whole history as `session/update`s BEFORE its response (load_replay): Xade mutes updates while a load is in flight and takes `sessionId` from the response. Unknown id → `-32002 "Resource not found"` (bad_load). There is no `session/resume`.
- `session/set_config_option` `{sessionId, configId, value}` answers `{configOptions}` and emits `config_option_update` (ignored); `mode` also emits `current_mode_update` (ignored).

## MCP servers
- Copilot rejects stdio servers in ACP `mcpServers`; it takes `--additional-mcp-config <json>` (`type:"local"`, `${VAR}` expanded from its environment) for `xade_computer` and/or `xade_tools`, naming tools `xade_computer-computer` (computer, recorded on 1.0.109 with a fake model) and `xade_tools-xade_check`. Auto off auto-allows only exact `xade_tools-xade_check` when the tools server is attached and the call is `kind:"other"` with only `paths` strings; other tools ask. The tools server is wired but not live-verified (CLI signed out; fake-process tests only).

## Permissions
- Xade pins every new and loaded session: `allow_all` → `off`, `mode` → `…/session-modes#agent`, then `model` (`model` select by id or category), then effort (`thought_level` select), each only when advertised, different from `currentValue` and wished (non-empty model, non-Default effort). Never `session/set_model`. Queued prompts wait for the pins.
- A refused `allow_all`/`mode` pin with Auto OFF is fatal (Error, session ends); with Auto ON it is only logged. A rejected `model` or effort is a non-fatal Error.
- `COPILOT_ALLOW_ALL=1` in the child environment runs a shell command with no `session/request_permission` while `session/new` and `set_config_option` still report `allow_all: off` (env_allow_all_bypass): hence the removal; the config option alone cannot be trusted.
- Request `session/request_permission`, **integer** id from 0, `params.toolCall`, options `allow_once`, `allow_always`, `reject_once` ("Allow once", "Always allow", "Deny"). Auto ON answers `allow_once`; Auto OFF emits `PermissionRequest`.
- Reject: the tool ends `failed` with `rawOutput {message:"The user rejected this tool call.", code:"rejected"}` and the turn still ends `end_turn` (edit_shell_gate).
- Interrupt with a request pending: answer it `{"outcome":{"outcome":"cancelled"}}`, then `session/cancel`.

## Turn
- `session/prompt` → `{stopReason, usage}`. `cancelled` is an interrupt; any other non-`end_turn` stop is an error. `usage` (`inputTokens`, `outputTokens`, `cachedReadTokens`…) is summed per turn and absent on cancel; `inputTokens` includes cache reads, so they are subtracted; `usage_update {used,size}` carries the context (size 922000 on the probe account).
- `session/update` kinds used: `agent_message_chunk`, `agent_thought_chunk`, `tool_call`, `tool_call_update`, `usage_update`. `available_commands_update`, `config_option_update`, `session_info_update`, `current_mode_update`, `user_message_chunk` and unknown kinds are ignored.
- Event names (`translate.rs`): kind `edit` → Edit, `execute` → Bash, `rawInput` with `pattern` + `output_mode` → Grep, else `title` (glob is `kind:"read"`, named by title; empty falls back to "Tool").
- An edit `tool_call` has a STRING `rawInput` (apply_patch text): wrapped as `{"patch", "file_path", "structuredPatch"}` (path from `fileName`, `locations` or the patch header; hunks from a lenient unified-diff / `*** Add File:` parser). A completed edit's `structuredPatch` comes from `rawOutput.detailedContent` when `content` holds a `diff` block. Tool output order: `rawOutput.content`, `rawOutput.message`, string `rawOutput`, text blocks, `"<path>: edited"`.
- Steer: a second `session/prompt` mid-turn; after a cancel the steered prompt is answered `cancelled` BEFORE the first, neither with usage; one `TurnComplete(interrupted)` (steer_cancel).
- A shell result's `rawOutput.contents` entry `{type:"shell_exit", exitCode}` becomes the structured `exit_code` for check trust; `structuredPatch` stays.

## Models and history
- Catalog: `model` select in `configOptions` (id or category `model`, grouped options flattened); effort from the `thought_level` select (or id `thought_level`, `reasoning_effort`, `effortLevel`, `effort`), keeping low/medium/high/xhigh/max (none/minimal dropped).
- Default model is the `currentValue` of a fresh session. No `model` option (Free) falls back to `[Auto]`. Only a probe that finds models changes the catalog (merged: a model whose levels it could not read keeps the known ones), since its temp home lacks BYOK models; live sessions refresh it from every `configOptions` they receive.
- Paid plan, recorded on 1.0.125 (`fixtures/paid_config_options.json`): `model` select (`category:"model"`, 17 values, `auto` first, `_meta.copilotUsage`/`copilotEnablement`) and `reasoning_effort` select (`category:"thought_level"`, low…max); levels differ per model (some have none). Probe with 17 models ≈ 3 s.
- A prompt-time auth failure is not yet told apart from other errors.
- No delete: Copilot keeps `~/.copilot/session-state` and `session-store.db` with no command to remove them, so `delete_session` does nothing and the UI says Copilot keeps its copy. No import.
- No quota readout (the premium-request allowance is not exposed over ACP).

## Tests
- `crates/copilot/tests/`: `fixtures.rs` replays the real fixtures through `Translator`; `fake.rs` drives `fake_copilot.py` (replays NDJSON from `tests/fake/`, all `"synthetic": true`); `approval_env.rs` is its own binary because it sets process env; `probe.rs` drives the probe through `fake_copilot.py`; `e2e.rs` is `#[ignore]` behind `XADE_E2E_COPILOT=1`, and its probe test spends no quota.
