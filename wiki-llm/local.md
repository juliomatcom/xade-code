# Local AI (`xade-local`)
Orientation for the Local provider (`ProviderId::Local`, serializes as `"local"`). Code: `crates/local/src`, `apps/desktop/src/agents/local_models.rs`, `apps/desktop/src/agents/local_models/modal.rs`.

## Model
- A Local session is an `opencode acp` child (Xade-managed, pinned) talking to a `llama-server` child Xade runs; tools, permissions and diff review work as with OpenCode.
- Crate dependency: `xade-opencode` ← `xade-local` ← `xade`. `xade-runtime` never names `xade-local`; only `apps/desktop/src/lib.rs` builds `LocalProvider` and passes `Launch.local`.
- Stored model id is the bare id `<owner>/<repo>:<variant>`; the `local/` prefix exists only toward OpenCode.

## Data layout
- Root is `<data dir>/local/` (honors `XADE_DATA_DIR`).
- `models/<owner>--<repo>/<variant>/{manifest.json, *.gguf}`; `manifest.json` is written last, so a folder without it is not installed.
- `runtime/<tag>/` holds `llama-server`, its sibling libs and `runtime.json`.
- `opencode/<version>/` holds `opencode` and `opencode.json`.
- `downloads/` holds archives in flight; `run/<pid>.pid` holds one file per running `llama-server`.

## Pins (`crates/local/src/runtime_manifest.rs`)
- llama.cpp `b13007`; OpenCode `v2.4.5`. Change the pins only through that file.
- Every archive is SHA-256 checked before unpacking; extraction takes regular files and plain relative symlinks only and never writes through a link.
- Platforms: macOS arm64; Linux x64 and arm64 (CPU, Vulkan when a GPU is found); Windows x64 (CPU, Vulkan). Other platforms: Local unavailable.
- Local always uses Xade's pinned OpenCode, never the one on `PATH`.

## Server pool (`server.rs`)
- Command: `llama-server --host 127.0.0.1 --port <free> -m <first shard> -c 32768 --parallel 2 --kv-unified --jinja -fa on -ctk q8_0 -ctv q8_0 -ngl 999`. Localhost only.
- One model at a time: sessions on the same model share one server via a refcounted lease; a different model while one is in use is refused; an idle server is replaced at once.
- After the last lease drops, the server idles 60 s, then is killed (so Auto toggles, Stop and model switches do not reload).
- `--parallel 2`: OpenCode sends a title request beside the chat; one slot would evict the chat's cached prompt (the KV cache is one shared buffer, so no extra memory).
- Every server leads its own process group (`xade_core::proc::LeadGroup`).
- App exit: sessions shut down first, then `shutdown_all`, then the runtime stops.
- `run/<pid>.pid` records owner Xade pid and process start time. `cleanup_stale_pids` at startup kills a leftover only if the owner is gone and start time matches (a recycled pid is never killed).
- Port taken between choose and bind: start retries once.
- `/health` 503 means still loading; startup timeout 300 s.

## Provider (`provider.rs`)
- `spawn` returns at once; the session task loads the model and queues commands sent meanwhile.
- OpenCode child env: `OPENCODE_CONFIG_CONTENT` = user's own value (if any) deep-merged with injected `provider.local` (npm `@ai-sdk/openai-compatible`, `baseURL` = server `/v1`, `apiKey` "local", model with `tool_call: true`, limit context 32768 / output 8192), top-level `"model": "local/<id>"`, and the path to the instruction file written once at spawn. If the late config merge drops that path, prompts carry the top instructions again until the model answers.
- MCP servers merge into `OPENCODE_CONFIG_CONTENT` `mcp.servers` (`codemode:false`) beside user servers: `xade_tools` exposes exact tool `xade_tools_xade_check` with no ask rule, while `xade_computer` joins when Computer Use is on and still asks with Auto off.
- Injected `permissions` deny the tools in settings `local_ai.disabled_tools` (default `DEFAULT_DISABLED_TOOLS`: subagent, web, skill, Code Mode catalog) to shrink OpenCode's baseline prompt (~32k to ~13k chars); absent/null is the default, `[]` denies nothing. `LocalProvider::set_disabled_tools` is fed by `App::apply_config` and once in `lib.rs` after the provider attaches; it applies to the next spawn and never to OpenCode sessions (`merge_config_json` gets an `extra` only from Local). The rules sit before the user's own, so a user `allow` wins.
- Auto OFF also adds Xade's `ask` permission rules. Auto ON with nothing to inject leaves the environment untouched.
- Progress is the transient `ProviderEvent::Status` (never persisted; empty clears): "Loading <model>…" while the server loads, then, after a prompt is sent and until the first output, "Reading prompt N / M tokens…" polled from the server's `/slots` every 500 ms.
- Respawn on Auto change is on (`respawn_on_auto_change`).
- Local chats live in OpenCode's history; delete goes through `opencode`.
- Hidden from the provider picker until OpenCode, llama-server and at least one model are installed (`preflight` returns `NotInstalled` otherwise). Always shown in Status and the setup guide.

## Downloads (`download.rs`, `hf.rs`)
- Resumable: `.part` file plus HTTP Range; full-file SHA-256 checked against the HuggingFace LFS oid; mismatch deletes the partial; cancel removes the partial.
- `HF_TOKEN` from the environment is sent only to `huggingface.co`, never across a redirect to a CDN; never logged or stored.
- Repo file names reduced to a safe basename; `..`, absolute or backslash segments refused.
- Filtered as non-chat: `mmproj`, `lora`, `dspark`, `draft`, `imatrix`. Split shards `-0000N-of-0000M` grouped into one variant.

## Fit (`fit.rs`, `hardware.rs`)
- Apple Silicon: unified memory; GPU budget is 70% of RAM (Metal).
- Discrete GPU: its VRAM (NVIDIA via `nvidia-smi`, AMD via sysfs, Vulkan). Otherwise CPU/RAM.
- Needed = model file + KV cache (2 GiB default, catalog `kv_bytes` may override) + 1 GiB; context 32768.
- Status: `Fits` (in GPU memory), `Tight` (partial offload or CPU only; not on unified memory), `TooLarge`.
- Recommended quant: best `Fits` by priority Q4_K_M, Q5_K_M, Q6_K, Q8_0, IQ4_XS, Q4_K_S, Q3_K_M (tuned UD-/AD- builds ahead of plain); else best `Tight`.

## Catalog (`assets/catalog.json`)
- Six curated open-weight models; each has an HF repo slug and baseline sizes. Users may paste any `owner/repo` or `huggingface.co` URL.

## UI entry (`agents/local_models.rs`, `agents/local_models/modal.rs`)
- Entry points: app menu, Status and setup guide buttons, and the Local session model dropdown.
- Slow work runs on workers and returns as `UiMsg::Local`.
- One install at a time: OpenCode if missing, then llama-server if missing, then the model.
- Cancel frees the screen at once; the cancelled worker stays `draining` and Install stays off until it stops (no two writers on one `.part`).
- After install or delete, the app re-runs the Local preflight.

## Known limitation
- If the user's OpenCode config sets `enabled_providers` without `local`, or `disabled_providers` including `local`, Local sessions fail. Fix deferred.

## Testing
- `crates/local` tests use `crates/local/tests/fake_llama_server.sh` and the fake `opencode` of `crates/opencode/tests`; the hermetic e2e is `apps/desktop/tests/e2e/local_ai.rs` (fixed hardware, fake repo listing, seeded store).
- Live checks are `#[ignore]`d, run with `XADE_LIVE_*` env vars; see the doc comments in `server.rs`, `provider.rs`, `download.rs`.
