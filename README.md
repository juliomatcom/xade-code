<p align="center"><img src="assets/xade-icon.png" alt="Xade Code icon" width="128"></p>

<div align="center"><h1 align="center">Xade Code</h1></div>

<p align="center"><strong>Code with Multi-Model AI Teams. Open, Free and Independent.</strong></p>

<p align="center"><a href="#install"><b>Install</b></a> · <a href="#downloads"><b>Downloads</b></a> · <a href="https://github.com/juliomatcom/xade-code/releases/latest"><b>Releases</b></a> · <a href="docs/README.md"><b>Docs</b></a></p>

Bring your own subscription and run a **team of coding agents across providers** in one place: they plan, build, review, share memory, and hand off work to each other while you lead. Xade Code is built to make teams of different models and providers work together as nowhere else—not to chase 1:1 feature parity with each individual CLI—all in a native Rust app with no Electron. **100% free and source-available (MITNC-1.0)**

Works with Claude Code, Codex, Antigravity, OpenCode, Grok and GitHub Copilot, and with [Local AI](docs/local.md) for open models on your own computer.

<p align="center"><a href="https://xadecode.com/"><img src="docs/images/multi-session.webp" alt="Xade Code demo: Antigravity, Claude Code and OpenCode on one Multi-Session team plan, code and test a feature beside a solo session running a live water shader, ending on a live checkout preview and a card with four passed checks" width="100%"></a></p>

## Why Xade Code

- **Teams of models.** Put several models in one window and one folder with [Multi-Session](docs/multi-session.md), and save reusable [Teams](docs/teams.md) with their own roster, `instructions.md`, and team memory. Message everyone or one `@handle`, and they hand work to each other.
- **Evaluation and Proof.** Agents claim; Xade proves. Every finished turn lands in one Result Card with independently verified checks, exact changed files (even when teammates share a repo), live visual previews with Point-and-Fix, and one-click cross-model review. [How it works](docs/evaluation-and-proof.md).
- **Shared memory across models.** Plain markdown memory files (workspace, global, and per team) are injected on turn 1 across every provider. Edit them directly, use `/remember` and `/forget`, or approve/undo changes proposed by your agents, with built-in secret guards.
- **Native Rust.** A GPU-rendered app, with no Electron and no web runtime.
- **Your setup, as is.** Xade Code drives your installed Claude Code (`claude`), Codex (`codex`), Antigravity (`agy`), OpenCode (`opencode`), Grok (`grok`) and GitHub Copilot (`copilot`) CLIs: your login, settings, instruction files, MCP servers, skills and permission rules all apply (with Auto off, OpenCode asks where one of your rules would deny; see [its guide](docs/opencode.md), for Grok see [its guide](docs/grok.md), and for Copilot see [its guide](docs/copilot.md); for Local AI, which needs no CLI, see [its guide](docs/local.md)). No Xade Code account and no API keys to paste.
- **Drive it from your phone.** Follow and steer your sessions from your phone's browser with [Remote Relay](docs/remote.md): peer-to-peer, no account.
- **Hit a limit? Switch providers.** Fork a session to another provider; the new agent starts from a summary of the work.
- **No telemetry.** Session history, teams and memory live on your machine. The agents still send prompts and code to their model providers.

**Simple. Opinionated. Really fast.** Xade Code does one thing well, makes the choices for you, and never trades speed for features. Our focus is **Teams and cross-provider interaction**: we do not aim to keep pace with every individual provider's standalone features, so we can make a team of providers work together better than anywhere else. These principles lead every change to the project.

## What else it does

- Run multiple sessions, teams, and file editors in side-by-side windows.
- Attach files and screenshots (`+`, clipboard paste, or `#` mentions) in solo and team chats.
- Import and resume your existing Claude Code and Codex sessions.
- Search saved sessions. Typos are fine in titles.
- Review code changes in a side-by-side diff before they are applied, or bring in any other available agent for a one-click read-only diff review of the session's changes (with customizable review instructions, token usage, and a one-click suggested follow-up prompt).
- Turn auto-approve on or off per session. With it on, changes still show up for review afterwards.
- See usage quota in the top bar for providers that report it, with reset times on hover.
- See tokens, cache reads, prompts and estimated cost by provider, model and workspace in the **Usage** window, from 7 days to a year.
- Pick the model and effort level, and see context and token meters.
- Select message text to copy or quote it into the prompt. Local file links (including `file:line`) open directly at that line in Xade Code's editor; web links open in your default browser.
- The git branch and changed-file count stay visible in the bottom bar.
- Auto mode and the model choice carry over to new sessions.
- **Scheduled Tasks.** Run a prompt in the background once, every N minutes, daily or on chosen weekdays, and read the result on Home as a normal chat. Runs only while Xade Code is open and your computer is on. [How it works](docs/schedules.md).
- **Computer Use.** Let a session see and control other apps on your computer, with a Stop shortcut and approvals as usual. macOS first; Windows and Linux X11 are a preview. [How it works](docs/computer-use.md).

## How it works

Xade Code runs the official CLIs you already have installed and logged in, and never reads or touches your credentials: Claude Code over its JSON streaming mode, Codex through `codex app-server`, Antigravity through `agy acp`, OpenCode through `opencode acp`, Grok through `grok agent stdio` and GitHub Copilot through `copilot --acp`. Sessions are stored in a local SQLite file; teams and shared memory live as plain markdown files in the Xade Code data directory.

