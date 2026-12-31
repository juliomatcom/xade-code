# Codex

Xade Code can run sessions on the OpenAI Codex CLI (`codex`) next to Claude Code, Antigravity and OpenCode.

- Install `codex` and sign in by running `codex login` once in a terminal (or configure your OpenAI API key for Codex). Xade Code talks to `codex app-server` over stdio and never reads `~/.codex/auth.json` or any credential.
- On Home, pick the provider for a new session in the top bar. The picker appears whenever two or more providers are available; if `codex` is not installed, Xade Code hides it automatically.
- If your Codex config uses another model provider (`model_provider`), such as a gateway, the model list shows its models and, when you are signed in with ChatGPT, OpenAI's too; a list that does not load is asked for again in the background. A team can mix them. A session that has started stays with its provider: Codex does not move it to another one.
- Auto OFF (`untrusted` approval policy) gates both shell commands and file edits; file edits open in the side-by-side diff modal for review before applying.
- Auto ON (`never` approval policy) runs commands and edits without asking, while staying inside Codex's `workspace-write` sandbox (no network access, no writes outside the session folder).
- Past non-Xade Codex sessions (such as `codex-tui` terminal threads) are imported automatically and shown with a Codex origin badge; threads created in Xade Code are kept under Xade Code origin. Deleting a Xade-origin Codex session also deletes its Codex thread.
- The top bar shows Codex usage quota for ChatGPT sign-in accounts; API-key accounts have no rate-limit readout. Context and token meters update after each turn as usual.
- You can fork a session between Codex, Claude Code, Antigravity, and OpenCode from the session header, and include Codex members in a Multi-Session team.
