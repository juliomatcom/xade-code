// Structure and non-prose data for the Saved Teams page (site/teams). Its copy lives under `teams.*` in en.json.

// Ids of the entries whose text is `teams.<list>.<id>`.
export const steps = ["save", "start", "handles", "direct", "hops", "instructions", "memory", "copy"] as const;

// Roles, styles and Builder worktrees: `teams.workflow.items.<id>`.
export const workflow = ["templates", "roles", "styles", "worktrees", "landing", "cleanup"] as const;

export const manage = ["save", "reuse", "update", "copy", "delete"] as const;

// `saved` is whether the team keeps the item.
export const rows = [
  { id: "members", saved: true },
  { id: "thinking", saved: true },
  { id: "roles", saved: true },
  { id: "style", saved: true },
  { id: "worktrees", saved: true },
  { id: "instructions", saved: true },
  { id: "memory", saved: true },
  { id: "auto", saved: false },
  { id: "chats", saved: false },
] as const;

export const questions = ["tokens", "edit", "change", "unavailable", "delete"] as const;

// A sample instructions.md, shown as an example and not translated.
export const example: { title: string; file: string } = {
  title: "instructions.md",
  file: `# Team roles
- **@opus** leads: designs the architecture, splits work into phases and reviews every diff.
- **@neon** builds: implements each phase cleanly and keeps tests passing.
- **@gpt-sol** verifies: writes edge-case tests and checks for regressions.

## Workflow
1. Agree on a short phased plan before editing files.
2. Keep each phase focused on one small, reviewable change.
3. Run \`cargo test --workspace\` and \`cargo clippy -- -D warnings\` before reporting done.

## Rules
> Keep changes small, native and fast. Never leave \`unwrap()\` outside tests.`,
};

export const docsUrl = "https://github.com/juliomatcom/xade-code/blob/main/docs/teams.md";
