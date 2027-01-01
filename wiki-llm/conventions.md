# Conventions

## Product principles
- Xade is simple, opinionated and really fast. These lead every decision, for people and agents alike.
- Simple: do one thing well; no setting, mode or screen where a sensible default works.
- Opinionated: choose for the user; add an option only when no single choice is right.
- Really fast: never block a frame, never add startup or interaction latency; a feature that slows the app does not ship.

## Project focus
- **Teams and cross-provider interaction first:** Xade's core purpose is making teams of agents across providers collaborate—planning, building, reviewing, sharing memory, and handing off work—better than anywhere else.
- **No 1:1 provider feature parity:** Xade does not aim to keep pace with every individual provider CLI's bespoke features, flags, or UI. Keep provider crates thin around shared `AgentProvider` primitives and invest effort in multi-provider orchestration, team workflows, shared context, and cross-provider interaction.

## Hard invariants
- Never read, copy, log or transmit CLI credentials (Claude's, `agy`'s, `codex`'s, `opencode`'s, `grok`'s, `copilot`'s) or auth output (`claude auth status`, `codex` `account/read`) beyond login state and display-only account label (`email` / `"API key"`): never log (not at debug), persist, or put it in error reports, Copy text or issue bodies.
- Spawn the vendor binary unmodified; never patch, wrap or proxy it, never expose it over the network.
- No token billing in this app; a cost is shown only as the CLI's own estimate, labelled as one.
- Dependency rule: xade-core ← xade-acp ← xade-antigravity, xade-opencode, xade-grok, xade-copilot; xade-opencode ← xade-local; xade-core ← xade-claude, xade-codex, xade-store; those ← xade-runtime ← xade; xade-core ← xade-proof ← xade-runtime, xade; xade-core ← xade-shell-bin; xade-core ← xade-tools ← xade; xade-local ← xade; xade-core ← xade-computer ← xade; xade-core ← xade-sandbox ← xade; xade-core ← xade-remote ← xade. `xade-acp` names no provider. Only xade names concrete providers.
- Only the store writer thread writes SQLite; only the session actor creates message WriteOps.
- Persist every user prompt, finalized assistant block and tool result when it completes; never persist deltas.
- Exception: `computer` screenshots persist as `[screenshot WxH]` and typed text as `[typed N chars]` (`xade_core::computer`).
- Computer Use never targets a Xade window, and one session drives at a time.
- Unknown CLI frames or fields are skipped, never fatal.
- Every spawned child is reaped on close, app exit, and parent death.
- Code changes are reviewed only in the diff modal, never inline.
- On its own, Xade reads user files only inside the session folder or temp (`scope::may_read`); any other read can raise a macOS privacy prompt blamed on Xade. User actions (attach, open, tree expand) and config files are exempt.

## Code
- Rust pinned in `rust-toolchain.toml`, edition 2021. `cargo fmt`; `cargo clippy --locked --workspace --all-targets -- -D warnings` clean.
- Packages are `xade-*` for crates and `xade` for the app (a crate named `core` shadows Rust's `core`); directories stay `crates/<name>` and `apps/desktop`.
- No `unwrap`/`expect` outside tests and startup wiring; errors via `thiserror` in libs.
- No trait without two implementations (FakeProvider counts for AgentProvider).
- Pin every version exactly (crates `=x.y.z`, npm packages, toolchains, CI actions and runners, tools): no ranges, `latest`, `stable` or floating tags.
- Version updates are periodic and manual; never upgrade/swap a package without asking (CI builds with `--locked`). egui-family crates move together.
- The phone page (`site/src/web`) and the desktop share one version: the page is built with `apps/desktop/Cargo.toml`'s version (`__XADE_VERSION__`) and shows which side to update when the desktop's `hello` differs. Gate new phone features on `protocol_version`, never break an older desktop.
- `tracing` for logs; never log prompt or message text above `debug`.
- Never swallow an error: log it, or report it to the user (`App::report`); the UI never panics out of a frame.
- UI colors only from `settings/theme.rs` tokens.
- UI text only from `i18n::t()`: add a field and its English to the domain's table, `i18n/<domain>.rs` (a `fn` field for counts or values), read as `t().<domain>.<field>`; other locales fall back via `..<domain>::EN`. Never translate provider output, model names, logs, CLI flags or settings keys; tests match English (`i18n::EN`).
- Rounding comes only from the radius constants in `settings/theme.rs` (`CHIP_RADIUS`, `BUTTON_RADIUS`, `CARD_RADIUS`, `MESSAGE_BOX_RADIUS`, `PANE_RADIUS`): panes, the sidebar panel, buttons, inputs, cards, chips, chat bubbles and the message box are rounded; modals, menus, popups, data-viz bars and chart marks stay square (`CornerRadius::ZERO`). A pane child whose fill reaches a pane corner, even in the pane's own color, rounds that corner (`theme::pane_bottom_radius`).

## Docs
- Wiki edits follow AGENTS.md "Wiki Upkeep". Protocol facts in claude-protocol.md must be backed by a fixture.
- User-facing docs live in `docs/*.md`; settings, shortcuts and theme keys go in `docs/settings.md` (update it when one changes), never as a list in `README.md`.
- `CHANGELOG.md` entries (also shown in What's new and, as the GitHub release body, in the Update dialog) are written for users: focus on functionality and visible fixes, not internal implementation details.
- A release is `## <version> - <YYYY-MM-DD>` with every entry under `### New ✨`, `### Improvements 🙌` or `### Bug Fixes 🐛`, in that order, leaving out an empty one (a test checks; releases up to 0.46.1 stay as written).

## Definition of done
- Phase acceptance passes; `cargo test --workspace`, clippy and fmt clean.
- Performance regression gate: before finishing or opening a PR, audit every touched path for slowdowns across any subsystem (UI/render/frame time, GPU/3D/shaders, git/FS/process spawning, I/O, DB queries, allocations, startup/interaction latency, scaling with repo/history size); measure or profile when impact is uncertain (never loop GPU tests; measure once).
- The e2e tests (`cargo test -p xade --test e2e`, see testing.md) must pass before every commit and in CI (on Linux in `build-and-test` for every PR, on macOS in the `e2e` job after a merge to `main`; release only from a green `main`); a failing flow blocks the commit, and a change to a core flow updates its test in the same commit.
- New CLI behavior has a fixture and a Translator test.
- Wiki updated only if a flow, contract, invariant or non-obvious rule changed.
