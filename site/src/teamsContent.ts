// Structure and non-prose data for the Teams page (site/teams). Its copy lives under `teams.*` in en.json.

// A member of a lineup: its provider's mark, ringed in its role's color.
const lead = (icon: string) => ({ icon: `/cli/${icon}`, color: "#f59e0b", crown: true });
const builder = (icon: string, color = "#34d399") => ({ icon: `/cli/${icon}`, color, crown: false });
const peer = (icon: string) => builder(icon, "#a78bfa"); // reviewers and researchers

type Lineup = { id: "duo" | "trio" | "parallel" | "brainstorm"; members: ReturnType<typeof lead>[] };

// Example teams for the app's starter templates (`teams.lineups.<id>`): any provider can take any
// seat, and a team grows past the template's members.
export const lineups: Lineup[] = [
  { id: "duo", members: [lead("openai.svg"), builder("claude-code.svg")] },
  { id: "trio", members: [lead("claude-code.svg"), peer("grok.png"), builder("opencode.svg")] },
  { id: "parallel", members: [lead("antigravity.svg"), builder("openai.svg"), builder("claude-code.svg", "#22d3ee"), builder("copilot.png", "#f472b6")] },
  { id: "brainstorm", members: ["claude-code.svg", "openai.svg", "antigravity.svg", "grok.png", "local.svg"].map(peer) },
];

// Ids of the text blocks: `teams.why.items.<id>` and `teams.faq.items.<id>`.
export const features = ["worktrees", "landing", "proof", "models", "roles", "talk"] as const;
export const questions = ["together", "overwrite", "commit", "nogit", "ignored", "account", "quota"] as const;

export const docsUrl = "https://github.com/juliomatcom/xade-code/blob/main/docs/teams.md";