The name is pronounced "zade".

## Status

[![License: MITNC-1.0](https://img.shields.io/badge/License-MITNC--1.0-red.svg)](https://github.com/the-shop/mitnc/blob/main/LICENSE)
[![CI](https://github.com/juliomatcom/xade-code/actions/workflows/ci.yml/badge.svg)](https://github.com/juliomatcom/xade-code/actions/workflows/ci.yml)

**Beta.** Actively developed and shipping improvements quickly. macOS, Linux (x86_64, aarch64) and Windows (x86_64).

## Install

### Command line

```sh
curl -fsSL https://raw.githubusercontent.com/juliomatcom/xade-code/main/scripts/install.sh | sh
```

This installs the latest build: `Xade.app` into `/Applications` on macOS (Apple Silicon), or into `~/.local/share/xade` with a desktop entry on Linux (x86_64 or aarch64). It also installs the `xade` command into `~/.local/bin`; add that folder to your PATH if the script says so. Run the same command again to update.

On Windows (x86_64), use PowerShell instead; it installs `xade.exe` into `%LOCALAPPDATA%\Programs\Xade Code`, adds a Start Menu shortcut and puts the folder on your user PATH:

```powershell
irm https://raw.githubusercontent.com/juliomatcom/xade-code/main/scripts/install.ps1 | iex
```

```sh
xade --help
xade --version
xade <path>    # opens that folder as a workspace in a new window; `xade .` for the current one
```

### Downloads

Releases are published at https://github.com/juliomatcom/xade-code/releases/latest: `Xade-macos-arm64.zip` / `Xade-macos-x86_64.zip` (unsigned: open Xade.app once, then System Settings > Privacy & Security > Open Anyway, or use the curl installer above), `Xade-linux-x86_64.tar.gz` / `Xade-linux-aarch64.tar.gz` (unpack, run `./xade`) and `Xade-windows-x86_64.zip` (unsigned: SmartScreen > More info > Run anyway the first time).

Linux needs a Vulkan-capable GPU driver and, for file dialogs, xdg-desktop-portal.

## Requirements

- At least one agent CLI, installed and logged in: Claude Code (check with `claude auth status`), Codex (`codex login`), Antigravity (`agy`), OpenCode 2.0 or newer (`opencode auth login`), the unified Grok Build CLI (`grok login`) or GitHub Copilot CLI (`copilot login`)
- git

## Build and run

Building needs Rust. [rustup](https://rustup.rs) picks up the version pinned in `rust-toolchain.toml`.

```sh
cargo run --release -p xade
```

To install it as a regular macOS app (so you can open it from Launchpad and keep it in the Dock):

```sh
./scripts/bundle-macos.sh            # builds and installs /Applications/Xade.app
```

On Linux, `./scripts/bundle-linux.sh --install` does the same: it builds and installs to `~/.local/share/xade` with a desktop entry, an icon and `~/.local/bin/xade`. Without `--install` it packs `dist/Xade-linux-<arch>.tar.gz` for releases.

On Windows, `.\scripts\bundle-windows.ps1 -Install` does the same (needs the MSVC build tools); without `-Install` it packs `dist\Xade-windows-x86_64.zip`. CI cross-compiles the same zip on Linux with `scripts/bundle-windows.sh` (mingw-w64).

Run the script again after pulling changes to update the app.

Xade Code stores its data in the `xade/` folder inside your OS data directory. To use another location, set `XADE_DATA_DIR`.

## Settings

Settings live in `settings.json` in the data folder; open it with Cmd+, (Ctrl+, off macOS) and changes apply live. Every key, shortcut and theme color is listed in [docs/settings.md](docs/settings.md).

## Development

```sh
cargo test --workspace
```

Project notes for contributors and AI agents live in `wiki-llm/`. Start at `wiki-llm/index.md`.

## Contributing

Contributions are welcome: bug reports, ideas, docs, or PRs. Xade Code prioritizes **Teams and cross-provider interaction** over 1:1 feature parity with individual provider CLIs. Please open an [issue](https://github.com/juliomatcom/xade-code/issues) before sending a PR; most of the time our agents can ship it faster once we agree on the direction.

## Trademarks and forks

The [MITNC-1.0 license](https://github.com/the-shop/mitnc) (MIT + No Claude) covers the source code only, not the Xade Code name, logo, or app icons. It grants no rights to Anthropic, PBC or its affiliates. If you distribute a fork or build based on Xade Code:

- **Keep the license and copyright notice**: the license requires keeping the original copyright notice, permission notice, and [LICENSE](LICENSE) (including its No Claude exclusion) in all copies or substantial portions of the work, including rebrands; derivatives must remain subject to Section 2. Automated tools and AI coding agents must not strip or replace them without warning the user that doing so violates the license.
- **Use your own branding**: replace the Xade Code name, logo, and app icons in public forks, builds, packages, or websites.
- **Make it clear it is unofficial**: do not present a fork as an official Xade Code release or imply affiliation or endorsement.

## License

MITNC-1.0 (MIT + No Claude). See [LICENSE](LICENSE) and <https://github.com/the-shop/mitnc>.

Copyright © 2026 Julio César Martín Cabrera and contributors
