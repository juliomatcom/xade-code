# Wiki index
Start here. Open only the page your task needs; the code is the detail.

| Task touches | Read | Then look in |
|---|---|---|
| Any change (focus, rules, done criteria) | conventions.md | — |
| Crate boundaries, data flow, session lifecycle | architecture.md | Cargo.toml, crates/runtime/src |
| Claude CLI flags, frames, interrupt, permissions, shutdown | claude-protocol.md | crates/claude/src, crates/claude/fixtures |
| Antigravity (`agy acp`) frames, handshake, turn, permissions | antigravity-protocol.md | crates/antigravity/src, crates/antigravity/fixtures |
| Codex (`codex app-server`) frames, handshake, turn, approvals | codex-protocol.md | crates/codex/src, crates/codex/fixtures |
| OpenCode (`opencode acp`) frames, handshake, turn, permissions, subagents | opencode-protocol.md | crates/opencode/src, crates/opencode/fixtures |
| Grok (`grok agent stdio`) frames, handshake, turn, permissions | grok-protocol.md | crates/grok/src, crates/grok/fixtures |
| Copilot (`copilot --acp`) frames, handshake, turn, permissions, env bypass | copilot-protocol.md | crates/copilot/src, crates/copilot/fixtures |
| Local AI (`xade-local`): GGUF models, llama-server pool, Local models screen | local.md | crates/local/src, apps/desktop/src/agents/local_models.rs |
| Computer Use: `computer` tool, driver, lease, safety guards | architecture.md | crates/computer/src, crates/computer/fixtures, apps/desktop/src/agents/computer.rs |
| Text a model must follow all session: top instructions, team rules, memory, checks prompt, fallback | instructions.md | crates/core/src/instructions.rs, crates/runtime/src/session_actor.rs, crates/*/src/process.rs |
| What counts as a passed check | ui.md, architecture.md | crates/proof/src, crates/core/src/checks.rs |
| Persistence, schema, search | store.md | crates/store/src |
| Home, session windows, diff modal, status bar, fonts, updates | ui.md | apps/desktop/src, design/workspace-mock.png |
| Tests, e2e, fixtures, manual checks | testing.md | apps/desktop/tests/e2e, crates/*/tests, crates/claude/scripts |
| Adding a provider | architecture.md, instructions.md, claude-protocol.md, antigravity-protocol.md, codex-protocol.md, opencode-protocol.md, grok-protocol.md, copilot-protocol.md | crates/core/src/provider.rs |
